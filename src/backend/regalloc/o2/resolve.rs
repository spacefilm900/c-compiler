//! Split resolution, frequency-weighted coalescing, and `Alloc` construction
//! for M49 (`-O2`).

use std::collections::HashMap;

use super::super::super::bir::*;
use super::super::super::blockorder::Estimate;
use super::super::super::isel::Reg;
use super::super::super::verify::predecessors;
use super::super::coalesce::PosSet;
use super::super::cost;
use super::super::{slots, wrap, Alloc, CALLER, POOL};
use super::alloc::Segment;
use super::ranges::{reg_bit, FuncFacts, RegOccupancy};
use super::{MoveLoc, O2Plan, RematKind, SplitMove};

/// Build the final `Alloc` from the M49 segments, rematerialisation table,
/// and XMM allocation.
#[allow(dead_code)]
pub fn finish(
    func: &Function,
    facts: &FuncFacts,
    segs: Vec<Segment>,
    occ: RegOccupancy,
    remat: Vec<Option<RematKind>>,
    est: Option<&Estimate>,
    tailcall: bool,
) -> Alloc {
    let empty = vec![0u16; facts.n];
    finish_with(
        func, facts, segs, occ, remat, &empty, est, tailcall, false, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn finish_with(
    func: &Function,
    facts: &FuncFacts,
    segs: Vec<Segment>,
    mut occ: RegOccupancy,
    remat: Vec<Option<RematKind>>,
    table_base: &[u16],
    est: Option<&Estimate>,
    tailcall: bool,
    leaf_frame_o2: bool,
    hoist_addr_pin_o2: bool,
) -> Alloc {
    let n = facts.n;

    let _ = &mut occ;

    // 3. Classify each VReg as whole-function homed, multi-segment split, or spilled.
    let mut home: Vec<Option<Reg>> = vec![None; n];
    let mut o2_segments: Vec<Vec<(u32, u32, Reg)>> = vec![Vec::new(); n];
    let mut vreg_block_home: Vec<Vec<(usize, Reg)>> = vec![Vec::new(); n];

    // Group active assigned segments per VReg.
    let mut by_vreg: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (id, seg) in segs.iter().enumerate() {
        if !seg.retired && seg.assigned.is_some() {
            by_vreg[seg.vreg].push(id);
        }
    }

    for v in 0..n {
        let active = &by_vreg[v];
        if active.is_empty() {
            continue;
        }
        // Check if this VReg is uniformly assigned the same single register
        // across ALL of its live blocks (whole-function home -> fast path!).
        let first_reg = segs[active[0]].assigned.expect("checked");
        let total_blocks: usize = active.iter().map(|&id| segs[id].block_indices.len()).sum();
        let all_same_reg = active
            .iter()
            .all(|&id| segs[id].assigned == Some(first_reg));

        if all_same_reg && total_blocks == facts.block_uses[v].len() {
            home[v] = Some(first_reg);
        } else {
            // Split VReg: record per-block homes and merged position segments.
            let mut raw_segs: Vec<(u32, u32, Reg)> = Vec::new();
            for &id in active {
                let r = segs[id].assigned.expect("checked");
                for &bidx in &segs[id].block_indices {
                    let bu = facts.block_uses[v][bidx];
                    vreg_block_home[v].push((bu.block, r));
                    let lo = if facts.is_param[v] && bu.block == 0 {
                        0
                    } else {
                        bu.lo
                    };
                    raw_segs.push((lo, bu.hi, r));
                }
            }
            raw_segs.sort_unstable_by_key(|&(lo, hi, _)| (lo, hi));
            // Merge adjacent ranges with the same register.
            let mut merged: Vec<(u32, u32, Reg)> = Vec::with_capacity(raw_segs.len());
            for (lo, hi, r) in raw_segs {
                if let Some(last) = merged.last_mut() {
                    if last.2 == r && lo <= last.1.saturating_add(1) {
                        last.1 = last.1.max(hi);
                        continue;
                    }
                }
                merged.push((lo, hi, r));
            }
            o2_segments[v] = merged;
        }
    }

    // 4. CFG-induction split resolution: compute edge_moves and needs_slot.
    let mut edge_moves: HashMap<(BlockId, BlockId), Vec<SplitMove>> = HashMap::new();
    let mut needs_slot = vec![false; n];
    let preds = predecessors(func);

    let block_home_of = |v: usize, b: usize| -> Option<Reg> {
        vreg_block_home[v]
            .iter()
            .find(|&&(bb, _)| bb == b)
            .map(|&(_, r)| r)
    };

    for v in 0..n {
        if o2_segments[v].is_empty() {
            continue;
        }
        let vreg = VReg(v as u32);
        let is_remat = remat[v].is_some();

        // Did the definition itself write to slot(v)?
        let def_b = facts.def_block[v];
        let def_homed = block_home_of(v, def_b).is_some();
        let def_wrote_slot = !def_homed && !is_remat;

        // If any live block of v has no home and v is not remat, v needs a frame slot.
        if !is_remat {
            let homed_blocks = vreg_block_home[v].len();
            if homed_blocks < facts.block_uses[v].len() {
                needs_slot[v] = true;
            }
        }

        // For every block `to` where `v` is live-in (and not a Phi defined in `to`):
        for bu in &facts.block_uses[v] {
            let to = bu.block;
            if facts.is_phi[v] && def_b == to {
                continue;
            }
            if facts.is_param[v] && to == 0 {
                continue;
            }
            if !facts.live[v].contains(facts.tops[to]) {
                continue;
            }
            let dst_reg = block_home_of(v, to);
            for &pred_id in &preds[to] {
                let from = pred_id.0 as usize;
                let src_reg = block_home_of(v, from);
                if src_reg == dst_reg {
                    continue;
                }
                match (src_reg, dst_reg) {
                    (Some(r1), Some(r2)) => {
                        edge_moves
                            .entry((pred_id, BlockId(to as u32)))
                            .or_default()
                            .push(SplitMove {
                                vreg,
                                src: MoveLoc::Reg(r1),
                                dst: MoveLoc::Reg(r2),
                            });
                    }
                    (None, Some(r2)) => {
                        let src = if is_remat {
                            MoveLoc::Remat(vreg)
                        } else {
                            needs_slot[v] = true;
                            MoveLoc::Slot(vreg)
                        };
                        edge_moves
                            .entry((pred_id, BlockId(to as u32)))
                            .or_default()
                            .push(SplitMove {
                                vreg,
                                src,
                                dst: MoveLoc::Reg(r2),
                            });
                    }
                    (Some(r1), None) => {
                        if !is_remat && !def_wrote_slot {
                            needs_slot[v] = true;
                            edge_moves
                                .entry((pred_id, BlockId(to as u32)))
                                .or_default()
                                .push(SplitMove {
                                    vreg,
                                    src: MoveLoc::Reg(r1),
                                    dst: MoveLoc::Slot(vreg),
                                });
                        }
                    }
                    (None, None) => {}
                }
            }
        }
    }

    // 5. Build an O2-segment-only occupancy table so union-find group coalescing
    //    and second_chance never place a whole-VReg home where a split segment lives.
    let mut split_occ = RegOccupancy::new();
    for (v, segs_v) in o2_segments.iter().enumerate() {
        for &(lo, hi, r) in segs_v {
            if facts.use_def_slots_o2 {
                split_occ.insert(r, &[(lo * 2, hi * 2 + 1)], v);
            } else {
                split_occ.insert(r, &[(lo, hi)], v);
            }
        }
    }
    let mut allow_of: Vec<Vec<Reg>> = vec![Vec::new(); n];
    let mut crossing = vec![false; n];
    let mut has_iv = vec![false; n];
    for iv in &facts.intervals {
        let v = iv.reg.0 as usize;
        if v >= n {
            continue;
        }
        has_iv[v] = true;
        if !o2_segments[v].is_empty() {
            crossing[v] = true;
            continue;
        }
        let runs = facts.live[v].runs();
        let crosses_call = facts
            .call_index
            .inside(iv.start, iv.end)
            .iter()
            .any(|&p| facts.live[v].contains(p + 1));
        crossing[v] = crosses_call;
        let clob: u16 = facts.block_uses[v]
            .iter()
            .fold(0u16, |m, u| m | u.clobber_mask);
        let single = !facts.crosses_block[v];
        let mut al = facts.allow_for(
            v,
            runs,
            crosses_call,
            facts.total_call_weight[v],
            facts.total_weight[v],
            single,
            clob,
        );
        let occ_r = if facts.use_def_slots_o2 {
            facts.occ_live[v].runs()
        } else {
            runs
        };
        al.retain(|&r| split_occ.is_free(r, occ_r));
        allow_of[v] = al;
    }
    for v in 0..n {
        crossing[v] |= !has_iv[v];
    }

    let o2_plan = O2Plan {
        segments: o2_segments,
        remat,
        edge_moves,
        pos_moves: Vec::new(),
        needs_slot,
        tops: facts.tops.clone(),
    };

    let mut a = Alloc {
        home,
        used: Vec::new(),
        leaf_saved: Vec::new(),
        call_saves: Vec::new(),
        call_stored: Vec::new(),
        def_saves: Vec::new(),
        intervals: facts.intervals.clone(),
        holes: Vec::new(),
        xmm_home: vec![None; n],
        xmm_saved: Vec::new(),
        xmm_call_saves: Vec::new(),
        slot_class: Vec::new(),
        direct_phi: Vec::new(),
        wrap: Vec::new(),
        exact_live: Vec::new(),
        regions: Vec::new(),
        live_exact: Vec::new(),
        calls: facts.calls.clone(),
        o2: Some(Box::new(o2_plan)),
    };

    // Union-find group coalescing (Phis, identity casts, two-address ops),
    // second-chance exact-liveness promotion, single-block hot-stretch splitting,
    // and freeing unused callee-saved regs.
    let coal_live = if facts.use_def_slots_o2 {
        &facts.occ_live
    } else {
        &facts.live
    };
    super::super::coalesce::coalesce_slots(
        func,
        &mut a,
        &allow_of,
        coal_live,
        est,
        facts.use_def_slots_o2,
    );
    let costs = cost::costs(func);
    super::super::coalesce::second_chance_slots(
        func,
        &mut a,
        &allow_of,
        coal_live,
        &costs.spill,
        facts.use_def_slots_o2,
    );
    super::super::region::assign(
        func,
        &mut a,
        &facts.intervals,
        &allow_of,
        &costs,
        &facts.tops,
        &facts.bottoms,
        &facts.clobber_index,
        &facts.call_index,
        facts.no_fp,
    );
    super::super::coalesce::free_callee_saved_slots(
        func,
        &mut a,
        &allow_of,
        coal_live,
        &crossing,
        facts.use_def_slots_o2,
    );

    // Refresh `used` and `leaf_saved` from BOTH `a.home` and `o2.segments`.
    let mut used_mask: u16 = 0;
    for r in a.home.iter().flatten().copied() {
        used_mask |= reg_bit(r);
    }
    if let Some(o2) = a.o2.as_deref() {
        for segs_v in &o2.segments {
            for &(_, _, r) in segs_v {
                used_mask |= reg_bit(r);
            }
        }
    }
    for g in &a.regions {
        used_mask |= reg_bit(g.home);
    }
    if hoist_addr_pin_o2 {
        pin_hoisted_addresses(func, facts, table_base, &allow_of, &mut a, &mut used_mask);
    }
    a.used = POOL
        .iter()
        .copied()
        .filter(|&r| used_mask & reg_bit(r) != 0)
        .collect();
    let is_true_leaf = leaf_frame_o2
        && !func.blocks.iter().any(|b| {
            b.insts
                .iter()
                .any(|i| matches!(i.op, Op::Call { .. } | Op::MemZero { .. }))
        });
    a.leaf_saved = CALLER
        .iter()
        .copied()
        .filter(|&r| {
            used_mask & reg_bit(r) != 0 && (!is_true_leaf || super::super::TEMP.contains(&r))
        })
        .collect();

    // 6. Mark exact_live for registers shared by exact liveness (hole-aware).
    mark_exact_o2(&mut a, facts);

    // 7. Compute exact call_saves and def_saves (hoisting caller-saved stores to def when profitable).
    fill_call_saves_o2(func, &mut a, facts);

    // 8. Hole-aware XMM allocation.
    super::xmm::allocate_xmm(func, &mut a, facts);

    // 9. Spill-slot sharing (direct phis and slot classes for unsplit spilled values).
    slots::share(func, &mut a, &facts.live);

    // 10. Shrink-wrapping callee-saved registers.
    a.wrap = wrap::shrink_wrap(func, &a, &facts.live, tailcall);

    // 11. live_exact for caller-saved homes (addr.rs soundness).
    a.live_exact = (0..n)
        .map(|v| {
            let vreg = VReg(v as u32);
            let uses_caller = a.home(vreg).is_some_and(|r| !POOL.contains(&r))
                || a.o2
                    .as_deref()
                    .is_some_and(|p| p.segments[v].iter().any(|&(_, _, r)| !POOL.contains(&r)));
            if uses_caller {
                facts.live.get(v).cloned()
            } else {
                None
            }
        })
        .collect();

    let _ = est;
    a
}

/// M56 (`-O2`, `hoist_addr_pin_o2`): post-allocation pass that pins
/// unassigned hoisted loop-invariant `RematKind::Sym` addresses into
/// callee-saved registers the function did not otherwise use (after
/// coalescing, region assignment, and `free_callee_saved`). Never evicts
/// or perturbs any existing register assignment.
fn pin_hoisted_addresses(
    func: &Function,
    facts: &FuncFacts,
    table_base: &[u16],
    allow_of: &[Vec<Reg>],
    a: &mut Alloc,
    used_mask: &mut u16,
) {
    let mut free_callee: Vec<Reg> = facts
        .pool
        .iter()
        .copied()
        .filter(|&r| *used_mask & reg_bit(r) == 0)
        .collect();
    if free_callee.is_empty() {
        return;
    }
    let depths = cost::loop_depths(func);
    let entry_freq = facts.block_freq.first().copied().unwrap_or(1.0);
    let entry_cost = entry_freq * 2.0;
    let mut candidates: Vec<(usize, f64)> = Vec::new();
    for iv in &facts.intervals {
        let v = iv.reg.0 as usize;
        if v >= facts.n || facts.block_uses[v].is_empty() {
            continue;
        }
        if a.home[v].is_some() || a.o2.as_deref().is_some_and(|p| !p.segments[v].is_empty()) {
            continue;
        }
        let is_sym =
            a.o2.as_deref()
                .and_then(|p| p.remat.get(v))
                .and_then(|r| r.as_ref())
                .is_some_and(|r| matches!(r, RematKind::Sym(..)));
        if !is_sym {
            continue;
        }
        let def_b = facts.def_block[v];
        let def_depth = depths.get(def_b).copied().unwrap_or(0);
        let inv_scale = if table_base.get(v).copied().unwrap_or(0) >= 8 {
            1.0
        } else {
            4.0
        };
        let mut loop_weight = 0.0f64;
        for bu in &facts.block_uses[v] {
            if depths.get(bu.block).copied().unwrap_or(0) > def_depth {
                loop_weight += bu.weight * inv_scale;
            }
        }
        if loop_weight <= 0.0 {
            continue;
        }
        let def_freq = facts.block_freq.get(def_b).copied().unwrap_or(1.0);
        let min_benefit = if *used_mask & 0xFC48 == 0 {
            // No callee-saved register used yet (may open a new stack frame).
            entry_cost * 2.0 + def_freq
        } else {
            entry_cost + def_freq
        };
        if loop_weight > min_benefit {
            candidates.push((v, loop_weight));
        }
    }
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (v, _) in candidates {
        if free_callee.is_empty() {
            break;
        }
        let Some(pos) = free_callee.iter().position(|&r| allow_of[v].contains(&r)) else {
            continue;
        };
        let r = free_callee.remove(pos);
        a.home[v] = Some(r);
        *used_mask |= reg_bit(r);
    }
}

/// Record `Alloc::exact_live` for every value in a register whose bounding
/// intervals overlap (shared by exact liveness holes or splitting).
fn mark_exact_o2(a: &mut Alloc, facts: &FuncFacts) {
    let n = facts.n;
    let mut by_reg: Vec<(Reg, Vec<(u32, u32)>)> = Vec::new();
    let mut push_reg = |r: Reg, lo: u32, hi: u32| match by_reg.iter_mut().find(|(x, _)| *x == r) {
        Some((_, list)) => list.push((lo, hi)),
        None => by_reg.push((r, vec![(lo, hi)])),
    };
    for iv in &facts.intervals {
        if let Some(r) = a.home(iv.reg) {
            push_reg(r, iv.start, iv.end);
        } else if let Some(o2) = a.o2.as_deref() {
            for &(lo, hi, r) in &o2.segments[iv.reg.0 as usize] {
                push_reg(r, lo, hi);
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
        (0..n)
            .map(|v| {
                let vreg = VReg(v as u32);
                let uses_shared = a.home(vreg).is_some_and(|r| shared.contains(&r))
                    || a.o2.as_deref().is_some_and(|p| {
                        p.segments[v].iter().any(|&(_, _, r)| shared.contains(&r))
                    });
                if uses_shared {
                    facts.live.get(v).cloned()
                } else {
                    None
                }
            })
            .collect()
    };
}

/// Populate `call_saves`, `call_stored`, and `def_saves` using exact liveness
/// and `home_at`.
fn fill_call_saves_o2(func: &Function, a: &mut Alloc, facts: &FuncFacts) {
    let calls = &facts.calls;
    let mut saved: Vec<Reg> = a.leaf_saved.clone();
    a.call_saves = calls
        .iter()
        .map(|&pos| {
            let mut regs = Vec::new();
            for iv in &facts.intervals {
                if iv.start < pos && iv.end > pos {
                    let set: &PosSet = &facts.live[iv.reg.0 as usize];
                    if !set.contains(pos + 1) {
                        continue;
                    }
                    if let Some(r) = a.home_at(iv.reg, pos) {
                        if CALLER.contains(&r)
                            && a.home_at(iv.reg, pos + 1) == Some(r)
                            && !regs.contains(&r)
                        {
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
    a.leaf_saved = CALLER
        .iter()
        .copied()
        .filter(|r| saved.contains(r))
        .collect();

    // Hoist caller-saved stores to definition for whole-function homed values
    // (same sound M25 rule, using Estimate frequencies).
    a.call_stored = vec![Vec::new(); calls.len()];
    a.def_saves.clear();
    if calls.is_empty() {
        return;
    }
    let uses = super::super::super::direct::use_counts(func);
    let mut compare = vec![false; facts.n];
    for block in &func.blocks {
        for inst in &block.insts {
            if let (Some(d), Op::ICmp { .. } | Op::FCmp { .. }) = (inst.def, &inst.op) {
                compare[d.0 as usize] = true;
            }
        }
    }
    let costs = cost::costs(func);
    for iv in &facts.intervals {
        let v = iv.reg.0 as usize;
        let Some(r) = a.home(iv.reg) else { continue };
        if !CALLER.contains(&r)
            || uses.get(v).copied().unwrap_or(0) < 2
            || compare[v]
            || a.exact_live.get(v).is_some_and(|e| e.is_some())
        {
            continue;
        }
        let at = if facts.is_param[v] {
            facts.tops[0]
        } else {
            facts.def_pos[v]
        };
        if at < iv.start || at >= iv.end {
            continue;
        }
        let crossed: Vec<usize> = calls
            .iter()
            .enumerate()
            .filter(|&(_, &p)| at < p && iv.end > p && facts.live[v].contains(p + 1))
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
