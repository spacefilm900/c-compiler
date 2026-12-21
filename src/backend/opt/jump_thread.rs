//! Bounded jump threading across small join blocks and correlated branches
//! (M51, `-O2` only; Mueller & Whalley, PLDI 1995).
//!
//! Threads a predecessor edge `P -> B` past `B`'s conditional branch
//! `CondBr(cond, T, F)` directly into the known successor `S` (`T` or `F`)
//! via a small trampoline clone `B_dup` when:
//! - `B` has at least two predecessors, is not the entry block, is not
//!   address-taken, and is not a loop header (so no irreducible loop is
//!   created);
//! - `B` has at most [`MAX_DUP_INSTS`] non-phi instructions, none of which is
//!   a call, `alloca`, volatile, or atomic operation;
//! - every value defined in `B` is used only within `B` or in the phis of `B`'s
//!   successors (making SSA preservation local and exact);
//! - `cond` is statically decided on the incoming edge `P -> B`, either because
//!   `cond` (or an operand of `cond`'s `icmp`) is a phi in `B` with a constant
//!   from `P`, or because `P` (or a dominating single-predecessor branch into
//!   `P`) already tested a correlated condition.
//!
//! Bounded to at most [`MAX_THREADS_PER_ROUND`] threaded edges per round,
//! at most 10% instruction growth per function, and at most 2 rounds.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{
    dominates, dominators, for_each_op_use, for_each_term_use, predecessors,
};
use super::constfold::rewrite_op;
use super::mem2reg::calls_setjmp;

const MAX_DUP_INSTS: usize = 6;
const MAX_THREADS_PER_ROUND: usize = 8;
const MAX_ROUNDS: usize = 2;

/// Run bounded jump threading on `func` (`-O2` only).
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    if func.blocks.len() < 3 || func.blocks.len() > 400 || calls_setjmp(func) {
        return false;
    }
    let initial_insts: usize = func.blocks.iter().map(|b| b.insts.len()).sum();
    let max_growth = (initial_insts / 10).max(16);
    let mut added_insts = 0usize;
    let mut any = false;

    for _ in 0..MAX_ROUNDS {
        let mut round_threaded = 0usize;
        while round_threaded < MAX_THREADS_PER_ROUND && added_insts < max_growth {
            match try_thread_one(func, keep, max_growth - added_insts) {
                Some(n) => {
                    added_insts += n;
                    round_threaded += 1;
                    any = true;
                }
                None => break,
            }
        }
        if round_threaded == 0 {
            break;
        }
    }
    any
}

fn eval_const_icmp(pred: &str, ty: &Ty, a: u128, b: u128) -> Option<bool> {
    let Ty::Int(w) = *ty else { return None };
    if w == 0 || w > 64 {
        return None;
    }
    let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
    let ua = (a as u64) & mask;
    let ub = (b as u64) & mask;
    let sext = |v: u64| -> i64 {
        if w == 64 {
            v as i64
        } else {
            let sh = 64 - w;
            ((v << sh) as i64) >> sh
        }
    };
    let sa = sext(ua);
    let sb = sext(ub);
    Some(match pred {
        "eq" => ua == ub,
        "ne" => ua != ub,
        "slt" => sa < sb,
        "sle" => sa <= sb,
        "sgt" => sa > sb,
        "sge" => sa >= sb,
        "ult" => ua < ub,
        "ule" => ua <= ub,
        "ugt" => ua > ub,
        "uge" => ua >= ub,
        _ => return None,
    })
}

