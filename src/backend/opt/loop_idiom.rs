//! Loop-idiom recognition (M50, -O2): zero/byte-splat memset,
//! wide 64-bit constant fills, and contiguous memcpy/memmove.
//!
//! Recognises canonical single-exit counted loops (1-block rotated or
//! 2-block while-style, call-free, volatile/atomic-free, provably
//! non-wrapping step +1) whose body is either:
//!
//! 1. A single contiguous constant store (a[i] = C):
//!    - C == 0: lowered to Op::MemZero (constant length <= 128 B) or
//!      llvm.memset.p0.i64.
//!    - Byte-splat constant (elem_size == 1, or all bytes of C equal):
//!      lowered to llvm.memset.p0.i64.
//!    - Non-splat 16-bit or 32-bit constant: lowered to 64-bit Ty::Int(64)
//!      wide stores (straight-line up to 64 B, or a wide counted loop) with
//!      a scalar remainder.
//! 2. A single contiguous element copy (dst[i] = src[i]):
//!    - Lowered to llvm.memcpy.p0.p0.i64 when dst and src are
//!      provably non-aliasing, or llvm.memmove.p0.p0.i64 when they share
//!      a base with known dst_offset <= src_offset. Potentially
//!      overlapping forward copies with unknown order are left untouched.
//!
//! Also provides CountedLoop analysis shared with loop_unroll.
//! Strictly gated on Passes::loop_idiom (-O2 only).

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::memops::AGGREGATE_MAX;
use super::super::verify::{dominators, for_each_op_use, for_each_term_use, predecessors};
use super::licm::{
    addrs_may_alias, ensure_preheader, fresh_name, natural_loops, retarget, scalar_load_bytes,
    FuncMem, Loop, MemAddr,
};
use super::loadelim::Globals;

/// Canonical shape of a counted loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LoopForm {
    /// Single-block rotated (do-while) loop: header == latch, tests next
    /// at the bottom of the block.
    Rotated,
    /// Two-block rotated loop: header holds phis + body and branches
    /// unconditionally to latch; latch has no phis and tests next at the end.
    RotatedTwoBlock { latch: BlockId },
    /// While-style loop (2..=8 blocks): header holds phis + exit test on iv,
    /// and chain = [b1, ..., latch] is a straight-line chain of single-pred,
    /// phi-free body blocks ending in Term::Br(header).
    While { chain: Vec<BlockId> },
}

/// Exact, provably non-wrapping trip count of a counted loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TripCount {
    /// Compile-time constant number of body executions.
    Const(u64),
    /// Runtime count bound - init (for step == +1) or init - bound
    /// (for step == -1), in iv_ty, guarded by init <pred> bound for
    /// LoopForm::While (already guaranteed >= 1 for LoopForm::Rotated).
    Runtime,
}

/// A canonical, provably non-wrapping counted loop.
#[derive(Clone, Debug)]
pub(super) struct CountedLoop {
    pub(super) form: LoopForm,
    pub(super) header: BlockId,
    pub(super) latch: BlockId,
    pub(super) exit: BlockId,
    pub(super) iv: VReg,
    pub(super) iv_ty: Ty,
    pub(super) iv_bits: u32,
    pub(super) init: Val,
    pub(super) bound: Val,
    /// +1 or -1.
    pub(super) step: i64,
    /// Continue predicate normalized with IV/next on the LHS and bound on
    /// the RHS ("slt", "ult", "ne", "sle", "ule", "sgt", "ugt", "sge").
    pub(super) pred: &'static str,
    pub(super) cmp_reg: VReg,
    pub(super) trips: TripCount,
}

pub(super) fn sext_val(bits: u128, w: u32) -> i64 {
    let shift = 64 - w;
    ((bits as u64 as i64) << shift) >> shift
}

pub(super) fn zext_val(bits: u128, w: u32) -> u64 {
    if w >= 64 {
        bits as u64
    } else {
        (bits as u64) & ((1u64 << w) - 1)
    }
}

fn smax(w: u32) -> i64 {
    if w >= 64 {
        i64::MAX
    } else {
        (1i64 << (w - 1)) - 1
    }
}

fn smin(w: u32) -> i64 {
    if w >= 64 {
        i64::MIN
    } else {
        -(1i64 << (w - 1))
    }
}

fn umax(w: u32) -> u64 {
    if w >= 64 {
        u64::MAX
    } else {
        (1u64 << w) - 1
    }
}

