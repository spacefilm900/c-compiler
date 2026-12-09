//! Spill costs for linear scan (milestone M21).
//!
//! Poletto and Sarkar's linear scan ("Linear Scan Register Allocation",
//! ACM TOPLAS 21(5), 1999, figure 1) spills, when no register is free,
//! the interval that ends last. In a loop the value that ends last is
//! usually the one carried round the back edge (an induction variable,
//! an accumulator, a pointer the loop walks), which is the worst value
//! to keep in memory. At M21 the victim is instead the interval with the
//! lowest estimated spill cost, with the interval that ends last breaking
//! ties.
//!
//! The cost of a value is the estimated number of times its definition
//! and its uses execute: each counts at the estimated frequency of its
//! block ([`block_freqs`]). Chaitin, "Register Allocation & Spilling via
//! Graph Coloring" (SIGPLAN '82 Symposium on Compiler Construction),
//! estimates spill cost the same way, with each loop level multiplying
//! the count; here loop levels ([`loop_depths`], up to [`DEPTH_MAX`])
//! multiply a header's frequency by [`LOOP_WEIGHT`] and branches divide
//! it among their successors. A `phi` operand is used on the edge from
//! its predecessor (the copy is written at the end of that block), so it
//! counts at the predecessor's frequency; a parameter is defined at the
//! entry.
//!
//! Loops are natural loops: a back edge `u -> h` where `h` dominates `u`
//! (dominators by Cooper, Harvey and Kennedy, "A Simple, Fast Dominance
//! Algorithm", 2001), whose body is the header and every block that
//! reaches `u` without passing through `h`. To keep compile time linear
//! in practice, filling loop bodies stops after [`LOOP_WORK_MAX`] plus
//! [`LOOP_WORK_PER_BLOCK`] block visits per block in all; loops not yet
//! filled then count as depth zero, which only makes the estimate worse,
//! never the code wrong.

use super::super::bir::*;
use super::super::verify::{dominators, for_each_op_use, predecessors, term_uses};

/// Weight of one loop level.
pub const LOOP_WEIGHT: u64 = 8;

/// Deepest loop level that still raises the weight.
pub const DEPTH_MAX: u32 = 4;

/// Total block visits allowed when filling loop bodies, per block of the
/// function, plus a fixed allowance (compile-time cap, like the branch
/// pass's `CARRY_BLOCKS_MAX`).
pub const LOOP_WORK_PER_BLOCK: usize = 16;
pub const LOOP_WORK_MAX: usize = 4096;

/// Loop nesting depth of each block, capped at [`DEPTH_MAX`].
pub fn loop_depths(func: &Function) -> Vec<u32> {
    depths_of(func.blocks.len(), &natural_loops(func))
}

/// Nesting depth of each of `nb` blocks from its loops, capped at
/// [`DEPTH_MAX`].
fn depths_of(nb: usize, loops: &[Loop]) -> Vec<u32> {
    let mut depth = vec![0u32; nb];
    for l in loops {
        for &b in &l.body {
            if depth[b] < DEPTH_MAX {
                depth[b] += 1;
            }
        }
    }
    depth
}

/// A natural loop: its header and every block of its body (the header
/// first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loop {
    pub header: usize,
    pub body: Vec<usize>,
}

