//! Common-subexpression elimination and global value numbering
//! (docs/BACKEND_DESIGN.md, section 11, milestone M13).
//!
//! Expressions that compute the same value are numbered together, as in
//! Alpern, Wegman and Zadeck, "Detecting Equality of Variables in
//! Programs", POPL 1988, and Click, "Global Code Motion / Global Value
//! Numbering", PLDI 1995. A later copy is replaced by the earlier one
//! only when that earlier definition dominates it, so the value is
//! available at the use. Dominators are those of Cooper, Harvey and
//! Kennedy, 2001, already used by register promotion.
//!
//! The first slice numbers only pure integer and pointer operations
//! (`add` and the other integer binops, `icmp`, integer and pointer
//! casts, `PtrOff`, `PtrIndex`, and `select` of those types). Loads,
//! stores, calls, floating-point operations and phis are left alone
//! (a load needs alias information; a phi may depend on a back edge
//! that has not been numbered yet). `-O0` does not run the pass.

use super::super::bir::*;
use super::super::fasthash::FastMap;
use super::super::verify::{
    dominates, dominators, for_each_op_use, for_each_term_use, predecessors, reverse_postorder,
};
use super::constfold::{rewrite_op, rewrite_term};

/// A value number, and the first definition that produced it.
type Vn = u32;

/// A pure expression, keyed by the value numbers of its operands.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Expr {
    Bin {
        op: BinOp,
        bits: u32,
        a: Vn,
        b: Vn,
    },
    ICmp {
        pred: &'static str,
        bits: u32,
        a: Vn,
        b: Vn,
    },
    Cast {
        op: CastOp,
        from: u32,
        to: u32,
        a: Vn,
    },
    PtrOff {
        base: Vn,
        offset: i64,
    },
    PtrIndex {
        base: Vn,
        index_bits: u32,
        index: Vn,
        scale: i64,
    },
    Select {
        bits: u32,
        cond: Vn,
        a: Vn,
        b: Vn,
    },
    Const(Val),
}

/// Number congruent expressions and rewrite later copies to the
/// dominating definition. Returns whether anything changed.
pub fn run(func: &mut Function) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut vn_of: FastMap<VReg, Vn> = FastMap::default();
    let mut expr_vn: FastMap<Expr, Vn> = FastMap::default();
    let mut leader: FastMap<Vn, (VReg, BlockId, u32)> = FastMap::default();
    let mut next = 0u32;
    let mut subst: FastMap<VReg, Val> = FastMap::default();

    let number_val = |val: &Val,
                      vn_of: &mut FastMap<VReg, Vn>,
                      expr_vn: &mut FastMap<Expr, Vn>,
                      next: &mut u32|
     -> Vn {
        match val {
            Val::Reg(r) => {
                if let Some(&vn) = vn_of.get(r) {
                    return vn;
                }
                // A use of a value we have not numbered (an argument,
                // or a def this pass does not hash). Give it a fresh
                // class of its own.
                let vn = *next;
                *next += 1;
                vn_of.insert(*r, vn);
                vn
            }
            Val::Undef | Val::Poison => {
                let vn = *next;
                *next += 1;
                vn
            }
            other => {
                let expr = Expr::Const(other.clone());
                if let Some(&vn) = expr_vn.get(&expr) {
                    return vn;
                }
                let vn = *next;
                *next += 1;
                expr_vn.insert(expr, vn);
                vn
            }
        }
    };

    for b in reverse_postorder(func) {
        let block = &func.blocks[b.0 as usize];
        for (i, inst) in block.insts.iter().enumerate() {
            let Some(def) = inst.def else { continue };
            if let Some(mut expr) = expr_of(&inst.op, |val| {
                number_val(val, &mut vn_of, &mut expr_vn, &mut next)
            }) {
                // Commutative integer ops and equality tests: a stable
                // order so a+b and b+a share a class (Alpern et al.).
                commute(&mut expr);
                if let Some(&vn) = expr_vn.get(&expr) {
                    vn_of.insert(def, vn);
                    if let Some(&(lead, lead_b, lead_i)) = leader.get(&vn) {
                        if available(&idom, lead_b, lead_i, b, i as u32) {
                            subst.insert(def, Val::Reg(lead));
                        }
                    }
                    continue;
                }
                let vn = next;
                next += 1;
                expr_vn.insert(expr, vn);
                vn_of.insert(def, vn);
                leader.insert(vn, (def, b, i as u32));
            } else {
                let vn = next;
                next += 1;
                vn_of.insert(def, vn);
            }
        }
    }

    if subst.is_empty() {
        return false;
    }
    for block in &mut func.blocks {
        block
            .insts
            .retain(|inst| inst.def.is_none_or(|d| !subst.contains_key(&d)));
        for inst in &mut block.insts {
            rewrite_op(&mut inst.op, &subst);
        }
        rewrite_term(&mut block.term, &subst);
    }
    true
}

