//! Exact multi-range liveness, `Estimate`-weighted spill costs, and
//! hole-aware register occupancy for M49 (`-O2`).

use std::collections::HashSet;

use super::super::super::bir::*;
use super::super::super::blockorder::{Estimate, Knobs};
use super::super::super::isel::Reg;
use super::super::super::verify::{for_each_op_use, for_each_term_use};
use super::super::coalesce::PosSet;
use super::super::cost::{block_freqs, natural_loops, Loop};
use super::super::liveness::{
    self, boundary_positions, call_positions_with, leaf_clobbers, number_positions, ClobberIndex,
    Interval, PosIndex,
};
use super::super::{
    fits_register, incoming_args, is_fixed_alloca, CALLER, LEAF, POOL, POOL_FP, TEMP,
};
use super::RematKind;

/// Map every physical GP `Reg` to a dense index `0..16`.
#[inline]
pub fn reg_idx(r: Reg) -> usize {
    match r {
        Reg::Ax => 0,
        Reg::Bx => 1,
        Reg::Cx => 2,
        Reg::Dx => 3,
        Reg::Si => 4,
        Reg::Di => 5,
        Reg::Bp => 6,
        Reg::R8 => 8,
        Reg::R9 => 9,
        Reg::R10 => 10,
        Reg::R11 => 11,
        Reg::R12 => 12,
        Reg::R13 => 13,
        Reg::R14 => 14,
        Reg::R15 => 15,
    }
}

/// Bitmask of physical GP registers.
#[inline]
pub fn reg_bit(r: Reg) -> u16 {
    1u16 << reg_idx(r)
}

/// Per-block summary of a `VReg`'s activity.
#[derive(Debug, Clone, Copy)]
pub struct BlockUse {
    pub block: usize,
    pub lo: u32,
    pub hi: u32,
    /// Weighted def + use count inside this block.
    pub weight: f64,
    /// Weighted call crossings strictly inside this block where `v` is live after the call.
    pub call_weight: f64,
    /// Whether this block contains an ABI call that `v` is live across.
    pub crosses_call: bool,
    /// Bitmask of `LEAF`/`TEMP` registers clobbered inside `[lo, hi]`.
    pub clobber_mask: u16,
}

/// All liveness, frequency, clobber, and loop facts for one function.
pub struct FuncFacts {
    pub n: usize,
    pub nb: usize,
    pub no_fp: bool,
    pub pool: &'static [Reg],
    pub candidate: Vec<bool>,
    pub is_phi: Vec<bool>,
    pub is_param: Vec<bool>,
    pub def_block: Vec<usize>,
    pub def_pos: Vec<u32>,
    pub tops: Vec<u32>,
    pub bottoms: Vec<u32>,
    pub block_of_pos: Vec<usize>,
    pub block_freq: Vec<f64>,
    pub loops: Vec<Loop>,
    pub intervals: Vec<Interval>,
    pub interval_of: Vec<Option<usize>>,
    pub live: Vec<PosSet>,
    pub occ_live: Vec<PosSet>,
    pub use_def_slots_o2: bool,
    pub calls: Vec<u32>,
    pub call_index: PosIndex,
    pub bound_index: PosIndex,
    pub clobber_index: ClobberIndex,
    pub incoming: Vec<(VReg, Reg)>,
    /// Per-VReg list of blocks where `v` is live (sorted by block RPO / `lo`).
    pub block_uses: Vec<Vec<BlockUse>>,
    /// Total estimated spill weight per VReg.
    pub total_weight: Vec<f64>,
    /// Total call-crossing weight per VReg.
    pub total_call_weight: Vec<f64>,
    /// Whether `v` crosses any block boundary.
    pub crosses_block: Vec<bool>,
    /// Whether `v` is live at position 0 (entry).
    pub live_at_entry: Vec<bool>,
    /// Values live across an `indirectbr` edge cannot be split (no edge trampoline).
    pub no_split: Vec<bool>,
}

