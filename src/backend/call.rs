//! The System V x86-64 calling convention for integer, pointer and
//! aggregate values (docs/BACKEND_DESIGN.md, section 8; psABI 3.2.3 and
//! 3.5.7), milestone M3.
//!
//! hcc has already classified every C argument (`src/abi.rs`), so in the
//! IR each one is an integer or pointer piece, a `byval` pointer to an
//! object passed in memory, or an `sret` pointer to the result buffer.
//! Here the pieces take `%rdi`, `%rsi`, `%rdx`, `%rcx`, `%r8` and `%r9` in
//! order and then 8-byte stack slots; a `byval` object is copied to the
//! stack at its alignment (8 or 16) and uses no register. The stack
//! argument area starts at `%rsp` at the call, which is 16-byte aligned,
//! so the callee finds it at `16(%rbp)`. An `sret` pointer is an ordinary
//! first argument, and the callee returns it in `%rax`. A two-element
//! integer aggregate is returned in `%rax` and `%rdx`.
//!
//! A variadic function saves the six argument registers, and `%xmm0` to
//! `%xmm7` when `%al` is not zero, in its register save area, and
//! `llvm.va_start` fills the `va_list` (`gp_offset`, `fp_offset`,
//! `overflow_arg_area`, `reg_save_area`); hcc writes `va_arg` itself.

use super::bir::*;
use super::frame::is_aggregate;
use super::isel::{symbol, width, Gen, Reg, ARG_REGS};
use super::layout::align_up;

/// Where an argument travels.
#[derive(Clone, Copy)]
enum Place {
    Reg(Reg),
    /// An 8-byte stack slot at this offset in the argument area.
    Stack(u64),
    /// A `byval` copy of this many bytes at this offset.
    Memory(u64, u64),
}

/// The places of the arguments, the size of the stack argument area and
/// the number of registers used.
/// The largest argument area: its size, rounded up to 16 and offset by
/// `INCOMING`, must still fit a signed 32-bit immediate or displacement
/// (`subq`/`addq` around a call, `leaq` in `va_start` and for incoming
/// arguments).
const MAX_ARGS: u64 = ((i32::MAX as u64) & !15) - 32;

fn assign<'t>(
    args: impl Iterator<Item = (&'t Ty, &'t ArgAttrs)>,
) -> Result<(Vec<Place>, u64, usize), String> {
    let mut places = Vec::new();
    let mut stack = 0u64;
    let mut regs = 0;
    for (ty, attrs) in args {
        if let Some(size) = attrs.byval {
            let align = attrs.align.unwrap_or(8).max(8);
            if align > 16 {
                return Err(format!(
                    "a byval argument aligned to {align} bytes is not supported"
                ));
            }
            if size > MAX_ARGS {
                return Err("the stack arguments of this call are too large".into());
            }
            stack = align_up(stack, align);
            places.push(Place::Memory(stack, size));
            // A zero-sized object (a GNU C empty struct, which hcc passes
            // `byval`) still takes one 8-byte slot, as hcc's `va_arg` and
            // LLVM's lowering of the same IR expect. GCC and Clang pass
            // nothing for it; that difference is in hcc's classification,
            // not here (see STATUS.md, M3).
            stack += align_up(size.max(1), 8);
            if stack > MAX_ARGS {
                return Err("the stack arguments of this call are too large".into());
            }
            continue;
        }
        if is_aggregate(ty) {
            return Err("an aggregate argument passed by value is not supported".into());
        }
        width(ty)?;
        if regs < ARG_REGS.len() {
            places.push(Place::Reg(ARG_REGS[regs]));
            regs += 1;
        } else {
            places.push(Place::Stack(stack));
            stack += 8;
            if stack > MAX_ARGS {
                return Err("the stack arguments of this call are too large".into());
            }
        }
    }
    Ok((places, stack, regs))
}

