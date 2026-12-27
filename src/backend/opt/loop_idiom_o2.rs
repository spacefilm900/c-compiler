//! M52 `-O2` nested/conditional fill & copy idiom + SSE2 wide fills
//! (`Passes::fill_nest_o2`).
//!
//! Strictly gated on `Passes::fill_nest_o2` (`-O2` only); `-O0` and `-O1`
//! never enter this module.
//!
//! Extends M50's `loop_idiom` with:
//! 1. **Invariant-branch fill unswitching**: counted loops whose body has a
//!    single diamond (or `select`) choosing a loop-invariant fill value based
//!    on a loop-invariant condition (or producing the same value on both arms)
//!    are unswitched in the preheader into straight-line fills.
//! 2. **Nested contiguous fill & copy collapsing**: multi-dimensional fills
//!    (uniform-byte, non-uniform 16/32/64-bit, and invariant-branch fills) and
//!    nested `MemZero`/`memset`/`memcpy`/`memmove` loops whose outer stride
//!    equals the inner byte length are collapsed into a single contiguous op.
//! 3. **Baseline SSE2 16-byte `movdqu` wide fills**: non-uniform 16/32/64-bit
//!    fills (constant or loop-invariant) emit `llvm.hcc.memfill64.p0.i64`
//!    inline up to `MEMFILL64_MAX` (256 B) and as a 64-byte-per-iteration
//!    SSE2 loop above that, with exact scalar tails.

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::memops::{AGGREGATE_MAX, MEMFILL64_MAX};
use super::super::verify::for_each_op_use;
use super::licm::{
    addrs_may_alias, ensure_preheader, fresh_name, retarget, scalar_load_bytes, FuncMem, Loop,
    MemAddr, MemBase,
};
use super::loadelim::Globals;
use super::loop_idiom::sext_val;
use super::loop_idiom::{
    emit_byte_len_i64, emit_start_ptr, emit_trips_i64, fill_bits, finish_counted_loop,
    has_outside_uses, is_const_fill_val, is_loop_invariant, match_contig_ptr,
    prepare_replacement_block, uniform_byte, ContigPtr, CountedLoop, LoopForm, StartAddr,
    TripCount,
};

#[derive(Clone, Debug)]
enum FillTrips {
    Const(u64),
    Runtime { cl: CountedLoop, inner_mult: u64 },
}

/// Whether an instruction is pure enough to sit in a fill/copy loop or
/// enclosing wrapper loop without side effects or traps.
fn is_pure_loop_op(op: &Op) -> bool {
    match op {
        Op::Phi { .. }
        | Op::PtrOff { .. }
        | Op::PtrIndex { .. }
        | Op::ICmp { .. }
        | Op::Cast { .. }
        | Op::Select { .. } => true,
        Op::Bin { op, .. } => !matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem),
        _ => false,
    }
}

fn exit_has_loop_phi(func: &Function, lp: &Loop, exit: BlockId) -> bool {
    func.blocks[exit.0 as usize].insts.iter().any(|i| {
        matches!(
            &i.op,
            Op::Phi { incoming, .. } if incoming.iter().any(|(_, b)| lp.blocks.contains(b))
        )
    })
}

fn build_loop_defs<'a>(
    func: &'a Function,
    lp: &Loop,
) -> (FastMap<VReg, BlockId>, FastMap<VReg, &'a Inst>) {
    let mut def_block: FastMap<VReg, BlockId> = FastMap::default();
    let mut def_inst: FastMap<VReg, &'a Inst> = FastMap::default();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            if let Some(d) = inst.def {
                def_block.insert(d, b);
                def_inst.insert(d, inst);
            }
        }
    }
    (def_block, def_inst)
}

/// Try to lower a canonical straight-line counted loop `lp` with M52
/// `fill_nest_o2` enhancements:
/// - Bottom-up collapsing of `MemZero`, `llvm.memset`, `llvm.memcpy`, `llvm.memmove`
/// - Constant, `Select`, and loop-invariant fills (1/2/4/8-byte) with outward
///   multi-dimensional nest collapsing and SSE2 `movdqu` wide stores
/// - Single-element copies (`dst[i] = src[i]`)
#[allow(clippy::too_many_arguments)]
pub(super) fn try_lower_idiom_o2(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    loops: &[Loop],
    preds: &[Vec<BlockId>],
    globals: &Globals,
    fm: &FuncMem,
    done_headers: &mut FastSet<BlockId>,
    memfill64_loop_o2: bool,
    periodic_fill_o2: bool,
) -> bool {
    if has_outside_uses(func, lp) || exit_has_loop_phi(func, lp, cl.exit) {
        return false;
    }

    let (def_block, def_inst) = build_loop_defs(func, lp);

    let mut stores: Vec<&Inst> = Vec::new();
    let mut loads: Vec<&Inst> = Vec::new();
    let mut mem_ops: Vec<&Inst> = Vec::new();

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
                Op::MemZero {
                    volatile: false, ..
                } => mem_ops.push(inst),
                Op::Call {
                    callee: Callee::Direct(name),
                    args,
                    ..
                } if args.len() == 4
                    && args[3].2 == Val::Int(0)
                    && matches!(
                        name.as_str(),
                        "llvm.memset.p0.i64"
                            | "llvm.memset.p0.i32"
                            | "llvm.memcpy.p0.p0.i64"
                            | "llvm.memcpy.p0.p0.i32"
                            | "llvm.memmove.p0.p0.i64"
                            | "llvm.memmove.p0.p0.i32"
                    ) =>
                {
                    mem_ops.push(inst);
                }
                op if is_pure_loop_op(op) => {}
                _ => return false,
            }
        }
    }

    // 1. Bottom-up collapsing of a loop containing a single MemZero/memset/memcpy/memmove.
    if stores.is_empty() && loads.is_empty() && mem_ops.len() == 1 {
        let mem_op = mem_ops[0].op.clone();
        return try_collapse_memop_loop(func, lp, cl, &mem_op, globals, fm);
    }

    if !mem_ops.is_empty() || stores.len() != 1 || loads.len() > 1 {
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
    if !matches!(elem_size, 1 | 2 | 4 | 8) {
        return false;
    }
    let Some(dst) = match_contig_ptr(st_ptr, elem_size, cl, lp, &def_inst, &def_block, fm) else {
        return false;
    };

    // 2. Single-element copy (dst[i] = src[i]).
    if loads.len() == 1 {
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
        let dst_addr = refine_iv_phi_addr(func, &dst.start, dst.base_addr.clone(), fm);
        let src_addr = refine_iv_phi_addr(func, &src.start, src.base_addr.clone(), fm);
        let non_aliasing = !addrs_may_alias(
            &dst_addr,
            const_len.unwrap_or(u64::MAX / 4),
            &src_addr,
            const_len,
            globals,
            fm,
        );
        let safe_forward_memmove = dst.base_addr.base == src.base_addr.base
            && matches!((dst.base_addr.offset, src.base_addr.offset), (Some(d), Some(s)) if d <= s);
        if !non_aliasing && !safe_forward_memmove {
            return false;
        }
        let Some((pre, _)) = ensure_preheader(func, lp) else {
            return false;
        };
        let ok = emit_copy_for_loop(func, pre, cl, &dst, &src, elem_size, !non_aliasing);
        if ok {
            clear_loop_blocks(func, lp);
        }
        return ok;
    }

    // 3. Fill (loads.is_empty()): check for in-loop Select on invariant condition first.
    if let Val::Reg(vr) = st_val {
        if let Some(sel_inst) = def_inst.get(vr) {
            if let Op::Select {
                cond, a: t, b: f, ..
            } = &sel_inst.op
            {
                let t_inv = is_loop_invariant(t, lp, &def_block);
                let f_inv = is_loop_invariant(f, lp, &def_block);
                if t_inv && f_inv {
                    if t == f {
                        return collapse_and_lower_fill(
                            func,
                            lp,
                            cl,
                            dst,
                            st_ty.clone(),
                            t.clone(),
                            *st_align,
                            elem_size,
                            loops,
                            preds,
                            fm,
                            done_headers,
                            memfill64_loop_o2,
                        );
                    }
                    let mut cond_chain = Vec::new();
                    let mut seen = FastSet::default();
                    if collect_invariant_chain(
                        cond,
                        lp,
                        &def_inst,
                        &def_block,
                        &mut seen,
                        &mut cond_chain,
                    ) {
                        return collapse_and_lower_cond_fill(
                            func,
                            lp,
                            cl,
                            dst,
                            st_ty.clone(),
                            cond.clone(),
                            cond_chain,
                            t.clone(),
                            f.clone(),
                            *st_align,
                            elem_size,
                            loops,
                            preds,
                            fm,
                            done_headers,
                            memfill64_loop_o2,
                        );
                    }
                }
            }
        }
    }

    // 4. Constant or loop-invariant fill (or M59 periodic constant-pattern fill).
    if !is_const_fill_val(st_val) && !is_loop_invariant(st_val, lp, &def_block) {
        if periodic_fill_o2 && is_supported_fill_ty(st_ty) {
            if let TripCount::Const(trips) = cl.trips {
                if trips
                    .checked_mul(elem_size)
                    .is_some_and(|bytes| bytes >= 16)
                {
                    if let Some((period, seq)) =
                        find_periodic_sequence(st_val, cl, trips, elem_size, &def_inst)
                    {
                        let st_ty = st_ty.clone();
                        let st_align = *st_align;
                        return lower_periodic_pattern(
                            func,
                            lp,
                            cl,
                            dst,
                            st_ty,
                            st_align,
                            elem_size,
                            period,
                            &seq,
                            trips,
                            loops,
                            preds,
                            fm,
                            done_headers,
                            memfill64_loop_o2,
                        );
                    }
                }
            }
        }
        return false;
    }
    if !is_supported_fill_ty(st_ty) {
        return false;
    }
    let st_ty = st_ty.clone();
    let st_val = st_val.clone();
    let st_align = *st_align;

    collapse_and_lower_fill(
        func,
        lp,
        cl,
        dst,
        st_ty,
        st_val,
        st_align,
        elem_size,
        loops,
        preds,
        fm,
        done_headers,
        memfill64_loop_o2,
    )
}

fn is_supported_fill_ty(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int(1)
            | Ty::Int(8)
            | Ty::Int(16)
            | Ty::Int(32)
            | Ty::Int(64)
            | Ty::F32
            | Ty::F64
            | Ty::Ptr
    )
}