impl FuncFacts {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        func: &Function,
        thread_locals: &HashSet<String>,
        no_fp: bool,
        est: Option<&Estimate>,
        tailcall: bool,
        remat: &[Option<RematKind>],
        table_base: &[u16],
        use_def_slots_o2: bool,
    ) -> Self {
        let n = func.vreg_types.len();
        let nb = func.blocks.len();
        let pool: &'static [Reg] = if no_fp { &POOL } else { &POOL_FP };

        let mut candidate: Vec<bool> = func.vreg_types.iter().map(fits_register).collect();
        let mut is_phi = vec![false; n];
        let mut is_param = vec![false; n];
        for p in &func.params {
            if (p.reg.0 as usize) < n {
                is_param[p.reg.0 as usize] = true;
            }
        }
        for (b, block) in func.blocks.iter().enumerate() {
            for inst in &block.insts {
                if let Some(def) = inst.def {
                    let v = def.0 as usize;
                    if v < n {
                        if matches!(inst.op, Op::Phi { .. }) {
                            is_phi[v] = true;
                        }
                        if is_fixed_alloca(&inst.op, b) {
                            candidate[v] = false;
                        }
                    }
                }
            }
        }
        // Preserve indirectbr phi-in-memory invariant.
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

        let (tops, bottoms) = number_positions(func);
        let max_pos = bottoms.iter().copied().max().unwrap_or(0) as usize;
        let mut block_of_pos = vec![usize::MAX; max_pos + 1];
        for b in 0..nb {
            for p in tops[b]..=bottoms[b] {
                block_of_pos[p as usize] = b;
            }
        }

        // Block frequencies from Estimate (or fallback to cost::block_freqs).
        let own_est;
        let est_ref = match est {
            Some(e) => e,
            None => {
                let empty = HashSet::new();
                own_est = Estimate::new(func, &empty, Knobs::from_env());
                &own_est
            }
        };
        let depths = super::super::cost::loop_depths(func);
        let fallback_freqs = block_freqs(func, &depths);
        let est_freqs = est_ref.freqs();
        let block_freq: Vec<f64> = (0..nb)
            .map(|b| {
                let f = est_freqs.get(b).copied().unwrap_or(0.0);
                let base = if f.is_finite() && f > 0.0 {
                    f
                } else {
                    (fallback_freqs.get(b).copied().unwrap_or(1) as f64) * 1e-3
                };
                // Keep cold error/exit blocks cold, but prevent giant N-way
                // interpreter switches inside loops from being starved below outer blocks.
                let d = depths.get(b).copied().unwrap_or(0);
                if d > 0 && base >= 0.005 {
                    base.max(0.25 * (4.0_f64).powi(d.min(4) as i32))
                } else {
                    base
                }
            })
            .collect();

        let loops = natural_loops(func);
        let intervals = liveness::intervals(func, &candidate);
        let mut interval_of = vec![None; n];
        for (i, iv) in intervals.iter().enumerate() {
            let v = iv.reg.0 as usize;
            if v < n && interval_of[v].is_none() {
                interval_of[v] = Some(i);
            }
        }
        let clobbers = leaf_clobbers(func, thread_locals);
        let calls = call_positions_with(func, tailcall);
        let bounds = boundary_positions(func);
        let clobber_index = ClobberIndex::new(&clobbers);
        let call_index = PosIndex::new(calls.clone());
        let bound_index = PosIndex::new(bounds);
        let live = super::super::coalesce::live_for_coalesce(func, n);
        let occ_live = if use_def_slots_o2 {
            super::super::coalesce::live_for_coalesce_2x(func, n)
        } else {
            live.clone()
        };
        let incoming = incoming_args(func);

        // Def block & def pos + per-block use counts.
        let mut def_block = vec![0usize; n];
        let mut def_pos = vec![0u32; n];
        // Map (v, block) -> weighted def+use count.
        let mut use_counts: Vec<Vec<(usize, u32)>> = vec![Vec::new(); n];
        let bump = |list: &mut Vec<(usize, u32)>, b: usize, c: u32| {
            if let Some(e) = list.iter_mut().find(|(bb, _)| *bb == b) {
                e.1 += c;
            } else {
                list.push((b, c));
            }
        };

        for p in &func.params {
            let v = p.reg.0 as usize;
            if v < n {
                def_block[v] = 0;
                def_pos[v] = 0;
                bump(&mut use_counts[v], 0, 1);
            }
        }
        for (b, block) in func.blocks.iter().enumerate() {
            let mut pos = tops[b];
            for inst in &block.insts {
                let phi = matches!(inst.op, Op::Phi { .. });
                if !phi {
                    pos += 1;
                }
                if let Some(d) = inst.def {
                    let v = d.0 as usize;
                    if v < n {
                        def_block[v] = b;
                        def_pos[v] = if phi { tops[b] } else { pos };
                        bump(&mut use_counts[v], b, 1);
                    }
                }
                if let Op::Phi { incoming, .. } = &inst.op {
                    for (val, from) in incoming {
                        if let Val::Reg(u) = val {
                            let ui = u.0 as usize;
                            if ui < n {
                                bump(&mut use_counts[ui], from.0 as usize, 1);
                            }
                        }
                    }
                } else {
                    for_each_op_use(&inst.op, &mut |val| {
                        if let Val::Reg(u) = val {
                            let ui = u.0 as usize;
                            if ui < n {
                                bump(&mut use_counts[ui], b, 1);
                            }
                        }
                    });
                }
            }
            for_each_term_use(&block.term, &mut |val| {
                if let Val::Reg(u) = val {
                    let ui = u.0 as usize;
                    if ui < n {
                        bump(&mut use_counts[ui], b, 1);
                    }
                }
            });
        }

        // Build per-block live summaries for each candidate VReg.
        let mut block_uses: Vec<Vec<BlockUse>> = vec![Vec::new(); n];
        let mut total_weight = vec![0.0f64; n];
        let mut total_call_weight = vec![0.0f64; n];
        let mut crosses_block = vec![false; n];
        let mut live_at_entry = vec![false; n];

        for iv in &intervals {
            let v = iv.reg.0 as usize;
            if v >= n {
                continue;
            }
            live_at_entry[v] = iv.start == 0;
            crosses_block[v] = bound_index.any_in(iv.start, iv.end);

            let set = &live[v];
            let remat_scale = if table_base.get(v).copied().unwrap_or(0) >= 8 {
                1.0
            } else if remat.get(v).is_some_and(|r| r.is_some()) {
                0.25
            } else {
                1.0
            };

            let mut bus: Vec<BlockUse> = Vec::new();
            for &(lo, hi) in set.runs() {
                let mut p = lo;
                while p <= hi {
                    let b = block_of_pos.get(p as usize).copied().unwrap_or(usize::MAX);
                    if b == usize::MAX {
                        p += 1;
                        continue;
                    }
                    let seg_lo = p;
                    let seg_hi = hi.min(bottoms[b]);
                    // Merge into existing BlockUse for b if already present.
                    let cnt = use_counts[v]
                        .iter()
                        .find(|(bb, _)| *bb == b)
                        .map_or(0, |&(_, c)| c);
                    let w = (cnt as f64) * block_freq[b] * remat_scale;

                    let mut c_cross = false;
                    let mut c_w = 0.0f64;
                    for &cp in call_index.inside(seg_lo, seg_hi) {
                        if set.contains(cp + 1) {
                            c_cross = true;
                            c_w += block_freq[b] * 2.0;
                        }
                    }
                    let mut clob_mask = 0u16;
                    for r in clobber_index.in_range(seg_lo, seg_hi) {
                        clob_mask |= reg_bit(r);
                    }
                    // Also check calls strictly inside [seg_lo, seg_hi] that clobber CALLER regs.
                    if let Some(last) = bus.last_mut().filter(|u| u.block == b) {
                        last.hi = last.hi.max(seg_hi);
                        last.call_weight += c_w;
                        last.crosses_call |= c_cross;
                        last.clobber_mask |= clob_mask;
                    } else {
                        bus.push(BlockUse {
                            block: b,
                            lo: seg_lo,
                            hi: seg_hi,
                            weight: w,
                            call_weight: c_w,
                            crosses_call: c_cross,
                            clobber_mask: clob_mask,
                        });
                    }
                    p = seg_hi.saturating_add(1);
                }
            }
            let tw: f64 = bus.iter().map(|u| u.weight).sum();
            let tcw: f64 = bus.iter().map(|u| u.call_weight).sum();
            // Boost loop-carried phis slightly so interpreter state stays in registers.
            total_weight[v] = if is_phi[v] { tw * 1.15 } else { tw };
            total_call_weight[v] = tcw;
            block_uses[v] = bus;
        }

        let mut no_split = vec![false; n];
        for block in &func.blocks {
            if let Term::IndirectBr { dests, .. } = &block.term {
                for to in dests {
                    let tpos = tops[to.0 as usize];
                    for v in 0..n {
                        if live[v].contains(tpos) {
                            no_split[v] = true;
                        }
                    }
                }
            }
        }

        FuncFacts {
            n,
            nb,
            no_fp,
            pool,
            candidate,
            is_phi,
            is_param,
            def_block,
            def_pos,
            tops,
            bottoms,
            block_of_pos,
            block_freq,
            loops,
            intervals,
            interval_of,
            live,
            occ_live,
            use_def_slots_o2,
            calls,
            call_index,
            bound_index,
            clobber_index,
            incoming,
            block_uses,
            total_weight,
            total_call_weight,
            crosses_block,
            live_at_entry,
            no_split,
        }
    }

    /// Allowed physical registers for a segment covering `runs` of `v`.
    #[allow(clippy::too_many_arguments)]
    pub fn allow_for(
        &self,
        v: usize,
        runs: &[(u32, u32)],
        crosses_call: bool,
        call_weight: f64,
        use_weight: f64,
        single_block: bool,
        clobber_mask: u16,
    ) -> Vec<Reg> {
        let mut allow = Vec::with_capacity(13);
        let caller_ok = !crosses_call || call_weight < use_weight;
        if crosses_call {
            for &r in self.pool {
                allow.push(r);
            }
            if caller_ok {
                for &r in &LEAF {
                    if clobber_mask & reg_bit(r) == 0 {
                        allow.push(r);
                    }
                }
            }
        } else {
            for &r in &LEAF {
                if clobber_mask & reg_bit(r) == 0 {
                    allow.push(r);
                }
            }
            for &r in self.pool {
                allow.push(r);
            }
        }
        if single_block && caller_ok {
            for &r in &TEMP {
                if clobber_mask & reg_bit(r) == 0 {
                    allow.push(r);
                }
            }
        }
        // Incoming register arguments occupy their ABI registers at position 0.
        let at_entry = runs.first().is_some_and(|&(lo, _)| lo == 0);
        if at_entry {
            for &(preg, phys) in &self.incoming {
                if preg.0 as usize != v {
                    allow.retain(|&r| r != phys);
                }
            }
        }
        allow
    }
}

