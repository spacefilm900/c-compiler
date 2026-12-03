//! Linear scan register allocation (Poletto and Sarkar, "Linear Scan
//! Register Allocation", ACM TOPLAS 21(5), 1999, figure 1).
//!
//! The intervals are visited in order of increasing start. Intervals that
//! ended before the current one starts are expired, giving their register
//! back. If a register is free, the current interval takes it; otherwise
//! the interval among the active ones and the current one that ends last
//! is spilled (keeps its stack slot), and if that is an active one, the
//! current interval takes its register. Intervals are closed: one that
//! ends at the position where another starts still holds its register
//! there, since an instruction may write its result before it has read
//! every operand.

use super::super::isel::Reg;
use super::liveness::Interval;
use super::Alloc;

/// Allocate `intervals` (sorted by start) for a function with `n` virtual
/// registers, using the registers of `pool`.
pub fn scan(n: usize, intervals: Vec<Interval>, pool: &[Reg]) -> Alloc {
    let mut home: Vec<Option<Reg>> = vec![None; n];
    let mut free: Vec<Reg> = pool.iter().rev().copied().collect();
    // Active intervals with their registers, sorted by increasing end.
    let mut active: Vec<(Interval, Reg)> = Vec::new();
    let mut used = vec![false; pool.len()];
    for current in intervals {
        // Expire old intervals.
        while let Some((first, reg)) = active.first().copied() {
            if first.end >= current.start {
                break;
            }
            active.remove(0);
            free.push(reg);
        }
        let reg = if let Some(reg) = free.pop() {
            reg
        } else {
            // Spill the interval that ends last.
            let (last, reg) = *active.last().expect("a full pool has active intervals");
            if last.end <= current.end {
                continue;
            }
            home[last.reg.0 as usize] = None;
            active.pop();
            reg
        };
        home[current.reg.0 as usize] = Some(reg);
        if let Some(i) = pool.iter().position(|r| *r == reg) {
            used[i] = true;
        }
        let at = active.partition_point(|(a, _)| a.end <= current.end);
        active.insert(at, (current, reg));
    }
    // A spilled interval's register may have been marked used; the
    // prologue saves only what some value still lives in.
    let live: Vec<Reg> = home.iter().flatten().copied().collect();
    let used = pool
        .iter()
        .zip(used)
        .filter(|(r, u)| *u && live.contains(r))
        .map(|(r, _)| *r)
        .collect();
    Alloc { home, used }
}
