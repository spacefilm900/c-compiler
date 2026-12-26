//! General `-O2` register allocator (milestone M49, gated behind
//! `Passes::regalloc_o2`).
//!
//! Built clean-room on top of BIR and the backend's `Alloc` side-table:
//! - Exact multi-range liveness (`PosSet` holes) weighted by
//!   `blockorder::Estimate` block frequencies.
//! - Priority-guided allocation with eviction and general live-range
//!   splitting (cold calls, loop/region boundaries including loop-carried
//!   `Phi`s, and conflict points).
//! - SSA rematerialisation for cheap constants, global RIP addresses,
//!   fixed-alloca frame addresses, and block addresses.
//! - Frequency-weighted coalescing and two-address/phi/ABI register hints
//!   (including commutative two-address ops).
//! - Hole-aware XMM allocation and exact spill-slot reuse.

pub mod alloc;
pub mod ranges;
pub mod remat;
pub mod resolve;
pub mod xmm;

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::blockorder::Estimate;
use super::super::isel::Reg;
use super::super::opt::mem2reg::calls_setjmp;
use super::super::phase;
use super::Alloc;

/// How a rematerialisable SSA value is recomputed without a stack slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RematKind {
    /// Integer or pointer constant (already sign/zero-normalized for its width).
    Imm(i64),
    /// Non-TLS global symbol plus constant byte offset (`leaq sym(%rip)` or GOT).
    Sym(String, i64),
    /// Fixed entry-block `alloca` plus constant byte offset (`leaq (slot+off)(%rbp)`).
    FixedAlloca(VReg, i64),
    /// Block address (`leaq label(%rip)`).
    BlockAddr(String, String),
}

/// Source or destination location of an explicit M49 split move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveLoc {
    Reg(Reg),
    Slot(VReg),
    Remat(VReg),
}

/// One explicit split move emitted either on a CFG edge or before an
/// instruction position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMove {
    pub vreg: VReg,
    pub src: MoveLoc,
    pub dst: MoveLoc,
}

/// Extra side-table produced only by the M49 `-O2` register allocator.
/// `Alloc::o2` is `None` at `-O0` and `-O1`, keeping those levels byte-identical.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct O2Plan {
    /// For split `VReg`s (`Alloc::home[v] == None`), sorted non-overlapping
    /// `(start, end, reg)` segments (both endpoints inclusive).
    pub segments: Vec<Vec<(u32, u32, Reg)>>,
    /// Rematerialisation recipe for cheap SSA values (indexed by `VReg.0`).
    pub remat: Vec<Option<RematKind>>,
    /// Explicit split moves on CFG edge `(from, to)`, merged into `edges.rs`'s
    /// parallel-move engine alongside `Phi` moves.
    pub edge_moves: HashMap<(BlockId, BlockId), Vec<SplitMove>>,
    /// Explicit mid-block split moves emitted immediately before instruction
    /// position `pos`, sorted by `pos`.
    pub pos_moves: Vec<(u32, SplitMove)>,
    /// Whether a `VReg` needs its frame slot even if it has register segments
    /// (because at least one segment or use is spilled to its slot).
    pub needs_slot: Vec<bool>,
    /// Position of the top of each block, from
    /// [`super::liveness::number_positions`], computed once per function so
    /// edge emission does not renumber positions for every block.
    pub tops: Vec<u32>,
}

impl O2Plan {
    /// Look up the register assigned to `reg` at `pos` in split segments.
    pub fn home_at(&self, reg: VReg, pos: u32) -> Option<Reg> {
        let segs = self.segments.get(reg.0 as usize)?;
        if segs.is_empty() {
            return None;
        }
        let idx = segs.partition_point(|&(s, _, _)| s <= pos);
        if idx == 0 {
            return None;
        }
        let (s, e, r) = segs[idx - 1];
        if s <= pos && pos <= e {
            Some(r)
        } else {
            None
        }
    }

    pub fn remat_of(&self, reg: VReg) -> Option<&RematKind> {
        self.remat.get(reg.0 as usize).and_then(|r| r.as_ref())
    }

    pub fn has_segments(&self, reg: VReg) -> bool {
        self.segments
            .get(reg.0 as usize)
            .is_some_and(|s| !s.is_empty())
    }

    pub fn needs_slot(&self, reg: VReg) -> bool {
        self.needs_slot
            .get(reg.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn pos_moves_at(&self, pos: u32) -> &[(u32, SplitMove)] {
        let lo = self.pos_moves.partition_point(|(p, _)| *p < pos);
        let mut hi = lo;
        while hi < self.pos_moves.len() && self.pos_moves[hi].0 == pos {
            hi += 1;
        }
        &self.pos_moves[lo..hi]
    }
}

/// Entry point for the M49 `-O2` register allocator.
pub fn allocate(
    func: &Function,
    thread_locals: &HashSet<String>,
    no_fp: bool,
    est: Option<&Estimate>,
    tailcall: bool,
) -> Alloc {
    allocate_with(
        func,
        thread_locals,
        no_fp,
        est,
        tailcall,
        false,
        false,
        false,
        false,
        false,
    )
}

/// Entry point for the `-O2` register allocator with M53/M54 flags.
#[allow(clippy::too_many_arguments)]
pub fn allocate_with(
    func: &Function,
    thread_locals: &HashSet<String>,
    no_fp: bool,
    est: Option<&Estimate>,
    tailcall: bool,
    base_hoist_o2: bool,
    hoist_addr_pin_o2: bool,
    leaf_frame_o2: bool,
    short_temp_hint_o2: bool,
    use_def_slots_o2: bool,
) -> Alloc {
    let n = func.vreg_types.len();
    if func.blocks.is_empty() || calls_setjmp(func) {
        return Alloc {
            home: vec![None; n],
            used: Vec::new(),
            leaf_saved: Vec::new(),
            call_saves: Vec::new(),
            intervals: Vec::new(),
            holes: Vec::new(),
            xmm_home: vec![None; n],
            xmm_saved: Vec::new(),
            xmm_call_saves: Vec::new(),
            ..Alloc::default()
        };
    }

    let remat = phase::time("regalloc-o2/remat", || remat::analyze(func, thread_locals));
    let mut table_base = vec![0u16; n];
    if base_hoist_o2 {
        let depths = super::cost::loop_depths(func);
        for (bi, block) in func.blocks.iter().enumerate() {
            if depths.get(bi).copied().unwrap_or(0) == 0 {
                continue;
            }
            for inst in &block.insts {
                if let Op::PtrIndex {
                    base: Val::Reg(r), ..
                } = &inst.op
                {
                    let vi = r.0 as usize;
                    if matches!(remat.get(vi), Some(Some(RematKind::Sym(..)))) {
                        table_base[vi] = table_base[vi].saturating_add(1);
                    }
                }
            }
        }
    }
    let facts = phase::time("regalloc-o2/ranges", || {
        ranges::FuncFacts::build(
            func,
            thread_locals,
            no_fp,
            est,
            tailcall,
            &remat,
            &table_base,
            use_def_slots_o2,
        )
    });
    let (segs, occ) = phase::time("regalloc-o2/alloc", || {
        alloc::run_with(func, &facts, &remat, &table_base, short_temp_hint_o2)
    });
    phase::time("regalloc-o2/resolve", || {
        resolve::finish_with(
            func,
            &facts,
            segs,
            occ,
            remat,
            &table_base,
            est,
            tailcall,
            leaf_frame_o2,
            hoist_addr_pin_o2,
        )
    })
}
