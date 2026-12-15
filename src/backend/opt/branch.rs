//! Branch simplification (M20, docs/BACKEND_PROFILE_M17.md, section 6,
//! item 3): conditional branches decide on the comparison itself rather
//! than on a boolean computed from it.
//!
//! The front end spells `!c`, `a && b` and `a || b` with booleans:
//! `xor i1 %c, true`, a phi of `i1` values with `true` or `false` from the
//! side that short-circuits, and an `icmp ne` of a `zext`ed `i1` where a
//! condition is stored in an `int` first. Code generation fuses a compare
//! with the branch only when the branch reads the compare directly, so
//! each of these shapes otherwise costs a `setcc`, a constant load or an
//! `xor` and a `test` before every such branch. These rewrites remove them:
//!
//! 1. **Condition folding.** A `condbr` on `xor i1 %c, true` branches on
//!    `%c` with its targets swapped; a `condbr` on `icmp ne (zext i1 %c), 0`
//!    (or on `icmp ne i1 %c, false`) branches on `%c`, and the `eq` forms
//!    branch on `%c` swapped. Swapping the targets, not inverting the
//!    predicate, keeps a floating compare exact when an operand is NaN:
//!    `!(x < y)` stays "not ordered-less", which is true for NaN.
//! 2. **Jump threading through boolean phis.** A block that holds only
//!    `%p = phi i1 ...` and `condbr %p, T, F`, where the branch is the
//!    phi's only use, decides nothing of its own. A predecessor whose
//!    incoming value is a constant jumps straight to `T` or `F`; one that
//!    reaches the block by a plain `br` with a computed value `%v` ends in
//!    `condbr %v, T, F` itself. Where `%v` is a compare in that
//!    predecessor, the fused compare-and-branch then follows. A chain of
//!    `&&` and `||` unravels from the last block back, one predecessor at
//!    a time, into the branches a hand-written sequence of tests would
//!    use. A block holding an integer phi, its compare with a constant
//!    and a branch on that is threaded the same way, the compare copied
//!    into a predecessor with a computed value (`x = ok ? 1 : f();
//!    if (!x)`). This is jump threading in the sense of Mueller and
//!    Whalley (PLDI 1995), restricted to blocks with nothing else to copy.
//!    The block may also hold phis that carry other values through the
//!    chain (`*++p == *++q && ...` carries `p` and `q`); the targets then
//!    get phis of their own for those values. That rewrite copies the
//!    function so it can verify the result and put the original back, so
//!    it is limited to 16 blocks per call and to functions of at most 300
//!    blocks.
//! 3. **Negations.** A `xor i1 %c, true` that is stored rather than
//!    branched on becomes the inverse compare when `%c` is a compare read
//!    nowhere else (a floating predicate turns into its unordered or
//!    ordered complement, `olt` into `uge`, so NaN keeps its answer), and
//!    `!!x` is `x`.
//! 4. **Empty blocks** that only jump on are bypassed, and a compare that
//!    a branch reads from another block, or that has other uses, is
//!    copied to the end of the branch's block so it fuses.
//!
//! A loop header is not threaded, so a predecessor outside a loop never
//! gains an edge into its body and the pass makes no irreducible loop out
//! of a reducible one. Values stay available: a value used in `T` or `F`
//! (including the incoming value from the threaded block) is defined in
//! a block that dominates the threaded block, so it also dominates every
//! predecessor of it.

use super::super::bir::*;
use std::collections::HashSet;

use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{
    dominates, dominators, for_each_op_use, for_each_term_use, predecessors,
};

/// Simplify the branches of `func`. `keep` names blocks whose address is
/// taken, which are not threaded away. Returns whether anything changed.
pub fn run(func: &mut Function, keep: &HashSet<String>) -> bool {
    let mut changed = false;
    // Each round threads a whole chain from its end; a few rounds catch
    // what a round exposes, and the bound keeps a pathological function
    // linear.
    for _ in 0..4 {
        // Branches first, so a negation a branch reads swaps the targets
        // and the compare keeps its predicate.
        let folded = fold_conditions(func);
        let folded = fold_negations(func) || folded;
        let threaded = thread(func, keep);
        let forwarded = forward_empty(func, keep);
        if !(folded || threaded || forwarded) {
            break;
        }
        changed = true;
    }
    changed
}

