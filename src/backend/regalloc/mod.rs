//! Register allocation for the own back end (docs/BACKEND_DESIGN.md,
//! section 6).
//!
//! Two allocators exist. The spill-everything baseline is no allocator at
//! all: every virtual register keeps its own stack slot ([`super::frame`])
//! and instruction selection moves operands through fixed scratch
//! registers. It is what `-O0` uses, and the reference the real allocator
//! is checked against.
//!
//! With the `regalloc` pass on (`-O1`), [`allocate`] gives some virtual
//! registers a *home*: a general-purpose register that holds the value for
//! its whole life instead of a stack slot. Instruction selection still
//! computes in the scratch registers, but reads an operand with a register
//! move instead of a load and writes a result with a register move instead
//! of a store. Which values get a home is decided by linear scan
//! ([`linear`], Poletto and Sarkar, "Linear Scan Register Allocation",
//! 1999) over the live intervals of [`liveness`].
//!
//! Homes at milestone M8 were only the callee-saved registers `%rbx` and
//! `%r12` to `%r15` (psABI 3.2.1, figure 3.4). Milestone M10 also gives
//! a home in the caller-saved `%rdi`, `%rsi`, `%r8` or `%r9` to a value
//! whose interval does not cross a call and does not overlap an
//! instruction-selection pattern that writes that register. `%rax`,
//! `%rcx`, `%rdx`, `%r10` and `%r11` stay scratches. A value live across
//! a call still prefers a callee-saved register, which the prologue
//! saves and the epilogue restores; caller-saved homes need no prologue
//! save. Instruction patterns that write a leaf home, including a use of a
//! thread-local symbol (`__tls_get_addr` in `%rdi`), are recorded in
//! [`liveness::leaf_clobbers`].
//! Inline `asm` that clobbers one already saves it around itself
//! ([`super::intrin`]). The values that may have a home are integers of 1,
//! 8, 16, 32 or 64 bits, pointers, `float` and `double` (moved to and from
//! `%xmm` registers with `movd`/`movq`). A value that does not get a
//! register is *spilled*: it keeps its stack slot, exactly as at `-O0`.
//!
//! A function that calls `setjmp` or a function like it gets no homes
//! (see [`super::opt::mem2reg`]): `longjmp` restores callee-saved
//! registers to their values at the `setjmp`.

pub mod linear;
pub mod liveness;

use std::collections::HashSet;

use super::bir::*;
use super::frame::MAX_ALIGN;
use super::isel::{Reg, ARG_REGS};
use super::opt::mem2reg::calls_setjmp;

/// Callee-saved registers values may live in, in the order they are
/// handed out and saved in the prologue.
pub const POOL: [Reg; 5] = [Reg::Bx, Reg::R12, Reg::R13, Reg::R14, Reg::R15];

/// Caller-saved registers that may be homes of values not live across a
/// call, in the order they are preferred (so a later crossing value still
/// has the callee-saved set free). Instruction selection does not use
/// these as standing scratches; a few patterns write them, listed in
/// [`liveness::leaf_clobbers`].
pub const LEAF: [Reg; 4] = [Reg::Di, Reg::Si, Reg::R8, Reg::R9];

/// Where values live, for one function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alloc {
    /// The home of each virtual register, `None` for one kept in its slot.
    pub home: Vec<Option<Reg>>,
    /// The callee-saved registers used, in [`POOL`] order.
    pub used: Vec<Reg>,
}

impl Alloc {
    pub fn home(&self, reg: VReg) -> Option<Reg> {
        self.home.get(reg.0 as usize).copied().flatten()
    }
}

/// Whether a value of this type may live in a general-purpose register.
pub fn fits_register(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int(1 | 8 | 16 | 32 | 64) | Ty::Ptr | Ty::F32 | Ty::F64
    )
}

/// Whether the `alloca` `op` in block `block` has a fixed place in the
/// frame that operands can address directly (`leaq N(%rbp)`), so its
/// address needs neither a slot nor a register.
pub fn is_fixed_alloca(op: &Op, block: usize) -> bool {
    matches!(op, Op::Alloca { count: None, align, .. }
        if block == 0 && *align <= MAX_ALIGN && align.is_power_of_two())
}

/// Choose homes for the values of `func`.
pub fn allocate(func: &Function) -> Alloc {
    allocate_with(func, &HashSet::new())
}

/// Like [`allocate`], with the module's thread-local names so a use of
/// one can be treated as clobbering the leaf homes (`__tls_get_addr`).
pub fn allocate_with(func: &Function, thread_locals: &HashSet<String>) -> Alloc {
    let n = func.vreg_types.len();
    if func.blocks.is_empty() || calls_setjmp(func) {
        return Alloc {
            home: vec![None; n],
            used: Vec::new(),
        };
    }
    let mut candidate: Vec<bool> = func.vreg_types.iter().map(fits_register).collect();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(def) = inst.def {
                if is_fixed_alloca(&inst.op, b) {
                    candidate[def.0 as usize] = false;
                }
            }
        }
    }
    // The phis of a block an `indirectbr` reaches are copied before the
    // jump, whichever destination it takes, so they stay in memory.
    for block in &func.blocks {
        if let Term::IndirectBr { dests, .. } = &block.term {
            for to in dests {
                for inst in &func.blocks[to.0 as usize].insts {
                    if let (Op::Phi { .. }, Some(def)) = (&inst.op, inst.def) {
                        candidate[def.0 as usize] = false;
                    }
                }
            }
        }
    }
    let intervals = liveness::intervals(func, &candidate);
    let clobbers = liveness::leaf_clobbers(func, thread_locals);
    let incoming = incoming_args(func);
    let work = intervals
        .into_iter()
        .map(|iv| {
            let mut blocked = liveness::clobbered_in(iv.start, iv.end, &clobbers);
            // At entry the first integer and pointer arguments already sit
            // in ARG_REGS. A different value whose interval covers
            // position 0 must not take one of those registers as a home,
            // or the copy into the home would overwrite a parameter that
            // has not yet been moved (tests/backend/m1_pointers.c, `six`).
            if iv.start == 0 {
                for (preg, preg_r) in &incoming {
                    if *preg != iv.reg && !blocked.contains(preg_r) {
                        blocked.push(*preg_r);
                    }
                }
            }
            let mut allow = Vec::new();
            if !liveness::covers_call(iv.start, iv.end, &clobbers) {
                allow.extend(LEAF.iter().copied().filter(|r| !blocked.contains(r)));
            }
            allow.extend(POOL.iter().copied());
            (iv, allow)
        })
        .collect();
    linear::scan_in(n, work, &POOL)
}

/// The integer and pointer arguments that arrive in registers, in psABI
/// order, each with the register it occupies at entry.
fn incoming_args(func: &Function) -> Vec<(VReg, Reg)> {
    let mut out = Vec::new();
    let mut next = 0usize;
    for p in &func.params {
        if p.ty.is_float() {
            continue;
        }
        if matches!(p.ty, Ty::Int(128)) {
            next += 2;
            continue;
        }
        if next < ARG_REGS.len() && fits_register(&p.ty) {
            out.push((p.reg, ARG_REGS[next]));
            next += 1;
        } else if next < ARG_REGS.len() {
            next += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests;