/// Given that `pred_edge(x, c_edge)` holds, check whether `pred_q(x, c_q)` is
/// statically implied (true or false) for a `w`-bit integer `x`.
fn icmp_implies(w: u32, pred_edge: &str, c_edge: u64, pred_q: &str, c_q: u64) -> Option<bool> {
    if w == 0 || w > 64 {
        return None;
    }
    let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
    let ue = c_edge & mask;
    let uq = c_q & mask;
    let sext = |v: u64| -> i64 {
        if w == 64 {
            v as i64
        } else {
            let sh = 64 - w;
            ((v << sh) as i64) >> sh
        }
    };
    let se = sext(ue);
    let sq = sext(uq);

    // Exact equality `x == ue` decides every predicate against `uq`.
    if pred_edge == "eq" {
        return eval_const_icmp(pred_q, &Ty::Int(w), u128::from(ue), u128::from(uq));
    }
    // Identical constant:
    if ue == uq {
        if pred_edge == pred_q {
            return Some(true);
        }
        if invert_pred(pred_edge) == Some(pred_q) {
            return Some(false);
        }
    }
    // Signed interval implications.
    let smin_t = if w == 64 {
        i64::MIN
    } else {
        -(1i64 << (w - 1))
    };
    let smax_t = if w == 64 {
        i64::MAX
    } else {
        (1i64 << (w - 1)) - 1
    };
    let (smin, smax) = match pred_edge {
        "slt" if se > smin_t => (smin_t, se - 1),
        "sle" => (smin_t, se),
        "sgt" if se < smax_t => (se + 1, smax_t),
        "sge" => (se, smax_t),
        _ => (smin_t, smax_t),
    };
    if smin > smin_t || smax < smax_t {
        match pred_q {
            "slt" => {
                if smax < sq {
                    return Some(true);
                }
                if smin >= sq {
                    return Some(false);
                }
            }
            "sle" => {
                if smax <= sq {
                    return Some(true);
                }
                if smin > sq {
                    return Some(false);
                }
            }
            "sgt" => {
                if smin > sq {
                    return Some(true);
                }
                if smax <= sq {
                    return Some(false);
                }
            }
            "sge" => {
                if smin >= sq {
                    return Some(true);
                }
                if smax < sq {
                    return Some(false);
                }
            }
            "eq" => {
                if sq < smin || sq > smax {
                    return Some(false);
                }
            }
            "ne" => {
                if sq < smin || sq > smax {
                    return Some(true);
                }
            }
            _ => {}
        }
    }
    // Unsigned interval implications.
    let (umin, umax) = match pred_edge {
        "ult" if ue > 0 => (0, ue - 1),
        "ule" => (0, ue),
        "ugt" if ue < mask => (ue + 1, mask),
        "uge" => (ue, mask),
        _ => (0, mask),
    };
    if umin > 0 || umax < mask {
        match pred_q {
            "ult" => {
                if umax < uq {
                    return Some(true);
                }
                if umin >= uq {
                    return Some(false);
                }
            }
            "ule" => {
                if umax <= uq {
                    return Some(true);
                }
                if umin > uq {
                    return Some(false);
                }
            }
            "ugt" => {
                if umin > uq {
                    return Some(true);
                }
                if umax <= uq {
                    return Some(false);
                }
            }
            "uge" => {
                if umin >= uq {
                    return Some(true);
                }
                if umax < uq {
                    return Some(false);
                }
            }
            "eq" => {
                if uq < umin || uq > umax {
                    return Some(false);
                }
            }
            "ne" => {
                if uq < umin || uq > umax {
                    return Some(true);
                }
            }
            _ => {}
        }
    }
    None
}

fn invert_pred(pred: &str) -> Option<&'static str> {
    Some(match pred {
        "eq" => "ne",
        "ne" => "eq",
        "slt" => "sge",
        "sle" => "sgt",
        "sgt" => "sle",
        "sge" => "slt",
        "ult" => "uge",
        "ule" => "ugt",
        "ugt" => "ule",
        "uge" => "ult",
        _ => return None,
    })
}

fn swap_pred(pred: &str) -> Option<&'static str> {
    Some(match pred {
        "eq" => "eq",
        "ne" => "ne",
        "slt" => "sgt",
        "sle" => "sge",
        "sgt" => "slt",
        "sge" => "sle",
        "ult" => "ugt",
        "ule" => "uge",
        "ugt" => "ult",
        "uge" => "ule",
        _ => return None,
    })
}