/// Bottom-up collapse of a counted loop whose sole memory op is a non-volatile
/// `MemZero`, `llvm.memset`, `llvm.memcpy`, or `llvm.memmove` with constant
/// byte length `inner_len` matching the loop's contiguous pointer stride.
fn try_collapse_memop_loop(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    mem_op: &Op,
    globals: &Globals,
    fm: &FuncMem,
) -> bool {
    enum MemKind {
        Zero {
            ptr: Val,
            size: u64,
            align: u64,
        },
        Set {
            ptr: Val,
            byte_ty: Ty,
            byte_val: Val,
            size: u64,
        },
        Copy {
            dst: Val,
            src: Val,
            size: u64,
        },
    }

    let kind = match mem_op {
        Op::MemZero {
            ptr,
            size,
            align,
            volatile: false,
        } if *size > 0 => MemKind::Zero {
            ptr: ptr.clone(),
            size: *size,
            align: *align,
        },
        Op::Call {
            callee: Callee::Direct(name),
            args,
            ..
        } if args.len() == 4 && args[3].2 == Val::Int(0) => {
            let Val::Int(raw_len) = args[2].2 else {
                return false;
            };
            let Ok(size) = u64::try_from(raw_len) else {
                return false;
            };
            if size == 0 || size > (i64::MAX as u64) {
                return false;
            }
            match name.as_str() {
                "llvm.memset.p0.i64" | "llvm.memset.p0.i32" => MemKind::Set {
                    ptr: args[0].2.clone(),
                    byte_ty: args[1].0.clone(),
                    byte_val: args[1].2.clone(),
                    size,
                },
                "llvm.memcpy.p0.p0.i64"
                | "llvm.memcpy.p0.p0.i32"
                | "llvm.memmove.p0.p0.i64"
                | "llvm.memmove.p0.p0.i32" => MemKind::Copy {
                    dst: args[0].2.clone(),
                    src: args[1].2.clone(),
                    size,
                },
                _ => return false,
            }
        }
        _ => return false,
    };

    let check_len = |size: u64| -> Option<Option<u64>> {
        match cl.trips {
            TripCount::Const(0) => Some(Some(0)),
            TripCount::Const(n) => {
                let total = n.checked_mul(size)?;
                (total <= i64::MAX as u64).then_some(Some(total))
            }
            TripCount::Runtime => {
                if cl.iv_bits <= 32 && size <= 65536 {
                    Some(None)
                } else {
                    None
                }
            }
        }
    };

    match kind {
        MemKind::Zero { ptr, size, align } => {
            let Some(total_opt) = check_len(size) else {
                return false;
            };
            let dst = {
                let (def_block, def_inst) = build_loop_defs(func, lp);
                let Some(d) = match_contig_ptr(&ptr, size, cl, lp, &def_inst, &def_block, fm)
                else {
                    return false;
                };
                d
            };
            let Some((pre, _)) = ensure_preheader(func, lp) else {
                return false;
            };
            if total_opt == Some(0) {
                retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
                clear_loop_blocks(func, lp);
                return true;
            }
            let blk = prepare_replacement_block(func, pre, cl);
            let start = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            match total_opt {
                Some(total) if total <= AGGREGATE_MAX => {
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::MemZero {
                            ptr: start,
                            size: total,
                            align: align.max(1),
                            volatile: false,
                        },
                    });
                }
                Some(total) => {
                    emit_memset_call(func, blk, start, Val::Int(0), Val::Int(u128::from(total)));
                }
                None => {
                    let trips = emit_trips_i64(func, blk, cl);
                    let len = emit_byte_len_i64(func, blk, trips, size);
                    emit_memset_call(func, blk, start, Val::Int(0), len);
                }
            }
            clear_loop_blocks(func, lp);
            true
        }
        MemKind::Set {
            ptr,
            byte_ty,
            byte_val,
            size,
        } => {
            let Some(total_opt) = check_len(size) else {
                return false;
            };
            let dst = {
                let (def_block, def_inst) = build_loop_defs(func, lp);
                if !is_loop_invariant(&byte_val, lp, &def_block) {
                    return false;
                }
                let Some(d) = match_contig_ptr(&ptr, size, cl, lp, &def_inst, &def_block, fm)
                else {
                    return false;
                };
                d
            };
            let Some((pre, _)) = ensure_preheader(func, lp) else {
                return false;
            };
            if total_opt == Some(0) {
                retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
                clear_loop_blocks(func, lp);
                return true;
            }
            let blk = prepare_replacement_block(func, pre, cl);
            let start = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            let bval = ensure_i8_val(func, blk, &byte_ty, byte_val);
            match total_opt {
                Some(total) if bval == Val::Int(0) && total <= AGGREGATE_MAX => {
                    func.blocks[blk.0 as usize].insts.push(Inst {
                        def: None,
                        op: Op::MemZero {
                            ptr: start,
                            size: total,
                            align: 1,
                            volatile: false,
                        },
                    });
                }
                Some(total) => {
                    emit_memset_call(func, blk, start, bval, Val::Int(u128::from(total)));
                }
                None => {
                    let trips = emit_trips_i64(func, blk, cl);
                    let len = emit_byte_len_i64(func, blk, trips, size);
                    emit_memset_call(func, blk, start, bval, len);
                }
            }
            clear_loop_blocks(func, lp);
            true
        }
        MemKind::Copy { dst, src, size } => {
            let Some(total_opt) = check_len(size) else {
                return false;
            };
            let (dst_p, src_p) = {
                let (def_block, def_inst) = build_loop_defs(func, lp);
                let Some(d) = match_contig_ptr(&dst, size, cl, lp, &def_inst, &def_block, fm)
                else {
                    return false;
                };
                let Some(s) = match_contig_ptr(&src, size, cl, lp, &def_inst, &def_block, fm)
                else {
                    return false;
                };
                (d, s)
            };
            let non_aliasing = !addrs_may_alias(
                &dst_p.base_addr,
                total_opt.unwrap_or(u64::MAX / 4),
                &src_p.base_addr,
                total_opt,
                globals,
                fm,
            );
            let safe_forward_memmove = dst_p.base_addr.base == src_p.base_addr.base
                && matches!((dst_p.base_addr.offset, src_p.base_addr.offset), (Some(d), Some(s)) if d <= s);
            if !non_aliasing && !safe_forward_memmove {
                return false;
            }
            let Some((pre, _)) = ensure_preheader(func, lp) else {
                return false;
            };
            if total_opt == Some(0) {
                retarget(&mut func.blocks[pre.0 as usize].term, cl.header, cl.exit);
                clear_loop_blocks(func, lp);
                return true;
            }
            let ok = emit_copy_for_loop(func, pre, cl, &dst_p, &src_p, size, !non_aliasing);
            if ok {
                clear_loop_blocks(func, lp);
            }
            ok
        }
    }
}

fn emit_copy_for_loop(
    func: &mut Function,
    pre: BlockId,
    cl: &CountedLoop,
    dst: &ContigPtr,
    src: &ContigPtr,
    unit_bytes: u64,
    use_memmove: bool,
) -> bool {
    let intrinsic = if use_memmove {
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
            let Some(len) = n.checked_mul(unit_bytes) else {
                return false;
            };
            let blk = prepare_replacement_block(func, pre, cl);
            let dptr = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            let sptr = emit_start_ptr(func, blk, &src.start, &cl.iv_ty);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: None,
                op: Op::Call {
                    ret: Ty::Void,
                    ret_attrs: ArgAttrs::default(),
                    callee: Callee::Direct(intrinsic.to_string()),
                    sig: None,
                    args: vec![
                        (Ty::Ptr, ArgAttrs::default(), dptr),
                        (Ty::Ptr, ArgAttrs::default(), sptr),
                        (Ty::Int(64), ArgAttrs::default(), Val::Int(u128::from(len))),
                        (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                    ],
                },
            });
            true
        }
        TripCount::Runtime => {
            let blk = prepare_replacement_block(func, pre, cl);
            let dptr = emit_start_ptr(func, blk, &dst.start, &cl.iv_ty);
            let sptr = emit_start_ptr(func, blk, &src.start, &cl.iv_ty);
            let trips = emit_trips_i64(func, blk, cl);
            let len = emit_byte_len_i64(func, blk, trips, unit_bytes);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: None,
                op: Op::Call {
                    ret: Ty::Void,
                    ret_attrs: ArgAttrs::default(),
                    callee: Callee::Direct(intrinsic.to_string()),
                    sig: None,
                    args: vec![
                        (Ty::Ptr, ArgAttrs::default(), dptr),
                        (Ty::Ptr, ArgAttrs::default(), sptr),
                        (Ty::Int(64), ArgAttrs::default(), len),
                        (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                    ],
                },
            });
            true
        }
    }
}

/// Fold a simple integer cast on a constant `Val::Int`.
fn fold_const_cast(op: CastOp, from: &Ty, to: &Ty, v: &Val) -> Option<Val> {
    let Val::Int(n) = *v else { return None };
    let (Ty::Int(fb), Ty::Int(tb)) = (from, to) else {
        return None;
    };
    let mask = |bits: u32| -> u128 {
        if bits >= 128 {
            u128::MAX
        } else {
            (1u128 << bits) - 1
        }
    };
    match op {
        CastOp::Trunc => Some(Val::Int(n & mask(*tb))),
        CastOp::ZExt => Some(Val::Int(n & mask(*fb))),
        CastOp::SExt => {
            let s = sext_val(n, *fb);
            Some(Val::Int((s as u64 as u128) & mask(*tb)))
        }
        CastOp::Bitcast => Some(Val::Int(n & mask(*tb))),
        _ => None,
    }
}

