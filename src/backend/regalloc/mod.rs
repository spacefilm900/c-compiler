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
//! coalescing). Since M21 the second chance tests exact live positions
//! rather than intervals, visits the spilled values most expensive
//! first ([`cost`], frequency-weighted uses), and tries a copy partner's
//! register first; linear scan spills the cheapest interval instead of
//! the one that ends last, and a value drops its caller-saved choices
//! when the calls it crosses, weighted the same way, would cost more
//! than its spills. Hole-based live-range splitting is implemented but
//! stays disabled: enabling it miscompiled existing tests.
//! Inline `asm` that clobbers one already saves it around itself
//! ([`super::intrin`]). The values that may have a general-purpose home are integers of 1,
//! 8, 16, 32 or 64 bits, and pointers. At milestone M11 a `float`,
//! `double` or `<2 x float>` may have a home in `%xmm2` to `%xmm15`
//! (linear scan over a separate allowed set; `%xmm0` and `%xmm1` stay
//! instruction-selection scratches, like `%r10` and `%r11`). Every XMM
//! data register is caller-saved (psABI 3.2.1), so a value live across
//! an ABI call is saved and restored around that call. `x86_fp80` stays
//! in its 16-byte slot. A value that does not get a register is
//! *spilled*: it keeps its stack slot, exactly as at `-O0`.
//!
//! A function that calls `setjmp` or a function like it gets no homes
//! (see [`super::opt::mem2reg`]): `longjmp` restores callee-saved
//! registers to their values at the `setjmp`.

pub mod coalesce;
pub mod cost;
pub mod linear;
pub mod liveness;
pub mod o2;
pub mod region;
pub mod slots;
pub mod split;
pub mod stab;
pub mod wrap;

use std::collections::HashSet;

use super::bir::*;
use super::frame::MAX_ALIGN;
use super::isel::{Reg, Xmm};
use super::opt::mem2reg::calls_setjmp;
use super::phase;

/// Callee-saved registers values may live in, in the order they are
/// handed out and saved in the prologue. `%rbp` (M25) is last and only
/// offered in a function that can do without a frame pointer
/// ([`super::fpo`]).
pub const POOL: [Reg; 6] = [Reg::Bx, Reg::R12, Reg::R13, Reg::R14, Reg::R15, Reg::Bp];

/// [`POOL`] without `%rbp`.
pub const POOL_FP: [Reg; 5] = [Reg::Bx, Reg::R12, Reg::R13, Reg::R14, Reg::R15];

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

/// SSE homes, `%xmm2` to `%xmm15`. `%xmm0` and `%xmm1` stay instruction-
/// selection scratches (the same role as `%r10` and `%r11` for general
/// registers).
pub const XMM_POOL: [Xmm; 14] = [
    Xmm(2),
    Xmm(3),
    Xmm(4),
    Xmm(5),
    Xmm(6),
    Xmm(7),
    Xmm(8),
    Xmm(9),
    Xmm(10),
    Xmm(11),
    Xmm(12),
    Xmm(13),
    Xmm(14),
    Xmm(15),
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
    /// M25: for each ABI call, the registers of [`call_saves`] whose save
    /// slot already holds their value ([`fill_call_saves`]), so the store
    /// before the call is left out; they are still restored after it.
    pub call_stored: Vec<Vec<Reg>>,
    /// M25: values whose caller-saved home is stored to its save slot once,
    /// right after the position that defines it (the block's top for a
    /// phi or a parameter), sorted by that position.
    pub def_saves: Vec<(u32, VReg)>,
    /// Live intervals, for evicting [`TEMP`] homes around an instruction.
    pub intervals: Vec<liveness::Interval>,
    /// Positions where a value with a home lives in its frame slot
    /// (cheap live-range splitting).
    pub holes: Vec<split::Hole>,
    /// The SSE home of each virtual register, `None` if it has none.
    pub xmm_home: Vec<Option<Xmm>>,
    /// SSE homes that need a frame slot around ABI calls, since every
    /// XMM data register is caller-saved.
    pub xmm_saved: Vec<Xmm>,
    /// For each ABI call in emission order, the [`xmm_saved`] registers
    /// live across that call.
    pub xmm_call_saves: Vec<Vec<Xmm>>,
    /// M16: values that share a frame slot. Each value in a class has
    /// the class's representative here; a value not listed keeps a slot
    /// of its own ([`slots`]).
    pub slot_class: Vec<Option<u32>>,
    /// M16: spilled phis each predecessor writes directly into the phi's
    /// slot, with no incoming slot and no copy at the top of the block.
    pub direct_phi: Vec<bool>,
    /// M16: callee-saved registers saved at the start of a later block
    /// instead of in the prologue, and the returns that restore them
    /// ([`wrap`]).
    pub wrap: Vec<wrap::Wrapped>,
    /// M21: the exact live positions of each value whose register
    /// [`coalesce::second_chance`] shared by exact liveness, so a fold
    /// can check the value is really live there (empty when none was).
    pub exact_live: Vec<Option<coalesce::PosSet>>,
    /// M27: spilled values that live in a callee-saved register inside a
    /// loop ([`region`]), sorted by value.
    pub regions: Vec<region::Region>,
    /// M28: for each value in a caller-saved register, where it is live
    /// by exact liveness ([`mark_live_everywhere`]); `None` for the
    /// others, whose interval is exact because calls do not clobber them
    /// and no value shares the register by exact liveness.
    pub live_exact: Vec<Option<coalesce::PosSet>>,
    /// M28: the positions of the ABI calls, in the order of
    /// [`Alloc::call_saves`].
    pub calls: Vec<u32>,
    /// M49: optional `-O2` register allocator side-table (`None` at `-O0`/`-O1`).
    pub o2: Option<Box<o2::O2Plan>>,
}

