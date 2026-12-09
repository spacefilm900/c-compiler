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
        let w = |b: usize| freq.get(b).copied().unwrap_or(1);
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
            add(&mut value, &Val::Reg(p.reg), ENTRY_FREQ);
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
        Weights {
            value,
            leaf,
            xmm,
            tls,
            float,
            once: ENTRY_FREQ,
        }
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
    let mut end = vec![0u64; objs.len()];
    let mut used = 0u64;
    if from_sp {
        let mut start = vec![0u64; objs.len()];
        for &i in &order {
            let at = align_up(used, objs[i].align.max(1));
            start[i] = at;
            used = at + objs[i].size;
        }
        let size = align_up(used, 16);
        for i in 0..objs.len() {
            end[i] = size - start[i];
        }
        (end, size)
    } else {
        for &i in &order {
            used = align_up(used + objs[i].size, objs[i].align.max(1));
            end[i] = used;
        }
        (end, align_up(used, 16))
    }
}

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
            _ => Err(format!("internal error: frame offset {at} is in no frame object")),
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
        let objs = [obj(8, 8, 8, 2), obj(4104, 4096, 8, 50), obj(4112, 8, 8, 1000)];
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
        // last at 32; the frame is 48 bytes.
        assert_eq!(size, 48);
        assert_eq!(end, vec![48 - 32, 48 - 16, 48]);
        for (o, e) in objs.iter().zip(&end) {
            assert_eq!((size - e) % o.align, 0);
        }
        let (end, _) = place(&objs, false);
        for (o, e) in objs.iter().zip(&end) {
            assert_eq!(e % o.align, 0);
        }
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