/// Recognize a counted loop whose body has a single internal diamond:
///   header (CondBr -> body_entry / exit)
///     -> [pre_chain] -> fork (CondBr(cond, then_b, else_b))
///     -> then_b (Br(merge)), else_b (Br(merge))
///     -> merge -> [post_chain] -> latch (Br(header))
/// and unswitch/collapse it into fills when the stored value is chosen by an
/// invariant condition (or both arms produce the same value).
#[allow(clippy::too_many_arguments)]
pub(super) fn try_lower_diamond_fill(
    func: &mut Function,
    lp: &Loop,
    loops: &[Loop],
    preds: &[Vec<BlockId>],
    fm: &FuncMem,
    done_headers: &mut FastSet<BlockId>,
    memfill64_loop_o2: bool,
    periodic_fill_o2: bool,
) -> bool {
    if lp.blocks.len() < 5 || lp.blocks.len() > 12 {
        return false;
    }
    if has_outside_uses(func, lp) {
        return false;
    }

    let header = lp.header;
    let hblk = &func.blocks[header.0 as usize];
    let Term::CondBr(Val::Reg(cmp_reg), t, f) = hblk.term else {
        return false;
    };
    let (body_entry, exit, continue_on_true) =
        if lp.blocks.contains(&t) && t != header && !lp.blocks.contains(&f) {
            (t, f, true)
        } else if lp.blocks.contains(&f) && f != header && !lp.blocks.contains(&t) {
            (f, t, false)
        } else {
            return false;
        };
    if exit_has_loop_phi(func, lp, exit) {
        return false;
    }
    for inst in &hblk.insts {
        if matches!(inst.op, Op::Phi { .. }) || inst.def == Some(cmp_reg) {
            continue;
        }
        return false;
    }

    // Walk from body_entry along unconditional Brs to find the diamond fork.
    let mut visited: Vec<BlockId> = vec![header];
    let mut cur = body_entry;
    let (fork, cond_val, then_b, else_b) = loop {
        if !lp.blocks.contains(&cur) || visited.contains(&cur) {
            return false;
        }
        if preds[cur.0 as usize].len() != 1
            || func.blocks[cur.0 as usize]
                .insts
                .iter()
                .any(|i| matches!(i.op, Op::Phi { .. }))
        {
            return false;
        }
        visited.push(cur);
        match &func.blocks[cur.0 as usize].term {
            Term::Br(next) => cur = *next,
            Term::CondBr(cond, tb, eb) => {
                if !lp.blocks.contains(tb)
                    || !lp.blocks.contains(eb)
                    || tb == eb
                    || visited.contains(tb)
                    || visited.contains(eb)
                {
                    return false;
                }
                break (cur, cond.clone(), *tb, *eb);
            }
            _ => return false,
        }
    };
    let _ = fork;

    // Both arms must be single blocks with 1 predecessor jumping to the same merge block.
    if preds[then_b.0 as usize].len() != 1 || preds[else_b.0 as usize].len() != 1 {
        return false;
    }
    if func.blocks[then_b.0 as usize]
        .insts
        .iter()
        .any(|i| matches!(i.op, Op::Phi { .. }))
        || func.blocks[else_b.0 as usize]
            .insts
            .iter()
            .any(|i| matches!(i.op, Op::Phi { .. }))
    {
        return false;
    }
    let Term::Br(merge_t) = func.blocks[then_b.0 as usize].term else {
        return false;
    };
    let Term::Br(merge_e) = func.blocks[else_b.0 as usize].term else {
        return false;
    };
    if merge_t != merge_e || !lp.blocks.contains(&merge_t) || visited.contains(&merge_t) {
        return false;
    }
    let merge = merge_t;
    visited.push(then_b);
    visited.push(else_b);

    // merge must have exactly [then_b, else_b] as predecessors.
    if preds[merge.0 as usize].len() != 2
        || !preds[merge.0 as usize].contains(&then_b)
        || !preds[merge.0 as usize].contains(&else_b)
    {
        return false;
    }

    // Walk from merge along unconditional Brs to latch -> header.
    let mut suffix: Vec<BlockId> = Vec::new();
    let mut mcur = merge;
    let latch = loop {
        if !lp.blocks.contains(&mcur) || visited.contains(&mcur) {
            return false;
        }
        if mcur != merge
            && (preds[mcur.0 as usize].len() != 1
                || func.blocks[mcur.0 as usize]
                    .insts
                    .iter()
                    .any(|i| matches!(i.op, Op::Phi { .. })))
        {
            return false;
        }
        visited.push(mcur);
        suffix.push(mcur);
        match func.blocks[mcur.0 as usize].term {
            Term::Br(next) if next == header => break mcur,
            Term::Br(next) => mcur = next,
            _ => return false,
        }
    };

    if visited.len() != lp.blocks.len() {
        return false;
    }

    let form = LoopForm::While {
        chain: visited[1..].to_vec(),
    };
    let Some(cl) = finish_counted_loop(
        func,
        lp,
        preds,
        form,
        latch,
        exit,
        cmp_reg,
        continue_on_true,
    ) else {
        return false;
    };
    if cl.step != 1 {
        return false;
    }

    let (def_block, def_inst) = build_loop_defs(func, lp);

    // Verify all instructions in the loop are pure except stores.
    let mut stores: Vec<(BlockId, &Inst)> = Vec::new();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            match &inst.op {
                Op::Store {
                    volatile: false,
                    atomic: None,
                    ..
                } => stores.push((b, inst)),
                op if is_pure_loop_op(op) => {}
                _ => return false,
            }
        }
    }

    // Pattern A: 1 store in suffix (merge or after), storing phi(v_then, v_else)
    // or a pure cast of that phi.
    // Pattern B: 2 stores, one in then_b and one in else_b, to the same ContigPtr.
    let (dst, st_ty, st_align, elem_size, v_then, v_else) = if stores.len() == 1 {
        let (st_blk, st_inst) = stores[0];
        if !suffix.contains(&st_blk) {
            return false;
        }
        let Op::Store {
            ty,
            val,
            ptr,
            align,
            ..
        } = &st_inst.op
        else {
            return false;
        };
        let Some(elem_size) = scalar_load_bytes(ty) else {
            return false;
        };
        if !matches!(elem_size, 1 | 2 | 4 | 8) || !is_supported_fill_ty(ty) {
            return false;
        }
        let Some(dst) = match_contig_ptr(ptr, elem_size, &cl, lp, &def_inst, &def_block, fm) else {
            return false;
        };
        let Some((vt, ve)) =
            extract_diamond_values(val, merge, then_b, else_b, lp, &def_inst, &def_block)
        else {
            return false;
        };
        (dst, ty.clone(), *align, elem_size, vt, ve)
    } else if stores.len() == 2 {
        let (st_t, st_e) = if stores[0].0 == then_b && stores[1].0 == else_b {
            (stores[0].1, stores[1].1)
        } else if stores[0].0 == else_b && stores[1].0 == then_b {
            (stores[1].1, stores[0].1)
        } else {
            return false;
        };
        let (
            Op::Store {
                ty: ty_t,
                val: vt,
                ptr: pt,
                align: al_t,
                ..
            },
            Op::Store {
                ty: ty_e,
                val: ve,
                ptr: pe,
                align: al_e,
                ..
            },
        ) = (&st_t.op, &st_e.op)
        else {
            return false;
        };
        if ty_t != ty_e || !is_supported_fill_ty(ty_t) {
            return false;
        }
        let Some(elem_size) = scalar_load_bytes(ty_t) else {
            return false;
        };
        if !matches!(elem_size, 1 | 2 | 4 | 8) {
            return false;
        }
        let Some(dst_t) = match_contig_ptr(pt, elem_size, &cl, lp, &def_inst, &def_block, fm)
        else {
            return false;
        };
        let Some(dst_e) = match_contig_ptr(pe, elem_size, &cl, lp, &def_inst, &def_block, fm)
        else {
            return false;
        };
        if !same_start_addr(&dst_t.start, &dst_e.start) {
            return false;
        }
        if !is_loop_invariant(vt, lp, &def_block) || !is_loop_invariant(ve, lp, &def_block) {
            return false;
        }
        (
            dst_t,
            ty_t.clone(),
            (*al_t).min(*al_e),
            elem_size,
            vt.clone(),
            ve.clone(),
        )
    } else {
        return false;
    };

    // If both arms store the identical value, no condition invariance is needed!
    if v_then == v_else {
        return collapse_and_lower_fill(
            func,
            lp,
            &cl,
            dst,
            st_ty,
            v_then,
            st_align,
            elem_size,
            loops,
            preds,
            fm,
            done_headers,
            memfill64_loop_o2,
        );
    }

    // Otherwise, the branch condition must be loop-invariant (directly or via a pure
    // acyclic chain of loop-invariant instructions inside lp).
    let mut cond_chain = Vec::new();
    let mut seen = FastSet::default();
    if !collect_invariant_chain(
        &cond_val,
        lp,
        &def_inst,
        &def_block,
        &mut seen,
        &mut cond_chain,
    ) {
        if periodic_fill_o2 {
            if let TripCount::Const(trips) = cl.trips {
                if trips
                    .checked_mul(elem_size)
                    .is_some_and(|bytes| bytes >= 16)
                {
                    if let (Some(then_bits), Some(else_bits)) =
                        (fill_bits(&st_ty, &v_then), fill_bits(&st_ty, &v_else))
                    {
                        if let Some((period, cond_seq)) =
                            find_periodic_sequence(&cond_val, &cl, trips, elem_size, &def_inst)
                        {
                            let elem_mask = if elem_size >= 8 {
                                u64::MAX
                            } else {
                                (1u64 << (elem_size * 8)) - 1
                            };
                            let seq: Vec<u64> = cond_seq
                                .into_iter()
                                .map(|c| {
                                    (if (c & 1) != 0 { then_bits } else { else_bits }) & elem_mask
                                })
                                .collect();
                            return lower_periodic_pattern(
                                func,
                                lp,
                                &cl,
                                dst,
                                st_ty,
                                st_align,
                                elem_size,
                                period,
                                &seq,
                                trips,
                                loops,
                                preds,
                                fm,
                                done_headers,
                                memfill64_loop_o2,
                            );
                        }
                    }
                }
            }
        }
        return false;
    }

    collapse_and_lower_cond_fill(
        func,
        lp,
        &cl,
        dst,
        st_ty,
        cond_val,
        cond_chain,
        v_then,
        v_else,
        st_align,
        elem_size,
        loops,
        preds,
        fm,
        done_headers,
        memfill64_loop_o2,
    )
}

fn same_start_addr(a: &StartAddr, b: &StartAddr) -> bool {
    match (a, b) {
        (StartAddr::Direct(x), StartAddr::Direct(y)) => x == y,
        (
            StartAddr::Offset {
                base: b1,
                init: i1,
                ext: e1,
                scale: s1,
            },
            StartAddr::Offset {
                base: b2,
                init: i2,
                ext: e2,
                scale: s2,
            },
        ) => b1 == b2 && i1 == i2 && e1 == e2 && s1 == s2,
        _ => false,
    }
}

/// Extract `(v_then, v_else)` from a value defined as `phi [vt, then_b], [ve, else_b]`
/// in `merge`, or a pure `Cast` of that phi (folding casts on constants).
fn extract_diamond_values(
    val: &Val,
    merge: BlockId,
    then_b: BlockId,
    else_b: BlockId,
    lp: &Loop,
    def_inst: &FastMap<VReg, &Inst>,
    def_block: &FastMap<VReg, BlockId>,
) -> Option<(Val, Val)> {
    let Val::Reg(r) = val else { return None };
    let inst = def_inst.get(r)?;
    match &inst.op {
        Op::Phi { incoming, .. } if def_block.get(r) == Some(&merge) && incoming.len() == 2 => {
            let (vt, _) = incoming.iter().find(|(_, b)| *b == then_b)?;
            let (ve, _) = incoming.iter().find(|(_, b)| *b == else_b)?;
            if is_loop_invariant(vt, lp, def_block) && is_loop_invariant(ve, lp, def_block) {
                Some((vt.clone(), ve.clone()))
            } else {
                None
            }
        }
        Op::Cast {
            op,
            from,
            to,
            a: Val::Reg(inner),
        } => {
            let inner_i = def_inst.get(inner)?;
            let Op::Phi { incoming, .. } = &inner_i.op else {
                return None;
            };
            if def_block.get(inner) != Some(&merge) || incoming.len() != 2 {
                return None;
            }
            let (vt, _) = incoming.iter().find(|(_, b)| *b == then_b)?;
            let (ve, _) = incoming.iter().find(|(_, b)| *b == else_b)?;
            let ft = fold_const_cast(*op, from, to, vt)?;
            let fe = fold_const_cast(*op, from, to, ve)?;
            Some((ft, fe))
        }
        _ => None,
    }
}

