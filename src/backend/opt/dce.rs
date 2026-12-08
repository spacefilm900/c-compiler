//! Dead-code removal (docs/BACKEND_DESIGN.md, section 11, item 2).
//!
//! Blocks that no path from the entry reaches are deleted, and the phis
//! of the remaining blocks drop the edges from them. A block whose address
//! is taken with GNU `&&label` is kept, so its label still exists, with
//! what it reaches and the blocks that define the values it uses. Then every instruction whose result is unused and
//! which has no side effect is deleted, repeatedly, so a whole chain of
//! dead computations goes. Side effects are stores, calls, `volatile` and
//! atomic accesses, fences, dynamic `alloca`s, and integer divisions that
//! might trap (by a divisor that is not a known constant, or by -1 when
//! signed).
//!
//! With this pass on, code generation also leaves out the `jmp` at the end
//! of a block whose target is the block emitted next ([`super::super::isel`],
//! `ModuleInfo::fall_through`): that jump is dead too.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::verify::{op_uses, term_uses};

/// Remove dead blocks and instructions from `func`. `keep` names blocks
/// whose address is taken. Returns whether anything changed.
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    let blocks = remove_unreachable(func, keep);
    let insts = remove_unused(func);
    blocks || insts
}

fn remove_unreachable(func: &mut Function, keep: &HashSet<String>) -> bool {
    let n = func.blocks.len();
    let mut live = vec![false; n];
    let mut stack = vec![BlockId(0)];
    for (i, block) in func.blocks.iter().enumerate() {
        if keep.contains(&block.name) {
            stack.push(BlockId(i as u32));
        }
    }
    flood(func, &mut live, stack);
    // A kept block that no path from the entry reaches may use values
    // defined in other unreachable blocks; keep those too (and what they
    // reach), until every use in a kept block has its definition.
    let mut def_block = vec![None; func.vreg_types.len()];
    for (i, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                def_block[d.0 as usize] = Some(i);
            }
        }
    }
    loop {
        let mut missing = Vec::new();
        for (i, block) in func.blocks.iter().enumerate() {
            if !live[i] {
                continue;
            }
            let mut vals: Vec<&Val> = term_uses(&block.term);
            for inst in &block.insts {
                match &inst.op {
                    Op::Phi { incoming, .. } => vals.extend(
                        incoming
                            .iter()
                            .filter(|(_, from)| live[from.0 as usize])
                            .map(|(v, _)| v),
                    ),
                    op => vals.extend(op_uses(op)),
                }
            }
            for val in vals {
                if let Val::Reg(r) = val {
                    if let Some(d) = def_block[r.0 as usize] {
                        if !live[d] {
                            missing.push(BlockId(d as u32));
                        }
                    }
                }
            }
        }
        if missing.is_empty() {
            break;
        }
        flood(func, &mut live, missing);
    }
    if live.iter().all(|&l| l) {
        return false;
    }
    // New numbers keep the remaining blocks in their order.
    let mut new_id = vec![None; n];
    let mut next = 0u32;
    for (i, &l) in live.iter().enumerate() {
        if l {
            new_id[i] = Some(BlockId(next));
            next += 1;
        }
    }
    let renumber = |b: &mut BlockId| *b = new_id[b.0 as usize].expect("a live block");
    let old = std::mem::take(&mut func.blocks);
    for (i, mut block) in old.into_iter().enumerate() {
        if !live[i] {
            continue;
        }
        for inst in &mut block.insts {
            if let Op::Phi { incoming, .. } = &mut inst.op {
                incoming.retain(|(_, from)| live[from.0 as usize]);
                incoming.iter_mut().for_each(|(_, from)| renumber(from));
            }
        }
        match &mut block.term {
            Term::Br(to) => renumber(to),
            Term::CondBr(_, a, b) => {
                renumber(a);
                renumber(b);
            }
            Term::Switch { default, cases, .. } => {
                renumber(default);
                cases.iter_mut().for_each(|(_, to)| renumber(to));
            }
            Term::IndirectBr { dests, .. } => dests.iter_mut().for_each(renumber),
            Term::Ret(_) | Term::Unreachable => {}
        }
        func.blocks.push(block);
    }
    true
}

/// Mark `stack` and every block reachable from it live.
fn flood(func: &Function, live: &mut [bool], mut stack: Vec<BlockId>) {
    while let Some(b) = stack.pop() {
        if std::mem::replace(&mut live[b.0 as usize], true) {
            continue;
        }
        stack.extend(func.blocks[b.0 as usize].term.successors());
    }
}

