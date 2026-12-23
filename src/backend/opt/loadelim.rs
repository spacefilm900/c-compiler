//! Redundant load elimination (docs/BACKEND_DESIGN.md, section 11,
//! milestone M39).
//!
//! A load is replaced by a value already known to be in memory at its
//! address: the result of an earlier load of the same address and type,
//! or the value an earlier store wrote there, when nothing in between may
//! have written that memory. This is availability as Morel and Renvoise,
//! "Global Optimization by Suppression of Partial Redundancies" (CACM
//! 22(2), 1979), define it for expressions, with loads and stores as the
//! expressions and the writes that may alias them as the kills; Lo,
//! Chow, Kennedy, Liu and Tu, "Register Promotion by Sparse Partial
//! Redundancy Elimination of Loads and Stores" (PLDI 1998), treat loads
//! the same way. Only the fully redundant case is handled here: nothing
//! is inserted or moved.
//!
//! The alias analysis is deliberately simple. An address is split into a
//! base and a constant byte offset (through `PtrOff`, and `PtrIndex` with
//! a constant index); a variable index keeps the base and loses the
//! offset. Two addresses may refer to the same memory unless:
//!
//! - they have the same base and known offsets whose byte ranges do not
//!   overlap;
//! - one is a local (`alloca`) and the other a different local or a
//!   global, or any other pointer while the local's address never leaves
//!   loads, stores and address arithmetic (an object is only reached
//!   through pointers derived from it, C11 6.5.6p8);
//! - both are distinct globals (not aliases), or one is a global with
//!   internal linkage whose address is used only by loads and stores and
//!   the other is a pointer that is not derived from it.
//!
//! A call may write any memory except a local whose address it cannot
//! have; atomic operations and fences end every known value except those
//! of such locals; a `volatile` load is never replaced nor reused.
//! Values flow forward in reverse postorder; a block entered by a back
//! edge (or from a block not yet seen) starts with nothing known, so no
//! fixed-point iteration is needed and a reused value always dominates the
//! load it replaces. At most [`MAX_KNOWN`] values are tracked at a time.
//!
//! Two limits keep a reuse from costing more than the load it saves,
//! because a reused register stays live from where its value became
//! known, and the register allocator gives each value one interval over
//! the blocks in reverse postorder (Poletto and Sarkar, "Linear Scan
//! Register Allocation", TOPLAS 21(5), 1999): after a call only constants
//! stay known for a local the call cannot reach (a register would have to
//! be kept across the call, where the local's slot already holds the
//! value), and a value known from a store is reused only while no call
//! lies between the store and the load in that order.
//! `-O0` does not run the pass.

use super::super::fasthash::{FastMap, FastSet};

use super::super::bir::*;
use super::super::verify::{for_each_op_use, predecessors, reverse_postorder};
use super::constfold::{rewrite_op, rewrite_term};

/// The most values known at one point (the oldest is forgotten first).
pub const MAX_KNOWN: usize = 32;

/// Facts about the module's globals that every function shares.
#[derive(Default)]
pub struct Globals {
    /// Globals that are separate objects (not aliases or alias targets).
    distinct: FastSet<String>,
    /// Internal globals whose address is used only as the address of
    /// loads and stores, anywhere in the module.
    private: FastSet<String>,
    /// Guaranteed mapped byte size of non-weak, non-TLS globals (M46).
    sizes: FastMap<String, u64>,
    /// Non-TLS, non-extern-weak constant globals (M53).
    constant: FastSet<String>,
}

impl Globals {
    pub(super) fn is_distinct(&self, name: &str) -> bool {
        self.distinct.contains(name)
    }

    pub(super) fn is_private(&self, name: &str) -> bool {
        self.private.contains(name)
    }

    pub(super) fn safe_size(&self, name: &str) -> Option<u64> {
        self.sizes.get(name).copied()
    }

    pub(super) fn is_const(&self, name: &str) -> bool {
        self.constant.contains(name)
    }
}

