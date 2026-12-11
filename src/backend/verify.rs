//! Check the SSA rules BIR relies on (docs/BACKEND_DESIGN.md, section 4).
//!
//! In every reachable block each register use must be dominated by its
//! definition, phis come first and name exactly the block's
//! predecessors, and the entry block has no predecessors. Dominators are
//! computed with the iterative algorithm of Cooper, Harvey and Kennedy,
//! "A Simple, Fast Dominance Algorithm" (2001).

use std::collections::BTreeSet;

use super::bir::*;

pub fn verify_module(module: &Module) -> Result<(), String> {
    for func in &module.funcs {
        if !func.is_declaration() {
            verify_function(func).map_err(|e| format!("@{}: {e}", func.name))?;
        }
    }
    Ok(())
}

/// Call `f` on every operand an operation reads, in the order
/// [`op_uses`] lists them. Visiting avoids the allocation that building
/// the list costs on every instruction of a large function (M18).
pub fn for_each_op_use<'a>(op: &'a Op, f: &mut impl FnMut(&'a Val)) {
    match op {
        Op::Bin { a, b, .. } | Op::ICmp { a, b, .. } | Op::FCmp { a, b, .. } => {
            f(a);
            f(b);
        }
        Op::FNeg { a, .. } | Op::Cast { a, .. } => f(a),
        Op::Load { ptr, .. } | Op::MemZero { ptr, .. } => f(ptr),
        Op::Store { val, ptr, .. } => {
            f(val);
            f(ptr);
        }
        Op::Alloca { count, .. } => {
            if let Some((_, v)) = count {
                f(v);
            }
        }
        Op::PtrOff { base, .. } => f(base),
        Op::PtrIndex { base, index, .. } => {
            f(base);
            f(index);
        }
        Op::Phi { incoming, .. } => incoming.iter().for_each(|(v, _)| f(v)),
        Op::Select { cond, a, b, .. } => {
            f(cond);
            f(a);
            f(b);
        }
        Op::Call { callee, args, .. } => {
            args.iter().for_each(|(_, _, v)| f(v));
            if let Callee::Indirect(v) = callee {
                f(v);
            }
        }
        Op::ExtractValue { agg, .. } => f(agg),
        Op::InsertValue { agg, val, .. } => {
            f(agg);
            f(val);
        }
        Op::AtomicRmw { ptr, val, .. } => {
            f(ptr);
            f(val);
        }
        Op::CmpXchg {
            ptr, expected, new, ..
        } => {
            f(ptr);
            f(expected);
            f(new);
        }
        Op::Fence { .. } => {}
    }
}

/// Every register an operation reads.
pub fn op_uses(op: &Op) -> Vec<&Val> {
    let mut out = Vec::new();
    for_each_op_use(op, &mut |v| out.push(v));
    out
}

/// Call `f` on the terminator's operands, in the order [`term_uses`]
/// lists them.
pub fn for_each_term_use<'a>(term: &'a Term, f: &mut impl FnMut(&'a Val)) {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => f(v),
        Term::Switch { val, .. } => f(val),
        Term::IndirectBr { addr, .. } => f(addr),
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => {}
    }
}

/// Call `f` on what [`term_and_edge_uses`] lists, without building it.
pub fn for_each_term_and_edge_use<'a>(
    func: &'a Function,
    here: BlockId,
    term: &'a Term,
    f: &mut impl FnMut(&'a Val),
) {
    for_each_term_use(term, f);
    for to in term.successors() {
        for inst in &func.blocks[to.0 as usize].insts {
            if let Op::Phi { incoming, .. } = &inst.op {
                incoming
                    .iter()
                    .filter(|(_, b)| *b == here)
                    .for_each(|(v, _)| f(v));
            }
        }
    }
}

pub fn term_uses(term: &Term) -> Vec<&Val> {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => vec![v],
        Term::Switch { val, .. } => vec![val],
        Term::IndirectBr { addr, .. } => vec![addr],
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => Vec::new(),
    }
}

/// The terminator's own operands plus each successor phi operand that
/// arrives on an edge from `here`. Instruction selection materialises
/// those phi uses at the predecessor's terminator (including a TLS
/// lookup into `%rdi`), so a clobber scan must see them there too.
pub fn term_and_edge_uses<'a>(func: &'a Function, here: BlockId, term: &'a Term) -> Vec<&'a Val> {
    let mut uses: Vec<&Val> = term_uses(term);
    for to in term.successors() {
        for inst in &func.blocks[to.0 as usize].insts {
            if let Op::Phi { incoming, .. } = &inst.op {
                uses.extend(incoming.iter().filter(|(_, b)| *b == here).map(|(v, _)| v));
            }
        }
    }
    uses
}

/// Predecessor lists, in block order.
pub fn predecessors(func: &Function) -> Vec<Vec<BlockId>> {
    let mut preds = vec![Vec::new(); func.blocks.len()];
    for (index, block) in func.blocks.iter().enumerate() {
        for succ in block.term.successors() {
            // Blocks are visited in index order, so a repeated edge from
            // this block is the last entry: no scan of the whole list (a
            // join with n predecessors would make that quadratic).
            let list: &mut Vec<BlockId> = &mut preds[succ.0 as usize];
            if list.last() != Some(&BlockId(index as u32)) {
                list.push(BlockId(index as u32));
            }
        }
    }
    preds
}

