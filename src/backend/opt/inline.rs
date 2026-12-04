//! Inlining of small functions (docs/BACKEND_DESIGN.md, section 11,
//! milestone M13).
//!
//! A direct call to a small defined function is replaced by a copy of
//! that function's body, as in Ayers, Gottlieb and Schooler,
//! "Aggressive Inlining", PLDI 1997: small callees are inlined at
//! every legal site, and growth of each caller is bounded. The first
//! slice inlines only leaf functions (no calls other than GNU basic
//! `asm`), so a round does not unfold a chain. `noinline` is honoured;
//! `alwaysinline` uses a higher size cap. Variadic functions, weak
//! definitions, any `alloca`, indirect branches, and functions whose
//! block addresses are taken are left alone. `-O0` does not run the pass.

use std::collections::{HashMap, HashSet};

use super::super::bir::*;

/// Maximum number of instructions plus terminators in a small callee.
const MAX_COST: usize = 16;
/// Cap for `alwaysinline` (still modest: this is not a general inliner).
const ALWAYS_MAX: usize = 64;
/// Stop inlining into a caller once this many new instructions have
/// been added, except for `alwaysinline` sites.
const MAX_GROWTH: usize = 64;

/// Inline legal small call sites in every function of `module`.
/// Returns whether any site was inlined.
pub fn run(module: &mut Module) -> bool {
    let taken = taken_labels(module);
    let mut inlinable: HashMap<String, bool> = HashMap::new();
    for func in &module.funcs {
        if let Some(always) = can_inline(func, &taken) {
            inlinable.insert(func.name.clone(), always);
        }
    }
    if inlinable.is_empty() {
        return false;
    }
    let mut changed = false;
    for i in 0..module.funcs.len() {
        if module.funcs[i].is_declaration() {
            continue;
        }
        let caller_name = module.funcs[i].name.clone();
        let mut growth = 0usize;
        loop {
            // Past the growth budget only `alwaysinline` sites are
            // considered, so an earlier one is still found.
            let only_always = growth >= MAX_GROWTH;
            let site = next_site(&module.funcs[i], &caller_name, &inlinable, only_always);
            let Some((block, inst, callee, _always)) = site else {
                break;
            };
            let Some(body) = module
                .funcs
                .iter()
                .find(|f| f.name == callee)
                .map(|f| (f.clone(), cost(f)))
            else {
                break;
            };
            let (callee_fn, callee_cost) = body;
            if !inline_site(&mut module.funcs[i], block, inst, &callee_fn) {
                break;
            }
            growth += callee_cost;
            changed = true;
        }
    }
    changed
}

fn taken_labels(module: &Module) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut visit = |val: &Val| {
        if let Val::BlockAddr(func, _) = val {
            names.insert(func.clone());
        }
    };
    for func in &module.funcs {
        for block in &func.blocks {
            for inst in &block.insts {
                for v in super::super::verify::op_uses(&inst.op) {
                    visit(v);
                }
            }
            for v in super::super::verify::term_uses(&block.term) {
                visit(v);
            }
        }
    }
    for global in &module.globals {
        if let Some(init) = &global.init {
            for rel in &init.relocs {
                if let RelocTarget::Block(func, _) = &rel.target {
                    names.insert(func.clone());
                }
            }
        }
    }
    names
}

/// `Some(alwaysinline)` if this function may be inlined as a callee.
fn can_inline(func: &Function, taken: &HashSet<String>) -> Option<bool> {
    if func.is_declaration() || func.variadic {
        return None;
    }
    // The linker may replace a weak body with a strong one elsewhere.
    if matches!(func.linkage, Linkage::Weak | Linkage::ExternWeak) {
        return None;
    }
    if taken.contains(&func.name) {
        return None;
    }
    if func.attrs.iter().any(|a| a == "noinline") {
        return None;
    }
    if func.params.iter().any(|p| p.attrs.byval.is_some()) {
        return None;
    }
    if func
        .blocks
        .first()
        .is_some_and(|b| b.insts.iter().any(|i| matches!(i.op, Op::Phi { .. })))
    {
        return None;
    }
    for block in &func.blocks {
        if matches!(block.term, Term::IndirectBr { .. }) {
            return None;
        }
        for inst in &block.insts {
            if !leaf_and_simple(&inst.op) {
                return None;
            }
        }
        if term_has_blockaddr(&block.term) {
            return None;
        }
    }
    let always = func.attrs.iter().any(|a| a == "alwaysinline");
    let cap = if always { ALWAYS_MAX } else { MAX_COST };
    if cost(func) > cap {
        return None;
    }
    Some(always)
}

