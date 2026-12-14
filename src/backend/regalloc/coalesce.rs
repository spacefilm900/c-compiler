//! Copy coalescing for milestone M10.
//!
//! After linear scan has coloured the intervals, two values connected by a
//! copy share a register when that colour is allowed for both and they are
//! not live at the same time, except at the copy itself. The copies are
//! the moves of a `phi` on an incoming edge and identity casts (`bitcast`,
//! `ptrtoint`, `inttoptr` of the same width). Instruction selection already
//! drops a move whose source and destination are the same register
//! ([`super::super::edges::Gen::parallel_move`], [`super::super::isel`]).
//!
//! Register *hints* are applied before the scan so the first colouring
//! already prefers an incoming argument register, a call-argument
//! register, or `%rax` for a returned value (the hint of Wimmer and
//! Franz, "Linear Scan Register Allocation on SSA Form", CGO 2010).

use super::super::blockorder::{Estimate, Knobs};
use std::collections::HashSet;

use super::super::fasthash::FastMap;

use super::super::bir::*;
use super::super::isel::{Reg, ARG_REGS};
use super::super::verify::{for_each_op_use, for_each_term_use};
use super::{fits_register, Alloc};

/// Preferred physical registers for each virtual register, in order.
pub fn hints(func: &Function) -> Vec<Vec<Reg>> {
    let n = func.vreg_types.len();
    let mut out = vec![Vec::new(); n];
    let mut push = |reg: VReg, phys: Reg| {
        if (reg.0 as usize) < out.len() {
            let list = &mut out[reg.0 as usize];
            if !list.contains(&phys) {
                list.push(phys);
            }
        }
    };
    for (preg, phys) in super::incoming_args(func) {
        push(preg, phys);
    }
    for block in &func.blocks {
        if let Term::Ret(Some((ty, Val::Reg(v)))) = &block.term {
            if fits_register(ty) && !ty.is_float() {
                push(*v, Reg::Ax);
            }
        }
        for inst in &block.insts {
            if let Op::Call { args, .. } = &inst.op {
                for (v, phys) in gp_arg_regs(args) {
                    push(v, phys);
                }
            }
            // M25: a variable shift count is read from %cl (Intel SDM
            // vol. 2, SAL/SAR/SHL/SHR), so a count living in %rcx needs
            // neither a move nor an eviction around the shift.
            if let Op::Bin {
                op: BinOp::Shl | BinOp::LShr | BinOp::AShr,
                b: Val::Reg(v),
                ..
            } = &inst.op
            {
                push(*v, Reg::Cx);
            }
        }
    }
    out
}