/// Analyze an enclosing `While` loop `outer_lp` whose body consists solely of
/// pure pre-chain -> `inner_lp` -> pure post-chain -> latch -> header.
fn analyze_enclosing_counted_loop(
    func: &Function,
    outer_lp: &Loop,
    inner_lp: &Loop,
    inner_exit: BlockId,
    preds: &[Vec<BlockId>],
) -> Option<CountedLoop> {
    if has_outside_uses(func, outer_lp) {
        return None;
    }
    let header = outer_lp.header;
    let hblk = &func.blocks[header.0 as usize];
    let Term::CondBr(Val::Reg(cmp_reg), t, f) = hblk.term else {
        return None;
    };
    let (body_entry, exit, continue_on_true) =
        if outer_lp.blocks.contains(&t) && t != header && !outer_lp.blocks.contains(&f) {
            (t, f, true)
        } else if outer_lp.blocks.contains(&f) && f != header && !outer_lp.blocks.contains(&t) {
            (f, t, false)
        } else {
            return None;
        };
    if exit_has_loop_phi(func, outer_lp, exit) {
        return None;
    }
    for inst in &hblk.insts {
        if matches!(inst.op, Op::Phi { .. }) || inst.def == Some(cmp_reg) {
            continue;
        }
        return None;
    }

    let mut outer_only: FastSet<BlockId> = FastSet::default();
    outer_only.insert(header);

    // Pre-chain: body_entry -> ... -> inner_lp.header
    let mut cur = body_entry;
    while cur != inner_lp.header {
        if !outer_lp.blocks.contains(&cur)
            || inner_lp.blocks.contains(&cur)
            || !outer_only.insert(cur)
        {
            return None;
        }
        if preds[cur.0 as usize].len() != 1
            || func.blocks[cur.0 as usize]
                .insts
                .iter()
                .any(|i| matches!(i.op, Op::Phi { .. }))
        {
            return None;
        }
        let Term::Br(next) = func.blocks[cur.0 as usize].term else {
            return None;
        };
        cur = next;
    }

    // Post-chain: inner_exit -> ... -> latch -> header
    if !outer_lp.blocks.contains(&inner_exit) || inner_lp.blocks.contains(&inner_exit) {
        return None;
    }
    // Every predecessor of inner_exit must be inside inner_lp.
    if !preds[inner_exit.0 as usize]
        .iter()
        .all(|p| inner_lp.blocks.contains(p))
    {
        return None;
    }
    let mut pcur = inner_exit;
    let latch = loop {
        if !outer_lp.blocks.contains(&pcur)
            || inner_lp.blocks.contains(&pcur)
            || !outer_only.insert(pcur)
        {
            return None;
        }
        if func.blocks[pcur.0 as usize]
            .insts
            .iter()
            .any(|i| matches!(i.op, Op::Phi { .. }))
        {
            return None;
        }
        if pcur != inner_exit && preds[pcur.0 as usize].len() != 1 {
            return None;
        }
        match func.blocks[pcur.0 as usize].term {
            Term::Br(next) if next == header => break pcur,
            Term::Br(next) => pcur = next,
            _ => return None,
        }
    };

    // Every block in outer_lp  inner_lp must be accounted for and contain only pure ops.
    if outer_only.len() + inner_lp.blocks.len() != outer_lp.blocks.len() {
        return None;
    }
    for &b in &outer_only {
        for inst in &func.blocks[b.0 as usize].insts {
            if !is_pure_loop_op(&inst.op) {
                return None;
            }
        }
    }

    let form = LoopForm::While { chain: vec![latch] };
    let cl = finish_counted_loop(
        func,
        outer_lp,
        preds,
        form,
        latch,
        exit,
        cmp_reg,
        continue_on_true,
    )?;
    (cl.step == 1).then_some(cl)
}

/// If `addr.base` is `Base::Unknown` because the pointer comes from an outer
/// IVSR pointer phi (`phi [start, outside], [PtrOff(phi, k), inside]`), resolve
/// its underlying object from `start` with `offset: None` (sound: distinct
/// objects cannot alias; same object conservatively stays unknown-offset).
fn refine_iv_phi_addr(func: &Function, start: &StartAddr, addr: MemAddr, fm: &FuncMem) -> MemAddr {
    if !matches!(addr.base, MemBase::Unknown | MemBase::Reg(_)) {
        return addr;
    }
    let mut cur = match start {
        StartAddr::Direct(v) | StartAddr::Offset { base: v, .. } => v.clone(),
    };
    for _ in 0..8 {
        let Val::Reg(r) = cur else { break };
        let Some(inst) = func
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .find(|i| i.def == Some(r))
        else {
            break;
        };
        let Op::Phi { incoming, .. } = &inst.op else {
            break;
        };
        let mut init_val: Option<Val> = None;
        let mut ok = true;
        for (v, _) in incoming {
            if let Val::Reg(vr) = v {
                let is_step = func
                    .blocks
                    .iter()
                    .flat_map(|b| b.insts.iter())
                    .find(|i| i.def == Some(*vr))
                    .is_some_and(
                        |si| matches!(&si.op, Op::PtrOff { base, .. } if *base == Val::Reg(r)),
                    );
                if is_step {
                    continue;
                }
            }
            match &init_val {
                None => init_val = Some(v.clone()),
                Some(prev) if prev == v => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            break;
        }
        let Some(next) = init_val else { break };
        let a = fm.addr_of(&next);
        if !matches!(a.base, MemBase::Unknown | MemBase::Reg(_)) {
            return MemAddr {
                base: a.base,
                offset: None,
            };
        }
        cur = next;
    }
    addr
}

/// Climb outward across enclosing contiguous counted loops as far as all
/// `invariants` remain loop-invariant and the row stride equals the inner
/// byte length.
#[allow(clippy::too_many_arguments)]
fn climb_fill_nest<'a>(
    func: &Function,
    start_lp: &'a Loop,
    start_cl: &CountedLoop,
    start_dst: ContigPtr,
    elem_size: u64,
    invariants: &[&Val],
    loops: &'a [Loop],
    preds: &[Vec<BlockId>],
    fm: &FuncMem,
) -> (&'a Loop, CountedLoop, ContigPtr, FillTrips) {
    let mut cur_lp = start_lp;
    let mut cur_cl = start_cl.clone();
    let mut cur_dst = start_dst;

    let TripCount::Const(mut cur_trips) = cur_cl.trips else {
        return (
            cur_lp,
            cur_cl.clone(),
            cur_dst,
            FillTrips::Runtime {
                cl: cur_cl,
                inner_mult: 1,
            },
        );
    };
    if cur_trips == 0 {
        return (cur_lp, cur_cl, cur_dst, FillTrips::Const(0));
    }

    loop {
        let Some(inner_bytes) = cur_trips.checked_mul(elem_size) else {
            break;
        };
        if inner_bytes == 0 || inner_bytes > i64::MAX as u64 {
            break;
        }
        // Extract inner base pointer (must start at offset 0 of the row).
        let base_val = match &cur_dst.start {
            StartAddr::Direct(v) => v.clone(),
            StartAddr::Offset {
                base,
                init: Val::Int(0),
                ..
            } => base.clone(),
            _ => break,
        };

        // Find smallest loop strictly enclosing cur_lp.
        let Some(outer_lp) = loops
            .iter()
            .filter(|cand| {
                cand.header != cur_lp.header
                    && cand.blocks.len() > cur_lp.blocks.len()
                    && cur_lp.blocks.iter().all(|b| cand.blocks.contains(b))
            })
            .min_by_key(|cand| cand.blocks.len())
        else {
            break;
        };

        let Some(outer_cl) =
            analyze_enclosing_counted_loop(func, outer_lp, cur_lp, cur_cl.exit, preds)
        else {
            break;
        };

        let (outer_def_block, outer_def_inst) = build_loop_defs(func, outer_lp);

        // All fill values / branch condition must remain invariant in outer_lp.
        if !invariants
            .iter()
            .all(|v| is_loop_invariant(v, outer_lp, &outer_def_block))
        {
            break;
        }

        // Row pointer must step by exact inner_bytes per outer iteration.
        let Some(outer_dst) = match_contig_ptr(
            &base_val,
            inner_bytes,
            &outer_cl,
            outer_lp,
            &outer_def_inst,
            &outer_def_block,
            fm,
        ) else {
            break;
        };

        match outer_cl.trips {
            TripCount::Const(0) => {
                return (outer_lp, outer_cl, outer_dst, FillTrips::Const(0));
            }
            TripCount::Const(outer_n) => {
                let Some(new_trips) = outer_n.checked_mul(cur_trips) else {
                    break;
                };
                let Some(new_bytes) = new_trips.checked_mul(elem_size) else {
                    break;
                };
                if new_bytes > i64::MAX as u64 {
                    break;
                }
                cur_lp = outer_lp;
                cur_cl = outer_cl;
                cur_dst = outer_dst;
                cur_trips = new_trips;
            }
            TripCount::Runtime => {
                if outer_cl.iv_bits <= 32 && inner_bytes <= 65536 {
                    return (
                        outer_lp,
                        outer_cl.clone(),
                        outer_dst,
                        FillTrips::Runtime {
                            cl: outer_cl,
                            inner_mult: cur_trips,
                        },
                    );
                }
                break;
            }
        }
    }

    (cur_lp, cur_cl, cur_dst, FillTrips::Const(cur_trips))
}

