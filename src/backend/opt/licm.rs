//! Loop-invariant code motion (docs/BACKEND_DESIGN.md, section 11,
//! milestone M13).
//!
//! A computation that does not change in a natural loop is moved to the
//! loop's preheader, as in Click, "Global Code Motion / Global Value
//! Numbering", PLDI 1995: the preheader is the shallowest legal
//! placement on the dominator tree for a value that must execute when
//! the loop is entered. Dominators and the natural loops built from
//! them follow Cooper, Harvey and Kennedy, "A Simple, Fast Dominance
//! Algorithm" (2001).
//!
//! Only a must-execute instruction is moved (its block dominates every
//! exiting block of the loop, so the instruction would have run when
//! the loop was entered). Loads, stores, calls, allocations and phis
//! stay where they are: a load needs alias information, and a phi is
//! already at a join. `-O0` does not run the pass.

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::regalloc::cost::{block_freqs, loop_depths};
use super::super::verify::{dominates, dominators, for_each_op_use, predecessors};
use super::loadelim::{is_mem_copy_intrinsic, is_mem_intrinsic, Globals};

/// A natural loop: the header and the blocks that reach a back edge
/// into it without passing through the header.
pub(super) struct Loop {
    pub(super) header: BlockId,
    pub(super) blocks: FastSet<BlockId>,
}

/// Hoist must-execute loop-invariant instructions to each loop's
/// preheader, innermost first. Returns whether anything moved.
/// Maximum number of loop-invariant loads hoisted per loop (M46, -O1).
const MAX_HOISTED_LOADS: usize = 6;
/// Maximum number of loop-invariant loads hoisted per loop at -O2 (M50).
const MAX_HOISTED_LOADS_O2: usize = 16;
/// Maximum number of rebuilt 64-bit constants hoisted per loop (M46).
const WIDE_CONSTS_PER_LOOP: usize = 4;

pub fn run(func: &mut Function, globals: &Globals) -> bool {
    run_inner(func, globals, false, false, false)
}

/// `-O2` loop-invariant code motion (M50): uses non-escaping `MemZero` /
/// `llvm.mem*` local tracking and raises the per-loop hoisted-load cap.
pub fn run_o2(func: &mut Function, globals: &Globals) -> bool {
    run_inner(func, globals, true, false, false)
}

/// `-O2` LICM with optional M53 `base_hoist_o2` invariant global-load
/// refinements (constant globals and non-clobbering LLVM intrinsics).
pub fn run_o2_with(
    func: &mut Function,
    globals: &Globals,
    alias_o2: bool,
    base_hoist_o2: bool,
) -> bool {
    run_inner(func, globals, alias_o2, base_hoist_o2, false)
}

/// `-O2` LICM with optional M58 `spec_licm_o2` frequency-guarded
/// speculative hoisting of expensive trap-free loop-invariant ops.
pub fn run_o2_spec(
    func: &mut Function,
    globals: &Globals,
    alias_o2: bool,
    base_hoist_o2: bool,
    spec_licm_o2: bool,
) -> bool {
    run_inner(func, globals, alias_o2, base_hoist_o2, spec_licm_o2)
}

/// Expensive trap-free arithmetic eligible for frequency-guarded speculative
/// hoisting out of non-must-execute loop blocks (`spec_licm_o2`, M58):
/// integer multiplies and `PtrIndex` address computations whose scale cannot
/// fold directly into an x86-64 SIB addressing mode.
fn is_expensive_spec_op(op: &Op) -> bool {
    match op {
        Op::PtrIndex { scale, .. } => {
            !(*scale > 0 && (*scale as u64).is_power_of_two() && *scale <= 8)
        }
        Op::Bin { op: BinOp::Mul, .. } => true,
        _ => false,
    }
}

fn run_inner(
    func: &mut Function,
    globals: &Globals,
    o2: bool,
    base_hoist_o2: bool,
    spec_licm_o2: bool,
) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut loops = natural_loops(func, &preds, &idom);
    if loops.is_empty() {
        return false;
    }
    // Innermost first, so a value invariant in a nest rises one
    // preheader at a time.
    loops.sort_by_key(|l| l.blocks.len());
    // The block that defines each value, kept up to date as code moves
    // (rebuilding it for every loop made the pass quadratic in the size
    // of the function, M18).
    let mut def_of = def_blocks(func);
    let func_mem = if o2 {
        FuncMem::new_o2(func)
    } else {
        FuncMem::new(func)
    };
    let max_loads = if o2 {
        MAX_HOISTED_LOADS_O2
    } else {
        MAX_HOISTED_LOADS
    };
    let freqs = if spec_licm_o2 {
        block_freqs(func, &loop_depths(func))
    } else {
        Vec::new()
    };
    let mut changed = false;
    for i in 0..loops.len() {
        if hoist_one(
            func,
            &idom,
            &mut loops,
            i,
            &mut def_of,
            globals,
            &func_mem,
            max_loads,
            o2,
            base_hoist_o2,
            spec_licm_o2,
            &freqs,
        ) {
            changed = true;
        }
    }
    changed
}