/// Put each hint that the interval may use at the front of `allow`.
pub fn prefer(allow: &mut Vec<Reg>, hints: &[Reg]) {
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

/// Recolour copy-related values so they share a register when they do
/// not interfere. `allow[v]` is the physical set linear scan considered
/// for `v`. Rebuilds [`Alloc::used`] from the resulting homes; the
/// caller refreshes call-site saves.
pub fn coalesce(
    func: &Function,
    a: &mut Alloc,
    allow: &[Vec<Reg>],
    live: &[PosSet],
    est: Option<&Estimate>,
) {
    let n = a.home.len();
    if n == 0 {
        return;
    }
    let mut copies = copy_pairs(func);
    let ops = op_pairs(func);
    // M37: the pairs whose copies run most often first (a stable sort, so
    // ties keep their order), so a phi shares its register with the value
    // of its most frequent incoming edge when not every pair can be joined.
    // (One pair has no order to choose; the estimate is the layout's, built
    // once for both, or built here when the caller has none.)
    if copies.len() > 1 {
        let own;
        let est = match est {
            Some(e) => e,
            None => {
                own = Estimate::new(func, &HashSet::new(), Knobs::from_env());
                &own
            }
        };
        let w = pair_weights(func, est, &copies);
        let key = |p: &(VReg, VReg)| w.get(p).copied().unwrap_or(0.0);
        copies.sort_by(|x, y| key(y).total_cmp(&key(x)));
    }
    let mut pairs: Vec<((VReg, VReg), bool)> = copies.into_iter().map(|p| (p, false)).collect();
    pairs.extend(ops.into_iter().map(|p| (p, true)));
    let exclude = copy_positions(func);
    let mut members = Members::new(&a.home, live);
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    // The members of each group, by the group's root (M37: a group moves
    // as a whole, and finding its members must not scan every value).
    let mut groups: Vec<Vec<usize>> = (0..n).map(|v| vec![v]).collect();
    fn union(parent: &mut [usize], groups: &mut [Vec<usize>], x: usize, y: usize) {
        let px = find(parent, x);
        let py = find(parent, y);
        if px != py {
            parent[py] = px;
            let moved = std::mem::take(&mut groups[py]);
            groups[px].extend(moved);
        }
    }
    // M27: values a copy pair (phi or identity cast) has joined, and
    // values an operation pair has joined to one of those. An operation
    // pair, tried later, recolours only a value outside such a group, so
    // it cannot undo a phi's coalescing.
    let mut copied = vec![false; n];
    for &((x, y), strict) in &pairs {
        let (x, y) = (x.0 as usize, y.0 as usize);
        if x >= n || y >= n {
            continue;
        }
        let (hx, hy) = (a.home[x], a.home[y]);
        let Some(rx) = hx else { continue };
        let Some(ry) = hy else { continue };
        if rx == ry {
            union(&mut parent, &mut groups, x, y);
            if !strict {
                copied[x] = true;
                copied[y] = true;
            }
            continue;
        }
        let try_recolor = |a: &mut Alloc, members: &mut Members, to: usize, r: Reg| {
            if to >= allow.len() || !allow[to].contains(&r) {
                return false;
            }
            // A value that a copy pair has already joined to its group
            // does not move alone (M37: pairs come hottest first, so that
            // would undo a more frequent pair); its group may move as a
            // whole (below). Operation pairs (M27) never move it.
            if copied[to] {
                return false;
            }
            // An operation pair must not trade a callee-saved home (kept
            // for a value live across a call) for a caller-saved one.
            let pool = |reg: Reg| super::POOL.contains(&reg);
            if strict && a.home[to].is_some_and(pool) && !pool(r) {
                return false;
            }
            // Including `from` and its group: a copy pair may still be
            // live at the same time, and must not share a register.
            let clash = members.any_overlapping(r, &live[to], |w| {
                w != to && interfere(to, w, live, &exclude)
            });
            if clash {
                return false;
            }
            members.recolor(to, a.home[to], r, &live[to]);
            a.home[to] = Some(r);
            true
        };
        let mut joined = try_recolor(a, &mut members, y, rx) || try_recolor(a, &mut members, x, ry);
        // M37: a value already in a group moves only with its whole group,
        // into the partner's register, when no member clashes there.
        if !joined && !strict {
            for (from, r) in [(y, rx), (x, ry)] {
                let root = find(&mut parent, from);
                let mut group = groups[root].clone();
                group.sort_unstable();
                let ok = group.iter().all(|&m| {
                    m < allow.len()
                        && allow[m].contains(&r)
                        && a.home[m].is_some()
                        && !members.any_overlapping(r, &live[m], |w| {
                            group.binary_search(&w).is_err() && interfere(m, w, live, &exclude)
                        })
                });
                if ok {
                    for &m in &group {
                        members.recolor(m, a.home[m], r, &live[m]);
                        a.home[m] = Some(r);
                    }
                    joined = true;
                    break;
                }
            }
        }
        if joined {
            union(&mut parent, &mut groups, x, y);
            // An operation pair that joined a value of such a group
            // keeps its partner in the group's register too.
            if !strict || copied[x] || copied[y] {
                copied[x] = true;
                copied[y] = true;
            }
        }
    }
    let live_regs: Vec<Reg> = a.home.iter().flatten().copied().collect();
    a.used = super::POOL
        .iter()
        .copied()
        .filter(|r| live_regs.contains(r))
        .collect();
}

/// M37: estimated execution count of each copy pair's copies, from the
/// branch estimate of the block layout (static heuristics and
/// `branch_weights`): for a phi and one of its incoming values, the
/// frequency of the edges that carry that value (its predecessor's
/// frequency times the edge's probability); and, for every other
/// instruction, the frequency of its block on the pair of its result and
/// each operand when both are in copy pairs, which weighs an identity cast
/// and also a loop-carried value's update beside its phi.
fn pair_weights(
    func: &Function,
    est: &Estimate,
    copies: &[(VReg, VReg)],
) -> std::collections::HashMap<(VReg, VReg), f64> {
    let freq = est.freqs();
    let mut member = vec![false; func.vreg_types.len()];
    for &(a, b) in copies {
        member[a.0 as usize] = true;
        member[b.0 as usize] = true;
    }
    let mut out: std::collections::HashMap<(VReg, VReg), f64> = std::collections::HashMap::new();
    let mut add = |a: VReg, b: VReg, w: f64| {
        if a != b {
            let key = if a < b { (a, b) } else { (b, a) };
            *out.entry(key).or_insert(0.0) += w;
        }
    };
    for (bi, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (val, pred) in incoming {
                        if let Val::Reg(v) = val {
                            let p = pred.0 as usize;
                            let prob = est
                                .probs
                                .get(p)
                                .and_then(|s| s.iter().find(|(t, _)| *t == bi).map(|(_, q)| *q));
                            let f = freq.get(p).copied().unwrap_or(0.0);
                            add(def, *v, f * prob.unwrap_or(0.0));
                        }
                    }
                }
                op => {
                    // Only a pair of two values that are in copy pairs can
                    // be one (a loop-carried update beside its phi, or an
                    // identity cast); skip the rest cheaply.
                    if !member[def.0 as usize] {
                        continue;
                    }
                    let f = freq.get(bi).copied().unwrap_or(0.0);
                    super::super::verify::for_each_op_use(op, &mut |u| {
                        if let Val::Reg(v) = u {
                            if member[v.0 as usize] {
                                add(def, *v, f);
                            }
                        }
                    });
                }
            }
        }
    }
    out
}

