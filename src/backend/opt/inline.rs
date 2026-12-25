//! Function inlining at `-O1` (docs/BACKEND_DESIGN.md, section 11;
//! milestones M13 and M22).
//!
//! A direct call to a defined function is replaced by a copy of that
//! function's body. M13 inlined only small leaf functions; M22 widened
//! the pass to medium-sized functions, with calls of their own, chosen
//! by a cost model:
//!
//! - functions are visited bottom-up over the call graph of direct calls
//!   (Tarjan's strongly connected components, SIAM J. Computing 1972), so
//!   a callee is finished, with its own sites already inlined, before any
//!   caller copies it, and one level per site is enough; calls within a
//!   cycle (recursion, direct or through others) are never inlined, though
//!   a member of a cycle may be copied into a caller outside it;
//! - a callee qualifies by its estimated size (`cost`) and the site's
//!   estimated frequency: tiny ones ([`TINY_COST`]) at any site, small
//!   ([`SMALL_COST`]) and medium ([`MEDIUM_COST`]) ones only at sites that
//!   are not cold, internal functions with a single call site up to
//!   [`SINGLE_COST`] (their body is deleted afterwards), and
//!   `alwaysinline` ones up to [`ALWAYS_MAX`]; a callee with local
//!   variables in memory, or called from more than [`MANY_SITES`] places
//!   (unless tiny), only at sites that run at least as often as the
//!   caller's entry, which keeps code growth in single digits on the test
//!   programs (docs/BACKEND_PERF.md, M22);
//! - within a caller the sites are ranked by the static block
//!   frequencies of the M21 register allocator
//!   ([`super::super::regalloc::cost::block_freqs`]), then by size, and
//!   accepted while the caller's and the module's growth budgets last, as
//!   in Ayers, Gottlieb and Schooler, "Aggressive Inlining", PLDI 1997;
//! - callees keep their fixed-size `alloca`s: they move to the caller's
//!   entry block, where the frame gives them a fixed slot.
//!
//! Never inlined: `noinline`, `optnone`, `naked` and `returns_twice`
//! functions, variadic and weak definitions, functions with a `byval`
//! parameter, a dynamic `alloca`, an indirect branch or a taken block
//! address, and functions that call `setjmp` (or anything like it) or
//! read the frame (`llvm.stacksave`, `llvm.returnaddress`, ...). A caller
//! that calls `setjmp` only gets small leaf functions, as under M13.
//! Internal functions left without any reference are deleted. At `-O0`
//! only [`run_always_inline`] runs (M45): it inlines `alwaysinline`
//! callees and leaves every other call alone.

use std::collections::{HashMap, HashSet};

use super::super::bir::*;
use super::super::regalloc::cost::{block_freqs, loop_depths, ENTRY_FREQ};
use super::super::verify::{op_uses, term_uses};
use super::mem2reg::calls_setjmp;

/// A tiny callee, no larger than the call it replaces: inlined at any
/// legal site the budgets allow.
pub const TINY_COST: usize = 6;
/// A small callee: inlined where the site is not cold.
pub const SMALL_COST: usize = 16;
/// A medium callee: inlined where the site is not cold, unless the
/// caller is already very large ([`CALLER_MAX`]).
pub const MEDIUM_COST: usize = 40;
/// A hot or loop-site callee (even with more than `MANY_SITES` callers):
/// inlined under the caller and module growth budgets unless the caller
/// is already very large (M46).
pub const HOT_COST: usize = 96;
/// A small internal helper returning a two-field scalar aggregate such
/// as `{i64, i64}` (M46): inlined at hot sites (and in loops of large
/// callers) so its temporary return struct stays in registers.
pub const SMALL_AGG_COST: usize = 32;
/// An internal callee with a single call site in the module and its
/// address never taken: its body goes away once inlined.
pub const SINGLE_COST: usize = 320;
/// `-O2` medium callee cost threshold (M48).
pub const MEDIUM_COST_O2: usize = 80;
/// `-O2` hot/loop-site callee cost threshold (M48).
pub const HOT_COST_O2: usize = 160;
/// `-O2` single-site internal callee cost threshold (M48).
pub const SINGLE_COST_O2: usize = 2000;
/// M57 (`inline_o2_ext`): raised single-site internal callee cap (body is
/// deleted after inlining, so net module growth is 0).
const SINGLE_COST_O2_EXT: usize = 4000;
/// M57 (`inline_o2_ext`): max single-site internal callee cost allowed into
/// a `big` caller.
const SINGLE_BIG_MAX_O2_EXT: usize = 600;
/// `-O2` per-caller growth cap for small leaf callees exempted from the
/// 50% caller-growth cap (M48).
const SMALL_LEAF_BUDGET_O2: usize = 2048;
/// `-O2` scaled small-leaf per-caller growth cap under `inline_leaf_o2`
/// (M53): allows large callers with hundreds of small-leaf sites to inline
/// them while bounding worst-case code growth.
const SMALL_LEAF_BUDGET_MAX_O2: usize = 12288;
/// `-O2` minimum module growth budget (M48).
const MODULE_MIN_O2: usize = 8192;
/// Cap for `alwaysinline`, which ignores the growth budgets.
pub const ALWAYS_MAX: usize = 256;
/// A site is cold when its block runs less often than the caller's entry
/// divided by this.
const COLD_DIV: u64 = 8;
/// A callee called from more than this many places in the module is
/// copied (unless tiny) only where the site runs at least as often as
/// the caller's entry: a helper used everywhere would otherwise grow the
/// code most for the least gain.
const MANY_SITES: usize = 32;
/// Each caller may grow by half its own size, but at least this much.
const CALLER_MIN: usize = 256;
/// No medium or single-site inlining into a caller already this large:
/// register pressure and compile time in very large functions (the
/// interpreter loops) matter more than the calls saved.
const CALLER_MAX: usize = 8000;
/// The module may grow by a quarter of its size, but at least this much.
const MODULE_MIN: usize = 4096;
/// Bytes of `alloca` a callee may bring along, and a caller may receive.
const CALLEE_ALLOCA_MAX: u64 = 256;
const CALLER_ALLOCA_MAX: u64 = 2048;

