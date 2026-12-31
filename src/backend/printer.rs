//! Print BIR back as LLVM IR text (the M0 round trip,
//! docs/BACKEND_DESIGN.md section 12).
//!
//! The output is equivalent to the input but written from BIR alone:
//! every value is a numbered register `%rN`, named struct types are
//! spelled out as literal types, every global is a packed struct of byte
//! arrays and addresses, and address arithmetic is `getelementptr` over
//! `i8` arrays. When Clang compiles this text and the programs still pass,
//! the reader has kept everything the later stages need.

use std::fmt::Write;

use super::bir::*;
use super::layout::{Layout, DATA_LAYOUT};

/// Print a whole module.
pub fn print_module(module: &Module) -> Result<String, String> {
    let printer = Printer {
        layout: Layout::new(&module.types),
    };
    let mut out = String::new();
    if let Some(name) = &module.source_filename {
        let _ = writeln!(out, "source_filename = {}", quote(name.as_bytes()));
    }
    let _ = writeln!(out, "target datalayout = \"{DATA_LAYOUT}\"");
    let _ = writeln!(out, "target triple = \"x86_64-pc-linux-gnu\"\n");
    for global in &module.globals {
        printer.global(&mut out, global)?;
    }
    for alias in &module.aliases {
        let target = if alias.offset == 0 {
            global_name(&alias.target)
        } else {
            format!(
                "getelementptr (i8, ptr {}, i64 {})",
                global_name(&alias.target),
                alias.offset
            )
        };
        let _ = writeln!(
            out,
            "{} = {}{}alias i8, ptr {target}",
            global_name(&alias.name),
            linkage(alias.linkage, false),
            visibility(alias.visibility)
        );
    }
    structors(&mut out, "llvm.global_ctors", &module.ctors);
    structors(&mut out, "llvm.global_dtors", &module.dtors);
    if !module.used.is_empty() {
        let items: Vec<String> = module
            .used
            .iter()
            .map(|name| format!("ptr {}", global_name(name)))
            .collect();
        let _ = writeln!(
            out,
            "@llvm.used = appending global [{} x ptr] [{}], section \"llvm.metadata\"",
            items.len(),
            items.join(", ")
        );
    }
    for func in &module.funcs {
        out.push('\n');
        printer.function(&mut out, func)?;
    }
    Ok(out)
}

fn structors(out: &mut String, name: &str, list: &[Structor]) {
    if list.is_empty() {
        return;
    }
    let items: Vec<String> = list
        .iter()
        .map(|s| {
            format!(
                "{{ i32, ptr, ptr }} {{ i32 {}, ptr {}, ptr null }}",
                s.priority,
                global_name(&s.func)
            )
        })
        .collect();
    let _ = writeln!(
        out,
        "@{name} = appending global [{} x {{ i32, ptr, ptr }}] [{}]",
        items.len(),
        items.join(", ")
    );
}

fn visibility(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Default => "",
        Visibility::Hidden => "hidden ",
        Visibility::Protected => "protected ",
    }
}

fn linkage(linkage: Linkage, declaration: bool) -> &'static str {
    match linkage {
        Linkage::External if declaration => "external ",
        Linkage::External => "",
        Linkage::Internal => "internal ",
        Linkage::Private => "private ",
        Linkage::Weak => "weak ",
        Linkage::ExternWeak => "extern_weak ",
        Linkage::AvailableExternally => "available_externally ",
    }
}

/// Whether `name` can be written without quotes after `@` or `%`.
fn plain_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && !bytes[0].is_ascii_digit()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$' | b'-'))
}

/// A string constant or quoted name, with `\xx` escapes.
fn quote(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for &b in bytes {
        if b == b'"' || b == b'\\' || !(0x20..0x7f).contains(&b) {
            let _ = write!(out, "\\{b:02X}");
        } else {
            out.push(b as char);
        }
    }
    out.push('"');
    out
}