/// Integer and pointer call arguments that travel in the ABI registers,
/// in that order. Aggregates and unusual cases are skipped; a wrong hint
/// is only a preference.
fn gp_arg_regs(args: &[(Ty, ArgAttrs, Val)]) -> Vec<(VReg, Reg)> {
    let mut gp = 0usize;
    let mut out = Vec::new();
    for (ty, _, val) in args {
        if ty.is_float() {
            continue;
        }
        if matches!(ty, Ty::Int(128)) {
            gp += 2;
            continue;
        }
        if gp >= ARG_REGS.len() {
            continue;
        }
        if fits_register(ty) {
            if let Val::Reg(v) = val {
                out.push((*v, ARG_REGS[gp]));
            }
            gp += 1;
        } else {
            gp += 1;
        }
    }
    out
}

pub(super) fn is_identity_cast(op: &CastOp, from: &Ty, to: &Ty) -> bool {
    matches!(op, CastOp::Bitcast | CastOp::PtrToInt | CastOp::IntToPtr)
        && fits_register(from)
        && fits_register(to)
        && !from.is_float()
        && !to.is_float()
        && gpr_bits(from) == gpr_bits(to)
}

fn gpr_bits(ty: &Ty) -> u32 {
    match ty {
        Ty::Int(n) => *n,
        Ty::Ptr => 64,
        _ => 0,
    }
}

/// Copy-related virtual-register pairs (phi with an incoming value, or
/// an identity cast and its source).
fn copy_pairs(func: &Function) -> Vec<(VReg, VReg)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |a: VReg, b: VReg| {
        if a != b {
            let key = if a < b { (a, b) } else { (b, a) };
            if seen.insert(key) {
                out.push(key);
            }
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            match (&inst.op, inst.def) {
                (Op::Phi { incoming, .. }, Some(def)) => {
                    for (val, _) in incoming {
                        if let Val::Reg(v) = val {
                            add(def, *v);
                        }
                    }
                }
                (
                    Op::Cast {
                        op,
                        from,
                        a: Val::Reg(v),
                        to,
                        ..
                    },
                    Some(def),
                ) if is_identity_cast(op, from, to) => {
                    add(def, *v);
                }
                _ => {}
            }
        }
    }
    out
}

/// M14: two-address operations prefer their result in the register of
/// their first operand (and a commutative one, of either operand), so
/// instruction selection need not copy it first. [`coalesce`] tries these
/// after the phi and identity-cast pairs, which matter more, and never
/// moves a value out of a callee-saved register for them.
fn op_pairs(func: &Function) -> Vec<(VReg, VReg)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |a: VReg, b: VReg| {
        if a != b {
            let key = if a < b { (a, b) } else { (b, a) };
            if seen.insert(key) {
                out.push(key);
            }
        }
    };
    // A result with an ABI hint (a call argument, a return value) keeps
    // that preference instead.
    let hinted = hints(func);
    for block in &func.blocks {
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            if hinted.get(def.0 as usize).is_some_and(|h| !h.is_empty()) {
                continue;
            }
            match &inst.op {
                Op::Bin { op, ty, a, b } if fits_register(ty) => {
                    if let Val::Reg(v) = a {
                        add(def, *v);
                    }
                    let commutative = matches!(
                        op,
                        BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor
                    );
                    if let (true, Val::Reg(v)) = (commutative, b) {
                        add(def, *v);
                    }
                }
                Op::Cast {
                    op: CastOp::ZExt | CastOp::SExt | CastOp::Trunc,
                    from,
                    a: Val::Reg(v),
                    to,
                } if fits_register(from) && fits_register(to) => add(def, *v),
                Op::PtrOff {
                    base: Val::Reg(v), ..
                } => add(def, *v),
                _ => {}
            }
        }
    }
    out
}

