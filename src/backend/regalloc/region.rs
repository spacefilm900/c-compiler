//! Live-range splitting around loops (milestone M27, `-O1` only).
//!
//! Linear scan gives each value one register, or none, for its whole
//! interval ([`super::linear`]). A value defined before a loop and used
//! in it that lost that contest is reloaded from its frame slot at every
//! use inside the loop, even when the loop itself has a register to
//! spare, or one held by a value that is barely used there. This pass
//! splits such a value at the loop boundary: inside the loop it lives in
//! a callee-saved register, loaded once from its slot at the end of the
//! loop's preheader; outside the loop it stays in its slot. Values are
//! SSA and a spilled value's slot is written at its definition, which is
//! outside the loop, so the slot stays valid throughout and leaving the
//! loop needs no store (the split of Traub, Holloway and Smith, "Quality
//! and Speed in Linear-scan Register Allocation", PLDI 1998, and of
//! Wimmer and Mössenböck, "Optimized Interval Splitting in a Linear Scan
//! Register Allocator", VEE 2005, which also moves spill and reload code
//! out of loops to the block boundaries with the lowest frequency).
//!
//! A loop qualifies when its header has a single predecessor outside the
//! loop and that predecessor ends in a plain branch to the header (the
//! preheader). The loop is entered only through that edge, so a register
//! loaded there and written by nothing else in the loop holds the value at
//! every position of the loop. The register must be in the value's
//! allowed set (which already respects clobbers over its whole interval)
//! and callee-saved, so calls inside the loop keep it. Where another value
//! holds it inside the loop, that value is spilled instead when its
//! estimated cost ([`super::cost`]) is below the loop's saving: the
//! frequency-weighted uses of the split value in the loop, less the
//! reload in the preheader.

use super::super::bir::*;
use super::super::isel::Reg;
use super::super::verify::{for_each_op_use, predecessors, term_uses};
use super::cost::{Costs, ENTRY_FREQ};
use super::liveness::Interval;
use super::{Alloc, LEAF, POOL};

/// A value that lives in `home` inside a loop and in its slot elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub reg: VReg,
    pub home: Reg,
    /// The preheader, whose end loads the value into `home`.
    pub pre: usize,
    /// Sorted, disjoint positions where the value is in `home`: the loop's
    /// blocks and the preheader's bottom, within the value's interval.
    pub ranges: Vec<(u32, u32)>,
}

/// Registers a split may use: callee-saved ones anywhere, and the
/// caller-saved homes in a loop without ABI calls.
const REGS: [Reg; 10] = [
    Reg::Bx, Reg::R12, Reg::R13, Reg::R14, Reg::R15, Reg::Bp,
    Reg::Di, Reg::Si, Reg::R8, Reg::R9,
];

/// Interval checks allowed per function when looking for a register
/// (compile-time cap).
pub const CHECK_MAX: usize = 1 << 21;

/// Candidates considered per function.
pub const CAND_MAX: usize = 256;

impl Alloc {
    /// The home `reg` has at `pos` from a loop split, if any.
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
}

