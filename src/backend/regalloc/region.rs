//! Explicit live-range splitting around loops and calls (milestones M27 and
//! M47, `-O1` only).
//!
//! Linear scan gives each value one register, or none, for its whole
//! interval ([`super::linear`]). A value that lost that contest is reloaded
//! from its frame slot at every use, even when a loop or a call-free stretch
//! has a register to spare.
//!
//! This pass creates explicit split regions (separate intervals with
//! explicit reload points), avoiding the defects of hole-based splitting
//! ([`super::split`]):
//!
//! 1. **Loop-boundary splitting (M27):** A value defined before a loop and
//!    used in it lives in a callee-saved register inside the loop, loaded
//!    once from its slot at the end of the loop's preheader; outside the
//!    loop it stays in its slot. Because values are SSA and a spilled
//!    value's slot is written at its definition, the slot stays valid
//!    throughout and leaving the loop needs no store (Traub, Holloway and
//!    Smith, "Quality and Speed in Linear-scan Register Allocation",
//!    PLDI 1998; Wimmer and Mössenböck, "Optimized Interval Splitting in a
//!    Linear Scan Register Allocator", VEE 2005).
//! 2. **Call-boundary / hot-stretch splitting (M47):** A spilled value used
//!    two or more times in a call-free stretch of a basic block (or across
//!    a whole block when a callee-saved register is free) is loaded once
//!    from its slot right before its first use in that stretch into a free
//!    `LEAF` or `POOL` register and kept there until its last use in the
//!    stretch. No store-back is needed because the value is SSA and its
//!    slot is already valid.

use super::super::bir::*;
use super::super::isel::Reg;
use super::super::verify::{for_each_op_use, predecessors, term_uses};
use super::cost::{Costs, ENTRY_FREQ};
use super::liveness::{ClobberIndex, Interval, PosIndex};
use super::{Alloc, LEAF, POOL, POOL_FP};

/// Where a split region reloads its value from its frame slot into `home`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitReload {
    /// Load at the end of block `b` (just before its terminator), used for
    /// loop preheaders.
    BlockEnd(usize),
    /// Load immediately before instruction position `pos`, used for
    /// intra-block / call-boundary hot stretches.
    BeforePos(u32),
}

/// A value that lives in `home` across `ranges` and in its slot elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub reg: VReg,
    pub home: Reg,
    /// Explicit reload points where the value is loaded from its slot into
    /// `home`.
    pub reloads: Vec<SplitReload>,
    /// Sorted, disjoint positions where the value is in `home`, within the
    /// value's interval.
    pub ranges: Vec<(u32, u32)>,
}

/// Interval checks allowed per function when looking for a register
/// (compile-time cap).
pub const CHECK_MAX: usize = 1 << 21;

/// Loop-split candidates considered per function.
pub const CAND_MAX: usize = 256;

/// Call-boundary / hot-stretch split candidates considered per function.
pub const STRETCH_CAND_MAX: usize = 256;

impl Alloc {
    /// The home `reg` has at `pos` from an explicit split region, if any.
    pub fn region_home(&self, reg: VReg, pos: u32) -> Option<Reg> {
        if self.regions.is_empty() {
            return None;
        }
        let lo = self.regions.partition_point(|r| r.reg < reg);
        for r in &self.regions[lo..] {
            if r.reg != reg {
                break;
            }
            let i = r.ranges.partition_point(|&(_, e)| e < pos);
            if r.ranges.get(i).is_some_and(|&(s, _)| s <= pos) {
                return Some(r.home);
            }
        }
        None
    }

    /// Whether any split region emits a reload at the end of block `b`.
    pub fn has_block_end_reload(&self, b: usize) -> bool {
        self.regions
            .iter()
            .any(|g| g.reloads.contains(&SplitReload::BlockEnd(b)))
    }

    /// Whether any split region emits a reload immediately before `pos`.
    pub fn has_pos_reload(&self, pos: u32) -> bool {
        self.regions
            .iter()
            .any(|g| g.reloads.contains(&SplitReload::BeforePos(pos)))
    }

