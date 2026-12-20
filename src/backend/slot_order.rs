//! Frame layout by access weight for milestone M26 (`-O1` only).
//!
//! [`super::frame::plan`] first lays the frame out in a fixed order (the
//! callee-saved saves at the top, then the call-save slots, the values,
//! the `alloca`s and the block-local region at the bottom). `-O0` keeps
//! that layout. At `-O1` every area the plan took (an *object*: one
//! slot, one `alloca`, the block-local region as a whole) also carries an
//! estimate of how often it is accessed, and [`place`] lays the objects
//! out again so that the most accessed bytes are nearest the register
//! that addresses the frame: `%rsp` (the bottom of the frame) in a
//! function without a frame pointer ([`super::fpo`]), `%rbp` (its top)
//! otherwise. A memory operand whose displacement is in -128..=127 takes
//! one displacement byte instead of four (Intel SDM vol. 2A, 2.1.5,
//! "Addressing-Mode Encoding of ModR/M and SIB Bytes"), so placing hot
//! objects first shortens the code where it runs most and, for small
//! objects, wherever they are used.
//!
//! The order is by *density*, weight per byte, the greedy rule for the
//! fractional knapsack problem (the first 128 bytes being the knapsack).
//! Ties keep the order of the fixed layout. Each object keeps its size
//! and alignment, and every offset inside it moves by the same amount, so
//! the code generated against the new offsets is the same code with
//! other displacements.

use std::collections::HashMap;

use super::bir::*;
use super::isel::{Reg, Xmm};
use super::layout::align_up;
use super::regalloc::cost::{block_freqs, loop_depths, ENTRY_FREQ};
use super::regalloc::liveness::is_abi_call;
use super::regalloc::Alloc;
use super::verify::{for_each_op_use, term_uses};

/// One area of the frame in the fixed layout: it occupies the bytes
/// `[-end, -end + size)` below `%rbp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Obj {
    pub end: u64,
    pub size: u64,
    pub align: u64,
    pub weight: u64,
}

/// Estimated accesses of the frame objects of one function.
pub struct Weights {
    /// Each virtual register's definition and uses, each counted at the
    /// estimated frequency of its block.
    pub value: Vec<u64>,
    /// Save and restore of each caller-saved home around the calls it
    /// crosses.
    pub leaf: Vec<(Reg, u64)>,
    /// Save and restores of each callee-saved register: once where it is
    /// saved, once at each return that restores it.
    pub saved: Vec<(Reg, u64)>,
    pub xmm: Vec<(Xmm, u64)>,
    /// Uses of each thread-local symbol.
    pub tls: HashMap<String, u64>,
    /// Floating-point conversions, which may go through the scratch area.
    pub float: u64,
    /// The weight of something done once per call of the function.
    pub once: u64,
}

