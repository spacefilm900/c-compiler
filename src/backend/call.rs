//! The System V x86-64 calling convention (docs/BACKEND_DESIGN.md,
//! section 7; psABI 3.2.3 and 3.5.7), milestones M3 and M4.
//!
//! hcc has already classified every C argument (`src/abi.rs`), so in the
//! IR each one is an integer, pointer or floating piece, a `byval`
//! pointer to an object passed in memory, or an `sret` pointer to the
//! result buffer. Here integer and pointer pieces take `%rdi`, `%rsi`,
//! `%rdx`, `%rcx`, `%r8` and `%r9` in order, `float`, `double` and
//! `<2 x float>` pieces take `%xmm0` to `%xmm7`, and the rest go in
//! 8-byte stack slots. An `i128` takes two integer registers, or 16
//! bytes of stack at 16-byte alignment when fewer than two are left; an
//! `x86_fp80` always goes on the stack the same way. A `byval` object is
//! copied to the stack at its alignment (8 or 16) and uses no register.
//! The stack argument area starts at `%rsp` at the call, which is 16-byte
//! aligned, so the callee finds it at `16(%rbp)`. An `sret` pointer is an
//! ordinary first argument, and the callee returns it in `%rax`.
//!
//! Results come back in `%rax` (an `i128` in `%rax:%rdx`), `%xmm0`, or
//! `%st(0)` for `x86_fp80`; a two-element aggregate puts each integer
//! element in the next of `%rax`, `%rdx` and each floating element in the
//! next of `%xmm0`, `%xmm1`. A variadic call sets `%al` to the number of
//! vector registers used.
//!
//! A variadic function saves the six integer argument registers, and
//! `%xmm0` to `%xmm7` when `%al` is not zero, in its register save area,
//! and `llvm.va_start` fills the `va_list` (`gp_offset`, `fp_offset`,
//! `overflow_arg_area`, `reg_save_area`); hcc writes `va_arg` itself.

use std::collections::HashSet;

use super::bir::*;
use super::frame::is_aggregate;
use super::isel::{is_pair, is_sse, symbol, width, Gen, Reg, Xmm, ARG_REGS};
use super::layout::align_up;
use super::opt::mem2reg::calls_setjmp;
use super::verify::{for_each_op_use, term_uses};

/// Where an argument travels.
#[derive(Clone, Copy)]
enum Place {
    Reg(Reg),
    /// `%xmm{n}`.
    Xmm(u32),
    /// An `i128` in two integer registers, low first.
    Pair(Reg, Reg),
    /// An 8-byte stack slot at this offset in the argument area.
    Stack(u64),
    /// A 16-byte, 16-aligned stack slot (`i128`, `x86_fp80`).
    Stack16(u64),
    /// A `byval` copy of this many bytes at this offset.
    Memory(u64, u64),
}

/// The places of a call's arguments.
struct Assigned {
    places: Vec<Place>,
    /// The size of the stack argument area.
    stack: u64,
    /// Integer and vector registers used.
    gp: usize,
    sse: u32,
    /// The alignment the argument area needs: 16, or more for an
    /// over-aligned `byval` argument.
    align: u64,
}

/// The largest argument area: its size, rounded up to 16 and offset by
/// `INCOMING`, must still fit a signed 32-bit immediate or displacement
/// (`subq`/`addq` around a call, `leaq` in `va_start` and for incoming
/// arguments).
const MAX_ARGS: u64 = ((i32::MAX as u64) & !15) - 32;

fn too_large() -> String {
    "the stack arguments of this call are too large".into()
}

fn assign<'t>(args: impl Iterator<Item = (&'t Ty, &'t ArgAttrs)>) -> Result<Assigned, String> {
    let mut places = Vec::new();
    let mut stack = 0u64;
    let mut gp = 0;
    let mut sse = 0;
    let mut area_align = 16;
    let grow = |stack: &mut u64, size: u64| -> Result<(), String> {
        *stack += size;
        if *stack > MAX_ARGS {
            return Err(too_large());
        }
        Ok(())
    };
    for (ty, attrs) in args {
        if let Some(size) = attrs.byval {
            let align = attrs.align.unwrap_or(8).max(8);
            if !align.is_power_of_two() || align > MAX_BYVAL_ALIGN {
                return Err(format!(
                    "a byval argument aligned to {align} bytes is not supported"
                ));
            }
            // The callee finds an over-aligned object at its alignment, so
            // the caller aligns the whole area to it (as LLVM's lowering
            // of the same IR does).
            area_align = area_align.max(align);
            if size > MAX_ARGS {
                return Err(too_large());
            }
            stack = align_up(stack, align);
            places.push(Place::Memory(stack, size));
            // A zero-sized object (a GNU C empty struct, which hcc passes
            // `byval`) still takes one 8-byte slot, as hcc's `va_arg` and
            // LLVM's lowering of the same IR expect. GCC and Clang pass
            // nothing for it; that difference is in hcc's classification,
            // not here (see STATUS.md, M3).
            grow(&mut stack, align_up(size.max(1), 8))?;
            continue;
        }
        if is_aggregate(ty) {
            return Err("an aggregate argument passed by value is not supported".into());
        }
        if is_sse(ty) {
            if sse < 8 {
                places.push(Place::Xmm(sse));
                sse += 1;
            } else {
                places.push(Place::Stack(stack));
                grow(&mut stack, 8)?;
            }
            continue;
        }
        if *ty == Ty::Int(128) && gp + 2 <= ARG_REGS.len() {
            places.push(Place::Pair(ARG_REGS[gp], ARG_REGS[gp + 1]));
            gp += 2;
            continue;
        }
        if *ty == Ty::Int(128) {
            // As LLVM lowers it (and so hcc's LLVM path and Clang): an
            // `i128` that no longer fits in registers also uses up the
            // last one, so later integer arguments go on the stack too.
            // GCC still gives a later argument that register (psABI
            // 3.2.3); see STATUS.md, M4, and abi_fuzz.py's
            // only_last_int128.
            gp = ARG_REGS.len();
        }
        if is_pair(ty) {
            stack = align_up(stack, 16);
            places.push(Place::Stack16(stack));
            grow(&mut stack, 16)?;
            continue;
        }
        width(ty)?;
        if gp < ARG_REGS.len() {
            places.push(Place::Reg(ARG_REGS[gp]));
            gp += 1;
        } else {
            places.push(Place::Stack(stack));
            grow(&mut stack, 8)?;
        }
    }
    Ok(Assigned {
        places,
        stack,
        gp,
        sse,
        align: area_align,
    })
}

/// The largest alignment of a `byval` argument.
pub(super) const MAX_BYVAL_ALIGN: u64 = 4096;

