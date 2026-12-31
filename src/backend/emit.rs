//! Assembly text for a whole module (docs/BACKEND_DESIGN.md, section 12):
//! GNU assembler directives around the functions [`super::isel`] writes.
//!
//! Each function is introduced by `.text`, `.globl` (unless it is
//! internal), `.p2align 4` and `.type f, @function`, and closed by
//! `.size f, .-f`. The file ends with an empty `.note.GNU-stack` section so
//! the program's stack is not made executable. Global variables and
//! string constants follow the functions ([`super::data`]), then aliases
//! (`.set`) and the constructor and destructor tables (`.init_array` and
//! `.fini_array`, with the priority in the section name as the GNU linker
//! sorts them). A function with a `section` attribute goes in that
//! section. A function in `llvm.used` goes in a retained section of its
//! own (`.text.NAME`, flag `R`), as do such globals ([`super::data`]), so
//! a `--gc-sections` link keeps them; this back end itself drops nothing.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::bir::*;
use super::data;
use super::isel::{self, symbol, ModuleInfo};
use super::opt::Passes;

/// The assembly for `module`. `passes` decides the code generation
/// switches: `fall_through` is always enabled (M45), homes in registers
/// with `regalloc`.
pub fn module(module: &Module, passes: Passes) -> Result<String, String> {
    let fall_through = true;
    let local = local_symbols_with(module, passes.rip_global_o2 && passes.rip_global_executable);
    let thread_locals = thread_local_symbols(module);
    let mut block_labels = HashMap::new();
    for (index, func) in module.funcs.iter().enumerate() {
        for (b, block) in func.blocks.iter().enumerate() {
            block_labels.insert(
                (func.name.clone(), block.name.clone()),
                format!(".LBB{index}_{b}"),
            );
        }
    }
    let used: HashSet<String> = module.used.iter().cloned().collect();
    let sections = section_flags(module, &used)?;
    let split = split_candidates(module, &used);
    let info = ModuleInfo {
        local,
        types: module.types.clone(),
        thread_locals,
        data_block_labels: module
            .globals
            .iter()
            .filter_map(|g| g.init.as_ref())
            .flat_map(|d| d.relocs.iter())
            .filter_map(|r| match &r.target {
                RelocTarget::Block(f, b) => block_labels.get(&(f.clone(), b.clone())).cloned(),
                RelocTarget::Sym(_) => None,
            })
            .collect(),
        block_labels,
        fall_through,
        regalloc: passes.regalloc,
        regalloc_o2: passes.regalloc_o2,
        base_hoist_o2: passes.base_hoist_o2,
        hoist_addr_pin_o2: passes.hoist_addr_pin_o2,
        leaf_frame_o2: passes.leaf_frame_o2,
        short_temp_hint_o2: passes.short_temp_hint_o2,
        use_def_slots_o2: passes.use_def_slots_o2,
        layout: passes.layout,
        tailcall: passes.tailcall,
        addr_fold_o2: passes.addr_fold_o2,
        addr_chain_o2: passes.addr_chain_o2,
        mem_alu_o2: passes.mem_alu_o2,
        known_bits_o2: passes.known_bits_o2,
        lea_fold_labels_o2: passes.lea_fold_labels_o2,
        lea_fold_multi_o2: passes.lea_fold_multi_o2,
        ret_copy_sink_o2: passes.ret_copy_sink_o2,
        commute_copy_o2: passes.commute_copy_o2,
        cmov_o2: passes.cmov_o2,
        noreturn: module
            .funcs
            .iter()
            .filter(|f| f.attrs.iter().any(|a| a == "noreturn"))
            .map(|f| f.name.clone())
            .collect(),
        split,
    };
    let mut out = String::new();
    if let Some(name) = &module.source_filename {
        let _ = writeln!(out, "\t.file\t{}", quote(name));
    }
    for (index, func) in module.funcs.iter().enumerate() {
        let sym = symbol(&func.name)?;
        if func.is_declaration() {
            if func.linkage == Linkage::ExternWeak {
                let _ = writeln!(out, "\t.weak\t{sym}");
            }
            match func.visibility {
                Visibility::Default => {}
                Visibility::Hidden => {
                    let _ = writeln!(out, "\t.hidden\t{sym}");
                }
                Visibility::Protected => {
                    let _ = writeln!(out, "\t.protected\t{sym}");
                }
            }
            continue;
        }
        if func.linkage == Linkage::AvailableExternally && !local_copy(func) {
            // Only an inlining hint: another unit defines the function.
            continue;
        }
        let body =
            isel::function(func, index, &info).map_err(|e| format!("@{}: {e}", func.name))?;
        match &func.section {
            Some(name) => {
                let retain = sections.get(name).is_some_and(|&(_, r)| r);
                let flags = if retain { "axR" } else { "ax" };
                let _ = writeln!(
                    out,
                    "\n\t.section\t{},\"{flags}\",@progbits",
                    section_name(name)?
                );
            }
            None if used.contains(&func.name) => {
                let name = section_name(&format!(".text.{}", func.name))?;
                let _ = writeln!(out, "\n\t.section\t{name},\"axR\",@progbits");
            }
            None => {
                let _ = writeln!(out, "\n\t.text");
            }
        }
        match func.linkage {
            Linkage::Internal | Linkage::Private | Linkage::AvailableExternally => {}
            Linkage::Weak => {
                let _ = writeln!(out, "\t.weak\t{sym}");
            }
            _ => {
                let _ = writeln!(out, "\t.globl\t{sym}");
            }
        }
        if !matches!(
            func.linkage,
            Linkage::Internal | Linkage::Private | Linkage::AvailableExternally
        ) {
            match func.visibility {
                Visibility::Default => {}
                Visibility::Hidden => {
                    let _ = writeln!(out, "\t.hidden\t{sym}");
                }
                Visibility::Protected => {
                    let _ = writeln!(out, "\t.protected\t{sym}");
                }
            }
        }
        let _ = writeln!(out, "\t.p2align\t4");
        let _ = writeln!(out, "\t.type\t{sym}, @function");
        let _ = writeln!(out, "{sym}:");
        out.push_str(&body);
        let _ = writeln!(out, "\t.size\t{sym}, .-{sym}");
    }
    let ctx = data::Context {
        block_labels: &info.block_labels,
        sections: &sections,
        used: &used,
    };
    for global in &module.globals {
        data::global(&mut out, global, &ctx)?;
    }
    for alias in &module.aliases {
        alias_directives(&mut out, module, alias)?;
    }
    for (list, section, kind) in [
        (&module.ctors, ".init_array", "@init_array"),
        (&module.dtors, ".fini_array", "@fini_array"),
    ] {
        for entry in list {
            let name = if entry.priority == 65535 {
                section.to_string()
            } else {
                let priority = u16::try_from(entry.priority)
                    .map_err(|_| format!("a constructor priority of {}", entry.priority))?;
                format!("{section}.{priority:05}")
            };
            let _ = writeln!(out, "\n\t.section\t{name},\"aw\",{kind}");
            let _ = writeln!(out, "\t.p2align\t3");
            let _ = writeln!(out, "\t.quad\t{}", symbol(&entry.func)?);
        }
    }
    let _ = writeln!(out, "\n\t.section\t.note.GNU-stack,\"\",@progbits");
    Ok(out)
}