/// Hole-aware occupancy table for all 16 GP registers.
/// Each register stores a sorted, non-overlapping list of `(lo, hi, seg_id)`.
#[derive(Clone)]
pub struct RegOccupancy {
    by_reg: [Vec<(u32, u32, usize)>; 16],
}

impl Default for RegOccupancy {
    fn default() -> Self {
        Self::new()
    }
}

impl RegOccupancy {
    pub fn new() -> Self {
        Self {
            by_reg: std::array::from_fn(|_| Vec::new()),
        }
    }

    /// Whether `reg` is completely free across every `(lo, hi)` in `runs`.
    pub fn is_free(&self, reg: Reg, runs: &[(u32, u32)]) -> bool {
        let list = &self.by_reg[reg_idx(reg)];
        if list.is_empty() || runs.is_empty() {
            return true;
        }
        // Two-pointer sweep (both `list` and `runs` are sorted & disjoint).
        let mut i = list.partition_point(|&(_, hi, _)| hi < runs[0].0);
        let mut j = 0;
        while i < list.len() && j < runs.len() {
            let (a0, a1, _) = list[i];
            let (b0, b1) = runs[j];
            if a1 < b0 {
                i += 1;
            } else if b1 < a0 {
                j += 1;
            } else {
                return false;
            }
        }
        true
    }