#[derive(Clone, Copy)]
struct CalleeInfo {
    always: bool,
    leaf: bool,
    cold: bool,
    has_loop: bool,
    alloca_bytes: u64,
    /// Return terminators.
    rets: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    AlwaysOnly,
    O1,
    O2,
}

/// Inline legal call sites in every function of `module` (`-O1`).
/// Returns whether anything changed.
pub fn run(module: &mut Module) -> bool {
    run_mode(module, Mode::O1, false, false)
}

/// Inline legal call sites with broader `-O2` thresholds (M48).
/// Returns whether anything changed.
pub fn run_o2(module: &mut Module) -> bool {
    run_mode(module, Mode::O2, false, false)
}

/// Inline legal call sites at `-O2`, optionally enabling M53
/// `inline_leaf_o2` (small external-linkage leaf inlining at loop sites
/// and caller-scaled small-leaf budget).
pub fn run_o2_with(module: &mut Module, inline_leaf_o2: bool) -> bool {
    run_mode(module, Mode::O2, inline_leaf_o2, false)
}

/// Inline legal call sites at `-O2`, optionally enabling M53
/// `inline_leaf_o2` and M57 `inline_o2_ext` (single-site internal callees
/// up to 4000 cost / 600 into big callers, and small non-leaf fast-path
/// helper budget exemption).
pub fn run_o2_ext(module: &mut Module, inline_leaf_o2: bool, inline_o2_ext: bool) -> bool {
    run_mode(module, Mode::O2, inline_leaf_o2, inline_o2_ext)
}

/// Inline only `alwaysinline` callees in `module` (M45, `-O0`).
/// Returns whether anything changed.
pub fn run_always_inline(module: &mut Module) -> bool {
    if !module
        .funcs
        .iter()
        .any(|f| !f.is_declaration() && f.attrs.iter().any(|a| a == "alwaysinline"))
    {
        return false;
    }
    run_mode(module, Mode::AlwaysOnly, false, false)
}

fn run_mode(module: &mut Module, mode: Mode, inline_leaf_o2: bool, inline_o2_ext: bool) -> bool {
    let always_only = mode == Mode::AlwaysOnly;
    let taken = taken_labels(module);
    let index: HashMap<String, usize> = module
        .funcs
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.is_declaration())
        .map(|(i, f)| (f.name.clone(), i))
        .collect();
    let (order, scc) = bottom_up(module, &index);
    let max_cost = if mode == Mode::O2 {
        if inline_o2_ext {
            SINGLE_COST_O2_EXT
        } else {
            SINGLE_COST_O2
        }
    } else {
        SINGLE_COST
    };
    let mut callees: HashMap<String, CalleeInfo> = HashMap::new();
    for func in &module.funcs {
        if let Some(c) = can_inline(func, &taken, max_cost) {
            if !always_only || c.always {
                callees.insert(func.name.clone(), c);
            }
        }
    }
    let mut changed = false;
    if !callees.is_empty() {
        let sites = if always_only {
            HashMap::new()
        } else {
            site_counts(module)
        };
        let addr_taken = if inline_leaf_o2 {
            referenced_otherwise(module)
        } else {
            HashSet::new()
        };
        let mut costs: Vec<usize> = module.funcs.iter().map(cost).collect();
        let module_cost: usize = costs.iter().sum();
        let mut module_left = if mode == Mode::O2 {
            (module_cost / 2).max(MODULE_MIN_O2)
        } else {
            (module_cost / 4).max(MODULE_MIN)
        };
        for &i in &order {
            changed |= inline_into(
                module,
                i,
                &index,
                &scc,
                &callees,
                &sites,
                &addr_taken,
                &mut costs,
                &mut module_left,
                mode,
                inline_leaf_o2,
                inline_o2_ext,
            );
            // The finished body (allocas hoisted, calls added) is what
            // later callers copy: judge it again.
            let name = module.funcs[i].name.clone();
            match can_inline(&module.funcs[i], &taken, max_cost) {
                Some(info) if !always_only || info.always => {
                    callees.insert(name, info);
                }
                _ => {
                    callees.remove(&name);
                }
            }
        }
    }
    if always_only {
        if changed {
            remove_dead_always_inline(module);
        }
        changed
    } else {
        changed | remove_dead(module)
    }
}