    /// M47 review: whether a split reload emitted immediately before one of
    /// the positions `from..=to` writes register `name` (for example
    /// `"%rbx"`). A folded address that names that register between those
    /// positions would then read the reloaded value.
    pub fn pos_reload_writes(&self, from: u32, to: u32, name: &str) -> bool {
        self.regions.iter().any(|g| {
            g.home.name(8) == name
                && g.reloads
                    .iter()
                    .any(|r| matches!(r, SplitReload::BeforePos(p) if *p >= from && *p <= to))
        })
    }
}

fn merge(mut v: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    v.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (s, e) in v {
        if let Some(last) = out.last_mut() {
            if s <= last.1.saturating_add(1) {
                last.1 = last.1.max(e);
                continue;
            }
        }
        out.push((s, e));
    }
    out
}

fn o2_busy(a: &Alloc, r: Reg, s: u32, e: u32) -> bool {
    let Some(o2) = a.o2.as_deref() else {
        return false;
    };
    o2.segments.iter().any(|segs| {
        segs.iter()
            .any(|&(lo, hi, reg)| reg == r && lo <= e && s <= hi)
    })
}

fn overlaps(ranges: &[(u32, u32)], s: u32, e: u32) -> bool {
    let i = ranges.partition_point(|&(_, re)| re < s);
    ranges.get(i).is_some_and(|&(rs, _)| rs <= e)
}

