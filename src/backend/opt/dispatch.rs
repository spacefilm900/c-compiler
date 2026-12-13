//! One shared dispatch block for computed gotos (M24, `-O1` only;
//! docs/BACKEND_PROFILE_M24.md).
//!
//! hcc writes each `goto *p` (GNU C "labels as values", GCC manual,
//! "Labels as Values") as its own `indirectbr` listing every label of the
//! function whose address is taken. In a threaded interpreter (Lua's and
//! QuickJS's main loops) every handler ends in one, so every handler is a
//! destination of every other. Register promotion and the allocator both
//! leave a value in memory if it would need a `phi` where an `indirectbr`
//! lands, because the copies for such a `phi` would have to run before
//! the jump, for every possible destination at once. The interpreter's
//! program counter, frame base and current instruction therefore lived in
//! stack slots and were loaded and stored in every handler.
//!
//! This pass runs before register promotion. Every `indirectbr` of a
//! function that lists the same destinations becomes `br` to one new
//! block, which holds a `phi` of the target address (and of each value a
//! destination's `phi` received from the old sites) and the one
//! `indirectbr`. Each edge into the shared block is an ordinary edge, so
//! the values that cross it can have `phi`s, registers and coalesced
//! copies there, and a destination reached only from the shared block
//! needs no `phi` at all. The peephole pass then copies the shared
//! block's single `jmp *` back into each site (`super::super::peephole`),
//! so each handler still ends in its own indirect jump. This is the
//! factoring of computed gotos into one dispatch point that the LLVM
//! Language Reference's `indirectbr` and `blockaddress` permit (an
//! `indirectbr` may jump to any listed block from any block), followed by
//! tail duplication of the dispatch jump (Ertl and Gregg, "The Structure
//! and Performance of Efficient Interpreters", Journal of
//! Instruction-Level Parallelism 5, 2003, on keeping one indirect jump
//! per handler).
//!
//! A group of fewer than two sites is left alone.

use std::collections::HashMap;

use super::super::bir::*;

/// Factor the `indirectbr`s of `func`. Returns whether anything changed.
pub fn run(func: &mut Function) -> bool {
    let mut groups: HashMap<Vec<BlockId>, Vec<usize>> = HashMap::new();
    let mut order: Vec<Vec<BlockId>> = Vec::new();
    for (b, block) in func.blocks.iter().enumerate() {
        if let Term::IndirectBr { dests, .. } = &block.term {
            let key = dests.clone();
            let e = groups.entry(key.clone()).or_default();
            if e.is_empty() {
                order.push(key);
            }
            e.push(b);
        }
    }
    let mut changed = false;
    for key in order {
        let sites = &groups[&key];
        if sites.len() < 2 {
            continue;
        }
        funnel(func, &key, sites);
        changed = true;
    }
    changed
}

fn funnel(func: &mut Function, dests: &[BlockId], sites: &[usize]) {
    let d = BlockId(func.blocks.len() as u32);
    let is_site = |p: BlockId, sites: &[usize]| sites.contains(&(p.0 as usize));
    // The target address, one incoming value per site.
    let mut phis: Vec<Inst> = Vec::new();
    let addr_reg = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(Ty::Ptr);
    let mut addr_in = Vec::with_capacity(sites.len());
    for &s in sites {
        if let Term::IndirectBr { addr, .. } = &func.blocks[s].term {
            addr_in.push((addr.clone(), BlockId(s as u32)));
        }
    }
    phis.push(Inst {
        def: Some(addr_reg),
        op: Op::Phi {
            ty: Ty::Ptr,
            incoming: addr_in,
        },
    });
    // Each destination phi's entries from the sites move to a phi in the
    // shared block; destination phis with the same entries share it.
    let mut shared: HashMap<(Ty, Vec<(Val, BlockId)>), VReg> = HashMap::new();
    let mut uniq: Vec<BlockId> = Vec::new();
    for &t in dests {
        if !uniq.contains(&t) {
            uniq.push(t);
        }
    }
    for &t in &uniq {
        let ti = t.0 as usize;
        for i in 0..func.blocks[ti].insts.len() {
            let (ty, from_sites, rest) = match &func.blocks[ti].insts[i].op {
                Op::Phi { ty, incoming } => {
                    let (a, b): (Vec<_>, Vec<_>) = incoming
                        .iter()
                        .cloned()
                        .partition(|(_, p)| is_site(*p, sites));
                    (ty.clone(), a, b)
                }
                _ => break,
            };
            if from_sites.is_empty() {
                continue;
            }
            // One entry per site, in site order (a site listed twice in
            // the destination list keeps one entry).
            let mut ordered = Vec::with_capacity(sites.len());
            for &s in sites {
                let sb = BlockId(s as u32);
                let v = from_sites
                    .iter()
                    .find(|(_, p)| *p == sb)
                    .map(|(v, _)| v.clone())
                    .unwrap_or(Val::Undef);
                ordered.push((v, sb));
            }
            let key = (ty.clone(), ordered.clone());
            let w = match shared.get(&key) {
                Some(&w) => w,
                None => {
                    let w = VReg(func.vreg_types.len() as u32);
                    func.vreg_types.push(ty.clone());
                    phis.push(Inst {
                        def: Some(w),
                        op: Op::Phi {
                            ty: ty.clone(),
                            incoming: ordered,
                        },
                    });
                    shared.insert(key, w);
                    w
                }
            };
            let mut incoming = rest;
            incoming.push((Val::Reg(w), d));
            func.blocks[ti].insts[i].op = Op::Phi { ty, incoming };
        }
    }
    for &s in sites {
        func.blocks[s].term = Term::Br(d);
    }
    let mut name = format!("hcc.dispatch.{}", d.0);
    while func.blocks.iter().any(|b| b.name == name) {
        name.push('_');
    }
    func.blocks.push(Block {
        name,
        insts: phis,
        term: Term::IndirectBr {
            addr: Val::Reg(addr_reg),
            dests: uniq,
        },
        weights: Vec::new(),
    });
}