/// Decide and perform the inlining into function `i`.
#[allow(clippy::too_many_arguments)]
fn inline_into(
    module: &mut Module,
    i: usize,
    index: &HashMap<String, usize>,
    scc: &[usize],
    callees: &HashMap<String, CalleeInfo>,
    sites: &HashMap<String, usize>,
    addr_taken: &HashSet<String>,
    costs: &mut [usize],
    module_left: &mut usize,
    mode: Mode,
    inline_leaf_o2: bool,
    inline_o2_ext: bool,
) -> bool {
    let always_only = mode == Mode::AlwaysOnly;
    let o2 = mode == Mode::O2;
    let medium_cost = if o2 { MEDIUM_COST_O2 } else { MEDIUM_COST };
    let hot_cost = if o2 { HOT_COST_O2 } else { HOT_COST };
    let single_cost = if o2 {
        if inline_o2_ext {
            SINGLE_COST_O2_EXT
        } else {
            SINGLE_COST_O2
        }
    } else {
        SINGLE_COST
    };
    let caller = &module.funcs[i];
    let setjmp = calls_setjmp(caller);
    let caller_cost = costs[i];
    let big = caller_cost > CALLER_MAX;
    let mut profile: Option<(Vec<u32>, Vec<u64>)> = None;
    struct Cand {
        block: usize,
        inst: usize,
        callee: usize,
        always: bool,
        single_internal: bool,
        small_helper: bool,
        freq: u64,
        cost: usize,
        growth: usize,
        alloca: u64,
    }
    let mut cands: Vec<Cand> = Vec::new();
    for (bi, block) in caller.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            let Op::Call {
                callee: Callee::Direct(name),
                ..
            } = &inst.op
            else {
                continue;
            };
            if *name == caller.name {
                continue;
            }
            let (Some(c), Some(&ci)) = (callees.get(name), index.get(name)) else {
                continue;
            };
            // Never within a cycle of calls (recursion): the copy would
            // be of a function not yet finished, and could unfold the
            // cycle once per caller.
            if scc[ci] == scc[i] {
                continue;
            }
            let callee_fn = &module.funcs[ci];
            if !site_matches(inst, callee_fn)
                || (inst.def.is_some() && !result_ok(&callee_fn.ret, c.rets))
            {
                continue;
            }
            let cost = costs[ci];
            let small_leaf = c.leaf && c.alloca_bytes == 0 && cost <= SMALL_COST;
            let small_helper =
                small_leaf || (inline_o2_ext && c.alloca_bytes == 0 && cost <= SMALL_COST);
            if setjmp && !small_leaf {
                continue;
            }
            let (depths, freqs) = profile.get_or_insert_with(|| {
                let d = loop_depths(caller);
                let f = block_freqs(caller, &d);
                (d, f)
            });
            let in_loop = depths.get(bi).copied().unwrap_or(0) > 0;
            let freq = *freqs.get(bi).unwrap_or(&1);
            let hot = freq >= ENTRY_FREQ || in_loop;
            let many = sites.get(name).copied().unwrap_or(0) > MANY_SITES;
            let internal = matches!(callee_fn.linkage, Linkage::Internal | Linkage::Private);
            // M53 (`inline_leaf_o2`): at `-O2` only, allow small leaf callees
            // defined in the same module whose address never escapes to be
            // treated as warm at loop call sites regardless of external linkage.
            let leaf_o2_ok = inline_leaf_o2 && small_leaf && !addr_taken.contains(name);
            // A call inside a loop counts as warm, but only for a callee
            // that cannot be preempted (or a narrow same-module small leaf
            // under `inline_leaf_o2`).
            let warm = freq * COLD_DIV >= ENTRY_FREQ || (in_loop && (internal || leaf_o2_ok));
            let single_internal = internal && sites.get(name) == Some(&1);
            let small_agg = internal
                && !c.cold
                && cost <= SMALL_AGG_COST
                && c.alloca_bytes <= 64
                && is_small_agg_ret(&callee_fn.ret);
            let ok = if always_only {
                c.always && cost <= ALWAYS_MAX
            } else if c.always {
                cost <= ALWAYS_MAX
            } else if (small_agg && hot && (!big || in_loop))
                || (inline_o2_ext
                    && single_internal
                    && cost <= single_cost
                    && (!big || cost <= SINGLE_BIG_MAX_O2_EXT))
            {
                true
            } else if c.alloca_bytes > 0 && !hot {
                // The callee's locals stay in memory in the caller too;
                // copying them pays only where the call is hot.
                false
            } else if cost <= TINY_COST {
                true
            } else if many && !hot {
                false
            } else if cost <= SMALL_COST {
                warm
            } else if big || c.cold {
                false
            } else if (cost <= medium_cost && warm)
                || (internal && cost <= hot_cost && hot && (!c.has_loop || in_loop))
            {
                true
            } else {
                cost <= single_cost
                    && single_internal
                    && (o2 || !c.has_loop || caller_cost <= 64 || in_loop)
            };
            if ok {
                cands.push(Cand {
                    block: bi,
                    inst: ii,
                    callee: ci,
                    always: c.always,
                    single_internal,
                    small_helper,
                    freq,
                    cost,
                    growth: growth(inst, callee_fn, cost, c.rets),
                    alloca: c.alloca_bytes,
                });
            }
        }
    }
    if cands.is_empty() {
        return false;
    }
    // Rank: alwaysinline first, then hotter sites, then smaller callees,
    // then program position, so the choice is deterministic.
    cands.sort_by(|a, b| {
        b.always
            .cmp(&a.always)
            .then(b.freq.cmp(&a.freq))
            .then(a.cost.cmp(&b.cost))
            .then((a.block, a.inst).cmp(&(b.block, b.inst)))
    });
    let mut caller_left = (caller_cost / 2).max(CALLER_MIN);
    let mut small_leaf_left = if inline_leaf_o2 {
        SMALL_LEAF_BUDGET_O2
            .max(caller_cost)
            .min(SMALL_LEAF_BUDGET_MAX_O2)
    } else {
        SMALL_LEAF_BUDGET_O2
    };
    let mut alloca_left = CALLER_ALLOCA_MAX;
    let mut chosen: Vec<&Cand> = Vec::new();
    for c in &cands {
        if c.alloca > alloca_left {
            continue;
        }
        let growth = c.growth;
        if !c.always {
            if c.single_internal {
                // Body is deleted after inlining: net module growth is 0.
                if growth > caller_left.max(single_cost) {
                    continue;
                }
                caller_left = caller_left.saturating_sub(growth);
            } else if o2 && c.small_helper {
                // At -O2, exempt small leaf helpers (<= SMALL_COST, no
                // allocas) from the strict 50% caller-growth cap, bounded
                // by SMALL_LEAF_BUDGET_O2 and the module budget.
                if growth > small_leaf_left || growth > *module_left {
                    continue;
                }
                small_leaf_left -= growth;
                caller_left = caller_left.saturating_sub(growth);
                *module_left -= growth;
            } else {
                if growth > caller_left || growth > *module_left {
                    continue;
                }
                caller_left -= growth;
                *module_left -= growth;
            }
        }
        alloca_left -= c.alloca;
        chosen.push(c);
    }
    if chosen.is_empty() {
        return false;
    }
    // Inlining a site moves the instructions after it into a new block
    // at the end, so going backwards keeps the other sites' positions.
    chosen.sort_by(|a, b| (b.block, b.inst).cmp(&(a.block, a.inst)));
    let bodies: HashMap<usize, Function> = chosen
        .iter()
        .map(|c| (c.callee, module.funcs[c.callee].clone()))
        .collect();
    let caller = &mut module.funcs[i];
    let mut names: HashSet<String> = caller.blocks.iter().map(|b| b.name.clone()).collect();
    let mut subst: HashMap<VReg, Val> = HashMap::new();
    let mut hoisted: Vec<Inst> = Vec::new();
    for c in &chosen {
        let body = &bodies[&c.callee];
        inline_site(
            caller,
            BlockId(c.block as u32),
            c.inst,
            body,
            &mut names,
            &mut subst,
            &mut hoisted,
        );
    }
    if !subst.is_empty() {
        resolve(&mut subst);
        for blk in &mut caller.blocks {
            for inst in &mut blk.insts {
                replace_op(&mut inst.op, &subst);
            }
            replace_term(&mut blk.term, &subst);
        }
    }
    if !hoisted.is_empty() {
        caller.blocks[0].insts.splice(0..0, hoisted);
    }
    costs[i] = cost(caller);
    true
}