fn leaf_and_simple(op: &Op) -> bool {
    match op {
        Op::Call { callee, .. } => matches!(callee, Callee::Asm { .. }),
        // An alloca copied out of the callee's entry block would sit in
        // a non-entry block of the caller, which the back end treats as
        // dynamic: inside a loop it would lower %rsp every iteration.
        Op::Alloca { .. } => false,
        _ => !op_has_blockaddr(op),
    }
}

fn op_has_blockaddr(op: &Op) -> bool {
    super::super::verify::op_uses(op)
        .iter()
        .any(|v| matches!(v, Val::BlockAddr(..)))
}

fn term_has_blockaddr(term: &Term) -> bool {
    super::super::verify::term_uses(term)
        .iter()
        .any(|v| matches!(v, Val::BlockAddr(..)))
}

fn cost(func: &Function) -> usize {
    func.blocks.iter().map(|b| b.insts.len() + 1).sum()
}

fn next_site(
    caller: &Function,
    caller_name: &str,
    inlinable: &HashMap<String, bool>,
    only_always: bool,
) -> Option<(BlockId, usize, String, bool)> {
    for (bi, block) in caller.blocks.iter().enumerate().rev() {
        for (ii, inst) in block.insts.iter().enumerate().rev() {
            let Op::Call {
                callee: Callee::Direct(name),
                args,
                ..
            } = &inst.op
            else {
                continue;
            };
            if name == caller_name {
                continue;
            }
            let Some(&always) = inlinable.get(name) else {
                continue;
            };
            if only_always && !always {
                continue;
            }
            if args.iter().any(|(_, attrs, _)| attrs.byval.is_some()) {
                continue;
            }
            return Some((BlockId(bi as u32), ii, name.clone(), always));
        }
    }
    None
}