fn global_name(name: &str) -> String {
    if plain_name(name) {
        format!("@{name}")
    } else {
        format!("@{}", quote(name.as_bytes()))
    }
}

fn label(name: &str) -> String {
    if plain_name(name) {
        format!("%{name}")
    } else {
        format!("%{}", quote(name.as_bytes()))
    }
}

fn ordering(ordering: Ordering) -> &'static str {
    match ordering {
        Ordering::Monotonic => "monotonic",
        Ordering::Acquire => "acquire",
        Ordering::Release => "release",
        Ordering::AcqRel => "acq_rel",
        Ordering::SeqCst => "seq_cst",
    }
}

fn bin_name(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::SDiv => "sdiv",
        BinOp::UDiv => "udiv",
        BinOp::SRem => "srem",
        BinOp::URem => "urem",
        BinOp::Shl => "shl",
        BinOp::LShr => "lshr",
        BinOp::AShr => "ashr",
        BinOp::And => "and",
        BinOp::Or => "or",
        BinOp::Xor => "xor",
        BinOp::FAdd => "fadd",
        BinOp::FSub => "fsub",
        BinOp::FMul => "fmul",
        BinOp::FDiv => "fdiv",
        BinOp::FRem => "frem",
    }
}

fn cast_name(op: CastOp) -> &'static str {
    match op {
        CastOp::Trunc => "trunc",
        CastOp::ZExt => "zext",
        CastOp::SExt => "sext",
        CastOp::FpTrunc => "fptrunc",
        CastOp::FpExt => "fpext",
        CastOp::FpToUi => "fptoui",
        CastOp::FpToSi => "fptosi",
        CastOp::UiToFp => "uitofp",
        CastOp::SiToFp => "sitofp",
        CastOp::PtrToInt => "ptrtoint",
        CastOp::IntToPtr => "inttoptr",
        CastOp::Bitcast => "bitcast",
    }
}

fn rmw_name(op: RmwOp) -> &'static str {
    match op {
        RmwOp::Xchg => "xchg",
        RmwOp::Add => "add",
        RmwOp::Sub => "sub",
        RmwOp::And => "and",
        RmwOp::Nand => "nand",
        RmwOp::Or => "or",
        RmwOp::Xor => "xor",
        RmwOp::Max => "max",
        RmwOp::Min => "min",
        RmwOp::UMax => "umax",
        RmwOp::UMin => "umin",
    }
}

/// An `f32` bit pattern as the exact `double` hex form LLVM uses for
/// `float` constants.
fn f32_hex(bits: u32) -> String {
    format!("0x{:016X}", (f32::from_bits(bits) as f64).to_bits())
}

fn attrs(attrs: &ArgAttrs) -> String {
    let mut out = String::new();
    if attrs.signext {
        out.push_str(" signext");
    }
    if attrs.zeroext {
        out.push_str(" zeroext");
    }
    if let Some(size) = attrs.sret {
        let _ = write!(out, " sret([{size} x i8])");
    }
    if let Some(size) = attrs.byval {
        let _ = write!(out, " byval([{size} x i8])");
    }
    if let Some(align) = attrs.align {
        let _ = write!(out, " align {align}");
    }
    out
}

struct Printer<'a> {
    layout: Layout<'a>,
}

