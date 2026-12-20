//! Shrink-wrapping of the callee-saved register saves (milestone M16,
//! `-O1` only).
//!
//! The prologue saves every callee-saved register a value lives in and
//! each return restores them. When only part of the function uses one of
//! those registers, a path that returns without reaching that part pays
//! for its save and restore for nothing. Following Chow, "Minimizing
//! Register Usage Penalty at Procedure Calls" (PLDI 1988), the save of
//! such a register moves to the start of one block `S` instead, and only
//! the returns `S` dominates restore it. Each register is placed on its
//! own: `S` is the nearest common dominator of every block that touches
//! that register. The move is made only when it is plainly safe:
//!
//! - `S` is not the entry block (a parameter living in the register, or
//!   any use in the entry block, keeps it in the prologue);
//! - `S` is not on a cycle, so the save runs at most once per call;
//! - every return reachable from `S` is dominated by `S`, so a return
//!   restores exactly when the save ran.
//!
//! A block touches a register when a value living in it is live, defined
//! or used there, or when the block's outgoing edge writes it (the move
//! of a successor's `phi`).

use super::super::bir::*;
use super::super::isel::Reg;
use super::super::verify::{dominates, dominators, predecessors};
use super::coalesce::PosSet;
use super::liveness::number_positions;
use super::{Alloc, POOL};

/// One callee-saved register saved at the start of a block other than
/// the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapped {
    pub reg: Reg,
    /// The block whose start saves the register.
    pub save: usize,
    /// For each block, whether its `ret` restores the register.
    pub restore: Vec<bool>,
}

/// The callee-saved registers whose save leaves the prologue. A register
/// in [`Alloc::used`] and not listed here is saved in the prologue and
/// restored by every return, as before.
pub fn shrink_wrap(func: &Function, a: &Alloc, live: &[PosSet], tailcall: bool) -> Vec<Wrapped> {
    let nb = func.blocks.len();
    if a.used.is_empty() || nb < 2 {
        return Vec::new();
    }
    let pool_of = |v: usize| {
        a.home
            .get(v)
            .copied()
            .flatten()
            .filter(|r| POOL.contains(r))
    };
    let (top, bottom) = number_positions(func);
    let last = bottom.iter().copied().max().unwrap_or(0) as usize;
    let mut block_at = vec![usize::MAX; last + 1];
    for b in 0..nb {
        for p in top[b]..=bottom[b] {
            block_at[p as usize] = b;
        }
    }
    // touch[i][b]: block b touches POOL[i]; `entry[i]`: keep it in the
    // prologue.
    let mut touch = vec![vec![false; nb]; POOL.len()];
    let mut entry = vec![false; POOL.len()];
    let index = |r: Reg| POOL.iter().position(|&p| p == r).expect("a POOL register");
    for p in &func.params {
        if let Some(r) = pool_of(p.reg.0 as usize) {
            entry[index(r)] = true;
        }
    }
    for (v, places) in live.iter().enumerate() {
        let Some(r) = pool_of(v) else { continue };
        let i = index(r);
        for &(lo, hi) in places.runs() {
            // A block covers a stretch of positions; positions outside
            // every block (the parameters at 0) need the register on entry.
            let mut p = lo as usize;
            while p <= hi as usize {
                match block_at.get(p) {
                    Some(&b) if b != usize::MAX => {
                        touch[i][b] = true;
                        p = bottom[b] as usize + 1;
                    }
                    Some(_) => {
                        entry[i] = true;
                        p += 1;
                    }
                    None => {
                        entry[i] = true;
                        break;
                    }
                }
            }
        }
    }
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let (Op::Phi { incoming, .. }, Some(d)) = (&inst.op, inst.def) {
                if let Some(r) = a.home_at(d, top[b]).filter(|r| POOL.contains(r)) {
                    let i = index(r);
                    touch[i][b] = true;
                    for (_, from) in incoming {
                        touch[i][from.0 as usize] = true;
                    }
                }
            }
        }
    }
    // M27/M47: a value split into a callee-saved register touches it in
    // its reload blocks and across its ranges (LEAF splits are ignored here).
    for g in &a.regions {
        if !POOL.contains(&g.home) {
            continue;
        }
        let i = index(g.home);
        for &rel in &g.reloads {
            if let super::region::SplitReload::BlockEnd(pre) = rel {
                touch[i][pre] = true;
            }
        }
        for &(lo, hi) in &g.ranges {
            let mut p = lo as usize;
            while p <= hi as usize {
                match block_at.get(p) {
                    Some(&b) if b != usize::MAX => {
                        touch[i][b] = true;
                        p = bottom[b] as usize + 1;
                    }
                    _ => p += 1,
                }
            }
        }
    }
    // M49: callee-saved registers used by O2 split segments or moves.
    if let Some(o2) = a.o2.as_deref() {
        for segs in &o2.segments {
            for &(lo, hi, r) in segs {
                if !POOL.contains(&r) {
                    continue;
                }
                let i = index(r);
                let mut p = lo as usize;
                while p <= hi as usize {
                    match block_at.get(p) {
                        Some(&b) if b != usize::MAX => {
                            touch[i][b] = true;
                            p = bottom[b] as usize + 1;
                        }
                        _ => {
                            entry[i] = true;
                            p += 1;
                        }
                    }
                }
            }
        }
        for (&(from, to), moves) in &o2.edge_moves {
            for m in moves {
                for loc in [m.src, m.dst] {
                    if let super::o2::MoveLoc::Reg(r) = loc {
                        if POOL.contains(&r) {
                            let i = index(r);
                            touch[i][from.0 as usize] = true;
                            touch[i][to.0 as usize] = true;
                        }
                    }
                }
            }
        }
        for &(pos, m) in &o2.pos_moves {
            for loc in [m.src, m.dst] {
                if let super::o2::MoveLoc::Reg(r) = loc {
                    if POOL.contains(&r) {
                        let i = index(r);
                        match block_at.get(pos as usize) {
                            Some(&b) if b != usize::MAX => touch[i][b] = true,
                            _ => entry[i] = true,
                        }
                    }
                }
            }
        }
    }
    let tc_ok = tailcall && super::super::call::func_allows_tailcall(func);
    let is_tc: Vec<bool> = (0..nb)
        .map(|b| {
            tc_ok
                && !func.blocks[b].insts.is_empty()
                && super::super::call::is_tail_call_site(func, b, func.blocks[b].insts.len() - 1)
        })
        .collect();
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut out = Vec::new();
    for &reg in &a.used {
        let i = index(reg);
        if entry[i] || touch[i][0] {
            continue;
        }
        if let Some(w) = place(func, &idom, &touch[i], &is_tc) {
            out.push(Wrapped {
                reg,
                save: w.0,
                restore: w.1,
            });
        }
    }
    out
}

