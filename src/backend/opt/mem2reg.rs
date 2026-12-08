//! Register promotion (docs/BACKEND_DESIGN.md, section 11, item 3).
//!
//! hcc writes every local variable as an `alloca` with loads and stores,
//! as LLVM `-O0` code does. A fixed-size `alloca` in the entry block whose
//! address is used only as the address of non-`volatile`, non-atomic loads
//! and stores, all of one scalar type, is turned into SSA values: each
//! load is replaced by the value stored last on the path to it, with
//! `phi`s where paths meet, and the `alloca`, loads and stores go.
//!
//! The method is the one of Cytron, Ferrante, Rosen, Wegman and Zadeck,
//! "Efficiently Computing Static Single Assignment Form and the Control
//! Dependence Graph" (1991): `phi`s go at the iterated dominance frontier
//! of the blocks that store, and a walk of the dominator tree renames the
//! loads. Dominators and dominance frontiers are computed as in Cooper,
//! Harvey and Kennedy, "A Simple, Fast Dominance Algorithm" (2001). A
//! `phi` is placed only where the variable is live on entry (a load can
//! be reached before a store), the "pruned" form, so no dead `phi` is
//! made. A load that no store reaches reads `undef`, as the LLVM
//! Language Reference defines for memory never written.
//!
//! A function that calls `setjmp` or a function like it is left alone:
//! after `longjmp`, a variable kept in a register may lose an assignment
//! made since `setjmp`, which C11 7.13.2.1 allows only for non-`volatile`
//! locals changed between the two, and keeping memory there keeps the
//! spill-everything behaviour programs may rely on.

use std::collections::HashMap;

use super::super::bir::*;
use super::super::verify::{dominators, op_uses, predecessors, term_uses};
use super::constfold::{rewrite_op, rewrite_term};

/// Whether `func` calls a function that may return twice.
pub fn calls_setjmp(func: &Function) -> bool {
    func.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
        matches!(&inst.op, Op::Call { callee: Callee::Direct(name), .. }
            if name.contains("setjmp") || matches!(name.as_str(), "vfork" | "getcontext" | "savectx"))
    })
}

/// The size in bytes a value of a promotable type occupies in memory, or
/// `None` for a type this pass leaves in memory.
fn scalar_bytes(ty: &Ty) -> Option<u64> {
    match ty {
        Ty::Int(bits) if *bits <= 128 => Some(u64::from(bits.div_ceil(8))),
        Ty::Ptr | Ty::F64 => Some(8),
        Ty::F32 => Some(4),
        Ty::F80 => Some(10),
        _ => None,
    }
}

/// One promotable variable.
struct Var {
    ty: Ty,
}

