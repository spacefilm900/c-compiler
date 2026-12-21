//! Known-bits and value-range analysis and simplification (M51, `-O2` only).
//!
//! Tracks per-SSA-value known-zero / known-one bit masks and signed/unsigned
//! value intervals `[smin, smax]`, `[umin, umax]` across integer types of
//! 1..=64 bits, plus dominating conditional branch-edge refinements
//! (Wegman & Zadeck, "Constant Propagation with Conditional Branches",
//! TOPLAS 13(2), 1991).
//!
//! All transfer functions follow LLVM IR / BIR wrapping semantics (no
//! `nsw`/`nuw` assumptions) and stay conservatively TOP on `undef`/`poison`
//! and out-of-range shifts.
//!
//! Rewrites performed:
//! 1. Drop redundant `and x, m` when every bit cleared by `m` is already known 0
//!    in `x` (and redundant `or x, m` when every bit set by `m` is known 1).
//! 2. Turn `sext` into `zext` when the operand's sign bit is known 0 (including
//!    values proved non-negative on a dominating branch edge).
//! 3. Collapse double extensions (`zext(zext x)`, `sext(sext x)`) and
//!    round-trip `trunc(ext x)` back to `x`.
//! 4. Fold pure integer ops whose bits are all known to constants, and fold
//!    `icmp` instructions decided by known bits or value ranges (including
//!    dominating-branch implications).
//! 5. Turn `sdiv`/`srem` by a positive constant into `udiv`/`urem` when the
//!    dividend is known non-negative (so `simplify` lowers power-of-two cases
//!    without the signed rounding correction).
//! 6. Fold shift-mask-scale chains `((x >> k) & m) << s` (and `PtrIndex` with
//!    power-of-two scale `2^s` on `(x >> k) & m` or `zext((x >> k) & m)`) into
//!    `(x >> (k - s)) & (m << s)` when `0 < s <= k < width`, which is bit-exact.

use super::super::bir::*;
use super::super::fasthash::FastMap;
use super::super::verify::{
    dominators, for_each_op_use, for_each_term_use, predecessors, reverse_postorder,
};
use super::constfold::{rewrite_op, rewrite_term};
use super::dce::removable;

/// Bit mask for an integer of `width` bits (`1..=64`).
#[inline]
fn width_mask(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

/// Minimum signed value representable in `width` bits (`1..=64`).
#[inline]
fn type_smin(width: u32) -> i64 {
    if width >= 64 {
        i64::MIN
    } else {
        -(1i64 << (width - 1))
    }
}

/// Maximum signed value representable in `width` bits (`1..=64`).
#[inline]
fn type_smax(width: u32) -> i64 {
    if width >= 64 {
        i64::MAX
    } else {
        (1i64 << (width - 1)) - 1
    }
}

/// Sign-extend the low `width` bits of `v` into an `i64`.
#[inline]
fn sext_to_i64(v: u64, width: u32) -> i64 {
    if width >= 64 {
        v as i64
    } else {
        let shift = 64 - width;
        ((v << shift) as i64) >> shift
    }
}

/// Plain integer bit widths handled by this pass (`1..=64`).
#[inline]
fn int_width(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(w) if (1..=64).contains(w) => Some(*w),
        _ => None,
    }
}

/// Combined known-bits and signed/unsigned interval fact for a `width`-bit int.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntInfo {
    width: u32,
    zero: u64,
    one: u64,
    smin: i64,
    smax: i64,
    umin: u64,
    umax: u64,
}

impl IntInfo {
    fn top(width: u32) -> Self {
        Self {
            width,
            zero: 0,
            one: 0,
            smin: type_smin(width),
            smax: type_smax(width),
            umin: 0,
            umax: width_mask(width),
        }
    }

    fn constant(width: u32, val: u64) -> Self {
        let mask = width_mask(width);
        let v = val & mask;
        let sv = sext_to_i64(v, width);
        Self {
            width,
            zero: (!v) & mask,
            one: v,
            smin: sv,
            smax: sv,
            umin: v,
            umax: v,
        }
    }

    fn from_bits(width: u32, zero: u64, one: u64) -> Self {
        let mask = width_mask(width);
        let mut z = zero & mask;
        let mut o = one & mask;
        // Defensive: never allow conflicting bits.
        let conflict = z & o;
        if conflict != 0 {
            z &= !conflict;
            o &= !conflict;
        }
        let mut info = Self {
            width,
            zero: z,
            one: o,
            smin: type_smin(width),
            smax: type_smax(width),
            umin: 0,
            umax: mask,
        };
        info.sync();
        info
    }

