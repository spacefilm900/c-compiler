//! M60 (`-O2`, `got_addr_o2`): eliminate repeated GOT-address
//! materialisations for non-local, non-TLS symbols in separately compiled
//! objects while preserving shared-library (`-shared`) compatibility.
//!
//! In a separately compiled object (`-c` / `-S`), external and default-visibility
//! symbols are addressed through the GOT (`movq sym@GOTPCREL(%rip), %reg`,
//! which the GNU linker relaxes to `movq $sym, %reg` / `leaq sym(%rip), %reg`
//! in executables via `R_X86_64_REX_GOTPCRELX`, ELF x86-64 psABI appendix B).
//! When a symbol is read or written several times in the same basic block
//! (for example `g = g + 1`) or across dominated blocks, instruction selection
//! otherwise emits a separate GOT load for every `Val::Sym` operand.
//!
//! This pass materialises `Op::PtrOff { base: Val::Sym(name, 0), offset: 0 }`
//! once at a dominating use when the symbol is used at least twice in the
//! dominated region, and rewrites subsequent `Val::Sym(name, off)` operands
//! (for 32-bit signed `off`) to reuse that `VReg` (directly for `off == 0`,
//! or via a local `Op::PtrOff { base: Val::Reg(r), offset: off }` that
//! addressing-mode folding turns into `off(%reg)`).
//!
//! Because `regalloc_o2` classifies `Op::PtrOff { base: Val::Sym(..), .. }`
//! as `RematKind::Sym`, a materialised address that does not win a register
//! is never spilled to a stack slot: its dead definition is skipped and the
//! GOT load is rematerialised at its uses. Materialisation is strictly
//! non-speculative (only placed at an existing use site).

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::verify::{dominators, predecessors};

fn is_asm(op: &Op) -> bool {
    matches!(
        op,
        Op::Call {
            callee: Callee::Asm { .. },
            ..
        }
    )
}

/// If `inst` is already a zero-offset materialisation of an eligible symbol
/// (`r = PtrOff { base: Val::Sym(name, 0), offset: 0 }`), return `(r, name)`.
fn existing_sym_def<'a>(
    inst: &'a Inst,
    local: &HashSet<String>,
    tls: &HashSet<String>,
) -> Option<(VReg, &'a str)> {
    let def = inst.def?;
    if let Op::PtrOff {
        base: Val::Sym(name, 0),
        offset: 0,
    } = &inst.op
    {
        if !local.contains(name) && !tls.contains(name) {
            return Some((def, name.as_str()));
        }
    }
    None
}

fn eligible_sym(name: &str, off: i64, local: &HashSet<String>, tls: &HashSet<String>) -> bool {
    !local.contains(name) && !tls.contains(name) && i32::try_from(off).is_ok()
}

fn for_each_non_phi_sym(op: &Op, f: &mut impl FnMut(&str, i64)) {
    let mut visit = |v: &Val| {
        if let Val::Sym(name, off) = v {
            f(name.as_str(), *off);
        }
    };
    match op {
        Op::Bin { a, b, .. } | Op::ICmp { a, b, .. } | Op::FCmp { a, b, .. } => {
            visit(a);
            visit(b);
        }
        Op::FNeg { a, .. } | Op::Cast { a, .. } => visit(a),
        Op::Load { ptr, .. } | Op::MemZero { ptr, .. } => visit(ptr),
        Op::Store { val, ptr, .. } => {
            visit(val);
            visit(ptr);
        }
        Op::Alloca { count, .. } => {
            if let Some((_, v)) = count {
                visit(v);
            }
        }
        Op::PtrOff { base, .. } => visit(base),
        Op::PtrIndex { base, index, .. } => {
            visit(base);
            visit(index);
        }
        Op::Phi { .. } | Op::Fence { .. } => {}
        Op::Select { cond, a, b, .. } => {
            visit(cond);
            visit(a);
            visit(b);
        }
        Op::Call { callee, args, .. } => {
            if let Callee::Indirect(v) = callee {
                visit(v);
            }
            for (_, _, v) in args {
                visit(v);
            }
        }
        Op::ExtractValue { agg, .. } => visit(agg),
        Op::InsertValue { agg, val, .. } => {
            visit(agg);
            visit(val);
        }
        Op::AtomicRmw { ptr, val, .. } => {
            visit(ptr);
            visit(val);
        }
        Op::CmpXchg {
            ptr, expected, new, ..
        } => {
            visit(ptr);
            visit(expected);
            visit(new);
        }
    }
}