fn inline_site(caller: &mut Function, block: BlockId, inst: usize, callee: &Function) -> bool {
    let call = caller.blocks[block.0 as usize].insts[inst].clone();
    let (def, ret_ty, args) = match call.op {
        Op::Call { ret, args, .. } => (call.def, ret, args),
        _ => unreachable!("site is a call"),
    };
    if args.len() != callee.params.len() {
        return false;
    }

    let mut regs: HashMap<VReg, Val> = HashMap::new();
    for (param, (_, _, val)) in callee.params.iter().zip(args) {
        regs.insert(param.reg, val);
    }
    for (idx, ty) in callee.vreg_types.iter().enumerate() {
        let old = VReg(idx as u32);
        if regs.contains_key(&old) {
            continue;
        }
        let new = VReg(caller.vreg_types.len() as u32);
        caller.vreg_types.push(ty.clone());
        regs.insert(old, Val::Reg(new));
    }

    let start = caller.blocks.len() as u32;
    let mut blocks: HashMap<BlockId, BlockId> = HashMap::new();
    for idx in 0..callee.blocks.len() {
        blocks.insert(BlockId(idx as u32), BlockId(start + idx as u32));
    }
    let entry = blocks[&BlockId(0)];
    let cont = BlockId(start + callee.blocks.len() as u32);

    let mut new_blocks: Vec<Block> = Vec::new();
    for src in callee.blocks.iter() {
        let name = fresh_name(
            caller,
            &new_blocks,
            &format!("{}.{}.{}", callee.name, block.0, src.name),
        );
        let mut insts = src.insts.clone();
        let mut term = src.term.clone();
        for inst in &mut insts {
            if let Some(d) = inst.def {
                if let Some(Val::Reg(r)) = regs.get(&d) {
                    inst.def = Some(*r);
                }
            }
            replace_op(&mut inst.op, &regs);
            remap_op_blocks(&mut inst.op, &blocks);
        }
        replace_term(&mut term, &regs);
        remap_term_blocks(&mut term, &blocks);
        new_blocks.push(Block { name, insts, term });
    }

    // Collect returned values before we consume new_blocks, then
    // rewrite those Ret terms (already rewritten to Br above — collect first).
    // Re-do ret rewriting properly: inspect the original callee terms.
    let mut rets: Vec<(Val, BlockId)> = Vec::new();
    for (idx, src) in callee.blocks.iter().enumerate() {
        let id = blocks[&BlockId(idx as u32)];
        match &src.term {
            Term::Ret(None) => {
                new_blocks[idx].term = Term::Br(cont);
            }
            Term::Ret(Some((_, v))) => {
                let mut val = v.clone();
                if let Val::Reg(r) = &val {
                    if let Some(n) = regs.get(r) {
                        val = n.clone();
                    }
                }
                rets.push((val, id));
                new_blocks[idx].term = Term::Br(cont);
            }
            _ => {}
        }
    }

    let rest: Vec<Inst> = caller.blocks[block.0 as usize].insts.split_off(inst + 1);
    caller.blocks[block.0 as usize].insts.pop(); // the call
    let mut old_term =
        std::mem::replace(&mut caller.blocks[block.0 as usize].term, Term::Br(entry));
    let succs = old_term.successors();
    let cont_name = fresh_name(
        caller,
        &new_blocks,
        &format!("{}.after", caller.blocks[block.0 as usize].name),
    );
    retarget_phi_pred(caller, &succs, block, cont);

    let mut subst: HashMap<VReg, Val> = HashMap::new();
    let mut cont_insts = rest;
    if let Some(r) = def {
        if rets.len() == 1 {
            subst.insert(r, rets[0].0.clone());
            for inst in &mut cont_insts {
                replace_op(&mut inst.op, &subst);
            }
            replace_term(&mut old_term, &subst);
        } else if !rets.is_empty() {
            cont_insts.insert(
                0,
                Inst {
                    def: Some(r),
                    op: Op::Phi {
                        ty: ret_ty,
                        incoming: rets,
                    },
                },
            );
        }
    }

    caller.blocks.extend(new_blocks);
    caller.blocks.push(Block {
        name: cont_name,
        insts: cont_insts,
        term: old_term,
    });

    if !subst.is_empty() {
        // The continuation and its successors were rewritten; uses of
        // the call result in other existing blocks still need the
        // substitution. The inlined body does not mention that result.
        for (bi, blk) in caller.blocks.iter_mut().enumerate() {
            if (bi as u32) >= start && (bi as u32) < cont.0 {
                continue;
            }
            if BlockId(bi as u32) == cont {
                continue; // already rewritten
            }
            if BlockId(bi as u32) == block {
                // Only its phis can name the result (on a self-edge,
                // now from the continuation); the insts before the call
                // cannot.
                for inst in &mut blk.insts {
                    if matches!(inst.op, Op::Phi { .. }) {
                        replace_op(&mut inst.op, &subst);
                    }
                }
                continue;
            }
            for inst in &mut blk.insts {
                replace_op(&mut inst.op, &subst);
            }
            replace_term(&mut blk.term, &subst);
        }
        // Phi incoming on edges from the continuation was rewritten
        // with old_term uses, but phi operands live in the successor
        // blocks, which the loop above covers.
    }
    true
}

fn replace_val(val: &mut Val, map: &HashMap<VReg, Val>) {
    // A single lookup: the map mixes callee registers with caller
    // arguments, and chaining would treat a caller register as if it
    // were still a callee number.
    if let Val::Reg(r) = val {
        if let Some(new) = map.get(r) {
            *val = new.clone();
        }
    }
}

