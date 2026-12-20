//! Which live intervals contain a position, found without a scan of all
//! of them (M18).
//!
//! Instruction selection asks, at nearly every instruction, which values
//! live in a particular register at that position (to evict the standing
//! scratches `%rax`, `%rcx` and `%rdx`, to restore them, to check that
//! `%rcx` is free for a shift count, to save argument registers before a
//! call). Scanning every interval for each question made the pass
//! quadratic in the size of the function.
//!
//! Each register gets the intervals homed in it, sorted by start, with a
//! segment tree of the largest end below each node. A query walks down
//! only the subtrees that can hold an interval that ends at or after the
//! position, so it costs a logarithm plus the number of answers (a few:
//! a register holds one live value at a time, give or take the
//! conservative ends of intervals).

use super::super::bir::VReg;
use super::super::isel::Reg;
use super::liveness::Interval;
use super::Alloc;

/// An interval's start, end and index into [`Alloc::intervals`].
type Leaf = (u32, u32, u32);

/// The intervals homed in one register.
struct Tree {
    /// Start, end and index into [`Alloc::intervals`], sorted by start.
    leaves: Vec<Leaf>,
    /// A segment tree of the largest end: node `i` has children `2i` and
    /// `2i + 1`; leaf `j` is node `size + j`.
    max_end: Vec<u32>,
    size: usize,
}

impl Tree {
    fn new(mut leaves: Vec<Leaf>) -> Tree {
        leaves.sort_unstable();
        let size = leaves.len().next_power_of_two().max(1);
        let mut max_end = vec![0u32; 2 * size];
        for (j, &(_, end, _)) in leaves.iter().enumerate() {
            max_end[size + j] = end + 1; // 0 means "no leaf"
        }
        for i in (1..size).rev() {
            max_end[i] = max_end[2 * i].max(max_end[2 * i + 1]);
        }
        Tree {
            leaves,
            max_end,
            size,
        }
    }

    /// Push the index of each interval with `start <= last_start` and
    /// `end >= first_end`.
    fn query(&self, last_start: u32, first_end: u32, out: &mut Vec<usize>) {
        let count = self.leaves.partition_point(|l| l.0 <= last_start);
        if count == 0 {
            return;
        }
        // Depth-first over the nodes that cover leaves `0..count`.
        let mut stack = vec![1usize];
        // The leaf range a node covers.
        let span = |node: usize| {
            let level = usize::BITS - 1 - node.leading_zeros();
            let width = self.size >> level;
            let lo = (node - (1 << level)) * width;
            (lo, lo + width)
        };
        while let Some(node) = stack.pop() {
            let (lo, hi) = span(node);
            if lo >= count || self.max_end[node] <= first_end {
                // `max_end` is end + 1, so `<= first_end` means no end
                // reaches `first_end`.
                continue;
            }
            if node >= self.size {
                let l = self.leaves[node - self.size];
                out.push(l.2 as usize);
                continue;
            }
            let _ = hi;
            stack.push(2 * node + 1);
            stack.push(2 * node);
        }
    }
}

/// The intervals of an allocation indexed by the register each value is
/// homed in, and by value.
#[derive(Default)]
pub struct HomeIndex {
    by_reg: Vec<(Reg, Tree)>,
    /// `of_value[v]` indexes [`Alloc::intervals`] for the intervals of
    /// value `v`, in `value_start[v]..value_start[v + 1]` of `value_ivs`.
    value_start: Vec<u32>,
    value_ivs: Vec<u32>,
}

impl Default for Tree {
    fn default() -> Tree {
        Tree::new(Vec::new())
    }
}