    /// Synchronize known bits with signed/unsigned bounds.
    fn sync(&mut self) {
        let mask = width_mask(self.width);
        self.zero &= mask;
        self.one &= mask;
        let conflict = self.zero & self.one;
        if conflict != 0 {
            self.zero &= !conflict;
            self.one &= !conflict;
        }
        let sign_bit = 1u64 << (self.width - 1);

        // 1. Tighten bounds from known bits.
        let bits_umin = self.one;
        let bits_umax = (!self.zero) & mask;
        if bits_umin > self.umin {
            self.umin = bits_umin;
        }
        if bits_umax < self.umax {
            self.umax = bits_umax;
        }
        if (self.zero & sign_bit) != 0 {
            // Non-negative: signed range matches unsigned range.
            let bsmin = bits_umin as i64;
            let bsmax = bits_umax as i64;
            if bsmin > self.smin {
                self.smin = bsmin;
            }
            if bsmax < self.smax {
                self.smax = bsmax;
            }
        } else if (self.one & sign_bit) != 0 {
            // Strictly negative.
            let bsmin = sext_to_i64(bits_umin, self.width);
            let bsmax = sext_to_i64(bits_umax, self.width);
            if bsmin > self.smin {
                self.smin = bsmin;
            }
            if bsmax < self.smax {
                self.smax = bsmax;
            }
        }

        // 2. If bounds became inconsistent (dead edge), clamp to top to avoid UB.
        if self.umin > self.umax || self.smin > self.smax {
            *self = Self::top(self.width);
            return;
        }

        // 3. Tighten known bits from bounds.
        if self.umin == self.umax {
            self.one = self.umin & mask;
            self.zero = (!self.one) & mask;
            let sv = sext_to_i64(self.one, self.width);
            self.smin = sv;
            self.smax = sv;
            return;
        }
        if self.smin == self.smax {
            let uv = (self.smin as u64) & mask;
            self.one = uv;
            self.zero = (!uv) & mask;
            self.umin = uv;
            self.umax = uv;
            return;
        }
        // High zero bits from umax.
        let leading_zero_bits = if self.umax == 0 {
            self.width
        } else {
            let used = 64 - self.umax.leading_zeros();
            self.width.saturating_sub(used)
        };
        if leading_zero_bits > 0 && leading_zero_bits < 64 {
            let hi_mask = mask & !width_mask(self.width - leading_zero_bits);
            self.zero |= hi_mask;
        }
        // Common prefix of umin and umax.
        let diff = self.umin ^ self.umax;
        if diff != 0 {
            let varying = 64 - diff.leading_zeros();
            if varying < self.width {
                let common = mask & !width_mask(varying);
                self.one |= common & self.umin;
                self.zero |= common & !self.umin;
            }
        }
        // Sign bit from signed range.
        if self.smin >= 0 {
            self.zero |= sign_bit;
            if (self.smin as u64) > self.umin {
                self.umin = self.smin as u64;
            }
            if (self.smax as u64) < self.umax {
                self.umax = self.smax as u64;
            }
        } else if self.smax < 0 {
            self.one |= sign_bit;
            let u_lo = (self.smin as u64) & mask;
            let u_hi = (self.smax as u64) & mask;
            if u_lo > self.umin {
                self.umin = u_lo;
            }
            if u_hi < self.umax {
                self.umax = u_hi;
            }
        }
        // Final consistency check.
        if (self.zero & self.one) != 0 || self.umin > self.umax || self.smin > self.smax {
            *self = Self::top(self.width);
        }
    }

    /// Lattice join (conservative union of two possible values, e.g. select/phi).
    fn join(self, other: Self) -> Self {
        debug_assert_eq!(self.width, other.width);
        let mut out = Self {
            width: self.width,
            zero: self.zero & other.zero,
            one: self.one & other.one,
            smin: self.smin.min(other.smin),
            smax: self.smax.max(other.smax),
            umin: self.umin.min(other.umin),
            umax: self.umax.max(other.umax),
        };
        out.sync();
        out
    }

    /// Intersect with a dominating-edge refinement (narrowing the possible set).
    fn meet(self, other: Self) -> Self {
        debug_assert_eq!(self.width, other.width);
        let z = self.zero | other.zero;
        let o = self.one | other.one;
        let smin = self.smin.max(other.smin);
        let smax = self.smax.min(other.smax);
        let umin = self.umin.max(other.umin);
        let umax = self.umax.min(other.umax);
        if (z & o) != 0 || smin > smax || umin > umax {
            // Unreachable edge: keep self rather than fabricating contradiction.
            return self;
        }
        let mut out = Self {
            width: self.width,
            zero: z,
            one: o,
            smin,
            smax,
            umin,
            umax,
        };
        out.sync();
        out
    }

    #[inline]
    fn is_nonneg(self) -> bool {
        let sign_bit = 1u64 << (self.width - 1);
        (self.zero & sign_bit) != 0 || self.smin >= 0
    }

    #[inline]
    fn is_const(self) -> Option<u64> {
        let mask = width_mask(self.width);
        if (self.zero | self.one) == mask {
            Some(self.one & mask)
        } else {
            None
        }
    }
}

/// Look up `IntInfo` for an operand `val` of integer bit-width `width`.
fn val_info(val: &Val, width: u32, facts: &[Option<IntInfo>]) -> IntInfo {
    match val {
        Val::Int(c) => IntInfo::constant(width, *c as u64),
        Val::Zero => IntInfo::constant(width, 0),
        Val::Reg(r) => facts
            .get(r.0 as usize)
            .copied()
            .flatten()
            .filter(|i| i.width == width)
            .unwrap_or_else(|| IntInfo::top(width)),
        _ => IntInfo::top(width),
    }
}

