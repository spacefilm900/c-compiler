//! Hole-aware priority XMM register allocation for M49 (`-O2`).
//!
//! Uses exact `PosSet` live ranges, `Estimate`-weighted spill costs,
//! eviction of lower-priority intervals, and exact `xmm_call_saves`.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::super::super::bir::*;
use super::super::super::isel::Xmm;
use super::super::coalesce::PosSet;
use super::super::{fits_xmm, incoming_xmm_args, is_fixed_alloca, Alloc, XMM_POOL};
use super::ranges::FuncFacts;

#[derive(Clone, Copy)]
struct XmmItem {
    priority: f64,
    id: usize,
}
impl PartialEq for XmmItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for XmmItem {}
impl PartialOrd for XmmItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for XmmItem {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .total_cmp(&other.priority)
            .then_with(|| other.id.cmp(&self.id))
    }
}

struct XmmOcc {
    by_reg: [Vec<(u32, u32, usize)>; 16],
}

impl XmmOcc {
    fn new() -> Self {
        Self {
            by_reg: std::array::from_fn(|_| Vec::new()),
        }
    }
    fn is_free(&self, r: Xmm, runs: &[(u32, u32)]) -> bool {
        let list = &self.by_reg[r.0 as usize];
        if list.is_empty() || runs.is_empty() {
            return true;
        }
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
    fn overlapping(&self, r: Xmm, runs: &[(u32, u32)], out: &mut Vec<usize>) {
        out.clear();
        let list = &self.by_reg[r.0 as usize];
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
    fn insert(&mut self, r: Xmm, runs: &[(u32, u32)], id: usize) {
        let list = &mut self.by_reg[r.0 as usize];
        for &(lo, hi) in runs {
            let pos = list.partition_point(|&(a0, _, _)| a0 < lo);
            list.insert(pos, (lo, hi, id));
        }
    }
    fn remove(&mut self, r: Xmm, id: usize) {
        self.by_reg[r.0 as usize].retain(|&(_, _, x)| x != id);
    }
}

/// Allocate SSE registers (`%xmm2`–`%xmm15`) using exact live-range holes
/// and `Estimate`-weighted spill costs.
pub fn allocate_xmm(func: &Function, a: &mut Alloc, facts: &FuncFacts) {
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

    let intervals = super::super::liveness::intervals(func, &candidate);
    if intervals.is_empty() {
        a.xmm_home = vec![None; n];
        a.xmm_saved = Vec::new();
        a.xmm_call_saves = vec![Vec::new(); facts.calls.len()];
        return;
    }

    let incoming = incoming_xmm_args(func);
    let mut hints: Vec<Vec<Xmm>> = vec![Vec::new(); n];
    for &(preg, phys) in &incoming {
        let vi = preg.0 as usize;
        if vi < n && !hints[vi].contains(&phys) {
            hints[vi].push(phys);
        }
    }
    for (v, phys) in super::super::super::call::xmm_call_arg_regs(func) {
        let vi = v.0 as usize;
        if vi < n && !hints[vi].contains(&phys) {
            hints[vi].push(phys);
        }
    }

    // Build per-interval priority and allowed list.
    struct XmmNode {
        reg: VReg,
        runs: Vec<(u32, u32)>,
        allow: Vec<Xmm>,
        priority: f64,
        assigned: Option<Xmm>,
        evictions: u8,
    }

    let mut nodes: Vec<XmmNode> = Vec::with_capacity(intervals.len());
    for iv in &intervals {
        let v = iv.reg.0 as usize;
        let set: &PosSet = &facts.live[v];
        let runs: Vec<(u32, u32)> = if set.runs().is_empty() {
            vec![(iv.start, iv.end)]
        } else {
            set.runs().to_vec()
        };
        let len: u32 = runs
            .iter()
            .map(|&(lo, hi)| hi.saturating_sub(lo).saturating_add(1))
            .sum::<u32>()
            .max(1);
        // Compute Estimate-weighted use/def weight across the runs.
        let mut weight = 0.0f64;
        for &(lo, hi) in &runs {
            let mut p = lo;
            while p <= hi {
                let b = facts
                    .block_of_pos
                    .get(p as usize)
                    .copied()
                    .unwrap_or(usize::MAX);
                if b != usize::MAX {
                    weight += facts.block_freq[b];
                    p = facts.bottoms[b].saturating_add(1);
                } else {
                    p += 1;
                }
            }
        }
        let mut allow: Vec<Xmm> = XMM_POOL.to_vec();
        if iv.start == 0 {
            for &(preg, px) in &incoming {
                if preg != iv.reg {
                    allow.retain(|&r| r != px);
                }
            }
        }
        if let Some(h) = hints.get(v) {
            let mut ordered = Vec::with_capacity(allow.len());
            for &r in h {
                if allow.contains(&r) && !ordered.contains(&r) {
                    ordered.push(r);
                }
            }
            for &r in &allow {
                if !ordered.contains(&r) {
                    ordered.push(r);
                }
            }
            allow = ordered;
        }
        nodes.push(XmmNode {
            reg: iv.reg,
            runs,
            allow,
            priority: weight / (len as f64).powf(0.5),
            assigned: None,
            evictions: 0,
        });
    }

    let mut occ = XmmOcc::new();
    let mut heap = BinaryHeap::new();
    for (id, node) in nodes.iter().enumerate() {
        heap.push(XmmItem {
            priority: node.priority,
            id,
        });
    }

    let mut ov = Vec::new();
    while let Some(item) = heap.pop() {
        let id = item.id;
        if nodes[id].assigned.is_some() {
            continue;
        }
        // 1. Try a free register in preference order.
        let mut chosen = None;
        for &r in &nodes[id].allow {
            if occ.is_free(r, &nodes[id].runs) {
                chosen = Some(r);
                break;
            }
        }
        if let Some(r) = chosen {
            occ.insert(r, &nodes[id].runs, id);
            nodes[id].assigned = Some(r);
            continue;
        }
        // 2. Try evicting strictly lower-priority occupants.
        let mut best_evict: Option<(Xmm, f64, Vec<usize>)> = None;
        for &r in &nodes[id].allow {
            occ.overlapping(r, &nodes[id].runs, &mut ov);
            if ov.is_empty() {
                continue;
            }
            let can_evict = ov
                .iter()
                .all(|&oid| nodes[oid].priority < nodes[id].priority && nodes[oid].evictions < 3);
            if !can_evict {
                continue;
            }
            let max_p = ov
                .iter()
                .map(|&oid| nodes[oid].priority)
                .fold(0.0f64, f64::max);
            if best_evict.as_ref().is_none_or(|b| max_p < b.1) {
                best_evict = Some((r, max_p, ov.clone()));
            }
        }
        if let Some((r, _, victims)) = best_evict {
            for oid in victims {
                occ.remove(r, oid);
                nodes[oid].assigned = None;
                nodes[oid].evictions += 1;
                heap.push(XmmItem {
                    priority: nodes[oid].priority,
                    id: oid,
                });
            }
            occ.insert(r, &nodes[id].runs, id);
            nodes[id].assigned = Some(r);
        }
    }

    a.xmm_home = vec![None; n];
    for node in &nodes {
        if let Some(r) = node.assigned {
            a.xmm_home[node.reg.0 as usize] = Some(r);
        }
    }

    // Exact xmm_call_saves using PosSet live ranges.
    let mut saved: Vec<Xmm> = Vec::new();
    a.xmm_call_saves = facts
        .calls
        .iter()
        .map(|&pos| {
            let mut regs = Vec::new();
            for iv in &intervals {
                if iv.start < pos && iv.end > pos {
                    let set = &facts.live[iv.reg.0 as usize];
                    if set.contains(pos + 1) {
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