/// The offset of the stack arguments from `%rbp` in the callee: above the
/// saved `%rbp` and the return address.
const INCOMING: i64 = 16;

impl Gen<'_> {
    pub(super) fn prologue(&mut self) -> Result<(), String> {
        self.ins("pushq %rbp");
        self.ins("movq %rsp, %rbp");
        if self.frame.size > 0 {
            let size = self.frame.size;
            self.ins(&format!("subq ${size}, %rsp"));
        }
        let func = self.func;
        let (places, stack, regs) = assign(func.params.iter().map(|p| (&p.ty, &p.attrs)))?;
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
            self.va = Some((8 * regs as u64, INCOMING + stack as i64));
        }
        for (param, place) in func.params.iter().zip(places) {
            let (bytes, is_bool) = width(&param.ty)?;
            let slot = self.slot(param.reg)?;
            match place {
                Place::Reg(reg) => {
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
                Place::Stack(at) => {
                    self.ins(&format!("movq {}(%rbp), %rax", INCOMING + at as i64));
                    if is_bool {
                        self.ins("andb $1, %al");
                    }
                    self.ins(&format!("movq %rax, {slot}(%rbp)"));
                }
                Place::Memory(at, _) => {
                    self.ins(&format!("leaq {}(%rbp), %rax", INCOMING + at as i64));
                    self.ins(&format!("movq %rax, {slot}(%rbp)"));
                }
            }
        }
        Ok(())
    }

    /// The elements of an aggregate returned in registers: at most two,
    /// each an integer or pointer, in `%rax` then `%rdx`.
    fn ret_elements(&self, ty: &Ty) -> Result<Vec<(i64, Ty)>, String> {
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
        let mut out = Vec::new();
        for (field, offset) in fields.iter().zip(offsets) {
            if is_aggregate(field) {
                return Err("returning a nested aggregate is not supported".into());
            }
            width(field)?;
            out.push((offset as i64, field.clone()));
        }
        Ok(out)
    }

    /// Put the return value in place before `leave; ret`.
    pub(super) fn ret(&mut self, value: Option<&(Ty, Val)>) -> Result<(), String> {
        let Some((ty, val)) = value else {
            // A function with an `sret` parameter returns its address.
            if let Some(param) = self.func.params.iter().find(|p| p.attrs.sret.is_some()) {
                let slot = self.slot(param.reg)?;
                self.ins(&format!("movq {slot}(%rbp), %rax"));
            }
            return Ok(());
        };
        if is_aggregate(ty) {
            let elements = self.ret_elements(ty)?;
            match self.agg_base(val)? {
                Some(base) => {
                    for (i, (offset, field)) in elements.iter().enumerate().rev() {
                        self.ins(&format!("leaq {}(%rbp), %rcx", base + offset));
                        self.load_mem(field)?;
                        if i == 1 {
                            self.ins("movq %rax, %r11");
                        }
                    }
                    if elements.len() == 2 {
                        self.ins("movq %r11, %rdx");
                    }
                }
                None => {
                    self.ins("xorl %eax, %eax");
                    self.ins("xorl %edx, %edx");
                }
            }
            return Ok(());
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
        if let Callee::Asm { .. } = callee {
            return Err("inline asm is not supported yet (milestone M5)".into());
        }
        let (places, stack, _) = assign(args.iter().map(|(ty, attrs, _)| (ty, attrs)))?;
        let area = align_up(stack, 16);
        if area > 0 {
            self.ins(&format!("subq ${area}, %rsp"));
        }
        // Stack arguments first: they use %rax, %rcx, %rsi and %rdi.
        for ((ty, attrs, val), place) in args.iter().zip(&places) {
            match *place {
                Place::Stack(at) => {
                    let (bytes, is_bool) = width(ty)?;
                    self.load(ty, val, Reg::Ax)?;
                    if attrs.signext || attrs.zeroext {
                        self.extend32(Reg::Ax, bytes, is_bool, attrs.signext);
                    }
                    self.ins(&format!("movq %rax, {at}(%rsp)"));
                }
                Place::Memory(at, size) => {
                    // `rep movsb` copies %rcx bytes from (%rsi) to (%rdi).
                    self.load(&Ty::Ptr, val, Reg::Si)?;
                    self.ins(&format!("leaq {at}(%rsp), %rdi"));
                    self.ins(&format!("movq ${size}, %rcx"));
                    self.ins("rep movsb");
                }
                Place::Reg(_) => {}
            }
        }
        for ((ty, attrs, val), place) in args.iter().zip(&places) {
            if let Place::Reg(reg) = *place {
                let (bytes, is_bool) = width(ty)?;
                self.load(ty, val, reg)?;
                if attrs.signext || attrs.zeroext {
                    self.extend32(reg, bytes, is_bool, attrs.signext);
                }
            }
        }
        if let Callee::Indirect(target) = callee {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        if sig.is_some_and(|s| s.variadic) {
            // %al: an upper bound on the vector registers used (psABI 3.2.3).
            self.ins("xorl %eax, %eax");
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
        if area > 0 {
            self.ins(&format!("addq ${area}, %rsp"));
        }
        if *ret == Ty::Void {
            return Ok(());
        }
        if is_aggregate(ret) {
            let elements = self.ret_elements(ret)?;
            if let Some(def) = def {
                let base = self.slot(def)?;
                self.ins("movq %rdx, %r11");
                for (i, (offset, field)) in elements.iter().enumerate() {
                    if i == 1 {
                        self.ins("movq %r11, %rax");
                    }
                    self.ins(&format!("leaq {}(%rbp), %rcx", base + offset));
                    self.store_mem(field)?;
                }
            }
            return Ok(());
        }
        let (bytes, is_bool) = width(ret)?;
        if is_bool || ret_attrs.zeroext || ret_attrs.signext {
            // The callee extended the value; mask an i1 anyway.
            if is_bool {
                self.ins("andb $1, %al");
            }
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, bytes);
        }
        Ok(())
    }

    /// `llvm.memcpy`, `llvm.memmove` and `llvm.memset` become calls to
    /// the C library functions of the same name; `llvm.va_start`,
    /// `llvm.va_end` and `llvm.va_copy` work on the `va_list` in place.
    fn intrinsic(
        &mut self,
        name: &str,
        def: Option<VReg>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        match name {
            "va_start" | "va_start.p0" if args.len() == 1 => {
                let (gp, overflow) = self
                    .va
                    .ok_or("llvm.va_start in a function that is not variadic")?;
                let save = self.frame.reg_save.ok_or("no register save area")?;
                self.load(&Ty::Ptr, &args[0].2, Reg::Cx)?;
                self.ins(&format!("movl ${gp}, (%rcx)"));
                // No named floating-point parameters before milestone M4.
                self.ins("movl $48, 4(%rcx)");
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
            _ => "",
        };
        match base {
            "memcpy" | "memmove" | "memset" if args.len() == 4 && def.is_none() => {
                if args[3].2 != Val::Int(0) {
                    return Err(format!(
                        "a volatile llvm.{name} is not supported yet (milestone M5)"
                    ));
                }
                for ((ty, _, val), reg) in args[..3].iter().zip(ARG_REGS) {
                    let (bytes, _) = width(ty)?;
                    self.load(ty, val, reg)?;
                    match bytes {
                        // memset's fill byte, as an int.
                        1 => self.extend32(reg, 1, false, false),
                        // An i32 length, zero-extended to size_t.
                        4 => self.ins(&format!("movl {0}, {0}", reg.name(4))),
                        _ => {}
                    }
                }
                self.ins(&format!("call {base}@PLT"));
                Ok(())
            }
            _ => Err(format!(
                "the intrinsic llvm.{name} is not supported yet (milestone M5)"
            )),
        }
    }
}