/// Promote what can be promoted in `func`. Returns whether anything
/// changed.
pub fn run(func: &mut Function) -> bool {
    if func.blocks.is_empty() || calls_setjmp(func) {
        return false;
    }
    let vars = candidates(func);
    if vars.is_empty() {
        return false;
    }
    let n = func.blocks.len();
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let reachable = |b: usize| idom[b].is_some();
    // Dominance frontiers (Cooper, Harvey and Kennedy, figure 5).
    let mut frontier: Vec<Vec<usize>> = vec![Vec::new(); n];
    for b in 0..n {
        let live_preds: Vec<usize> = preds[b]
            .iter()
            .map(|p| p.0 as usize)
            .filter(|&p| reachable(p))
            .collect();
        if !reachable(b) || live_preds.len() < 2 {
            continue;
        }
        let stop = idom[b].expect("reachable").0 as usize;
        for p in live_preds {
            let mut runner = p;
            while runner != stop {
                if !frontier[runner].contains(&b) {
                    frontier[runner].push(b);
                }
                let up = idom[runner].expect("reachable").0 as usize;
                if up == runner {
                    break;
                }
                runner = up;
            }
        }
    }
    // Per variable: blocks that store, and blocks where it is live on
    // entry (a load comes before any store in the block, or the block
    // does not store and a successor has it live on entry).
    let mut index: HashMap<VReg, usize> = HashMap::new();
    for (i, (reg, _)) in vars.iter().enumerate() {
        index.insert(*reg, i);
    }
    let nv = vars.len();
    let mut stores = vec![vec![false; n]; nv];
    let mut exposed = vec![vec![false; n]; nv];
    let mut loads: Vec<Vec<usize>> = vec![Vec::new(); nv];
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match &inst.op {
                Op::Load {
                    ptr: Val::Reg(p), ..
                } => {
                    if let Some(&v) = index.get(p) {
                        if !stores[v][b] {
                            exposed[v][b] = true;
                        }
                        if loads[v].last() != Some(&b) {
                            loads[v].push(b);
                        }
                    }
                }
                Op::Store {
                    ptr: Val::Reg(p), ..
                } => {
                    if let Some(&v) = index.get(p) {
                        stores[v][b] = true;
                    }
                }
                _ => {}
            }
        }
    }
    let succs: Vec<Vec<usize>> = func
        .blocks
        .iter()
        .map(|b| b.term.successors().iter().map(|s| s.0 as usize).collect())
        .collect();
    let mut live_in = exposed.clone();
    for v in 0..nv {
        let mut changed = true;
        while changed {
            changed = false;
            for b in (0..n).rev() {
                if live_in[v][b] || stores[v][b] {
                    continue;
                }
                if succs[b].iter().any(|&s| live_in[v][s]) {
                    live_in[v][b] = true;
                    changed = true;
                }
            }
        }
    }
    // Place phis: the blocks of each variable's phis. A variable that
    // would need a phi in a block an `indirectbr` reaches stays in memory:
    // the copies for such phis run before the jump for every possible
    // destination (as in a computed-goto interpreter loop, whose every
    // handler would get one), which costs far more than the memory.
    let computed_target: Vec<bool> = (0..n)
        .map(|b| {
            preds[b]
                .iter()
                .any(|p| matches!(func.blocks[p.0 as usize].term, Term::IndirectBr { .. }))
        })
        .collect();
    let mut dispatch = Dispatch::new(func);
    let mut new_phis: Vec<Vec<(usize, VReg)>> = vec![Vec::new(); n];
    for (v, (alloca, var)) in vars.iter().enumerate() {
        let mut work: Vec<usize> = (0..n).filter(|&b| stores[v][b] && reachable(b)).collect();
        let mut queued = vec![false; n];
        let mut placed = vec![false; n];
        let mut blocks = Vec::new();
        for &b in &work {
            queued[b] = true;
        }
        while let Some(b) = work.pop() {
            for &f in &frontier[b] {
                if placed[f] || !live_in[v][f] {
                    continue;
                }
                placed[f] = true;
                blocks.push(f);
                if !queued[f] {
                    queued[f] = true;
                    work.push(f);
                }
            }
        }
        if blocks.iter().any(|&f| computed_target[f]) {
            index.remove(alloca);
            continue;
        }
        // A phi in a shared computed-goto dispatch block
        // ([`super::dispatch`]) is copied at the end of every handler.
        // Worth it for the interpreter's own state (program counter,
        // frame base, current instruction), which most handlers read;
        // not for a handler's local that is live round the loop only
        // because the liveness here cannot see that the paths reading it
        // first never run.
        if blocks
            .iter()
            .any(|&f| !dispatch.widely_used(f, &loads[v], &idom))
        {
            index.remove(alloca);
            continue;
        }
        for f in blocks {
            let reg = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(var.ty.clone());
            new_phis[f].push((v, reg));
        }
    }
    if index.is_empty() {
        return false;
    }
    // Rename along the dominator tree, depth first.
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, d) in idom.iter().enumerate().skip(1) {
        if let Some(d) = d {
            children[d.0 as usize].push(b);
        }
    }
    let mut subst: HashMap<VReg, Val> = HashMap::new();
    // The incoming value of each new phi for each predecessor.
    let mut incoming: HashMap<VReg, Vec<(Val, BlockId)>> = HashMap::new();
    // Walk the dominator tree. After renaming a block, one snapshot of
    // its state is kept for the remaining children, and restored before
    // each of them, so peak memory follows the tree depth rather than a
    // block's child count (a large `switch` can have many children).
    let mut pending: Vec<(usize, usize, Vec<Val>)> = Vec::new();
    let mut cur_block = 0usize;
    let mut cur = vec![Val::Undef; nv];
    'walk: loop {
        let b = cur_block;
        for &(v, reg) in &new_phis[b] {
            cur[v] = Val::Reg(reg);
        }
        for inst in &func.blocks[b].insts {
            match &inst.op {
                Op::Load {
                    ptr: Val::Reg(p), ..
                } => {
                    if let (Some(&v), Some(def)) = (index.get(p), inst.def) {
                        subst.insert(def, cur[v].clone());
                    }
                }
                Op::Store {
                    ptr: Val::Reg(p),
                    val,
                    ..
                } => {
                    if let Some(&v) = index.get(p) {
                        cur[v] = val.clone();
                    }
                }
                _ => {}
            }
        }
        for &s in &succs[b] {
            for &(v, reg) in &new_phis[s] {
                let list = incoming.entry(reg).or_default();
                if !list.iter().any(|(_, from)| from.0 as usize == b) {
                    list.push((cur[v].clone(), BlockId(b as u32)));
                }
            }
        }
        if children[b].is_empty() {
            loop {
                let Some((parent, next, after)) = pending.pop() else {
                    break 'walk;
                };
                if next < children[parent].len() {
                    cur.clone_from(&after);
                    cur_block = children[parent][next];
                    pending.push((parent, next + 1, after));
                    continue 'walk;
                }
            }
        } else {
            let after = cur.clone();
            cur_block = children[b][0];
            pending.push((b, 1, after));
        }
    }
    // Loads in unreachable blocks read nothing defined.
    for (b, block) in func.blocks.iter().enumerate() {
        if reachable(b) {
            continue;
        }
        for inst in &block.insts {
            if let (
                Op::Load {
                    ptr: Val::Reg(p), ..
                },
                Some(def),
            ) = (&inst.op, inst.def)
            {
                if index.contains_key(p) {
                    subst.insert(def, Val::Undef);
                }
            }
        }
    }
    // Rewrite: delete the allocas, loads and stores; insert the phis
    // (after the block's own) with an entry for every predecessor.
    let promoted = |val: &Val| matches!(val, Val::Reg(p) if index.contains_key(p));
    for (b, block) in func.blocks.iter_mut().enumerate() {
        block.insts.retain(|inst| {
            let gone = match &inst.op {
                Op::Load { ptr, .. } | Op::Store { ptr, .. } => promoted(ptr),
                Op::Alloca { .. } => inst.def.is_some_and(|d| index.contains_key(&d)),
                _ => false,
            };
            !gone
        });
        if !new_phis[b].is_empty() {
            let at = block
                .insts
                .iter()
                .take_while(|i| matches!(i.op, Op::Phi { .. }))
                .count();
            let made: Vec<Inst> = new_phis[b]
                .iter()
                .map(|&(v, reg)| {
                    let mut list = incoming.remove(&reg).unwrap_or_default();
                    for p in &preds[b] {
                        if !list.iter().any(|(_, from)| from == p) {
                            list.push((Val::Undef, *p));
                        }
                    }
                    Inst {
                        def: Some(reg),
                        op: Op::Phi {
                            ty: vars[v].1.ty.clone(),
                            incoming: list,
                        },
                    }
                })
                .collect();
            block.insts.splice(at..at, made);
        }
        for inst in &mut block.insts {
            rewrite_op(&mut inst.op, &subst);
        }
        rewrite_term(&mut block.term, &subst);
    }
    true
}

