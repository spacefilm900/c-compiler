//! Cheap live-range splitting for milestone M10.
//!
//! Linear scan uses one closed interval per value (Poletto and Sarkar
//! 1999), so a long interval that overlaps a short burst of high register
//! pressure is spilled for its whole life. After the first colouring,
//! this pass gives a spilled interval a register for the parts of its
//! range where one is free, and records the rest as *holes* (the value
//! lives in its frame slot). The same register is used on both sides of
//! a hole, so a value live at a block boundary keeps a consistent home
//! there: a hole is not allowed to cover a top or terminator where the
//! value is live (Traub, Holloway and Smith, "Quality and Speed in
//! Linear-scan Register Allocation", PLDI 1998, the second-chance idea
//! of allocating a spilled range where a register is free).

use super::super::isel::Reg;
use super::liveness::Interval;
use super::{Alloc, CALLER, POOL, TEMP};

type Ranges = Vec<(u32, u32)>;

/// A range of positions, inclusive, where a value with a home lives in
/// its frame slot instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hole {
    pub reg: super::super::bir::VReg,
    pub start: u32,
    pub end: u32,
}

/// Try to give spilled intervals a register in the parts of their range
/// where one is free. Rebuilds [`Alloc::used`]; the caller refreshes
/// call-site saves.
pub fn split(
    a: &mut Alloc,
    intervals: &[Interval],
    calls: &[u32],
    bounds: &[u32],
    allow_of: &[Vec<Reg>],
) {
    let mut segs: Vec<(u32, u32, Reg)> = Vec::new();
    for iv in intervals {
        if let Some(r) = a.home(iv.reg) {
            segs.push((iv.start, iv.end, r));
        }
    }
    let holes: Vec<Hole> = a.holes.clone();
    for iv in intervals {
        let idx = iv.reg.0 as usize;
        if a.home(iv.reg).is_some() || idx >= allow_of.len() {
            continue;
        }
        let allow = &allow_of[idx];
        if allow.is_empty() {
            continue;
        }
        // Only registers the first colouring already allowed: they respect
        // clobbers, incoming arguments, and the TEMP/boundary rule.
        let cands = allow;
        let mut best: Option<(Reg, Ranges, u32)> = None;
        for &r in cands {
            let (free, blocked) = ranges_for(iv.start, iv.end, r, &segs, calls);
            if !holes_ok(iv, &blocked, bounds) {
                continue;
            }
            if free.is_empty() {
                continue;
            }
            let cover: u32 = free.iter().map(|(s, e)| e - s + 1).sum();
            let better = match best {
                None => true,
                Some((_, _, c)) => cover > c,
            };
            if better {
                best = Some((r, blocked, cover));
            }
        }
        if let Some((r, blocked, cover)) = best {
            // A hole needs a spill and a reload in instruction selection;
            // that path still miscompiles some VLAs and tight loops, so
            // for now only take a register that is free for the whole
            // interval (second chance after coalescing has freed one).
            if cover == 0 || !blocked.is_empty() {
                continue;
            }
            a.home[idx] = Some(r);
            segs.push((iv.start, iv.end, r));
            let _ = holes;
        }
    }
    a.holes = holes;
    let live: Vec<Reg> = a.home.iter().flatten().copied().collect();
    a.used = POOL.iter().copied().filter(|r| live.contains(r)).collect();
}

impl Alloc {
    /// Whether `reg` lives in a slot at `pos` because of a hole.
    pub fn in_hole(&self, reg: super::super::bir::VReg, pos: u32) -> bool {
        self.holes
            .iter()
            .any(|h| h.reg == reg && h.start <= pos && pos <= h.end)
    }

    /// The home of `reg` at `pos`, or `None` if it is spilled or in a hole.
    pub fn home_at(&self, reg: super::super::bir::VReg, pos: u32) -> Option<Reg> {
        if self.in_hole(reg, pos) {
            None
        } else {
            self.home(reg)
        }
    }

    /// Whether `reg` has a home at some position (possibly with holes).
    pub fn has_home(&self, reg: super::super::bir::VReg) -> bool {
        self.home(reg).is_some()
    }
}

/// Subranges of `[start, end]` where `r` is free, and the complementary
/// holes. A caller-saved `r` also cannot cover an ABI call (the hole
/// includes the call; save and restore around it would be another
/// path, already used for values that got a caller-saved home earlier).
fn ranges_for(
    start: u32,
    end: u32,
    r: Reg,
    segs: &[(u32, u32, Reg)],
    calls: &[u32],
) -> (Ranges, Ranges) {
    let mut blocked_pts: Vec<u32> = Vec::new();
    for &(s, e, reg) in segs {
        if reg == r {
            let lo = s.max(start);
            let hi = e.min(end);
            if lo <= hi {
                for p in lo..=hi {
                    if !blocked_pts.contains(&p) {
                        blocked_pts.push(p);
                    }
                }
            }
        }
    }
    if CALLER.contains(&r) || TEMP.contains(&r) {
        for &c in calls {
            if start <= c && c <= end && !blocked_pts.contains(&c) {
                blocked_pts.push(c);
            }
        }
    }
    blocked_pts.sort_unstable();
    let holes = runs(&blocked_pts);
    let free = complement(start, end, &holes);
    (free, holes)
}

fn runs(pts: &[u32]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pts.len() {
        let s = pts[i];
        let mut e = s;
        i += 1;
        while i < pts.len() && pts[i] == e + 1 {
            e = pts[i];
            i += 1;
        }
        out.push((s, e));
    }
    out
}

fn complement(start: u32, end: u32, holes: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut at = start;
    for &(s, e) in holes {
        if at < s {
            out.push((at, s - 1));
        }
        at = e.saturating_add(1);
    }
    if at <= end {
        out.push((at, end));
    }
    out
}

/// A hole must not cover a block top or terminator: those positions need
/// a consistent home for edge copies and terminators.
fn holes_ok(iv: &Interval, holes: &[(u32, u32)], bounds: &[u32]) -> bool {
    !holes.iter().any(|&(s, e)| {
        bounds
            .iter()
            .any(|&p| s <= p && p <= e && iv.start <= p && p <= iv.end)
    })
}
