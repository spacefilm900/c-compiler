//! Constant folding (docs/BACKEND_DESIGN.md, section 11, item 1).
//!
//! An operation whose inputs are constants is computed at compile time
//! with the semantics the LLVM Language Reference gives it: integer
//! arithmetic wraps at the type's width, shifts and divisions that would
//! be poison or trap are left alone, and `float` and `double` arithmetic
//! is IEEE 754 with round-to-nearest-even. A result that would be a NaN,
//! whose bit pattern the host's arithmetic might not reproduce, is left
//! to run time, as is anything wider than 64 bits and every `long double`
//! (x87) operation. A phi or `select` that always yields the same value
//! is replaced by that value, a constant-offset `PtrIndex` becomes a
//! `PtrOff`, and a conditional branch or `switch` on a constant becomes a
//! jump, with the phis of the blocks it no longer reaches updated.
//!
//! The pass works in rounds: each round folds what it can, substitutes
//! the results into every use and deletes the folded instructions; it
//! stops when a round changes nothing.

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::reverse_postorder;

/// Fold `func` until nothing changes. Returns whether anything did.
pub fn run(func: &mut Function) -> bool {
    let mut changed = false;
    while round(func) {
        changed = true;
    }
    changed
}

/// One round. Returns whether it changed anything.
fn round(func: &mut Function) -> bool {
    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut changed = false;
    // Reverse postorder visits a definition before the uses it dominates,
    // so a chain of constant operations folds in one round.
    for b in reverse_postorder(func) {
        let block = &mut func.blocks[b.0 as usize];
        for inst in &mut block.insts {
            rewrite_op(&mut inst.op, &subst);
            let Some(def) = inst.def else { continue };
            if let Some(val) = fold(&inst.op, def) {
                subst.insert(def, val);
            } else if let Some(op) = simplify(&inst.op) {
                inst.op = op;
                changed = true;
            }
        }
    }
    if !subst.is_empty() {
        changed = true;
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
    for b in 0..func.blocks.len() {
        if fold_branch(func, BlockId(b as u32)) {
            changed = true;
        }
    }
    changed
}

/// `val` with every substituted register replaced, following chains.
fn resolve(val: &Val, subst: &FastMap<VReg, Val>) -> Option<Val> {
    let Val::Reg(mut reg) = val else { return None };
    let mut out = None;
    // A chain is at most as long as the map; the bound only guards against
    // a cycle, which the SSA rules rule out in reachable code.
    for _ in 0..=subst.len() {
        match subst.get(&reg) {
            Some(Val::Reg(next)) => {
                out = Some(Val::Reg(*next));
                reg = *next;
            }
            Some(other) => return Some(other.clone()),
            None => break,
        }
    }
    out
}

fn rewrite(val: &mut Val, subst: &FastMap<VReg, Val>) {
    if let Some(new) = resolve(val, subst) {
        *val = new;
    }
}

fn rewrite_once(val: &mut Val, subst: &FastMap<VReg, Val>) {
    if let Val::Reg(reg) = val {
        if let Some(new) = subst.get(reg) {
            *val = new.clone();
        }
    }
}

fn rewrite_op_with(op: &mut Op, mut f: impl FnMut(&mut Val)) {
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
        Op::Phi { incoming, .. } => incoming.iter_mut().for_each(|(v, _)| f(v)),
        Op::Select { cond, a, b, .. } => {
            f(cond);
            f(a);
            f(b);
        }
        Op::Call { callee, args, .. } => {
            if let Callee::Indirect(v) = callee {
                f(v);
            }
            args.iter_mut().for_each(|(_, _, v)| f(v));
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

pub(super) fn rewrite_op(op: &mut Op, subst: &FastMap<VReg, Val>) {
    if subst.is_empty() {
        return;
    }
    rewrite_op_with(op, |v| rewrite(v, subst));
}

/// Simultaneous single-step substitution (does not follow chains in `subst`).
pub(super) fn rewrite_op_once(op: &mut Op, subst: &FastMap<VReg, Val>) {
    if subst.is_empty() {
        return;
    }
    rewrite_op_with(op, |v| rewrite_once(v, subst));
}

fn rewrite_term_with(term: &mut Term, mut f: impl FnMut(&mut Val)) {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => f(v),
        Term::Switch { val, .. } => f(val),
        Term::IndirectBr { addr, .. } => f(addr),
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => {}
    }
}

pub(super) fn rewrite_term(term: &mut Term, subst: &FastMap<VReg, Val>) {
    if subst.is_empty() {
        return;
    }
    rewrite_term_with(term, |v| rewrite(v, subst));
}

/// Simultaneous single-step terminator substitution (does not follow chains).
pub(super) fn rewrite_term_once(term: &mut Term, subst: &FastMap<VReg, Val>) {
    if subst.is_empty() {
        return;
    }
    rewrite_term_with(term, |v| rewrite_once(v, subst));
}

/// The widths this pass computes with.
fn narrow(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(bits) if *bits <= 64 => Some(*bits),
        _ => None,
    }
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// `x` (the low `bits` bits) sign-extended to 64 bits.
fn sext(x: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((x << shift) as i64) >> shift
}

fn int_of(val: &Val, bits: u32) -> Option<u64> {
    match val {
        Val::Int(x) => Some(*x as u64 & mask(bits)),
        _ => None,
    }
}

/// An integer constant result.
fn int(x: u64, bits: u32) -> Val {
    Val::Int((x & mask(bits)) as u128)
}

/// A floating constant of type `ty` (`float` or `double`) as `f64`.
fn float_of(val: &Val, ty: &Ty) -> Option<f64> {
    match (val, ty) {
        (Val::Float(bits), Ty::F32) => Some(f32::from_bits(*bits as u32) as f64),
        (Val::Float(bits), Ty::F64) => Some(f64::from_bits(*bits as u64)),
        _ => None,
    }
}

/// A floating constant result, or `None` for a NaN.
fn float(x: f64, ty: &Ty) -> Option<Val> {
    if x.is_nan() {
        return None;
    }
    match ty {
        Ty::F32 => Some(Val::Float((x as f32).to_bits() as u128)),
        Ty::F64 => Some(Val::Float(x.to_bits() as u128)),
        _ => None,
    }
}

/// The value `op` (defining `def`) always has, if this pass can tell.
pub fn fold(op: &Op, def: VReg) -> Option<Val> {
    match op {
        Op::Bin { op, ty, a, b } => match ty {
            Ty::F32 | Ty::F64 => fold_float(*op, ty, a, b),
            _ => {
                let bits = narrow(ty)?;
                fold_int(*op, bits, int_of(a, bits)?, int_of(b, bits)?)
            }
        },
        Op::FNeg { ty, a } => match (ty, a) {
            (Ty::F32, Val::Float(x)) => Some(Val::Float((*x as u32 ^ 0x8000_0000) as u128)),
            (Ty::F64, Val::Float(x)) => Some(Val::Float((*x as u64 ^ (1 << 63)) as u128)),
            _ => None,
        },
        Op::ICmp { pred, ty, a, b } => {
            let bits = narrow(ty)?;
            let (x, y) = (int_of(a, bits)?, int_of(b, bits)?);
            let (sx, sy) = (sext(x, bits), sext(y, bits));
            let r = match *pred {
                "eq" => x == y,
                "ne" => x != y,
                "ugt" => x > y,
                "uge" => x >= y,
                "ult" => x < y,
                "ule" => x <= y,
                "sgt" => sx > sy,
                "sge" => sx >= sy,
                "slt" => sx < sy,
                "sle" => sx <= sy,
                _ => return None,
            };
            Some(Val::Int(r as u128))
        }
        Op::FCmp { pred, ty, a, b } => {
            let (x, y) = (float_of(a, ty)?, float_of(b, ty)?);
            fold_fcmp(pred, x, y).map(|r| Val::Int(r as u128))
        }
        Op::Cast { op, from, a, to } => fold_cast(*op, from, a, to),
        Op::Select { ty, cond, a, b } => {
            let pick = match cond {
                Val::Int(c) => {
                    if c & 1 == 1 {
                        a
                    } else {
                        b
                    }
                }
                _ if a == b => a,
                _ => return None,
            };
            substitutable(pick, ty, def)
        }
        Op::Phi { ty, incoming } => {
            let first = &incoming.first()?.0;
            if incoming.iter().all(|(v, _)| v == first) {
                substitutable(first, ty, def)
            } else {
                None
            }
        }
        Op::PtrOff { base, offset: 0 } => substitutable(base, &Ty::Ptr, def),
        _ => None,
    }
}

/// `val` when it may replace every use of `def` (of type `ty`): another
/// register, or an integer or floating constant this pass itself could
/// produce. Other constants (symbols, `undef`, wide integers) stay where
/// the IR put them.
fn substitutable(val: &Val, ty: &Ty, def: VReg) -> Option<Val> {
    match val {
        Val::Reg(r) if *r != def => Some(val.clone()),
        Val::Int(_) if narrow(ty).is_some() => Some(val.clone()),
        Val::Float(_) if matches!(ty, Ty::F32 | Ty::F64) => Some(val.clone()),
        _ => None,
    }
}

fn fold_int(op: BinOp, bits: u32, x: u64, y: u64) -> Option<Val> {
    let (sx, sy) = (sext(x, bits), sext(y, bits));
    let min = sext(1u64 << (bits - 1), bits);
    let r = match op {
        BinOp::Add => x.wrapping_add(y),
        BinOp::Sub => x.wrapping_sub(y),
        BinOp::Mul => x.wrapping_mul(y),
        BinOp::And => x & y,
        BinOp::Or => x | y,
        BinOp::Xor => x ^ y,
        BinOp::Shl if y < bits as u64 => x << y,
        BinOp::LShr if y < bits as u64 => x >> y,
        BinOp::AShr if y < bits as u64 => (sx >> y) as u64,
        BinOp::UDiv if y != 0 => x / y,
        BinOp::URem if y != 0 => x % y,
        BinOp::SDiv if sy != 0 && !(sx == min && sy == -1) => (sx / sy) as u64,
        BinOp::SRem if sy != 0 && !(sx == min && sy == -1) => (sx % sy) as u64,
        _ => return None,
    };
    Some(int(r, bits))
}

fn fold_float(op: BinOp, ty: &Ty, a: &Val, b: &Val) -> Option<Val> {
    let (x, y) = (float_of(a, ty)?, float_of(b, ty)?);
    if matches!(ty, Ty::F32) {
        // Single precision is computed in single precision: one rounding.
        let (x, y) = (x as f32, y as f32);
        let r = match op {
            BinOp::FAdd => x + y,
            BinOp::FSub => x - y,
            BinOp::FMul => x * y,
            BinOp::FDiv => x / y,
            BinOp::FRem => x % y,
            _ => return None,
        };
        return float(r as f64, ty);
    }
    let r = match op {
        BinOp::FAdd => x + y,
        BinOp::FSub => x - y,
        BinOp::FMul => x * y,
        BinOp::FDiv => x / y,
        BinOp::FRem => x % y,
        _ => return None,
    };
    float(r, ty)
}

/// LLVM's floating predicates: `o*` false when either side is a NaN,
/// `u*` true.
fn fold_fcmp(pred: &str, x: f64, y: f64) -> Option<bool> {
    let unordered = x.is_nan() || y.is_nan();
    let (ordered, base) = match pred.as_bytes().first()? {
        b'o' => (true, &pred[1..]),
        b'u' => (false, &pred[1..]),
        _ => {
            return match pred {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            }
        }
    };
    if unordered {
        return Some(!ordered);
    }
    Some(match base {
        "eq" => x == y,
        "ne" => x != y,
        "gt" => x > y,
        "ge" => x >= y,
        "lt" => x < y,
        "le" => x <= y,
        // `ord` and `uno` (`base` is "rd" or "no"): both sides are numbers.
        "rd" => true,
        "no" => false,
        _ => return None,
    })
}

fn fold_cast(op: CastOp, from: &Ty, a: &Val, to: &Ty) -> Option<Val> {
    match op {
        CastOp::Trunc | CastOp::ZExt => {
            let (fb, tb) = (narrow(from)?, narrow(to)?);
            Some(int(int_of(a, fb)?, tb))
        }
        CastOp::SExt => {
            let (fb, tb) = (narrow(from)?, narrow(to)?);
            Some(int(sext(int_of(a, fb)?, fb) as u64, tb))
        }
        CastOp::FpTrunc | CastOp::FpExt => float(float_of(a, from)?, to),
        CastOp::FpToSi | CastOp::FpToUi => {
            let x = float_of(a, from)?.trunc();
            let tb = narrow(to)?;
            if tb < 2 {
                return None;
            }
            // Out of range (or a NaN, which fails both tests) is poison;
            // leave it to run time.
            if op == CastOp::FpToSi {
                let lim = 2f64.powi(tb as i32 - 1);
                (x >= -lim && x < lim).then(|| int(x as i64 as u64, tb))
            } else {
                let lim = 2f64.powi(tb as i32);
                (x >= 0.0 && x < lim).then(|| int(x as u64, tb))
            }
        }
        CastOp::SiToFp | CastOp::UiToFp => {
            let fb = narrow(from)?;
            let x = int_of(a, fb)?;
            let signed = op == CastOp::SiToFp;
            // Converting straight to the target type rounds once.
            match to {
                Ty::F32 if signed => float(sext(x, fb) as f32 as f64, to),
                Ty::F32 => float(x as f32 as f64, to),
                Ty::F64 if signed => float(sext(x, fb) as f64, to),
                Ty::F64 => float(x as f64, to),
                _ => None,
            }
        }
        CastOp::Bitcast => match (from, to, a) {
            // Reinterpreting bits is exact, NaNs included.
            (Ty::Int(32), Ty::F32, Val::Int(x)) | (Ty::Int(64), Ty::F64, Val::Int(x)) => {
                Some(Val::Float(*x))
            }
            (Ty::F32, Ty::Int(32), Val::Float(x)) | (Ty::F64, Ty::Int(64), Val::Float(x)) => {
                Some(Val::Int(*x))
            }
            _ => None,
        },
        CastOp::PtrToInt | CastOp::IntToPtr => None,
    }
}

/// A rewrite that keeps the instruction: a `PtrIndex` by a constant
/// becomes a `PtrOff`.
fn simplify(op: &Op) -> Option<Op> {
    let Op::PtrIndex {
        base,
        index_ty,
        index,
        scale,
    } = op
    else {
        return None;
    };
    let bits = narrow(index_ty)?;
    let offset = sext(int_of(index, bits)?, bits).checked_mul(*scale)?;
    Some(Op::PtrOff {
        base: base.clone(),
        offset,
    })
}

/// Turn a conditional branch or `switch` on a constant in block `b` into
/// a jump, and drop `b` from the phis of the blocks it no longer reaches.
fn fold_branch(func: &mut Function, b: BlockId) -> bool {
    let block = &func.blocks[b.0 as usize];
    let target = match &block.term {
        Term::CondBr(Val::Int(c), then_to, else_to) => {
            if c & 1 == 1 {
                *then_to
            } else {
                *else_to
            }
        }
        Term::CondBr(_, then_to, else_to) if then_to == else_to => *then_to,
        Term::Switch {
            ty,
            val: Val::Int(v),
            default,
            cases,
        } => {
            let bits = ty.int_bits().unwrap_or(128);
            let m = if bits >= 128 {
                u128::MAX
            } else {
                (1u128 << bits) - 1
            };
            cases
                .iter()
                .find(|(c, _)| c & m == v & m)
                .map_or(*default, |(_, to)| *to)
        }
        _ => return false,
    };
    let old: FastSet<BlockId> = block.term.successors().into_iter().collect();
    func.blocks[b.0 as usize].term = Term::Br(target);
    for lost in old {
        if lost == target {
            continue;
        }
        for inst in &mut func.blocks[lost.0 as usize].insts {
            if let Op::Phi { incoming, .. } = &mut inst.op {
                incoming.retain(|(_, from)| *from != b);
            }
        }
    }
    true
}
