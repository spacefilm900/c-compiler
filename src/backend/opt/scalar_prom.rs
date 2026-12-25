//! M57: loop-carried scalar register promotion (`scalar_prom_o2`).
//!
//! Promotes loop-invariant scalar memory locations (writable distinct globals
//! within known `safe_size`, or non-escaping static entry-block `alloca`s at
//! constant in-bounds offset) that are stored inside a natural loop with no
//! aliasing accesses, calls, atomics, volatiles, or indirect branches into a
//! temporary entry `alloca` loaded in the preheader and stored back on
//! dedicated loop exits, then runs `mem2reg` to build minimal SSA phis.
//!
//! C11 data-race-free must-store soundness: a location is promoted only when
//! every exiting block is dominated by a matching store, OR when a top-tested
//! loop header is proven to enter the body on iteration 1 (evaluating its
//! `ICmp` on preheader phi inputs) and every latch and non-header exit is
//! dominated by a matching store. No speculative store is ever introduced on a
//! 0-trip or non-storing path.

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{dominates, dominators, predecessors};
use super::licm::{
    addrs_may_alias, ensure_preheader, natural_loops, scalar_load_bytes, FuncMem, Loop, MemAddr,
    MemBase,
};
use super::loadelim::Globals;
use super::mem2reg;

const MAX_LOOP_BLOCKS: usize = 64;
const MAX_PROMOTED_PER_LOOP: usize = 4;

fn fresh_vreg(func: &mut Function, ty: Ty) -> VReg {
    let id = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(ty);
    id
}

fn fits_scalar_prom(ty: &Ty) -> bool {
    match ty {
        Ty::Int(bits) => *bits <= 64,
        Ty::Ptr | Ty::F32 | Ty::F64 => true,
        _ => false,
    }
}

fn eval_const_icmp(pred: &str, bits: u32, a: u128, b: u128) -> Option<bool> {
    if bits == 0 {
        return None;
    }
    let mask = if bits >= 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    };
    let au = a & mask;
    let bu = b & mask;
    let sext = |x: u128| -> i128 {
        if bits >= 128 {
            x as i128
        } else {
            let shift = 128 - bits;
            ((x << shift) as i128) >> shift
        }
    };
    Some(match pred {
        "eq" => au == bu,
        "ne" => au != bu,
        "ult" => au < bu,
        "ule" => au <= bu,
        "ugt" => au > bu,
        "uge" => au >= bu,
        "slt" => sext(au) < sext(bu),
        "sle" => sext(au) <= sext(bu),
        "sgt" => sext(au) > sext(bu),
        "sge" => sext(au) >= sext(bu),
        _ => return None,
    })
}

/// Returns true if a top-tested loop header's conditional branch is guaranteed
/// to enter the loop body on the first iteration (evaluating its `ICmp` with
/// the preheader incoming values of any header `Phi`s).
fn header_enters_on_first_iter(func: &Function, lp: &Loop) -> bool {
    let hdr = &func.blocks[lp.header.0 as usize];
    let Term::CondBr(Val::Reg(cond), t_blk, f_blk) = &hdr.term else {
        return false;
    };
    let t_in = lp.blocks.contains(t_blk);
    let f_in = lp.blocks.contains(f_blk);
    if t_in == f_in {
        return false;
    }
    let Some(cmp_inst) = hdr.insts.iter().find(|i| i.def == Some(*cond)) else {
        return false;
    };
    let Op::ICmp {
        pred,
        ty: Ty::Int(bits),
        a,
        b,
    } = &cmp_inst.op
    else {
        return false;
    };
    let resolve_entry = |v: &Val| -> Option<u128> {
        match v {
            Val::Int(n) => Some(*n),
            Val::Reg(r) => {
                let phi = hdr.insts.iter().find(|i| i.def == Some(*r))?;
                let Op::Phi { incoming, .. } = &phi.op else {
                    return None;
                };
                let mut val: Option<u128> = None;
                for (iv, from) in incoming {
                    if !lp.blocks.contains(from) {
                        let Val::Int(n) = iv else {
                            return None;
                        };
                        if let Some(prev) = val {
                            if prev != *n {
                                return None;
                            }
                        } else {
                            val = Some(*n);
                        }
                    }
                }
                val
            }
            _ => None,
        }
    };
    let (Some(av), Some(bv)) = (resolve_entry(a), resolve_entry(b)) else {
        return false;
    };
    let Some(res) = eval_const_icmp(pred, *bits, av, bv) else {
        return false;
    };
    if res {
        t_in
    } else {
        f_in
    }
}

