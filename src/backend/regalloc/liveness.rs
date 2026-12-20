//! Live intervals for linear scan (docs/BACKEND_DESIGN.md, section 6).
//!
//! The blocks are numbered in reverse postorder (then any unreachable
//! block, in index order), and in each block its `phi`s share one
//! position at the top, then each other instruction has its own, then the
//! terminator. Parameters are defined at position 0, before the first
//! block. Numbering in `func.blocks` order is not enough: inlining can
//! list a continuation before the inlined body, so a later executed use
//! would otherwise have an earlier position than a definition that always
//! precedes it, and a home would be reused too soon (Poletto and Sarkar,
//! "Linear Scan Register Allocation", 1999, number instructions in a
//! linearization of the CFG).
//!
//! Which values are live on entry to and exit from each block is the
//! usual backward data-flow solution, iterated to a fixed point: a value
//! is live on entry if the block reads it before defining it, or if it is
//! live on exit and the block does not define it; it is live on exit if a
//! successor has it live on entry or a successor's `phi` takes it on the
//! edge from this block. A `phi` is defined at the top of its block, and
//! also at the end of each predecessor, where code generation writes the
//! copy on the edge ([`super::super::isel`]), so it never shares a
//! register with a value still live there.
//!
//! A value's interval is the smallest range of positions covering its
//! definition, its uses and every block boundary where it is live: one
//! range per value, as Poletto and Sarkar's linear scan uses. It is
//! longer than the value's real lifetime where the blocks of a loop are
//! not contiguous, never shorter.

use std::collections::HashSet;

use super::super::bir::*;
use super::super::isel::is_pair;
use super::super::verify::{
    op_uses, predecessors, reverse_postorder, term_and_edge_uses, term_uses,
};

/// One value's interval: `[start, end]` positions, both inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub reg: VReg,
    pub start: u32,
    pub end: u32,
}

/// A set of dense indices.
#[derive(Clone)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    fn get(&self, i: usize) -> bool {
        (self.0[i / 64] >> (i % 64)) & 1 == 1
    }
    /// `self |= other`; returns whether `self` changed.
    fn union(&mut self, other: &Bits) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            let new = *a | b;
            changed |= new != *a;
            *a = new;
        }
        changed
    }
    /// The members in increasing order, skipping empty words.
    fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &word)| {
            let mut rest = word;
            std::iter::from_fn(move || {
                if rest == 0 {
                    return None;
                }
                let bit = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                Some(w * 64 + bit)
            })
        })
    }
}

/// The order live-interval positions follow: a reverse postorder of the
/// reachable blocks, then any unreachable blocks in index order.
///
/// M27: the depth-first walk visits the successors that leave a block's
/// innermost loop before the ones that stay in it, so in the reverse
/// postorder a loop's blocks come together, right after its header,
/// instead of after all the code that follows the loop (a conditional
/// branch lists the loop body first, and a walk in that order finishes
/// the body first, placing it last). With the body after the following
/// code, every value carried round the loop looks live through that
/// code too, and linear scan allocates those intervals as if they
/// overlapped (Wimmer and Mössenböck, "Optimized Interval Splitting in
/// a Linear Scan Register Allocator", VEE 2005, also number the blocks
/// of a loop contiguously). Any reverse postorder keeps every forward
/// edge forward, which is all the users of this order rely on.
pub fn program_order(func: &Function) -> Vec<BlockId> {
    if let Some(order) = cached_order(func) {
        return order;
    }
    loop_order(func)
}

thread_local! {
    /// The order of the function being compiled, set by
    /// [`with_program_order`]: `(address of the function, its order)`.
    static ORDER: std::cell::RefCell<Option<(usize, Vec<BlockId>)>> =
        const { std::cell::RefCell::new(None) };
}