#[allow(clippy::too_many_arguments)]
fn collapse_and_lower_fill(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    dst: ContigPtr,
    ty: Ty,
    val: Val,
    align: u64,
    elem_size: u64,
    loops: &[Loop],
    preds: &[Vec<BlockId>],
    fm: &FuncMem,
    done_headers: &mut FastSet<BlockId>,
    memfill64_loop_o2: bool,
) -> bool {
    let (top_lp, top_cl, top_dst, trips) =
        climb_fill_nest(func, lp, cl, dst, elem_size, &[&val], loops, preds, fm);

    // Check profitability / legality before mutating the function.
    if !can_lower_fill_o2(&trips, &ty, &val, elem_size) {
        return false;
    }
    let Some((pre, _)) = ensure_preheader(func, top_lp) else {
        return false;
    };
    if matches!(trips, FillTrips::Const(0)) {
        retarget(
            &mut func.blocks[pre.0 as usize].term,
            top_cl.header,
            top_cl.exit,
        );
        clear_loop_blocks(func, top_lp);
        done_headers.insert(top_lp.header);
        return true;
    }
    let blk = prepare_replacement_block(func, pre, &top_cl);
    let hname = func.blocks[top_cl.header.0 as usize].name.clone();
    let ok = emit_fill_into_block(
        func,
        blk,
        top_cl.exit,
        &hname,
        &top_dst,
        &top_cl.iv_ty,
        &trips,
        elem_size,
        &ty,
        &val,
        align,
        memfill64_loop_o2,
    );
    if ok {
        clear_loop_blocks(func, top_lp);
        done_headers.insert(top_lp.header);
    }
    ok
}

/// Collect any pure in-loop instructions needed to compute `v` from
/// loop-invariant operands. Returns `false` if `v` depends on a phi,
/// memory op, call, div/rem, or cycle inside `lp`.
fn collect_invariant_chain(
    v: &Val,
    lp: &Loop,
    def_inst: &FastMap<VReg, &Inst>,
    def_block: &FastMap<VReg, BlockId>,
    seen: &mut FastSet<VReg>,
    out: &mut Vec<Inst>,
) -> bool {
    if is_loop_invariant(v, lp, def_block) {
        return true;
    }
    let Val::Reg(r) = v else {
        return true;
    };
    if seen.contains(r) {
        return true;
    }
    if out.len() >= 16 {
        return false;
    }
    let Some(inst) = def_inst.get(r) else {
        return false;
    };
    match &inst.op {
        Op::ICmp { .. } | Op::Cast { .. } | Op::Select { .. } => {}
        Op::Bin { op, .. }
            if !matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem) => {}
        _ => return false,
    }
    let mut deps: Vec<Val> = Vec::new();
    for_each_op_use(&inst.op, &mut |u| deps.push(u.clone()));
    for d in &deps {
        if !collect_invariant_chain(d, lp, def_inst, def_block, seen, out) {
            return false;
        }
    }
    seen.insert(*r);
    out.push((*inst).clone());
    true
}

/// Collect all external (non-chain) operands referenced by `cond_chain` and `cond`.
fn cond_chain_leaves(cond: &Val, cond_chain: &[Inst]) -> Vec<Val> {
    let defined: FastSet<VReg> = cond_chain.iter().filter_map(|i| i.def).collect();
    let mut leaves = Vec::new();
    if !matches!(cond, Val::Reg(r) if defined.contains(r)) {
        leaves.push(cond.clone());
    }
    for inst in cond_chain {
        for_each_op_use(&inst.op, &mut |u| {
            if !matches!(u, Val::Reg(r) if defined.contains(r)) {
                leaves.push(u.clone());
            }
        });
    }
    leaves
}

#[allow(clippy::too_many_arguments)]
fn collapse_and_lower_cond_fill(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    dst: ContigPtr,
    ty: Ty,
    cond: Val,
    cond_chain: Vec<Inst>,
    v_then: Val,
    v_else: Val,
    align: u64,
    elem_size: u64,
    loops: &[Loop],
    preds: &[Vec<BlockId>],
    fm: &FuncMem,
    done_headers: &mut FastSet<BlockId>,
    memfill64_loop_o2: bool,
) -> bool {
    let leaves = cond_chain_leaves(&cond, &cond_chain);
    let mut invs: Vec<&Val> = leaves.iter().collect();
    invs.push(&v_then);
    invs.push(&v_else);
    let (top_lp, top_cl, top_dst, trips) =
        climb_fill_nest(func, lp, cl, dst, elem_size, &invs, loops, preds, fm);

    if !can_lower_fill_o2(&trips, &ty, &v_then, elem_size)
        || !can_lower_fill_o2(&trips, &ty, &v_else, elem_size)
    {
        return false;
    }
    let Some((pre, _)) = ensure_preheader(func, top_lp) else {
        return false;
    };
    if matches!(trips, FillTrips::Const(0)) {
        retarget(
            &mut func.blocks[pre.0 as usize].term,
            top_cl.header,
            top_cl.exit,
        );
        clear_loop_blocks(func, top_lp);
        done_headers.insert(top_lp.header);
        return true;
    }

    let run_blk = prepare_replacement_block(func, pre, &top_cl);
    for inst in cond_chain {
        func.blocks[run_blk.0 as usize].insts.push(inst);
    }
    let hname = func.blocks[top_cl.header.0 as usize].name.clone();

    let then_blk = BlockId(func.blocks.len() as u32);
    let tname = fresh_name(func, &format!("{hname}.fill_t"));
    func.blocks.push(Block {
        name: tname,
        insts: Vec::new(),
        term: Term::Br(top_cl.exit),
        weights: Vec::new(),
    });
    let else_blk = BlockId(func.blocks.len() as u32);
    let ename = fresh_name(func, &format!("{hname}.fill_f"));
    func.blocks.push(Block {
        name: ename,
        insts: Vec::new(),
        term: Term::Br(top_cl.exit),
        weights: Vec::new(),
    });
    func.blocks[run_blk.0 as usize].term = Term::CondBr(cond, then_blk, else_blk);

    let ok_t = emit_fill_into_block(
        func,
        then_blk,
        top_cl.exit,
        &format!("{hname}.t"),
        &top_dst,
        &top_cl.iv_ty,
        &trips,
        elem_size,
        &ty,
        &v_then,
        align,
        memfill64_loop_o2,
    );
    let ok_e = emit_fill_into_block(
        func,
        else_blk,
        top_cl.exit,
        &format!("{hname}.f"),
        &top_dst,
        &top_cl.iv_ty,
        &trips,
        elem_size,
        &ty,
        &v_else,
        align,
        memfill64_loop_o2,
    );
    if ok_t && ok_e {
        clear_loop_blocks(func, top_lp);
        done_headers.insert(top_lp.header);
        true
    } else {
        false
    }
}

