//! Loop-invariant code motion (docs/BACKEND_DESIGN.md, section 11,
//! milestone M13).
//!
//! A computation that does not change in a natural loop is moved to the
//! loop's preheader, as in Click, "Global Code Motion / Global Value
//! Numbering", PLDI 1995: the preheader is the shallowest legal
//! placement on the dominator tree for a value that must execute when
//! the loop is entered. Dominators and the natural loops built from
//! them follow Cooper, Harvey and Kennedy, "A Simple, Fast Dominance
//! Algorithm" (2001).
//!
//! Only a must-execute instruction is moved (its block dominates every
//! exiting block of the loop, so the instruction would have run when
//! the loop was entered). Loads, stores, calls, allocations and phis
//! stay where they are: a load needs alias information, and a phi is
//! already at a join. `-O0` does not run the pass.

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::verify::{dominates, dominators, op_uses, predecessors};

/// A natural loop: the header and the blocks that reach a back edge
/// into it without passing through the header.
struct Loop {
    header: BlockId,
    blocks: HashSet<BlockId>,
}

/// Hoist must-execute loop-invariant instructions to each loop's
/// preheader, innermost first. Returns whether anything moved.
pub fn run(func: &mut Function) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut loops = natural_loops(func, &preds, &idom);
    if loops.is_empty() {
        return false;
    }
    // Innermost first, so a value invariant in a nest rises one
    // preheader at a time.
    loops.sort_by_key(|l| l.blocks.len());
    let mut changed = false;
    for i in 0..loops.len() {
        if hoist_one(func, &idom, &mut loops, i) {
            changed = true;
        }
    }
    changed
}

fn natural_loops(func: &Function, preds: &[Vec<BlockId>], idom: &[Option<BlockId>]) -> Vec<Loop> {
    // Union loops that share a header (several back edges into one).
    let mut by_header: HashMap<BlockId, HashSet<BlockId>> = HashMap::new();
    for (index, block) in func.blocks.iter().enumerate() {
        let src = BlockId(index as u32);
        if idom[src.0 as usize].is_none() {
            continue;
        }
        for dest in block.term.successors() {
            if idom[dest.0 as usize].is_some() && dominates(idom, dest, src) {
                let body = by_header.entry(dest).or_insert_with(|| {
                    let mut s = HashSet::new();
                    s.insert(dest);
                    s
                });
                fill_loop(preds, dest, src, body);
            }
        }
    }
    by_header
        .into_iter()
        .map(|(header, blocks)| Loop { header, blocks })
        .collect()
}

fn fill_loop(preds: &[Vec<BlockId>], header: BlockId, tail: BlockId, body: &mut HashSet<BlockId>) {
    if !body.insert(tail) {
        return;
    }
    let mut stack = vec![tail];
    while let Some(b) = stack.pop() {
        if b == header {
            continue;
        }
        for &p in &preds[b.0 as usize] {
            if body.insert(p) {
                stack.push(p);
            }
        }
    }
}

