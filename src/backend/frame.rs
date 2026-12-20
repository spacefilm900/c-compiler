//! Stack frame layout for the spill-everything baseline
//! (docs/BACKEND_DESIGN.md, sections 6 and 7).
//!
//! Every virtual register gets an 8-byte slot below `%rbp` (16 or 32
//! bytes for the wide types, its own size for an aggregate). A value read
//! only in the block that defines it (most of the temporaries of `-O0`
//! IR; a `phi` operand counts as read at the end of its incoming block,
//! where the edge copy runs) has its slot in a region shared by all
//! blocks, whose offsets start again in each block, so the frame holds
//! the largest block's temporaries rather than the whole function's.
//! Every other value has a slot of its own. Every
//! `phi` a second "incoming" slot that its predecessors write (so that the
//! copies on an edge never read a value another copy on the same edge has
//! already overwritten), and every fixed-size `alloca` its own area with
//! the alignment the IR asks for. The frame size is a multiple of 16, so
//! `%rsp` is 16-byte aligned at every call (psABI 3.2.2).
//!
//! An `alloca` aligned to more than 16 bytes gets `align - 16` spare bytes
//! and its address is rounded up when the function runs. A dynamic
//! `alloca` (a variable-length array), and any `alloca` outside the entry
//! block, has no area here: it is carved from the stack below `%rsp` each
//! time it runs, so a loop gets fresh memory every iteration (LLVM
//! Language Reference, `alloca`), and `leave` gives it all back.
//!
//! A fixed `alloca` aligned to at most 16 bytes has no slot for its address:
//! the address is `leaq N(%rbp)` wherever it is used, and a load or store
//! through it uses `N(%rbp)` directly (at `-O1` since M12 and M18, at `-O0`
//! since M43).
//!
//! With register allocation (`-O1`, [`super::regalloc`]), a value with a
//! home register has no slot, each callee-saved register in use gets a
//! slot the prologue saves it to, and each caller-saved home live across
//! a call gets a slot used around those calls.
//!
//! M26 (`-O1` only): spilled values whose live intervals are disjoint
//! share a slot, and the areas are then laid out again by estimated
//! access weight, the most used nearest the register that addresses the
//! frame ([`super::slot_order`]).

use std::collections::{HashMap, HashSet};

use super::bir::*;
use super::isel::{Reg, Xmm};
use super::layout::{align_up, Layout};
use super::regalloc::{is_fixed_alloca, Alloc};
use super::slot_order::{place, Obj, Remap, Weights};
use super::verify::{op_uses, term_uses};

/// Where each value of one function lives, as offsets from `%rbp`.
pub struct Frame {
    /// The slot of each virtual register (`None` for one never defined).
    pub slot: Vec<Option<i64>>,
    /// The incoming slot of each `phi`.
    pub phi_in: HashMap<VReg, i64>,
    /// The memory of each fixed-size `alloca` in the entry block (with
    /// spare bytes below an over-aligned one).
    pub alloca: HashMap<VReg, i64>,
    /// With register allocation: the `alloca`s whose address is computed
    /// where it is used, with their offsets.
    pub fixed: HashMap<VReg, i64>,
    /// The callee-saved registers the prologue saves, and where.
    pub saved: Vec<(Reg, i64)>,
    /// Caller-saved homes live across a call, and the slot used to save
    /// them around that call.
    pub leaf_saved: Vec<(Reg, i64)>,
    /// SSE homes saved around ABI calls, and the slot used to save them.
    pub xmm_saved: Vec<(Xmm, i64)>,
    /// One slot per thread-local symbol the function uses, holding its
    /// address for the current thread, computed at the start of each
    /// instruction that needs it.
    pub tls: HashMap<String, i64>,
    /// The register save area of a variadic function (psABI 3.5.7): the
    /// six integer argument registers, then `%xmm0` to `%xmm7`, 176
    /// bytes, 16-byte aligned.
    pub reg_save: Option<i64>,
    /// 32 bytes, 16-byte aligned, for the floating-point patterns: x87
    /// operands that are constants, the x87 control word, and integers
    /// passed through memory to `fild`/`fistp`. Present when the function
    /// uses a floating-point type anywhere.
    pub scratch: Option<i64>,
    /// Where a call with an over-aligned `byval` argument saves `%rsp`
    /// before aligning its argument area.
    pub sp_save: Option<i64>,
    /// Bytes reserved below `%rbp` (a multiple of 16).
    pub size: u64,
}