fn can_lower_fill_o2(trips: &FillTrips, ty: &Ty, val: &Val, elem_size: u64) -> bool {
    if !is_supported_fill_ty(ty) {
        return false;
    }
    if let Some(bits) = fill_bits(ty, val) {
        if let Some(byte) = uniform_byte(bits, elem_size) {
            return match trips {
                FillTrips::Const(0) => true,
                FillTrips::Const(n) => {
                    let Some(len) = n.checked_mul(elem_size) else {
                        return false;
                    };
                    len <= i64::MAX as u64 && (len >= 4 || byte == 0)
                }
                FillTrips::Runtime { .. } => true,
            };
        }
    }
    if elem_size == 1 {
        return match trips {
            FillTrips::Const(n) => *n >= 4 && *n <= i64::MAX as u64,
            FillTrips::Runtime { .. } => true,
        };
    }
    // Non-uniform 2, 4, or 8 byte fill.
    match trips {
        FillTrips::Const(0) => true,
        FillTrips::Const(n) => {
            let Some(len) = n.checked_mul(elem_size) else {
                return false;
            };
            len <= i64::MAX as u64 && len >= 16
        }
        FillTrips::Runtime { .. } => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_fill_into_block(
    func: &mut Function,
    blk: BlockId,
    exit: BlockId,
    hname: &str,
    dst: &ContigPtr,
    iv_ty: &Ty,
    trips: &FillTrips,
    elem_size: u64,
    ty: &Ty,
    val: &Val,
    align: u64,
    memfill64_loop_o2: bool,
) -> bool {
    // 1. Constant uniform-byte fill -> MemZero / llvm.memset.
    if let Some(bits) = fill_bits(ty, val) {
        if let Some(byte) = uniform_byte(bits, elem_size) {
            let ptr = emit_start_ptr(func, blk, &dst.start, iv_ty);
            match trips {
                FillTrips::Const(0) => return true,
                FillTrips::Const(n) => {
                    let len = n * elem_size;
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
                        emit_memset_call(
                            func,
                            blk,
                            ptr,
                            Val::Int(u128::from(byte)),
                            Val::Int(u128::from(len)),
                        );
                    }
                    return true;
                }
                FillTrips::Runtime { cl, inner_mult } => {
                    let t = emit_trips_i64(func, blk, cl);
                    let len = emit_byte_len_i64(func, blk, t, inner_mult * elem_size);
                    emit_memset_call(func, blk, ptr, Val::Int(u128::from(byte)), len);
                    return true;
                }
            }
        }
    }

    // 2. Runtime loop-invariant 1-byte fill -> llvm.memset.
    if elem_size == 1 {
        let ptr = emit_start_ptr(func, blk, &dst.start, iv_ty);
        let bval = ensure_i8_val(func, blk, ty, val.clone());
        match trips {
            FillTrips::Const(0) => return true,
            FillTrips::Const(n) => {
                emit_memset_call(func, blk, ptr, bval, Val::Int(u128::from(*n)));
                return true;
            }
            FillTrips::Runtime { cl, inner_mult } => {
                let t = emit_trips_i64(func, blk, cl);
                let len = emit_byte_len_i64(func, blk, t, *inner_mult);
                emit_memset_call(func, blk, ptr, bval, len);
                return true;
            }
        }
    }

    // 3. Multi-byte (2/4/8) fill -> SSE2 movdqu via llvm.hcc.memfill64.p0.i64.
    let pat64 = emit_pat64(func, blk, ty, val, elem_size);
    let base_ptr = emit_start_ptr(func, blk, &dst.start, iv_ty);
    let wide_align = align.max(1);

    match trips {
        FillTrips::Const(0) => true,
        FillTrips::Const(n) => {
            let total_bytes = n * elem_size;
            if total_bytes <= MEMFILL64_MAX || memfill64_loop_o2 {
                let wide_bytes = total_bytes & !7;
                if wide_bytes > 0 {
                    emit_memfill64_call(func, blk, base_ptr.clone(), pat64, wide_bytes);
                }
                emit_scalar_const_tail(
                    func,
                    blk,
                    &base_ptr,
                    wide_bytes,
                    total_bytes - wide_bytes,
                    elem_size,
                    ty,
                    val,
                    wide_align,
                );
                return true;
            }

            // Large constant fill: 64-byte-per-iteration SSE2 movdqu loop + exact tail.
            let chunks64 = total_bytes / 64;
            let rem_after_64 = total_bytes % 64;
            let rem_wide8 = rem_after_64 & !7;
            let rem_scalar = rem_after_64 & 7;

            let wloop = BlockId(func.blocks.len() as u32);
            let wname = fresh_name(func, &format!("{hname}.vfill"));
            let wtail = BlockId(func.blocks.len() as u32 + 1);
            let tname = fresh_name(func, &format!("{hname}.vtail"));

            let wiv = fresh_vreg(func, Ty::Int(64));
            let wptr = fresh_vreg(func, Ty::Ptr);
            let wnext = fresh_vreg(func, Ty::Int(64));
            let wcmp = fresh_vreg(func, Ty::Int(1));

            let loop_exit = if rem_after_64 == 0 { exit } else { wtail };
            func.blocks[blk.0 as usize].term = Term::Br(wloop);
            func.blocks.push(Block {
                name: wname,
                insts: vec![
                    Inst {
                        def: Some(wiv),
                        op: Op::Phi {
                            ty: Ty::Int(64),
                            incoming: vec![(Val::Int(0), blk), (Val::Reg(wnext), wloop)],
                        },
                    },
                    Inst {
                        def: Some(wptr),
                        op: Op::PtrIndex {
                            base: base_ptr.clone(),
                            index_ty: Ty::Int(64),
                            index: Val::Reg(wiv),
                            scale: 64,
                        },
                    },
                    Inst {
                        def: None,
                        op: Op::Call {
                            ret: Ty::Void,
                            ret_attrs: ArgAttrs::default(),
                            callee: Callee::Direct("llvm.hcc.memfill64.p0.i64".to_string()),
                            sig: None,
                            args: vec![
                                (Ty::Ptr, ArgAttrs::default(), Val::Reg(wptr)),
                                (Ty::Int(64), ArgAttrs::default(), pat64.clone()),
                                (Ty::Int(64), ArgAttrs::default(), Val::Int(64)),
                                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                            ],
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
                            b: Val::Int(u128::from(chunks64)),
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(wcmp), wloop, loop_exit),
                weights: Vec::new(),
            });

            if rem_after_64 > 0 {
                func.blocks.push(Block {
                    name: tname,
                    insts: Vec::new(),
                    term: Term::Br(exit),
                    weights: Vec::new(),
                });
                let tail_base_off = (chunks64 * 64) as i64;
                let tail_ptr = if rem_wide8 > 0 {
                    let tp = fresh_vreg(func, Ty::Ptr);
                    func.blocks[wtail.0 as usize].insts.push(Inst {
                        def: Some(tp),
                        op: Op::PtrOff {
                            base: base_ptr.clone(),
                            offset: tail_base_off,
                        },
                    });
                    emit_memfill64_call(func, wtail, Val::Reg(tp), pat64, rem_wide8);
                    tp
                } else {
                    let tp = fresh_vreg(func, Ty::Ptr);
                    func.blocks[wtail.0 as usize].insts.push(Inst {
                        def: Some(tp),
                        op: Op::PtrOff {
                            base: base_ptr.clone(),
                            offset: tail_base_off,
                        },
                    });
                    tp
                };
                emit_scalar_const_tail(
                    func,
                    wtail,
                    &Val::Reg(tail_ptr),
                    rem_wide8,
                    rem_scalar,
                    elem_size,
                    ty,
                    val,
                    wide_align,
                );
            }
            true
        }
        FillTrips::Runtime { cl, inner_mult } => {
            let t = emit_trips_i64(func, blk, cl);
            let total_elems = if *inner_mult == 1 {
                t
            } else {
                emit_byte_len_i64(func, blk, t, *inner_mult)
            };
            let elems_per_64 = 64 / elem_size;
            let shift64 = elems_per_64.trailing_zeros();

            let chunks64 = fresh_vreg(func, Ty::Int(64));
            let has_wide = fresh_vreg(func, Ty::Int(1));
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(chunks64),
                op: Op::Bin {
                    op: BinOp::LShr,
                    ty: Ty::Int(64),
                    a: total_elems.clone(),
                    b: Val::Int(u128::from(shift64)),
                },
            });
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(has_wide),
                op: Op::ICmp {
                    pred: "ne",
                    ty: Ty::Int(64),
                    a: Val::Reg(chunks64),
                    b: Val::Int(0),
                },
            });

            let wloop = BlockId(func.blocks.len() as u32);
            let wname = fresh_name(func, &format!("{hname}.vfill"));
            let tail_chk = BlockId(func.blocks.len() as u32 + 1);
            let tcname = fresh_name(func, &format!("{hname}.vtchk"));
            let tloop = BlockId(func.blocks.len() as u32 + 2);
            let tlname = fresh_name(func, &format!("{hname}.vtloop"));

            func.blocks[blk.0 as usize].term = Term::CondBr(Val::Reg(has_wide), wloop, tail_chk);

            let wiv = fresh_vreg(func, Ty::Int(64));
            let wptr = fresh_vreg(func, Ty::Ptr);
            let wnext = fresh_vreg(func, Ty::Int(64));
            let wcmp = fresh_vreg(func, Ty::Int(1));
            func.blocks.push(Block {
                name: wname,
                insts: vec![
                    Inst {
                        def: Some(wiv),
                        op: Op::Phi {
                            ty: Ty::Int(64),
                            incoming: vec![(Val::Int(0), blk), (Val::Reg(wnext), wloop)],
                        },
                    },
                    Inst {
                        def: Some(wptr),
                        op: Op::PtrIndex {
                            base: base_ptr.clone(),
                            index_ty: Ty::Int(64),
                            index: Val::Reg(wiv),
                            scale: 64,
                        },
                    },
                    Inst {
                        def: None,
                        op: Op::Call {
                            ret: Ty::Void,
                            ret_attrs: ArgAttrs::default(),
                            callee: Callee::Direct("llvm.hcc.memfill64.p0.i64".to_string()),
                            sig: None,
                            args: vec![
                                (Ty::Ptr, ArgAttrs::default(), Val::Reg(wptr)),
                                (Ty::Int(64), ArgAttrs::default(), pat64),
                                (Ty::Int(64), ArgAttrs::default(), Val::Int(64)),
                                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
                            ],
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
                            b: Val::Reg(chunks64),
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(wcmp), wloop, tail_chk),
                weights: Vec::new(),
            });

            let done_elems = fresh_vreg(func, Ty::Int(64));
            let has_tail = fresh_vreg(func, Ty::Int(1));
            func.blocks.push(Block {
                name: tcname,
                insts: vec![
                    Inst {
                        def: Some(done_elems),
                        op: Op::Bin {
                            op: BinOp::Shl,
                            ty: Ty::Int(64),
                            a: Val::Reg(chunks64),
                            b: Val::Int(u128::from(shift64)),
                        },
                    },
                    Inst {
                        def: Some(has_tail),
                        op: Op::ICmp {
                            pred: "ult",
                            ty: Ty::Int(64),
                            a: Val::Reg(done_elems),
                            b: total_elems.clone(),
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(has_tail), tloop, exit),
                weights: Vec::new(),
            });

            let tiv = fresh_vreg(func, Ty::Int(64));
            let tptr = fresh_vreg(func, Ty::Ptr);
            let tnext = fresh_vreg(func, Ty::Int(64));
            let tcmp = fresh_vreg(func, Ty::Int(1));
            func.blocks.push(Block {
                name: tlname,
                insts: vec![
                    Inst {
                        def: Some(tiv),
                        op: Op::Phi {
                            ty: Ty::Int(64),
                            incoming: vec![
                                (Val::Reg(done_elems), tail_chk),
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
                            ty: ty.clone(),
                            val: val.clone(),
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
                            b: total_elems,
                        },
                    },
                ],
                term: Term::CondBr(Val::Reg(tcmp), tloop, exit),
                weights: Vec::new(),
            });
            true
        }
    }
}

fn fresh_vreg(func: &mut Function, ty: Ty) -> VReg {
    let r = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(ty);
    r
}

fn ensure_i8_val(func: &mut Function, blk: BlockId, ty: &Ty, val: Val) -> Val {
    if *ty == Ty::Int(8) {
        return val;
    }
    if let Val::Int(n) = val {
        return Val::Int(n & 0xff);
    }
    let r = fresh_vreg(func, Ty::Int(8));
    func.blocks[blk.0 as usize].insts.push(Inst {
        def: Some(r),
        op: Op::Cast {
            op: CastOp::ZExt,
            from: ty.clone(),
            to: Ty::Int(8),
            a: val,
        },
    });
    Val::Reg(r)
}

fn emit_pat64(func: &mut Function, blk: BlockId, ty: &Ty, val: &Val, elem_size: u64) -> Val {
    if let Some(bits) = fill_bits(ty, val) {
        let c64 = match elem_size {
            2 => {
                let v = bits & 0xffff;
                v | (v << 16) | (v << 32) | (v << 48)
            }
            4 => {
                let v = bits & 0xffff_ffff;
                v | (v << 32)
            }
            _ => bits,
        };
        return Val::Int(u128::from(c64));
    }

    match elem_size {
        8 => match ty {
            Ty::Int(64) => val.clone(),
            Ty::F64 => {
                let r = fresh_vreg(func, Ty::Int(64));
                func.blocks[blk.0 as usize].insts.push(Inst {
                    def: Some(r),
                    op: Op::Cast {
                        op: CastOp::Bitcast,
                        from: Ty::F64,
                        to: Ty::Int(64),
                        a: val.clone(),
                    },
                });
                Val::Reg(r)
            }
            Ty::Ptr => {
                let r = fresh_vreg(func, Ty::Int(64));
                func.blocks[blk.0 as usize].insts.push(Inst {
                    def: Some(r),
                    op: Op::Cast {
                        op: CastOp::PtrToInt,
                        from: Ty::Ptr,
                        to: Ty::Int(64),
                        a: val.clone(),
                    },
                });
                Val::Reg(r)
            }
            _ => val.clone(),
        },
        4 => {
            let v32 = if *ty == Ty::F32 {
                let r = fresh_vreg(func, Ty::Int(32));
                func.blocks[blk.0 as usize].insts.push(Inst {
                    def: Some(r),
                    op: Op::Cast {
                        op: CastOp::Bitcast,
                        from: Ty::F32,
                        to: Ty::Int(32),
                        a: val.clone(),
                    },
                });
                Val::Reg(r)
            } else {
                val.clone()
            };
            let z = fresh_vreg(func, Ty::Int(64));
            let hi = fresh_vreg(func, Ty::Int(64));
            let pat = fresh_vreg(func, Ty::Int(64));
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(z),
                op: Op::Cast {
                    op: CastOp::ZExt,
                    from: Ty::Int(32),
                    to: Ty::Int(64),
                    a: v32,
                },
            });
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(hi),
                op: Op::Bin {
                    op: BinOp::Shl,
                    ty: Ty::Int(64),
                    a: Val::Reg(z),
                    b: Val::Int(32),
                },
            });
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(pat),
                op: Op::Bin {
                    op: BinOp::Or,
                    ty: Ty::Int(64),
                    a: Val::Reg(hi),
                    b: Val::Reg(z),
                },
            });
            Val::Reg(pat)
        }
        _ => {
            let z = fresh_vreg(func, Ty::Int(64));
            let pat = fresh_vreg(func, Ty::Int(64));
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(z),
                op: Op::Cast {
                    op: CastOp::ZExt,
                    from: Ty::Int(16),
                    to: Ty::Int(64),
                    a: val.clone(),
                },
            });
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(pat),
                op: Op::Bin {
                    op: BinOp::Mul,
                    ty: Ty::Int(64),
                    a: Val::Reg(z),
                    b: Val::Int(0x0001_0001_0001_0001),
                },
            });
            Val::Reg(pat)
        }
    }
}