pub(super) fn natural_loops(
    func: &Function,
    preds: &[Vec<BlockId>],
    idom: &[Option<BlockId>],
) -> Vec<Loop> {
    // Union loops that share a header (several back edges into one).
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

/// The block of each value's defining instruction, `u32::MAX` for a
/// parameter or an undefined value.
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MemBase {
    Local(VReg),
    Global(String),
    Reg(VReg),
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct MemAddr {
    pub(super) base: MemBase,
    pub(super) offset: Option<i64>,
}

pub(super) struct FuncMem {
    pub(super) alloca_size: FastMap<VReg, u64>,
    pub(super) escaped_locals: FastSet<VReg>,
    addrs: FastMap<VReg, MemAddr>,
}

impl FuncMem {
    fn new(func: &Function) -> Self {
        Self::build(func, false)
    }

    pub(super) fn new_o2(func: &Function) -> Self {
        Self::build(func, true)
    }

    fn build(func: &Function, o2: bool) -> Self {
        let mut alloca_size = FastMap::default();
        let mut addrs: FastMap<VReg, MemAddr> = FastMap::default();
        let order = super::super::verify::reverse_postorder(func);
        for &b in &order {
            for inst in &func.blocks[b.0 as usize].insts {
                let Some(def) = inst.def else { continue };
                match &inst.op {
                    Op::Alloca {
                        size, count: None, ..
                    } => {
                        alloca_size.insert(def, *size);
                        addrs.insert(
                            def,
                            MemAddr {
                                base: MemBase::Local(def),
                                offset: Some(0),
                            },
                        );
                    }
                    Op::PtrOff { base, offset } => {
                        let mut a = resolve_addr(&addrs, base);
                        a.offset = a.offset.and_then(|o| o.checked_add(*offset));
                        addrs.insert(def, a);
                    }
                    Op::PtrIndex {
                        base,
                        index,
                        scale,
                        index_ty,
                    } => {
                        let mut a = resolve_addr(&addrs, base);
                        let k = match (index, index_ty) {
                            (Val::Int(bits), Ty::Int(n)) if *n <= 64 => {
                                let x = (*bits as u64 as i64) << (64 - n) >> (64 - n);
                                x.checked_mul(*scale)
                            }
                            _ => None,
                        };
                        a.offset = match (a.offset, k) {
                            (Some(o), Some(k)) => o.checked_add(k),
                            _ => None,
                        };
                        addrs.insert(def, a);
                    }
                    _ => {}
                }
            }
        }
        let local_of = |v: &Val| match v {
            Val::Reg(r) => match addrs.get(r) {
                Some(MemAddr {
                    base: MemBase::Local(l),
                    ..
                }) => Some(*l),
                _ => None,
            },
            _ => None,
        };
        let mut escaped_locals = FastSet::default();
        for block in &func.blocks {
            for inst in &block.insts {
                match &inst.op {
                    Op::Load { .. } | Op::PtrOff { .. } => {}
                    Op::MemZero { .. } if o2 => {}
                    Op::Store { val, .. } => {
                        if let Some(l) = local_of(val) {
                            escaped_locals.insert(l);
                        }
                    }
                    Op::PtrIndex { index, .. } => {
                        if let Some(l) = local_of(index) {
                            escaped_locals.insert(l);
                        }
                    }
                    Op::Call {
                        callee: Callee::Direct(cname),
                        args,
                        ..
                    } if o2 && is_mem_intrinsic(cname) => {
                        let skip = if is_mem_copy_intrinsic(cname) { 2 } else { 1 };
                        for (_, _, a) in args.iter().skip(skip) {
                            if let Some(l) = local_of(a) {
                                escaped_locals.insert(l);
                            }
                        }
                    }
                    op => for_each_op_use(op, &mut |v| {
                        if let Some(l) = local_of(v) {
                            escaped_locals.insert(l);
                        }
                    }),
                }
            }
            super::super::verify::for_each_term_use(&block.term, &mut |v| {
                if let Some(l) = local_of(v) {
                    escaped_locals.insert(l);
                }
            });
        }
        FuncMem {
            alloca_size,
            escaped_locals,
            addrs,
        }
    }

    pub(super) fn addr_of(&self, v: &Val) -> MemAddr {
        resolve_addr(&self.addrs, v)
    }
}

fn resolve_addr(addrs: &FastMap<VReg, MemAddr>, v: &Val) -> MemAddr {
    match v {
        Val::Reg(r) => addrs.get(r).cloned().unwrap_or(MemAddr {
            base: MemBase::Reg(*r),
            offset: Some(0),
        }),
        Val::Sym(name, off) => MemAddr {
            base: MemBase::Global(name.clone()),
            offset: Some(*off),
        },
        _ => MemAddr {
            base: MemBase::Unknown,
            offset: None,
        },
    }
}

pub(super) fn scalar_load_bytes(ty: &Ty) -> Option<u64> {
    match ty {
        Ty::Int(bits) if matches!(bits, 8 | 16 | 32 | 64) => Some(u64::from(*bits / 8)),
        Ty::Ptr | Ty::F64 => Some(8),
        Ty::F32 => Some(4),
        _ => None,
    }
}

struct LoopWrites {
    has_call: bool,
    has_sync: bool,
    stores: Vec<(MemAddr, Option<u64>)>,
}

fn is_pure_intrinsic(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("llvm.") else {
        return false;
    };
    let base = rest.split('.').next().unwrap_or("");
    matches!(
        base,
        "lifetime"
            | "dbg"
            | "assume"
            | "expect"
            | "ctlz"
            | "cttz"
            | "ctpop"
            | "bswap"
            | "bitreverse"
            | "fshl"
            | "fshr"
            | "smax"
            | "smin"
            | "umax"
            | "umin"
            | "abs"
            | "fabs"
            | "sqrt"
            | "fma"
            | "minnum"
            | "maxnum"
            | "copysign"
            | "ceil"
            | "floor"
            | "trunc"
            | "round"
            | "rint"
            | "nearbyint"
    )
}

impl LoopWrites {
    fn analyze(
        func: &Function,
        blocks: &FastSet<BlockId>,
        fm: &FuncMem,
        o2: bool,
        base_hoist_o2: bool,
    ) -> Self {
        let mut has_call = false;
        let mut has_sync = false;
        let mut stores = Vec::new();
        for &b in blocks {
            for inst in &func.blocks[b.0 as usize].insts {
                match &inst.op {
                    Op::Call { callee, args, .. } => {
                        if base_hoist_o2 {
                            if let Callee::Direct(cname) = callee {
                                if is_pure_intrinsic(cname) {
                                    continue;
                                }
                                if is_mem_intrinsic(cname) && !args.is_empty() {
                                    let len = args.get(2).and_then(|(_, _, v)| match v {
                                        Val::Int(n) => u64::try_from(*n).ok(),
                                        _ => None,
                                    });
                                    stores.push((fm.addr_of(&args[0].2), len));
                                    continue;
                                }
                            }
                        }
                        has_call = true;
                        if o2 {
                            if let Callee::Direct(cname) = callee {
                                if is_mem_intrinsic(cname) && !args.is_empty() {
                                    let len = args.get(2).and_then(|(_, _, v)| match v {
                                        Val::Int(n) => u64::try_from(*n).ok(),
                                        _ => None,
                                    });
                                    stores.push((fm.addr_of(&args[0].2), len));
                                }
                            }
                        }
                    }
                    Op::AtomicRmw { .. } | Op::CmpXchg { .. } | Op::Fence { .. } => {
                        has_sync = true;
                    }
                    Op::Load {
                        atomic:
                            Some(
                                crate::backend::bir::Ordering::Acquire
                                | crate::backend::bir::Ordering::AcqRel
                                | crate::backend::bir::Ordering::SeqCst,
                            ),
                        ..
                    } => {
                        has_sync = true;
                    }
                    Op::Store { ty, ptr, .. } => {
                        stores.push((fm.addr_of(ptr), scalar_load_bytes(ty)));
                    }
                    Op::MemZero { ptr, size, .. } => {
                        stores.push((fm.addr_of(ptr), Some(*size)));
                    }
                    _ => {}
                }
            }
        }
        LoopWrites {
            has_call,
            has_sync,
            stores,
        }
    }

    fn may_clobber(
        &self,
        load_addr: &MemAddr,
        load_bytes: u64,
        globals: &Globals,
        fm: &FuncMem,
        base_hoist_o2: bool,
    ) -> bool {
        if base_hoist_o2 {
            if let MemBase::Global(g) = &load_addr.base {
                if globals.is_const(g) {
                    return false;
                }
            }
        }
        let is_unaliased_local = matches!(
            load_addr.base,
            MemBase::Local(l) if !fm.escaped_locals.contains(&l)
        );
        if (self.has_call || self.has_sync) && !is_unaliased_local {
            return true;
        }
        for (wa, wb) in &self.stores {
            if addrs_may_alias(load_addr, load_bytes, wa, *wb, globals, fm) {
                return true;
            }
        }
        false
    }
}

pub(super) fn addrs_may_alias(
    a: &MemAddr,
    a_bytes: u64,
    b: &MemAddr,
    b_bytes: Option<u64>,
    globals: &Globals,
    fm: &FuncMem,
) -> bool {
    if a.base == b.base {
        if let (Some(ao), Some(bo), Some(bb)) = (a.offset, b.offset, b_bytes) {
            if let (Some(a_end), Some(b_end)) =
                (ao.checked_add(a_bytes as i64), bo.checked_add(bb as i64))
            {
                if a_end <= bo || b_end <= ao {
                    return false;
                }
            }
        }
        return true;
    }
    match (&a.base, &b.base) {
        (MemBase::Local(la), _) if !fm.escaped_locals.contains(la) => false,
        (_, MemBase::Local(lb)) if !fm.escaped_locals.contains(lb) => false,
        (MemBase::Local(_), MemBase::Local(_)) => false,
        (MemBase::Local(_), MemBase::Global(_)) | (MemBase::Global(_), MemBase::Local(_)) => false,
        (MemBase::Global(ga), MemBase::Global(gb))
            if globals.is_distinct(ga) && globals.is_distinct(gb) =>
        {
            false
        }
        (MemBase::Global(ga), _) if globals.is_private(ga) => false,
        (_, MemBase::Global(gb)) if globals.is_private(gb) => false,
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn hoist_one(
    func: &mut Function,
    idom: &[Option<BlockId>],
    loops: &mut [Loop],
    i: usize,
    def_of: &mut Vec<u32>,
    globals: &Globals,
    fm: &FuncMem,
    max_loads: usize,
    o2: bool,
    base_hoist_o2: bool,
    spec_licm_o2: bool,
    freqs: &[u64],
) -> bool {
    let header = loops[i].header;
    if loops[i].blocks.len() == 1 && !has_self_loop(func, header) {
        return false;
    }
    let lp = &loops[i];
    let exiting = exiting_blocks(func, lp);
    let writes = LoopWrites::analyze(func, &lp.blocks, fm, o2, base_hoist_o2);
    let mut hoisted_loads = 0usize;
    let mut hoist: Vec<(BlockId, usize)> = Vec::new();
    let mut moving: FastSet<VReg> = FastSet::default();
    let mut order: Vec<BlockId> = lp.blocks.iter().copied().collect();
    // A definition dominates its uses, so the header (which dominates
    // the body) is visited first, then the other blocks.
    order.sort_by_key(|b| if *b == lp.header { 0 } else { 1 + b.0 });
    for &b in &order {
        let is_must = must_execute(idom, b, &exiting, lp.header);
        let mut header_safe_prefix = b == lp.header;
        for (idx, inst) in func.blocks[b.0 as usize].insts.iter().enumerate() {
            if let Op::Load {
                ty,
                ptr,
                volatile: false,
                atomic: None,
                ..
            } = &inst.op
            {
                if hoisted_loads < max_loads
                    && operands_invariant(&inst.op, def_of, &lp.blocks, &moving)
                {
                    if let Some(bytes) = scalar_load_bytes(ty) {
                        let addr = fm.addr_of(ptr);
                        let deref_safe = match &addr.base {
                            MemBase::Global(g) => addr.offset.is_some_and(|off| {
                                off >= 0
                                    && globals
                                        .safe_size(g)
                                        .is_some_and(|sz| (off as u64).saturating_add(bytes) <= sz)
                            }),
                            MemBase::Local(l) => addr.offset.is_some_and(|off| {
                                off >= 0
                                    && fm
                                        .alloca_size
                                        .get(l)
                                        .is_some_and(|&sz| (off as u64).saturating_add(bytes) <= sz)
                            }),
                            _ => false,
                        };
                        let exec_safe = deref_safe || header_safe_prefix;
                        if exec_safe
                            && !writes.may_clobber(&addr, bytes, globals, fm, base_hoist_o2)
                        {
                            if let Some(d) = inst.def {
                                moving.insert(d);
                            }
                            hoist.push((b, idx));
                            hoisted_loads += 1;
                            continue;
                        }
                    }
                }
            }
            if header_safe_prefix
                && (matches!(
                    inst.op,
                    Op::Call { .. }
                        | Op::Load { .. }
                        | Op::Store { .. }
                        | Op::MemZero { .. }
                        | Op::AtomicRmw { .. }
                        | Op::CmpXchg { .. }
                ) || (matches!(
                    inst.op,
                    Op::Bin {
                        op: BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem,
                        ..
                    }
                ) && !movable(&inst.op)))
            {
                header_safe_prefix = false;
            }
            let can_move = if is_must {
                movable(&inst.op)
            } else if spec_licm_o2
                && movable(&inst.op)
                && (is_expensive_spec_op(&inst.op)
                    || matches!(
                        inst.op,
                        Op::Cast {
                            op: CastOp::ZExt | CastOp::SExt,
                            ..
                        }
                    ) && inst.def.is_some_and(|d| {
                        // Only hoist ZExt/SExt speculatively when it feeds an
                        // expensive trap-free op in this loop.
                        lp.blocks.iter().any(|&lb| {
                            func.blocks[lb.0 as usize].insts.iter().any(|li| {
                                is_expensive_spec_op(&li.op) && {
                                    let mut hit = false;
                                    for_each_op_use(&li.op, &mut |v| {
                                        if matches!(v, Val::Reg(r) if *r == d) {
                                            hit = true;
                                        }
                                    });
                                    hit
                                }
                            })
                        })
                    }))
            {
                let hf = freqs.get(lp.header.0 as usize).copied().unwrap_or(1);
                let bf = freqs.get(b.0 as usize).copied().unwrap_or(0);
                bf.saturating_mul(2) >= hf
            } else {
                false
            };
            if !can_move {
                continue;
            }
            if !operands_invariant(&inst.op, def_of, &lp.blocks, &moving) {
                continue;
            }
            if let Some(d) = inst.def {
                moving.insert(d);
            }
            hoist.push((b, idx));
        }
    }
    if hoist.is_empty() {
        return false;
    }
    // Insert a preheader only when there is something to move, so a
    // loop with no invariant computation keeps its original edges.
    let Some((pre, fresh)) = ensure_preheader(func, &loops[i]) else {
        return false;
    };
    if fresh {
        // The new preheader sits on the outer loop's path into this
        // header, so later (larger) loops that contain the header
        // must treat it as one of their blocks.
        for loop_j in loops.iter_mut().skip(i + 1) {
            if loop_j.blocks.contains(&header) {
                loop_j.blocks.insert(pre);
            }
        }
    }
    let mut taken: HashMap<BlockId, HashSet<usize>> = HashMap::new();
    let mut insts = Vec::new();
    for &(b, i) in &hoist {
        taken.entry(b).or_default().insert(i);
        insts.push(func.blocks[b.0 as usize].insts[i].clone());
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
    // Append after the preheader's existing instructions (just before
    // the branch). Inserting at the first non-phi would place a hoist
    // before a value the preheader itself defines, for example an
    // alloca that an invariant GEP uses.
    let pre_block = &mut func.blocks[pre.0 as usize];
    pre_block.insts.extend(insts);
    // What the preheader now defines (its new phis and the moved code).
    def_of.resize(func.vreg_types.len(), u32::MAX);
    for inst in &func.blocks[pre.0 as usize].insts {
        if let Some(d) = inst.def {
            def_of[d.0 as usize] = pre.0;
        }
    }
    true
}

fn has_self_loop(func: &Function, header: BlockId) -> bool {
    func.blocks[header.0 as usize]
        .term
        .successors()
        .contains(&header)
}

fn exiting_blocks(func: &Function, lp: &Loop) -> Vec<BlockId> {
    lp.blocks
        .iter()
        .copied()
        .filter(|&b| {
            func.blocks[b.0 as usize]
                .term
                .successors()
                .iter()
                .any(|s| !lp.blocks.contains(s))
        })
        .collect()
}

/// A block must execute when the loop is entered if every way out of
/// the loop goes through it. In a loop with no exit, only the header
/// is treated as must-execute.
fn must_execute(
    idom: &[Option<BlockId>],
    b: BlockId,
    exiting: &[BlockId],
    header: BlockId,
) -> bool {
    if exiting.is_empty() {
        return b == header;
    }
    exiting.iter().all(|&n| dominates(idom, b, n))
}

fn movable(op: &Op) -> bool {
    match op {
        // An earlier instruction in the loop (a call that exits, say) may
        // be what keeps a division from running with a zero divisor, so
        // division and remainder move only by a constant that cannot
        // trap: nonzero, and for signed ops not -1 (INT_MIN / -1).
        Op::Bin { op, ty, b, .. }
            if matches!(op, BinOp::SDiv | BinOp::UDiv | BinOp::SRem | BinOp::URem) =>
        {
            let Val::Int(d) = b else {
                return false;
            };
            let ones = match ty {
                Ty::Int(n) if *n < 128 => (1u128 << n) - 1,
                _ => u128::MAX,
            };
            *d != 0 && (matches!(op, BinOp::UDiv | BinOp::URem) || *d != ones)
        }
        Op::Bin { .. }
        | Op::FNeg { .. }
        | Op::ICmp { .. }
        | Op::FCmp { .. }
        | Op::Cast { .. }
        | Op::PtrOff { .. }
        | Op::PtrIndex { .. }
        | Op::Select { .. }
        | Op::ExtractValue { .. }
        | Op::InsertValue { .. } => true,
        Op::Load { .. }
        | Op::Store { .. }
        | Op::MemZero { .. }
        | Op::Alloca { .. }
        | Op::Phi { .. }
        | Op::Call { .. }
        | Op::AtomicRmw { .. }
        | Op::CmpXchg { .. }
        | Op::Fence { .. } => false,
    }
}

fn operands_invariant(
    op: &Op,
    def_of: &[u32],
    loop_blocks: &FastSet<BlockId>,
    moving: &FastSet<VReg>,
) -> bool {
    let mut all = true;
    for_each_op_use(op, &mut |v| {
        if !all {
            return;
        }
        all = match v {
            Val::Reg(r) => {
                moving.contains(r)
                    || def_of
                        .get(r.0 as usize)
                        .is_none_or(|&b| b == u32::MAX || !loop_blocks.contains(&BlockId(b)))
            }
            Val::Undef | Val::Poison => false,
            _ => true,
        };
    });
    all
}

/// The unique outside predecessor if it already branches only to the
/// header, or a fresh preheader, or `None` when the header is reached
/// by an indirect branch from outside (the block address still points
/// at the header, so a rewritten destination list would be wrong).
/// The flag is `true` when a new block was inserted.
pub(super) fn ensure_preheader(func: &mut Function, lp: &Loop) -> Option<(BlockId, bool)> {
    let preds = predecessors(func);
    let header = lp.header;
    let outside: Vec<BlockId> = preds[header.0 as usize]
        .iter()
        .copied()
        .filter(|p| !lp.blocks.contains(p))
        .collect();
    if outside.is_empty() {
        return None;
    }
    if outside
        .iter()
        .any(|&p| matches!(func.blocks[p.0 as usize].term, Term::IndirectBr { .. }))
    {
        return None;
    }
    if outside.len() == 1 {
        let p = outside[0];
        let succs = func.blocks[p.0 as usize].term.successors();
        if succs.iter().all(|s| *s == header) {
            return Some((p, false));
        }
    }
    let name = fresh_name(
        func,
        &format!("{}.pre", func.blocks[header.0 as usize].name),
    );
    let pre = BlockId(func.blocks.len() as u32);
    let mut pre_phis: Vec<Inst> = Vec::new();
    let mut new_types: Vec<Ty> = Vec::new();
    let n_insts = func.blocks[header.0 as usize].insts.len();
    for i in 0..n_insts {
        let ty = match &func.blocks[header.0 as usize].insts[i].op {
            Op::Phi { ty, .. } => ty.clone(),
            _ => break,
        };
        let incoming: Vec<(Val, BlockId)> = match &mut func.blocks[header.0 as usize].insts[i].op {
            Op::Phi { incoming, .. } => std::mem::take(incoming),
            _ => break,
        };
        let mut from_out = Vec::new();
        let mut from_in = Vec::new();
        for (v, b) in incoming {
            if lp.blocks.contains(&b) {
                from_in.push((v, b));
            } else {
                from_out.push((v, b));
            }
        }
        let val = if from_out.is_empty() {
            Val::Undef
        } else if from_out.iter().all(|(v, _)| *v == from_out[0].0) {
            from_out[0].0.clone()
        } else {
            let r = VReg((func.vreg_types.len() + new_types.len()) as u32);
            new_types.push(ty.clone());
            pre_phis.push(Inst {
                def: Some(r),
                op: Op::Phi {
                    ty,
                    incoming: from_out,
                },
            });
            Val::Reg(r)
        };
        from_in.insert(0, (val, pre));
        if let Op::Phi { incoming, .. } = &mut func.blocks[header.0 as usize].insts[i].op {
            *incoming = from_in;
        }
    }
    func.vreg_types.extend(new_types);
    func.blocks.push(Block {
        name,
        insts: pre_phis,
        term: Term::Br(header),
        weights: Vec::new(),
    });
    let (header_name, pre_name) = (
        func.blocks[header.0 as usize].name.clone(),
        func.blocks[pre.0 as usize].name.clone(),
    );
    for p in outside {
        retarget(&mut func.blocks[p.0 as usize].term, header, pre);
        // M36: a branch weight follows the edge to the preheader.
        for (to, _) in &mut func.blocks[p.0 as usize].weights {
            if *to == header_name {
                to.clone_from(&pre_name);
            }
        }
    }
    Some((pre, true))
}

pub(super) fn retarget(term: &mut Term, from: BlockId, to: BlockId) {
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
        Term::IndirectBr { dests, .. } => {
            for dest in dests {
                if *dest == from {
                    *dest = to;
                }
            }
        }
        _ => {}
    }
}

pub(super) fn fresh_name(func: &Function, hint: &str) -> String {
    if func.blocks.iter().all(|b| b.name != hint) {
        return hint.to_string();
    }
    let mut i = 1u32;
    loop {
        let name = format!("{hint}.{i}");
        if func.blocks.iter().all(|b| b.name != name) {
            return name;
        }
        i += 1;
    }
}

/// Most symbol addresses [`hoist_symbols`] gives one loop.
pub const SYMBOLS_PER_LOOP: usize = 8;

/// M24: the address of a symbol that may be preempted (a global defined
/// without internal linkage, or one defined elsewhere) is loaded from the
/// GOT at every use (`movq sym@GOTPCREL(%rip), %reg`; the linker may
/// relax it to `movq $sym, %reg` or `leaq`, ELF x86-64 psABI, appendix B,
/// "GOTPCRELX"). Inside a loop that load repeats every iteration, though
/// the address cannot change while the program runs. For each natural
/// loop, outermost first (an inner loop is considered too, so an address
/// an outer loop's calls kept in place can still leave a call-free inner
/// loop), up to [`SYMBOLS_PER_LOOP`] such addresses used in it
/// (the most often run first, by static block frequency) are computed
/// once in the preheader and the uses inside the loop read that value
/// instead, which the register allocator can keep in a register. In a
/// loop that calls, only addresses used more often than the calls run
/// are moved (see the body). A symbol in the module that binds locally
/// (`local`) needs no GOT load (`sym(%rip)` folds into the instruction),
/// and a thread-local one is never moved (its address depends on the
/// thread and is computed per use). Inline `asm` keeps its operands.
/// Returns whether anything changed.
pub fn hoist_symbols(func: &mut Function, local: &HashSet<String>, tls: &HashSet<String>) -> bool {
    hoist_symbols_inner(func, local, tls, false, false, &HashSet::new())
}

/// `-O2` symbol hoisting (M50): in addition to GOT symbols, also hoists
/// local (non-TLS) symbols used as the `base` of `Op::PtrIndex` inside
/// loops, where x86-64 cannot fold `sym(%rip)` with a variable index.
pub fn hoist_symbols_o2(
    func: &mut Function,
    local: &HashSet<String>,
    tls: &HashSet<String>,
) -> bool {
    hoist_symbols_inner(func, local, tls, true, false, &HashSet::new())
}

/// `-O2` symbol hoisting with optional M53 `base_hoist_o2`: hoists local
/// `PtrIndex` table bases out of loops even when the loop contains calls
/// (relying on `regalloc_o2` rematerialisation if register pressure is too
/// high), and falls back to the entry block when an `IndirectBr` prevents
/// inserting a preheader.
pub fn hoist_symbols_with(
    func: &mut Function,
    local: &HashSet<String>,
    tls: &HashSet<String>,
    alias_o2: bool,
    base_hoist_o2: bool,
) -> bool {
    hoist_symbols_inner(
        func,
        local,
        tls,
        alias_o2 || base_hoist_o2,
        base_hoist_o2,
        &HashSet::new(),
    )
}

/// M59 (`rip_global_o2`): as [`hoist_symbols_with`], and also hoists the
/// address of a non-weak, non-TLS external data global that `rip_global_o2`
/// addresses directly (`rip_direct`) when that address is used inside a
/// loop. Outside loops such a global stays a direct `sym(%rip)` operand.
/// Inside a loop, a direct `sym(%rip)` memory operand repeats the address
/// computation and its longer encoding on every access, while the address
/// computed once in the preheader (`leaq sym(%rip), %r`) can stay in a
/// register and be read as `(%r)`, which is how these globals were reached
/// when their address came from the GOT and was hoisted.
pub fn hoist_symbols_with_rip(
    func: &mut Function,
    local: &HashSet<String>,
    tls: &HashSet<String>,
    alias_o2: bool,
    base_hoist_o2: bool,
    rip_direct: &HashSet<String>,
) -> bool {
    hoist_symbols_inner(
        func,
        local,
        tls,
        alias_o2 || base_hoist_o2,
        base_hoist_o2,
        rip_direct,
    )
}

fn hoist_symbols_inner(
    func: &mut Function,
    local: &HashSet<String>,
    tls: &HashSet<String>,
    hoist_local_ptrindex: bool,
    base_hoist_o2: bool,
    rip_direct: &HashSet<String>,
) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut loops = natural_loops(func, &preds, &idom);
    if loops.is_empty() {
        return false;
    }
    let freq = block_freqs(func, &loop_depths(func));
    // Outermost first; a loop inside one already done finds no symbol
    // operands left, and the call-free inner loops of a loop that calls
    // still get their own preheader copy.
    loops.sort_by_key(|l| std::cmp::Reverse(l.blocks.len()));
    let movable_sym =
        |name: &str| (!local.contains(name) || rip_direct.contains(name)) && !tls.contains(name);
    let mut changed = false;
    for i in 0..loops.len() {
        // Across a call the hoisted address needs a callee-saved
        // register or a stack slot, and its longer live range adds
        // pressure; a reload from the frame is no cheaper than the GOT
        // load it replaces. In a loop that calls, an address is hoisted
        // only if its uses are estimated to run more often than the calls
        // (static block frequencies, as for spill costs).
        let call_freq: u64 = loops[i]
            .blocks
            .iter()
            .map(|b| {
                let n = func.blocks[b.0 as usize]
                    .insts
                    .iter()
                    .filter(|inst| is_real_call(&inst.op))
                    .count() as u64;
                n.saturating_mul(freq.get(b.0 as usize).copied().unwrap_or(0))
            })
            .fold(0u64, u64::saturating_add);
        let mut counts: HashMap<(String, i64), u64> = HashMap::new();
        {
            let lp = &loops[i];
            for &b in &lp.blocks {
                let block = &func.blocks[b.0 as usize];
                let w = freq.get(b.0 as usize).copied().unwrap_or(0).max(1);
                for inst in &block.insts {
                    if is_asm(&inst.op) {
                        continue;
                    }
                    if hoist_local_ptrindex {
                        if let Op::PtrIndex {
                            base: Val::Sym(name, off),
                            ..
                        } = &inst.op
                        {
                            if local.contains(name) && !tls.contains(name) {
                                let c = counts.entry((name.clone(), *off)).or_default();
                                *c = c.saturating_add(w);
                            }
                        }
                    }
                    for_each_sym(&inst.op, &lp.blocks, &mut |name, off, from| {
                        if movable_sym(name) {
                            let at = from
                                .map_or(w, |p| freq.get(p.0 as usize).copied().unwrap_or(0).max(1));
                            let c = counts.entry((name.to_string(), off)).or_default();
                            *c = c.saturating_add(at);
                        }
                    });
                }
                if let Some(Val::Sym(name, off)) = term_sym(&block.term) {
                    if movable_sym(name) {
                        let c = counts.entry((name.clone(), *off)).or_default();
                        *c = c.saturating_add(w);
                    }
                }
            }
        }
        counts.retain(|(name, _), w| {
            *w > call_freq || (base_hoist_o2 && local.contains(name) && !tls.contains(name))
        });
        if counts.is_empty() {
            continue;
        }
        let mut chosen: Vec<((String, i64), u64)> = counts.into_iter().collect();
        chosen.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        chosen.truncate(SYMBOLS_PER_LOOP);
        let header = loops[i].header;
        let (pre, fresh) = match ensure_preheader(func, &loops[i]) {
            Some(pair) => pair,
            None if base_hoist_o2 => {
                // Only local PtrIndex bases fall back to the entry block when
                // an IndirectBr prevents inserting a loop preheader.
                chosen.retain(|((name, _), _)| local.contains(name) && !tls.contains(name));
                if chosen.is_empty() || func.blocks.is_empty() {
                    continue;
                }
                (BlockId(0), false)
            }
            None => continue,
        };
        if fresh {
            for loop_j in loops.iter_mut() {
                if loop_j.header != header && loop_j.blocks.contains(&header) {
                    loop_j.blocks.insert(pre);
                }
            }
        }
        let mut map: HashMap<(String, i64), VReg> = HashMap::new();
        let mut got_map: HashMap<(String, i64), VReg> = HashMap::new();
        for ((name, off), _) in &chosen {
            let r = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Ptr);
            func.blocks[pre.0 as usize].insts.push(Inst {
                def: Some(r),
                op: Op::PtrOff {
                    base: Val::Sym(name.clone(), *off),
                    offset: 0,
                },
            });
            map.insert((name.clone(), *off), r);
            if movable_sym(name) {
                got_map.insert((name.clone(), *off), r);
            }
        }
        let blocks: Vec<BlockId> = loops[i].blocks.iter().copied().collect();
        let inside = &loops[i].blocks;
        for b in blocks {
            let block = &mut func.blocks[b.0 as usize];
            for inst in &mut block.insts {
                if is_asm(&inst.op) {
                    continue;
                }
                if hoist_local_ptrindex {
                    if let Op::PtrIndex {
                        base: Val::Sym(name, off),
                        ..
                    } = &mut inst.op
                    {
                        if local.contains(name) {
                            if let Some(&r) = map.get(&(name.clone(), *off)) {
                                inst.op = match std::mem::replace(
                                    &mut inst.op,
                                    Op::PtrOff {
                                        base: Val::Null,
                                        offset: 0,
                                    },
                                ) {
                                    Op::PtrIndex {
                                        index_ty,
                                        index,
                                        scale,
                                        ..
                                    } => Op::PtrIndex {
                                        base: Val::Reg(r),
                                        index_ty,
                                        index,
                                        scale,
                                    },
                                    other => other,
                                };
                                continue;
                            }
                        }
                    }
                }
                replace_syms(&mut inst.op, inside, &got_map);
            }
            replace_term_sym(&mut block.term, &got_map);
        }
        changed = true;
    }
    changed
}

/// A call that stays a call: not inline `asm` and not an `llvm.*`
/// intrinsic, which is expanded in line.
fn is_real_call(op: &Op) -> bool {
    match op {
        Op::Call { callee, .. } => match callee {
            Callee::Direct(name) => !name.starts_with("llvm."),
            Callee::Indirect(_) => true,
            Callee::Asm { .. } => false,
        },
        _ => false,
    }
}

fn is_asm(op: &Op) -> bool {
    matches!(
        op,
        Op::Call {
            callee: Callee::Asm { .. },
            ..
        }
    )
}

fn term_sym(term: &Term) -> Option<&Val> {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => Some(v),
        Term::Switch { val, .. } => Some(val),
        Term::IndirectBr { addr, .. } => Some(addr),
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => None,
    }
    .filter(|v| matches!(v, Val::Sym(..)))
}

fn replace_term_sym(term: &mut Term, map: &HashMap<(String, i64), VReg>) {
    let v = match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => v,
        Term::Switch { val, .. } => val,
        Term::IndirectBr { addr, .. } => addr,
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => return,
    };
    swap_sym(v, map);
}