/// Collect [`Globals`] for `module`.
pub fn globals(module: &Module) -> Globals {
    let mut aliased: FastSet<&str> = FastSet::default();
    for a in &module.aliases {
        aliased.insert(&a.name);
        aliased.insert(&a.target);
    }
    let mut distinct = FastSet::default();
    let mut private = FastSet::default();
    let mut sizes = FastMap::default();
    let mut constant = FastSet::default();
    for g in &module.globals {
        if !g.thread_local && !matches!(g.linkage, Linkage::ExternWeak) {
            if g.size > 0 {
                sizes.insert(g.name.clone(), g.size);
            }
            if g.constant {
                constant.insert(g.name.clone());
            }
        }
        if aliased.contains(g.name.as_str()) {
            continue;
        }
        distinct.insert(g.name.clone());
        if matches!(g.linkage, Linkage::Internal | Linkage::Private) && !g.thread_local {
            private.insert(g.name.clone());
        }
    }
    for name in &module.used {
        private.remove(name);
    }
    for g in &module.globals {
        for reloc in g.init.iter().flat_map(|d| &d.relocs) {
            if let RelocTarget::Sym(name) = &reloc.target {
                private.remove(name);
            }
        }
    }
    for f in &module.funcs {
        for b in &f.blocks {
            for inst in &b.insts {
                let mut escape = |v: &Val| {
                    if let Val::Sym(name, _) = v {
                        private.remove(name);
                    }
                };
                match &inst.op {
                    Op::Load { .. } => {}
                    Op::Store { val, .. } => escape(val),
                    op => for_each_op_use(op, &mut escape),
                }
            }
            super::super::verify::for_each_term_use(&b.term, &mut |v| {
                if let Val::Sym(name, _) = v {
                    private.remove(name);
                }
            });
        }
    }
    Globals {
        distinct,
        private,
        sizes,
        constant,
    }
}

/// Whether `name` is a non-capturing LLVM memory intrinsic
/// (`memset`, `memcpy`, `memmove`).
pub(super) fn is_mem_intrinsic(name: &str) -> bool {
    matches!(
        name,
        "llvm.memset.p0.i64"
            | "llvm.memset.p0.i32"
            | "llvm.memcpy.p0.p0.i64"
            | "llvm.memcpy.p0.p0.i32"
            | "llvm.memmove.p0.p0.i64"
            | "llvm.memmove.p0.p0.i32"
    )
}

/// Whether `name` is a non-capturing LLVM copy intrinsic (`memcpy` or
/// `memmove`), where both `args[0]` (dst) and `args[1]` (src) are
/// non-escaping pointer operands.
pub(super) fn is_mem_copy_intrinsic(name: &str) -> bool {
    matches!(
        name,
        "llvm.memcpy.p0.p0.i64"
            | "llvm.memcpy.p0.p0.i32"
            | "llvm.memmove.p0.p0.i64"
            | "llvm.memmove.p0.p0.i32"
    )
}

/// Collect [`Globals`] for `module` with `-O2` provenance tracking (M50):
/// traces `PtrOff` and `PtrIndex` derivations from internal globals and
/// treats `Op::MemZero` and `llvm.memset`/`memcpy`/`memmove` pointer
/// operands as non-escaping.
pub fn globals_o2(module: &Module) -> Globals {
    let mut aliased: FastSet<&str> = FastSet::default();
    for a in &module.aliases {
        aliased.insert(&a.name);
        aliased.insert(&a.target);
    }
    let mut distinct = FastSet::default();
    let mut private = FastSet::default();
    let mut sizes = FastMap::default();
    let mut constant = FastSet::default();
    for g in &module.globals {
        if !g.thread_local && !matches!(g.linkage, Linkage::ExternWeak) {
            if g.size > 0 {
                sizes.insert(g.name.clone(), g.size);
            }
            if g.constant {
                constant.insert(g.name.clone());
            }
        }
        if aliased.contains(g.name.as_str()) {
            continue;
        }
        distinct.insert(g.name.clone());
        if matches!(g.linkage, Linkage::Internal | Linkage::Private) && !g.thread_local {
            private.insert(g.name.clone());
        }
    }
    for name in &module.used {
        private.remove(name);
    }
    for g in &module.globals {
        for reloc in g.init.iter().flat_map(|d| &d.relocs) {
            if let RelocTarget::Sym(name) = &reloc.target {
                private.remove(name);
            }
        }
    }
    for f in &module.funcs {
        if f.blocks.is_empty() {
            continue;
        }
        let order = reverse_postorder(f);
        let mut sym_base: FastMap<VReg, String> = FastMap::default();
        for &b in &order {
            for inst in &f.blocks[b.0 as usize].insts {
                let Some(def) = inst.def else { continue };
                let base_val = match &inst.op {
                    Op::PtrOff { base, .. } | Op::PtrIndex { base, .. } => base,
                    _ => continue,
                };
                let found = match base_val {
                    Val::Sym(name, _) if private.contains(name) => Some(name.clone()),
                    Val::Reg(r) => sym_base.get(r).cloned(),
                    _ => None,
                };
                if let Some(name) = found {
                    sym_base.insert(def, name);
                }
            }
        }
        for b in &f.blocks {
            for inst in &b.insts {
                let mut escape = |v: &Val| match v {
                    Val::Sym(name, _) => {
                        private.remove(name);
                    }
                    Val::Reg(r) => {
                        if let Some(name) = sym_base.get(r) {
                            private.remove(name);
                        }
                    }
                    _ => {}
                };
                match &inst.op {
                    Op::Load { .. } | Op::PtrOff { .. } | Op::MemZero { .. } => {}
                    Op::Store { val, .. } => escape(val),
                    Op::PtrIndex { index, .. } => escape(index),
                    Op::Call {
                        callee: Callee::Direct(cname),
                        args,
                        ..
                    } if is_mem_intrinsic(cname) => {
                        let skip = if is_mem_copy_intrinsic(cname) { 2 } else { 1 };
                        for (_, _, a) in args.iter().skip(skip) {
                            escape(a);
                        }
                    }
                    op => for_each_op_use(op, &mut escape),
                }
            }
            super::super::verify::for_each_term_use(&b.term, &mut |v| match v {
                Val::Sym(name, _) => {
                    private.remove(name);
                }
                Val::Reg(r) => {
                    if let Some(name) = sym_base.get(r) {
                        private.remove(name);
                    }
                }
                _ => {}
            });
        }
    }
    Globals {
        distinct,
        private,
        sizes,
        constant,
    }
}