/// Whether a value of this type is an aggregate (kept in memory in a
/// frame area of its own size, not in an 8-byte slot).
pub fn is_aggregate(ty: &Ty) -> bool {
    matches!(ty, Ty::Struct(..) | Ty::Named(_) | Ty::Array(..))
}

/// The size of the register save area of a variadic function.
pub const REG_SAVE_SIZE: u64 = 176;

/// The largest alignment the frame can provide: `%rbp` is 16-byte aligned.
pub const MAX_ALIGN: u64 = 16;

/// The largest aggregate SSA value (`insertvalue` result, aggregate call
/// result) a frame holds.
pub const MAX_AGGREGATE: u64 = 64;

/// The largest frame: its size and offsets must fit a signed 32-bit
/// immediate, rounded down to a multiple of 16.
const MAX_FRAME: u64 = (i32::MAX as u64) & !15;

fn too_big() -> String {
    "a stack frame of 2 GiB or more is not supported".into()
}

/// Plan the frame of `func`. With register allocation (`alloc`), the
/// areas are then laid out again by access weight ([`slot_order`]),
/// upwards from `%rsp` when `from_sp` (the function has no frame
/// pointer), downwards from `%rbp` otherwise.
pub fn plan(
    func: &Function,
    layout: &Layout,
    thread_locals: &HashSet<String>,
    alloc: Option<&Alloc>,
    from_sp: bool,
) -> Result<Frame, String> {
    let weights = alloc.map(|a| Weights::new(func, a));
    let wv = |reg: VReg| weights.as_ref().map_or(0, |w| w.of(reg));
    let once = weights.as_ref().map_or(0, |w| w.once);
    let homed = |reg: VReg| {
        alloc.is_some_and(|a| {
            if a.o2_remat(reg).is_some() {
                return true;
            }
            if a.o2_needs_slot(reg) {
                return false;
            }
            (a.home(reg).is_some() || a.xmm_home(reg).is_some() || a.o2_has_segments(reg))
                && !a.holes.iter().any(|h| h.reg == reg)
        })
    };
    // `subq $N, %rsp` and every `N(%rbp)` take a signed 32-bit
    // displacement, so the frame must stay below 2 GiB.
    let mut objs: Vec<Obj> = Vec::new();
    let mut take = |size: u64, align: u64, weight: u64| -> Result<i64, String> {
        let used = objs.last().map_or(0, |o| o.end);
        let end = used
            .checked_add(size)
            .map(|end| end.div_ceil(align) * align)
            .filter(|&end| end <= MAX_FRAME)
            .ok_or_else(too_big)?;
        objs.push(Obj {
            end,
            size,
            align,
            weight,
        });
        Ok(-(end as i64))
    };
    let mut slot = vec![None; func.vreg_types.len()];
    // A function that calls `setjmp` (or a function like it) shares no
    // slots between blocks, at any optimisation level (M43 at `-O0`): the
    // code after the call runs again after a `longjmp`, when another block
    // may have reused the shared region for its own values. `-O1` (and
    // higher) also leaves register allocation out in such functions, so
    // they keep block-local temporaries in frame slots as `-O0` does, and
    // the shared region is just as unsafe there. (Before M43 the addresses
    // of locals kept in that region could be read clobbered; fixed
    // `alloca`s no longer have such slots, and this keeps any other value
    // safe.)
    let local = if super::opt::mem2reg::calls_setjmp(func) {
        vec![false; func.vreg_types.len()]
    } else {
        block_local(func)
    };
    // Block-local values: (block, value, size, alignment), placed last.
    let mut shared: Vec<(usize, VReg, u64, u64)> = Vec::new();
    // A 16-byte value (`i128`, `x86_fp80`) has a 16-byte slot, an `i256`
    // (overflow checks on 128-bit operands) a 32-byte one.
    let value_size = |ty: &Ty| match ty {
        Ty::F80 | Ty::Int(128) => 16,
        Ty::Int(256) => 32,
        _ => 8,
    };
    // M26: spilled values with disjoint live intervals share a slot.
    let colours = match alloc {
        Some(a) => super::slot_order::colour(func, a, |r| {
            !local[r.0 as usize]
                && value_size(&func.vreg_types[r.0 as usize]) == 8
                && !is_aggregate(&func.vreg_types[r.0 as usize])
        }),
        _ => Vec::new(),
    };
    let colour_of = |reg: VReg| colours.get(reg.0 as usize).copied().flatten();
    let mut colour_slot: HashMap<u32, i64> = HashMap::new();
    let mut colour_weight: HashMap<u32, u64> = HashMap::new();
    // M16: one slot per slot-sharing class, taken when its first member
    // is placed; a direct phi has no incoming slot.
    let class_of = |reg: VReg| alloc.and_then(|a| a.slot_class(reg));
    let direct = |reg: VReg| alloc.is_some_and(|a| a.is_direct_phi(reg));
    let mut class_slot: HashMap<u32, i64> = HashMap::new();
    // The weight of each slot-sharing class, added to its object below.
    let mut class_weight: HashMap<u32, u64> = HashMap::new();
    let mut saved = Vec::new();
    for reg in alloc.map(|a| a.used.as_slice()).unwrap_or_default() {
        let w = weights.as_ref().map_or(0, |w| w.saved_of(*reg));
        saved.push((*reg, take(8, 8, w)?));
    }
    let mut leaf_saved = Vec::new();
    for reg in alloc.map(|a| a.leaf_saved.as_slice()).unwrap_or_default() {
        // A caller-saved home's slot is also where it is evicted around
        // an instruction, which the weight does not see.
        let w = weights.as_ref().map_or(0, |w| w.leaf_of(*reg)) + once;
        leaf_saved.push((*reg, take(8, 8, w)?));
    }
    let mut xmm_saved = Vec::new();
    for reg in alloc.map(|a| a.xmm_saved.as_slice()).unwrap_or_default() {
        // 16-byte slots, 16-byte aligned, so `movaps` is legal.
        let w = weights.as_ref().map_or(0, |w| w.xmm_of(*reg));
        xmm_saved.push((*reg, take(16, 16, w)?));
    }
    for param in &func.params {
        if homed(param.reg) {
            continue;
        }
        let size = value_size(&param.ty);
        let at = match class_of(param.reg) {
            Some(c) => {
                *class_weight.entry(c).or_default() += wv(param.reg);
                match class_slot.get(&c) {
                    Some(&at) => at,
                    None => {
                        let at = take(8, 8, 0)?;
                        class_slot.insert(c, at);
                        at
                    }
                }
            }
            None => match colour_of(param.reg) {
                Some(c) => {
                    *colour_weight.entry(c).or_default() += wv(param.reg);
                    match colour_slot.get(&c) {
                        Some(&at) => at,
                        None => {
                            let at = take(8, 8, 0)?;
                            colour_slot.insert(c, at);
                            at
                        }
                    }
                }
                None => take(size, size.min(16), wv(param.reg))?,
            },
        };
        slot[param.reg.0 as usize] = Some(at);
    }
    // The weight of the addresses computed from each fixed `alloca`.
    let mut derived: HashMap<VReg, u64> = HashMap::new();
    if weights.is_some() {
        for block in &func.blocks {
            for inst in &block.insts {
                if let (
                    Op::PtrOff {
                        base: Val::Reg(r), ..
                    }
                    | Op::PtrIndex {
                        base: Val::Reg(r), ..
                    },
                    Some(d),
                ) = (&inst.op, inst.def)
                {
                    *derived.entry(*r).or_default() += wv(d);
                }
            }
        }
    }
    let mut phi_in = HashMap::new();
    let mut alloca = HashMap::new();
    let mut fixed = HashMap::new();
    for (index, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            let ty = &func.vreg_types[def.0 as usize];
            let size = if is_aggregate(ty) {
                // Aggregate values are what hcc returns in registers or
                // builds for a return: at most two eight-byte pieces. A
                // small cap keeps the word-by-word copies in isel short.
                let size = layout.alloc_size(ty)?;
                if size > MAX_AGGREGATE {
                    return Err(format!(
                        "an aggregate value of {size} bytes is not supported (at most {MAX_AGGREGATE})"
                    ));
                }
                align_up(size.max(1), 8)
            } else {
                value_size(ty)
            };
            let align = if is_aggregate(ty) { 8 } else { size.min(16) };
            let no_slot = homed(def) || is_fixed_alloca(&inst.op, index);
            if no_slot {
                // In a register, or addressed directly.
            } else if let Some(c) = class_of(def) {
                *class_weight.entry(c).or_default() += wv(def);
                let at = match class_slot.get(&c) {
                    Some(&at) => at,
                    None => {
                        let at = take(8, 8, 0)?;
                        class_slot.insert(c, at);
                        at
                    }
                };
                slot[def.0 as usize] = Some(at);
            } else if let Some(c) = colour_of(def) {
                *colour_weight.entry(c).or_default() += wv(def);
                let at = match colour_slot.get(&c) {
                    Some(&at) => at,
                    None => {
                        let at = take(8, 8, 0)?;
                        colour_slot.insert(c, at);
                        at
                    }
                };
                slot[def.0 as usize] = Some(at);
            } else if local[def.0 as usize] {
                shared.push((index, def, size, align));
            } else {
                slot[def.0 as usize] = Some(take(size, align, wv(def))?);
            }
            match &inst.op {
                Op::Phi { ty, .. } if !homed(def) && !direct(def) => {
                    let size = value_size(ty);
                    phi_in.insert(def, take(size, size.min(16), wv(def))?);
                }
                // Outside the entry block a fixed area would be shared by
                // every execution (a loop), while each must get fresh
                // memory: such an alloca is dynamic.
                Op::Alloca {
                    size,
                    count: None,
                    align,
                } if index == 0 => {
                    if !align.is_power_of_two() {
                        return Err(format!("an alloca aligned to {align} bytes"));
                    }
                    // A fixed area is addressed wherever its address is
                    // used, mostly folded into the loads and stores of
                    // its address and of addresses computed from it.
                    let w = derived.get(&def).copied().unwrap_or(0) + wv(def);
                    let at = if *align > MAX_ALIGN {
                        take((*size).max(1) + (align - MAX_ALIGN), MAX_ALIGN, w)?
                    } else {
                        take((*size).max(1), (*align).max(1), w)?
                    };
                    alloca.insert(def, at);
                    if is_fixed_alloca(&inst.op, index) {
                        fixed.insert(def, at);
                    }
                }
                _ => {}
            }
        }
    }
    let reg_save = if func.variadic {
        Some(take(REG_SAVE_SIZE, 16, once)?)
    } else {
        None
    };
    let mut tls = HashMap::new();
    for block in &func.blocks {
        let uses = block
            .insts
            .iter()
            .flat_map(|inst| op_uses(&inst.op))
            .chain(term_uses(&block.term));
        for val in uses {
            if let Val::Sym(name, _) = val {
                if thread_locals.contains(name) && !tls.contains_key(name) {
                    let w = weights
                        .as_ref()
                        .and_then(|w| w.tls.get(name).copied())
                        .unwrap_or(0);
                    tls.insert(name.clone(), take(8, 8, w)?);
                }
            }
        }
    }
    let realigns = func.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
        matches!(&inst.op, Op::Call { args, .. }
            if args.iter().any(|(_, a, _)| a.byval.is_some() && a.align.unwrap_or(0) > MAX_ALIGN))
    });
    let sp_save = if realigns {
        Some(take(8, 8, 2 * once)?)
    } else {
        None
    };
    let scratch = if uses_float(func) {
        let w = weights.as_ref().map_or(0, |w| w.float) + once;
        Some(take(32, 16, w)?)
    } else {
        None
    };
    let shared_weights = class_weight
        .into_iter()
        .filter_map(|(c, w)| class_slot.get(&c).map(|&at| (at, w)))
        .chain(
            colour_weight
                .into_iter()
                .filter_map(|(c, w)| colour_slot.get(&c).map(|&at| (at, w))),
        )
        .collect::<Vec<_>>();
    // By offset, so each update finds its object directly.
    let index: HashMap<i64, usize> = objs
        .iter()
        .enumerate()
        .map(|(i, o)| (-(o.end as i64), i))
        .collect();
    for (at, w) in shared_weights {
        if let Some(&i) = index.get(&at) {
            objs[i].weight = objs[i].weight.saturating_add(w);
        }
    }
    let used = objs.last().map_or(0, |o| o.end);
    // The shared region, 16-byte aligned so every slot in it keeps its
    // alignment; each block's values are placed from its top again.
    let base = used.div_ceil(16) * 16;
    let mut region = 0u64;
    let mut block = usize::MAX;
    let mut at = 0u64;
    let mut region_weight = 0u64;
    for (index, def, size, align) in shared {
        if index != block {
            (block, at) = (index, 0);
        }
        at = (at + size).div_ceil(align) * align;
        region = region.max(at);
        region_weight = region_weight.saturating_add(wv(def));
        let end = base
            .checked_add(at)
            .filter(|&end| end <= MAX_FRAME)
            .ok_or_else(too_big)?;
        slot[def.0 as usize] = Some(-(end as i64));
    }
    let used = base + region;
    let mut size = used.div_ceil(16) * 16;
    if size > MAX_FRAME {
        return Err(too_big());
    }
    if region > 0 {
        // The object is the region and the frame's padding below it, so
        // that it is a multiple of 16 bytes from either end: its top
        // keeps the region's 16-byte alignment whether the object is
        // placed from `%rbp` or from `%rsp`.
        objs.push(Obj {
            end: size,
            size: size - base,
            align: 16,
            weight: region_weight,
        });
    }
    let mut frame = Frame {
        slot,
        phi_in,
        alloca,
        fixed,
        saved,
        leaf_saved,
        xmm_saved,
        tls,
        reg_save,
        scratch,
        sp_save,
        size,
    };
    if alloc.is_some() && !objs.is_empty() {
        // M26: lay the objects out again by access weight.
        let (end, new_size) = place(&objs, from_sp);
        if new_size > MAX_FRAME {
            // Alignment gaps can make the weighted layout larger than
            // the fixed one, which fits: keep the fixed layout.
            return Ok(frame);
        }
        let m = Remap::new(&objs, &end);
        frame.remap(&m)?;
        size = new_size;
        frame.size = size;
    }
    Ok(frame)
}