/// The natural loops of `func`, one per header, in header order. Filling
/// bodies stops when the work budget runs out; the loops filled so far
/// are returned (M27: shared by [`loop_depths`] and live-range splitting).
pub fn natural_loops(func: &Function) -> Vec<Loop> {
    let nb = func.blocks.len();
    let mut loops = Vec::new();
    if nb == 0 {
        return loops;
    }
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut budget = LOOP_WORK_MAX + LOOP_WORK_PER_BLOCK * nb;
    // Entry and exit numbers of an Euler tour of the dominator tree, so
    // "h dominates p" is two comparisons however deep p is (walking up
    // the tree from each latch candidate would cost its depth, outside
    // the budget below).
    let (tin, tout) = {
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); nb];
        for (b, d) in idom.iter().enumerate() {
            if let Some(d) = d {
                if d.0 as usize != b {
                    kids[d.0 as usize].push(b);
                }
            }
        }
        let (mut tin, mut tout) = (vec![0usize; nb], vec![0usize; nb]);
        let mut clock = 0;
        let mut walk: Vec<(usize, usize)> = vec![(0, 0)];
        tin[0] = clock;
        clock += 1;
        while let Some((b, next)) = walk.pop() {
            if let Some(&k) = kids[b].get(next) {
                walk.push((b, next + 1));
                tin[k] = clock;
                clock += 1;
                walk.push((k, 0));
            } else {
                tout[b] = clock;
                clock += 1;
            }
        }
        (tin, tout)
    };
    // A back edge's source never comes before its header in reverse
    // postorder, so forward edges skip the dominance test.
    let mut rank = vec![usize::MAX; nb];
    for (i, b) in super::liveness::program_order(func).iter().enumerate() {
        rank[b.0 as usize] = i;
    }
    // Blocks of the current loop, with a stamp per header so a header
    // with several back edges forms one loop.
    let mut mark = vec![u32::MAX; nb];
    let mut stack: Vec<usize> = Vec::new();
    'headers: for h in 0..nb {
        if idom[h].is_none() {
            continue;
        }
        let latches: Vec<usize> = preds[h]
            .iter()
            .map(|p| p.0 as usize)
            .filter(|&p| {
                p < nb
                    && idom[p].is_some()
                    && rank[p] >= rank[h]
                    && tin[h] <= tin[p]
                    && tout[p] <= tout[h]
            })
            .collect();
        if latches.is_empty() {
            continue;
        }
        let stamp = h as u32;
        mark[h] = stamp;
        let mut body = vec![h];
        for &l in &latches {
            if mark[l] != stamp {
                mark[l] = stamp;
                body.push(l);
                stack.push(l);
            }
        }
        while let Some(b) = stack.pop() {
            if budget == 0 {
                break 'headers;
            }
            budget -= 1;
            for p in &preds[b] {
                let p = p.0 as usize;
                if p < nb && mark[p] != stamp && idom[p].is_some() {
                    mark[p] = stamp;
                    body.push(p);
                    stack.push(p);
                }
            }
        }
        loops.push(Loop { header: h, body });
    }
    loops
}

/// Estimated execution frequency of each block, the entry block being
/// [`ENTRY_FREQ`]: a static profile in the manner of Wu and Larus,
/// "Static Branch Frequency and Program Profile Analysis" (MICRO 27,
/// 1994), with every branch direction equally likely. Blocks are visited
/// in reverse postorder; a block's frequency is the sum over its forward
/// incoming edges of the predecessor's frequency divided among that
/// predecessor's outgoing edges. An edge that enters loops (into a
/// header) multiplies by [`LOOP_WEIGHT`] for each level of [`loop_depths`]
/// it enters, and an edge that leaves loops divides by [`LOOP_WEIGHT`]
/// for each level it leaves, so the code after a loop is
/// not counted as hot as the loop. With equal branch odds, the arms of a
/// `switch` in an interpreter loop share the loop's frequency instead of
/// each counting as often as the loop header, which a pure nesting-depth
/// weight would assume.
pub fn block_freqs(func: &Function, depth: &[u32]) -> Vec<u64> {
    let nb = func.blocks.len();
    let mut freq = vec![0f64; nb];
    if nb == 0 {
        return Vec::new();
    }
    let order = super::liveness::program_order(func);
    let mut rank = vec![usize::MAX; nb];
    for (i, b) in order.iter().enumerate() {
        rank[b.0 as usize] = i;
    }
    let scale = LOOP_WEIGHT as f64;
    // What flows into each block along forward edges, pushed from each
    // predecessor once its own frequency is known (every forward
    // predecessor comes earlier in reverse postorder). Each edge counts,
    // so a `switch` with several cases to one block gives it each case's
    // share.
    let mut inflow = vec![0f64; nb];
    for (i, b) in order.iter().enumerate() {
        let b = b.0 as usize;
        freq[b] = if i == 0 { ENTRY_FREQ as f64 } else { inflow[b] };
        let succs = func.blocks[b].term.successors();
        let share = freq[b] / succs.len().max(1) as f64;
        for to in succs {
            let t = to.0 as usize;
            if t >= nb || rank[t] <= rank[b] {
                continue;
            }
            // Entering loops multiplies by LOOP_WEIGHT per level entered
            // (so the depth cap also caps the weight), leaving them
            // divides per level left.
            let mut f = share;
            for _ in 0..depth[t].saturating_sub(depth[b]) {
                f *= scale;
            }
            for _ in 0..depth[b].saturating_sub(depth[t]) {
                f /= scale;
            }
            inflow[t] += f;
        }
    }
    freq.iter()
        .map(|&f| {
            if f.is_finite() {
                (f.round() as u64).clamp(1, FREQ_MAX)
            } else {
                FREQ_MAX
            }
        })
        .collect()
}

/// Frequency of the entry block in [`block_freqs`].
pub const ENTRY_FREQ: u64 = 1024;

