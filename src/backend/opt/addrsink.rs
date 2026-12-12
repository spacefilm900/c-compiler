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
//! any same-block address (no `lea` is emitted for it).
//!
//! Register pressure: where the base is newly live (on a path from `p`
//! to a rewritten use) `p` was live before, and afterwards `p` is live
//! only within its own block. A pointer is rewritten only when, for every
//! later block that uses it, (1) that block reads the base itself
//! ([`block_reads`]), so the base is already live into it and on every
//! path from `p` to it, and the copy lengthens the base's range only
//! inside that block; and (2) the blocks between the definition and that
//! block form a small acyclic region ([`acyclic_region`]), so no copy
//! lands in a loop that `p` was outside; and (3) every loop whose header
//! lies between the base's definition and its last use in reverse
//! postorder reads the base. Without rules (1) and (3), a base
//! with more uses kept a register across a loop it is not used in (measured: zlib
//! `longest_match` +4% instructions). The copy computes the same value as `p`: the
//! base is an SSA value whose definition dominates `p`, which dominates
//! the use (LLVM LangRef, "SSA" / `getelementptr` semantics).
//! Runs at `-O1` only, after the other BIR passes.

use std::collections::HashMap;

use super::super::bir::*;
use super::super::regalloc::cost::natural_loops;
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

/// Most blocks [`acyclic_region`] looks at for one use, so the pass stays
/// linear in the size of the function.
const REGION_LIMIT: usize = 32;

/// Largest loop body searched for a read of a base; a larger loop counts
/// as not reading it (the copy is refused).
const LOOP_BODY_LIMIT: usize = 256;

/// Most blocks walked to find where a base is live; beyond it the base
/// counts as crossing a loop that does not read it.
const LIVE_LIMIT: usize = 4096;

/// Whether the blocks on paths from `def` to `used` (found walking
/// predecessors back from `used` and stopping at `def`, which dominates it)
/// form an acyclic region of at most [`REGION_LIMIT`] blocks: no edge walked
/// is a retreating edge in reverse postorder, so no loop lies between the
/// two. In such a region the copy's base is live exactly where the
/// pointer was (every path from `def` to the use), and the use runs at most
/// once per run of `def`, so no loop-invariant address moves into a loop.
fn acyclic_region(preds: &[Vec<BlockId>], rpo: &[u32], def: usize, used: usize) -> bool {
    let mut seen = vec![used];
    let mut work = vec![used];
    while let Some(b) = work.pop() {
        if b == def {
            continue;
        }
        if rpo[b] == u32::MAX {
            return false;
        }
        for p in &preds[b] {
            let p = p.0 as usize;
            if rpo[p] == u32::MAX || rpo[p] >= rpo[b] {
                return false;
            }
            if !seen.contains(&p) {
                if seen.len() == REGION_LIMIT {
                    return false;
                }
                seen.push(p);
                work.push(p);
            }
        }
    }
    true
}

