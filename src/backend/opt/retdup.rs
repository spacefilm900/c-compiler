//! Return duplication (milestone M28, `-O1` only).
//!
//! A block that only merges return values (its instructions are `phi`s
//! that nothing but its `ret` reads) is copied into each predecessor
//! edge: every predecessor gets its own block that returns the value the
//! `phi` would have chosen. Each return is then reached from one path
//! only, so the shrink-wrapping of callee-saved saves
//! ([`super::super::regalloc::wrap`]) can restore a register on the
//! returns its save block dominates instead of giving up when a shared
//! return is also reached from paths that never saved it (the
//! duplication of a return as in tail duplication; Chow, PLDI 1988,
//! places restores on the edges into such a return instead). The copied
//! `phi` moves go away too.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::verify::{for_each_op_use, predecessors, term_uses};

/// Most predecessors a return block may have to be copied.
pub const RETDUP_MAX: usize = 8;

/// Duplicate the merging return blocks of `func`. `keep` names the
/// blocks whose address is taken, which stay as they are. Returns whether
/// anything changed.
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    let nb = func.blocks.len();
    // Only a function that calls needs callee-saved registers often
    // enough for the copies to pay.
    if nb < 2
        || !func
            .blocks
            .iter()
            .any(|b| b.insts.iter().any(|i| matches!(i.op, Op::Call { .. })))
    {
        return false;
    }
    let preds = predecessors(func);
    // Uses of each value outside phis and terminators, and in terminators.
    let n = func.vreg_types.len();
    let mut used = vec![0u32; n];
    for block in &func.blocks {
        for inst in &block.insts {
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (v, _) in incoming {
                        if let Val::Reg(r) = v {
                            if let Some(u) = used.get_mut(r.0 as usize) {
                                *u += 1;
                            }
                        }
                    }
                }
                op => for_each_op_use(op, &mut |v| {
                    if let Val::Reg(r) = v {
                        if let Some(u) = used.get_mut(r.0 as usize) {
                            *u += 1;
                        }
                    }
                }),
            }
        }
        for v in term_uses(&block.term) {
            if let Val::Reg(r) = v {
                if let Some(u) = used.get_mut(r.0 as usize) {
                    *u += 1;
                }
            }
        }
    }
    let mut changed = false;
    for b in 1..nb {
        let block = &func.blocks[b];
        let Term::Ret(ret) = &block.term else { continue };
        if keep.contains(&block.name) || preds[b].len() < 2 || preds[b].len() > RETDUP_MAX {
            continue;
        }
        if preds[b].iter().any(|p| {
            !matches!(
                func.blocks[p.0 as usize].term,
                Term::Br(_) | Term::CondBr(..) | Term::Switch { .. }
            ) || p.0 as usize == b
        }) {
            continue;
        }
        // Only phis, each read by nothing but the return.
        let ret_reg = match ret {
            Some((_, Val::Reg(r))) => Some(*r),
            _ => None,
        };
        let only_phis = block.insts.iter().all(|inst| {
            matches!(inst.op, Op::Phi { .. })
                && inst.def.is_some_and(|d| {
                    let u = used.get(d.0 as usize).copied().unwrap_or(0);
                    u == 0 || (Some(d) == ret_reg && u == 1)
                })
        });
        if !only_phis {
            continue;
        }
        let ret = ret.clone();
        let phi_of_ret = block
            .insts
            .iter()
            .find(|i| i.def.is_some() && i.def == ret_reg)
            .map(|i| i.op.clone());
        let name = block.name.clone();
        // The block laid out just before keeps the block, so that its
        // fall-through stays; each other predecessor gets a copy.
        let mut order = preds[b].clone();
        if let Some(i) = order.iter().position(|p| p.0 as usize + 1 == b) {
            order.swap(0, i);
        }
        for (k, &p) in order.iter().enumerate().skip(1) {
            let value = match (&ret, &phi_of_ret) {
                (Some((ty, _)), Some(Op::Phi { incoming, .. })) => {
                    let Some((v, _)) = incoming.iter().find(|(_, from)| *from == p) else {
                        return changed;
                    };
                    Some((ty.clone(), v.clone()))
                }
                (r, _) => r.clone(),
            };
            let id = BlockId(func.blocks.len() as u32);
            func.blocks.push(Block {
                name: format!("{name}.ret{k}"),
                insts: Vec::new(),
                term: Term::Ret(value),
            });
            retarget(&mut func.blocks[p.0 as usize].term, BlockId(b as u32), id);
            for inst in &mut func.blocks[b].insts {
                if let Op::Phi { incoming, .. } = &mut inst.op {
                    incoming.retain(|(_, from)| *from != p);
                }
            }
        }
        changed = true;
    }
    changed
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
        _ => {}
    }
}