impl Frame {
    /// Move every offset of the frame to the layout of `m`.
    fn remap(&mut self, m: &Remap) -> Result<(), String> {
        for at in self.slot.iter_mut().flatten() {
            *at = m.at(*at)?;
        }
        for map in [&mut self.phi_in, &mut self.alloca, &mut self.fixed] {
            for at in map.values_mut() {
                *at = m.at(*at)?;
            }
        }
        for (_, at) in self.saved.iter_mut().chain(self.leaf_saved.iter_mut()) {
            *at = m.at(*at)?;
        }
        for (_, at) in self.xmm_saved.iter_mut() {
            *at = m.at(*at)?;
        }
        for at in self.tls.values_mut() {
            *at = m.at(*at)?;
        }
        for at in [&mut self.reg_save, &mut self.scratch, &mut self.sp_save]
            .into_iter()
            .flatten()
        {
            *at = m.at(*at)?;
        }
        Ok(())
    }
}

/// For each virtual register, whether every read of it is in the block
/// that defines it (a `phi` operand is read in its incoming block).
/// Parameters and values never defined are not block-local.
fn block_local(func: &Function) -> Vec<bool> {
    let n = func.vreg_types.len();
    let mut home = vec![usize::MAX; n];
    for (index, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(def) = inst.def {
                home[def.0 as usize] = index;
            }
        }
    }
    let mut local: Vec<bool> = home.iter().map(|&h| h != usize::MAX).collect();
    let mut read = |val: &Val, index: usize| {
        if let Val::Reg(r) = val {
            if let Some(h) = home.get(r.0 as usize) {
                if *h != index {
                    local[r.0 as usize] = false;
                }
            }
        }
    };
    for (index, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (val, from) in incoming {
                        read(val, from.0 as usize);
                    }
                }
                op => {
                    for val in op_uses(op) {
                        read(val, index);
                    }
                }
            }
        }
        for val in term_uses(&block.term) {
            read(val, index);
        }
    }
    local
}

/// Whether any value, operand or result of `func` is floating point.
fn uses_float(func: &Function) -> bool {
    let float = |ty: &Ty| ty.is_float() || matches!(ty, Ty::Vector(..));
    if float(&func.ret) || func.vreg_types.iter().any(float) {
        return true;
    }
    func.blocks.iter().any(|block| {
        let term = matches!(&block.term, Term::Ret(Some((ty, _))) if float(ty));
        term || block.insts.iter().any(|inst| match &inst.op {
            Op::Bin { ty, .. }
            | Op::FNeg { ty, .. }
            | Op::FCmp { ty, .. }
            | Op::Store { ty, .. }
            | Op::Select { ty, .. } => float(ty),
            Op::Cast { from, to, .. } => float(from) || float(to),
            Op::Call { args, .. } => args.iter().any(|(ty, _, _)| float(ty)),
            Op::InsertValue { val_ty, .. } => float(val_ty),
            _ => false,
        })
    })
}
