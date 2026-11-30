//! Instruction selection for the spill-everything baseline
//! (docs/BACKEND_DESIGN.md, sections 5 to 7).
//!
//! Each BIR operation becomes a short fixed pattern of AT&T-syntax
//! x86-64 instructions: operands are loaded from their stack slots into
//! the scratch registers `%rax`, `%rcx` and `%rdx` (`%r10` and `%r11`
//! for call targets and wide constants), the operation runs at the
//! value's own width, and the result is stored back to its slot. A slot
//! is 8 bytes and holds the value in its low bytes; the bytes above the
//! value's width are unspecified, so every operation reads and writes
//! only the width it needs, and arguments and results the ABI requires
//! extended (`signext`, `zeroext`) are extended explicitly.
//!
//! Milestone M1 covers integer and pointer values of 1, 8, 16, 32 and 64
//! bits: arithmetic, comparisons, conversions, loads and stores, address
//! arithmetic, `select`, `phi`, branches, `switch`, and direct and
//! indirect calls with up to six integer or pointer arguments. Anything
//! else is an error naming the construct, never a guess.

use std::collections::HashSet;
use std::fmt::Write;

use super::bir::*;
use super::frame::{plan, Frame};

/// Registers for the first six integer arguments (psABI 3.2.3).
const ARG_REGS: [Reg; 6] = [Reg::Di, Reg::Si, Reg::Dx, Reg::Cx, Reg::R8, Reg::R9];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reg {
    Ax,
    Cx,
    Dx,
    Si,
    Di,
    R8,
    R9,
    R10,
    R11,
}

impl Reg {
    /// The register's name at `bytes` bytes (1, 2, 4 or 8).
    pub fn name(self, bytes: u32) -> &'static str {
        let names: [&str; 4] = match self {
            Reg::Ax => ["%al", "%ax", "%eax", "%rax"],
            Reg::Cx => ["%cl", "%cx", "%ecx", "%rcx"],
            Reg::Dx => ["%dl", "%dx", "%edx", "%rdx"],
            Reg::Si => ["%sil", "%si", "%esi", "%rsi"],
            Reg::Di => ["%dil", "%di", "%edi", "%rdi"],
            Reg::R8 => ["%r8b", "%r8w", "%r8d", "%r8"],
            Reg::R9 => ["%r9b", "%r9w", "%r9d", "%r9"],
            Reg::R10 => ["%r10b", "%r10w", "%r10d", "%r10"],
            Reg::R11 => ["%r11b", "%r11w", "%r11d", "%r11"],
        };
        match bytes {
            1 => names[0],
            2 => names[1],
            4 => names[2],
            _ => names[3],
        }
    }
}

/// The width in bytes of an integer or pointer value, and whether it is
/// `i1` (kept as 0 or 1 in a byte).
fn width(ty: &Ty) -> Result<(u32, bool), String> {
    match ty {
        Ty::Int(1) => Ok((1, true)),
        Ty::Int(8) => Ok((1, false)),
        Ty::Int(16) => Ok((2, false)),
        Ty::Int(32) => Ok((4, false)),
        Ty::Int(64) | Ty::Ptr => Ok((8, false)),
        Ty::Int(bits) => Err(format!(
            "{bits}-bit integers are not supported yet (milestone M4)"
        )),
        Ty::F32 | Ty::F64 | Ty::F80 | Ty::Vector(..) => {
            Err("floating point is not supported yet (milestone M4)".into())
        }
        Ty::Void => Err("a void value".into()),
        _ => Err("aggregate values are not supported yet (milestone M3)".into()),
    }
}

/// The AT&T size suffix for a width in bytes.
pub fn suffix(bytes: u32) -> char {
    match bytes {
        1 => 'b',
        2 => 'w',
        4 => 'l',
        _ => 'q',
    }
}

/// A constant's bits as a signed value of `bytes` bytes.
fn signed_imm(bits: u128, bytes: u32) -> i64 {
    let shift = 64 - 8 * bytes;
    (((bits as u64) << shift) as i64) >> shift
}

/// Module-wide facts instruction selection needs.
pub struct ModuleInfo {
    /// Symbols defined in this module that cannot be preempted (they may
    /// be addressed `%rip`-relative and called directly).
    pub local: HashSet<String>,
}

