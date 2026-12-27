//! Addressing-mode folding and compare-and-branch fusion at `-O1`
//! (docs/BACKEND_DESIGN.md, M12; Intel 64 and IA-32 SDM vol. 1, 3.7.5;
//! AMD64 Architecture Programmer's Manual vol. 1, 1.4.2).
//!
//! A load or store uses a memory operand (`disp(base)`,
//! `disp(base, index, scale)` with scale 1, 2, 4 or 8, or `sym+disp(%rip)`)
//! when the address is already in a general register, is a frame slot, or
//! is a local symbol, instead of copying the pointer into `%rcx` first.
//! An `icmp` whose only use is the block's `condbr`, and which is the last
//! instruction of that block, leaves flags for the branch to read, so the
//! `setcc` / `test` / `jcc` sequence collapses to `cmp` / `jcc`.
//! At `-O0`, fixed `alloca`s are addressed as `N(%rbp)` (M43), compare-and-branch
//! fusion runs since M45, and single-use block-local address folding reuses
//! [`Mem`] via [`super::o0_track`] (M45b).

use super::bir::*;
use super::isel::{is_sse, move_width, suffix, width, Gen, Reg};
use super::regalloc::TEMP;
use super::verify::{for_each_op_use, for_each_term_and_edge_use};

/// An x86-64 memory operand in AT&T syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mem {
    /// Displacement, fitting in a signed 32-bit field once formatted.
    pub(super) disp: i64,
    /// Base register name (`%rax`, `%rbp`, ...), if any.
    pub(super) base: Option<&'static str>,
    /// Index register and scale (1, 2, 4 or 8).
    pub(super) index: Option<(&'static str, i32)>,
    /// A local symbol addressed relatively: `sym+disp(%rip)`.
    pub(super) rip: Option<String>,
}

/// Facts about pointer values that [`Gen::fold_away_ptr`] asks about for
/// every address computation: built once per function, so a query costs
/// the length of its answer instead of a scan of the whole function (M18;
/// before, the scans made instruction selection quadratic in the
/// function's size).
#[derive(Default)]
pub(super) struct AddrFacts {
    /// A value with a use that is not the address of a load or store.
    other_use: Vec<bool>,
    /// For each value, its address uses are `use_pos[start[v]..start[v+1]]`
    /// (positions, in block then instruction order) and `use_block` (the
    /// blocks they are in).
    start: Vec<u32>,
    use_pos: Vec<u32>,
    use_block: Vec<u32>,
    /// The block of each value's definition, `u32::MAX` if none.
    def_block: Vec<u32>,
    /// Block, index and position of each value's definition by an
    /// instruction other than a phi (`u32::MAX` block if none).
    def_at: Vec<(u32, u32, u32)>,
    /// M48 review: implicit scratch-register clobbers by position
    /// ([`super::regalloc::liveness::leaf_clobbers`]), computed once per
    /// function at `-O2` so the same-block fold check stays linear.
    pub(super) clobbers: Vec<(u32, Vec<super::isel::Reg>)>,
}

