//! Register-aware instruction selection at `-O1` (milestone M14,
//! docs/BACKEND_DESIGN.md).
//!
//! The patterns in [`super::isel`] load every operand into `%rax` /
//! `%rcx`, run the operation there and copy the result to its home, and
//! they save any live `%rax` / `%rcx` / `%rdx` home around each
//! instruction. Here the common integer operations run on the allocated
//! locations instead: the result is computed in its own home register
//! (or in `%r11` and stored once, for a value with a frame slot), and the
//! second operand is a register, a frame slot (`N(%rbp)`) or an
//! immediate when it fits the instruction's 32-bit immediate field
//! (Intel SDM vol. 2, "ADD", "IMUL", "LEA", "CMOVcc", "SETcc", "MOVZX",
//! "MOVSX"). These patterns write only the result's register, `%r10` and
//! `%r11` (never homes), so nothing else needs to be evicted around them.
//!
//! A pattern applies only when every operand has a location it can read
//! without help; anything else (odd widths such as `i24`, `i128`,
//! division, floating point, thread-local symbols, ...) takes the
//! general path in [`super::isel`]. `-O0` never comes here, so its
//! assembly stays byte-identical.

use super::addr::Mem;
use super::bir::*;
use super::isel::{
    condition, is_pair, mem_bytes, move_width, odd_bits, signed_imm, suffix, width, Gen, Reg,
};

/// Where an operand can be read directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loc {
    /// A general-purpose register.
    R(Reg),
    /// An 8-byte frame slot at this offset from `%rbp` (the value is in
    /// its low bytes).
    M(i64),
    /// A constant that fits a sign-extended 32-bit immediate.
    I(i64),
}

impl Loc {
    /// The operand in AT&T syntax at `bytes` bytes.
    pub(super) fn text(self, bytes: u32) -> String {
        match self {
            Loc::R(r) => r.name(bytes).to_string(),
            Loc::M(at) => format!("{at}(%rbp)"),
            Loc::I(x) => format!("${x}"),
        }
    }
}

/// Where a result goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dest {
    R(Reg),
    Slot(i64),
}

impl Dest {
    /// The register the result is computed in.
    fn reg(self) -> Reg {
        match self {
            Dest::R(r) => r,
            Dest::Slot(_) => Reg::R11,
        }
    }
}