/// What an address is relative to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    /// A fixed-size `alloca`.
    Local(VReg),
    /// A distinct global (an index into the function's name table).
    Global(u32),
    /// Some other pointer value.
    Reg(VReg),
    /// Anything else (a constant address, a symbol that may be an alias).
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
struct Addr {
    base: Base,
    offset: Option<i64>,
}

/// A value known to be in memory.
#[derive(Clone, Debug, PartialEq)]
struct Known {
    /// The address register, when the address is one.
    ptr: Option<VReg>,
    addr: Addr,
    ty: Ty,
    bytes: u64,
    val: Val,
    /// Calls before this point in the linear order.
    calls: u32,
    /// Known from a store rather than a load.
    stored: bool,
}

fn tracked_bytes(ty: &Ty) -> Option<u64> {
    match ty {
        Ty::Int(bits) if matches!(bits, 8 | 16 | 32 | 64) => Some(u64::from(*bits / 8)),
        Ty::Ptr | Ty::F64 => Some(8),
        Ty::F32 => Some(4),
        _ => None,
    }
}

struct Ctx<'a> {
    globals: &'a Globals,
    names: FastMap<String, u32>,
    private_ids: FastSet<u32>,
    /// Address of each pointer value built by offsets.
    addr: FastMap<VReg, Addr>,
    /// Locals whose address goes somewhere other than loads and stores.
    escaped: FastSet<VReg>,
}

impl Ctx<'_> {
    fn addr_of(&mut self, v: &Val) -> Addr {
        match v {
            Val::Reg(r) => self.addr.get(r).cloned().unwrap_or(Addr {
                base: Base::Reg(*r),
                offset: Some(0),
            }),
            Val::Sym(name, k) if self.globals.distinct.contains(name) => {
                let next = self.names.len() as u32;
                let id = *self.names.entry(name.clone()).or_insert(next);
                if self.globals.private.contains(name) {
                    self.private_ids.insert(id);
                }
                Addr {
                    base: Base::Global(id),
                    offset: Some(*k),
                }
            }
            _ => Addr {
                base: Base::Unknown,
                offset: None,
            },
        }
    }

    /// Whether a value at `a` (`an` bytes) may share memory with one at
    /// `b` (`bn` bytes).
    fn may_alias(&self, a: &Addr, an: u64, b: &Addr, bn: u64) -> bool {
        let overlap = || match (a.offset, b.offset) {
            (Some(x), Some(y)) => x < y + bn as i64 && y < x + an as i64,
            _ => true,
        };
        let open = |l: &VReg| self.escaped.contains(l);
        match (a.base, b.base) {
            (Base::Local(x), Base::Local(y)) => x == y && overlap(),
            (Base::Local(_), Base::Global(_)) | (Base::Global(_), Base::Local(_)) => false,
            (Base::Local(x), _) | (_, Base::Local(x)) => open(&x),
            (Base::Global(x), Base::Global(y)) => x == y && overlap(),
            (Base::Global(g), _) | (_, Base::Global(g)) => !self.private_ids.contains(&g),
            (Base::Reg(x), Base::Reg(y)) => x != y || overlap(),
            _ => true,
        }
    }

    /// Whether a call (or an atomic operation) leaves this value alone.
    fn survives_call(&self, k: &Known) -> bool {
        matches!(k.addr.base, Base::Local(l) if !self.escaped.contains(&l))
    }

    /// Whether this value is still worth reusing after a call: the call
    /// leaves the memory alone, and reusing a register would keep it
    /// live across the call (in a callee-saved register or a spill slot,
    /// when the local's own slot already holds it), so only a constant is
    /// kept.
    fn kept_after_call(&self, k: &Known) -> bool {
        self.survives_call(k) && !matches!(k.val, Val::Reg(_))
    }
}