fn hoist_one(func: &mut Function, idom: &[Option<BlockId>], loops: &mut [Loop], i: usize) -> bool {
    let header = loops[i].header;
    if loops[i].blocks.len() == 1 && !has_self_loop(func, header) {
        return false;
    }
    let lp = &loops[i];
    let exiting = exiting_blocks(func, lp);
    let mut def_of: HashMap<VReg, BlockId> = HashMap::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                def_of.insert(d, BlockId(bi as u32));
            }
        }
    }
    let mut hoist: Vec<(BlockId, usize)> = Vec::new();
    let mut moving: HashSet<VReg> = HashSet::new();
    let mut order: Vec<BlockId> = lp.blocks.iter().copied().collect();
    // A definition dominates its uses, so the header (which dominates
    // the body) is visited first, then the other blocks.
    order.sort_by_key(|b| if *b == lp.header { 0 } else { 1 + b.0 });
    for &b in &order {
        if !must_execute(idom, b, &exiting, lp.header) {
            continue;
        }
        for (idx, inst) in func.blocks[b.0 as usize].insts.iter().enumerate() {
            if !movable(&inst.op) {
                continue;
            }
            if !operands_invariant(&inst.op, &def_of, &lp.blocks, &moving) {
                continue;
            }
            if let Some(d) = inst.def {
                moving.insert(d);
            }
            hoist.push((b, idx));
        }
    }
    if hoist.is_empty() {
        return false;
    }
    // Insert a preheader only when there is something to move, so a
    // loop with no invariant computation keeps its original edges.
    let Some((pre, fresh)) = ensure_preheader(func, &loops[i]) else {
        return false;
    };
    if fresh {
        // The new preheader sits on the outer loop's path into this
        // header, so later (larger) loops that contain the header
        // must treat it as one of their blocks.
        for loop_j in loops.iter_mut().skip(i + 1) {
            if loop_j.blocks.contains(&header) {
                loop_j.blocks.insert(pre);
            }
        }
    }
    let mut taken: HashMap<BlockId, HashSet<usize>> = HashMap::new();
    let mut insts = Vec::new();
    for &(b, i) in &hoist {
        taken.entry(b).or_default().insert(i);
        insts.push(func.blocks[b.0 as usize].insts[i].clone());
    }
    for (b, drop) in &taken {
        let block = &mut func.blocks[b.0 as usize];
        let mut k = 0;
        block.insts.retain(|_| {
            let keep = !drop.contains(&k);
            k += 1;
            keep
        });
    }
    // Append after the preheader's existing instructions (just before
    // the branch). Inserting at the first non-phi would place a hoist
    // before a value the preheader itself defines, for example an
    // alloca that an invariant GEP uses.
    let pre_block = &mut func.blocks[pre.0 as usize];
    pre_block.insts.extend(insts);
    true
}

fn has_self_loop(func: &Function, header: BlockId) -> bool {
    func.blocks[header.0 as usize]
        .term
        .successors()
        .contains(&header)
}

fn exiting_blocks(func: &Function, lp: &Loop) -> Vec<BlockId> {
    lp.blocks
        .iter()
        .copied()
        .filter(|&b| {
            func.blocks[b.0 as usize]
                .term
                .successors()
                .iter()
                .any(|s| !lp.blocks.contains(s))
        })
        .collect()
}

/// A block must execute when the loop is entered if every way out of
/// the loop goes through it. In a loop with no exit, only the header
/// is treated as must-execute.
fn must_execute(
    idom: &[Option<BlockId>],
    b: BlockId,
    exiting: &[BlockId],
    header: BlockId,
) -> bool {
    if exiting.is_empty() {
        return b == header;
    }
    exiting.iter().all(|&n| dominates(idom, b, n))
}

fn movable(op: &Op) -> bool {
    match op {
        // An earlier instruction in the loop (a call that exits, say) may
        // be what keeps a division from running with a zero divisor, so
        // division and remainder move only by a constant that cannot
        // trap: nonzero, and for signed ops not -1 (INT_MIN / -1).
        Op::Bin { op, ty, b, .. }
            if matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem) =>
        {
            let Val::Int(d) = b else {
                return false;
            };
            let ones = match ty {
                Ty::Int(n) if *n < 128 => (1u128 << n) - 1,
                _ => u128::MAX,
            };
            *d != 0 && (matches!(op, BinOp::UDiv | BinOp::URem) || *d != ones)
        }
        Op::Bin { .. }
        | Op::FNeg { .. }
        | Op::ICmp { .. }
        | Op::FCmp { .. }
        | Op::Cast { .. }
        | Op::PtrOff { .. }
        | Op::PtrIndex { .. }
        | Op::Select { .. }
        | Op::ExtractValue { .. }
        | Op::InsertValue { .. } => true,
        Op::Load { .. }
        | Op::Store { .. }
        | Op::MemZero { .. }
        | Op::Alloca { .. }
        | Op::Phi { .. }
        | Op::Call { .. }
        | Op::AtomicRmw { .. }
        | Op::CmpXchg { .. }
        | Op::Fence { .. } => false,
    }
}