/// M31: the functions whose cold blocks may move to `.text.unlikely`:
/// those in the plain `.text` section (not in a named section, and not in
/// `llvm.used`, which gets a retained section of its own), and none in a
/// module that puts a global in `.text.unlikely`. Each maps to
/// the local symbol `NAME.cold` that labels its cold part for profilers
/// and debuggers, or to `None` when that name is taken in the module or
/// would need quoting (the cold part is then unnamed).
fn split_candidates(module: &Module, used: &HashSet<String>) -> HashMap<String, Option<String>> {
    // A global placed in `.text.unlikely` itself would give that section
    // other flags than the code's `"ax"` (the assembler keeps the first
    // flags it sees), so such a module is not split at all.
    if module
        .globals
        .iter()
        .any(|g| g.section.as_deref() == Some(".text.unlikely"))
    {
        return HashMap::new();
    }
    let names: HashSet<&str> = module
        .funcs
        .iter()
        .map(|f| f.name.as_str())
        .chain(module.globals.iter().map(|g| g.name.as_str()))
        .chain(module.aliases.iter().map(|a| a.name.as_str()))
        .collect();
    module
        .funcs
        .iter()
        .filter(|f| !f.is_declaration() && f.section.is_none() && !used.contains(&f.name))
        .map(|f| {
            let cold = format!("{}.cold", f.name);
            let sym = (!names.contains(cold.as_str()))
                .then(|| symbol(&cold).ok().filter(|s| *s == cold))
                .flatten();
            (f.name.clone(), sym)
        })
        .collect()
}

/// An `available_externally` function that must be inlined
/// (`alwaysinline`, from a C99 `inline` definition with GNU
/// `always_inline`): no other unit need define it. Sites the inliner
/// does not take still need a body in this unit, so the function is
/// emitted as a local symbol that those calls reach directly.
/// Symbols known to bind in this module: internal definitions (and
/// `available_externally` `alwaysinline` copies), reached `%rip`-relative
/// rather than through the GOT.
/// Symbols reached directly `%rip`-relative rather than through the GOT.
/// When `rip_global_o2` is false (`-O0` and `-O1`), only internal/private
/// definitions (and `available_externally` `alwaysinline` copies) are included.
/// When `rip_global_o2` is true and the driver is linking an executable
/// (`rip_global_executable`), non-weak, non-TLS external data globals are
/// also reached directly via `sym(%rip)`. `R_X86_64_PC32` is valid in
/// `-no-pie` and `-pie` executables, but not when the object is linked
/// into a shared library, so `-c` and `-S` keep the GOT for symbols that
/// may bind outside the object. Internal and private definitions stay
/// direct at every level. Weak and TLS symbols stay on the GOT or TLS path.
pub(super) fn local_symbols_with(module: &Module, rip_global_o2: bool) -> HashSet<String> {
    let mut syms: HashSet<String> = module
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
        .chain(
            module
                .aliases
                .iter()
                .filter(|a| matches!(a.linkage, Linkage::Internal | Linkage::Private))
                .map(|a| a.name.clone()),
        )
        .collect();
    if rip_global_o2 {
        let tls = thread_local_symbols(module);
        for g in &module.globals {
            if !g.thread_local && matches!(g.linkage, Linkage::External) {
                syms.insert(g.name.clone());
            }
        }
        loop {
            let before = syms.len();
            for a in &module.aliases {
                if matches!(a.linkage, Linkage::External)
                    && !tls.contains(&a.name)
                    && syms.contains(&a.target)
                {
                    syms.insert(a.name.clone());
                }
            }
            if syms.len() == before {
                break;
            }
        }
    }
    syms
}

