//! Spill-slot sharing for milestone M16 (`-O1` only).
//!
//! A value without a register keeps a frame slot. A spilled `phi` used to
//! have two: an incoming slot that every predecessor writes before its
//! terminator, and its own slot, which the phi copies the incoming one
//! into at the top of its block ([`super::super::edges`]). Each value
//! carried round a loop in memory therefore cost a copy from its incoming
//! value's slot on every edge and another at the top of the block.
//!
//! This pass does two things. A spilled phi is written *directly*: each
//! predecessor stores its incoming value into the phi's own slot, and the
//! phi has no incoming slot and no copy at the top of its block. That is
//! allowed when the phi is not live at the end of any predecessor (its old
//! value would be overwritten before it is read: the "lost copy" problem)
//! and its block is not the target of an `indirectbr`. Then a direct phi
//! and its incoming values, and the two sides of an identity cast, share
//! one slot when they are never live at the same time, except where the
//! copy between them makes them equal. A copy between two values in the
//! same slot is not emitted. This is copy coalescing on memory, with the
//! interference test of Budimlić et al., "Fast Copy Coalescing and
//! Live-Range Identification" (PLDI 2002): two values interfere when one
//! is live where the other is written.
//!
//! The liveness is the point-by-point one [`super::coalesce`] uses. On top
//! of it, a direct phi is written at the end of each predecessor, where
//! its incoming values (and any other value read on the outgoing edges or
//! by the terminator) are live; and the operands of an `icmp` that
//! instruction selection fuses into the conditional branch are read after
//! the edge copies, so they are live at the end of their block too.

use std::collections::{HashMap, HashSet};

use super::super::fasthash::FastMap;

use super::super::bir::*;
use super::super::frame::is_aggregate;
use super::coalesce::{is_identity_cast, PosSet};
use super::liveness::number_positions;
use super::{is_fixed_alloca, Alloc};

/// Whether a value of this type lives in a plain 8-byte slot that a phi
/// copy or an identity cast moves whole.
fn eight_byte(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int(1 | 8 | 16 | 32 | 64) | Ty::Ptr | Ty::F32 | Ty::F64
    ) && !is_aggregate(ty)
}