fn operands_invariant(
    op: &Op,
    def_of: &HashMap<VReg, BlockId>,
    loop_blocks: &HashSet<BlockId>,
    moving: &HashSet<VReg>,
) -> bool {
    op_uses(op).into_iter().all(|v| match v {
        Val::Reg(r) => moving.contains(r) || def_of.get(r).is_none_or(|b| !loop_blocks.contains(b)),
        Val::Undef | Val::Poison => false,
        _ => true,
    })
}

/// The unique outside predecessor if it already branches only to the
/// header, or a fresh preheader, or `None` when the header is reached
/// by an indirect branch from outside (the block address still points
/// at the header, so a rewritten destination list would be wrong).
/// The flag is `true` when a new block was inserted.
fn ensure_preheader(func: &mut Function, lp: &Loop) -> Option<(BlockId, bool)> {
    let preds = predecessors(func);
    let header = lp.header;
    let outside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| !lp.blocks.contains(p))
        .collect();
    if outside.is_empty() {
        return None;
    }
    if outside
        .iter()
        .any(|&p| matches!(func.blocks[p.0 as usize].term, Term::IndirectBr { .. }))
    {
        return None;
    }
    if outside.len() == 1 {
        let p = outside[0];
        let succs = func.blocks[p.0 as usize].term.successors();
        if succs.iter().all(|s| *s == header) {
            return Some((p, false));
        }
    }
    let name = fresh_name(
        func,
        &format!("{}.pre", func.blocks[header.0 as usize].name),
    );
    let pre = BlockId(func.blocks.len() as u32);
    let mut pre_phis: Vec<Inst> = Vec::new();
    let mut new_types: Vec<Ty> = Vec::new();
    let n_insts = func.blocks[header.0 as usize].insts.len();
    for i in 0..n_insts {
        let ty = match &func.blocks[header.0 as usize].insts[i].op {
            Op::Phi { ty, .. } => ty.clone(),
            _ => break,
        };
        let incoming: Vec<(Val, BlockId)> = match &mut func.blocks[header.0 as usize].insts[i].op {
            Op::Phi { incoming, .. } => std::mem::take(incoming),
            _ => break,
        };
        let mut from_out = Vec::new();
        let mut from_in = Vec::new();
        for (v, b) in incoming {
            if lp.blocks.contains(&b) {
                from_in.push((v, b));
            } else {
                from_out.push((v, b));
            }
        }
        let val = if from_out.is_empty() {
            Val::Undef
        } else if from_out.iter().all(|(v, _)| *v == from_out[0].0) {
            from_out[0].0.clone()
        } else {
            let r = VReg((func.vreg_types.len() + new_types.len()) as u32);
            new_types.push(ty.clone());
            pre_phis.push(Inst {
                def: Some(r),
                op: Op::Phi {
                    ty,
                    incoming: from_out,
                },
            });
            Val::Reg(r)
        };
        from_in.insert(0, (val, pre));
        if let Op::Phi { incoming, .. } = &mut func.blocks[header.0 as usize].insts[i].op {
            *incoming = from_in;
        }
    }
    func.vreg_types.extend(new_types);
    func.blocks.push(Block {
        name,
        insts: pre_phis,
        term: Term::Br(header),
    });
    for p in outside {
        retarget(&mut func.blocks[p.0 as usize].term, header, pre);
    }
    Some((pre, true))
}

fn retarget(term: &mut Term, from: BlockId, to: BlockId) {
    match term {
        Term::Br(b) if *b == from => *b = to,
        Term::CondBr(_, a, b) => {
            if *a == from {
                *a = to;
            }
            if *b == from {
                *b = to;
            }
        }
        Term::Switch { default, cases, .. } => {
            if *default == from {
                *default = to;
            }
            for (_, dest) in cases {
                if *dest == from {
                    *dest = to;
                }
            }
        }
        Term::IndirectBr { dests, .. } => {
            for dest in dests {
                if *dest == from {
                    *dest = to;
                }
            }
        }
        _ => {}
    }
}

fn fresh_name(func: &Function, hint: &str) -> String {
    if func.blocks.iter().all(|b| b.name != hint) {
        return hint.to_string();
    }
    let mut i = 1u32;
    loop {
        let name = format!("{hint}.{i}");
        if func.blocks.iter().all(|b| b.name != name) {
            return name;
        }
        i += 1;
    }
}