pub(super) fn invert_pred(pred: &'static str) -> Option<&'static str> {
    match pred {
        "eq" => Some("ne"),
        "ne" => Some("eq"),
        "slt" => Some("sge"),
        "sge" => Some("slt"),
        "sle" => Some("sgt"),
        "sgt" => Some("sle"),
        "ult" => Some("uge"),
        "uge" => Some("ult"),
        "ule" => Some("ugt"),
        "ugt" => Some("ule"),
        _ => None,
    }
}

fn swap_pred(pred: &'static str) -> &'static str {
    match pred {
        "slt" => "sgt",
        "sgt" => "slt",
        "sle" => "sge",
        "sge" => "sle",
        "ult" => "ugt",
        "ugt" => "ult",
        "ule" => "uge",
        "uge" => "ule",
        other => other,
    }
}

pub(super) fn is_loop_invariant(v: &Val, lp: &Loop, def_block: &FastMap<VReg, BlockId>) -> bool {
    match v {
        Val::Reg(r) => def_block.get(r).is_none_or(|b| !lp.blocks.contains(b)),
        Val::Undef | Val::Poison => false,
        _ => true,
    }
}

/// Analyse lp as a canonical counted loop with a provably non-wrapping
/// trip count. Shared by loop_idiom and loop_unroll.
pub(super) fn analyze_counted_loop(
    func: &Function,
    lp: &Loop,
    preds: &[Vec<BlockId>],
) -> Option<CountedLoop> {
    let header = lp.header;
    let hblk = &func.blocks[header.0 as usize];

    let (form, latch, exit, cmp_reg, continue_on_true) = match lp.blocks.len() {
        1 => {
            let Term::CondBr(Val::Reg(c), t, f) = hblk.term else {
                return None;
            };
            if t == header && f != header {
                (LoopForm::Rotated, header, f, c, true)
            } else if f == header && t != header {
                (LoopForm::Rotated, header, t, c, false)
            } else {
                return None;
            }
        }
        2 => match hblk.term {
            Term::CondBr(Val::Reg(c), t, f) => {
                let (body, exit, cot) =
                    if lp.blocks.contains(&t) && t != header && !lp.blocks.contains(&f) {
                        (t, f, true)
                    } else if lp.blocks.contains(&f) && f != header && !lp.blocks.contains(&t) {
                        (f, t, false)
                    } else {
                        return None;
                    };
                let bblk = &func.blocks[body.0 as usize];
                if bblk.term != Term::Br(header) {
                    return None;
                }
                for inst in &hblk.insts {
                    if matches!(inst.op, Op::Phi { .. }) || inst.def == Some(c) {
                        continue;
                    }
                    return None;
                }
                if preds[body.0 as usize].len() != 1
                    || bblk.insts.iter().any(|i| matches!(i.op, Op::Phi { .. }))
                {
                    return None;
                }
                (LoopForm::While { chain: vec![body] }, body, exit, c, cot)
            }
            Term::Br(latch) if lp.blocks.contains(&latch) && latch != header => {
                let lblk = &func.blocks[latch.0 as usize];
                if preds[latch.0 as usize].len() != 1
                    || lblk.insts.iter().any(|i| matches!(i.op, Op::Phi { .. }))
                {
                    return None;
                }
                let Term::CondBr(Val::Reg(c), t, f) = lblk.term else {
                    return None;
                };
                let (exit, cot) = if t == header && !lp.blocks.contains(&f) {
                    (f, true)
                } else if f == header && !lp.blocks.contains(&t) {
                    (t, false)
                } else {
                    return None;
                };
                (LoopForm::RotatedTwoBlock { latch }, latch, exit, c, cot)
            }
            _ => return None,
        },
        3..=8 => {
            // Straight-line While loop (e.g. 3-block C for-loop, or body split by inlining):
            // header (CondBr) -> b1 (Br) -> ... -> latch (Br -> header).
            let Term::CondBr(Val::Reg(c), t, f) = hblk.term else {
                return None;
            };
            let (first, exit, cot) =
                if lp.blocks.contains(&t) && t != header && !lp.blocks.contains(&f) {
                    (t, f, true)
                } else if lp.blocks.contains(&f) && f != header && !lp.blocks.contains(&t) {
                    (f, t, false)
                } else {
                    return None;
                };
            for inst in &hblk.insts {
                if matches!(inst.op, Op::Phi { .. }) || inst.def == Some(c) {
                    continue;
                }
                return None;
            }
            let mut chain = Vec::with_capacity(lp.blocks.len() - 1);
            let mut cur = first;
            loop {
                if cur == header || !lp.blocks.contains(&cur) || chain.contains(&cur) {
                    return None;
                }
                let cblk = &func.blocks[cur.0 as usize];
                if preds[cur.0 as usize].len() != 1
                    || cblk.insts.iter().any(|i| matches!(i.op, Op::Phi { .. }))
                {
                    return None;
                }
                chain.push(cur);
                match cblk.term {
                    Term::Br(next) if next == header => break,
                    Term::Br(next) => cur = next,
                    _ => return None,
                }
            }
            if chain.len() + 1 != lp.blocks.len() {
                return None;
            }
            let latch = *chain.last()?;
            (LoopForm::While { chain }, latch, exit, c, cot)
        }
        _ => return None,
    };

    finish_counted_loop(
        func,
        lp,
        preds,
        form,
        latch,
        exit,
        cmp_reg,
        continue_on_true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_counted_loop(
    func: &Function,
    lp: &Loop,
    preds: &[Vec<BlockId>],
    form: LoopForm,
    latch: BlockId,
    exit: BlockId,
    cmp_reg: VReg,
    continue_on_true: bool,
) -> Option<CountedLoop> {
    let header = lp.header;
    // Header must have at least one outside predecessor and no IndirectBr from outside.
    let outside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| !lp.blocks.contains(p))
        .collect();
    if outside.is_empty()
        || outside
            .iter()
            .any(|&p| matches!(func.blocks[p.0 as usize].term, Term::IndirectBr { .. }))
    {
        return None;
    }

    // Build def_block for loop instructions.
    let mut def_block: FastMap<VReg, BlockId> = FastMap::default();
    let mut def_inst: FastMap<VReg, &Inst> = FastMap::default();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            if let Some(d) = inst.def {
                def_block.insert(d, b);
                def_inst.insert(d, inst);
            }
        }
    }

    // Inspect exit compare.
    let cmp_i = def_inst.get(&cmp_reg)?;
    let Op::ICmp {
        pred: raw_pred,
        ty: Ty::Int(w),
        a,
        b,
    } = &cmp_i.op
    else {
        return None;
    };
    let w = *w;
    if w != 32 && w != 64 {
        return None;
    }
    let pred = if continue_on_true {
        *raw_pred
    } else {
        invert_pred(raw_pred)?
    };

    let (lhs_reg, bound, pred) = match (a, b) {
        (Val::Reg(r), other)
            if def_block.contains_key(r) && is_loop_invariant(other, lp, &def_block) =>
        {
            (*r, other.clone(), pred)
        }
        (other, Val::Reg(r))
            if def_block.contains_key(r) && is_loop_invariant(other, lp, &def_block) =>
        {
            (*r, other.clone(), swap_pred(pred))
        }
        _ => return None,
    };

    // Match IV phi and step instruction.
    let (iv, _next, step) = match &form {
        LoopForm::While { .. } => {
            let iv = lhs_reg;
            let phi_i = def_inst.get(&iv)?;
            let Op::Phi { incoming, .. } = &phi_i.op else {
                return None;
            };
            let (next_v, _) = incoming.iter().find(|(_, blk)| *blk == latch)?;
            let Val::Reg(next) = *next_v else {
                return None;
            };
            let step = match_iv_step(def_inst.get(&next)?, iv, w)?;
            (iv, next, step)
        }
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => {
            let next = lhs_reg;
            let next_i = def_inst.get(&next)?;
            let (iv, step) = match_iv_step_any(next_i, w)?;
            let phi_i = def_inst.get(&iv)?;
            let Op::Phi { incoming, .. } = &phi_i.op else {
                return None;
            };
            if !incoming
                .iter()
                .any(|(v, blk)| *blk == latch && *v == Val::Reg(next))
            {
                return None;
            }
            (iv, next, step)
        }
    };

    // Extract unique outside init value for iv.
    let Op::Phi { incoming, .. } = &def_inst.get(&iv)?.op else {
        return None;
    };
    let mut init_opt: Option<&Val> = None;
    for (v, blk) in incoming {
        if lp.blocks.contains(blk) {
            continue;
        }
        match init_opt {
            None => init_opt = Some(v),
            Some(prev) if prev == v => {}
            _ => return None,
        }
    }
    let init = init_opt?.clone();
    if matches!(init, Val::Undef | Val::Poison) {
        return None;
    }

    // Compute provably non-wrapping trip count.
    let trips = compute_trip_count(func, &form, header, &outside, &init, &bound, step, pred, w)?;

    Some(CountedLoop {
        form,
        header,
        latch,
        exit,
        iv,
        iv_ty: Ty::Int(w),
        iv_bits: w,
        init,
        bound,
        step,
        pred,
        cmp_reg,
        trips,
    })
}

fn match_iv_step(inst: &Inst, iv: VReg, w: u32) -> Option<i64> {
    let (found_iv, step) = match_iv_step_any(inst, w)?;
    (found_iv == iv).then_some(step)
}

fn match_iv_step_any(inst: &Inst, w: u32) -> Option<(VReg, i64)> {
    match &inst.op {
        Op::Bin {
            op: BinOp::Add,
            ty: Ty::Int(tw),
            a,
            b,
        } if *tw == w => match (a, b) {
            (Val::Reg(r), Val::Int(k)) | (Val::Int(k), Val::Reg(r)) => {
                let s = sext_val(*k, w);
                (s == 1 || s == -1).then_some((*r, s))
            }
            _ => None,
        },
        Op::Bin {
            op: BinOp::Sub,
            ty: Ty::Int(tw),
            a: Val::Reg(r),
            b: Val::Int(k),
        } if *tw == w && sext_val(*k, w) == 1 => Some((*r, -1)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_trip_count(
    func: &Function,
    form: &LoopForm,
    header: BlockId,
    outside: &[BlockId],
    init: &Val,
    bound: &Val,
    step: i64,
    pred: &'static str,
    w: u32,
) -> Option<TripCount> {
    if let (Val::Int(ib), Val::Int(bb)) = (init, bound) {
        let is_while = matches!(form, LoopForm::While { .. });
        let n = if step == 1 {
            match pred {
                "slt" => {
                    let i = sext_val(*ib, w);
                    let b = sext_val(*bb, w);
                    if i < b {
                        Some((b as i128 - i as i128) as u64)
                    } else if is_while {
                        Some(0)
                    } else {
                        None
                    }
                }
                "ult" => {
                    let i = zext_val(*ib, w);
                    let b = zext_val(*bb, w);
                    if i < b {
                        Some(b - i)
                    } else if is_while {
                        Some(0)
                    } else {
                        None
                    }
                }
                "ne" => {
                    let i = zext_val(*ib, w);
                    let b = zext_val(*bb, w);
                    if i < b {
                        Some(b - i)
                    } else if is_while && i == b {
                        Some(0)
                    } else {
                        None
                    }
                }
                "sle" => {
                    let i = sext_val(*ib, w);
                    let b = sext_val(*bb, w);
                    if b < smax(w) {
                        if i <= b {
                            Some((b as i128 - i as i128 + 1) as u64)
                        } else if is_while {
                            Some(0)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                "ule" => {
                    let i = zext_val(*ib, w);
                    let b = zext_val(*bb, w);
                    if b < umax(w) {
                        if i <= b {
                            Some(b - i + 1)
                        } else if is_while {
                            Some(0)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            // step == -1
            match pred {
                "sgt" => {
                    let i = sext_val(*ib, w);
                    let b = sext_val(*bb, w);
                    if i > b {
                        Some((i as i128 - b as i128) as u64)
                    } else if is_while {
                        Some(0)
                    } else {
                        None
                    }
                }
                "ugt" => {
                    let i = zext_val(*ib, w);
                    let b = zext_val(*bb, w);
                    if i > b {
                        Some(i - b)
                    } else if is_while {
                        Some(0)
                    } else {
                        None
                    }
                }
                "ne" => {
                    let i = zext_val(*ib, w);
                    let b = zext_val(*bb, w);
                    if i > b {
                        Some(i - b)
                    } else if is_while && i == b {
                        Some(0)
                    } else {
                        None
                    }
                }
                "sge" => {
                    let i = sext_val(*ib, w);
                    let b = sext_val(*bb, w);
                    if b > smin(w) {
                        if i >= b {
                            Some((i as i128 - b as i128 + 1) as u64)
                        } else if is_while {
                            Some(0)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        return n.map(TripCount::Const);
    }

    // Runtime bound or init.
    let valid_runtime_pred = if step == 1 {
        matches!(pred, "slt" | "ult") || (pred == "ne" && *init == Val::Int(0))
    } else {
        matches!(pred, "sgt" | "ugt") || (pred == "ne" && *bound == Val::Int(0))
    };
    if !valid_runtime_pred {
        return None;
    }

    match form {
        LoopForm::While { .. } => Some(TripCount::Runtime),
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => {
            if outside.len() == 1
                && preheader_guards_entry(func, outside[0], header, init, bound, pred, w)
            {
                Some(TripCount::Runtime)
            } else {
                None
            }
        }
    }
}

fn preheader_guards_entry(
    func: &Function,
    pre: BlockId,
    header: BlockId,
    init: &Val,
    bound: &Val,
    pred: &'static str,
    w: u32,
) -> bool {
    let pblk = &func.blocks[pre.0 as usize];
    let Term::CondBr(Val::Reg(c), t, f) = pblk.term else {
        return false;
    };
    let on_true = if t == header && f != header {
        true
    } else if f == header && t != header {
        false
    } else {
        return false;
    };
    let Some(ci) = pblk.insts.iter().find(|i| i.def == Some(c)) else {
        return false;
    };
    let Op::ICmp {
        pred: raw_p,
        ty: Ty::Int(cw),
        a,
        b,
    } = &ci.op
    else {
        return false;
    };
    if *cw != w {
        return false;
    }
    let Some(gp) = (if on_true {
        Some(*raw_p)
    } else {
        invert_pred(raw_p)
    }) else {
        return false;
    };
    if a == init && b == bound && gp == pred {
        return true;
    }
    if a == bound && b == init && swap_pred(gp) == pred {
        return true;
    }
    if pred == "ne" && *init == Val::Int(0) {
        if a == bound && *b == Val::Int(0) && matches!(gp, "sgt" | "ugt" | "ne") {
            return true;
        }
        if *a == Val::Int(0) && b == bound && matches!(gp, "slt" | "ult" | "ne") {
            return true;
        }
    }
    false
}

/// Run loop-idiom recognition on func (M50 baseline). Returns whether anything changed.
pub fn run(func: &mut Function, globals: &Globals) -> bool {
    run_with(func, globals, false)
}

/// Run loop-idiom recognition on func, optionally enabling M52 `fill_nest_o2`.
pub fn run_with(func: &mut Function, globals: &Globals, fill_nest_o2: bool) -> bool {
    run_with_opts(func, globals, fill_nest_o2, false)
}

/// Run loop-idiom recognition on func, optionally enabling M52 `fill_nest_o2`
/// and M57 `memfill64_loop_o2`.
pub fn run_with_opts(
    func: &mut Function,
    globals: &Globals,
    fill_nest_o2: bool,
    memfill64_loop_o2: bool,
) -> bool {
    run_with_m59(func, globals, fill_nest_o2, memfill64_loop_o2, false)
}

/// Run loop-idiom recognition on func, optionally enabling M52 `fill_nest_o2`,
/// M57 `memfill64_loop_o2`, and M59 `periodic_fill_o2`.
pub fn run_with_m59(
    func: &mut Function,
    globals: &Globals,
    fill_nest_o2: bool,
    memfill64_loop_o2: bool,
    periodic_fill_o2: bool,
) -> bool {
    let mut changed = false;
    let mut done_headers: FastSet<BlockId> = FastSet::default();
    loop {
        let preds = predecessors(func);
        let idom = dominators(func, &preds);
        let mut loops = natural_loops(func, &preds, &idom);
        if loops.is_empty() {
            break;
        }
        loops.sort_by_key(|l| (l.blocks.len(), l.header.0));
        let fm = FuncMem::new_o2(func);
        let mut did_one = false;
        for lp in &loops {
            if done_headers.contains(&lp.header) {
                continue;
            }
            done_headers.insert(lp.header);
            let prev_blocks = func.blocks.len();
            let lowered = if fill_nest_o2 || periodic_fill_o2 {
                if let Some(cl) = analyze_counted_loop(func, lp, &preds) {
                    if cl.step == 1 {
                        super::loop_idiom_o2::try_lower_idiom_o2(
                            func,
                            lp,
                            &cl,
                            &loops,
                            &preds,
                            globals,
                            &fm,
                            &mut done_headers,
                            memfill64_loop_o2,
                            periodic_fill_o2,
                        )
                    } else {
                        false
                    }
                } else {
                    super::loop_idiom_o2::try_lower_diamond_fill(
                        func,
                        lp,
                        &loops,
                        &preds,
                        &fm,
                        &mut done_headers,
                        memfill64_loop_o2,
                        periodic_fill_o2,
                    )
                }
            } else if let Some(cl) = analyze_counted_loop(func, lp, &preds) {
                if cl.step == 1 {
                    try_lower_idiom(func, lp, &cl, globals, &fm)
                } else {
                    false
                }
            } else {
                false
            };
            if lowered {
                // Never re-process any blocks created by lowering this loop.
                for b in prev_blocks..func.blocks.len() {
                    done_headers.insert(BlockId(b as u32));
                }
                changed = true;
                did_one = true;
                break;
            }
        }
        if !did_one {
            break;
        }
    }
    changed
}

#[derive(Clone, Debug)]
pub(super) struct ContigPtr {
    pub(super) start: StartAddr,
    pub(super) base_addr: MemAddr,
    pub(super) elem_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IndexExt {
    None,
    SExt(u32),
    ZExt(u32),
}

#[derive(Clone, Debug)]
pub(super) enum StartAddr {
    Direct(Val),
    Offset {
        base: Val,
        init: Val,
        ext: IndexExt,
        scale: i64,
    },
}

pub(super) fn match_contig_ptr(
    ptr: &Val,
    elem_size: u64,
    cl: &CountedLoop,
    lp: &Loop,
    def_inst: &FastMap<VReg, &Inst>,
    def_block: &FastMap<VReg, BlockId>,
    fm: &FuncMem,
) -> Option<ContigPtr> {
    let Val::Reg(pr) = ptr else { return None };
    let pi = def_inst.get(pr)?;
    match &pi.op {
        Op::PtrIndex {
            base, index, scale, ..
        } if *scale == elem_size as i64 && is_loop_invariant(base, lp, def_block) => {
            let ext = match_iv_ext(index, cl.iv, def_inst)?;
            if !ext_is_contiguous(ext, cl) {
                return None;
            }
            let start = if cl.init == Val::Int(0) {
                StartAddr::Direct(base.clone())
            } else {
                StartAddr::Offset {
                    base: base.clone(),
                    init: cl.init.clone(),
                    ext,
                    scale: elem_size as i64,
                }
            };
            let mut base_addr = fm.addr_of(base);
            if let Val::Int(ib) = cl.init {
                let idx_i64 = match ext {
                    IndexExt::ZExt(_) => i64::try_from(zext_val(ib, cl.iv_bits)).ok(),
                    IndexExt::None | IndexExt::SExt(_) => Some(sext_val(ib, cl.iv_bits)),
                };
                let off = idx_i64.and_then(|v| v.checked_mul(elem_size as i64));
                base_addr.offset = match (base_addr.offset, off) {
                    (Some(a), Some(b)) => a.checked_add(b),
                    _ => None,
                };
            } else {
                base_addr.offset = None;
            }
            Some(ContigPtr {
                start,
                base_addr,
                elem_size,
            })
        }
        Op::Phi { incoming, .. } if def_block.get(pr) == Some(&cl.header) => {
            let (back_v, _) = incoming.iter().find(|(_, b)| *b == cl.latch)?;
            let Val::Reg(p_next) = back_v else {
                return None;
            };
            let next_i = def_inst.get(p_next)?;
            match &next_i.op {
                Op::PtrOff { base, offset }
                    if *base == Val::Reg(*pr) && *offset == elem_size as i64 => {}
                _ => return None,
            }
            let mut start_opt: Option<&Val> = None;
            for (v, b) in incoming {
                if lp.blocks.contains(b) {
                    continue;
                }
                match start_opt {
                    None => start_opt = Some(v),
                    Some(prev) if prev == v => {}
                    _ => return None,
                }
            }
            let start_val = start_opt?.clone();
            if !is_loop_invariant(&start_val, lp, def_block) {
                return None;
            }
            Some(ContigPtr {
                base_addr: fm.addr_of(&start_val),
                start: StartAddr::Direct(start_val),
                elem_size,
            })
        }
        _ => None,
    }
}

fn match_iv_ext(v: &Val, iv: VReg, def_inst: &FastMap<VReg, &Inst>) -> Option<IndexExt> {
    let Val::Reg(r) = v else { return None };
    if *r == iv {
        return Some(IndexExt::None);
    }
    if let Some(inst) = def_inst.get(r) {
        match &inst.op {
            Op::Cast {
                op: CastOp::SExt,
                to: Ty::Int(bits),
                a: Val::Reg(inner),
                ..
            } if *inner == iv => return Some(IndexExt::SExt(*bits)),
            Op::Cast {
                op: CastOp::ZExt,
                to: Ty::Int(bits),
                a: Val::Reg(inner),
                ..
            } if *inner == iv => return Some(IndexExt::ZExt(*bits)),
            _ => {}
        }
    }
    None
}

/// Prove that extending the IV stays contiguous (+1 per iteration) across
/// the full IV interval [init, bound) without wrapping across 0 (for ZExt)
/// or SMAX -> SMIN (for SExt).
fn ext_is_contiguous(ext: IndexExt, cl: &CountedLoop) -> bool {
    match ext {
        IndexExt::None => true,
        IndexExt::ZExt(dst_bits) => {
            if dst_bits <= cl.iv_bits {
                return false;
            }
            match cl.pred {
                "ult" | "ule" => true,
                "slt" | "sle" => matches!(cl.init, Val::Int(c) if sext_val(c, cl.iv_bits) >= 0),
                "ne" => matches!(
                    (&cl.init, &cl.bound),
                    (Val::Int(a), Val::Int(b))
                        if zext_val(*a, cl.iv_bits) <= zext_val(*b, cl.iv_bits)
                ),
                _ => false,
            }
        }
        IndexExt::SExt(dst_bits) => {
            if dst_bits <= cl.iv_bits {
                return false;
            }
            match cl.pred {
                "slt" | "sle" => true,
                "ult" | "ule" | "ne" => matches!(
                    (&cl.init, &cl.bound),
                    (Val::Int(a), Val::Int(b))
                        if zext_val(*a, cl.iv_bits) <= zext_val(*b, cl.iv_bits)
                            && sext_val(*a, cl.iv_bits) <= sext_val(*b, cl.iv_bits)
                ),
                _ => false,
            }
        }
    }
}

pub(super) fn has_outside_uses(func: &Function, lp: &Loop) -> bool {
    let mut loop_defs: FastSet<VReg> = FastSet::default();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            if let Some(d) = inst.def {
                loop_defs.insert(d);
            }
        }
    }
    for (bi, block) in func.blocks.iter().enumerate() {
        let bid = BlockId(bi as u32);
        if lp.blocks.contains(&bid) {
            continue;
        }
        let mut found = false;
        for inst in &block.insts {
            for_each_op_use(&inst.op, &mut |v| {
                if let Val::Reg(r) = v {
                    if loop_defs.contains(r) {
                        found = true;
                    }
                }
            });
            if found {
                return true;
            }
        }
        for_each_term_use(&block.term, &mut |v| {
            if let Val::Reg(r) = v {
                if loop_defs.contains(r) {
                    found = true;
                }
            }
        });
        if found {
            return true;
        }
    }
    false
}

enum IdiomKind {
    Fill {
        dst: ContigPtr,
        ty: Ty,
        val: Val,
        align: u64,
    },
    Copy {
        dst: ContigPtr,
        src: ContigPtr,
        use_memmove: bool,
    },
}

fn try_lower_idiom(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    globals: &Globals,
    fm: &FuncMem,
) -> bool {
    if has_outside_uses(func, lp) {
        return false;
    }

    let exit_has_loop_phi = func.blocks[cl.exit.0 as usize].insts.iter().any(|i| {
        matches!(&i.op, Op::Phi { incoming, .. } if incoming.iter().any(|(_, b)| lp.blocks.contains(b)))
    });
    if exit_has_loop_phi {
        return false;
    }

    let mut def_block: FastMap<VReg, BlockId> = FastMap::default();
    let mut def_inst: FastMap<VReg, &Inst> = FastMap::default();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            if let Some(d) = inst.def {
                def_block.insert(d, b);
                def_inst.insert(d, inst);
            }
        }
    }

    let mut stores: Vec<&Inst> = Vec::new();
    let mut loads: Vec<&Inst> = Vec::new();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            match &inst.op {
                Op::Store {
                    volatile: false,
                    atomic: None,
                    ..
                } => stores.push(inst),
                Op::Load {
                    volatile: false,
                    atomic: None,
                    ..
                } => loads.push(inst),
                Op::Phi { .. }
                | Op::PtrOff { .. }
                | Op::PtrIndex { .. }
                | Op::ICmp { .. }
                | Op::Cast { .. } => {}
                Op::Bin { op, .. }
                    if !matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem) => {}
                _ => return false,
            }
        }
    }

    if stores.len() != 1 || loads.len() > 1 {
        return false;
    }
    let Op::Store {
        ty: st_ty,
        val: st_val,
        ptr: st_ptr,
        align: st_align,
        ..
    } = &stores[0].op
    else {
        return false;
    };
    let Some(elem_size) = scalar_load_bytes(st_ty) else {
        return false;
    };
    let Some(dst) = match_contig_ptr(st_ptr, elem_size, cl, lp, &def_inst, &def_block, fm) else {
        return false;
    };

    let idiom = if loads.is_empty() {
        if !is_const_fill_val(st_val) {
            return false;
        }
        IdiomKind::Fill {
            dst,
            ty: st_ty.clone(),
            val: st_val.clone(),
            align: *st_align,
        }
    } else {
        let Op::Load {
            ty: ld_ty,
            ptr: ld_ptr,
            ..
        } = &loads[0].op
        else {
            return false;
        };
        if ld_ty != st_ty || loads[0].def.map(Val::Reg).as_ref() != Some(st_val) {
            return false;
        }
        let Some(src) = match_contig_ptr(ld_ptr, elem_size, cl, lp, &def_inst, &def_block, fm)
        else {
            return false;
        };
        let const_len = match cl.trips {
            TripCount::Const(n) => n.checked_mul(elem_size),
            TripCount::Runtime => None,
        };
        if let Some(len) = const_len {
            if len < 16 {
                return false;
            }
        }
        let non_aliasing = !addrs_may_alias(
            &dst.base_addr,
            const_len.unwrap_or(u64::MAX / 4),
            &src.base_addr,
            const_len,
            globals,
            fm,
        );
        let safe_forward_memmove = dst.base_addr.base == src.base_addr.base
            && matches!((dst.base_addr.offset, src.base_addr.offset), (Some(d), Some(s)) if d <= s);
        if !non_aliasing && !safe_forward_memmove {
            return false;
        }
        IdiomKind::Copy {
            dst,
            src,
            use_memmove: !non_aliasing,
        }
    };

    let Some((pre, _)) = ensure_preheader(func, lp) else {
        return false;
    };

    let ok = match idiom {
        IdiomKind::Fill {
            dst,
            ty,
            val,
            align,
        } => lower_fill(func, pre, cl, dst, ty, val, align),
        IdiomKind::Copy {
            dst,
            src,
            use_memmove,
        } => lower_copy(func, pre, cl, dst, src, use_memmove),
    };
    if ok {
        for &b in &lp.blocks {
            func.blocks[b.0 as usize].insts.clear();
            func.blocks[b.0 as usize].term = Term::Unreachable;
        }
    }
    ok
}

pub(super) fn is_const_fill_val(v: &Val) -> bool {
    matches!(v, Val::Int(_) | Val::Float(_) | Val::Null | Val::Zero)
}

pub(super) fn fill_bits(ty: &Ty, val: &Val) -> Option<u64> {
    let bytes = scalar_load_bytes(ty)?;
    let mask = if bytes >= 8 {
        u64::MAX
    } else {
        (1u64 << (bytes * 8)) - 1
    };
    match val {
        Val::Int(n) => Some((*n as u64) & mask),
        Val::Float(n) => Some((*n as u64) & mask),
        Val::Null | Val::Zero => Some(0),
        _ => None,
    }
}

pub(super) fn uniform_byte(bits: u64, elem_size: u64) -> Option<u8> {
    let b0 = (bits & 0xff) as u8;
    for i in 1..elem_size {
        if ((bits >> (i * 8)) & 0xff) as u8 != b0 {
            return None;
        }
    }
    Some(b0)
}

pub(super) fn emit_start_ptr(
    func: &mut Function,
    blk: BlockId,
    start: &StartAddr,
    iv_ty: &Ty,
) -> Val {
    match start {
        StartAddr::Direct(v) => v.clone(),
        StartAddr::Offset {
            base,
            init,
            ext,
            scale,
        } => {
            let iv_bits = iv_ty.int_bits().unwrap_or(64);
            let (index_ty, index) = match ext {
                IndexExt::None => (iv_ty.clone(), init.clone()),
                IndexExt::ZExt(dst_bits) => {
                    let dst_ty = Ty::Int(*dst_bits);
                    match init {
                        Val::Int(c) => (dst_ty, Val::Int(zext_val(*c, iv_bits) as u128)),
                        _ => {
                            let er = VReg(func.vreg_types.len() as u32);
                            func.vreg_types.push(dst_ty.clone());
                            func.blocks[blk.0 as usize].insts.push(Inst {
                                def: Some(er),
                                op: Op::Cast {
                                    op: CastOp::ZExt,
                                    from: iv_ty.clone(),
                                    to: dst_ty.clone(),
                                    a: init.clone(),
                                },
                            });
                            (dst_ty, Val::Reg(er))
                        }
                    }
                }
                IndexExt::SExt(dst_bits) => {
                    let dst_ty = Ty::Int(*dst_bits);
                    match init {
                        Val::Int(c) => {
                            let sv = sext_val(*c, iv_bits) as u64;
                            let masked = if *dst_bits >= 64 {
                                sv
                            } else {
                                sv & ((1u64 << *dst_bits) - 1)
                            };
                            (dst_ty, Val::Int(masked as u128))
                        }
                        _ => {
                            let er = VReg(func.vreg_types.len() as u32);
                            func.vreg_types.push(dst_ty.clone());
                            func.blocks[blk.0 as usize].insts.push(Inst {
                                def: Some(er),
                                op: Op::Cast {
                                    op: CastOp::SExt,
                                    from: iv_ty.clone(),
                                    to: dst_ty.clone(),
                                    a: init.clone(),
                                },
                            });
                            (dst_ty, Val::Reg(er))
                        }
                    }
                }
            };
            let r = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Ptr);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(r),
                op: Op::PtrIndex {
                    base: base.clone(),
                    index_ty,
                    index,
                    scale: *scale,
                },
            });
            Val::Reg(r)
        }
    }
}

pub(super) fn emit_trips_i64(func: &mut Function, blk: BlockId, cl: &CountedLoop) -> Val {
    let diff = if cl.init == Val::Int(0) {
        cl.bound.clone()
    } else {
        let d = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(cl.iv_ty.clone());
        func.blocks[blk.0 as usize].insts.push(Inst {
            def: Some(d),
            op: Op::Bin {
                op: BinOp::Sub,
                ty: cl.iv_ty.clone(),
                a: cl.bound.clone(),
                b: cl.init.clone(),
            },
        });
        Val::Reg(d)
    };
    if cl.iv_bits == 64 {
        diff
    } else {
        let ext = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(Ty::Int(64));
        func.blocks[blk.0 as usize].insts.push(Inst {
            def: Some(ext),
            op: Op::Cast {
                op: CastOp::ZExt,
                from: cl.iv_ty.clone(),
                a: diff,
                to: Ty::Int(64),
            },
        });
        Val::Reg(ext)
    }
}

pub(super) fn emit_byte_len_i64(
    func: &mut Function,
    blk: BlockId,
    trips_i64: Val,
    elem_size: u64,
) -> Val {
    if elem_size == 1 {
        return trips_i64;
    }
    // M52 review: the multiplier is an element size in M50, but M52's nested
    // fills pass a whole row length (inner trip count times element size),
    // which need not be a power of two. Shifting by trailing_zeros() would
    // then under-count the bytes, so only powers of two use a shift.
    if !elem_size.is_power_of_two() {
        let r = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(Ty::Int(64));
        func.blocks[blk.0 as usize].insts.push(Inst {
            def: Some(r),
            op: Op::Bin {
                op: BinOp::Mul,
                ty: Ty::Int(64),
                a: trips_i64,
                b: Val::Int(u128::from(elem_size)),
            },
        });
        return Val::Reg(r);
    }
    let shift = elem_size.trailing_zeros();
    let r = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(Ty::Int(64));
    func.blocks[blk.0 as usize].insts.push(Inst {
        def: Some(r),
        op: Op::Bin {
            op: BinOp::Shl,
            ty: Ty::Int(64),
            a: trips_i64,
            b: Val::Int(u128::from(shift)),
        },
    });
    Val::Reg(r)
}

pub(super) fn prepare_replacement_block(
    func: &mut Function,
    pre: BlockId,
    cl: &CountedLoop,
) -> BlockId {
    match (&cl.form, &cl.trips) {
        (LoopForm::While { .. }, TripCount::Runtime) => {
            let cmp = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks[pre.0 as usize].insts.push(Inst {
                def: Some(cmp),
                op: Op::ICmp {
                    pred: cl.pred,
                    ty: cl.iv_ty.clone(),
                    a: cl.init.clone(),
                    b: cl.bound.clone(),
                },
            });
            let run_blk = BlockId(func.blocks.len() as u32);
            let name = fresh_name(
                func,
                &format!("{}.idiom", func.blocks[cl.header.0 as usize].name),
            );
            func.blocks.push(Block {
                name,
                insts: Vec::new(),
                term: Term::Br(cl.exit),
                weights: Vec::new(),
            });
            func.blocks[pre.0 as usize].term = Term::CondBr(Val::Reg(cmp), run_blk, cl.exit);
            run_blk
        }
        _ => {
            retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
            pre
        }
    }
}

fn lower_fill(
    func: &mut Function,
    pre: BlockId,
    cl: &CountedLoop,
    dst: ContigPtr,
    ty: Ty,
    val: Val,
    align: u64,
) -> bool {
    let Some(bits) = fill_bits(&ty, &val) else {
        return false;
    };
    let elem_size = dst.elem_size;

    if let Some(byte) = uniform_byte(bits, elem_size) {
        match cl.trips {
            TripCount::Const(0) => {
                retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
                return true;
            }
            TripCount::Const(n) => {
                let Some(len) = n.checked_mul(elem_size) else {
                    return false;
                };
                if len < 8 && byte != 0 {
                    return false;
                }
                let blk = prepare_replacement_block(func, pre, cl);
                let ptr = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
                if byte == 0 && len <= AGGREGATE_MAX {
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::MemZero {
                            ptr,
                            size: len,
                            align: align.max(1),
                            volatile: false,
                        },
                    });
                } else {
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::Call {
                            ret: Ty::Void,
                            ret_attrs: ArgAttrs::default(),
                            callee: Callee::Direct("llvm.memset.p0.i64".to_string()),
                            sig: None,
                            args: vec![
                                (Ty::Ptr, ArgAttrs::default(), ptr),
                                (Ty::Int(8), ArgAttrs::default(), Val::Int(u128::from(byte))),
                                (Ty::Int(64), ArgAttrs::default(), Val::Int(u128::from(len))),
                                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                            ],
                        },
                    });
                }
                return true;
            }
            TripCount::Runtime => {
                let blk = prepare_replacement_block(func, pre, cl);
                let ptr = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
                let trips = emit_trips_i64(func, blk, cl);
                let len = emit_byte_len_i64(func, blk, trips, elem_size);
                func.blocks[blk.0 as usize].insts.push(Inst {
                    def: None,
                    op: Op::Call {
                        ret: Ty::Void,
                        ret_attrs: ArgAttrs::default(),
                        callee: Callee::Direct("llvm.memset.p0.i64".to_string()),
                        sig: None,
                        args: vec![
                            (Ty::Ptr, ArgAttrs::default(), ptr),
                            (Ty::Int(8), ArgAttrs::default(), Val::Int(u128::from(byte))),
                            (Ty::Int(64), ArgAttrs::default(), len),
                            (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                        ],
                    },
                });
                return true;
            }
        }
    }

    if elem_size != 2 && elem_size != 4 {
        return false;
    }
    let c64: u64 = if elem_size == 2 {
        let v = bits & 0xffff;
        v | (v << 16) | (v << 32) | (v << 48)
    } else {
        let v = bits & 0xffff_ffff;
        v | (v << 32)
    };
    let elems_per_wide = 8 / elem_size;
    let wide_align = align.max(1);

    match cl.trips {
        TripCount::Const(n) => {
            if n < elems_per_wide * 2 {
                return false;
            }
            let wide_trips = n / elems_per_wide;
            let rem = n % elems_per_wide;
            if wide_trips <= 8 {
                let blk = prepare_replacement_block(func, pre, cl);
                let base_ptr = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
                for k in 0..wide_trips {
                    let p = if k == 0 {
                        base_ptr.clone()
                    } else {
                        let r = VReg(func.vreg_types.len() as u32);
                        func.vreg_types.push(Ty::Ptr);
                        func.blocks[blk.0 as usize].insts.push(Inst {
                            def: Some(r),
                            op: Op::PtrOff {
                                base: base_ptr.clone(),
                                offset: (k * 8) as i64,
                            },
                        });
                        Val::Reg(r)
                    };
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::Store {
                            ty: Ty::Int(64),
                            val: Val::Int(u128::from(c64)),
                            ptr: p,
                            align: wide_align,
                            volatile: false,
                            atomic: None,
                        },
                    });
                }
                for r_i in 0..rem {
                    let off = (wide_trips * 8 + r_i * elem_size) as i64;
                    let r = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(Ty::Ptr);
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: Some(r),
                        op: Op::PtrOff {
                            base: base_ptr.clone(),
                            offset: off,
                        },
                    });
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::Store {
                            ty: ty.clone(),
                            val: val.clone(),
                            ptr: Val::Reg(r),
                            align: wide_align,
                            volatile: false,
                            atomic: None,
                        },
                    });
                }
                return true;
            }

            let base_ptr = emit_start_ptr(func, pre, &dst.start, &cl.iv_ty);
            let wloop = BlockId(func.blocks.len() as u32);
            let wname = fresh_name(
                func,
                &format!("{}.wfill", func.blocks[cl.header.0 as usize].name),
            );
            let wtail = BlockId(func.blocks.len() as u32 + 1);
            let tname = fresh_name(
                func,
                &format!("{}.wtail", func.blocks[cl.header.0 as usize].name),
            );

            let wiv = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let wptr = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Ptr);
            let wnext = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let wcmp = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));

            let winsts = vec![
                Inst {
                    def: Some(wiv),
                    op: Op::Phi {
                        ty: Ty::Int(64),
                        incoming: vec![(Val::Int(0), pre), (Val::Reg(wnext), wloop)],
                    },
                },
                Inst {
                    def: Some(wptr),
                    op: Op::PtrIndex {
                        base: base_ptr.clone(),
                        index_ty: Ty::Int(64),
                        index: Val::Reg(wiv),
                        scale: 8,
                    },
                },
                Inst {
                    def: None,
                    op: Op::Store {
                        ty: Ty::Int(64),
                        val: Val::Int(u128::from(c64)),
                        ptr: Val::Reg(wptr),
                        align: wide_align,
                        volatile: false,
                        atomic: None,
                    },
                },
                Inst {
                    def: Some(wnext),
                    op: Op::Bin {
                        op: BinOp::Add,
                        ty: Ty::Int(64),
                        a: Val::Reg(wiv),
                        b: Val::Int(1),
                    },
                },
                Inst {
                    def: Some(wcmp),
                    op: Op::ICmp {
                        pred: "ult",
                        ty: Ty::Int(64),
                        a: Val::Reg(wnext),
                        b: Val::Int(u128::from(wide_trips)),
                    },
                },
            ];
            let loop_exit = if rem == 0 { cl.exit } else { wtail };
            func.blocks.push(Block {
                name: wname,
                insts: winsts,
                term: Term::CondBr(Val::Reg(wcmp), wloop, loop_exit),
                weights: Vec::new(),
            });
            if rem > 0 {
                let mut tinsts = Vec::new();
                for r_i in 0..rem {
                    let off = (wide_trips * 8 + r_i * elem_size) as i64;
                    let r = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(Ty::Ptr);
                    tinsts.push(Inst {
                        def: Some(r),
                        op: Op::PtrOff {
                            base: base_ptr.clone(),
                            offset: off,
                        },
                    });
                    tinsts.push(Inst {
                        def: None,
                        op: Op::Store {
                            ty: ty.clone(),
                            val: val.clone(),
                            ptr: Val::Reg(r),
                            align: wide_align,
                            volatile: false,
                            atomic: None,
                        },
                    });
                }
                func.blocks.push(Block {
                    name: tname,
                    insts: tinsts,
                    term: Term::Br(cl.exit),
                    weights: Vec::new(),
                });
            }
            retarget(&mut func.blocks[pre.0 as usize].term, cl.header, wloop);
            true
        }
        TripCount::Runtime => {
            let run_blk = prepare_replacement_block(func, pre, cl);
            let base_ptr = emit_start_ptr(func, run_blk, &dst.start, &cl.iv_ty);
            let trips = emit_trips_i64(func, run_blk, cl);
            let shift = elems_per_wide.trailing_zeros();

            let wtrips = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let has_wide = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks[run_blk.0 as usize].insts.push(Inst {
                def: Some(wtrips),
                op: Op::Bin {
                    op: BinOp::LShr,
                    ty: Ty::Int(64),
                    a: trips.clone(),
                    b: Val::Int(u128::from(shift)),
                },
            });
            func.blocks[run_blk.0 as usize].insts.push(Inst {
                def: Some(has_wide),
                op: Op::ICmp {
                    pred: "ne",
                    ty: Ty::Int(64),
                    a: Val::Reg(wtrips),
                    b: Val::Int(0),
                },
            });

            let wloop = BlockId(func.blocks.len() as u32);
            let wname = fresh_name(
                func,
                &format!("{}.wfill", func.blocks[cl.header.0 as usize].name),
            );
            let tail_chk = BlockId(func.blocks.len() as u32 + 1);
            let tcname = fresh_name(
                func,
                &format!("{}.wtchk", func.blocks[cl.header.0 as usize].name),
            );
            let tloop = BlockId(func.blocks.len() as u32 + 2);
            let tlname = fresh_name(
                func,
                &format!("{}.wtloop", func.blocks[cl.header.0 as usize].name),
            );

            func.blocks[run_blk.0 as usize].term =
                Term::CondBr(Val::Reg(has_wide), wloop, tail_chk);

            let wiv = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let wptr = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Ptr);
            let wnext = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let wcmp = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks.push(Block {
                name: wname,
                insts: vec![
                    Inst {
                        def: Some(wiv),
                        op: Op::Phi {
                            ty: Ty::Int(64),
                            incoming: vec![(Val::Int(0), run_blk), (Val::Reg(wnext), wloop)],
                        },
                    },
                    Inst {
                        def: Some(wptr),
                        op: Op::PtrIndex {
                            base: base_ptr.clone(),
                            index_ty: Ty::Int(64),
                            index: Val::Reg(wiv),
                            scale: 8,
                        },
                    },
                    Inst {
                        def: None,
                        op: Op::Store {
                            ty: Ty::Int(64),
                            val: Val::Int(u128::from(c64)),
                            ptr: Val::Reg(wptr),
                            align: wide_align,
                            volatile: false,
                            atomic: None,
                        },
                    },
                    Inst {
                        def: Some(wnext),
                        op: Op::Bin {
                            op: BinOp::Add,
                            ty: Ty::Int(64),
                            a: Val::Reg(wiv),
                            b: Val::Int(1),
                        },
                    },
                    Inst {
                        def: Some(wcmp),
                        op: Op::ICmp {
                            pred: "ult",
                            ty: Ty::Int(64),
                            a: Val::Reg(wnext),
                            b: Val::Reg(wtrips),
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(wcmp), wloop, tail_chk),
                weights: Vec::new(),
            });

            let start_idx = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let has_tail = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks.push(Block {
                name: tcname,
                insts: vec![
                    Inst {
                        def: Some(start_idx),
                        op: Op::Bin {
                            op: BinOp::Shl,
                            ty: Ty::Int(64),
                            a: Val::Reg(wtrips),
                            b: Val::Int(u128::from(shift)),
                        },
                    },
                    Inst {
                        def: Some(has_tail),
                        op: Op::ICmp {
                            pred: "ult",
                            ty: Ty::Int(64),
                            a: Val::Reg(start_idx),
                            b: trips.clone(),
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(has_tail), tloop, cl.exit),
                weights: Vec::new(),
            });

            let tiv = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let tptr = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Ptr);
            let tnext = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            let tcmp = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks.push(Block {
                name: tlname,
                insts: vec![
                    Inst {
                        def: Some(tiv),
                        op: Op::Phi {
                            ty: Ty::Int(64),
                            incoming: vec![
                                (Val::Reg(start_idx), tail_chk),
                                (Val::Reg(tnext), tloop),
                            ],
                        },
                    },
                    Inst {
                        def: Some(tptr),
                        op: Op::PtrIndex {
                            base: base_ptr,
                            index_ty: Ty::Int(64),
                            index: Val::Reg(tiv),
                            scale: elem_size as i64,
                        },
                    },
                    Inst {
                        def: None,
                        op: Op::Store {
                            ty,
                            val,
                            ptr: Val::Reg(tptr),
                            align: wide_align,
                            volatile: false,
                            atomic: None,
                        },
                    },
                    Inst {
                        def: Some(tnext),
                        op: Op::Bin {
                            op: BinOp::Add,
                            ty: Ty::Int(64),
                            a: Val::Reg(tiv),
                            b: Val::Int(1),
                        },
                    },
                    Inst {
                        def: Some(tcmp),
                        op: Op::ICmp {
                            pred: "ult",
                            ty: Ty::Int(64),
                            a: Val::Reg(tnext),
                            b: trips,
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(tcmp), tloop, cl.exit),
                weights: Vec::new(),
            });
            true
        }
    }
}

fn lower_copy(
    func: &mut Function,
    pre: BlockId,
    cl: &CountedLoop,
    dst: ContigPtr,
    src: ContigPtr,
    use_memmove: bool,
) -> bool {
    let elem_size = dst.elem_size;
    let intrin = if use_memmove {
        "llvm.memmove.p0.p0.i64"
    } else {
        "llvm.memcpy.p0.p0.i64"
    };
    match cl.trips {
        TripCount::Const(0) => {
            retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
            true
        }
        TripCount::Const(n) => {
            let Some(len) = n.checked_mul(elem_size) else {
                return false;
            };
            let blk = prepare_replacement_block(func, pre, cl);
            let dp = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            let sp = emit_start_ptr(func, blk, &src.start, &cl.iv_ty);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: None,
                op: Op::Call {
                    ret: Ty::Void,
                    ret_attrs: ArgAttrs::default(),
                    callee: Callee::Direct(intrin.to_string()),
                    sig: None,
                    args: vec![
                        (Ty::Ptr, ArgAttrs::default(), dp),
                        (Ty::Ptr, ArgAttrs::default(), sp),
                        (Ty::Int(64), ArgAttrs::default(), Val::Int(u128::from(len))),
                        (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                    ],
                },
            });
            true
        }
        TripCount::Runtime => {
            let blk = prepare_replacement_block(func, pre, cl);
            let dp = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            let sp = emit_start_ptr(func, blk, &src.start, &cl.iv_ty);
            let trips = emit_trips_i64(func, blk, cl);
            let len = emit_byte_len_i64(func, blk, trips, elem_size);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: None,
                op: Op::Call {
                    ret: Ty::Void,
                    ret_attrs: ArgAttrs::default(),
                    callee: Callee::Direct(intrin.to_string()),
                    sig: None,
                    args: vec![
                        (Ty::Ptr, ArgAttrs::default(), dp),
                        (Ty::Ptr, ArgAttrs::default(), sp),
                        (Ty::Int(64), ArgAttrs::default(), len),
                        (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                    ],
                },
            });
            true
        }
    }
}

