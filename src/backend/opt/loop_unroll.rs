//! Loop unrolling (M50, -O2): full unrolling for small constant-trip
//! loops and 4x partial unrolling for compact counted loops.
//!
//! - **Full unrolling:** single-exit, call-free counted loops with
//!   constant trip count 1 <= N <= 16 and N * body_insts <= 128.
//! - **4x partial unrolling:** compact, call-free counted loops
//!   (body_insts <= 48, provably non-wrapping step +/-1):
//!   - Constant trip count N >= 8 divisible by 4: 4x unrolled directly
//!     with zero epilogue (supports live-out reduction phis).
//!   - Runtime or non-multiple trip count (no live-out loop values):
//!     4x unrolled main loop guarded by overflow-safe unsigned main_bound,
//!     followed by the original scalar loop as a 0..3 epilogue.
//! - Bounded by a per-function instruction-growth cap (+50%, clamped to
//!   [256, 1024] added instructions).
//!
//! Strictly gated on Passes::loop_unroll (-O2 only).

use std::collections::HashSet;

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{dominators, for_each_op_use, for_each_term_use, predecessors};
use super::constfold::{rewrite_op_once, rewrite_term_once};
use super::licm::{ensure_preheader, fresh_name, natural_loops, retarget, Loop};
use super::loop_idiom::{analyze_counted_loop, has_outside_uses, CountedLoop, LoopForm, TripCount};

const MAX_FULL_TRIPS: u64 = 16;
const MAX_FULL_INSTS: usize = 128;
const MAX_PARTIAL_BODY_INSTS: usize = 48;
const UNROLL_FACTOR: usize = 4;

/// Run loop unrolling on func. keep holds address-taken block names.
/// Returns whether anything changed.
#[allow(dead_code)]
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    run_with(func, keep, false)
}