/// Whether deleting `op` when its result is unused changes nothing the
/// program can observe.
pub fn removable(op: &Op) -> bool {
    match op {
        Op::Bin { op, ty, b, .. } => match op {
            BinOp::UDiv | BinOp::URem => matches!(b, Val::Int(d) if *d != 0),
            BinOp::SDiv | BinOp::SRem => {
                // -1 traps on the most negative dividend.
                let all_ones = match ty.int_bits() {
                    Some(bits) if bits < 128 => (1u128 << bits) - 1,
                    _ => u128::MAX,
                };
                matches!(b, Val::Int(d) if *d != 0 && *d != all_ones)
            }
            _ => true,
        },
        Op::FNeg { .. }
        | Op::ICmp { .. }
        | Op::FCmp { .. }
        | Op::Cast { .. }
        | Op::PtrOff { .. }
        | Op::PtrIndex { .. }
        | Op::Phi { .. }
        | Op::Select { .. }
        | Op::ExtractValue { .. }
        | Op::InsertValue { .. } => true,
        Op::Load {
            volatile, atomic, ..
        } => !volatile && atomic.is_none(),
        Op::Alloca { count, .. } => count.is_none(),
        Op::Store { .. }
        | Op::MemZero { .. }
        | Op::Call { .. }
        | Op::AtomicRmw { .. }
        | Op::CmpXchg { .. }
        | Op::Fence { .. } => false,
    }
}

/// Add `delta` to the use count of every register in `vals`.
fn count(vals: Vec<&Val>, uses: &mut [u32], delta: i32) {
    for val in vals {
        if let Val::Reg(r) = val {
            let u = &mut uses[r.0 as usize];
            *u = u.wrapping_add_signed(delta);
        }
    }
}

fn remove_unused(func: &mut Function) -> bool {
    let mut uses = vec![0u32; func.vreg_types.len()];
    for block in &func.blocks {
        for inst in &block.insts {
            count(op_uses(&inst.op), &mut uses, 1);
        }
        count(term_uses(&block.term), &mut uses, 1);
    }
    let mut dead: HashSet<(usize, usize)> = HashSet::new();
    loop {
        let mut more = false;
        for (bi, block) in func.blocks.iter().enumerate() {
            for (ii, inst) in block.insts.iter().enumerate().rev() {
                let Some(def) = inst.def else { continue };
                if uses[def.0 as usize] == 0 && removable(&inst.op) && dead.insert((bi, ii)) {
                    count(op_uses(&inst.op), &mut uses, -1);
                    more = true;
                }
            }
        }
        if !more {
            // Phis that feed only each other (round a loop) are dead too,
            // though each has a use (M24).
            for (bi, ii) in dead_phi_webs(func, &dead) {
                if dead.insert((bi, ii)) {
                    count(op_uses(&func.blocks[bi].insts[ii].op), &mut uses, -1);
                    more = true;
                }
            }
        }
        if !more {
            break;
        }
    }
    if dead.is_empty() {
        return false;
    }
    for (bi, block) in func.blocks.iter_mut().enumerate() {
        let mut ii = 0;
        block.insts.retain(|_| {
            ii += 1;
            !dead.contains(&(bi, ii - 1))
        });
    }
    true
}

/// Phis not yet in `dead` that no live instruction or terminator reaches
/// through a chain of phis: marked from the real uses, as in a
/// mark-and-sweep dead-code pass (Cytron et al., "Efficiently Computing
/// Static Single Assignment Form and the Control Dependence Graph", 1991,
/// section 7.1).
fn dead_phi_webs(func: &Function, dead: &HashSet<(usize, usize)>) -> Vec<(usize, usize)> {
    let n = func.vreg_types.len();
    let mut phi_at: Vec<Option<(usize, usize)>> = vec![None; n];
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let (Op::Phi { .. }, Some(d)) = (&inst.op, inst.def) {
                if !dead.contains(&(bi, ii)) {
                    if let Some(slot) = phi_at.get_mut(d.0 as usize) {
                        *slot = Some((bi, ii));
                    }
                }
            }
        }
    }
    let mut live = vec![false; n];
    let mut work: Vec<usize> = Vec::new();
    let mark = |v: &Val, live: &mut Vec<bool>, work: &mut Vec<usize>| {
        if let Val::Reg(r) = v {
            let i = r.0 as usize;
            if phi_at.get(i).copied().flatten().is_some() && !live[i] {
                live[i] = true;
                work.push(i);
            }
        }
    };
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if matches!(inst.op, Op::Phi { .. }) || dead.contains(&(bi, ii)) {
                continue;
            }
            for v in op_uses(&inst.op) {
                mark(v, &mut live, &mut work);
            }
        }
        for v in term_uses(&block.term) {
            mark(v, &mut live, &mut work);
        }
    }
    while let Some(i) = work.pop() {
        if let Some((bi, ii)) = phi_at[i] {
            for v in op_uses(&func.blocks[bi].insts[ii].op) {
                mark(v, &mut live, &mut work);
            }
        }
    }
    let mut out: Vec<(usize, usize)> = phi_at
        .iter()
        .enumerate()
        .filter_map(|(i, at)| at.filter(|_| !live[i]))
        .collect();
    out.sort_unstable();
    out
}