/// Split spilled values around loops (M27) and call-free hot stretches
/// (M47). Fills [`Alloc::regions`], may take homes from cheaper values for
/// loop splits, and rebuilds [`Alloc::used`].
#[allow(clippy::too_many_arguments)]
pub fn assign(
    func: &Function,
    a: &mut Alloc,
    intervals: &[Interval],
    allow_of: &[Vec<Reg>],
    costs: &Costs,
    tops: &[u32],
    bottoms: &[u32],
    clobber_index: &ClobberIndex,
    call_index: &PosIndex,
    no_fp: bool,
) {
    let nb = func.blocks.len();
    let n = a.home.len();
    if nb == 0 {
        return;
    }
    let freq = |b: usize| costs.freq.get(b).copied().unwrap_or(1);
    let mut iv_of = vec![u32::MAX; n];
    for (i, iv) in intervals.iter().enumerate() {
        if let Some(slot) = iv_of.get_mut(iv.reg.0 as usize) {
            *slot = i as u32;
        }
    }
    let mut def_block = vec![usize::MAX; n];
    let mut def_pos = vec![0u32; n];
    for (b, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[b];
        for inst in &block.insts {
            let is_phi = matches!(inst.op, Op::Phi { .. });
            if !is_phi {
                pos += 1;
            }
            if let Some(d) = inst.def {
                let du = d.0 as usize;
                if du < n {
                    def_block[du] = b;
                    def_pos[du] = if is_phi { tops[b] } else { pos };
                }
            }
        }
    }

    // Homed intervals per callee-saved register.
    let mut by_pool: Vec<Vec<u32>> = vec![Vec::new(); POOL.len()];
    let pidx = |r: Reg| POOL.iter().position(|&p| p == r);
    for (i, iv) in intervals.iter().enumerate() {
        if let Some(k) = a
            .home
            .get(iv.reg.0 as usize)
            .copied()
            .flatten()
            .and_then(pidx)
        {
            by_pool[k].push(i as u32);
        }
    }
    let mut used: Vec<bool> = POOL.iter().map(|r| a.used.contains(r)).collect();
    let mut granted: Vec<Region> = Vec::new();
    let mut budget = CHECK_MAX;

    // --- Phase 1 (M27): loop-boundary splitting ---
    let loop_splittable = |v: usize, a: &Alloc| {
        v < n
            && a.home[v].is_none()
            && !a.o2_has_segments(VReg(v as u32))
            && a.o2_remat(VReg(v as u32)).is_none()
            && iv_of[v] != u32::MAX
            && allow_of
                .get(v)
                .is_some_and(|al| al.iter().any(|r| POOL.contains(r)))
    };
    if !costs.loops.is_empty() && (0..n).any(|v| loop_splittable(v, a)) {
        let preds = predecessors(func);
        let mut in_loop = vec![u32::MAX; nb];
        // (benefit, loop, value)
        let mut cands: Vec<(u64, usize, u32)> = Vec::new();
        let mut weight: Vec<u64> = vec![0; n];
        let mut touched: Vec<u32> = Vec::new();
        let mut pres: Vec<Vec<usize>> = vec![Vec::new(); costs.loops.len()];
        for (li, l) in costs.loops.iter().enumerate() {
            let h = l.header;
            for &b in &l.body {
                in_loop[b] = li as u32;
            }
            let outside: Vec<usize> = preds[h]
                .iter()
                .map(|p| p.0 as usize)
                .filter(|&p| p < nb && in_loop[p] != li as u32)
                .collect();
            // M47: allow loops with up to 8 outside entry blocks when every
            // entry edge is an unconditional branch to the header (covers
            // interpreter dispatch loops without a single preheader).
            if outside.is_empty()
                || outside.len() > 8
                || !outside
                    .iter()
                    .all(|&p| matches!(func.blocks[p].term, Term::Br(to) if to.0 as usize == h))
            {
                continue;
            }
            pres[li] = outside;
            let add = |val: &Val, w: u64, weight: &mut Vec<u64>, touched: &mut Vec<u32>| {
                if let Val::Reg(r) = val {
                    let v = r.0 as usize;
                    if loop_splittable(v, a) {
                        if def_block[v] != usize::MAX && in_loop[def_block[v]] == li as u32 {
                            return;
                        }
                        if weight[v] == 0 {
                            touched.push(v as u32);
                        }
                        weight[v] = weight[v].saturating_add(w);
                    }
                }
            };
            for &b in &l.body {
                let w = freq(b);
                for inst in &func.blocks[b].insts {
                    match &inst.op {
                        Op::Phi { incoming, .. } => {
                            for (val, from) in incoming {
                                let f = from.0 as usize;
                                if f < nb && in_loop[f] == li as u32 {
                                    add(val, freq(f), &mut weight, &mut touched);
                                }
                            }
                        }
                        op => for_each_op_use(op, &mut |v| add(v, w, &mut weight, &mut touched)),
                    }
                }
                for v in term_uses(&func.blocks[b].term) {
                    add(v, w, &mut weight, &mut touched);
                }
            }
            let reload: u64 = pres[li]
                .iter()
                .fold(0u64, |acc, &p| acc.saturating_add(freq(p)));
            for v in touched.drain(..) {
                let w = std::mem::take(&mut weight[v as usize]);
                if w > reload {
                    cands.push((w - reload, li, v));
                }
            }
        }
        if !cands.is_empty() {
            cands.sort_unstable_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
            cands.truncate(CAND_MAX);
            for (benefit, li, v) in cands {
                let vu = v as usize;
                if a.home[vu].is_some() {
                    continue;
                }
                let l = &costs.loops[li];
                let iv = intervals[iv_of[vu] as usize];
                let clip = |s: u32, e: u32| {
                    let (s, e) = (s.max(iv.start), e.min(iv.end));
                    (s <= e).then_some((s, e))
                };
                let mut ranges: Vec<(u32, u32)> = l
                    .body
                    .iter()
                    .filter_map(|&b| clip(tops[b], bottoms[b]))
                    .collect();
                let entry_preds = &pres[li];
                let mut all_live = true;
                for &pre in entry_preds {
                    match clip(bottoms[pre], bottoms[pre]) {
                        Some(p) => ranges.push(p),
                        None => {
                            all_live = false;
                            break;
                        }
                    }
                }
                if !all_live {
                    continue;
                }
                let ranges = merge(ranges);
                // Overlaps an earlier split of the same value (nested loops).
                if granted
                    .iter()
                    .any(|g| g.reg.0 == v && ranges.iter().any(|&(s, e)| overlaps(&g.ranges, s, e)))
                {
                    continue;
                }
                let mut best: Option<(u64, Reg, Vec<u32>)> = None;
                for &r in &allow_of[vu] {
                    let Some(k) = pidx(r) else { continue };
                    if ranges.iter().any(|&(s, e)| o2_busy(a, r, s, e)) {
                        continue;
                    }
                    if granted.iter().any(|g| {
                        g.home == r && ranges.iter().any(|&(s, e)| overlaps(&g.ranges, s, e))
                    }) {
                        continue;
                    }
                    let mut victims: Vec<u32> = Vec::new();
                    let mut price: u64 = if used[k] { 0 } else { 2 * ENTRY_FREQ };
                    for &i in &by_pool[k] {
                        if budget == 0 {
                            break;
                        }
                        budget -= 1;
                        let w = intervals[i as usize];
                        if overlaps(&ranges, w.start, w.end) {
                            victims.push(i);
                            price = price.saturating_add(
                                costs.spill.get(w.reg.0 as usize).copied().unwrap_or(0),
                            );
                        }
                    }
                    if budget == 0 {
                        break;
                    }
                    if price < benefit && best.as_ref().is_none_or(|(p, _, _)| price < *p) {
                        best = Some((price, r, victims));
                    }
                }
                if budget == 0 {
                    break;
                }
                let Some((_, r, victims)) = best else {
                    continue;
                };
                let k = pidx(r).expect("a POOL register");
                for &i in &victims {
                    a.home[intervals[i as usize].reg.0 as usize] = None;
                }
                by_pool[k].retain(|i| !victims.contains(i));
                used[k] = true;
                granted.push(Region {
                    reg: VReg(v),
                    home: r,
                    reloads: entry_preds
                        .iter()
                        .map(|&pre| SplitReload::BlockEnd(pre))
                        .collect(),
                    ranges,
                });
            }
        }
    }

    // --- Phase 2 (M47): call-boundary / hot-stretch explicit splitting ---
    // For spilled values used >= 2 times in a call-free stretch of a basic
    // block (or across a whole block with a free callee-saved register),
    // load once before the first use into a free register.
    if budget > 0 {
        assign_call_splits(
            func,
            a,
            intervals,
            &iv_of,
            &def_block,
            &def_pos,
            costs,
            tops,
            bottoms,
            clobber_index,
            call_index,
            no_fp,
            &by_pool,
            &mut used,
            &mut granted,
            &mut budget,
        );
    }

    if granted.is_empty() {
        return;
    }
    granted.sort_by_key(|g| (g.reg, g.ranges.first().copied()));
    a.regions = granted;
    let live: Vec<Reg> = a
        .home
        .iter()
        .flatten()
        .copied()
        .chain(a.regions.iter().map(|g| g.home))
        .collect();
    a.used = POOL.iter().copied().filter(|r| live.contains(r)).collect();
}