/// Every virtual register some instruction, phi or terminator reads.
fn used_vregs(func: &Function) -> Vec<bool> {
    let mut out = vec![false; func.vreg_types.len()];
    let mut mark = |v: &Val| {
        if let Val::Reg(r) = v {
            if let Some(flag) = out.get_mut(r.0 as usize) {
                *flag = true;
            }
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            for_each_op_use(&inst.op, &mut mark);
        }
        for_each_term_use(&block.term, &mut mark);
    }
    out
}

/// Positions where a definition meets one of its sources. Those two may
/// share a register there (a two-address increment, an identity cast).
/// Not for an unused result (a division kept for its trap): it is live
/// only at its definition, so sharing would let its write destroy a
/// source that is still read later. Phi copies are handled by not
/// marking the dest live at the predecessor bottom.
///
/// The positions of each pair (the smaller register first) are sorted.
fn copy_positions(func: &Function) -> FastMap<(u32, u32), Vec<u32>> {
    let mut out: FastMap<(u32, u32), Vec<u32>> = FastMap::default();
    let used = used_vregs(func);
    let (tops, _bottoms) = super::liveness::number_positions(func);
    for (b, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[b];
        for inst in &block.insts {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            if let Some(def) = inst
                .def
                .filter(|d| used.get(d.0 as usize).copied().unwrap_or(false))
            {
                for_each_op_use(&inst.op, &mut |val| {
                    if let Val::Reg(v) = val {
                        let key = if def < *v { (def.0, v.0) } else { (v.0, def.0) };
                        out.entry(key).or_default().push(pos);
                    }
                });
            }
        }
    }
    for list in out.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    // Phi copies are not excluded: the dest is not marked live at the
    // predecessor bottom, so a simple loop phi and its increment do not
    // meet, but two sources copied on the same edge still do (rotate3).
    out
}

/// A set of positions kept as sorted runs `(first, last)` (both
/// inclusive) that neither overlap nor touch. A value is live over a few
/// stretches of a function, so this is far smaller than one entry per
/// position, and two sets are compared in time proportional to their runs
/// (M18; a hash set of positions made coalescing quadratic).
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct PosSet {
    runs: Vec<(u32, u32)>,
}

impl PosSet {
    /// Add `p` while building: cheap when positions arrive in order or
    /// next to the last run. Call [`PosSet::normalize`] before querying.
    fn push(&mut self, p: u32) {
        if let Some(last) = self.runs.last_mut() {
            if p >= last.0 && p <= last.1 {
                return;
            }
            if p + 1 == last.0 {
                last.0 = p;
                return;
            }
            if p == last.1 + 1 {
                last.1 = p;
                return;
            }
        }
        self.runs.push((p, p));
    }

    /// Sort the runs and merge those that overlap or touch.
    fn normalize(&mut self) {
        self.runs.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(self.runs.len());
        for &(lo, hi) in &self.runs {
            match out.last_mut() {
                Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
                _ => out.push((lo, hi)),
            }
        }
        self.runs = out;
    }

    pub fn runs(&self) -> &[(u32, u32)] {
        &self.runs
    }

    pub fn contains(&self, p: u32) -> bool {
        let i = self.runs.partition_point(|r| r.1 < p);
        self.runs.get(i).is_some_and(|r| r.0 <= p)
    }

    /// Add `p` to a normalised set.
    pub fn insert(&mut self, p: u32) {
        let i = self.runs.partition_point(|r| r.1 < p);
        if self.runs.get(i).is_some_and(|r| r.0 <= p) {
            return;
        }
        let join_prev = i > 0 && self.runs[i - 1].1 + 1 == p;
        let join_next = self.runs.get(i).is_some_and(|r| p + 1 == r.0);
        match (join_prev, join_next) {
            (true, true) => {
                self.runs[i - 1].1 = self.runs[i].1;
                self.runs.remove(i);
            }
            (true, false) => self.runs[i - 1].1 = p,
            (false, true) => self.runs[i].0 = p,
            (false, false) => self.runs.insert(i, (p, p)),
        }
    }
}

/// Runs longer than this are kept apart from the short ones, so a search
/// for the runs near a position looks at a bounded stretch of the short
/// ones.
const LONG_RUN: u32 = 512;

/// Which values currently have each register as their home, and the live
/// runs of those values, so a recolouring tests only the values whose
/// runs overlap the one being recoloured (M18; testing every value that
/// shares the register made coalescing quadratic).
struct Members {
    of: Vec<RegMembers>,
}

struct RegMembers {
    reg: Reg,
    /// `(first, last, value)` of each short run, sorted.
    short: Vec<(u32, u32, usize)>,
    /// The long runs, in no order.
    long: Vec<(u32, u32, usize)>,
}