/// Where each register is defined: (block, index).
fn def_sites(func: &Function) -> Vec<Option<(usize, usize)>> {
    let mut out = vec![None; func.vreg_types.len()];
    for (bi, block) in func.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Some(d) = inst.def {
                out[d.0 as usize] = Some((bi, ii));
            }
        }
    }
    out
}

/// How many times each register is read (phi incomings and terminators
/// included).
fn use_counts(func: &Function) -> Vec<u32> {
    let mut out = vec![0u32; func.vreg_types.len()];
    let mut count = |v: &Val| {
        if let Val::Reg(r) = v {
            out[r.0 as usize] += 1;
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            for_each_op_use(&inst.op, &mut count);
        }
        for_each_term_use(&block.term, &mut count);
    }
    out
}

fn is_true(v: &Val) -> bool {
    matches!(v, Val::Int(c) if c & 1 == 1)
}

fn is_zero(v: &Val) -> bool {
    matches!(v, Val::Int(0) | Val::Zero)
}

/// If branching on `cond` is branching on another value, possibly with
/// the targets swapped: that value and whether to swap.
fn simpler_condition(
    func: &Function,
    defs: &[Option<(usize, usize)>],
    cond: &Val,
) -> Option<(Val, bool)> {
    let Val::Reg(r) = cond else { return None };
    let (bi, ii) = defs[r.0 as usize]?;
    match &func.blocks[bi].insts[ii].op {
        Op::Bin {
            op: BinOp::Xor,
            ty: Ty::Int(1),
            a,
            b,
        } => {
            if is_true(b) {
                Some((a.clone(), true))
            } else if is_true(a) {
                Some((b.clone(), true))
            } else {
                None
            }
        }
        Op::ICmp { pred, ty, a, b } if *pred == "ne" || *pred == "eq" => {
            let swap = *pred == "eq";
            let (x, zero) = if is_zero(b) { (a, b) } else { (b, a) };
            if !is_zero(zero) {
                return None;
            }
            if *ty == Ty::Int(1) {
                return Some((x.clone(), swap));
            }
            // Through zero- and sign-extensions, which keep a value zero
            // or non-zero, down to an `i1`.
            let mut x = x.clone();
            for _ in 0..4 {
                let Val::Reg(z) = x else { return None };
                let (zb, zi) = defs[z.0 as usize]?;
                match &func.blocks[zb].insts[zi].op {
                    Op::Cast {
                        op: CastOp::ZExt | CastOp::SExt,
                        from,
                        a,
                        ..
                    } if from.is_int() => {
                        if *from == Ty::Int(1) {
                            return Some((a.clone(), swap));
                        }
                        x = a.clone();
                    }
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

/// Rewrite 1: branch on the value a boolean was computed from.
fn fold_conditions(func: &mut Function) -> bool {
    let defs = def_sites(func);
    let mut changed = false;
    for b in 0..func.blocks.len() {
        // Double negations and chains of folds: a few steps at most.
        for _ in 0..16 {
            let Term::CondBr(cond, then_to, else_to) = &func.blocks[b].term else {
                break;
            };
            let Some((new, swap)) = simpler_condition(func, &defs, cond) else {
                break;
            };
            let (t, f) = if swap {
                (*else_to, *then_to)
            } else {
                (*then_to, *else_to)
            };
            func.blocks[b].term = Term::CondBr(new, t, f);
            changed = true;
        }
    }
    changed
}

/// The incoming value for edge `from` in each phi of `block`, in order.
fn phi_values(block: &Block, from: BlockId) -> Vec<Option<Val>> {
    block
        .insts
        .iter()
        .take_while(|i| matches!(i.op, Op::Phi { .. }))
        .map(|i| match &i.op {
            Op::Phi { incoming, .. } => incoming
                .iter()
                .find(|(_, p)| *p == from)
                .map(|(v, _)| v.clone()),
            _ => None,
        })
        .collect()
}

/// Add edge `from` to the phis of `to` with the values `vals`.
fn add_incoming(block: &mut Block, from: BlockId, vals: &[Option<Val>]) {
    for (inst, val) in block.insts.iter_mut().zip(vals) {
        if let (Op::Phi { incoming, .. }, Some(v)) = (&mut inst.op, val) {
            incoming.push((v.clone(), from));
        }
    }
}

fn retarget(term: &mut Term, from: BlockId, to: BlockId) {
    match term {
        Term::Br(b) if *b == from => *b = to,
        Term::CondBr(_, a, b) => {
            if *a == from {
                *a = to;
            }
            if *b == from {
                *b = to;
            }
        }
        Term::Switch { default, cases, .. } => {
            if *default == from {
                *default = to;
            }
            for (_, dest) in cases {
                if *dest == from {
                    *dest = to;
                }
            }
        }
        _ => {}
    }
}

/// What a block that threading can bypass tests: a boolean phi, or an
/// integer phi compared with a constant.
#[derive(Clone)]
enum Test {
    Bool,
    Cmp {
        pred: &'static str,
        ty: Ty,
        konst: Val,
        phi_first: bool,
    },
}

fn is_const(v: &Val) -> bool {
    matches!(v, Val::Int(_) | Val::Null | Val::Zero)
}

impl Test {
    /// The compare `pred v, konst` (or `pred konst, v`).
    fn op(&self, v: &Val) -> Option<Op> {
        let Test::Cmp {
            pred,
            ty,
            konst,
            phi_first,
        } = self
        else {
            return None;
        };
        let (a, b) = if *phi_first {
            (v.clone(), konst.clone())
        } else {
            (konst.clone(), v.clone())
        };
        Some(Op::ICmp {
            pred,
            ty: ty.clone(),
            a,
            b,
        })
    }

    /// The outcome for a constant incoming value, if it is known.
    fn decide(&self, v: &Val, def: VReg) -> Option<bool> {
        match self {
            Test::Bool => match v {
                Val::Int(c) => Some(c & 1 == 1),
                _ => None,
            },
            Test::Cmp { .. } if is_const(v) => match super::constfold::fold(&self.op(v)?, def)? {
                Val::Int(c) => Some(c & 1 == 1),
                _ => None,
            },
            Test::Cmp { .. } => None,
        }
    }
}

/// Whether block `b` is a candidate: only `phi i1` and a `condbr` on it,
/// or an integer phi, its compare with a constant and a `condbr` on that,
/// each value read only by the next, with two distinct targets other
/// than the block itself. Returns the test, the branch's condition and
/// the targets.
fn candidate(
    func: &Function,
    uses: &[u32],
    b: usize,
) -> Option<(Test, VReg, BlockId, BlockId, usize)> {
    // Returns the test, the condition, the targets and the tested phi's
    // index.
    let block = &func.blocks[b];
    let Term::CondBr(Val::Reg(c), t, f) = &block.term else {
        return None;
    };
    let me = BlockId(b as u32);
    if uses[c.0 as usize] != 1 || t == f || *t == me || *f == me {
        return None;
    }
    let insts = block.insts.as_slice();
    let is_phi = |i: &Inst| matches!(i.op, Op::Phi { .. });
    // Phis other than the tested one carry values through the block.
    let (test, phis, tested) = match insts.last() {
        Some(last) if is_phi(last) => (Test::Bool, insts.len(), *c),
        Some(cmp) => {
            let Op::ICmp { pred, ty, a, b: k } = &cmp.op else {
                return None;
            };
            if cmp.def != Some(*c) || matches!(ty, Ty::Int(128) | Ty::Int(256)) {
                return None;
            }
            let (phi_first, konst, p) = match (a, k) {
                (Val::Reg(p), k) if is_const(k) => (true, k, *p),
                (k, Val::Reg(p)) if is_const(k) => (false, k, *p),
                _ => return None,
            };
            if uses[p.0 as usize] != 1 {
                return None;
            }
            (
                Test::Cmp {
                    pred,
                    ty: ty.clone(),
                    konst: konst.clone(),
                    phi_first,
                },
                insts.len() - 1,
                p,
            )
        }
        None => return None,
    };
    if !insts[..phis].iter().all(is_phi) {
        return None;
    }
    let at = insts[..phis].iter().position(|i| i.def == Some(tested))?;
    if let (Test::Bool, Op::Phi { ty, .. }) = (&test, &insts[at].op) {
        if *ty != Ty::Int(1) {
            return None;
        }
    }
    Some((test, *c, *t, *f, at))
}

/// The most blocks with carried phis tried per call: each needs fresh
/// dominators, a copy of the function and a check.
const CARRY_MAX: usize = 16;

/// Carried-phi threading is skipped in functions with more blocks than this:
/// each attempt copies and verifies the whole function.
const CARRY_BLOCKS_MAX: usize = 300;

/// Where each use of the registers in `regs` is: the block holding the
/// instruction or terminator, or for a phi operand the incoming block,
/// with the phi's block. Returns `(reg, site, Some(phi block))`.
fn use_sites(func: &Function, regs: &FastSet<VReg>) -> Vec<(VReg, usize, Option<usize>)> {
    let mut out = Vec::new();
    for (bi, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Op::Phi { incoming, .. } = &inst.op {
                for (v, from) in incoming {
                    if let Val::Reg(r) = v {
                        if regs.contains(r) {
                            out.push((*r, from.0 as usize, Some(bi)));
                        }
                    }
                }
            } else {
                for_each_op_use(&inst.op, &mut |v| {
                    if let Val::Reg(r) = v {
                        if regs.contains(r) {
                            out.push((*r, bi, None));
                        }
                    }
                });
            }
        }
        for_each_term_use(&block.term, &mut |v| {
            if let Val::Reg(r) = v {
                if regs.contains(r) {
                    out.push((*r, bi, None));
                }
            }
        });
    }
    out
}

/// Replace `from` by `to` in every use inside the blocks `region` holds,
/// phi operands counted at their incoming block.
fn rename_in(func: &mut Function, from: VReg, to: VReg, region: &[bool]) {
    let swap = |v: &mut Val| {
        if *v == Val::Reg(from) {
            *v = Val::Reg(to);
        }
    };
    let mut subst = FastMap::default();
    subst.insert(from, Val::Reg(to));
    for (bi, block) in func.blocks.iter_mut().enumerate() {
        for inst in &mut block.insts {
            if let Op::Phi { incoming, .. } = &mut inst.op {
                for (v, b) in incoming.iter_mut() {
                    if region[b.0 as usize] {
                        swap(v);
                    }
                }
            } else if region[bi] && inst.def != Some(to) {
                super::constfold::rewrite_op(&mut inst.op, &subst);
            }
        }
        if region[bi] {
            super::constfold::rewrite_term(&mut block.term, &subst);
        }
    }
}

/// Rewrite 2: jump threading through boolean phis, and through integer
/// phis compared with a constant (`x = ok ? 1 : f(); if (x != 0)`).
///
/// The block may also hold other phis (`*++p == *++q && ...` carries `p`
/// and `q` through every `&&`). Their uses must all lie below `T` or `F`;
/// the first time a predecessor is threaded to a target that the block
/// alone reached, the target gets a phi for each such value, which takes
/// it from the threaded predecessors and from the block, and the uses
/// below the target read that phi instead (SSA construction for the new
/// join, Cytron et al., TOPLAS 1991, limited to one join point).
fn thread(func: &mut Function, keep: &HashSet<String>) -> bool {
    let mut uses = use_counts(func);
    let cands: Vec<usize> = (1..func.blocks.len())
        .filter(|&b| candidate(func, &uses, b).is_some() && !keep.contains(&func.blocks[b].name))
        .collect();
    if cands.is_empty() {
        return false;
    }
    let mut preds = predecessors(func);
    let mut idom = dominators(func, &preds);
    let mut fresh = true;
    let mut carried_budget = CARRY_MAX;
    let mut changed = false;
    // Later blocks first: threading the end of a chain makes the block
    // before it a candidate in the same round, and it is pushed next.
    let mut work: Vec<usize> = cands;
    let mut pushed: FastSet<usize> = FastSet::default();
    while let Some(b) = work.pop() {
        let me = BlockId(b as u32);
        let Some((test, cond, t, f, at)) = candidate(func, &uses, b) else {
            continue;
        };
        // The carried phis: every phi but the tested one.
        let carried: Vec<(VReg, Ty)> = func.blocks[b]
            .insts
            .iter()
            .enumerate()
            .filter(|(i, inst)| *i != at && matches!(inst.op, Op::Phi { .. }))
            .filter_map(|(_, inst)| inst.def.map(|d| (d, func.vreg_types[d.0 as usize].clone())))
            .collect();
        let extra = !carried.is_empty();
        if extra {
            if carried_budget == 0 || func.blocks.len() > CARRY_BLOCKS_MAX {
                continue;
            }
            carried_budget -= 1;
        }
        // Threading a predecessor can make a later candidate a loop
        // header; use current edges for that test, not the first
        // snapshot. Cheap when nothing has changed yet.
        if !fresh {
            preds = predecessors(func);
            idom = dominators(func, &preds);
            fresh = true;
        }
        if idom[b].is_none() {
            continue;
        }
        // A loop header: some predecessor it dominates.
        if preds[b].iter().any(|p| dominates(&idom, me, *p)) {
            continue;
        }
        let mut sites = Vec::new();
        if extra {
            let regs: FastSet<VReg> = carried.iter().map(|(r, _)| *r).collect();
            sites = use_sites(func, &regs);
            // Every use below `T` or `F`, or a phi operand on an edge from
            // the block into `T` or `F`.
            let ok = sites.iter().all(|&(_, site, phi)| {
                if site == b {
                    return phi.is_some_and(|z| z == t.0 as usize || z == f.0 as usize);
                }
                dominates(&idom, t, BlockId(site as u32))
                    || dominates(&idom, f, BlockId(site as u32))
            });
            if !ok {
                continue;
            }
        }
        let incoming = match &func.blocks[b].insts[at].op {
            Op::Phi { incoming, .. } => incoming.clone(),
            _ => continue,
        };
        // A carried value can still end up used where no new phi reaches
        // (below both targets, say). Rather than prove each case, the
        // function is checked afterwards and restored if it fails.
        let saved = extra.then(|| func.clone());
        // Targets that already have their joins, and the carrier phis made
        // so far: (region, carried value, carrier).
        let mut joined: FastSet<BlockId> = FastSet::default();
        let mut carriers: Vec<(Vec<bool>, VReg, VReg)> = Vec::new();
        let mut gone = Vec::new();
        for (v, p) in incoming {
            if p == me {
                continue;
            }
            let pi = p.0 as usize;
            if matches!(func.blocks[pi].term, Term::IndirectBr { .. }) {
                continue;
            }
            let decided = test.decide(&v, cond);
            let targets: Vec<BlockId> = match decided {
                Some(yes) => vec![if yes { t } else { f }],
                None if matches!(v, Val::Reg(_)) && func.blocks[pi].term == Term::Br(me) => {
                    vec![t, f]
                }
                None => continue,
            };
            // Carried values used below a target need a join there.
            let needs =
                |joined: &FastSet<BlockId>, sites: &[(VReg, usize, Option<usize>)], x: BlockId| {
                    extra
                        && !joined.contains(&x)
                        && sites.iter().any(|&(_, site, _)| {
                            site != b && dominates(&idom, x, BlockId(site as u32))
                        })
                };
            // A target that needs a join: its present predecessors must
            // each be the block or below it, so the carried values reach
            // them. (A join made in one target can put a use below the
            // other; the check after the block catches what this misses.)
            let preds_of = |func: &Function, x: BlockId| -> Vec<BlockId> {
                (0..func.blocks.len())
                    .filter(|&i| func.blocks[i].term.successors().contains(&x))
                    .map(|i| BlockId(i as u32))
                    .collect()
            };
            if extra
                && targets.iter().any(|&x| {
                    needs(&joined, &sites, x)
                        && preds_of(func, x).iter().any(|q| {
                            *q != me && (idom[q.0 as usize].is_none() || !dominates(&idom, me, *q))
                        })
                })
            {
                continue;
            }
            let succs = func.blocks[pi].term.successors();
            if decided.is_some() && succs.contains(&targets[0]) {
                let to = targets[0];
                // Already an edge: the phis must agree.
                if needs(&joined, &sites, to) {
                    continue;
                }
                let vals = through(func, b, p, phi_values(&func.blocks[to.0 as usize], me));
                if phi_values(&func.blocks[to.0 as usize], p) != vals {
                    continue;
                }
            }
            // Joins first, until no target has a carried use below it that
            // its own phis do not cover.
            for _ in 0..3 {
                let mut made = false;
                for &x in &targets {
                    if needs(&joined, &sites, x) {
                        let region: Vec<bool> = (0..func.blocks.len())
                            .map(|z| idom[z].is_some() && dominates(&idom, x, BlockId(z as u32)))
                            .collect();
                        let old = preds_of(func, x);
                        for (r, ty) in &carried {
                            if !sites
                                .iter()
                                .any(|&(u, site, _)| u == *r && site != b && region[site])
                            {
                                continue;
                            }
                            let y = VReg(func.vreg_types.len() as u32);
                            func.vreg_types.push(ty.clone());
                            rename_in(func, *r, y, &region);
                            // From each present predecessor, the value under
                            // the name it has there.
                            let incoming = old
                                .iter()
                                .map(|q| {
                                    // A back edge from below the target itself
                                    // brings the carrier round.
                                    if region[q.0 as usize] {
                                        return (Val::Reg(y), *q);
                                    }
                                    let name = carriers
                                        .iter()
                                        .find(|(reg, e, _)| *e == *r && reg[q.0 as usize])
                                        .map_or(*r, |(_, _, c)| *c);
                                    (Val::Reg(name), *q)
                                })
                                .collect();
                            func.blocks[x.0 as usize].insts.insert(
                                0,
                                Inst {
                                    def: Some(y),
                                    op: Op::Phi {
                                        ty: ty.clone(),
                                        incoming,
                                    },
                                },
                            );
                            carriers.push((region.clone(), *r, y));
                        }
                        joined.insert(x);
                        made = true;
                        let regs: FastSet<VReg> = carried.iter().map(|(r, _)| *r).collect();
                        sites = use_sites(func, &regs);
                    }
                }
                if !made {
                    break;
                }
            }
            for &x in &targets {
                if !succs.contains(&x) {
                    let vals = through(func, b, p, phi_values(&func.blocks[x.0 as usize], me));
                    add_incoming(&mut func.blocks[x.0 as usize], p, &vals);
                }
            }
            fresh = false;
            if decided.is_some() {
                retarget(&mut func.blocks[pi].term, me, targets[0]);
            } else {
                let c = match test.op(&v) {
                    // The compare is copied to the end of the predecessor.
                    Some(op) => {
                        let def = VReg(func.vreg_types.len() as u32);
                        func.vreg_types.push(Ty::Int(1));
                        func.blocks[pi].insts.push(Inst { def: Some(def), op });
                        Val::Reg(def)
                    }
                    None => v.clone(),
                };
                func.blocks[pi].term = Term::CondBr(c, t, f);
                // M36: the copied branch keeps its weights.
                func.blocks[pi].weights = func.blocks[me.0 as usize].weights.clone();
            }
            uses = use_counts(func);
            gone.push(p);
            // `p` may now be a candidate itself.
            if decided.is_none()
                && pi != 0
                && candidate(func, &uses, pi).is_some()
                && !keep.contains(&func.blocks[pi].name)
                && pushed.insert(pi)
            {
                work.push(pi);
            }
        }
        if gone.is_empty() {
            if let Some(saved) = saved {
                *func = saved;
            }
            continue;
        }
        let block = &mut func.blocks[b];
        let mut dead = true;
        for inst in &mut block.insts {
            if let Op::Phi { incoming, .. } = &mut inst.op {
                incoming.retain(|(_, p)| !gone.contains(p));
                dead &= incoming.is_empty();
            }
        }
        if dead {
            // Nothing reaches the block any more.
            block.insts.clear();
            block.term = Term::Unreachable;
            for to in [t, f] {
                for inst in &mut func.blocks[to.0 as usize].insts {
                    if let Op::Phi { incoming, .. } = &mut inst.op {
                        incoming.retain(|(_, p)| *p != me);
                    }
                }
            }
        }
        if let Some(saved) = saved {
            if super::super::verify::verify_function(func).is_err() {
                *func = saved;
                uses = use_counts(func);
                fresh = false;
                continue;
            }
        }
        changed = true;
    }
    changed
}

/// `vals`, the incoming values of a target's phis on the edge from block
/// `b`, as seen from predecessor `p` of `b`: a phi of `b` becomes its
/// incoming value from `p`.
fn through(func: &Function, b: usize, p: BlockId, vals: Vec<Option<Val>>) -> Vec<Option<Val>> {
    vals.into_iter()
        .map(|v| {
            let v = v?;
            let Val::Reg(r) = v else { return Some(v) };
            let phi = func.blocks[b].insts.iter().find(|i| i.def == Some(r));
            match phi.map(|i| &i.op) {
                Some(Op::Phi { incoming, .. }) => incoming
                    .iter()
                    .find(|(_, q)| *q == p)
                    .map(|(w, _)| w.clone()),
                _ => Some(v),
            }
        })
        .collect()
}

/// Rewrite 3: a block that holds nothing and jumps on is bypassed; its
/// predecessors jump straight to its target. Threading leaves such blocks
/// behind (the side of an `&&` that only supplied `false`). A loop header
/// is neither bypassed nor a target, so preheaders and the loop shape
/// that loop-invariant motion relies on stay.
fn forward_empty(func: &mut Function, keep: &HashSet<String>) -> bool {
    let cands: Vec<usize> = (1..func.blocks.len())
        .filter(|&b| {
            let block = &func.blocks[b];
            block.insts.is_empty()
                && matches!(block.term, Term::Br(to) if to.0 as usize != b)
                && !keep.contains(&block.name)
        })
        .collect();
    if cands.is_empty() {
        return false;
    }
    let mut preds = predecessors(func);
    let mut idom = dominators(func, &preds);
    // Predecessor lists are kept exact: they decide when a block is dead.
    // Dominators are rebuilt after an edge moves, so a block that becomes
    // a header mid-pass is recognised as one.
    let is_header = |preds: &[Vec<BlockId>], idom: &[Option<BlockId>], b: usize| {
        preds[b]
            .iter()
            .any(|p| dominates(idom, BlockId(b as u32), *p))
    };
    let mut changed = false;
    for b in cands {
        let me = BlockId(b as u32);
        let Term::Br(to) = func.blocks[b].term else {
            continue;
        };
        let ti = to.0 as usize;
        if idom[b].is_none()
            || idom[ti].is_none()
            || is_header(&preds, &idom, b)
            || is_header(&preds, &idom, ti)
        {
            continue;
        }
        let vals = phi_values(&func.blocks[ti], me);
        let mut left = Vec::new();
        let mut edited = false;
        for p in preds[b].clone() {
            let pi = p.0 as usize;
            // An edge from a block with several successors into a block
            // with phis is critical: its copies would need a block of
            // their own again, with a jump, and they would no longer
            // share the empty block's. Such a predecessor keeps it.
            let critical = !vals.is_empty() && !matches!(func.blocks[pi].term, Term::Br(_));
            if p == me || critical || matches!(func.blocks[pi].term, Term::IndirectBr { .. }) {
                left.push(p);
                continue;
            }
            if func.blocks[pi].term.successors().contains(&to) {
                if phi_values(&func.blocks[ti], p) != vals {
                    left.push(p);
                    continue;
                }
            } else {
                add_incoming(&mut func.blocks[ti], p, &vals);
                preds[ti].push(p);
            }
            retarget(&mut func.blocks[pi].term, me, to);
            changed = true;
            edited = true;
        }
        if left.is_empty() && !preds[b].is_empty() {
            func.blocks[b].term = Term::Unreachable;
            preds[ti].retain(|p| *p != me);
            for inst in &mut func.blocks[ti].insts {
                if let Op::Phi { incoming, .. } = &mut inst.op {
                    incoming.retain(|(_, p)| *p != me);
                }
            }
        }
        preds[b] = left;
        if edited {
            idom = dominators(func, &preds);
        }
    }
    changed
}

/// Rewrite 4, once after the other passes: a conditional branch on an
/// integer compare that is not the last instruction of the branch's
/// block, or that has other uses (value numbering merges equal compares
/// in different blocks), gets a copy of the compare as its block's last
/// instruction. Code generation then fuses compare and branch into
/// `cmp; jcc` instead of `setcc` at the compare and `test; jcc` at the
/// branch; the original goes if nothing else reads it.
pub fn sink_compares(func: &mut Function) -> bool {
    let mut defs = def_sites(func);
    let uses = use_counts(func);
    let mut changed = false;
    for b in 0..func.blocks.len() {
        let Term::CondBr(Val::Reg(c), _, _) = func.blocks[b].term else {
            continue;
        };
        let Some((db, di)) = defs[c.0 as usize] else {
            continue;
        };
        let Op::ICmp { ty, .. } = &func.blocks[db].insts[di].op else {
            continue;
        };
        if matches!(ty, Ty::Int(128) | Ty::Int(256)) {
            continue;
        }
        let last = db == b && di + 1 == func.blocks[b].insts.len();
        if last && uses[c.0 as usize] == 1 {
            continue;
        }
        if db == b && uses[c.0 as usize] == 1 {
            let inst = func.blocks[b].insts.remove(di);
            func.blocks[b].insts.push(inst);
            // Indices of later instructions in this block have shifted.
            for (i, inst) in func.blocks[b].insts.iter().enumerate() {
                if let Some(d) = inst.def {
                    defs[d.0 as usize] = Some((b, i));
                }
            }
        } else {
            let op = func.blocks[db].insts[di].op.clone();
            let def = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(1));
            func.blocks[b].insts.push(Inst { def: Some(def), op });
            if let Term::CondBr(cond, _, _) = &mut func.blocks[b].term {
                *cond = Val::Reg(def);
            }
        }
        changed = true;
    }
    changed
}

/// The predicate that is true exactly when `pred` is false. For a
/// floating compare the ordered and unordered forms swap, so a NaN
/// operand still makes exactly one of the two true.
pub(super) fn inverse(pred: &str, fp: bool) -> Option<&'static str> {
    // Integer and floating complements share some names (`uge` and so on)
    // but not the same meaning: the floating form of `uge` is also true
    // for NaN, so its complement is `olt`, not `ult`.
    if fp {
        Some(match pred {
            "oeq" => "une",
            "une" => "oeq",
            "ogt" => "ule",
            "ule" => "ogt",
            "oge" => "ult",
            "ult" => "oge",
            "olt" => "uge",
            "uge" => "olt",
            "ole" => "ugt",
            "ugt" => "ole",
            "one" => "ueq",
            "ueq" => "one",
            "ord" => "uno",
            "uno" => "ord",
            _ => return None,
        })
    } else {
        Some(match pred {
            "eq" => "ne",
            "ne" => "eq",
            "ugt" => "ule",
            "ule" => "ugt",
            "uge" => "ult",
            "ult" => "uge",
            "sgt" => "sle",
            "sle" => "sgt",
            "sge" => "slt",
            "slt" => "sge",
            _ => return None,
        })
    }
}

/// A `xor i1 %c, true` whose `%c` is a compare read nowhere else becomes
/// the inverse compare, and `xor i1 (xor i1 %x, true), true` is `%x`
/// (`!!x`, as `likely` and `unlikely` macros write it), so a negation
/// costs no instruction even where the value is stored rather than
/// branched on.
fn fold_negations(func: &mut Function) -> bool {
    let defs = def_sites(func);
    let uses = use_counts(func);
    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut changed = false;
    for b in 0..func.blocks.len() {
        for i in 0..func.blocks[b].insts.len() {
            let inst = &func.blocks[b].insts[i];
            let Op::Bin {
                op: BinOp::Xor,
                ty: Ty::Int(1),
                a,
                b: c,
            } = &inst.op
            else {
                continue;
            };
            let other = if is_true(c) {
                a
            } else if is_true(a) {
                c
            } else {
                continue;
            };
            let Val::Reg(r) = other else { continue };
            let Some((db, di)) = defs[r.0 as usize] else {
                continue;
            };
            let Some(me) = inst.def else { continue };
            let new =
                match &func.blocks[db].insts[di].op {
                    Op::ICmp { pred, ty, a, b } if uses[r.0 as usize] == 1 => inverse(pred, false)
                        .map(|p| Op::ICmp {
                            pred: p,
                            ty: ty.clone(),
                            a: a.clone(),
                            b: b.clone(),
                        }),
                    Op::FCmp { pred, ty, a, b } if uses[r.0 as usize] == 1 => inverse(pred, true)
                        .map(|p| Op::FCmp {
                            pred: p,
                            ty: ty.clone(),
                            a: a.clone(),
                            b: b.clone(),
                        }),
                    Op::Bin {
                        op: BinOp::Xor,
                        ty: Ty::Int(1),
                        a: x,
                        b: y,
                    } => {
                        let inner = if is_true(y) {
                            Some(x)
                        } else if is_true(x) {
                            Some(y)
                        } else {
                            None
                        };
                        if let Some(v) = inner {
                            subst.insert(me, v.clone());
                        }
                        None
                    }
                    _ => None,
                };
            if let Some(op) = new {
                func.blocks[b].insts[i].op = op;
                changed = true;
            }
        }
    }
    if !subst.is_empty() {
        changed = true;
        for block in &mut func.blocks {
            block
                .insts
                .retain(|inst| inst.def.is_none_or(|d| !subst.contains_key(&d)));
            for inst in &mut block.insts {
                super::constfold::rewrite_op(&mut inst.op, &subst);
            }
            super::constfold::rewrite_term(&mut block.term, &subst);
        }
    }
    changed
}
