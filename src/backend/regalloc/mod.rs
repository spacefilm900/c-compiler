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
    /// M21: phis of `indirectbr` targets that hold the same value at the
    /// end of every predecessor they share, each with its group's first
    /// member. Such phis without a home share one incoming slot, so one
    /// copy before the jump serves every destination
    /// ([`super::frame`], [`super::edges`]).
    pub phi_group: Vec<Option<u32>>,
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
    // The phis of a block an `indirectbr` reaches are written before the
    // jump, whichever destination it takes. Up to M20 they stayed in
    // memory. At M21 they may have a home, chosen only by exact
    // liveness ([`coalesce::second_chance`]), where such a phi counts as
    // written at the end of every `indirectbr` predecessor
    // ([`coalesce::live_for_coalesce`]); past [`INDIRECT_PHI_MAX`]
    // phi-edge pairs they stay in memory.
    let indirect_phi = indirect_phis(func);
    let indirect_ok = indirect_phi_pairs(func) <= INDIRECT_PHI_MAX;
    let phi_group = if indirect_phi.iter().any(|&x| x) {
        indirect_groups(func, &indirect_phi)
    } else {
        Vec::new()
    };
    if !indirect_ok {
        for (v, &ind) in indirect_phi.iter().enumerate() {
            if ind {
                candidate[v] = false;
            }
        }
    }
    let (intervals, clobbers, calls, bounds) = phase::time("regalloc/liveness", || {
        (
            liveness::intervals(func, &candidate),
            liveness::leaf_clobbers(func, thread_locals),
            liveness::call_positions(func),
            liveness::boundary_positions(func),
        )
    });
    let incoming = incoming_args(func);
    let clobber_index = liveness::ClobberIndex::new(&clobbers);
    let call_index = liveness::PosIndex::new(calls.clone());
    let bound_index = liveness::PosIndex::new(bounds.clone());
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
                let crossing = call_index.strictly_inside(iv.start, iv.end);
                if crossing {
                    // Prefer callee-saved for values live across a call.
                    allow.extend(POOL.iter().copied());
                    // M21: a caller-saved home is saved and restored
                    // around every call the value crosses; when that costs
                    // as much as the slot would, only callee-saved homes
                    // are worth having.
                    if !costs.caller_saved_loses(iv.reg, iv.start, iv.end) {
                        allow.extend(leaf);
                    }
                } else {
                    allow.extend(leaf);
                    allow.extend(POOL.iter().copied());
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
    // Phis of `indirectbr` targets are left to the exact pass: their
    // intervals cover every `indirectbr` in the function, so linear
    // scan would give each its own register for the whole function.
    let scan_work: Vec<(liveness::Interval, Vec<Reg>)> = work
        .into_iter()
        .filter(|(iv, _)| {
            !indirect_phi
                .get(iv.reg.0 as usize)
                .copied()
                .unwrap_or(false)
        })
        .collect();
    let mut a = phase::time("regalloc/linear-scan", || {
        linear::scan_in(n, scan_work, &POOL, cost)
    });
    // Where each value must keep its register, shared by the three
    // passes that follow (each used to rebuild it).
    let live = phase::time("regalloc/live-sets", || {
        coalesce::live_for_coalesce(func, n)
    });
    phase::time("regalloc/coalesce", || {
        coalesce::coalesce(func, &mut a, &allow_of, &live)
    });
    let given = phase::time("regalloc/second-chance", || {
        coalesce::second_chance(func, &mut a, &allow_of, &live, cost, &phi_group)
    });
    if given > 0 && indirect_ok && indirect_phi.iter().any(|&x| x) {
        // The phis just placed can now be coalesced with the values the
        // `indirectbr` predecessors pass them.
        phase::time("regalloc/coalesce", || {
            coalesce::coalesce(func, &mut a, &allow_of, &live)
        });
    }
    phase::time("regalloc/indirect-check", || check_indirect(func, &mut a));
    a.phi_group = phi_group;
    phase::time("regalloc/split", || {
        split::split(&mut a, &intervals, &calls, &bounds, &allow_of)
    });
    phase::time("regalloc/exact-live", || {
        mark_exact(&mut a, &intervals, &live)
    });
    phase::time("regalloc/call-saves", || {
        fill_call_saves(&mut a, &intervals, &calls)
    });
    a.intervals = intervals;
    phase::time("regalloc/xmm", || allocate_xmm(func, &mut a, &calls, cost));
    phase::time("regalloc/slots", || slots::share(func, &mut a, &live));
    a.wrap = phase::time("regalloc/shrink-wrap", || {
        wrap::shrink_wrap(func, &a, &live)
    });
    a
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

/// Most phi-edge pairs (a phi of an `indirectbr` target, and one
/// `indirectbr` that reaches it) for which such phis may have a home.
pub const INDIRECT_PHI_MAX: usize = 200_000;

/// Phis of blocks an `indirectbr` reaches.
fn indirect_phis(func: &Function) -> Vec<bool> {
    let mut out = vec![false; func.vreg_types.len()];
    let mut seen = vec![false; func.blocks.len()];
    for block in &func.blocks {
        if let Term::IndirectBr { dests, .. } = &block.term {
            for to in dests {
                let t = to.0 as usize;
                if t >= seen.len() || seen[t] {
                    continue;
                }
                seen[t] = true;
                for inst in &func.blocks[t].insts {
                    if let (Op::Phi { .. }, Some(def)) = (&inst.op, inst.def) {
                        if let Some(x) = out.get_mut(def.0 as usize) {
                            *x = true;
                        }
                    }
                }
            }
        }
    }
    out
}

/// Groups of phis of `indirectbr` targets that take the same value on
/// every edge their blocks share (see [`Alloc::phi_group`]). The phis
/// are bucketed by the values they take from `indirectbr` blocks; within
/// a bucket a phi joins the group only if it agrees with every member on
/// each common predecessor.
pub fn indirect_groups(func: &Function, indirect_phi: &[bool]) -> Vec<Option<u32>> {
    use std::collections::HashMap;
    let n = func.vreg_types.len();
    let mut out: Vec<Option<u32>> = vec![None; n];
    let is_ind: Vec<bool> = func
        .blocks
        .iter()
        .map(|b| matches!(b.term, Term::IndirectBr { .. }))
        .collect();
    // key: the (indirectbr block, value) list; value: groups, each with
    // its members and the value it takes from each predecessor.
    type Group = (Vec<u32>, HashMap<u32, Val>);
    let mut buckets: HashMap<Vec<(u32, Val)>, Vec<Group>> = HashMap::new();
    for block in &func.blocks {
        for inst in &block.insts {
            let (Op::Phi { incoming, .. }, Some(d)) = (&inst.op, inst.def) else {
                continue;
            };
            if !indirect_phi.get(d.0 as usize).copied().unwrap_or(false) {
                continue;
            }
            let mut key: Vec<(u32, Val)> = incoming
                .iter()
                .filter(|(_, f)| is_ind.get(f.0 as usize).copied().unwrap_or(false))
                .map(|(v, f)| (f.0, v.clone()))
                .collect();
            key.sort_by(|a, b| a.0.cmp(&b.0));
            key.dedup_by(|a, b| a.0 == b.0);
            let groups = buckets.entry(key).or_default();
            let mut placed = false;
            for (members, by_pred) in groups.iter_mut() {
                let agrees = incoming.iter().all(|(v, f)| match by_pred.get(&f.0) {
                    Some(w) => w == v,
                    None => true,
                });
                if agrees {
                    members.push(d.0);
                    for (v, f) in incoming {
                        by_pred.entry(f.0).or_insert_with(|| v.clone());
                    }
                    placed = true;
                    break;
                }
            }
            if !placed {
                let by_pred: HashMap<u32, Val> =
                    incoming.iter().map(|(v, f)| (f.0, v.clone())).collect();
                groups.push((vec![d.0], by_pred));
            }
        }
    }
    for groups in buckets.into_values() {
        for (members, _) in groups {
            if members.len() > 1 {
                let rep = members[0];
                for m in members {
                    out[m as usize] = Some(rep);
                }
            }
        }
    }
    out
}

/// Number of (phi, `indirectbr`) pairs: the moves the `indirectbr`
/// blocks would make if every such phi had a home.
fn indirect_phi_pairs(func: &Function) -> usize {
    let mut total = 0usize;
    for block in &func.blocks {
        if let Term::IndirectBr { dests, .. } = &block.term {
            let mut ds: Vec<u32> = dests.iter().map(|d| d.0).collect();
            ds.sort_unstable();
            ds.dedup();
            for d in ds {
                let phis = func.blocks[d as usize]
                    .insts
                    .iter()
                    .filter(|i| matches!(i.op, Op::Phi { .. }))
                    .count();
                total = total.saturating_add(phis);
            }
        }
    }
    total
}

/// An `indirectbr` makes the register moves of every destination's
/// phis before it jumps, as one parallel move. Keep only phi homes for
/// which that is well defined: each register is set from one value, and
/// not a register the jump address lives in (unless it is set to that
/// same value). Exact liveness already keeps such phis apart; this is
/// the check that the moves can be made, and a phi that fails it keeps
/// its slot.
fn check_indirect(func: &Function, a: &mut Alloc) {
    for (bi, block) in func.blocks.iter().enumerate() {
        let Term::IndirectBr { dests, addr } = &block.term else {
            continue;
        };
        let here = BlockId(bi as u32);
        let addr_home = match addr {
            Val::Reg(v) => a.home(*v),
            _ => None,
        };
        let mut set: Vec<(Reg, Val)> = Vec::new();
        let mut ds: Vec<u32> = dests.iter().map(|d| d.0).collect();
        ds.sort_unstable();
        ds.dedup();
        for d in ds {
            for inst in &func.blocks[d as usize].insts {
                let (Op::Phi { incoming, .. }, Some(def)) = (&inst.op, inst.def) else {
                    continue;
                };
                let Some(r) = a.home(def) else { continue };
                let Some(val) = incoming.iter().find(|(_, b)| *b == here).map(|(v, _)| v) else {
                    continue;
                };
                let ok = match set.iter().find(|(x, _)| *x == r) {
                    Some((_, v)) => v == val,
                    None => true,
                } && (addr_home != Some(r) || val == addr);
                if ok {
                    if !set.iter().any(|(x, _)| *x == r) {
                        set.push((r, val.clone()));
                    }
                } else {
                    a.home[def.0 as usize] = None;
                }
            }
        }
    }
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

pub(super) fn incoming_xmm_args(func: &Function) -> Vec<(VReg, Xmm)> {
    super::call::incoming_xmm_args(func)
}

#[cfg(test)]
mod tests;
