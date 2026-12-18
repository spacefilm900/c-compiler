//! Block-local register tracker for `-O0` (M45b).
//!
//! Generalises M43's single-instruction `Carry` into a block-local table
//! mapping stack slots (SSA `VReg`s and fixed `alloca` user variables) to
//! caller-saved general-purpose registers (`%rax`, `%rcx`, `%rdx`, `%rsi`,
//! `%rdi`, `%r8`, `%r9`).
//!
//! **Write-through with lazy store-dropping invariant:**
//! - Every `VReg` definition with at least one use emits its slot store
//!   immediately at definition time (dead definitions with zero uses emit no
//!   store).
//! - Forgetting a register or clearing the tracker at any point is therefore
//!   always sound: it merely cancels any pending store-drop span, leaving the
//!   already-emitted store intact in `Gen::out`.
//! - A slot store is removed via `String::replace_range` only at the end of an
//!   instruction, once a single-block SSA `VReg`'s remaining use count has
//!   reached zero, every use was satisfied from the tracker, and `Gen::slot`
//!   was never called to read its stack slot.
//! - Fixed `alloca` variables are always write-through (their stores are never
//!   dropped) and are cached only for exact-width non-volatile, non-atomic,
//!   plain scalar accesses. Aliased `alloca`s are invalidated on any store
//!   through a non-slot memory operand; overlapping `%rbp`-relative stores
//!   invalidate any cached `alloca` in range.
//! - Every emitted instruction passes through [`O0Tracker::on_ins`] (central
//!   conservative clobber check), and every label or directive through
//!   [`O0Tracker::clear`]. Any unrecognised instruction clears the entire
//!   tracker.

use std::collections::{HashMap, HashSet};

use super::addr::{const_index_offset, Mem};
use super::bir::*;
use super::frame::Frame;
use super::isel::Reg;
use super::verify::{for_each_op_use, for_each_term_use};

/// Caller-saved GPRs tracked at `-O0`. `%r10` and `%r11` stay free for call
/// targets and 64-bit immediates.
pub(super) const TRACKED: [Reg; 7] = [
    Reg::Ax,
    Reg::Si,
    Reg::Di,
    Reg::R8,
    Reg::R9,
    Reg::Cx,
    Reg::Dx,
];

#[derive(Clone, Debug)]
struct VRegEntry {
    reg: Reg,
    bytes: u32,
    slot: i64,
    remaining_uses: u32,
    /// Byte range in `Gen::out` of the slot store, when it may still be
    /// dropped once `remaining_uses` reaches zero.
    store_span: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Debug)]
struct AllocaEntry {
    reg: Reg,
    bytes: u32,
    aliased: bool,
}

/// A folded single-use `PtrOff` / `PtrIndex` address awaiting its `Load` or
/// `Store` (M45b part 2). `regs` holds any live tracked GPRs referenced by
/// `mem` so they stay pinned until consumed.
#[derive(Clone, Debug)]
pub(super) struct PendingMem {
    pub(super) mem: Mem,
    pub(super) regs: Vec<Reg>,
}

#[derive(Default)]
pub(super) struct O0Tracker {
    /// Whether every use of `v` is in its defining block (and not in any
    /// `Op::Phi` incoming list).
    same_block: Vec<bool>,
    /// Fixed `alloca` vregs whose address is used outside plain `Load`/`Store`
    /// pointer positions.
    aliased_allocas: HashSet<VReg>,
    /// Live SSA values currently held in tracked registers.
    vregs: HashMap<VReg, VRegEntry>,
    /// Cached fixed `alloca` values, keyed by `%rbp` frame offset.
    allocas: HashMap<i64, AllocaEntry>,
    /// Folded single-use `PtrOff`/`PtrIndex` operands awaiting their use.
    pending_mem: HashMap<VReg, PendingMem>,
    /// Slot stores whose `remaining_uses` reached zero during the current
    /// instruction, awaiting commit in [`Self::end_inst`].
    pending_drops: Vec<(usize, usize, VReg)>,
    /// `VReg`s whose stack slot was ever requested via `Gen::slot` (for a
    /// read, not the initial store). Their store must never be dropped.
    ever_slot_read: HashSet<VReg>,
    /// Simple LRU tick per tracked register (indexed by [`reg_idx`]).
    tick: u64,
    reg_tick: [u64; 7],
}

fn reg_idx(reg: Reg) -> Option<usize> {
    match reg {
        Reg::Ax => Some(0),
        Reg::Si => Some(1),
        Reg::Di => Some(2),
        Reg::R8 => Some(3),
        Reg::R9 => Some(4),
        Reg::Cx => Some(5),
        Reg::Dx => Some(6),
        _ => None,
    }
}

impl O0Tracker {
    /// Compute per-function `-O0` facts: single-block SSA temporaries and
    /// aliased fixed `alloca`s.
    pub(super) fn new(func: &Function, frame: &Frame, o0_uses: &[u32]) -> Self {
        let n = func.vreg_types.len();
        let mut def_block = vec![u32::MAX; n];
        for (bi, block) in func.blocks.iter().enumerate() {
            for inst in &block.insts {
                if let Some(d) = inst.def {
                    def_block[d.0 as usize] = bi as u32;
                }
            }
        }
        let mut same_block = vec![true; n];
        for (i, &db) in def_block.iter().enumerate() {
            if db == u32::MAX || o0_uses.get(i).copied().unwrap_or(0) == 0 {
                same_block[i] = false;
            }
        }
        let mut aliased_allocas = HashSet::new();

        for (bi, block) in func.blocks.iter().enumerate() {
            let b = bi as u32;
            for inst in &block.insts {
                if let Op::Phi { incoming, .. } = &inst.op {
                    // Any value read by a phi edge keeps its slot store so
                    // duplicate-edge deduplication in `edges()` cannot skew
                    // use counts.
                    for (val, _) in incoming {
                        if let Val::Reg(u) = val {
                            same_block[u.0 as usize] = false;
                            if frame.fixed.contains_key(u) {
                                aliased_allocas.insert(*u);
                            }
                        }
                    }
                    continue;
                }
                for_each_op_use(&inst.op, &mut |val| {
                    if let Val::Reg(u) = val {
                        if def_block[u.0 as usize] != b {
                            same_block[u.0 as usize] = false;
                        }
                    }
                });
                match &inst.op {
                    Op::Load {
                        ptr: Val::Reg(_),
                        atomic: None,
                        volatile: false,
                        ..
                    } => {
                        // Direct pointer use of a fixed alloca does not alias it.
                    }
                    Op::Store {
                        val,
                        ptr: Val::Reg(_),
                        atomic: None,
                        volatile: false,
                        ..
                    } => {
                        if let Val::Reg(u) = val {
                            if frame.fixed.contains_key(u) {
                                aliased_allocas.insert(*u);
                            }
                        }
                    }
                    _ => {
                        for_each_op_use(&inst.op, &mut |val| {
                            if let Val::Reg(u) = val {
                                if frame.fixed.contains_key(u) {
                                    aliased_allocas.insert(*u);
                                }
                            }
                        });
                    }
                }
            }
            for_each_term_use(&block.term, &mut |val| {
                if let Val::Reg(u) = val {
                    if def_block[u.0 as usize] != b {
                        same_block[u.0 as usize] = false;
                    }
                    if frame.fixed.contains_key(u) {
                        aliased_allocas.insert(*u);
                    }
                }
            });
        }

        Self {
            same_block,
            aliased_allocas,
            ..Self::default()
        }
    }

    /// True if fixed `alloca` `v` may be reached through a pointer.
    pub(super) fn is_aliased(&self, v: VReg) -> bool {
        self.aliased_allocas.contains(&v)
    }

    /// True if every use of `v` is in its defining block (not in phis).
    pub(super) fn is_same_block(&self, v: VReg) -> bool {
        self.same_block.get(v.0 as usize).copied().unwrap_or(false)
    }

    /// True if `reg` is pinned by a live folded `PendingMem`.
    pub(super) fn is_pinned(&self, reg: Reg) -> bool {
        self.pending_mem.values().any(|p| p.regs.contains(&reg))
    }

    /// Record a folded address for single-use pointer `v`.
    pub(super) fn record_pending_mem(&mut self, v: VReg, mem: Mem, regs: Vec<Reg>) {
        self.pending_mem.insert(v, PendingMem { mem, regs });
    }

    /// Take a folded address for pointer `v`, if one was recorded.
    pub(super) fn take_pending_mem(&mut self, v: VReg) -> Option<PendingMem> {
        self.pending_mem.remove(&v)
    }

    /// Peek at whether `v` has a folded address.
    pub(super) fn has_pending_mem(&self, v: VReg) -> bool {
        self.pending_mem.contains_key(&v)
    }