impl Weights {
    pub fn new(func: &Function, a: &Alloc) -> Weights {
        let nb = func.blocks.len();
        let freq = if nb == 0 {
            Vec::new()
        } else {
            block_freqs(func, &loop_depths(func))
        };
        // Each access counts at its block's frequency plus that of the
        // entry block: hot accesses come first, and an access in cold
        // code still counts at least as one execution per call, so that
        // code that runs rarely (where the estimate divides the entry's
        // frequency among many branches) is not laid out as if it never
        // ran; it is where most of the code size is.
        let f = |x: u64| x.saturating_add(ENTRY_FREQ);
        let w = |b: usize| f(freq.get(b).copied().unwrap_or(1));
        let n = func.vreg_types.len();
        let mut value = vec![0u64; n];
        let add = |value: &mut Vec<u64>, v: &Val, x: u64| {
            if let Val::Reg(r) = v {
                if let Some(c) = value.get_mut(r.0 as usize) {
                    *c = c.saturating_add(x);
                }
            }
        };
        for p in &func.params {
            add(&mut value, &Val::Reg(p.reg), f(ENTRY_FREQ));
        }
        let mut leaf: Vec<(Reg, u64)> = Vec::new();
        let mut xmm: Vec<(Xmm, u64)> = Vec::new();
        let mut tls: HashMap<String, u64> = HashMap::new();
        let mut float = 0u64;
        let mut call = 0usize;
        for (b, block) in func.blocks.iter().enumerate() {
            let x = w(b);
            for inst in &block.insts {
                if let Some(d) = inst.def {
                    add(&mut value, &Val::Reg(d), x);
                }
                match &inst.op {
                    Op::Phi { incoming, .. } => {
                        for (v, from) in incoming {
                            add(&mut value, v, w(from.0 as usize));
                        }
                    }
                    op => for_each_op_use(op, &mut |v| {
                        add(&mut value, v, x);
                        if let Val::Sym(name, _) = v {
                            let t = tls.entry(name.clone()).or_default();
                            *t = t.saturating_add(x);
                        }
                    }),
                }
                if let Op::Cast { from, to, .. } = &inst.op {
                    if from.is_float() || to.is_float() {
                        float = float.saturating_add(x);
                    }
                }
                if is_abi_call(&inst.op) {
                    let stored = a.call_stored.get(call);
                    for r in a.call_saves.get(call).into_iter().flatten() {
                        let once = stored.is_some_and(|s| s.contains(r));
                        bump(&mut leaf, *r, if once { x } else { 2 * x });
                    }
                    for r in a.xmm_call_saves.get(call).into_iter().flatten() {
                        bump(&mut xmm, *r, 2 * x);
                    }
                    call += 1;
                }
            }
            for v in term_uses(&block.term) {
                add(&mut value, v, x);
            }
        }
        let returns: Vec<usize> = (0..nb)
            .filter(|&b| matches!(func.blocks[b].term, Term::Ret(_)))
            .collect();
        let saved = a
            .used
            .iter()
            .map(|&r| {
                let x = match a.wrap.iter().find(|wr| wr.reg == r) {
                    Some(wr) => (0..nb)
                        .filter(|&b| wr.restore.get(b).copied().unwrap_or(false))
                        .fold(w(wr.save), |acc, b| acc.saturating_add(w(b))),
                    None => returns
                        .iter()
                        .fold(f(ENTRY_FREQ), |acc, &b| acc.saturating_add(w(b))),
                };
                (r, x)
            })
            .collect();
        Weights {
            value,
            leaf,
            saved,
            xmm,
            tls,
            float,
            once: f(ENTRY_FREQ),
        }
    }

    pub fn saved_of(&self, reg: Reg) -> u64 {
        self.saved.iter().find(|e| e.0 == reg).map_or(0, |e| e.1)
    }

    pub fn leaf_of(&self, reg: Reg) -> u64 {
        self.leaf.iter().find(|e| e.0 == reg).map_or(0, |e| e.1)
    }

    pub fn xmm_of(&self, reg: Xmm) -> u64 {
        self.xmm.iter().find(|e| e.0 == reg).map_or(0, |e| e.1)
    }

    pub fn of(&self, reg: VReg) -> u64 {
        self.value.get(reg.0 as usize).copied().unwrap_or(0)
    }
}