fn cached_order(func: &Function) -> Option<Vec<BlockId>> {
    let key = func as *const Function as usize;
    ORDER.with(|o| {
        o.borrow()
            .as_ref()
            .filter(|(k, order)| *k == key && order.len() == func.blocks.len())
            .map(|(_, order)| order.clone())
    })
}

/// Run `f` with [`program_order`] of `func` computed once (instruction
/// selection and the allocator ask for it many times; `func` must not
/// change inside `f`).
pub fn with_program_order<T>(func: &Function, f: impl FnOnce() -> T) -> T {
    let order = program_order(func);
    let key = func as *const Function as usize;
    let old = ORDER.with(|o| o.replace(Some((key, order))));
    let out = f();
    ORDER.with(|o| *o.borrow_mut() = old);
    out
}

/// Blocks in loop order: see [`program_order`].
fn loop_order(func: &Function) -> Vec<BlockId> {
    let nb = func.blocks.len();
    let loops = super::cost::natural_loops(func);
    if loops.is_empty() {
        return plain_order(func);
    }
    // Innermost loop of each block: bodies assigned largest first, so a
    // nested loop's (smaller) body overrides. A loop's parent is the
    // innermost loop of its header before its own body is assigned.
    let mut by_size: Vec<usize> = (0..loops.len()).collect();
    by_size.sort_by_key(|&l| std::cmp::Reverse(loops[l].body.len()));
    let mut inner = vec![usize::MAX; nb];
    let mut parent = vec![usize::MAX; loops.len()];
    for &l in &by_size {
        parent[l] = inner[loops[l].header];
        for &b in &loops[l].body {
            inner[b] = l;
        }
    }
    // Euler tour of the loop tree: `l` contains `m` iff
    // tin[l] <= tin[m] && tout[m] <= tout[l].
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); loops.len()];
    let mut roots = Vec::new();
    for l in 0..loops.len() {
        if parent[l] == usize::MAX {
            roots.push(l);
        } else {
            kids[parent[l]].push(l);
        }
    }
    let (mut tin, mut tout) = (vec![0usize; loops.len()], vec![0usize; loops.len()]);
    let mut clock = 0;
    for r in roots {
        let mut walk = vec![(r, 0usize)];
        tin[r] = clock;
        clock += 1;
        while let Some((l, next)) = walk.pop() {
            if let Some(&k) = kids[l].get(next) {
                walk.push((l, next + 1));
                tin[k] = clock;
                clock += 1;
                walk.push((k, 0));
            } else {
                tout[l] = clock;
                clock += 1;
            }
        }
    }
    let stays = |b: usize, s: usize| {
        let l = inner[b];
        if l == usize::MAX {
            return true;
        }
        let m = inner[s];
        m != usize::MAX && tin[l] <= tin[m] && tout[m] <= tout[l]
    };
    let mut seen = vec![false; nb];
    let mut order = Vec::with_capacity(nb);
    // Each frame: the block and its successors in visiting order.
    let mut stack: Vec<(usize, Vec<usize>, usize)> = Vec::new();
    let visit_list = |b: usize| -> Vec<usize> {
        let succs: Vec<usize> = func.blocks[b]
            .term
            .successors()
            .iter()
            .map(|s| s.0 as usize)
            .filter(|&s| s < nb)
            .collect();
        let mut list: Vec<usize> = succs.iter().copied().filter(|&s| !stays(b, s)).collect();
        list.extend(succs.iter().copied().filter(|&s| stays(b, s)));
        list
    };
    seen[0] = true;
    stack.push((0, visit_list(0), 0));
    while let Some((b, list, next)) = stack.pop() {
        if let Some(&s) = list.get(next) {
            stack.push((b, list, next + 1));
            if !seen[s] {
                seen[s] = true;
                let l = visit_list(s);
                stack.push((s, l, 0));
            }
        } else {
            order.push(BlockId(b as u32));
        }
    }
    order.reverse();
    for (i, is_seen) in seen.iter().enumerate() {
        if !is_seen {
            order.push(BlockId(i as u32));
        }
    }
    order
}