fn term_sym_ref(term: &Term) -> Option<(&str, i64)> {
    let v = match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => v,
        Term::Switch { val, .. } => val,
        Term::IndirectBr { addr, .. } => addr,
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => return None,
    };
    if let Val::Sym(name, off) = v {
        Some((name.as_str(), *off))
    } else {
        None
    }
}

fn term_val_mut(term: &mut Term) -> Option<&mut Val> {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => Some(v),
        Term::Switch { val, .. } => Some(val),
        Term::IndirectBr { addr, .. } => Some(addr),
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => None,
    }
}

fn op_vals_mut(op: &mut Op) -> Vec<&mut Val> {
    match op {
        Op::Bin { a, b, .. } | Op::ICmp { a, b, .. } | Op::FCmp { a, b, .. } => vec![a, b],
        Op::FNeg { a, .. } | Op::Cast { a, .. } => vec![a],
        Op::Load { ptr, .. } | Op::MemZero { ptr, .. } => vec![ptr],
        Op::Store { val, ptr, .. } => vec![val, ptr],
        Op::Alloca { count, .. } => count.iter_mut().map(|(_, v)| v).collect(),
        Op::PtrOff { base, .. } => vec![base],
        Op::PtrIndex { base, index, .. } => vec![base, index],
        Op::Phi { .. } | Op::Fence { .. } => Vec::new(),
        Op::Select { cond, a, b, .. } => vec![cond, a, b],
        Op::Call { callee, args, .. } => {
            let mut out: Vec<&mut Val> = Vec::with_capacity(args.len() + 1);
            if let Callee::Indirect(v) = callee {
                out.push(v);
            }
            for (_, _, v) in args {
                out.push(v);
            }
            out
        }
        Op::ExtractValue { agg, .. } => vec![agg],
        Op::InsertValue { agg, val, .. } => vec![agg, val],
        Op::AtomicRmw { ptr, val, .. } => vec![ptr, val],
        Op::CmpXchg {
            ptr, expected, new, ..
        } => vec![ptr, expected, new],
    }
}

/// Run dominator-tree GOT-address CSE on `func`.
pub fn run(func: &mut Function, local: &HashSet<String>, tls: &HashSet<String>) -> bool {
    let nb = func.blocks.len();
    if nb == 0 {
        return false;
    }

    // 1. Count eligible symbol uses per block.
    let mut block_uses: Vec<HashMap<String, u32>> = vec![HashMap::new(); nb];
    let mut any_use = false;
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if is_asm(&inst.op) || existing_sym_def(inst, local, tls).is_some() {
                continue;
            }
            for_each_non_phi_sym(&inst.op, &mut |name, off| {
                if eligible_sym(name, off, local, tls) {
                    *block_uses[b].entry(name.to_string()).or_insert(0) += 1;
                    any_use = true;
                }
            });
        }
        if let Some((name, off)) = term_sym_ref(&block.term) {
            if eligible_sym(name, off, local, tls) {
                *block_uses[b].entry(name.to_string()).or_insert(0) += 1;
                any_use = true;
            }
        }
    }
    if !any_use {
        return false;
    }

    // 2. Build dominator tree and compute bottom-up subtree use counts.
    let preds = predecessors(func);
    let idom = dominators(func, &preds);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nb];
    for (b, parent) in idom.iter().enumerate().skip(1) {
        if let Some(p) = parent {
            let p = p.0 as usize;
            if p < nb && p != b {
                children[p].push(b);
            }
        }
    }

    // Iterative post-order over the dominator tree rooted at 0.
    let mut order: Vec<usize> = Vec::with_capacity(nb);
    let mut stack: Vec<usize> = vec![0];
    while let Some(b) = stack.pop() {
        order.push(b);
        for &c in children[b].iter().rev() {
            stack.push(c);
        }
    }
    let mut subtree_uses: Vec<HashMap<String, u32>> = block_uses;
    for &b in order.iter().rev() {
        let mut map = std::mem::take(&mut subtree_uses[b]);
        for &c in &children[b] {
            for (k, &v) in &subtree_uses[c] {
                *map.entry(k.clone()).or_insert(0) += v;
            }
        }
        subtree_uses[b] = map;
    }

    // 3. Dominator-tree DFS with scoped `avail` map.
    let mut avail: HashMap<String, VReg> = HashMap::new();
    let mut changed = false;
    enum Frame {
        Enter(usize),
        Leave(Vec<String>),
    }
    let mut dfs: Vec<Frame> = vec![Frame::Enter(0)];
    while let Some(frame) = dfs.pop() {
        match frame {
            Frame::Enter(b) => {
                let mut added: Vec<String> = Vec::new();
                if rewrite_block(
                    func,
                    b,
                    local,
                    tls,
                    &subtree_uses[b],
                    &mut avail,
                    &mut added,
                ) {
                    changed = true;
                }
                dfs.push(Frame::Leave(added));
                for &c in children[b].iter().rev() {
                    dfs.push(Frame::Enter(c));
                }
            }
            Frame::Leave(added) => {
                for k in added {
                    avail.remove(&k);
                }
            }
        }
    }
    changed
}