/// The promotable `alloca`s of `func`, in order, with their types.
fn candidates(func: &Function) -> Vec<(VReg, Var)> {
    let mut size: HashMap<VReg, u64> = HashMap::new();
    for inst in &func.blocks[0].insts {
        if let (
            Op::Alloca {
                size: s,
                count: None,
                ..
            },
            Some(def),
        ) = (&inst.op, inst.def)
        {
            size.insert(def, *s);
        }
    }
    if size.is_empty() {
        return Vec::new();
    }
    // `None` once a use disqualifies the alloca.
    let mut ty: HashMap<VReg, Option<Ty>> = size.keys().map(|r| (*r, None)).collect();
    let mut bad: std::collections::HashSet<VReg> = std::collections::HashSet::new();
    let mut access = |reg: VReg, t: &Ty, bad: &mut std::collections::HashSet<VReg>| {
        let fits = scalar_bytes(t).is_some_and(|b| b <= size[&reg]);
        match ty.get_mut(&reg) {
            Some(slot @ None) if fits => *slot = Some(t.clone()),
            Some(Some(seen)) if seen == t => {}
            _ => {
                bad.insert(reg);
            }
        }
    };
    for block in &func.blocks {
        for inst in &block.insts {
            match &inst.op {
                Op::Load {
                    ty: t,
                    ptr: Val::Reg(p),
                    volatile: false,
                    atomic: None,
                    ..
                } if size.contains_key(p) => access(*p, t, &mut bad),
                Op::Store {
                    ty: t,
                    val,
                    ptr: Val::Reg(p),
                    volatile: false,
                    atomic: None,
                    ..
                } if size.contains_key(p) => {
                    access(*p, t, &mut bad);
                    if let Val::Reg(v) = val {
                        if size.contains_key(v) {
                            bad.insert(*v);
                        }
                    }
                }
                op => {
                    for val in op_uses(op) {
                        if let Val::Reg(r) = val {
                            if size.contains_key(r) {
                                bad.insert(*r);
                            }
                        }
                    }
                }
            }
        }
        for val in term_uses(&block.term) {
            if let Val::Reg(r) = val {
                if size.contains_key(r) {
                    bad.insert(*r);
                }
            }
        }
    }
    let mut out = Vec::new();
    for inst in &func.blocks[0].insts {
        let Some(def) = inst.def else { continue };
        if bad.contains(&def) {
            continue;
        }
        if let Some(Some(t)) = ty.remove(&def) {
            out.push((def, Var { ty: t }));
        }
    }
    out
}