/// Reverse postorder with successors visited in order, then any
/// unreachable blocks in index order (the order before M27).
pub fn plain_order(func: &Function) -> Vec<BlockId> {
    if func.blocks.is_empty() {
        return Vec::new();
    }
    let mut order = reverse_postorder(func);
    let mut seen = vec![false; func.blocks.len()];
    for &b in &order {
        seen[b.0 as usize] = true;
    }
    for (i, is_seen) in seen.iter().enumerate() {
        if !is_seen {
            order.push(BlockId(i as u32));
        }
    }
    order
}

/// `top[b]` is the shared phi position of block `b`, `bottom[b]` is its
/// terminator, in the numbering [`intervals`] uses. Parameters are at 0.
pub fn number_positions(func: &Function) -> (Vec<u32>, Vec<u32>) {
    let nb = func.blocks.len();
    let mut top = vec![0u32; nb];
    let mut bottom = vec![0u32; nb];
    let mut pos = 1u32;
    for b in program_order(func) {
        let b = b.0 as usize;
        top[b] = pos;
        pos += 1;
        for inst in &func.blocks[b].insts {
            if !matches!(inst.op, Op::Phi { .. }) {
                pos += 1;
            }
        }
        bottom[b] = pos;
        pos += 1;
    }
    (top, bottom)
}