/// The net size a copy of `callee` (of size `cost`) adds at the call
/// `inst`, in the units of [`cost`]: the body and the continuation
/// block, less the call, plus what joining the result of several
/// returns takes (a phi, or for a struct an extract per return, a phi
/// and an insert per field).
fn growth(inst: &Inst, callee: &Function, cost: usize, rets: usize) -> usize {
    let call = inst_cost(&inst.op);
    let join = if inst.def.is_none() || rets < 2 {
        0
    } else if phi_ok(&callee.ret) {
        1
    } else if let Ty::Struct(fields, _) = &callee.ret {
        fields.len() * (rets + 2)
    } else {
        0
    };
    (cost + 1 + join).saturating_sub(call)
}

/// Follow chains in `subst` (a call result replaced by another call's
/// result), so one lookup gives the final value.
fn resolve(subst: &mut HashMap<VReg, Val>) {
    let keys: Vec<VReg> = subst.keys().copied().collect();
    for k in keys {
        let mut v = subst[&k].clone();
        let mut steps = 0;
        while let Val::Reg(r) = v {
            match subst.get(&r) {
                Some(n) if steps < subst.len() => {
                    v = n.clone();
                    steps += 1;
                }
                _ => break,
            }
        }
        subst.insert(k, v);
    }
}

