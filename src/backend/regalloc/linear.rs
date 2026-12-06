//! Linear scan register allocation (Poletto and Sarkar, "Linear Scan
//! Register Allocation", ACM TOPLAS 21(5), 1999, figure 1).
//!
//! The intervals are visited in order of increasing start. Intervals that
//! ended before the current one starts are expired, giving their register
//! back. If a register the interval may use is free, the current interval
//! takes it; otherwise the interval among the active ones that hold an
//! allowed register, and the current one, that ends last is spilled
//! (keeps its stack slot). Intervals are closed: one that ends at the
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
    scan_in(n, work, pool)
}

/// Like [`scan`], but each interval has its own allowed registers. `used_order`
/// is the order in which callee-saved registers that still have a home
/// appear in [`Alloc::used`] (the prologue save list).
pub fn scan_in(n: usize, work: Vec<(Interval, Vec<Reg>)>, used_order: &[Reg]) -> Alloc {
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
            // Spill the allowed active interval that ends last, or this one.
            let victim = active
                .iter()
                .enumerate()
                .rev()
                .find(|(_, (_, r))| allow.contains(r));
            match victim {
                Some((i, (last, reg))) if last.end > current.end => {
                    let reg = *reg;
                    home[last.reg.0 as usize] = None;
                    active.remove(i);
                    reg
                }
                _ => continue,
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
pub fn scan_xmm(n: usize, work: Vec<(Interval, Vec<Xmm>)>) -> Vec<Option<Xmm>> {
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
            let victim = active
                .iter()
                .enumerate()
                .rev()
                .find(|(_, (_, r))| allow.contains(r));
            match victim {
                Some((i, (last, reg))) if last.end > current.end => {
                    let reg = *reg;
                    home[last.reg.0 as usize] = None;
                    active.remove(i);
                    reg
                }
                _ => continue,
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