/// The intervals of the values `candidate` marks, sorted by start.
pub fn intervals(func: &Function, candidate: &[bool]) -> Vec<Interval> {
    // Dense numbering of the candidates.
    let mut dense = vec![usize::MAX; candidate.len()];
    let mut regs = Vec::new();
    for (r, &c) in candidate.iter().enumerate() {
        if c {
            dense[r] = regs.len();
            regs.push(VReg(r as u32));
        }
    }
    let m = regs.len();
    if m == 0 {
        return Vec::new();
    }
    let index = |val: &Val| match val {
        Val::Reg(r) => dense
            .get(r.0 as usize)
            .copied()
            .filter(|&d| d != usize::MAX),
        _ => None,
    };
    let nb = func.blocks.len();
    let preds = predecessors(func);
    // Positions, and the points each value must cover.
    let mut lo = vec![u32::MAX; m];
    let mut hi = vec![0u32; m];
    let cover = |d: usize, pos: u32, lo: &mut [u32], hi: &mut [u32]| {
        lo[d] = lo[d].min(pos);
        hi[d] = hi[d].max(pos);
    };
    for param in &func.params {
        if let Some(d) = index(&Val::Reg(param.reg)) {
            cover(d, 0, &mut lo, &mut hi);
        }
    }
    let (top, bottom) = number_positions(func);
    // Local sets: read before defined (`gen`), defined (`kill`), and the
    // values each block passes to its successors' phis.
    let mut gen = vec![Bits::new(m); nb];
    let mut kill = vec![Bits::new(m); nb];
    let mut phi_out = vec![Bits::new(m); nb];
    for (b, block) in func.blocks.iter().enumerate() {
        let mut at = top[b];
        for inst in &block.insts {
            match &inst.op {
                Op::Phi { incoming, .. } => {
                    for (val, from) in incoming {
                        if let Some(d) = index(val) {
                            let p = from.0 as usize;
                            if p < nb {
                                phi_out[p].set(d);
                                cover(d, bottom[p], &mut lo, &mut hi);
                            }
                        }
                    }
                    if let Some(d) = inst.def.and_then(|r| index(&Val::Reg(r))) {
                        kill[b].set(d);
                        cover(d, top[b], &mut lo, &mut hi);
                        for p in &preds[b] {
                            cover(d, bottom[p.0 as usize], &mut lo, &mut hi);
                        }
                    }
                }
                op => {
                    at += 1;
                    for val in op_uses(op) {
                        if let Some(d) = index(val) {
                            if !kill[b].get(d) {
                                gen[b].set(d);
                            }
                            cover(d, at, &mut lo, &mut hi);
                        }
                    }
                    if let Some(d) = inst.def.and_then(|r| index(&Val::Reg(r))) {
                        kill[b].set(d);
                        cover(d, at, &mut lo, &mut hi);
                    }
                }
            }
        }
        for val in term_uses(&block.term) {
            if let Some(d) = index(val) {
                if !kill[b].get(d) {
                    gen[b].set(d);
                }
                cover(d, bottom[b], &mut lo, &mut hi);
            }
        }
        // `ret void` has no operand in the IR, but a function with an
        // `sret` parameter still reads that pointer in the epilogue
        // (`Gen::ret`) to put the result-buffer address in `%rax`.
        if matches!(block.term, Term::Ret(None)) {
            if let Some(param) = func.params.iter().find(|p| p.attrs.sret.is_some()) {
                if let Some(d) = index(&Val::Reg(param.reg)) {
                    if !kill[b].get(d) {
                        gen[b].set(d);
                    }
                    cover(d, bottom[b], &mut lo, &mut hi);
                }
            }
        }
    }
    // Backward data flow to a fixed point, last block first.
    let succs: Vec<Vec<usize>> = func
        .blocks
        .iter()
        .map(|b| b.term.successors().iter().map(|s| s.0 as usize).collect())
        .collect();
    let mut live_in = gen.clone();
    let mut live_out = phi_out;
    // Successors before predecessors (postorder), so each pass carries
    // liveness back as far as the loops allow rather than one block;
    // the fixed point does not depend on the order.
    let order: Vec<usize> = program_order(func)
        .iter()
        .rev()
        .map(|b| b.0 as usize)
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &order {
            let mut out = live_out[b].clone();
            for &s in &succs[b] {
                out.union(&live_in[s]);
            }
            let mut inn = out.clone();
            for (w, k) in inn.0.iter_mut().zip(&kill[b].0) {
                *w &= !k;
            }
            changed |= live_in[b].union(&inn);
            live_out[b] = out;
        }
    }
    for b in 0..nb {
        for d in live_in[b].ones() {
            cover(d, top[b], &mut lo, &mut hi);
        }
        for d in live_out[b].ones() {
            cover(d, bottom[b], &mut lo, &mut hi);
        }
    }
    let mut out: Vec<Interval> = (0..m)
        .filter(|&d| lo[d] != u32::MAX)
        .map(|d| Interval {
            reg: regs[d],
            start: lo[d],
            end: hi[d],
        })
        .collect();
    out.sort_by_key(|i| (i.start, i.reg));
    out
}

/// Call positions and extra clobbers of the caller-saved homes (`%rdi`,
/// `%rsi`, `%r8`, `%r9`) in the same numbering [`intervals`] uses.
///
/// Instruction selection still computes in `%rax`, `%rcx`, `%rdx`, `%r10`
/// and `%r11`, so those are never homes. The four leaf homes are written
/// as temps by a few patterns (calls, `rep stosb`, wide and floating
/// helpers, atomics, a pair `select`, an `i128` `switch`); an interval
/// that covers such a position must not live in a register that pattern
/// clobbers. A call clobbers all four.
pub fn leaf_clobbers(
    func: &Function,
    thread_locals: &HashSet<String>,
) -> Vec<(u32, Vec<super::super::isel::Reg>)> {
    use super::super::isel::Reg;
    const ALL_CALLER: [Reg; 7] = [
        Reg::Di,
        Reg::Si,
        Reg::R8,
        Reg::R9,
        Reg::Ax,
        Reg::Cx,
        Reg::Dx,
    ];
    let mut out = Vec::new();
    let (tops, bottoms) = number_positions(func);
    for (bi, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[bi];
        for inst in &block.insts {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            let mut regs = clobbers_of(&inst.op);
            // `__tls_get_addr` is a call, emitted at the start of an
            // instruction that names a thread-local symbol (stack.rs).
            // It uses `%rdi` and clobbers every caller-saved register.
            if uses_tls(op_uses(&inst.op), thread_locals) {
                for r in ALL_CALLER {
                    if !regs.contains(&r) {
                        regs.push(r);
                    }
                }
            }
            if !regs.is_empty() {
                out.push((pos, regs));
            }
        }
        let mut term_regs = match &block.term {
            Term::Switch {
                ty: Ty::Int(128), ..
            } => vec![Reg::R8],
            _ => Vec::new(),
        };
        // Instruction selection looks up TLS for successor phi operands
        // at this terminator, before the branch, so the clobber applies
        // even on the edge that does not take the symbol.
        if uses_tls(
            term_and_edge_uses(func, BlockId(bi as u32), &block.term),
            thread_locals,
        ) {
            for r in ALL_CALLER {
                if !term_regs.contains(&r) {
                    term_regs.push(r);
                }
            }
        }
        if !term_regs.is_empty() {
            out.push((bottoms[bi], term_regs));
        }
    }
    out
}