fn emit_memset_call(func: &mut Function, blk: BlockId, ptr: Val, byte: Val, len: Val) {
    func.blocks[blk.0 as usize].insts.push(Inst {
        def: None,
        op: Op::Call {
            ret: Ty::Void,
            ret_attrs: ArgAttrs::default(),
            callee: Callee::Direct("llvm.memset.p0.i64".to_string()),
            sig: None,
            args: vec![
                (Ty::Ptr, ArgAttrs::default(), ptr),
                (Ty::Int(8), ArgAttrs::default(), byte),
                (Ty::Int(64), ArgAttrs::default(), len),
                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
            ],
        },
    });
}

fn emit_memfill64_call(func: &mut Function, blk: BlockId, ptr: Val, pat64: Val, bytes: u64) {
    func.blocks[blk.0 as usize].insts.push(Inst {
        def: None,
        op: Op::Call {
            ret: Ty::Void,
            ret_attrs: ArgAttrs::default(),
            callee: Callee::Direct("llvm.hcc.memfill64.p0.i64".to_string()),
            sig: None,
            args: vec![
                (Ty::Ptr, ArgAttrs::default(), ptr),
                (Ty::Int(64), ArgAttrs::default(), pat64),
                (
                    Ty::Int(64),
                    ArgAttrs::default(),
                    Val::Int(u128::from(bytes)),
                ),
                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
            ],
        },
    });
}

#[allow(clippy::too_many_arguments)]
fn emit_scalar_const_tail(
    func: &mut Function,
    blk: BlockId,
    base_ptr: &Val,
    start_off: u64,
    rem_bytes: u64,
    elem_size: u64,
    ty: &Ty,
    val: &Val,
    align: u64,
) {
    let mut off = start_off;
    let end = start_off + rem_bytes;
    while off + elem_size <= end {
        let p = if off == 0 {
            base_ptr.clone()
        } else {
            let r = fresh_vreg(func, Ty::Ptr);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(r),
                op: Op::PtrOff {
                    base: base_ptr.clone(),
                    offset: off as i64,
                },
            });
            Val::Reg(r)
        };
        func.blocks[blk.0 as usize].insts.push(Inst {
            def: None,
            op: Op::Store {
                ty: ty.clone(),
                val: val.clone(),
                ptr: p,
                align,
                volatile: false,
                atomic: None,
            },
        });
        off += elem_size;
    }
}

fn clear_loop_blocks(func: &mut Function, lp: &Loop) {
    for &b in &lp.blocks {
        func.blocks[b.0 as usize].insts.clear();
        func.blocks[b.0 as usize].term = Term::Unreachable;
    }
}

// ---------------------------------------------------------------------------
// M59 (`periodic_fill_o2`): general repeating constant-pattern array fills
// ---------------------------------------------------------------------------

fn periodic_mask(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else if bits == 0 {
        0
    } else {
        (1u128 << bits) - 1
    }
}

fn periodic_sext(bits: u128, w: u32) -> i128 {
    let shift = 128 - w.min(128);
    ((bits as i128) << shift) >> shift
}

fn is_iv_or_cast_of_iv(val: &Val, iv: VReg, def_inst: &FastMap<VReg, &Inst>, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    let Val::Reg(r) = val else {
        return false;
    };
    if *r == iv {
        return true;
    }
    let Some(inst) = def_inst.get(r) else {
        return false;
    };
    match &inst.op {
        Op::Cast {
            op: CastOp::Trunc | CastOp::ZExt | CastOp::SExt,
            from: Ty::Int(fw),
            to: Ty::Int(tw),
            a,
        } if *fw >= 8 && *tw >= 8 => is_iv_or_cast_of_iv(a, iv, def_inst, depth + 1),
        _ => false,
    }
}