impl Alloc {
    pub fn home(&self, reg: VReg) -> Option<Reg> {
        self.home.get(reg.0 as usize).copied().flatten()
    }

    /// Whether `reg` is known to hold its value at `pos` by exact
    /// liveness, when its register is shared that way; `None` when the
    /// interval rule applies.
    pub fn exact_live_at(&self, reg: VReg, pos: u32) -> Option<bool> {
        self.exact_live
            .get(reg.0 as usize)
            .and_then(|s| s.as_ref())
            .map(|s| s.contains(pos))
    }

    pub fn xmm_home(&self, reg: VReg) -> Option<Xmm> {
        self.xmm_home.get(reg.0 as usize).copied().flatten()
    }

    /// The slot-sharing class of a spilled value, if it has one (M16).
    pub fn slot_class(&self, reg: VReg) -> Option<u32> {
        self.slot_class.get(reg.0 as usize).copied().flatten()
    }

    /// Whether a spilled phi is written directly by its predecessors.
    pub fn is_direct_phi(&self, reg: VReg) -> bool {
        self.direct_phi
            .get(reg.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    /// M49: rematerialisation recipe for `reg`, if any.
    pub fn o2_remat(&self, reg: VReg) -> Option<&o2::RematKind> {
        self.o2.as_deref().and_then(|p| p.remat_of(reg))
    }

    /// M49: whether `reg` is rematerialised whenever spilled and has no
    /// register home at `pos`.
    pub fn o2_is_remat_at(&self, reg: VReg, pos: u32) -> bool {
        self.o2_remat(reg).is_some() && self.home_at(reg, pos).is_none()
    }

    /// M49: whether `reg` has split segments in `O2Plan`.
    pub fn o2_has_segments(&self, reg: VReg) -> bool {
        self.o2.as_deref().is_some_and(|p| p.has_segments(reg))
    }

    /// M49: whether `reg` needs a frame slot under `O2Plan`.
    pub fn o2_needs_slot(&self, reg: VReg) -> bool {
        self.o2.as_deref().is_some_and(|p| p.needs_slot(reg))
    }
}

/// Whether a value of this type may live in a general-purpose register.
pub fn fits_register(ty: &Ty) -> bool {
    matches!(ty, Ty::Int(1 | 8 | 16 | 32 | 64) | Ty::Ptr)
}

/// Whether a value of this type may live in an SSE register (`%xmm2` to
/// `%xmm15` at milestone M11).
pub fn fits_xmm(ty: &Ty) -> bool {
    super::isel::is_sse(ty)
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
    allocate_with(func, &HashSet::new(), false)
}

/// Like [`allocate`], with the module's thread-local names so a use of
/// one can be treated as clobbering the leaf homes (`__tls_get_addr`).
/// With `no_fp` (M25), `%rbp` may be a home too: the caller has checked
/// that the function can run without a frame pointer.
pub fn allocate_with(func: &Function, thread_locals: &HashSet<String>, no_fp: bool) -> Alloc {
    allocate_in(func, thread_locals, no_fp, None)
}

/// Like [`allocate_with`], with the branch estimate of the function (M37)
/// that orders copy coalescing; the block layout takes the same one.
pub fn allocate_in(
    func: &Function,
    thread_locals: &HashSet<String>,
    no_fp: bool,
    est: Option<&super::blockorder::Estimate>,
) -> Alloc {
    allocate_in_with(func, thread_locals, no_fp, est, false)
}

/// Like [`allocate_in`], with `tailcall` controlling whether sibling tail
/// calls are excluded from ABI call-clobber positions (M48, `-O2`).
pub fn allocate_in_with(
    func: &Function,
    thread_locals: &HashSet<String>,
    no_fp: bool,
    est: Option<&super::blockorder::Estimate>,
    tailcall: bool,
) -> Alloc {
    let pool: &[Reg] = if no_fp { &POOL } else { &POOL_FP };
    let n = func.vreg_types.len();
    if func.blocks.is_empty() || calls_setjmp(func) {
        return Alloc {
            home: vec![None; n],
            used: Vec::new(),
            leaf_saved: Vec::new(),
            call_saves: Vec::new(),
            intervals: Vec::new(),
            holes: Vec::new(),
            xmm_home: vec![None; n],
            xmm_saved: Vec::new(),
            xmm_call_saves: Vec::new(),
            ..Alloc::default()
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
    let (intervals, clobbers, calls, bounds) = phase::time("regalloc/liveness", || {
        (
            liveness::intervals(func, &candidate),
            liveness::leaf_clobbers(func, thread_locals),
            liveness::call_positions_with(func, tailcall),
            liveness::boundary_positions(func),
        )
    });
    let incoming = incoming_args(func);
    let clobber_index = liveness::ClobberIndex::new(&clobbers);
    let call_index = liveness::PosIndex::new(calls.clone());
    let bound_index = liveness::PosIndex::new(bounds.clone());
    // Where each value must keep its register, shared by the allow sets
    // (M28) and the three passes after linear scan.
    let live = phase::time("regalloc/live-sets", || {
        coalesce::live_for_coalesce(func, n)
    });
    // M28: whether a value is live across some call, by exact liveness: its
    // interval has no holes and may span a call on another arm of a branch
    // at which the value is dead.
    let crosses = |iv: &liveness::Interval| {
        let set = &live[iv.reg.0 as usize];
        call_index
            .inside(iv.start, iv.end)
            .iter()
            .any(|&p| set.contains(p + 1))
    };
    let hints = phase::time("regalloc/hints", || coalesce::hints(func));
    let costs = phase::time("regalloc/spill-costs", || cost::costs(func));
    let cost = &costs.spill;
    let (work, allow_of) = phase::time("regalloc/allow-sets", || {
        let work: Vec<(liveness::Interval, Vec<Reg>)> = intervals
            .iter()
            .copied()
            .map(|iv| {
                let mut blocked = clobber_index.in_range(iv.start, iv.end);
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
                let temp = if bound_index.any_in(iv.start, iv.end) {
                    None
                } else {
                    Some(TEMP.iter().copied().filter(|r| !blocked.contains(r)))
                };
                let mut allow = Vec::new();
                let crossing = crosses(&iv);
                if crossing {
                    // Prefer callee-saved for values live across a call.
                    allow.extend(pool.iter().copied());
                    // M21: a caller-saved home is saved and restored
                    // around every call the value crosses; when that costs
                    // as much as the slot would, only callee-saved homes
                    // are worth having.
                    if !costs.caller_saved_loses(iv.reg, iv.start, iv.end) {
                        allow.extend(leaf);
                    }
                } else {
                    allow.extend(leaf);
                    allow.extend(pool.iter().copied());
                }
                if let Some(temp) = temp {
                    if !(crossing && costs.caller_saved_loses(iv.reg, iv.start, iv.end)) {
                        allow.extend(temp);
                    }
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
        (work, allow_of)
    });
    let mut a = phase::time("regalloc/linear-scan", || {
        linear::scan_in(n, work, &POOL, cost)
    });
    phase::time("regalloc/coalesce", || {
        coalesce::coalesce(func, &mut a, &allow_of, &live, est)
    });
    phase::time("regalloc/second-chance", || {
        coalesce::second_chance(func, &mut a, &allow_of, &live, cost)
    });
    phase::time("regalloc/split", || {
        split::split(&mut a, &intervals, &calls, &bounds, &allow_of)
    });
    phase::time("regalloc/region-split", || {
        let (tops, bottoms) = liveness::number_positions(func);
        region::assign(
            func,
            &mut a,
            &intervals,
            &allow_of,
            &costs,
            &tops,
            &bottoms,
            &clobber_index,
            &call_index,
            no_fp,
        )
    });
    {
        phase::time("regalloc/free-callee-saved", || {
            // A value with no interval counts as crossing (left alone).
            let mut crossing = vec![false; n];
            let mut has = vec![false; n];
            for iv in &intervals {
                let v = iv.reg.0 as usize;
                if v < n {
                    has[v] = true;
                    crossing[v] |= crosses(iv);
                }
            }
            for v in 0..n {
                crossing[v] |= !has[v];
            }
            coalesce::free_callee_saved(func, &mut a, &allow_of, &live, &crossing)
        });
    }
    phase::time("regalloc/exact-live", || {
        mark_exact(&mut a, &intervals, &live)
    });
    phase::time("regalloc/call-saves", || {
        fill_call_saves(&mut a, &intervals, &calls, Some(&live[..]));
        place_call_saves(func, &mut a, &intervals, &calls, &costs, Some(&live[..]));
    });
    a.intervals = intervals;
    phase::time("regalloc/xmm", || allocate_xmm(func, &mut a, &calls, cost));
    phase::time("regalloc/slots", || slots::share(func, &mut a, &live));
    a.wrap = phase::time("regalloc/shrink-wrap", || {
        wrap::shrink_wrap(func, &a, &live, tailcall)
    });
    a.live_exact = phase::time("regalloc/live-everywhere", || {
        mark_live_everywhere(&a, &live, n)
    });
    a.calls = calls;
    a
}

/// M28: the exact live positions of every value whose home is a
/// caller-saved register, for address folding ([`super::super::addr`]).
/// Since M28 such a value may be live across no call although its
/// interval spans one, and then no call saves the register around itself:
/// a later use that reads the register (a folded address) would read
/// whatever the call left there.
fn mark_live_everywhere(
    a: &Alloc,
    live: &[coalesce::PosSet],
    n: usize,
) -> Vec<Option<coalesce::PosSet>> {
    (0..n)
        .map(|v| {
            let home = a.home.get(v).copied().flatten();
            match home {
                Some(r) if !POOL.contains(&r) => live.get(v).cloned(),
                _ => None,
            }
        })
        .collect()
}

/// Colour `float`, `double` and `<2 x float>` intervals in [`XMM_POOL`].
fn allocate_xmm(func: &Function, a: &mut Alloc, calls: &[u32], cost: &[u64]) {
    let n = func.vreg_types.len();
    let mut candidate: Vec<bool> = func.vreg_types.iter().map(fits_xmm).collect();
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(def) = inst.def {
                if is_fixed_alloca(&inst.op, b) {
                    candidate[def.0 as usize] = false;
                }
            }
        }
    }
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
    let incoming = incoming_xmm_args(func);
    let hints = xmm_hints(func);
    let work: Vec<(liveness::Interval, Vec<Xmm>)> = intervals
        .iter()
        .copied()
        .map(|iv| {
            let mut allow: Vec<Xmm> = XMM_POOL.to_vec();
            // At entry the first SSE arguments already sit in %xmm0–7.
            // A different value live at position 0 must not take one.
            if iv.start == 0 {
                for (preg, preg_x) in &incoming {
                    if *preg != iv.reg {
                        allow.retain(|r| r != preg_x);
                    }
                }
            }
            if let Some(h) = hints.get(iv.reg.0 as usize) {
                prefer_xmm(&mut allow, h);
            }
            (iv, allow)
        })
        .collect();
    a.xmm_home = linear::scan_xmm(n, work, cost);
    fill_xmm_saves(a, &intervals, calls);
}

fn prefer_xmm(allow: &mut Vec<Xmm>, hints: &[Xmm]) {
    let mut ordered = Vec::new();
    for &h in hints {
        if allow.contains(&h) && !ordered.contains(&h) {
            ordered.push(h);
        }
    }
    for &r in allow.iter() {
        if !ordered.contains(&r) {
            ordered.push(r);
        }
    }
    *allow = ordered;
}

fn xmm_hints(func: &Function) -> Vec<Vec<Xmm>> {
    let n = func.vreg_types.len();
    let mut out = vec![Vec::new(); n];
    let mut push = |reg: VReg, phys: Xmm| {
        if (reg.0 as usize) < out.len() {
            let list = &mut out[reg.0 as usize];
            if !list.contains(&phys) {
                list.push(phys);
            }
        }
    };
    for (preg, phys) in incoming_xmm_args(func) {
        push(preg, phys);
    }
    for (v, phys) in super::call::xmm_call_arg_regs(func) {
        push(v, phys);
    }
    out
}

/// Record, for each ABI call, the SSE homes live across it, and give
/// every used SSE home a frame slot (argument setup can overwrite one).
fn fill_xmm_saves(a: &mut Alloc, intervals: &[liveness::Interval], calls: &[u32]) {
    let mut saved: Vec<Xmm> = Vec::new();
    a.xmm_call_saves = calls
        .iter()
        .map(|&pos| {
            let mut regs = Vec::new();
            for iv in intervals {
                if iv.start < pos && iv.end > pos {
                    if let Some(r) = a.xmm_home(iv.reg) {
                        if !regs.contains(&r) {
                            regs.push(r);
                        }
                        if !saved.contains(&r) {
                            saved.push(r);
                        }
                    }
                }
            }
            regs
        })
        .collect();
    for home in &a.xmm_home {
        if let Some(r) = *home {
            if !saved.contains(&r) {
                saved.push(r);
            }
        }
    }
    saved.sort();
    a.xmm_saved = saved;
}

/// Record [`Alloc::exact_live`] for every value in a register whose
/// values' intervals overlap: those share it by exact liveness
/// ([`coalesce::coalesce`], [`coalesce::second_chance`]), so being inside
/// the interval does not prove the register still holds the value.
fn mark_exact(a: &mut Alloc, intervals: &[liveness::Interval], live: &[coalesce::PosSet]) {
    let mut by_reg: Vec<(Reg, Vec<(u32, u32)>)> = Vec::new();
    for iv in intervals {
        if let Some(r) = a.home(iv.reg) {
            match by_reg.iter_mut().find(|(x, _)| *x == r) {
                Some((_, list)) => list.push((iv.start, iv.end)),
                None => by_reg.push((r, vec![(iv.start, iv.end)])),
            }
        }
    }
    let mut shared: Vec<Reg> = Vec::new();
    for (r, list) in &mut by_reg {
        list.sort_unstable();
        let mut end: Option<u32> = None;
        for &(lo, hi) in list.iter() {
            if end.is_some_and(|e| lo <= e) {
                shared.push(*r);
                break;
            }
            end = Some(end.map_or(hi, |e| e.max(hi)));
        }
    }
    a.exact_live = if shared.is_empty() {
        Vec::new()
    } else {
        (0..a.home.len())
            .map(|v| match a.home[v] {
                Some(r) if shared.contains(&r) => live.get(v).cloned(),
                _ => None,
            })
            .collect()
    };
}

/// M28: whether `reg` is still needed after the call at `pos` (always,
/// without exact liveness). The position after a call is in its block.
fn live_after(live: Option<&[coalesce::PosSet]>, reg: VReg, pos: u32) -> bool {
    live.is_none_or(|l| l.get(reg.0 as usize).is_none_or(|s| s.contains(pos + 1)))
}

/// Record, for each ABI call, the leaf homes live across it.
fn fill_call_saves(
    a: &mut Alloc,
    intervals: &[liveness::Interval],
    calls: &[u32],
    live: Option<&[coalesce::PosSet]>,
) {
    let mut saved: Vec<Reg> = Vec::new();
    a.call_saves = calls
        .iter()
        .map(|&pos| {
            let mut regs = Vec::new();
            for iv in intervals {
                if iv.start < pos
                    && iv.end > pos
                    && !a.in_hole(iv.reg, pos)
                    && live_after(live, iv.reg, pos)
                {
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
    for r in a
        .home
        .iter()
        .flatten()
        .copied()
        .chain(a.regions.iter().map(|g| g.home))
    {
        if SETUP.contains(&r) && !saved.contains(&r) {
            saved.push(r);
        }
    }
    a.leaf_saved = CALLER
        .iter()
        .copied()
        .filter(|r| saved.contains(r))
        .collect();
}

/// M25: spill placement for caller-saved homes. A value whose home is a
/// caller-saved register is stored to the register's save slot before
/// every ABI call it crosses and reloaded after it. The value never
/// changes (SSA), and while it lives nothing else is put in its
/// register, so one store right after its definition keeps the slot
/// valid for all those calls. That store is placed when its block runs
/// less often, by the static estimate of [`cost::block_freqs`], than the
/// calls the value crosses.
///
/// Left alone: a register shared by exact liveness
/// ([`coalesce::second_chance`]), where another value may sit in it
/// between the definition and a call; a value with a hole; a value
/// used once, which instruction selection may fold into its use instead
/// of writing it to its home; a comparison, which may be emitted with
/// its branch; and a value with more than one interval.
fn place_call_saves(
    func: &Function,
    a: &mut Alloc,
    intervals: &[liveness::Interval],
    calls: &[u32],
    costs: &cost::Costs,
    live: Option<&[coalesce::PosSet]>,
) {
    a.call_stored = vec![Vec::new(); calls.len()];
    a.def_saves.clear();
    if calls.is_empty() {
        return;
    }
    let uses = super::direct::use_counts(func);
    let mut compare = vec![false; func.vreg_types.len()];
    for block in &func.blocks {
        for inst in &block.insts {
            if let (Some(d), Op::ICmp { .. } | Op::FCmp { .. }) = (inst.def, &inst.op) {
                compare[d.0 as usize] = true;
            }
        }
    }
    // Where each value is defined: its instruction's position, or the
    // top of its block for a phi and of the entry block for a parameter.
    // A phi's interval starts earlier, where a predecessor writes it.
    let (tops, _) = liveness::number_positions(func);
    let mut def_pos = vec![tops[0]; func.vreg_types.len()];
    for (b, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[b];
        for inst in &block.insts {
            let is_phi = matches!(inst.op, Op::Phi { .. });
            if !is_phi {
                pos += 1;
            }
            if let Some(d) = inst.def {
                def_pos[d.0 as usize] = if is_phi { tops[b] } else { pos };
            }
        }
    }
    let mut seen = vec![0u8; func.vreg_types.len()];
    for iv in intervals {
        if let Some(s) = seen.get_mut(iv.reg.0 as usize) {
            *s = s.saturating_add(1);
        }
    }
    for iv in intervals {
        let v = iv.reg.0 as usize;
        let Some(r) = a.home(iv.reg) else { continue };
        if !CALLER.contains(&r)
            || seen[v] != 1
            || uses.get(v).copied().unwrap_or(0) < 2
            || compare[v]
            || a.exact_live.get(v).is_some_and(|e| e.is_some())
            || a.holes.iter().any(|h| h.reg == iv.reg)
        {
            continue;
        }
        let at = def_pos[v];
        if at < iv.start || at >= iv.end {
            continue;
        }
        let crossed: Vec<usize> = calls
            .iter()
            .enumerate()
            .filter(|&(_, &p)| at < p && iv.end > p && live_after(live, iv.reg, p))
            .map(|(i, _)| i)
            .collect();
        if crossed.is_empty() || costs.def_freq[v] >= costs.calls_inside(at, iv.end) {
            continue;
        }
        for i in crossed {
            if a.call_saves[i].contains(&r) && !a.call_stored[i].contains(&r) {
                a.call_stored[i].push(r);
            }
        }
        a.def_saves.push((at, iv.reg));
    }
    a.def_saves.sort_unstable();
}

/// The integer and pointer arguments that arrive in registers, in psABI
/// order, each with the register it occupies at entry.
pub(super) fn incoming_args(func: &Function) -> Vec<(VReg, Reg)> {
    super::call::incoming_register_args(func)
}

pub(super) fn incoming_xmm_args(func: &Function) -> Vec<(VReg, Xmm)> {
    super::call::incoming_xmm_args(func)
}

#[cfg(test)]
mod tests;
