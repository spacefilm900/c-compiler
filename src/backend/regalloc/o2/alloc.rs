//! Priority-guided register allocator with eviction, frequency-weighted
//! hints, and exact-cost block-level live-range splitting for M49 (`-O2`).

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::super::super::bir::*;
use super::super::super::isel::{Reg, ARG_REGS};
use super::super::super::verify::predecessors;
use super::super::{fits_register, LEAF, POOL};
use super::ranges::{reg_bit, FuncFacts, RegOccupancy};
use super::RematKind;

/// Maximum number of split rounds per `VReg` (compile-time guardrail).
const MAX_SPLITS_PER_VREG: u8 = 4;
/// Maximum number of total splits per function (compile-time guardrail).
const MAX_SPLITS_PER_FUNC: usize = 1500;
/// Maximum evictions a single segment can suffer before we try splitting/spilling.
const MAX_EVICTIONS: u8 = 4;

/// A candidate live range (either a whole `VReg` or a split block-subset of one).
#[derive(Clone)]
pub struct Segment {
    pub vreg: usize,
    /// Indices into `facts.block_uses[vreg]` covered by this segment.
    pub block_indices: Vec<usize>,
    /// Merged, sorted, non-overlapping `(lo, hi)` position runs for this segment (1x coords).
    pub runs: Vec<(u32, u32)>,
    /// Position runs used for register occupancy (2x coords when `use_def_slots_o2`, else 1x).
    pub occ_runs: Vec<(u32, u32)>,
    pub weight: f64,
    pub call_weight: f64,
    pub crosses_call: bool,
    pub single_block: bool,
    pub clobber_mask: u16,
    pub priority: f64,
    pub allow: Vec<Reg>,
    pub assigned: Option<Reg>,
    pub evictions: u8,
    pub split_depth: u8,
    /// Whether this segment was replaced by split children (dead).
    pub retired: bool,
}

#[derive(Clone, Copy)]
struct QueueItem {
    priority: f64,
    id: usize,
}
impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for QueueItem {}
impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .total_cmp(&other.priority)
            .then_with(|| other.id.cmp(&self.id))
    }
}

/// Frequency-weighted register hints & copy/two-address affinities.
pub struct Hints {
    /// Fixed physical-register hints per VReg: `(reg, weight)`, sorted descending.
    pub phys: Vec<Vec<(Reg, f64)>>,
    /// Partner VReg affinities (phi, identity cast, two-address binary ops):
    /// `(partner_vreg, weight)`, sorted descending.
    pub partners: Vec<Vec<(usize, f64)>>,
}

impl Hints {
    pub fn build(func: &Function, facts: &FuncFacts) -> Self {
        let n = facts.n;
        let mut phys: Vec<Vec<(Reg, f64)>> = vec![Vec::new(); n];
        let mut partners: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];

        let add_phys = |list: &mut Vec<Vec<(Reg, f64)>>, v: usize, r: Reg, w: f64| {
            if v >= n || w <= 0.0 {
                return;
            }
            if let Some(e) = list[v].iter_mut().find(|(reg, _)| *reg == r) {
                e.1 += w;
            } else {
                list[v].push((r, w));
            }
        };
        let add_partner = |list: &mut Vec<Vec<(usize, f64)>>, a: usize, b: usize, w: f64| {
            if a >= n || b >= n || a == b || w <= 0.0 {
                return;
            }
            if let Some(e) = list[a].iter_mut().find(|(p, _)| *p == b) {
                e.1 += w;
            } else {
                list[a].push((b, w));
            }
            if let Some(e) = list[b].iter_mut().find(|(p, _)| *p == a) {
                e.1 += w;
            } else {
                list[b].push((a, w));
            }
        };

        let entry_w = facts.block_freq.first().copied().unwrap_or(1.0);
        for &(preg, r) in &facts.incoming {
            add_phys(&mut phys, preg.0 as usize, r, entry_w * 2.0);
        }