/// True when no `alloca` in `func` can have its address observed by a
/// callee after the caller's stack frame is torn down (M48 tail-call
/// safety). Every `alloca` and any `PtrOff`/`PtrIndex` derived from it
/// may only be used as the address of a `Load`, `Store` (not the stored
/// value), `MemZero`, or non-escaping `llvm.mem*` intrinsic.
fn all_allocas_non_escaping(func: &Function) -> bool {
    let mut derived: HashSet<VReg> = HashSet::new();
    for block in &func.blocks {
        for inst in &block.insts {
            if matches!(inst.op, Op::Alloca { .. }) {
                if let Some(d) = inst.def {
                    derived.insert(d);
                }
            }
        }
    }
    if derived.is_empty() {
        return true;
    }
    // Fixed-point propagate derived pointer arithmetic.
    loop {
        let before = derived.len();
        for block in &func.blocks {
            for inst in &block.insts {
                match &inst.op {
                    Op::PtrOff {
                        base: Val::Reg(r), ..
                    }
                    | Op::PtrIndex {
                        base: Val::Reg(r), ..
                    } if derived.contains(r) => {
                        if let Some(d) = inst.def {
                            derived.insert(d);
                        }
                    }
                    _ => {}
                }
            }
        }
        if derived.len() == before {
            break;
        }
    }
    for block in &func.blocks {
        for inst in &block.insts {
            let mut escaped = false;
            match &inst.op {
                Op::Load { .. } | Op::MemZero { .. } => {}
                Op::Store { val, .. } => {
                    if let Val::Reg(r) = val {
                        if derived.contains(r) {
                            escaped = true;
                        }
                    }
                }
                Op::PtrOff { .. } => {}
                Op::PtrIndex { index, .. } => {
                    if let Val::Reg(r) = index {
                        if derived.contains(r) {
                            escaped = true;
                        }
                    }
                }
                Op::Call {
                    callee: Callee::Direct(name),
                    ..
                } if name.starts_with("llvm.memcpy.")
                    || name.starts_with("llvm.memmove.")
                    || name.starts_with("llvm.memset.") => {}
                op => for_each_op_use(op, &mut |v| {
                    if let Val::Reg(r) = v {
                        if derived.contains(r) {
                            escaped = true;
                        }
                    }
                }),
            }
            if escaped {
                return false;
            }
        }
        for v in term_uses(&block.term) {
            if let Val::Reg(r) = v {
                if derived.contains(r) {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether `func` satisfies function-wide prerequisites for sibling
/// tail-call optimisation (M48, `-O2`).
pub(super) fn func_allows_tailcall(func: &Function) -> bool {
    !func.blocks.is_empty()
        && !func.variadic
        && !calls_setjmp(func)
        && func.ret != Ty::F80
        && !func.params.iter().any(|p| p.attrs.sret.is_some())
        && super::fpo::eligible(func)
        && all_allocas_non_escaping(func)
}

/// Whether instruction `inst_idx` in `block_idx` is a legal sibling tail
/// call (M48, `-O2`): last instruction before `Term::Ret`, matching return
/// ABI (or void caller with non-x87 callee), register-only arguments
/// (`assigned.stack == 0`), non-variadic, and no escaping `alloca`.
pub(super) fn is_tail_call_site(func: &Function, block_idx: usize, inst_idx: usize) -> bool {
    let Some(block) = func.blocks.get(block_idx) else {
        return false;
    };
    if inst_idx + 1 != block.insts.len() {
        return false;
    }
    let inst = &block.insts[inst_idx];
    let Op::Call {
        ret,
        ret_attrs,
        callee,
        sig,
        args,
    } = &inst.op
    else {
        return false;
    };
    if sig.as_ref().is_some_and(|s| s.variadic) {
        return false;
    }
    match callee {
        Callee::Direct(name) if !name.starts_with("llvm.") => {}
        Callee::Indirect(_) => {}
        _ => return false,
    }
    if args
        .iter()
        .any(|(_, a, _)| a.sret.is_some() || a.byval.is_some())
    {
        return false;
    }
    // Match either direct `Term::Ret` or `Term::Br(target)` to a return
    // block with no non-phi instructions (the common shared-return block
    // emitted by frontends for functions with multiple return paths).
    let ret_ok = match &block.term {
        Term::Ret(ret_val) => {
            if func.ret == Ty::Void {
                ret_val.is_none() && *ret != Ty::F80
            } else {
                matches!(
                    ret_val,
                    Some((rty, Val::Reg(d)))
                        if *rty == func.ret
                            && Some(*d) == inst.def
                            && *ret == func.ret
                            && *ret_attrs == func.ret_attrs
                )
            }
        }
        Term::Br(target) => {
            let Some(tb) = func.blocks.get(target.0 as usize) else {
                return false;
            };
            if tb.insts.iter().any(|i| !matches!(i.op, Op::Phi { .. })) {
                return false;
            }
            let Term::Ret(ret_val) = &tb.term else {
                return false;
            };
            if func.ret == Ty::Void {
                ret_val.is_none() && *ret != Ty::F80
            } else if *ret != func.ret || *ret_attrs != func.ret_attrs {
                false
            } else {
                match ret_val {
                    Some((rty, Val::Reg(d))) if *rty == func.ret && Some(*d) == inst.def => true,
                    Some((rty, Val::Reg(phi_reg))) if *rty == func.ret => {
                        let from = BlockId(block_idx as u32);
                        tb.insts.iter().any(|pi| {
                            pi.def == Some(*phi_reg)
                                && matches!(
                                    &pi.op,
                                    Op::Phi { incoming, .. }
                                        if incoming.iter().any(|(val, pred)| {
                                            *pred == from
                                                && matches!(val, Val::Reg(v) if Some(*v) == inst.def)
                                        })
                                )
                        })
                    }
                    _ => false,
                }
            }
        }
        _ => false,
    };
    if !ret_ok {
        return false;
    }
    let Ok(assigned) = assign(args.iter().map(|(ty, attrs, _)| (ty, attrs))) else {
        return false;
    };
    assigned.stack == 0
}

/// Where one element of an aggregate result travels.
#[derive(Clone, Copy)]
enum RetReg {
    /// The first or second integer result register.
    Gp(usize),
    Xmm(u32),
}

/// The offset of the stack arguments from `%rbp` in the callee: above the
/// saved `%rbp` and the return address.
const INCOMING: i64 = 16;

/// The integer and pointer arguments that arrive in registers, each with
/// the register it occupies at entry. A `byval` argument (including a
/// GNU C empty struct) uses no register, so a later integer argument
/// keeps the next register (tests/gnu/20_zero_size_records.c).
pub(super) fn incoming_register_args(func: &Function) -> Vec<(VReg, Reg)> {
    let Ok(assigned) = assign(func.params.iter().map(|p| (&p.ty, &p.attrs))) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (param, place) in func.params.iter().zip(assigned.places) {
        match place {
            Place::Reg(r) => out.push((param.reg, r)),
            Place::Pair(lo, hi) => {
                out.push((param.reg, lo));
                out.push((param.reg, hi));
            }
            _ => {}
        }
    }
    out
}

/// The SSE arguments that arrive in registers, each with the `%xmm`
/// register it occupies at entry.
pub(super) fn incoming_xmm_args(func: &Function) -> Vec<(VReg, Xmm)> {
    let Ok(assigned) = assign(func.params.iter().map(|p| (&p.ty, &p.attrs))) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (param, place) in func.params.iter().zip(assigned.places) {
        if let Place::Xmm(n) = place {
            if n <= 15 {
                out.push((param.reg, Xmm(n as u8)));
            }
        }
    }
    out
}

/// SSE call-argument values and the `%xmm` register each is passed in,
/// used as colouring hints.
pub(super) fn xmm_call_arg_regs(func: &Function) -> Vec<(VReg, Xmm)> {
    let mut out = Vec::new();
    for block in &func.blocks {
        for inst in &block.insts {
            let Op::Call { args, .. } = &inst.op else {
                continue;
            };
            let Ok(assigned) = assign(args.iter().map(|(ty, attrs, _)| (ty, attrs))) else {
                continue;
            };
            for ((_, _, val), place) in args.iter().zip(assigned.places) {
                if let (Val::Reg(v), Place::Xmm(n)) = (val, place) {
                    if n <= 15 {
                        out.push((*v, Xmm(n as u8)));
                    }
                }
            }
        }
    }
    out
}

/// Caller-saved homes saved around one ABI call, and the slots they
/// were written to.
struct CallerSaves {
    gp: Vec<(Reg, i64)>,
    xmm: Vec<(Xmm, i64)>,
}

fn sse_move(ty: &Ty) -> &'static str {
    if *ty == Ty::F32 {
        "movss"
    } else {
        "movsd"
    }
}

/// Whether moving these arguments in order would overwrite a source still
/// needed for a later one.
fn arg_moves_conflict(gen: &Gen, moves: &[(Reg, Ty, Val, ArgAttrs)]) -> bool {
    for (i, (dest, _, _, _)) in moves.iter().enumerate() {
        for (_, _, val, _) in &moves[i + 1..] {
            if let Val::Reg(v) = val {
                if gen.home(*v) == Some(*dest) {
                    return true;
                }
            }
        }
    }
    false
}

impl Gen<'_> {
    /// Save the callee-saved registers this function uses: with `None`,
    /// those the prologue saves; with a block, those shrink-wrapped to
    /// the start of that block (M16).
    pub(super) fn save_callee_saved(&mut self, block: Option<usize>) {
        for (reg, at) in self.frame.saved.clone() {
            let place = self
                .alloc
                .wrap
                .iter()
                .find(|w| w.reg == reg)
                .map(|w| w.save);
            if place == block {
                self.ins(&format!("movq {}, {at}(%rbp)", reg.name(8)));
            }
        }
    }

    pub(super) fn prologue(&mut self) -> Result<(), String> {
        if self.fpo {
            // M25: no frame pointer ([`super::fpo::rewrite`]).
            self.line(super::fpo::ENTER);
        } else {
            self.ins("pushq %rbp");
            self.ins("movq %rsp, %rbp");
            if self.frame.size > 0 {
                let size = self.frame.size;
                self.ins(&format!("subq ${size}, %rsp"));
            }
        }
        self.save_callee_saved(None);
        let func = self.func;
        let assigned = assign(func.params.iter().map(|p| (&p.ty, &p.attrs)))?;
        if let Some(save) = self.frame.reg_save {
            // Before anything clobbers %al or the argument registers.
            for (i, reg) in ARG_REGS.iter().enumerate() {
                self.ins(&format!(
                    "movq {}, {}(%rbp)",
                    reg.name(8),
                    save + 8 * i as i64
                ));
            }
            let skip = format!("{}va", self.prefix);
            self.ins("testb %al, %al");
            self.ins(&format!("je {skip}"));
            for i in 0..8 {
                self.ins(&format!("movaps %xmm{i}, {}(%rbp)", save + 48 + 16 * i));
            }
            self.line(&format!("{skip}:"));
            self.va = Some((
                8 * assigned.gp as u64,
                48 + 16 * u64::from(assigned.sse),
                INCOMING + assigned.stack as i64,
            ));
        }
        // When a parameter has a home in an argument register, copy
        // register incoming arguments before a byval one is written into
        // that register. With no homes (the -O0 path), keep the original
        // parameter order so the output stays unchanged.
        let params: Vec<(&Param, Place)> = func.params.iter().zip(assigned.places).collect();
        let reorder = params
            .iter()
            .any(|(p, _)| self.home(p.reg).is_some() || self.xmm_home(p.reg).is_some());
        let register_first =
            |place: &Place| matches!(place, Place::Reg(_) | Place::Pair(_, _) | Place::Xmm(_));
        let params: Vec<(&Param, Place)> = if reorder {
            params
                .iter()
                .filter(|(_, p)| register_first(p))
                .chain(params.iter().filter(|(_, p)| !register_first(p)))
                .copied()
                .collect()
        } else {
            params
        };
        for (param, place) in &params {
            if self.home(param.reg).is_some() || self.xmm_home(param.reg).is_some() {
                self.param_home(param, *place)?;
                continue;
            }
            let slot = self.slot(param.reg)?;
            match *place {
                Place::Reg(reg) => {
                    let (bytes, is_bool) = width(&param.ty)?;
                    if is_bool {
                        // A caller may pass a sign-extended true (0xff).
                        self.ins(&format!("andb $1, {}", reg.name(1)));
                    }
                    self.ins(&format!(
                        "mov{} {}, {slot}(%rbp)",
                        super::isel::suffix(bytes),
                        reg.name(bytes)
                    ));
                }
                Place::Xmm(n) => {
                    self.ins(&format!("{} %xmm{n}, {slot}(%rbp)", sse_move(&param.ty)));
                }
                Place::Pair(lo, hi) => {
                    self.ins(&format!("movq {}, {slot}(%rbp)", lo.name(8)));
                    self.ins(&format!("movq {}, {}(%rbp)", hi.name(8), slot + 8));
                }
                Place::Stack(at) => {
                    self.ins(&format!("movq {}(%rbp), %rax", INCOMING + at as i64));
                    if param.ty == Ty::Int(1) {
                        self.ins("andb $1, %al");
                    }
                    self.ins(&format!("movq %rax, {slot}(%rbp)"));
                }
                Place::Stack16(at) if !self.info.regalloc && param.ty == Ty::F80 => {
                    // M43: one 10-byte store (see [`Gen::load_f80`]).
                    self.ins(&format!("fldt {}(%rbp)", INCOMING + at as i64));
                    self.ins(&format!("fstpt {slot}(%rbp)"));
                }
                Place::Stack16(at) => {
                    for k in [0, 8] {
                        self.ins(&format!("movq {}(%rbp), %rax", INCOMING + at as i64 + k));
                        self.ins(&format!("movq %rax, {}(%rbp)", slot + k));
                    }
                }
                Place::Memory(at, _) => {
                    self.ins(&format!("leaq {}(%rbp), %rax", INCOMING + at as i64));
                    self.ins(&format!("movq %rax, {slot}(%rbp)"));
                }
            }
        }
        Ok(())
    }

    /// The elements of an aggregate returned in registers (at most two,
    /// each an integer, pointer, `float`, `double` or `<2 x float>`), with
    /// their offsets and result registers.
    fn ret_elements(&self, ty: &Ty) -> Result<Vec<(i64, Ty, RetReg)>, String> {
        let literal = self.layout.literal(ty)?;
        let Ty::Struct(fields, _) = &literal else {
            return Err("returning an array value is not supported".into());
        };
        if fields.len() > 2 {
            return Err(format!(
                "returning a {}-element aggregate in registers is not supported",
                fields.len()
            ));
        }
        let (offsets, _) = self.layout.struct_layout(&literal)?;
        let (mut gp, mut sse) = (0, 0);
        let mut out = Vec::new();
        for (field, offset) in fields.iter().zip(offsets) {
            if is_aggregate(field) {
                return Err("returning a nested aggregate is not supported".into());
            }
            let reg = if is_sse(field) {
                sse += 1;
                RetReg::Xmm(sse - 1)
            } else {
                width(field)?;
                gp += 1;
                RetReg::Gp(gp - 1)
            };
            out.push((offset as i64, field.clone(), reg));
        }
        Ok(out)
    }

    /// Move a parameter that has a home register into it.
    fn param_home(&mut self, param: &Param, place: Place) -> Result<(), String> {
        match place {
            Place::Reg(reg) => {
                let (bytes, is_bool) = width(&param.ty)?;
                if is_bool {
                    // A caller may pass a sign-extended true (0xff).
                    self.ins(&format!("andb $1, {}", reg.name(1)));
                }
                self.store_def(param.reg, reg, bytes);
            }
            Place::Xmm(n) => self.store_xmm(Some(param.reg), &param.ty, n)?,
            Place::Stack(at) => {
                self.ins(&format!("movq {}(%rbp), %rax", INCOMING + at as i64));
                if param.ty == Ty::Int(1) {
                    self.ins("andb $1, %al");
                }
                self.store_def(param.reg, Reg::Ax, 8);
            }
            Place::Memory(at, _) => {
                self.ins(&format!("leaq {}(%rbp), %rax", INCOMING + at as i64));
                self.store_def(param.reg, Reg::Ax, 8);
            }
            Place::Pair(..) | Place::Stack16(_) => {
                return Err("internal error: a 16-byte parameter in a register".into())
            }
        }
        Ok(())
    }

    /// Put the return value in place before `leave; ret`.
    pub(super) fn ret(&mut self, value: Option<&(Ty, Val)>) -> Result<(), String> {
        let Some((ty, val)) = value else {
            // A function with an `sret` parameter returns its address.
            if let Some(param) = self.func.params.iter().find(|p| p.attrs.sret.is_some()) {
                self.load(&Ty::Ptr, &Val::Reg(param.reg), Reg::Ax)?;
            }
            return Ok(());
        };
        if is_aggregate(ty) {
            let elements = self.ret_elements(ty)?;
            let base = self.agg_base(val)?;
            // Integer elements wait in %r11 and %r10: loading an odd-width
            // element clobbers %rdx.
            for (offset, field, reg) in &elements {
                match base {
                    Some(base) => {
                        self.ins(&format!("leaq {}(%rbp), %rcx", base + offset));
                        self.load_mem(field)?;
                    }
                    None => self.ins("xorl %eax, %eax"),
                }
                match reg {
                    RetReg::Gp(0) => self.ins("movq %rax, %r11"),
                    RetReg::Gp(_) => self.ins("movq %rax, %r10"),
                    RetReg::Xmm(n) => self.ins(&format!("movq %rax, %xmm{n}")),
                }
            }
            for (_, _, reg) in &elements {
                match reg {
                    RetReg::Gp(0) => self.ins("movq %r11, %rax"),
                    RetReg::Gp(_) => self.ins("movq %r10, %rdx"),
                    RetReg::Xmm(_) => {}
                }
            }
            return Ok(());
        }
        if is_sse(ty) {
            return self.xmm(ty, val, 0);
        }
        if *ty == Ty::F80 {
            return self.fld(ty, val, 0);
        }
        if is_pair(ty) {
            return self.load2(val, Reg::Ax, Reg::Dx);
        }
        let (bytes, is_bool) = width(ty)?;
        self.load(ty, val, Reg::Ax)?;
        let attrs = &self.func.ret_attrs;
        if attrs.signext || attrs.zeroext || is_bool {
            let signed = attrs.signext;
            self.extend32(Reg::Ax, bytes, is_bool, signed);
        }
        Ok(())
    }

    /// Move integer and pointer arguments into their ABI registers.
    ///
    /// When a destination is the home of a value still needed as a later
    /// source, the register moves run in parallel ([`Gen::parallel_move`]),
    /// using a scratch to break a cycle. Otherwise they run in argument
    /// order, so `-O0` (and `-O1` when no leaf home sits in an argument
    /// register) keeps its previous instruction sequence.
    /// Evict argument values whose homes are destinations of an earlier
    /// integer argument. An `i128` occupies two registers, which
    /// [`arg_moves_conflict`] did not consider, so a later integer living
    /// in `%r8` was overwritten when the pair was loaded into `%rcx:%r8`.
    fn evac_clobbered_arg_homes(
        &mut self,
        args: &[(Ty, ArgAttrs, Val)],
        places: &[Place],
    ) -> Result<(), String> {
        let mut steps: Vec<(Vec<Reg>, Val)> = Vec::new();
        for ((_, _, val), place) in args.iter().zip(places) {
            let dests = match *place {
                Place::Reg(r) => vec![r],
                Place::Pair(lo, hi) => vec![lo, hi],
                _ => continue,
            };
            steps.push((dests, val.clone()));
        }
        let mut pending: Vec<(VReg, Reg, i64)> = Vec::new();
        for i in 0..steps.len() {
            for &dest in &steps[i].0 {
                for (_, val) in &steps[i + 1..] {
                    let Val::Reg(v) = val else { continue };
                    if self.home(*v) != Some(dest) || self.evac.contains_key(v) {
                        continue;
                    }
                    let at = self
                        .frame
                        .leaf_saved
                        .iter()
                        .find(|(reg, _)| *reg == dest)
                        .map(|(_, at)| *at)
                        .ok_or_else(|| {
                            "internal error: a setup scratch has no evac slot".to_string()
                        })?;
                    pending.push((*v, dest, at));
                }
            }
        }
        let mut stored: Vec<Reg> = Vec::new();
        for (v, r, at) in pending {
            if !stored.contains(&r) && !self.evac.values().any(|&s| s == at) {
                self.ins(&format!("movq {}, {at}(%rbp)", r.name(8)));
                stored.push(r);
            }
            self.evac.insert(v, at);
        }
        Ok(())
    }

    /// Evict SSE homes that argument fills will overwrite (every XMM
    /// register is caller-saved; a dying argument may still be read
    /// when a later argument is set up).
    fn evac_xmm_setup(
        &mut self,
        places: &[Place],
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        let mut clobbered: Vec<Xmm> = Vec::new();
        for place in places {
            if let Place::Xmm(n) = place {
                let x = Xmm(*n as u8);
                if *n <= 15 && !clobbered.contains(&x) {
                    clobbered.push(x);
                }
            }
        }
        if clobbered.is_empty() {
            return Ok(());
        }
        // Only evict argument values: they may die at the call (so they
        // are not in the across-call save list) and still be read when
        // a later argument is filled. Live-across values were already
        // saved in [`Gen::save_leaf_for_call`].
        let needed: Vec<VReg> = args
            .iter()
            .filter_map(|(_, _, val)| match val {
                Val::Reg(v) => Some(*v),
                _ => None,
            })
            .collect();
        let mut pending: Vec<(VReg, Xmm, i64)> = Vec::new();
        for v in needed {
            let Some(r) = self.alloc.xmm_home(v) else {
                continue;
            };
            if !clobbered.contains(&r) || self.evac.contains_key(&v) {
                continue;
            }
            let at = self
                .frame
                .xmm_saved
                .iter()
                .find(|(reg, _)| *reg == r)
                .map(|(_, at)| *at)
                .ok_or_else(|| "internal error: an SSE home has no evac slot".to_string())?;
            pending.push((v, r, at));
        }
        let mut stored: Vec<Xmm> = Vec::new();
        for (v, r, at) in pending {
            if !stored.contains(&r) && !self.evac.values().any(|&s| s == at) {
                self.ins(&format!("movaps {}, {at}(%rbp)", r.name()));
                stored.push(r);
            }
            self.evac.insert(v, at);
        }
        Ok(())
    }

    fn setup_gp_args(
        &mut self,
        args: &[(Ty, ArgAttrs, Val)],
        places: &[Place],
    ) -> Result<(), String> {
        self.evac_clobbered_arg_homes(args, places)?;
        let mut moves: Vec<(Reg, Ty, Val, ArgAttrs)> = Vec::new();
        for ((ty, attrs, val), place) in args.iter().zip(places) {
            if let Place::Reg(reg) = *place {
                moves.push((reg, ty.clone(), val.clone(), attrs.clone()));
            }
        }
        if arg_moves_conflict(self, &moves) {
            self.parallel_move(
                moves
                    .iter()
                    .map(|(reg, ty, val, _)| (*reg, ty.clone(), val.clone()))
                    .collect(),
            )?;
            for (reg, ty, _, attrs) in &moves {
                if attrs.signext || attrs.zeroext {
                    let (bytes, is_bool) = width(ty)?;
                    self.extend32(*reg, bytes, is_bool, attrs.signext);
                }
            }
            for ((_, _, val), place) in args.iter().zip(places) {
                if let Place::Pair(lo, hi) = *place {
                    self.load2(val, lo, hi)?;
                }
            }
            return Ok(());
        }
        for ((ty, attrs, val), place) in args.iter().zip(places) {
            match *place {
                Place::Reg(reg) => {
                    let (bytes, is_bool) = width(ty)?;
                    self.load(ty, val, reg)?;
                    if attrs.signext || attrs.zeroext {
                        self.extend32(reg, bytes, is_bool, attrs.signext);
                    }
                }
                Place::Pair(lo, hi) => self.load2(val, lo, hi)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Save caller-saved homes that are live across this ABI call.
    /// Subsequent [`Gen::load`] of those values reads the save slot, not
    /// the register, which argument setup may overwrite. Restore after
    /// the call, while the result is still in the ABI return registers.
    fn save_leaf_for_call(&mut self) -> Result<CallerSaves, String> {
        let gp_regs = self.alloc.call_saves.get(self.call_i).cloned();
        let xmm_regs = self.alloc.xmm_call_saves.get(self.call_i).cloned();
        if gp_regs.is_none() && xmm_regs.is_none() {
            if !self.alloc.leaf_saved.is_empty() || !self.alloc.xmm_saved.is_empty() {
                return Err("internal error: an ABI call has no save list".into());
            }
            return Ok(CallerSaves {
                gp: Vec::new(),
                xmm: Vec::new(),
            });
        }
        let stored = self
            .alloc
            .call_stored
            .get(self.call_i)
            .cloned()
            .unwrap_or_default();
        self.call_i += 1;
        self.evac.clear();
        let mut gp_slots = Vec::new();
        for &reg in gp_regs.as_deref().unwrap_or(&[]) {
            let at = self
                .frame
                .leaf_saved
                .iter()
                .find(|(r, _)| *r == reg)
                .map(|(_, at)| *at)
                .ok_or_else(|| "internal error: a leaf home has no save slot".to_string())?;
            // M25: the slot may already hold the value
            // ([`super::regalloc::Alloc::def_saves`]).
            if !stored.contains(&reg) {
                self.ins(&format!("movq {}, {at}(%rbp)", reg.name(8)));
            }
            gp_slots.push((reg, at));
            for (i, _) in self.alloc.home.iter().enumerate() {
                let v = VReg(i as u32);
                if self.alloc.home_at(v, self.pos) == Some(reg) {
                    self.evac.insert(v, at);
                }
            }
        }
        let mut xmm_slots = Vec::new();
        for &reg in xmm_regs.as_deref().unwrap_or(&[]) {
            let at = self
                .frame
                .xmm_saved
                .iter()
                .find(|(r, _)| *r == reg)
                .map(|(_, at)| *at)
                .ok_or_else(|| "internal error: an SSE home has no save slot".to_string())?;
            self.ins(&format!("movaps {}, {at}(%rbp)", reg.name()));
            xmm_slots.push((reg, at));
            for (i, home) in self.alloc.xmm_home.iter().enumerate() {
                if *home == Some(reg) {
                    self.evac.insert(VReg(i as u32), at);
                }
            }
        }
        Ok(CallerSaves {
            gp: gp_slots,
            xmm: xmm_slots,
        })
    }

    fn restore_leaf_for_call(
        &mut self,
        slots: &CallerSaves,
        keep: Option<Reg>,
        keep_xmm: Option<Xmm>,
    ) {
        for (reg, at) in &slots.gp {
            if keep == Some(*reg) {
                continue;
            }
            self.ins(&format!("movq {at}(%rbp), {}", reg.name(8)));
        }
        for (reg, at) in &slots.xmm {
            if keep_xmm == Some(*reg) {
                continue;
            }
            self.ins(&format!("movaps {at}(%rbp), {}", reg.name()));
        }
        self.evac.clear();
    }

    /// Evict argument values that live in registers the stack or `byval`
    /// setup will overwrite. Those values often die at the call, so they
    /// are not in the across-call save list, but [`Gen::load`] still has
    /// to read them when filling the ABI registers afterwards.
    fn evac_setup_scratches(
        &mut self,
        places: &[Place],
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        let mut clobbered: Vec<Reg> = Vec::new();
        let mut add = |r: Reg| {
            if !clobbered.contains(&r) {
                clobbered.push(r);
            }
        };
        for place in places {
            match place {
                Place::Memory(_, size) if self.byval_inline(*size) => {}
                Place::Memory(..) => {
                    add(Reg::Si);
                    add(Reg::Di);
                    add(Reg::Cx);
                }
                Place::Stack(_) => add(Reg::Ax),
                Place::Stack16(_) => {
                    add(Reg::Ax);
                    add(Reg::Dx);
                }
                Place::Xmm(_) => add(Reg::Ax),
                _ => {}
            }
        }
        if clobbered.is_empty() {
            return self.evac_xmm_setup(places, args);
        }
        let pos = self.pos;
        let mut pending: Vec<(VReg, Reg, i64)> = Vec::new();
        let mut live = std::mem::take(&mut self.live_buf);
        self.homes.live_across(&clobbered, pos, &mut live);
        for &i in &live {
            let iv = &self.alloc.intervals[i];
            {
                if let Some(r) = self.alloc.home_at(iv.reg, pos) {
                    if clobbered.contains(&r) && !self.evac.contains_key(&iv.reg) {
                        let at = self
                            .frame
                            .leaf_saved
                            .iter()
                            .find(|(reg, _)| *reg == r)
                            .map(|(_, at)| *at)
                            .ok_or_else(|| {
                                "internal error: a setup scratch has no evac slot".to_string()
                            })?;
                        pending.push((iv.reg, r, at));
                    }
                }
            }
        }
        self.live_buf = live;
        let mut stored: Vec<Reg> = Vec::new();
        for (v, r, at) in pending {
            if !stored.contains(&r) && !self.evac.values().any(|&s| s == at) {
                self.ins(&format!("movq {}, {at}(%rbp)", r.name(8)));
                stored.push(r);
            }
            self.evac.insert(v, at);
        }
        self.evac_xmm_setup(places, args)?;
        Ok(())
    }

    /// Emit a sibling tail call (M48, `-O2`): load register arguments (and
    /// any indirect target into `%r10`), restore callee-saved registers, tear
    /// down the caller's stack frame so `%rsp` returns to its exact entry
    /// alignment (8 mod 16 with the original return address on top), and jump.
    fn tail_call(&mut self, callee: &Callee, args: &[(Ty, ArgAttrs, Val)]) -> Result<(), String> {
        let assigned = assign(args.iter().map(|(ty, attrs, _)| (ty, attrs)))?;
        let places = assigned.places;
        self.evac.clear();
        self.evac_setup_scratches(&places, args)?;
        for ((ty, _, val), place) in args.iter().zip(&places) {
            if let Place::Xmm(n) = *place {
                self.xmm(ty, val, n)?;
            }
        }
        let early_target = if let Callee::Indirect(Val::Reg(v)) = callee {
            self.home(*v)
                .is_some_and(|r| ARG_REGS.contains(&r) || r == Reg::Ax || r == Reg::Cx)
        } else {
            false
        };
        if let (Callee::Indirect(target), true) = (callee, early_target) {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        self.setup_gp_args(args, &places)?;
        if let (Callee::Indirect(target), false) = (callee, early_target) {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        self.evac.clear();
        self.restore_saved();
        if self.fpo {
            self.line(super::fpo::LEAVE);
        } else {
            self.ins("leave");
        }
        match callee {
            Callee::Direct(name) => {
                let sym = symbol(name)?;
                if self.info.local.contains(name) {
                    self.ins(&format!("jmp {sym}"));
                } else {
                    self.ins(&format!("jmp {sym}@PLT"));
                }
            }
            _ => self.ins("jmpq *%r10"),
        }
        self.tail_called = true;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn call(
        &mut self,
        def: Option<VReg>,
        ret: &Ty,
        ret_attrs: &ArgAttrs,
        callee: &Callee,
        sig: Option<&FnSig>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        if let Callee::Direct(name) = callee {
            if let Some(intrinsic) = name.strip_prefix("llvm.") {
                return self.intrinsic(intrinsic, def, args);
            }
        }
        if let Callee::Asm {
            template,
            constraints,
        } = callee
        {
            if !args.is_empty() || *ret != Ty::Void {
                return Err("inline asm with operands is not supported".into());
            }
            return self.asm(template, constraints);
        }
        if self.info.tailcall
            && self.info.regalloc
            && self.tailcall_ok
            && is_tail_call_site(self.func, self.block.0 as usize, self.inst_index)
        {
            return self.tail_call(callee, args);
        }
        let assigned = assign(args.iter().map(|(ty, attrs, _)| (ty, attrs)))?;
        let places = assigned.places;
        let leaf = self.save_leaf_for_call()?;
        self.evac_setup_scratches(&places, args)?;
        let area = align_up(assigned.stack, 16);
        let realign = assigned.align > 16;
        if realign {
            let save = self.frame.sp_save.ok_or("no slot to save %rsp in")?;
            self.ins(&format!("movq %rsp, {save}(%rbp)"));
        }
        if area > 0 {
            self.ins(&format!("subq ${area}, %rsp"));
        }
        if realign {
            self.ins(&format!("andq $-{}, %rsp", assigned.align));
        }
        // Stack arguments first. Ordinary slots use only scratches (`%rax`,
        // `%rdx`). A `byval` copy uses `rep movsb` (`%rsi`, `%rdi`, `%rcx`).
        // Values that lived in those registers were evicted above.
        for ((ty, attrs, val), place) in args.iter().zip(&places) {
            match *place {
                Place::Stack(at) => {
                    self.load(ty, val, Reg::Ax)?;
                    if (attrs.signext || attrs.zeroext) && ty.is_int() {
                        let (bytes, is_bool) = width(ty)?;
                        self.extend32(Reg::Ax, bytes, is_bool, attrs.signext);
                    }
                    self.ins(&format!("movq %rax, {at}(%rsp)"));
                }
                Place::Stack16(at) if self.f80_slot(ty, val).is_some() => {
                    // M43: one 10-byte store (see [`Gen::load_f80`]).
                    let from = self.f80_slot(ty, val).expect("checked");
                    self.ins(&format!("fldt {from}(%rbp)"));
                    self.ins(&format!("fstpt {at}(%rsp)"));
                }
                Place::Stack16(at) => {
                    self.load2(val, Reg::Ax, Reg::Dx)?;
                    self.ins(&format!("movq %rax, {at}(%rsp)"));
                    self.ins(&format!("movq %rdx, {}(%rsp)", at + 8));
                }
                Place::Memory(at, size) if self.byval_inline(size) => {
                    // M19: moves through %r10, %r11 and %xmm0.
                    self.inline_byval(at, size, val)?;
                }
                Place::Memory(at, size) => {
                    // `rep movsb` copies %rcx bytes from (%rsi) to (%rdi).
                    self.load(&Ty::Ptr, val, Reg::Si)?;
                    self.ins(&format!("leaq {at}(%rsp), %rdi"));
                    self.ins(&format!("movq ${size}, %rcx"));
                    self.ins("rep movsb");
                }
                Place::Reg(_) | Place::Xmm(_) | Place::Pair(..) => {}
            }
        }
        // Then the vector registers, which use %rax for constants.
        for ((ty, _, val), place) in args.iter().zip(&places) {
            if let Place::Xmm(n) = *place {
                self.xmm(ty, val, n)?;
            }
        }
        // An indirect target in an argument register must be moved to
        // the scratch %r10 before those registers are filled, or the
        // load would read a just-written argument (apply() in
        // tests/backend/m1_pointers.c).
        let early_target = if let Callee::Indirect(Val::Reg(v)) = callee {
            self.home(*v)
                .is_some_and(|r| ARG_REGS.contains(&r) || r == Reg::Ax || r == Reg::Cx)
        } else {
            false
        };
        if let (Callee::Indirect(target), true) = (callee, early_target) {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        self.setup_gp_args(args, &places)?;
        if let (Callee::Indirect(target), false) = (callee, early_target) {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        if sig.is_some_and(|s| s.variadic) {
            // %al: an upper bound on the vector registers used (psABI 3.2.3).
            self.ins(&format!("movl ${}, %eax", assigned.sse));
        }
        match callee {
            Callee::Direct(name) => {
                let sym = symbol(name)?;
                if self.info.local.contains(name) {
                    self.ins(&format!("call {sym}"));
                } else {
                    self.ins(&format!("call {sym}@PLT"));
                }
            }
            _ => self.ins("call *%r10"),
        }
        if realign {
            let save = self.frame.sp_save.ok_or("no slot to save %rsp in")?;
            self.ins(&format!("movq {save}(%rbp), %rsp"));
        } else if area > 0 {
            self.ins(&format!("addq ${area}, %rsp"));
        }
        let keep = def.and_then(|d| self.home(d));
        if *ret == Ty::Void {
            self.restore_leaf_for_call(&leaf, None, None);
            return Ok(());
        }
        if *ret == Ty::F80 {
            // Always pop %st(0), even when the result is unused.
            self.fstp_def(def, ret)?;
            self.restore_leaf_for_call(&leaf, keep, None);
            return Ok(());
        }
        if is_aggregate(ret) {
            let elements = self.ret_elements(ret)?;
            if let Some(def) = def {
                let base = self.slot(def)?;
                // M33: at -O1, when every element is an 8-byte integer in
                // %rax/%rdx, each is stored from there directly.
                let all_whole = self.info.regalloc
                    && elements.iter().all(|(_, field, reg)| {
                        matches!(reg, RetReg::Gp(_)) && matches!(field, Ty::Int(64) | Ty::Ptr)
                    });
                if all_whole {
                    for (offset, _, reg) in &elements {
                        let at = super::addr::Mem::sib(base + offset, "%rbp")
                            .ok_or("a call result beyond a 32-bit frame offset")?;
                        let r = if matches!(reg, RetReg::Gp(0)) {
                            "%rax"
                        } else {
                            "%rdx"
                        };
                        self.ins(&format!("movq {r}, {}", at.operand()));
                    }
                    self.restore_leaf_for_call(&leaf, None, None);
                    return Ok(());
                }
                self.ins("movq %rax, %r11");
                self.ins("movq %rdx, %r10");
                for (offset, field, reg) in &elements {
                    // M33: at -O1 an element goes straight to its frame
                    // slot, an 8-byte integer one without going through
                    // %rax, instead of through a %rcx address.
                    if self.info.regalloc {
                        let at = super::addr::Mem::sib(base + offset, "%rbp")
                            .ok_or("a call result beyond a 32-bit frame offset")?;
                        let whole = matches!(field, Ty::Int(64) | Ty::Ptr);
                        match reg {
                            RetReg::Gp(0) if whole => {
                                self.ins(&format!("movq %r11, {}", at.operand()));
                                continue;
                            }
                            RetReg::Gp(_) if whole => {
                                self.ins(&format!("movq %r10, {}", at.operand()));
                                continue;
                            }
                            RetReg::Gp(0) => self.ins("movq %r11, %rax"),
                            RetReg::Gp(_) => self.ins("movq %r10, %rax"),
                            RetReg::Xmm(n) => self.ins(&format!("movq %xmm{n}, %rax")),
                        }
                        self.store_to(field, &at)?;
                        continue;
                    }
                    match reg {
                        RetReg::Gp(0) => self.ins("movq %r11, %rax"),
                        RetReg::Gp(_) => self.ins("movq %r10, %rax"),
                        RetReg::Xmm(n) => self.ins(&format!("movq %xmm{n}, %rax")),
                    }
                    self.ins(&format!("leaq {}(%rbp), %rcx", base + offset));
                    self.store_mem(field)?;
                }
            }
            self.restore_leaf_for_call(&leaf, None, None);
            return Ok(());
        }
        if is_sse(ret) {
            self.store_xmm(def, ret, 0)?;
            let keep_xmm = def.and_then(|d| self.xmm_home(d));
            self.restore_leaf_for_call(&leaf, keep, keep_xmm);
            return Ok(());
        }
        if is_pair(ret) {
            self.store_def_any(def, ret)?;
            self.restore_leaf_for_call(&leaf, keep, None);
            return Ok(());
        }
        let (bytes, is_bool) = width(ret)?;
        if is_bool || ret_attrs.zeroext || ret_attrs.signext {
            // The callee extended the value; mask an i1 anyway.
            if is_bool {
                self.ins("andb $1, %al");
            }
        }
        // At -O1 a result nothing reads is not copied out of %rax (M23).
        let unused = |d: VReg| self.info.regalloc && self.uses.get(d.0 as usize) == Some(&0);
        if let Some(def) = def.filter(|d| !unused(*d)) {
            self.store_def(def, Reg::Ax, bytes);
        }
        self.restore_leaf_for_call(&leaf, keep, None);
        Ok(())
    }

    /// A volatile `llvm.memcpy`, `llvm.memmove` or `llvm.memset` as `rep
    /// movsb` or `rep stosb` (Intel SDM vol. 2). `memmove` copies backwards,
    /// with the direction flag set and then cleared again (psABI 3.2.1
    /// requires it clear at calls and returns), when the destination
    /// starts inside the source.
    fn volatile_mem(&mut self, base: &str, args: &[(Ty, ArgAttrs, Val)]) -> Result<(), String> {
        self.load(&Ty::Ptr, &args[0].2, Reg::Di)?;
        let (len_ty, _, len) = &args[2];
        self.load(len_ty, len, Reg::Cx)?;
        self.zero_extend64(len_ty, Reg::Cx)?;
        if base == "memset" {
            self.load(&args[1].0, &args[1].2, Reg::Ax)?;
            self.ins("rep stosb");
            return Ok(());
        }
        self.load(&Ty::Ptr, &args[1].2, Reg::Si)?;
        if base == "memcpy" {
            self.ins("rep movsb");
            return Ok(());
        }
        let (forward, done) = (self.label(), self.label());
        // Backwards only when src < dst < src + n.
        self.ins("cmpq %rsi, %rdi");
        self.ins(&format!("jbe {forward}"));
        self.ins("leaq (%rsi,%rcx), %rax");
        self.ins("cmpq %rax, %rdi");
        self.ins(&format!("jae {forward}"));
        self.ins("leaq -1(%rsi,%rcx), %rsi");
        self.ins("leaq -1(%rdi,%rcx), %rdi");
        self.ins("std");
        self.ins("rep movsb");
        self.ins("cld");
        self.ins(&format!("jmp {done}"));
        self.line(&format!("{forward}:"));
        self.ins("rep movsb");
        self.line(&format!("{done}:"));
        Ok(())
    }

    /// `llvm.memcpy`, `llvm.memmove` and `llvm.memset` become calls to
    /// the C library functions of the same name; `llvm.va_start`,
    /// `llvm.va_end` and `llvm.va_copy` work on the `va_list` in place;
    /// the others are in [`super::intrin`] and [`super::stack`].
    fn intrinsic(
        &mut self,
        name: &str,
        def: Option<VReg>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        match name {
            "va_start" | "va_start.p0" if args.len() == 1 => {
                let (gp, fp, overflow) = self
                    .va
                    .ok_or("llvm.va_start in a function that is not variadic")?;
                let save = self.frame.reg_save.ok_or("no register save area")?;
                self.load(&Ty::Ptr, &args[0].2, Reg::Cx)?;
                self.ins(&format!("movl ${gp}, (%rcx)"));
                self.ins(&format!("movl ${fp}, 4(%rcx)"));
                self.ins(&format!("leaq {overflow}(%rbp), %rax"));
                self.ins("movq %rax, 8(%rcx)");
                self.ins(&format!("leaq {save}(%rbp), %rax"));
                self.ins("movq %rax, 16(%rcx)");
                return Ok(());
            }
            "va_end" | "va_end.p0" if args.len() == 1 => return Ok(()),
            "va_copy" | "va_copy.p0" | "va_copy.p0.p0" if args.len() == 2 => {
                self.load(&Ty::Ptr, &args[0].2, Reg::Cx)?;
                self.load(&Ty::Ptr, &args[1].2, Reg::Dx)?;
                for k in [0, 8, 16] {
                    self.ins(&format!("movq {k}(%rdx), %rax"));
                    self.ins(&format!("movq %rax, {k}(%rcx)"));
                }
                return Ok(());
            }
            _ => {}
        }
        let base = match name {
            "memcpy.p0.p0.i64" | "memcpy.p0.p0.i32" => "memcpy",
            "memmove.p0.p0.i64" | "memmove.p0.p0.i32" => "memmove",
            "memset.p0.i64" | "memset.p0.i32" => "memset",
            "hcc.memfill64.p0.i64" => "memfill64",
            "hcc.memfill128.p0.i64" => "memfill128",
            _ => "",
        };
        match base {
            "memfill128" if args.len() == 5 && def.is_none() => {
                if let Some((base, n)) = super::memops::inline_len(name, args) {
                    return self.inline_mem(base, n, args);
                }
                Err("internal error: invalid llvm.hcc.memfill128 call".into())
            }
            "memcpy" | "memmove" | "memset" | "memfill64" if args.len() == 4 && def.is_none() => {
                // M15 / M45: small constant lengths are copied inline at
                // both -O0 and -O1; at -O1 the allocator does not treat
                // them as calls either (`liveness::is_abi_call`).
                if let Some((base, n)) = super::memops::inline_len(name, args) {
                    return self.inline_mem(base, n, args);
                }
                if args[3].2 != Val::Int(0) {
                    // A volatile operation may not call code in this
                    // module (LLVM Language Reference, `llvm.memcpy`),
                    // which may define `memcpy` itself: copy inline.
                    return self.volatile_mem(base, args);
                }
                let leaf = self.save_leaf_for_call()?;
                let mem_places: Vec<Place> =
                    ARG_REGS.iter().take(3).copied().map(Place::Reg).collect();
                self.setup_gp_args(&args[..3], &mem_places)?;
                for ((ty, _, _), reg) in args[..3].iter().zip(ARG_REGS) {
                    let (bytes, _) = width(ty)?;
                    match bytes {
                        // memset's fill byte, as an int.
                        1 => self.extend32(reg, 1, false, false),
                        // An i32 length, zero-extended to size_t.
                        4 => self.ins(&format!("movl {0}, {0}", reg.name(4))),
                        _ => {}
                    }
                }
                self.ins(&format!("call {base}@PLT"));
                self.restore_leaf_for_call(&leaf, None, None);
                Ok(())
            }
            _ => self
                .bit_intrinsic(name, def, args)
                .unwrap_or_else(|| Err(format!("the intrinsic llvm.{name} is not supported"))),
        }
    }
}