impl RegMembers {
    fn add(&mut self, v: usize, set: &PosSet) {
        for &(lo, hi) in set.runs() {
            let e = (lo, hi, v);
            if hi - lo >= LONG_RUN {
                self.long.push(e);
            } else {
                let i = self.short.partition_point(|x| *x < e);
                self.short.insert(i, e);
            }
        }
    }

    fn remove(&mut self, v: usize, set: &PosSet) {
        for &(lo, hi) in set.runs() {
            let e = (lo, hi, v);
            if hi - lo >= LONG_RUN {
                if let Some(i) = self.long.iter().position(|x| *x == e) {
                    self.long.swap_remove(i);
                }
            } else if let Ok(i) = self.short.binary_search(&e) {
                self.short.remove(i);
            }
        }
    }
}

impl Members {
    fn new(home: &[Option<Reg>], live: &[PosSet]) -> Members {
        let mut m = Members { of: Vec::new() };
        for (v, h) in home.iter().enumerate() {
            if let (Some(r), Some(set)) = (h, live.get(v)) {
                let slot = m.slot(*r);
                for &(lo, hi) in set.runs() {
                    let e = (lo, hi, v);
                    if hi - lo >= LONG_RUN {
                        slot.long.push(e);
                    } else {
                        slot.short.push(e);
                    }
                }
            }
        }
        for slot in &mut m.of {
            slot.short.sort_unstable();
        }
        m
    }

    fn slot(&mut self, r: Reg) -> &mut RegMembers {
        let i = match self.of.iter().position(|x| x.reg == r) {
            Some(i) => i,
            None => {
                self.of.push(RegMembers {
                    reg: r,
                    short: Vec::new(),
                    long: Vec::new(),
                });
                self.of.len() - 1
            }
        };
        &mut self.of[i]
    }

    /// Whether `test` holds for some value in `r` that has a run
    /// overlapping a run of `set` (a value may be tested more than once;
    /// the search stops at the first that passes).
    fn any_overlapping(&self, r: Reg, set: &PosSet, mut test: impl FnMut(usize) -> bool) -> bool {
        let Some(slot) = self.of.iter().find(|x| x.reg == r) else {
            return false;
        };
        for &(lo, hi) in set.runs() {
            // A short run that ends at or after `lo` starts after
            // `lo - LONG_RUN`.
            let from = slot.short.partition_point(|e| e.0 + LONG_RUN <= lo);
            let to = slot.short.partition_point(|e| e.0 <= hi);
            for e in &slot.short[from..to.max(from)] {
                if e.1 >= lo && test(e.2) {
                    return true;
                }
            }
            for e in &slot.long {
                if e.0 <= hi && e.1 >= lo && test(e.2) {
                    return true;
                }
            }
        }
        false
    }

    fn recolor(&mut self, v: usize, from: Option<Reg>, to: Reg, set: &PosSet) {
        if let Some(old) = from {
            self.slot(old).remove(v, set);
        }
        self.slot(to).add(v, set);
    }
}