    /// Clear all tracked registers (block boundary, label, call, inline asm,
    /// unknown instruction, etc.). Any already-emitted slot stores stay intact.
    pub(super) fn clear(&mut self) {
        self.vregs.clear();
        self.allocas.clear();
        self.pending_mem.retain(|_, p| p.regs.is_empty());
    }

    /// Forget whatever `reg` currently holds.
    pub(super) fn forget_reg(&mut self, reg: Reg) {
        debug_assert!(
            !self.is_pinned(reg),
            "M45b internal error: pinned address register {reg:?} was overwritten"
        );
        self.vregs.retain(|_, e| e.reg != reg);
        self.allocas.retain(|_, e| e.reg != reg);
    }

    /// Forget any cached entry whose frame bytes may overlap `[slot, slot+write_bytes)`.
    pub(super) fn forget_slot(&mut self, slot: i64, write_bytes: i64) {
        self.vregs.retain(|_, e| e.slot != slot);
        let w_end = slot + write_bytes.max(1);
        self.allocas.retain(|&s, e| {
            let e_end = s + i64::from(e.bytes.max(1));
            e_end <= slot || w_end <= s
        });
    }

    /// Forget all aliased `alloca` entries (after a store through a pointer).
    pub(super) fn forget_aliased_allocas(&mut self) {
        self.allocas.retain(|_, e| !e.aliased);
    }

    fn touch(&mut self, reg: Reg) {
        if let Some(i) = reg_idx(reg) {
            self.tick += 1;
            self.reg_tick[i] = self.tick;
        }
    }

    /// Record that `v` (width `bytes`) is now held in `reg` after its slot
    /// store at `span` (if any).
    pub(super) fn record_vreg_store(
        &mut self,
        v: VReg,
        reg: Reg,
        bytes: u32,
        slot: i64,
        span: Option<(usize, usize)>,
        total_uses: u32,
    ) {
        if bytes > 8 || total_uses == 0 || reg_idx(reg).is_none() {
            return;
        }
        let can_drop = span.is_some()
            && self.same_block.get(v.0 as usize).copied().unwrap_or(false)
            && !self.ever_slot_read.contains(&v);
        self.touch(reg);
        self.vregs.insert(
            v,
            VRegEntry {
                reg,
                bytes,
                slot,
                remaining_uses: total_uses,
                store_span: if can_drop { span } else { None },
            },
        );
    }

    /// Record that `v` was just loaded from its slot into `reg` (write-through
    /// already exists, so `store_span` is `None`).
    pub(super) fn record_vreg_reload(&mut self, v: VReg, reg: Reg, bytes: u32, slot: i64) {
        if bytes > 8 || reg_idx(reg).is_none() {
            return;
        }
        self.touch(reg);
        self.vregs.insert(
            v,
            VRegEntry {
                reg,
                bytes,
                slot,
                remaining_uses: u32::MAX,
                store_span: None,
            },
        );
    }

    /// Record that fixed `alloca` at `slot` (width `bytes`) is cached in `reg`.
    pub(super) fn record_alloca(&mut self, slot: i64, reg: Reg, bytes: u32, aliased: bool) {
        if bytes > 8 || reg_idx(reg).is_none() {
            return;
        }
        self.touch(reg);
        self.allocas.insert(
            slot,
            AllocaEntry {
                reg,
                bytes,
                aliased,
            },
        );
    }

    /// Peek at whether `v` is currently held in a tracked register at `bytes`.
    pub(super) fn lookup_vreg(&self, v: VReg, bytes: u32) -> Option<Reg> {
        let e = self.vregs.get(&v)?;
        (e.bytes == bytes).then_some(e.reg)
    }

    /// Consume one use of `v` from its tracked register (if present with
    /// matching width). Queues its slot store for removal if this was its last
    /// use and the store is droppable.
    pub(super) fn take_vreg(&mut self, v: VReg, bytes: u32) -> Option<Reg> {
        let (reg, drop_span) = {
            let e = self.vregs.get_mut(&v)?;
            if e.bytes != bytes {
                return None;
            }
            let reg = e.reg;
            if e.remaining_uses != u32::MAX && e.remaining_uses > 0 {
                e.remaining_uses -= 1;
            }
            let drop_span = if e.remaining_uses == 0 {
                e.store_span.take()
            } else {
                None
            };
            (reg, drop_span)
        };
        self.touch(reg);
        if let Some((start, end)) = drop_span {
            if !self.ever_slot_read.contains(&v) {
                self.pending_drops.push((start, end, v));
            }
        }
        Some(reg)
    }

    /// Peek at whether fixed `alloca` at `slot` is cached at exact width `bytes`.
    pub(super) fn lookup_alloca(&mut self, slot: i64, bytes: u32) -> Option<Reg> {
        let reg = self
            .allocas
            .get(&slot)
            .filter(|e| e.bytes == bytes)
            .map(|e| e.reg)?;
        self.touch(reg);
        Some(reg)
    }

    /// True if `v`'s tracked register `reg` can be overwritten in place by an
    /// instruction consuming `v` (no other live `VReg` shares `reg`, and `v`
    /// has at most one remaining use).
    pub(super) fn can_overwrite_in_place(&self, v: VReg, reg: Reg) -> bool {
        if self.is_pinned(reg) {
            return false;
        }
        let Some(ve) = self.vregs.get(&v) else {
            return false;
        };
        if ve.reg != reg || ve.remaining_uses > 1 {
            return false;
        }
        !self
            .vregs
            .iter()
            .any(|(&other, e)| other != v && e.reg == reg && e.remaining_uses > 0)
    }

    /// Choose a destination register from [`TRACKED`], avoiding `avoid` and
    /// any register pinned by a folded address that is still pending.
    /// Prefers a completely free register, then one holding only cached
    /// allocas or already-written values, then least-recently-used.
    /// Returns `None` when every candidate is blocked; callers go through
    /// [`Gen::o0_pick_dst`], which first materialises the pending addresses.
    pub(super) fn pick_dst(&self, avoid: &[Reg]) -> Option<Reg> {
        let blocked = |r: Reg| avoid.contains(&r) || self.is_pinned(r);
        let is_free = |r: Reg| {
            !self
                .vregs
                .values()
                .any(|e| e.reg == r && e.remaining_uses > 0)
                && !self.allocas.values().any(|e| e.reg == r)
        };
        if let Some(&r) = TRACKED.iter().find(|&&r| !blocked(r) && is_free(r)) {
            return Some(r);
        }
        let no_live_vreg = |r: Reg| {
            !self
                .vregs
                .values()
                .any(|e| e.reg == r && e.remaining_uses > 0 && e.store_span.is_some())
        };
        let mut best: Option<(u64, Reg)> = None;
        for &r in &TRACKED {
            if blocked(r) || !no_live_vreg(r) {
                continue;
            }
            let t = reg_idx(r).map(|i| self.reg_tick[i]).unwrap_or(0);
            if best.is_none_or(|(bt, _)| t < bt) {
                best = Some((t, r));
            }
        }
        if let Some((_, r)) = best {
            return Some(r);
        }
        TRACKED
            .iter()
            .copied()
            .filter(|r| !blocked(*r))
            .min_by_key(|&r| reg_idx(r).map(|i| self.reg_tick[i]).unwrap_or(0))
    }

    /// Commit any queued slot-store drops after an instruction finishes,
    /// skipping any `VReg` whose slot was read via `Gen::slot`.
    pub(super) fn end_inst(&mut self, out: &mut String, slot_reads: &mut Vec<VReg>) {
        for v in slot_reads.drain(..) {
            self.ever_slot_read.insert(v);
            if let Some(e) = self.vregs.get_mut(&v) {
                e.store_span = None;
            }
        }
        if self.pending_drops.is_empty() {
            return;
        }
        let mut drops: Vec<(usize, usize)> = self
            .pending_drops
            .drain(..)
            .filter(|(_, _, v)| !self.ever_slot_read.contains(v))
            .map(|(s, e, _)| (s, e))
            .collect();
        if drops.is_empty() {
            return;
        }
        drops.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        drops.dedup();
        for (start, end) in drops {
            if end <= out.len() && start < end {
                out.replace_range(start..end, "");
                let len = end - start;
                for e in self.vregs.values_mut() {
                    if let Some((s, t)) = e.store_span {
                        if s >= end {
                            e.store_span = Some((s - len, t - len));
                        } else if t > start {
                            e.store_span = None;
                        }
                    }
                }
            }
        }
    }

