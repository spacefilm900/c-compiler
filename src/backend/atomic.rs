//! Atomic operations for the spill-everything baseline (milestone M5,
//! docs/BACKEND_DESIGN.md section 5), following the x86-64 memory model in
//! the Intel SDM (vol. 3, section 9.2.2) and the mapping of the LLVM
//! Language Reference's orderings onto it.
//!
//! - An atomic load is an ordinary aligned load of up to 8 bytes (atomic,
//!   and loads are never reordered with other loads or with older stores
//!   in a way an acquire or sequentially consistent load forbids, except
//!   store-then-load, which the sequentially consistent store handles).
//! - An atomic store is an ordinary store, except a sequentially
//!   consistent one, which is `xchg` (a locked instruction, a full
//!   barrier).
//! - `atomicrmw xchg` is `xchg`; `add` and `sub` are `lock xadd`; the
//!   other operations are a `lock cmpxchg` loop.
//! - `cmpxchg` is `lock cmpxchg`; its `{ value, i1 }` result is written to
//!   the frame area of the aggregate value.
//!
//! Operands are 1, 2, 4 or 8 bytes; 16-byte atomics are rejected.

use super::bir::*;
use super::isel::{move_width, suffix, width, Gen, Reg};

impl Gen<'_> {
    /// The width in bytes of an atomic access of type `ty`.
    pub(super) fn atomic_width(&self, ty: &Ty) -> Result<u32, String> {
        let bytes = move_width(ty)?;
        if super::isel::odd_bits(ty).is_some() || !matches!(bytes, 1 | 2 | 4 | 8) {
            return Err(format!("an atomic access of type {ty:?} is not supported"));
        }
        Ok(bytes)
    }

    pub(super) fn atomic_store(
        &mut self,
        ty: &Ty,
        val: &Val,
        ptr: &Val,
        ordering: Ordering,
    ) -> Result<(), String> {
        let bytes = self.atomic_width(ty)?;
        self.load(ty, val, Reg::Ax)?;
        if *ty == Ty::Int(1) {
            self.ins("andb $1, %al");
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        let (s, a) = (suffix(bytes), Reg::Ax.name(bytes));
        if ordering == Ordering::SeqCst {
            self.ins(&format!("xchg{s} {a}, (%rcx)"));
        } else {
            self.ins(&format!("mov{s} {a}, (%rcx)"));
        }
        Ok(())
    }

    pub(super) fn atomic_rmw(
        &mut self,
        def: Option<VReg>,
        op: RmwOp,
        ty: &Ty,
        ptr: &Val,
        val: &Val,
    ) -> Result<(), String> {
        let bytes = self.atomic_width(ty)?;
        if !ty.is_int() && op != RmwOp::Xchg {
            return Err(format!("atomicrmw of type {ty:?} is not supported"));
        }
        let s = suffix(bytes);
        let (a, d, r8) = (
            Reg::Ax.name(bytes),
            Reg::Dx.name(bytes),
            Reg::R8.name(bytes),
        );
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        match op {
            RmwOp::Xchg => {
                self.load(ty, val, Reg::Ax)?;
                self.ins(&format!("xchg{s} {a}, (%rcx)"));
            }
            RmwOp::Add | RmwOp::Sub => {
                self.load(ty, val, Reg::Ax)?;
                if op == RmwOp::Sub {
                    self.ins(&format!("neg{s} {a}"));
                }
                self.ins(&format!("lock xadd{s} {a}, (%rcx)"));
            }
            _ => {
                // %rax: the value last read; %rdx: the new value; %r8: the
                // operand. `lock cmpxchg` stores %rdx if memory still holds
                // %rax, else loads the current value into %rax.
                self.load(ty, val, Reg::R8)?;
                let (wide, signed) = (bytes.max(4), matches!(op, RmwOp::Max | RmwOp::Min));
                if matches!(op, RmwOp::Max | RmwOp::Min | RmwOp::UMax | RmwOp::UMin) {
                    let (b, is_bool) = width(ty)?;
                    self.extend32(Reg::R8, b, is_bool, signed);
                }
                self.ins(&format!("mov{s} (%rcx), {a}"));
                let again = self.label();
                self.line(&format!("{again}:"));
                let (dw, r8w) = (Reg::Dx.name(wide), Reg::R8.name(wide));
                match op {
                    RmwOp::And | RmwOp::Or | RmwOp::Xor => {
                        let name = match op {
                            RmwOp::And => "and",
                            RmwOp::Or => "or",
                            _ => "xor",
                        };
                        self.ins(&format!("mov{s} {a}, {d}"));
                        self.ins(&format!("{name}{s} {r8}, {d}"));
                    }
                    RmwOp::Nand => {
                        self.ins(&format!("mov{s} {a}, {d}"));
                        self.ins(&format!("and{s} {r8}, {d}"));
                        self.ins(&format!("not{s} {d}"));
                    }
                    _ => {
                        // Compare at 32 or 64 bits (there is no 8-bit
                        // cmov), keeping the larger or smaller value.
                        let (b, is_bool) = width(ty)?;
                        self.ins(&format!("mov{s} {a}, {d}"));
                        self.extend32(Reg::Dx, b, is_bool, signed);
                        let cc = match op {
                            RmwOp::Max => "l",
                            RmwOp::Min => "g",
                            RmwOp::UMax => "b",
                            _ => "a",
                        };
                        let ws = suffix(wide);
                        self.ins(&format!("cmp{ws} {r8w}, {dw}"));
                        self.ins(&format!("cmov{cc}{ws} {r8w}, {dw}"));
                    }
                }
                self.ins(&format!("lock cmpxchg{s} {d}, (%rcx)"));
                self.ins(&format!("jne {again}"));
            }
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, bytes);
        }
        Ok(())
    }

    pub(super) fn cmpxchg(
        &mut self,
        def: Option<VReg>,
        ty: &Ty,
        ptr: &Val,
        expected: &Val,
        new: &Val,
    ) -> Result<(), String> {
        let bytes = self.atomic_width(ty)?;
        let s = suffix(bytes);
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.load(ty, new, Reg::Dx)?;
        self.load(ty, expected, Reg::Ax)?;
        self.ins(&format!("lock cmpxchg{s} {}, (%rcx)", Reg::Dx.name(bytes)));
        self.ins("sete %r8b");
        let Some(def) = def else { return Ok(()) };
        let base = self.slot(def)?;
        let pair = Ty::Struct(vec![ty.clone(), Ty::Int(1)], false);
        let literal = self.layout.literal(&pair)?;
        let (flag, _) = self.layout.field(&literal, 1)?;
        self.ins(&format!("mov{s} {}, {base}(%rbp)", Reg::Ax.name(bytes)));
        self.ins(&format!("movb %r8b, {}(%rbp)", base + flag as i64));
        Ok(())
    }
}
