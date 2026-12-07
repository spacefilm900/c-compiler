//! Linear scan register allocation (Poletto and Sarkar, "Linear Scan
//! Register Allocation", ACM TOPLAS 21(5), 1999, figure 1).
//!
//! The intervals are visited in order of increasing start. Intervals that
//! ended before the current one starts are expired, giving their register
//! back. If a register the interval may use is free, the current interval
//! takes it; otherwise one interval among the active ones that hold an
//! allowed register, and the current one, is spilled (keeps its stack
//! slot). Poletto and Sarkar spill the one that ends last. Since M21 the
//! one with the lowest estimated spill cost ([`super::cost`]: uses and
//! definitions weighted by static block frequency) is spilled, and the
//! one that ends last only breaks ties, so a value used in a hot loop is
//! not evicted for one that is merely long. Intervals are closed: one that ends at the
//! position where another starts still holds its register there, since an
//! instruction may write its result before it has read every operand.
//!
//! Each interval has its own allowed set (milestone M10). Values live
//! across a call prefer callee-saved registers; they may still use a
//! caller-saved home, and the caller then saves and restores that
//! register around each ABI call the interval crosses. Values that do
//! not cross a call may also use the caller-saved homes that
//! instruction selection does not treat as standing scratches.

use super::super::isel::{Reg, Xmm};
use super::liveness::Interval;
use super::Alloc;

/// Allocate `intervals` (sorted by start) for a function with `n` virtual
/// registers, using the registers of `pool`. Every interval may use any
/// register in `pool`.
pub fn scan(n: usize, intervals: Vec<Interval>, pool: &[Reg]) -> Alloc {
    let work = intervals.into_iter().map(|i| (i, pool.to_vec())).collect();
    scan_in(n, work, pool, &[])
}

/// The spill cost [`victim`] compares: the value's cost from
/// [`super::cost::spill_costs`] (zero when none is given, which leaves
/// Poletto and Sarkar's rule).
fn cost_of(cost: &[u64], iv: &Interval) -> u64 {
    cost.get(iv.reg.0 as usize).copied().unwrap_or(0)
}

/// Which interval to spill when `current` finds no free register: the
/// index in `active` of the allowed active interval to evict, or `None`
/// to spill `current` itself. The cheapest of the allowed active
/// intervals and `current` is spilled; among equally cheap ones, the one
/// that ends last (Poletto and Sarkar's rule, which is all that is left
/// when every cost is equal).
fn victim<R: Copy + PartialEq>(
    active: &[(Interval, R)],
    current: &Interval,
    allow: &[R],
    cost: &[u64],
) -> Option<usize> {
    let mut best: Option<(usize, u64, u32)> = None;
    for (i, (iv, r)) in active.iter().enumerate() {
        if !allow.contains(r) {
            continue;
        }
        let c = cost_of(cost, iv);
        // `active` is sorted by end, so a later equal-cost entry ends no
        // earlier: `<=` keeps the one that ends last.
        if best.is_none_or(|(_, bc, _)| c <= bc) {
            best = Some((i, c, iv.end));
        }
    }
    let (i, c, end) = best?;
    let cc = cost_of(cost, current);
    if c < cc || (c == cc && end > current.end) {
        Some(i)
    } else {
        None
    }
}

/// Like [`scan`], but each interval has its own allowed registers. `used_order`
/// is the order in which callee-saved registers that still have a home
/// appear in [`Alloc::used`] (the prologue save list).
pub fn scan_in(
    n: usize,
    work: Vec<(Interval, Vec<Reg>)>,
    used_order: &[Reg],
    cost: &[u64],
) -> Alloc {
    let mut home: Vec<Option<Reg>> = vec![None; n];
    // Every register that any interval may use starts free.
    let mut free: Vec<Reg> = Vec::new();
    for (_, allow) in &work {
        for &r in allow {
            if !free.contains(&r) {
                free.push(r);
            }
        }
    }
    // Active intervals with their registers, sorted by increasing end.
    let mut active: Vec<(Interval, Reg)> = Vec::new();
    for (current, allow) in work {
        // Expire old intervals.
        while let Some((first, reg)) = active.first().copied() {
            if first.end >= current.start {
                break;
            }
            active.remove(0);
            free.push(reg);
        }
        let reg = if let Some(reg) = take_free(&mut free, &allow) {
            reg
        } else {
            // Spill the cheapest allowed active interval, or this one.
            match victim(&active, &current, &allow, cost) {
                Some(i) => {
                    let (last, reg) = active.remove(i);
                    home[last.reg.0 as usize] = None;
                    reg
                }
                None => continue,
            }
        };
        home[current.reg.0 as usize] = Some(reg);
        let at = active.partition_point(|(a, _)| a.end <= current.end);
        active.insert(at, (current, reg));
    }
    let live: Vec<Reg> = home.iter().flatten().copied().collect();
    let used = used_order
        .iter()
        .copied()
        .filter(|r| live.contains(r))
        .collect();
    Alloc {
        home,
        used,
        leaf_saved: Vec::new(),
        call_saves: Vec::new(),
        intervals: Vec::new(),
        holes: Vec::new(),
        xmm_home: vec![None; n],
        xmm_saved: Vec::new(),
        xmm_call_saves: Vec::new(),
        ..Alloc::default()
    }
}

/// Linear scan over SSE homes. Same algorithm as [`scan_in`], with a
/// separate colour set so a float never takes a general-purpose register.
pub fn scan_xmm(n: usize, work: Vec<(Interval, Vec<Xmm>)>, cost: &[u64]) -> Vec<Option<Xmm>> {
    let mut home: Vec<Option<Xmm>> = vec![None; n];
    let mut free: Vec<Xmm> = Vec::new();
    for (_, allow) in &work {
        for &r in allow {
            if !free.contains(&r) {
                free.push(r);
            }
        }
    }
    let mut active: Vec<(Interval, Xmm)> = Vec::new();
    for (current, allow) in work {
        while let Some((first, reg)) = active.first().copied() {
            if first.end >= current.start {
                break;
            }
            active.remove(0);
            free.push(reg);
        }
        let reg = if let Some(reg) = take_free_xmm(&mut free, &allow) {
            reg
        } else {
            // Spill the cheapest allowed active interval, or this one.
            match victim(&active, &current, &allow, cost) {
                Some(i) => {
                    let (last, reg) = active.remove(i);
                    home[last.reg.0 as usize] = None;
                    reg
                }
                None => continue,
            }
        };
        home[current.reg.0 as usize] = Some(reg);
        let at = active.partition_point(|(a, _)| a.end <= current.end);
        active.insert(at, (current, reg));
    }
    home
}

fn take_free(free: &mut Vec<Reg>, allow: &[Reg]) -> Option<Reg> {
    for &r in allow {
        if let Some(i) = free.iter().position(|&x| x == r) {
            free.remove(i);
            return Some(r);
        }
    }
    None
}

fn take_free_xmm(free: &mut Vec<Xmm>, allow: &[Xmm]) -> Option<Xmm> {
    for &r in allow {
        if let Some(i) = free.iter().position(|&x| x == r) {
            free.remove(i);
            return Some(r);
        }
    }
    None
}