fn interfere(a: usize, b: usize, live: &[PosSet], exclude: &FastMap<(u32, u32), Vec<u32>>) -> bool {
    if a >= live.len() || b >= live.len() {
        return false;
    }
    let key = if a < b {
        (a as u32, b as u32)
    } else {
        (b as u32, a as u32)
    };
    let (ra, rb) = (live[a].runs(), live[b].runs());
    let (mut i, mut j) = (0, 0);
    while i < ra.len() && j < rb.len() {
        let first = ra[i].0.max(rb[j].0);
        let last = ra[i].1.min(rb[j].1);
        if first <= last {
            // Every position of the overlap that is not excluded is a
            // clash; the excluded ones inside it are counted by search.
            let width = (last - first) as usize + 1;
            let skipped = exclude.get(&key).map_or(0, |list| {
                list.partition_point(|&p| p <= last) - list.partition_point(|&p| p < first)
            });
            if width > skipped {
                return true;
            }
        }
        if ra[i].1 < rb[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    false
}

/// Positions at which each virtual register must keep its value, for
/// coalescing: uses, values live through an instruction, and the
/// instruction that defines it. A def and its own sources are excluded
/// at that position ([`copy_positions`]), so two ranges that meet at a
/// two-address instruction (`%j = add %i, 1` whose result is later
/// copied to `%i`) still do not interfere there. An unused call result
/// has no uses, but must still interfere at the call with values live
/// across it.
pub(super) fn live_for_coalesce(func: &Function, n: usize) -> Vec<PosSet> {
    let mut live = vec![PosSet::default(); n];
    if n == 0 || func.blocks.is_empty() {
        return live;
    }
    let mark = |live: &mut [PosSet], r: VReg, pos: u32| {
        if (r.0 as usize) < live.len() {
            live[r.0 as usize].push(pos);
        }
    };
    let index = |val: &Val| match val {
        Val::Reg(r) if (r.0 as usize) < n => Some(*r),
        _ => None,
    };
    let nb = func.blocks.len();
    let (top, bottom) = super::liveness::number_positions(func);
    let mut gen = vec![Bits::new(n); nb];
    let mut kill = vec![Bits::new(n); nb];
    let mut phi_out = vec![Bits::new(n); nb];
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (val, from) in incoming {
                        if let Some(r) = index(val) {
                            let p = from.0 as usize;
                            if p < nb {
                                phi_out[p].set(r.0 as usize);
                            }
                        }
                    }
                    if let Some(d) = inst.def {
                        if (d.0 as usize) < n {
                            kill[b].set(d.0 as usize);
                        }
                    }
                }
                op => {
                    for_each_op_use(op, &mut |val| {
                        if let Some(r) = index(val) {
                            if !kill[b].get(r.0 as usize) {
                                gen[b].set(r.0 as usize);
                            }
                        }
                    });
                    if let Some(d) = inst.def {
                        if (d.0 as usize) < n {
                            kill[b].set(d.0 as usize);
                        }
                    }
                }
            }
        }
        for_each_term_use(&block.term, &mut |val| {
            if let Some(r) = index(val) {
                if !kill[b].get(r.0 as usize) {
                    gen[b].set(r.0 as usize);
                }
            }
        });
        if matches!(block.term, Term::Ret(None)) {
            if let Some(param) = func.params.iter().find(|p| p.attrs.sret.is_some()) {
                if (param.reg.0 as usize) < n && !kill[b].get(param.reg.0 as usize) {
                    gen[b].set(param.reg.0 as usize);
                }
            }
        }
    }
    let succs: Vec<Vec<usize>> = func
        .blocks
        .iter()
        .map(|b| b.term.successors().iter().map(|s| s.0 as usize).collect())
        .collect();
    let mut live_in = gen.clone();
    let mut live_out = phi_out;
    // Successors before predecessors (postorder), so each pass carries
    // liveness back as far as the loops allow rather than one block;
    // the fixed point does not depend on the order.
    let order: Vec<usize> = super::liveness::program_order(func)
        .iter()
        .rev()
        .map(|b| b.0 as usize)
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &order {
            let mut out = live_out[b].clone();
            for &s in &succs[b] {
                out.union(&live_in[s]);
            }
            let mut inn = out.clone();
            for (w, k) in inn.0.iter_mut().zip(&kill[b].0) {
                *w &= !k;
            }
            changed |= live_in[b].union(&inn);
            live_out[b] = out;
        }
    }
    let mut current = Current::new(n);
    for (b, block) in func.blocks.iter().enumerate() {
        current.clear();
        for r in live_out[b].ones() {
            current.insert(r as u32);
            mark(&mut live, VReg(r as u32), bottom[b]);
        }
        // Incoming values of successor phis are live at the predecessor
        // bottom (the source of the edge copy). The phi itself is not:
        // it only receives the new value there, and marking it would make
        // every phi look live at the same time as its incoming value, and
        // as any other value copied on the same edge (rotate3 in
        // tests/backend/m8_registers.c).
        for &s in &succs[b] {
            for inst in &func.blocks[s].insts {
                if let (Op::Phi { incoming, .. }, Some(_)) = (&inst.op, inst.def) {
                    for (val, from) in incoming {
                        if *from == BlockId(b as u32) {
                            if let Some(r) = index(val) {
                                mark(&mut live, r, bottom[b]);
                            }
                        }
                    }
                }
            }
        }
        for_each_term_use(&block.term, &mut |val| {
            if let Some(r) = index(val) {
                mark(&mut live, r, bottom[b]);
                // Used at the terminator, so live at earlier instructions
                // in this block (a phi returned after a call).
                current.insert(r.0);
            }
        });
        if matches!(block.term, Term::Ret(None)) {
            if let Some(param) = func.params.iter().find(|p| p.attrs.sret.is_some()) {
                mark(&mut live, param.reg, bottom[b]);
                current.insert(param.reg.0);
            }
        }
        let mut inst_pos = Vec::new();
        let mut p = top[b];
        for inst in &block.insts {
            if !matches!(inst.op, Op::Phi { .. }) {
                p += 1;
                inst_pos.push((p, inst));
            }
        }
        for (p, inst) in inst_pos.into_iter().rev() {
            if let Some(d) = inst.def {
                // The def occupies its register at this position, so it
                // interferes with other values live here (an unused call
                // result would otherwise have an empty live set).
                mark(&mut live, d, p);
                current.remove(d.0);
            }
            for_each_op_use(&inst.op, &mut |val| {
                if let Some(r) = index(val) {
                    current.insert(r.0);
                }
            });
            for &r in current.items() {
                mark(&mut live, VReg(r), p);
            }
        }
        for inst in &block.insts {
            if let (Op::Phi { .. }, Some(d)) = (&inst.op, inst.def) {
                mark(&mut live, d, top[b]);
            }
        }
        for r in live_in[b].ones() {
            mark(&mut live, VReg(r as u32), top[b]);
        }
    }
    // Parameters are live at position 0.
    for param in &func.params {
        if (param.reg.0 as usize) < n {
            live[param.reg.0 as usize].push(0);
        }
    }
    for set in &mut live {
        set.normalize();
    }
    live
}

