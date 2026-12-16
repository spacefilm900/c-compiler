//! Floating point for the spill-everything baseline
//! (docs/BACKEND_DESIGN.md, section 8), milestone M4.
//!
//! `float` and `double` live in their slots as raw bits; an operation
//! loads them into `%xmm0` and `%xmm1`, uses one SSE2 scalar instruction
//! and stores `%xmm0` back. Constants are moved as integer immediates
//! through `%rax`. `x86_fp80` values live in 16-byte slots (10 bytes
//! used) and each operation is `fld` the inputs, one x87 instruction and
//! `fstp` the result, so the x87 stack is empty between instructions.
//!
//! Comparisons use `ucomiss`/`ucomisd`/`fucomip`, which set ZF, PF and CF
//! all to 1 when either operand is NaN; each LLVM predicate picks the
//! condition (with the operands swapped where that avoids testing two
//! flags) that is false, or true, for unordered operands as the
//! predicate requires. Truncating x87 conversions to integers set the
//! rounding-control bits of the control word around `fistp` and restore
//! the caller's control word afterwards (`fisttp` needs SSE3). Unsigned
//! 64-bit conversions use short fix-up sequences, and conversions to or
//! from `i128` call the runtime library routines (`__floattidf`,
//! `__fixunsxfti`, ...) that the system linker supplies.

use super::bir::*;
use super::isel::{is_sse, move_width, width, Gen, Reg};

/// `ss` or `sd`.
fn sse_suffix(ty: &Ty) -> &'static str {
    if *ty == Ty::F32 {
        "ss"
    } else {
        "sd"
    }
}