fn swap_sym(v: &mut Val, map: &HashMap<(String, i64), VReg>) {
    if let Val::Sym(name, off) = v {
        if let Some(&r) = map.get(&(name.clone(), *off)) {
            *v = Val::Reg(r);
        }
    }
}

/// The operands of `op` that may read a symbol, with phi entries only
/// from blocks in `inside`.
fn op_vals_mut<'a>(op: &'a mut Op, inside: &FastSet<BlockId>) -> Vec<&'a mut Val> {
    match op {
        Op::Bin { a, b, .. } | Op::ICmp { a, b, .. } | Op::FCmp { a, b, .. } => vec![a, b],
        Op::FNeg { a, .. } | Op::Cast { a, .. } => vec![a],
        Op::Load { ptr, .. } | Op::MemZero { ptr, .. } => vec![ptr],
        Op::Store { val, ptr, .. } => vec![val, ptr],
        Op::Alloca { count, .. } => count.iter_mut().map(|(_, v)| v).collect(),
        Op::PtrOff { base, .. } => vec![base],
        Op::PtrIndex { base, index, .. } => vec![base, index],
        Op::Phi { incoming, .. } => incoming
            .iter_mut()
            .filter(|(_, b)| inside.contains(b))
            .map(|(v, _)| v)
            .collect(),
        Op::Select { cond, a, b, .. } => vec![cond, a, b],
        Op::Call { callee, args, .. } => {
            let mut out: Vec<&mut Val> = args.iter_mut().map(|(_, _, v)| v).collect();
            if let Callee::Indirect(v) = callee {
                out.push(v);
            }
            out
        }
        Op::ExtractValue { agg, .. } => vec![agg],
        Op::InsertValue { agg, val, .. } => vec![agg, val],
        Op::AtomicRmw { ptr, val, .. } => vec![ptr, val],
        Op::CmpXchg {
            ptr, expected, new, ..
        } => vec![ptr, expected, new],
        Op::Fence { .. } => Vec::new(),
    }
}