/// Compute `IntInfo` for an instruction's result, if it produces a `1..=64`-bit int.
fn transfer_op(op: &Op, facts: &[Option<IntInfo>]) -> Option<IntInfo> {
    match op {
        Op::ICmp { .. } | Op::FCmp { .. } => Some(IntInfo::top(1)),
        Op::Cast { op, from, a, to } => {
            let tw = int_width(to)?;
            let Some(fw) = int_width(from) else {
                return Some(IntInfo::top(tw));
            };
            let src = val_info(a, fw, facts);
            match op {
                CastOp::ZExt if tw > fw => {
                    let hi_zero = width_mask(tw) & !width_mask(fw);
                    let mut out = IntInfo {
                        width: tw,
                        zero: src.zero | hi_zero,
                        one: src.one,
                        smin: src.umin as i64,
                        smax: src.umax as i64,
                        umin: src.umin,
                        umax: src.umax,
                    };
                    out.sync();
                    Some(out)
                }
                CastOp::SExt if tw > fw => {
                    let hi_mask = width_mask(tw) & !width_mask(fw);
                    let sign_bit = 1u64 << (fw - 1);
                    let z = if (src.zero & sign_bit) != 0 {
                        src.zero | hi_mask
                    } else {
                        src.zero
                    };
                    let o = if (src.one & sign_bit) != 0 {
                        src.one | hi_mask
                    } else {
                        src.one
                    };
                    let mut out = IntInfo {
                        width: tw,
                        zero: z,
                        one: o,
                        smin: src.smin,
                        smax: src.smax,
                        umin: 0,
                        umax: width_mask(tw),
                    };
                    out.sync();
                    Some(out)
                }
                CastOp::Trunc if tw < fw => {
                    let mask = width_mask(tw);
                    let mut out = IntInfo::from_bits(tw, src.zero & mask, src.one & mask);
                    if src.umax <= mask {
                        out.umin = out.umin.max(src.umin);
                        out.umax = out.umax.min(src.umax);
                        out.sync();
                    }
                    Some(out)
                }
                CastOp::Bitcast if tw == fw => Some(src),
                _ => Some(IntInfo::top(tw)),
            }
        }
        Op::Bin { op, ty, a, b } => {
            let w = int_width(ty)?;
            let mask = width_mask(w);
            let ia = val_info(a, w, facts);
            let ib = val_info(b, w, facts);
            match op {
                BinOp::And => {
                    let mut out = IntInfo::from_bits(w, ia.zero | ib.zero, ia.one & ib.one);
                    out.umax = out.umax.min(ia.umax.min(ib.umax));
                    out.sync();
                    Some(out)
                }
                BinOp::Or => {
                    let mut out = IntInfo::from_bits(w, ia.zero & ib.zero, ia.one | ib.one);
                    out.umin = out.umin.max(ia.umin.max(ib.umin));
                    out.sync();
                    Some(out)
                }
                BinOp::Xor => {
                    let z = (ia.zero & ib.zero) | (ia.one & ib.one);
                    let o = (ia.zero & ib.one) | (ia.one & ib.zero);
                    Some(IntInfo::from_bits(w, z, o))
                }
                BinOp::Shl => {
                    let Some(k) = ib.is_const() else {
                        return Some(IntInfo::top(w));
                    };
                    if k >= u64::from(w) {
                        return Some(IntInfo::top(w));
                    }
                    let k = k as u32;
                    let low_zero = if k == 0 { 0 } else { (1u64 << k) - 1 };
                    let z = ((ia.zero << k) | low_zero) & mask;
                    let o = (ia.one << k) & mask;
                    Some(IntInfo::from_bits(w, z, o))
                }
                BinOp::LShr => {
                    let Some(k) = ib.is_const() else {
                        return Some(IntInfo::top(w));
                    };
                    if k >= u64::from(w) {
                        return Some(IntInfo::top(w));
                    }
                    let k = k as u32;
                    let hi_zero = if k == 0 { 0 } else { mask & !width_mask(w - k) };
                    let z = (ia.zero >> k) | hi_zero;
                    let o = ia.one >> k;
                    let mut out = IntInfo::from_bits(w, z, o);
                    out.umin = out.umin.max(ia.umin >> k);
                    out.umax = out.umax.min(ia.umax >> k);
                    out.sync();
                    Some(out)
                }
                BinOp::AShr => {
                    let Some(k) = ib.is_const() else {
                        return Some(IntInfo::top(w));
                    };
                    if k >= u64::from(w) {
                        return Some(IntInfo::top(w));
                    }
                    let k = k as u32;
                    let hi_mask = if k == 0 { 0 } else { mask & !width_mask(w - k) };
                    let sign_bit = 1u64 << (w - 1);
                    let z = (ia.zero >> k)
                        | if (ia.zero & sign_bit) != 0 {
                            hi_mask
                        } else {
                            0
                        };
                    let o = (ia.one >> k) | if (ia.one & sign_bit) != 0 { hi_mask } else { 0 };
                    let mut out = IntInfo::from_bits(w, z, o);
                    out.smin = out.smin.max(ia.smin >> k);
                    out.smax = out.smax.min(ia.smax >> k);
                    out.sync();
                    Some(out)
                }
                BinOp::URem => {
                    if let Some(d) = ib.is_const() {
                        if d > 0 {
                            let mut out = IntInfo::top(w);
                            out.umax = ia.umax.min(d - 1);
                            out.sync();
                            return Some(out);
                        }
                    }
                    Some(IntInfo::top(w))
                }
                BinOp::UDiv => {
                    if let Some(d) = ib.is_const() {
                        if d > 0 {
                            let mut out = IntInfo::top(w);
                            out.umin = ia.umin / d;
                            out.umax = ia.umax / d;
                            out.sync();
                            return Some(out);
                        }
                    }
                    Some(IntInfo::top(w))
                }
                BinOp::Add => {
                    let mut out = IntInfo::top(w);
                    // Trailing zero bits preserved across addition.
                    let tza = (!ia.zero).trailing_zeros().min(w);
                    let tzb = (!ib.zero).trailing_zeros().min(w);
                    let tz = tza.min(tzb);
                    if tz > 0 {
                        out.zero |= width_mask(tz);
                    }
                    // Unsigned non-wrapping interval.
                    if let Some(hi) = ia.umax.checked_add(ib.umax) {
                        if hi <= mask {
                            out.umin = ia.umin + ib.umin;
                            out.umax = hi;
                        }
                    }
                    // Signed non-wrapping interval.
                    if let (Some(lo), Some(hi)) =
                        (ia.smin.checked_add(ib.smin), ia.smax.checked_add(ib.smax))
                    {
                        if lo >= type_smin(w) && hi <= type_smax(w) {
                            out.smin = lo;
                            out.smax = hi;
                        }
                    }
                    out.sync();
                    Some(out)
                }
                BinOp::Sub => {
                    let mut out = IntInfo::top(w);
                    let tza = (!ia.zero).trailing_zeros().min(w);
                    let tzb = (!ib.zero).trailing_zeros().min(w);
                    let tz = tza.min(tzb);
                    if tz > 0 {
                        out.zero |= width_mask(tz);
                    }
                    if ia.umin >= ib.umax {
                        out.umin = ia.umin - ib.umax;
                        out.umax = ia.umax - ib.umin;
                    }
                    if let (Some(lo), Some(hi)) =
                        (ia.smin.checked_sub(ib.smax), ia.smax.checked_sub(ib.smin))
                    {
                        if lo >= type_smin(w) && hi <= type_smax(w) {
                            out.smin = lo;
                            out.smax = hi;
                        }
                    }
                    out.sync();
                    Some(out)
                }
                _ => Some(IntInfo::top(w)),
            }
        }
        Op::Select { ty, a, b, .. } => {
            let w = int_width(ty)?;
            let ia = val_info(a, w, facts);
            let ib = val_info(b, w, facts);
            Some(ia.join(ib))
        }
        Op::Phi { ty, incoming } => {
            let w = int_width(ty)?;
            let mut acc: Option<IntInfo> = None;
            for (v, _) in incoming {
                let iv = val_info(v, w, facts);
                acc = Some(match acc {
                    None => iv,
                    Some(cur) => cur.join(iv),
                });
            }
            Some(acc.unwrap_or_else(|| IntInfo::top(w)))
        }
        _ => None,
    }
}