impl AddrFacts {
    /// `tops` is [`super::regalloc::liveness::number_positions`] of `func`.
    /// When `chain_o2` is true (M48, `-O2`), `PtrOff`/`PtrIndex` chains in
    /// the same block propagate address-only uses so `base + off + idx*scale`
    /// can fold into a single memory operand.
    pub(super) fn new(
        func: &Function,
        tops: &[u32],
        chain_o2: bool,
        thread_locals: &std::collections::HashSet<String>,
    ) -> AddrFacts {
        let n = func.vreg_types.len();
        let mut f = AddrFacts {
            other_use: vec![false; n],
            def_block: vec![u32::MAX; n],
            def_at: vec![(u32::MAX, 0, 0); n],
            clobbers: if chain_o2 {
                super::regalloc::liveness::leaf_clobbers(func, thread_locals)
            } else {
                Vec::new()
            },
            ..AddrFacts::default()
        };
        // (value, position, block), in scan order.
        let mut found: Vec<(u32, u32, u32)> = Vec::new();
        // (parent_vreg, child_vreg, block) for PtrOff/PtrIndex chains at -O2.
        let mut chains: Vec<(u32, u32, u32)> = Vec::new();
        for (b, block) in func.blocks.iter().enumerate() {
            let mut pos = tops[b];
            for (i, inst) in block.insts.iter().enumerate() {
                let is_phi = matches!(inst.op, Op::Phi { .. });
                if let Some(d) = inst.def {
                    if let Some(slot) = f.def_block.get_mut(d.0 as usize) {
                        *slot = b as u32;
                    }
                    if !is_phi {
                        if let Some(slot) = f.def_at.get_mut(d.0 as usize) {
                            *slot = (b as u32, i as u32, pos + 1);
                        }
                    }
                }
                if is_phi {
                    // Phi operands are uses on the incoming edges.
                    continue;
                }
                pos += 1;
                match &inst.op {
                    Op::Load { ptr, .. } => {
                        if let Val::Reg(p) = ptr {
                            found.push((p.0, pos, b as u32));
                        }
                    }
                    Op::Store {
                        ptr, val, atomic, ..
                    } => {
                        if let Val::Reg(w) = val {
                            f.block_value(*w);
                        }
                        if let Val::Reg(p) = ptr {
                            // atomic_store loads the pointer with the
                            // generic load, which does not see a folded
                            // address, so the lea must remain.
                            if *val == Val::Reg(*p) || atomic.is_some() {
                                f.block_value(*p);
                            } else {
                                found.push((p.0, pos, b as u32));
                            }
                        }
                    }
                    Op::PtrOff {
                        base: Val::Reg(p), ..
                    } if chain_o2 => {
                        if let Some(d) = inst.def {
                            chains.push((p.0, d.0, b as u32));
                        } else {
                            f.block_value(*p);
                        }
                    }
                    Op::PtrIndex {
                        base: Val::Reg(p),
                        index,
                        scale,
                        ..
                    } if chain_o2 => {
                        if let Val::Reg(ix) = index {
                            f.block_value(*ix);
                        }
                        if let Some(d) = inst.def {
                            if matches!(*scale, 1 | 2 | 4 | 8) && *index != Val::Reg(*p) {
                                chains.push((p.0, d.0, b as u32));
                            } else {
                                f.block_value(*p);
                            }
                        } else {
                            f.block_value(*p);
                        }
                    }
                    op => for_each_op_use(op, &mut |val| {
                        if let Val::Reg(r) = val {
                            f.block_value(*r);
                        }
                    }),
                }
            }
            for_each_term_and_edge_use(func, BlockId(b as u32), &block.term, &mut |val| {
                if let Val::Reg(r) = val {
                    f.block_value(*r);
                }
            });
        }
        if chain_o2 && !chains.is_empty() {
            // Propagate non-address uses and cross-block constraints
            // backwards from child to parent so a parent is only folded
            // when all transitive uses are same-block Load/Store addresses.
            let mut direct_uses: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
            for &(v, pos, b) in &found {
                if let Some(list) = direct_uses.get_mut(v as usize) {
                    list.push((pos, b));
                }
            }
            for &(parent, child, b) in chains.iter().rev() {
                let p = parent as usize;
                let c = child as usize;
                let child_bad = f.other_use.get(c).copied().unwrap_or(true)
                    || f.def_block.get(p).copied().unwrap_or(u32::MAX) != b
                    || direct_uses[c].is_empty()
                    || direct_uses[c].iter().any(|&(_, ub)| ub != b);
                if child_bad {
                    if let Some(slot) = f.other_use.get_mut(p) {
                        *slot = true;
                    }
                } else {
                    let c_uses = direct_uses[c].clone();
                    for &(upos, ub) in &c_uses {
                        found.push((parent, upos, ub));
                        direct_uses[p].push((upos, ub));
                    }
                }
            }
        }
        // Group by value, keeping the scan order within a value.
        f.start = vec![0; n + 1];
        for &(v, _, _) in &found {
            if let Some(c) = f.start.get_mut(v as usize + 1) {
                *c += 1;
            }
        }
        for i in 0..n {
            f.start[i + 1] += f.start[i];
        }
        f.use_pos = vec![0; found.len()];
        f.use_block = vec![0; found.len()];
        let mut next = f.start.clone();
        for &(v, pos, b) in &found {
            if let Some(slot) = next.get_mut(v as usize) {
                f.use_pos[*slot as usize] = pos;
                f.use_block[*slot as usize] = b;
                *slot += 1;
            }
        }
        f
    }

    fn block_value(&mut self, v: VReg) {
        if let Some(flag) = self.other_use.get_mut(v.0 as usize) {
            *flag = true;
        }
    }

    fn range(&self, v: usize) -> std::ops::Range<usize> {
        match (self.start.get(v), self.start.get(v + 1)) {
            (Some(&lo), Some(&hi)) => lo as usize..hi as usize,
            _ => 0..0,
        }
    }

    fn address_uses(&self, v: usize) -> &[u32] {
        &self.use_pos[self.range(v)]
    }

    fn address_blocks(&self, v: usize) -> &[u32] {
        &self.use_block[self.range(v)]
    }
}

impl Mem {
    pub(super) fn sib(disp: i64, base: &'static str) -> Option<Mem> {
        i32::try_from(disp).ok()?;
        Some(Mem {
            disp,
            base: Some(base),
            index: None,
            rip: None,
        })
    }

    pub(super) fn rip(sym: String, disp: i64) -> Option<Mem> {
        i32::try_from(disp).ok()?;
        Some(Mem {
            disp,
            base: None,
            index: None,
            rip: Some(sym),
        })
    }

    pub(super) fn plus(&self, extra: i64) -> Option<Mem> {
        let disp = self.disp.checked_add(extra)?;
        i32::try_from(disp).ok()?;
        let mut m = self.clone();
        m.disp = disp;
        Some(m)
    }

    pub(super) fn with_index(&self, index: &'static str, scale: i32) -> Option<Mem> {
        if !matches!(scale, 1 | 2 | 4 | 8) || self.index.is_some() || self.rip.is_some() {
            return None;
        }
        let mut m = self.clone();
        m.index = Some((index, scale));
        Some(m)
    }

    /// True if this operand names `%rax` or `%rdx`, which a store fills
    /// with the value first.
    pub(super) fn uses_temp(&self) -> bool {
        let is_temp = |r: &str| matches!(r, "%rax" | "%rcx" | "%rdx" | "%r10" | "%r11");
        self.base.is_some_and(is_temp) || self.index.is_some_and(|(r, _)| is_temp(r))
    }

    fn uses_ax_or_dx(&self) -> bool {
        let hit = |r: &str| r == "%rax" || r == "%rdx";
        self.base.is_some_and(hit) || self.index.is_some_and(|(r, _)| hit(r))
    }