/// Calls `f` for each symbol operand of `op` that [`op_vals_mut`] would
/// list, with the block a phi entry comes from (`None` for any other
/// operand): a phi entry runs when its incoming block does, not when the
/// phi's block does.
fn for_each_sym(
    op: &Op,
    inside: &FastSet<BlockId>,
    f: &mut impl FnMut(&str, i64, Option<BlockId>),
) {
    if let Op::Phi { incoming, .. } = op {
        for (v, b) in incoming {
            if let (Val::Sym(name, off), true) = (v, inside.contains(b)) {
                f(name, *off, Some(*b));
            }
        }
        return;
    }
    let mut copy = op.clone();
    for v in op_vals_mut(&mut copy, inside) {
        if let Val::Sym(name, off) = v {
            f(name, *off, None);
        }
    }
}

fn replace_syms(op: &mut Op, inside: &FastSet<BlockId>, map: &HashMap<(String, i64), VReg>) {
    for v in op_vals_mut(op, inside) {
        swap_sym(v, map);
    }
}

/// M46: hoist 64-bit integer constants that do not fit in a signed 32-bit
/// immediate (`movabsq`) out of call-free natural loops into the loop's
/// preheader, up to [`WIDE_CONSTS_PER_LOOP`] per loop.
pub fn hoist_wide_consts(func: &mut Function) -> bool {
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut loops = natural_loops(func, &preds, &idom);
    if loops.is_empty() {
        return false;
    }
    let freq = block_freqs(func, &loop_depths(func));
    // Outermost first so an outer loop hoists once for all nested loops.
    loops.sort_by_key(|l| std::cmp::Reverse(l.blocks.len()));
    let mut changed = false;
    for i in 0..loops.len() {
        let header = loops[i].header;
        if loops[i].blocks.len() == 1 && !has_self_loop(func, header) {
            continue;
        }
        // Only hoist in call-free loops so the constant stays in a register
        // without adding spills across calls.
        let has_call = loops[i].blocks.iter().any(|&b| {
            func.blocks[b.0 as usize]
                .insts
                .iter()
                .any(|inst| matches!(inst.op, Op::Call { .. }))
        });
        if has_call {
            continue;
        }
        let mut counts: HashMap<u128, u64> = HashMap::new();
        for &b in &loops[i].blocks {
            let w = freq.get(b.0 as usize).copied().unwrap_or(1);
            for inst in &func.blocks[b.0 as usize].insts {
                for_each_wide_const_i64(&inst.op, |c| {
                    *counts.entry(c).or_insert(0) += w;
                });
            }
        }
        if counts.is_empty() {
            continue;
        }
        let mut ranked: Vec<(u128, u64)> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked.truncate(WIDE_CONSTS_PER_LOOP);
        let Some((pre, fresh)) = ensure_preheader(func, &loops[i]) else {
            continue;
        };
        if fresh {
            for loop_j in loops.iter_mut().skip(i + 1) {
                if loop_j.blocks.contains(&header) {
                    loop_j.blocks.insert(pre);
                }
            }
        }
        let mut map: HashMap<u128, VReg> = HashMap::new();
        for (c, _) in ranked {
            let v = VReg(func.vreg_types.len() as u32);
            func.vreg_types.push(Ty::Int(64));
            func.blocks[pre.0 as usize].insts.push(Inst {
                def: Some(v),
                op: Op::Cast {
                    op: CastOp::Bitcast,
                    from: Ty::Int(64),
                    a: Val::Int(c),
                    to: Ty::Int(64),
                },
            });
            map.insert(c, v);
        }
        for &b in &loops[i].blocks {
            for inst in &mut func.blocks[b.0 as usize].insts {
                replace_wide_const_i64(&mut inst.op, &map);
            }
        }
        changed = true;
    }
    changed
}