/// Largest frequency [`block_freqs`] reports.
pub const FREQ_MAX: u64 = 1 << 40;

/// Spill costs, and the depth-weighted ABI calls that a caller-saved
/// home would have to be saved and restored around.
#[derive(Debug, Default, Clone)]
pub struct Costs {
    /// Depth-weighted count of each value's definition and uses.
    pub spill: Vec<u64>,
    /// ABI call positions, sorted, and `prefix[i]` the summed weight of
    /// the first `i` of them.
    calls: Vec<u32>,
    prefix: Vec<u64>,
    /// M25: estimated frequency of the block that defines each value
    /// (the entry block's for parameters).
    pub def_freq: Vec<u64>,
    /// M27: estimated frequency of each block ([`block_freqs`]).
    pub freq: Vec<u64>,
    /// M27: the natural loops [`loop_depths`] counted.
    pub loops: Vec<Loop>,
}

impl Costs {
    /// Summed weight of the ABI calls strictly inside `[start, end]`.
    pub fn calls_inside(&self, start: u32, end: u32) -> u64 {
        let lo = self.calls.partition_point(|&p| p <= start);
        let hi = self.calls.partition_point(|&p| p < end);
        if hi <= lo {
            0
        } else {
            self.prefix[hi] - self.prefix[lo]
        }
    }

    /// Whether a caller-saved home is not worth having for a value with
    /// interval `[start, end]`: saving it before and restoring it after
    /// each call it crosses costs more than the loads and stores its
    /// slot would.
    pub fn caller_saved_loses(&self, reg: VReg, start: u32, end: u32) -> bool {
        let spill = self.spill.get(reg.0 as usize).copied().unwrap_or(0);
        self.calls_inside(start, end).saturating_mul(2) > spill
    }
}

/// Spill costs of every value and the weights of the calls in `func`.
pub fn costs(func: &Function) -> Costs {
    let loops = natural_loops(func);
    let depth = depths_of(func.blocks.len(), &loops);
    let freq = block_freqs(func, &depth);
    let spill = spill_costs_with(func, &freq);
    let (tops, _) = super::liveness::number_positions(func);
    let mut calls: Vec<(u32, u64)> = Vec::new();
    let mut def_freq = vec![ENTRY_FREQ; func.vreg_types.len()];
    for (b, block) in func.blocks.iter().enumerate() {
        let w = freq[b];
        let mut pos = tops[b];
        for inst in &block.insts {
            if let Some(slot) = inst.def.and_then(|d| def_freq.get_mut(d.0 as usize)) {
                *slot = w;
            }
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            if super::liveness::is_abi_call(&inst.op) {
                calls.push((pos, w));
            }
        }
    }
    calls.sort_unstable();
    let mut prefix = Vec::with_capacity(calls.len() + 1);
    prefix.push(0u64);
    for &(_, w) in &calls {
        let last = *prefix.last().unwrap_or(&0);
        prefix.push(last.saturating_add(w));
    }
    Costs {
        spill,
        calls: calls.into_iter().map(|(p, _)| p).collect(),
        prefix,
        def_freq,
        freq,
        loops,
    }
}

/// Spill cost of each virtual register: the depth-weighted count of its
/// definition and uses.
pub fn spill_costs(func: &Function) -> Vec<u64> {
    let depth = loop_depths(func);
    spill_costs_with(func, &block_freqs(func, &depth))
}

fn spill_costs_with(func: &Function, freq: &[u64]) -> Vec<u64> {
    let n = func.vreg_types.len();
    let mut cost = vec![0u64; n];
    if func.blocks.is_empty() {
        return cost;
    }
    let weight = |b: usize| freq.get(b).copied().unwrap_or(1);
    let add = |cost: &mut Vec<u64>, val: &Val, w: u64| {
        if let Val::Reg(r) = val {
            if let Some(c) = cost.get_mut(r.0 as usize) {
                *c = c.saturating_add(w);
            }
        }
    };
    for p in &func.params {
        add(&mut cost, &Val::Reg(p.reg), ENTRY_FREQ);
    }
    for (b, block) in func.blocks.iter().enumerate() {
        let w = weight(b);
        for inst in &block.insts {
            if let Some(d) = inst.def {
                add(&mut cost, &Val::Reg(d), w);
            }
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (val, from) in incoming {
                        add(&mut cost, val, weight(from.0 as usize));
                    }
                }
                op => for_each_op_use(op, &mut |v| add(&mut cost, v, w)),
            }
        }
        for v in term_uses(&block.term) {
            add(&mut cost, v, w);
        }
    }
    cost
}
