//! M34: constant-offset addresses next to their uses in later blocks.
//!
//! A pointer `p = base + c` (`PtrOff` with a register base) whose every
//! use is the address of a plain load or store is folded into those
//! accesses as `c(%base)` when they are in its own block
//! ([`super::super::addr`], M12/M33). A use in a later block could not
//! fold: the base's register is only known to hold the base where the
//! base is live, and the base's live range ends at its last use, so the
//! allocator may give its register to another value before the later
//! block. This pass gives each later block that uses `p` its own copy
//! `p' = base + c`, placed just before the block's first use, and makes
//! that block's uses read `p'`. The copy reads `base`, so liveness keeps the
//! base in its register up to that point, and the copy then folds like
//! any same-block address (no `lea` is emitted for it). The copy computes
//! the same value as `p`: the base is an SSA value whose definition
//! dominates `p`, which dominates the use (LLVM LangRef, SSA form and
//! `getelementptr`).
//!
//! A pointer is rewritten only when all its later use blocks qualify, so
//! that afterwards it is live only in its own block, and only when:
//!
//! 1. every later use block runs at most as often as the pointer's block
//!    by static frequency ([`crate::backend::regalloc::cost::block_freqs`]):
//!    no loop-invariant address is moved back into its loop, and a copy
//!    that does not fold costs no more often than the original `lea`;
//! 2. after the copies, the base is live on entry to no loop that does not
//!    read it ([`idle_loop_crossed`]). A copy makes the base live up to it;
//!    and with more (folded) uses, linear scan prefers to keep the base in
//!    a register over its whole interval, including a loop that never
//!    reads it, where the loop's own values then lose theirs. Without this
//!    rule zlib's `longest_match` ran 3% to 7% more instructions.
//!
//! Runs at `-O1` only (when the register allocator is on), after the other
//! BIR passes; see docs/BACKEND_PROFILE_M34.md for the measurements.

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::regalloc::cost::{block_freqs, loop_depths, natural_loops};
use super::super::verify::{
    for_each_op_use, for_each_term_and_edge_use, for_each_term_use, predecessors, reverse_postorder,
};

/// Whether `op` uses `v` only as the address of a plain (non-atomic) load
/// or store, and not as the stored value.
fn address_only(op: &Op, v: VReg) -> bool {
    let is_v = |x: &Val| matches!(x, Val::Reg(r) if *r == v);
    match op {
        Op::Load { ptr, atomic, .. } => is_v(ptr) && atomic.is_none(),
        Op::Store {
            val, ptr, atomic, ..
        } => is_v(ptr) && !is_v(val) && atomic.is_none(),
        _ => false,
    }
}

/// Largest loop body searched for a read of a base; a larger loop counts
/// as not reading it (the copy is refused).
const LOOP_BODY_LIMIT: usize = 256;

/// Most blocks walked to find where a base is live; beyond it the base
/// counts as crossing a loop that does not read it.
const LIVE_LIMIT: usize = 4096;

/// Whether an instruction of `block` other than a phi, or its terminator,
/// reads `v`.
fn block_reads(block: &Block, v: VReg) -> bool {
    let mut hit = false;
    let mut look = |x: &Val| hit |= matches!(x, Val::Reg(r) if *r == v);
    for inst in &block.insts {
        if !matches!(inst.op, Op::Phi { .. }) {
            for_each_op_use(&inst.op, &mut look);
        }
    }
    for_each_term_use(&block.term, &mut look);
    hit
}

/// Whether `v`, defined in block `def` and read at the end of the blocks
/// `ends` (its uses, a phi use counted in the incoming block, and the
/// blocks that will hold copies), is live on entry to a loop header whose
/// natural loop does not read it. The live-in blocks are found by walking
/// predecessors back from `ends`, stopping at `def` (which dominates every
/// use, so `v` is never live into it). A walk longer than [`LIVE_LIMIT`]
/// blocks, or a loop larger than [`LOOP_BODY_LIMIT`], counts as crossing.
fn idle_loop_crossed(
    func: &Function,
    preds: &[Vec<BlockId>],
    headers: &[bool],
    loops: &HashMap<usize, Vec<usize>>,
    v: VReg,
    def: usize,
    ends: &[usize],
) -> bool {
    let mut live_in = vec![false; func.blocks.len()];
    let mut work: Vec<usize> = Vec::new();
    for &b in ends {
        if b != def && !live_in[b] {
            live_in[b] = true;
            work.push(b);
        }
    }
    let mut walked = 0usize;
    while let Some(b) = work.pop() {
        walked += 1;
        if walked > LIVE_LIMIT {
            return true;
        }
        for p in &preds[b] {
            let p = p.0 as usize;
            if p != def && !live_in[p] {
                live_in[p] = true;
                work.push(p);
            }
        }
    }
    live_in.iter().enumerate().any(|(h, &live)| {
        live && headers[h]
            && !loops.get(&h).is_some_and(|body| {
                body.len() <= LOOP_BODY_LIMIT
                    && body.iter().any(|&b| block_reads(&func.blocks[b], v))
            })
    })
}