/// Whether the call's types agree with the callee's definition (an
/// unprototyped or mismatched call is left alone).
fn site_matches(inst: &Inst, callee: &Function) -> bool {
    let Op::Call { ret, sig, args, .. } = &inst.op else {
        return false;
    };
    if sig.is_some() || args.len() != callee.params.len() {
        return false;
    }
    if args.iter().any(|(_, attrs, _)| attrs.byval.is_some()) {
        return false;
    }
    if args
        .iter()
        .zip(&callee.params)
        .any(|((ty, _, _), p)| *ty != p.ty)
    {
        return false;
    }
    *ret == callee.ret || (inst.def.is_none() && *ret == Ty::Void)
}

/// Direct call sites per callee name, over the whole module.
fn site_counts(module: &Module) -> HashMap<String, usize> {
    let mut n = HashMap::new();
    for f in &module.funcs {
        for b in &f.blocks {
            for inst in &b.insts {
                if let Op::Call {
                    callee: Callee::Direct(name),
                    ..
                } = &inst.op
                {
                    *n.entry(name.clone()).or_insert(0) += 1;
                }
            }
        }
    }
    // An address taken elsewhere is another way in: never "single".
    for name in referenced_otherwise(module) {
        *n.entry(name).or_insert(0) += 2;
    }
    n
}