impl HomeIndex {
    pub fn new(a: &Alloc) -> HomeIndex {
        let mut lists: Vec<(Reg, Vec<Leaf>)> = Vec::new();
        for (i, iv) in a.intervals.iter().enumerate() {
            if let Some(r) = a.home(iv.reg) {
                let leaf = (iv.start, iv.end, i as u32);
                match lists.iter_mut().find(|(x, _)| *x == r) {
                    Some((_, v)) => v.push(leaf),
                    None => lists.push((r, vec![leaf])),
                }
            } else if let Some(o2) = a.o2.as_deref() {
                if let Some(segs) = o2.segments.get(iv.reg.0 as usize) {
                    for &(s, e, r) in segs {
                        let leaf = (s, e, i as u32);
                        match lists.iter_mut().find(|(x, _)| *x == r) {
                            Some((_, v)) => v.push(leaf),
                            None => lists.push((r, vec![leaf])),
                        }
                    }
                }
            }
        }
        let n = a.home.len().max(
            a.intervals
                .iter()
                .map(|iv| iv.reg.0 as usize + 1)
                .max()
                .unwrap_or(0),
        );
        let mut value_start = vec![0u32; n + 1];
        for iv in &a.intervals {
            value_start[iv.reg.0 as usize + 1] += 1;
        }
        for i in 0..n {
            value_start[i + 1] += value_start[i];
        }
        let mut next = value_start.clone();
        let mut value_ivs = vec![0u32; a.intervals.len()];
        for (i, iv) in a.intervals.iter().enumerate() {
            let slot = &mut next[iv.reg.0 as usize];
            value_ivs[*slot as usize] = i as u32;
            *slot += 1;
        }
        HomeIndex {
            by_reg: lists.into_iter().map(|(r, v)| (r, Tree::new(v))).collect(),
            value_start,
            value_ivs,
        }
    }

    /// Indices into [`Alloc::intervals`], in increasing order, of the
    /// intervals homed in one of `regs` that have `start < pos <= end`.
    pub fn live_across(&self, regs: &[Reg], pos: u32, out: &mut Vec<usize>) {
        out.clear();
        let Some(last_start) = pos.checked_sub(1) else {
            return;
        };
        for (r, tree) in &self.by_reg {
            if regs.contains(r) {
                tree.query(last_start, pos, out);
            }
        }
        out.sort_unstable();
    }

    /// The indices into [`Alloc::intervals`] of value `v`'s intervals.
    pub fn of_value(&self, v: VReg) -> impl Iterator<Item = usize> + '_ {
        let i = v.0 as usize;
        let (lo, hi) = match (self.value_start.get(i), self.value_start.get(i + 1)) {
            (Some(&lo), Some(&hi)) => (lo as usize, hi as usize),
            _ => (0, 0),
        };
        self.value_ivs[lo..hi].iter().map(|&i| i as usize)
    }

    /// Whether some interval of `v` has `start <= pos <= end`.
    pub fn covers(&self, intervals: &[Interval], v: VReg, pos: u32) -> bool {
        self.of_value(v)
            .any(|i| intervals[i].start <= pos && pos <= intervals[i].end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(leaves: &[Leaf], last_start: u32, first_end: u32) -> Vec<usize> {
        let mut v: Vec<usize> = leaves
            .iter()
            .filter(|l| l.0 <= last_start && l.1 >= first_end)
            .map(|l| l.2 as usize)
            .collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn tree_matches_a_scan() {
        // A deterministic pseudo-random set of intervals.
        let mut x = 12345u32;
        let mut next = move || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            x >> 8
        };
        for n in [0usize, 1, 2, 3, 7, 8, 9, 100, 257] {
            let leaves: Vec<Leaf> = (0..n)
                .map(|i| {
                    let s = next() % 500;
                    (s, s + next() % 60, i as u32)
                })
                .collect();
            let tree = Tree::new(leaves.clone());
            for pos in 0..600u32 {
                let mut got = Vec::new();
                tree.query(pos.saturating_sub(1), pos, &mut got);
                got.sort_unstable();
                assert_eq!(
                    got,
                    brute(&leaves, pos.saturating_sub(1), pos),
                    "n={n} pos={pos}"
                );
            }
        }
    }
}
