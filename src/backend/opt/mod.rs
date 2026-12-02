//! The own back end's optimisations on BIR (docs/BACKEND_DESIGN.md,
//! section 11).
//!
//! Each optimisation is its own pass in its own file and can be switched
//! off on its own ([`Passes`]). At `-O0` none runs; at `-O1` and above
//! every pass implemented so far runs, in this order:
//!
//! 1. [`constfold`]: operations on constants computed at compile time, and
//!    branches on constants turned into jumps;
//! 2. [`dce`]: unused side-effect-free instructions and unreachable blocks
//!    deleted.
//!
//! The verifier checks every function again after each pass, so a pass
//! that breaks the SSA rules is an ordinary error naming the pass, not a
//! miscompile.

pub mod constfold;
pub mod dce;

use std::collections::{HashMap, HashSet};

use super::bir::*;
use super::verify::verify_function;

/// Which passes run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Passes {
    pub constfold: bool,
    pub dce: bool,
}

impl Passes {
    /// No pass: the spill-everything baseline.
    pub const NONE: Passes = Passes {
        constfold: false,
        dce: false,
    };
    /// Every pass implemented so far.
    pub const ALL: Passes = Passes {
        constfold: true,
        dce: true,
    };

    /// The passes for an optimisation level (`-O0` is 0).
    pub fn for_level(level: u8) -> Passes {
        if level == 0 {
            Passes::NONE
        } else {
            Passes::ALL
        }
    }

    /// Parse `--own-passes=LIST`: `none`, `all`, or a comma-separated list
    /// of pass names.
    pub fn parse(list: &str) -> Result<Passes, String> {
        match list {
            "none" => return Ok(Passes::NONE),
            "all" => return Ok(Passes::ALL),
            _ => {}
        }
        let mut passes = Passes::NONE;
        for name in list.split(',') {
            match name {
                "none" | "all" => {
                    return Err(format!(
                        "'{name}' stands alone in --own-passes; it cannot be part of a list"
                    ))
                }
                "constfold" => passes.constfold = true,
                "dce" => passes.dce = true,
                _ => {
                    return Err(format!(
                        "unknown own back end pass '{name}'; use constfold, dce, all or none"
                    ))
                }
            }
        }
        Ok(passes)
    }
}

/// Run the selected passes on every function of `module`.
pub fn run(module: &mut Module, passes: Passes) -> Result<(), String> {
    if passes == Passes::NONE {
        return Ok(());
    }
    // Only dead-code removal deletes blocks, so only it needs the labels.
    let taken = if passes.dce {
        address_taken_blocks(module)
    } else {
        HashMap::new()
    };
    let none = HashSet::new();
    for func in &mut module.funcs {
        if func.is_declaration() {
            continue;
        }
        let keep = taken.get(&func.name).unwrap_or(&none);
        // Removing blocks can leave a phi with one incoming value, which
        // folding then replaces; a few rounds reach a fixed point in
        // practice, and the bound keeps a pathological function cheap.
        for _ in 0..4 {
            let mut changed = false;
            if passes.constfold {
                changed |= constfold::run(func);
                check(func, "constant folding")?;
            }
            if passes.dce {
                changed |= dce::run(func, keep);
                check(func, "dead-code removal")?;
            }
            if !(changed && passes.constfold && passes.dce) {
                break;
            }
        }
    }
    Ok(())
}

fn check(func: &Function, pass: &str) -> Result<(), String> {
    verify_function(func).map_err(|e| format!("@{}: after {pass}: {e}", func.name))
}

/// The blocks whose address is taken (GNU `&&label`) in code or in
/// initialized data anywhere in the module, by function. Such a block
/// keeps its label even when no path reaches it.
fn address_taken_blocks(module: &Module) -> HashMap<String, HashSet<String>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    let mut add = |f: &str, b: &str| {
        out.entry(f.to_string()).or_default().insert(b.to_string());
    };
    let mut note = |val: &Val| {
        if let Val::BlockAddr(f, b) = val {
            add(f, b);
        }
    };
    for func in &module.funcs {
        for block in &func.blocks {
            for inst in &block.insts {
                super::verify::op_uses(&inst.op)
                    .into_iter()
                    .for_each(&mut note);
            }
            super::verify::term_uses(&block.term)
                .into_iter()
                .for_each(&mut note);
        }
    }
    for global in &module.globals {
        for reloc in global.init.iter().flat_map(|d| &d.relocs) {
            if let RelocTarget::Block(f, b) = &reloc.target {
                out.entry(f.clone()).or_default().insert(b.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