/// Rewrite the function; returns whether anything changed.
pub fn run(func: &mut Function) -> bool {
    let nv = func.vreg_types.len();
    // Candidate pointers: defining block, base register, offset.
    let mut cand: HashMap<VReg, (usize, VReg, i64)> = HashMap::new();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let (
                Some(d),
                Op::PtrOff {
                    base: Val::Reg(r),
                    offset,
                },
            ) = (inst.def, &inst.op)
            {
                if (d.0 as usize) < nv {
                    cand.insert(d, (b, *r, *offset));
                }
            }
        }
    }
    if cand.is_empty() {
        return false;
    }
    // Drop every candidate with a use other than a load or store address
    // (phis, terminators, other instructions), and note its use blocks.
    let mut bad: Vec<bool> = vec![false; nv];
    let mut later: HashMap<VReg, Vec<usize>> = HashMap::new();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let mut seen: Vec<VReg> = Vec::new();
            for_each_op_use(&inst.op, &mut |x| {
                if let Val::Reg(r) = x {
                    if cand.contains_key(r) {
                        seen.push(*r);
                    }
                }
            });
            for r in seen {
                if matches!(inst.op, Op::Phi { .. }) || !address_only(&inst.op, r) {
                    bad[r.0 as usize] = true;
                } else if cand[&r].0 != b {
                    let list = later.entry(r).or_default();
                    if !list.contains(&b) {
                        list.push(b);
                    }
                }
            }
        }
        for_each_term_and_edge_use(func, BlockId(b as u32), &block.term, &mut |x| {
            if let Val::Reg(r) = x {
                if let Some(slot) = bad.get_mut(r.0 as usize) {
                    *slot = true;
                }
            }
        });
    }
    later.retain(|r, _| !bad[r.0 as usize]);
    if later.is_empty() {
        return false;
    }
    let preds = predecessors(func);
    let nb = func.blocks.len();
    // Loop headers: targets of a retreating edge in reverse postorder.
    let mut rpo = vec![u32::MAX; nb];
    for (i, b) in reverse_postorder(func).iter().enumerate() {
        rpo[b.0 as usize] = i as u32;
    }
    let headers: Vec<bool> = (0..nb)
        .map(|h| rpo[h] != u32::MAX && preds[h].iter().any(|p| rpo[p.0 as usize] >= rpo[h]))
        .collect();
    let loops: HashMap<usize, Vec<usize>> = natural_loops(func)
        .into_iter()
        .map(|l| (l.header, l.body))
        .collect();
    let freq = block_freqs(func, &loop_depths(func));
    // For each base: its defining block, and the blocks at whose end it is
    // read (its uses, phi uses in the incoming block, and the use blocks
    // of its pointers, where the copies will read it).
    let bases: HashSet<VReg> = later.keys().map(|r| cand[r].1).collect();
    let mut def_block: HashMap<VReg, usize> = HashMap::new();
    let mut ends: HashMap<VReg, Vec<usize>> = HashMap::new();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if bases.contains(&d) {
                    def_block.insert(d, b);
                }
            }
            let mut note = |x: &Val, at: usize| {
                if let Val::Reg(r) = x {
                    if bases.contains(r) {
                        ends.entry(*r).or_default().push(at);
                    }
                }
            };
            if let Op::Phi { incoming, .. } = &inst.op {
                for (x, from) in incoming {
                    note(x, from.0 as usize);
                }
            } else {
                for_each_op_use(&inst.op, &mut |x| note(x, b));
            }
        }
        for_each_term_use(&block.term, &mut |x| {
            if let Val::Reg(r) = x {
                if bases.contains(r) {
                    ends.entry(*r).or_default().push(b);
                }
            }
        });
    }
    for (r, blocks) in &later {
        ends.entry(cand[r].1)
            .or_default()
            .extend(blocks.iter().copied());
    }
    let mut crossed: HashMap<VReg, bool> = HashMap::new();
    let mut order: Vec<(VReg, usize)> = Vec::new();
    let mut keys: Vec<&VReg> = later.keys().collect();
    keys.sort();
    for r in keys {
        let (db, base, _) = cand[r];
        let colder = |b: &usize| {
            freq.get(*b).copied().unwrap_or(u64::MAX) <= freq.get(db).copied().unwrap_or(0)
        };
        if !later[r].iter().all(colder) {
            continue;
        }
        // A parameter has no defining instruction: it is defined on entry.
        let d = def_block.get(&base).copied().unwrap_or(0);
        let idle = *crossed.entry(base).or_insert_with(|| {
            let e = ends.get(&base).map(|x| &x[..]).unwrap_or(&[]);
            idle_loop_crossed(func, &preds, &headers, &loops, base, d, e)
        });
        if !idle {
            order.extend(later[r].iter().map(|&b| (*r, b)));
        }
    }
    if order.is_empty() {
        return false;
    }
    for (r, b) in order {
        let (_, base, offset) = cand[&r];
        let copy = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(Ty::Ptr);
        let insts = &mut func.blocks[b].insts;
        let mut first = None;
        for (i, inst) in insts.iter_mut().enumerate() {
            if !address_only(&inst.op, r) {
                continue;
            }
            first.get_or_insert(i);
            match &mut inst.op {
                Op::Load { ptr, .. } | Op::Store { ptr, .. } => *ptr = Val::Reg(copy),
                _ => unreachable!("address_only checked the op"),
            }
        }
        let at = first.expect("the block uses the pointer");
        insts.insert(
            at,
            Inst {
                def: Some(copy),
                op: Op::PtrOff {
                    base: Val::Reg(base),
                    offset,
                },
            },
        );
    }
    true
}