/// Evaluate `icmp pred a, b` statically from `IntInfo`, if decided.
fn eval_icmp(pred: &str, a: IntInfo, b: IntInfo) -> Option<bool> {
    if let (Some(ca), Some(cb)) = (a.is_const(), b.is_const()) {
        let sa = sext_to_i64(ca, a.width);
        let sb = sext_to_i64(cb, b.width);
        return Some(match pred {
            "eq" => ca == cb,
            "ne" => ca != cb,
            "slt" => sa < sb,
            "sle" => sa <= sb,
            "sgt" => sa > sb,
            "sge" => sa >= sb,
            "ult" => ca < cb,
            "ule" => ca <= cb,
            "ugt" => ca > cb,
            "uge" => ca >= cb,
            _ => return None,
        });
    }
    match pred {
        "eq" => {
            if (a.one & b.zero) != 0
                || (a.zero & b.one) != 0
                || a.umax < b.umin
                || b.umax < a.umin
                || a.smax < b.smin
                || b.smax < a.smin
            {
                Some(false)
            } else {
                None
            }
        }
        "ne" => eval_icmp("eq", a, b).map(|v| !v),
        "slt" => {
            if a.smax < b.smin {
                Some(true)
            } else if a.smin >= b.smax {
                Some(false)
            } else {
                None
            }
        }
        "sle" => {
            if a.smax <= b.smin {
                Some(true)
            } else if a.smin > b.smax {
                Some(false)
            } else {
                None
            }
        }
        "sgt" => {
            if a.smin > b.smax {
                Some(true)
            } else if a.smax <= b.smin {
                Some(false)
            } else {
                None
            }
        }
        "sge" => {
            if a.smin >= b.smax {
                Some(true)
            } else if a.smax < b.smin {
                Some(false)
            } else {
                None
            }
        }
        "ult" => {
            if a.umax < b.umin {
                Some(true)
            } else if a.umin >= b.umax {
                Some(false)
            } else {
                None
            }
        }
        "ule" => {
            if a.umax <= b.umin {
                Some(true)
            } else if a.umin > b.umax {
                Some(false)
            } else {
                None
            }
        }
        "ugt" => {
            if a.umin > b.umax {
                Some(true)
            } else if a.umax <= b.umin {
                Some(false)
            } else {
                None
            }
        }
        "uge" => {
            if a.umin >= b.umax {
                Some(true)
            } else if a.umax < b.umin {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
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

/// Extract a refinement `(vreg, refined_info)` implied by `icmp pred x, c`
/// holding on a branch edge.
fn refine_from_cmp(pred: &str, width: u32, c_u64: u64) -> Option<IntInfo> {
    let mask = width_mask(width);
    let cu = c_u64 & mask;
    let cs = sext_to_i64(cu, width);
    let mut info = IntInfo::top(width);
    match pred {
        "eq" => return Some(IntInfo::constant(width, cu)),
        "ne" => {
            if cu == 0 {
                info.umin = 1;
            } else if cu == mask {
                info.umax = mask - 1;
            } else if cs == type_smin(width) {
                info.smin = cs + 1;
            } else if cs == type_smax(width) {
                info.smax = cs - 1;
            } else {
                return None;
            }
        }
        "slt" => {
            if cs <= type_smin(width) {
                return None;
            }
            info.smax = cs - 1;
        }
        "sle" => {
            info.smax = cs;
        }
        "sgt" => {
            if cs >= type_smax(width) {
                return None;
            }
            info.smin = cs + 1;
        }
        "sge" => {
            info.smin = cs;
        }
        "ult" => {
            if cu == 0 {
                return None;
            }
            info.umax = cu - 1;
        }
        "ule" => {
            info.umax = cu;
        }
        "ugt" => {
            if cu >= mask {
                return None;
            }
            info.umin = cu + 1;
        }
        "uge" => {
            info.umin = cu;
        }
        _ => return None,
    }
    info.sync();
    Some(info)
}

/// Collect edge refinements implied when `cond` is `taken` (`true` for then-edge,
/// `false` for else-edge).
fn edge_refinements(
    func: &Function,
    defs: &[Option<(usize, usize)>],
    cond: &Val,
    taken: bool,
) -> Vec<(VReg, IntInfo)> {
    let mut out = Vec::new();
    let Val::Reg(cr) = cond else { return out };
    out.push((*cr, IntInfo::constant(1, u64::from(taken))));
    let Some((bi, ii)) = defs.get(cr.0 as usize).copied().flatten() else {
        return out;
    };
    let Op::ICmp { pred, ty, a, b } = &func.blocks[bi].insts[ii].op else {
        return out;
    };
    let Some(w) = int_width(ty) else { return out };
    let eff_pred = if taken {
        *pred
    } else {
        let Some(inv) = invert_pred(pred) else {
            return out;
        };
        inv
    };
    let (reg, pred_for_reg, c) = match (a, b) {
        (Val::Reg(r), Val::Int(c)) => (*r, eff_pred, *c as u64),
        (Val::Reg(r), Val::Zero) => (*r, eff_pred, 0),
        (Val::Int(c), Val::Reg(r)) => {
            let Some(sp) = swap_pred(eff_pred) else {
                return out;
            };
            (*r, sp, *c as u64)
        }
        (Val::Zero, Val::Reg(r)) => {
            let Some(sp) = swap_pred(eff_pred) else {
                return out;
            };
            (*r, sp, 0)
        }
        _ => return out,
    };
    if let Some(ref_info) = refine_from_cmp(pred_for_reg, w, c) {
        out.push((reg, ref_info));
    }
    // `(x & mask) == 0` implies `x.zero |= mask`.
    if pred_for_reg == "eq" && (c & width_mask(w)) == 0 {
        if let Some((mbi, mii)) = defs.get(reg.0 as usize).copied().flatten() {
            if let Op::Bin {
                op: BinOp::And,
                ty: mty,
                a: ma,
                b: mb,
            } = &func.blocks[mbi].insts[mii].op
            {
                if mty == ty {
                    let pair = match (ma, mb) {
                        (Val::Reg(x), Val::Int(m)) => Some((*x, *m as u64)),
                        (Val::Int(m), Val::Reg(x)) => Some((*x, *m as u64)),
                        _ => None,
                    };
                    if let Some((x, m)) = pair {
                        out.push((x, IntInfo::from_bits(w, m & width_mask(w), 0)));
                    }
                }
            }
        }
    }
    out
}

/// Build dominator-tree children lists from `idom`.
fn dom_children(n: usize, idom: &[Option<BlockId>]) -> Vec<Vec<BlockId>> {
    let mut children = vec![Vec::new(); n];
    for (b, parent) in idom.iter().enumerate() {
        if let Some(p) = *parent {
            if p.0 as usize != b {
                children[p.0 as usize].push(BlockId(b as u32));
            }
        }
    }
    children
}

/// Run known-bits and value-range simplification on `func` (`-O2` only).
pub fn run(func: &mut Function) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    let n_vregs = func.vreg_types.len();
    let rpo = reverse_postorder(func);

    // 1. Compute base known-bits / value-range facts (2 RPO passes).
    let mut facts: Vec<Option<IntInfo>> = vec![None; n_vregs];
    for _ in 0..2 {
        let mut any = false;
        for &b in &rpo {
            for inst in &func.blocks[b.0 as usize].insts {
                let Some(def) = inst.def else { continue };
                if let Some(info) = transfer_op(&inst.op, &facts) {
                    if facts[def.0 as usize] != Some(info) {
                        facts[def.0 as usize] = Some(info);
                        any = true;
                    }
                }
            }
        }
        if !any {
            break;
        }
    }

    // Build def-site map and use counts for pattern lookups.
    let mut defs: Vec<Option<(usize, usize)>> = vec![None; n_vregs];
    let mut uses: Vec<u32> = vec![0; n_vregs];
    let mut count_use = |v: &Val| {
        if let Val::Reg(r) = v {
            if let Some(slot) = uses.get_mut(r.0 as usize) {
                *slot += 1;
            }
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            for_each_op_use(&inst.op, &mut count_use);
        }
        for_each_term_use(&block.term, &mut count_use);
    }
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Some(d) = inst.def {
                defs[d.0 as usize] = Some((bi, ii));
            }
        }
    }

    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let children = dom_children(func.blocks.len(), &idom);

    // 2. Dominator-tree DFS with scoped branch-edge refinements.
    struct Edit {
        block: usize,
        index: usize,
        new_op: Op,
    }
    struct InsertBefore {
        block: usize,
        index: usize,
        extra: Vec<Inst>,
        new_op: Op,
    }

    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut edits: Vec<Edit> = Vec::new();
    let mut inserts: Vec<InsertBefore> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn visit(
        b: BlockId,
        func: &Function,
        defs: &[Option<(usize, usize)>],
        uses: &[u32],
        preds: &[Vec<BlockId>],
        children: &[Vec<BlockId>],
        facts: &mut [Option<IntInfo>],
        subst: &mut FastMap<VReg, Val>,
        edits: &mut Vec<Edit>,
        inserts: &mut Vec<InsertBefore>,
        next_vreg: &mut u32,
        new_vreg_types: &mut Vec<Ty>,
    ) {
        let bi = b.0 as usize;
        let mut saved_local: Vec<(VReg, Option<IntInfo>)> = Vec::new();

        for (ii, inst) in func.blocks[bi].insts.iter().enumerate() {
            let Some(def) = inst.def else { continue };

            // Recompute transfer under current scoped facts.
            if let Some(info) = transfer_op(&inst.op, facts) {
                if let Some(c) = info.is_const() {
                    if removable(&inst.op) && !matches!(&inst.op, Op::Phi { .. }) {
                        subst.insert(def, Val::Int(u128::from(c)));
                        continue;
                    }
                }
                let prev = facts[def.0 as usize];
                let merged = match prev {
                    Some(p) if p.width == info.width => p.meet(info),
                    _ => info,
                };
                if prev != Some(merged) {
                    saved_local.push((def, prev));
                    facts[def.0 as usize] = Some(merged);
                }
            }

            match &inst.op {
                // Fold `icmp` decided by known bits / value ranges.
                Op::ICmp { pred, ty, a, b } => {
                    if let Some(w) = int_width(ty) {
                        let ia = val_info(a, w, facts);
                        let ib = val_info(b, w, facts);
                        if let Some(res) = eval_icmp(pred, ia, ib) {
                            subst.insert(def, Val::Int(u128::from(res)));
                            continue;
                        }
                    }
                }
                // Drop redundant `and x, m` / `or x, m`, and turn `sdiv`/`srem`
                // of non-negative values into `udiv`/`urem`.
                Op::Bin { op, ty, a, b } => {
                    if let Some(w) = int_width(ty) {
                        let mask = width_mask(w);
                        match op {
                            BinOp::And => {
                                let ia = val_info(a, w, facts);
                                let ib = val_info(b, w, facts);
                                if let Some(m) = ib.is_const() {
                                    if ((!m) & mask & !ia.zero) == 0 {
                                        subst.insert(def, a.clone());
                                        continue;
                                    }
                                }
                                if let Some(m) = ia.is_const() {
                                    if ((!m) & mask & !ib.zero) == 0 {
                                        subst.insert(def, b.clone());
                                        continue;
                                    }
                                }
                            }
                            BinOp::Or => {
                                let ia = val_info(a, w, facts);
                                let ib = val_info(b, w, facts);
                                if let Some(m) = ib.is_const() {
                                    if ((m & mask) & !ia.one) == 0 {
                                        subst.insert(def, a.clone());
                                        continue;
                                    }
                                }
                                if let Some(m) = ia.is_const() {
                                    if ((m & mask) & !ib.one) == 0 {
                                        subst.insert(def, b.clone());
                                        continue;
                                    }
                                }
                            }
                            BinOp::SDiv | BinOp::SRem => {
                                let ia = val_info(a, w, facts);
                                let ib = val_info(b, w, facts);
                                if ia.is_nonneg() {
                                    if let Some(d) = ib.is_const() {
                                        let sd = sext_to_i64(d, w);
                                        if sd > 0 {
                                            let new_bin = if *op == BinOp::SDiv {
                                                BinOp::UDiv
                                            } else {
                                                BinOp::URem
                                            };
                                            edits.push(Edit {
                                                block: bi,
                                                index: ii,
                                                new_op: Op::Bin {
                                                    op: new_bin,
                                                    ty: ty.clone(),
                                                    a: a.clone(),
                                                    b: b.clone(),
                                                },
                                            });
                                        }
                                    }
                                }
                            }
                            // Fold `((x >> k) & m) << s` -> `(x >> (k - s)) & (m << s)`
                            // when `0 < s <= k < width`.
                            BinOp::Shl => {
                                if let (Val::Reg(lhs), Val::Int(s_raw)) = (a, b) {
                                    let s = *s_raw as u64;
                                    if s > 0
                                        && s < u64::from(w)
                                        && uses.get(lhs.0 as usize) == Some(&1)
                                    {
                                        if let Some((sh_reg_id, x, shift_op, k, m)) =
                                            match_shift_mask(func, defs, *lhs, w)
                                        {
                                            if k >= s
                                                && k < u64::from(w)
                                                && (k == s
                                                    || uses.get(sh_reg_id.0 as usize) == Some(&1))
                                            {
                                                let new_m = (m << s) & mask;
                                                let new_k = k - s;
                                                if new_k == 0 {
                                                    edits.push(Edit {
                                                        block: bi,
                                                        index: ii,
                                                        new_op: Op::Bin {
                                                            op: BinOp::And,
                                                            ty: ty.clone(),
                                                            a: x,
                                                            b: Val::Int(u128::from(new_m)),
                                                        },
                                                    });
                                                } else {
                                                    let sh_reg = VReg(*next_vreg);
                                                    *next_vreg += 1;
                                                    new_vreg_types.push(ty.clone());
                                                    inserts.push(InsertBefore {
                                                        block: bi,
                                                        index: ii,
                                                        extra: vec![Inst {
                                                            def: Some(sh_reg),
                                                            op: Op::Bin {
                                                                op: shift_op,
                                                                ty: ty.clone(),
                                                                a: x,
                                                                b: Val::Int(u128::from(new_k)),
                                                            },
                                                        }],
                                                        new_op: Op::Bin {
                                                            op: BinOp::And,
                                                            ty: ty.clone(),
                                                            a: Val::Reg(sh_reg),
                                                            b: Val::Int(u128::from(new_m)),
                                                        },
                                                    });
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // `sext` -> `zext` when non-negative; collapse double ext and trunc(ext).
                Op::Cast { op, from, a, to } => {
                    if let (Some(fw), Some(tw)) = (int_width(from), int_width(to)) {
                        match op {
                            CastOp::SExt if tw > fw => {
                                let ia = val_info(a, fw, facts);
                                if ia.is_nonneg() {
                                    edits.push(Edit {
                                        block: bi,
                                        index: ii,
                                        new_op: Op::Cast {
                                            op: CastOp::ZExt,
                                            from: from.clone(),
                                            a: a.clone(),
                                            to: to.clone(),
                                        },
                                    });
                                } else if let Val::Reg(r) = a {
                                    if let Some((sbi, sii)) =
                                        defs.get(r.0 as usize).copied().flatten()
                                    {
                                        if let Op::Cast {
                                            op: CastOp::SExt,
                                            from: inner_from,
                                            a: inner_a,
                                            to: inner_to,
                                        } = &func.blocks[sbi].insts[sii].op
                                        {
                                            if inner_to == from && int_width(inner_from).is_some() {
                                                edits.push(Edit {
                                                    block: bi,
                                                    index: ii,
                                                    new_op: Op::Cast {
                                                        op: CastOp::SExt,
                                                        from: inner_from.clone(),
                                                        a: inner_a.clone(),
                                                        to: to.clone(),
                                                    },
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                            CastOp::ZExt if tw > fw => {
                                if let Val::Reg(r) = a {
                                    if let Some((sbi, sii)) =
                                        defs.get(r.0 as usize).copied().flatten()
                                    {
                                        if let Op::Cast {
                                            op: CastOp::ZExt,
                                            from: inner_from,
                                            a: inner_a,
                                            to: inner_to,
                                        } = &func.blocks[sbi].insts[sii].op
                                        {
                                            if inner_to == from && int_width(inner_from).is_some() {
                                                edits.push(Edit {
                                                    block: bi,
                                                    index: ii,
                                                    new_op: Op::Cast {
                                                        op: CastOp::ZExt,
                                                        from: inner_from.clone(),
                                                        a: inner_a.clone(),
                                                        to: to.clone(),
                                                    },
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                            CastOp::Trunc if tw < fw => {
                                if let Val::Reg(r) = a {
                                    if let Some((sbi, sii)) =
                                        defs.get(r.0 as usize).copied().flatten()
                                    {
                                        if let Op::Cast {
                                            op: CastOp::ZExt | CastOp::SExt,
                                            from: inner_from,
                                            a: inner_a,
                                            to: inner_to,
                                        } = &func.blocks[sbi].insts[sii].op
                                        {
                                            if inner_to == from && inner_from == to {
                                                subst.insert(def, inner_a.clone());
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // Lua decode: `PtrIndex(base, idx, 2^s)` where `idx` is
                // `((x >> k) & m)` or `zext((x >> k) & m)` with `0 < s <= k`,
                // `(m << s)` fitting in `idx`'s unsigned range without overflow.
                Op::PtrIndex {
                    base,
                    index_ty,
                    index: Val::Reg(idx_reg),
                    scale,
                } if *scale > 1 && (*scale as u64).is_power_of_two() => {
                    let s = (*scale as u64).trailing_zeros() as u64;
                    if let Some(iw) = int_width(index_ty) {
                        if uses.get(idx_reg.0 as usize) == Some(&1) {
                            if let Some((and_id, sh_id, src_ty, src_w, x, shift_op, k, m)) =
                                match_index_shift_mask(func, defs, *idx_reg, iw)
                            {
                                let ok_uses = uses.get(and_id.0 as usize) == Some(&1)
                                    && (k == s || uses.get(sh_id.0 as usize) == Some(&1));
                                if ok_uses {
                                    let src_mask = width_mask(src_w);
                                    // Ensure `m << s` fits without losing bits AND remains non-negative
                                    // if `index_ty` is sign-extended by `PtrIndex`.
                                    let max_safe = if iw < 64 {
                                        (1u64 << (iw - 1)) - 1
                                    } else {
                                        i64::MAX as u64
                                    };
                                    if k >= s
                                        && k < u64::from(src_w)
                                        && s < u64::from(src_w)
                                        && (m >> (u64::from(src_w) - s)) == 0
                                        && ((m << s) & src_mask) <= max_safe
                                    {
                                        let new_m = (m << s) & src_mask;
                                        let new_k = k - s;
                                        let mut extra = Vec::new();
                                        let masked_val = if new_k == 0 {
                                            let and_reg = VReg(*next_vreg);
                                            *next_vreg += 1;
                                            new_vreg_types.push(src_ty.clone());
                                            extra.push(Inst {
                                                def: Some(and_reg),
                                                op: Op::Bin {
                                                    op: BinOp::And,
                                                    ty: src_ty.clone(),
                                                    a: x,
                                                    b: Val::Int(u128::from(new_m)),
                                                },
                                            });
                                            Val::Reg(and_reg)
                                        } else {
                                            let sh_reg = VReg(*next_vreg);
                                            *next_vreg += 1;
                                            new_vreg_types.push(src_ty.clone());
                                            extra.push(Inst {
                                                def: Some(sh_reg),
                                                op: Op::Bin {
                                                    op: shift_op,
                                                    ty: src_ty.clone(),
                                                    a: x,
                                                    b: Val::Int(u128::from(new_k)),
                                                },
                                            });
                                            let and_reg = VReg(*next_vreg);
                                            *next_vreg += 1;
                                            new_vreg_types.push(src_ty.clone());
                                            extra.push(Inst {
                                                def: Some(and_reg),
                                                op: Op::Bin {
                                                    op: BinOp::And,
                                                    ty: src_ty.clone(),
                                                    a: Val::Reg(sh_reg),
                                                    b: Val::Int(u128::from(new_m)),
                                                },
                                            });
                                            Val::Reg(and_reg)
                                        };
                                        let final_idx = if src_w == iw {
                                            masked_val
                                        } else {
                                            let ext_reg = VReg(*next_vreg);
                                            *next_vreg += 1;
                                            new_vreg_types.push(index_ty.clone());
                                            extra.push(Inst {
                                                def: Some(ext_reg),
                                                op: Op::Cast {
                                                    op: CastOp::ZExt,
                                                    from: src_ty,
                                                    a: masked_val,
                                                    to: index_ty.clone(),
                                                },
                                            });
                                            Val::Reg(ext_reg)
                                        };
                                        inserts.push(InsertBefore {
                                            block: bi,
                                            index: ii,
                                            extra,
                                            new_op: Op::PtrIndex {
                                                base: base.clone(),
                                                index_ty: index_ty.clone(),
                                                index: final_idx,
                                                scale: 1,
                                            },
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Recurse into dominator-tree children, pushing branch-edge refinements
        // when `b -> child` is the unique predecessor edge.
        for &child in &children[bi] {
            let mut saved_edge: Vec<(VReg, Option<IntInfo>)> = Vec::new();
            if preds[child.0 as usize].len() == 1 {
                if let Term::CondBr(cond, then_bb, else_bb) = &func.blocks[bi].term {
                    if then_bb != else_bb && (child == *then_bb || child == *else_bb) {
                        let taken = child == *then_bb;
                        for (vr, ref_info) in edge_refinements(func, defs, cond, taken) {
                            let prev = facts[vr.0 as usize];
                            let merged = match prev {
                                Some(p) if p.width == ref_info.width => p.meet(ref_info),
                                _ => ref_info,
                            };
                            if prev != Some(merged) {
                                saved_edge.push((vr, prev));
                                facts[vr.0 as usize] = Some(merged);
                            }
                        }
                    }
                }
            }
            visit(
                child,
                func,
                defs,
                uses,
                preds,
                children,
                facts,
                subst,
                edits,
                inserts,
                next_vreg,
                new_vreg_types,
            );
            for (vr, prev) in saved_edge.into_iter().rev() {
                facts[vr.0 as usize] = prev;
            }
        }

        for (vr, prev) in saved_local.into_iter().rev() {
            facts[vr.0 as usize] = prev;
        }
    }

    let mut next_vreg = func.vreg_types.len() as u32;
    let mut new_vreg_types = Vec::new();
    visit(
        BlockId(0),
        func,
        &defs,
        &uses,
        &preds,
        &children,
        &mut facts,
        &mut subst,
        &mut edits,
        &mut inserts,
        &mut next_vreg,
        &mut new_vreg_types,
    );

    if subst.is_empty() && edits.is_empty() && inserts.is_empty() {
        return false;
    }

    func.vreg_types.extend(new_vreg_types);

    for edit in edits {
        func.blocks[edit.block].insts[edit.index].op = edit.new_op;
    }

    // Apply insertions in reverse index order per block so earlier indices stay valid.
    inserts.sort_by(|a, b| b.block.cmp(&a.block).then_with(|| b.index.cmp(&a.index)));
    for ins in inserts {
        let insts = &mut func.blocks[ins.block].insts;
        insts[ins.index].op = ins.new_op;
        if !ins.extra.is_empty() {
            insts.splice(ins.index..ins.index, ins.extra);
        }
    }

    if !subst.is_empty() {
        // Resolve transitive substitutions (e.g. a -> b -> c) before rewriting.
        let keys: Vec<VReg> = subst.keys().copied().collect();
        for k in keys {
            let mut cur = subst[&k].clone();
            for _ in 0..16 {
                if let Val::Reg(r) = cur {
                    if let Some(next) = subst.get(&r) {
                        cur = next.clone();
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

/// Match `reg = (x >> k) & m` where `>>` is `LShr` or `AShr` with constant `k` and `m`.
fn match_shift_mask(
    func: &Function,
    defs: &[Option<(usize, usize)>],
    reg: VReg,
    w: u32,
) -> Option<(VReg, Val, BinOp, u64, u64)> {
    let (bi, ii) = defs.get(reg.0 as usize).copied().flatten()?;
    let Op::Bin {
        op: BinOp::And,
        ty,
        a,
        b,
    } = &func.blocks[bi].insts[ii].op
    else {
        return None;
    };
    if int_width(ty) != Some(w) {
        return None;
    }
    let (sh_reg, mask_val) = match (a, b) {
        (Val::Reg(r), Val::Int(m)) => (*r, (*m as u64) & width_mask(w)),
        (Val::Int(m), Val::Reg(r)) => (*r, (*m as u64) & width_mask(w)),
        _ => return None,
    };
    let (sbi, sii) = defs.get(sh_reg.0 as usize).copied().flatten()?;
    let Op::Bin {
        op: sop @ (BinOp::LShr | BinOp::AShr),
        ty: sty,
        a: sa,
        b: Val::Int(k),
    } = &func.blocks[sbi].insts[sii].op
    else {
        return None;
    };
    if sty != ty {
        return None;
    }
    Some((sh_reg, sa.clone(), *sop, *k as u64, mask_val))
}

type IndexShiftMask = (VReg, VReg, Ty, u32, Val, BinOp, u64, u64);

/// Match `idx_reg` as either `(x >> k) & m` or `zext/sext((x >> k) & m)` for `PtrIndex`.
fn match_index_shift_mask(
    func: &Function,
    defs: &[Option<(usize, usize)>],
    idx_reg: VReg,
    iw: u32,
) -> Option<IndexShiftMask> {
    if let Some((sh_reg, x, sop, k, m)) = match_shift_mask(func, defs, idx_reg, iw) {
        return Some((idx_reg, sh_reg, Ty::Int(iw), iw, x, sop, k, m));
    }
    let (bi, ii) = defs.get(idx_reg.0 as usize).copied().flatten()?;
    let Op::Cast {
        op: CastOp::ZExt | CastOp::SExt,
        from,
        a: Val::Reg(inner),
        to,
    } = &func.blocks[bi].insts[ii].op
    else {
        return None;
    };
    if int_width(to) != Some(iw) {
        return None;
    }
    let fw = int_width(from)?;
    if fw >= iw {
        return None;
    }
    let (sh_reg, x, sop, k, m) = match_shift_mask(func, defs, *inner, fw)?;
    // If the cast was `SExt`, require that the sign bit of `m` is 0 so `sext == zext`.
    if (m & (1u64 << (fw - 1))) != 0 {
        return None;
    }
    Some((*inner, sh_reg, from.clone(), fw, x, sop, k, m))
}