/// Whether an instruction of `block` other than a phi, or its terminator,
/// reads `v`: then `v` is live into the block already, and a copy there
/// lengthens its live range only inside the block.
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
    let preds = predecessors(func);
    let mut rpo = vec![u32::MAX; func.blocks.len()];
    for (i, b) in reverse_postorder(func).iter().enumerate() {
        rpo[b.0 as usize] = i as u32;
    }
    // Loop headers (the target of a retreating edge in reverse postorder)
    // counted by position, and the span of each value from its
    // definition to its last use in that order.
    let nb = func.blocks.len();
    let mut headers_before = vec![0u32; nb + 1];
    {
        let mut is_header = vec![false; nb];
        for (b, ps) in preds.iter().enumerate() {
            if rpo[b] != u32::MAX && ps.iter().any(|p| rpo[p.0 as usize] >= rpo[b]) {
                is_header[rpo[b] as usize] = true;
            }
        }
        for i in 0..nb {
            headers_before[i + 1] = headers_before[i] + u32::from(is_header[i]);
        }
    }
    let mut span: Vec<(u32, u32)> = vec![(0, 0); nv];
    for (b, block) in func.blocks.iter().enumerate() {
        let at = rpo[b];
        if at == u32::MAX {
            continue;
        }
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if let Some(sp) = span.get_mut(d.0 as usize) {
                    sp.0 = at;
                }
            }
            if !matches!(inst.op, Op::Phi { .. }) {
                for_each_op_use(&inst.op, &mut |x| {
                    if let Val::Reg(r) = x {
                        if let Some(sp) = span.get_mut(r.0 as usize) {
                            sp.1 = sp.1.max(at);
                        }
                    }
                });
            }
        }
        for_each_term_use(&block.term, &mut |x| {
            if let Val::Reg(r) = x {
                if let Some(sp) = span.get_mut(r.0 as usize) {
                    sp.1 = sp.1.max(at);
                }
            }
        });
    }
    // A base is left alone when a loop between its definition and its
    // last use (a header inside its span) does not read it: its uses would
    // grow, the allocator would then rather keep it in a register for its
    // whole range, that loop included, and values used in the loop would
    // lose theirs (zlib `longest_match`). A loop that reads the base needs
    // it in a register anyway.
    let mut header_at = vec![usize::MAX; nb];
    for (b, &at) in rpo.iter().enumerate() {
        if at != u32::MAX && headers_before[at as usize + 1] > headers_before[at as usize] {
            header_at[at as usize] = b;
        }
    }
    let loops: HashMap<usize, Vec<usize>> = natural_loops(func)
        .into_iter()
        .map(|l| (l.header, l.body))
        .collect();
    // Blocks that read each base (non-phi uses and terminators; a phi use
    // counts at the end of its incoming block), and each value's
    // defining block.
    let mut def_block: Vec<usize> = vec![0; nv];
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if let Some(slot) = def_block.get_mut(d.0 as usize) {
                    *slot = b;
                }
            }
        }
    }
    let bases: std::collections::HashSet<VReg> = later.keys().map(|r| cand[r].1).collect();
    let mut live_ends: HashMap<VReg, Vec<usize>> = HashMap::new();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let mut note = |x: &Val, at: usize| {
                if let Val::Reg(r) = x {
                    if bases.contains(r) {
                        live_ends.entry(*r).or_default().push(at);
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
                    live_ends.entry(*r).or_default().push(b);
                }
            }
        });
    }
    let mode = std::env::var("HCC_ADDRSINK").unwrap_or_default();
    if mode.starts_with("freq") {
        // The copies read the base in each later use block.
        for (r, blocks) in &later {
            live_ends
                .entry(cand[r].1)
                .or_default()
                .extend(blocks.iter().copied());
        }
    }
    let freq = super::super::regalloc::cost::block_freqs(
        func,
        &super::super::regalloc::cost::loop_depths(func),
    );
    let mut memo: HashMap<VReg, bool> = HashMap::new();
    let mut crosses_idle_loop = |v: VReg| {
        if let Some(&known) = memo.get(&v) {
            return known;
        }
        // Blocks where v is live on entry: walk predecessors back from
        // every block that reads it, stopping at its definition.
        let d = def_block.get(v.0 as usize).copied().unwrap_or(0);
        let mut live_in = vec![false; nb];
        let mut work: Vec<usize> = Vec::new();
        let mut count = 0usize;
        let mut refuse = false;
        for &b in live_ends.get(&v).map(|x| &x[..]).unwrap_or(&[]) {
            if b != d && !live_in[b] {
                live_in[b] = true;
                work.push(b);
            }
        }
        while let Some(b) = work.pop() {
            count += 1;
            if count > LIVE_LIMIT {
                refuse = true;
                break;
            }
            for p in &preds[b] {
                let p = p.0 as usize;
                if p != d && !live_in[p] {
                    live_in[p] = true;
                    work.push(p);
                }
            }
        }
        if !refuse {
            for (h, &live) in live_in.iter().enumerate() {
                if !live
                    || rpo[h] == u32::MAX
                    || !preds[h].iter().any(|p| rpo[p.0 as usize] >= rpo[h])
                {
                    continue;
                }
                let reads = loops.get(&h).is_some_and(|body| {
                    body.len() <= LOOP_BODY_LIMIT
                        && body.iter().any(|&b| block_reads(&func.blocks[b], v))
                });
                if !reads {
                    refuse = true;
                    break;
                }
            }
        }
        memo.insert(v, refuse);
        refuse
    };
    let mut memo2: HashMap<VReg, bool> = HashMap::new();
    let mut spans_loop = |v: VReg| {
        if let Some(&known) = memo2.get(&v) {
            return known;
        }
        let (lo, hi) = span.get(v.0 as usize).copied().unwrap_or((0, u32::MAX - 1));
        let hi = (hi as usize).min(nb.saturating_sub(1));
        let lo = lo as usize;
        let mut refuse = false;
        if lo < hi && headers_before[hi + 1] > headers_before[lo + 1] {
            for &h in &header_at[lo + 1..=hi] {
                if h == usize::MAX {
                    continue;
                }
                let reads = loops.get(&h).is_some_and(|body| {
                    body.len() <= LOOP_BODY_LIMIT
                        && body.iter().any(|&b| block_reads(&func.blocks[b], v))
                });
                if !reads {
                    refuse = true;
                    break;
                }
            }
        }
        memo2.insert(v, refuse);
        refuse
    };
    // A pointer is rewritten only if every later block that uses it
    // qualifies, so that afterwards it is live only in its own block.
    let mut order: Vec<(VReg, usize)> = Vec::new();
    let mut keys: Vec<&VReg> = later.keys().collect();
    keys.sort();
    for r in keys {
        let (db, _, _) = cand[r];
        let (_, base, _) = cand[r];
        let refuse = match mode.as_str() {
            "span" | "span-norule1" => spans_loop(base),
            "none" | "none-norule1" | "freq" => false,
            _ => crosses_idle_loop(base),
        };
        if refuse {
            continue;
        }
        let rule1 = !mode.ends_with("norule1");
        if later[r].iter().all(|&b| {
            if mode.starts_with("freq") {
                freq.get(b).copied().unwrap_or(u64::MAX) <= freq.get(db).copied().unwrap_or(0)
            } else {
                (!rule1 || block_reads(&func.blocks[b], base))
                    && acyclic_region(&preds, &rpo, db, b)
            }
        }) {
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
