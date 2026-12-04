//! `i128` for the spill-everything baseline (docs/BACKEND_DESIGN.md,
//! section 5), milestone M4.
//!
//! An `i128` lives in a 16-byte slot, low quadword first, and is worked
//! on as a register pair: the first operand in `%rax` (low) and `%rdx`
//! (high), the second in `%r8` and `%r9`. Addition and subtraction carry
//! with `adc`/`sbb`; multiplication forms the 128-bit product of the low
//! halves with `mul` and adds the two cross products to its high half;
//! shifts use `shld`/`shrd` and then move a half across when the count is
//! 64 or more. Division and remainder call the runtime library routines
//! `__divti3`, `__udivti3`, `__modti3` and `__umodti3` (arguments in
//! `%rdi:%rsi` and `%rdx:%rcx`, result in `%rax:%rdx`, psABI 3.2.3).
//! Ordered comparisons subtract with `cmp`/`sbb` and read the flags of
//! the full 128-bit difference.

use super::bir::*;
use super::isel::{condition, is_pair, Gen, Reg};

impl Gen<'_> {
    pub(super) fn wbin(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        self.load2(a, Reg::Ax, Reg::Dx)?;
        self.load2(b, Reg::R8, Reg::R9)?;
        match op {
            BinOp::Add => {
                self.ins("addq %r8, %rax");
                self.ins("adcq %r9, %rdx");
            }
            BinOp::Sub => {
                self.ins("subq %r8, %rax");
                self.ins("sbbq %r9, %rdx");
            }
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let name = match op {
                    BinOp::And => "and",
                    BinOp::Or => "or",
                    _ => "xor",
                };
                self.ins(&format!("{name}q %r8, %rax"));
                self.ins(&format!("{name}q %r9, %rdx"));
            }
            BinOp::Mul => {
                // hi(a*b) = hi(lo(a)*lo(b)) + hi(a)*lo(b) + lo(a)*hi(b).
                self.ins("movq %rdx, %rcx");
                self.ins("imulq %r8, %rcx");
                self.ins("movq %rax, %r10");
                self.ins("imulq %r9, %r10");
                self.ins("addq %r10, %rcx");
                self.ins("mulq %r8");
                self.ins("addq %rcx, %rdx");
            }
            BinOp::Shl | BinOp::LShr | BinOp::AShr => {
                let done = self.label();
                self.ins("movq %r8, %rcx");
                match op {
                    BinOp::Shl => {
                        self.ins("shldq %cl, %rax, %rdx");
                        self.ins("shlq %cl, %rax");
                        self.ins("testb $64, %cl");
                        self.ins(&format!("je {done}"));
                        self.ins("movq %rax, %rdx");
                        self.ins("xorl %eax, %eax");
                    }
                    BinOp::LShr => {
                        self.ins("shrdq %cl, %rdx, %rax");
                        self.ins("shrq %cl, %rdx");
                        self.ins("testb $64, %cl");
                        self.ins(&format!("je {done}"));
                        self.ins("movq %rdx, %rax");
                        self.ins("xorl %edx, %edx");
                    }
                    _ => {
                        self.ins("shrdq %cl, %rdx, %rax");
                        self.ins("sarq %cl, %rdx");
                        self.ins("testb $64, %cl");
                        self.ins(&format!("je {done}"));
                        self.ins("movq %rdx, %rax");
                        self.ins("sarq $63, %rdx");
                    }
                }
                self.line(&format!("{done}:"));
            }
            BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem => {
                let name = match op {
                    BinOp::SDiv => "__divti3",
                    BinOp::UDiv => "__udivti3",
                    BinOp::SRem => "__modti3",
                    _ => "__umodti3",
                };
                self.ins("movq %rax, %rdi");
                self.ins("movq %rdx, %rsi");
                self.ins("movq %r8, %rdx");
                self.ins("movq %r9, %rcx");
                let xmm = self.save_xmm_homes();
                self.ins(&format!("call {name}@PLT"));
                self.restore_xmm_homes(&xmm, None);
            }
            _ => return Err("a floating operation on i128".into()),
        }
        self.store_def_any(def, &Ty::Int(128))
    }

    pub(super) fn wcmp(
        &mut self,
        def: Option<VReg>,
        pred: &str,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        let cc = condition(pred)?;
        self.load2(a, Reg::Ax, Reg::Dx)?;
        self.load2(b, Reg::R8, Reg::R9)?;
        match cc {
            "e" | "ne" => {
                self.ins("xorq %r8, %rax");
                self.ins("xorq %r9, %rdx");
                self.ins("orq %rdx, %rax");
                self.ins(&format!("set{cc} %al"));
            }
            _ => {
                // a < b and a >= b read the flags of a - b; a > b and
                // a <= b are b < a and b >= a.
                let (swap, cc) = match cc {
                    "g" => (true, "l"),
                    "le" => (true, "ge"),
                    "a" => (true, "b"),
                    "be" => (true, "ae"),
                    other => (false, other),
                };
                if swap {
                    self.ins("cmpq %rax, %r8");
                    self.ins("sbbq %rdx, %r9");
                } else {
                    self.ins("cmpq %r8, %rax");
                    self.ins("sbbq %r9, %rdx");
                }
                self.ins(&format!("set{cc} %al"));
            }
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, 1);
        }
        Ok(())
    }

    pub(super) fn wcast(
        &mut self,
        def: Option<VReg>,
        op: CastOp,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<(), String> {
        if *from != Ty::Int(128) && *to != Ty::Int(128) {
            return Err("this 16-byte conversion is not supported".into());
        }
        match op {
            _ if is_pair(from) && is_pair(to) => {
                self.load2(a, Reg::Ax, Reg::Dx)?;
                self.store_def_any(def, to)
            }
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast
                if is_pair(from) =>
            {
                self.load2(a, Reg::Ax, Reg::Dx)?;
                if *to == Ty::Int(1) {
                    self.ins("andb $1, %al");
                }
                self.store_def_any(def, to)
            }
            CastOp::ZExt | CastOp::PtrToInt | CastOp::IntToPtr => {
                self.int_to_rax64(from, a, false)?;
                self.ins("xorl %edx, %edx");
                self.store_def_any(def, to)
            }
            CastOp::SExt => {
                self.int_to_rax64(from, a, true)?;
                self.ins("cqto");
                self.store_def_any(def, to)
            }
            _ => Err("this i128 conversion is not supported".into()),
        }
    }
}