/// Ensure every memory intrinsic introduced by `loop_idiom` has a matching
/// declaration in `module.funcs` so printed BIR remains valid LLVM IR.
pub(super) fn ensure_intrinsic_decls(module: &mut Module) {
    let mut declared: FastSet<String> = module.funcs.iter().map(|f| f.name.clone()).collect();
    let mut needed: Vec<String> = Vec::new();
    for func in &module.funcs {
        for blk in &func.blocks {
            for inst in &blk.insts {
                if let Op::Call {
                    callee: Callee::Direct(name),
                    ..
                } = &inst.op
                {
                    if matches!(
                        name.as_str(),
                        "llvm.memset.p0.i64"
                            | "llvm.memcpy.p0.p0.i64"
                            | "llvm.memmove.p0.p0.i64"
                            | "llvm.hcc.memfill64.p0.i64"
                            | "llvm.hcc.memfill128.p0.i64"
                    ) && declared.insert(name.clone())
                    {
                        needed.push(name.clone());
                    }
                }
            }
        }
    }
    for name in needed {
        let param_tys = match name.as_str() {
            "llvm.memset.p0.i64" => vec![Ty::Ptr, Ty::Int(8), Ty::Int(64), Ty::Int(1)],
            "llvm.hcc.memfill64.p0.i64" => vec![Ty::Ptr, Ty::Int(64), Ty::Int(64), Ty::Int(1)],
            "llvm.hcc.memfill128.p0.i64" => {
                vec![Ty::Ptr, Ty::Int(64), Ty::Int(64), Ty::Int(64), Ty::Int(1)]
            }
            _ => vec![Ty::Ptr, Ty::Ptr, Ty::Int(64), Ty::Int(1)],
        };
        let params = param_tys
            .iter()
            .enumerate()
            .map(|(i, ty)| Param {
                ty: ty.clone(),
                attrs: ArgAttrs::default(),
                reg: VReg(i as u32),
            })
            .collect();
        module.funcs.push(Function {
            name,
            linkage: Linkage::External,
            visibility: Visibility::Default,
            ret: Ty::Void,
            ret_attrs: ArgAttrs::default(),
            params,
            variadic: false,
            attrs: Vec::new(),
            section: None,
            blocks: Vec::new(),
            vreg_types: param_tys,
        });
    }
}