/// Thread-local symbols, including aliases of them.
pub(super) fn thread_local_symbols(module: &Module) -> HashSet<String> {
    let mut thread_locals: HashSet<String> = module
        .globals
        .iter()
        .filter(|g| g.thread_local)
        .map(|g| g.name.clone())
        .collect();
    // An alias of a thread-local variable (or of such an alias) is itself
    // a TLS symbol: only TLS relocations may refer to it (ELF TLS
    // specification), so it is addressed the same way.
    loop {
        let before = thread_locals.len();
        for alias in &module.aliases {
            if thread_locals.contains(&alias.target) {
                thread_locals.insert(alias.name.clone());
            }
        }
        if thread_locals.len() == before {
            break;
        }
    }
    thread_locals
}

fn local_copy(func: &Function) -> bool {
    func.linkage == Linkage::AvailableExternally && func.attrs.iter().any(|a| a == "alwaysinline")
}

/// The flags of each named section, `(writable, retained)`: writable if
/// any global in it may be written (a variable, or a constant holding
/// addresses the dynamic loader fills in), retained if any function or
/// global in it is in `llvm.used`. The first `.section` directive for a
/// name fixes its flags, so every directive for it uses these. A section
/// holding both code and data, or both thread-local and other data, has
/// no flags that suit all its members, and is rejected.
fn section_flags(
    module: &Module,
    used: &HashSet<String>,
) -> Result<HashMap<String, (bool, bool)>, String> {
    let mut sections: HashMap<String, (bool, bool)> = HashMap::new();
    let mut tls: HashMap<&str, bool> = HashMap::new();
    for global in &module.globals {
        let (Some(name), Some(data)) = (&global.section, &global.init) else {
            continue;
        };
        if *tls.entry(name).or_insert(global.thread_local) != global.thread_local {
            return Err(format!(
                "section '{name}' holds both thread-local and other variables"
            ));
        }
        let entry = sections.entry(name.clone()).or_default();
        entry.0 |= !(global.constant && data.relocs.is_empty());
        entry.1 |= used.contains(&global.name);
    }
    for func in &module.funcs {
        if let (Some(name), false) = (&func.section, func.is_declaration()) {
            if tls.contains_key(name.as_str()) {
                return Err(format!("section '{name}' holds both code and data"));
            }
            sections.entry(name.clone()).or_default().1 |= used.contains(&func.name);
        }
    }
    Ok(sections)
}

/// `.set alias, target+offset`, with the alias's binding and the type of
/// what it names.
fn alias_directives(out: &mut String, module: &Module, alias: &Alias) -> Result<(), String> {
    let sym = symbol(&alias.name)?;
    let _ = writeln!(out);
    match alias.linkage {
        Linkage::Internal | Linkage::Private => {}
        Linkage::Weak | Linkage::ExternWeak => {
            let _ = writeln!(out, "\t.weak\t{sym}");
        }
        _ => {
            let _ = writeln!(out, "\t.globl\t{sym}");
        }
    }
    if !matches!(alias.linkage, Linkage::Internal | Linkage::Private) {
        match alias.visibility {
            Visibility::Default => {}
            Visibility::Hidden => {
                let _ = writeln!(out, "\t.hidden\t{sym}");
            }
            Visibility::Protected => {
                let _ = writeln!(out, "\t.protected\t{sym}");
            }
        }
    }
    let kind = if module.funcs.iter().any(|f| f.name == alias.target) {
        "@function"
    } else if module
        .globals
        .iter()
        .any(|g| g.name == alias.target && g.thread_local)
    {
        "@tls_object"
    } else {
        "@object"
    };
    let _ = writeln!(out, "\t.type\t{sym}, {kind}");
    let target = symbol(&alias.target)?;
    match alias.offset {
        0 => writeln!(out, "\t.set\t{sym}, {target}"),
        o if o > 0 => writeln!(out, "\t.set\t{sym}, {target}+{o}"),
        o => writeln!(out, "\t.set\t{sym}, {target}{o}"),
    }
    .map_err(|e| e.to_string())
}

/// A section name for `.section`: plain if the assembler reads it as one
/// word, else quoted.
pub(super) fn section_name(name: &str) -> Result<String, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-');
    if !name.is_empty() && name.bytes().all(plain) {
        Ok(name.to_string())
    } else if name.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        Ok(quote(name))
    } else {
        Err(format!("the section name '{name}' is not supported"))
    }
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