/// Assembly-safe spelling of a symbol, or an error. A name with other
/// characters (a UCN identifier such as `compte_\u{e9}tranger`, written in
/// UTF-8) is put in double quotes, which the GNU assembler accepts
/// wherever a symbol may appear.
pub fn symbol(name: &str) -> Result<String, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'$';
    // `.L` names are the assembler's local labels, which this back end
    // uses for blocks (`.LBB0_1`).
    if name.is_empty() || name.starts_with(".L") {
        return Err(format!("the symbol name '{name}' is not supported yet"));
    }
    if !name.as_bytes()[0].is_ascii_digit() && name.bytes().all(plain) {
        return Ok(name.to_string());
    }
    if name
        .bytes()
        .all(|b| b >= 0x80 || (b.is_ascii_graphic() && b != b'"' && b != b'\\'))
    {
        return Ok(format!("\"{name}\""));
    }
    Err(format!("the symbol name '{name}' is not supported yet"))
}

struct Gen<'a> {
    func: &'a Function,
    frame: Frame,
    info: &'a ModuleInfo,
    /// Assembler label prefix for this function's blocks.
    prefix: String,
    out: String,
}

/// The body of one function, from its label to its last instruction.
pub fn function(func: &Function, index: usize, info: &ModuleInfo) -> Result<String, String> {
    if func.variadic {
        return Err("variadic function definitions are not supported yet (milestone M3)".into());
    }
    let mut gen = Gen {
        func,
        frame: plan(func)?,
        info,
        prefix: format!(".LBB{index}_"),
        out: String::new(),
    };
    gen.prologue()?;
    for (b, block) in func.blocks.iter().enumerate() {
        gen.line(&format!("{}{b}:", gen.prefix));
        // Each phi takes the value its predecessor left in its incoming slot.
        for inst in &block.insts {
            if let (Op::Phi { ty, .. }, Some(def)) = (&inst.op, inst.def) {
                let (bytes, _) = width(ty)?;
                let from = gen.frame.phi_in[&def];
                gen.ins(&format!(
                    "mov{} {from}(%rbp), {}",
                    suffix(bytes),
                    Reg::Ax.name(bytes)
                ));
                gen.store_def(def, Reg::Ax, bytes);
            }
        }
        for inst in &block.insts {
            if !matches!(inst.op, Op::Phi { .. }) {
                gen.inst(inst)?;
            }
        }
        gen.term(BlockId(b as u32), &block.term)?;
    }
    Ok(gen.out)
}