/// `i256`, which hcc writes only for the exact result of
/// `__builtin_{add,sub,mul}_overflow` on 128-bit operands: four 64-bit
/// limbs in a 32-byte slot, low limb first. Covered: `add`, `sub`,
/// `mul` (the low 256 bits of the product), `shl` by a constant,
/// `icmp`, `sext`/`zext` from narrower integers and `trunc`. Limbs are
/// loaded with `movq`/`movabsq` only, which leave the flags alone, so a
/// carry chain survives between limbs.
impl Gen<'_> {
    /// Load limb `k` of an `i256` operand into `reg`.
    fn limb(&mut self, val: &Val, k: i64, reg: Reg) -> Result<(), String> {
        let r = reg.name(8);
        match val {
            Val::Reg(v) => {
                let slot = self.slot(*v)?;
                self.ins(&format!("movq {}(%rbp), {r}", slot + 8 * k));
            }
            Val::Int(bits) => {
                // The constant is the low 128 bits of a sign-extended value.
                let value = match k {
                    0 => *bits as u64,
                    1 => (*bits >> 64) as u64,
                    _ if (*bits >> 127) & 1 == 1 => u64::MAX,
                    _ => 0,
                } as i64;
                if i32::try_from(value).is_ok() {
                    self.ins(&format!("movq ${value}, {r}"));
                } else {
                    self.ins(&format!("movabsq ${value}, {r}"));
                }
            }
            Val::Zero | Val::Undef | Val::Poison => self.ins(&format!("movq $0, {r}")),
            _ => return Err("this i256 operand is not supported".into()),
        }
        Ok(())
    }

    fn slot256(&self, def: Option<VReg>) -> Option<i64> {
        def.and_then(|d| self.slot(d).ok())
    }

    pub(super) fn qbin(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        let Some(dst) = self.slot256(def) else {
            return Ok(());
        };
        match op {
            BinOp::Add | BinOp::Sub => {
                let (first, rest) = if op == BinOp::Add {
                    ("addq", "adcq")
                } else {
                    ("subq", "sbbq")
                };
                for k in 0..4 {
                    self.limb(a, k, Reg::Ax)?;
                    self.limb(b, k, Reg::Cx)?;
                    let name = if k == 0 { first } else { rest };
                    self.ins(&format!("{name} %rcx, %rax"));
                    self.ins(&format!("movq %rax, {}(%rbp)", dst + 8 * k));
                }
            }
            BinOp::Mul => {
                for k in 0..4 {
                    self.ins(&format!("movq $0, {}(%rbp)", dst + 8 * k));
                }
                // Schoolbook: add each partial product a[i] * b[j] at limb
                // i + j and carry it to the top.
                for i in 0..4 {
                    for j in 0..4 - i {
                        self.limb(a, i, Reg::Ax)?;
                        self.limb(b, j, Reg::Cx)?;
                        self.ins("mulq %rcx");
                        let at = i + j;
                        self.ins(&format!("addq %rax, {}(%rbp)", dst + 8 * at));
                        if at + 1 < 4 {
                            self.ins(&format!("adcq %rdx, {}(%rbp)", dst + 8 * (at + 1)));
                        }
                        for up in at + 2..4 {
                            self.ins(&format!("adcq $0, {}(%rbp)", dst + 8 * up));
                        }
                    }
                }
            }
            BinOp::Shl => {
                let Val::Int(count) = b else {
                    return Err("an i256 shift by a variable amount is not supported".into());
                };
                if *count >= 256 {
                    return Err("an i256 shift by 256 or more".into());
                }
                let (words, bits) = ((*count / 64) as i64, (*count % 64) as u32);
                for k in (0..4).rev() {
                    let from = k - words;
                    if from < 0 {
                        self.ins("movq $0, %rax");
                    } else {
                        self.limb(a, from, Reg::Ax)?;
                        if bits > 0 {
                            if from >= 1 {
                                self.limb(a, from - 1, Reg::Cx)?;
                                self.ins(&format!("shldq ${bits}, %rcx, %rax"));
                            } else {
                                self.ins(&format!("shlq ${bits}, %rax"));
                            }
                        }
                    }
                    self.ins(&format!("movq %rax, {}(%rbp)", dst + 8 * k));
                }
            }
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let name = match op {
                    BinOp::And => "andq",
                    BinOp::Or => "orq",
                    _ => "xorq",
                };
                for k in 0..4 {
                    self.limb(a, k, Reg::Ax)?;
                    self.limb(b, k, Reg::Cx)?;
                    self.ins(&format!("{name} %rcx, %rax"));
                    self.ins(&format!("movq %rax, {}(%rbp)", dst + 8 * k));
                }
            }
            _ => return Err("this i256 operation is not supported".into()),
        }
        Ok(())
    }

    pub(super) fn qcmp(
        &mut self,
        def: Option<VReg>,
        pred: &str,
        a: &Val,
        b: &Val,
    ) -> Result<(), String> {
        let cc = condition(pred)?;
        if matches!(cc, "e" | "ne") {
            self.ins("xorl %edx, %edx");
            for k in 0..4 {
                self.limb(a, k, Reg::Ax)?;
                self.limb(b, k, Reg::Cx)?;
                self.ins("xorq %rcx, %rax");
                self.ins("orq %rax, %rdx");
            }
            self.ins(&format!("set{cc} %al"));
        } else {
            let (swap, cc) = match cc {
                "g" => (true, "l"),
                "le" => (true, "ge"),
                "a" => (true, "b"),
                "be" => (true, "ae"),
                other => (false, other),
            };
            let (x, y) = if swap { (b, a) } else { (a, b) };
            // The flags of the full x - y.
            for k in 0..4 {
                self.limb(x, k, Reg::Ax)?;
                self.limb(y, k, Reg::Cx)?;
                let name = if k == 0 { "cmpq" } else { "sbbq" };
                self.ins(&format!("{name} %rcx, %rax"));
            }
            self.ins(&format!("set{cc} %al"));
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, 1);
        }
        Ok(())
    }

    pub(super) fn qcast(
        &mut self,
        def: Option<VReg>,
        op: CastOp,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<(), String> {
        match op {
            CastOp::SExt | CastOp::ZExt if *to == Ty::Int(256) => {
                let Some(dst) = self.slot256(def) else {
                    return Ok(());
                };
                let signed = op == CastOp::SExt;
                if *from == Ty::Int(128) {
                    self.load2(a, Reg::Ax, Reg::Dx)?;
                } else {
                    self.int_to_rax64(from, a, signed)?;
                    if signed {
                        self.ins("cqto");
                    } else {
                        self.ins("xorl %edx, %edx");
                    }
                }
                self.ins(&format!("movq %rax, {dst}(%rbp)"));
                self.ins(&format!("movq %rdx, {}(%rbp)", dst + 8));
                if signed {
                    self.ins("sarq $63, %rdx");
                } else {
                    self.ins("xorl %edx, %edx");
                }
                self.ins(&format!("movq %rdx, {}(%rbp)", dst + 16));
                self.ins(&format!("movq %rdx, {}(%rbp)", dst + 24));
                Ok(())
            }
            CastOp::Trunc if *from == Ty::Int(256) => {
                self.limb(a, 0, Reg::Ax)?;
                if *to == Ty::Int(128) {
                    self.limb(a, 1, Reg::Dx)?;
                } else if *to == Ty::Int(1) {
                    self.ins("andb $1, %al");
                }
                self.store_def_any(def, to)
            }
            _ => Err("this i256 conversion is not supported".into()),
        }
    }
}