fn is_wide_i64(bits: u128) -> bool {
    i32::try_from(bits as i64).is_err()
}

fn for_each_wide_const_i64(op: &Op, mut f: impl FnMut(u128)) {
    match op {
        Op::Bin {
            op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor,
            ty: Ty::Int(64),
            a,
            b,
        }
        | Op::ICmp {
            ty: Ty::Int(64),
            a,
            b,
            ..
        } => {
            if let Val::Int(c) = *a {
                if is_wide_i64(c) {
                    f(c);
                }
            }
            if let Val::Int(c) = *b {
                if is_wide_i64(c) {
                    f(c);
                }
            }
        }
        Op::Store {
            ty: Ty::Int(64),
            val: Val::Int(c),
            ..
        } if is_wide_i64(*c) => f(*c),
        _ => {}
    }
}

fn replace_wide_const_i64(op: &mut Op, map: &HashMap<u128, VReg>) {
    let swap = |v: &mut Val| {
        if let Val::Int(c) = *v {
            if let Some(&r) = map.get(&c) {
                *v = Val::Reg(r);
            }
        }
    };
    match op {
        Op::Bin {
            op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor,
            ty: Ty::Int(64),
            a,
            b,
        }
        | Op::ICmp {
            ty: Ty::Int(64),
            a,
            b,
            ..
        } => {
            swap(a);
            swap(b);
        }
        Op::Store {
            ty: Ty::Int(64),
            val,
            ..
        } => swap(val),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phi_symbol_is_reported_with_its_incoming_block() {
        let phi = Op::Phi {
            ty: Ty::Ptr,
            incoming: vec![
                (Val::Sym("ext".to_string(), 0), BlockId(1)),
                (Val::Sym("other".to_string(), 8), BlockId(2)),
                (Val::Sym("outside".to_string(), 0), BlockId(9)),
            ],
        };
        let inside: FastSet<BlockId> = [BlockId(1), BlockId(2)].into_iter().collect();
        let mut seen = Vec::new();
        for_each_sym(&phi, &inside, &mut |name, off, from| {
            seen.push((name.to_string(), off, from));
        });
        // Entries from outside the loop are skipped; the others carry
        // the block they come from.
        assert_eq!(
            seen,
            vec![
                ("ext".to_string(), 0, Some(BlockId(1))),
                ("other".to_string(), 8, Some(BlockId(2))),
            ]
        );
        // Any other operand carries no block.
        let load = Op::Load {
            ty: Ty::Int(32),
            ptr: Val::Sym("ext".to_string(), 0),
            align: 4,
            volatile: false,
            atomic: None,
        };
        let mut seen = Vec::new();
        for_each_sym(&load, &inside, &mut |name, _, from| {
            seen.push((name.to_string(), from));
        });
        assert_eq!(seen, vec![("ext".to_string(), None)]);
    }
}