/// Colour the frame slots of spilled values (M26): values whose live
/// intervals are disjoint can share one 8-byte slot, so the frame gets
/// smaller and more of it is near the addressing register. This is the
/// interval-graph colouring of linear scan (Poletto and Sarkar, "Linear
/// Scan Register Allocation", TOPLAS 21(5), 1999) applied to memory:
/// visiting the values by the start of their intervals, each takes a slot
/// whose last value ended at least two positions earlier (so that no
/// instruction, nor a pair emitted together, reads the old value and
/// writes the new one), or a new slot.
///
/// Only plain 8-byte values with a linear-scan interval, no home, no
/// hole, not a `phi`, not in an M16 slot-sharing class and not
/// block-local take part; every other value keeps its own slot.
pub fn colour(func: &Function, a: &Alloc, eligible: impl Fn(VReg) -> bool) -> Vec<Option<u32>> {
    let n = func.vreg_types.len();
    let mut colour = vec![None; n];
    let mut phi = vec![false; n];
    for block in &func.blocks {
        for inst in &block.insts {
            if let (Op::Phi { .. }, Some(d)) = (&inst.op, inst.def) {
                phi[d.0 as usize] = true;
            }
        }
    }
    let holed: std::collections::HashSet<VReg> = a.holes.iter().map(|h| h.reg).collect();
    let mut ivs: Vec<(u32, u32, VReg)> = a
        .intervals
        .iter()
        .filter(|iv| {
            let r = iv.reg;
            (r.0 as usize) < n
                && !phi[r.0 as usize]
                && a.home(r).is_none()
                && a.xmm_home(r).is_none()
                && !a.o2_has_segments(r)
                && a.o2_remat(r).is_none()
                && !holed.contains(&r)
                && a.slot_class(r).is_none()
                && !a.is_direct_phi(r)
                && eligible(r)
        })
        .map(|iv| (iv.start, iv.end, iv.reg))
        .collect();
    ivs.sort();
    // (end of the last value, colour), the slots in use.
    let mut free: std::collections::BinaryHeap<std::cmp::Reverse<(u32, u32)>> =
        std::collections::BinaryHeap::new();
    let mut next = 0u32;
    for (start, end, r) in ivs {
        let c = match free.peek() {
            Some(std::cmp::Reverse((e, c))) if e.saturating_add(2) <= start => {
                let c = *c;
                free.pop();
                c
            }
            _ => {
                next += 1;
                next - 1
            }
        };
        colour[r.0 as usize] = Some(c);
        free.push(std::cmp::Reverse((end, c)));
    }
    colour
}

fn bump<R: PartialEq>(list: &mut Vec<(R, u64)>, r: R, x: u64) {
    match list.iter_mut().find(|e| e.0 == r) {
        Some(e) => e.1 = e.1.saturating_add(x),
        None => list.push((r, x)),
    }
}

/// The new `end` of each object, and the frame size, a multiple of 16.
/// With `from_sp` the objects are placed upwards from the bottom of the
/// frame (the body's `%rsp`), otherwise downwards from its top.
pub fn place(objs: &[Obj], from_sp: bool) -> (Vec<u64>, u64) {
    let mut order: Vec<usize> = (0..objs.len()).collect();
    // Weight per byte, highest first (compared without division).
    order.sort_by(|&i, &j| {
        let (a, b) = (&objs[i], &objs[j]);
        let l = a.weight as u128 * b.size.max(1) as u128;
        let r = b.weight as u128 * a.size.max(1) as u128;
        r.cmp(&l).then(i.cmp(&j))
    });
    // Each object takes the bytes [lo, hi) counted from the addressing
    // register (upwards from `%rsp`, downwards from `%rbp`). The aligned
    // end is `lo` from `%rsp` (the address is `%rsp + lo`) and `hi` from
    // `%rbp` (the address is `%rbp - hi`). An alignment gap stays free
    // for a later, smaller object (first fit).
    let place_in = |lo: u64, size: u64, align: u64| -> (u64, u64) {
        let align = align.max(1);
        if from_sp {
            let at = align_up(lo, align);
            (at, at + size)
        } else {
            let hi = align_up(lo + size, align);
            (hi - size, hi)
        }
    };
    let mut span = vec![(0u64, 0u64); objs.len()];
    // Gaps left by alignment, (lo, hi) counted from the addressing
    // register, ordered by position. To keep the work bounded in a
    // function with many objects, only the first [`HOLE_BUDGET`] gaps are
    // kept there: an object looks at those only and otherwise goes at the
    // end, and no new gap is recorded once that many are kept, so that
    // removing or splitting a used gap moves at most that many.
    let mut holes: Vec<(u64, u64)> = Vec::new();
    let bounded = objs.len() > 4096;
    let mut used = 0u64;
    for &i in &order {
        let (size, align) = (objs[i].size, objs[i].align);
        let fit = holes
            .iter()
            .take(if bounded { HOLE_BUDGET } else { usize::MAX })
            .enumerate()
            .filter(|&(_, &(hlo, hhi))| hhi - hlo >= size)
            .find_map(|(k, &(hlo, hhi))| {
                let (lo, hi) = place_in(hlo, size, align);
                (hi <= hhi).then_some((k, lo, hi))
            });
        if let Some((k, lo, hi)) = fit {
            let (hlo, hhi) = holes.remove(k);
            if hi < hhi {
                holes.insert(k, (hi, hhi));
            }
            if hlo < lo {
                holes.insert(k, (hlo, lo));
            }
            if bounded {
                holes.truncate(HOLE_BUDGET);
            }
            span[i] = (lo, hi);
            continue;
        }
        let (lo, hi) = place_in(used, size, align);
        if used < lo && !(bounded && holes.len() >= HOLE_BUDGET) {
            holes.push((used, lo));
        }
        span[i] = (lo, hi);
        used = hi;
    }
    let size = align_up(used, 16);
    let end = span
        .iter()
        .map(|&(lo, hi)| if from_sp { size - lo } else { hi })
        .collect();
    (end, size)
}