/// Fill [`Alloc::slot_class`] and [`Alloc::direct_phi`] for `func`.
pub fn share(func: &Function, a: &mut Alloc, shared: &[PosSet]) {
    let n = func.vreg_types.len();
    a.slot_class = vec![None; n];
    a.direct_phi = vec![false; n];
    if n == 0 || func.blocks.is_empty() {
        return;
    }
    // Values that keep a slot of their own size: no register, no hole.
    let mut spilled = vec![false; n];
    let mut defined = vec![false; n];
    for p in &func.params {
        defined[p.reg.0 as usize] = true;
    }
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if !is_fixed_alloca(&inst.op, b) {
                    defined[d.0 as usize] = true;
                }
            }
        }
    }
    let holed: HashSet<VReg> = a.holes.iter().map(|h| h.reg).collect();
    for v in 0..n {
        let r = VReg(v as u32);
        spilled[v] = defined[v]
            && a.home(r).is_none()
            && a.xmm_home(r).is_none()
            && !a.o2_has_segments(r)
            && a.o2_remat(r).is_none()
            && !holed.contains(&r)
            && eight_byte(&func.vreg_types[v]);
    }
    // Spilled phis in blocks an `indirectbr` does not reach.
    let mut indirect = vec![false; func.blocks.len()];
    for block in &func.blocks {
        if let Term::IndirectBr { dests, .. } = &block.term {
            for to in dests {
                indirect[to.0 as usize] = true;
            }
        }
    }
    let any_phi = func.blocks.iter().enumerate().any(|(b, block)| {
        !indirect[b]
            && block.insts.iter().any(|i| {
                matches!(i.op, Op::Phi { .. }) && i.def.is_some_and(|d| spilled[d.0 as usize])
            })
    });
    if !any_phi {
        return;
    }
    let (_top, bottom) = number_positions(func);
    let mut live: Vec<PosSet> = shared.to_vec();
    // A fused compare reads its operands after the edge copies.
    for (b, block) in func.blocks.iter().enumerate() {
        let Term::CondBr(Val::Reg(c), _, _) = &block.term else {
            continue;
        };
        let last = block
            .insts
            .iter()
            .rev()
            .find(|i| !matches!(i.op, Op::Phi { .. }));
        if let Some(Inst {
            def: Some(d),
            op: Op::ICmp { a: x, b: y, .. },
            ..
        }) = last
        {
            if d == c {
                for v in [x, y] {
                    if let Val::Reg(r) = v {
                        live[r.0 as usize].insert(bottom[b]);
                    }
                }
            }
        }
    }
    // Decide which phis are written directly, and record the positions
    // where a value and the phi it is copied into may meet.
    let mut exclude: FastMap<(u32, u32), Vec<u32>> = FastMap::default();
    let key = |x: u32, y: u32| if x < y { (x, y) } else { (y, x) };
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut writes: Vec<(usize, u32)> = Vec::new();
    for (b, block) in func.blocks.iter().enumerate() {
        if indirect[b] {
            continue;
        }
        for inst in &block.insts {
            let (Op::Phi { incoming, .. }, Some(d)) = (&inst.op, inst.def) else {
                continue;
            };
            let di = d.0 as usize;
            if !spilled[di] {
                continue;
            }
            let ok = incoming
                .iter()
                .all(|(_, from)| !live[di].contains(bottom[from.0 as usize]));
            if !ok {
                continue;
            }
            a.direct_phi[di] = true;
            for (val, from) in incoming {
                let at = bottom[from.0 as usize];
                writes.push((di, at));
                if let Val::Reg(v) = val {
                    if spilled[v.0 as usize] && *v != d {
                        exclude.entry(key(d.0, v.0)).or_default().push(at);
                        pairs.push((d.0, v.0));
                    }
                }
            }
        }
    }
    for (d, at) in writes {
        live[d].insert(at);
    }
    // Identity casts: the result is the source's bits.
    let (tops, _) = number_positions(func);
    for (b, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[b];
        for inst in &block.insts {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            // An integer operation or an address computation that reads
            // its last use of an operand may write its result into that
            // operand's slot: instruction selection reads every operand
            // before it stores the result (direct patterns compute in
            // %r11 and store last; the general ones load %rax/%rcx).
            if let Some(d) = inst.def {
                let reads: Vec<&Val> = match &inst.op {
                    Op::Bin {
                        ty: Ty::Int(1 | 8 | 16 | 32 | 64),
                        a,
                        b,
                        ..
                    } => vec![a, b],
                    Op::PtrOff { base, .. } => vec![base],
                    Op::PtrIndex { base, .. } => vec![base],
                    _ => Vec::new(),
                };
                for v in reads {
                    if let Val::Reg(v) = v {
                        if spilled[d.0 as usize] && spilled[v.0 as usize] && *v != d {
                            exclude.entry(key(d.0, v.0)).or_default().push(pos);
                        }
                    }
                }
            }
            if let (
                Op::Cast {
                    op,
                    from,
                    a: Val::Reg(v),
                    to,
                },
                Some(d),
            ) = (&inst.op, inst.def)
            {
                if is_identity_cast(op, from, to)
                    && spilled[d.0 as usize]
                    && spilled[v.0 as usize]
                    && *v != d
                {
                    exclude.entry(key(d.0, v.0)).or_default().push(pos);
                    pairs.push((d.0, v.0));
                }
            }
        }
    }
    // Union the pairs whose classes never hold two different values at
    // the same position.
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }
    for list in exclude.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    // For each class root: the live runs of its members, sorted by start.
    let mut occ: HashMap<u32, ClassRuns> = HashMap::new();
    for (x, y) in pairs {
        let rx = find(&mut parent, x);
        let ry = find(&mut parent, y);
        if rx == ry {
            continue;
        }
        occ.entry(rx)
            .or_insert_with(|| ClassRuns::new(rx, &live[rx as usize]));
        occ.entry(ry)
            .or_insert_with(|| ClassRuns::new(ry, &live[ry as usize]));
        let (small, big) = if occ[&rx].positions <= occ[&ry].positions {
            (rx, ry)
        } else {
            (ry, rx)
        };
        if occ[&big].clashes_with(&occ[&small], &exclude) {
            continue;
        }
        let s = occ.remove(&small).unwrap_or_default();
        occ.get_mut(&big).expect("class occupancy").absorb(s);
        parent[small as usize] = big;
    }
    let mut size: HashMap<u32, usize> = HashMap::new();
    for v in 0..n as u32 {
        if spilled[v as usize] {
            *size.entry(find(&mut parent, v)).or_default() += 1;
        }
    }
    for v in 0..n as u32 {
        if !spilled[v as usize] {
            continue;
        }
        let r = find(&mut parent, v);
        if size[&r] > 1 || a.direct_phi[v as usize] {
            a.slot_class[v as usize] = Some(r);
        }
    }
}