fn same_addr(a: &MemAddr, b: &MemAddr) -> bool {
    a.base == b.base && a.offset == b.offset
}

fn is_loop_invariant_ptr(ptr: &Val, lp: &Loop, def_block: &[Option<BlockId>]) -> bool {
    match ptr {
        Val::Sym(..) => true,
        Val::Reg(r) => match def_block.get(r.0 as usize).copied().flatten() {
            Some(b) => !lp.blocks.contains(&b),
            None => true, // function parameter
        },
        _ => false,
    }
}

struct Candidate {
    addr: MemAddr,
    ptr: Val,
    ty: Ty,
    bytes: u64,
    align: u64,
}

#[allow(clippy::too_many_arguments)]
fn collect_candidates(
    func: &Function,
    lp: &Loop,
    fm: &FuncMem,
    globals: &Globals,
    idom: &[Option<BlockId>],
    exiting_blocks: &[BlockId],
    def_block: &[Option<BlockId>],
    entry_alloca_sizes: &FastMap<VReg, u64>,
) -> Vec<Candidate> {
    // Reject loops with calls, inline asm, volatiles, atomics, or indirect branches.
    for &b in &lp.blocks {
        let blk = &func.blocks[b.0 as usize];
        if matches!(blk.term, Term::IndirectBr { .. }) {
            return Vec::new();
        }
        for inst in &blk.insts {
            match &inst.op {
                Op::Call { .. } | Op::AtomicRmw { .. } | Op::CmpXchg { .. } | Op::Fence { .. } => {
                    return Vec::new()
                }
                Op::Load { volatile: true, .. }
                | Op::Load {
                    atomic: Some(_), ..
                }
                | Op::Store { volatile: true, .. }
                | Op::Store {
                    atomic: Some(_), ..
                }
                | Op::MemZero { volatile: true, .. } => return Vec::new(),
                _ => {}
            }
        }
    }

    // Gather unique store candidates.
    let mut raw: Vec<Candidate> = Vec::new();
    for &b in &lp.blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            let Op::Store {
                ty,
                ptr,
                align,
                volatile: false,
                atomic: None,
                ..
            } = &inst.op
            else {
                continue;
            };
            if !fits_scalar_prom(ty) {
                continue;
            }
            let Some(bytes) = scalar_load_bytes(ty) else {
                continue;
            };
            if !is_loop_invariant_ptr(ptr, lp, def_block) {
                continue;
            }
            let addr = fm.addr_of(ptr);
            let Some(off) = addr.offset else {
                continue;
            };
            if off < 0 {
                continue;
            }
            let Some(end) = (off as u64).checked_add(bytes) else {
                continue;
            };
            let eligible_base = match &addr.base {
                MemBase::Global(g) => {
                    globals.is_distinct(g)
                        && !globals.is_const(g)
                        && globals.safe_size(g).is_some_and(|sz| end <= sz)
                }
                MemBase::Local(l) => {
                    !fm.escaped_locals.contains(l)
                        && entry_alloca_sizes.get(l).is_some_and(|&sz| end <= sz)
                }
                _ => false,
            };
            if !eligible_base {
                continue;
            }
            if raw.iter().any(|c| same_addr(&c.addr, &addr)) {
                continue;
            }
            raw.push(Candidate {
                addr,
                ptr: ptr.clone(),
                ty: ty.clone(),
                bytes,
                align: (*align).max(1),
            });
        }
    }

    let mut out = Vec::new();
    for cand in raw {
        if out.len() >= MAX_PROMOTED_PER_LOOP {
            break;
        }
        // Check all memory ops in loop: exact match (same addr & same ty) or no-alias.
        let mut ok = true;
        let mut store_blocks: Vec<BlockId> = Vec::new();
        for &b in &lp.blocks {
            for inst in &func.blocks[b.0 as usize].insts {
                match &inst.op {
                    Op::Load { ty, ptr, .. } => {
                        let a = fm.addr_of(ptr);
                        if same_addr(&a, &cand.addr) {
                            if *ty != cand.ty {
                                ok = false;
                                break;
                            }
                        } else if addrs_may_alias(
                            &cand.addr,
                            cand.bytes,
                            &a,
                            scalar_load_bytes(ty),
                            globals,
                            fm,
                        ) {
                            ok = false;
                            break;
                        }
                    }
                    Op::Store { ty, ptr, .. } => {
                        let a = fm.addr_of(ptr);
                        if same_addr(&a, &cand.addr) {
                            if *ty != cand.ty {
                                ok = false;
                                break;
                            }
                            store_blocks.push(b);
                        } else if addrs_may_alias(
                            &cand.addr,
                            cand.bytes,
                            &a,
                            scalar_load_bytes(ty),
                            globals,
                            fm,
                        ) {
                            ok = false;
                            break;
                        }
                    }
                    Op::MemZero { ptr, size, .. } => {
                        let a = fm.addr_of(ptr);
                        if addrs_may_alias(&cand.addr, cand.bytes, &a, Some(*size), globals, fm) {
                            ok = false;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if !ok {
                break;
            }
        }
        if !ok || store_blocks.is_empty() {
            continue;
        }
        // Must-store soundness: every exiting block must be dominated by at least
        // one block that stores to cand.addr, or a top-tested header is proven to
        // enter the body on iteration 1 and every latch and non-header exit is
        // dominated by a store.
        let all_exits_stored = exiting_blocks
            .iter()
            .all(|&eb| store_blocks.iter().any(|&sb| dominates(idom, sb, eb)));
        let top_tested_must_store = if !all_exits_stored && header_enters_on_first_iter(func, lp) {
            let latches_ok = lp.blocks.iter().all(|&b| {
                let jumps_to_hdr = func.blocks[b.0 as usize]
                    .term
                    .successors()
                    .contains(&lp.header);
                !jumps_to_hdr || store_blocks.iter().any(|&sb| dominates(idom, sb, b))
            });
            let non_hdr_exits_ok = exiting_blocks.iter().all(|&eb| {
                eb == lp.header || store_blocks.iter().any(|&sb| dominates(idom, sb, eb))
            });
            latches_ok && non_hdr_exits_ok
        } else {
            false
        };
        if !all_exits_stored && !top_tested_must_store {
            continue;
        }
        out.push(cand);
    }
    out
}

/// Promote loop-carried scalar memory accesses in `func` into registers.
/// Returns whether anything changed.
pub fn run(func: &mut Function, globals: &Globals) -> bool {
    if func.blocks.is_empty() || mem2reg::calls_setjmp(func) {
        return false;
    }

    let mut any_changed = false;
    let mut done_headers: FastSet<BlockId> = FastSet::default();

    loop {
        let preds = predecessors(func);
        let idom = dominators(func, &preds);
        let mut loops = natural_loops(func, &preds, &idom);
        if loops.is_empty() {
            break;
        }
        // Innermost first.
        loops.sort_by_key(|l| (l.blocks.len(), l.header.0));

        let fm = FuncMem::new_o2(func);
        let mut def_block: Vec<Option<BlockId>> = vec![None; func.vreg_types.len()];
        for (bi, blk) in func.blocks.iter().enumerate() {
            let bid = BlockId(bi as u32);
            for inst in &blk.insts {
                if let Some(d) = inst.def {
                    if (d.0 as usize) < def_block.len() {
                        def_block[d.0 as usize] = Some(bid);
                    }
                }
            }
        }
        let mut entry_alloca_sizes: FastMap<VReg, u64> = FastMap::default();
        for inst in &func.blocks[0].insts {
            if let (
                Some(d),
                Op::Alloca {
                    size, count: None, ..
                },
            ) = (inst.def, &inst.op)
            {
                entry_alloca_sizes.insert(d, *size);
            }
        }

        let mut promoted_this_round = false;
        for lp in &loops {
            if done_headers.contains(&lp.header) || lp.blocks.len() > MAX_LOOP_BLOCKS {
                continue;
            }
            done_headers.insert(lp.header);

            // Collect exiting blocks and exit targets.
            let mut exiting_blocks: Vec<BlockId> = Vec::new();
            let mut exit_targets: Vec<BlockId> = Vec::new();
            for &b in &lp.blocks {
                let mut is_exiting = false;
                for succ in func.blocks[b.0 as usize].term.successors() {
                    if !lp.blocks.contains(&succ) {
                        is_exiting = true;
                        if !exit_targets.contains(&succ) {
                            exit_targets.push(succ);
                        }
                    }
                }
                if is_exiting {
                    exiting_blocks.push(b);
                }
            }
            if exit_targets.is_empty() {
                continue;
            }
            // Require dedicated exit blocks (all predecessors inside the loop).
            let dedicated = exit_targets
                .iter()
                .all(|&ex| preds[ex.0 as usize].iter().all(|p| lp.blocks.contains(p)));
            if !dedicated {
                continue;
            }

            let cands = collect_candidates(
                func,
                lp,
                &fm,
                globals,
                &idom,
                &exiting_blocks,
                &def_block,
                &entry_alloca_sizes,
            );
            if cands.is_empty() {
                continue;
            }

            let Some((ph, _)) = ensure_preheader(func, lp) else {
                continue;
            };

            for cand in cands {
                let tmp = fresh_vreg(func, Ty::Ptr);
                func.blocks[0].insts.insert(
                    0,
                    Inst {
                        def: Some(tmp),
                        op: Op::Alloca {
                            size: cand.bytes,
                            count: None,
                            align: cand.align,
                        },
                    },
                );

                // Preheader: load initial value from cand.ptr, store to tmp.
                let init_v = fresh_vreg(func, cand.ty.clone());
                func.blocks[ph.0 as usize].insts.push(Inst {
                    def: Some(init_v),
                    op: Op::Load {
                        ty: cand.ty.clone(),
                        ptr: cand.ptr.clone(),
                        align: cand.align,
                        volatile: false,
                        atomic: None,
                    },
                });
                func.blocks[ph.0 as usize].insts.push(Inst {
                    def: None,
                    op: Op::Store {
                        ty: cand.ty.clone(),
                        val: Val::Reg(init_v),
                        ptr: Val::Reg(tmp),
                        align: cand.align,
                        volatile: false,
                        atomic: None,
                    },
                });

                // Rewrite matching loads and stores inside the loop to use tmp.
                for &b in &lp.blocks {
                    for inst in &mut func.blocks[b.0 as usize].insts {
                        match &mut inst.op {
                            Op::Load { ptr, .. } => {
                                if same_addr(&fm.addr_of(ptr), &cand.addr) {
                                    *ptr = Val::Reg(tmp);
                                }
                            }
                            Op::Store { ptr, .. } => {
                                if same_addr(&fm.addr_of(ptr), &cand.addr) {
                                    *ptr = Val::Reg(tmp);
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // Exit blocks: load final value from tmp, store back to cand.ptr.
                for &ex in &exit_targets {
                    let final_v = fresh_vreg(func, cand.ty.clone());
                    let pos = func.blocks[ex.0 as usize]
                        .insts
                        .iter()
                        .position(|i| !matches!(i.op, Op::Phi { .. }))
                        .unwrap_or(func.blocks[ex.0 as usize].insts.len());
                    func.blocks[ex.0 as usize].insts.insert(
                        pos,
                        Inst {
                            def: Some(final_v),
                            op: Op::Load {
                                ty: cand.ty.clone(),
                                ptr: Val::Reg(tmp),
                                align: cand.align,
                                volatile: false,
                                atomic: None,
                            },
                        },
                    );
                    func.blocks[ex.0 as usize].insts.insert(
                        pos + 1,
                        Inst {
                            def: None,
                            op: Op::Store {
                                ty: cand.ty.clone(),
                                val: Val::Reg(final_v),
                                ptr: cand.ptr.clone(),
                                align: cand.align,
                                volatile: false,
                                atomic: None,
                            },
                        },
                    );
                }
            }

            any_changed = true;
            promoted_this_round = true;
            break; // Recompute preds/idom/loops after ensure_preheader.
        }

        if !promoted_this_round {
            break;
        }
    }

    if any_changed {
        mem2reg::run(func);
    }
    any_changed
}