fn available(
    idom: &[Option<BlockId>],
    lead_b: BlockId,
    lead_i: u32,
    here: BlockId,
    here_i: u32,
) -> bool {
    if lead_b == here {
        return lead_i < here_i;
    }
    dominates(idom, lead_b, here)
}

/// A type tag for the value-number key. `ptr` gets its own tag, not
/// 64, so a `ptr` result is never merged with an `i64` one (the
/// replacement would make the IR ill-typed).
const PTR_TAG: u32 = u32::MAX;

fn bits_of(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(n) if *n <= 64 => Some(*n),
        Ty::Ptr => Some(PTR_TAG),
        _ => None,
    }
}

fn expr_of(op: &Op, mut vn: impl FnMut(&Val) -> Vn) -> Option<Expr> {
    match op {
        Op::Bin { op, ty, a, b } if is_int_bin(*op) => Some(Expr::Bin {
            op: *op,
            bits: bits_of(ty)?,
            a: vn(a),
            b: vn(b),
        }),
        Op::ICmp { pred, ty, a, b } => Some(Expr::ICmp {
            pred,
            bits: bits_of(ty)?,
            a: vn(a),
            b: vn(b),
        }),
        Op::Cast { op, from, a, to }
            if bits_of(from).is_some() && bits_of(to).is_some() && is_int_cast(*op) =>
        {
            Some(Expr::Cast {
                op: *op,
                from: bits_of(from)?,
                to: bits_of(to)?,
                a: vn(a),
            })
        }
        Op::PtrOff { base, offset } => Some(Expr::PtrOff {
            base: vn(base),
            offset: *offset,
        }),
        Op::PtrIndex {
            base,
            index_ty,
            index,
            scale,
        } => Some(Expr::PtrIndex {
            base: vn(base),
            index_bits: bits_of(index_ty)?,
            index: vn(index),
            scale: *scale,
        }),
        Op::Select { ty, cond, a, b } if bits_of(ty).is_some() => Some(Expr::Select {
            bits: bits_of(ty)?,
            cond: vn(cond),
            a: vn(a),
            b: vn(b),
        }),
        _ => None,
    }
}

fn is_int_bin(op: BinOp) -> bool {
    !matches!(
        op,
        BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem
    )
}

fn is_int_cast(op: CastOp) -> bool {
    matches!(
        op,
        CastOp::Trunc
            | CastOp::ZExt
            | CastOp::SExt
            | CastOp::PtrToInt
            | CastOp::IntToPtr
            | CastOp::Bitcast
    )
}

fn commute(expr: &mut Expr) {
    match expr {
        Expr::Bin { op, a, b, .. }
            if matches!(
                op,
                BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor
            ) && *a > *b =>
        {
            std::mem::swap(a, b);
        }
        Expr::ICmp { pred, a, b, .. } if matches!(*pred, "eq" | "ne") && *a > *b => {
            std::mem::swap(a, b);
        }
        _ => {}
    }
}