fn uses_tls<'a>(vals: impl IntoIterator<Item = &'a Val>, tls: &HashSet<String>) -> bool {
    vals.into_iter()
        .any(|v| matches!(v, Val::Sym(name, _) if tls.contains(name)))
}

/// Whether this operation becomes an ABI call (the callee may clobber
/// every caller-saved register). Non-volatile `llvm.memcpy` and its
/// relatives are included: they are emitted as `call memcpy@PLT`,
/// except the small constant-length ones copied inline at `-O1`
/// ([`super::super::memops`]), which use only `%rax`/`%rcx`/`%rdx`,
/// `%r10`/`%r11` and `%xmm0`/`%xmm1`.
/// Inline `asm`, other `llvm.*` intrinsics, and volatile memory
/// operations are not: they either use their own save, or write a known
/// subset of the leaf homes recorded in [`leaf_clobbers`].
pub fn is_abi_call(op: &Op) -> bool {
    match op {
        Op::Call {
            callee: Callee::Asm { .. },
            ..
        } => false,
        Op::Call {
            callee: Callee::Direct(name),
            args,
            ..
        } => {
            if let Some(rest) = name.strip_prefix("llvm.") {
                is_mem_libcall(rest, args)
            } else {
                true
            }
        }
        Op::Call { .. } => true,
        _ => false,
    }
}

fn is_mem_libcall(name: &str, args: &[(Ty, ArgAttrs, Val)]) -> bool {
    matches!(
        name,
        "memcpy.p0.p0.i64"
            | "memcpy.p0.p0.i32"
            | "memmove.p0.p0.i64"
            | "memmove.p0.p0.i32"
            | "memset.p0.i64"
            | "memset.p0.i32"
    ) && args.len() == 4
        && args[3].2 == Val::Int(0)
        && super::super::memops::inline_len(name, args).is_none()
}

/// Positions of ABI calls in the numbering [`intervals`] uses.
pub fn call_positions(func: &Function) -> Vec<u32> {
    call_positions_with(func, false)
}

/// Like [`call_positions`], optionally excluding sibling tail-call sites
/// (M48, `-O2`) so values on other arms of a branch are not forced into
/// callee-saved registers across a tail call.
pub fn call_positions_with(func: &Function, tailcall: bool) -> Vec<u32> {
    let tc_ok = tailcall && super::super::call::func_allows_tailcall(func);
    let mut out = Vec::new();
    let (tops, _bottoms) = number_positions(func);
    for (b, block) in func.blocks.iter().enumerate() {
        let mut pos = tops[b];
        for (i, inst) in block.insts.iter().enumerate() {
            if matches!(inst.op, Op::Phi { .. }) {
                continue;
            }
            pos += 1;
            if is_abi_call(&inst.op)
                && !(tc_ok && super::super::call::is_tail_call_site(func, b, i))
            {
                out.push(pos);
            }
        }
    }
    out
}