impl Printer<'_> {
    fn ty(&self, ty: &Ty) -> Result<String, String> {
        Ok(match ty {
            Ty::Void => "void".into(),
            Ty::Int(bits) => format!("i{bits}"),
            Ty::Ptr => "ptr".into(),
            Ty::F32 => "float".into(),
            Ty::F64 => "double".into(),
            Ty::F80 => "x86_fp80".into(),
            Ty::Vector(len, elem) => format!("<{len} x {}>", self.ty(elem)?),
            Ty::Array(len, elem) => format!("[{len} x {}]", self.ty(elem)?),
            Ty::Struct(fields, packed) => {
                let fields = fields
                    .iter()
                    .map(|field| self.ty(field))
                    .collect::<Result<Vec<_>, _>>()?;
                let body = if fields.is_empty() {
                    "{}".to_string()
                } else {
                    format!("{{ {} }}", fields.join(", "))
                };
                if *packed {
                    format!("<{body}>")
                } else {
                    body
                }
            }
            Ty::Named(_) => self.ty(&self.layout.literal(ty)?)?,
        })
    }

    fn val(&self, ty: &Ty, val: &Val) -> Result<String, String> {
        Ok(match val {
            Val::Reg(reg) => reg.to_string(),
            Val::Int(bits) => match ty {
                Ty::Int(1) => if *bits & 1 == 1 { "true" } else { "false" }.into(),
                Ty::Int(width) => signed(*bits, *width),
                _ => return Err(format!("integer constant of type {ty:?}")),
            },
            Val::Float(bits) => match ty {
                Ty::F32 => f32_hex(*bits as u32),
                Ty::F64 => format!("0x{:016X}", *bits as u64),
                Ty::F80 => format!("0xK{:020X}", *bits & ((1u128 << 80) - 1)),
                _ => return Err(format!("floating constant of type {ty:?}")),
            },
            Val::FloatPair(a, b) => format!("<float {}, float {}>", f32_hex(*a), f32_hex(*b)),
            Val::Null => "null".into(),
            Val::Undef => "undef".into(),
            Val::Poison => "poison".into(),
            Val::Zero => "zeroinitializer".into(),
            Val::Sym(name, 0) => global_name(name),
            Val::Sym(name, offset) => {
                format!(
                    "getelementptr (i8, ptr {}, i64 {offset})",
                    global_name(name)
                )
            }
            Val::BlockAddr(func, block) => {
                format!("blockaddress({}, {})", global_name(func), label(block))
            }
        })
    }

    fn typed(&self, ty: &Ty, val: &Val) -> Result<String, String> {
        Ok(format!("{} {}", self.ty(ty)?, self.val(ty, val)?))
    }

    fn global(&self, out: &mut String, global: &Global) -> Result<(), String> {
        let mut line = format!(
            "{} = {}{}",
            global_name(&global.name),
            linkage(global.linkage, global.init.is_none()),
            visibility(global.visibility)
        );
        if global.thread_local {
            line.push_str("thread_local ");
        }
        if global.unnamed_addr {
            line.push_str("unnamed_addr ");
        }
        line.push_str(if global.constant {
            "constant "
        } else {
            "global "
        });
        match &global.init {
            None => {
                let _ = write!(line, "[{} x i8]", global.size);
            }
            Some(data) => line.push_str(&self.data(data)?),
        }
        if let Some(section) = &global.section {
            let _ = write!(line, ", section {}", quote(section.as_bytes()));
        }
        let _ = writeln!(out, "{line}, align {}", global.align);
        Ok(())
    }

    /// Initialized data as a packed struct of byte runs and addresses.
    fn data(&self, data: &Data) -> Result<String, String> {
        if data.relocs.is_empty() && data.bytes.iter().all(|b| *b == 0) {
            return Ok(format!("[{} x i8] zeroinitializer", data.size));
        }
        if data.relocs.is_empty() && data.bytes.len() as u64 == data.size {
            return Ok(format!("[{} x i8] c{}", data.size, quote(&data.bytes)));
        }
        let mut relocs: Vec<&Reloc> = data.relocs.iter().collect();
        relocs.sort_by_key(|r| r.offset);
        let mut types = Vec::new();
        let mut values = Vec::new();
        let mut at = 0u64;
        // Bytes `from..to`: the stored part as a string, the zero tail
        // past the stored prefix as `zeroinitializer`.
        let bytes = |from: u64, to: u64, types: &mut Vec<String>, values: &mut Vec<String>| {
            let stored = (data.bytes.len() as u64).clamp(from, to.max(from));
            if stored > from {
                let run = &data.bytes[from as usize..stored as usize];
                let ty = format!("[{} x i8]", run.len());
                values.push(if run.iter().all(|b| *b == 0) {
                    format!("{ty} zeroinitializer")
                } else {
                    format!("{ty} c{}", quote(run))
                });
                types.push(ty);
            }
            if to > stored {
                let ty = format!("[{} x i8]", to - stored);
                values.push(format!("{ty} zeroinitializer"));
                types.push(ty);
            }
        };
        for reloc in relocs {
            if reloc.offset < at {
                return Err("overlapping relocations in a global".into());
            }
            bytes(at, reloc.offset, &mut types, &mut values);
            let address = match &reloc.target {
                RelocTarget::Sym(name) => {
                    self.val(&Ty::Ptr, &Val::Sym(name.clone(), reloc.addend))?
                }
                RelocTarget::Block(func, block) => {
                    let address =
                        self.val(&Ty::Ptr, &Val::BlockAddr(func.clone(), block.clone()))?;
                    if reloc.addend == 0 {
                        address
                    } else {
                        format!("getelementptr (i8, ptr {address}, i64 {})", reloc.addend)
                    }
                }
            };
            if reloc.width == 8 {
                types.push("ptr".into());
                values.push(format!("ptr {address}"));
            } else {
                let ty = format!("i{}", reloc.width as u32 * 8);
                values.push(format!("{ty} ptrtoint (ptr {address} to {ty})"));
                types.push(ty);
            }
            at = reloc.offset + reloc.width as u64;
        }
        bytes(at, data.size, &mut types, &mut values);
        Ok(format!(
            "<{{ {} }}> <{{ {} }}>",
            types.join(", "),
            values.join(", ")
        ))
    }

    fn function(&self, out: &mut String, func: &Function) -> Result<(), String> {
        let declaration = func.is_declaration();
        let mut params = Vec::new();
        for param in &func.params {
            let mut text = format!("{}{}", self.ty(&param.ty)?, attrs(&param.attrs));
            if !declaration {
                let _ = write!(text, " {}", param.reg);
            }
            params.push(text);
        }
        if func.variadic {
            params.push("...".into());
        }
        let mut line = String::from(if declaration { "declare " } else { "define " });
        if !(declaration && func.linkage == Linkage::External) {
            line.push_str(linkage(func.linkage, false));
        }
        line.push_str(visibility(func.visibility));
        let ret_attrs = attrs(&func.ret_attrs);
        if !ret_attrs.is_empty() {
            line.push_str(&ret_attrs[1..]);
            line.push(' ');
        }
        let _ = write!(
            line,
            "{} {}({})",
            self.ty(&func.ret)?,
            global_name(&func.name),
            params.join(", ")
        );
        for attr in &func.attrs {
            let _ = write!(line, " {attr}");
        }
        if let Some(section) = &func.section {
            let _ = write!(line, " section {}", quote(section.as_bytes()));
        }
        if declaration {
            let _ = writeln!(out, "{line}");
            return Ok(());
        }
        let _ = writeln!(out, "{line} {{");
        for (index, block) in func.blocks.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            let name = label(&block.name);
            let _ = writeln!(out, "{}:", &name[1..]);
            for inst in &block.insts {
                let text = self.inst(func, inst)?;
                match inst.def {
                    Some(reg) => {
                        let _ = writeln!(out, "  {reg} = {text}");
                    }
                    None => {
                        let _ = writeln!(out, "  {text}");
                    }
                }
            }
            let _ = writeln!(out, "  {}", self.term(func, &block.term)?);
        }
        out.push_str("}\n");
        Ok(())
    }

    fn block_ref(&self, func: &Function, id: BlockId) -> String {
        label(&func.blocks[id.0 as usize].name)
    }

    fn term(&self, func: &Function, term: &Term) -> Result<String, String> {
        Ok(match term {
            Term::Ret(None) => "ret void".into(),
            Term::Ret(Some((ty, val))) => format!("ret {}", self.typed(ty, val)?),
            Term::Br(to) => format!("br label {}", self.block_ref(func, *to)),
            Term::CondBr(cond, a, b) => format!(
                "br {}, label {}, label {}",
                self.typed(&Ty::Int(1), cond)?,
                self.block_ref(func, *a),
                self.block_ref(func, *b)
            ),
            Term::Switch {
                ty,
                val,
                default,
                cases,
            } => {
                let mut text = format!(
                    "switch {}, label {} [",
                    self.typed(ty, val)?,
                    self.block_ref(func, *default)
                );
                for (value, to) in cases {
                    let _ = write!(
                        text,
                        " {}, label {}",
                        self.typed(ty, &Val::Int(*value))?,
                        self.block_ref(func, *to)
                    );
                }
                text.push_str(" ]");
                text
            }
            Term::IndirectBr { addr, dests } => {
                let dests: Vec<String> = dests
                    .iter()
                    .map(|d| format!("label {}", self.block_ref(func, *d)))
                    .collect();
                format!(
                    "indirectbr {}, [{}]",
                    self.typed(&Ty::Ptr, addr)?,
                    dests.join(", ")
                )
            }
            Term::Unreachable => "unreachable".into(),
        })
    }

    fn inst(&self, func: &Function, inst: &Inst) -> Result<String, String> {
        let vol = |v: bool| if v { "volatile " } else { "" };
        Ok(match &inst.op {
            Op::Bin { op, ty, a, b } => format!(
                "{} {}, {}",
                bin_name(*op),
                self.typed(ty, a)?,
                self.val(ty, b)?
            ),
            Op::FNeg { ty, a } => format!("fneg {}", self.typed(ty, a)?),
            Op::ICmp { pred, ty, a, b } => {
                format!("icmp {pred} {}, {}", self.typed(ty, a)?, self.val(ty, b)?)
            }
            Op::FCmp { pred, ty, a, b } => {
                format!("fcmp {pred} {}, {}", self.typed(ty, a)?, self.val(ty, b)?)
            }
            Op::Cast { op, from, a, to } => format!(
                "{} {} to {}",
                cast_name(*op),
                self.typed(from, a)?,
                self.ty(to)?
            ),
            Op::Load {
                ty,
                ptr,
                align,
                volatile,
                atomic,
            } => match atomic {
                None => format!(
                    "load {}{}, {}, align {align}",
                    vol(*volatile),
                    self.ty(ty)?,
                    self.typed(&Ty::Ptr, ptr)?
                ),
                Some(ord) => format!(
                    "load atomic {}{}, {} {}, align {align}",
                    vol(*volatile),
                    self.ty(ty)?,
                    self.typed(&Ty::Ptr, ptr)?,
                    ordering(*ord)
                ),
            },
            Op::Store {
                ty,
                val,
                ptr,
                align,
                volatile,
                atomic,
            } => match atomic {
                None => format!(
                    "store {}{}, {}, align {align}",
                    vol(*volatile),
                    self.typed(ty, val)?,
                    self.typed(&Ty::Ptr, ptr)?
                ),
                Some(ord) => format!(
                    "store atomic {}{}, {} {}, align {align}",
                    vol(*volatile),
                    self.typed(ty, val)?,
                    self.typed(&Ty::Ptr, ptr)?,
                    ordering(*ord)
                ),
            },
            Op::MemZero {
                ptr,
                size,
                align,
                volatile,
            } => format!(
                "store {}[{size} x i8] zeroinitializer, {}, align {align}",
                vol(*volatile),
                self.typed(&Ty::Ptr, ptr)?
            ),
            Op::Alloca { size, count, align } => match count {
                None => format!("alloca [{size} x i8], align {align}"),
                Some((ty, val)) => {
                    format!(
                        "alloca [{size} x i8], {}, align {align}",
                        self.typed(ty, val)?
                    )
                }
            },
            Op::PtrOff { base, offset } => format!(
                "getelementptr i8, {}, i64 {offset}",
                self.typed(&Ty::Ptr, base)?
            ),
            Op::PtrIndex {
                base,
                index_ty,
                index,
                scale,
            } => format!(
                "getelementptr [{scale} x i8], {}, {}",
                self.typed(&Ty::Ptr, base)?,
                self.typed(index_ty, index)?
            ),
            Op::Phi { ty, incoming } => {
                let items = incoming
                    .iter()
                    .map(|(val, block)| {
                        Ok(format!(
                            "[ {}, {} ]",
                            self.val(ty, val)?,
                            self.block_ref(func, *block)
                        ))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                format!("phi {} {}", self.ty(ty)?, items.join(", "))
            }
            Op::Select { ty, cond, a, b } => format!(
                "select {}, {}, {}",
                self.typed(&Ty::Int(1), cond)?,
                self.typed(ty, a)?,
                self.typed(ty, b)?
            ),
            Op::Call {
                ret,
                ret_attrs,
                callee,
                sig,
                args,
            } => {
                let mut text = format!("call{} {}", attrs(ret_attrs), self.ty(ret)?);
                if let Some(sig) = sig {
                    let mut params = sig
                        .params
                        .iter()
                        .map(|p| self.ty(p))
                        .collect::<Result<Vec<_>, _>>()?;
                    if sig.variadic {
                        params.push("...".into());
                    }
                    let _ = write!(text, " ({})", params.join(", "));
                }
                match callee {
                    Callee::Direct(name) => {
                        let _ = write!(text, " {}", global_name(name));
                    }
                    Callee::Indirect(val) => {
                        let _ = write!(text, " {}", self.val(&Ty::Ptr, val)?);
                    }
                    Callee::Asm {
                        template,
                        constraints,
                    } => {
                        let _ = write!(
                            text,
                            " asm sideeffect {}, {}",
                            quote(template),
                            quote(constraints.as_bytes())
                        );
                    }
                }
                let args = args
                    .iter()
                    .map(|(ty, attr, val)| {
                        Ok(format!(
                            "{}{} {}",
                            self.ty(ty)?,
                            attrs(attr),
                            self.val(ty, val)?
                        ))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                let _ = write!(text, "({})", args.join(", "));
                text
            }
            Op::ExtractValue { agg_ty, agg, index } => {
                format!("extractvalue {}, {index}", self.typed(agg_ty, agg)?)
            }
            Op::InsertValue {
                agg_ty,
                agg,
                val_ty,
                val,
                index,
            } => format!(
                "insertvalue {}, {}, {index}",
                self.typed(agg_ty, agg)?,
                self.typed(val_ty, val)?
            ),
            Op::AtomicRmw {
                op,
                ty,
                ptr,
                val,
                ordering: ord,
                volatile,
            } => format!(
                "atomicrmw {}{} {}, {} {}",
                vol(*volatile),
                rmw_name(*op),
                self.typed(&Ty::Ptr, ptr)?,
                self.typed(ty, val)?,
                ordering(*ord)
            ),
            Op::CmpXchg {
                ty,
                ptr,
                expected,
                new,
                success,
                failure,
                weak,
                volatile,
            } => format!(
                "cmpxchg {}{}{}, {}, {} {} {}",
                if *weak { "weak " } else { "" },
                vol(*volatile),
                self.typed(&Ty::Ptr, ptr)?,
                self.typed(ty, expected)?,
                self.typed(ty, new)?,
                ordering(*success),
                ordering(*failure)
            ),
            Op::Fence {
                ordering: ord,
                single_thread,
            } => format!(
                "fence {}{}",
                if *single_thread {
                    "syncscope(\"singlethread\") "
                } else {
                    ""
                },
                ordering(*ord)
            ),
        })
    }
}

/// The low `width` bits of `bits` as a signed decimal.
fn signed(bits: u128, width: u32) -> String {
    if width >= 128 {
        // i128, and i256 constants kept as sign-extended 128-bit values.
        return (bits as i128).to_string();
    }
    let value = bits & ((1u128 << width) - 1);
    if (value >> (width - 1)) & 1 == 1 {
        (value as i128 - (1i128 << width)).to_string()
    } else {
        value.to_string()
    }
}