/// The save block and the restoring returns for one register's blocks.
fn place(
    func: &Function,
    idom: &[Option<BlockId>],
    touch: &[bool],
    is_tc: &[bool],
) -> Option<(usize, Vec<bool>)> {
    let nb = func.blocks.len();
    let mut save: Option<BlockId> = None;
    for (b, &t) in touch.iter().enumerate() {
        if !t {
            continue;
        }
        idom[b]?;
        let here = BlockId(b as u32);
        save = Some(match save {
            None => here,
            Some(mut s) => {
                while !dominates(idom, s, here) {
                    s = idom[s.0 as usize]?;
                }
                s
            }
        });
    }
    let s = save?;
    if s.0 == 0 {
        return None;
    }
    // The blocks reachable from `s`, which must not include `s` again.
    // A tail-call block exits the function directly and does not flow into
    // its BIR successor (e.g. a shared `ret` block).
    let mut seen = vec![false; nb];
    let mut stack: Vec<BlockId> = if is_tc[s.0 as usize] {
        Vec::new()
    } else {
        func.blocks[s.0 as usize].term.successors()
    };
    while let Some(b) = stack.pop() {
        if seen[b.0 as usize] {
            continue;
        }
        seen[b.0 as usize] = true;
        if !is_tc[b.0 as usize] {
            stack.extend(func.blocks[b.0 as usize].term.successors());
        }
    }
    if seen[s.0 as usize] {
        return None;
    }
    seen[s.0 as usize] = true;
    let mut restore = vec![false; nb];
    for (b, block) in func.blocks.iter().enumerate() {
        if (matches!(block.term, Term::Ret(_)) || is_tc[b]) && seen[b] {
            if !dominates(idom, s, BlockId(b as u32)) {
                return None;
            }
            restore[b] = true;
        }
    }
    Some((s.0 as usize, restore))
}
