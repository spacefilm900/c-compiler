//! The remaining LLVM intrinsics hcc writes, and GNU basic `asm`
//! (milestone M5, docs/BACKEND_DESIGN.md section 5).
//!
//! Baseline x86-64 has no `lzcnt`, `tzcnt` or `popcnt` (decision 5), so
//! `llvm.ctlz` and `llvm.cttz` use `bsr` and `bsf` (Intel SDM vol. 2),
//! which leave the destination undefined for a zero input; that case is
//! handled with `cmov` and gives the type's width, as the LLVM Language
//! Reference defines when the `is_zero_poison` flag is false.
//! `llvm.ctpop` adds the bits in parallel (the classic bit-slice count of
//! pairs, nibbles and bytes, then one multiply to sum the bytes).
//! `llvm.fabs` clears the sign bit; `llvm.trap` is `ud2` and
//! `llvm.debugtrap` is `int3`.
//!
//! A basic `asm` statement has no operands, so its template is copied into
//! the output (the IR's `$$` is a single `$`). Every value lives in its
//! frame slot between instructions, so clobbered caller-saved registers
//! need nothing; a clobbered callee-saved register (`%rbx`, `%r12` to
//! `%r15`, psABI 3.2.1) is saved around the statement. A clobbered
//! `%rbp` or `%rsp`, under any of its names, is rejected, since the frame
//! is addressed through them. A clobber of an XMM register is rejected
//! only when this function has an SSE home, because those homes are not
//! saved around the statement; at `-O0` there are none, so the clobber is
//! accepted. A clobber that names no register, `cc` or `memory` is also
//! rejected.

use super::bir::*;
use super::isel::{width, Gen, Reg};

/// Whether `name` is a clobber this back end knows: a general-purpose,
/// vector or x87 register by any of its names, or one of `memory`, `cc`
/// and the `dirflag`, `fpsr` and `flags` clobbers hcc adds to every x86
/// `asm` (GCC manual, "Clobbers and Scratch Registers").
fn known_clobber(name: &str) -> bool {
    const GPRS: [&str; 30] = [
        "rax", "eax", "ax", "al", "ah", "rbx", "ebx", "bx", "bl", "bh", "rcx", "ecx", "cx", "cl",
        "ch", "rdx", "edx", "dx", "dl", "dh", "rsi", "esi", "si", "sil", "rdi", "edi", "di", "dil",
        "memory", "cc",
    ];
    let numbered = |prefix: &str, max: u32, suffixes: &[&str]| {
        name.strip_prefix(prefix).is_some_and(|rest| {
            suffixes.iter().any(|s| {
                rest.strip_suffix(s)
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| n <= max && (prefix != "r" || n >= 8))
            })
        })
    };
    GPRS.contains(&name)
        || matches!(name, "dirflag" | "fpsr" | "flags" | "st")
        || numbered("r", 15, &["", "d", "w", "b"])
        || numbered("xmm", 15, &[""])
        || numbered("mm", 7, &[""])
        || numbered("st(", 7, &[")"])
}

/// The callee-saved register a clobber names, by any of its sizes.
fn callee_saved(name: &str) -> Option<&'static str> {
    Some(match name {
        "rbx" | "ebx" | "bx" | "bl" | "bh" => "%rbx",
        "r12" | "r12d" | "r12w" | "r12b" => "%r12",
        "r13" | "r13d" | "r13w" | "r13b" => "%r13",
        "r14" | "r14d" | "r14w" | "r14b" => "%r14",
        "r15" | "r15d" | "r15w" | "r15b" => "%r15",
        _ => return None,
    })
}

