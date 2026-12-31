//! Global variables and constants (docs/BACKEND_DESIGN.md, section 9).
//!
//! Each defined global is placed by what it holds: a constant without
//! relocations in `.rodata`, a constant with addresses in `.data.rel.ro`
//! (the dynamic loader fills them in, then the page becomes read-only), an
//! all-zero variable in `.bss`, and any other variable in `.data`. Its
//! bytes are written with `.byte` and `.zero`, and each address with
//! `.quad sym+addend`, a 64-bit absolute relocation that the static or
//! dynamic linker resolves (psABI section 4.4, `R_X86_64_64`); an address
//! truncated to 4 bytes is `.long` (`R_X86_64_32`, which a position-
//! independent program can only link when the linker can resolve it), and
//! a block address is the block's local label. A thread-local variable
//! goes in `.tdata` or, when zero, `.tbss` (the ELF thread-local storage
//! specification), and a global with a `section` attribute in that
//! section, writable unless every global in it is a constant without
//! addresses (the first `.section` directive fixes a section's flags). A
//! global listed in `llvm.used`, which the linker must keep even if
//! nothing refers to it (LLVM Language Reference), goes in a section of
//! its own, `.data.NAME` and the like, with the `R` flag
//! (`SHF_GNU_RETAIN`), so a `--gc-sections` link keeps it.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::bir::*;
use super::emit::section_name;
use super::isel::symbol;

/// The directives for one global: nothing for an ordinary external
/// declaration, `.weak` for an `extern_weak` one.
/// What the data directives need to know about the rest of the module.
pub struct Context<'a> {
    pub block_labels: &'a HashMap<(String, String), String>,
    /// The flags of each named section: `(writable, retained)`, from all
    /// the functions and globals in it.
    pub sections: &'a HashMap<String, (bool, bool)>,
    /// Symbols in `llvm.used`.
    pub used: &'a HashSet<String>,
}

pub fn global(out: &mut String, global: &Global, ctx: &Context) -> Result<(), String> {
    let block_labels = ctx.block_labels;
    let sym = symbol(&global.name)?;
    let Some(data) = &global.init else {
        if global.linkage == Linkage::ExternWeak {
            let _ = writeln!(out, "\t.weak\t{sym}");
        }
        match global.visibility {
            Visibility::Default => {}
            Visibility::Hidden => {
                let _ = writeln!(out, "\t.hidden\t{sym}");
            }
            Visibility::Protected => {
                let _ = writeln!(out, "\t.protected\t{sym}");
            }
        }
        return Ok(());
    };
    if global.linkage == Linkage::AvailableExternally {
        // Another unit defines it; this copy is only for optimisation.
        return Ok(());
    }
    for reloc in &data.relocs {
        if !matches!(reloc.width, 4 | 8) {
            return Err(format!(
                "@{}: an address stored in {} bytes is not supported",
                global.name, reloc.width
            ));
        }
    }
    let zero = data.relocs.is_empty() && data.bytes.iter().all(|&b| b == 0);
    let section = if let Some(name) = &global.section {
        let (writable, retain) = ctx.sections.get(name).copied().unwrap_or((true, false));
        let flags = format!(
            "a{}{}{}",
            if writable || global.thread_local {
                "w"
            } else {
                ""
            },
            if global.thread_local { "T" } else { "" },
            if retain { "R" } else { "" }
        );
        format!("\t.section\t{},\"{flags}\",@progbits", section_name(name)?)
    } else if ctx.used.contains(&global.name) {
        let (prefix, flags, kind) = if global.thread_local && zero {
            (".tbss", "awTR", "@nobits")
        } else if global.thread_local {
            (".tdata", "awTR", "@progbits")
        } else if global.constant && data.relocs.is_empty() {
            (".rodata", "aR", "@progbits")
        } else if global.constant {
            (".data.rel.ro", "awR", "@progbits")
        } else if zero {
            (".bss", "awR", "@nobits")
        } else {
            (".data", "awR", "@progbits")
        };
        let name = section_name(&format!("{prefix}.{}", global.name))?;
        format!("\t.section\t{name},\"{flags}\",{kind}")
    } else if global.thread_local && zero {
        "\t.section\t.tbss,\"awT\",@nobits".into()
    } else if global.thread_local {
        "\t.section\t.tdata,\"awT\",@progbits".into()
    } else if global.constant && data.relocs.is_empty() {
        "\t.section\t.rodata".into()
    } else if global.constant {
        "\t.section\t.data.rel.ro,\"aw\",@progbits".into()
    } else if zero {
        "\t.bss".into()
    } else {
        "\t.data".into()
    };
    let _ = writeln!(out, "\n{section}");
    match global.linkage {
        Linkage::Internal | Linkage::Private => {}
        Linkage::Weak => {
            let _ = writeln!(out, "\t.weak\t{sym}");
        }
        _ => {
            let _ = writeln!(out, "\t.globl\t{sym}");
        }
    }
    if !matches!(global.linkage, Linkage::Internal | Linkage::Private) {
        match global.visibility {
            Visibility::Default => {}
            Visibility::Hidden => {
                let _ = writeln!(out, "\t.hidden\t{sym}");
            }
            Visibility::Protected => {
                let _ = writeln!(out, "\t.protected\t{sym}");
            }
        }
    }
    let align = global.align.max(1);
    if !align.is_power_of_two() {
        return Err(format!(
            "@{}: alignment {align} is not a power of two",
            global.name
        ));
    }
    if align > 1 {
        let _ = writeln!(out, "\t.p2align\t{}", align.trailing_zeros());
    }
    let kind = if global.thread_local {
        "@tls_object"
    } else {
        "@object"
    };
    let _ = writeln!(out, "\t.type\t{sym}, {kind}");
    let _ = writeln!(out, "\t.size\t{sym}, {}", data.size);
    let _ = writeln!(out, "{sym}:");
    if zero && global.section.is_none() {
        if data.size > 0 {
            let _ = writeln!(out, "\t.zero\t{}", data.size);
        }
        return Ok(());
    }
    contents(out, data, block_labels)
}