/// M47 review: the last position whose clobbers can run before the use at
/// `e` is read. A use in a terminator's operands (outgoing phi values, a
/// `switch`) sits at the terminator position. Otherwise the block's
/// terminator setup runs before a fused compare that is the last
/// instruction reads its operands: a thread-local lookup there (for a
/// successor phi) clobbers every caller-saved register, and an `i128`
/// `switch` uses `%r8`. So a stretch ending at the last instruction of its
/// block is checked through the terminator.
/// A load folded into a later compare (`fuse_load_cmp`: load then `icmp`,
/// or load, `and`, `icmp`) reads its address registers at the compare, one
/// or two instructions after the load, so a stretch whose last use is
/// within three positions of the terminator is also checked through the
/// terminator. The wider window is conservative: it can only refuse a
/// caller-saved register.
pub(super) fn stretch_clobber_end(e: u32, tops: &[u32], bottoms: &[u32]) -> u32 {
    for (b, &bot) in bottoms.iter().enumerate() {
        if tops[b] <= e && e <= bot {
            return if e + 3 >= bot { bot } else { e };
        }
    }
    e
}

#[allow(clippy::too_many_arguments)]
fn assign_call_splits(
    func: &Function,
    a: &Alloc,
    intervals: &[Interval],
    iv_of: &[u32],
    def_block: &[usize],
    def_pos: &[u32],
    costs: &Costs,
    tops: &[u32],
    bottoms: &[u32],
    clobber_index: &ClobberIndex,
    call_index: &PosIndex,
    no_fp: bool,
    by_pool: &[Vec<u32>],
    used: &mut [bool],
    granted: &mut Vec<Region>,
    budget: &mut usize,
) {
    let n = a.home.len();
    let pool: &[Reg] = if no_fp { &POOL } else { &POOL_FP };
    let is_spilled = |v: usize| {
        v < n
            && a.home[v].is_none()
            && !a.o2_has_segments(VReg(v as u32))
            && a.o2_remat(VReg(v as u32)).is_none()
            && iv_of[v] != u32::MAX
    };
    if !(0..n).any(is_spilled) {
        return;
    }
    // Homed intervals per LEAF register.
    let mut by_leaf: Vec<Vec<u32>> = vec![Vec::new(); LEAF.len()];
    let lidx = |r: Reg| LEAF.iter().position(|&p| p == r);
    for (i, iv) in intervals.iter().enumerate() {
        if let Some(k) = a
            .home
            .get(iv.reg.0 as usize)
            .copied()
            .flatten()
            .and_then(lidx)
        {
            by_leaf[k].push(i as u32);
        }
    }

    // Collect candidate stretches: (benefit, vreg, start, end, pool_only)
    let mut cands: Vec<(u64, u32, u32, u32, bool)> = Vec::new();
    let mut uses_in_block: Vec<(u32, u32)> = Vec::new();
    for (b, block) in func.blocks.iter().enumerate() {
        let w = costs.freq.get(b).copied().unwrap_or(1);
        let top = tops[b];
        let bot = bottoms[b];
        if bot <= top + 1 {
            continue;
        }
        uses_in_block.clear();
        let mut pos = top;
        for inst in &block.insts {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            let p = pos;
            for_each_op_use(&inst.op, &mut |val| {
                if let Val::Reg(r) = val {
                    let vu = r.0 as usize;
                    if is_spilled(vu) && (def_block[vu] != b || p > def_pos[vu]) {
                        uses_in_block.push((r.0, p));
                    }
                }
            });
        }
        for val in term_uses(&block.term) {
            if let Val::Reg(r) = val {
                let vu = r.0 as usize;
                if is_spilled(vu) && (def_block[vu] != b || bot > def_pos[vu]) {
                    uses_in_block.push((r.0, bot));
                }
            }
        }
        // Also count outgoing phi uses on edges from `b` at `bot`.
        for to in block.term.successors() {
            let Some(succ) = func.blocks.get(to.0 as usize) else {
                continue;
            };
            for inst in &succ.insts {
                let Op::Phi { incoming, .. } = &inst.op else {
                    break;
                };
                for (val, from) in incoming {
                    if from.0 as usize == b {
                        if let Val::Reg(r) = val {
                            let vu = r.0 as usize;
                            if is_spilled(vu) && (def_block[vu] != b || bot > def_pos[vu]) {
                                uses_in_block.push((r.0, bot));
                            }
                        }
                    }
                }
            }
        }
        if uses_in_block.len() < 2 {
            continue;
        }
        uses_in_block.sort_unstable();
        let block_calls = call_index.inside(top, bot + 1);
        let mut i = 0;
        while i < uses_in_block.len() {
            let v = uses_in_block[i].0;
            let mut j = i + 1;
            while j < uses_in_block.len() && uses_in_block[j].0 == v {
                j += 1;
            }
            let slice = &uses_in_block[i..j];
            i = j;
            if slice.len() < 2 {
                continue;
            }
            let iv = intervals[iv_of[v as usize] as usize];
            // 1. Call-free sub-stretches (eligible for LEAF or POOL).
            let mut seg_start = 0usize;
            for &c in block_calls {
                let mut seg_end = seg_start;
                while seg_end < slice.len() && slice[seg_end].1 < c {
                    seg_end += 1;
                }
                if seg_end - seg_start >= 3 {
                    let s = slice[seg_start].1;
                    let e = slice[seg_end - 1].1;
                    let same_block_no_call = def_block[v as usize] == b
                        && !block_calls
                            .iter()
                            .any(|&c| def_pos[v as usize] < c && c < s);
                    if !same_block_no_call && s < bot && s >= iv.start && e <= iv.end {
                        let count = (seg_end - seg_start) as u64;
                        cands.push(((count - 1).saturating_mul(w), v, s, e, false));
                    }
                }
                seg_start = seg_end;
                while seg_start < slice.len() && slice[seg_start].1 <= c {
                    seg_start += 1;
                }
            }
            if slice.len() - seg_start >= 3 {
                let s = slice[seg_start].1;
                let e = slice[slice.len() - 1].1;
                let same_block_no_call = def_block[v as usize] == b
                    && !block_calls
                        .iter()
                        .any(|&c| def_pos[v as usize] < c && c < s);
                if !same_block_no_call && s < bot && s >= iv.start && e <= iv.end {
                    let count = (slice.len() - seg_start) as u64;
                    cands.push(((count - 1).saturating_mul(w), v, s, e, false));
                }
            }
            // 2. Whole-block span across calls (POOL-only, since POOL
            // survives ABI calls without per-call save/restore).
            if !block_calls.is_empty() && slice.len() >= 3 {
                let s = slice[0].1;
                let e = slice[slice.len() - 1].1;
                if s < bot
                    && s >= iv.start
                    && e <= iv.end
                    && block_calls.iter().any(|&c| s <= c && c <= e)
                {
                    let count = slice.len() as u64;
                    cands.push(((count - 1).saturating_mul(w), v, s, e, true));
                }
            }
        }
    }
    if cands.is_empty() {
        return;
    }
    cands.sort_unstable_by(|x, y| {
        y.0.cmp(&x.0)
            .then(x.1.cmp(&y.1))
            .then(x.2.cmp(&y.2))
            .then(x.3.cmp(&y.3))
    });
    cands.truncate(STRETCH_CAND_MAX);

    let pidx = |r: Reg| POOL.iter().position(|&p| p == r);
    for (benefit, v, s, e, pool_only) in cands {
        if *budget == 0 {
            break;
        }
        if granted
            .iter()
            .any(|g| g.reg.0 == v && overlaps(&g.ranges, s, e))
        {
            continue;
        }
        let clobbered = clobber_index.in_range(s, stretch_clobber_end(e, tops, bottoms));
        let mut chosen: Option<Reg> = None;
        if !pool_only {
            for (k, &r) in LEAF.iter().enumerate() {
                if clobbered.contains(&r) || o2_busy(a, r, s, e) {
                    continue;
                }
                if granted
                    .iter()
                    .any(|g| g.home == r && overlaps(&g.ranges, s, e))
                {
                    continue;
                }
                let mut busy = false;
                for &idx in &by_leaf[k] {
                    if *budget == 0 {
                        busy = true;
                        break;
                    }
                    *budget -= 1;
                    let w = intervals[idx as usize];
                    if w.start <= e && s <= w.end {
                        busy = true;
                        break;
                    }
                }
                if !busy {
                    chosen = Some(r);
                    break;
                }
            }
        }
        if chosen.is_none() && *budget > 0 {
            let mut best_pool: Option<(u64, Reg)> = None;
            for &r in pool {
                if clobbered.contains(&r) || o2_busy(a, r, s, e) {
                    continue;
                }
                let Some(k) = pidx(r) else { continue };
                let price: u64 = if used[k] { 0 } else { 2 * ENTRY_FREQ };
                if price >= benefit {
                    continue;
                }
                if best_pool.is_some_and(|(p, _)| price >= p) {
                    continue;
                }
                if granted
                    .iter()
                    .any(|g| g.home == r && overlaps(&g.ranges, s, e))
                {
                    continue;
                }
                let mut busy = false;
                for &idx in &by_pool[k] {
                    if *budget == 0 {
                        busy = true;
                        break;
                    }
                    *budget -= 1;
                    let w = intervals[idx as usize];
                    if w.start <= e && s <= w.end {
                        busy = true;
                        break;
                    }
                }
                if !busy {
                    best_pool = Some((price, r));
                    if price == 0 {
                        break;
                    }
                }
            }
            chosen = best_pool.map(|(_, r)| r);
        }
        let Some(r) = chosen else { continue };
        if let Some(k) = pidx(r) {
            used[k] = true;
        }
        granted.push(Region {
            reg: VReg(v),
            home: r,
            reloads: vec![SplitReload::BeforePos(s)],
            ranges: vec![(s, e)],
        });
    }
}
