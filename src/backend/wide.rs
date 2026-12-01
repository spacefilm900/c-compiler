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
                self.ins(&format!("call {name}@PLT"));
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