impl Gen<'_> {
    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn ins(&mut self, text: &str) {
        let _ = writeln!(self.out, "\t{text}");
    }

    fn slot(&self, reg: VReg) -> Result<i64, String> {
        self.frame.slot[reg.0 as usize].ok_or_else(|| format!("{reg} has no slot"))
    }

    fn prologue(&mut self) -> Result<(), String> {
        self.ins("pushq %rbp");
        self.ins("movq %rsp, %rbp");
        if self.frame.size > 0 {
            let size = self.frame.size;
            self.ins(&format!("subq ${size}, %rsp"));
        }
        if self.func.params.len() > ARG_REGS.len() {
            return Err("more than six parameters are not supported yet (milestone M3)".into());
        }
        for (param, reg) in self.func.params.iter().zip(ARG_REGS) {
            if param.attrs.byval.is_some() || param.attrs.sret.is_some() {
                return Err(
                    "byval and sret parameters are not supported yet (milestone M3)".into(),
                );
            }
            let (bytes, is_bool) = width(&param.ty)?;
            if is_bool {
                // A caller may pass a sign-extended true (0xff).
                self.ins(&format!("andb $1, {}", reg.name(1)));
            }
            let slot = self.slot(param.reg)?;
            self.ins(&format!(
                "mov{} {}, {slot}(%rbp)",
                suffix(bytes),
                reg.name(bytes)
            ));
        }
        Ok(())
    }

    /// Load `val` (of type `ty`) into all 64 bits of `reg`; only the low
    /// `width(ty)` bytes are meaningful.
    fn load(&mut self, ty: &Ty, val: &Val, reg: Reg) -> Result<(), String> {
        let (bytes, _) = width(ty)?;
        let r = reg.name(8);
        match val {
            Val::Reg(v) => {
                let slot = self.slot(*v)?;
                self.ins(&format!("movq {slot}(%rbp), {r}"));
            }
            Val::Int(bits) => {
                let value = signed_imm(*bits, bytes);
                if i32::try_from(value).is_ok() {
                    self.ins(&format!("movq ${value}, {r}"));
                } else {
                    self.ins(&format!("movabsq ${value}, {r}"));
                }
            }
            Val::Null | Val::Undef | Val::Poison | Val::Zero => {
                self.ins(&format!("xorl {0}, {0}", reg.name(4)));
            }
            Val::Sym(name, offset) => {
                let sym = symbol(name)?;
                if self.info.local.contains(name) {
                    self.ins(&format!("leaq {sym}(%rip), {r}"));
                } else {
                    self.ins(&format!("movq {sym}@GOTPCREL(%rip), {r}"));
                }
                self.add_offset(reg, *offset);
            }
            Val::BlockAddr(..) => {
                return Err(
                    "label addresses (computed goto) are not supported yet (milestone M5)".into(),
                )
            }
            Val::Float(_) | Val::FloatPair(..) => {
                return Err("floating point is not supported yet (milestone M4)".into())
            }
        }
        Ok(())
    }

    fn add_offset(&mut self, reg: Reg, offset: i64) {
        let r = reg.name(8);
        if offset == 0 {
        } else if i32::try_from(offset).is_ok() {
            self.ins(&format!("leaq {offset}({r}), {r}"));
        } else {
            self.ins(&format!("movabsq ${offset}, %r11"));
            self.ins(&format!("addq %r11, {r}"));
        }
    }

    fn store_def(&mut self, def: VReg, reg: Reg, bytes: u32) {
        if let Ok(slot) = self.slot(def) {
            self.ins(&format!(
                "mov{} {}, {slot}(%rbp)",
                suffix(bytes),
                reg.name(bytes)
            ));
        }
    }

    /// Sign- or zero-extend the low `bytes` of `reg` to 32 bits (an `i1`
    /// is masked first).
    fn extend32(&mut self, reg: Reg, bytes: u32, is_bool: bool, signed: bool) {
        if is_bool {
            self.ins(&format!("andl $1, {}", reg.name(4)));
            if signed {
                self.ins(&format!("negl {}", reg.name(4)));
            }
            return;
        }
        let op = match (bytes, signed) {
            (1, true) => "movsbl",
            (1, false) => "movzbl",
            (2, true) => "movswl",
            (2, false) => "movzwl",
            _ => return,
        };
        self.ins(&format!("{op} {}, {}", reg.name(bytes), reg.name(4)));
    }

    fn inst(&mut self, inst: &Inst) -> Result<(), String> {
        let def = inst.def;
        match &inst.op {
            Op::Bin { op, ty, a, b } => {
                let (bytes, is_bool) = width(ty)?;
                self.load(ty, a, Reg::Ax)?;
                self.load(ty, b, Reg::Cx)?;
                let result = self.bin(*op, bytes)?;
                if is_bool {
                    self.ins(&format!("andb $1, {}", result.name(1)));
                }
                if let Some(def) = def {
                    self.store_def(def, result, bytes);
                }
            }
            Op::ICmp { pred, ty, a, b } => {
                let (bytes, is_bool) = width(ty)?;
                self.load(ty, a, Reg::Ax)?;
                self.load(ty, b, Reg::Cx)?;
                let cc = condition(pred)?;
                if is_bool && matches!(cc, "l" | "le" | "g" | "ge") {
                    // A signed i1 is 0 or -1.
                    self.ins("negb %al");
                    self.ins("negb %cl");
                }
                let s = suffix(bytes);
                self.ins(&format!(
                    "cmp{s} {}, {}",
                    Reg::Cx.name(bytes),
                    Reg::Ax.name(bytes)
                ));
                self.ins(&format!("set{cc} %al"));
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, 1);
                }
            }
            Op::Cast { op, from, a, to } => {
                self.cast(*op, from, a, to)?;
                if let Some(def) = def {
                    let (bytes, _) = width(to)?;
                    self.store_def(def, Reg::Ax, bytes);
                }
            }
            Op::Load {
                ty, ptr, atomic, ..
            } => {
                if atomic.is_some() {
                    return Err("atomic loads are not supported yet (milestone M5)".into());
                }
                let (bytes, is_bool) = width(ty)?;
                self.load(&Ty::Ptr, ptr, Reg::Cx)?;
                let s = suffix(bytes);
                self.ins(&format!("mov{s} (%rcx), {}", Reg::Ax.name(bytes)));
                if is_bool {
                    self.ins("andb $1, %al");
                }
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, bytes);
                }
            }
            Op::Store {
                ty,
                val,
                ptr,
                atomic,
                ..
            } => {
                if atomic.is_some() {
                    return Err("atomic stores are not supported yet (milestone M5)".into());
                }
                let (bytes, _) = width(ty)?;
                self.load(ty, val, Reg::Ax)?;
                self.load(&Ty::Ptr, ptr, Reg::Cx)?;
                let s = suffix(bytes);
                self.ins(&format!("mov{s} {}, (%rcx)", Reg::Ax.name(bytes)));
            }
            Op::MemZero { ptr, size, .. } => {
                // `rep stosb` stores %al to (%rdi), %rcx times; the direction
                // flag is clear by the ABI (psABI 3.2.1).
                self.load(&Ty::Ptr, ptr, Reg::Di)?;
                self.ins("xorl %eax, %eax");
                self.ins(&format!("movq ${size}, %rcx"));
                self.ins("rep stosb");
            }
            Op::Alloca { .. } => {
                let def = def.ok_or("an alloca without a name")?;
                let at = *self
                    .frame
                    .alloca
                    .get(&def)
                    .ok_or("an alloca without a frame area")?;
                self.ins(&format!("leaq {at}(%rbp), %rax"));
                self.store_def(def, Reg::Ax, 8);
            }
            Op::PtrOff { base, offset } => {
                self.load(&Ty::Ptr, base, Reg::Ax)?;
                self.add_offset(Reg::Ax, *offset);
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, 8);
                }
            }
            Op::PtrIndex {
                base,
                index_ty,
                index,
                scale,
            } => {
                self.load(&Ty::Ptr, base, Reg::Ax)?;
                self.load(index_ty, index, Reg::Cx)?;
                let (bytes, is_bool) = width(index_ty)?;
                if is_bool {
                    self.extend32(Reg::Cx, 1, true, true);
                    self.ins("movslq %ecx, %rcx");
                } else {
                    match bytes {
                        1 => self.ins("movsbq %cl, %rcx"),
                        2 => self.ins("movswq %cx, %rcx"),
                        4 => self.ins("movslq %ecx, %rcx"),
                        _ => {}
                    }
                }
                match *scale {
                    1 | 2 | 4 | 8 => self.ins(&format!("leaq (%rax,%rcx,{scale}), %rax")),
                    s if i32::try_from(s).is_ok() => {
                        self.ins(&format!("imulq ${s}, %rcx, %rcx"));
                        self.ins("addq %rcx, %rax");
                    }
                    s => {
                        self.ins(&format!("movabsq ${s}, %r11"));
                        self.ins("imulq %r11, %rcx");
                        self.ins("addq %rcx, %rax");
                    }
                }
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, 8);
                }
            }
            Op::Select { ty, cond, a, b } => {
                let (bytes, _) = width(ty)?;
                self.load(ty, a, Reg::Ax)?;
                self.load(ty, b, Reg::Cx)?;
                self.load(&Ty::Int(1), cond, Reg::Dx)?;
                self.ins("testb $1, %dl");
                self.ins("cmoveq %rcx, %rax");
                if let Some(def) = def {
                    self.store_def(def, Reg::Ax, bytes);
                }
            }
            Op::Call {
                ret,
                ret_attrs,
                callee,
                sig,
                args,
            } => self.call(def, ret, ret_attrs, callee, sig.as_ref(), args)?,
            Op::Phi { .. } => unreachable!("phis are read at the start of their block"),
            Op::FNeg { .. } | Op::FCmp { .. } => {
                return Err("floating point is not supported yet (milestone M4)".into())
            }
            Op::ExtractValue { .. } | Op::InsertValue { .. } => {
                return Err(
                    "extractvalue and insertvalue are not supported yet (milestone M3)".into(),
                )
            }
            Op::AtomicRmw { .. } | Op::CmpXchg { .. } | Op::Fence { .. } => {
                return Err("atomic operations are not supported yet (milestone M5)".into())
            }
        }
        Ok(())
    }

    /// `%rax op= %rcx` at `bytes` bytes; returns the register holding the
    /// result.
    fn bin(&mut self, op: BinOp, bytes: u32) -> Result<Reg, String> {
        let s = suffix(bytes);
        let (a, c) = (Reg::Ax.name(bytes), Reg::Cx.name(bytes));
        let simple = match op {
            BinOp::Add => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::And => Some("and"),
            BinOp::Or => Some("or"),
            BinOp::Xor => Some("xor"),
            _ => None,
        };
        if let Some(name) = simple {
            self.ins(&format!("{name}{s} {c}, {a}"));
            return Ok(Reg::Ax);
        }
        match op {
            BinOp::Mul => {
                // There is no two-operand 8-bit imul; the low byte of a
                // 32-bit product is the same.
                let b = bytes.max(2);
                let s = suffix(b);
                self.ins(&format!("imul{s} {}, {}", Reg::Cx.name(b), Reg::Ax.name(b)));
                Ok(Reg::Ax)
            }
            BinOp::Shl | BinOp::LShr | BinOp::AShr => {
                let name = match op {
                    BinOp::Shl => "shl",
                    BinOp::LShr => "shr",
                    _ => "sar",
                };
                self.ins(&format!("{name}{s} %cl, {a}"));
                Ok(Reg::Ax)
            }
            BinOp::SDiv | BinOp::SRem | BinOp::UDiv | BinOp::URem => {
                let signed = matches!(op, BinOp::SDiv | BinOp::SRem);
                // 8-bit division is widened to 32 bits (its remainder would
                // land in %ah).
                let b = if bytes == 1 {
                    self.extend32(Reg::Ax, 1, false, signed);
                    self.extend32(Reg::Cx, 1, false, signed);
                    4
                } else {
                    bytes
                };
                let s = suffix(b);
                if signed {
                    self.ins(match b {
                        2 => "cwtd",
                        4 => "cltd",
                        _ => "cqto",
                    });
                    self.ins(&format!("idiv{s} {}", Reg::Cx.name(b)));
                } else {
                    self.ins("xorl %edx, %edx");
                    self.ins(&format!("div{s} {}", Reg::Cx.name(b)));
                }
                Ok(if matches!(op, BinOp::SDiv | BinOp::UDiv) {
                    Reg::Ax
                } else {
                    Reg::Dx
                })
            }
            _ => Err("floating point is not supported yet (milestone M4)".into()),
        }
    }

    /// Leave the converted value in `%rax`.
    fn cast(&mut self, op: CastOp, from: &Ty, a: &Val, to: &Ty) -> Result<(), String> {
        let (fb, from_bool) = width(from)?;
        let (tb, to_bool) = width(to)?;
        self.load(from, a, Reg::Ax)?;
        match op {
            CastOp::Trunc | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast if tb <= fb => {
                if to_bool {
                    self.ins("andb $1, %al");
                }
            }
            CastOp::ZExt | CastOp::PtrToInt | CastOp::IntToPtr | CastOp::Bitcast => {
                self.extend32(Reg::Ax, fb, from_bool, false);
                if tb == 8 && fb <= 4 {
                    // Writing a 32-bit register clears the upper half.
                    self.ins("movl %eax, %eax");
                }
            }
            CastOp::SExt => {
                self.extend32(Reg::Ax, fb, from_bool, true);
                if tb == 8 && fb <= 4 {
                    self.ins("movslq %eax, %rax");
                }
            }
            CastOp::Trunc => return Err("a truncation to a wider type".into()),
            _ => return Err("floating point is not supported yet (milestone M4)".into()),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        def: Option<VReg>,
        ret: &Ty,
        ret_attrs: &ArgAttrs,
        callee: &Callee,
        sig: Option<&FnSig>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        if args.len() > ARG_REGS.len() {
            return Err(
                "calls with more than six arguments are not supported yet (milestone M3)".into(),
            );
        }
        if let Callee::Direct(name) = callee {
            if let Some(intrinsic) = name.strip_prefix("llvm.") {
                return self.intrinsic(intrinsic, def, args);
            }
        }
        if let Callee::Indirect(target) = callee {
            self.load(&Ty::Ptr, target, Reg::R10)?;
        }
        for ((ty, attrs, val), reg) in args.iter().zip(ARG_REGS) {
            if attrs.byval.is_some() || attrs.sret.is_some() {
                return Err("byval and sret arguments are not supported yet (milestone M3)".into());
            }
            let (bytes, is_bool) = width(ty)?;
            self.load(ty, val, reg)?;
            if attrs.signext || attrs.zeroext {
                self.extend32(reg, bytes, is_bool, attrs.signext);
            }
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
            Callee::Indirect(_) => self.ins("call *%r10"),
            Callee::Asm { .. } => {
                return Err("inline asm is not supported yet (milestone M5)".into())
            }
        }
        if *ret != Ty::Void {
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
        }
        Ok(())
    }

    /// `llvm.memcpy`, `llvm.memmove` and `llvm.memset` become calls to
    /// the C library functions of the same name.
    fn intrinsic(
        &mut self,
        name: &str,
        def: Option<VReg>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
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

    /// Copy the values `to`'s phis take on the edge from `from` into their
    /// incoming slots.
    fn edge(&mut self, from: BlockId, to: BlockId) -> Result<(), String> {
        let block = &self.func.blocks[to.0 as usize];
        let mut copies = Vec::new();
        for inst in &block.insts {
            if let (Op::Phi { ty, incoming }, Some(def)) = (&inst.op, inst.def) {
                let val = incoming
                    .iter()
                    .find(|(_, b)| *b == from)
                    .map(|(v, _)| v.clone())
                    .ok_or("a phi without a value for an edge")?;
                copies.push((ty.clone(), val, self.frame.phi_in[&def]));
            }
        }
        for (ty, val, slot) in copies {
            let (bytes, _) = width(&ty)?;
            self.load(&ty, &val, Reg::Ax)?;
            self.ins(&format!(
                "mov{} {}, {slot}(%rbp)",
                suffix(bytes),
                Reg::Ax.name(bytes)
            ));
        }
        Ok(())
    }

    fn jump(&mut self, to: BlockId) {
        let label = format!("{}{}", self.prefix, to.0);
        self.ins(&format!("jmp {label}"));
    }

    fn term(&mut self, here: BlockId, term: &Term) -> Result<(), String> {
        let mut targets = term.successors();
        targets.sort();
        targets.dedup();
        for to in &targets {
            self.edge(here, *to)?;
        }
        match term {
            Term::Ret(value) => {
                if let Some((ty, val)) = value {
                    let (bytes, is_bool) = width(ty)?;
                    self.load(ty, val, Reg::Ax)?;
                    let attrs = &self.func.ret_attrs;
                    if attrs.signext || attrs.zeroext || is_bool {
                        let signed = attrs.signext;
                        self.extend32(Reg::Ax, bytes, is_bool, signed);
                    }
                }
                self.ins("leave");
                self.ins("ret");
            }
            Term::Br(to) => self.jump(*to),
            Term::CondBr(cond, then_to, else_to) => {
                self.load(&Ty::Int(1), cond, Reg::Ax)?;
                self.ins("testb $1, %al");
                let label = format!("{}{}", self.prefix, then_to.0);
                self.ins(&format!("jne {label}"));
                self.jump(*else_to);
            }
            Term::Switch {
                ty,
                val,
                default,
                cases,
            } => {
                let (bytes, _) = width(ty)?;
                self.load(ty, val, Reg::Ax)?;
                let s = suffix(bytes);
                let a = Reg::Ax.name(bytes);
                for (value, to) in cases {
                    let imm = signed_imm(*value, bytes);
                    if i32::try_from(imm).is_ok() {
                        self.ins(&format!("cmp{s} ${imm}, {a}"));
                    } else {
                        self.ins(&format!("movabsq ${imm}, %rcx"));
                        self.ins("cmpq %rcx, %rax");
                    }
                    let label = format!("{}{}", self.prefix, to.0);
                    self.ins(&format!("je {label}"));
                }
                self.jump(*default);
            }
            Term::IndirectBr { .. } => {
                return Err("computed goto is not supported yet (milestone M5)".into())
            }
            Term::Unreachable => self.ins("ud2"),
        }
        Ok(())
    }
}

/// The `setcc` / `jcc` condition for an `icmp` predicate.
fn condition(pred: &str) -> Result<&'static str, String> {
    Ok(match pred {
        "eq" => "e",
        "ne" => "ne",
        "ugt" => "a",
        "uge" => "ae",
        "ult" => "b",
        "ule" => "be",
        "sgt" => "g",
        "sge" => "ge",
        "slt" => "l",
        "sle" => "le",
        other => return Err(format!("unknown icmp predicate '{other}'")),
    })
}