/// The `set`cc for a floating predicate after comparing `x` with `y`, and
/// whether `x, y` are `b, a` (swapped). `oeq` and `une` need two flags.
enum Cond {
    Set(&'static str, bool),
    Both(&'static str, &'static str, &'static str),
    Const(bool),
}

fn fcond(pred: &str) -> Result<Cond, String> {
    Ok(match pred {
        // ZF=1 and PF=0: equal and ordered.
        "oeq" => Cond::Both("e", "np", "and"),
        // ZF=0 or PF=1: not equal or unordered.
        "une" => Cond::Both("ne", "p", "or"),
        // CF=0 and ZF=0 is false when unordered (all flags set).
        "ogt" => Cond::Set("a", false),
        "oge" => Cond::Set("ae", false),
        "olt" => Cond::Set("a", true),
        "ole" => Cond::Set("ae", true),
        "one" => Cond::Set("ne", false),
        "ueq" => Cond::Set("e", false),
        "ugt" => Cond::Set("b", true),
        "uge" => Cond::Set("be", true),
        "ult" => Cond::Set("b", false),
        "ule" => Cond::Set("be", false),
        "ord" => Cond::Set("np", false),
        "uno" => Cond::Set("p", false),
        "true" => Cond::Const(true),
        "false" => Cond::Const(false),
        other => return Err(format!("unknown fcmp predicate '{other}'")),
    })
}

impl Gen<'_> {
    fn scratch(&self) -> Result<i64, String> {
        self.frame
            .scratch
            .ok_or_else(|| "no scratch area for floating point".to_string())
    }

    /// Load a `float`, `double` or `<2 x float>` into `%xmm{n}`.
    pub(super) fn xmm(&mut self, ty: &Ty, val: &Val, n: u32) -> Result<(), String> {
        if !is_sse(ty) {
            return Err("an SSE operation on a non-SSE type".into());
        }
        match val {
            Val::Reg(v) if self.evac.contains_key(v) => {
                let at = self.evac[v];
                let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
                self.ins(&format!("{op} {at}(%rbp), %xmm{n}"));
            }
            Val::Reg(v) if self.xmm_home(*v).is_some() => {
                let home = self.xmm_home(*v).expect("checked");
                if home.0 != n as u8 {
                    self.ins(&format!("movaps {}, %xmm{n}", home.name()));
                }
            }
            Val::Reg(v) if self.home(*v).is_some() => {
                let home = self.home(*v).expect("checked");
                if *ty == Ty::F32 {
                    self.ins(&format!("movd {}, %xmm{n}", home.name(4)));
                } else {
                    self.ins(&format!("movq {}, %xmm{n}", home.name(8)));
                }
            }
            Val::Reg(v) => {
                let slot = self.slot(*v)?;
                let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
                self.ins(&format!("{op} {slot}(%rbp), %xmm{n}"));
            }
            _ => {
                self.load(ty, val, Reg::Ax)?;
                self.ins(&format!("movq %rax, %xmm{n}"));
            }
        }
        Ok(())
    }

    /// Store `%xmm{n}` as the value of `def`.
    pub(super) fn store_xmm(&mut self, def: Option<VReg>, ty: &Ty, n: u32) -> Result<(), String> {
        if let Some(home) = def.and_then(|d| self.xmm_home(d)) {
            if home.0 != n as u8 {
                self.ins(&format!("movaps %xmm{n}, {}", home.name()));
            }
            return Ok(());
        }
        if let Some(home) = def.and_then(|d| self.home(d)) {
            if *ty == Ty::F32 {
                self.ins(&format!("movd %xmm{n}, {}", home.name(4)));
            } else {
                self.ins(&format!("movq %xmm{n}, {}", home.name(8)));
            }
            return Ok(());
        }
        if let Some(slot) = def.and_then(|d| self.slot(d).ok()) {
            let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
            self.ins(&format!("{op} %xmm{n}, {slot}(%rbp)"));
        }
        Ok(())
    }

    /// Push a `float`, `double` or `x86_fp80` value onto the x87 stack. A
    /// constant goes through scratch half `half` (0 or 1) first.
    pub(super) fn fld(&mut self, ty: &Ty, val: &Val, half: i64) -> Result<(), String> {
        let suffix = match ty {
            Ty::F32 => "s",
            Ty::F64 => "l",
            Ty::F80 => "t",
            _ => return Err("an x87 load of a non-floating type".into()),
        };
        let addr = match val {
            Val::Reg(v) if self.home(*v).is_none() && self.xmm_home(*v).is_none() => {
                self.slot(*v)?
            }
            _ => {
                let at = self.scratch()? + 16 * half;
                if *ty == Ty::F80 {
                    self.load2(val, Reg::Ax, Reg::Dx)?;
                    self.ins(&format!("movq %rax, {at}(%rbp)"));
                    self.ins(&format!("movw %dx, {}(%rbp)", at + 8));
                } else {
                    let bytes = move_width(ty)?;
                    self.load(ty, val, Reg::Ax)?;
                    let s = if bytes == 4 { "movl %eax" } else { "movq %rax" };
                    self.ins(&format!("{s}, {at}(%rbp)"));
                }
                at
            }
        };
        self.ins(&format!("fld{suffix} {addr}(%rbp)"));
        Ok(())
    }

    /// Pop `%st(0)` into the slot of `def` as type `ty` (or discard it).
    pub(super) fn fstp_def(&mut self, def: Option<VReg>, ty: &Ty) -> Result<(), String> {
        let suffix = match ty {
            Ty::F32 => "s",
            Ty::F64 => "l",
            Ty::F80 => "t",
            _ => return Err("an x87 store of a non-floating type".into()),
        };
        if let Some(home) = def.and_then(|d| self.home(d)) {
            // Through the scratch area: x87 stores only to memory.
            let at = self.scratch()?;
            self.ins(&format!("fstp{suffix} {at}(%rbp)"));
            let bytes = move_width(ty)?;
            let s = super::isel::suffix(bytes);
            self.ins(&format!("mov{s} {at}(%rbp), {}", home.name(bytes)));
            return Ok(());
        }
        if let Some(home) = def.and_then(|d| self.xmm_home(d)) {
            let at = self.scratch()?;
            self.ins(&format!("fstp{suffix} {at}(%rbp)"));
            let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
            self.ins(&format!("{op} {at}(%rbp), {}", home.name()));
            return Ok(());
        }
        match def.and_then(|d| self.slot(d).ok()) {
            Some(slot) => self.ins(&format!("fstp{suffix} {slot}(%rbp)")),
            None => self.ins("fstp %st(0)"),
        }
        Ok(())
    }

    pub(super) fn fbin(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        if *ty == Ty::F80 {
            if op == BinOp::FRem {
                // fmodl takes both operands in memory.
                self.ins("subq $32, %rsp");
                self.fld(ty, a, 0)?;
                self.ins("fstpt (%rsp)");
                self.fld(ty, b, 1)?;
                self.ins("fstpt 16(%rsp)");
                let xmm = self.save_xmm_homes();
                self.ins("call fmodl@PLT");
                self.ins("addq $32, %rsp");
                self.fstp_def(def, ty)?;
                self.restore_xmm_homes(&xmm, def.and_then(|d| self.xmm_home(d)));
                return Ok(());
            }
            let name = match op {
                BinOp::FAdd => "fadd",
                BinOp::FSub => "fsub",
                BinOp::FMul => "fmul",
                BinOp::FDiv => "fdiv",
                _ => return Err("an integer operation on x86_fp80".into()),
            };
            // %st(0) = a, %st(1) = b; `fsub %st(1), %st` is a - b.
            self.fld(ty, b, 1)?;
            self.fld(ty, a, 0)?;
            self.ins(&format!("{name} %st(1), %st"));
            self.fstp_def(def, ty)?;
            self.ins("fstp %st(0)");
            return Ok(());
        }
        if !matches!(ty, Ty::F32 | Ty::F64) {
            return Err("vector arithmetic is not supported".into());
        }
        let s = sse_suffix(ty);
        let name = match op {
            BinOp::FAdd => "add",
            BinOp::FSub => "sub",
            BinOp::FMul => "mul",
            BinOp::FDiv => "div",
            BinOp::FRem => {
                self.xmm(ty, a, 0)?;
                self.xmm(ty, b, 1)?;
                let f = if *ty == Ty::F32 { "fmodf" } else { "fmod" };
                let xmm = self.save_xmm_homes();
                self.ins(&format!("call {f}@PLT"));
                self.store_xmm(def, ty, 0)?;
                self.restore_xmm_homes(&xmm, def.and_then(|d| self.xmm_home(d)));
                return Ok(());
            }
            _ => return Err("an integer operation on a floating type".into()),
        };
        // At -O1 write the result into its home, so `a + b` is
        // `addsd %xmmB, %xmmD` rather than three moves through %xmm0
        // and %xmm1 (Intel SDM vol. 2, ADDSD / ADDSS).
        if let Some(dest) = def.and_then(|d| self.xmm_home(d)) {
            let dest_n = dest.0;
            let a_home = match a {
                Val::Reg(v) => self.xmm_home(*v),
                _ => None,
            };
            let b_home = match b {
                Val::Reg(v) => self.xmm_home(*v),
                _ => None,
            };
            let commutative = matches!(op, BinOp::FAdd | BinOp::FMul);
            if b_home == Some(dest) && a_home != Some(dest) {
                if commutative {
                    self.sse_op_from(ty, a, dest_n, name, s)?;
                } else {
                    self.xmm(ty, a, 0)?;
                    self.ins(&format!("{name}{s} {}, %xmm0", dest.name()));
                    if dest_n != 0 {
                        self.ins(&format!("movaps %xmm0, {}", dest.name()));
                    }
                }
                return Ok(());
            }
            if a_home != Some(dest) {
                self.xmm(ty, a, dest_n as u32)?;
            }
            self.sse_op_from(ty, b, dest_n, name, s)?;
            return Ok(());
        }
        self.xmm(ty, a, 0)?;
        self.xmm(ty, b, 1)?;
        self.ins(&format!("{name}{s} %xmm1, %xmm0"));
        self.store_xmm(def, ty, 0)
    }

    /// `{name}{s} <src>, %xmm{dest}` with a register or memory source.
    fn sse_op_from(
        &mut self,
        ty: &Ty,
        val: &Val,
        dest: u8,
        name: &str,
        s: &str,
    ) -> Result<(), String> {
        let d = format!("%xmm{dest}");
        match val {
            Val::Reg(v) if self.evac.contains_key(v) => {
                let at = self.evac[v];
                self.ins(&format!("{name}{s} {at}(%rbp), {d}"));
            }
            Val::Reg(v) if self.xmm_home(*v).is_some() => {
                let home = self.xmm_home(*v).expect("checked");
                self.ins(&format!("{name}{s} {}, {d}", home.name()));
            }
            Val::Reg(v) if self.home(*v).is_some() => {
                self.xmm(ty, val, 1)?;
                self.ins(&format!("{name}{s} %xmm1, {d}"));
            }
            Val::Reg(v) => {
                let slot = self.slot(*v)?;
                self.ins(&format!("{name}{s} {slot}(%rbp), {d}"));
            }
            _ => {
                self.xmm(ty, val, 1)?;
                self.ins(&format!("{name}{s} %xmm1, {d}"));
            }
        }
        Ok(())
    }

    /// Negation flips the sign bit of the value's bits.
    pub(super) fn fneg(&mut self, def: Option<VReg>, ty: &Ty, a: &Val) -> Result<(), String> {
        match ty {
            Ty::F32 => {
                self.load(ty, a, Reg::Ax)?;
                self.ins("xorl $-2147483648, %eax");
            }
            Ty::F64 => {
                self.load(ty, a, Reg::Ax)?;
                self.ins("btcq $63, %rax");
            }
            Ty::F80 => {
                if let (Some(from), Some(to)) =
                    (self.f80_slot(ty, a), def.and_then(|d| self.slot(d).ok()))
                {
                    // M43, at `-O0`: one 10-byte store (see
                    // [`Gen::load_f80`]). FCHS only complements the sign bit
                    // (Intel SDM vol. 2A, FCHS).
                    self.ins(&format!("fldt {from}(%rbp)"));
                    self.ins("fchs");
                    self.ins(&format!("fstpt {to}(%rbp)"));
                    return Ok(());
                }
                self.load2(a, Reg::Ax, Reg::Dx)?;
                self.ins("xorl $32768, %edx");
            }
            _ => return Err("fneg of a vector is not supported".into()),
        }
        self.store_def_any(def, ty)
    }

    pub(super) fn fcmp(
        &mut self,
        def: Option<VReg>,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        let cond = fcond(pred)?;
        let swap = matches!(cond, Cond::Set(_, true));
        let (x, y) = if swap { (b, a) } else { (a, b) };
        match cond {
            Cond::Const(value) => {
                self.ins(&format!("movl ${}, %eax", u8::from(value)));
            }
            _ if *ty == Ty::F80 => {
                // %st(0) = x, %st(1) = y; fucomip compares and pops x.
                self.fld(ty, y, 1)?;
                self.fld(ty, x, 0)?;
                self.ins("fucomip %st(1), %st");
                self.ins("fstp %st(0)");
            }
            _ => {
                if !matches!(ty, Ty::F32 | Ty::F64) {
                    return Err("a vector comparison is not supported".into());
                }
                self.xmm(ty, x, 0)?;
                self.xmm(ty, y, 1)?;
                self.ins(&format!("ucomi{} %xmm1, %xmm0", sse_suffix(ty)));
            }
        }
        match cond {
            Cond::Set(cc, _) => self.ins(&format!("set{cc} %al")),
            Cond::Both(c1, c2, join) => {
                self.ins(&format!("set{c1} %al"));
                self.ins(&format!("set{c2} %cl"));
                self.ins(&format!("{join}b %cl, %al"));
            }
            Cond::Const(_) => {}
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, 1);
        }
        Ok(())
    }