    /// Collect all distinct `seg_id`s in `reg` overlapping `runs`.
    pub fn overlapping(&self, reg: Reg, runs: &[(u32, u32)], out: &mut Vec<usize>) {
        out.clear();
        let list = &self.by_reg[reg_idx(reg)];
        if list.is_empty() || runs.is_empty() {
            return;
        }
        let mut i = list.partition_point(|&(_, hi, _)| hi < runs[0].0);
        let mut j = 0;
        while i < list.len() && j < runs.len() {
            let (a0, a1, id) = list[i];
            let (b0, b1) = runs[j];
            if a1 < b0 {
                i += 1;
            } else if b1 < a0 {
                j += 1;
            } else {
                if !out.contains(&id) {
                    out.push(id);
                }
                if a1 <= b1 {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
    }

    /// Insert `runs` for `seg_id` into `reg` (caller guarantees no overlap).
    pub fn insert(&mut self, reg: Reg, runs: &[(u32, u32)], seg_id: usize) {
        let list = &mut self.by_reg[reg_idx(reg)];
        for &(lo, hi) in runs {
            let pos = list.partition_point(|&(a0, _, _)| a0 < lo);
            list.insert(pos, (lo, hi, seg_id));
        }
    }

    /// Remove all entries belonging to `seg_id` from `reg`.
    pub fn remove(&mut self, reg: Reg, seg_id: usize) {
        let list = &mut self.by_reg[reg_idx(reg)];
        list.retain(|&(_, _, id)| id != seg_id);
    }

    /// Whether `reg` is free for `runs` except possibly overlapping `partner_id`
    /// solely at positions listed in `ok_pos` (copy/two-address coalescing).
    pub fn is_free_for_coalesce(
        &self,
        reg: Reg,
        runs: &[(u32, u32)],
        partner_id: usize,
        ok_pos: &[u32],
    ) -> bool {
        let list = &self.by_reg[reg_idx(reg)];
        if list.is_empty() || runs.is_empty() {
            return true;
        }
        let mut i = list.partition_point(|&(_, hi, _)| hi < runs[0].0);
        let mut j = 0;
        while i < list.len() && j < runs.len() {
            let (a0, a1, id) = list[i];
            let (b0, b1) = runs[j];
            if a1 < b0 {
                i += 1;
            } else if b1 < a0 {
                j += 1;
            } else {
                if id != partner_id {
                    return false;
                }
                let lo = a0.max(b0);
                let hi = a1.min(b1);
                for p in lo..=hi {
                    if !ok_pos.contains(&p) {
                        return false;
                    }
                }
                if a1 <= b1 {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
        true
    }

    /// Insert `runs` for `seg_id` into `reg`, trimming out any positions already
    /// occupied (used after coalescing at a shared copy/op position).
    pub fn insert_non_overlapping(&mut self, reg: Reg, runs: &[(u32, u32)], seg_id: usize) {
        let list = &mut self.by_reg[reg_idx(reg)];
        for &(mut lo, hi) in runs {
            let mut i = list.partition_point(|&(_, e, _)| e < lo);
            while lo <= hi {
                if i >= list.len() || list[i].0 > hi {
                    list.insert(i, (lo, hi, seg_id));
                    break;
                }
                let (a0, a1, _) = list[i];
                if lo < a0 {
                    list.insert(i, (lo, a0 - 1, seg_id));
                    i += 1;
                }
                lo = a1.saturating_add(1);
                i += 1;
            }
        }
    }
}

/// Helper: check if `CALLER` contains `r`.
#[inline]
pub fn is_caller_saved(r: Reg) -> bool {
    CALLER.contains(&r)
}
