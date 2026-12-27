//! M59 `-O2` if-conversion to `select`/`cmov` and multi-step boolean
//! simplification (`Passes::cmov_o2`).
//!
//! Strictly gated on `Passes::cmov_o2` (`-O2` only); `-O0` and `-O1` never
//! enter this module.
//!
//! Two general BIR transformations:
//! 1. **Multi-step boolean simplification** (`simplify_booleans`): eliminates
//!    redundant compare/extend/negate chains such as
//!    `icmp eq/ne (zext/sext i1 %c to iN), 0/1`,
//!    `trunc (zext/sext i1 %c to iN) to i1`,
//!    `xor i1 (icmp pred a, b), 1`,
//!    `icmp eq/ne (sub a, b), 0`, and trivial `select` identities.
//! 2. **If-conversion** (`if_convert`): turns small side-effect-free,
//!    trap-free diamond and triangle branches (`?:`, `min`/`max`, simple
//!    conditional assignments) into `Op::Select`, which instruction selection
//!    lowers to x86-64 `cmov` (with `setcc`/`testb`/`cmov` fusion in the
//!    peephole pass). Never speculates loads, stores, calls, divisions,
//!    remainders, floating-point operations, atomics, or volatile accesses.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{for_each_op_use, for_each_term_use, reverse_postorder};
use super::constfold::{rewrite_op, rewrite_term};
use super::loop_idiom::invert_pred;

/// Run M59 boolean simplification and if-conversion on `func`.
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    let mut changed = false;
    changed |= simplify_booleans(func);
    changed |= if_convert(func, keep);
    if changed {
        changed |= simplify_booleans(func);
    }
    changed
}

/// Run only the M59 multi-step boolean simplification (early, before
/// loop-idiom recognition and dead-code removal).
pub fn simplify(func: &mut Function) -> bool {
    simplify_booleans(func)
}

fn int_mask(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else if bits == 0 {
        0
    } else {
        (1u128 << bits) - 1
    }
}