/// Reverse postorder of the blocks reachable from the entry.
pub fn reverse_postorder(func: &Function) -> Vec<BlockId> {
    let n = func.blocks.len();
    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    // Each frame owns its successor list, built once when the block is
    // entered: rebuilding it per step made a block with k successors
    // cost O(k^2), which a wide switch turns into a quadratic walk.
    let mut stack: Vec<(BlockId, Vec<BlockId>, usize)> =
        vec![(BlockId(0), func.blocks[0].term.successors(), 0)];
    seen[0] = true;
    while let Some(top) = stack.last_mut() {
        if top.2 < top.1.len() {
            let succ = top.1[top.2];
            top.2 += 1;
            if !seen[succ.0 as usize] {
                seen[succ.0 as usize] = true;
                let succs = func.blocks[succ.0 as usize].term.successors();
                stack.push((succ, succs, 0));
            }
        } else {
            order.push(top.0);
            stack.pop();
        }
    }
    order.reverse();
    order
}

/// Immediate dominators: `idom[b]` for every reachable block (the entry
/// is its own), `None` for unreachable ones.
pub fn dominators(func: &Function, preds: &[Vec<BlockId>]) -> Vec<Option<BlockId>> {
    let rpo = reverse_postorder(func);
    let mut number = vec![usize::MAX; func.blocks.len()];
    for (i, b) in rpo.iter().enumerate() {
        number[b.0 as usize] = i;
    }
    let mut idom: Vec<Option<BlockId>> = vec![None; func.blocks.len()];
    idom[0] = Some(BlockId(0));
    let intersect = |idom: &[Option<BlockId>], mut a: BlockId, mut b: BlockId| {
        while a != b {
            while number[a.0 as usize] > number[b.0 as usize] {
                a = idom[a.0 as usize].expect("processed");
            }
            while number[b.0 as usize] > number[a.0 as usize] {
                b = idom[b.0 as usize].expect("processed");
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new: Option<BlockId> = None;
            for &p in &preds[b.0 as usize] {
                if idom[p.0 as usize].is_none() {
                    continue;
                }
                new = Some(match new {
                    None => p,
                    Some(cur) => intersect(&idom, p, cur),
                });
            }
            if new != idom[b.0 as usize] {
                idom[b.0 as usize] = new;
                changed = true;
            }
        }
    }
    idom
}

pub(super) fn dominates(idom: &[Option<BlockId>], a: BlockId, mut b: BlockId) -> bool {
    loop {
        if a == b {
            return true;
        }
        match idom[b.0 as usize] {
            Some(up) if up != b => b = up,
            _ => return false,
        }
    }
}

pub fn verify_function(func: &Function) -> Result<(), String> {
    let n = func.blocks.len();
    let preds = predecessors(func);
    if !preds[0].is_empty() {
        return Err("the entry block has predecessors".into());
    }
    let idom = dominators(func, &preds);
    // Where each register is defined: (block, position); parameters are
    // at position 0 of the entry with `None`.
    let mut def_at: Vec<Option<(BlockId, Option<usize>)>> = vec![None; func.vreg_types.len()];
    for param in &func.params {
        def_at[param.reg.0 as usize] = Some((BlockId(0), None));
    }
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Some(reg) = inst.def {
                if def_at[reg.0 as usize].is_some() {
                    return Err(format!("{reg} defined twice"));
                }
                if func.vreg_types[reg.0 as usize] == Ty::Void {
                    return Err(format!("{reg} has no type"));
                }
                def_at[reg.0 as usize] = Some((BlockId(bi as u32), Some(ii)));
            }
        }
    }
    let check = |val: &Val, block: BlockId, pos: usize| -> Result<(), String> {
        let Val::Reg(reg) = val else { return Ok(()) };
        let Some((def_block, def_pos)) = def_at.get(reg.0 as usize).copied().flatten() else {
            return Err(format!("{reg} is used but never defined"));
        };
        let ok = if def_block == block {
            def_pos.is_none_or(|d| d < pos)
        } else {
            dominates(&idom, def_block, block)
        };
        if ok {
            Ok(())
        } else {
            Err(format!(
                "{reg} used in block '{}' is not dominated by its definition",
                func.blocks[block.0 as usize].name
            ))
        }
    };
    for (bi, block) in func.blocks.iter().enumerate() {
        let id = BlockId(bi as u32);
        if idom[bi].is_none() {
            continue;
        }
        let mut phis_done = false;
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Op::Phi { incoming, .. } = &inst.op {
                if phis_done {
                    return Err(format!("phi after other instructions in '{}'", block.name));
                }
                let from: BTreeSet<BlockId> = incoming.iter().map(|(_, b)| *b).collect();
                let want: BTreeSet<BlockId> = preds[bi].iter().copied().collect();
                if from != want {
                    return Err(format!(
                        "phi in '{}' does not list exactly its predecessors",
                        block.name
                    ));
                }
                for (val, pred) in incoming {
                    if (pred.0 as usize) < n && idom[pred.0 as usize].is_some() {
                        let end = func.blocks[pred.0 as usize].insts.len();
                        check(val, *pred, end)?;
                    }
                }
            } else {
                phis_done = true;
                for val in op_uses(&inst.op) {
                    check(val, id, ii)?;
                }
            }
        }
        for val in term_uses(&block.term) {
            check(val, id, block.insts.len())?;
        }
    }
    Ok(())
}