/// The `setcc` / `jcc` suffix that keeps the meaning of `cc` with the
/// two compared operands swapped.
pub(super) fn swap_cc(cc: &'static str) -> &'static str {
    match cc {
        "a" => "b",
        "ae" => "be",
        "b" => "a",
        "be" => "ae",
        "g" => "l",
        "ge" => "le",
        "l" => "g",
        "le" => "ge",
        other => other,
    }
}

/// A plain integer or pointer type of 1, 2, 4 or 8 bytes (an `i1` too):
/// no odd width, no pair.
fn plain_int(ty: &Ty) -> Option<(u32, bool)> {
    if odd_bits(ty).is_some() || is_pair(ty) || !matches!(ty, Ty::Int(_) | Ty::Ptr) {
        return None;
    }
    width(ty).ok()
}

impl Gen<'_> {
    /// Where `val` (of the plain integer type `ty`) can be read without
    /// emitting anything, or `None`.
    pub(super) fn loc(&self, ty: &Ty, val: &Val) -> Option<Loc> {
        let (bytes, _) = plain_int(ty)?;
        match val {
            Val::Reg(v) => {
                if self.folded_ptrs.contains_key(v) {
                    None
                } else if let Some(at) = self.evac.get(v) {
                    Some(Loc::M(*at))
                } else if let Some(home) = self.home(*v) {
                    Some(Loc::R(home))
                } else if let Some(remat) = self.alloc.o2_remat(*v) {
                    match remat {
                        super::regalloc::o2::RematKind::Imm(x) if i32::try_from(*x).is_ok() => {
                            Some(Loc::I(*x))
                        }
                        _ => None,
                    }
                } else if self.xmm_home(*v).is_some() || self.frame.fixed.contains_key(v) {
                    None
                } else {
                    self.frame.slot[v.0 as usize].map(Loc::M)
                }
            }
            Val::Int(bits) => {
                let x = signed_imm(*bits, bytes);
                i32::try_from(x).ok().map(|_| Loc::I(x))
            }
            Val::Null | Val::Undef | Val::Poison | Val::Zero => Some(Loc::I(0)),
            _ => None,
        }
    }

    /// An 8-byte integer constant that does not fit a sign-extended
    /// 32-bit immediate (M23). The patterns below put it in `%r10` with
    /// one `movabs` (Intel SDM vol. 2, "MOV": the only form with a 64-bit
    /// immediate) and operate on the homes, instead of taking the general
    /// path through `%rax` and `%rcx`.
    fn wide_imm(&self, ty: &Ty, val: &Val) -> Option<i64> {
        let (bytes, _) = plain_int(ty)?;
        match val {
            Val::Int(bits) if bytes == 8 => {
                let x = signed_imm(*bits, 8);
                i32::try_from(x).is_err().then_some(x)
            }
            _ => None,
        }
    }

    /// Whether [`Gen::load`] can put `val` in a register touching nothing
    /// but that register (no thread-local address, no `%r11` offset).
    fn loadable(&self, val: &Val) -> bool {
        match val {
            Val::Reg(v) => self.xmm_home(*v).is_none(),
            Val::Int(_) | Val::Null | Val::Undef | Val::Poison | Val::Zero => true,
            Val::Sym(name, offset) => {
                !self.info.thread_locals.contains(name) && i32::try_from(*offset).is_ok()
            }
            Val::BlockAddr(..) => true,
            Val::Float(_) | Val::FloatPair(..) => false,
        }
    }

    /// Where the integer result `def` goes, or `None` for a value with
    /// an SSE home or no location.
    fn dest(&self, def: Option<VReg>) -> Option<Dest> {
        let def = def?;
        if let Some(r) = self.home(def) {
            return Some(Dest::R(r));
        }
        if self.alloc.o2_remat(def).is_some()
            || self.xmm_home(def).is_some()
            || self.frame.fixed.contains_key(&def)
        {
            return None;
        }
        self.frame.slot[def.0 as usize].map(Dest::Slot)
    }

    /// Store the result computed in `%r11` to its slot, if it has one.
    fn finish(&mut self, dest: Dest, bytes: u32) {
        if let Dest::Slot(at) = dest {
            self.ins(&format!(
                "mov{} {}, {at}(%rbp)",
                suffix(bytes),
                Reg::R11.name(bytes)
            ));
        }
    }

    /// Emit `inst` with a register-aware pattern if one applies, and say
    /// whether it did. Nothing is emitted when the answer is `false`.
    /// These patterns write only the result's location, `%r10` and
    /// `%r11`, so the caller does not evict `TEMP` homes around them.
    pub(super) fn try_direct(&mut self, inst: &Inst) -> Result<bool, String> {
        if !self.info.regalloc {
            return Ok(false);
        }
        let def = inst.def;
        match &inst.op {
            Op::Bin { op, ty, a, b } => self.direct_bin(def, *op, ty, a, b),
            Op::ICmp { pred, ty, a, b } => {
                if def.is_some_and(|d| self.icmp_feeds_condbr(d, self.block)) {
                    return Ok(false);
                }
                self.direct_icmp(def, pred, ty, a, b)
            }
            Op::Cast { op, from, a, to } => self.direct_cast(def, *op, from, a, to),
            Op::Select { ty, cond, a, b } => self.direct_select(def, ty, cond, a, b),
            Op::PtrOff { base, offset } => {
                if def.is_some_and(|d| self.fold_away_ptr(d, base, *offset, None)) {
                    return Ok(true);
                }
                if def.is_some_and(|d| self.fold_in_place(d, base, *offset)) {
                    return Ok(true);
                }
                self.direct_ptroff(def, base, *offset)
            }
            Op::PtrIndex {
                base,
                index_ty,
                index,
                scale,
            } => {
                if def.is_some_and(|d| {
                    self.fold_away_ptr(d, base, 0, Some((index, index_ty, *scale)))
                }) {
                    return Ok(true);
                }
                self.direct_ptrindex(def, base, index_ty, index, *scale)
            }
            Op::Load {
                ty,
                ptr,
                atomic: None,
                volatile,
                ..
            } => self.direct_load(def, ty, ptr, *volatile),
            Op::ExtractValue { agg_ty, agg, index } => {
                self.direct_extract(def, agg_ty, agg, *index)
            }
            Op::InsertValue {
                agg_ty,
                agg,
                val_ty,
                val,
                index,
            } => self.direct_insert(def, agg_ty, agg, val_ty, val, *index),
            Op::Store {
                ty,
                val,
                ptr,
                atomic: None,
                ..
            } => self.direct_store(ty, val, ptr),
            _ => Ok(false),
        }
    }

    fn direct_bin(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<bool, String> {
        let Some((bytes, is_bool)) = plain_int(ty) else {
            return Ok(false);
        };
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        // M54 (mem_alu_o2): consume a single-use folded load directly as a
        // memory operand (add/sub/and/or/xor mem, reg).
        if self.info.mem_alu_o2 {
            if let (Dest::R(dr), true) = (
                dest,
                matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor
                ) && matches!(bytes, 4 | 8),
            ) {
                let folded = match (a, b) {
                    (Val::Reg(r), other)
                        if self.folded_load_alu.contains_key(r) && op != BinOp::Sub =>
                    {
                        Some((*r, other))
                    }
                    (other, Val::Reg(r)) if self.folded_load_alu.contains_key(r) => {
                        Some((*r, other))
                    }
                    _ => None,
                };
                if let Some((fr, other)) = folded {
                    if self.loc(ty, other) == Some(Loc::R(dr)) {
                        let (mem, _) = self.folded_load_alu.remove(&fr).expect("checked");
                        let mn = match op {
                            BinOp::Add => "add",
                            BinOp::Sub => "sub",
                            BinOp::And => "and",
                            BinOp::Or => "or",
                            BinOp::Xor => "xor",
                            _ => unreachable!(),
                        };
                        let s = suffix(bytes);
                        self.ins(&format!("{mn}{s} {}, {}", mem.operand(), dr.name(bytes)));
                        return Ok(true);
                    }
                }
            }
        }
        let commutative = matches!(
            op,
            BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor
        );
        let (mut a, mut b) = (a, b);
        // A constant first operand of a commutative operation goes second,
        // where it can be an immediate.
        if commutative
            && matches!(self.loc(ty, a), Some(Loc::I(_)))
            && !matches!(self.loc(ty, b), Some(Loc::I(_)))
        {
            std::mem::swap(&mut a, &mut b);
        }
        let wide = match self.loc(ty, b) {
            Some(_) => None,
            None => self.wide_imm(ty, b),
        };
        let lb = match (self.loc(ty, b), wide) {
            (Some(lb), _) => lb,
            (None, Some(_)) if !matches!(op, BinOp::Shl | BinOp::LShr | BinOp::AShr) => {
                // The constant goes to %r10 (below, once nothing can
                // decline); the result is never computed in %r10.
                if !self.loadable(a) {
                    return Ok(false);
                }
                Loc::R(Reg::R10)
            }
            _ => return Ok(false),
        };
        let name = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::Xor => "xor",
            BinOp::Mul if !is_bool => "imul",
            BinOp::Shl | BinOp::LShr | BinOp::AShr if !is_bool => {
                // A constant count below the width (a larger one is
                // poison in LLVM IR, but keep the general path for it),
                // or a count that can be put in %cl.
                match lb {
                    Loc::I(n) if (0..(8 * bytes as i64)).contains(&n) => {}
                    Loc::I(_) => return Ok(false),
                    _ => return self.direct_shift_cl(def, op, ty, a, b, lb),
                }
                match op {
                    BinOp::Shl => "shl",
                    BinOp::LShr => "shr",
                    _ => "sar",
                }
            }
            _ => return Ok(false),
        };
        let d = dest.reg();
        let la = self.loc(ty, a);
        let s = suffix(bytes);
        if let Some(x) = wide {
            self.ins(&format!("movabsq ${x}, %r10"));
        }
        // A shift by zero is a copy.
        if lb == Loc::I(0) && matches!(op, BinOp::Shl | BinOp::LShr | BinOp::AShr) {
            if !self.loadable(a) {
                return Ok(false);
            }
            self.load(ty, a, d)?;
            self.finish(dest, bytes);
            return Ok(true);
        }
        // The result register already holds the second operand.
        if lb == Loc::R(d) && la != Some(Loc::R(d)) {
            let Some(la) = la else {
                return Ok(false);
            };
            if commutative {
                self.emit_bin_op(name, bytes, la, d);
            } else if op == BinOp::Sub {
                // d = a - d = -d + a.
                self.ins(&format!("neg{s} {}", d.name(bytes)));
                self.ins(&format!("add{s} {}, {}", la.text(bytes), d.name(bytes)));
            } else {
                return Ok(false);
            }
        } else if let (Some(Loc::R(ra)), true, true) = (
            la,
            matches!(op, BinOp::Add | BinOp::Sub) && matches!(bytes, 4 | 8),
            la != Some(Loc::R(d)),
        ) {
            // Three-operand add with `lea`, which also leaves the flags.
            let addr = match (op, lb) {
                (BinOp::Add, Loc::I(x)) => Some(format!("{x}({})", ra.name(8))),
                (BinOp::Sub, Loc::I(x)) if x != i64::from(i32::MIN) => {
                    Some(format!("{}({})", -x, ra.name(8)))
                }
                (BinOp::Add, Loc::R(rb)) => Some(format!("({},{})", ra.name(8), rb.name(8))),
                _ => None,
            };
            match addr {
                Some(addr) => self.ins(&format!("lea{s} {addr}, {}", d.name(bytes))),
                None => {
                    self.ins(&format!("movq {}, {}", ra.name(8), d.name(8)));
                    self.emit_bin_op(name, bytes, lb, d);
                }
            }
        } else if let (true, BinOp::And, Loc::I(mask @ (0xff | 0xffff)), Some(Loc::R(ra)), true) = (
            self.info.mem_alu_o2,
            op,
            lb,
            la,
            matches!(bytes, 4 | 8) && la != Some(Loc::R(d)),
        ) {
            // M54 (mem_alu_o2): zero-extending byte/word mask into a distinct
            // destination register is a single movzbl/movzwl (32-bit write
            // zero-extends to 64 bits on x86-64).
            if mask == 0xff {
                self.ins(&format!("movzbl {}, {}", ra.name(1), d.name(4)));
            } else {
                self.ins(&format!("movzwl {}, {}", ra.name(2), d.name(4)));
            }
        } else if let (BinOp::Mul, Loc::I(x), Some(src @ (Loc::R(_) | Loc::M(_)))) = (op, lb, la) {
            // M39: a product by a constant is written straight into the
            // result register, so the source register (still live when it
            // is not the result) needs no copy first.
            self.mul_imm(bytes, src, x, d);
        } else {
            if !self.loadable(a) {
                return Ok(false);
            }
            self.load(ty, a, d)?;
            self.emit_bin_op(name, bytes, lb, d);
        }
        if is_bool {
            self.ins(&format!("andb $1, {}", d.name(1)));
        }
        self.finish(dest, bytes);
        Ok(true)
    }

    /// A shift by a variable count: the count goes to `%cl` (the only
    /// count register, Intel SDM vol. 2, "SAL/SAR/SHL/SHR") when `%rcx`
    /// holds no other live value, and the shift runs in the result's
    /// home, so `%rax` is not used.
    fn direct_shift_cl(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        ty: &Ty,
        a: &Val,
        b: &Val,
        lb: Loc,
    ) -> Result<bool, String> {
        let Some((bytes, _)) = plain_int(ty) else {
            return Ok(false);
        };
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let d = dest.reg();
        let la = self.loc(ty, a);
        if d == Reg::Cx || la == Some(Loc::R(Reg::Cx)) || lb == Loc::R(d) || !self.loadable(a) {
            return Ok(false);
        }
        let operand = |v: VReg| *a == Val::Reg(v) || *b == Val::Reg(v);
        let pos = self.pos;
        let mut live = std::mem::take(&mut self.live_buf);
        self.homes.live_across(&[Reg::Cx], pos, &mut live);
        let busy = live.iter().any(|&i| {
            let iv = &self.alloc.intervals[i];
            !operand(iv.reg) && self.alloc.home_at(iv.reg, pos) == Some(Reg::Cx)
        });
        self.live_buf = live;
        if busy {
            return Ok(false);
        }
        if lb != Loc::R(Reg::Cx) {
            self.ins(&format!("movq {}, %rcx", lb.text(8)));
        }
        self.load(ty, a, d)?;
        let name = match op {
            BinOp::Shl => "shl",
            BinOp::LShr => "shr",
            _ => "sar",
        };
        self.ins(&format!("{name}{} %cl, {}", suffix(bytes), d.name(bytes)));
        self.finish(dest, bytes);
        Ok(true)
    }

    /// `d = src * x` at `bytes` bytes, without writing `src` (M39).
    /// A factor of 3, 5 or 9 of a register is one `lea` with the source
    /// as both base and index (Intel SDM vol. 2, "LEA": the address is
    /// computed modulo the operand size, so the low 32 bits of a 64-bit
    /// address are the 32-bit product). Any other factor takes the
    /// three-operand `imul r, r/m, imm` (Intel SDM vol. 2, "IMUL"); there
    /// is no 8-bit form, and the low byte of a 16-bit product is the same.
    fn mul_imm(&mut self, bytes: u32, src: Loc, x: i64, d: Reg) {
        if let (Loc::R(ra), 4 | 8, 3 | 5 | 9) = (src, bytes, x) {
            let ra = ra.name(8);
            self.ins(&format!(
                "lea{} ({ra},{ra},{}), {}",
                suffix(bytes),
                x - 1,
                d.name(bytes)
            ));
            return;
        }
        let w = bytes.max(2);
        self.ins(&format!(
            "imul{} ${x}, {}, {}",
            suffix(w),
            src.text(w),
            d.name(w)
        ));
    }

    /// `d op= src` at `bytes` bytes.
    fn emit_bin_op(&mut self, name: &str, bytes: u32, src: Loc, d: Reg) {
        if name == "imul" {
            // There is no two-operand 8-bit imul; the low byte of a
            // 16-bit product is the same.
            let w = bytes.max(2);
            let s = suffix(w);
            match src {
                Loc::I(x) => self.ins(&format!("imul{s} ${x}, {0}, {0}", d.name(w))),
                _ => self.ins(&format!("imul{s} {}, {}", src.text(w), d.name(w))),
            }
            return;
        }
        let s = suffix(bytes);
        self.ins(&format!("{name}{s} {}, {}", src.text(bytes), d.name(bytes)));
    }

    /// `cmp` of `a` with `b` on their locations, leaving the flags of
    /// `a - b`; returns the condition for `pred`, or `None` (nothing
    /// emitted) when the operands need the general path.
    /// The operands and condition [`Self::direct_cmp`] would use, or
    /// `None` when it would decline (and the caller would need the
    /// general compare, which loads through `%rax` and `%rcx`).
    pub(super) fn direct_cmp_plan(
        &self,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<Option<(u32, &'static str, Loc, Loc)>, String> {
        let Some((bytes, is_bool)) = plain_int(ty) else {
            return Ok(None);
        };
        let mut cc = condition(pred)?;
        let signed = matches!(cc, "l" | "le" | "g" | "ge");
        if is_bool && signed {
            return Ok(None);
        }
        // A wide constant (at most one) is compared from %r10, which
        // `direct_cmp` loads just before the `cmp`.
        let at = |v: &Val| {
            self.loc(ty, v)
                .or_else(|| self.wide_imm(ty, v).map(|_| Loc::R(Reg::R10)))
        };
        let (Some(mut la), Some(mut lb)) = (at(a), at(b)) else {
            return Ok(None);
        };
        let constant = |l: Loc| l == Loc::R(Reg::R10) || matches!(l, Loc::I(_));
        if constant(la) {
            if constant(lb) {
                return Ok(None);
            }
            std::mem::swap(&mut la, &mut lb);
            cc = swap_cc(cc);
        }
        Ok(Some((bytes, cc, la, lb)))
    }

    pub(super) fn has_folded_load_cmp(&self, a: &Val, b: &Val) -> bool {
        matches!(a, Val::Reg(r) if self.folded_load_cmp.contains_key(r))
            || matches!(b, Val::Reg(r) if self.folded_load_cmp.contains_key(r))
    }

    pub(super) fn direct_cmp(
        &mut self,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<Option<&'static str>, String> {
        if let Some(cc) = self.emit_folded_load_cmp(pred, ty, a, b)? {
            return Ok(Some(cc));
        }
        let Some((bytes, cc, mut la, lb)) = self.direct_cmp_plan(pred, ty, a, b)? else {
            return Ok(None);
        };
        let s = suffix(bytes);
        if lb == Loc::R(Reg::R10) {
            let x = self
                .wide_imm(ty, a)
                .or_else(|| self.wide_imm(ty, b))
                .expect("direct_cmp_plan put a wide constant in %r10");
            self.ins(&format!("movabsq ${x}, %r10"));
        }
        // A register against zero: `test` sets the same flags as `cmp $0`
        // (CF and OF clear, ZF and SF from the value) and is shorter.
        if let (Loc::R(r), Loc::I(0)) = (la, lb) {
            self.ins(&format!("test{s} {0}, {0}", r.name(bytes)));
            return Ok(Some(cc));
        }
        if let (Loc::M(at), Loc::M(_)) = (la, lb) {
            self.ins(&format!("movq {at}(%rbp), %r11"));
            la = Loc::R(Reg::R11);
        }
        self.ins(&format!("cmp{s} {}, {}", lb.text(bytes), la.text(bytes)));
        Ok(Some(cc))
    }

    fn direct_icmp(
        &mut self,
        def: Option<VReg>,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<bool, String> {
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let Some(cc) = self.direct_cmp(pred, ty, a, b)? else {
            return Ok(false);
        };
        match dest {
            Dest::R(r) => self.ins(&format!("set{cc} {}", r.name(1))),
            Dest::Slot(at) => self.ins(&format!("set{cc} {at}(%rbp)")),
        }
        Ok(true)
    }

    fn direct_cast(
        &mut self,
        def: Option<VReg>,
        op: CastOp,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<bool, String> {
        let (Some((fb, from_bool)), Some((tb, to_bool))) = (plain_int(from), plain_int(to)) else {
            return Ok(false);
        };
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let d = dest.reg();
        let la = self.loc(from, a);
        match op {
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast if tb <= fb => {
                if !self.loadable(a) {
                    return Ok(false);
                }
                self.load(from, a, d)?;
                if to_bool {
                    self.ins(&format!("andb $1, {}", d.name(1)));
                }
            }
            CastOp::ZExt | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast => {
                if from_bool {
                    let cmp_byte = self.info.known_bits_o2
                        && matches!(
                            (a, la),
                            (Val::Reg(r), Some(Loc::R(_) | Loc::M(_)))
                                if self.func.blocks[self.block.0 as usize].insts
                                    [..self.inst_index]
                                    .iter()
                                    .rev()
                                    .find(|inst| inst.def == Some(*r))
                                    .is_some_and(|inst| {
                                        matches!(inst.op, Op::ICmp { .. } | Op::FCmp { .. })
                                    })
                        );
                    if cmp_byte {
                        let src = la.expect("checked");
                        self.ins(&format!("movzbl {}, {}", src.text(1), d.name(4)));
                    } else {
                        if !self.loadable(a) {
                            return Ok(false);
                        }
                        self.load(from, a, d)?;
                        self.ins(&format!("andl $1, {}", d.name(4)));
                    }
                } else {
                    let Some(src @ (Loc::R(_) | Loc::M(_))) = la else {
                        return Ok(false);
                    };
                    match fb {
                        1 => self.ins(&format!("movzbl {}, {}", src.text(1), d.name(4))),
                        2 => self.ins(&format!("movzwl {}, {}", src.text(2), d.name(4))),
                        4 => self.ins(&format!("movl {}, {}", src.text(4), d.name(4))),
                        _ => return Ok(false),
                    }
                }
            }
            CastOp::SExt => {
                if from_bool {
                    if !self.loadable(a) {
                        return Ok(false);
                    }
                    self.load(from, a, d)?;
                    self.ins(&format!("andl $1, {}", d.name(4)));
                    self.ins(&format!("negl {}", d.name(4)));
                    if tb == 8 {
                        self.ins(&format!("movslq {}, {}", d.name(4), d.name(8)));
                    }
                } else {
                    let Some(src @ (Loc::R(_) | Loc::M(_))) = la else {
                        return Ok(false);
                    };
                    let text = match (fb, tb == 8) {
                        (1, false) => format!("movsbl {}, {}", src.text(1), d.name(4)),
                        (1, true) => format!("movsbq {}, {}", src.text(1), d.name(8)),
                        (2, false) => format!("movswl {}, {}", src.text(2), d.name(4)),
                        (2, true) => format!("movswq {}, {}", src.text(2), d.name(8)),
                        (4, true) => format!("movslq {}, {}", src.text(4), d.name(8)),
                        _ => return Ok(false),
                    };
                    self.ins(&text);
                }
            }
            _ => return Ok(false),
        }
        self.finish(dest, tb);
        Ok(true)
    }

    fn direct_select(
        &mut self,
        def: Option<VReg>,
        ty: &Ty,
        cond: &Val,
        a: &Val,
        b: &Val,
    ) -> Result<bool, String> {
        let Some((bytes, _)) = plain_int(ty) else {
            return Ok(false);
        };
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let d = dest.reg();
        let lc = match self.loc(&Ty::Int(1), cond) {
            Some(l @ (Loc::R(_) | Loc::M(_))) => l,
            _ => return Ok(false),
        };
        if lc == Loc::R(d) {
            return Ok(false);
        }
        let (Some(la), Some(lb)) = (self.loc(ty, a), self.loc(ty, b)) else {
            return Ok(false);
        };
        let w = if bytes == 8 { 8 } else { 4 };
        let s = suffix(w);
        // A cmov source is a register or memory; an immediate goes
        // through %r10 first (a move leaves the flags alone).
        let source = |gen: &mut Self, l: Loc| -> Loc {
            if let Loc::I(x) = l {
                gen.ins(&format!("movq ${x}, %r10"));
                Loc::R(Reg::R10)
            } else {
                l
            }
        };
        if lb == Loc::R(d) && la != Loc::R(d) {
            let src = source(self, la);
            self.ins(&format!("testb $1, {}", lc.text(1)));
            self.ins(&format!("cmovne{s} {}, {}", src.text(w), d.name(w)));
        } else {
            if la != Loc::R(d) {
                if !self.loadable(a) {
                    return Ok(false);
                }
                self.load(ty, a, d)?;
            }
            let src = source(self, lb);
            self.ins(&format!("testb $1, {}", lc.text(1)));
            self.ins(&format!("cmove{s} {}, {}", src.text(w), d.name(w)));
        }
        self.finish(dest, move_width(ty)?);
        Ok(true)
    }

    fn direct_ptroff(
        &mut self,
        def: Option<VReg>,
        base: &Val,
        offset: i64,
    ) -> Result<bool, String> {
        if let Some(rb) = self.adjacent_address_base(def, base) {
            if let Some(mem) = Mem::sib(offset, rb.name(8)) {
                if !self.reload_clobbers_folded(&mem, 1) {
                    self.folded_ptrs.insert(def.expect("checked"), mem);
                    return Ok(true);
                }
            }
        }
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        if !self.loadable(base) || i32::try_from(offset).is_err() {
            return Ok(false);
        }
        let d = dest.reg();
        match self.loc(&Ty::Ptr, base) {
            Some(Loc::R(rb)) if rb != d => {
                if offset == 0 {
                    self.ins(&format!("movq {}, {}", rb.name(8), d.name(8)));
                } else {
                    self.ins(&format!("leaq {offset}({}), {}", rb.name(8), d.name(8)));
                }
            }
            _ => {
                if let Val::Reg(v) = base {
                    if let Some(at) = self.frame.fixed.get(v) {
                        // An alloca's address plus a constant is one lea.
                        if let Some(at) =
                            at.checked_add(offset).filter(|x| i32::try_from(*x).is_ok())
                        {
                            self.ins(&format!("leaq {at}(%rbp), {}", d.name(8)));
                            self.finish(dest, 8);
                            return Ok(true);
                        }
                    }
                }
                self.load(&Ty::Ptr, base, d)?;
                self.add_offset(d, offset);
            }
        }
        self.finish(dest, 8);
        Ok(true)
    }

    fn direct_ptrindex(
        &mut self,
        def: Option<VReg>,
        base: &Val,
        index_ty: &Ty,
        index: &Val,
        scale: i64,
    ) -> Result<bool, String> {
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let Some((bytes, false)) = plain_int(index_ty) else {
            return Ok(false);
        };
        let li = match self.loc(index_ty, index) {
            Some(l @ (Loc::R(_) | Loc::M(_))) => l,
            _ => return Ok(false),
        };
        // M54 (mem_alu_o2): consume a single-use folded base pointer load
        // directly in shlq + addq mem, dr for power-of-two scale > 8.
        if self.info.mem_alu_o2 && scale > 8 && (scale as u64).is_power_of_two() {
            if let (Dest::R(dr), Val::Reg(br)) = (dest, base) {
                if let Some((mem, _)) = self.folded_load_alu.remove(br) {
                    let shift = (scale as u64).trailing_zeros();
                    match bytes {
                        1 => self.ins(&format!("movsbq {}, {}", li.text(1), dr.name(8))),
                        2 => self.ins(&format!("movswq {}, {}", li.text(2), dr.name(8))),
                        4 => self.ins(&format!("movslq {}, {}", li.text(4), dr.name(8))),
                        _ => {
                            if li != Loc::R(dr) {
                                self.ins(&format!("movq {}, {}", li.text(8), dr.name(8)));
                            }
                        }
                    }
                    self.ins(&format!("shlq ${shift}, {}", dr.name(8)));
                    self.ins(&format!("addq {}, {}", mem.operand(), dr.name(8)));
                    return Ok(true);
                }
            }
        }
        if !self.loadable(base) {
            return Ok(false);
        }
        let pow2 = matches!(scale, 1 | 2 | 4 | 8);
        if !pow2 && i32::try_from(scale).is_err() {
            return Ok(false);
        }
        let d = dest.reg();
        let lbase = self.loc(&Ty::Ptr, base);
        // M32: a scale a*b with a in {2, 3, 5, 9} and b in {1, 2, 4, 8}
        // (16 for a 16-byte element, 12, 24, 40, ...) multiplies the index
        // by a with one lea and leaves b for the addressing mode, instead of
        // a 3-cycle imul (Intel SDM vol. 2, LEA and IMUL). Both wrap modulo
        // 2^64 and neither result is read for flags, so the address is the
        // same.
        let split = if pow2 { None } else { lea_scale_split(scale) };
        if self.fold_into_next_load(def, base, li, bytes, scale, split) {
            return Ok(true);
        }
        if let (8, Loc::R(ri), true) = (bytes, li, pow2) {
            if !super::regalloc::TEMP.contains(&ri) {
                if let Some(rb) = self.adjacent_address_base(def, base) {
                    let sc = i32::try_from(scale).expect("1, 2, 4 or 8");
                    if let Some(mem) =
                        Mem::sib(0, rb.name(8)).and_then(|m| m.with_index(ri.name(8), sc))
                    {
                        if !self.reload_clobbers_folded(&mem, 1) {
                            self.folded_ptrs.insert(def.expect("checked"), mem);
                            return Ok(true);
                        }
                    }
                }
            }
        }
        if let (8, Loc::R(ri), Some(Loc::R(rb)), true) = (bytes, li, lbase, pow2) {
            self.ins(&format!(
                "leaq ({},{},{scale}), {}",
                rb.name(8),
                ri.name(8),
                d.name(8)
            ));
            self.finish(dest, 8);
            return Ok(true);
        }
        // M48 (-O2): power-of-two scale > 8 (e.g. *16 TValue indexing in Lua,
        // *32, *64): emit shift + add instead of double-lea or imul.
        if self.info.addr_fold_o2 && scale > 8 && (scale as u64).is_power_of_two() {
            let shift = (scale as u64).trailing_zeros();
            if let (Dest::R(dr), Some(Loc::R(rb))) = (dest, lbase) {
                if dr != rb && (bytes < 8 || scale > 16 || (bytes == 8 && li == Loc::R(dr))) {
                    match bytes {
                        1 => self.ins(&format!("movsbq {}, {}", li.text(1), dr.name(8))),
                        2 => self.ins(&format!("movswq {}, {}", li.text(2), dr.name(8))),
                        4 => self.ins(&format!("movslq {}, {}", li.text(4), dr.name(8))),
                        _ => {
                            if li != Loc::R(dr) {
                                self.ins(&format!("movq {}, {}", li.text(8), dr.name(8)));
                            }
                        }
                    }
                    self.ins(&format!("shlq ${shift}, {}", dr.name(8)));
                    self.ins(&format!("addq {}, {}", rb.name(8), dr.name(8)));
                    return Ok(true);
                }
            }
            if scale > 16 {
                match bytes {
                    1 => self.ins(&format!("movsbq {}, %r11", li.text(1))),
                    2 => self.ins(&format!("movswq {}, %r11", li.text(2))),
                    4 => self.ins(&format!("movslq {}, %r11", li.text(4))),
                    _ => self.ins(&format!("movq {}, %r11", li.text(8))),
                }
                self.ins(&format!("shlq ${shift}, %r11"));
                let rb = match lbase {
                    Some(Loc::R(rb)) => rb,
                    _ => {
                        let tmp = if d == Reg::R11 { Reg::R10 } else { d };
                        self.load(&Ty::Ptr, base, tmp)?;
                        tmp
                    }
                };
                if rb == d {
                    self.ins(&format!("addq %r11, {}", d.name(8)));
                } else {
                    self.ins(&format!("leaq ({},%r11,1), {}", rb.name(8), d.name(8)));
                }
                self.finish(dest, 8);
                return Ok(true);
            }
        }
        // The sign-extended (and, for an odd scale, multiplied) index in
        // %r11; a 64-bit index in a register is used where it is when
        // the base does not need its register.
        let (ix, sc) = match (bytes, li, pow2) {
            (8, Loc::R(ri), true) => (ri, scale),
            (8, Loc::R(_), false) if split.is_some() => {
                let (a, b) = split.expect("checked");
                self.index_times(li, bytes, a);
                (Reg::R11, b)
            }
            (8, _, false) => {
                self.ins(&format!("imulq ${scale}, {}, %r11", li.text(8)));
                (Reg::R11, 1)
            }
            _ => {
                let text = match bytes {
                    1 => format!("movsbq {}, %r11", li.text(1)),
                    2 => format!("movswq {}, %r11", li.text(2)),
                    4 => format!("movslq {}, %r11", li.text(4)),
                    _ => format!("movq {}, %r11", li.text(8)),
                };
                self.ins(&text);
                if pow2 {
                    (Reg::R11, scale)
                } else if let Some((a, b)) = split {
                    self.ins(&format!("leaq (%r11,%r11,{}), %r11", a - 1));
                    (Reg::R11, b)
                } else {
                    self.ins(&format!("imulq ${scale}, %r11, %r11"));
                    (Reg::R11, 1)
                }
            }
        };
        let rb = match lbase {
            Some(Loc::R(rb)) => rb,
            _ => {
                // %r11 holds the index; the base goes to the result
                // register, or %r10 when the result is computed in %r11.
                let tmp = if d == Reg::R11 || d == ix {
                    Reg::R10
                } else {
                    d
                };
                self.load(&Ty::Ptr, base, tmp)?;
                tmp
            }
        };
        self.ins(&format!(
            "leaq ({},{},{sc}), {}",
            rb.name(8),
            ix.name(8),
            d.name(8)
        ));
        self.finish(dest, 8);
        Ok(true)
    }

    fn emit_folded_load_cmp(
        &mut self,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<Option<&'static str>, String> {
        let (a_folded, other, mem, mask, ext_bytes, got_sym) = match (a, b) {
            (Val::Reg(r), o) if self.folded_load_cmp.contains_key(r) => {
                let (m, k, eb, gs) = self.folded_load_cmp[r].clone();
                (true, o, m, k, eb, gs)
            }
            (o, Val::Reg(r)) if self.folded_load_cmp.contains_key(r) => {
                let (m, k, eb, gs) = self.folded_load_cmp[r].clone();
                (false, o, m, k, eb, gs)
            }
            _ => return Ok(None),
        };
        let Some((orig_bytes, _)) = plain_int(ty) else {
            return Ok(None);
        };
        let bytes = ext_bytes.unwrap_or(orig_bytes);
        let cc = condition(pred)?;
        let s = suffix(bytes);
        let mem_op = mem.operand();
        if let Some(imm) = mask {
            self.ins(&format!("test{s} ${imm}, {mem_op}"));
            return Ok(Some(cc));
        }
        if let Some(eb) = ext_bytes {
            if let Val::Int(bits) = other {
                let imm = signed_imm(*bits, eb);
                self.ins(&format!("cmp{s} ${imm}, {mem_op}"));
                return Ok(Some(if a_folded { cc } else { swap_cc(cc) }));
            }
            return Ok(None);
        }
        let Some(other_loc) = self.loc(ty, other) else {
            return Ok(None);
        };
        if let Some(ref sym) = got_sym {
            self.ins(&format!("movq {sym}@GOTPCREL(%rip), %r11"));
        }
        match other_loc {
            Loc::I(imm) => {
                self.ins(&format!("cmp{s} ${imm}, {mem_op}"));
                Ok(Some(if a_folded { cc } else { swap_cc(cc) }))
            }
            Loc::R(reg) => {
                if a_folded {
                    self.ins(&format!("cmp{s} {}, {mem_op}", reg.name(bytes)));
                } else {
                    self.ins(&format!("cmp{s} {mem_op}, {}", reg.name(bytes)));
                }
                Ok(Some(cc))
            }
            Loc::M(m) => {
                // An evacuated TEMP operand moves to a frame slot on fused
                // branches; load it into scratch %r11 so we never fall back
                // to reading the skipped load's unwritten home.
                // A GOT-folded address keeps its base in %r11, so use %r10 there.
                let scratch = if mem.base == Some("%r11") {
                    Reg::R10
                } else {
                    Reg::R11
                };
                let tmp = scratch.name(bytes);
                self.ins(&format!("mov{s} {m}(%rbp), {tmp}"));
                if a_folded {
                    self.ins(&format!("cmp{s} {tmp}, {mem_op}"));
                } else {
                    self.ins(&format!("cmp{s} {mem_op}, {tmp}"));
                }
                Ok(Some(cc))
            }
        }
    }

    fn fuse_load_indirectbr(&mut self, def: Option<VReg>, ty: &Ty, ptr: &Val) -> bool {
        if *ty != Ty::Ptr {
            return false;
        }
        let Some(d) = def else {
            return false;
        };
        if self.uses.get(d.0 as usize) != Some(&1) {
            return false;
        }
        let block = &self.func.blocks[self.block.0 as usize];
        if self.inst_index + 1 != block.insts.len() {
            return false;
        }
        let Term::IndirectBr {
            addr: Val::Reg(t),
            dests,
        } = &block.term
        else {
            return false;
        };
        if *t != d || !self.alloc.holes.is_empty() {
            return false;
        }
        if self.alloc.has_block_end_reload(self.block.0 as usize) {
            return false;
        }
        let has_phis = dests.iter().any(|to| {
            self.func
                .blocks
                .get(to.0 as usize)
                .and_then(|b| b.insts.first())
                .is_some_and(|i| matches!(i.op, Op::Phi { .. }))
        });
        let Some(mem) = self.folded_addr(ptr) else {
            return false;
        };
        // M47: when no indirectbr destination has phis, nothing executes
        // between this final load and `jmp *mem`, so a base/index in a temp
        // register (such as `leaq dispatch_table(%rip), %r10`) stays live.
        if has_phis && mem.uses_temp() {
            return false;
        }
        self.folded_indirectbr = Some((d, mem));
        true
    }

    /// M48 (-O2): fold a single-use non-volatile `load -> binop/ptroff -> store`
    /// to the same address into a single x86-64 RMW memory instruction
    /// (`orb/andb/addq/subq/xorq`).
    fn fuse_rmw(&mut self, def: Option<VReg>, ty: &Ty, ptr: &Val, bytes: u32) -> bool {
        let Some(d) = def else {
            return false;
        };
        if self.uses.get(d.0 as usize) != Some(&1) {
            return false;
        }
        let block = &self.func.blocks[self.block.0 as usize];
        let (Some(next), Some(third)) = (
            block.insts.get(self.inst_index + 1),
            block.insts.get(self.inst_index + 2),
        ) else {
            return false;
        };
        if self.alloc.has_pos_reload(self.pos + 1) || self.alloc.has_pos_reload(self.pos + 2) {
            return false;
        }
        let Some(v2) = next.def else {
            return false;
        };
        if self.uses.get(v2.0 as usize) != Some(&1) {
            return false;
        }
        // Promoted narrow RMW (C integer promotion on u8/i8/u16/i16):
        // Load(i8/i16) -> ZExt/SExt(to i32/i64) -> Bin(Add/Sub/Or/And/Xor) -> Trunc -> Store
        if bytes < 4 {
            if let Op::Cast {
                op: CastOp::ZExt | CastOp::SExt,
                from,
                a: ca,
                to,
            } = &next.op
            {
                if from == ty
                    && *ca == Val::Reg(d)
                    && plain_int(to).is_some_and(|(tb, is_b)| !is_b && tb > bytes)
                {
                    if let (Some(fourth), Some(fifth)) = (
                        block.insts.get(self.inst_index + 3),
                        block.insts.get(self.inst_index + 4),
                    ) {
                        if !self.alloc.has_pos_reload(self.pos + 3)
                            && !self.alloc.has_pos_reload(self.pos + 4)
                        {
                            if let (
                                Some(v3),
                                Some(v4),
                                Op::Bin { op, ty: bty, a, b },
                                Op::Cast {
                                    op: CastOp::Trunc,
                                    from: tfrom,
                                    a: ta,
                                    to: tto,
                                },
                                Op::Store {
                                    ty: sty,
                                    val: Val::Reg(sv),
                                    ptr: sptr,
                                    atomic: None,
                                    volatile: false,
                                    ..
                                },
                            ) = (third.def, fourth.def, &third.op, &fourth.op, &fifth.op)
                            {
                                if bty == to
                                    && tfrom == to
                                    && tto == ty
                                    && *ta == Val::Reg(v3)
                                    && *sv == v4
                                    && sty == ty
                                    && sptr == ptr
                                    && self.uses.get(v3.0 as usize) == Some(&1)
                                    && self.uses.get(v4.0 as usize) == Some(&1)
                                {
                                    let (mem_op, got_sym) = match self.folded_addr(ptr) {
                                        Some(mem) => {
                                            if self.reload_clobbers_folded(&mem, 4) {
                                                return false;
                                            }
                                            (mem.operand(), None)
                                        }
                                        None if self.got_fuse_enabled() => {
                                            let Some(sym) = self.got_sym_zero_asm(ptr) else {
                                                return false;
                                            };
                                            ("(%r11)".to_string(), Some(sym))
                                        }
                                        None => return false,
                                    };
                                    let (mnem, other) = match op {
                                        BinOp::Add if *a == Val::Reg(v2) && *b != Val::Reg(v2) => {
                                            ("add", b)
                                        }
                                        BinOp::Add if *b == Val::Reg(v2) && *a != Val::Reg(v2) => {
                                            ("add", a)
                                        }
                                        BinOp::Sub if *a == Val::Reg(v2) && *b != Val::Reg(v2) => {
                                            ("sub", b)
                                        }
                                        BinOp::Or if *a == Val::Reg(v2) && *b != Val::Reg(v2) => {
                                            ("or", b)
                                        }
                                        BinOp::Or if *b == Val::Reg(v2) && *a != Val::Reg(v2) => {
                                            ("or", a)
                                        }
                                        BinOp::And if *a == Val::Reg(v2) && *b != Val::Reg(v2) => {
                                            ("and", b)
                                        }
                                        BinOp::And if *b == Val::Reg(v2) && *a != Val::Reg(v2) => {
                                            ("and", a)
                                        }
                                        BinOp::Xor if *a == Val::Reg(v2) && *b != Val::Reg(v2) => {
                                            ("xor", b)
                                        }
                                        BinOp::Xor if *b == Val::Reg(v2) && *a != Val::Reg(v2) => {
                                            ("xor", a)
                                        }
                                        _ => return false,
                                    };
                                    let s = suffix(bytes);
                                    match other {
                                        Val::Int(bits) => {
                                            let imm = signed_imm(*bits, bytes);
                                            if let Some(sym) = got_sym {
                                                self.ins(&format!(
                                                    "movq {sym}@GOTPCREL(%rip), %r11"
                                                ));
                                            }
                                            self.ins(&format!("{mnem}{s} ${imm}, {mem_op}"));
                                            self.skip_insts = 4;
                                            return true;
                                        }
                                        _ => {
                                            if let Some(Loc::R(reg)) = self.loc(to, other) {
                                                if let Some(sym) = got_sym {
                                                    self.ins(&format!(
                                                        "movq {sym}@GOTPCREL(%rip), %r11"
                                                    ));
                                                }
                                                self.ins(&format!(
                                                    "{mnem}{s} {}, {mem_op}",
                                                    reg.name(bytes)
                                                ));
                                                self.skip_insts = 4;
                                                return true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let Op::Store {
            ty: sty,
            val: Val::Reg(sv),
            ptr: sptr,
            atomic: None,
            volatile: false,
            ..
        } = &third.op
        else {
            return false;
        };
        if *sv != v2 || sty != ty || sptr != ptr {
            return false;
        }
        let (mem_op, got_sym) = match self.folded_addr(ptr) {
            Some(mem) => {
                if self.reload_clobbers_folded(&mem, 2) {
                    return false;
                }
                (mem.operand(), None)
            }
            None if self.got_fuse_enabled() => {
                let Some(sym) = self.got_sym_zero_asm(ptr) else {
                    return false;
                };
                ("(%r11)".to_string(), Some(sym))
            }
            None => return false,
        };
        let s = suffix(bytes);
        match &next.op {
            Op::Bin { op, ty: bty, a, b } if bty == ty => {
                let (mnem, other) = match op {
                    BinOp::Add if *a == Val::Reg(d) && *b != Val::Reg(d) => ("add", b),
                    BinOp::Add if *b == Val::Reg(d) && *a != Val::Reg(d) => ("add", a),
                    BinOp::Sub if *a == Val::Reg(d) && *b != Val::Reg(d) => ("sub", b),
                    BinOp::Or if *a == Val::Reg(d) && *b != Val::Reg(d) => ("or", b),
                    BinOp::Or if *b == Val::Reg(d) && *a != Val::Reg(d) => ("or", a),
                    BinOp::And if *a == Val::Reg(d) && *b != Val::Reg(d) => ("and", b),
                    BinOp::And if *b == Val::Reg(d) && *a != Val::Reg(d) => ("and", a),
                    BinOp::Xor if *a == Val::Reg(d) && *b != Val::Reg(d) => ("xor", b),
                    BinOp::Xor if *b == Val::Reg(d) && *a != Val::Reg(d) => ("xor", a),
                    _ => return false,
                };
                match self.loc(ty, other) {
                    Some(Loc::I(imm)) => {
                        if let Some(sym) = got_sym {
                            self.ins(&format!("movq {sym}@GOTPCREL(%rip), %r11"));
                        }
                        self.ins(&format!("{mnem}{s} ${imm}, {mem_op}"));
                        self.skip_insts = 2;
                        true
                    }
                    Some(Loc::R(reg)) => {
                        if let Some(sym) = got_sym {
                            self.ins(&format!("movq {sym}@GOTPCREL(%rip), %r11"));
                        }
                        self.ins(&format!("{mnem}{s} {}, {mem_op}", reg.name(bytes)));
                        self.skip_insts = 2;
                        true
                    }
                    _ => false,
                }
            }
            Op::PtrOff {
                base: Val::Reg(b),
                offset,
            } if *ty == Ty::Ptr && *b == d && i32::try_from(*offset).is_ok() => {
                if *offset != 0 {
                    if let Some(sym) = got_sym {
                        self.ins(&format!("movq {sym}@GOTPCREL(%rip), %r11"));
                    }
                }
                match (*offset).cmp(&0) {
                    std::cmp::Ordering::Greater => {
                        self.ins(&format!("addq ${offset}, {mem_op}"));
                    }
                    std::cmp::Ordering::Less => {
                        if let Some(neg) =
                            offset.checked_neg().filter(|&n| i32::try_from(n).is_ok())
                        {
                            self.ins(&format!("subq ${neg}, {mem_op}"));
                        } else {
                            self.ins(&format!("addq ${offset}, {mem_op}"));
                        }
                    }
                    std::cmp::Ordering::Equal => {}
                }
                self.skip_insts = 2;
                true
            }
            _ => false,
        }
    }

    /// M54 (mem_alu_o2): fold a single-use, non-volatile 32/64-bit `Load`
    /// from a folded address into a same-block `BinOp`
    /// (`add`/`sub`/`and`/`or`/`xor mem, reg`) or power-of-two `PtrIndex`
    /// (`scale > 8`), looking up to 3 pure, non-clobbering instructions ahead.
    fn fuse_load_alu(&mut self, def: Option<VReg>, ty: &Ty, ptr: &Val, bytes: u32) -> bool {
        let Some(d) = def else {
            return false;
        };
        if self.uses.get(d.0 as usize) != Some(&1) {
            return false;
        }
        let (mem, got_sym) = match self.folded_addr(ptr) {
            Some(m) => {
                if m.uses_temp() {
                    return false;
                }
                (m, None)
            }
            None if self.got_fuse_enabled() => {
                let Some(sym) = self.got_sym_zero_asm(ptr) else {
                    return false;
                };
                (
                    Mem {
                        disp: 0,
                        base: Some("%r11"),
                        index: None,
                        rip: None,
                    },
                    Some(sym),
                )
            }
            None => return false,
        };
        let mem_uses_reg = |r: Reg| -> bool {
            let n8 = r.name(8);
            mem.base == Some(n8) || mem.index.is_some_and(|(idx, _)| idx == n8)
        };
        let block = &self.func.blocks[self.block.0 as usize];
        let max_step = if got_sym.is_some() { 1 } else { 3 };
        for step in 1..=max_step {
            let Some(cand) = block.insts.get(self.inst_index + step) else {
                break;
            };
            let cand_pos = self.pos + step as u32;
            if self.alloc.has_pos_reload(cand_pos)
                || self
                    .alloc
                    .o2
                    .as_deref()
                    .is_some_and(|o2| !o2.pos_moves_at(cand_pos).is_empty())
            {
                return false;
            }
            let mut uses_d = false;
            super::verify::for_each_op_use(&cand.op, &mut |v| {
                if *v == Val::Reg(d) {
                    uses_d = true;
                }
            });
            if uses_d {
                if cand
                    .def
                    .is_some_and(|cd| self.alloc.o2_is_remat_at(cd, cand_pos))
                {
                    return false;
                }
                let saved = self.pos;
                self.pos = cand_pos;
                let ok = match &cand.op {
                    Op::Bin { op, ty: bty, a, b }
                        if bty == ty
                            && plain_int(bty) == Some((bytes, false))
                            && matches!(
                                op,
                                BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor
                            ) =>
                    {
                        if let (Some(cd), Some(Dest::R(dr))) = (cand.def, self.dest(cand.def)) {
                            let other = match (a, b) {
                                (Val::Reg(r), o)
                                    if *r == d && *o != Val::Reg(d) && *op != BinOp::Sub =>
                                {
                                    Some(o)
                                }
                                (o, Val::Reg(r)) if *r == d && *o != Val::Reg(d) => Some(o),
                                _ => None,
                            };
                            !self.folded_ptrs.contains_key(&cd)
                                && other.is_some_and(|o| self.loc(ty, o) == Some(Loc::R(dr)))
                        } else {
                            false
                        }
                    }
                    Op::PtrIndex {
                        base: Val::Reg(br),
                        index,
                        index_ty,
                        scale,
                    } if got_sym.is_none()
                        && bytes == 8
                        && *br == d
                        && *scale > 8
                        && (*scale as u64).is_power_of_two()
                        && *index != Val::Reg(d)
                        && plain_int(index_ty).is_some_and(|(_, is_b)| !is_b) =>
                    {
                        if let (Some(cd), Some(Dest::R(dr))) = (cand.def, self.dest(cand.def)) {
                            !self.folded_ptrs.contains_key(&cd)
                                && !mem_uses_reg(dr)
                                && matches!(self.loc(index_ty, index), Some(Loc::R(_)))
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                self.pos = saved;
                if ok && !self.reload_clobbers_folded(&mem, step as u32) {
                    if let Some(sym) = got_sym {
                        self.ins(&format!("movq {sym}@GOTPCREL(%rip), %r11"));
                    }
                    self.folded_load_alu.insert(d, (mem, bytes));
                    return true;
                }
                return false;
            }
            // Intervening instructions must be pure, non-trapping, non-memory-writing,
            // non-calling ops that do not clobber any register in `mem`.
            match &cand.op {
                Op::Bin { op, .. }
                    if !matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem) => {}
                Op::Cast { .. }
                | Op::PtrOff { .. }
                | Op::PtrIndex { .. }
                | Op::ICmp { .. }
                | Op::Select { .. } => {}
                _ => return false,
            }
            if self
                .addr
                .clobbers
                .iter()
                .any(|(p, regs)| *p == cand_pos && regs.iter().any(|&r| mem_uses_reg(r)))
            {
                return false;
            }
            let saved = self.pos;
            self.pos = cand_pos;
            let clob = match self.dest(cand.def) {
                Some(Dest::R(dr)) => mem_uses_reg(dr),
                _ => true,
            };
            self.pos = saved;
            if clob {
                return false;
            }
        }
        false
    }

    fn fuse_load_cmp(&mut self, def: Option<VReg>, ty: &Ty, ptr: &Val, bytes: u32) -> bool {
        let Some(d) = def else {
            return false;
        };
        if self.uses.get(d.0 as usize) != Some(&1) {
            return false;
        }
        if !self.info.addr_fold_o2 && !self.alloc.holes.is_empty() {
            return false;
        }
        if self.alloc.has_block_end_reload(self.block.0 as usize)
            || self.alloc.has_pos_reload(self.pos + 1)
        {
            return false;
        }
        let (mem, got_sym) = match self.folded_addr(ptr) {
            Some(m) => {
                if m.uses_temp() || (self.info.addr_fold_o2 && self.reload_clobbers_folded(&m, 1)) {
                    return false;
                }
                (m, None)
            }
            None if self.got_fuse_enabled()
                && self
                    .alloc
                    .o2
                    .as_deref()
                    .is_none_or(|o2| o2.pos_moves_at(self.pos + 1).is_empty()) =>
            {
                let Some(sym) = self.got_sym_zero_asm(ptr) else {
                    return false;
                };
                (
                    Mem {
                        disp: 0,
                        base: Some("%r11"),
                        index: None,
                        rip: None,
                    },
                    Some(sym),
                )
            }
            None => return false,
        };
        let block = &self.func.blocks[self.block.0 as usize];
        let Some(next) = block.insts.get(self.inst_index + 1) else {
            return false;
        };
        // Case 1: load -> icmp
        if let Op::ICmp { ty: cty, a, b, .. } = &next.op {
            if cty == ty {
                let other = if *a == Val::Reg(d) && *b != Val::Reg(d) {
                    Some(b)
                } else if *b == Val::Reg(d) && *a != Val::Reg(d) {
                    Some(a)
                } else {
                    None
                };
                if let Some(other) = other {
                    if matches!(self.loc(ty, other), Some(Loc::R(_) | Loc::I(_))) {
                        // Ensure `other` is also in a non-TEMP register if fused with condbr
                        // (or simply check loc at next position).
                        let saved = self.pos;
                        self.pos += 1;
                        let ok = matches!(self.loc(ty, other), Some(Loc::R(_) | Loc::I(_)));
                        self.pos = saved;
                        if ok
                            && (got_sym.is_some() || !self.terminator_tls_clobbers_folded(&mem, 1))
                        {
                            self.folded_load_cmp.insert(d, (mem, None, None, got_sym));
                            return true;
                        }
                    }
                }
            }
        }
        // Case 2: load -> and $imm -> icmp eq/ne 0 (only for non-GOT folded addrs)
        if got_sym.is_some() {
            return false;
        }
        if let (
            Some(m),
            Op::Bin {
                op: BinOp::And,
                ty: bty,
                a: ba,
                b: bb,
            },
        ) = (next.def, &next.op)
        {
            if bty == ty && self.uses.get(m.0 as usize) == Some(&1) {
                let mask = if *ba == Val::Reg(d) {
                    match bb {
                        Val::Int(v) => Some(*v),
                        _ => None,
                    }
                } else if *bb == Val::Reg(d) {
                    match ba {
                        Val::Int(v) => Some(*v),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(mask) = mask {
                    let imm = match bytes {
                        1 => Some((mask as i8) as i64),
                        2 => Some((mask as i16) as i64),
                        4 => Some((mask as i32) as i64),
                        8 => i32::try_from(mask).ok().map(i64::from),
                        _ => None,
                    };
                    if let (Some(imm), Some(third)) = (imm, block.insts.get(self.inst_index + 2)) {
                        if let Op::ICmp {
                            pred,
                            ty: cty,
                            a: ca,
                            b: cb,
                        } = &third.op
                        {
                            if cty == ty
                                && matches!(*pred, "eq" | "ne")
                                && ((*ca == Val::Reg(m) && *cb == Val::Int(0))
                                    || (*cb == Val::Reg(m) && *ca == Val::Int(0)))
                            {
                                if self.terminator_tls_clobbers_folded(&mem, 2) {
                                    return false;
                                }
                                self.folded_load_cmp.insert(m, (mem, Some(imm), None, None));
                                self.skip_insts = 1;
                                return true;
                            }
                        }
                    }
                }
            }
        }
        // Case 3 (M48, -O2): load(i8/i16/i32) -> zext/sext -> icmp imm.
        if self.info.addr_fold_o2
            && bytes < 8
            && !self.alloc.has_pos_reload(self.pos + 2)
            && !self.reload_clobbers_folded(&mem, 2)
        {
            if let (
                Some(ext),
                Op::Cast {
                    op: cop @ (CastOp::ZExt | CastOp::SExt),
                    from,
                    a: ca,
                    to,
                },
            ) = (next.def, &next.op)
            {
                if from == ty
                    && *ca == Val::Reg(d)
                    && self.uses.get(ext.0 as usize) == Some(&1)
                    && plain_int(to).is_some_and(|(tb, is_b)| !is_b && tb > bytes)
                {
                    if let Some(third) = block.insts.get(self.inst_index + 2) {
                        if let Op::ICmp {
                            pred,
                            ty: cty,
                            a: ia,
                            b: ib,
                        } = &third.op
                        {
                            let imm_bits = if *ia == Val::Reg(ext) {
                                match ib {
                                    Val::Int(bits) => Some(*bits),
                                    _ => None,
                                }
                            } else if *ib == Val::Reg(ext) {
                                match ia {
                                    Val::Int(bits) => Some(*bits),
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            if let (true, Some(bits)) = (cty == to, imm_bits) {
                                let (to_bytes, _) = plain_int(to).expect("checked");
                                let fits = match cop {
                                    CastOp::ZExt
                                        if matches!(
                                            *pred,
                                            "eq" | "ne" | "ult" | "ule" | "ugt" | "uge"
                                        ) =>
                                    {
                                        let to_mask = if to_bytes == 8 {
                                            u64::MAX
                                        } else {
                                            (1u64 << (8 * to_bytes)) - 1
                                        };
                                        let u = (bits as u64) & to_mask;
                                        let max_u = (1u64 << (8 * bytes)) - 1;
                                        u <= max_u
                                    }
                                    CastOp::SExt
                                        if matches!(
                                            *pred,
                                            "eq" | "ne" | "slt" | "sle" | "sgt" | "sge"
                                        ) =>
                                    {
                                        let s = signed_imm(bits, to_bytes);
                                        let min_s = -(1i64 << (8 * bytes - 1));
                                        let max_s = (1i64 << (8 * bytes - 1)) - 1;
                                        s >= min_s && s <= max_s
                                    }
                                    _ => false,
                                };
                                if fits && !self.terminator_tls_clobbers_folded(&mem, 2) {
                                    self.folded_load_cmp
                                        .insert(ext, (mem, None, Some(bytes), None));
                                    self.skip_insts = 1;
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Case 4 (M51, -O2): load(i8/i16/i32) -> zext -> and $imm -> icmp eq/ne 0
        // becomes `test{b,w,l} $imm, mem` directly when `imm` fits in the narrow type.
        if self.info.known_bits_o2
            && bytes < 8
            && !self.alloc.has_pos_reload(self.pos + 2)
            && !self.alloc.has_pos_reload(self.pos + 3)
            && !self.reload_clobbers_folded(&mem, 3)
        {
            if let (
                Some(ext),
                Op::Cast {
                    op: CastOp::ZExt,
                    from,
                    a: ca,
                    to,
                },
            ) = (next.def, &next.op)
            {
                if from == ty
                    && *ca == Val::Reg(d)
                    && self.uses.get(ext.0 as usize) == Some(&1)
                    && plain_int(to).is_some_and(|(tb, is_b)| !is_b && tb > bytes)
                {
                    if let (Some(third), Some(fourth)) = (
                        block.insts.get(self.inst_index + 2),
                        block.insts.get(self.inst_index + 3),
                    ) {
                        if let (
                            Some(m),
                            Op::Bin {
                                op: BinOp::And,
                                ty: bty,
                                a: ba,
                                b: bb,
                            },
                        ) = (third.def, &third.op)
                        {
                            if bty == to && self.uses.get(m.0 as usize) == Some(&1) {
                                let mask = if *ba == Val::Reg(ext) {
                                    match bb {
                                        Val::Int(v) => Some(*v),
                                        _ => None,
                                    }
                                } else if *bb == Val::Reg(ext) {
                                    match ba {
                                        Val::Int(v) => Some(*v),
                                        _ => None,
                                    }
                                } else {
                                    None
                                };
                                if let Some(mask) = mask {
                                    let (to_bytes, _) = plain_int(to).expect("checked");
                                    let to_mask = if to_bytes == 8 {
                                        u64::MAX
                                    } else {
                                        (1u64 << (8 * to_bytes)) - 1
                                    };
                                    let u = (mask as u64) & to_mask;
                                    let max_u = (1u64 << (8 * bytes)) - 1;
                                    if u <= max_u {
                                        let imm = match bytes {
                                            1 => Some((u as i8) as i64),
                                            2 => Some((u as i16) as i64),
                                            4 => Some((u as i32) as i64),
                                            _ => None,
                                        };
                                        if let (
                                            Some(imm),
                                            Op::ICmp {
                                                pred,
                                                ty: cty,
                                                a: ia,
                                                b: ib,
                                            },
                                        ) = (imm, &fourth.op)
                                        {
                                            if cty == to
                                                && matches!(*pred, "eq" | "ne")
                                                && ((*ia == Val::Reg(m) && *ib == Val::Int(0))
                                                    || (*ib == Val::Reg(m) && *ia == Val::Int(0)))
                                            {
                                                if self.terminator_tls_clobbers_folded(&mem, 3) {
                                                    return false;
                                                }
                                                self.folded_load_cmp
                                                    .insert(m, (mem, Some(imm), Some(bytes), None));
                                                self.skip_insts = 2;
                                                return true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }

    /// M60 (`got_addr_o2`): whether `ptr` loads a zero-offset GOT symbol
    /// (`movq sym@GOTPCREL(%rip), %reg`) rather than a local/TLS symbol or a
    /// register home. Loading into scratch `%r11` instead of clobbering the
    /// load's destination register lets the peephole reuse `%r11` for a
    /// following store or load of the same global (e.g. `g = g + x`).
    fn got_sym_zero_asm(&self, ptr: &Val) -> Option<String> {
        let name = match ptr {
            Val::Sym(name, 0)
                if !self.info.local.contains(name) && !self.info.thread_locals.contains(name) =>
            {
                name.as_str()
            }
            Val::Reg(v) if self.alloc.home_at(*v, self.pos).is_none() => {
                match self.alloc.o2_remat(*v) {
                    Some(super::regalloc::o2::RematKind::Sym(name, 0))
                        if !self.info.local.contains(name)
                            && !self.info.thread_locals.contains(name) =>
                    {
                        name.as_str()
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        super::isel::symbol(name).ok()
    }

    fn is_got_sym_zero(&self, ptr: &Val) -> bool {
        self.got_sym_zero_asm(ptr).is_some()
    }

    fn got_fuse_enabled(&self) -> bool {
        self.info.got_addr_o2
    }

    fn direct_load(
        &mut self,
        def: Option<VReg>,
        ty: &Ty,
        ptr: &Val,
        volatile: bool,
    ) -> Result<bool, String> {
        let Some((bytes, is_bool)) = plain_int(ty) else {
            return Ok(false);
        };
        if mem_bytes(ty)? != bytes {
            return Ok(false);
        }
        if self.fuse_load_indirectbr(def, ty, ptr) {
            return Ok(true);
        }
        if self.info.addr_fold_o2 && !is_bool && !volatile && self.fuse_rmw(def, ty, ptr, bytes) {
            return Ok(true);
        }
        if !is_bool && self.fuse_load_cmp(def, ty, ptr, bytes) {
            return Ok(true);
        }
        if !is_bool && self.fuse_load_ext(def, ty, ptr, bytes)? {
            return Ok(true);
        }
        if self.info.mem_alu_o2
            && !is_bool
            && !volatile
            && matches!(bytes, 4 | 8)
            && self.fuse_load_alu(def, ty, ptr, bytes)
        {
            return Ok(true);
        }
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let d = dest.reg();
        let mem = match self.folded_addr(ptr) {
            Some(m) => m.operand(),
            None => {
                if !self.loadable(ptr) {
                    return Ok(false);
                }
                if self.info.got_addr_o2 && self.is_got_sym_zero(ptr) {
                    self.load(&Ty::Ptr, ptr, Reg::R11)?;
                    "(%r11)".to_string()
                } else {
                    self.load(&Ty::Ptr, ptr, d)?;
                    format!("({})", d.name(8))
                }
            }
        };
        match bytes {
            8 => self.ins(&format!("movq {mem}, {}", d.name(8))),
            4 => self.ins(&format!("movl {mem}, {}", d.name(4))),
            2 => self.ins(&format!("movzwl {mem}, {}", d.name(4))),
            _ => self.ins(&format!("movzbl {mem}, {}", d.name(4))),
        }
        if is_bool {
            self.ins(&format!("andl $1, {}", d.name(4)));
        }
        self.finish(dest, bytes);
        Ok(true)
    }

    /// M33: an integer element of an aggregate kept in a frame slot (a
    /// call's two-register result, for one) is one load from that slot
    /// into the element's location, instead of an address in %rcx and a
    /// copy through %rax.
    fn direct_extract(
        &mut self,
        def: Option<VReg>,
        agg_ty: &Ty,
        agg: &Val,
        index: u32,
    ) -> Result<bool, String> {
        let Val::Reg(_) = agg else {
            return Ok(false);
        };
        let (offset, ty) = self.element(agg_ty, index)?;
        let Some((bytes, is_bool)) = plain_int(&ty) else {
            return Ok(false);
        };
        if mem_bytes(&ty)? != bytes {
            return Ok(false);
        }
        let Some(dest) = self.dest(def) else {
            return Ok(false);
        };
        let Some(base) = self.agg_base(agg)? else {
            return Ok(false);
        };
        let Some(at) = i64::try_from(offset)
            .ok()
            .and_then(|o| base.checked_add(o))
            .and_then(|a| Mem::sib(a, "%rbp"))
        else {
            return Ok(false);
        };
        let mem = at.operand();
        let d = dest.reg();
        match bytes {
            8 => self.ins(&format!("movq {mem}, {}", d.name(8))),
            4 => self.ins(&format!("movl {mem}, {}", d.name(4))),
            2 => self.ins(&format!("movzwl {mem}, {}", d.name(4))),
            _ => self.ins(&format!("movzbl {mem}, {}", d.name(4))),
        }
        if is_bool {
            self.ins(&format!("andl $1, {}", d.name(4)));
        }
        self.finish(dest, bytes);
        Ok(true)
    }

    /// M47: an integer/pointer `insertvalue` at `-O1` copies only the
    /// 8-byte chunks not completely overwritten by the inserted field (using
    /// `%r11`, no `%rax`/`%rcx` eviction), skips zeroing uncovered chunks of
    /// `undef`/`poison`, and writes the inserted field directly to its frame
    /// slot `N(%rbp)` so `peephole::forward_slots` can forward it without
    /// invalidation.
    fn direct_insert(
        &mut self,
        def: Option<VReg>,
        agg_ty: &Ty,
        agg: &Val,
        val_ty: &Ty,
        val: &Val,
        index: u32,
    ) -> Result<bool, String> {
        let Some(def) = def else {
            return Ok(false);
        };
        let (offset, field) = self.element(agg_ty, index)?;
        if super::frame::is_aggregate(val_ty)
            || super::frame::is_aggregate(&field)
            || *val_ty != field
        {
            return Ok(false);
        }
        let Some((bytes, _)) = plain_int(val_ty) else {
            return Ok(false);
        };
        if mem_bytes(val_ty)? != bytes {
            return Ok(false);
        }
        let lv = self.loc(val_ty, val);
        if lv.is_none() && !self.loadable(val) {
            return Ok(false);
        }
        let dst = self.slot(def)?;
        let size = super::layout::align_up(self.layout.alloc_size(agg_ty)?.max(1), 8) as i64;
        let Ok(off) = i64::try_from(offset) else {
            return Ok(false);
        };
        let Some(field_at) = dst.checked_add(off).and_then(|a| Mem::sib(a, "%rbp")) else {
            return Ok(false);
        };
        let src_base = self.agg_base(agg)?;
        // Verify every frame offset we may emit fits a 32-bit displacement.
        for k in (0..size).step_by(8) {
            if off <= k && k + 8 <= off + i64::from(bytes) {
                continue;
            }
            if dst
                .checked_add(k)
                .and_then(|a| Mem::sib(a, "%rbp"))
                .is_none()
            {
                return Ok(false);
            }
            if let Some(src) = src_base {
                if src
                    .checked_add(k)
                    .and_then(|a| Mem::sib(a, "%rbp"))
                    .is_none()
                {
                    return Ok(false);
                }
            }
        }
        match src_base {
            Some(src) => {
                if src != dst {
                    for k in (0..size).step_by(8) {
                        if off <= k && k + 8 <= off + i64::from(bytes) {
                            continue;
                        }
                        self.ins(&format!("movq {}(%rbp), %r11", src + k));
                        self.ins(&format!("movq %r11, {}(%rbp)", dst + k));
                    }
                }
            }
            None => {
                // Only zero uncovered chunks for `zeroinitializer`; `undef`
                // and `poison` have indeterminate bytes.
                if matches!(agg, Val::Zero) {
                    for k in (0..size).step_by(8) {
                        if off <= k && k + 8 <= off + i64::from(bytes) {
                            continue;
                        }
                        self.ins(&format!("movq $0, {}(%rbp)", dst + k));
                    }
                }
            }
        }
        let s = suffix(bytes);
        let src_op = match lv {
            Some(l @ (Loc::R(_) | Loc::I(_))) => l,
            _ => {
                self.load(val_ty, val, Reg::R10)?;
                Loc::R(Reg::R10)
            }
        };
        self.ins(&format!(
            "mov{s} {}, {}",
            src_op.text(bytes),
            field_at.operand()
        ));
        Ok(true)
    }

    fn direct_store(&mut self, ty: &Ty, val: &Val, ptr: &Val) -> Result<bool, String> {
        let Some((bytes, _)) = plain_int(ty) else {
            return Ok(false);
        };
        if mem_bytes(ty)? != bytes {
            return Ok(false);
        }
        let lv = self.loc(ty, val);
        if lv.is_none() && !self.loadable(val) {
            return Ok(false);
        }
        let mem = match self.folded_addr(ptr) {
            Some(m) => m.operand(),
            None => {
                if !self.loadable(ptr) {
                    return Ok(false);
                }
                self.load(&Ty::Ptr, ptr, Reg::R11)?;
                "(%r11)".to_string()
            }
        };
        let s = suffix(bytes);
        // M33: an address folded by fold_into_next_load may read %r10 (its
        // base); the value then goes through %r11, which it leaves free.
        let scratch = if mem.contains("%r10") {
            Reg::R11
        } else {
            Reg::R10
        };
        let src = match lv {
            Some(l @ (Loc::R(_) | Loc::I(_))) => l,
            _ => {
                if mem.contains(scratch.name(8)) {
                    return Err(
                        "internal error: a folded store address left no scratch register".into(),
                    );
                }
                self.load(ty, val, scratch)?;
                Loc::R(scratch)
            }
        };
        self.ins(&format!("mov{s} {}, {mem}", src.text(bytes)));
        Ok(true)
    }

    /// A terminator operand's location at `-O1`: a register that is not
    /// one of `%rax`/`%rcx`/`%rdx` (which the edge copies before the
    /// terminator may use), or a frame slot; never an immediate.
    pub(super) fn term_loc(&self, ty: &Ty, val: &Val) -> Option<Loc> {
        if !self.info.regalloc {
            return None;
        }
        match self.loc(ty, val)? {
            Loc::R(r) if super::regalloc::TEMP.contains(&r) => None,
            Loc::I(_) => None,
            l => Some(l),
        }
    }

    /// Copy `val` to the frame slot `slot` without a scratch register,
    /// when it is in a register or is a small constant (`-O1` only).
    /// Returns whether it did.
    pub(super) fn copy_to_slot_direct(&mut self, ty: &Ty, val: &Val, slot: i64) -> bool {
        if !self.info.regalloc {
            return false;
        }
        let Some((bytes, _)) = plain_int(ty) else {
            return false;
        };
        match self.loc(ty, val) {
            Some(l @ (Loc::R(_) | Loc::I(_))) => {
                self.ins(&format!(
                    "mov{} {}, {slot}(%rbp)",
                    suffix(bytes),
                    l.text(bytes)
                ));
                true
            }
            _ => false,
        }
    }
}

/// Whether emitted assembly reads or writes `%rax`, `%rcx` or `%rdx`, by
/// name or implicitly (calls, string operations, division, sign-extension
/// into `%rdx`, `cmpxchg`, inline `asm`, ...). Used to decide whether a
/// pattern could have run without evicting the homes in those registers.
pub(super) fn uses_scratch(text: &str) -> bool {
    const NAMES: [&str; 15] = [
        "%rax", "%eax", "%ax", "%al", "%ah", "%rcx", "%ecx", "%cx", "%cl", "%ch", "%rdx", "%edx",
        "%dx", "%dl", "%dh",
    ];
    const IMPLICIT: [&str; 31] = [
        "call", "rep", "div", "idiv", "mul", "cqto", "cltd", "cwtd", "cltq", "cwtl", "cbtw",
        "cmpxchg", "lock", "xchg", "xadd", "syscall", "cpuid", "rdtsc", "lods", "stos", "scas",
        "cmps", "loop", "jrcxz", "jecxz", "lahf", "sahf", "xlat", "enter", "leave", "ret",
    ];
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.ends_with(':') {
            continue;
        }
        if t.starts_with('#') || (t.starts_with('.') && !t.starts_with(".L")) {
            // `#APP` (inline asm) and directives (the TLS sequence's
            // `.byte`/`.value` padding) are not plain instructions.
            return true;
        }
        if NAMES.iter().any(|n| t.contains(n)) {
            return true;
        }
        let (mnemonic, operands) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        // SSE arithmetic (`divsd`, `mulss`, `cmpsd` with operands) names
        // its registers.
        let sse = ["ss", "sd", "ps", "pd"]
            .iter()
            .any(|x| mnemonic.ends_with(x))
            && !operands.trim().is_empty();
        if !sse && IMPLICIT.iter().any(|m| mnemonic.starts_with(m)) {
            return true;
        }
        // One-operand imul writes %rdx:%rax; string moves have no operands.
        if mnemonic.starts_with("imul") && !operands.contains(',') {
            return true;
        }
        if mnemonic.starts_with("movs") && operands.trim().is_empty() {
            return true;
        }
        // Anything we do not recognise as a plain instruction.
        if !mnemonic.chars().all(|c| c.is_ascii_alphanumeric()) {
            return true;
        }
    }
    false
}

/// How many times each value is used (operands, terminators, phi edges).
pub(super) fn use_counts(func: &Function) -> Vec<u32> {
    let mut n = vec![0u32; func.vreg_types.len()];
    let mut count = |val: &Val| {
        if let Val::Reg(v) = val {
            if let Some(c) = n.get_mut(v.0 as usize) {
                *c += 1;
            }
        }
    };
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            super::verify::for_each_op_use(&inst.op, &mut count);
        }
        super::verify::for_each_term_and_edge_use(func, BlockId(b as u32), &block.term, &mut count);
    }
    n
}

impl Gen<'_> {
    /// A load whose only use is a `zext` or `sext` right after it in the
    /// block is one `movz`/`movs` from memory into the extension's home;
    /// the extension is then skipped. Writing that home here is safe: the
    /// extension's value starts at the next position, so no value live
    /// across both positions can share its register.
    fn fuse_load_ext(
        &mut self,
        def: Option<VReg>,
        ty: &Ty,
        ptr: &Val,
        bytes: u32,
    ) -> Result<bool, String> {
        let Some(def) = def else { return Ok(false) };
        if self.uses.get(def.0 as usize) != Some(&1) {
            return Ok(false);
        }
        let block = &self.func.blocks[self.block.0 as usize];
        let Some(next) = block.insts.get(self.inst_index + 1) else {
            return Ok(false);
        };
        let Op::Cast { op, from, a, to } = &next.op else {
            return Ok(false);
        };
        if from != ty || *a != Val::Reg(def) || !matches!(op, CastOp::ZExt | CastOp::SExt) {
            return Ok(false);
        }
        let Some((tb, false)) = plain_int(to) else {
            return Ok(false);
        };
        // The extension's result location, at its own position.
        let here = self.pos;
        self.pos = here + 1;
        let dest = self.dest(next.def);
        self.pos = here;
        let Some(dest) = dest else { return Ok(false) };
        let d = dest.reg();
        let signed = *op == CastOp::SExt;
        let mnemonic = match (bytes, signed, tb == 8) {
            (1, false, _) => "movzbl",
            (2, false, _) => "movzwl",
            (4, false, true) => "movl",
            (1, true, false) => "movsbl",
            (1, true, true) => "movsbq",
            (2, true, false) => "movswl",
            (2, true, true) => "movswq",
            (4, true, true) => "movslq",
            _ => return Ok(false),
        };
        let dname = if mnemonic.ends_with('q') {
            d.name(8)
        } else {
            d.name(4)
        };
        let mem = match self.folded_addr(ptr) {
            Some(m) => m.operand(),
            None => {
                if !self.loadable(ptr) {
                    return Ok(false);
                }
                if self.got_fuse_enabled() && self.is_got_sym_zero(ptr) {
                    self.load(&Ty::Ptr, ptr, Reg::R11)?;
                    "(%r11)".to_string()
                } else {
                    self.load(&Ty::Ptr, ptr, d)?;
                    format!("({})", d.name(8))
                }
            }
        };
        self.ins(&format!("{mnemonic} {mem}, {dname}"));
        self.pos = here + 1;
        self.finish(dest, tb);
        self.pos = here;
        self.skip_insts = 1;
        Ok(true)
    }
}

impl Gen<'_> {
    /// For a pointer `def` whose only use is the address of the load or
    /// store right after it in the block, the register holding `base`
    /// when that register can be the base of the memory operand there:
    /// nothing runs in between, so the base is still in it even if it
    /// dies here. `%rax`/`%rcx`/`%rdx` are refused, since the general
    /// load and store patterns fill them before using the address.
    /// M32: when the address is used only by the load right after it
    /// (possibly through one constant offset, also used only by that load),
    /// emit no address at all: the index goes where the addressing mode can
    /// read it (its own register when it is a 64-bit value in a home other
    /// than %rax/%rcx/%rdx and the scale is 1, 2, 4 or 8; otherwise %r11,
    /// sign-extended and, for a scale a*b, multiplied by a with one lea),
    /// the base likewise (its home, or %r10 loaded from its slot, its
    /// symbol or the GOT), and the load reads (base,index,scale) plus the
    /// offset. Nothing between here and that load writes %r10 or %r11: the
    /// offset emits nothing and a load's own pattern only evicts
    /// %rax/%rcx/%rdx before reading its address. The displacement is
    /// checked to fit 32 bits by [`Mem::plus`] (the fold is refused if not).
    fn fold_into_next_load(
        &mut self,
        def: Option<VReg>,
        base: &Val,
        li: Loc,
        bytes: u32,
        scale: i64,
        split: Option<(i64, i64)>,
    ) -> bool {
        let Some((rb, off, scratch)) = self.adjacent_load_base(def, base) else {
            return false;
        };
        let Some(d0) = def else {
            return false;
        };
        let pow2 = matches!(scale, 1 | 2 | 4 | 8);
        // (times, sib scale): times 0 = the index's own register.
        let (times, sc) = match (bytes, li) {
            (8, Loc::R(ri)) if pow2 && !super::regalloc::TEMP.contains(&ri) => (0, scale),
            _ if pow2 => (1, scale),
            _ => match split {
                Some(ab) => ab,
                None => return false,
            },
        };
        let ix = match (times, li) {
            (0, Loc::R(ri)) => ri.name(8),
            _ => "%r11",
        };
        let bname = rb.map_or("%r10", |r| r.name(8));
        // M33: a store whose value needs a scratch register takes the one
        // of %r10/%r11 that the address leaves free (direct_store); with
        // both in the address there is none, so no fold.
        if scratch && bname == "%r10" && ix == "%r11" {
            return false;
        }
        let Ok(sc) = i32::try_from(sc) else {
            return false;
        };
        let Some(mem) = Mem::sib(0, bname).and_then(|m| m.with_index(ix, sc)) else {
            return false;
        };
        if self.reload_clobbers_folded(&mem, if off.is_some() { 2 } else { 1 }) {
            return false;
        }
        self.folded_ptrs.insert(d0, mem);
        let ok = match off {
            None => true,
            Some((pd, c)) => self.fold_away_ptr(pd, &Val::Reg(d0), c, None),
        };
        if !ok {
            self.folded_ptrs.remove(&d0);
            if let Some((pd, _)) = off {
                self.folded_ptrs.remove(&pd);
            }
            return false;
        }
        if times > 0 {
            self.index_times(li, bytes, times);
        }
        // Not reached on error: the caller checked loadable(base).
        if rb.is_none() && self.load(&Ty::Ptr, base, Reg::R10).is_err() {
            self.folded_ptrs.remove(&d0);
            return false;
        }
        true
    }

    /// M32: `%r11` = the index (sign-extended from `bytes`) times `a`
    /// (1, 2, 3, 5 or 9; 1 is just the copy or extension).
    fn index_times(&mut self, li: Loc, bytes: u32, a: i64) {
        let k = a - 1;
        match (bytes, li) {
            (8, Loc::R(ri)) if a > 1 => {
                let r = ri.name(8);
                self.ins(&format!("leaq ({r},{r},{k}), %r11"));
            }
            _ => {
                let text = match bytes {
                    1 => format!("movsbq {}, %r11", li.text(1)),
                    2 => format!("movswq {}, %r11", li.text(2)),
                    4 => format!("movslq {}, %r11", li.text(4)),
                    _ => format!("movq {}, %r11", li.text(8)),
                };
                self.ins(&text);
                if a > 1 {
                    self.ins(&format!("leaq (%r11,%r11,{k}), %r11"));
                }
            }
        }
    }

    /// M32: the base register for [`Self::fold_into_next_load`] (`None`: load it
    /// into %r10) and the constant offset between, if the address's only
    /// use is the next instruction and that is a plain load, or a constant
    /// offset whose only use is a plain load right after it.
    /// M33: the access may also be a store that [`Self::direct_store`]
    /// emits (a plain integer or pointer of 1, 2, 4 or 8 bytes whose value
    /// is not the address); the third field says whether its value needs a
    /// scratch register (it is not in a register and is not a 32-bit
    /// immediate at the store's position).
    #[allow(clippy::type_complexity)]
    fn adjacent_load_base(
        &mut self,
        def: Option<VReg>,
        base: &Val,
    ) -> Option<(Option<Reg>, Option<(VReg, i64)>, bool)> {
        let d = def?;
        if self.uses.get(d.0 as usize) != Some(&1) {
            return None;
        }
        let i0 = self.inst_index;
        let next = self.func.blocks[self.block.0 as usize]
            .insts
            .get(i0 + 1)?
            .clone();
        let (off, k) = match &next.op {
            Op::PtrOff {
                base: Val::Reg(b0),
                offset,
            } if *b0 == d => {
                let pd = next.def?;
                if self.uses.get(pd.0 as usize) != Some(&1) {
                    return None;
                }
                // The access may touch pieces after the first (up to 16
                // bytes for the widest), each at a further displacement;
                // all of them must fit a signed 32-bit field.
                if i32::try_from(*offset).is_err()
                    || i32::try_from(offset.saturating_add(16)).is_err()
                {
                    return None;
                }
                (Some((pd, *offset)), 2)
            }
            _ => (None, 1),
        };
        let p = off.map_or(d, |(pd, _)| pd);
        let access = self.func.blocks[self.block.0 as usize]
            .insts
            .get(i0 + k)?
            .clone();
        let scratch = self.plain_access(&access, p, k as u32)?;
        let rb = match self.loc(&Ty::Ptr, base) {
            Some(Loc::R(rb)) if !super::regalloc::TEMP.contains(&rb) => Some(rb),
            _ => None,
        };
        Some((rb, off, scratch))
    }

    /// M32/M33: whether `inst` (`ahead` instructions after the current
    /// one) is a plain load through `p` (`Some(false)`), a store through
    /// `p` that [`Self::direct_store`] emits (`Some(scratch)`, `scratch`
    /// saying whether its value needs a scratch register there), or
    /// neither (`None`). A store is only taken while no live range is
    /// split into holes (M10's hole splitting, which is disabled), so
    /// nothing is reloaded into a register between the address and the
    /// store.
    fn plain_access(&mut self, inst: &Inst, p: VReg, ahead: u32) -> Option<bool> {
        match &inst.op {
            Op::Load {
                ty,
                ptr,
                atomic: None,
                ..
            } if *ptr == Val::Reg(p) && !matches!(ty, Ty::Int(128) | Ty::F80) => Some(false),
            Op::Store {
                ty,
                val,
                ptr,
                atomic: None,
                ..
            } if *ptr == Val::Reg(p) && *val != Val::Reg(p) => {
                if !self.alloc.holes.is_empty() {
                    return None;
                }
                let (bytes, _) = plain_int(ty)?;
                if mem_bytes(ty).ok()? != bytes {
                    return None;
                }
                // The value's location at the store's own position.
                let here = self.pos;
                self.pos = here + ahead;
                let lv = self.loc(ty, val);
                let loadable = self.loadable(val);
                self.pos = here;
                match lv {
                    Some(Loc::R(_) | Loc::I(_)) => Some(false),
                    _ if loadable => Some(true),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// M51 review: whether a load folded into a compare reads its address
    /// after a thread-local lookup at the block's terminator. When the
    /// compare (`ahead` instructions after the load) feeds the block's
    /// `condbr`, it is emitted with that terminator, after the
    /// `__tls_get_addr` calls that a thread-local symbol among the
    /// terminator's operands or successor phi operands needs. Such a call
    /// clobbers every caller-saved register, so the fold is refused when
    /// the address names one of them. The linker may relax the call to a
    /// `%fs`-relative access that keeps `%rdi`, but the emitted code must
    /// also be correct where it does not (shared objects, general dynamic).
    fn terminator_tls_clobbers_folded(&self, mem: &Mem, ahead: usize) -> bool {
        if self.info.thread_locals.is_empty() {
            return false;
        }
        let caller_saved = |name: &str| {
            matches!(
                name,
                "%rdi" | "%rsi" | "%r8" | "%r9" | "%r10" | "%r11" | "%rax" | "%rcx" | "%rdx"
            )
        };
        let uses_caller_saved = mem.base.is_some_and(caller_saved)
            || mem.index.is_some_and(|(index, _)| caller_saved(index));
        if !uses_caller_saved {
            return false;
        }
        let block = &self.func.blocks[self.block.0 as usize];
        let Some(cmp) = block.insts.get(self.inst_index + ahead) else {
            return false;
        };
        let (Some(def), Op::ICmp { .. }) = (cmp.def, &cmp.op) else {
            return false;
        };
        if !self.icmp_feeds_condbr(def, self.block) {
            return false;
        }
        super::verify::term_and_edge_uses(self.func, self.block, &block.term)
            .iter()
            .any(|v| matches!(v, Val::Sym(name, _) if self.info.thread_locals.contains(name)))
    }

    /// M47 review: whether a split reload emitted before the access that
    /// reads folded address `mem` (at one of `self.pos + 1..=self.pos +
    /// ahead`) writes the address's base or index register. The fold emits
    /// nothing for the address, so the register must keep its value until
    /// the access; a reload into it in between would make the access use
    /// the reloaded value. `%r10` and `%r11` are never split homes.
    fn reload_clobbers_folded(&self, mem: &Mem, ahead: u32) -> bool {
        if self.alloc.regions.is_empty() {
            return false;
        }
        let from = self.pos + 1;
        let to = self.pos + ahead;
        let hit = |name: &str| self.alloc.pos_reload_writes(from, to, name);
        mem.base.is_some_and(hit) || mem.index.is_some_and(|(ix, _)| hit(ix))
    }

    fn adjacent_address_base(&self, def: Option<VReg>, base: &Val) -> Option<Reg> {
        let def = def?;
        if self.uses.get(def.0 as usize) != Some(&1) {
            return None;
        }
        let Some(Loc::R(rb)) = self.loc(&Ty::Ptr, base) else {
            return None;
        };
        if super::regalloc::TEMP.contains(&rb) {
            return None;
        }
        let block = &self.func.blocks[self.block.0 as usize];
        let next = block.insts.get(self.inst_index + 1)?;
        let is_def = |v: &Val| *v == Val::Reg(def);
        match &next.op {
            Op::Load {
                ptr, atomic: None, ..
            } if is_def(ptr) => Some(rb),
            Op::Store {
                ptr,
                val,
                atomic: None,
                ..
            } if is_def(ptr) && !is_def(val) => Some(rb),
            _ => None,
        }
    }
}

/// M32: `scale` as `a * b` with `a` in {2, 3, 5, 9} (an index times `a`
/// is one `lea (i,i,a-1)`) and `b` in {1, 2, 4, 8} (an addressing-mode
/// scale), largest `b` first; `None` if there is no such split or the
/// scale is already 1, 2, 4 or 8.
pub(super) fn lea_scale_split(scale: i64) -> Option<(i64, i64)> {
    if matches!(scale, 1 | 2 | 4 | 8) {
        return None;
    }
    for b in [8, 4, 2, 1] {
        for a in [2, 3, 5, 9] {
            if a * b == scale {
                return Some((a, b));
            }
        }
    }
    None
}

#[cfg(test)]
mod m32_tests {
    use super::lea_scale_split;

    #[test]
    fn lea_scale_split_covers_products_of_lea_and_sib_scales() {
        for s in [1, 2, 4, 8] {
            assert_eq!(lea_scale_split(s), None, "{s} is already a SIB scale");
        }
        assert_eq!(lea_scale_split(16), Some((2, 8)));
        assert_eq!(lea_scale_split(3), Some((3, 1)));
        assert_eq!(lea_scale_split(5), Some((5, 1)));
        assert_eq!(lea_scale_split(9), Some((9, 1)));
        assert_eq!(lea_scale_split(12), Some((3, 4)));
        assert_eq!(lea_scale_split(24), Some((3, 8)));
        assert_eq!(lea_scale_split(40), Some((5, 8)));
        assert_eq!(lea_scale_split(72), Some((9, 8)));
        for s in [0, -1, -16, 7, 11, 32, 48, 64, 144, i64::MAX, i64::MIN] {
            assert_eq!(lea_scale_split(s), None, "{s}");
        }
        for s in 1..=200i64 {
            if let Some((a, b)) = lea_scale_split(s) {
                assert_eq!(a * b, s);
                assert!(matches!(a, 2 | 3 | 5 | 9) && matches!(b, 1 | 2 | 4 | 8));
            }
        }
    }
}