fn replace_op(op: &mut Op, map: &HashMap<VReg, Val>) {
    if map.is_empty() {
        return;
    }
    match op {
        Op::Bin { a, b, .. } | Op::ICmp { a, b, .. } | Op::FCmp { a, b, .. } => {
            replace_val(a, map);
            replace_val(b, map);
        }
        Op::FNeg { a, .. } | Op::Cast { a, .. } => replace_val(a, map),
        Op::Load { ptr, .. } | Op::MemZero { ptr, .. } => replace_val(ptr, map),
        Op::Store { val, ptr, .. } => {
            replace_val(val, map);
            replace_val(ptr, map);
        }
        Op::Alloca { count, .. } => {
            if let Some((_, v)) = count {
                replace_val(v, map);
            }
        }
        Op::PtrOff { base, .. } => replace_val(base, map),
        Op::PtrIndex { base, index, .. } => {
            replace_val(base, map);
            replace_val(index, map);
        }
        Op::Phi { incoming, .. } => incoming.iter_mut().for_each(|(v, _)| replace_val(v, map)),
        Op::Select { cond, a, b, .. } => {
            replace_val(cond, map);
            replace_val(a, map);
            replace_val(b, map);
        }
        Op::Call { callee, args, .. } => {
            if let Callee::Indirect(v) = callee {
                replace_val(v, map);
            }
            args.iter_mut().for_each(|(_, _, v)| replace_val(v, map));
        }
        Op::ExtractValue { agg, .. } => replace_val(agg, map),
        Op::InsertValue { agg, val, .. } => {
            replace_val(agg, map);
            replace_val(val, map);
        }
        Op::AtomicRmw { ptr, val, .. } => {
            replace_val(ptr, map);
            replace_val(val, map);
        }
        Op::CmpXchg {
            ptr, expected, new, ..
        } => {
            replace_val(ptr, map);
            replace_val(expected, map);
            replace_val(new, map);
        }
        Op::Fence { .. } => {}
    }
}

fn replace_term(term: &mut Term, map: &HashMap<VReg, Val>) {
    match term {
        Term::Ret(Some((_, v))) | Term::CondBr(v, ..) => replace_val(v, map),
        Term::Switch { val, .. } => replace_val(val, map),
        Term::IndirectBr { addr, .. } => replace_val(addr, map),
        Term::Ret(None) | Term::Br(_) | Term::Unreachable => {}
    }
}

fn remap_op_blocks(op: &mut Op, blocks: &HashMap<BlockId, BlockId>) {
    if let Op::Phi { incoming, .. } = op {
        for (_, b) in incoming {
            if let Some(&n) = blocks.get(b) {
                *b = n;
            }
        }
    }
}

fn remap_term_blocks(term: &mut Term, blocks: &HashMap<BlockId, BlockId>) {
    let map = |b: &mut BlockId| {
        if let Some(&n) = blocks.get(b) {
            *b = n;
        }
    };
    match term {
        Term::Br(b) => map(b),
        Term::CondBr(_, a, b) => {
            map(a);
            map(b);
        }
        Term::Switch { default, cases, .. } => {
            map(default);
            for (_, d) in cases {
                map(d);
            }
        }
        Term::IndirectBr { dests, .. } => {
            for d in dests {
                map(d);
            }
        }
        Term::Ret(_) | Term::Unreachable => {}
    }
}

fn retarget_phi_pred(func: &mut Function, succs: &[BlockId], from: BlockId, to: BlockId) {
    for &s in succs {
        for inst in &mut func.blocks[s.0 as usize].insts {
            if let Op::Phi { incoming, .. } = &mut inst.op {
                for (_, b) in incoming {
                    if *b == from {
                        *b = to;
                    }
                }
            } else {
                break;
            }
        }
    }
}

fn fresh_name(caller: &Function, pending: &[Block], hint: &str) -> String {
    let used = |name: &str| {
        caller.blocks.iter().any(|b| b.name == name) || pending.iter().any(|b| b.name == name)
    };
    if !used(hint) {
        return hint.to_string();
    }
    let mut i = 1u32;
    loop {
        let name = format!("{hint}.{i}");
        if !used(&name) {
            return name;
        }
        i += 1;
    }
}