        for (b, block) in func.blocks.iter().enumerate() {
            let bf = facts.block_freq[b];
            if let Term::Ret(Some((ty, Val::Reg(v)))) = &block.term {
                if fits_register(ty) && !ty.is_float() {
                    add_phys(&mut phys, v.0 as usize, Reg::Ax, bf);
                }
            }
            let mut pos = facts.tops[b];
            for inst in &block.insts {
                let is_phi = matches!(inst.op, Op::Phi { .. });
                if !is_phi {
                    pos += 1;
                }
                match (&inst.op, inst.def) {
                    (Op::Call { args, .. }, _) => {
                        let mut gp = 0usize;
                        for (ty, attrs, val) in args {
                            if attrs.byval.is_some() || ty.is_float() || matches!(ty, Ty::F80) {
                                continue;
                            }
                            if matches!(ty, Ty::Int(128)) {
                                gp += 2;
                                continue;
                            }
                            if fits_register(ty) {
                                if let Some(&r) = ARG_REGS.get(gp) {
                                    if let Val::Reg(v) = val {
                                        add_phys(&mut phys, v.0 as usize, r, bf);
                                    }
                                }
                                gp += 1;
                            }
                        }
                    }
                    (Op::Phi { incoming, .. }, Some(def)) => {
                        for (val, from) in incoming {
                            if let Val::Reg(v) = val {
                                let w = facts.block_freq[from.0 as usize];
                                add_partner(&mut partners, def.0 as usize, v.0 as usize, w * 1.5);
                            }
                        }
                    }
                    (
                        Op::Cast {
                            op: CastOp::Bitcast | CastOp::PtrToInt | CastOp::IntToPtr,
                            from,
                            a: Val::Reg(v),
                            to,
                        },
                        Some(def),
                    ) if super::super::super::isel::width(from).ok()
                        == super::super::super::isel::width(to).ok() =>
                    {
                        add_partner(&mut partners, def.0 as usize, v.0 as usize, bf);
                    }
                    (
                        Op::PtrOff {
                            base: Val::Reg(v), ..
                        },
                        Some(def),
                    ) if facts.use_def_slots_o2 => {
                        let dead = !facts.live[v.0 as usize].contains(pos + 1);
                        let mult = if dead { 1.3 } else { 0.3 };
                        add_partner(&mut partners, def.0 as usize, v.0 as usize, bf * mult);
                    }
                    (
                        Op::Cast {
                            op: CastOp::ZExt | CastOp::SExt | CastOp::Trunc,
                            a: Val::Reg(v),
                            ..
                        },
                        Some(def),
                    ) if facts.use_def_slots_o2 => {
                        let dead = !facts.live[v.0 as usize].contains(pos + 1);
                        let mult = if dead { 1.1 } else { 0.25 };
                        add_partner(&mut partners, def.0 as usize, v.0 as usize, bf * mult);
                    }
                    (Op::Bin { op, a, b: rhs, .. }, Some(def)) => {
                        if matches!(op, BinOp::Shl | BinOp::LShr | BinOp::AShr) {
                            if let Val::Reg(cv) = rhs {
                                add_phys(&mut phys, cv.0 as usize, Reg::Cx, bf * 1.5);
                            }
                        }
                        let comm = matches!(
                            op,
                            BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor
                        );
                        let di = def.0 as usize;
                        let a_dead = matches!(a, Val::Reg(va) if !facts.live[va.0 as usize].contains(pos + 1));
                        let b_dead = matches!(rhs, Val::Reg(vb) if !facts.live[vb.0 as usize].contains(pos + 1));
                        if let Val::Reg(va) = a {
                            let mult = if a_dead { 1.2 } else { 0.3 };
                            add_partner(&mut partners, di, va.0 as usize, bf * mult);
                        }
                        if comm {
                            if let Val::Reg(vb) = rhs {
                                let mult = if b_dead { 1.2 } else { 0.3 };
                                add_partner(&mut partners, di, vb.0 as usize, bf * mult);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        for list in &mut phys {
            list.sort_by(|x, y| y.1.total_cmp(&x.1));
        }
        for list in &mut partners {
            list.sort_by(|x, y| y.1.total_cmp(&x.1));
        }
        Hints { phys, partners }
    }
}

/// Build a `Segment` for a subset of `facts.block_uses[v]`.
fn make_segment(
    v: usize,
    block_indices: Vec<usize>,
    facts: &FuncFacts,
    remat: &[Option<RematKind>],
    table_base: &[u16],
    split_depth: u8,
) -> Option<Segment> {
    if block_indices.is_empty() {
        return None;
    }
    let bus = &facts.block_uses[v];
    let mut runs: Vec<(u32, u32)> = Vec::with_capacity(block_indices.len());
    let mut weight = 0.0f64;
    let mut call_weight = 0.0f64;
    let mut crosses_call = false;
    let mut clobber_mask = 0u16;

    for &idx in &block_indices {
        let bu = bus[idx];
        let lo = if facts.is_param[v] && bu.block == 0 {
            0
        } else {
            bu.lo
        };
        let hi = bu.hi;
        if let Some(last) = runs.last_mut() {
            if lo <= last.1.saturating_add(1) {
                last.1 = last.1.max(hi);
            } else {
                runs.push((lo, hi));
            }
        } else {
            runs.push((lo, hi));
        }
        weight += bu.weight;
        call_weight += bu.call_weight;
        crosses_call |= bu.crosses_call;
        clobber_mask |= bu.clobber_mask;
    }

    // If this segment covers a whole unsplit VReg, preserve exact live_for_coalesce
    // runs (including predecessor bottoms for phis and pos 0 for params).
    if split_depth == 0 {
        let live_runs = facts.live[v].runs();
        if !live_runs.is_empty() {
            runs = live_runs.to_vec();
        }
    }

    let occ_runs: Vec<(u32, u32)> = if facts.use_def_slots_o2 {
        if split_depth == 0 && !facts.occ_live[v].runs().is_empty() {
            facts.occ_live[v].runs().to_vec()
        } else {
            runs.iter().map(|&(lo, hi)| (lo * 2, hi * 2 + 1)).collect()
        }
    } else {
        runs.clone()
    };

    let total_len: u32 = runs
        .iter()
        .map(|&(lo, hi)| hi.saturating_sub(lo).saturating_add(1))
        .sum::<u32>()
        .max(1);

    let single_block = block_indices.len() == 1 && !facts.crosses_block[v] && split_depth == 0;

    let tb_uses = table_base.get(v).copied().unwrap_or(0);
    let remat_scale = if tb_uses >= 8 {
        3.0
    } else if remat.get(v).is_some_and(|r| r.is_some()) {
        0.25
    } else {
        1.0
    };
    let role_boost = if facts.is_param[v] {
        1.25
    } else if facts.is_phi[v] {
        1.20
    } else {
        1.0
    };
    let eff_weight = weight * role_boost;
    // Priority is driven primarily by total frequency-weighted spill cost
    // (so hot loop-carried state beats short cold temporaries), with a
    // gentle length tie-breaker.
    let priority = (eff_weight * remat_scale) / (total_len as f64).powf(0.08);

    let allow = facts.allow_for(
        v,
        &runs,
        crosses_call,
        call_weight,
        eff_weight,
        single_block,
        clobber_mask,
    );

    Some(Segment {
        vreg: v,
        block_indices,
        runs,
        occ_runs,
        weight: eff_weight,
        call_weight,
        crosses_call,
        single_block,
        clobber_mask,
        priority,
        allow,
        assigned: None,
        evictions: 0,
        split_depth,
        retired: false,
    })
}

/// Run the priority-guided allocator with eviction and exact-cost splitting.
#[allow(dead_code)]
pub fn run(
    func: &Function,
    facts: &FuncFacts,
    remat: &[Option<RematKind>],
) -> (Vec<Segment>, RegOccupancy) {
    let empty = vec![0u16; facts.n];
    run_with(func, facts, remat, &empty, false)
}

/// Run the priority-guided allocator, optionally giving hoisted loop
/// `PtrIndex` table-base symbols (`RematKind::Sym`) full priority
/// under M53 `base_hoist_o2`.
pub fn run_with(
    func: &Function,
    facts: &FuncFacts,
    remat: &[Option<RematKind>],
    table_base: &[u16],
    short_temp_hint_o2: bool,
) -> (Vec<Segment>, RegOccupancy) {
    let hints = Hints::build(func, facts);
    let preds = predecessors(func);
    let mut segs: Vec<Segment> = Vec::with_capacity(facts.intervals.len() * 2);
    let mut vreg_segs: Vec<Vec<usize>> = vec![Vec::new(); facts.n];
    let mut heap = BinaryHeap::new();

    for iv in &facts.intervals {
        let v = iv.reg.0 as usize;
        if v >= facts.n || facts.block_uses[v].is_empty() {
            continue;
        }
        let all_idx: Vec<usize> = (0..facts.block_uses[v].len()).collect();
        if let Some(seg) = make_segment(v, all_idx, facts, remat, table_base, 0) {
            let id = segs.len();
            let prio = seg.priority;
            segs.push(seg);
            vreg_segs[v].push(id);
            heap.push(QueueItem { priority: prio, id });
        }
    }

    // Build block -> innermost loop map for loop-boundary splitting.
    let mut loop_of_block: Vec<Option<usize>> = vec![None; facts.nb];
    for (li, lp) in facts.loops.iter().enumerate() {
        for &b in &lp.body {
            if b < facts.nb {
                let replace = match loop_of_block[b] {
                    None => true,
                    Some(prev) => lp.body.len() < facts.loops[prev].body.len(),
                };
                if replace {
                    loop_of_block[b] = Some(li);
                }
            }
        }
    }

    let mut occ = RegOccupancy::new();
    let mut ov_buf = Vec::new();
    let mut total_splits = 0usize;
    let mut callee_used_mask = 0u16;
    let entry_cost = facts.block_freq.first().copied().unwrap_or(1.0) * 2.0;

    while let Some(item) = heap.pop() {
        let id = item.id;
        if segs[id].retired || segs[id].assigned.is_some() {
            continue;
        }

        let ordered = order_candidates(
            id,
            &segs,
            &vreg_segs,
            &hints,
            facts,
            callee_used_mask,
            short_temp_hint_o2,
        );
        let my_weight = segs[id].weight;

        // 1. Try assigning to a completely free register.
        let mut chosen = None;
        for &r in &ordered {
            let is_new_callee = POOL.contains(&r) && (callee_used_mask & reg_bit(r) == 0);
            if is_new_callee && my_weight <= entry_cost {
                continue;
            }
            if occ.is_free(r, &segs[id].occ_runs) {
                chosen = Some(r);
                break;
            }
        }
        if let Some(r) = chosen {
            occ.insert(r, &segs[id].occ_runs, id);
            segs[id].assigned = Some(r);
            if POOL.contains(&r) {
                callee_used_mask |= reg_bit(r);
            }
            continue;
        }

        // 2. Try evicting strictly lower-priority occupants whose combined
        // weight is strictly less than our own (prevents eviction thrashing).
        let my_prio = segs[id].priority;
        let mut best_evict: Option<(Reg, f64, Vec<usize>)> = None;
        for &r in &ordered {
            let is_new_callee = POOL.contains(&r) && (callee_used_mask & reg_bit(r) == 0);
            let open_cost = if is_new_callee { entry_cost } else { 0.0 };
            occ.overlapping(r, &segs[id].occ_runs, &mut ov_buf);
            if ov_buf.is_empty() {
                continue;
            }
            let can_evict = ov_buf
                .iter()
                .all(|&oid| segs[oid].priority < my_prio && segs[oid].evictions < MAX_EVICTIONS);
            if !can_evict {
                continue;
            }
            let vic_weight: f64 = ov_buf.iter().map(|&oid| segs[oid].weight).sum();
            if vic_weight + open_cost >= my_weight {
                continue;
            }
            let score = vic_weight + open_cost;
            if best_evict.as_ref().is_none_or(|b| score < b.1) {
                best_evict = Some((r, score, ov_buf.clone()));
            }
        }
        if let Some((r, _, victims)) = best_evict {
            for oid in victims {
                occ.remove(r, oid);
                segs[oid].assigned = None;
                segs[oid].evictions += 1;
                heap.push(QueueItem {
                    priority: segs[oid].priority,
                    id: oid,
                });
            }
            occ.insert(r, &segs[id].occ_runs, id);
            segs[id].assigned = Some(r);
            if POOL.contains(&r) {
                callee_used_mask |= reg_bit(r);
            }
            continue;
        }

        // 3. Try exact-cost live-range splitting if within guardrails.
        if segs[id].split_depth < MAX_SPLITS_PER_VREG
            && segs[id].block_indices.len() >= 2
            && total_splits < MAX_SPLITS_PER_FUNC
            && !facts.no_split[segs[id].vreg]
        {
            if let Some((hot_part, cold_part)) =
                choose_split(id, &segs, facts, &occ, &loop_of_block, &preds)
            {
                let v = segs[id].vreg;
                let depth = segs[id].split_depth + 1;
                segs[id].retired = true;
                total_splits += 1;

                if let Some(h_seg) = make_segment(v, hot_part, facts, remat, table_base, depth) {
                    let hid = segs.len();
                    let hp = h_seg.priority;
                    segs.push(h_seg);
                    vreg_segs[v].push(hid);
                    heap.push(QueueItem {
                        priority: hp,
                        id: hid,
                    });
                }
                if !cold_part.is_empty() {
                    if let Some(c_seg) = make_segment(v, cold_part, facts, remat, table_base, depth)
                    {
                        if c_seg.weight > 0.0 {
                            let cid = segs.len();
                            let cp = c_seg.priority;
                            segs.push(c_seg);
                            vreg_segs[v].push(cid);
                            heap.push(QueueItem {
                                priority: cp,
                                id: cid,
                            });
                        }
                    }
                }
                continue;
            }
        }
    }

    (segs, occ)
}

/// Order `segs[id].allow` putting partner-assigned registers and ABI hints first.
fn order_candidates(
    id: usize,
    segs: &[Segment],
    vreg_segs: &[Vec<usize>],
    hints: &Hints,
    facts: &FuncFacts,
    callee_used_mask: u16,
    short_temp_hint_o2: bool,
) -> Vec<Reg> {
    let seg = &segs[id];
    let allow = &seg.allow;
    if allow.len() <= 1 {
        return allow.clone();
    }
    let v = seg.vreg;
    let prefer_callee = seg.crosses_call;

    let mut pref: Vec<(Reg, f64)> = Vec::new();
    let mut bump = |r: Reg, w: f64| {
        if !allow.contains(&r) {
            return;
        }
        if prefer_callee && !POOL.contains(&r) {
            return;
        }
        if let Some(e) = pref.iter_mut().find(|(x, _)| *x == r) {
            e.1 += w;
        } else {
            pref.push((r, w));
        }
    };

    for &(partner, w) in &hints.partners[v] {
        for &psid in &vreg_segs[partner] {
            if !segs[psid].retired {
                if let Some(r) = segs[psid].assigned {
                    bump(r, w * 2.0);
                }
            }
        }
    }
    for &(r, w) in &hints.phys[v] {
        bump(r, w);
    }

    let mut avoid_mask = 0u16;
    if !facts.is_param[v] {
        for &(_, r) in &facts.incoming {
            if !pref.iter().any(|&(pr, _)| pr == r) {
                avoid_mask |= reg_bit(r);
            }
        }
    }
    pref.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut ordered = Vec::with_capacity(allow.len());
    let mut push_uniq = |r: Reg| {
        if !ordered.contains(&r) {
            ordered.push(r);
        }
    };
    if !seg.crosses_call {
        // Non-call-crossing segments: honor hints to caller-saved OR already-used
        // callee-saved registers first (zero prologue cost, eliminates hot phi/2-addr copies),
        // then non-avoided caller-saved, then avoided caller-saved (e.g. %rdi/%rsi),
        // and only then callee-saved (already-used first) so leaf functions
        // never pay unnecessary prologue/epilogue saves.
        // Order: (1) LEAF or already-used POOL hints, (2) non-avoided LEAF,
        // (3) avoided LEAF (%rdi/%rsi), (4) already-used POOL, (5) unopened
        // POOL hints + POOL, (6) TEMP (%rax/%rcx/%rdx) strictly LAST because
        // isel evicts TEMP scratches around instructions and addresses.
        // M54 (short_temp_hint_o2): honour explicit TEMP physical hints
        // (%rax/%rcx/%rdx) for short single-block, single-run live ranges
        // (len <= 3) when no instruction in the range clobbers that register.
        let short_temp_hint = short_temp_hint_o2
            && seg.single_block
            && seg.runs.len() == 1
            && seg.runs[0].1.saturating_sub(seg.runs[0].0) <= 3;
        for &(r, _) in &pref {
            if LEAF.contains(&r)
                || (callee_used_mask & reg_bit(r) != 0)
                || (short_temp_hint
                    && super::super::TEMP.contains(&r)
                    && (seg.clobber_mask & reg_bit(r) == 0)
                    && hints.phys[v].iter().any(|&(hr, _)| hr == r))
            {
                push_uniq(r);
            }
        }
        for &r in allow {
            if LEAF.contains(&r) && (avoid_mask & reg_bit(r) == 0) {
                push_uniq(r);
            }
        }
        for &r in allow {
            if LEAF.contains(&r) {
                push_uniq(r);
            }
        }
        for &r in allow {
            if POOL.contains(&r) && (callee_used_mask & reg_bit(r) != 0) {
                push_uniq(r);
            }
        }
        for &(r, _) in &pref {
            if POOL.contains(&r) {
                push_uniq(r);
            }
        }
        for &r in allow {
            if POOL.contains(&r) {
                push_uniq(r);
            }
        }
        for &(r, _) in &pref {
            push_uniq(r);
        }
        for &r in allow {
            push_uniq(r);
        }
    } else {
        for &(r, _) in &pref {
            push_uniq(r);
        }
        for &r in allow {
            if POOL.contains(&r) && (callee_used_mask & reg_bit(r) != 0) {
                push_uniq(r);
            }
        }
        for &r in allow {
            if avoid_mask & reg_bit(r) == 0 {
                push_uniq(r);
            }
        }
        for &r in allow {
            push_uniq(r);
        }
    }
    ordered
}

/// Compute the exact estimated CFG edge-move cost of putting `hot_idx` in a
/// register while `cold_idx` is spilled (or in a different register).
/// Max CFG boundary edges allowed for a single live-range split.
/// Prevents shredding a value across high-fanout switch dispatch headers.
const MAX_SPLIT_BOUNDARY_EDGES: usize = 12;

fn exact_boundary_cost(
    v: usize,
    hot_idx: &[usize],
    facts: &FuncFacts,
    preds: &[Vec<BlockId>],
) -> (f64, usize) {
    let bus = &facts.block_uses[v];
    let mut in_hot = vec![false; facts.nb];
    let mut in_any = vec![false; facts.nb];
    for bu in bus {
        in_any[bu.block] = true;
    }
    for &i in hot_idx {
        in_hot[bus[i].block] = true;
    }
    let def_b = facts.def_block[v];
    let mut cost = 0.0f64;
    let mut edges = 0usize;
    for bu in bus {
        let to = bu.block;
        if facts.is_param[v] && to == 0 {
            continue;
        }
        if (!facts.is_phi[v] || def_b != to) && !facts.live[v].contains(facts.tops[to]) {
            continue;
        }
        let dst_hot = in_hot[to];
        for &p in &preds[to] {
            let from = p.0 as usize;
            let src_hot = in_hot[from];
            if src_hot != dst_hot && (in_any[from] || dst_hot) {
                edges += 1;
                cost += facts.block_freq[from].min(facts.block_freq[to]) * 1.5;
            }
        }
    }
    (cost, edges)
}

/// Convert 1x instruction-position runs to the coordinates stored in `occ`.
/// With `use_def_slots_o2`, occupancy uses read/write sub-slots, so a 1x run
/// `(lo, hi)` covers slots `2*lo ..= 2*hi + 1`. Without the flag the runs are unchanged.
fn occ_probe_runs(facts: &FuncFacts, runs: &[(u32, u32)]) -> Vec<(u32, u32)> {
    if facts.use_def_slots_o2 {
        runs.iter()
            .map(|&(lo, hi)| (lo.saturating_mul(2), hi.saturating_mul(2).saturating_add(1)))
            .collect()
    } else {
        runs.to_vec()
    }
}

/// Choose a strictly profitable block-level split `(hot_part, cold_part)` for `segs[id]`.
fn choose_split(
    id: usize,
    segs: &[Segment],
    facts: &FuncFacts,
    occ: &RegOccupancy,
    loop_of_block: &[Option<usize>],
    preds: &[Vec<BlockId>],
) -> Option<(Vec<usize>, Vec<usize>)> {
    let seg = &segs[id];
    let v = seg.vreg;
    let bus = &facts.block_uses[v];

    // Strategy 1: Call-site splitting.
    // Separate call-free hot blocks from call-crossing blocks when a LEAF reg is free.
    if seg.crosses_call {
        let mut call_free = Vec::new();
        let mut with_call = Vec::new();
        let mut cf_w = 0.0f64;
        for &idx in &seg.block_indices {
            if bus[idx].crosses_call {
                with_call.push(idx);
            } else {
                cf_w += bus[idx].weight;
                call_free.push(idx);
            }
        }
        if !call_free.is_empty() && !with_call.is_empty() && cf_w > 0.0 {
            let cf_runs: Vec<(u32, u32)> = call_free
                .iter()
                .map(|&i| {
                    let lo = if facts.is_param[v] && bus[i].block == 0 {
                        0
                    } else {
                        bus[i].lo
                    };
                    (lo, bus[i].hi)
                })
                .collect();
            let cf_runs = occ_probe_runs(facts, &cf_runs);
            let clob: u16 = call_free.iter().fold(0u16, |m, &i| m | bus[i].clobber_mask);
            let leaf_free = LEAF
                .iter()
                .any(|&r| (clob & reg_bit(r) == 0) && occ.is_free(r, &cf_runs));
            if leaf_free {
                let (bcost, bedges) = exact_boundary_cost(v, &call_free, facts, preds);
                if bedges <= MAX_SPLIT_BOUNDARY_EDGES && cf_w > bcost * 2.0 {
                    return Some((call_free, with_call));
                }
            }
        }
    }

    // Strategy 2: Loop-region splitting (works for both loop-invariant values AND loop-carried Phis).
    let mut best_loop: Option<(usize, f64)> = None;
    let mut seen_loops: Vec<usize> = Vec::new();
    for &idx in &seg.block_indices {
        if let Some(li) = loop_of_block[bus[idx].block] {
            if !seen_loops.contains(&li) {
                seen_loops.push(li);
            }
        }
    }
    for li in seen_loops {
        let lp = &facts.loops[li];
        let mut in_lp = 0usize;
        let mut in_w = 0.0f64;
        for &idx in &seg.block_indices {
            if lp.body.contains(&bus[idx].block) {
                in_lp += 1;
                in_w += bus[idx].weight;
            }
        }
        if in_lp > 0
            && in_lp < seg.block_indices.len()
            && in_w > 0.0
            && best_loop.is_none_or(|(_, bw)| in_w > bw)
        {
            best_loop = Some((li, in_w));
        }
    }
    if let Some((li, in_w)) = best_loop {
        let lp = &facts.loops[li];
        let mut hot = Vec::new();
        let mut cold = Vec::new();
        for &idx in &seg.block_indices {
            if lp.body.contains(&bus[idx].block) {
                hot.push(idx);
            } else {
                cold.push(idx);
            }
        }
        // Only split if at least one register is free for the hot loop body
        // AND the hot uses exceed 2x the exact boundary edge-move cost.
        let hot_runs: Vec<(u32, u32)> = hot
            .iter()
            .map(|&i| {
                let lo = if facts.is_param[v] && bus[i].block == 0 {
                    0
                } else {
                    bus[i].lo
                };
                (lo, bus[i].hi)
            })
            .collect();
        let hot_runs = occ_probe_runs(facts, &hot_runs);
        let hot_crosses_call = hot.iter().any(|&i| bus[i].crosses_call);
        let hot_clob: u16 = hot.iter().fold(0u16, |m, &i| m | bus[i].clobber_mask);
        let has_free = facts.pool.iter().any(|&r| occ.is_free(r, &hot_runs))
            || (!hot_crosses_call
                && LEAF
                    .iter()
                    .any(|&r| (hot_clob & reg_bit(r) == 0) && occ.is_free(r, &hot_runs)));
        if has_free {
            let (bcost, bedges) = exact_boundary_cost(v, &hot, facts, preds);
            if bedges <= MAX_SPLIT_BOUNDARY_EDGES && in_w > bcost * 2.0 {
                return Some((hot, cold));
            }
        }
    }

    // Strategy 3: Exact-cost conflict-free subset splitting.
    let mut best_sub: Option<(f64, Vec<usize>, Vec<usize>)> = None;
    for &r in facts.pool.iter().chain(LEAF.iter()) {
        let mut free_blocks = Vec::new();
        let mut busy_blocks = Vec::new();
        let mut free_w = 0.0f64;
        let is_leaf = LEAF.contains(&r);
        for &idx in &seg.block_indices {
            let bu = bus[idx];
            let ok_clob = !is_leaf || (bu.clobber_mask & reg_bit(r) == 0);
            let ok_call = !is_leaf || !bu.crosses_call;
            let lo = if facts.is_param[v] && bu.block == 0 {
                0
            } else {
                bu.lo
            };
            let probe = occ_probe_runs(facts, &[(lo, bu.hi)]);
            if ok_clob && ok_call && occ.is_free(r, &probe) {
                free_w += bu.weight;
                free_blocks.push(idx);
            } else {
                busy_blocks.push(idx);
            }
        }
        if !free_blocks.is_empty() && !busy_blocks.is_empty() && free_w > 0.0 {
            let (bcost, bedges) = exact_boundary_cost(v, &free_blocks, facts, preds);
            if bedges > MAX_SPLIT_BOUNDARY_EDGES {
                continue;
            }
            let net = free_w - bcost * 2.0;
            if net > 0.0 && best_sub.as_ref().is_none_or(|b| net > b.0) {
                best_sub = Some((net, free_blocks, busy_blocks));
            }
        }
    }
    best_sub.map(|(_, hot, cold)| (hot, cold))
}
