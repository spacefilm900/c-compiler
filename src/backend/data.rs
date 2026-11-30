//! Global variables and constants (docs/BACKEND_DESIGN.md, section 9).
//!
//! Each defined global is placed by what it holds: a constant without
//! relocations in `.rodata`, a constant with addresses in `.data.rel.ro`
//! (the dynamic loader fills them in, then the page becomes read-only), an
//! all-zero variable in `.bss`, and any other variable in `.data`. Its
//! bytes are written with `.byte` and `.zero`, and each address with
//! `.quad sym+addend`, a 64-bit absolute relocation that the static or
//! dynamic linker resolves (psABI section 4.4, `R_X86_64_64`). Thread-local
//! globals, named sections, block addresses and addresses narrower than 8
//! bytes come with milestone M5.

use std::fmt::Write;

use super::bir::*;
use super::isel::symbol;

/// The directives for one global: nothing for an ordinary external
/// declaration, `.weak` for an `extern_weak` one.
pub fn global(out: &mut String, global: &Global) -> Result<(), String> {
    let sym = symbol(&global.name)?;
    if global.thread_local {
        return Err(format!(
            "thread-local variables (@{}) are not supported yet (milestone M5)",
            global.name
        ));
    }
    if global.section.is_some() {
        return Err(format!(
            "globals in a named section (@{}) are not supported yet (milestone M5)",
            global.name
        ));
    }
    let Some(data) = &global.init else {
        if global.linkage == Linkage::ExternWeak {
            let _ = writeln!(out, "\t.weak\t{sym}");
        }
        return Ok(());
    };
    if global.linkage == Linkage::AvailableExternally {
        // Another unit defines it; this copy is only for optimisation.
        return Ok(());
    }
    for reloc in &data.relocs {
        if reloc.width != 8 {
            return Err(format!(
                "@{}: an address stored in {} bytes is not supported yet (milestone M5)",
                global.name, reloc.width
            ));
        }
        if let RelocTarget::Block(..) = reloc.target {
            return Err(format!(
                "@{}: label addresses (computed goto) are not supported yet (milestone M5)",
                global.name
            ));
        }
    }
    let zero = data.relocs.is_empty() && data.bytes.iter().all(|&b| b == 0);
    let section = if global.constant && data.relocs.is_empty() {
        "\t.section\t.rodata"
    } else if global.constant {
        "\t.section\t.data.rel.ro,\"aw\",@progbits"
    } else if zero {
        "\t.bss"
    } else {
        "\t.data"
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
    let _ = writeln!(out, "\t.type\t{sym}, @object");
    let _ = writeln!(out, "\t.size\t{sym}, {}", data.size);
    let _ = writeln!(out, "{sym}:");
    if zero {
        if data.size > 0 {
            let _ = writeln!(out, "\t.zero\t{}", data.size);
        }
        return Ok(());
    }
    contents(out, data)
}

/// The bytes of `data`, with its relocations in place.
fn contents(out: &mut String, data: &Data) -> Result<(), String> {
    let mut relocs: Vec<&Reloc> = data.relocs.iter().collect();
    relocs.sort_by_key(|r| r.offset);
    let mut at = 0u64;
    for reloc in relocs {
        if reloc.offset < at || reloc.offset + 8 > data.size {
            return Err("overlapping or out-of-range relocations in an initializer".into());
        }
        bytes(out, data, at, reloc.offset);
        let RelocTarget::Sym(name) = &reloc.target else {
            unreachable!("block addresses are rejected above")
        };
        let sym = symbol(name)?;
        match reloc.addend {
            0 => writeln!(out, "\t.quad\t{sym}"),
            a if a > 0 => writeln!(out, "\t.quad\t{sym}+{a}"),
            a => writeln!(out, "\t.quad\t{sym}{a}"),
        }
        .map_err(|e| e.to_string())?;
        at = reloc.offset + 8;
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