/// The dispatch blocks of a function: blocks ending in an `indirectbr`
/// with at least [`DISPATCH_MIN_DESTS`] destinations.
struct Dispatch {
    /// For each dispatch block, its destinations (block indices).
    dests: HashMap<usize, Vec<usize>>,
    /// Memo of the region (nearest dominating destination) of each block,
    /// per dispatch block.
    region: HashMap<usize, Vec<Option<Option<usize>>>>,
}

/// Fewest destinations for which [`Dispatch`] applies its use test.
const DISPATCH_MIN_DESTS: usize = 8;

impl Dispatch {
    fn new(func: &Function) -> Dispatch {
        let mut dests = HashMap::new();
        for (b, block) in func.blocks.iter().enumerate() {
            if let Term::IndirectBr { dests: d, .. } = &block.term {
                let mut u: Vec<usize> = d.iter().map(|t| t.0 as usize).collect();
                u.sort_unstable();
                u.dedup();
                if u.len() >= DISPATCH_MIN_DESTS {
                    dests.insert(b, u);
                }
            }
        }
        Dispatch {
            dests,
            region: HashMap::new(),
        }
    }

    /// Whether a variable loaded in `loads` may have a phi in block `f`:
    /// always unless `f` is a dispatch block; then the loads must lie in
    /// the dominator subtrees of at least a quarter of its destinations.
    fn widely_used(&mut self, f: usize, loads: &[usize], idom: &[Option<BlockId>]) -> bool {
        let Some(dests) = self.dests.get(&f) else {
            return true;
        };
        let need = (dests.len() / 4).max(2);
        let n = idom.len();
        let memo = self.region.entry(f).or_insert_with(|| vec![None; n]);
        let mut hit: Vec<usize> = Vec::new();
        for &b in loads {
            // Walk up the dominator tree to the nearest destination.
            let mut path = Vec::new();
            let mut x = b;
            let found = loop {
                if let Some(r) = memo[x] {
                    break r;
                }
                if dests.binary_search(&x).is_ok() {
                    break Some(x);
                }
                path.push(x);
                match idom[x] {
                    Some(up) if up.0 as usize != x => x = up.0 as usize,
                    _ => break None,
                }
            };
            for p in path {
                memo[p] = Some(found);
            }
            if let Some(r) = found {
                if !hit.contains(&r) {
                    hit.push(r);
                    if hit.len() >= need {
                        return true;
                    }
                }
            }
        }
        false
    }
}
