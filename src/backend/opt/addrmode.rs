//! M32: address-mode preparation at `-O1`.
//!
//! An x86-64 memory operand can be `disp(base, index, scale)` or `sym+disp(%rip)`,
//! but not both: RIP-relative addressing has no index register (Intel SDM
//! vol. 2, 2.2.1.6; AMD APM vol. 3, 1.7). A `PtrIndex` whose base is a
//! module-local symbol and whose index is a register therefore could not
//! fold into its load or store, and was emitted as `leaq sym(%rip), %r10`,
//! `leaq (%r10,%idx,s), %d` and then the access through `(%d)`
//! (Lua's computed-goto dispatch table load runs this at every bytecode).
//!
//! [`split_symbol_bases`] gives such a base its own value, computed just
//! before the `PtrIndex` in the same block, so instruction selection sees a
//! register base and folds `(base, index, scale)` into the access:
//! `leaq sym(%rip), %b` and `movq (%b,%idx,s), %d`, one instruction fewer.
//! The new value lives only from that point to the access, so it does not
//! lengthen any live range across blocks. A symbol that is not local (its
//! address comes from the GOT, already in a register) or is thread-local
//! is left alone, as is a constant index (which already folds into the
//! displacement).

use super::super::bir::*;
use std::collections::HashSet;

/// Rewrite every `PtrIndex` with a local, non-thread-local symbol base
/// and a register index as described in the module comment. One pass over
/// the function. Returns whether anything changed.
pub fn split_symbol_bases(
    func: &mut Function,
    local: &HashSet<String>,
    tls: &HashSet<String>,
) -> bool {
    let mut changed = false;
    for b in 0..func.blocks.len() {
        let needs = func.blocks[b]
            .insts
            .iter()
            .any(|inst| wants_split(&inst.op, local, tls));
        if !needs {
            continue;
        }
        let old = std::mem::take(&mut func.blocks[b].insts);
        let mut out = Vec::with_capacity(old.len() + 4);
        for mut inst in old {
            if wants_split(&inst.op, local, tls) {
                if let Op::PtrIndex { base, .. } = &mut inst.op {
                    let t = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(Ty::Ptr);
                    let sym = std::mem::replace(base, Val::Reg(t));
                    out.push(Inst {
                        def: Some(t),
                        op: Op::PtrOff {
                            base: sym,
                            offset: 0,
                        },
                    });
                    changed = true;
                }
            }
            out.push(inst);
        }
        func.blocks[b].insts = out;
    }
    changed
}

fn wants_split(op: &Op, local: &HashSet<String>, tls: &HashSet<String>) -> bool {
    match op {
        Op::PtrIndex {
            base: Val::Sym(name, _),
            index: Val::Reg(_),
            ..
        } => local.contains(name) && !tls.contains(name),
        _ => false,
    }
}