/// Extract `(reg, pred, const, width)` from an `ICmp` against a constant.
fn icmp_reg_const(op: &Op) -> Option<(VReg, &'static str, u64, u32)> {
    let Op::ICmp { pred, ty, a, b } = op else {
        return None;
    };
    let Ty::Int(w) = *ty else { return None };
    if w == 0 || w > 64 {
        return None;
    }
    match (a, b) {
        (Val::Reg(r), Val::Int(c)) => Some((*r, pred, *c as u64, w)),
        (Val::Reg(r), Val::Zero) => Some((*r, pred, 0, w)),
        (Val::Int(c), Val::Reg(r)) => Some((*r, swap_pred(pred)?, *c as u64, w)),
        (Val::Zero, Val::Reg(r)) => Some((*r, swap_pred(pred)?, 0, w)),
        _ => None,
    }
}

/// Check if `cond` of block `b` is statically known on incoming edge `p -> b`.
fn known_on_edge(
    func: &Function,
    preds: &[Vec<BlockId>],
    defs: &[Option<(usize, usize)>],
    p: BlockId,
    b: BlockId,
    cond: &Val,
) -> Option<bool> {
    let Val::Reg(cr) = cond else {
        return match cond {
            Val::Int(c) => Some((*c & 1) == 1),
            Val::Zero => Some(false),
            _ => None,
        };
    };
    let (cbi, cii) = defs.get(cr.0 as usize).copied().flatten()?;

    // Case 1: `cond` is a phi in `b` with a constant incoming from `p`.
    if cbi == b.0 as usize {
        if let Op::Phi { incoming, .. } = &func.blocks[cbi].insts[cii].op {
            if let Some((v, _)) = incoming.iter().find(|(_, pb)| *pb == p) {
                return match v {
                    Val::Int(c) => Some((*c & 1) == 1),
                    Val::Zero => Some(false),
                    _ => None,
                };
            }
        }
    }

    // Case 2: `cond` is `ICmp(pred, phi_in_b, const)` where `phi_in_b` has a constant from `p`.
    if let Op::ICmp { pred, ty, a, b: vb } = &func.blocks[cbi].insts[cii].op {
        let resolve_in_b = |v: &Val| -> Option<u128> {
            match v {
                Val::Int(c) => Some(*c),
                Val::Zero => Some(0),
                Val::Reg(r) => {
                    let (rbi, rii) = defs.get(r.0 as usize).copied().flatten()?;
                    if rbi != b.0 as usize {
                        return None;
                    }
                    let Op::Phi { incoming, .. } = &func.blocks[rbi].insts[rii].op else {
                        return None;
                    };
                    let (iv, _) = incoming.iter().find(|(_, pb)| *pb == p)?;
                    match iv {
                        Val::Int(c) => Some(*c),
                        Val::Zero => Some(0),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        if let (Some(ca), Some(cb)) = (resolve_in_b(a), resolve_in_b(vb)) {
            if let Some(res) = eval_const_icmp(pred, ty, ca, cb) {
                return Some(res);
            }
        }
    }

    // Case 3: Correlated branch from `p -> b` or `d -> p` (when `preds[p] == [d]`).
    let mut edge_facts: Vec<(VReg, bool)> = Vec::new();
    let collect_branch = |from: BlockId, to: BlockId, out: &mut Vec<(VReg, bool)>| {
        if let Term::CondBr(Val::Reg(br_c), t, f) = &func.blocks[from.0 as usize].term {
            if t != f {
                if *t == to {
                    out.push((*br_c, true));
                } else if *f == to {
                    out.push((*br_c, false));
                }
            }
        }
    };
    collect_branch(p, b, &mut edge_facts);
    if preds[p.0 as usize].len() == 1 {
        let d = preds[p.0 as usize][0];
        if d != p && d != b {
            collect_branch(d, p, &mut edge_facts);
        }
    }

    let q_cmp = icmp_reg_const(&func.blocks[cbi].insts[cii].op);
    for (br_c, taken) in edge_facts {
        if br_c == *cr {
            return Some(taken);
        }
        if let Some((q_reg, q_pred, q_c, q_w)) = q_cmp {
            if let Some((ebi, eii)) = defs.get(br_c.0 as usize).copied().flatten() {
                if let Some((e_reg, e_pred, e_c, e_w)) =
                    icmp_reg_const(&func.blocks[ebi].insts[eii].op)
                {
                    if e_reg == q_reg && e_w == q_w {
                        let eff = if taken {
                            e_pred
                        } else {
                            let Some(inv) = invert_pred(e_pred) else {
                                continue;
                            };
                            inv
                        };
                        if let Some(res) = icmp_implies(q_w, eff, e_c, q_pred, q_c) {
                            return Some(res);
                        }
                    }
                }
            }
        }
    }

    None
}

fn can_duplicate_op(op: &Op) -> bool {
    match op {
        Op::Alloca { .. } | Op::Call { .. } => false,
        Op::Load {
            volatile, atomic, ..
        }
        | Op::Store {
            volatile, atomic, ..
        } => !*volatile && atomic.is_none(),
        Op::MemZero { volatile, .. } => !*volatile,
        Op::AtomicRmw { .. } | Op::CmpXchg { .. } | Op::Fence { .. } => false,
        _ => true,
    }
}

/// Find and execute one valid jump-threading transformation.
/// Returns the number of instructions added to the function (cloned
/// instructions plus phis inserted at the target) if threaded.
fn try_thread_one(func: &mut Function, keep: &HashSet<String>, budget: usize) -> Option<usize> {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut defs: Vec<Option<(usize, usize)>> = vec![None; func.vreg_types.len()];
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Some(d) = inst.def {
                defs[d.0 as usize] = Some((bi, ii));
            }
        }
    }

    for bi in 1..func.blocks.len() {
        let b = BlockId(bi as u32);
        if idom[bi].is_none() || preds[bi].len() < 2 {
            continue;
        }
        let block = &func.blocks[bi];
        if keep.contains(&block.name) {
            continue;
        }
        let Term::CondBr(cond, then_bb, else_bb) = &block.term else {
            continue;
        };
        if then_bb == else_bb || *then_bb == b || *else_bb == b {
            continue;
        }
        // Skip loop headers (any predecessor dominated by `b`) to preserve reducibility.
        if preds[bi].iter().any(|&p| dominates(&idom, b, p)) {
            continue;
        }
        // Split phis and non-phi instructions; check size and duplicability.
        let first_non_phi = block
            .insts
            .iter()
            .position(|inst| !matches!(inst.op, Op::Phi { .. }))
            .unwrap_or(block.insts.len());
        let non_phi_count = block.insts.len() - first_non_phi;
        if non_phi_count > MAX_DUP_INSTS || non_phi_count > budget {
            continue;
        }
        if !block.insts[first_non_phi..]
            .iter()
            .all(|inst| can_duplicate_op(&inst.op))
        {
            continue;
        }
        let b_defs: FastSet<VReg> = block.insts.iter().filter_map(|inst| inst.def).collect();

        // Check each predecessor `p` for a statically known outcome.
        for &p in &preds[bi] {
            if p == b {
                continue;
            }
            let p_ok = match &func.blocks[p.0 as usize].term {
                Term::Br(t) => *t == b,
                Term::CondBr(_, t, f) => t != f && (*t == b || *f == b),
                _ => false,
            };
            if !p_ok {
                continue;
            }
            let Some(outcome) = known_on_edge(func, &preds, &defs, p, b, cond) else {
                continue;
            };
            let target = if outcome { *then_bb } else { *else_bb };
            let other_succ = if outcome { *else_bb } else { *then_bb };
            if target == b || target == p {
                continue;
            }
            // Check that every outside-`b` use of `b_defs` is either:
            // - in a phi incoming from `b`,
            // - dominated by `other_succ` (when `preds[other_succ] == [b]`, so `b` still dominates it), or
            // - dominated by `target` (when `preds[target] == [b]`, so we can insert a phi in `target`).
            let Some(need_target_phis) =
                check_b_def_uses(func, &preds, &idom, b, target, other_succ, &b_defs)
            else {
                continue;
            };
            // M51 review: the phis inserted at `target` count toward the
            // growth budget as well as the cloned non-phi instructions.
            let cost = non_phi_count + need_target_phis.len();
            if cost > budget {
                continue;
            }
            thread_edge(func, &idom, p, b, target, first_non_phi, &need_target_phis);
            return Some(cost);
        }
    }
    None
}

/// Verify that every use of a value defined in `b` outside `b` is SSA-safe
/// after threading `p -> b_dup -> target`. Returns the list of `b_defs` that
/// need a new phi inserted at the top of `target` (only when `preds[target] == [b]`).
fn check_b_def_uses(
    func: &Function,
    preds: &[Vec<BlockId>],
    idom: &[Option<BlockId>],
    b: BlockId,
    target: BlockId,
    other_succ: BlockId,
    b_defs: &FastSet<VReg>,
) -> Option<Vec<VReg>> {
    if b_defs.is_empty() {
        return Some(Vec::new());
    }
    let target_sole = preds[target.0 as usize].len() == 1 && preds[target.0 as usize][0] == b;
    let other_sole =
        preds[other_succ.0 as usize].len() == 1 && preds[other_succ.0 as usize][0] == b;
    let mut need_phi: FastSet<VReg> = FastSet::default();

    for (obi, block) in func.blocks.iter().enumerate() {
        if obi == b.0 as usize {
            continue;
        }
        let ob = BlockId(obi as u32);
        let in_target_dom = target_sole && dominates(idom, target, ob);
        let in_other_dom = other_sole && dominates(idom, other_succ, ob);
        for inst in &block.insts {
            if let Op::Phi { incoming, .. } = &inst.op {
                for (v, pb) in incoming {
                    if *pb == b {
                        continue;
                    }
                    if let Val::Reg(r) = v {
                        if b_defs.contains(r) {
                            if target_sole && dominates(idom, target, *pb) {
                                need_phi.insert(*r);
                            } else if !(other_sole && dominates(idom, other_succ, *pb)) {
                                return None;
                            }
                        }
                    }
                }
            } else {
                let mut ok = true;
                for_each_op_use(&inst.op, &mut |v| {
                    if let Val::Reg(r) = v {
                        if b_defs.contains(r) {
                            if in_target_dom {
                                need_phi.insert(*r);
                            } else if !in_other_dom {
                                ok = false;
                            }
                        }
                    }
                });
                if !ok {
                    return None;
                }
            }
        }
        let mut ok = true;
        for_each_term_use(&block.term, &mut |v| {
            if let Val::Reg(r) = v {
                if b_defs.contains(r) {
                    if in_target_dom {
                        need_phi.insert(*r);
                    } else if !in_other_dom {
                        ok = false;
                    }
                }
            }
        });
        if !ok {
            return None;
        }
    }
    let mut out: Vec<VReg> = need_phi.into_iter().collect();
    out.sort();
    Some(out)
}

fn thread_edge(
    func: &mut Function,
    idom: &[Option<BlockId>],
    p: BlockId,
    b: BlockId,
    target: BlockId,
    first_non_phi: usize,
    need_target_phis: &[VReg],
) {
    let dup_id = BlockId(func.blocks.len() as u32);
    let mut val_map: FastMap<VReg, Val> = FastMap::default();

    // 1. Map each phi in `b` to its incoming value from `p`, and remove `p` from `b`'s phis.
    for inst in &mut func.blocks[b.0 as usize].insts[..first_non_phi] {
        if let (Some(def), Op::Phi { incoming, .. }) = (inst.def, &mut inst.op) {
            if let Some((v, _)) = incoming.iter().find(|(_, pb)| *pb == p) {
                val_map.insert(def, v.clone());
            }
            incoming.retain(|(_, pb)| *pb != p);
        }
    }

    // 2. Clone `b`'s non-phi instructions into `b_dup` with fresh VRegs.
    let orig_non_phis: Vec<Inst> = func.blocks[b.0 as usize].insts[first_non_phi..].to_vec();
    let mut dup_insts = Vec::with_capacity(orig_non_phis.len());
    for mut inst in orig_non_phis {
        rewrite_op(&mut inst.op, &val_map);
        if let Some(old_def) = inst.def {
            let ty = func.vreg_types[old_def.0 as usize].clone();
            let new_def = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(ty);
            val_map.insert(old_def, Val::Reg(new_def));
            inst.def = Some(new_def);
        }
        dup_insts.push(inst);
    }

    // 3. Push `b_dup` ending in `Term::Br(target)`.
    let dup_name = format!("{}.jt{}", func.blocks[b.0 as usize].name, dup_id.0);
    func.blocks.push(Block {
        name: dup_name,
        insts: dup_insts,
        term: Term::Br(target),
        weights: Vec::new(),
    });

    // 4. Redirect `p`'s edge `b -> dup_id`.
    match &mut func.blocks[p.0 as usize].term {
        Term::Br(t) if *t == b => *t = dup_id,
        Term::CondBr(_, t, f) => {
            if *t == b {
                *t = dup_id;
            } else if *f == b {
                *f = dup_id;
            }
        }
        _ => unreachable!("checked in try_thread_one"),
    }

    // 5. Add incoming edge from `dup_id` to every phi in `target`.
    for inst in &mut func.blocks[target.0 as usize].insts {
        let Op::Phi { incoming, .. } = &mut inst.op else {
            break;
        };
        if let Some((v_from_b, _)) = incoming.iter().find(|(_, pb)| *pb == b).cloned() {
            let mapped = match v_from_b {
                Val::Reg(r) => val_map.get(&r).cloned().unwrap_or(Val::Reg(r)),
                other => other,
            };
            incoming.push((mapped, dup_id));
        }
    }

    // 6. If `target` had `b` as its sole predecessor and uses `b`-defined values
    //    directly in its dominated subtree, insert phis at the top of `target`.
    if !need_target_phis.is_empty() {
        let mut target_subst: FastMap<VReg, Val> = FastMap::default();
        let mut new_phis: Vec<Inst> = Vec::with_capacity(need_target_phis.len());
        for &old_r in need_target_phis {
            let ty = func.vreg_types[old_r.0 as usize].clone();
            let phi_r = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(ty.clone());
            let dup_val = val_map.get(&old_r).cloned().unwrap_or(Val::Reg(old_r));
            new_phis.push(Inst {
                def: Some(phi_r),
                op: Op::Phi {
                    ty,
                    incoming: vec![(Val::Reg(old_r), b), (dup_val, dup_id)],
                },
            });
            target_subst.insert(old_r, Val::Reg(phi_r));
        }
        // Rewrite uses in all blocks dominated by `target` (excluding `target`'s new phis).
        for (obi, block) in func.blocks.iter_mut().enumerate() {
            if obi == dup_id.0 as usize {
                continue;
            }
            let ob = BlockId(obi as u32);
            let dom_by_target = dominates(idom, target, ob);
            for inst in &mut block.insts {
                if let Op::Phi { incoming, .. } = &mut inst.op {
                    for (v, pb) in incoming {
                        if *pb != b && *pb != dup_id && dominates(idom, target, *pb) {
                            if let Val::Reg(r) = v {
                                if let Some(nv) = target_subst.get(r) {
                                    *v = nv.clone();
                                }
                            }
                        }
                    }
                } else if dom_by_target {
                    rewrite_op(&mut inst.op, &target_subst);
                }
            }
            if dom_by_target {
                super::constfold::rewrite_term(&mut block.term, &target_subst);
            }
        }
        func.blocks[target.0 as usize].insts.splice(0..0, new_phis);
    }
}