/// Gaps kept and looked at in a function with more than 4,096 objects.
pub const HOLE_BUDGET: usize = 64;

/// Maps offsets of the fixed layout to the new layout.
pub struct Remap {
    /// (first byte, one past the last byte, how far it moves), sorted.
    ranges: Vec<(i64, i64, i64)>,
}

impl Remap {
    pub fn new(objs: &[Obj], new_end: &[u64]) -> Remap {
        let mut ranges: Vec<(i64, i64, i64)> = objs
            .iter()
            .zip(new_end)
            .map(|(o, &e)| {
                let lo = -(o.end as i64);
                (lo, lo + o.size as i64, o.end as i64 - e as i64)
            })
            .collect();
        ranges.sort();
        Remap { ranges }
    }

    /// The new offset of `at`, which must lie in an object.
    pub fn at(&self, at: i64) -> Result<i64, String> {
        let i = self.ranges.partition_point(|r| r.0 <= at);
        match i.checked_sub(1).map(|i| self.ranges[i]) {
            Some((lo, hi, d)) if at >= lo && at < hi => Ok(at + d),
            _ => Err(format!(
                "internal error: frame offset {at} is in no frame object"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(end: u64, size: u64, align: u64, weight: u64) -> Obj {
        Obj {
            end,
            size,
            align,
            weight,
        }
    }

    #[test]
    fn the_densest_objects_go_next_to_the_stack_pointer() {
        // Fixed layout: a cold save at -8, a 4 KiB array at -4104, a hot
        // spill slot at -4112.
        let objs = [
            obj(8, 8, 8, 2),
            obj(4104, 4096, 8, 50),
            obj(4112, 8, 8, 1000),
        ];
        let (end, size) = place(&objs, true);
        assert_eq!(size, 4112);
        // The hot slot is at the bottom (0(%rsp)), then the cold save,
        // then the array (lower density than the save).
        assert_eq!(end, vec![4104, 4096, 4112]);
        let (end, size) = place(&objs, false);
        assert_eq!(size, 4112);
        assert_eq!(end, vec![16, 4112, 8]);
    }

    #[test]
    fn alignment_is_kept() {
        let objs = [obj(8, 8, 8, 1), obj(32, 16, 16, 100), obj(40, 8, 8, 1000)];
        let (end, size) = place(&objs, true);
        // 8-byte hot slot at 0, the 16-byte one at 16 (aligned), the
        // cold one in the gap at 8; the frame is 32 bytes.
        assert_eq!(size, 32);
        assert_eq!(end, vec![32 - 8, 32 - 16, 32]);
        for (o, e) in objs.iter().zip(&end) {
            assert_eq!((size - e) % o.align, 0);
        }
        let (end, _) = place(&objs, false);
        for (o, e) in objs.iter().zip(&end) {
            assert_eq!(e % o.align, 0);
        }
    }

    #[test]
    fn alignment_gaps_are_filled() {
        // Hot 8-byte slot, then a 16-byte one (a gap of 8 after the
        // first), then a cold 8-byte slot, which takes the gap.
        let objs = [obj(8, 8, 8, 1000), obj(32, 16, 16, 1000), obj(40, 8, 8, 1)];
        let (end, size) = place(&objs, true);
        assert_eq!(size, 32);
        assert_eq!(end, vec![32, 16, 24]);
        let (end, size) = place(&objs, false);
        assert_eq!(size, 32);
        assert_eq!(end, vec![8, 32, 16]);
    }

    #[test]
    fn spilled_values_with_disjoint_intervals_share_a_slot() {
        use super::super::reader::read_module;
        use super::super::regalloc::liveness::Interval;
        let text = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\n\
                    target triple = \"x86_64-pc-linux-gnu\"\n\
                    define i64 @f(i64 %a) {\nentry:\n  %b = add i64 %a, 1\n  %c = add i64 %b, 2\n  \
                    %d = add i64 %c, 3\n  ret i64 %d\n}\n";
        let m = read_module(text).unwrap();
        let func = m.funcs.into_iter().find(|f| !f.is_declaration()).unwrap();
        let n = func.vreg_types.len();
        let iv = |r: u32, start: u32, end: u32| Interval {
            reg: VReg(r),
            start,
            end,
        };
        let mut a = Alloc {
            home: vec![None; n],
            xmm_home: vec![None; n],
            intervals: vec![iv(0, 0, 3), iv(1, 5, 9), iv(2, 2, 6), iv(3, 4, 4)],
            ..Alloc::default()
        };
        let c = colour(&func, &a, |_| true);
        // [0,3] and [5,9] share (two positions apart); [2,6] and [4,4]
        // overlap one of them or follow too closely.
        assert_eq!(c[0], c[1]);
        assert!(c[0].is_some());
        assert_ne!(c[2], c[0]);
        assert_ne!(c[3], c[0]);
        assert_ne!(c[2], c[3]);
        // A value with a home, or not eligible, keeps a slot of its own.
        a.home[1] = Some(Reg::Bx);
        let c = colour(&func, &a, |r| r != VReg(3));
        assert_eq!(c[1], None);
        assert_eq!(c[3], None);
    }

    #[test]
    fn a_region_with_its_padding_keeps_its_top_aligned() {
        // The block-local region: 24 bytes of slots from its top, placed
        // from `%rsp` after an 8-byte slot. With the frame's padding
        // below it (8 bytes) the object is 32 bytes, so its top, from
        // which the slots are measured, stays 16-byte aligned.
        let hot = obj(8, 8, 8, 1000);
        let region = obj(32, 32, 16, 1);
        let (end, size) = place(&[hot, region], true);
        assert_eq!(size, 48);
        // The region starts at 16 from `%rsp`; its top is 48 from it.
        assert_eq!(size - end[1] + region.size, 48);
        // Without the padding (24 bytes) the region still starts at 16
        // (aligned), and its top is 40 from `%rsp`: 8 mod 16.
        let (end, size) = place(&[hot, obj(32, 24, 16, 1)], true);
        assert_eq!((size - end[1] + 24) % 16, 8);
    }

    #[test]
    fn offsets_inside_an_object_move_with_it() {
        let objs = [obj(8, 8, 8, 1), obj(24, 16, 8, 100)];
        let (end, _) = place(&objs, false);
        let m = Remap::new(&objs, &end);
        assert_eq!(m.at(-24).unwrap(), -16);
        assert_eq!(m.at(-16).unwrap(), -8);
        assert_eq!(m.at(-8).unwrap(), -24);
        assert!(m.at(-32).is_err());
        assert!(m.at(0).is_err());
    }
}