/// Check that `val` is a pure function solely of `iv mod period` (for power-of-two
/// `period` in {2, 4, 8}) and constants.
fn depends_only_on_iv_mod(
    val: &Val,
    iv: VReg,
    period: u64,
    iv_nonneg: bool,
    def_inst: &FastMap<VReg, &Inst>,
    depth: usize,
) -> bool {
    if depth > 16 {
        return false;
    }
    match val {
        Val::Int(_) | Val::Zero => true,
        Val::Reg(r) => {
            if *r == iv {
                // Raw IV is not periodic mod `period`.
                return false;
            }
            let Some(inst) = def_inst.get(r) else {
                return false;
            };
            match &inst.op {
                Op::Bin {
                    op: BinOp::And,
                    ty: Ty::Int(_),
                    a,
                    b,
                } => {
                    let check_mask = |other: &Val, mask: u128| -> bool {
                        let m = mask as u64;
                        let span = m.wrapping_add(1);
                        m < period
                            && span.is_power_of_two()
                            && period % span == 0
                            && is_iv_or_cast_of_iv(other, iv, def_inst, 0)
                    };
                    match (a, b) {
                        (other, Val::Int(k)) if check_mask(other, *k) => true,
                        (Val::Int(k), other) if check_mask(other, *k) => true,
                        _ => {
                            depends_only_on_iv_mod(a, iv, period, iv_nonneg, def_inst, depth + 1)
                                && depends_only_on_iv_mod(
                                    b,
                                    iv,
                                    period,
                                    iv_nonneg,
                                    def_inst,
                                    depth + 1,
                                )
                        }
                    }
                }
                Op::Bin {
                    op: BinOp::URem,
                    ty: Ty::Int(_),
                    a,
                    b: Val::Int(d),
                } if *d > 0
                    && (*d as u64) <= period
                    && period % (*d as u64) == 0
                    && is_iv_or_cast_of_iv(a, iv, def_inst, 0) =>
                {
                    true
                }
                Op::Bin {
                    op: BinOp::SRem,
                    ty: Ty::Int(_),
                    a,
                    b: Val::Int(d),
                } if iv_nonneg
                    && *d > 0
                    && (*d as u64) <= period
                    && period % (*d as u64) == 0
                    && is_iv_or_cast_of_iv(a, iv, def_inst, 0) =>
                {
                    true
                }
                Op::Bin {
                    op,
                    ty: Ty::Int(w),
                    a,
                    b,
                } if *w <= 64
                    && !matches!(
                        op,
                        BinOp::SDiv
                            | BinOp::UDiv
                            | BinOp::SRem
                            | BinOp::URem
                            | BinOp::FAdd
                            | BinOp::FSub
                            | BinOp::FMul
                            | BinOp::FDiv
                            | BinOp::FRem
                    ) =>
                {
                    depends_only_on_iv_mod(a, iv, period, iv_nonneg, def_inst, depth + 1)
                        && depends_only_on_iv_mod(b, iv, period, iv_nonneg, def_inst, depth + 1)
                }
                Op::ICmp {
                    ty: Ty::Int(w),
                    a,
                    b,
                    ..
                } if *w <= 64 => {
                    depends_only_on_iv_mod(a, iv, period, iv_nonneg, def_inst, depth + 1)
                        && depends_only_on_iv_mod(b, iv, period, iv_nonneg, def_inst, depth + 1)
                }
                Op::Cast {
                    op: CastOp::Trunc | CastOp::ZExt | CastOp::SExt,
                    from: Ty::Int(fw),
                    to: Ty::Int(tw),
                    a,
                } if *fw <= 64 && *tw <= 64 => {
                    depends_only_on_iv_mod(a, iv, period, iv_nonneg, def_inst, depth + 1)
                }
                Op::Select {
                    ty: Ty::Int(w),
                    cond,
                    a,
                    b,
                } if *w <= 64 => {
                    depends_only_on_iv_mod(cond, iv, period, iv_nonneg, def_inst, depth + 1)
                        && depends_only_on_iv_mod(a, iv, period, iv_nonneg, def_inst, depth + 1)
                        && depends_only_on_iv_mod(b, iv, period, iv_nonneg, def_inst, depth + 1)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Evaluate a pure integer BIR DAG at a concrete IV value `iv_val`.
fn eval_periodic_expr(
    val: &Val,
    iv: VReg,
    iv_val: u128,
    def_inst: &FastMap<VReg, &Inst>,
    depth: usize,
) -> Option<u128> {
    if depth > 20 {
        return None;
    }
    match val {
        Val::Int(k) => Some(*k),
        Val::Zero => Some(0),
        Val::Reg(r) => {
            if *r == iv {
                return Some(iv_val);
            }
            let inst = def_inst.get(r)?;
            match &inst.op {
                Op::Bin {
                    op,
                    ty: Ty::Int(w),
                    a,
                    b,
                } if *w <= 64 => {
                    let m = periodic_mask(*w);
                    let va = eval_periodic_expr(a, iv, iv_val, def_inst, depth + 1)? & m;
                    let vb = eval_periodic_expr(b, iv, iv_val, def_inst, depth + 1)? & m;
                    let res = match op {
                        BinOp::Add => va.wrapping_add(vb),
                        BinOp::Sub => va.wrapping_sub(vb),
                        BinOp::Mul => va.wrapping_mul(vb),
                        BinOp::And => va & vb,
                        BinOp::Or => va | vb,
                        BinOp::Xor => va ^ vb,
                        BinOp::Shl => va.wrapping_shl((vb as u32).min(*w)),
                        BinOp::LShr => va.wrapping_shr((vb as u32).min(*w)),
                        BinOp::AShr => {
                            let s = periodic_sext(va, *w);
                            (s >> ((vb as u32).min(w.saturating_sub(1)))) as u128
                        }
                        BinOp::URem => {
                            if vb == 0 {
                                return None;
                            }
                            va % vb
                        }
                        BinOp::SRem => {
                            let sb = periodic_sext(vb, *w);
                            if sb == 0 {
                                return None;
                            }
                            (periodic_sext(va, *w).wrapping_rem(sb)) as u128
                        }
                        _ => return None,
                    };
                    Some(res & m)
                }
                Op::ICmp {
                    pred,
                    ty: Ty::Int(w),
                    a,
                    b,
                } if *w <= 64 => {
                    let m = periodic_mask(*w);
                    let va = eval_periodic_expr(a, iv, iv_val, def_inst, depth + 1)? & m;
                    let vb = eval_periodic_expr(b, iv, iv_val, def_inst, depth + 1)? & m;
                    let sa = periodic_sext(va, *w);
                    let sb = periodic_sext(vb, *w);
                    let bit = match *pred {
                        "eq" => va == vb,
                        "ne" => va != vb,
                        "ult" => va < vb,
                        "ule" => va <= vb,
                        "ugt" => va > vb,
                        "uge" => va >= vb,
                        "slt" => sa < sb,
                        "sle" => sa <= sb,
                        "sgt" => sa > sb,
                        "sge" => sa >= sb,
                        _ => return None,
                    };
                    Some(u128::from(bit))
                }
                Op::Cast {
                    op,
                    from: Ty::Int(fw),
                    to: Ty::Int(tw),
                    a,
                } if *fw <= 64 && *tw <= 64 => {
                    let va = eval_periodic_expr(a, iv, iv_val, def_inst, depth + 1)?
                        & periodic_mask(*fw);
                    let tm = periodic_mask(*tw);
                    match op {
                        CastOp::Trunc | CastOp::ZExt => Some(va & tm),
                        CastOp::SExt => Some((periodic_sext(va, *fw) as u128) & tm),
                        _ => None,
                    }
                }
                Op::Select {
                    ty: Ty::Int(w),
                    cond,
                    a,
                    b,
                } if *w <= 64 => {
                    let c = eval_periodic_expr(cond, iv, iv_val, def_inst, depth + 1)? & 1;
                    let v = if c != 0 {
                        eval_periodic_expr(a, iv, iv_val, def_inst, depth + 1)?
                    } else {
                        eval_periodic_expr(b, iv, iv_val, def_inst, depth + 1)?
                    };
                    Some(v & periodic_mask(*w))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn iv_is_nonneg_over_loop(cl: &CountedLoop, trips: u64) -> bool {
    let Val::Int(init) = cl.init else {
        return false;
    };
    let s_init = sext_val(init, cl.iv_bits);
    if s_init < 0 {
        return false;
    }
    let max_pos = if cl.iv_bits >= 64 {
        i64::MAX
    } else {
        (1i64 << (cl.iv_bits - 1)) - 1
    };
    (s_init as u64).saturating_add(trips.saturating_sub(1)) <= max_pos as u64
}

fn find_periodic_sequence(
    val: &Val,
    cl: &CountedLoop,
    trips: u64,
    elem_size: u64,
    def_inst: &FastMap<VReg, &Inst>,
) -> Option<(usize, Vec<u64>)> {
    let Val::Int(init) = cl.init else {
        return None;
    };
    let iv_mask = periodic_mask(cl.iv_bits);
    let iv_nonneg = iv_is_nonneg_over_loop(cl, trips);
    let elem_mask = if elem_size >= 8 {
        u64::MAX
    } else {
        (1u64 << (elem_size * 8)) - 1
    };
    for &p in &[2u64, 4, 8] {
        if p * elem_size > 16 {
            continue;
        }
        if !depends_only_on_iv_mod(val, cl.iv, p, iv_nonneg, def_inst, 0) {
            continue;
        }
        let mut seq = Vec::with_capacity(p as usize);
        let mut ok = true;
        for k in 0..p {
            let iv_v = init.wrapping_add(u128::from(k)) & iv_mask;
            let Some(res) = eval_periodic_expr(val, cl.iv, iv_v, def_inst, 0) else {
                ok = false;
                break;
            };
            seq.push((res as u64) & elem_mask);
        }
        if ok {
            return Some((p as usize, seq));
        }
    }
    None
}

fn emit_memfill128_call(func: &mut Function, blk: BlockId, ptr: Val, lo: u64, hi: u64, bytes: u64) {
    func.blocks[blk.0 as usize].insts.push(Inst {
        def: None,
        op: Op::Call {
            ret: Ty::Void,
            ret_attrs: ArgAttrs::default(),
            callee: Callee::Direct("llvm.hcc.memfill128.p0.i64".to_string()),
            sig: None,
            args: vec![
                (Ty::Ptr, ArgAttrs::default(), ptr),
                (Ty::Int(64), ArgAttrs::default(), Val::Int(u128::from(lo))),
                (Ty::Int(64), ArgAttrs::default(), Val::Int(u128::from(hi))),
                (
                    Ty::Int(64),
                    ArgAttrs::default(),
                    Val::Int(u128::from(bytes)),
                ),
                (Ty::Int(1), ArgAttrs::default(), Val::Int(0)),
            ],
        },
    });
}

fn emit_periodic_byte_tail(
    func: &mut Function,
    blk: BlockId,
    base_ptr: &Val,
    start_off: u64,
    rem_bytes: u64,
    pat16: &[u8; 16],
    align: u64,
) {
    let mut off = start_off;
    let end = start_off + rem_bytes;
    let mut idx = (start_off % 16) as usize;
    while off < end {
        let left = end - off;
        let (sz, ty, val_u64) = if left >= 8 {
            let mut b = [0u8; 8];
            for (j, slot) in b.iter_mut().enumerate() {
                *slot = pat16[(idx + j) % 16];
            }
            (8u64, Ty::Int(64), u64::from_le_bytes(b))
        } else if left >= 4 {
            let mut b = [0u8; 4];
            for (j, slot) in b.iter_mut().enumerate() {
                *slot = pat16[(idx + j) % 16];
            }
            (4u64, Ty::Int(32), u64::from(u32::from_le_bytes(b)))
        } else if left >= 2 {
            let mut b = [0u8; 2];
            for (j, slot) in b.iter_mut().enumerate() {
                *slot = pat16[(idx + j) % 16];
            }
            (2u64, Ty::Int(16), u64::from(u16::from_le_bytes(b)))
        } else {
            (1u64, Ty::Int(8), u64::from(pat16[idx % 16]))
        };
        let p = if off == 0 {
            base_ptr.clone()
        } else {
            let r = fresh_vreg(func, Ty::Ptr);
            func.blocks[blk.0 as usize].insts.push(Inst {
                def: Some(r),
                op: Op::PtrOff {
                    base: base_ptr.clone(),
                    offset: off as i64,
                },
            });
            Val::Reg(r)
        };
        func.blocks[blk.0 as usize].insts.push(Inst {
            def: None,
            op: Op::Store {
                ty,
                val: Val::Int(u128::from(val_u64)),
                ptr: p,
                align: align.min(sz).max(1),
                volatile: false,
                atomic: None,
            },
        });
        off += sz;
        idx = (idx + sz as usize) % 16;
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_periodic_pattern(
    func: &mut Function,
    lp: &Loop,
    cl: &CountedLoop,
    dst: ContigPtr,
    _st_ty: Ty,
    st_align: u64,
    elem_size: u64,
    period: usize,
    seq: &[u64],
    trips: u64,
    loops: &[Loop],
    preds: &[Vec<BlockId>],
    fm: &FuncMem,
    done_headers: &mut FastSet<BlockId>,
    memfill64_loop_o2: bool,
) -> bool {
    let byte_period = period * (elem_size as usize);
    if !matches!(byte_period, 2 | 4 | 8 | 16) {
        return false;
    }
    let mut pat16 = [0u8; 16];
    let mut raw = Vec::with_capacity(byte_period);
    for &v in seq {
        let le = v.to_le_bytes();
        raw.extend_from_slice(&le[..elem_size as usize]);
    }
    for (i, slot) in pat16.iter_mut().enumerate() {
        *slot = raw[i % byte_period];
    }
    let lo = u64::from_le_bytes(pat16[0..8].try_into().unwrap());
    let hi = u64::from_le_bytes(pat16[8..16].try_into().unwrap());

    // Only collapse enclosing contiguous outer loops when `trips` is an exact
    // multiple of `period`, so the repeating phase continues seamlessly across
    // outer rows.
    let (top_lp, top_cl, top_dst, total_trips) = if trips % (period as u64) == 0 {
        let (tlp, tcl, tdst, ft) =
            climb_fill_nest(func, lp, cl, dst, elem_size, &[], loops, preds, fm);
        match ft {
            FillTrips::Const(n) => (tlp, tcl, tdst, n),
            FillTrips::Runtime { .. } => return false,
        }
    } else {
        (lp, cl.clone(), dst, trips)
    };

    let Some(total_bytes) = total_trips.checked_mul(elem_size) else {
        return false;
    };
    if total_bytes < 16 {
        return false;
    }
    if total_bytes > MEMFILL64_MAX && !memfill64_loop_o2 && lo != hi {
        // memfill128_loop is always available in memops.rs when total_bytes > 256.
    }
    let Some((pre, _)) = ensure_preheader(func, top_lp) else {
        return false;
    };
    let blk = prepare_replacement_block(func, pre, &top_cl);
    let base_ptr = emit_start_ptr(func, blk, &top_dst.start, &top_cl.iv_ty);

    if lo == hi {
        // Byte-uniform check first.
        let b0 = pat16[0];
        if pat16.iter().all(|&b| b == b0) {
            if b0 == 0 && total_bytes <= AGGREGATE_MAX {
                func.blocks[blk.0 as usize].insts.push(Inst {
                    def: None,
                    op: Op::MemZero {
                        ptr: base_ptr,
                        size: total_bytes,
                        align: st_align.max(1),
                        volatile: false,
                    },
                });
            } else {
                emit_memset_call(
                    func,
                    blk,
                    base_ptr,
                    Val::Int(u128::from(b0)),
                    Val::Int(u128::from(total_bytes)),
                );
            }
        } else {
            let wide_bytes = total_bytes & !7;
            if wide_bytes > 0 {
                emit_memfill64_call(
                    func,
                    blk,
                    base_ptr.clone(),
                    Val::Int(u128::from(lo)),
                    wide_bytes,
                );
            }
            emit_periodic_byte_tail(
                func,
                blk,
                &base_ptr,
                wide_bytes,
                total_bytes - wide_bytes,
                &pat16,
                st_align,
            );
        }
    } else {
        let wide_bytes = total_bytes & !15;
        if wide_bytes > 0 {
            emit_memfill128_call(func, blk, base_ptr.clone(), lo, hi, wide_bytes);
        }
        emit_periodic_byte_tail(
            func,
            blk,
            &base_ptr,
            wide_bytes,
            total_bytes - wide_bytes,
            &pat16,
            st_align,
        );
    }

    clear_loop_blocks(func, top_lp);
    done_headers.insert(top_lp.header);
    true
}