/// The runs in which the members of a slot class are live: `(first, last,
/// member)`, sorted by first position. Members of one class may overlap
/// only where an excluded position lets them.
#[derive(Default)]
struct ClassRuns {
    runs: Vec<(u32, u32, u32)>,
    /// `reach[i]` is the largest last position among `runs[..=i]`, to find
    /// the first run that can overlap a given position.
    reach: Vec<u32>,
    /// How many distinct positions the runs cover.
    positions: u64,
}

impl ClassRuns {
    fn new(member: u32, live: &PosSet) -> ClassRuns {
        let mut c = ClassRuns {
            runs: live
                .runs()
                .iter()
                .map(|&(lo, hi)| (lo, hi, member))
                .collect(),
            ..ClassRuns::default()
        };
        c.refresh();
        c
    }

    fn refresh(&mut self) {
        self.reach.clear();
        let mut top = 0;
        for &(_, hi, _) in &self.runs {
            top = top.max(hi);
            self.reach.push(top);
        }
        // Distinct positions: the union of runs sorted by start.
        let mut covered = 0u64;
        let mut next = 0u64;
        for &(lo, hi, _) in &self.runs {
            let (lo, hi) = (u64::from(lo), u64::from(hi));
            let from = lo.max(next);
            if hi + 1 > from {
                covered += hi + 1 - from;
            }
            next = next.max(hi + 1);
        }
        self.positions = covered;
    }

    fn absorb(&mut self, other: ClassRuns) {
        // Both sides are already sorted by start; merge them in linear
        // time instead of sorting the combined list after every join.
        // `share` already absorbs the smaller occupancy into the larger,
        // so a chain of joins is not quadratic in the sort. `refresh`
        // still walks the merged runs once to rebuild `reach` and the
        // coverage count, which is linear in the combined size.
        let mut merged = Vec::with_capacity(self.runs.len() + other.runs.len());
        let (left, right) = (&self.runs, &other.runs);
        let (mut i, mut j) = (0, 0);
        while i < left.len() && j < right.len() {
            if left[i] <= right[j] {
                merged.push(left[i]);
                i += 1;
            } else {
                merged.push(right[j]);
                j += 1;
            }
        }
        merged.extend_from_slice(&left[i..]);
        merged.extend_from_slice(&right[j..]);
        self.runs = merged;
        self.refresh();
    }

    /// Whether some member of `self` and some member of `other` are live
    /// at the same position that the pair does not exclude.
    fn clashes_with(&self, other: &ClassRuns, exclude: &FastMap<(u32, u32), Vec<u32>>) -> bool {
        for &(lo, hi, u) in &other.runs {
            let mut j = self.reach.partition_point(|&r| r < lo);
            while let Some(&(blo, bhi, w)) = self.runs.get(j) {
                if blo > hi {
                    break;
                }
                j += 1;
                let first = lo.max(blo);
                let last = hi.min(bhi);
                if first > last {
                    continue;
                }
                let key = if u < w { (u, w) } else { (w, u) };
                let skipped = exclude.get(&key).map_or(0, |list| {
                    list.partition_point(|&p| p <= last) - list.partition_point(|&p| p < first)
                });
                if (last - first) as usize + 1 > skipped {
                    return true;
                }
            }
        }
        false
    }
}