/// The values live at the instruction being scanned: a set with cheap
/// insert, remove and iteration (hashing each one made the scan slow).
struct Current {
    at: Vec<u32>,
    items: Vec<u32>,
}

impl Current {
    fn new(n: usize) -> Current {
        Current {
            at: vec![u32::MAX; n],
            items: Vec::new(),
        }
    }
    fn insert(&mut self, r: u32) {
        if let Some(slot) = self.at.get_mut(r as usize) {
            if *slot == u32::MAX {
                *slot = self.items.len() as u32;
                self.items.push(r);
            }
        }
    }
    fn remove(&mut self, r: u32) {
        let Some(&i) = self.at.get(r as usize) else {
            return;
        };
        if i == u32::MAX {
            return;
        }
        self.items.swap_remove(i as usize);
        if let Some(&moved) = self.items.get(i as usize) {
            self.at[moved as usize] = i;
        }
        self.at[r as usize] = u32::MAX;
    }
    fn clear(&mut self) {
        for &r in &self.items {
            self.at[r as usize] = u32::MAX;
        }
        self.items.clear();
    }
    fn items(&self) -> &[u32] {
        &self.items
    }
}

/// A compact bit set, local to this file so the coalescer can reuse the
/// same data-flow shape as [`liveness`] without exporting the helper.
#[derive(Clone)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    fn get(&self, i: usize) -> bool {
        (self.0[i / 64] >> (i % 64)) & 1 == 1
    }
    fn union(&mut self, other: &Bits) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            let new = *a | *b;
            changed |= new != *a;
            *a = new;
        }
        changed
    }
    fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &word)| {
            let mut rest = word;
            std::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                Some(w * 64 + bit)
            })
        })
    }
}

/// M21: give spilled values a register their exact live positions leave
/// free, most expensive first.
///
/// Linear scan sees one interval per value, from its first to its last
/// live position. Where the blocks of a loop are not laid out together,
/// or a value is live only on some paths, that interval covers many
/// positions where the value is dead, and a register that is free at
/// every position the value is really live looks taken. This pass
/// revisits each spilled value, in decreasing order of spill cost
/// ([`super::cost`]), and gives it the first register of its allowed set
/// (preferences first) whose current members are never live at the same
/// position (the exact sets [`live_for_coalesce`] computes, as in
/// Chaitin's interference test). It is a greedy priority colouring of
/// the values linear scan left over (Chow and Hennessy, "The
/// Priority-Based Coloring Approach to Register Allocation", ACM TOPLAS
/// 12(4), 1990, order by estimated saving). `%rax`, `%rcx` and `%rdx`
/// are not offered: their eviction around instructions follows the
/// linear-scan intervals. At most [`SECOND_CHANCE_MAX`] values are tried
/// per function, to keep compile time bounded. A register a copy
/// partner holds is tried first. Returns how many values got a
/// register.
pub fn second_chance(
    func: &Function,
    a: &mut Alloc,
    allow: &[Vec<Reg>],
    live: &[PosSet],
    cost: &[u64],
) -> usize {
    let n = a.home.len();
    let mut todo: Vec<usize> = (0..n)
        .filter(|&v| {
            a.home[v].is_none()
                && allow.get(v).is_some_and(|al| !al.is_empty())
                && live.get(v).is_some_and(|s| !s.runs().is_empty())
                && cost.get(v).is_some_and(|&c| c > 0)
        })
        .collect();
    if todo.is_empty() {
        return 0;
    }
    todo.sort_by_key(|&v| (std::cmp::Reverse(cost.get(v).copied().unwrap_or(0)), v));
    todo.truncate(SECOND_CHANCE_MAX);
    // Copy-related partners (phi and incoming value, identity cast and
    // source): a register one of them holds is tried first, so the copy
    // between them can be dropped.
    let mut partners: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (x, y) in copy_pairs(func) {
        let (x, y) = (x.0 as usize, y.0 as usize);
        if x < n && y < n {
            partners[x].push(y as u32);
            partners[y].push(x as u32);
        }
    }
    let exclude = copy_positions(func);
    let mut members = Members::new(&a.home, live);
    let mut given = 0;
    let mut order: Vec<Reg> = Vec::new();
    for v in todo {
        order.clear();
        for &p in &partners[v] {
            if let Some(r) = a.home[p as usize] {
                if allow[v].contains(&r) && !order.contains(&r) {
                    order.push(r);
                }
            }
        }
        for &r in &allow[v] {
            if !order.contains(&r) {
                order.push(r);
            }
        }
        for &r in &order {
            if super::TEMP.contains(&r) {
                continue;
            }
            if members.any_overlapping(r, &live[v], |w| w != v && interfere(v, w, live, &exclude)) {
                continue;
            }
            members.recolor(v, None, r, &live[v]);
            a.home[v] = Some(r);
            given += 1;
            break;
        }
    }
    if given > 0 {
        let live_regs: Vec<Reg> = a.home.iter().flatten().copied().collect();
        a.used = super::POOL
            .iter()
            .copied()
            .filter(|r| live_regs.contains(r))
            .collect();
    }
    given
}

