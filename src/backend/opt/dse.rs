//! Dead-store elimination (M50, `-O2`).
//!
//! Removes stores whose written bytes are guaranteed never to be read:
//!
//! 1. **Intra-block overwrites:** walking each block backward, a non-volatile,
//!    non-atomic `Op::Store` or `Op::MemZero` whose byte range on a resolved
//!    base is completely covered by later stores in the same block, with no
//!    intervening aliasing load, call, atomic, or volatile barrier, is dead.
//! 2. **Dead stores to non-escaping locals before exit:** a backward dataflow
//!    over non-escaping `alloca`s finds locals that are never read on any
//!    path leaving a block (for example, local arrays before `ret`), and
//!    drops non-volatile, non-atomic stores to them when no later read in
//!    the block can observe them.
//!
//! Strictly gated on `Passes::dse` (`-O2` only).

use super::super::bir::*;
use super::super::fasthash::FastSet;
use super::licm::{addrs_may_alias, scalar_load_bytes, FuncMem, MemAddr, MemBase};
use super::loadelim::{is_mem_copy_intrinsic, is_mem_intrinsic, Globals};

/// Maximum number of tracked overwritten byte ranges per block.
const MAX_KILLED: usize = 64;

/// Eliminate dead stores in `func`. Returns whether anything changed.
pub fn run(func: &mut Function, globals: &Globals) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    let has_store = func.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.op, Op::Store { .. } | Op::MemZero { .. }))
    });
    if !has_store {
        return false;
    }

    let fm = FuncMem::new_o2(func);
    let unescaped: Vec<VReg> = fm
        .alloca_size
        .keys()
        .copied()
        .filter(|l| !fm.escaped_locals.contains(l))
        .collect();
    let live_out = compute_live_out_locals(func, &fm, &unescaped);

    let mut changed = false;
    for (bi, block) in func.blocks.iter_mut().enumerate() {
        if block.insts.is_empty() {
            continue;
        }
        let mut dead_locals: FastSet<VReg> = FastSet::default();
        for &l in &unescaped {
            if !live_out[bi].contains(&l) {
                dead_locals.insert(l);
            }
        }
        let mut killed: Vec<(MemAddr, u64)> = Vec::new();
        let mut dead_insts: Vec<bool> = vec![false; block.insts.len()];
        let mut block_changed = false;

        for idx in (0..block.insts.len()).rev() {
            match &block.insts[idx].op {
                Op::Store {
                    ty,
                    ptr,
                    volatile: false,
                    atomic: None,
                    ..
                } => {
                    let addr = fm.addr_of(ptr);
                    if let MemBase::Local(l) = addr.base {
                        if dead_locals.contains(&l) {
                            dead_insts[idx] = true;
                            block_changed = true;
                            continue;
                        }
                    }
                    if let (Some(off), Some(n)) = (addr.offset, scalar_load_bytes(ty)) {
                        if is_covered(&killed, &addr.base, off, n) {
                            dead_insts[idx] = true;
                            block_changed = true;
                        } else {
                            record_killed(&mut killed, addr, n);
                        }
                    }
                }
                Op::MemZero {
                    ptr,
                    size,
                    volatile: false,
                    ..
                } => {
                    let addr = fm.addr_of(ptr);
                    if let MemBase::Local(l) = addr.base {
                        if dead_locals.contains(&l) {
                            dead_insts[idx] = true;
                            block_changed = true;
                            continue;
                        }
                    }
                    if *size == 0 {
                        dead_insts[idx] = true;
                        block_changed = true;
                        continue;
                    }
                    if let Some(off) = addr.offset {
                        if is_covered(&killed, &addr.base, off, *size) {
                            dead_insts[idx] = true;
                            block_changed = true;
                        } else {
                            record_killed(&mut killed, addr, *size);
                        }
                    }
                }
                Op::Load { ty, ptr, .. } => {
                    let addr = fm.addr_of(ptr);
                    let bytes = scalar_load_bytes(ty);
                    if let MemBase::Local(l) = addr.base {
                        dead_locals.remove(&l);
                    }
                    killed.retain(|(ka, kb)| !addrs_may_alias(ka, *kb, &addr, bytes, globals, &fm));
                }
                Op::Store {
                    ptr,
                    volatile,
                    atomic,
                    ..
                } => {
                    let addr = fm.addr_of(ptr);
                    if let MemBase::Local(l) = addr.base {
                        dead_locals.remove(&l);
                    }
                    if *volatile || atomic.is_some() {
                        killed.retain(|(ka, _)| {
                            matches!(ka.base, MemBase::Local(l) if !fm.escaped_locals.contains(&l) && ka.base != addr.base)
                        });
                    }
                }
                Op::MemZero {
                    ptr,
                    volatile: true,
                    ..
                } => {
                    let addr = fm.addr_of(ptr);
                    if let MemBase::Local(l) = addr.base {
                        dead_locals.remove(&l);
                    }
                    killed.retain(|(ka, _)| {
                        matches!(ka.base, MemBase::Local(l) if !fm.escaped_locals.contains(&l) && ka.base != addr.base)
                    });
                }
                Op::Call { callee, args, .. } => {
                    let handled_mem = if let Callee::Direct(cname) = callee {
                        if is_mem_intrinsic(cname) {
                            let len = args.get(2).and_then(|(_, _, v)| match v {
                                Val::Int(n) => u64::try_from(*n).ok(),
                                _ => None,
                            });
                            // Record destination writes first, then invalidate
                            // source reads: in forward order the copy reads src
                            // before/while writing dst, so an overlapping
                            // memmove(p, p, n) must keep earlier stores to p live.
                            let is_non_volatile =
                                args.get(3).is_some_and(|(_, _, v)| *v == Val::Int(0));
                            if is_non_volatile && !args.is_empty() {
                                let dst = fm.addr_of(&args[0].2);
                                if let (Some(_), Some(n)) = (dst.offset, len) {
                                    if n > 0 {
                                        record_killed(&mut killed, dst, n);
                                    }
                                }
                            }
                            if is_mem_copy_intrinsic(cname) && args.len() >= 2 {
                                let src = fm.addr_of(&args[1].2);
                                if let MemBase::Local(l) = src.base {
                                    dead_locals.remove(&l);
                                }
                                killed.retain(|(ka, kb)| {
                                    !addrs_may_alias(ka, *kb, &src, len, globals, &fm)
                                });
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !handled_mem {
                        killed.retain(|(ka, _)| {
                            matches!(ka.base, MemBase::Local(l) if !fm.escaped_locals.contains(&l))
                        });
                    }
                }
                Op::AtomicRmw { ptr, .. } | Op::CmpXchg { ptr, .. } => {
                    let addr = fm.addr_of(ptr);
                    if let MemBase::Local(l) = addr.base {
                        dead_locals.remove(&l);
                    }
                    killed.retain(|(ka, _)| {
                        matches!(ka.base, MemBase::Local(l) if !fm.escaped_locals.contains(&l) && ka.base != addr.base)
                    });
                }
                Op::Fence { .. } => {
                    killed.retain(|(ka, _)| {
                        matches!(ka.base, MemBase::Local(l) if !fm.escaped_locals.contains(&l))
                    });
                }
                _ => {}
            }
        }

        if block_changed {
            let mut k = 0usize;
            block.insts.retain(|_| {
                let keep = !dead_insts[k];
                k += 1;
                keep
            });
            changed = true;
        }
    }
    changed
}

/// Backward liveness of non-escaping local `alloca`s: `live_out[b]` contains
/// every tracked local that may be read on some path starting after block `b`.
fn compute_live_out_locals(
    func: &Function,
    fm: &FuncMem,
    unescaped: &[VReg],
) -> Vec<FastSet<VReg>> {
    let n = func.blocks.len();
    let mut live_out = vec![FastSet::default(); n];
    if unescaped.is_empty() {
        return live_out;
    }
    let mut reads = vec![FastSet::default(); n];
    for (bi, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match &inst.op {
                Op::Load { ptr, .. } | Op::AtomicRmw { ptr, .. } | Op::CmpXchg { ptr, .. } => {
                    if let MemBase::Local(l) = fm.addr_of(ptr).base {
                        if !fm.escaped_locals.contains(&l) {
                            reads[bi].insert(l);
                        }
                    }
                }
                Op::Call {
                    callee: Callee::Direct(cname),
                    args,
                    ..
                } if is_mem_copy_intrinsic(cname) && args.len() >= 2 => {
                    if let MemBase::Local(l) = fm.addr_of(&args[1].2).base {
                        if !fm.escaped_locals.contains(&l) {
                            reads[bi].insert(l);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut live_in = reads.clone();
    loop {
        let mut updated = false;
        for bi in (0..n).rev() {
            let succs = func.blocks[bi].term.successors();
            for s in succs {
                let si = s.0 as usize;
                let incoming: Vec<VReg> = live_in[si].iter().copied().collect();
                for l in incoming {
                    if live_out[bi].insert(l) {
                        live_in[bi].insert(l);
                        updated = true;
                    }
                }
            }
        }
        if !updated {
            break;
        }
    }
    live_out
}

fn record_killed(killed: &mut Vec<(MemAddr, u64)>, addr: MemAddr, bytes: u64) {
    if killed.len() >= MAX_KILLED {
        killed.remove(0);
    }
    killed.push((addr, bytes));
}

/// Whether `[start, start + len)` on `base` is completely covered by the
/// union of recorded overwritten ranges in `killed`.
fn is_covered(killed: &[(MemAddr, u64)], base: &MemBase, start: i64, len: u64) -> bool {
    let Some(end) = start.checked_add(i64::try_from(len).ok().unwrap_or(i64::MAX)) else {
        return false;
    };
    if end <= start {
        return false;
    }
    let mut intervals: Vec<(i64, i64)> = Vec::new();
    for (ka, kb) in killed {
        if ka.base != *base {
            continue;
        }
        let Some(ko) = ka.offset else { continue };
        let Ok(klen) = i64::try_from(*kb) else {
            continue;
        };
        let Some(ke) = ko.checked_add(klen) else {
            continue;
        };
        if ko <= start && ke >= end {
            return true;
        }
        if ke > start && ko < end {
            intervals.push((ko.max(start), ke.min(end)));
        }
    }
    if intervals.is_empty() {
        return false;
    }
    intervals.sort_unstable_by_key(|&(s, _)| s);
    let mut cov = start;
    for (s, e) in intervals {
        if s > cov {
            return false;
        }
        if e > cov {
            cov = e;
            if cov >= end {
                return true;
            }
        }
    }
    cov >= end
}
