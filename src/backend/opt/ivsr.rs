//! Induction-variable strength reduction at `-O1` (M46).
//!
//! Replaces per-iteration multiplications of a basic induction variable by
//! a loop-invariant stride — both `PtrIndex` with a non-SIB scale (not in
//! `{1, 2, 4, 8}`) and integer `Mul` by a non-power-of-two constant — with
//! a derived induction variable that advances by `step * stride` each
//! iteration (Allen, Cocke and Kennedy, "Reduction of Operator Strength",
//! 1981). Also hoists loop-invariant non-SIB `PtrIndex` computations out of
//! inner loops so outer-loop strength reduction can turn nested array
//! accesses into pointer increments.
//!
//! Only call-free natural loops with a single back edge are transformed,
//! with a per-loop cap ([`MAX_IVSR_PER_LOOP`]) to guard register pressure.
//! Because 64-bit pointer arithmetic and 32/64-bit integer arithmetic are
//! rings modulo 2^64 and 2^32, `(iv + step) * stride == iv * stride + step * stride`
//! holds unconditionally without overflow assumptions. `-O0` does not run
//! this pass.

use std::collections::HashMap;

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{dominates, dominators, predecessors};
use super::constfold::{rewrite_op, rewrite_term};

/// Cap on derived induction variables added per loop to guard register pressure.
const MAX_IVSR_PER_LOOP: usize = 4;
/// Cap on invariant non-SIB `PtrIndex` ops hoisted out of an inner loop.
const MAX_HOIST_PTRINDEX: usize = 4;

struct Loop {
    header: BlockId,
    blocks: FastSet<BlockId>,
}

/// Run induction-variable strength reduction on `func`.
pub fn run(func: &mut Function) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut loops = natural_loops(func, &preds, &idom);
    if loops.is_empty() {
        return false;
    }
    // Innermost first so invariant non-SIB PtrIndex rises out of inner loops
    // into the outer loop whose IV it depends on.
    loops.sort_by_key(|l| l.blocks.len());
    let mut changed = false;
    for i in 0..loops.len() {
        if reduce_loop(func, &mut loops, i) {
            changed = true;
        }
    }
    changed
}

fn natural_loops(func: &Function, preds: &[Vec<BlockId>], idom: &[Option<BlockId>]) -> Vec<Loop> {
    let mut by_header: HashMap<BlockId, FastSet<BlockId>> = HashMap::new();
    for (index, block) in func.blocks.iter().enumerate() {
        let src = BlockId(index as u32);
        if idom[src.0 as usize].is_none() {
            continue;
        }
        for dest in block.term.successors() {
            if idom[dest.0 as usize].is_some() && dominates(idom, dest, src) {
                let body = by_header.entry(dest).or_insert_with(|| {
                    let mut s = FastSet::default();
                    s.insert(dest);
                    s
                });
                fill_loop(preds, idom, dest, src, body);
            }
        }
    }
    let mut loops: Vec<Loop> = by_header
        .into_iter()
        .map(|(header, blocks)| Loop { header, blocks })
        .collect();
    // The hash table's iteration order varies between runs; order the
    // loops by header so later stable sorts by size keep a fixed order
    // and preheaders are appended in a reproducible order.
    loops.sort_by_key(|l| l.header.0);
    loops
}

fn fill_loop(
    preds: &[Vec<BlockId>],
    idom: &[Option<BlockId>],
    header: BlockId,
    tail: BlockId,
    body: &mut FastSet<BlockId>,
) {
    if !body.insert(tail) {
        return;
    }
    let mut stack = vec![tail];
    while let Some(b) = stack.pop() {
        if b == header {
            continue;
        }
        for &p in &preds[b.0 as usize] {
            if idom[p.0 as usize].is_none() {
                continue;
            }
            if body.insert(p) {
                stack.push(p);
            }
        }
    }
}

fn def_blocks(func: &Function) -> Vec<u32> {
    let mut def_of = vec![u32::MAX; func.vreg_types.len()];
    for (bi, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(d) = inst.def {
                if let Some(slot) = def_of.get_mut(d.0 as usize) {
                    *slot = bi as u32;
                }
            }
        }
    }
    def_of
}

