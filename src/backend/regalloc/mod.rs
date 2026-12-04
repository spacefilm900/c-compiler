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
//! a home in the caller-saved `%rdi`, `%rsi`, `%r8` or `%r9`. A value
//! live across a call still prefers a callee-saved register, which the
//! prologue saves and the epilogue restores. If the callee-saved set is
//! full, such a value may live in a leaf home and is saved to a frame
//! slot around each ABI call it crosses. Instruction-selection patterns
//! that write a leaf home (other than ABI calls), including a use of a
//! thread-local symbol (`__tls_get_addr` in `%rdi`), are recorded in
//! [`liveness::leaf_clobbers`]; an interval that overlaps one must not
//! use that register. `%rax`, `%rcx` and `%rdx` may also be homes, evicted
//! around an instruction that still computes in them; `%r10` and `%r11`
//! stay dedicated temps. After colouring, [`coalesce`] gives copy-related
//! values the same home when they do not interfere, so a phi, argument
//! or return move can be dropped. A spilled interval may then get a
//! register if one is free for its whole range (second chance after
//! coalescing). Hole-based live-range splitting is implemented but
//! stays disabled: enabling it miscompiled existing tests.
//! Inline `asm` that clobbers one already saves it around itself
//! ([`super::intrin`]). The values that may have a home are integers of 1,
//! 8, 16, 32 or 64 bits, pointers, `float` and `double` (moved to and from
//! `%xmm` registers with `movd`/`movq`). A value that does not get a
//! register is *spilled*: it keeps its stack slot, exactly as at `-O0`.
//!
//! A function that calls `setjmp` or a function like it gets no homes
//! (see [`super::opt::mem2reg`]): `longjmp` restores callee-saved
//! registers to their values at the `setjmp`.

pub mod coalesce;
pub mod linear;
pub mod liveness;
pub mod split;

use std::collections::HashSet;

use super::bir::*;
use super::frame::MAX_ALIGN;
use super::isel::Reg;
use super::opt::mem2reg::calls_setjmp;

/// Callee-saved registers values may live in, in the order they are
/// handed out and saved in the prologue.
pub const POOL: [Reg; 5] = [Reg::Bx, Reg::R12, Reg::R13, Reg::R14, Reg::R15];

/// Caller-saved registers that instruction selection does not use as
/// standing scratches. Values not live across a call prefer these first;
/// values that are still prefer [`POOL`], and take a leaf home only when
/// the callee-saved set is full.
pub const LEAF: [Reg; 4] = [Reg::Di, Reg::Si, Reg::R8, Reg::R9];

/// Extra caller-saved homes, used last because instruction selection
/// still computes in `%rax`, `%rcx` and `%rdx` and evicts a live home
/// there to a frame slot for the duration of the instruction. `%r10` and
/// `%r11` stay dedicated temps and are never homes.
pub const TEMP: [Reg; 3] = [Reg::Ax, Reg::Cx, Reg::Dx];

/// Every caller-saved register that may be a home, in preference order
/// after the leaf set.
pub const CALLER: [Reg; 7] = [
    Reg::Di,
    Reg::Si,
    Reg::R8,
    Reg::R9,
    Reg::Ax,
    Reg::Cx,
    Reg::Dx,
];