impl Gen<'_> {
    pub(super) fn asm(&mut self, template: &[u8], constraints: &str) -> Result<(), String> {
        let mut saved = Vec::new();
        for item in constraints.split(',').filter(|c| !c.is_empty()) {
            let reg = item
                .strip_prefix("~{")
                .and_then(|r| r.strip_suffix('}'))
                .ok_or_else(|| format!("inline asm with the operand constraint '{item}'"))?;
            if matches!(
                reg,
                "rbp" | "ebp" | "bp" | "bpl" | "rsp" | "esp" | "sp" | "spl"
            ) || (reg.starts_with("xmm") && self.alloc.xmm_home.iter().any(Option::is_some))
            {
                return Err(format!("inline asm that clobbers %{reg}"));
            }
            if !known_clobber(reg) {
                return Err(format!("inline asm with the unknown clobber '{reg}'"));
            }
            if let Some(full) = callee_saved(reg) {
                if !saved.contains(&full) {
                    saved.push(full);
                }
            }
        }
        let mut text = Vec::with_capacity(template.len());
        let mut bytes = template.iter().copied().peekable();
        while let Some(b) = bytes.next() {
            if b == b'$' && bytes.next_if_eq(&b'$').is_none() {
                return Err("inline asm with operands".into());
            }
            text.push(b);
        }
        let text =
            String::from_utf8(text).map_err(|_| "an inline asm template that is not UTF-8")?;
        // Keep %rsp 16-byte aligned in case the template calls.
        let pad = saved.len() % 2 == 1;
        for reg in &saved {
            self.ins(&format!("pushq {reg}"));
        }
        if pad {
            self.ins("subq $8, %rsp");
        }
        self.line("#APP");
        for line in text.split('\n') {
            self.ins(line);
        }
        self.line("#NO_APP");
        if pad {
            self.ins("addq $8, %rsp");
        }
        for reg in saved.iter().rev() {
            self.ins(&format!("popq {reg}"));
        }
        Ok(())
    }

    /// The intrinsics of this module; `None` when `name` is not one.
    pub(super) fn bit_intrinsic(
        &mut self,
        name: &str,
        def: Option<VReg>,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Option<Result<(), String>> {
        let (base, ty) = name.split_once('.').unwrap_or((name, ""));
        let result = match (base, args.len()) {
            ("trap", 0) => {
                self.ins("ud2");
                Ok(())
            }
            ("debugtrap", 0) => {
                self.ins("int3");
                Ok(())
            }
            ("ctlz" | "cttz", 2) | ("ctpop" | "bswap", 1) => self.bits(base, ty, def, &args[0]),
            ("fabs", 1) => self.fabs(def, &args[0]),
            ("stacksave", 0) => {
                self.stacksave(def);
                Ok(())
            }
            ("stackrestore", 1) => self.stackrestore(&args[0].2),
            ("frameaddress" | "returnaddress", 1) => {
                self.frame_chain(def, &args[0].2, base == "returnaddress")
            }
            _ => return None,
        };
        Some(result)
    }

    fn bits(
        &mut self,
        base: &str,
        suffix: &str,
        def: Option<VReg>,
        arg: &(Ty, ArgAttrs, Val),
    ) -> Result<(), String> {
        let (ty, _, val) = arg;
        let bits = match ty {
            Ty::Int(b @ (8 | 16 | 32 | 64)) if suffix == format!("i{b}") => *b,
            _ => return Err(format!("llvm.{base}.{suffix} is not supported")),
        };
        if base == "bswap" && bits == 8 {
            return Err("llvm.bswap.i8 is not valid".into());
        }
        let (bytes, _) = width(ty)?;
        self.load(ty, val, Reg::Ax)?;
        self.zero_extend64(ty, Reg::Ax)?;
        match base {
            "ctlz" => {
                // clz = (bits - 1) - index of the highest set bit; a zero
                // input gives index -1, so bits.
                self.ins("movq $-1, %rdx");
                self.ins("bsrq %rax, %rax");
                self.ins("cmovzq %rdx, %rax");
                self.ins(&format!("movq ${}, %rcx", bits - 1));
                self.ins("subq %rax, %rcx");
                self.ins("movq %rcx, %rax");
            }
            "cttz" => {
                self.ins(&format!("movq ${bits}, %rdx"));
                self.ins("bsfq %rax, %rax");
                self.ins("cmovzq %rdx, %rax");
            }
            "ctpop" => {
                for line in [
                    "movq %rax, %rdx",
                    "shrq $1, %rdx",
                    "movabsq $6148914691236517205, %rcx",
                    "andq %rcx, %rdx",
                    "subq %rdx, %rax",
                    "movabsq $3689348814741910323, %rcx",
                    "movq %rax, %rdx",
                    "andq %rcx, %rax",
                    "shrq $2, %rdx",
                    "andq %rcx, %rdx",
                    "addq %rdx, %rax",
                    "movq %rax, %rdx",
                    "shrq $4, %rdx",
                    "addq %rdx, %rax",
                    "movabsq $1085102592571150095, %rcx",
                    "andq %rcx, %rax",
                    "movabsq $72340172838076673, %rcx",
                    "imulq %rcx, %rax",
                    "shrq $56, %rax",
                ] {
                    self.ins(line);
                }
            }
            _ => match bits {
                16 => self.ins("rolw $8, %ax"),
                32 => self.ins("bswapl %eax"),
                _ => self.ins("bswapq %rax"),
            },
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, bytes);
        }
        Ok(())
    }

    fn fabs(&mut self, def: Option<VReg>, arg: &(Ty, ArgAttrs, Val)) -> Result<(), String> {
        let (ty, _, val) = arg;
        match ty {
            Ty::F32 => {
                self.load(ty, val, Reg::Ax)?;
                self.ins("andl $2147483647, %eax");
            }
            Ty::F64 => {
                self.load(ty, val, Reg::Ax)?;
                self.ins("btrq $63, %rax");
            }
            Ty::F80 => {
                // The sign is bit 15 of the high part (Intel SDM vol. 1,
                // 4.2.2).
                self.load2(val, Reg::Ax, Reg::Dx)?;
                self.ins("andl $32767, %edx");
            }
            _ => return Err(format!("llvm.fabs of {ty:?} is not supported")),
        }
        self.store_def_any(def, ty)
    }
}