    /// Load an integer of type `ty` into all of `%rax`, sign- or
    /// zero-extended to 64 bits.
    pub(super) fn int_to_rax64(&mut self, ty: &Ty, val: &Val, signed: bool) -> Result<(), String> {
        let (bytes, is_bool) = width(ty)?;
        self.load(ty, val, Reg::Ax)?;
        self.normalize(Reg::Ax, ty, signed);
        self.extend32(Reg::Ax, bytes, is_bool, signed);
        if bytes <= 4 {
            if signed {
                self.ins("movslq %eax, %rax");
            } else {
                self.ins("movl %eax, %eax");
            }
        }
        Ok(())
    }

    pub(super) fn fcast(
        &mut self,
        def: Option<VReg>,
        op: CastOp,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<(), String> {
        match op {
            CastOp::Bitcast => {
                let bytes = move_width(from)?;
                if bytes != move_width(to)? || bytes == 16 {
                    return Err("a bitcast between types of different sizes".into());
                }
                self.load(from, a, Reg::Ax)?;
                self.store_def_any(def, to)
            }
            CastOp::FpExt | CastOp::FpTrunc => match (from, to) {
                (Ty::F32, Ty::F64) | (Ty::F64, Ty::F32) => {
                    self.xmm(from, a, 0)?;
                    let op = if *from == Ty::F32 {
                        "cvtss2sd"
                    } else {
                        "cvtsd2ss"
                    };
                    self.ins(&format!("{op} %xmm0, %xmm0"));
                    self.store_xmm(def, to, 0)
                }
                (Ty::F32 | Ty::F64 | Ty::F80, Ty::F32 | Ty::F64 | Ty::F80) => {
                    self.fld(from, a, 0)?;
                    self.fstp_def(def, to)
                }
                _ => Err("this floating conversion is not supported".into()),
            },
            CastOp::SiToFp | CastOp::UiToFp => {
                self.int_to_float(def, op == CastOp::SiToFp, from, a, to)
            }
            CastOp::FpToSi | CastOp::FpToUi => {
                self.float_to_int(def, op == CastOp::FpToSi, from, a, to)
            }
            _ => Err("this conversion of a floating value is not supported".into()),
        }
    }

    fn int_to_float(
        &mut self,
        def: Option<VReg>,
        signed: bool,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<(), String> {
        let letter = match to {
            Ty::F32 => "s",
            Ty::F64 => "d",
            Ty::F80 => "x",
            _ => return Err("a conversion to a vector".into()),
        };
        if *from == Ty::Int(128) {
            self.load2(a, Reg::Di, Reg::Si)?;
            let u = if signed { "" } else { "un" };
            let xmm = self.save_xmm_homes();
            self.ins(&format!("call __float{u}ti{letter}f@PLT"));
            if *to == Ty::F80 {
                self.fstp_def(def, to)?;
            } else {
                self.store_xmm(def, to, 0)?;
            }
            self.restore_xmm_homes(&xmm, def.and_then(|d| self.xmm_home(d)));
            return Ok(());
        }
        self.int_to_rax64(from, a, signed)?;
        let unsigned64 = !signed && width(from)?.0 == 8;
        if *to == Ty::F80 {
            let s = self.scratch()? + 16;
            self.ins(&format!("movq %rax, {}(%rbp)", s + 8));
            self.ins(&format!("fildll {}(%rbp)", s + 8));
            if unsigned64 {
                // fild read it as signed: add 2**64 when the top bit is set.
                let done = self.label();
                self.ins("testq %rax, %rax");
                self.ins(&format!("jns {done}"));
                self.ins(&format!("movl $0x5f800000, {}(%rbp)", s + 4));
                self.ins(&format!("fadds {}(%rbp)", s + 4));
                self.line(&format!("{done}:"));
            }
            return self.fstp_def(def, to);
        }
        let s = sse_suffix(to);
        if unsigned64 {
            // Halve a value with the top bit set, keeping the low bit so
            // the rounding is unchanged, convert, and double.
            let (big, done) = (self.label(), self.label());
            self.ins("testq %rax, %rax");
            self.ins(&format!("js {big}"));
            self.ins(&format!("cvtsi2{s}q %rax, %xmm0"));
            self.ins(&format!("jmp {done}"));
            self.line(&format!("{big}:"));
            self.ins("movq %rax, %rcx");
            self.ins("shrq %rcx");
            self.ins("andl $1, %eax");
            self.ins("orq %rax, %rcx");
            self.ins(&format!("cvtsi2{s}q %rcx, %xmm0"));
            self.ins(&format!("add{s} %xmm0, %xmm0"));
            self.line(&format!("{done}:"));
        } else {
            self.ins(&format!("cvtsi2{s}q %rax, %xmm0"));
        }
        self.store_xmm(def, to, 0)
    }

    fn float_to_int(
        &mut self,
        def: Option<VReg>,
        signed: bool,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<(), String> {
        let letter = match from {
            Ty::F32 => "s",
            Ty::F64 => "d",
            Ty::F80 => "x",
            _ => return Err("a conversion from a vector".into()),
        };
        if *to == Ty::Int(128) {
            if *from == Ty::F80 {
                self.ins("subq $16, %rsp");
                self.fld(from, a, 0)?;
                self.ins("fstpt (%rsp)");
            } else {
                self.xmm(from, a, 0)?;
            }
            let u = if signed { "" } else { "uns" };
            let xmm = self.save_xmm_homes();
            self.ins(&format!("call __fix{u}{letter}fti@PLT"));
            if *from == Ty::F80 {
                self.ins("addq $16, %rsp");
            }
            self.store_def_any(def, to)?;
            self.restore_xmm_homes(&xmm, None);
            return Ok(());
        }
        let (bytes, is_bool) = width(to)?;
        let unsigned64 = !signed && bytes == 8;
        if *from == Ty::F80 {
            self.fld(from, a, 0)?;
            let s = self.scratch()? + 16;
            // Round toward zero: set both rounding-control bits.
            self.ins(&format!("fnstcw {s}(%rbp)"));
            self.ins(&format!("movzwl {s}(%rbp), %eax"));
            self.ins("orl $3072, %eax");
            self.ins(&format!("movw %ax, {}(%rbp)", s + 2));
            self.ins(&format!("fldcw {}(%rbp)", s + 2));
            if unsigned64 {
                let (big, done) = (self.label(), self.label());
                self.ins(&format!("movl $0x5f000000, {}(%rbp)", s + 4));
                self.ins(&format!("flds {}(%rbp)", s + 4));
                // Compare 2**63 with the value, popping 2**63.
                self.ins("fucomip %st(1), %st");
                self.ins(&format!("jbe {big}"));
                self.ins(&format!("fistpll {}(%rbp)", s + 8));
                self.ins(&format!("jmp {done}"));
                self.line(&format!("{big}:"));
                self.ins(&format!("fsubs {}(%rbp)", s + 4));
                self.ins(&format!("fistpll {}(%rbp)", s + 8));
                self.ins(&format!("btcq $63, {}(%rbp)", s + 8));
                self.line(&format!("{done}:"));
            } else {
                self.ins(&format!("fistpll {}(%rbp)", s + 8));
            }
            self.ins(&format!("fldcw {s}(%rbp)"));
            self.ins(&format!("movq {}(%rbp), %rax", s + 8));
        } else {
            self.xmm(from, a, 0)?;
            let s = sse_suffix(from);
            if unsigned64 {
                if *from == Ty::F32 {
                    self.ins("movl $0x5f000000, %ecx");
                } else {
                    self.ins("movabsq $0x43e0000000000000, %rcx");
                }
                self.ins("movq %rcx, %xmm1");
                let (big, done) = (self.label(), self.label());
                self.ins(&format!("ucomi{s} %xmm1, %xmm0"));
                self.ins(&format!("jae {big}"));
                self.ins(&format!("cvtt{s}2si %xmm0, %rax"));
                self.ins(&format!("jmp {done}"));
                self.line(&format!("{big}:"));
                self.ins(&format!("sub{s} %xmm1, %xmm0"));
                self.ins(&format!("cvtt{s}2si %xmm0, %rax"));
                self.ins("btcq $63, %rax");
                self.line(&format!("{done}:"));
            } else {
                self.ins(&format!("cvtt{s}2si %xmm0, %rax"));
            }
        }
        if is_bool {
            self.ins("andb $1, %al");
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, bytes);
        }
        Ok(())
    }
}
