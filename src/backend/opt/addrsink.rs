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
//!    by static frequency ([`crate::backend::regalloc::cost::block_freqs`]),
//!    so a copy that does not fold costs no more often than the original
//!    `lea`; or
//! 2. (M35) every natural loop that holds the use block but not the
//!    pointer's block reads the base itself. The base is then live through
//!    that loop anyway, so the folded copy costs neither an instruction nor
//!    a register there, and the pointer no longer holds a register across
//!    the loop. In zlib's `longest_match` this keeps `&s->window` out of a
//!    frame slot that M34 reloaded on every pass of the match loop.
//!
//! M34 also refused a base that the copies would keep live into a loop that
//! does not read it (zlib ran 3% to 7% more instructions without that rule).
//! With rule 2 the pointer itself stops competing for a register in such
//! loops, and M35 measured fewer instructions on the six benchmark programs
//! without the old rule, so it is gone (docs/BACKEND_PROFILE_M35.md).
//!
//! Runs at `-O1` only (when the register allocator is on), after the other
//! BIR passes; see docs/BACKEND_PROFILE_M34.md and
//! docs/BACKEND_PROFILE_M35.md for the measurements.

use std::collections::HashMap;

use super::super::bir::*;
use super::super::regalloc::cost::{block_freqs, loop_depths, natural_loops};
use super::super::verify::{for_each_op_use, for_each_term_and_edge_use, for_each_term_use};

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
    let loops: HashMap<usize, Vec<usize>> = natural_loops(func)
        .into_iter()
        .map(|l| (l.header, l.body))
        .collect();
    let freq = block_freqs(func, &loop_depths(func));
    let mut order: Vec<(VReg, usize)> = Vec::new();
    let mut keys: Vec<&VReg> = later.keys().collect();
    keys.sort();
    for r in keys {
        let (db, base, _) = cand[r];
        let colder = |b: &usize| {
            freq.get(*b).copied().unwrap_or(u64::MAX) <= freq.get(db).copied().unwrap_or(0)
        };
        // M35: a hotter use block is fine when the base is read anyway in
        // every loop that holds the use block but not the pointer's block:
        // the base is then live through those loops already, and the copy
        // folds into its uses.
        let busy = |b: &usize| {
            loops.iter().all(|(_, body)| {
                !body.contains(b)
                    || body.contains(&db)
                    || (body.len() <= LOOP_BODY_LIMIT
                        && body.iter().any(|&x| block_reads(&func.blocks[x], base)))
            })
        };
        if later[r].iter().all(|b| colder(b) || busy(b)) {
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