/// Replace redundant loads in `func`. Returns whether anything changed.
pub fn run(func: &mut Function, globals: &Globals) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    // Nothing to reuse without at least two loads, or a store and a load.
    let (mut loads, mut stores) = (0usize, 0usize);
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        match inst.op {
            Op::Load { .. } => loads += 1,
            Op::Store { .. } => stores += 1,
            _ => {}
        }
    }
    if loads == 0 || loads + stores < 2 {
        return false;
    }
    let order = reverse_postorder(func);
    let mut ctx = Ctx {
        globals,
        names: FastMap::default(),
        private_ids: FastSet::default(),
        addr: FastMap::default(),
        escaped: FastSet::default(),
    };
    // Addresses, in an order where a base comes before its offsets.
    for &b in &order {
        for inst in &func.blocks[b.0 as usize].insts {
            let Some(def) = inst.def else { continue };
            let a = match &inst.op {
                Op::Alloca { count: None, .. } => Addr {
                    base: Base::Local(def),
                    offset: Some(0),
                },
                Op::PtrOff { base, offset } => {
                    let mut a = ctx.addr_of(base);
                    a.offset = a.offset.and_then(|o| o.checked_add(*offset));
                    a
                }
                Op::PtrIndex {
                    base,
                    index,
                    scale,
                    index_ty,
                } => {
                    let mut a = ctx.addr_of(base);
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
                    a
                }
                _ => continue,
            };
            ctx.addr.insert(def, a);
        }
    }
    // Locals whose address escapes.
    {
        let local_of = |ctx: &Ctx, v: &Val| match v {
            Val::Reg(r) => match ctx.addr.get(r) {
                Some(Addr {
                    base: Base::Local(l),
                    ..
                }) => Some(*l),
                _ => None,
            },
            _ => None,
        };
        let mut escaped = FastSet::default();
        for block in &func.blocks {
            for inst in &block.insts {
                match &inst.op {
                    Op::Load { .. } | Op::PtrOff { .. } => {}
                    Op::Store { val, .. } => {
                        if let Some(l) = local_of(&ctx, val) {
                            escaped.insert(l);
                        }
                    }
                    Op::PtrIndex { index, .. } => {
                        if let Some(l) = local_of(&ctx, index) {
                            escaped.insert(l);
                        }
                    }
                    op => for_each_op_use(op, &mut |v| {
                        if let Some(l) = local_of(&ctx, v) {
                            escaped.insert(l);
                        }
                    }),
                }
            }
            super::super::verify::for_each_term_use(&block.term, &mut |v| {
                if let Some(l) = local_of(&ctx, v) {
                    escaped.insert(l);
                }
            });
        }
        // A pointer into a local reached through a block not in the
        // reverse postorder has no recorded address; such code never
        // runs, so it cannot write the local.
        ctx.escaped = escaped;
    }
    let preds = predecessors(func);
    let mut succs = vec![0u32; func.blocks.len()];
    for ps in &preds {
        for p in ps {
            succs[p.0 as usize] += 1;
        }
    }
    let mut seen = vec![false; func.blocks.len()];
    let mut exit: Vec<Vec<Known>> = vec![Vec::new(); func.blocks.len()];
    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut dead: FastSet<VReg> = FastSet::default();
    let mut calls = 0u32;
    let resolve = |v: &Val, subst: &FastMap<VReg, Val>| match v {
        Val::Reg(r) => subst.get(r).cloned().unwrap_or_else(|| v.clone()),
        _ => v.clone(),
    };
    for &b in &order {
        let bi = b.0 as usize;
        let ps = &preds[bi];
        let mut known: Vec<Known> = if ps.is_empty() || ps.iter().any(|p| !seen[p.0 as usize]) {
            Vec::new()
        } else if ps.len() == 1 && succs[ps[0].0 as usize] == 1 {
            // This block is the only one that reads its predecessor's
            // state.
            std::mem::take(&mut exit[ps[0].0 as usize])
        } else {
            let first = &exit[ps[0].0 as usize];
            first
                .iter()
                .filter(|k| ps[1..].iter().all(|p| exit[p.0 as usize].contains(k)))
                .cloned()
                .collect()
        };
        for inst in &func.blocks[bi].insts {
            match &inst.op {
                Op::Load {
                    ty,
                    ptr,
                    volatile: false,
                    atomic: None,
                    ..
                } => {
                    let (Some(def), Some(bytes)) = (inst.def, tracked_bytes(ty)) else {
                        continue;
                    };
                    let ptr = resolve(ptr, &subst);
                    let addr = ctx.addr_of(&ptr);
                    let hit = known.iter().find(|k| {
                        // A stored register reused here would stay live from
                        // the store, and the allocator's single interval
                        // (Poletto and Sarkar) would then span every call
                        // in between in the linear order, often a cold call
                        // on another path; the store already put the value
                        // in memory, so it is loaded again instead.
                        let near = !k.stored || k.calls == calls || !matches!(k.val, Val::Reg(_));
                        near && k.ty == *ty
                            && ((k.ptr.is_some() && k.ptr == reg_of(&ptr))
                                || (k.addr.base == addr.base
                                    && k.addr.offset.is_some()
                                    && k.addr.offset == addr.offset))
                    });
                    if let Some(k) = hit {
                        subst.insert(def, k.val.clone());
                        dead.insert(def);
                    } else {
                        remember(
                            &mut known,
                            Known {
                                ptr: reg_of(&ptr),
                                addr,
                                ty: ty.clone(),
                                bytes,
                                val: Val::Reg(def),
                                calls,
                                stored: false,
                            },
                        );
                    }
                }
                Op::Load { atomic: None, .. } => {}
                Op::Store {
                    ty,
                    val,
                    ptr,
                    volatile,
                    atomic,
                    ..
                } => {
                    let ptr = resolve(ptr, &subst);
                    let addr = ctx.addr_of(&ptr);
                    let bytes = tracked_bytes(ty).unwrap_or(u64::MAX / 4);
                    known.retain(|k| !ctx.may_alias(&k.addr, k.bytes, &addr, bytes));
                    if atomic.is_some() {
                        known.retain(|k| ctx.survives_call(k));
                    } else if !*volatile && tracked_bytes(ty).is_some() {
                        remember(
                            &mut known,
                            Known {
                                ptr: reg_of(&ptr),
                                addr,
                                ty: ty.clone(),
                                bytes,
                                val: resolve(val, &subst),
                                calls,
                                stored: true,
                            },
                        );
                    }
                }
                Op::MemZero { ptr, size, .. } => {
                    let addr = ctx.addr_of(&resolve(ptr, &subst));
                    known.retain(|k| !ctx.may_alias(&k.addr, k.bytes, &addr, *size));
                }
                Op::Load { .. }
                | Op::Call { .. }
                | Op::AtomicRmw { .. }
                | Op::CmpXchg { .. }
                | Op::Fence { .. } => {
                    if matches!(inst.op, Op::Call { .. }) {
                        calls += 1;
                    }
                    known.retain(|k| ctx.kept_after_call(k));
                }
                _ => {}
            }
        }
        seen[bi] = true;
        exit[bi] = known;
    }
    if subst.is_empty() {
        return false;
    }
    // Resolve chains (a load replaced by a value that was replaced).
    let keys: Vec<VReg> = subst.keys().copied().collect();
    for k in keys {
        let mut v = subst[&k].clone();
        while let Val::Reg(r) = v {
            match subst.get(&r) {
                Some(next) if *next != Val::Reg(r) => v = next.clone(),
                _ => break,
            }
        }
        subst.insert(k, v);
    }
    for block in &mut func.blocks {
        block
            .insts
            .retain(|inst| !inst.def.is_some_and(|d| dead.contains(&d)));
        for inst in &mut block.insts {
            rewrite_op(&mut inst.op, &subst);
        }
        rewrite_term(&mut block.term, &subst);
    }
    true
}

fn reg_of(v: &Val) -> Option<VReg> {
    match v {
        Val::Reg(r) => Some(*r),
        _ => None,
    }
}

fn remember(known: &mut Vec<Known>, k: Known) {
    if known.len() >= MAX_KNOWN {
        known.remove(0);
    }
    known.push(k);
}