fn val_invariant(
    v: &Val,
    def_of: &[u32],
    blocks: &FastSet<BlockId>,
    moving: &FastSet<VReg>,
) -> bool {
    match v {
        Val::Reg(r) => {
            moving.contains(r)
                || def_of
                    .get(r.0 as usize)
                    .is_none_or(|&b| b == u32::MAX || !blocks.contains(&BlockId(b)))
        }
        Val::Undef | Val::Poison => false,
        _ => true,
    }
}

fn is_sib_scale(scale: i64) -> bool {
    matches!(scale, 1 | 2 | 4 | 8)
}

fn is_pow2_const(v: i64) -> bool {
    v > 0 && (v as u64).is_power_of_two()
}

struct BasicIv {
    ty: Ty,
    init: Val,
    latch: BlockId,
    step: i64,
}

fn reduce_loop(func: &mut Function, loops: &mut [Loop], i: usize) -> bool {
    let header = loops[i].header;
    let blocks = loops[i].blocks.clone();
    // Skip loops with calls (extra live phis across calls add spills).
    let has_call = blocks.iter().any(|&b| {
        func.blocks[b.0 as usize]
            .insts
            .iter()
            .any(|inst| matches!(inst.op, Op::Call { .. }))
    });
    if has_call {
        return false;
    }

    let mut changed = false;

    // Step 1: Hoist loop-invariant non-SIB PtrIndex out of this loop (even from
    // non-must-execute body blocks, since PtrIndex is pure non-trapping arithmetic).
    // This exposes outer-loop IVs in nested array loops like arr[i][j][k].
    {
        let def_of = def_blocks(func);
        let mut order: Vec<BlockId> = blocks.iter().copied().collect();
        order.sort_by_key(|b| if *b == header { 0 } else { 1 + b.0 });
        let mut hoist: Vec<(BlockId, usize)> = Vec::new();
        let mut moving: FastSet<VReg> = FastSet::default();
        for &b in &order {
            for (idx, inst) in func.blocks[b.0 as usize].insts.iter().enumerate() {
                if hoist.len() >= MAX_HOIST_PTRINDEX {
                    break;
                }
                if let Op::PtrIndex {
                    base, index, scale, ..
                } = &inst.op
                {
                    if !is_sib_scale(*scale)
                        && val_invariant(base, &def_of, &blocks, &moving)
                        && val_invariant(index, &def_of, &blocks, &moving)
                    {
                        if let Some(d) = inst.def {
                            moving.insert(d);
                        }
                        hoist.push((b, idx));
                    }
                }
            }
        }
        if !hoist.is_empty() {
            if let Some((pre, fresh)) = ensure_preheader(func, header, &blocks) {
                if fresh {
                    for loop_j in loops.iter_mut().skip(i + 1) {
                        if loop_j.blocks.contains(&header) {
                            loop_j.blocks.insert(pre);
                        }
                    }
                }
                let mut taken: HashMap<BlockId, FastSet<usize>> = HashMap::new();
                let mut insts = Vec::new();
                for &(b, idx) in &hoist {
                    taken.entry(b).or_default().insert(idx);
                    insts.push(func.blocks[b.0 as usize].insts[idx].clone());
                }
                for (b, drop) in &taken {
                    let block = &mut func.blocks[b.0 as usize];
                    let mut k = 0;
                    block.insts.retain(|_| {
                        let keep = !drop.contains(&k);
                        k += 1;
                        keep
                    });
                }
                func.blocks[pre.0 as usize].insts.extend(insts);
                changed = true;
            }
        }
    }

    // Step 2: Find single-back-edge basic induction variables in `header`.
    let preds = predecessors(func);
    let outside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| !blocks.contains(p))
        .collect();
    let inside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| blocks.contains(p))
        .collect();
    if outside.is_empty() || inside.len() != 1 {
        return changed;
    }
    let latch = inside[0];

    // Map each VReg defined in the loop to its defining Op.
    let mut loop_defs: FastMap<VReg, Op> = FastMap::default();
    for &b in &blocks {
        for inst in &func.blocks[b.0 as usize].insts {
            if let Some(d) = inst.def {
                loop_defs.insert(d, inst.op.clone());
            }
        }
    }

    let mut basic_ivs: FastMap<VReg, BasicIv> = FastMap::default();
    for inst in &func.blocks[header.0 as usize].insts {
        let (Some(iv), Op::Phi { ty, incoming }) = (inst.def, &inst.op) else {
            continue;
        };
        if !matches!(ty, Ty::Int(64) | Ty::Int(32)) {
            continue;
        }
        // Check all outside incoming values are identical (single preheader or identical init).
        let mut init_val: Option<Val> = None;
        let mut latch_val: Option<Val> = None;
        let mut ok = true;
        for (v, b) in incoming {
            if *b == latch {
                latch_val = Some(v.clone());
            } else if !blocks.contains(b) {
                match &init_val {
                    None => init_val = Some(v.clone()),
                    Some(prev) if prev == v => {}
                    Some(_) => {
                        ok = false;
                        break;
                    }
                }
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        let (Some(init), Some(Val::Reg(next_r))) = (init_val, latch_val) else {
            continue;
        };
        let Some(Op::Bin {
            op: BinOp::Add,
            ty: add_ty,
            a,
            b,
        }) = loop_defs.get(&next_r)
        else {
            continue;
        };
        if add_ty != ty {
            continue;
        }
        let step = if *a == Val::Reg(iv) {
            match b {
                Val::Int(c) => Some(sign_ext_const(*c, ty)),
                _ => None,
            }
        } else if *b == Val::Reg(iv) {
            match a {
                Val::Int(c) => Some(sign_ext_const(*c, ty)),
                _ => None,
            }
        } else {
            None
        };
        if let Some(step) = step.filter(|&s| s != 0) {
            basic_ivs.insert(
                iv,
                BasicIv {
                    ty: ty.clone(),
                    init,
                    latch,
                    step,
                },
            );
        }
    }

    if basic_ivs.is_empty() {
        return changed;
    }

    // Step 3: Collect candidate derived IVs (PtrIndex with non-SIB scale, or Mul by non-pow2 const).
    enum Cand {
        Ptr {
            def: VReg,
            base: Val,
            iv: VReg,
            scale: i64,
            delta: i64,
        },
        Mul {
            def: VReg,
            ty: Ty,
            iv: VReg,
            stride: i64,
            delta: i64,
        },
    }

    let def_of = def_blocks(func);
    let empty_moving = FastSet::default();
    let mut cands: Vec<Cand> = Vec::new();
    let mut order: Vec<BlockId> = blocks.iter().copied().collect();
    order.sort_by_key(|b| if *b == header { 0 } else { 1 + b.0 });

    for &b in &order {
        for inst in &func.blocks[b.0 as usize].insts {
            if cands.len() >= MAX_IVSR_PER_LOOP {
                break;
            }
            let Some(def) = inst.def else { continue };
            match &inst.op {
                Op::PtrIndex {
                    base,
                    index_ty: Ty::Int(64),
                    index: Val::Reg(iv),
                    scale,
                } if !is_sib_scale(*scale) => {
                    if let Some(biv) = basic_ivs.get(iv) {
                        if biv.ty == Ty::Int(64)
                            && val_invariant(base, &def_of, &blocks, &empty_moving)
                            && val_invariant(&biv.init, &def_of, &blocks, &empty_moving)
                        {
                            if let Some(delta) = biv.step.checked_mul(*scale) {
                                if i32::try_from(delta).is_ok() {
                                    cands.push(Cand::Ptr {
                                        def,
                                        base: base.clone(),
                                        iv: *iv,
                                        scale: *scale,
                                        delta,
                                    });
                                }
                            }
                        }
                    }
                }
                Op::Bin {
                    op: BinOp::Mul,
                    ty,
                    a,
                    b,
                } if matches!(ty, Ty::Int(64) | Ty::Int(32)) => {
                    let pair = match (a, b) {
                        (Val::Reg(iv), Val::Int(c)) | (Val::Int(c), Val::Reg(iv)) => {
                            Some((*iv, sign_ext_const(*c, ty)))
                        }
                        _ => None,
                    };
                    if let Some((iv, stride)) = pair {
                        if stride != 0 && !is_pow2_const(stride) {
                            if let Some(biv) = basic_ivs.get(&iv) {
                                if biv.ty == *ty
                                    && val_invariant(&biv.init, &def_of, &blocks, &empty_moving)
                                {
                                    if let Some(delta) = biv.step.checked_mul(stride) {
                                        if i32::try_from(delta).is_ok() {
                                            cands.push(Cand::Mul {
                                                def,
                                                ty: ty.clone(),
                                                iv,
                                                stride,
                                                delta,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if cands.is_empty() {
        return changed;
    }

    let Some((pre, fresh)) = ensure_preheader(func, header, &blocks) else {
        return changed;
    };
    if fresh {
        for loop_j in loops.iter_mut().skip(i + 1) {
            if loop_j.blocks.contains(&header) {
                loop_j.blocks.insert(pre);
            }
        }
    }

    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut dead: FastSet<VReg> = FastSet::default();

    for cand in cands {
        match cand {
            Cand::Ptr {
                def,
                base,
                iv,
                scale,
                delta,
            } => {
                let biv = &basic_ivs[&iv];
                // Initial pointer in preheader: base if init == 0, else PtrIndex(base, init, scale).
                let init_ptr = if biv.init == Val::Int(0) {
                    base
                } else {
                    let p0 = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(Ty::Ptr);
                    func.blocks[pre.0 as usize].insts.push(Inst {
                        def: Some(p0),
                        op: Op::PtrIndex {
                            base,
                            index_ty: Ty::Int(64),
                            index: biv.init.clone(),
                            scale,
                        },
                    });
                    Val::Reg(p0)
                };
                let phi_reg = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(Ty::Ptr);
                let next_reg = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(Ty::Ptr);

                // Insert phi at top of header.
                func.blocks[header.0 as usize].insts.insert(
                    0,
                    Inst {
                        def: Some(phi_reg),
                        op: Op::Phi {
                            ty: Ty::Ptr,
                            incoming: vec![(init_ptr, pre), (Val::Reg(next_reg), biv.latch)],
                        },
                    },
                );
                // Insert step at end of latch.
                func.blocks[biv.latch.0 as usize].insts.push(Inst {
                    def: Some(next_reg),
                    op: Op::PtrOff {
                        base: Val::Reg(phi_reg),
                        offset: delta,
                    },
                });
                subst.insert(def, Val::Reg(phi_reg));
                dead.insert(def);
            }
            Cand::Mul {
                def,
                ty,
                iv,
                stride,
                delta,
            } => {
                let biv = &basic_ivs[&iv];
                let mask = match ty {
                    Ty::Int(32) => u128::from(u32::MAX),
                    _ => u128::from(u64::MAX),
                };
                let init_val = match biv.init {
                    Val::Int(c) => Val::Int(((c as i64).wrapping_mul(stride) as u128) & mask),
                    ref other => {
                        let m0 = VReg(func.vreg_types.len() as u32);
                        func.vreg_types.push(ty.clone());
                        func.blocks[pre.0 as usize].insts.push(Inst {
                            def: Some(m0),
                            op: Op::Bin {
                                op: BinOp::Mul,
                                ty: ty.clone(),
                                a: other.clone(),
                                b: Val::Int((stride as u128) & mask),
                            },
                        });
                        Val::Reg(m0)
                    }
                };
                let phi_reg = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(ty.clone());
                let next_reg = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(ty.clone());

                func.blocks[header.0 as usize].insts.insert(
                    0,
                    Inst {
                        def: Some(phi_reg),
                        op: Op::Phi {
                            ty: ty.clone(),
                            incoming: vec![(init_val, pre), (Val::Reg(next_reg), biv.latch)],
                        },
                    },
                );
                func.blocks[biv.latch.0 as usize].insts.push(Inst {
                    def: Some(next_reg),
                    op: Op::Bin {
                        op: BinOp::Add,
                        ty,
                        a: Val::Reg(phi_reg),
                        b: Val::Int((delta as u128) & mask),
                    },
                });
                subst.insert(def, Val::Reg(phi_reg));
                dead.insert(def);
            }
        }
    }

    // Rewrite all uses of reduced instructions and drop their original definitions.
    for block in &mut func.blocks {
        block
            .insts
            .retain(|inst| inst.def.is_none_or(|d| !dead.contains(&d)));
        for inst in &mut block.insts {
            rewrite_op(&mut inst.op, &subst);
        }
        rewrite_term(&mut block.term, &subst);
    }

    true
}

fn sign_ext_const(bits: u128, ty: &Ty) -> i64 {
    match ty {
        Ty::Int(32) => (bits as u32 as i32) as i64,
        _ => bits as i64,
    }
}

fn ensure_preheader(
    func: &mut Function,
    header: BlockId,
    blocks: &FastSet<BlockId>,
) -> Option<(BlockId, bool)> {
    let preds = predecessors(func);
    let outside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| !blocks.contains(p))
        .collect();
    if outside.is_empty() {
        return None;
    }
    if outside
        .iter()
        .any(|p| matches!(func.blocks[p.0 as usize].term, Term::IndirectBr { .. }))
    {
        return None;
    }
    if outside.len() == 1 {
        let p = outside[0];
        if matches!(func.blocks[p.0 as usize].term, Term::Br(t) if t == header) {
            return Some((p, false));
        }
    }
    let pre = BlockId(func.blocks.len() as u32);
    let base = format!("{}.ivsr.pre", func.blocks[header.0 as usize].name);
    let name = fresh_name(func, &base);
    let mut pre_insts = Vec::new();
    for inst in &mut func.blocks[header.0 as usize].insts {
        let Op::Phi { ty, incoming } = &mut inst.op else {
            break;
        };
        let mut out_in = Vec::new();
        let mut stay_in = Vec::new();
        for (v, b) in incoming.drain(..) {
            if blocks.contains(&b) {
                stay_in.push((v, b));
            } else {
                out_in.push((v, b));
            }
        }
        let val = if out_in.len() == 1 {
            out_in.pop().unwrap().0
        } else {
            let p_reg = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(ty.clone());
            pre_insts.push(Inst {
                def: Some(p_reg),
                op: Op::Phi {
                    ty: ty.clone(),
                    incoming: out_in,
                },
            });
            Val::Reg(p_reg)
        };
        stay_in.push((val, pre));
        *incoming = stay_in;
    }
    for &p in &outside {
        redirect(&mut func.blocks[p.0 as usize].term, header, pre);
    }
    func.blocks.push(Block {
        name,
        insts: pre_insts,
        term: Term::Br(header),
        weights: Vec::new(),
    });
    Some((pre, true))
}

fn redirect(term: &mut Term, from: BlockId, to: BlockId) {
    match term {
        Term::Br(t) => {
            if *t == from {
                *t = to;
            }
        }
        Term::CondBr(_, t, f) => {
            if *t == from {
                *t = to;
            }
            if *f == from {
                *f = to;
            }
        }
        Term::Switch { default, cases, .. } => {
            if *default == from {
                *default = to;
            }
            for (_, t) in cases {
                if *t == from {
                    *t = to;
                }
            }
        }
        Term::Ret(_) | Term::IndirectBr { .. } | Term::Unreachable => {}
    }
}

fn fresh_name(func: &Function, base: &str) -> String {
    if !func.blocks.iter().any(|b| b.name == base) {
        return base.to_string();
    }
    for n in 1u32.. {
        let cand = format!("{base}.{n}");
        if !func.blocks.iter().any(|b| b.name == cand) {
            return cand;
        }
    }
    unreachable!()
}