/// M51 (`-O2`, `gvn_o2`): extended global value numbering with:
/// - canonical compare operand ordering with predicate swapping (`slt b, a` -> `sgt a, b`),
/// - value-number algebraic identities (`x & x`, `x | x`, `x ^ x`, `x - x`, `icmp x, x`,
///   `select c, x, x`) and associative constant reassociation (`(x op c1) op c2`),
/// - congruent phi detection (identical incoming VNs in the same block, or single-VN phis),
/// - scoped conditional compare facts along dominating branch edges.
pub fn run_o2(func: &mut Function) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut children: Vec<Vec<BlockId>> = vec![Vec::new(); func.blocks.len()];
    let rpo = reverse_postorder(func);
    let mut rpo_pos = vec![usize::MAX; func.blocks.len()];
    for (idx, b) in rpo.iter().enumerate() {
        rpo_pos[b.0 as usize] = idx;
    }
    for (b, parent) in idom.iter().enumerate() {
        if let Some(p) = *parent {
            if p.0 as usize != b {
                children[p.0 as usize].push(BlockId(b as u32));
            }
        }
    }
    for list in &mut children {
        list.sort_by_key(|b| rpo_pos[b.0 as usize]);
    }

    let mut defs: Vec<Option<(usize, usize)>> = vec![None; func.vreg_types.len()];
    let mut uses: Vec<u32> = vec![0; func.vreg_types.len()];
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Some(d) = inst.def {
                defs[d.0 as usize] = Some((bi, ii));
            }
            for_each_op_use(&inst.op, &mut |v| {
                if let Val::Reg(r) = v {
                    if let Some(slot) = uses.get_mut(r.0 as usize) {
                        *slot += 1;
                    }
                }
            });
        }
        for_each_term_use(&block.term, &mut |v| {
            if let Val::Reg(r) = v {
                if let Some(slot) = uses.get_mut(r.0 as usize) {
                    *slot += 1;
                }
            }
        });
    }

    // Track `r = Bin(op, ty, x, Val::Int(c))` for associative constant reassociation.
    let mut assoc_def: FastMap<VReg, (BinOp, u32, Val, u128)> = FastMap::default();
    let mut vn_of: FastMap<VReg, Vn> = FastMap::default();
    let mut expr_vn: FastMap<Expr, Vn> = FastMap::default();
    let mut leader: FastMap<Vn, (VReg, BlockId, u32)> = FastMap::default();
    let mut vn_const: FastMap<Vn, Val> = FastMap::default();
    let mut next = 0u32;
    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut edits: Vec<(usize, usize, Op)> = Vec::new();
    // Scoped known boolean values of canonical ICmp Exprs on dominating branch edges.
    let mut known_cmp: FastMap<Expr, bool> = FastMap::default();
    // Scoped congruent phis within each block: (block, sorted (pred, vn)) -> leader VReg.
    type PhiKey = (BlockId, u32, Vec<(BlockId, Vn)>);
    let mut phi_expr: FastMap<PhiKey, (Vn, VReg)> = FastMap::default();

    fn number_val(
        val: &Val,
        vn_of: &mut FastMap<VReg, Vn>,
        expr_vn: &mut FastMap<Expr, Vn>,
        vn_const: &mut FastMap<Vn, Val>,
        next: &mut u32,
    ) -> Vn {
        match val {
            Val::Reg(r) => {
                if let Some(&vn) = vn_of.get(r) {
                    return vn;
                }
                let vn = *next;
                *next += 1;
                vn_of.insert(*r, vn);
                vn
            }
            Val::Undef | Val::Poison => {
                let vn = *next;
                *next += 1;
                vn
            }
            other => {
                let expr = Expr::Const(other.clone());
                if let Some(&vn) = expr_vn.get(&expr) {
                    return vn;
                }
                let vn = *next;
                *next += 1;
                expr_vn.insert(expr, vn);
                vn_const.insert(vn, other.clone());
                vn
            }
        }
    }

    fn canonicalize_o2(expr: &mut Expr) {
        match expr {
            Expr::Bin { op, a, b, .. }
                if matches!(
                    op,
                    BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor
                ) && *a > *b =>
            {
                std::mem::swap(a, b);
            }
            Expr::ICmp { pred, a, b, .. } if *a > *b => {
                if let Some(sp) = swap_icmp_pred(pred) {
                    *pred = sp;
                    std::mem::swap(a, b);
                }
            }
            _ => {}
        }
    }

    fn swap_icmp_pred(pred: &str) -> Option<&'static str> {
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

    fn invert_icmp_pred(pred: &str) -> Option<&'static str> {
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

    fn mask_bits(v: u128, bits: u32) -> u128 {
        if bits >= 64 {
            v & u128::from(u64::MAX)
        } else {
            v & ((1u128 << bits) - 1)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn visit(
        b: BlockId,
        func: &Function,
        defs: &[Option<(usize, usize)>],
        uses: &[u32],
        preds: &[Vec<BlockId>],
        idom: &[Option<BlockId>],
        children: &[Vec<BlockId>],
        assoc_def: &mut FastMap<VReg, (BinOp, u32, Val, u128)>,
        vn_of: &mut FastMap<VReg, Vn>,
        expr_vn: &mut FastMap<Expr, Vn>,
        leader: &mut FastMap<Vn, (VReg, BlockId, u32)>,
        vn_const: &mut FastMap<Vn, Val>,
        next: &mut u32,
        subst: &mut FastMap<VReg, Val>,
        edits: &mut Vec<(usize, usize, Op)>,
        known_cmp: &mut FastMap<Expr, bool>,
        phi_expr: &mut FastMap<PhiKey, (Vn, VReg)>,
    ) {
        let bi = b.0 as usize;
        let block = &func.blocks[bi];

        for (i, inst) in block.insts.iter().enumerate() {
            let Some(def) = inst.def else { continue };

            // 1. Congruent phis (only when all incoming operands already have VNs,
            //    so loop back-edges are handled soundly without assuming equivalence).
            if let Op::Phi { ty, incoming } = &inst.op {
                if let Some(bits) = bits_of(ty) {
                    let all_numbered = incoming.iter().all(|(v, _)| match v {
                        Val::Reg(r) => *r == def || vn_of.contains_key(r),
                        Val::Undef | Val::Poison => false,
                        _ => true,
                    });
                    if all_numbered && !incoming.is_empty() {
                        let mut key: Vec<(BlockId, Vn)> = Vec::with_capacity(incoming.len());
                        let mut unique_vn: Option<Vn> = None;
                        let mut multi = false;
                        for (v, pb) in incoming {
                            if *v == Val::Reg(def) {
                                continue;
                            }
                            let vn = number_val(v, vn_of, expr_vn, vn_const, next);
                            key.push((*pb, vn));
                            match unique_vn {
                                None => unique_vn = Some(vn),
                                Some(u) if u == vn => {}
                                Some(_) => multi = true,
                            }
                        }
                        if !multi {
                            if let Some(u) = unique_vn {
                                if let Some(cv) = vn_const.get(&u) {
                                    vn_of.insert(def, u);
                                    subst.insert(def, cv.clone());
                                    continue;
                                }
                                if let Some(&(lead, lead_b, lead_i)) = leader.get(&u) {
                                    if available(idom, lead_b, lead_i, b, i as u32) {
                                        vn_of.insert(def, u);
                                        subst.insert(def, Val::Reg(lead));
                                        continue;
                                    }
                                }
                            }
                        }
                        if key.len() == incoming.len() {
                            key.sort_by_key(|(pb, _)| pb.0);
                            if let Some(&(vn, lead)) = phi_expr.get(&(b, bits, key.clone())) {
                                vn_of.insert(def, vn);
                                subst.insert(def, Val::Reg(lead));
                                continue;
                            }
                            let vn = *next;
                            *next += 1;
                            vn_of.insert(def, vn);
                            leader.insert(vn, (def, b, i as u32));
                            phi_expr.insert((b, bits, key), (vn, def));
                            continue;
                        }
                    }
                }
                let vn = *next;
                *next += 1;
                vn_of.insert(def, vn);
                leader.insert(vn, (def, b, i as u32));
                continue;
            }

            // 2. Associative constant reassociation: `(x op c1) op c2` -> `x op (c1 op c2)`.
            if let Op::Bin {
                op: bop @ (BinOp::Add | BinOp::And | BinOp::Or | BinOp::Xor),
                ty,
                a,
                b: rhs,
            } = &inst.op
            {
                if let Some(bits) = ty.int_bits().filter(|&w| w <= 64) {
                    let pair = match (a, rhs) {
                        (Val::Reg(r), Val::Int(c2)) => Some((*r, *c2)),
                        (Val::Int(c2), Val::Reg(r)) => Some((*r, *c2)),
                        _ => None,
                    };
                    if let Some((r, c2)) = pair {
                        if let Some((inner_op, inner_bits, x, c1)) = assoc_def.get(&r).cloned() {
                            if inner_op == *bop
                                && inner_bits == bits
                                && (*bop != BinOp::Add || uses.get(r.0 as usize) == Some(&1))
                            {
                                let combined = match bop {
                                    BinOp::Add => mask_bits(c1.wrapping_add(c2), bits),
                                    BinOp::And => mask_bits(c1 & c2, bits),
                                    BinOp::Or => mask_bits(c1 | c2, bits),
                                    BinOp::Xor => mask_bits(c1 ^ c2, bits),
                                    _ => unreachable!(),
                                };
                                // Check for direct collapse (`x ^ 0` -> `x`, `x + 0` -> `x`, `x | 0` -> `x`, `x & 0` -> `0`).
                                let collapsed = match bop {
                                    BinOp::Add | BinOp::Or | BinOp::Xor if combined == 0 => {
                                        Some(x.clone())
                                    }
                                    BinOp::And if combined == 0 => Some(Val::Int(0)),
                                    BinOp::And if combined == mask_bits(u128::MAX, bits) => {
                                        Some(x.clone())
                                    }
                                    _ => None,
                                };
                                if let Some(val) = collapsed {
                                    let vn = number_val(&val, vn_of, expr_vn, vn_const, next);
                                    vn_of.insert(def, vn);
                                    subst.insert(def, val);
                                    continue;
                                }
                                let new_op = Op::Bin {
                                    op: *bop,
                                    ty: ty.clone(),
                                    a: x.clone(),
                                    b: Val::Int(combined),
                                };
                                edits.push((bi, i, new_op.clone()));
                                assoc_def.insert(def, (*bop, bits, x, combined));
                                if let Some(mut expr) = expr_of(&new_op, |val| {
                                    number_val(val, vn_of, expr_vn, vn_const, next)
                                }) {
                                    canonicalize_o2(&mut expr);
                                    if let Some(&vn) = expr_vn.get(&expr) {
                                        vn_of.insert(def, vn);
                                        if let Some(&(lead, lead_b, lead_i)) = leader.get(&vn) {
                                            if available(idom, lead_b, lead_i, b, i as u32) {
                                                subst.insert(def, Val::Reg(lead));
                                                continue;
                                            }
                                        }
                                    } else {
                                        let vn = *next;
                                        *next += 1;
                                        expr_vn.insert(expr, vn);
                                        vn_of.insert(def, vn);
                                        leader.insert(vn, (def, b, i as u32));
                                    }
                                }
                                continue;
                            }
                        }
                        assoc_def.insert(def, (*bop, bits, Val::Reg(r), c2));
                    }
                }
            }

            // 3. Expression numbering + algebraic identities + conditional compare facts.
            if let Some(mut expr) = expr_of(&inst.op, |val| {
                number_val(val, vn_of, expr_vn, vn_const, next)
            }) {
                canonicalize_o2(&mut expr);

                // Algebraic identities by value number.
                match &expr {
                    Expr::Bin { op, a, b: vb, .. } if a == vb => match op {
                        BinOp::And | BinOp::Or => {
                            if let Op::Bin { a: orig_a, .. } = &inst.op {
                                vn_of.insert(def, *a);
                                subst.insert(def, orig_a.clone());
                                continue;
                            }
                        }
                        BinOp::Xor | BinOp::Sub => {
                            let z = Val::Int(0);
                            let vn = number_val(&z, vn_of, expr_vn, vn_const, next);
                            vn_of.insert(def, vn);
                            subst.insert(def, z);
                            continue;
                        }
                        _ => {}
                    },
                    Expr::ICmp { pred, a, b: vb, .. } if a == vb => {
                        let res = match *pred {
                            "eq" | "sle" | "sge" | "ule" | "uge" => Some(1u128),
                            "ne" | "slt" | "sgt" | "ult" | "ugt" => Some(0u128),
                            _ => None,
                        };
                        if let Some(c) = res {
                            let val = Val::Int(c);
                            let vn = number_val(&val, vn_of, expr_vn, vn_const, next);
                            vn_of.insert(def, vn);
                            subst.insert(def, val);
                            continue;
                        }
                    }
                    Expr::Select { a, b: vb, .. } if a == vb => {
                        if let Op::Select { a: orig_a, .. } = &inst.op {
                            vn_of.insert(def, *a);
                            subst.insert(def, orig_a.clone());
                            continue;
                        }
                    }
                    _ => {}
                }

                // Conditional branch-edge compare facts.
                if let Expr::ICmp { .. } = &expr {
                    if let Some(&known) = known_cmp.get(&expr) {
                        let val = Val::Int(u128::from(known));
                        let vn = number_val(&val, vn_of, expr_vn, vn_const, next);
                        vn_of.insert(def, vn);
                        subst.insert(def, val);
                        continue;
                    }
                }

                if let Some(&vn) = expr_vn.get(&expr) {
                    vn_of.insert(def, vn);
                    if let Some(&(lead, lead_b, lead_i)) = leader.get(&vn) {
                        if available(idom, lead_b, lead_i, b, i as u32) {
                            subst.insert(def, Val::Reg(lead));
                        }
                    }
                    continue;
                }
                let vn = *next;
                *next += 1;
                expr_vn.insert(expr, vn);
                vn_of.insert(def, vn);
                leader.insert(vn, (def, b, i as u32));
            } else {
                let vn = *next;
                *next += 1;
                vn_of.insert(def, vn);
                leader.insert(vn, (def, b, i as u32));
            }
        }

        // Recurse into dominator-tree children, pushing conditional compare facts.
        for &child in &children[bi] {
            let mut saved_cmps: Vec<(Expr, Option<bool>)> = Vec::new();
            if preds[child.0 as usize].len() == 1 {
                if let Term::CondBr(Val::Reg(cr), then_bb, else_bb) = &block.term {
                    if then_bb != else_bb && (child == *then_bb || child == *else_bb) {
                        let taken = child == *then_bb;
                        if let Some((db, di)) = defs.get(cr.0 as usize).copied().flatten() {
                            if let Op::ICmp { pred, ty, a, b: vb } = &func.blocks[db].insts[di].op {
                                if let Some(bits) = bits_of(ty) {
                                    let va = number_val(a, vn_of, expr_vn, vn_const, next);
                                    let vbb = number_val(vb, vn_of, expr_vn, vn_const, next);
                                    let mut e = Expr::ICmp {
                                        pred,
                                        bits,
                                        a: va,
                                        b: vbb,
                                    };
                                    canonicalize_o2(&mut e);
                                    let prev = known_cmp.insert(e.clone(), taken);
                                    saved_cmps.push((e, prev));
                                    if let Some(inv) = invert_icmp_pred(pred) {
                                        let mut ei = Expr::ICmp {
                                            pred: inv,
                                            bits,
                                            a: va,
                                            b: vbb,
                                        };
                                        canonicalize_o2(&mut ei);
                                        let prev_i = known_cmp.insert(ei.clone(), !taken);
                                        saved_cmps.push((ei, prev_i));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            visit(
                child, func, defs, uses, preds, idom, children, assoc_def, vn_of, expr_vn, leader,
                vn_const, next, subst, edits, known_cmp, phi_expr,
            );
            for (e, prev) in saved_cmps.into_iter().rev() {
                match prev {
                    Some(v) => {
                        known_cmp.insert(e, v);
                    }
                    None => {
                        known_cmp.remove(&e);
                    }
                }
            }
        }
    }

    visit(
        BlockId(0),
        func,
        &defs,
        &uses,
        &preds,
        &idom,
        &children,
        &mut assoc_def,
        &mut vn_of,
        &mut expr_vn,
        &mut leader,
        &mut vn_const,
        &mut next,
        &mut subst,
        &mut edits,
        &mut known_cmp,
        &mut phi_expr,
    );

    if subst.is_empty() && edits.is_empty() {
        return false;
    }
    for (bi, ii, new_op) in edits {
        func.blocks[bi].insts[ii].op = new_op;
    }
    if !subst.is_empty() {
        let keys: Vec<VReg> = subst.keys().copied().collect();
        for k in keys {
            let mut cur = subst[&k].clone();
            for _ in 0..16 {
                if let Val::Reg(r) = cur {
                    if let Some(nxt) = subst.get(&r) {
                        cur = nxt.clone();
                        continue;
                    }
                }
                break;
            }
            subst.insert(k, cur);
        }
        for block in &mut func.blocks {
            block
                .insts
                .retain(|inst| inst.def.is_none_or(|d| !subst.contains_key(&d)));
            for inst in &mut block.insts {
                rewrite_op(&mut inst.op, &subst);
            }
            rewrite_term(&mut block.term, &subst);
        }
    }
    true
}