/// Where values live, for one function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alloc {
    /// The home of each virtual register, `None` for one kept in its slot.
    pub home: Vec<Option<Reg>>,
    /// The callee-saved registers used, in [`POOL`] order.
    pub used: Vec<Reg>,
    /// Caller-saved homes that need a frame slot, in [`CALLER`] order:
    /// those live across an ABI call, and also any used for setup or
    /// temporary eviction (a later fill can overwrite a dying argument's
    /// home, and `%rax`/`%rcx`/`%rdx` are evicted around an instruction).
    pub leaf_saved: Vec<Reg>,
    /// For each ABI call in emission order, the [`leaf_saved`] registers
    /// live across that call.
    pub call_saves: Vec<Vec<Reg>>,
    /// Live intervals, for evicting [`TEMP`] homes around an instruction.
    pub intervals: Vec<liveness::Interval>,
    /// Positions where a value with a home lives in its frame slot
    /// (cheap live-range splitting).
    pub holes: Vec<split::Hole>,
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
            leaf_saved: Vec::new(),
            call_saves: Vec::new(),
            intervals: Vec::new(),
            holes: Vec::new(),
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
    let calls = liveness::call_positions(func);
    let bounds = liveness::boundary_positions(func);
    let incoming = incoming_args(func);
    let hints = coalesce::hints(func);
    let work: Vec<(liveness::Interval, Vec<Reg>)> = intervals
        .iter()
        .copied()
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
            let leaf = LEAF.iter().copied().filter(|r| !blocked.contains(r));
            // `%rax`/`%rcx`/`%rdx` are standing scratches, evicted around
            // each instruction, and must not hold a value live at a
            // block boundary (phi copies and terminators use them too).
            let temp = if liveness::covers_boundary(iv.start, iv.end, &bounds) {
                None
            } else {
                Some(TEMP.iter().copied().filter(|r| !blocked.contains(r)))
            };
            let mut allow = Vec::new();
            let crossing = liveness::covers_call(iv.start, iv.end, &calls);
            if crossing {
                // Prefer callee-saved for values live across a call.
                allow.extend(POOL.iter().copied());
                allow.extend(leaf);
            } else {
                allow.extend(leaf);
                allow.extend(POOL.iter().copied());
            }
            if let Some(temp) = temp {
                allow.extend(temp);
            }
            if let Some(h) = hints.get(iv.reg.0 as usize) {
                // A caller-saved hint must not outrank a callee-saved
                // register for a value live across a call: the prologue
                // move is cheaper than a save and restore around the call.
                let h: Vec<Reg> = if crossing {
                    h.iter().copied().filter(|r| POOL.contains(r)).collect()
                } else {
                    h.clone()
                };
                coalesce::prefer(&mut allow, &h);
            }
            (iv, allow)
        })
        .collect();
    let mut allow_of: Vec<Vec<Reg>> = vec![Vec::new(); n];
    for (iv, allow) in &work {
        allow_of[iv.reg.0 as usize] = allow.clone();
    }
    let mut a = linear::scan_in(n, work, &POOL);
    coalesce::coalesce(func, &mut a, &allow_of);
    split::split(&mut a, &intervals, &calls, &bounds, &allow_of);
    fill_call_saves(&mut a, &intervals, &calls);
    a.intervals = intervals;
    a
}

/// Record, for each ABI call, the leaf homes live across it.
fn fill_call_saves(a: &mut Alloc, intervals: &[liveness::Interval], calls: &[u32]) {
    let mut saved: Vec<Reg> = Vec::new();
    a.call_saves = calls
        .iter()
        .map(|&pos| {
            let mut regs = Vec::new();
            for iv in intervals {
                if iv.start < pos && iv.end > pos && !a.in_hole(iv.reg, pos) {
                    if let Some(r) = a.home(iv.reg) {
                        if CALLER.contains(&r) && !regs.contains(&r) {
                            regs.push(r);
                            if !saved.contains(&r) {
                                saved.push(r);
                            }
                        }
                    }
                }
            }
            regs
        })
        .collect();
    // Instruction-local evict of `%rax`/`%rcx`/`%rdx` needs a slot even
    // when the value does not cross a call. Stack and `byval` setup, and
    // later ABI register fills (an `i128` pair), can overwrite any
    // caller-saved home of a dying argument, including `%r8` and `%r9`.
    const SETUP: [Reg; 7] = [
        Reg::Di,
        Reg::Si,
        Reg::R8,
        Reg::R9,
        Reg::Ax,
        Reg::Cx,
        Reg::Dx,
    ];
    for home in &a.home {
        if let Some(r) = *home {
            if SETUP.contains(&r) && !saved.contains(&r) {
                saved.push(r);
            }
        }
    }
    a.leaf_saved = CALLER
        .iter()
        .copied()
        .filter(|r| saved.contains(r))
        .collect();
}

/// The integer and pointer arguments that arrive in registers, in psABI
/// order, each with the register it occupies at entry.
pub(super) fn incoming_args(func: &Function) -> Vec<(VReg, Reg)> {
    super::call::incoming_register_args(func)
}

#[cfg(test)]
mod tests;
