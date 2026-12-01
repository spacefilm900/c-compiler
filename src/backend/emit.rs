//! Assembly text for a whole module (docs/BACKEND_DESIGN.md, section 12):
//! GNU assembler directives around the functions [`super::isel`] writes.
//!
//! Each function is introduced by `.text`, `.globl` (unless it is
//! internal), `.p2align 4` and `.type f, @function`, and closed by
//! `.size f, .-f`. The file ends with an empty `.note.GNU-stack` section so
//! the program's stack is not made executable. Global variables and
//! string constants follow the functions ([`super::data`]); aliases and
//! constructor tables are milestone M5 and are rejected with a message
//! naming them.

use std::collections::HashSet;
use std::fmt::Write;

use super::bir::*;
use super::data;
use super::isel::{self, symbol, ModuleInfo};

pub fn module(module: &Module) -> Result<String, String> {
    if !module.aliases.is_empty() || !module.ctors.is_empty() || !module.dtors.is_empty() {
        return Err(
            "aliases and constructor or destructor tables are not supported yet (milestone M5)"
                .into(),
        );
    }
    if !module.used.is_empty() {
        return Err("llvm.used is not supported yet (milestone M5)".into());
    }
    let local: HashSet<String> = module
        .funcs
        .iter()
        // Only an internal definition is known to bind here: an external
        // one without `dso_local` (hcc writes none) may be preempted by a
        // shared library, so it is reached through the PLT or the GOT.
        .filter(|f| {
            !f.is_declaration()
                && (matches!(f.linkage, Linkage::Internal | Linkage::Private) || local_copy(f))
        })
        .map(|f| f.name.clone())
        .chain(
            module
                .globals
                .iter()
                .filter(|g| {
                    g.init.is_some() && matches!(g.linkage, Linkage::Internal | Linkage::Private)
                })
                .map(|g| g.name.clone()),
        )
        .collect();
    let info = ModuleInfo {
        local,
        types: module.types.clone(),
    };
    let mut out = String::new();
    if let Some(name) = &module.source_filename {
        let _ = writeln!(out, "\t.file\t{}", quote(name));
    }
    for (index, func) in module.funcs.iter().enumerate() {
        if func.section.is_some() {
            return Err(format!(
                "@{}: functions in a named section are not supported yet (milestone M5)",
                func.name
            ));
        }
        let sym = symbol(&func.name)?;
        if func.is_declaration() {
            if func.linkage == Linkage::ExternWeak {
                let _ = writeln!(out, "\t.weak\t{sym}");
            }
            continue;
        }
        if func.linkage == Linkage::AvailableExternally && !local_copy(func) {
            // Only an inlining hint: another unit defines the function.
            continue;
        }
        let body =
            isel::function(func, index, &info).map_err(|e| format!("@{}: {e}", func.name))?;
        let _ = writeln!(out, "\n\t.text");
        match func.linkage {
            Linkage::Internal | Linkage::Private | Linkage::AvailableExternally => {}
            Linkage::Weak => {
                let _ = writeln!(out, "\t.weak\t{sym}");
            }
            _ => {
                let _ = writeln!(out, "\t.globl\t{sym}");
            }
        }
        let _ = writeln!(out, "\t.p2align\t4");
        let _ = writeln!(out, "\t.type\t{sym}, @function");
        let _ = writeln!(out, "{sym}:");
        out.push_str(&body);
        let _ = writeln!(out, "\t.size\t{sym}, .-{sym}");
    }
    for global in &module.globals {
        data::global(&mut out, global)?;
    }
    let _ = writeln!(out, "\n\t.section\t.note.GNU-stack,\"\",@progbits");
    Ok(out)
}

/// An `available_externally` function that must be inlined
/// (`alwaysinline`, from a C99 `inline` definition with GNU
/// `always_inline`): no other unit need define it, so this back end,
/// which does not inline, emits the body as a local symbol that this
/// unit's calls reach directly, as inlining it everywhere would.
fn local_copy(func: &Function) -> bool {
    func.linkage == Linkage::AvailableExternally && func.attrs.iter().any(|a| a == "alwaysinline")
}

/// A string for the assembler, with octal escapes for anything unusual.
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for b in text.bytes() {
        if b == b'"' || b == b'\\' || !(0x20..0x7f).contains(&b) {
            let _ = write!(out, "\\{b:03o}");
        } else {
            out.push(b as char);
        }
    }
    out.push('"');
    out
}