fn rewrite_block(
    func: &mut Function,
    b: usize,
    local: &HashSet<String>,
    tls: &HashSet<String>,
    dom_uses: &HashMap<String, u32>,
    avail: &mut HashMap<String, VReg>,
    added: &mut Vec<String>,
) -> bool {
    let old_insts = std::mem::take(&mut func.blocks[b].insts);
    let mut new_insts: Vec<Inst> = Vec::with_capacity(old_insts.len());
    let mut changed = false;

    for mut inst in old_insts {
        if is_asm(&inst.op) || matches!(inst.op, Op::Phi { .. }) {
            new_insts.push(inst);
            continue;
        }
        if let Some((def, name)) = existing_sym_def(&inst, local, tls) {
            if !avail.contains_key(name) {
                let key = name.to_string();
                avail.insert(key.clone(), def);
                added.push(key);
            }
            new_insts.push(inst);
            continue;
        }

        // Rewrite eligible Val::Sym operands in deterministic order.
        let mut prefix: Vec<Inst> = Vec::new();
        for v in op_vals_mut(&mut inst.op) {
            let (name, off) = match v {
                Val::Sym(n, o) if eligible_sym(n, *o, local, tls) => (n.clone(), *o),
                _ => continue,
            };
            let base_reg = if let Some(&r) = avail.get(&name) {
                r
            } else if dom_uses.get(&name).copied().unwrap_or(0) >= 2 {
                let r = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(Ty::Ptr);
                prefix.push(Inst {
                    def: Some(r),
                    op: Op::PtrOff {
                        base: Val::Sym(name.clone(), 0),
                        offset: 0,
                    },
                });
                avail.insert(name.clone(), r);
                added.push(name);
                r
            } else {
                continue;
            };
            if off == 0 {
                *v = Val::Reg(base_reg);
            } else {
                let q = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(Ty::Ptr);
                prefix.push(Inst {
                    def: Some(q),
                    op: Op::PtrOff {
                        base: Val::Reg(base_reg),
                        offset: off,
                    },
                });
                *v = Val::Reg(q);
            }
            changed = true;
        }
        new_insts.extend(prefix);
        new_insts.push(inst);
    }

    // Also rewrite terminator if it uses an eligible symbol.
    if let Some(v) = term_val_mut(&mut func.blocks[b].term) {
        if let Val::Sym(name, off) = v {
            if eligible_sym(name, *off, local, tls) {
                let name_owned = name.clone();
                let off_val = *off;
                let base_reg = if let Some(&r) = avail.get(&name_owned) {
                    Some(r)
                } else if dom_uses.get(&name_owned).copied().unwrap_or(0) >= 2 {
                    let r = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(Ty::Ptr);
                    new_insts.push(Inst {
                        def: Some(r),
                        op: Op::PtrOff {
                            base: Val::Sym(name_owned.clone(), 0),
                            offset: 0,
                        },
                    });
                    avail.insert(name_owned.clone(), r);
                    added.push(name_owned);
                    Some(r)
                } else {
                    None
                };
                if let Some(base_reg) = base_reg {
                    if off_val == 0 {
                        *v = Val::Reg(base_reg);
                    } else {
                        let q = VReg(func.vreg_types.len() as u32);
                        func.vreg_types.push(Ty::Ptr);
                        new_insts.push(Inst {
                            def: Some(q),
                            op: Op::PtrOff {
                                base: Val::Reg(base_reg),
                                offset: off_val,
                            },
                        });
                        *v = Val::Reg(q);
                    }
                    changed = true;
                }
            }
        }
    }

    func.blocks[b].insts = new_insts;
    changed
}