/// The bytes of `data`, with its relocations in place.
fn contents(
    out: &mut String,
    data: &Data,
    block_labels: &HashMap<(String, String), String>,
) -> Result<(), String> {
    let mut relocs: Vec<&Reloc> = data.relocs.iter().collect();
    relocs.sort_by_key(|r| r.offset);
    let mut at = 0u64;
    for reloc in relocs {
        let width = u64::from(reloc.width);
        if reloc.offset < at || reloc.offset + width > data.size {
            return Err("overlapping or out-of-range relocations in an initializer".into());
        }
        bytes(out, data, at, reloc.offset);
        let sym = match &reloc.target {
            RelocTarget::Sym(name) => symbol(name)?,
            RelocTarget::Block(func, block) => block_labels
                .get(&(func.clone(), block.clone()))
                .cloned()
                .ok_or_else(|| format!("blockaddress(@{func}, %{block}): no such block"))?,
        };
        let directive = if width == 8 { ".quad" } else { ".long" };
        match reloc.addend {
            0 => writeln!(out, "\t{directive}\t{sym}"),
            a if a > 0 => writeln!(out, "\t{directive}\t{sym}+{a}"),
            a => writeln!(out, "\t{directive}\t{sym}{a}"),
        }
        .map_err(|e| e.to_string())?;
        at = reloc.offset + width;
    }
    bytes(out, data, at, data.size);
    Ok(())
}

/// `.byte` lines for the bytes in `from..to`, with `.zero` for long runs
/// of zeros (and for everything past the stored prefix).
fn bytes(out: &mut String, data: &Data, from: u64, to: u64) {
    let stored = (data.bytes.len() as u64).clamp(from, to);
    let mut at = from;
    let mut line: Vec<u8> = Vec::new();
    let flush = |out: &mut String, line: &mut Vec<u8>| {
        if !line.is_empty() {
            let list: Vec<String> = line.iter().map(|b| b.to_string()).collect();
            let _ = writeln!(out, "\t.byte\t{}", list.join(","));
            line.clear();
        }
    };
    while at < stored {
        let zeros = data.bytes[at as usize..stored as usize]
            .iter()
            .take_while(|&&b| b == 0)
            .count() as u64;
        if zeros >= 16 {
            flush(out, &mut line);
            let _ = writeln!(out, "\t.zero\t{zeros}");
            at += zeros;
            continue;
        }
        line.push(data.byte(at));
        at += 1;
        if line.len() == 16 {
            flush(out, &mut line);
        }
    }
    flush(out, &mut line);
    if to > stored {
        let _ = writeln!(out, "\t.zero\t{}", to - stored);
    }
}