    /// Central conservative clobber check invoked on every emitted instruction
    /// at `-O0`. Clears any register written by `text`, invalidates slots or
    /// aliased allocas on memory writes, and clears everything on calls,
    /// string/atomic ops, stack-pointer updates, or unrecognised instructions.
    pub(super) fn on_ins(&mut self, text: &str) {
        if self.vregs.is_empty() && self.allocas.is_empty() {
            return;
        }
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        if t.starts_with('#') || t.starts_with('.') || t.ends_with(':') {
            self.clear();
            return;
        }
        let (mn, rest) = match t.find(char::is_whitespace) {
            Some(i) => (&t[..i], t[i..].trim()),
            None => (t, ""),
        };
        let ops = split_att_operands(rest);

        if matches!(
            mn,
            "call"
                | "callq"
                | "ret"
                | "retq"
                | "leave"
                | "leaveq"
                | "rep"
                | "repe"
                | "repz"
                | "repne"
                | "repnz"
                | "lock"
                | "syscall"
                | "ud2"
                | "mfence"
                | "lfence"
                | "sfence"
                | "cpuid"
                | "rdtsc"
                | "endbr64"
                | "cld"
                | "std"
        ) || mn.starts_with('j')
            || mn.starts_with("xchg")
            || mn.starts_with("cmpxchg")
            || mn.starts_with("xadd")
            || mn.starts_with("stos")
            || mn.starts_with("lods")
            || mn.starts_with("scas")
            || mn.starts_with("cmps")
            || mn.starts_with("int")
        {
            self.clear();
            return;
        }

        // 0-operand string moves (movsb/movsw/movsl/movsq) vs 2-operand
        // sign-extending moves (movsbq/movsbl/movswq/movswl/movslq).
        if mn.starts_with("movs") && ops.is_empty() {
            self.clear();
            return;
        }

        // Implicit GPR writers.
        if matches!(mn, "cqto" | "cltd" | "cwtd") {
            self.forget_reg(Reg::Ax);
            self.forget_reg(Reg::Dx);
            return;
        }
        if matches!(mn, "cltq" | "cwtl" | "cbtw") {
            self.forget_reg(Reg::Ax);
            return;
        }
        if mn.starts_with("div") || mn.starts_with("idiv") {
            self.forget_reg(Reg::Ax);
            self.forget_reg(Reg::Dx);
            return;
        }
        if (mn.starts_with("mul") || mn.starts_with("imul")) && ops.len() == 1 {
            self.forget_reg(Reg::Ax);
            self.forget_reg(Reg::Dx);
            return;
        }

        // Read-only instructions (only write flags or push onto stack).
        if mn.starts_with("cmp")
            || mn.starts_with("test")
            || mn.starts_with("ucomis")
            || mn.starts_with("comis")
            || matches!(mn, "bt" | "btw" | "btl" | "btq" | "nop")
            || mn.starts_with("push")
        {
            return;
        }

        // Allowlist of standard AT&T instructions whose only GPR/memory write
        // is their last operand. Anything else conservatively clears all.
        let writes_last = mn.starts_with("mov")
            || mn.starts_with("lea")
            || mn.starts_with("add")
            || mn.starts_with("sub")
            || mn.starts_with("adc")
            || mn.starts_with("sbb")
            || mn.starts_with("and")
            || mn.starts_with("or")
            || mn.starts_with("xor")
            || mn.starts_with("pxor")
            || mn.starts_with("pand")
            || mn.starts_with("por")
            || mn.starts_with("imul")
            || mn.starts_with("shl")
            || mn.starts_with("shr")
            || mn.starts_with("sar")
            || mn.starts_with("rol")
            || mn.starts_with("ror")
            || mn.starts_with("neg")
            || mn.starts_with("not")
            || mn.starts_with("inc")
            || mn.starts_with("dec")
            || mn.starts_with("set")
            || mn.starts_with("cmov")
            || mn.starts_with("pop")
            || mn.starts_with("bswap")
            || mn.starts_with("tzcnt")
            || mn.starts_with("lzcnt")
            || mn.starts_with("popcnt")
            || mn.starts_with("bsf")
            || mn.starts_with("bsr")
            || mn.starts_with("cvt")
            || mn.starts_with("min")
            || mn.starts_with("max")
            || mn.starts_with("sqrt")
            || mn.starts_with("shuf")
            || mn.starts_with("unpck")
            || mn.starts_with("fld")
            || mn.starts_with("fst")
            || mn.starts_with("fadd")
            || mn.starts_with("fsub")
            || mn.starts_with("fmul")
            || mn.starts_with("fdiv")
            || mn.starts_with("fchs")
            || mn.starts_with("fucom")
            || mn.starts_with("fnst")
            || mn.starts_with("fild")
            || mn.starts_with("fist")
            || mn == "fxch";

        if !writes_last {
            self.clear();
            return;
        }

        if mn.starts_with("fld")
            || mn.starts_with("fild")
            || mn.starts_with("fucom")
            || mn == "fchs"
            || mn == "fxch"
            || (ops.is_empty()
                && (mn.starts_with("fadd")
                    || mn.starts_with("fsub")
                    || mn.starts_with("fmul")
                    || mn.starts_with("fdiv")))
        {
            return;
        }

        let Some(&dst) = ops.last() else {
            self.clear();
            return;
        };
        let dst = dst.trim();
        if let Some(r) = parse_tracked_reg(dst) {
            self.forget_reg(r);
        } else if dst == "%rsp" || dst == "%esp" {
            self.clear();
        } else if let Some(slot) = parse_rbp_slot(dst) {
            self.forget_slot(slot, ins_write_bytes(mn));
        } else if dst.contains('(') {
            self.forget_aliased_allocas();
        }
    }
}