/// Run loop unrolling with optional M54 `unroll_iv_o2` indexed displacement
/// folding and direct IV step emission.
pub fn run_with(func: &mut Function, keep: &HashSet<String>, unroll_iv_o2: bool) -> bool {
    let orig_insts: usize = func.blocks.iter().map(|b| b.insts.len()).sum();
    let max_added = (orig_insts / 2).clamp(256, 1024);
    let mut added_insts = 0usize;
    let mut done_headers: FastSet<BlockId> = FastSet::default();
    let mut changed = false;

    loop {
        if added_insts >= max_added {
            break;
        }
        let preds = predecessors(func);
        let idom = dominators(func, &preds);
        let mut loops = natural_loops(func, &preds, &idom);
        if loops.is_empty() {
            break;
        }
        loops.sort_by_key(|l| (l.blocks.len(), l.header.0));
        let mut did_one = false;
        for lp in &loops {
            if done_headers.contains(&lp.header) {
                continue;
            }
            if lp
                .blocks
                .iter()
                .any(|b| keep.contains(&func.blocks[b.0 as usize].name))
            {
                done_headers.insert(lp.header);
                continue;
            }
            let Some(cl) = analyze_counted_loop(func, lp, &preds) else {
                done_headers.insert(lp.header);
                continue;
            };
            if !loop_is_unroll_safe(func, lp) {
                done_headers.insert(lp.header);
                continue;
            }

            let body_insts = count_body_insts(func, &cl);
            if body_insts == 0 {
                done_headers.insert(lp.header);
                continue;
            }

            // 1. Try full unrolling for small constant-trip loops.
            if let TripCount::Const(n) = cl.trips {
                if (1..=MAX_FULL_TRIPS).contains(&n) {
                    let est = (n as usize).saturating_mul(body_insts);
                    let delta = est.saturating_sub(body_insts);
                    if est <= MAX_FULL_INSTS
                        && added_insts + delta <= max_added
                        && full_unroll(func, lp, &cl, n as usize)
                    {
                        added_insts += delta;
                        done_headers.insert(lp.header);
                        changed = true;
                        did_one = true;
                        break;
                    }
                }
            }

            // 2. Try 4x partial unrolling for compact loops.
            if body_insts <= MAX_PARTIAL_BODY_INSTS {
                let delta = (UNROLL_FACTOR - 1) * body_insts + 8;
                if added_insts + delta <= max_added {
                    match cl.trips {
                        TripCount::Const(n) if n >= 8 && n % (UNROLL_FACTOR as u64) == 0 => {
                            if partial_unroll_exact(func, lp, &cl, unroll_iv_o2) {
                                added_insts += delta;
                                done_headers.insert(lp.header);
                                changed = true;
                                did_one = true;
                                break;
                            }
                        }
                        TripCount::Const(n) if n >= 8 => {
                            if let Some(new_hdr) = partial_unroll_with_epilogue(func, lp, &cl) {
                                added_insts += delta + body_insts;
                                done_headers.insert(lp.header);
                                done_headers.insert(new_hdr);
                                changed = true;
                                did_one = true;
                                break;
                            }
                        }
                        TripCount::Runtime => {
                            if let Some(new_hdr) = partial_unroll_with_epilogue(func, lp, &cl) {
                                added_insts += delta + body_insts;
                                done_headers.insert(lp.header);
                                done_headers.insert(new_hdr);
                                changed = true;
                                did_one = true;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }

            done_headers.insert(lp.header);
        }
        if !did_one {
            break;
        }
    }
    changed
}

fn loop_is_unroll_safe(func: &Function, lp: &Loop) -> bool {
    for &b in &lp.blocks {
        let blk = &func.blocks[b.0 as usize];
        if matches!(blk.term, Term::IndirectBr { .. }) {
            return false;
        }
        for inst in &blk.insts {
            match &inst.op {
                Op::Call { .. }
                | Op::Alloca { .. }
                | Op::AtomicRmw { .. }
                | Op::CmpXchg { .. }
                | Op::Fence { .. } => return false,
                Op::Load { volatile: true, .. }
                | Op::Load {
                    atomic: Some(_), ..
                }
                | Op::Store { volatile: true, .. }
                | Op::Store {
                    atomic: Some(_), ..
                }
                | Op::MemZero { volatile: true, .. } => return false,
                _ => {}
            }
        }
    }
    true
}

struct PhiInfo {
    def: VReg,
    ty: Ty,
    init: Val,
    back: Val,
}

fn extract_header_phis(func: &Function, cl: &CountedLoop, pre: BlockId) -> Option<Vec<PhiInfo>> {
    let mut out = Vec::new();
    for inst in &func.blocks[cl.header.0 as usize].insts {
        let Op::Phi { ty, incoming } = &inst.op else {
            break;
        };
        let def = inst.def?;
        let (init, _) = incoming.iter().find(|(_, b)| *b == pre)?;
        let (back, _) = incoming.iter().find(|(_, b)| *b == cl.latch)?;
        out.push(PhiInfo {
            def,
            ty: ty.clone(),
            init: init.clone(),
            back: back.clone(),
        });
    }
    Some(out)
}

fn clone_body_iter(
    func: &mut Function,
    body_insts: &[Inst],
    iter_map: &mut FastMap<VReg, Val>,
    out: &mut Vec<Inst>,
) {
    for inst in body_insts {
        let mut op = inst.op.clone();
        rewrite_op_once(&mut op, iter_map);
        let new_def = inst.def.map(|d| {
            let ty = func.vreg_types[d.0 as usize].clone();
            let nr = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(ty);
            iter_map.insert(d, Val::Reg(nr));
            nr
        });
        out.push(Inst { def: new_def, op });
    }
}

fn rewrite_outside_uses(func: &mut Function, lp: &Loop, subst: &FastMap<VReg, Val>) {
    if subst.is_empty() {
        return;
    }
    for (bi, block) in func.blocks.iter_mut().enumerate() {
        if lp.blocks.contains(&BlockId(bi as u32)) {
            continue;
        }
        for inst in &mut block.insts {
            rewrite_op_once(&mut inst.op, subst);
        }
        rewrite_term_once(&mut block.term, subst);
    }
}

fn map_val(v: &Val, map: &FastMap<VReg, Val>) -> Val {
    match v {
        Val::Reg(r) => map.get(r).cloned().unwrap_or_else(|| v.clone()),
        _ => v.clone(),
    }
}

/// Full unrolling for constant trip count 1 <= n <= 16.
fn full_unroll(func: &mut Function, lp: &Loop, cl: &CountedLoop, n: usize) -> bool {
    let Some((pre, _)) = ensure_preheader(func, lp) else {
        return false;
    };
    let Some(phis) = extract_header_phis(func, cl, pre) else {
        return false;
    };

    let keep_cmp = cmp_has_data_uses(func, lp, cl);
    let body_insts = collect_body_insts(func, cl, false, keep_cmp);

    let mut cur_phi: FastMap<VReg, Val> = FastMap::default();
    for p in &phis {
        cur_phi.insert(p.def, p.init.clone());
    }

    let mut unrolled: Vec<Inst> = Vec::with_capacity(n * body_insts.len());
    let mut last_iter_map: FastMap<VReg, Val> = FastMap::default();

    for _ in 0..n {
        let mut iter_map = cur_phi.clone();
        clone_body_iter(func, &body_insts, &mut iter_map, &mut unrolled);
        for p in &phis {
            let next_v = map_val(&p.back, &iter_map);
            cur_phi.insert(p.def, next_v);
        }
        last_iter_map = iter_map;
    }

    // Build substitution for outside uses.
    let mut outside_subst: FastMap<VReg, Val> = FastMap::default();
    match &cl.form {
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => {
            for (k, v) in &last_iter_map {
                outside_subst.insert(*k, v.clone());
            }
        }
        LoopForm::While { .. } => {
            for (k, v) in &cur_phi {
                outside_subst.insert(*k, v.clone());
            }
            // In While form, the exit compare was false on the exiting
            // header check, so if anything outside used cmp_reg, it's 0
            // (or 1 if inverted). Keep it safe by replacing header's
            // exit compare with a fresh evaluation on final cur_phi.
            let final_cmp_inst = func.blocks[cl.header.0 as usize]
                .insts
                .iter()
                .find(|i| i.def == Some(cl.cmp_reg))
                .cloned();
            if let Some(mut ci) = final_cmp_inst {
                rewrite_op_once(&mut ci.op, &cur_phi);
                let nr = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(Ty::Int(1));
                ci.def = Some(nr);
                unrolled.push(ci);
                outside_subst.insert(cl.cmp_reg, Val::Reg(nr));
            }
        }
    }

    rewrite_outside_uses(func, lp, &outside_subst);
    if matches!(cl.form, LoopForm::RotatedTwoBlock { .. }) {
        for inst in &mut func.blocks[cl.exit.0 as usize].insts {
            let Op::Phi { incoming, .. } = &mut inst.op else {
                break;
            };
            for (_, blk) in incoming.iter_mut() {
                if *blk == cl.latch {
                    *blk = cl.header;
                }
            }
        }
    }

    let hblk = &mut func.blocks[cl.header.0 as usize];
    hblk.insts = unrolled;
    hblk.term = Term::Br(cl.exit);
    for &b in &lp.blocks {
        if b != cl.header {
            func.blocks[b.0 as usize].insts.clear();
            func.blocks[b.0 as usize].term = Term::Unreachable;
        }
    }
    true
}

/// Whether `sext(iv + iter * step) == sext(iv) + iter * step` holds for all
/// unrolled iterations of `cl`. Always true for 64-bit IVs and for signed
/// counted loops (whose trip count is provably non-wrapping); for unsigned
/// narrow IVs with constant init and constant trip count, check that the
/// signed range does not cross the sign boundary.
fn iv_ptr_index_safe(cl: &CountedLoop) -> bool {
    if cl.iv_bits >= 64 || matches!(cl.pred, "slt" | "sle" | "sgt" | "sge") {
        return true;
    }
    if let (TripCount::Const(n), Val::Int(init_bits)) = (&cl.trips, &cl.init) {
        if *n == 0 || cl.iv_bits == 0 || cl.iv_bits > 64 {
            return false;
        }
        let shift = 64 - cl.iv_bits;
        let init_s = ((*init_bits as u64) << shift) as i64 >> shift;
        let span = ((*n - 1) as i128) * (cl.step as i128);
        let end_s = (init_s as i128) + span;
        let min_s = -(1i128 << (cl.iv_bits - 1));
        let max_s = (1i128 << (cl.iv_bits - 1)) - 1;
        return end_s >= min_s && end_s <= max_s;
    }
    false
}

/// 4x partial unrolling when constant trip count is an exact multiple of 4.
/// Zero epilogue needed; preserves live-out values (including reductions).
fn partial_unroll_exact(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    unroll_iv_o2: bool,
) -> bool {
    let Some((pre, _)) = ensure_preheader(func, lp) else {
        return false;
    };
    let Some(phis) = extract_header_phis(func, cl, pre) else {
        return false;
    };

    let keep_cmp = cmp_has_data_uses(func, lp, cl);
    let body_insts = collect_body_insts(func, cl, false, keep_cmp);

    let mut cur_phi: FastMap<VReg, Val> = FastMap::default();
    for p in &phis {
        cur_phi.insert(p.def, Val::Reg(p.def));
    }

    let mut unrolled: Vec<Inst> = Vec::with_capacity(UNROLL_FACTOR * body_insts.len());
    let mut last_iter_map: FastMap<VReg, Val> = FastMap::default();
    let iv_back_reg = phis
        .iter()
        .find(|p| p.def == cl.iv)
        .and_then(|p| match p.back {
            Val::Reg(r) => Some(r),
            _ => None,
        });
    let ptr_idx_safe = unroll_iv_o2 && iv_ptr_index_safe(cl);
    let mut iter0_ptr_idx: FastMap<(Val, Ty, i64), VReg> = FastMap::default();

    for iter in 0..UNROLL_FACTOR {
        let mut iter_map = cur_phi.clone();
        // On iter < 3 in Rotated form, skip cloning the loop exit compare
        // since it is only tested after the 4th copy.
        let slice: Vec<Inst> = if !keep_cmp
            && matches!(
                cl.form,
                LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. }
            )
            && iter + 1 < UNROLL_FACTOR
        {
            body_insts
                .iter()
                .filter(|i| i.def != Some(cl.cmp_reg))
                .cloned()
                .collect()
        } else {
            body_insts.clone()
        };
        if !unroll_iv_o2 {
            clone_body_iter(func, &slice, &mut iter_map, &mut unrolled);
        } else {
            let iv_mask = if cl.iv_bits >= 128 {
                u128::MAX
            } else {
                (1u128 << cl.iv_bits) - 1
            };
            for inst in &slice {
                // M54 (unroll_iv_o2): fold PtrIndex(base, iv + iter*step, scale)
                // into PtrOff(PtrIndex(base, iv, scale), iter*step*scale), reusing
                // the iter == 0 PtrIndex when the mapped base matches.
                if iter > 0 && ptr_idx_safe {
                    if let Op::PtrIndex {
                        base,
                        index_ty,
                        index: Val::Reg(ir),
                        scale,
                    } = &inst.op
                    {
                        if *ir == cl.iv && *index_ty == cl.iv_ty {
                            if let Some(disp) = (iter as i64)
                                .checked_mul(cl.step)
                                .and_then(|k| k.checked_mul(*scale))
                                .filter(|d| i32::try_from(*d).is_ok())
                            {
                                let base_mapped = map_val(base, &iter_map);
                                let key = (base_mapped.clone(), index_ty.clone(), *scale);
                                let p_reg = if let Some(&existing) = iter0_ptr_idx.get(&key) {
                                    existing
                                } else {
                                    let pr = VReg(func.vreg_types.len() as u32);
                                    func.vreg_types.push(Ty::Ptr);
                                    unrolled.push(Inst {
                                        def: Some(pr),
                                        op: Op::PtrIndex {
                                            base: base_mapped,
                                            index_ty: index_ty.clone(),
                                            index: Val::Reg(cl.iv),
                                            scale: *scale,
                                        },
                                    });
                                    iter0_ptr_idx.insert(key, pr);
                                    pr
                                };
                                if let Some(d) = inst.def {
                                    let ty = func.vreg_types[d.0 as usize].clone();
                                    let nr = VReg(func.vreg_types.len() as u32);
                                    func.vreg_types.push(ty);
                                    iter_map.insert(d, Val::Reg(nr));
                                    unrolled.push(Inst {
                                        def: Some(nr),
                                        op: Op::PtrOff {
                                            base: Val::Reg(p_reg),
                                            offset: disp,
                                        },
                                    });
                                }
                                continue;
                            }
                        }
                    }
                }
                // Direct iv + (iter+1)*step instead of chained iv_{iter} + step.
                if iter > 0 && inst.def.is_some() && inst.def == iv_back_reg {
                    if let Op::Bin {
                        op: BinOp::Add, ty, ..
                    } = &inst.op
                    {
                        if *ty == cl.iv_ty {
                            let d = inst.def.expect("checked");
                            let nr = VReg(func.vreg_types.len() as u32);
                            func.vreg_types.push(ty.clone());
                            iter_map.insert(d, Val::Reg(nr));
                            let total_step =
                                (((iter as i64 + 1) * cl.step) as i128 as u128) & iv_mask;
                            unrolled.push(Inst {
                                def: Some(nr),
                                op: Op::Bin {
                                    op: BinOp::Add,
                                    ty: ty.clone(),
                                    a: Val::Reg(cl.iv),
                                    b: Val::Int(total_step),
                                },
                            });
                            continue;
                        }
                    }
                }
                let mut op = inst.op.clone();
                rewrite_op_once(&mut op, &iter_map);
                let new_def = inst.def.map(|d| {
                    let ty = func.vreg_types[d.0 as usize].clone();
                    let nr = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(ty);
                    iter_map.insert(d, Val::Reg(nr));
                    nr
                });
                if iter == 0 && ptr_idx_safe {
                    if let (
                        Some(nr),
                        Op::PtrIndex {
                            base,
                            index_ty,
                            index: Val::Reg(ir),
                            scale,
                        },
                    ) = (new_def, &op)
                    {
                        if *ir == cl.iv && *index_ty == cl.iv_ty {
                            iter0_ptr_idx
                                .entry((base.clone(), index_ty.clone(), *scale))
                                .or_insert(nr);
                        }
                    }
                }
                unrolled.push(Inst { def: new_def, op });
            }
        }
        for p in &phis {
            let next_v = map_val(&p.back, &iter_map);
            cur_phi.insert(p.def, next_v);
        }
        last_iter_map = iter_map;
    }

    let new_back_blk = match &cl.form {
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => cl.header,
        LoopForm::While { chain } => chain[0],
    };
    let mut header_phis: Vec<Inst> = Vec::with_capacity(phis.len());
    for p in &phis {
        header_phis.push(Inst {
            def: Some(p.def),
            op: Op::Phi {
                ty: p.ty.clone(),
                incoming: vec![
                    (p.init.clone(), pre),
                    (cur_phi[&p.def].clone(), new_back_blk),
                ],
            },
        });
    }

    match &cl.form {
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => {
            let mut outside_subst: FastMap<VReg, Val> = FastMap::default();
            for (k, v) in &last_iter_map {
                outside_subst.insert(*k, v.clone());
            }
            rewrite_outside_uses(func, lp, &outside_subst);
            if cl.latch != cl.header {
                for inst in &mut func.blocks[cl.exit.0 as usize].insts {
                    let Op::Phi { incoming, .. } = &mut inst.op else {
                        break;
                    };
                    for (_, blk) in incoming.iter_mut() {
                        if *blk == cl.latch {
                            *blk = cl.header;
                        }
                    }
                }
            }

            let new_cmp = match last_iter_map.get(&cl.cmp_reg) {
                Some(Val::Reg(r)) => *r,
                _ => return false,
            };
            let orig_term = func.blocks[cl.latch.0 as usize].term.clone();
            let hblk = &mut func.blocks[cl.header.0 as usize];
            header_phis.extend(unrolled);
            hblk.insts = header_phis;
            hblk.term = orig_term;
            if let Term::CondBr(ref mut cond, _, _) = hblk.term {
                *cond = Val::Reg(new_cmp);
            }
            if cl.latch != cl.header {
                func.blocks[cl.latch.0 as usize].insts.clear();
                func.blocks[cl.latch.0 as usize].term = Term::Unreachable;
            }
        }
        LoopForm::While { chain } => {
            let body = chain[0];
            let cmp_inst = func.blocks[cl.header.0 as usize]
                .insts
                .iter()
                .find(|i| i.def == Some(cl.cmp_reg))
                .cloned();
            header_phis.extend(cmp_inst);
            func.blocks[cl.header.0 as usize].insts = header_phis;
            func.blocks[body.0 as usize].insts = unrolled;
            func.blocks[body.0 as usize].term = Term::Br(cl.header);
            for &b in &chain[1..] {
                func.blocks[b.0 as usize].insts.clear();
                func.blocks[b.0 as usize].term = Term::Unreachable;
            }
        }
    }
    true
}

/// 4x partial unrolling with an overflow-safe unsigned main_bound and the
/// original scalar loop as the 0..3 epilogue. Returns the new main loop's
/// header BlockId on success.
fn partial_unroll_with_epilogue(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
) -> Option<BlockId> {
    // Only handle predicates where diff = bound - init (step +1) or
    // init - bound (step -1) is the exact unsigned trip count.
    let ok_pred = if cl.step == 1 {
        matches!(cl.pred, "slt" | "ult" | "ne")
    } else {
        matches!(cl.pred, "sgt" | "ugt" | "ne")
    };
    if !ok_pred {
        return None;
    }
    if has_outside_uses(func, lp) {
        return None;
    }
    let exit_has_loop_phi = func.blocks[cl.exit.0 as usize].insts.iter().any(|i| {
        matches!(&i.op, Op::Phi { incoming, .. } if incoming.iter().any(|(_, b)| lp.blocks.contains(b)))
    });
    if exit_has_loop_phi {
        return None;
    }

    let (pre, _) = ensure_preheader(func, lp)?;
    let phis = extract_header_phis(func, cl, pre)?;

    let keep_cmp = cmp_has_data_uses(func, lp, cl);
    let body_insts = collect_body_insts(func, cl, !keep_cmp, keep_cmp);

    let hname = func.blocks[cl.header.0 as usize].name.clone();

    // For While form, guard entry with init <pred> bound so diff is non-negative.
    let pre_run = match &cl.form {
        LoopForm::While { .. } => {
            let guard_cmp = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks[pre.0 as usize].insts.push(Inst {
                def: Some(guard_cmp),
                op: Op::ICmp {
                    pred: cl.pred,
                    ty: cl.iv_ty.clone(),
                    a: cl.init.clone(),
                    b: cl.bound.clone(),
                },
            });
            let pr = BlockId(func.blocks.len() as u32);
            let pr_name = fresh_name(func, &format!("{hname}.unr.pre"));
            func.blocks.push(Block {
                name: pr_name,
                insts: Vec::new(),
                term: Term::Unreachable,
                weights: Vec::new(),
            });
            func.blocks[pre.0 as usize].term = Term::CondBr(Val::Reg(guard_cmp), pr, cl.exit);
            pr
        }
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => pre,
    };

    // Allocate main_header and epi_guard blocks.
    let main_hdr = BlockId(func.blocks.len() as u32);
    let mh_name = fresh_name(func, &format!("{hname}.unr4"));
    let epi_guard = BlockId(func.blocks.len() as u32 + 1);
    let eg_name = fresh_name(func, &format!("{hname}.epi.chk"));

    // In pre_run: compute diff, rem = diff & 3, main_bound = bound -/+ rem,
    // has_main = init != main_bound.
    let diff = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(cl.iv_ty.clone());
    let rem = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(cl.iv_ty.clone());
    let main_bound = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(cl.iv_ty.clone());
    let has_main = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(Ty::Int(1));

    let (diff_a, diff_b, mb_op) = if cl.step == 1 {
        (cl.bound.clone(), cl.init.clone(), BinOp::Sub)
    } else {
        (cl.init.clone(), cl.bound.clone(), BinOp::Add)
    };
    {
        let pblk = &mut func.blocks[pre_run.0 as usize];
        pblk.insts.push(Inst {
            def: Some(diff),
            op: Op::Bin {
                op: BinOp::Sub,
                ty: cl.iv_ty.clone(),
                a: diff_a,
                b: diff_b,
            },
        });
        pblk.insts.push(Inst {
            def: Some(rem),
            op: Op::Bin {
                op: BinOp::And,
                ty: cl.iv_ty.clone(),
                a: Val::Reg(diff),
                b: Val::Int(3),
            },
        });
        pblk.insts.push(Inst {
            def: Some(main_bound),
            op: Op::Bin {
                op: mb_op,
                ty: cl.iv_ty.clone(),
                a: cl.bound.clone(),
                b: Val::Reg(rem),
            },
        });
        pblk.insts.push(Inst {
            def: Some(has_main),
            op: Op::ICmp {
                pred: "ne",
                ty: cl.iv_ty.clone(),
                a: cl.init.clone(),
                b: Val::Reg(main_bound),
            },
        });
        pblk.term = Term::CondBr(Val::Reg(has_main), main_hdr, epi_guard);
    }

    // Build main_header: fresh phis + 4 cloned iterations + cmp(next_iv_3 != main_bound).
    let mut main_phi_regs: Vec<VReg> = Vec::with_capacity(phis.len());
    let mut cur_phi: FastMap<VReg, Val> = FastMap::default();
    for p in &phis {
        let mr = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(p.ty.clone());
        main_phi_regs.push(mr);
        cur_phi.insert(p.def, Val::Reg(mr));
    }

    let mut main_body: Vec<Inst> = Vec::with_capacity(UNROLL_FACTOR * body_insts.len() + 1);
    for _ in 0..UNROLL_FACTOR {
        let mut iter_map = cur_phi.clone();
        clone_body_iter(func, &body_insts, &mut iter_map, &mut main_body);
        for p in &phis {
            let next_v = map_val(&p.back, &iter_map);
            cur_phi.insert(p.def, next_v);
        }
    }

    let main_iv_next = cur_phi[&cl.iv].clone();
    let main_cmp = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(Ty::Int(1));
    main_body.push(Inst {
        def: Some(main_cmp),
        op: Op::ICmp {
            pred: "ne",
            ty: cl.iv_ty.clone(),
            a: main_iv_next,
            b: Val::Reg(main_bound),
        },
    });

    let mut main_insts: Vec<Inst> = Vec::with_capacity(phis.len() + main_body.len());
    for (p, &mr) in phis.iter().zip(&main_phi_regs) {
        main_insts.push(Inst {
            def: Some(mr),
            op: Op::Phi {
                ty: p.ty.clone(),
                incoming: vec![
                    (p.init.clone(), pre_run),
                    (cur_phi[&p.def].clone(), main_hdr),
                ],
            },
        });
    }
    main_insts.extend(main_body);

    func.blocks.push(Block {
        name: mh_name,
        insts: main_insts,
        term: Term::CondBr(Val::Reg(main_cmp), main_hdr, epi_guard),
        weights: Vec::new(),
    });

    // Build epi_guard: merges (init, pre_run) and (post_main, main_hdr),
    // then branches to cl.header if ep_iv != bound else cl.exit.
    let mut epi_phi_regs: FastMap<VReg, VReg> = FastMap::default();
    let mut epi_insts: Vec<Inst> = Vec::with_capacity(phis.len() + 1);
    for p in &phis {
        let er = VReg(func.vreg_types.len() as u32);
        func.vreg_types.push(p.ty.clone());
        epi_phi_regs.insert(p.def, er);
        epi_insts.push(Inst {
            def: Some(er),
            op: Op::Phi {
                ty: p.ty.clone(),
                incoming: vec![
                    (p.init.clone(), pre_run),
                    (cur_phi[&p.def].clone(), main_hdr),
                ],
            },
        });
    }
    let epi_iv = epi_phi_regs[&cl.iv];
    let has_epi = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(Ty::Int(1));
    epi_insts.push(Inst {
        def: Some(has_epi),
        op: Op::ICmp {
            pred: "ne",
            ty: cl.iv_ty.clone(),
            a: Val::Reg(epi_iv),
            b: cl.bound.clone(),
        },
    });
    func.blocks.push(Block {
        name: eg_name,
        insts: epi_insts,
        term: Term::CondBr(Val::Reg(has_epi), cl.header, cl.exit),
        weights: Vec::new(),
    });

    // Retarget original scalar loop's header phis from pre -> epi_guard.
    for inst in &mut func.blocks[cl.header.0 as usize].insts {
        let Some(def) = inst.def else { break };
        let Op::Phi { incoming, .. } = &mut inst.op else {
            break;
        };
        if let Some(&er) = epi_phi_regs.get(&def) {
            for (v, b) in incoming.iter_mut() {
                if *b == pre {
                    *v = Val::Reg(er);
                    *b = epi_guard;
                }
            }
        }
    }

    // Also update pre's branch weights if any (pre -> main_hdr/epi_guard).
    let _ = retarget;
    Some(main_hdr)
}

fn count_body_insts(func: &Function, cl: &CountedLoop) -> usize {
    match &cl.form {
        LoopForm::Rotated => func.blocks[cl.header.0 as usize]
            .insts
            .iter()
            .filter(|i| !matches!(i.op, Op::Phi { .. }))
            .count(),
        LoopForm::RotatedTwoBlock { latch } => {
            func.blocks[cl.header.0 as usize]
                .insts
                .iter()
                .filter(|i| !matches!(i.op, Op::Phi { .. }))
                .count()
                + func.blocks[latch.0 as usize].insts.len()
        }
        LoopForm::While { chain } => chain
            .iter()
            .map(|b| func.blocks[b.0 as usize].insts.len())
            .sum(),
    }
}

/// True when `cl.cmp_reg` is consumed by any instruction inside the loop
/// (or any terminator other than the loop's own exit branch).
fn cmp_has_data_uses(func: &Function, lp: &Loop, cl: &CountedLoop) -> bool {
    let exit_br_blk = match &cl.form {
        LoopForm::While { .. } => cl.header,
        LoopForm::Rotated | LoopForm::RotatedTwoBlock { .. } => cl.latch,
    };
    let mut used = false;
    for &b in &lp.blocks {
        let blk = &func.blocks[b.0 as usize];
        for inst in &blk.insts {
            for_each_op_use(&inst.op, &mut |v| {
                if *v == Val::Reg(cl.cmp_reg) {
                    used = true;
                }
            });
            if used {
                return true;
            }
        }
        if b != exit_br_blk {
            for_each_term_use(&blk.term, &mut |v| {
                if *v == Val::Reg(cl.cmp_reg) {
                    used = true;
                }
            });
            if used {
                return true;
            }
        }
    }
    false
}

fn collect_body_insts(
    func: &Function,
    cl: &CountedLoop,
    skip_cmp: bool,
    include_while_cmp: bool,
) -> Vec<Inst> {
    let mut out = Vec::new();
    let keep =
        |i: &Inst| !matches!(i.op, Op::Phi { .. }) && (!skip_cmp || i.def != Some(cl.cmp_reg));
    match &cl.form {
        LoopForm::Rotated => {
            out.extend(
                func.blocks[cl.header.0 as usize]
                    .insts
                    .iter()
                    .filter(|i| keep(i))
                    .cloned(),
            );
        }
        LoopForm::RotatedTwoBlock { latch } => {
            out.extend(
                func.blocks[cl.header.0 as usize]
                    .insts
                    .iter()
                    .filter(|i| keep(i))
                    .cloned(),
            );
            out.extend(
                func.blocks[latch.0 as usize]
                    .insts
                    .iter()
                    .filter(|i| keep(i))
                    .cloned(),
            );
        }
        LoopForm::While { chain } => {
            if include_while_cmp {
                if let Some(ci) = func.blocks[cl.header.0 as usize]
                    .insts
                    .iter()
                    .find(|i| i.def == Some(cl.cmp_reg))
                {
                    out.push(ci.clone());
                }
            }
            for &b in chain {
                out.extend(
                    func.blocks[b.0 as usize]
                        .insts
                        .iter()
                        .filter(|i| keep(i))
                        .cloned(),
                );
            }
        }
    }
    out
}