    fn needs_live_reg(&self) -> bool {
        self.rip.is_none() && (self.base.is_some() || self.index.is_some())
    }

    pub(super) fn operand(&self) -> String {
        if let Some(sym) = &self.rip {
            return match self.disp.cmp(&0) {
                std::cmp::Ordering::Equal => format!("{sym}(%rip)"),
                std::cmp::Ordering::Greater => format!("{sym}+{}(%rip)", self.disp),
                std::cmp::Ordering::Less => format!("{sym}{}(%rip)", self.disp),
            };
        }
        let disp = if self.disp == 0 {
            String::new()
        } else {
            self.disp.to_string()
        };
        match (self.base, self.index) {
            (Some(base), Some((index, scale))) => {
                format!("{disp}({base},{index},{scale})")
            }
            (Some(base), None) => format!("{disp}({base})"),
            (None, Some((index, scale))) => format!("{disp}(,{index},{scale})"),
            (None, None) => format!("{}", self.disp),
        }
    }
}

impl Gen<'_> {
    /// A memory operand for `ptr` that needs no scratch address register.
    /// At `-O0` only a fixed `alloca` is addressed this way, as
    /// `N(%rbp)` (M43); at `-O1` every case below.
    pub(super) fn folded_addr(&self, ptr: &Val) -> Option<Mem> {
        if !self.info.regalloc {
            return match ptr {
                Val::Reg(v) => self.frame.fixed.get(v).and_then(|&at| Mem::sib(at, "%rbp")),
                _ => None,
            };
        }
        match ptr {
            // A skipped lea is recorded here; the vreg may still have an
            // unused home, which must not be read as the address.
            Val::Reg(v) if self.folded_ptrs.contains_key(v) => Some(self.folded_ptrs[v].clone()),
            // A slot in `evac` holds the pointer, not the object, so
            // it is not a memory operand for the load or store.
            Val::Reg(v) if self.home(*v).is_some() && !self.evac.contains_key(v) => {
                Mem::sib(0, self.home(*v).expect("checked").name(8))
            }
            Val::Reg(v) if self.frame.fixed.contains_key(v) => {
                Mem::sib(self.frame.fixed[v], "%rbp")
            }
            Val::Sym(name, offset)
                if !self.info.thread_locals.contains(name) && self.info.local.contains(name) =>
            {
                let sym = super::isel::symbol(name).ok()?;
                Mem::rip(sym, *offset)
            }
            _ => None,
        }
    }

    /// If `def` is used only as the address of a load or store, and
    /// `base` (plus an optional scaled index) forms the same memory
    /// operand at every use, skip the `lea` and record that operand.
    /// The base and index must keep the same non-`TEMP` homes, so the
    /// later use still finds them there after eviction around that
    /// instruction (Intel SDM vol. 1, 3.7.5).
    pub(super) fn fold_away_ptr(
        &mut self,
        def: VReg,
        base: &Val,
        offset: i64,
        index: Option<(&Val, &Ty, i64)>,
    ) -> bool {
        if !self.info.regalloc {
            return false;
        }
        let was_folded = self.folded_ptrs.contains_key(&def);
        let r = self.fold_away_ptr_inner(def, base, offset, index);
        if was_folded && !r {
            // A pointer folded earlier (by `prefold_ptrs`) keeps its cached
            // operand only if this retry confirms the fold. Otherwise it is
            // lowered normally, and its address uses must read its home, not
            // a cached operand that may name the home of a base pointer whose
            // own `lea` was skipped (M54 review).
            self.folded_ptrs.remove(&def);
        }
        r
    }

    fn fold_away_ptr_inner(
        &mut self,
        def: VReg,
        base: &Val,
        offset: i64,
        index: Option<(&Val, &Ty, i64)>,
    ) -> bool {
        let Some(uses) = self.address_only_uses(def) else {
            return false;
        };
        if uses.is_empty() {
            return true;
        }
        let mut addr = None;
        for &pos in uses {
            let Some(mut mem) = self.folded_addr_at(base, pos) else {
                addr = None;
                break;
            };
            if let Some((ix, ix_ty, scale)) = index {
                if let Some(off) = const_index_offset(ix, ix_ty, scale) {
                    let Some(next) = mem.plus(off) else {
                        return false;
                    };
                    mem = next;
                } else {
                    let Some(ixr) = self.stable_index_reg(ix, ix_ty, pos) else {
                        addr = None;
                        break;
                    };
                    let Ok(sc) = i32::try_from(scale) else {
                        return false;
                    };
                    let Some(next) = mem.with_index(ixr, sc) else {
                        return false;
                    };
                    mem = next;
                }
            }
            let Some(mem) = mem.plus(offset) else {
                return false;
            };
            // A store writes %rax/%rdx first; those names cannot be
            // the address if we never materialise the pointer.
            if mem.uses_ax_or_dx() {
                return false;
            }
            match &addr {
                None => addr = Some(mem),
                Some(prev) if *prev == mem => {}
                Some(_) => return false,
            }
        }
        // M48 (-O2): when base/index dies at this PtrOff/PtrIndex (e.g.
        // coalesced into a PtrOff->PtrIndex->Load chain), its non-TEMP
        // register still holds the value throughout this block as long as
        // no intervening instruction, split reload, or call clobbers it.
        if addr.is_none() && self.info.addr_fold_o2 && self.same_block_address_uses(def) {
            if let Some(cand) = self.fold_same_block_o2(def, base, offset, index, uses) {
                self.folded_ptrs.insert(def, cand);
                return true;
            }
            return false;
        }
        let Some(addr) = addr else {
            return false;
        };
        // A register operand is only safe if every use is in the block
        // that defines the pointer. After GVN, a GEP can be reused in a
        // later executed block that is listed earlier; the base may then
        // not be live at the use, and a [start, end] interval in list
        // order can still look as if the home is there (Lua nextrand).
        // A rip-relative symbol needs no live register, so it may fold
        // across blocks.
        if addr.needs_live_reg() && !self.same_block_address_uses(def) {
            return false;
        }
        // Intervals are conservative but coalescing uses exact live sets,
        // so a value defined after the base dies may share its register.
        // Refuse the fold if any definition between the pointer and its
        // last use writes a register the operand reads.
        if addr.needs_live_reg() && self.operand_reg_redefined(def, &addr, uses) {
            if self.info.addr_chain_o2 && self.same_block_address_uses(def) {
                if let Some(cand) = self.fold_same_block_o2(def, base, offset, index, uses) {
                    self.folded_ptrs.insert(def, cand);
                    return true;
                }
            }
            return false;
        }
        // M59 (`-O2`): a symbol address computed once before a loop and
        // used as the address of loads or stores inside the loop should
        // stay in its register. Folding it into `sym(%rip)` at every use
        // repeats the address computation, with a longer encoding, on
        // each access. Keep it when the uses are outside the defining
        // block and either there are several of them or a use is in a
        // deeper loop than the definition.
        if self.info.addr_fold_o2 && addr.rip.is_some() && !self.same_block_address_uses(def) {
            let i = def.0 as usize;
            let blocks = self.addr.address_blocks(i);
            let depths = super::regalloc::cost::loop_depths(self.func);
            let def_depth = self
                .addr
                .def_block
                .get(i)
                .and_then(|&b| depths.get(b as usize))
                .copied()
                .unwrap_or(0);
            let deeper = blocks
                .iter()
                .any(|&b| depths.get(b as usize).copied().unwrap_or(0) > def_depth);
            if blocks.len() >= 2 || deeper {
                return false;
            }
        }
        self.folded_ptrs.insert(def, addr);
        true
    }

    /// M48 (-O2): fold a same-block `PtrOff`/`PtrIndex` (or chain) using the
    /// live non-TEMP homes at `self.pos`, verifying that no intervening
    /// instruction, split reload, or call clobbers any register in the operand
    /// before the last transitive address use.
    fn fold_same_block_o2(
        &self,
        def: VReg,
        base: &Val,
        offset: i64,
        index: Option<(&Val, &Ty, i64)>,
        uses: &[u32],
    ) -> Option<Mem> {
        let &(block, inst_idx, def_pos) = self.addr.def_at.get(def.0 as usize)?;
        if block == u32::MAX {
            return None;
        }
        let mut mem = match base {
            Val::Reg(v) if self.folded_ptrs.contains_key(v) => self.folded_ptrs[v].clone(),
            Val::Reg(v) if !self.evac.contains_key(v) => {
                if let Some(r) = self.alloc.home_at(*v, def_pos) {
                    Mem::sib(0, r.name(8))?
                } else if let Some(&at) = self.frame.fixed.get(v) {
                    Mem::sib(at, "%rbp")?
                } else {
                    return None;
                }
            }
            Val::Sym(name, off)
                if !self.info.thread_locals.contains(name) && self.info.local.contains(name) =>
            {
                let sym = super::isel::symbol(name).ok()?;
                Mem::rip(sym, *off)?
            }
            _ => return None,
        };
        if let Some((ix, ix_ty, scale)) = index {
            if let Some(off) = const_index_offset(ix, ix_ty, scale) {
                mem = mem.plus(off)?;
            } else {
                if !matches!(ix_ty, Ty::Int(64) | Ty::Ptr) {
                    return None;
                }
                let Val::Reg(iv) = ix else {
                    return None;
                };
                if self.evac.contains_key(iv) || self.frame.fixed.contains_key(iv) {
                    return None;
                }
                let ir = self.alloc.home_at(*iv, def_pos)?;
                if TEMP.contains(&ir) {
                    return None;
                }
                let sc = i32::try_from(scale).ok()?;
                mem = mem.with_index(ir.name(8), sc)?;
            }
        }
        mem = mem.plus(offset)?;
        if mem.uses_temp() {
            return None;
        }
        if !mem.needs_live_reg() {
            return Some(mem);
        }
        // Refuse when live-range holes exist (sync_holes can rewrite homes
        // at arbitrary positions).
        if !self.alloc.holes.is_empty() {
            return None;
        }
        let &last = uses.iter().max()?;
        let reads = |r: Reg| {
            let n = r.name(8);
            mem.base == Some(n) || mem.index.is_some_and(|(i, _)| i == n)
        };
        if !self.alloc.regions.is_empty() && last > def_pos {
            let hit = |name: &str| self.alloc.pos_reload_writes(def_pos + 1, last, name);
            if mem.base.is_some_and(hit) || mem.index.is_some_and(|(ix, _)| hit(ix)) {
                return None;
            }
        }
        // Implicit scratch writes (pair `select`, `rep stosb`, wide and
        // floating helpers, atomics, TLS lookups, calls) between the
        // definition and the last use can overwrite a base or index that
        // died at its last use, so reject the fold when one names an
        // operand register.
        if last > def_pos + 1 {
            let hit = |name: &str| {
                self.addr.clobbers.iter().any(|(p, regs)| {
                    *p > def_pos && *p < last && regs.iter().any(|r| r.name(8) == name)
                })
            };
            if mem.base.is_some_and(hit) || mem.index.is_some_and(|(ix, _)| hit(ix)) {
                return None;
            }
        }
        let mut pos = def_pos;
        for inst in &self.func.blocks[block as usize].insts[inst_idx as usize + 1..] {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            if pos >= last {
                break;
            }
            if matches!(
                inst.op,
                Op::Call { .. } | Op::MemZero { .. } | Op::AtomicRmw { .. } | Op::CmpXchg { .. }
            ) {
                return None;
            }
            // Only exempt a single-use chain child (PtrOff/PtrIndex): if `def`
            // has only one transitive use, no later instruction reads `def`, so
            // the child either folds away or reads `mem` before writing its home.
            let is_single_chain_child = (uses.len() == 1
                && matches!(
                    &inst.op,
                    Op::PtrOff {
                        base: Val::Reg(p), ..
                    }
                    | Op::PtrIndex {
                        base: Val::Reg(p), ..
                    } if *p == def
                        && inst
                            .def
                            .is_some_and(|d| self.address_only_uses(d).is_some())
                ))
                || (self.info.addr_chain_o2
                    && matches!(
                        &inst.op,
                        Op::PtrOff {
                            base: Val::Reg(p),
                            offset: off2,
                        } if *p == def
                            && mem.plus(*off2).is_some()
                            && inst.def.is_some_and(|d| {
                                // Only a child that is itself folded emits no
                                // `lea`, so it cannot overwrite a register the
                                // parent operand reads. An unfolded child writes
                                // its home and must go through the check below.
                                self.folded_ptrs.contains_key(&d)
                                    && self.address_only_uses(d).is_some()
                                    && self.same_block_address_uses(d)
                            })
                    ));
            if !is_single_chain_child {
                if let Some(w) = inst.def {
                    if self.alloc.home_at(w, pos).is_some_and(reads) {
                        return None;
                    }
                }
            }
        }
        // M54 review: a chain child that was folded earlier from this
        // pointer's home keeps a cached operand naming that home until its
        // own emission. If that child cannot be folded again once this
        // pointer is folded, it is lowered normally, and a cached operand
        // naming this pointer's home (never written, since this pointer's
        // `lea` is skipped) or a fallback `lea` into the child's home could
        // be wrong. Keep this pointer materialised while any folded `PtrOff`
        // child of it still has a cached operand that reads its home.
        if self.info.addr_chain_o2 {
            if let Some(h) = self.alloc.home_at(def, def_pos) {
                let hn = h.name(8);
                for inst in &self.func.blocks[block as usize].insts[inst_idx as usize + 1..] {
                    if let Op::PtrOff {
                        base: Val::Reg(p), ..
                    } = &inst.op
                    {
                        if *p == def {
                            if let Some(cm) = inst.def.and_then(|d| self.folded_ptrs.get(&d)) {
                                if cm.base == Some(hn) || cm.index.is_some_and(|(i, _)| i == hn) {
                                    return None;
                                }
                            }
                        }
                    }
                }
            }
        }
        Some(mem)
    }

    /// M33: a constant offset `def = base + offset` whose home is the
    /// register the base dies in (the allocator gave both the same
    /// register, so `lea offset(%r), %r` would be emitted), and whose only
    /// uses are load and store addresses in its own block, emits nothing:
    /// the register keeps the base and every use reads `offset(%r)`. The
    /// register belongs to `def` from here to its last use, so no other
    /// value writes it; it is not a `TEMP` register, so no eviction touches
    /// it; a save around a call or at the definition saves and restores
    /// what it holds (the base), which the folded uses expect. Each use
    /// must still find `def` in that register, the displacement (plus 16
    /// bytes for the widest access) must fit 32 bits, and no definition
    /// between may write the register (checked as for [`Self::fold_away_ptr`]).
    pub(super) fn fold_in_place(&mut self, def: VReg, base: &Val, offset: i64) -> bool {
        if !self.info.regalloc || offset == 0 {
            return false;
        }
        let Val::Reg(b) = base else {
            return false;
        };
        if self.evac.contains_key(b)
            || self.frame.fixed.contains_key(b)
            || self.folded_ptrs.contains_key(b)
        {
            return false;
        }
        let (Some(rb), Some(rd)) = (self.home(*b), self.home(def)) else {
            return false;
        };
        if rb != rd || TEMP.contains(&rb) {
            return false;
        }
        if i32::try_from(offset.saturating_add(16)).is_err()
            || i32::try_from(offset.saturating_sub(16)).is_err()
        {
            return false;
        }
        let Some(uses) = self.address_only_uses(def) else {
            return false;
        };
        if uses.is_empty() || !self.same_block_address_uses(def) {
            return false;
        }
        if uses
            .iter()
            .any(|&pos| self.usable_home_at(def, pos) != Some(rd))
        {
            return false;
        }
        let Some(mem) = Mem::sib(offset, rd.name(8)) else {
            return false;
        };
        let uses = uses.to_vec();
        if self.operand_reg_redefined(def, &mem, &uses) {
            return false;
        }
        self.folded_ptrs.insert(def, mem);
        true
    }

    /// Positions of every load or store that uses `v` as its pointer,
    /// or `None` if `v` has some other use.
    fn address_only_uses(&self, v: VReg) -> Option<&[u32]> {
        let i = v.0 as usize;
        if self.addr.other_use.get(i).copied().unwrap_or(false) {
            return None;
        }
        Some(self.addr.address_uses(i))
    }

    /// True if an instruction after `v`'s definition and up to its last
    /// address use (all in one block) defines a value whose home is a
    /// register that `addr` reads.
    fn operand_reg_redefined(&self, v: VReg, addr: &Mem, uses: &[u32]) -> bool {
        let Some(&last) = uses.iter().max() else {
            return false;
        };
        let reads = |r: Reg| {
            let n = r.name(8);
            addr.base == Some(n) || addr.index.is_some_and(|(i, _)| i == n)
        };
        // Only the defining block matters: the scan starts after the
        // definition and stops at the end of that block.
        let Some(&(block, index, def_pos)) = self.addr.def_at.get(v.0 as usize) else {
            return false;
        };
        if block == u32::MAX {
            return false;
        }
        if self.info.addr_fold_o2 && !self.alloc.regions.is_empty() && last > def_pos {
            let hit = |name: &str| self.alloc.pos_reload_writes(def_pos + 1, last, name);
            if addr.base.is_some_and(hit) || addr.index.is_some_and(|(ix, _)| hit(ix)) {
                return true;
            }
        }
        let mut pos = def_pos;
        for inst in &self.func.blocks[block as usize].insts[index as usize + 1..] {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            if pos > last {
                break;
            }
            if let Some(w) = inst.def {
                if self.alloc.home_at(w, pos).is_some_and(reads) {
                    return true;
                }
            }
        }
        false
    }

    /// True if every load or store that uses `v` as its address is in
    /// the block that defines `v`.
    fn same_block_address_uses(&self, v: VReg) -> bool {
        let i = v.0 as usize;
        match self.addr.def_block.get(i) {
            Some(&def) if def != u32::MAX => self.addr.address_blocks(i).iter().all(|&b| b == def),
            _ => false,
        }
    }

    /// A memory operand for `ptr` at `pos`, ignoring eviction around
    /// the current instruction. `%rax`/`%rcx`/`%rdx` homes are refused
    /// because they would be evicted at the use.
    fn folded_addr_at(&self, ptr: &Val, pos: u32) -> Option<Mem> {
        match ptr {
            Val::Reg(v) if self.folded_ptrs.contains_key(v) => Some(self.folded_ptrs[v].clone()),
            Val::Reg(v) if self.frame.fixed.contains_key(v) => {
                Mem::sib(self.frame.fixed[v], "%rbp")
            }
            Val::Reg(v) => {
                let r = self.usable_home_at(*v, pos)?;
                Mem::sib(0, r.name(8))
            }
            Val::Sym(name, offset)
                if !self.info.thread_locals.contains(name) && self.info.local.contains(name) =>
            {
                let sym = super::isel::symbol(name).ok()?;
                Mem::rip(sym, *offset)
            }
            _ => None,
        }
    }

    fn stable_index_reg(&self, index: &Val, index_ty: &Ty, pos: u32) -> Option<&'static str> {
        if !matches!(index_ty, Ty::Int(64) | Ty::Ptr) {
            return None;
        }
        let Val::Reg(v) = index else {
            return None;
        };
        let r = self.usable_home_at(*v, pos)?;
        Some(r.name(8))
    }

    /// A general-purpose home of `v` that is live at `pos`. A dead
    /// value's register may have been overwritten by a later definition
    /// that is itself dead at `pos`, so the end of the interval is
    /// enough to refuse the fold.
    /// M28: whether the caller-saved home of `v` still holds `v` at
    /// `pos`: it does where `v` is live by exact liveness, and after its
    /// last live position only if every ABI call in between saves and
    /// restores the register around itself.
    fn home_holds_across(&self, v: VReg, pos: u32) -> bool {
        let Some(Some(set)) = self.alloc.live_exact.get(v.0 as usize) else {
            return true;
        };
        if set.contains(pos) {
            return true;
        }
        let Some(r) = self.alloc.home_at(v, pos) else {
            return false;
        };
        // The latest position before `pos` where `v` is live.
        let Some(last) = set
            .runs()
            .iter()
            .map(|&(_, e)| e)
            .filter(|&e| e < pos)
            .max()
        else {
            return false;
        };
        for (i, regs) in self.alloc.call_saves.iter().enumerate() {
            let Some(&c) = self.alloc.calls.get(i) else {
                break;
            };
            if c >= last && c < pos && !regs.contains(&r) {
                return false;
            }
        }
        true
    }

    fn usable_home_at(&self, v: VReg, pos: u32) -> Option<Reg> {
        // M27: a loop split's register holds the value at every position
        // of its ranges, which lie within the value's interval.
        if let Some(r) = self.alloc.region_home(v, pos) {
            return Some(r);
        }
        // M49: an O2 split segment holds the value across its exact range.
        if let Some(o2) = self.alloc.o2.as_deref() {
            if let Some(r) = o2.home_at(v, pos) {
                if TEMP.contains(&r) || !self.home_holds_across(v, pos) {
                    return None;
                }
                return Some(r);
            }
        }
        if !self.homes.covers(&self.alloc.intervals, v, pos) {
            return None;
        }
        if self.alloc.exact_live_at(v, pos) == Some(false) {
            return None;
        }
        // M28: a caller-saved home is only known to still hold `v` where
        // `v` is live by exact liveness, unless a call between the last
        // position where it is and `pos` saves and restores the register
        // around itself.
        if !self.home_holds_across(v, pos) {
            return None;
        }
        let r = self.alloc.home_at(v, pos)?;
        if TEMP.contains(&r) {
            return None;
        }
        Some(r)
    }

    /// Load a non-aggregate value from `addr` into `%rax` (and `%rdx`).
    pub(super) fn load_from(&mut self, ty: &Ty, addr: &Mem) -> Result<(), String> {
        let at = |extra: i64| -> Result<String, String> {
            addr.plus(extra)
                .map(|m| m.operand())
                .ok_or_else(|| "an address offset that does not fit in 32 bits".to_string())
        };
        match ty {
            Ty::Int(128) => {
                self.ins(&format!("movq {}, %rdx", at(8)?));
                self.ins(&format!("movq {}, %rax", at(0)?));
            }
            Ty::F80 => {
                self.ins(&format!("movzwl {}, %edx", at(8)?));
                self.ins(&format!("movq {}, %rax", at(0)?));
            }
            _ => {
                let total = super::isel::mem_bytes(ty)?;
                let bytes = move_width(ty)?;
                if total == bytes {
                    let s = suffix(bytes);
                    self.ins(&format!("mov{s} {}, {}", at(0)?, Reg::Ax.name(bytes)));
                    return Ok(());
                }
                let mut pieces = Vec::new();
                let mut off = 0;
                while off < total {
                    let piece = if total - off >= 4 {
                        4
                    } else if total - off >= 2 {
                        2
                    } else {
                        1
                    };
                    pieces.push((off, piece));
                    off += piece;
                }
                self.ins("xorl %eax, %eax");
                for (off, piece) in pieces.into_iter().rev() {
                    let src = at(off as i64)?;
                    match piece {
                        4 => self.ins(&format!("movl {src}, %edx")),
                        2 => self.ins(&format!("movzwl {src}, %edx")),
                        _ => self.ins(&format!("movzbl {src}, %edx")),
                    }
                    self.ins(&format!("shlq ${}, %rax", 8 * piece));
                    self.ins("orq %rdx, %rax");
                }
            }
        }
        Ok(())
    }

    /// Store `%rax` (and `%rdx`) to `addr`.
    pub(super) fn store_to(&mut self, ty: &Ty, addr: &Mem) -> Result<(), String> {
        let at = |extra: i64| -> Result<String, String> {
            addr.plus(extra)
                .map(|m| m.operand())
                .ok_or_else(|| "an address offset that does not fit in 32 bits".to_string())
        };
        match ty {
            Ty::Int(128) => {
                self.ins(&format!("movq %rax, {}", at(0)?));
                self.ins(&format!("movq %rdx, {}", at(8)?));
            }
            Ty::F80 => {
                self.ins(&format!("movq %rax, {}", at(0)?));
                self.ins(&format!("movw %dx, {}", at(8)?));
            }
            _ => {
                let total = super::isel::mem_bytes(ty)?;
                let mut off = 0i64;
                while off < total as i64 {
                    let piece = [8, 4, 2, 1]
                        .into_iter()
                        .find(|&p| p as i64 <= total as i64 - off)
                        .unwrap_or(1);
                    self.ins(&format!(
                        "mov{} {}, {}",
                        suffix(piece),
                        Reg::Ax.name(piece),
                        at(off)?
                    ));
                    off += piece as i64;
                    if off < total as i64 {
                        self.ins(&format!("shrq ${}, %rax", 8 * piece));
                    }
                }
            }
        }
        Ok(())
    }

    /// Load `ty` from `ptr`: a folded operand at `-O1`, otherwise through
    /// `%rcx`.
    pub(super) fn load_ptr(&mut self, ty: &Ty, ptr: &Val) -> Result<(), String> {
        if let Some(addr) = self.folded_addr(ptr) {
            return self.load_from(ty, &addr);
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.load_mem_any(ty)
    }

    /// The memory operand for `ptr` at `-O0`: `N(%rbp)` for a fixed
    /// `alloca`, otherwise `(%rcx)` after loading the pointer there.
    fn o0_operand(&mut self, ptr: &Val) -> Result<String, String> {
        if let Some(addr) = self.folded_addr(ptr) {
            return Ok(addr.operand());
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        Ok("(%rcx)".into())
    }

    /// M43, at `-O0`: load an `x86_fp80` from `ptr` into the slot of `def`
    /// with `fldt` and one 10-byte `fstpt`, so the `fldt` of a later use
    /// can take its data from that store (two `movq` stores could not
    /// forward to it, docs/BACKEND_PROFILE_M43.md). `FLD` of an 80-bit
    /// operand and `FSTP` to an 80-bit operand copy the value without
    /// conversion or exceptions (Intel SDM vol. 2A, FLD and FST/FSTP), so
    /// every bit pattern is kept. False (nothing emitted) without a slot.
    pub(super) fn load_f80(&mut self, def: Option<VReg>, ptr: &Val) -> Result<bool, String> {
        let Some(slot) = def.and_then(|d| self.slot(d).ok()) else {
            return Ok(false);
        };
        let mem = self.o0_operand(ptr)?;
        self.ins(&format!("fldt {mem}"));
        self.ins(&format!("fstpt {slot}(%rbp)"));
        Ok(true)
    }

    /// M43, at `-O0`: store an `x86_fp80` value from its slot with `fldt`
    /// and `fstpt`, reading the slot as the 10-byte store that wrote it
    /// (see [`Gen::load_f80`]). False (nothing emitted) for a constant.
    pub(super) fn store_f80(&mut self, val: &Val, ptr: &Val) -> Result<bool, String> {
        let Some(slot) = self.f80_slot(&Ty::F80, val) else {
            return Ok(false);
        };
        self.ins(&format!("fldt {slot}(%rbp)"));
        let mem = self.o0_operand(ptr)?;
        self.ins(&format!("fstpt {mem}"));
        Ok(true)
    }

    /// Store the value already in `%rax` (and `%rdx`) to `ptr`.
    pub(super) fn store_ptr(&mut self, ty: &Ty, ptr: &Val) -> Result<(), String> {
        if let Some(addr) = self.folded_addr(ptr) {
            if !addr.uses_ax_or_dx() {
                return self.store_to(ty, &addr);
            }
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.store_mem_any(ty)
    }

    /// Direct SSE load into an xmm home, when the type and home allow it.
    pub(super) fn load_sse_home(&mut self, def: VReg, ty: &Ty, ptr: &Val) -> Result<bool, String> {
        let Some(home) = self.xmm_home(def) else {
            return Ok(false);
        };
        if !is_sse(ty) {
            return Ok(false);
        }
        let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
        if let Some(addr) = self.folded_addr(ptr) {
            self.ins(&format!("{op} {}, {}", addr.operand(), home.name()));
            return Ok(true);
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.ins(&format!("{op} (%rcx), {}", home.name()));
        Ok(true)
    }

    /// Direct SSE store from an xmm home (or a foldable source).
    pub(super) fn store_sse(&mut self, ty: &Ty, val: &Val, ptr: &Val) -> Result<bool, String> {
        if !is_sse(ty) {
            return Ok(false);
        }
        let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
        let addr = if let Some(addr) = self.folded_addr(ptr) {
            if addr.uses_ax_or_dx() {
                self.load(&Ty::Ptr, ptr, Reg::Cx)?;
                Mem::sib(0, "%rcx").expect("zero fits")
            } else {
                addr
            }
        } else {
            self.load(&Ty::Ptr, ptr, Reg::Cx)?;
            Mem::sib(0, "%rcx").expect("zero fits")
        };
        let mem = addr.operand();
        match val {
            Val::Reg(v) if self.evac.contains_key(v) => {
                let at = self.evac[v];
                // Through a scratch: memory-to-memory is two moves.
                self.ins(&format!("{op} {at}(%rbp), %xmm0"));
                self.ins(&format!("{op} %xmm0, {mem}"));
            }
            Val::Reg(v) if self.xmm_home(*v).is_some() => {
                let home = self.xmm_home(*v).expect("checked");
                self.ins(&format!("{op} {}, {mem}", home.name()));
            }
            _ => {
                self.xmm(ty, val, 0)?;
                self.ins(&format!("{op} %xmm0, {mem}"));
            }
        }
        Ok(true)
    }

    /// Whether `def` is an `icmp` that is the last instruction of `here`
    /// and whose only use is this block's `condbr`.
    pub(super) fn icmp_feeds_condbr(&self, def: VReg, here: BlockId) -> bool {
        let block = &self.func.blocks[here.0 as usize];
        let Term::CondBr(Val::Reg(cond), _, _) = &block.term else {
            return false;
        };
        if *cond != def {
            return false;
        }
        let last = block
            .insts
            .iter()
            .rev()
            .find(|inst| !matches!(inst.op, Op::Phi { .. }));
        let Some(inst) = last else {
            return false;
        };
        if inst.def != Some(def) {
            return false;
        }
        match &inst.op {
            Op::ICmp { ty, .. } if *ty != Ty::Int(128) && *ty != Ty::Int(256) => {}
            _ => return false,
        }
        let uses = if self.info.regalloc {
            &self.uses
        } else {
            &self.o0_uses
        };
        uses.get(def.0 as usize) == Some(&1)
    }

    /// The `jcc` suffix that jumps when `cc` is false.
    pub(super) fn invert_cc(cc: &str) -> &'static str {
        match cc {
            "e" => "ne",
            "ne" => "e",
            "a" => "be",
            "ae" => "b",
            "b" => "ae",
            "be" => "a",
            "g" => "le",
            "ge" => "l",
            "l" => "ge",
            "le" => "g",
            _ => unreachable!("not a jcc suffix: {cc}"),
        }
    }
}

pub(super) fn const_index_offset(index: &Val, index_ty: &Ty, scale: i64) -> Option<i64> {
    let Val::Int(bits) = *index else {
        return None;
    };
    // Sign-extend from the declared bit width, as the unfolded
    // PtrIndex path does (an i1 true is -1, not +1).
    let value_bits = index_ty
        .int_bits()
        .filter(|b| *b <= 64)
        .or_else(|| matches!(index_ty, Ty::Ptr).then_some(64))?;
    width(index_ty).ok()?;
    let shift = 64 - value_bits;
    let value = (((bits as u64) << shift) as i64) >> shift;
    value
        .checked_mul(scale)
        .filter(|off| i32::try_from(*off).is_ok())
}