/// Split AT&T operands on top-level commas (ignoring commas inside `(...)`).
fn split_att_operands(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut depth = 0u32;
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, b) in s.bytes().enumerate() {
        if in_quotes {
            // Quoted symbol names may contain parentheses and commas.
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
            continue;
        }
        match b {
            b'"' => in_quotes = true,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

/// Parse an AT&T register name if it aliases one of [`TRACKED`].
fn parse_tracked_reg(op: &str) -> Option<Reg> {
    match op {
        "%rax" | "%eax" | "%ax" | "%al" | "%ah" => Some(Reg::Ax),
        "%rcx" | "%ecx" | "%cx" | "%cl" | "%ch" => Some(Reg::Cx),
        "%rdx" | "%edx" | "%dx" | "%dl" | "%dh" => Some(Reg::Dx),
        "%rsi" | "%esi" | "%si" | "%sil" => Some(Reg::Si),
        "%rdi" | "%edi" | "%di" | "%dil" => Some(Reg::Di),
        "%r8" | "%r8d" | "%r8w" | "%r8b" => Some(Reg::R8),
        "%r9" | "%r9d" | "%r9w" | "%r9b" => Some(Reg::R9),
        _ => None,
    }
}

/// Conservative byte width written by an AT&T memory-store mnemonic.
fn ins_write_bytes(mn: &str) -> i64 {
    if mn.ends_with("ss") || mn.ends_with('d') && mn.starts_with("movd") {
        return 4;
    }
    if mn.ends_with("sd") {
        return 8;
    }
    if mn.ends_with("aps") || mn.ends_with("ups") || mn.ends_with("apd") || mn.ends_with("upd") {
        return 16;
    }
    match mn.as_bytes().last() {
        Some(b'b') => 1,
        Some(b'w') => 2,
        Some(b'l') => 4,
        Some(b'q') => 8,
        Some(b't') => 10,
        _ => 16,
    }
}

/// Parse a plain `N(%rbp)` frame-slot operand into its byte offset `N`.
fn parse_rbp_slot(op: &str) -> Option<i64> {
    let disp = op.strip_suffix("(%rbp)")?;
    if disp.is_empty() {
        return Some(0);
    }
    disp.parse::<i64>().ok()
}

use super::isel::{condition, is_pair, move_width, odd_bits, suffix, symbol, width, Gen};

impl Gen<'_> {
    /// A direct `%rip`-relative memory operand for a local non-TLS symbol
    /// with a 32-bit displacement (with ±16-byte margin), or `None`.
    fn o0_rip_mem(&self, name: &str, offset: i64) -> Option<Mem> {
        if self.info.thread_locals.contains(name) || !self.info.local.contains(name) {
            return None;
        }
        let sym = symbol(name).ok()?;
        let mem = Mem::rip(sym, offset)?;
        mem.plus(16)?;
        mem.plus(-16)?;
        Some(mem)
    }

    /// True if `def` has exactly one use, in this block, and that use is a
    /// plain non-atomic, non-pair, non-odd scalar `Load` or `Store` pointer
    /// (or a single-use `PtrOff` chain leading to one) with no intervening
    /// clobbers when `needs_reg` is true.
    fn o0_can_fold_ptr(&self, def: VReg, needs_reg: bool) -> bool {
        if self.o0_uses.get(def.0 as usize) != Some(&1) || !self.o0.is_same_block(def) {
            return false;
        }
        let block = &self.func.blocks[self.block.0 as usize];
        let mut use_idx = None;
        for (i, inst) in block.insts.iter().enumerate().skip(self.inst_index + 1) {
            let mut hits = 0u32;
            for_each_op_use(&inst.op, &mut |v| {
                if *v == Val::Reg(def) {
                    hits += 1;
                }
            });
            if hits > 0 {
                if hits != 1 {
                    return false;
                }
                use_idx = Some(i);
                break;
            }
        }
        let Some(ui) = use_idx else {
            return false;
        };
        let target = &block.insts[ui];
        let uses_tls = |op: &Op| -> bool {
            let mut found = false;
            for_each_op_use(op, &mut |v| {
                if let Val::Sym(name, _) = v {
                    if self.info.thread_locals.contains(name) {
                        found = true;
                    }
                }
            });
            found
        };
        if needs_reg && uses_tls(&target.op) {
            return false;
        }
        let plain_scalar = |ty: &Ty| -> bool {
            !is_pair(ty) && odd_bits(ty).is_none() && move_width(ty).is_ok_and(|b| b <= 8)
        };
        let ok_target = match &target.op {
            Op::Load {
                ty,
                ptr: Val::Reg(p),
                atomic: None,
                ..
            } if *p == def && plain_scalar(ty) => true,
            Op::Store {
                ty,
                val,
                ptr: Val::Reg(p),
                atomic: None,
                ..
            } if *p == def && *val != Val::Reg(def) && plain_scalar(ty) => true,
            Op::PtrOff {
                base: Val::Reg(b), ..
            } if *b == def => target.def.is_some_and(|d| {
                self.o0_uses.get(d.0 as usize) == Some(&1) && self.o0.is_same_block(d)
            }),
            _ => false,
        };
        if !ok_target {
            return false;
        }
        if !needs_reg {
            return true;
        }
        if ui == self.inst_index + 1 {
            return true;
        }
        for inst in &block.insts[self.inst_index + 1..ui] {
            if uses_tls(&inst.op) {
                return false;
            }
            let safe = match &inst.op {
                Op::Load {
                    ty, atomic: None, ..
                }
                | Op::Store {
                    ty, atomic: None, ..
                } => plain_scalar(ty),
                Op::Cast { from, to, .. } => {
                    !from.is_float()
                        && !to.is_float()
                        && !matches!(from, Ty::Vector(..))
                        && !matches!(to, Ty::Vector(..))
                        && *from != Ty::Int(256)
                        && *to != Ty::Int(256)
                        && !is_pair(from)
                        && !is_pair(to)
                        && odd_bits(from).is_none()
                        && odd_bits(to).is_none()
                }
                Op::PtrOff { .. } => true,
                Op::PtrIndex {
                    index_ty, scale, ..
                } => matches!(index_ty, Ty::Int(64) | Ty::Ptr) && matches!(scale, 1 | 2 | 4 | 8),
                Op::Bin { op, ty, b, .. }
                    if !ty.is_float()
                        && !matches!(ty, Ty::Vector(..))
                        && *ty != Ty::Int(128)
                        && *ty != Ty::Int(256)
                        && odd_bits(ty).is_none() =>
                {
                    match op {
                        BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor => true,
                        BinOp::Mul => *ty != Ty::Int(1),
                        BinOp::Shl | BinOp::LShr | BinOp::AShr => {
                            // Same bounds as the o0_bin shift emitter; an
                            // out-of-range count falls back to the generic
                            // path, which loads into %eax/%ecx.
                            *ty != Ty::Int(1)
                                && self.o0_imm(ty, b).is_some_and(|imm| {
                                    move_width(ty)
                                        .is_ok_and(|bytes| (0..8 * bytes as i32).contains(&imm))
                                })
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if !safe {
                return false;
            }
        }
        true
    }

    /// Try to fold `def = base + offset (+ index * scale)` into a
    /// `PendingMem` at `-O0` (M45b part 2). Returns `true` if folded (no
    /// `lea` emitted).
    fn o0_try_fold_ptr(
        &mut self,
        def: VReg,
        base: &Val,
        offset: i64,
        index: Option<(&Val, &Ty, i64)>,
    ) -> bool {
        if self.info.regalloc {
            return false;
        }
        enum BaseKind {
            Fixed(i64),
            Rip(Mem),
            Tracked(VReg, Reg),
            NeedLoad(VReg),
            Chained(VReg),
        }
        let bkind = match base {
            Val::Reg(v) if self.o0.has_pending_mem(*v) => BaseKind::Chained(*v),
            Val::Reg(v) => {
                if let Some(&at) = self.frame.fixed.get(v) {
                    BaseKind::Fixed(at)
                } else if let Some(r) = self.o0.lookup_vreg(*v, 8) {
                    BaseKind::Tracked(*v, r)
                } else if self
                    .frame
                    .slot
                    .get(v.0 as usize)
                    .copied()
                    .flatten()
                    .is_some()
                {
                    BaseKind::NeedLoad(*v)
                } else {
                    return false;
                }
            }
            Val::Sym(name, sym_off) => {
                let Some(m) = self.o0_rip_mem(name, *sym_off) else {
                    return false;
                };
                BaseKind::Rip(m)
            }
            _ => return false,
        };

        // Pre-validate displacement, index compatibility, and target before
        // emitting any load.
        let base_disp = match &bkind {
            BaseKind::Fixed(at) => *at,
            BaseKind::Rip(m) => m.disp,
            BaseKind::Tracked(..) | BaseKind::NeedLoad(_) => 0,
            BaseKind::Chained(v) => self.o0.pending_mem[v].mem.disp,
        };
        let base_is_rip = match &bkind {
            BaseKind::Rip(_) => true,
            BaseKind::Chained(v) => self.o0.pending_mem[v].mem.rip.is_some(),
            _ => false,
        };
        let base_has_index = match &bkind {
            BaseKind::Chained(v) => self.o0.pending_mem[v].mem.index.is_some(),
            _ => false,
        };
        let base_needs_reg = match &bkind {
            BaseKind::Fixed(_) | BaseKind::Rip(_) => false,
            BaseKind::Tracked(..) | BaseKind::NeedLoad(_) => true,
            BaseKind::Chained(v) => !self.o0.pending_mem[v].regs.is_empty(),
        };

        enum IndexKind {
            None,
            Const(i64),
            Tracked(VReg, Reg, i32),
            NeedLoad(VReg, i32),
        }
        let ikind = if let Some((ix, ix_ty, scale)) = index {
            if let Some(off) = const_index_offset(ix, ix_ty, scale) {
                IndexKind::Const(off)
            } else if !base_is_rip
                && !base_has_index
                && matches!(ix_ty, Ty::Int(64) | Ty::Ptr)
                && matches!(scale, 1 | 2 | 4 | 8)
            {
                let Val::Reg(iv) = ix else {
                    return false;
                };
                let sc = scale as i32;
                if let Some(ir) = self.o0.lookup_vreg(*iv, 8) {
                    IndexKind::Tracked(*iv, ir, sc)
                } else if self
                    .frame
                    .slot
                    .get(iv.0 as usize)
                    .copied()
                    .flatten()
                    .is_some()
                {
                    IndexKind::NeedLoad(*iv, sc)
                } else {
                    return false;
                }
            } else {
                return false;
            }
        } else {
            IndexKind::None
        };

        let extra_disp = match ikind {
            IndexKind::Const(off) => off,
            _ => 0,
        };
        let Some(total_disp) = base_disp
            .checked_add(extra_disp)
            .and_then(|d| d.checked_add(offset))
        else {
            return false;
        };
        if i32::try_from(total_disp).is_err()
            || total_disp
                .checked_add(16)
                .and_then(|d| i32::try_from(d).ok())
                .is_none()
            || total_disp
                .checked_sub(16)
                .and_then(|d| i32::try_from(d).ok())
                .is_none()
        {
            return false;
        }
        let needs_reg =
            base_needs_reg || matches!(ikind, IndexKind::Tracked(..) | IndexKind::NeedLoad(..));
        if !self.o0_can_fold_ptr(def, needs_reg) {
            return false;
        }

        // Guaranteed to commit from here: materialize any unloaded base/index.
        let (mut mem, mut regs) = match bkind {
            BaseKind::Fixed(at) => (Mem::sib(at, "%rbp").expect("checked"), Vec::new()),
            BaseKind::Rip(m) => (m, Vec::new()),
            BaseKind::Tracked(v, r) => {
                let _ = self.o0.take_vreg(v, 8);
                (Mem::sib(0, r.name(8)).expect("checked"), vec![r])
            }
            BaseKind::NeedLoad(v) => {
                let avoid: Vec<Reg> = match ikind {
                    IndexKind::Tracked(_, ir, _) => vec![ir],
                    _ => Vec::new(),
                };
                let Ok(r) = self.o0_load_val(&Ty::Ptr, &Val::Reg(v), &avoid) else {
                    return false;
                };
                (Mem::sib(0, r.name(8)).expect("checked"), vec![r])
            }
            BaseKind::Chained(v) => {
                let p = self.o0.take_pending_mem(v).expect("checked");
                (p.mem, p.regs)
            }
        };

        match ikind {
            IndexKind::None => {}
            IndexKind::Const(off) => {
                mem = mem.plus(off).expect("checked");
            }
            IndexKind::Tracked(iv, ir, sc) => {
                let _ = self.o0.take_vreg(iv, 8);
                mem = mem.with_index(ir.name(8), sc).expect("checked");
                if !regs.contains(&ir) {
                    regs.push(ir);
                }
            }
            IndexKind::NeedLoad(iv, sc) => {
                let Ok(ir) = self.o0_load_val(&Ty::Int(64), &Val::Reg(iv), &regs) else {
                    return false;
                };
                mem = mem.with_index(ir.name(8), sc).expect("checked");
                if !regs.contains(&ir) {
                    regs.push(ir);
                }
            }
        }
        mem = mem.plus(offset).expect("checked");
        self.o0.record_pending_mem(def, mem, regs);
        true
    }

    /// Emit a register-to-register move at `-O0` (no-op when `from == to`).
    pub(super) fn o0_emit_reg_move(&mut self, from: Reg, to: Reg, bytes: u32) {
        if from == to {
            return;
        }
        if bytes == 8 {
            self.ins(&format!("movq {}, {}", from.name(8), to.name(8)));
        } else {
            self.ins(&format!("movl {}, {}", from.name(4), to.name(4)));
        }
    }

    /// Emit a narrow-aware load from AT&T memory operand `mem` into `dst`.
    pub(super) fn o0_emit_mem_load(&mut self, mem: &str, dst: Reg, bytes: u32) {
        match bytes {
            1 => self.ins(&format!("movzbl {mem}, {}", dst.name(4))),
            2 => self.ins(&format!("movzwl {mem}, {}", dst.name(4))),
            4 => self.ins(&format!("movl {mem}, {}", dst.name(4))),
            _ => self.ins(&format!("movq {mem}, {}", dst.name(8))),
        }
    }

    /// Choose a destination register at `-O0` (M45b), avoiding `avoid` and
    /// registers pinned by folded addresses that are still pending.
    ///
    /// When every tracked register is blocked, the pending addresses are
    /// materialised first (see [`o0_materialize_pending`]) so that a pinned
    /// register is never handed out and then overwritten.
    pub(super) fn o0_pick_dst(&mut self, avoid: &[Reg]) -> Reg {
        if let Some(r) = self.o0.pick_dst(avoid) {
            return r;
        }
        self.o0_materialize_pending();
        self.o0.pick_dst(avoid).unwrap_or_else(|| {
            // Without pinned registers, `avoid` alone cannot block all
            // seven tracked registers.
            debug_assert!(false, "M45b internal error: no destination register");
            TRACKED
                .iter()
                .copied()
                .find(|r| !avoid.contains(r))
                .unwrap_or(Reg::R10)
        })
    }

    /// Before an instruction that writes fixed registers (`o0` fallback
    /// paths load into `%rax` and `%rcx`), materialise pending folded
    /// addresses if any register in `regs` is pinned by one of them.
    pub(super) fn o0_release_fixed(&mut self, regs: &[Reg]) {
        if !self.info.regalloc && regs.iter().any(|&r| self.o0.is_pinned(r)) {
            self.o0_materialize_pending();
        }
    }

    /// Turn every pending folded address that pins registers into an
    /// ordinary pointer value: emit `leaq mem, %r10` (`r10` is never
    /// tracked or pinned) and store it to the pointer's slot. Later uses
    /// reload the pointer from its slot. Pending operands without registers
    /// (`rbp`-relative or RIP-relative) pin nothing and stay folded.
    fn o0_materialize_pending(&mut self) {
        let keys: Vec<VReg> = self
            .o0
            .pending_mem
            .iter()
            .filter(|(_, p)| !p.regs.is_empty())
            .map(|(&v, _)| v)
            .collect();
        for v in keys {
            let Some(p) = self.o0.take_pending_mem(v) else {
                continue;
            };
            self.ins(&format!("leaq {}, %r10", p.mem.operand()));
            if let Ok(slot) = self.def_slot(v) {
                self.ins(&format!("movq %r10, {slot}(%rbp)"));
            }
        }
    }

    /// Obtain a register holding `val` (width `move_width(ty)`) at `-O0`,
    /// avoiding `avoid`. Reuses a tracked register with zero instructions
    /// whenever possible.
    pub(super) fn o0_load_val(&mut self, ty: &Ty, val: &Val, avoid: &[Reg]) -> Result<Reg, String> {
        let bytes = move_width(ty)?;
        if let Val::Reg(v) = val {
            if let Some(pm) = self.o0.take_pending_mem(*v) {
                let dst = self.o0_pick_dst(avoid);
                self.ins(&format!("leaq {}, {}", pm.mem.operand(), dst.name(8)));
                return Ok(dst);
            }
            if let Some(r) = self.o0.take_vreg(*v, bytes) {
                if !avoid.contains(&r) {
                    return Ok(r);
                }
                let dst = self.o0_pick_dst(avoid);
                self.o0_emit_reg_move(r, dst, bytes);
                return Ok(dst);
            }
        }
        let dst = self.o0_pick_dst(avoid);
        self.load(ty, val, dst)?;
        Ok(dst)
    }

    /// At `-O0` (M45b): register-aware `Op::Load` for plain non-atomic scalar
    /// types up to 8 bytes. Hits cached fixed `alloca`s and tracked pointer
    /// registers without copying through `%rcx`.
    pub(super) fn o0_load(
        &mut self,
        def: Option<VReg>,
        ty: &Ty,
        ptr: &Val,
        volatile: bool,
    ) -> Result<bool, String> {
        if self.info.regalloc || is_pair(ty) || odd_bits(ty).is_some() {
            return Ok(false);
        }
        let bytes = move_width(ty)?;
        if bytes > 8 {
            return Ok(false);
        }
        if let Val::Reg(a) = ptr {
            if let Some(pm) = self.o0.take_pending_mem(*a) {
                let dst = self.o0_pick_dst(&[]);
                self.o0_emit_mem_load(&pm.mem.operand(), dst, bytes);
                if *ty == Ty::Int(1) {
                    self.ins(&format!("andb $1, {}", dst.name(1)));
                }
                if let Some(d) = def {
                    self.store_def(d, dst, bytes);
                }
                return Ok(true);
            }
            if let Some(&slot) = self.frame.fixed.get(a) {
                if !volatile && *ty != Ty::Int(1) {
                    if let Some(r) = self.o0.lookup_alloca(slot, bytes) {
                        if let Some(d) = def {
                            self.store_def(d, r, bytes);
                        }
                        return Ok(true);
                    }
                }
                let dst = self.o0_pick_dst(&[]);
                self.o0_emit_mem_load(&format!("{slot}(%rbp)"), dst, bytes);
                if *ty == Ty::Int(1) {
                    self.ins(&format!("andb $1, {}", dst.name(1)));
                }
                if !volatile && *ty != Ty::Int(1) {
                    self.o0
                        .record_alloca(slot, dst, bytes, self.o0.is_aliased(*a));
                }
                if let Some(d) = def {
                    self.store_def(d, dst, bytes);
                }
                return Ok(true);
            }
            if let Some(base) = self.o0.lookup_vreg(*a, 8) {
                let dst = if self.o0.can_overwrite_in_place(*a, base) {
                    base
                } else {
                    self.o0_pick_dst(&[base])
                };
                let _ = self.o0.take_vreg(*a, 8);
                self.o0_emit_mem_load(&format!("({})", base.name(8)), dst, bytes);
                if *ty == Ty::Int(1) {
                    self.ins(&format!("andb $1, {}", dst.name(1)));
                }
                if let Some(d) = def {
                    self.store_def(d, dst, bytes);
                }
                return Ok(true);
            }
        }
        if let Val::Sym(name, offset) = ptr {
            if let Some(mem) = self.o0_rip_mem(name, *offset) {
                let dst = self.o0_pick_dst(&[]);
                self.o0_emit_mem_load(&mem.operand(), dst, bytes);
                if *ty == Ty::Int(1) {
                    self.ins(&format!("andb $1, {}", dst.name(1)));
                }
                if let Some(d) = def {
                    self.store_def(d, dst, bytes);
                }
                return Ok(true);
            }
        }
        let base = self.o0_pick_dst(&[]);
        self.load(&Ty::Ptr, ptr, base)?;
        let dst = self.o0_pick_dst(&[base]);
        self.o0_emit_mem_load(&format!("({})", base.name(8)), dst, bytes);
        if *ty == Ty::Int(1) {
            self.ins(&format!("andb $1, {}", dst.name(1)));
        }
        if let Some(d) = def {
            self.store_def(d, dst, bytes);
        }
        Ok(true)
    }

    /// At `-O0` (M45b): register-aware `Op::Store` for plain non-atomic scalar
    /// types up to 8 bytes. Writes directly from tracked value registers and
    /// through tracked pointer registers without copying through `%rcx`.
    pub(super) fn o0_store(
        &mut self,
        ty: &Ty,
        val: &Val,
        ptr: &Val,
        volatile: bool,
    ) -> Result<bool, String> {
        if self.info.regalloc || is_pair(ty) || odd_bits(ty).is_some() {
            return Ok(false);
        }
        let bytes = move_width(ty)?;
        if bytes > 8 {
            return Ok(false);
        }
        let s = suffix(bytes);
        if let Some(imm) = self.o0_imm(ty, val) {
            if let Val::Reg(a) = ptr {
                if let Some(pm) = self.o0.take_pending_mem(*a) {
                    self.ins(&format!("mov{s} ${imm}, {}", pm.mem.operand()));
                    return Ok(true);
                }
                if let Some(&slot) = self.frame.fixed.get(a) {
                    self.ins(&format!("mov{s} ${imm}, {slot}(%rbp)"));
                    return Ok(true);
                }
                if let Some(base) = self.o0.take_vreg(*a, 8) {
                    self.ins(&format!("mov{s} ${imm}, ({})", base.name(8)));
                    return Ok(true);
                }
            }
            if let Val::Sym(name, offset) = ptr {
                if let Some(mem) = self.o0_rip_mem(name, *offset) {
                    self.ins(&format!("mov{s} ${imm}, {}", mem.operand()));
                    return Ok(true);
                }
            }
            let base = self.o0_pick_dst(&[]);
            self.load(&Ty::Ptr, ptr, base)?;
            self.ins(&format!("mov{s} ${imm}, ({})", base.name(8)));
            return Ok(true);
        }

        if let Val::Reg(a) = ptr {
            if self.o0.has_pending_mem(*a) {
                let vr = self.o0_load_val(ty, val, &[])?;
                // Loading the value may have needed a destination while all
                // tracked registers were pinned, which materialises every
                // pending address (including this one) into its slot.
                if let Some(pm) = self.o0.take_pending_mem(*a) {
                    self.ins(&format!("mov{s} {}, {}", vr.name(bytes), pm.mem.operand()));
                    return Ok(true);
                }
                let base = self.o0_pick_dst(&[vr]);
                self.load(&Ty::Ptr, ptr, base)?;
                self.ins(&format!("mov{s} {}, ({})", vr.name(bytes), base.name(8)));
                return Ok(true);
            }
            if let Some(&slot) = self.frame.fixed.get(a) {
                let vr = self.o0_load_val(ty, val, &[])?;
                self.ins(&format!("mov{s} {}, {slot}(%rbp)", vr.name(bytes)));
                if !volatile && *ty != Ty::Int(1) {
                    self.o0
                        .record_alloca(slot, vr, bytes, self.o0.is_aliased(*a));
                }
                return Ok(true);
            }
        }

        if let Val::Sym(name, offset) = ptr {
            if let Some(mem) = self.o0_rip_mem(name, *offset) {
                let vr = self.o0_load_val(ty, val, &[])?;
                self.ins(&format!("mov{s} {}, {}", vr.name(bytes), mem.operand()));
                return Ok(true);
            }
        }
        let ptr_peek = match ptr {
            Val::Reg(v) => self.o0.lookup_vreg(*v, 8),
            _ => None,
        };
        let val_r = if let Val::Reg(vv) = val {
            if let Some(r) = self.o0.take_vreg(*vv, bytes) {
                r
            } else {
                let avoid: &[Reg] = match &ptr_peek {
                    Some(r) => std::slice::from_ref(r),
                    None => &[],
                };
                let dst = self.o0_pick_dst(avoid);
                self.load(ty, val, dst)?;
                dst
            }
        } else {
            let avoid: &[Reg] = match &ptr_peek {
                Some(r) => std::slice::from_ref(r),
                None => &[],
            };
            let dst = self.o0_pick_dst(avoid);
            self.load(ty, val, dst)?;
            dst
        };

        let base = if let Val::Reg(vp) = ptr {
            if let Some(r) = self.o0.take_vreg(*vp, 8) {
                r
            } else {
                let dst = self.o0_pick_dst(&[val_r]);
                self.load(&Ty::Ptr, ptr, dst)?;
                dst
            }
        } else {
            let dst = self.o0_pick_dst(&[val_r]);
            self.load(&Ty::Ptr, ptr, dst)?;
            dst
        };
        self.ins(&format!("mov{s} {}, ({})", val_r.name(bytes), base.name(8)));
        Ok(true)
    }

    /// At `-O0` (M45b): register-aware integer binary ops (immediate forms and
    /// 2-address `Add`/`Sub`/`And`/`Or`/`Xor`/`Mul`).
    pub(super) fn o0_bin(
        &mut self,
        def: Option<VReg>,
        op: BinOp,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<bool, String> {
        if self.info.regalloc || odd_bits(ty).is_some() {
            return Ok(false);
        }
        let (bytes, is_bool) = width(ty)?;
        let s = suffix(bytes);

        // Helper: load `val` into a register we are allowed to overwrite in place.
        let load_writable = |this: &mut Gen<'_>, val: &Val, avoid: &[Reg]| -> Result<Reg, String> {
            if let Val::Reg(v) = val {
                if let Some(r) = this.o0.lookup_vreg(*v, bytes) {
                    if !avoid.contains(&r) && this.o0.can_overwrite_in_place(*v, r) {
                        let _ = this.o0.take_vreg(*v, bytes);
                        return Ok(r);
                    }
                    let _ = this.o0.take_vreg(*v, bytes);
                    let dst = this.o0_pick_dst(avoid);
                    this.o0_emit_reg_move(r, dst, bytes);
                    return Ok(dst);
                }
            }
            let dst = this.o0_pick_dst(avoid);
            this.load(ty, val, dst)?;
            Ok(dst)
        };

        // Immediate forms (M45, now register-aware).
        match op {
            BinOp::Add | BinOp::And | BinOp::Or | BinOp::Xor => {
                if let Some((other, imm)) = self
                    .o0_imm(ty, b)
                    .map(|i| (a, i))
                    .or_else(|| self.o0_imm(ty, a).map(|i| (b, i)))
                {
                    let name = match op {
                        BinOp::Add => "add",
                        BinOp::And => "and",
                        BinOp::Or => "or",
                        BinOp::Xor => "xor",
                        _ => unreachable!(),
                    };
                    let dst = load_writable(self, other, &[])?;
                    self.ins(&format!("{name}{s} ${imm}, {}", dst.name(bytes)));
                    if is_bool {
                        self.ins(&format!("andb $1, {}", dst.name(1)));
                    }
                    if let Some(d) = def {
                        self.store_def(d, dst, bytes);
                    }
                    return Ok(true);
                }
            }
            BinOp::Sub => {
                if let Some(imm) = self.o0_imm(ty, b) {
                    let dst = load_writable(self, a, &[])?;
                    self.ins(&format!("sub{s} ${imm}, {}", dst.name(bytes)));
                    if is_bool {
                        self.ins(&format!("andb $1, {}", dst.name(1)));
                    }
                    if let Some(d) = def {
                        self.store_def(d, dst, bytes);
                    }
                    return Ok(true);
                }
            }
            BinOp::Mul if !is_bool => {
                if let Some((other, imm)) = self
                    .o0_imm(ty, b)
                    .map(|i| (a, i))
                    .or_else(|| self.o0_imm(ty, a).map(|i| (b, i)))
                {
                    let src = self.o0_load_val(ty, other, &[])?;
                    let dst = if matches!(other, Val::Reg(v) if self.o0.lookup_vreg(*v, bytes).is_none())
                    {
                        src
                    } else {
                        self.o0_pick_dst(&[])
                    };
                    let mb = bytes.max(2);
                    let ms = suffix(mb);
                    self.ins(&format!(
                        "imul{ms} ${imm}, {}, {}",
                        src.name(mb),
                        dst.name(mb)
                    ));
                    if let Some(d) = def {
                        self.store_def(d, dst, bytes);
                    }
                    return Ok(true);
                }
            }
            BinOp::Shl | BinOp::LShr | BinOp::AShr if !is_bool => {
                if let Some(imm) = self.o0_imm(ty, b) {
                    if (0..(8 * bytes as i32)).contains(&imm) {
                        let dst = load_writable(self, a, &[])?;
                        if imm > 0 {
                            let name = match op {
                                BinOp::Shl => "shl",
                                BinOp::LShr => "shr",
                                _ => "sar",
                            };
                            self.ins(&format!("{name}{s} ${imm}, {}", dst.name(bytes)));
                        }
                        if let Some(d) = def {
                            self.store_def(d, dst, bytes);
                        }
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            _ => return Ok(false),
        }

        // Two-register forms for Add/Sub/And/Or/Xor/Mul.
        let commutative = matches!(
            op,
            BinOp::Add | BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Mul
        );
        if op == BinOp::Mul && is_bool {
            return Ok(false);
        }
        let same_vreg = matches!((a, b), (Val::Reg(va), Val::Reg(vb)) if va == vb);
        if same_vreg {
            let Val::Reg(v) = a else { unreachable!() };
            let src = if let Some(r) = self.o0.lookup_vreg(*v, bytes) {
                let _ = self.o0.take_vreg(*v, bytes);
                let _ = self.o0.take_vreg(*v, bytes);
                r
            } else {
                let r = self.o0_pick_dst(&[]);
                self.load(ty, a, r)?;
                r
            };
            let dst = if !self.o0.is_pinned(src)
                && self.o0.lookup_vreg(*v, bytes).is_some_and(|r| {
                    r == src
                        && !self
                            .o0
                            .vregs
                            .iter()
                            .any(|(_, e)| e.reg == src && e.remaining_uses > 0)
                }) {
                src
            } else {
                let d = self.o0_pick_dst(&[src]);
                self.o0_emit_reg_move(src, d, bytes);
                d
            };
            match op {
                BinOp::Mul => {
                    let mb = bytes.max(2);
                    let ms = suffix(mb);
                    self.ins(&format!("imul{ms} {}, {}", dst.name(mb), dst.name(mb)));
                }
                _ => {
                    let name = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        BinOp::And => "and",
                        BinOp::Or => "or",
                        BinOp::Xor => "xor",
                        _ => unreachable!(),
                    };
                    self.ins(&format!(
                        "{name}{s} {}, {}",
                        dst.name(bytes),
                        dst.name(bytes)
                    ));
                }
            }
            if is_bool {
                self.ins(&format!("andb $1, {}", dst.name(1)));
            }
            if let Some(d) = def {
                self.store_def(d, dst, bytes);
            }
            return Ok(true);
        }

        let ra = match a {
            Val::Reg(v) => self.o0.lookup_vreg(*v, bytes),
            _ => None,
        };
        let rb = match b {
            Val::Reg(v) => self.o0.lookup_vreg(*v, bytes),
            _ => None,
        };
        let a_inplace =
            matches!(a, Val::Reg(v) if ra.is_some_and(|r| self.o0.can_overwrite_in_place(*v, r)));
        let b_inplace =
            matches!(b, Val::Reg(v) if rb.is_some_and(|r| self.o0.can_overwrite_in_place(*v, r)));

        let (lhs, rhs, rhs_peek) = if commutative && !a_inplace && b_inplace {
            (b, a, ra)
        } else {
            (a, b, rb)
        };
        let avoid_lhs: &[Reg] = match &rhs_peek {
            Some(r) => std::slice::from_ref(r),
            None => &[],
        };
        let dst = load_writable(self, lhs, avoid_lhs)?;
        let src = self.o0_load_val(ty, rhs, &[dst])?;
        match op {
            BinOp::Mul => {
                let mb = bytes.max(2);
                let ms = suffix(mb);
                self.ins(&format!("imul{ms} {}, {}", src.name(mb), dst.name(mb)));
            }
            _ => {
                let name = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::And => "and",
                    BinOp::Or => "or",
                    BinOp::Xor => "xor",
                    _ => unreachable!(),
                };
                self.ins(&format!(
                    "{name}{s} {}, {}",
                    src.name(bytes),
                    dst.name(bytes)
                ));
            }
        }
        if is_bool {
            self.ins(&format!("andb $1, {}", dst.name(1)));
        }
        if let Some(d) = def {
            self.store_def(d, dst, bytes);
        }
        Ok(true)
    }

    /// At `-O0` (M45b): register-aware `icmp` comparison leaving CPU flags set.
    pub(super) fn o0_icmp_cmp(
        &mut self,
        pred: &str,
        ty: &Ty,
        a: &Val,
        b: &Val,
    ) -> Result<Option<&'static str>, String> {
        if self.info.regalloc || odd_bits(ty).is_some() {
            return Ok(None);
        }
        let (bytes, is_bool) = width(ty)?;
        let cc = condition(pred)?;
        let signed = matches!(cc, "l" | "le" | "g" | "ge");
        if is_bool && signed {
            return Ok(None);
        }
        let s = suffix(bytes);
        if let Some(imm) = self.o0_imm(ty, b) {
            let ra = self.o0_load_val(ty, a, &[])?;
            let r = ra.name(bytes);
            if imm == 0 {
                self.ins(&format!("test{s} {r}, {r}"));
            } else {
                self.ins(&format!("cmp{s} ${imm}, {r}"));
            }
            return Ok(Some(cc));
        }
        if let Some(imm) = self.o0_imm(ty, a) {
            let rb = self.o0_load_val(ty, b, &[])?;
            let r = rb.name(bytes);
            if imm == 0 {
                self.ins(&format!("test{s} {r}, {r}"));
            } else {
                self.ins(&format!("cmp{s} ${imm}, {r}"));
            }
            return Ok(Some(super::direct::swap_cc(cc)));
        }
        let rb_peek = match b {
            Val::Reg(v) => self.o0.lookup_vreg(*v, bytes),
            _ => None,
        };
        let same_vreg = matches!((a, b), (Val::Reg(va), Val::Reg(vb)) if va == vb);
        if same_vreg {
            let ra = self.o0_load_val(ty, a, &[])?;
            if let Val::Reg(vb) = b {
                let _ = self.o0.take_vreg(*vb, bytes);
            }
            let r = ra.name(bytes);
            self.ins(&format!("cmp{s} {r}, {r}"));
            return Ok(Some(cc));
        }
        let avoid_a: &[Reg] = match &rb_peek {
            Some(r) => std::slice::from_ref(r),
            None => &[],
        };
        let ra = self.o0_load_val(ty, a, avoid_a)?;
        let rb = self.o0_load_val(ty, b, &[ra])?;
        self.ins(&format!("cmp{s} {}, {}", rb.name(bytes), ra.name(bytes)));
        Ok(Some(cc))
    }

    /// At `-O0` (M45b): register-aware integer/pointer cast for plain widths.
    pub(super) fn o0_cast(
        &mut self,
        def: Option<VReg>,
        op: CastOp,
        from: &Ty,
        a: &Val,
        to: &Ty,
    ) -> Result<bool, String> {
        if self.info.regalloc || odd_bits(from).is_some() || odd_bits(to).is_some() {
            return Ok(false);
        }
        let (fb, from_bool) = width(from)?;
        let (tb, to_bool) = width(to)?;
        let can_reuse = match a {
            Val::Reg(v) => match self.o0.lookup_vreg(*v, fb) {
                Some(r) => self.o0.can_overwrite_in_place(*v, r),
                None => self.o0_uses.get(v.0 as usize).copied().unwrap_or(0) <= 1,
            },
            _ => true,
        };
        let src = self.o0_load_val(from, a, &[])?;
        let dst = if can_reuse {
            src
        } else {
            self.o0_pick_dst(&[src])
        };
        match op {
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast if tb <= fb => {
                if to_bool {
                    self.o0_emit_reg_move(src, dst, fb);
                    self.ins(&format!("andb $1, {}", dst.name(1)));
                } else {
                    // For a pure trunc/bitcast, src already holds the low tb
                    // bytes; no move needed if we reuse src as the result reg.
                    if let Some(d) = def {
                        self.store_def(d, src, tb);
                    }
                    return Ok(true);
                }
            }
            CastOp::ZExt | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast => {
                if from_bool {
                    self.o0_emit_reg_move(src, dst, 4);
                    self.ins(&format!("andl $1, {}", dst.name(4)));
                } else {
                    match fb {
                        1 => self.ins(&format!("movzbl {}, {}", src.name(1), dst.name(4))),
                        2 => self.ins(&format!("movzwl {}, {}", src.name(2), dst.name(4))),
                        4 => self.ins(&format!("movl {}, {}", src.name(4), dst.name(4))),
                        _ => self.o0_emit_reg_move(src, dst, 8),
                    }
                }
            }
            CastOp::SExt => {
                if from_bool {
                    self.o0_emit_reg_move(src, dst, 4);
                    self.ins(&format!("andl $1, {}", dst.name(4)));
                    self.ins(&format!("negl {}", dst.name(4)));
                    if tb == 8 {
                        self.ins(&format!("movslq {}, {}", dst.name(4), dst.name(8)));
                    }
                } else if tb == 8 {
                    match fb {
                        1 => self.ins(&format!("movsbq {}, {}", src.name(1), dst.name(8))),
                        2 => self.ins(&format!("movswq {}, {}", src.name(2), dst.name(8))),
                        4 => self.ins(&format!("movslq {}, {}", src.name(4), dst.name(8))),
                        _ => self.o0_emit_reg_move(src, dst, 8),
                    }
                } else {
                    match fb {
                        1 => self.ins(&format!("movsbl {}, {}", src.name(1), dst.name(4))),
                        2 => self.ins(&format!("movswl {}, {}", src.name(2), dst.name(4))),
                        _ => self.o0_emit_reg_move(src, dst, tb),
                    }
                }
            }
            CastOp::Trunc => return Err("a truncation to a wider type".into()),
            _ => return Err("a floating-point conversion on integers".into()),
        }
        if let Some(d) = def {
            self.store_def(d, dst, tb);
        }
        Ok(true)
    }

    /// At `-O0` (M45b): register-aware `Op::PtrOff`.
    pub(super) fn o0_ptr_off(
        &mut self,
        def: Option<VReg>,
        base: &Val,
        offset: i64,
    ) -> Result<bool, String> {
        if self.info.regalloc {
            return Ok(false);
        }
        if let Some(d) = def {
            if self.o0_try_fold_ptr(d, base, offset, None) {
                return Ok(true);
            }
        }
        let can_reuse = match base {
            Val::Reg(v) => match self.o0.lookup_vreg(*v, 8) {
                Some(r) => self.o0.can_overwrite_in_place(*v, r),
                None => self.o0_uses.get(v.0 as usize).copied().unwrap_or(0) <= 1,
            },
            _ => true,
        };
        let rb = self.o0_load_val(&Ty::Ptr, base, &[])?;
        let dst = if offset == 0 {
            rb
        } else if i32::try_from(offset).is_ok() {
            let d = if can_reuse {
                rb
            } else {
                self.o0_pick_dst(&[rb])
            };
            self.ins(&format!("leaq {offset}({}), {}", rb.name(8), d.name(8)));
            d
        } else {
            let d = if can_reuse {
                rb
            } else {
                self.o0_pick_dst(&[rb])
            };
            self.o0_emit_reg_move(rb, d, 8);
            self.add_offset(d, offset);
            d
        };
        if let Some(d) = def {
            self.store_def(d, dst, 8);
        }
        Ok(true)
    }

    /// At `-O0` (M45b): register-aware `Op::PtrIndex` for 64-bit / pointer
    /// indices with SIB scale 1, 2, 4, or 8.
    pub(super) fn o0_ptr_index(
        &mut self,
        def: Option<VReg>,
        base: &Val,
        index_ty: &Ty,
        index: &Val,
        scale: i64,
    ) -> Result<bool, String> {
        if self.info.regalloc {
            return Ok(false);
        }
        if let Some(d) = def {
            if self.o0_try_fold_ptr(d, base, 0, Some((index, index_ty, scale))) {
                return Ok(true);
            }
        }
        if !matches!(index_ty, Ty::Int(64) | Ty::Ptr) || !matches!(scale, 1 | 2 | 4 | 8) {
            return Ok(false);
        }
        let same_vreg = matches!((base, index), (Val::Reg(a), Val::Reg(b)) if a == b);
        let (rb, ri) = if same_vreg {
            let r = self.o0_load_val(&Ty::Ptr, base, &[])?;
            if let Val::Reg(vb) = index {
                let _ = self.o0.take_vreg(*vb, 8);
            }
            (r, r)
        } else {
            let ri_peek = match index {
                Val::Reg(v) => self.o0.lookup_vreg(*v, 8),
                _ => None,
            };
            let avoid_b: &[Reg] = match &ri_peek {
                Some(r) => std::slice::from_ref(r),
                None => &[],
            };
            let rb = self.o0_load_val(&Ty::Ptr, base, avoid_b)?;
            let ri = self.o0_load_val(index_ty, index, &[rb])?;
            (rb, ri)
        };
        let dst = self.o0_pick_dst(&[rb, ri]);
        self.ins(&format!(
            "leaq ({},{},{scale}), {}",
            rb.name(8),
            ri.name(8),
            dst.name(8)
        ));
        if let Some(d) = def {
            self.store_def(d, dst, 8);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker_with_vreg(v: VReg, reg: Reg, bytes: u32, slot: i64, uses: u32) -> O0Tracker {
        let mut t = O0Tracker {
            same_block: vec![true; (v.0 as usize) + 1],
            ..Default::default()
        };
        t.record_vreg_store(v, reg, bytes, slot, Some((0, 10)), uses);
        t
    }

    #[test]
    fn on_ins_clears_written_reg_only() {
        let mut t = tracker_with_vreg(VReg(0), Reg::Si, 4, -8, 1);
        t.record_vreg_store(VReg(1), Reg::Di, 4, -16, None, 1);
        t.on_ins("addl %ecx, %esi");
        assert_eq!(t.lookup_vreg(VReg(0), 4), None);
        assert_eq!(t.lookup_vreg(VReg(1), 4), Some(Reg::Di));
    }

    #[test]
    fn on_ins_handles_implicit_and_full_clear_hazards() {
        for hazard in [
            "call foo",
            "callq *%r10",
            "rep movsb",
            "rep stosb",
            "lock cmpxchgl %ecx, (%rdx)",
            "xchgl %eax, (%rcx)",
            "movsb",
            "subq %rax, %rsp",
            "unknown_mnemonic %eax, %ebx",
        ] {
            let mut t = tracker_with_vreg(VReg(0), Reg::Si, 8, -8, 1);
            t.on_ins(hazard);
            assert_eq!(
                t.lookup_vreg(VReg(0), 8),
                None,
                "hazard '{hazard}' must clear tracker"
            );
        }

        // idiv/cqto clobber %rax and %rdx, preserve %rsi
        let mut t = tracker_with_vreg(VReg(0), Reg::Ax, 4, -8, 1);
        t.record_vreg_store(VReg(1), Reg::Dx, 4, -16, None, 1);
        t.record_vreg_store(VReg(2), Reg::Si, 4, -24, None, 1);
        t.on_ins("cltd");
        assert_eq!(t.lookup_vreg(VReg(0), 4), None);
        assert_eq!(t.lookup_vreg(VReg(1), 4), None);
        assert_eq!(t.lookup_vreg(VReg(2), 4), Some(Reg::Si));
    }

    #[test]
    fn on_ins_pointer_store_drops_aliased_keeps_non_aliased() {
        let mut t = O0Tracker::default();
        t.record_alloca(-8, Reg::Si, 4, false);
        t.record_alloca(-16, Reg::Di, 4, true);
        t.on_ins("movl %eax, (%rcx)");
        assert_eq!(t.lookup_alloca(-8, 4), Some(Reg::Si));
        assert_eq!(t.lookup_alloca(-16, 4), None);
    }

    #[test]
    fn on_ins_overlapping_rbp_store_invalidates_alloca() {
        let mut t = O0Tracker::default();
        t.record_alloca(-16, Reg::Si, 4, true);
        t.on_ins("movb $5, -15(%rbp)");
        assert_eq!(t.lookup_alloca(-16, 4), None);
    }

    #[test]
    fn on_ins_sign_extending_movs_does_not_full_clear() {
        let mut t = tracker_with_vreg(VReg(0), Reg::Si, 8, -8, 1);
        t.on_ins("movsbq %cl, %rcx");
        assert_eq!(t.lookup_vreg(VReg(0), 8), Some(Reg::Si));
    }

    #[test]
    fn end_inst_shifts_spans_and_respects_slot_read() {
        let mut out = String::from("STORE0\nSTORE1\nUSE\n");
        let mut t = O0Tracker {
            same_block: vec![true, true],
            ..Default::default()
        };
        t.record_vreg_store(VReg(0), Reg::Si, 4, -8, Some((0, 7)), 1);
        t.record_vreg_store(VReg(1), Reg::Di, 4, -16, Some((7, 14)), 2);

        assert_eq!(t.take_vreg(VReg(0), 4), Some(Reg::Si));
        assert_eq!(t.take_vreg(VReg(1), 4), Some(Reg::Di));
        let mut reads = Vec::new();
        t.end_inst(&mut out, &mut reads);
        assert_eq!(out, "STORE1\nUSE\n");

        assert_eq!(t.take_vreg(VReg(1), 4), Some(Reg::Di));
        t.end_inst(&mut out, &mut reads);
        assert_eq!(out, "USE\n");

        let mut out2 = String::from("STORE0\nUSE\n");
        let mut t2 = O0Tracker {
            same_block: vec![true],
            ..Default::default()
        };
        t2.record_vreg_store(VReg(0), Reg::Si, 4, -8, Some((0, 7)), 1);
        assert_eq!(t2.take_vreg(VReg(0), 4), Some(Reg::Si));
        let mut reads2 = vec![VReg(0)];
        t2.end_inst(&mut out2, &mut reads2);
        assert_eq!(out2, "STORE0\nUSE\n");
    }
}