/// Defined functions in bottom-up order (callees first), and for each
/// function the number of its strongly connected component in the graph
/// of direct calls; a function calling itself gets a component of its
/// own that no other function shares, and its calls to itself are never
/// inlined because caller and callee then share the component. Tarjan's
/// algorithm, iterative so deep call graphs cannot overflow the stack.
fn bottom_up(module: &Module, index: &HashMap<String, usize>) -> (Vec<usize>, Vec<usize>) {
    let n = module.funcs.len();
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, f) in module.funcs.iter().enumerate() {
        let mut seen = HashSet::new();
        for b in &f.blocks {
            for inst in &b.insts {
                if let Op::Call {
                    callee: Callee::Direct(name),
                    ..
                } = &inst.op
                {
                    if let Some(&j) = index.get(name) {
                        if j != i && seen.insert(j) {
                            succs[i].push(j);
                        }
                    }
                }
            }
        }
    }
    let mut order = Vec::new();
    let mut scc = (0..n).collect::<Vec<usize>>();
    let mut num = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut counter = 0usize;
    for root in 0..n {
        if num[root] != usize::MAX || module.funcs[root].is_declaration() {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        num[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(root);
        on[root] = true;
        while let Some(&mut (v, ref mut next)) = work.last_mut() {
            if *next < succs[v].len() {
                let w = succs[v][*next];
                *next += 1;
                if num[w] == usize::MAX {
                    num[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on[w] = true;
                    work.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(num[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(u, _)) = work.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == num[v] {
                let mut comp = Vec::new();
                loop {
                    let w = stack.pop().expect("Tarjan stack");
                    on[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                for &w in &comp {
                    scc[w] = v;
                }
                comp.sort_unstable();
                order.extend(comp);
            }
        }
    }
    (order, scc)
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
                for v in op_uses(&inst.op) {
                    visit(v);
                }
            }
            for v in term_uses(&block.term) {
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

/// Calls a callee must not make: they read or change the frame the
/// copy would share with its caller.
fn frame_intrinsic(name: &str) -> bool {
    [
        "llvm.stacksave",
        "llvm.stackrestore",
        "llvm.returnaddress",
        "llvm.addressofreturnaddress",
        "llvm.frameaddress",
        "llvm.va_start",
        "llvm.sponentry",
    ]
    .iter()
    .any(|p| name.starts_with(p))
}

/// The callee's properties if this function may be inlined at all.
fn can_inline(func: &Function, taken: &HashSet<String>, max_cost: usize) -> Option<CalleeInfo> {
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
    if func.attrs.iter().any(|a| {
        matches!(
            a.as_str(),
            "noinline" | "optnone" | "naked" | "returns_twice"
        )
    }) {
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
    if calls_setjmp(func) {
        return None;
    }
    let mut leaf = true;
    let mut alloca_bytes = 0u64;
    for (bi, block) in func.blocks.iter().enumerate() {
        if matches!(block.term, Term::IndirectBr { .. }) || term_has_blockaddr(&block.term) {
            return None;
        }
        for inst in &block.insts {
            match &inst.op {
                Op::Call { callee, .. } => match callee {
                    // A label the template defines would be defined again
                    // by each copy (and by the original): the assembler
                    // would reject the duplicates.
                    Callee::Asm { template, .. } if template.contains(&b':') => return None,
                    Callee::Asm { .. } => {}
                    Callee::Direct(name) if frame_intrinsic(name) => return None,
                    _ => leaf = false,
                },
                // Only fixed-size entry-block allocas get a fixed frame
                // slot; any other is dynamic and would lower %rsp on
                // each pass through the copy.
                // An alignment above 16 also reserves up to `align - 16`
                // spare bytes in the frame (frame.rs).
                Op::Alloca {
                    size,
                    align,
                    count: None,
                } if bi == 0 => alloca_bytes += (*size).max(1) + align.saturating_sub(16),
                Op::Alloca { .. } => return None,
                _ => {}
            }
            if op_has_blockaddr(&inst.op) {
                return None;
            }
        }
    }
    if alloca_bytes > CALLEE_ALLOCA_MAX {
        return None;
    }
    let always = func.attrs.iter().any(|a| a == "alwaysinline");
    let cold = func.attrs.iter().any(|a| a == "cold");
    let cap = if always { ALWAYS_MAX } else { max_cost };
    if cost(func) > cap {
        return None;
    }
    let rets = func
        .blocks
        .iter()
        .filter(|b| matches!(b.term, Term::Ret(_)))
        .count();
    let has_loop = loop_depths(func).iter().any(|&d| d > 0);
    Some(CalleeInfo {
        rets,
        always,
        leaf,
        cold,
        has_loop,
        alloca_bytes,
    })
}

/// Small two-field scalar aggregate return (such as `{i64, i64}`).
fn is_small_agg_ret(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Struct(fields, _)
            if fields.len() == 2
                && fields
                    .iter()
                    .all(|f| matches!(f, Ty::Int(_) | Ty::Ptr | Ty::F32 | Ty::F64))
    )
}

/// Types a phi may carry in the back end.
fn phi_ok(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int(_) | Ty::Ptr | Ty::F32 | Ty::F64 | Ty::F80 | Ty::Vector(..)
    )
}

/// Whether a call's result can be joined from `rets` returns: a phi of
/// the type, or of each field of a flat struct.
fn result_ok(ty: &Ty, rets: usize) -> bool {
    match ty {
        _ if rets == 1 => true,
        Ty::Struct(fields, _) if rets > 1 && !fields.is_empty() => fields
            .iter()
            .all(|f| matches!(f, Ty::Int(_) | Ty::Ptr | Ty::F32 | Ty::F64 | Ty::F80)),
        _ => rets > 1 && phi_ok(ty),
    }
}

fn op_has_blockaddr(op: &Op) -> bool {
    op_uses(op).iter().any(|v| matches!(v, Val::BlockAddr(..)))
}

fn term_has_blockaddr(term: &Term) -> bool {
    term_uses(term)
        .iter()
        .any(|v| matches!(v, Val::BlockAddr(..)))
}

/// The size estimate of a function: one per terminator and per
/// instruction, except that a call counts two plus one per argument (the
/// argument moves), a `memcpy`/`memmove`/`memset` intrinsic four (it
/// becomes several moves), and an `alloca` nothing (a frame slot).
fn cost(func: &Function) -> usize {
    func.blocks
        .iter()
        .map(|b| 1 + b.insts.iter().map(|i| inst_cost(&i.op)).sum::<usize>())
        .sum()
}

fn inst_cost(op: &Op) -> usize {
    match op {
        Op::Call {
            callee: Callee::Direct(n),
            ..
        } if n.starts_with("llvm.memcpy")
            || n.starts_with("llvm.memmove")
            || n.starts_with("llvm.memset") =>
        {
            4
        }
        Op::Call { args, .. } => 2 + args.len(),
        Op::Alloca { .. } => 0,
        _ => 1,
    }
}

/// Names referenced other than as the target of a direct call: symbol
/// and block-address operands, data relocations (block addresses in
/// static jump tables included), aliases, constructors and destructors,
/// `llvm.used`.
fn referenced_otherwise(module: &Module) -> HashSet<String> {
    let mut names = HashSet::new();
    for f in &module.funcs {
        for b in &f.blocks {
            for inst in &b.insts {
                for v in op_uses(&inst.op) {
                    if let Val::Sym(name, _) | Val::BlockAddr(name, _) = v {
                        names.insert(name.clone());
                    }
                }
            }
            for v in term_uses(&b.term) {
                if let Val::Sym(name, _) | Val::BlockAddr(name, _) = v {
                    names.insert(name.clone());
                }
            }
        }
    }
    for g in &module.globals {
        if let Some(init) = &g.init {
            for rel in &init.relocs {
                let (RelocTarget::Sym(name) | RelocTarget::Block(name, _)) = &rel.target;
                names.insert(name.clone());
            }
        }
    }
    names.extend(module.aliases.iter().map(|a| a.target.clone()));
    names.extend(module.ctors.iter().map(|s| s.func.clone()));
    names.extend(module.dtors.iter().map(|s| s.func.clone()));
    names.extend(module.used.iter().cloned());
    names
}

/// Delete internal function definitions nothing refers to any more
/// (their every call was inlined), until none is left. Returns whether
/// any went.
fn remove_dead(module: &mut Module) -> bool {
    let mut removed = false;
    loop {
        let mut live = referenced_otherwise(module);
        let mut asm_text: Vec<String> = Vec::new();
        for f in &module.funcs {
            for b in &f.blocks {
                for inst in &b.insts {
                    if let Op::Call { callee, .. } = &inst.op {
                        match callee {
                            Callee::Direct(name) => {
                                // A function's call to itself does not keep it.
                                if *name != f.name {
                                    live.insert(name.clone());
                                }
                            }
                            Callee::Asm { template, .. } => {
                                asm_text.push(String::from_utf8_lossy(template).into_owned())
                            }
                            Callee::Indirect(_) => {}
                        }
                    }
                }
            }
        }
        let before = module.funcs.len();
        module.funcs.retain(|f| {
            f.is_declaration()
                || !matches!(f.linkage, Linkage::Internal | Linkage::Private)
                || f.section.is_some()
                || f.attrs.iter().any(|a| a == "used")
                || live.contains(&f.name)
                || asm_text.iter().any(|t| t.contains(f.name.as_str()))
        });
        if module.funcs.len() == before {
            return removed;
        }
        removed = true;
    }
}

/// At `-O0` (M45), drop `alwaysinline` helpers (`internal`, `private`, or
/// `available_externally`) whose every call site was inlined, while leaving
/// ordinary unused `static` functions untouched.
fn remove_dead_always_inline(module: &mut Module) {
    loop {
        let mut live = referenced_otherwise(module);
        let mut asm_text: Vec<String> = Vec::new();
        for f in &module.funcs {
            for b in &f.blocks {
                for inst in &b.insts {
                    if let Op::Call { callee, .. } = &inst.op {
                        match callee {
                            Callee::Direct(name) => {
                                if *name != f.name {
                                    live.insert(name.clone());
                                }
                            }
                            Callee::Asm { template, .. } => {
                                asm_text.push(String::from_utf8_lossy(template).into_owned())
                            }
                            Callee::Indirect(_) => {}
                        }
                    }
                }
            }
        }
        let before = module.funcs.len();
        module.funcs.retain(|f| {
            f.is_declaration()
                || !f.attrs.iter().any(|a| a == "alwaysinline")
                || !matches!(
                    f.linkage,
                    Linkage::Internal | Linkage::Private | Linkage::AvailableExternally
                )
                || f.section.is_some()
                || f.attrs.iter().any(|a| a == "used")
                || live.contains(&f.name)
                || asm_text.iter().any(|t| t.contains(f.name.as_str()))
        });
        if module.funcs.len() == before {
            return;
        }
    }
}

/// Replace the call at `inst` in `block` by a copy of `callee`. The
/// call's result, when the callee has a single return, is recorded in
/// `subst` for the caller to rewrite once at the end; the callee's
/// entry-block allocas are appended to `hoisted` for the caller's entry
/// block. `names` holds the caller's block names.
fn inline_site(
    caller: &mut Function,
    block: BlockId,
    inst: usize,
    callee: &Function,
    names: &mut HashSet<String>,
    subst: &mut HashMap<VReg, Val>,
    hoisted: &mut Vec<Inst>,
) {
    let call = caller.blocks[block.0 as usize].insts[inst].clone();
    let (def, ret_ty, args) = match call.op {
        Op::Call { ret, args, .. } => (call.def, ret, args),
        _ => unreachable!("site is a call"),
    };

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
    let mut rets: Vec<(Val, BlockId)> = Vec::new();
    for (idx, src) in callee.blocks.iter().enumerate() {
        let name = fresh_name(names, &format!("{}.{}.{}", callee.name, block.0, src.name));
        let mut insts = Vec::with_capacity(src.insts.len());
        for inst in &src.insts {
            let mut inst = inst.clone();
            if let Some(d) = inst.def {
                if let Some(Val::Reg(r)) = regs.get(&d) {
                    inst.def = Some(*r);
                }
            }
            replace_op(&mut inst.op, &regs);
            remap_op_blocks(&mut inst.op, &blocks);
            if idx == 0 && matches!(inst.op, Op::Alloca { count: None, .. }) {
                hoisted.push(inst);
            } else {
                insts.push(inst);
            }
        }
        let term = match &src.term {
            Term::Ret(None) => Term::Br(cont),
            Term::Ret(Some((_, v))) => {
                let mut val = v.clone();
                replace_val(&mut val, &regs);
                rets.push((val, blocks[&BlockId(idx as u32)]));
                Term::Br(cont)
            }
            other => {
                let mut term = other.clone();
                replace_term(&mut term, &regs);
                remap_term_blocks(&mut term, &blocks);
                term
            }
        };
        new_blocks.push(Block {
            name,
            insts,
            term,
            weights: Vec::new(),
        });
    }
    // M36: the callee's branch weights, by the copies' names.
    let renamed: HashMap<&str, &str> = callee
        .blocks
        .iter()
        .zip(&new_blocks)
        .map(|(s, n)| (s.name.as_str(), n.name.as_str()))
        .collect();
    let weights: Vec<Vec<(String, u32)>> = callee
        .blocks
        .iter()
        .map(|s| {
            s.weights
                .iter()
                .filter_map(|(to, w)| renamed.get(to.as_str()).map(|n| (n.to_string(), *w)))
                .collect()
        })
        .collect();
    for (n, w) in new_blocks.iter_mut().zip(weights) {
        n.weights = w;
    }

    let rest: Vec<Inst> = caller.blocks[block.0 as usize].insts.split_off(inst + 1);
    caller.blocks[block.0 as usize].insts.pop(); // the call
    let old_term = std::mem::replace(&mut caller.blocks[block.0 as usize].term, Term::Br(entry));
    let succs = old_term.successors();
    let cont_name = fresh_name(
        names,
        &format!("{}.after", caller.blocks[block.0 as usize].name),
    );
    retarget_phi_pred(caller, &succs, block, cont);

    let mut cont_insts = rest;
    if let Some(r) = def {
        if rets.len() == 1 {
            subst.insert(r, rets[0].0.clone());
        } else if !rets.is_empty() && phi_ok(&ret_ty) {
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
        } else if let Ty::Struct(fields, _) = &ret_ty {
            // The back end keeps no aggregate in a phi: each returning
            // block takes the fields apart, the continuation joins each
            // field and puts the struct together again.
            let mut head = Vec::new();
            let mut agg = Val::Poison;
            for (k, fty) in fields.iter().enumerate() {
                let mut incoming = Vec::new();
                for (val, from) in &rets {
                    let part = VReg(caller.vreg_types.len() as u32);
                    caller.vreg_types.push(fty.clone());
                    let at = (from.0 - start) as usize;
                    new_blocks[at].insts.push(Inst {
                        def: Some(part),
                        op: Op::ExtractValue {
                            agg_ty: ret_ty.clone(),
                            agg: val.clone(),
                            index: k as u32,
                        },
                    });
                    incoming.push((Val::Reg(part), *from));
                }
                let joined = VReg(caller.vreg_types.len() as u32);
                caller.vreg_types.push(fty.clone());
                head.insert(
                    k,
                    Inst {
                        def: Some(joined),
                        op: Op::Phi {
                            ty: fty.clone(),
                            incoming,
                        },
                    },
                );
                let whole = if k + 1 == fields.len() {
                    r
                } else {
                    let v = VReg(caller.vreg_types.len() as u32);
                    caller.vreg_types.push(ret_ty.clone());
                    v
                };
                head.push(Inst {
                    def: Some(whole),
                    op: Op::InsertValue {
                        agg_ty: ret_ty.clone(),
                        agg,
                        val_ty: fty.clone(),
                        val: Val::Reg(joined),
                        index: k as u32,
                    },
                });
                agg = Val::Reg(whole);
            }
            cont_insts.splice(0..0, head);
        } else {
            // The callee never returns: nothing can use the result
            // (every path reaching a use went through the call), but
            // keep the register defined for the verifier.
            subst.insert(r, Val::Undef);
        }
    }

    caller.blocks.extend(new_blocks);
    let cont_weights = std::mem::take(&mut caller.blocks[block.0 as usize].weights);
    caller.blocks.push(Block {
        name: cont_name,
        insts: cont_insts,
        term: old_term,
        weights: cont_weights,
    });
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

fn fresh_name(names: &mut HashSet<String>, hint: &str) -> String {
    let mut name = hint.to_string();
    let mut i = 1u32;
    while names.contains(&name) {
        name = format!("{hint}.{i}");
        i += 1;
    }
    names.insert(name.clone());
    name
}