/// Pure boolean / compare / select simplifications on BIR.
fn simplify_booleans(func: &mut Function) -> bool {
    // Snapshot defining ops for SSA values before rewriting.
    let mut defs: FastMap<VReg, Op> = FastMap::default();
    for block in &func.blocks {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                defs.insert(d, inst.op.clone());
            }
        }
    }

    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut changed = false;

    let invert_bool_op = |src: &Val, defs: &FastMap<VReg, Op>| -> Op {
        if let Val::Reg(vr) = src {
            if let Some(Op::ICmp { pred, ty, a, b }) = defs.get(vr) {
                if let Some(inv) = invert_pred(pred) {
                    return Op::ICmp {
                        pred: inv,
                        ty: ty.clone(),
                        a: a.clone(),
                        b: b.clone(),
                    };
                }
            }
        }
        Op::Bin {
            op: BinOp::Xor,
            ty: Ty::Int(1),
            a: src.clone(),
            b: Val::Int(1),
        }
    };

    for b in reverse_postorder(func) {
        let old = std::mem::take(&mut func.blocks[b.0 as usize].insts);
        let mut insts = Vec::with_capacity(old.len());
        for mut inst in old {
            rewrite_op(&mut inst.op, &subst);
            let Some(def) = inst.def else {
                insts.push(inst);
                continue;
            };

            let mut replaced_val: Option<Val> = None;
            let mut replaced_op: Option<Op> = None;

            match &inst.op {
                Op::ICmp {
                    pred: pred @ ("eq" | "ne"),
                    ty: Ty::Int(w),
                    a,
                    b,
                } => {
                    let (vr, k) = match (a, b) {
                        (Val::Reg(v), Val::Int(k)) | (Val::Int(k), Val::Reg(v)) => {
                            (Some(*v), Some(*k & int_mask(*w)))
                        }
                        _ => (None, None),
                    };
                    if let (Some(v), Some(k)) = (vr, k) {
                        let is_eq = *pred == "eq";
                        match defs.get(&v) {
                            Some(Op::Cast {
                                op: CastOp::ZExt,
                                from: Ty::Int(1),
                                a: src,
                                ..
                            }) => {
                                let mut src = src.clone();
                                if let Val::Reg(sr) = src {
                                    if let Some(mapped) = subst.get(&sr) {
                                        src = mapped.clone();
                                    }
                                }
                                if k == 0 {
                                    if is_eq {
                                        replaced_op = Some(invert_bool_op(&src, &defs));
                                    } else {
                                        replaced_val = Some(src);
                                    }
                                } else if k == 1 {
                                    if is_eq {
                                        replaced_val = Some(src);
                                    } else {
                                        replaced_op = Some(invert_bool_op(&src, &defs));
                                    }
                                } else {
                                    replaced_val = Some(Val::Int(u128::from(!is_eq)));
                                }
                            }
                            Some(Op::Cast {
                                op: CastOp::SExt,
                                from: Ty::Int(1),
                                a: src,
                                ..
                            }) => {
                                let mut src = src.clone();
                                if let Val::Reg(sr) = src {
                                    if let Some(mapped) = subst.get(&sr) {
                                        src = mapped.clone();
                                    }
                                }
                                let all_ones = int_mask(*w);
                                if k == 0 {
                                    if is_eq {
                                        replaced_op = Some(invert_bool_op(&src, &defs));
                                    } else {
                                        replaced_val = Some(src);
                                    }
                                } else if k == all_ones {
                                    if is_eq {
                                        replaced_val = Some(src);
                                    } else {
                                        replaced_op = Some(invert_bool_op(&src, &defs));
                                    }
                                } else {
                                    replaced_val = Some(Val::Int(u128::from(!is_eq)));
                                }
                            }
                            Some(Op::Bin {
                                op: BinOp::Sub,
                                ty: sub_ty,
                                a: sa,
                                b: sb,
                            }) if k == 0 && sub_ty == &Ty::Int(*w) => {
                                let mut sa = sa.clone();
                                let mut sb = sb.clone();
                                if let Val::Reg(r) = sa {
                                    if let Some(mapped) = subst.get(&r) {
                                        sa = mapped.clone();
                                    }
                                }
                                if let Val::Reg(r) = sb {
                                    if let Some(mapped) = subst.get(&r) {
                                        sb = mapped.clone();
                                    }
                                }
                                replaced_op = Some(Op::ICmp {
                                    pred,
                                    ty: sub_ty.clone(),
                                    a: sa,
                                    b: sb,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                Op::Cast {
                    op: CastOp::Trunc,
                    to: Ty::Int(1),
                    a: Val::Reg(v),
                    ..
                } => {
                    if let Some(Op::Cast {
                        op: CastOp::ZExt | CastOp::SExt,
                        from: Ty::Int(1),
                        a: src,
                        ..
                    }) = defs.get(v)
                    {
                        let mut src = src.clone();
                        if let Val::Reg(sr) = src {
                            if let Some(mapped) = subst.get(&sr) {
                                src = mapped.clone();
                            }
                        }
                        replaced_val = Some(src);
                    }
                }
                Op::Bin {
                    op: BinOp::Xor,
                    ty: Ty::Int(1),
                    a,
                    b,
                } => {
                    let inner = match (a, b) {
                        (Val::Reg(v), Val::Int(k)) | (Val::Int(k), Val::Reg(v))
                            if (*k & 1) == 1 =>
                        {
                            Some(*v)
                        }
                        _ => None,
                    };
                    if let Some(v) = inner {
                        if let Some(Op::ICmp { pred, ty, a, b }) = defs.get(&v) {
                            if let Some(inv) = invert_pred(pred) {
                                let mut a = a.clone();
                                let mut b = b.clone();
                                if let Val::Reg(r) = a {
                                    if let Some(mapped) = subst.get(&r) {
                                        a = mapped.clone();
                                    }
                                }
                                if let Val::Reg(r) = b {
                                    if let Some(mapped) = subst.get(&r) {
                                        b = mapped.clone();
                                    }
                                }
                                replaced_op = Some(Op::ICmp {
                                    pred: inv,
                                    ty: ty.clone(),
                                    a,
                                    b,
                                });
                            }
                        }
                    }
                }
                Op::Select { ty, cond, a, b } => {
                    if a == b {
                        replaced_val = Some(a.clone());
                    } else if *ty == Ty::Int(1) && *a == Val::Int(1) && *b == Val::Int(0) {
                        replaced_val = Some(cond.clone());
                    } else if *ty == Ty::Int(1) && *a == Val::Int(0) && *b == Val::Int(1) {
                        replaced_op = Some(invert_bool_op(cond, &defs));
                    } else if let Val::Reg(cv) = cond {
                        if let Some(Op::Bin {
                            op: BinOp::Xor,
                            ty: Ty::Int(1),
                            a: xa,
                            b: xb,
                        }) = defs.get(cv)
                        {
                            let inner = match (xa, xb) {
                                (inner, Val::Int(k)) | (Val::Int(k), inner) if (*k & 1) == 1 => {
                                    Some(inner.clone())
                                }
                                _ => None,
                            };
                            if let Some(mut inner) = inner {
                                if let Val::Reg(r) = inner {
                                    if let Some(mapped) = subst.get(&r) {
                                        inner = mapped.clone();
                                    }
                                }
                                replaced_op = Some(Op::Select {
                                    ty: ty.clone(),
                                    cond: inner,
                                    a: b.clone(),
                                    b: a.clone(),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }

            if let Some(val) = replaced_val {
                subst.insert(def, val);
                changed = true;
                continue;
            }
            if let Some(mut op) = replaced_op {
                rewrite_op(&mut op, &subst);
                defs.insert(def, op.clone());
                inst.op = op;
                changed = true;
            } else {
                defs.insert(def, inst.op.clone());
            }
            insts.push(inst);
        }
        func.blocks[b.0 as usize].insts = insts;
        rewrite_term(&mut func.blocks[b.0 as usize].term, &subst);
    }

    if !subst.is_empty() {
        for block in &mut func.blocks {
            for inst in &mut block.insts {
                rewrite_op(&mut inst.op, &subst);
            }
            rewrite_term(&mut block.term, &subst);
        }
    }

    changed
}

/// Types that `Op::Select` lowers cleanly to integer `cmov` in `direct.rs`.
fn is_cmov_ty(ty: &Ty) -> bool {
    matches!(ty, Ty::Ptr | Ty::Int(8 | 16 | 32 | 64))
}

/// Strictly side-effect-free, trap-free operations safe to speculate across a
/// branch. Never allows loads, stores, calls, div/rem, FP, atomics, or allocas.
fn is_speculatable_pure(op: &Op) -> bool {
    match op {
        Op::Bin { op, ty, .. } => {
            matches!(ty, Ty::Int(w) if *w <= 64)
                && !matches!(
                    op,
                    BinOp::SDiv
                        | BinOp::UDiv
                        | BinOp::SRem
                        | BinOp::URem
                        | BinOp::FAdd
                        | BinOp::FSub
                        | BinOp::FMul
                        | BinOp::FDiv
                        | BinOp::FRem
                )
        }
        Op::ICmp { ty, .. } => matches!(ty, Ty::Ptr) || matches!(ty, Ty::Int(w) if *w <= 64),
        Op::Cast { op, from, to, .. } => {
            matches!(
                op,
                CastOp::Trunc
                    | CastOp::ZExt
                    | CastOp::SExt
                    | CastOp::PtrToInt
                    | CastOp::IntToPtr
                    | CastOp::Bitcast
            ) && (matches!(from, Ty::Ptr) || matches!(from, Ty::Int(w) if *w <= 64))
                && (matches!(to, Ty::Ptr) || matches!(to, Ty::Int(w) if *w <= 64))
        }
        Op::PtrOff { .. } | Op::PtrIndex { .. } => true,
        Op::Select { ty, .. } => is_cmov_ty(ty),
        _ => false,
    }
}

/// Verify that every instruction in `arm` is speculatable, `arm` has no phis,
/// and no value defined in `arm` is used outside `arm` except in `merge`'s
/// phis on the incoming edge from `arm`.
fn arm_is_convertible(func: &Function, arm: BlockId, merge: BlockId) -> bool {
    let blk = &func.blocks[arm.0 as usize];
    if !matches!(blk.term, Term::Br(t) if t == merge) {
        return false;
    }
    // Profitability: an arm that computes values is executed only on its own
    // path in the branch form, but on every execution after if-conversion.
    // Convert only arms that compute nothing, so the branch form and the
    // select form do the same work apart from the control flow itself.
    if blk.insts.iter().any(|i| !matches!(i.op, Op::Phi { .. })) {
        return false;
    }
    let mut defs: FastSet<VReg> = FastSet::default();
    for inst in &blk.insts {
        if matches!(inst.op, Op::Phi { .. }) || !is_speculatable_pure(&inst.op) {
            return false;
        }
        if let Some(d) = inst.def {
            defs.insert(d);
        }
    }
    if defs.is_empty() {
        return true;
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        let bid = BlockId(bi as u32);
        if bid == arm {
            continue;
        }
        for inst in &b.insts {
            if bid == merge {
                if let Op::Phi { incoming, .. } = &inst.op {
                    for (val, from) in incoming {
                        if *from != arm {
                            if let Val::Reg(r) = val {
                                if defs.contains(r) {
                                    return false;
                                }
                            }
                        }
                    }
                    continue;
                }
            }
            let mut escaped = false;
            for_each_op_use(&inst.op, &mut |v| {
                if let Val::Reg(r) = v {
                    if defs.contains(r) {
                        escaped = true;
                    }
                }
            });
            if escaped {
                return false;
            }
        }
        let mut escaped = false;
        for_each_term_use(&b.term, &mut |v| {
            if let Val::Reg(r) = v {
                if defs.contains(r) {
                    escaped = true;
                }
            }
        });
        if escaped {
            return false;
        }
    }
    true
}

fn pred_counts(func: &Function) -> Vec<usize> {
    let mut counts = vec![0usize; func.blocks.len()];
    for b in &func.blocks {
        match &b.term {
            Term::Br(t) => counts[t.0 as usize] += 1,
            Term::CondBr(_, yes, no) => {
                counts[yes.0 as usize] += 1;
                if no != yes {
                    counts[no.0 as usize] += 1;
                }
            }
            Term::Switch { default, cases, .. } => {
                let mut seen: FastSet<BlockId> = FastSet::default();
                if seen.insert(*default) {
                    counts[default.0 as usize] += 1;
                }
                for (_, t) in cases {
                    if seen.insert(*t) {
                        counts[t.0 as usize] += 1;
                    }
                }
            }
            Term::IndirectBr { dests: targets, .. } => {
                let mut seen: FastSet<BlockId> = FastSet::default();
                for t in targets {
                    if seen.insert(*t) {
                        counts[t.0 as usize] += 1;
                    }
                }
            }
            Term::Ret(_) | Term::Unreachable => {}
        }
    }
    counts
}

fn merge_phis_ok(func: &Function, merge: BlockId) -> bool {
    let mut phi_count = 0usize;
    for inst in &func.blocks[merge.0 as usize].insts {
        match &inst.op {
            Op::Phi { ty, .. } => {
                if !is_cmov_ty(ty) {
                    return false;
                }
                phi_count += 1;
                if phi_count > 2 {
                    return false;
                }
            }
            _ => break,
        }
    }
    phi_count >= 1
}

/// A compile-time constant operand.
fn is_const_val(v: &Val) -> bool {
    matches!(v, Val::Int(_) | Val::Zero | Val::Null)
}

/// M59 profitability: choosing between two constants with a branch loads one
/// constant on the taken path, while a `select` has to materialise both
/// constants and then blend them (`setcc`/`testb`/`cmov` or `cmp`/`cmov`).
/// Such diamonds and triangles stay branches.
fn both_constants(a: &Val, b: &Val) -> bool {
    is_const_val(a) && is_const_val(b) && a != b
}

/// True when some phi of `merge` would become a select between two different
/// constants coming from `from_a` and `from_b`.
fn merge_selects_two_constants(
    func: &Function,
    merge: BlockId,
    from_a: BlockId,
    from_b: BlockId,
) -> bool {
    for inst in &func.blocks[merge.0 as usize].insts {
        let Op::Phi { incoming, .. } = &inst.op else {
            break;
        };
        let va = incoming.iter().find(|(_, b)| *b == from_a).map(|(v, _)| v);
        let vb = incoming.iter().find(|(_, b)| *b == from_b).map(|(v, _)| v);
        if let (Some(va), Some(vb)) = (va, vb) {
            if both_constants(va, vb) {
                return true;
            }
        }
    }
    false
}

/// Convert small pure diamond and triangle branches into `Op::Select`.
fn if_convert(func: &mut Function, keep: &HashSet<String>) -> bool {
    let mut any_changed = false;
    // Bounded fixed-point loop so predecessor counts stay exact after each rewrite.
    for _ in 0..64 {
        let preds = pred_counts(func);
        let order = reverse_postorder(func);
        let mut step_changed = false;

        for hdr in order {
            let Term::CondBr(cond, yes, no) = func.blocks[hdr.0 as usize].term.clone() else {
                continue;
            };
            if yes == no {
                continue;
            }

            // Case 1: Diamond (hdr -> yes -> merge, hdr -> no -> merge).
            if yes != hdr
                && no != hdr
                && yes != BlockId(0)
                && no != BlockId(0)
                && preds[yes.0 as usize] == 1
                && preds[no.0 as usize] == 1
                && !keep.contains(&func.blocks[yes.0 as usize].name)
                && !keep.contains(&func.blocks[no.0 as usize].name)
            {
                if let (Term::Br(my), Term::Br(mn)) = (
                    &func.blocks[yes.0 as usize].term,
                    &func.blocks[no.0 as usize].term,
                ) {
                    let merge = *my;
                    if merge == *mn
                        && merge != hdr
                        && merge != yes
                        && merge != no
                        && func.blocks[yes.0 as usize].insts.len()
                            + func.blocks[no.0 as usize].insts.len()
                            <= 2
                        && merge_phis_ok(func, merge)
                        && arm_is_convertible(func, yes, merge)
                        && arm_is_convertible(func, no, merge)
                        && !merge_selects_two_constants(func, merge, yes, no)
                    {
                        let yes_insts = std::mem::take(&mut func.blocks[yes.0 as usize].insts);
                        let no_insts = std::mem::take(&mut func.blocks[no.0 as usize].insts);
                        func.blocks[hdr.0 as usize].insts.extend(yes_insts);
                        func.blocks[hdr.0 as usize].insts.extend(no_insts);

                        let mut new_selects: Vec<Inst> = Vec::new();
                        for inst in &mut func.blocks[merge.0 as usize].insts {
                            let Op::Phi { ty, incoming } = &mut inst.op else {
                                break;
                            };
                            let mut v_yes = None;
                            let mut v_no = None;
                            incoming.retain(|(v, b)| {
                                if *b == yes {
                                    v_yes = Some(v.clone());
                                    false
                                } else if *b == no {
                                    v_no = Some(v.clone());
                                    false
                                } else {
                                    true
                                }
                            });
                            let (Some(va), Some(vb)) = (v_yes, v_no) else {
                                unreachable!("verified diamond phi missing arm");
                            };
                            let selected = if va == vb {
                                va
                            } else {
                                let r = VReg(func.vreg_types.len() as u32);
                                func.vreg_types.push(ty.clone());
                                new_selects.push(Inst {
                                    def: Some(r),
                                    op: Op::Select {
                                        ty: ty.clone(),
                                        cond: cond.clone(),
                                        a: va,
                                        b: vb,
                                    },
                                });
                                Val::Reg(r)
                            };
                            incoming.push((selected, hdr));
                        }
                        func.blocks[hdr.0 as usize].insts.extend(new_selects);
                        func.blocks[hdr.0 as usize].term = Term::Br(merge);
                        func.blocks[yes.0 as usize].term = Term::Unreachable;
                        func.blocks[no.0 as usize].term = Term::Unreachable;
                        step_changed = true;
                        break;
                    }
                }
            }

            // Case 2: Triangle (hdr -> arm -> merge, hdr -> merge).
            let tri = if yes != hdr
                && yes != BlockId(0)
                && yes != no
                && preds[yes.0 as usize] == 1
                && !keep.contains(&func.blocks[yes.0 as usize].name)
                && matches!(func.blocks[yes.0 as usize].term, Term::Br(m) if m == no)
            {
                Some((yes, no, true))
            } else if no != hdr
                && no != BlockId(0)
                && no != yes
                && preds[no.0 as usize] == 1
                && !keep.contains(&func.blocks[no.0 as usize].name)
                && matches!(func.blocks[no.0 as usize].term, Term::Br(m) if m == yes)
            {
                Some((no, yes, false))
            } else {
                None
            };

            if let Some((arm, merge, arm_is_true)) = tri {
                if merge != hdr
                    && func.blocks[arm.0 as usize].insts.len() <= 2
                    && merge_phis_ok(func, merge)
                    && arm_is_convertible(func, arm, merge)
                    && !merge_selects_two_constants(func, merge, arm, hdr)
                {
                    let arm_insts = std::mem::take(&mut func.blocks[arm.0 as usize].insts);
                    func.blocks[hdr.0 as usize].insts.extend(arm_insts);

                    let mut new_selects: Vec<Inst> = Vec::new();
                    for inst in &mut func.blocks[merge.0 as usize].insts {
                        let Op::Phi { ty, incoming } = &mut inst.op else {
                            break;
                        };
                        let mut v_arm = None;
                        let mut v_hdr = None;
                        incoming.retain(|(v, b)| {
                            if *b == arm {
                                v_arm = Some(v.clone());
                                false
                            } else if *b == hdr {
                                v_hdr = Some(v.clone());
                                false
                            } else {
                                true
                            }
                        });
                        let (Some(va), Some(vh)) = (v_arm, v_hdr) else {
                            unreachable!("verified triangle phi missing incoming");
                        };
                        let (t_val, f_val) = if arm_is_true { (va, vh) } else { (vh, va) };
                        let selected = if t_val == f_val {
                            t_val
                        } else {
                            let r = VReg(func.vreg_types.len() as u32);
                            func.vreg_types.push(ty.clone());
                            new_selects.push(Inst {
                                def: Some(r),
                                op: Op::Select {
                                    ty: ty.clone(),
                                    cond: cond.clone(),
                                    a: t_val,
                                    b: f_val,
                                },
                            });
                            Val::Reg(r)
                        };
                        incoming.push((selected, hdr));
                    }
                    func.blocks[hdr.0 as usize].insts.extend(new_selects);
                    func.blocks[hdr.0 as usize].term = Term::Br(merge);
                    func.blocks[arm.0 as usize].term = Term::Unreachable;
                    step_changed = true;
                    break;
                }
            }
        }

        if !step_changed {
            break;
        }
        any_changed = true;
    }
    any_changed
}