/// M27 experiment switch: `HCC_M27_NOLEAF=1` keeps splits to callee-saved registers.
fn leaf_split_enabled() -> bool {
    std::env::var_os("HCC_M27_NOLEAF").is_none()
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

fn overlaps(ranges: &[(u32, u32)], s: u32, e: u32) -> bool {
    let i = ranges.partition_point(|&(_, re)| re < s);
    ranges.get(i).is_some_and(|&(rs, _)| rs <= e)
}

/// Split spilled values around loops (see the module comment). Fills
/// [`Alloc::regions`], may take homes from cheaper values, and rebuilds
/// [`Alloc::used`].
pub fn assign(
    func: &Function,
    a: &mut Alloc,
    intervals: &[Interval],
    allow_of: &[Vec<Reg>],
    costs: &Costs,
    calls: &[u32],
    tops: &[u32],
    bottoms: &[u32],
) {
    let nb = func.blocks.len();
    let n = a.home.len();
    if costs.loops.is_empty() || nb == 0 {
        return;
    }
    let freq = |b: usize| costs.freq.get(b).copied().unwrap_or(1);
    let mut iv_of = vec![u32::MAX; n];
    for (i, iv) in intervals.iter().enumerate() {
        if let Some(slot) = iv_of.get_mut(iv.reg.0 as usize) {
            *slot = i as u32;
        }
    }
    // A value can be split if it is spilled, may use a callee-saved
    // register, and is a general-purpose value with an interval.
    let splittable = |v: usize, a: &Alloc| {
        v < n
            && a.home[v].is_none()
            && iv_of[v] != u32::MAX
            && allow_of.get(v).is_some_and(|al| al.iter().any(|r| REGS.contains(r)))
    };
    if !(0..n).any(|v| splittable(v, a)) {
        return;
    }
    let mut def_block = vec![usize::MAX; n];
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if let Some(slot) = def_block.get_mut(d.0 as usize) {
                    *slot = b;
                }
            }
        }
    }
    let preds = predecessors(func);
    let mut in_loop = vec![u32::MAX; nb];
    // (benefit, loop, value)
    let mut cands: Vec<(u64, usize, u32)> = Vec::new();
    let mut weight: Vec<u64> = vec![0; n];
    let mut touched: Vec<u32> = Vec::new();
    let mut pres: Vec<usize> = vec![usize::MAX; costs.loops.len()];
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
        let [pre] = outside[..] else { continue };
        if !matches!(func.blocks[pre].term, Term::Br(to) if to.0 as usize == h) {
            continue;
        }
        pres[li] = pre;
        let add = |val: &Val, w: u64, weight: &mut Vec<u64>, touched: &mut Vec<u32>| {
            if let Val::Reg(r) = val {
                let v = r.0 as usize;
                if splittable(v, a) {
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
        let reload = freq(pre);
        for v in touched.drain(..) {
            let w = std::mem::take(&mut weight[v as usize]);
            if w > reload {
                cands.push((w - reload, li, v));
            }
        }
    }
    if cands.is_empty() {
        return;
    }
    cands.sort_unstable_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    cands.truncate(CAND_MAX);
    // Homed intervals per callee-saved register.
    let mut by_reg: Vec<Vec<u32>> = vec![Vec::new(); REGS.len()];
    let pidx = |r: Reg| REGS.iter().position(|&p| p == r);
    for (i, iv) in intervals.iter().enumerate() {
        if let Some(k) = a.home.get(iv.reg.0 as usize).copied().flatten().and_then(pidx) {
            by_reg[k].push(i as u32);
        }
    }
    // Caller-saved registers need no prologue save.
    let mut used: Vec<bool> = REGS.iter().map(|r| a.used.contains(r) || LEAF.contains(r)).collect();
    let mut granted: Vec<Region> = Vec::new();
    let mut budget = CHECK_MAX;
    let mut calls = calls.to_vec();
    calls.sort_unstable();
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
        let mut ranges: Vec<(u32, u32)> =
            l.body.iter().filter_map(|&b| clip(tops[b], bottoms[b])).collect();
        let pre = pres[li];
        match clip(bottoms[pre], bottoms[pre]) {
            Some(p) => ranges.push(p),
            None => continue,
        }
        let ranges = merge(ranges);
        let has_call = ranges.iter().any(|&(s, e)| {
            let i = calls.partition_point(|&c| c < s);
            calls.get(i).is_some_and(|&c| c <= e)
        });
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
            if LEAF.contains(&r) && (has_call || !leaf_split_enabled()) {
                continue;
            }
            if granted
                .iter()
                .any(|g| g.home == r && ranges.iter().any(|&(s, e)| overlaps(&g.ranges, s, e)))
            {
                continue;
            }
            let mut victims: Vec<u32> = Vec::new();
            let mut price: u64 = if used[k] { 0 } else { 2 * ENTRY_FREQ };
            for &i in &by_reg[k] {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                let w = intervals[i as usize];
                if overlaps(&ranges, w.start, w.end) {
                    victims.push(i);
                    price = price.saturating_add(costs.spill.get(w.reg.0 as usize).copied().unwrap_or(0));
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
        let Some((_, r, victims)) = best else { continue };
        let k = pidx(r).expect("a split register");
        for &i in &victims {
            a.home[intervals[i as usize].reg.0 as usize] = None;
        }
        by_reg[k].retain(|i| !victims.contains(i));
        used[k] = true;
        granted.push(Region {
            reg: VReg(v),
            home: r,
            pre,
            ranges,
        });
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
