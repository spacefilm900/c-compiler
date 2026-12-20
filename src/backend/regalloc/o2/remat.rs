//! SSA rematerialisation analysis for M49 (`-O2`).
//!
//! Identifies SSA values that can be recomputed in a single cheap x86-64
//! instruction (`movq $imm`, `leaq sym(%rip)`, `leaq disp(%rbp)`,
//! `leaq .LBB(%rip)`) instead of occupying a callee-saved register or
//! spilling to a stack slot.

use std::collections::HashSet;

use super::super::super::bir::*;
use super::super::super::isel::width;
use super::super::{fits_register, is_fixed_alloca};
use super::RematKind;

/// Analyse `func` and return a rematerialisation recipe for each `VReg`
/// that can be rematerialised without a stack slot.
pub fn analyze(func: &Function, thread_locals: &HashSet<String>) -> Vec<Option<RematKind>> {
    let n = func.vreg_types.len();
    let mut remat: Vec<Option<RematKind>> = vec![None; n];

    // Collect fixed entry-block allocas.
    let mut fixed_alloca = vec![false; n];
    if let Some(entry) = func.blocks.first() {
        for inst in &entry.insts {
            if let Some(def) = inst.def {
                if is_fixed_alloca(&inst.op, 0) {
                    fixed_alloca[def.0 as usize] = true;
                }
            }
        }
    }

    // Two passes allow chaining `PtrOff(PtrOff(fixed_alloca, c1), c2)` and
    // `Cast(PtrOff(...))` in RPO order without recursion.
    let order = super::super::liveness::program_order(func);
    for &bid in &order {
        let block = &func.blocks[bid.0 as usize];
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            let v = def.0 as usize;
            if v >= n || fixed_alloca[v] {
                continue;
            }
            let ty = &func.vreg_types[v];
            if !fits_register(ty) {
                continue;
            }
            remat[v] = classify(&inst.op, ty, &fixed_alloca, &remat, thread_locals);
        }
    }

    remat
}

fn classify(
    op: &Op,
    def_ty: &Ty,
    fixed_alloca: &[bool],
    remat: &[Option<RematKind>],
    thread_locals: &HashSet<String>,
) -> Option<RematKind> {
    match op {
        Op::PtrOff { base, offset } => {
            if i32::try_from(*offset).is_err() {
                return None;
            }
            match base {
                Val::Reg(b) => {
                    let bi = b.0 as usize;
                    if fixed_alloca.get(bi).copied().unwrap_or(false) {
                        return Some(RematKind::FixedAlloca(*b, *offset));
                    }
                    match remat.get(bi).and_then(|r| r.as_ref()) {
                        Some(RematKind::FixedAlloca(root, off0)) => {
                            let sum = off0.checked_add(*offset)?;
                            i32::try_from(sum).ok()?;
                            Some(RematKind::FixedAlloca(*root, sum))
                        }
                        Some(RematKind::Sym(name, off0)) => {
                            let sum = off0.checked_add(*offset)?;
                            i32::try_from(sum).ok()?;
                            Some(RematKind::Sym(name.clone(), sum))
                        }
                        _ => None,
                    }
                }
                Val::Sym(name, off0) if !thread_locals.contains(name) => {
                    let sum = off0.checked_add(*offset)?;
                    i32::try_from(sum).ok()?;
                    Some(RematKind::Sym(name.clone(), sum))
                }
                _ => None,
            }
        }
        Op::Cast { op, from, a, to } => {
            // Only identity-width casts or casts of constants/symbols.
            let is_id = matches!(op, CastOp::Bitcast | CastOp::PtrToInt | CastOp::IntToPtr)
                && width(from).ok() == width(to).ok();
            if !is_id {
                return None;
            }
            match a {
                Val::Int(bits) => {
                    let (bytes, _) = width(def_ty).ok()?;
                    if bytes == 0 || bytes > 8 {
                        return None;
                    }
                    let shift = 64 - 8 * bytes;
                    let val = (((*bits as u64) << shift) as i64) >> shift;
                    Some(RematKind::Imm(val))
                }
                Val::Null | Val::Zero | Val::Undef | Val::Poison => Some(RematKind::Imm(0)),
                Val::Sym(name, off)
                    if !thread_locals.contains(name) && i32::try_from(*off).is_ok() =>
                {
                    Some(RematKind::Sym(name.clone(), *off))
                }
                Val::BlockAddr(f, b) => Some(RematKind::BlockAddr(f.clone(), b.clone())),
                Val::Reg(b) => {
                    let bi = b.0 as usize;
                    if fixed_alloca.get(bi).copied().unwrap_or(false) {
                        Some(RematKind::FixedAlloca(*b, 0))
                    } else {
                        remat.get(bi).and_then(|r| r.clone())
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}
