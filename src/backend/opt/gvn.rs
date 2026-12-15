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
use super::super::verify::{dominates, dominators, predecessors, reverse_postorder};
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