/// Positions of block tops (shared by the phis) and terminators, in the
/// numbering [`intervals`] uses.
pub fn boundary_positions(func: &Function) -> Vec<u32> {
    let mut out = Vec::new();
    let (tops, bottoms) = number_positions(func);
    for b in program_order(func) {
        let b = b.0 as usize;
        // The first instruction position (phis share `tops[b]`; instruction
        // selection treats TEMP homes as not live there). The terminator
        // is `bottoms[b]`. An empty block has both at the terminator.
        out.push(tops[b] + 1);
        out.push(bottoms[b]);
    }
    out
}

/// Whether `[start, end]` includes a block top or a terminator.
pub fn covers_boundary(start: u32, end: u32, bounds: &[u32]) -> bool {
    bounds.iter().any(|&pos| start <= pos && pos <= end)
}

fn clobbers_of(op: &Op) -> Vec<super::super::isel::Reg> {
    use super::super::isel::Reg;
    const CALLER: [Reg; 7] = [
        Reg::Di,
        Reg::Si,
        Reg::R8,
        Reg::R9,
        Reg::Ax,
        Reg::Cx,
        Reg::Dx,
    ];
    // ABI calls are handled by save/restore around the call, not by
    // refusing the register for the whole interval.
    if is_abi_call(op) {
        return Vec::new();
    }
    fn i128(ty: &Ty) -> bool {
        matches!(ty, Ty::Int(128))
    }
    fn fp(ty: &Ty) -> bool {
        ty.is_float()
    }
    match op {
        // An inline llvm.mem* (memops.rs) writes no leaf home.
        Op::Call {
            callee: Callee::Direct(name),
            args,
            ..
        } if name
            .strip_prefix("llvm.")
            .is_some_and(|n| super::super::memops::inline_len(n, args).is_some()) =>
        {
            Vec::new()
        }
        Op::Call { .. } => CALLER.to_vec(),
        // An inline zero store (M19) writes no home; `rep stosb` uses
        // %rdi, %rax and %rcx.
        Op::MemZero { size, volatile, .. }
            if !volatile && *size <= super::super::memops::AGGREGATE_MAX =>
        {
            Vec::new()
        }
        Op::MemZero { .. } => vec![Reg::Di, Reg::Ax, Reg::Cx],
        // Pair selects (i128, x86_fp80) load the false arm into %r8:%r9
        // before reading the condition (isel). A struct select uses the
        // same pair of scratches.
        Op::Select { ty, .. } if is_pair(ty) || matches!(ty, Ty::Struct(..)) => {
            vec![Reg::R8, Reg::R9]
        }
        Op::Select { .. } => Vec::new(),
        Op::Bin { ty, .. } if i128(ty) || fp(ty) => vec![Reg::R8, Reg::R9, Reg::Di, Reg::Si],
        // wcmp loads the second operand into %r8/%r9 (wide.rs).
        Op::ICmp { ty, .. } if i128(ty) => vec![Reg::R8, Reg::R9],
        Op::FNeg { .. } | Op::FCmp { .. } => vec![Reg::Di, Reg::Si],
        // sitofp/uitofp of i128, and the matching fptosi/fptoui, call a
        // runtime helper (`__floattidf`, `__fixunssfti`, ...) after
        // loading the integer into %rdi:%rsi (fp.rs). Inline integer
        // casts keep the narrower set.
        Op::Cast { from, to, .. } if (i128(from) || i128(to)) && (fp(from) || fp(to)) => {
            CALLER.to_vec()
        }
        Op::Cast { from, to, .. } if i128(from) || i128(to) => vec![Reg::R8, Reg::R9],
        Op::Cast { from, to, .. } if fp(from) || fp(to) => vec![Reg::Di, Reg::Si],
        Op::AtomicRmw { .. } | Op::CmpXchg { .. } => vec![Reg::R8],
        Op::Load {
            atomic: Some(_), ..
        }
        | Op::Store {
            atomic: Some(_), ..
        } => vec![Reg::R8],
        Op::ExtractValue { agg_ty, .. } | Op::InsertValue { agg_ty, .. } if i128(agg_ty) => {
            vec![Reg::R8, Reg::R9]
        }
        _ => Vec::new(),
    }
}