/// Most spilled values [`second_chance`] revisits in one function.
pub const SECOND_CHANCE_MAX: usize = 4096;

/// M28: empty callee-saved registers whose values could live in a
/// caller-saved one. A callee-saved register costs a save and a restore
/// on every call of the function that reaches it; a value live across no
/// call (by exact liveness) needs neither in a leaf register
/// ([`super::LEAF`]). For each register in [`Alloc::used`], fewest
/// values first, every value it holds is moved to the first leaf
/// register of its allowed set whose current members are never live at
/// the same position (the interference test of [`second_chance`]); if
/// one value cannot move, the register keeps all of them. Registers that
/// hold a loop split ([`Alloc::regions`]) are left alone. Returns how
/// many registers were freed.
pub fn free_callee_saved(
    func: &Function,
    a: &mut Alloc,
    allow: &[Vec<Reg>],
    live: &[PosSet],
    crossing: &[bool],
) -> usize {
    let n = a.home.len();
    if a.used.is_empty() {
        return 0;
    }
    let mut by_reg: Vec<(Reg, Vec<usize>)> = a
        .used
        .iter()
        .filter(|r| !a.regions.iter().any(|g| g.home == **r))
        .map(|&r| (r, (0..n).filter(|&v| a.home[v] == Some(r)).collect()))
        .collect();
    by_reg.retain(|(_, vs)| {
        !vs.is_empty()
            && vs.len() <= FREE_CALLEE_MAX
            && vs.iter().all(|&v| {
                !crossing.get(v).copied().unwrap_or(true)
                    && live.get(v).is_some_and(|s| !s.runs().is_empty())
                    && allow
                        .get(v)
                        .is_some_and(|al| al.iter().any(|r| super::LEAF.contains(r)))
            })
    });
    if by_reg.is_empty() {
        return 0;
    }
    by_reg.sort_by_key(|(r, vs)| (vs.len(), super::POOL.iter().position(|p| p == r)));
    let exclude = copy_positions(func);
    let mut members = Members::new(&a.home, live);
    let mut freed = 0;
    for (r, vs) in by_reg {
        let mut moved: Vec<(usize, Reg)> = Vec::new();
        let mut ok = true;
        for &v in &vs {
            let to = allow[v]
                .iter()
                .copied()
                .filter(|x| super::LEAF.contains(x))
                .find(|&x| {
                    !members
                        .any_overlapping(x, &live[v], |w| w != v && interfere(v, w, live, &exclude))
                });
            match to {
                Some(x) => {
                    members.recolor(v, Some(r), x, &live[v]);
                    a.home[v] = Some(x);
                    moved.push((v, x));
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            freed += 1;
        } else {
            for (v, x) in moved.into_iter().rev() {
                members.recolor(v, Some(x), r, &live[v]);
                a.home[v] = Some(r);
            }
        }
    }
    if freed > 0 {
        let live_regs: Vec<Reg> = a.home.iter().flatten().copied().collect();
        a.used = super::POOL
            .iter()
            .copied()
            .filter(|r| live_regs.contains(r) || a.regions.iter().any(|g| g.home == *r))
            .collect();
    }
    freed
}

/// Most values a callee-saved register may hold for
/// [`free_callee_saved`] to try to empty it (compile-time bound).
pub const FREE_CALLEE_MAX: usize = 64;