/// Whether `[start, end]` is live across an ABI call: defined before the
/// call and still live after it.
pub fn covers_call(start: u32, end: u32, calls: &[u32]) -> bool {
    calls.iter().any(|&pos| start < pos && end > pos)
}

/// A sorted list of positions that answers "is there one in this range"
/// by binary search, so asking for every interval of a large function
/// costs `log` of the list, not its length (M18).
#[derive(Default)]
pub struct PosIndex {
    sorted: Vec<u32>,
}

impl PosIndex {
    pub fn new(mut positions: Vec<u32>) -> PosIndex {
        positions.sort_unstable();
        PosIndex { sorted: positions }
    }

    /// Whether some position `p` has `lo <= p <= hi`.
    pub fn any_in(&self, lo: u32, hi: u32) -> bool {
        if lo > hi {
            return false;
        }
        let i = self.sorted.partition_point(|&p| p < lo);
        self.sorted.get(i).is_some_and(|&p| p <= hi)
    }

    /// The positions `p` with `start < p < end`, in order.
    pub fn inside(&self, start: u32, end: u32) -> &[u32] {
        let lo = self.sorted.partition_point(|&p| p <= start);
        let hi = self.sorted.partition_point(|&p| p < end);
        &self.sorted[lo..hi.max(lo)]
    }

    /// Like [`covers_call`]: some position `p` has `start < p < end`.
    pub fn strictly_inside(&self, start: u32, end: u32) -> bool {
        match (start.checked_add(1), end.checked_sub(1)) {
            (Some(lo), Some(hi)) => self.any_in(lo, hi),
            _ => false,
        }
    }
}

/// [`clobbered_in`] for many queries: the positions where each register
/// is clobbered, sorted.
#[derive(Default)]
pub struct ClobberIndex {
    by_reg: Vec<(super::super::isel::Reg, PosIndex)>,
}

impl ClobberIndex {
    pub fn new(clobbers: &[(u32, Vec<super::super::isel::Reg>)]) -> ClobberIndex {
        let mut lists: Vec<(super::super::isel::Reg, Vec<u32>)> = Vec::new();
        for (pos, regs) in clobbers {
            for &r in regs {
                match lists.iter_mut().find(|(x, _)| *x == r) {
                    Some((_, v)) => v.push(*pos),
                    None => lists.push((r, vec![*pos])),
                }
            }
        }
        ClobberIndex {
            by_reg: lists
                .into_iter()
                .map(|(r, v)| (r, PosIndex::new(v)))
                .collect(),
        }
    }

    /// The registers clobbered somewhere in `[start, end]`, in some order.
    pub fn in_range(&self, start: u32, end: u32) -> Vec<super::super::isel::Reg> {
        self.by_reg
            .iter()
            .filter(|(_, at)| at.any_in(start, end))
            .map(|(r, _)| *r)
            .collect()
    }
}

/// The leaf homes clobbered at some position inside `[start, end]`.
pub fn clobbered_in(
    start: u32,
    end: u32,
    clobbers: &[(u32, Vec<super::super::isel::Reg>)],
) -> Vec<super::super::isel::Reg> {
    let mut out = Vec::new();
    for (pos, regs) in clobbers {
        if start <= *pos && *pos <= end {
            for &r in regs {
                if !out.contains(&r) {
                    out.push(r);
                }
            }
        }
    }
    out
}
