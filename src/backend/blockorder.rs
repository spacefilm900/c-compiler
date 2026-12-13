//! Block order by estimated branch frequency (M30, own `-O1` only).
//!
//! Instruction selection emits the blocks of a function in the order this
//! module returns instead of their order in the IR, so the likely
//! successor of a branch usually follows it (the branch falls through),
//! loops stay together and blocks that almost never run go to the end of
//! the function. Nothing else changes: register allocation numbers
//! positions in its own program order ([`super::regalloc::liveness`]), so
//! only the jumps between blocks differ.
//!
//! 1. *Branch probabilities* from static heuristics. Ball and Larus,
//!    "Branch Prediction for Free" (PLDI 1993), predict a conditional
//!    branch from its shape: the loop branch (a back edge is taken, an
//!    exit from the loop is not), pointer (a pointer is not null, two
//!    pointers are not equal), opcode (an integer is not negative, not
//!    zero-or-less, not equal to a constant), loop header (a successor that
//!    starts a loop is taken), call (a successor that calls is not taken)
//!    and return (a successor that returns is not taken) heuristics; the
//!    last three only for a successor that does not postdominate the
//!    branch. Wu and Larus, "Static Branch Frequency and Program Profile
//!    Analysis" (MICRO 1994), give each heuristic the probability Ball and
//!    Larus measured for it and combine the heuristics that apply with the
//!    Dempster–Shafer rule, `p = a·b / (a·b + (1−a)(1−b))`. In addition a
//!    successor from which every path ends in `unreachable` or in a call to
//!    a `noreturn` function is taken with probability [`COLD_PROB`].
//! 2. *Block frequencies* by Wu and Larus's propagation: each natural loop,
//!    innermost first, with its header at frequency 1, gives the loop's
//!    cyclic probability (the frequency that returns to the header); then
//!    the function from its entry, where entering a loop header divides by
//!    `1 − cyclic probability` (capped at [`CYCLIC_MAX`]).
//! 3. *Positioning* as Pettis and Hansen, "Profile Guided Code
//!    Positioning" (PLDI 1990), do it for basic blocks: every block starts
//!    as a chain; edges, heaviest first, join the chain ending at the
//!    edge's source to the chain starting at its target; then chains are
//!    placed from the entry's, each time taking the chain reached by the
//!    heaviest edge from the blocks already placed, and blocks whose
//!    frequency is below [`COLD_FREQ`] of the entry's go last.

use std::collections::{BinaryHeap, HashMap, HashSet};

use super::bir::*;
use super::regalloc::cost::natural_loops;
use super::verify::{predecessors, reverse_postorder};

/// Ball and Larus's measured hit rates, as Wu and Larus use them.
const LOOP_BRANCH: f64 = 0.88;
const LOOP_EXIT: f64 = 0.80;
const POINTER: f64 = 0.60;
const OPCODE: f64 = 0.84;
const LOOP_HEADER: f64 = 0.75;
const CALL: f64 = 0.78;
const RETURN: f64 = 0.72;
/// M36: the store and guard heuristics (same sources, Table 1 of Wu and
/// Larus).
const STORE: f64 = 0.55;
const GUARD: f64 = 0.62;
/// Probability of the edge into a path that cannot return normally.
pub const COLD_PROB: f64 = 0.001;
/// A loop's cyclic probability is capped so its header's frequency stays
/// finite (Wu and Larus do the same).
pub const CYCLIC_MAX: f64 = 0.99;
/// A conditional branch whose IR order falls through to one successor
/// keeps that fall-through unless the other successor is at least this
/// likely. Off (0) by default: M30 timed 0.8 and 0.9, which shrink the
/// `.text` growth (moving the unlikely arm of an `if` out of line costs a
/// jump back and a longer branch) but give back about half of the
/// `lua/tables.lua` gain (docs/BACKEND_PROFILE_M30.md). `HCC_M30=bias=X`
/// sets it for experiments.
pub const KEEP_BIAS: f64 = 0.0;
/// Blocks run less often than this, relative to the entry, are cold.
pub const COLD_FREQ: f64 = 0.01;
/// M31 default for [`Knobs::split`]: only paths that cannot return leave
/// the hot section. Moving every cold chain (`cold`) shrank the hot code
/// most (4% to 25%) but was not faster in layout-randomised timing and
/// grew the total code slightly, and a misestimated block would pay a
/// far jump (docs/BACKEND_PROFILE_M31.md). `HCC_M30=split=off|noret|cold`
/// overrides it for experiments.
pub const SPLIT: Split = Split::NoReturn;

/// Switches for experiments; all on by default.
#[derive(Debug, Clone, Copy)]
pub struct Knobs {
    pub heuristics: bool,
    pub cold: bool,
    pub chains: bool,
    /// How chains are placed after the entry's.
    pub placement: Placement,
    /// A branch leaves its IR fall-through only for a successor at least
    /// this likely ([`KEEP_BIAS`]).
    pub bias: f64,
    /// M31: which cold chains go to the function's cold part
    /// ([`Layout::cold_from`]).
    pub split: Split,
}

/// M31: which of the chains placed last (the cold ones) leave the hot
/// section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// None: the function stays in one piece (M30).
    Off,
    /// Chains that cannot return (they end in `unreachable` or a call of
    /// a `noreturn` function).
    NoReturn,
    /// Every cold chain: cannot return, or estimated below
    /// [`COLD_FREQ`] of the entry.
    Cold,
}

/// A function's block order and where its cold part starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub order: Vec<BlockId>,
    /// `order[cold_from..]` is the cold part (empty when the function is
    /// not split).
    pub cold_from: usize,
    /// M35: edges `(from, to)` of a two-way conditional branch that are
    /// less likely than the branch's other edge. Instruction selection
    /// moves the register moves of such an edge out of line.
    pub unlikely: HashSet<(u32, u32)>,
}

/// Chain placement orders tried in M30.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The chain reached by the heaviest edge from any placed block.
    Heaviest,
    /// The chain reached by the heaviest edge from the chain placed last,
    /// else as [`Placement::Heaviest`].
    Recent,
    /// Chains in the IR order of their first block.
    Source,
}

impl Knobs {
    pub fn from_env() -> Knobs {
        let v = std::env::var("HCC_M30").unwrap_or_default();
        Knobs {
            heuristics: !v.contains("noheur"),
            cold: !v.contains("nocold"),
            chains: !v.contains("nochain"),
            placement: if v.contains("heavy") {
                Placement::Heaviest
            } else if v.contains("recent") {
                Placement::Recent
            } else if v.contains("srcord") {
                Placement::Source
            } else {
                Placement::Heaviest
            },
            bias: v
                .split(',')
                .find_map(|k| k.strip_prefix("bias="))
                .and_then(|x| x.parse().ok())
                .unwrap_or(KEEP_BIAS),
            split: match v.split(',').find_map(|k| k.strip_prefix("split=")) {
                Some("off") => Split::Off,
                Some("noret") => Split::NoReturn,
                Some("cold") => Split::Cold,
                _ => SPLIT,
            },
        }
    }
}

/// Experiments: `HCC_M30_FN=f,g` lays out only the named functions (for
/// bisecting); read by the caller, not by [`order`].
pub fn selected(name: &str) -> bool {
    std::env::var("HCC_M30_FN").map_or(true, |only| only.split(',').any(|n| n == name))
}

/// The order to emit the blocks of `func` in; the entry stays first.
/// `noreturn` names the functions that do not return.
pub fn order(func: &Function, noreturn: &HashSet<String>, knobs: Knobs) -> Vec<BlockId> {
    layout(func, noreturn, knobs).order
}

/// [`order`] with the start of the cold part (M31).
pub fn layout(func: &Function, noreturn: &HashSet<String>, knobs: Knobs) -> Layout {
    let nb = func.blocks.len();
    if nb <= 2 {
        return Layout {
            order: (0..nb as u32).map(BlockId).collect(),
            cold_from: nb,
            unlikely: HashSet::new(),
        };
    }
    let est = Estimate::new(func, noreturn, knobs);
    let freq = est.block_freqs();
    let mut out = place(func, &est, &freq, knobs);
    out.unlikely = est.unlikely_edges();
    out
}

/// Branch probabilities and the CFG facts they come from.
pub struct Estimate<'a> {
    func: &'a Function,
    preds: Vec<Vec<BlockId>>,
    rank: Vec<usize>,
    /// Successors with their probability, duplicates merged.
    pub probs: Vec<Vec<(usize, f64)>>,
    loops: Vec<(usize, Vec<usize>)>,
    loop_sets: Vec<HashSet<usize>>,
    headers: HashSet<usize>,
    back: HashSet<(usize, usize)>,
    /// Innermost loop (index into `loops`) of each block.
    inner: Vec<usize>,
    /// Blocks on a path that cannot return normally ([`Self::cold_blocks`]).
    pub cold: Vec<bool>,
    /// `probs` by `(from, to)`.
    edge: HashMap<(usize, usize), f64>,
}

/// M35: an edge counts as unlikely, so its phi moves may go out of line,
/// only below this probability. An out-of-line edge costs two taken jumps
/// when it runs instead of one, so a mild estimate such as the 0.16 of
/// the opcode heuristic is not enough (it raised SQLite's taken branches
/// by 6% when every less likely edge counted).
const UNLIKELY_EDGE: f64 = 0.1;

impl Estimate<'_> {
    /// M35: each edge of a two-way conditional branch (successors differ)
    /// whose probability is below [`UNLIKELY_EDGE`], other than a loop's
    /// back edge ([`Layout::unlikely`]).
    pub fn unlikely_edges(&self) -> HashSet<(u32, u32)> {
        let mut out = HashSet::new();
        for (b, block) in self.func.blocks.iter().enumerate() {
            if let Term::CondBr(_, t, e) = &block.term {
                let (t, e) = (t.0 as usize, e.0 as usize);
                if t == e {
                    continue;
                }
                let pt = self.edge.get(&(b, t)).copied().unwrap_or(0.5);
                let pe = self.edge.get(&(b, e)).copied().unwrap_or(0.5);
                // A loop's back edge keeps its moves inline whatever the
                // estimate says: out of line it would cost two taken
                // jumps per iteration instead of one.
                if pt < UNLIKELY_EDGE && !self.is_back_edge(b, t) {
                    out.insert((b as u32, t as u32));
                } else if pe < UNLIKELY_EDGE && !self.is_back_edge(b, e) {
                    out.insert((b as u32, e as u32));
                }
            }
        }
        out
    }
}

impl<'a> Estimate<'a> {
    pub fn new(func: &'a Function, noreturn: &HashSet<String>, knobs: Knobs) -> Estimate<'a> {
        let nb = func.blocks.len();
        let preds = predecessors(func);
        let mut rank = vec![usize::MAX; nb];
        for (i, b) in reverse_postorder(func).iter().enumerate() {
            rank[b.0 as usize] = i;
        }
        let loops: Vec<(usize, Vec<usize>)> = natural_loops(func)
            .into_iter()
            .map(|l| (l.header, l.body))
            .collect();
        let mut by_size: Vec<usize> = (0..loops.len()).collect();
        by_size.sort_by_key(|&l| std::cmp::Reverse(loops[l].1.len()));
        let mut inner = vec![usize::MAX; nb];
        for &l in &by_size {
            for &b in &loops[l].1 {
                inner[b] = l;
            }
        }
        let loop_sets: Vec<HashSet<usize>> = loops
            .iter()
            .map(|(_, body)| body.iter().copied().collect())
            .collect();
        let headers: HashSet<usize> = loops.iter().map(|(h, _)| *h).collect();
        let mut back = HashSet::new();
        for (l, (h, _)) in loops.iter().enumerate() {
            for p in &preds[*h] {
                let p = p.0 as usize;
                if loop_sets[l].contains(&p) && rank[*h] <= rank[p] {
                    back.insert((p, *h));
                }
            }
        }
        let mut est = Estimate {
            func,
            preds,
            rank,
            probs: Vec::new(),
            loops,
            loop_sets,
            headers,
            back,
            inner,
            cold: Vec::new(),
            edge: HashMap::new(),
        };
        let cold = if knobs.cold {
            est.cold_blocks(noreturn)
        } else {
            vec![false; nb]
        };
        let pdom = if knobs.heuristics {
            est.postdominators()
        } else {
            Vec::new()
        };
        let defs = def_map(func);
        est.probs = (0..nb)
            .map(|b| est.block_probs(b, &cold, &pdom, &defs, noreturn, knobs))
            .collect();
        est.cold = cold;
        est.edge = est
            .probs
            .iter()
            .enumerate()
            .flat_map(|(b, v)| v.iter().map(move |&(s, p)| ((b, s), p)))
            .collect();
        est
    }

    /// Blocks from which every path ends in `unreachable` or a call to a
    /// `noreturn` function (a backward fixed point from those blocks).
    fn cold_blocks(&self, noreturn: &HashSet<String>) -> Vec<bool> {
        let nb = self.func.blocks.len();
        let mut cold: Vec<bool> = self
            .func
            .blocks
            .iter()
            .map(|b| {
                matches!(b.term, Term::Unreachable)
                    || b.insts.iter().any(|i| calls_noreturn(&i.op, noreturn))
            })
            .collect();
        // Worklist: a block becomes cold when its last non-cold distinct
        // successor does.
        let succs: Vec<Vec<usize>> = self
            .func
            .blocks
            .iter()
            .map(|b| {
                let mut v: Vec<usize> = b.term.successors().iter().map(|s| s.0 as usize).collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); nb];
        for (b, ss) in succs.iter().enumerate() {
            for &t in ss {
                preds[t].push(b);
            }
        }
        let mut left: Vec<usize> = succs.iter().map(|v| v.len()).collect();
        let mut work: Vec<usize> = (0..nb).filter(|&b| cold[b]).collect();
        while let Some(s) = work.pop() {
            for &p in &preds[s] {
                left[p] -= 1;
                if left[p] == 0 && !cold[p] {
                    cold[p] = true;
                    work.push(p);
                }
            }
        }
        cold
    }

    /// Immediate postdominators (Cooper, Harvey and Kennedy's iteration on
    /// the reversed graph, with a virtual exit `nb` after every block that
    /// has no successor). `usize::MAX` where a block cannot reach an exit.
    fn postdominators(&self) -> Vec<usize> {
        let nb = self.func.blocks.len();
        let exit = nb;
        let succs: Vec<Vec<usize>> = self
            .func
            .blocks
            .iter()
            .map(|b| {
                let s: Vec<usize> = b.term.successors().iter().map(|x| x.0 as usize).collect();
                if s.is_empty() {
                    vec![exit]
                } else {
                    s
                }
            })
            .collect();
        // Reverse graph: predecessors in it are the successors here.
        let mut rpreds: Vec<Vec<usize>> = vec![Vec::new(); nb + 1];
        for (b, s) in succs.iter().enumerate() {
            for &t in s {
                rpreds[t].push(b);
            }
        }
        // Postorder of the reverse graph from the exit.
        let mut order = Vec::with_capacity(nb + 1);
        let mut seen = vec![false; nb + 1];
        let mut stack = vec![(exit, 0usize)];
        seen[exit] = true;
        while let Some((v, i)) = stack.pop() {
            if i < rpreds[v].len() {
                stack.push((v, i + 1));
                let w = rpreds[v][i];
                if !seen[w] {
                    seen[w] = true;
                    stack.push((w, 0));
                }
            } else {
                order.push(v);
            }
        }
        let mut num = vec![usize::MAX; nb + 1];
        for (i, &v) in order.iter().enumerate() {
            num[v] = i;
        }
        let mut ipdom = vec![usize::MAX; nb + 1];
        ipdom[exit] = exit;
        let mut changed = true;
        while changed {
            changed = false;
            for &v in order.iter().rev() {
                if v == exit {
                    continue;
                }
                let mut new = usize::MAX;
                for &s in &succs[v] {
                    if ipdom[s] == usize::MAX {
                        continue;
                    }
                    new = if new == usize::MAX {
                        s
                    } else {
                        let (mut a, mut b) = (new, s);
                        while a != b {
                            while num[a] < num[b] {
                                a = ipdom[a];
                            }
                            while num[b] < num[a] {
                                b = ipdom[b];
                            }
                        }
                        a
                    };
                }
                if new != usize::MAX && ipdom[v] != new {
                    ipdom[v] = new;
                    changed = true;
                }
            }
        }
        ipdom
    }

    fn postdominates(pdom: &[usize], s: usize, b: usize) -> bool {
        let exit = pdom.len() - 1;
        let mut v = b;
        for _ in 0..pdom.len() {
            if v == s {
                return true;
            }
            let up = pdom[v];
            if up == usize::MAX || up == v || v == exit {
                return false;
            }
            v = up;
        }
        false
    }

    /// M36: the probability of the true edge from the branch's
    /// `branch_weights` (from `__builtin_expect`), when both targets
    /// still have one.
    fn hint(&self, b: usize, t: usize, f: usize) -> Option<f64> {
        let w = &self.func.blocks[b].weights;
        let get = |s: usize| {
            let name = &self.func.blocks[s].name;
            w.iter()
                .find(|(n, _)| n == name)
                .map(|(_, x)| f64::from(*x))
        };
        let (wt, wf) = (get(t)?, get(f)?);
        (wt + wf > 0.0).then(|| (wt / (wt + wf)).clamp(COLD_PROB, 1.0 - COLD_PROB))
    }

    fn is_back_edge(&self, from: usize, to: usize) -> bool {
        self.back.contains(&(from, to))
    }

    fn in_loop(&self, l: usize, b: usize) -> bool {
        l != usize::MAX && self.loop_sets[l].contains(&b)
    }

    fn block_probs(
        &self,
        b: usize,
        cold: &[bool],
        pdom: &[usize],
        defs: &HashMap<VReg, (usize, usize)>,
        noreturn: &HashSet<String>,
        knobs: Knobs,
    ) -> Vec<(usize, f64)> {
        let block = &self.func.blocks[b];
        let succs: Vec<usize> = block
            .term
            .successors()
            .iter()
            .map(|s| s.0 as usize)
            .collect();
        if succs.is_empty() {
            return Vec::new();
        }
        if let Term::CondBr(cond, t, f) = &block.term {
            let (t, f) = (t.0 as usize, f.0 as usize);
            if t == f {
                return vec![(t, 1.0)];
            }
            if cold[t] != cold[f] {
                // Exactly one arm cannot return: its probability is fixed
                // (the ordinary heuristics do not raise it).
                let p = if cold[t] { COLD_PROB } else { 1.0 - COLD_PROB };
                return vec![(t, p), (f, 1.0 - p)];
            }
            let mut p = 0.5f64;
            let mut add = |q: f64| {
                // Dempster–Shafer: q is the probability of the true edge.
                p = p * q / (p * q + (1.0 - p) * (1.0 - q));
            };
            let (mode, strength, _, _) = m36_knob();
            if let Some(h) = self.hint(b, t, f) {
                let h = match strength {
                    Some(s) if h > 0.5 => s,
                    Some(s) if h < 0.5 => 1.0 - s,
                    _ => h,
                };
                match mode {
                    1 => add(h),
                    2 => return vec![(t, h), (f, 1.0 - h)],
                    _ => {}
                }
            }
            if knobs.heuristics {
                self.heuristics(b, t, f, cond, pdom, defs, noreturn, &mut add);
            }
            return vec![(t, p), (f, 1.0 - p)];
        }
        // Switches and indirect branches: equal shares, cold targets
        // taking COLD_PROB of a share.
        // The share is per edge (a case and the default to the same block
        // both count), added up per distinct target in first-seen order.
        let mut w: Vec<(usize, f64)> = Vec::new();
        let mut at: HashMap<usize, usize> = HashMap::new();
        for s in succs {
            let share = if cold[s] { COLD_PROB } else { 1.0 };
            match at.get(&s) {
                Some(&i) => w[i].1 += share,
                None => {
                    at.insert(s, w.len());
                    w.push((s, share));
                }
            }
        }
        let total: f64 = w.iter().map(|(_, x)| x).sum();
        w.iter().map(|&(s, x)| (s, x / total)).collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn heuristics(
        &self,
        b: usize,
        t: usize,
        f: usize,
        cond: &Val,
        pdom: &[usize],
        defs: &HashMap<VReg, (usize, usize)>,
        noreturn: &HashSet<String>,
        add: &mut dyn FnMut(f64),
    ) {
        let l = self.inner[b];
        // Loop branch: a back edge is taken; else loop exit: an edge that
        // leaves the innermost loop is not.
        let (bt, bf) = (self.is_back_edge(b, t), self.is_back_edge(b, f));
        if bt != bf {
            add(if bt { LOOP_BRANCH } else { 1.0 - LOOP_BRANCH });
        } else if l != usize::MAX {
            let (it, iff) = (self.in_loop(l, t), self.in_loop(l, f));
            if it != iff {
                add(if it { LOOP_EXIT } else { 1.0 - LOOP_EXIT });
            }
        }
        // Pointer and opcode heuristics on the compare that decides.
        if let Val::Reg(r) = cond {
            if let Some(&(db, di)) = defs.get(r) {
                if let Op::ICmp {
                    pred,
                    ty,
                    a,
                    b: rhs,
                } = &self.func.blocks[db].insts[di].op
                {
                    if let Some(q) = compare_prob(pred, ty, a, rhs) {
                        add(q);
                    }
                }
            }
        }
        let npd = |s: usize| !Self::postdominates(pdom, s, b);
        // Loop header: a successor that starts a loop (or its preheader)
        // and does not postdominate is taken.
        let header = |s: usize| {
            let starts = |x: usize| self.headers.contains(&x);
            starts(s)
                || matches!(&self.func.blocks[s].term, Term::Br(n) if starts(n.0 as usize) && !self.is_back_edge(s, n.0 as usize))
        };
        let (ht, hf) = (header(t) && npd(t) && !bt, header(f) && npd(f) && !bf);
        if ht != hf {
            add(if ht { LOOP_HEADER } else { 1.0 - LOOP_HEADER });
        }
        // Call: a successor that calls and does not postdominate is not taken.
        let calls = |s: usize| {
            self.func.blocks[s]
                .insts
                .iter()
                .any(|i| is_call(&i.op, noreturn))
        };
        let (ct, cf) = (calls(t) && npd(t), calls(f) && npd(f));
        if ct != cf {
            add(if ct { 1.0 - CALL } else { CALL });
        }
        // Return: a successor that returns and does not postdominate is
        // not taken.
        let rets = |s: usize| matches!(self.func.blocks[s].term, Term::Ret(_));
        let (rt, rf) = (rets(t) && npd(t), rets(f) && npd(f));
        if rt != rf {
            add(if rt { 1.0 - RETURN } else { RETURN });
        }
        let k = m36_knob();
        if k.2 {
            // Store: a successor that stores and does not postdominate is
            // not taken.
            let stores = |s: usize| {
                self.func.blocks[s]
                    .insts
                    .iter()
                    .any(|i| matches!(i.op, Op::Store { .. }))
            };
            let (st, sf) = (stores(t) && npd(t), stores(f) && npd(f));
            if st != sf {
                add(if st { 1.0 - STORE } else { STORE });
            }
        }
        if k.3 {
            // Guard: a successor that uses an operand of the compare (SSA:
            // before any definition) and does not postdominate is taken.
            let ops: Vec<VReg> = match cond {
                Val::Reg(r) => match defs.get(r) {
                    Some(&(db, di)) => match &self.func.blocks[db].insts[di].op {
                        Op::ICmp { a, b: rhs, .. } => [a, rhs]
                            .iter()
                            .filter_map(|v| match v {
                                Val::Reg(x) => Some(*x),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    },
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
            let guards = |s: usize| {
                let blk = &self.func.blocks[s];
                let used = |v: &Val| matches!(v, Val::Reg(x) if ops.contains(x));
                blk.insts.iter().any(|i| {
                    !matches!(i.op, Op::Phi { .. })
                        && super::verify::op_uses(&i.op).into_iter().any(used)
                }) || super::verify::term_uses(&blk.term).into_iter().any(used)
            };
            let (gt, gf) = (guards(t) && npd(t), guards(f) && npd(f));
            if gt != gf {
                add(if gt { GUARD } else { 1.0 - GUARD });
            }
        }
    }

    /// Wu and Larus's frequency propagation; the entry has frequency 1.
    pub fn block_freqs(&self) -> Vec<f64> {
        let nb = self.func.blocks.len();
        let mut cyclic = vec![0f64; nb];
        let mut loops: Vec<usize> = (0..self.loops.len()).collect();
        loops.sort_by_key(|&l| self.loops[l].1.len());
        for l in loops {
            let h = self.loops[l].0;
            let set = &self.loop_sets[l];
            let f = self.propagate(h, set, &cyclic);
            let back: f64 = self.preds[h]
                .iter()
                .map(|p| p.0 as usize)
                .filter(|p| set.contains(p) && self.is_back_edge(*p, h))
                .map(|p| f.get(&p).copied().unwrap_or(0.0) * self.prob(p, h))
                .sum();
            cyclic[h] = back.min(CYCLIC_MAX);
        }
        let all: HashSet<usize> = (0..nb).filter(|&b| self.rank[b] != usize::MAX).collect();
        let f = self.propagate(0, &all, &cyclic);
        (0..nb).map(|b| f.get(&b).copied().unwrap_or(0.0)).collect()
    }

    fn prob(&self, from: usize, to: usize) -> f64 {
        self.edge.get(&(from, to)).copied().unwrap_or(0.0)
    }

    fn propagate(&self, head: usize, set: &HashSet<usize>, cyclic: &[f64]) -> HashMap<usize, f64> {
        let mut blocks: Vec<usize> = set
            .iter()
            .copied()
            .filter(|&b| self.rank[b] != usize::MAX)
            .collect();
        blocks.sort_by_key(|&b| self.rank[b]);
        let mut f: HashMap<usize, f64> = HashMap::new();
        for &b in &blocks {
            let v = if b == head {
                1.0
            } else {
                let inflow: f64 = self.preds[b]
                    .iter()
                    .map(|p| p.0 as usize)
                    .filter(|p| {
                        set.contains(p) && !self.is_back_edge(*p, b) && self.rank[*p] < self.rank[b]
                    })
                    .map(|p| f.get(&p).copied().unwrap_or(0.0) * self.prob(p, b))
                    .sum();
                inflow / (1.0 - cyclic[b])
            };
            f.insert(b, v);
        }
        if head == 0 {
            if let Some(v) = f.get_mut(&0) {
                *v /= 1.0 - cyclic[0];
            }
        }
        f
    }
}

/// TEMP M36 experiment knob: HCC_M36=hint=off|ds|over,hp=X.
fn m36_knob() -> (u8, Option<f64>, bool, bool) {
    static K: std::sync::OnceLock<(u8, Option<f64>, bool, bool)> = std::sync::OnceLock::new();
    *K.get_or_init(|| {
        let v = std::env::var("HCC_M36").unwrap_or_default();
        let mode = if v.contains("hint=off") {
            0
        } else if v.contains("hint=over") {
            2
        } else {
            1
        };
        let hp = v
            .split(',')
            .find_map(|k| k.strip_prefix("hp="))
            .and_then(|x| x.parse().ok());
        (mode, hp, v.contains("store"), v.contains("guard"))
    })
}

fn def_map(func: &Function) -> HashMap<VReg, (usize, usize)> {
    let mut m = HashMap::new();
    for (b, block) in func.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if let Some(d) = inst.def {
                m.insert(d, (b, i));
            }
        }
    }
    m
}

pub(super) fn calls_noreturn(op: &Op, noreturn: &HashSet<String>) -> bool {
    matches!(op, Op::Call { callee: Callee::Direct(name), .. } if noreturn.contains(name))
}

/// A call of a real function (not an LLVM intrinsic, which the back end
/// expands inline).
fn is_call(op: &Op, noreturn: &HashSet<String>) -> bool {
    match op {
        Op::Call {
            callee: Callee::Direct(name),
            ..
        } => !name.starts_with("llvm.") || noreturn.contains(name),
        Op::Call {
            callee: Callee::Indirect(_),
            ..
        } => true,
        _ => false,
    }
}

/// Probability that the compare `a pred b` is true, from Ball and Larus's
/// pointer and opcode heuristics, or `None` when neither applies.
fn compare_prob(pred: &str, ty: &Ty, a: &Val, b: &Val) -> Option<f64> {
    let zero = |v: &Val| matches!(v, Val::Int(0) | Val::Null | Val::Zero);
    let constant = |v: &Val| matches!(v, Val::Int(_) | Val::Null | Val::Zero);
    // Put a constant on the right.
    let (pred, a, b) = if constant(a) && !constant(b) {
        (swap(pred), b, a)
    } else {
        (pred, a, b)
    };
    let _ = a;
    if *ty == Ty::Ptr {
        return match pred {
            "eq" => Some(1.0 - POINTER),
            "ne" => Some(POINTER),
            _ => None,
        };
    }
    match pred {
        "slt" | "sle" if zero(b) => Some(1.0 - OPCODE),
        "sgt" | "sge" if zero(b) => Some(OPCODE),
        "eq" if constant(b) => Some(1.0 - OPCODE),
        "ne" if constant(b) => Some(OPCODE),
        _ => None,
    }
}

fn swap(pred: &str) -> &str {
    match pred {
        "slt" => "sgt",
        "sgt" => "slt",
        "sle" => "sge",
        "sge" => "sle",
        "ult" => "ugt",
        "ugt" => "ult",
        "ule" => "uge",
        "uge" => "ule",
        p => p,
    }
}

/// Pettis and Hansen's chains and placement.
fn place(func: &Function, est: &Estimate, freq: &[f64], knobs: Knobs) -> Layout {
    let nb = func.blocks.len();
    let entry_freq = freq[0].max(f64::MIN_POSITIVE);
    // Cold: cannot return, or runs below COLD_FREQ of the entry. The same
    // classification keeps cold blocks out of hot chains and defers cold
    // chains.
    let coldb: Vec<bool> = (0..nb)
        .map(|b| knobs.cold && (est.cold[b] || freq[b] < COLD_FREQ * entry_freq))
        .collect();
    let reachable: Vec<bool> = (0..nb).map(|b| est.rank[b] != usize::MAX).collect();
    // Edges with their frequency.
    let mut edges: Vec<(f64, usize, usize)> = Vec::new();
    for b in 0..nb {
        if !reachable[b] {
            continue;
        }
        // The IR fall-through successor, when the block has one.
        let next = b + 1;
        let falls = est.probs[b].iter().any(|&(s, _)| s == next);
        for &(s, p) in &est.probs[b] {
            if s == b || s == 0 {
                continue;
            }
            if falls && s != next && p < knobs.bias {
                continue;
            }
            // Paths that cannot return and the rest are not chained
            // together: a call of `exit` falling into a loop's head would
            // otherwise sit before the loop, and the error arm of a branch
            // inside the loop would stay in it (they go last instead).
            if coldb[b] != coldb[s] {
                continue;
            }
            edges.push((freq[b] * p, b, s));
        }
    }
    edges.sort_by(|x, y| {
        y.0.partial_cmp(&x.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(est.rank[x.1].cmp(&est.rank[y.1]))
            .then(est.rank[x.2].cmp(&est.rank[y.2]))
    });
    // Chains as linked lists (`next`), joined with a union-find over their
    // blocks (`root`, with the head and tail of each root's chain), then
    // flattened once: chain[b] is the head block of b's chain and
    // chains[h] its blocks in order (empty unless h is a head).
    let mut root: Vec<usize> = (0..nb).collect();
    let head: Vec<usize> = (0..nb).collect();
    let mut tail: Vec<usize> = (0..nb).collect();
    let mut next: Vec<usize> = vec![usize::MAX; nb];
    fn find(root: &mut [usize], mut x: usize) -> usize {
        while root[x] != x {
            root[x] = root[root[x]];
            x = root[x];
        }
        x
    }
    if knobs.chains {
        for &(_, u, v) in &edges {
            let (ru, rv) = (find(&mut root, u), find(&mut root, v));
            if ru == rv || tail[ru] != u || head[rv] != v {
                continue;
            }
            next[u] = v;
            root[rv] = ru;
            tail[ru] = tail[rv];
        }
    }
    let mut chain: Vec<usize> = (0..nb).collect();
    let mut chains: Vec<Vec<usize>> = vec![Vec::new(); nb];
    let mut is_next = vec![false; nb];
    for &v in next.iter().filter(|&&v| v != usize::MAX) {
        is_next[v] = true;
    }
    for h in (0..nb).filter(|&h| !is_next[h]) {
        let mut x = h;
        loop {
            chain[x] = h;
            chains[h].push(x);
            if next[x] == usize::MAX {
                break;
            }
            x = next[x];
        }
    }
    let cold_chain = |c: &Vec<usize>| c.iter().all(|&b| coldb[b]);
    // Placement: from the entry's chain, take the chain reached by the
    // heaviest edge from placed blocks; ties by first block in IR order.
    let mut placed = vec![false; nb];
    let mut out: Vec<usize> = Vec::with_capacity(nb);
    let mut heap: BinaryHeap<(OrdF, std::cmp::Reverse<usize>)> = BinaryHeap::new();
    let mut cold_later: Vec<usize> = Vec::new();
    let place_chain =
        |c: usize,
         out: &mut Vec<usize>,
         placed: &mut Vec<bool>,
         heap: &mut BinaryHeap<(OrdF, std::cmp::Reverse<usize>)>| {
            placed[c] = true;
            for &b in &chains[c] {
                out.push(b);
                for &(s, p) in &est.probs[b] {
                    let cs = chain[s];
                    if !placed[cs] {
                        heap.push((OrdF(freq[b] * p), std::cmp::Reverse(chains[cs][0])));
                    }
                }
            }
        };
    let start = chain[0];
    place_chain(start, &mut out, &mut placed, &mut heap);
    let mut last = start;
    let mut cursor = 0; // fallback scan over chain heads, in IR order
    loop {
        let recent = if knobs.placement == Placement::Recent {
            chains[last]
                .iter()
                .flat_map(|&b| est.probs[b].iter().map(move |&(s, p)| (freq[b] * p, s)))
                .filter(|&(_, s)| !placed[chain[s]] && chains[chain[s]][0] == s)
                .max_by(|x, y| {
                    x.0.partial_cmp(&y.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(y.1.cmp(&x.1))
                })
                .map(|(_, s)| chain[s])
        } else {
            None
        };
        let next = if knobs.placement == Placement::Source {
            None
        } else if recent.is_some() {
            recent
        } else {
            loop {
                match heap.pop() {
                    Some((_, std::cmp::Reverse(head))) => {
                        let c = chain[head];
                        if !placed[c] && chains[c].first() == Some(&head) {
                            break Some(c);
                        }
                    }
                    None => break None,
                }
            }
        };
        let c = match next {
            Some(c) => c,
            None => {
                while cursor < nb && (placed[chain[cursor]] || chains[chain[cursor]][0] != cursor) {
                    cursor += 1;
                }
                if cursor == nb {
                    break;
                }
                chain[cursor]
            }
        };
        if knobs.cold && cold_chain(&chains[c]) && reachable[chains[c][0]] {
            placed[c] = true;
            cold_later.push(c);
            continue;
        }
        place_chain(c, &mut out, &mut placed, &mut heap);
        last = c;
    }
    // M31: the chains that leave the hot section go after the cold ones
    // that stay, each group in the order it was deferred.
    let moves = |c: usize| match knobs.split {
        Split::Off => false,
        Split::NoReturn => chains[c].iter().all(|&b| est.cold[b]),
        Split::Cold => true,
    };
    let (moved, stay): (Vec<usize>, Vec<usize>) = cold_later.into_iter().partition(|&c| moves(c));
    for c in stay {
        out.extend(chains[c].iter().copied());
    }
    let cold_from = out.len();
    for c in moved {
        out.extend(chains[c].iter().copied());
    }
    debug_assert_eq!(out.len(), nb);
    Layout {
        order: out.into_iter().map(|b| BlockId(b as u32)).collect(),
        cold_from,
        unlikely: HashSet::new(),
    }
}

/// An edge weight ordered by `f64::total_cmp` (weights are finite).
#[derive(Clone, Copy, PartialEq)]
struct OrdF(f64);
impl Eq for OrdF {}
impl PartialOrd for OrdF {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for OrdF {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::reader::read_module;

    const ON: Knobs = Knobs {
        heuristics: true,
        cold: true,
        chains: true,
        placement: Placement::Heaviest,
        bias: KEEP_BIAS,
        split: SPLIT,
    };

    fn func(ir: &str) -> Function {
        let m = read_module(ir).unwrap_or_else(|e| panic!("{e}"));
        m.funcs.into_iter().find(|f| !f.is_declaration()).unwrap()
    }

    /// The block names in emission order.
    fn names(f: &Function, noreturn: &[&str]) -> Vec<String> {
        let nr: HashSet<String> = noreturn.iter().map(|s| s.to_string()).collect();
        let o = order(f, &nr, ON);
        let mut seen = o.clone();
        seen.sort_by_key(|b| b.0);
        assert_eq!(
            seen,
            (0..f.blocks.len() as u32).map(BlockId).collect::<Vec<_>>()
        );
        assert_eq!(o[0], BlockId(0), "entry first");
        o.iter()
            .map(|b| f.blocks[b.0 as usize].name.clone())
            .collect()
    }

    #[test]
    fn dempster_shafer_and_compares() {
        // Opcode heuristic: `x == 0` is predicted false, `x > 0` true.
        let z = Val::Int(0);
        let x = Val::Reg(VReg(0));
        let i64t = Ty::Int(64);
        let eq = compare_prob("eq", &i64t, &x, &z).unwrap();
        assert!((eq - (1.0 - OPCODE)).abs() < 1e-9, "{eq}");
        let ne = compare_prob("ne", &i64t, &x, &z).unwrap();
        assert!((ne - OPCODE).abs() < 1e-9, "{ne}");
        assert!(compare_prob("slt", &i64t, &x, &z).unwrap() < 0.5);
    }

    #[test]
    fn a_loop_back_edge_is_never_an_unlikely_edge() {
        // The latch branches back to the head or out. Whatever the
        // estimate says about the back edge, moves on it stay inline
        // (M35): it must not be in the unlikely set, while the less
        // likely edge of an ordinary branch is.
        let f = func(
            "define i32 @l(i32 %n, i32 %x) {\nentry:\n  br label %head\n\
             head:\n  %i = phi i32 [ 0, %entry ], [ %i1, %latch ]\n  %z = icmp eq i32 %x, 0\n  br i1 %z, label %latch, label %out\n\
             latch:\n  %i1 = add i32 %i, 1\n  %c = icmp slt i32 %i1, %n\n  br i1 %c, label %head, label %out\n\
             out:\n  ret i32 %i\n}\n",
        );
        let mut est = Estimate::new(&f, &HashSet::new(), ON);
        let (head, latch, out) = (1usize, 2usize, 3usize);
        assert!(est.is_back_edge(latch, head));
        // Make the back edge very unlikely, and the head's exit test too.
        est.edge.insert((latch, head), 0.05);
        est.edge.insert((latch, out), 0.95);
        est.edge.insert((head, latch), 0.05);
        est.edge.insert((head, out), 0.95);
        let u = est.unlikely_edges();
        assert!(!u.contains(&(latch as u32, head as u32)), "{u:?}");
        assert!(!u.contains(&(latch as u32, out as u32)), "{u:?}");
        assert!(u.contains(&(head as u32, latch as u32)), "{u:?}");
        // A mildly unlikely edge (the opcode heuristic's 0.16) does not count.
        est.edge.insert((head, latch), 0.16);
        est.edge.insert((head, out), 0.84);
        assert!(est.unlikely_edges().is_empty());
    }

    #[test]
    fn unlikely_zero_test_goes_second() {
        let f = func(
            "define i32 @z(i64 %x) {\nentry:\n  %c = icmp eq i64 %x, 0\n  br i1 %c, label %t, label %e\n\
             t:\n  ret i32 1\ne:\n  ret i32 2\n}\n",
        );
        assert_eq!(names(&f, &[]), ["entry", "e", "t"]);
    }

    #[test]
    fn noreturn_path_is_cold_and_last() {
        let f = func(
            "declare void @die()\n\
             define i32 @g(i32 %x) {\nentry:\n  %c = icmp sgt i32 %x, 5\n  br i1 %c, label %bad, label %ok\n\
             bad:\n  call void @die()\n  unreachable\n\
             ok:\n  %y = add i32 %x, 1\n  br label %done\n\
             done:\n  ret i32 %y\n}\n",
        );
        let n = names(&f, &["die"]);
        assert_eq!(n.last().unwrap(), "bad", "{n:?}");
        let est = Estimate::new(&f, &["die".to_string()].into_iter().collect(), ON);
        let p_bad = est.probs[0].iter().find(|e| e.0 == 1).unwrap().1;
        assert!(p_bad <= COLD_PROB * 1.0001, "{p_bad}");
    }

    #[test]
    fn loop_body_is_hotter_and_stays_together() {
        let f = func(
            "define i32 @l(i32 %n) {\nentry:\n  br label %head\n\
             head:\n  %i = phi i32 [ 0, %entry ], [ %i1, %body ]\n  %c = icmp slt i32 %i, %n\n  br i1 %c, label %body, label %out\n\
             out:\n  ret i32 %i\n\
             body:\n  %i1 = add i32 %i, 1\n  br label %head\n}\n",
        );
        let est = Estimate::new(&f, &HashSet::new(), ON);
        let freq = est.block_freqs();
        // head runs about 1 / (1 - p) times per call, p the back-edge
        // probability (loop branch and loop exit heuristics combined).
        assert!(freq[1] > 5.0 && freq[1] < 40.0, "{freq:?}");
        assert!(freq[3] > 4.0, "{freq:?}");
        assert!((freq[2] - 1.0).abs() < 1e-6, "{freq:?}");
        let n = names(&f, &[]);
        let h = n.iter().position(|s| s == "head").unwrap();
        let b = n.iter().position(|s| s == "body").unwrap();
        assert_eq!(h.abs_diff(b), 1, "{n:?}");
        assert_eq!(n.last().unwrap(), "out", "{n:?}");
    }

    #[test]
    fn small_functions_keep_source_order() {
        let f = func("define i32 @s(i1 %c) {\nentry:\n  br label %x\nx:\n  ret i32 0\n}\n");
        assert_eq!(names(&f, &[]), ["entry", "x"]);
    }

    fn prob_of(f: &Function, noreturn: &[&str], from: usize, to: usize) -> f64 {
        let nr: HashSet<String> = noreturn.iter().map(|s| s.to_string()).collect();
        Estimate::new(f, &nr, ON).prob(from, to)
    }

    #[test]
    fn cold_edge_probability_is_not_raised_by_heuristics() {
        // `x != 0` (opcode: likely) with the unreachable arm on the true
        // edge and a return on the false edge: still exactly COLD_PROB.
        let f = func(
            "define i32 @c(i32 %x) {\nentry:\n  %c = icmp ne i32 %x, 0\n  br i1 %c, label %bad, label %ok\n\
             bad:\n  unreachable\nok:\n  ret i32 1\n}\n",
        );
        let p = prob_of(&f, &[], 0, 1);
        assert!((p - COLD_PROB).abs() < 1e-12, "{p}");
    }

    #[test]
    fn return_heuristic_skips_a_postdominating_return() {
        // One arm returns at once, the other stores and reaches the same
        // return block: that block postdominates the branch, so nothing
        // votes against the direct edge.
        let f = func(
            "define i32 @r(ptr %p, i1 %c) {\nentry:\n  br i1 %c, label %done, label %st\n\
             st:\n  store i32 1, ptr %p\n  br label %done\ndone:\n  ret i32 0\n}\n",
        );
        let p = prob_of(&f, &[], 0, 1);
        assert!((p - 0.5).abs() < 1e-9, "{p}");
    }

    #[test]
    fn switch_shares_are_per_edge() {
        // The default and case 1 go to A, case 2 to B: A gets 2/3.
        let f = func(
            "define i32 @w(i32 %x) {\nentry:\n  switch i32 %x, label %a [ i32 1, label %a  i32 2, label %b ]\n\
             a:\n  ret i32 1\nb:\n  ret i32 2\n}\n",
        );
        let (pa, pb) = (prob_of(&f, &[], 0, 1), prob_of(&f, &[], 0, 2));
        assert!(
            (pa - 2.0 / 3.0).abs() < 1e-9 && (pb - 1.0 / 3.0).abs() < 1e-9,
            "{pa} {pb}"
        );
    }

    /// Large functions of four shapes that have each been quadratic in
    /// some implementation: a chain ending in `unreachable` (coldness
    /// propagates backwards), a switch with `n` distinct targets plus as
    /// many unreferenced blocks, an entry switch into successive blocks
    /// of one forward chain (quadratic if each chain merge copied the
    /// growing chain) and a switch whose `n` arms all join in one block
    /// (a block with `n` predecessors).
    fn wide_ir(n: usize) -> String {
        let mut ir = String::from("define i32 @chain(i1 %c) {\nentry:\n  br label %b0\n");
        for i in 0..n {
            ir += &format!("b{i}:\n  br label %b{}\n", i + 1);
        }
        ir += &format!("b{n}:\n  unreachable\n}}\n");
        ir += "define i32 @sw(i32 %x) {\nentry:\n  switch i32 %x, label %d [";
        for i in 0..n {
            ir += &format!(" i32 {i}, label %t{i}");
        }
        ir += " ]\nd:\n  ret i32 0\n";
        for i in 0..n {
            ir += &format!("t{i}:\n  ret i32 {i}\n");
        }
        for i in 0..n {
            ir += &format!("u{i}:\n  ret i32 {i}\n");
        }
        ir += "}\n";
        ir += "define i32 @fwd(i32 %x) {\nentry:\n  switch i32 %x, label %c0 [";
        for i in 0..n {
            ir += &format!(" i32 {i}, label %c{i}");
        }
        ir += " ]\n";
        for i in 0..n {
            ir += &format!("c{i}:\n  br label %c{}\n", i + 1);
        }
        ir += &format!("c{n}:\n  ret i32 0\n}}\n");
        ir += "define i32 @join(i32 %x) {\nentry:\n  switch i32 %x, label %j [";
        for i in 0..n {
            ir += &format!(" i32 {i}, label %a{i}");
        }
        ir += " ]\n";
        for i in 0..n {
            ir += &format!("a{i}:\n  br label %j\n");
        }
        ir += "j:\n  ret i32 0\n}\n";
        ir
    }

    /// Best of three runs of `order` over every function of `wide_ir(n)`
    /// (parsing is outside the timing), one duration per function.
    fn order_times(n: usize) -> Vec<(String, std::time::Duration)> {
        let m = read_module(&wide_ir(n)).unwrap_or_else(|e| panic!("{e}"));
        m.funcs
            .iter()
            .map(|f| {
                let best = (0..3)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        let o = order(f, &HashSet::new(), ON);
                        let d = t.elapsed();
                        assert_eq!(o.len(), f.blocks.len());
                        assert_eq!(o[0], BlockId(0));
                        d
                    })
                    .min()
                    .unwrap();
                (f.name.clone(), best)
            })
            .collect()
    }

    /// Quadrupling the input must roughly quadruple the time. A linear
    /// pass gives a ratio near 4 and a quadratic one near 16, so the
    /// bound of 10 separates them with room for scheduler noise, and no
    /// absolute wall time is involved (a slow runner scales both runs).
    #[test]
    fn large_inputs_stay_linear() {
        let small = order_times(8000);
        let big = order_times(32000);
        for ((name, s), (_, b)) in small.iter().zip(&big) {
            // Below the floor a ratio is mostly timer noise.
            let floor = std::time::Duration::from_millis(5);
            assert!(
                *b <= 10 * (*s).max(floor),
                "{name}: {s:?} at n=8000 but {b:?} at n=32000 (superlinear)"
            );
        }
    }

    #[test]
    fn rare_blocks_do_not_join_hot_chains() {
        // 100 cases and the default: A (100 cases) reaches Y, the default
        // B (1/101 of the flow) reaches X, which A's flow also makes hot.
        // B must not be chained in front of X.
        let mut ir =
            String::from("define i32 @m(i32 %x, i1 %k) {\nentry:\n  switch i32 %x, label %b [");
        for i in 0..100 {
            ir += &format!(" i32 {i}, label %a");
        }
        ir += " ]\na:\n  br i1 %k, label %y, label %x2\nb:\n  br label %x2\n\
               x2:\n  ret i32 1\ny:\n  ret i32 2\n}\n";
        let f = func(&ir);
        let n = names(&f, &[]);
        assert_eq!(n.last().unwrap(), "b", "{n:?}");
    }

    #[test]
    fn split_kinds_choose_the_cold_part() {
        // `bad` cannot return; `rare` is only estimated rare (inside the
        // loop's exit path behind a null test, well under 1% of entry
        // when nested), so `noret` moves only `bad`, `cold` moves both.
        let f = func(
            "declare void @die()\n\
             define i32 @g(i32 %x, ptr %p) {\nentry:\n  %c = icmp sgt i32 %x, 5\n  br i1 %c, label %bad, label %ok\n\
             bad:\n  call void @die()\n  unreachable\n\
             ok:\n  %y = add i32 %x, 1\n  br label %done\n\
             done:\n  ret i32 %y\n}\n",
        );
        let nr: HashSet<String> = ["die".to_string()].into_iter().collect();
        let off = layout(
            &f,
            &nr,
            Knobs {
                split: Split::Off,
                ..ON
            },
        );
        assert_eq!(off.cold_from, off.order.len());
        for split in [Split::NoReturn, Split::Cold] {
            let l = layout(&f, &nr, Knobs { split, ..ON });
            // Same order as M30; the cold part is the `bad` block.
            assert_eq!(l.order, off.order);
            assert_eq!(l.cold_from, l.order.len() - 1, "{split:?}");
            assert_eq!(l.order[l.cold_from], BlockId(1));
        }
        // Small functions are never split.
        let s = func("define i32 @s(i1 %c) {\nentry:\n  br label %x\nx:\n  ret i32 0\n}\n");
        let l = layout(&s, &HashSet::new(), ON);
        assert_eq!(l.cold_from, 2);
    }

    #[test]
    fn noret_split_keeps_rare_blocks_hot_side() {
        // A deeply nested rare block (frequency below COLD_FREQ) stays in
        // the hot section with `noret` and moves with `cold`.
        let mut ir = String::from("define i32 @r(i32 %x) {\nentry:\n  br label %b0\n");
        for k in 0..4 {
            ir += &format!(
                "b{k}:\n  %c{k} = icmp eq i32 %x, {k}\n  br i1 %c{k}, label %b{}, label %out\n",
                k + 1
            );
        }
        ir += "b4:\n  br label %out\nout:\n  ret i32 0\n}\n";
        let f = func(&ir);
        let none = HashSet::new();
        let cold = layout(
            &f,
            &none,
            Knobs {
                split: Split::Cold,
                ..ON
            },
        );
        let noret = layout(
            &f,
            &none,
            Knobs {
                split: Split::NoReturn,
                ..ON
            },
        );
        assert!(cold.cold_from < cold.order.len(), "{cold:?}");
        assert_eq!(noret.cold_from, noret.order.len(), "{noret:?}");
        // Either way the cold part is a suffix of blocks that are cold.
        let est = Estimate::new(&f, &none, ON);
        let freq = est.block_freqs();
        for b in &cold.order[cold.cold_from..] {
            assert!(freq[b.0 as usize] < COLD_FREQ * freq[0], "{b:?} {freq:?}");
        }
    }

    #[test]
    fn branch_weights_set_the_edge_probability() {
        // M36: the 9 to 1 hint of __builtin_expect, combined with the
        // opcode heuristic that agrees (eq is unlikely), puts the true
        // edge below the 0.1 limit for out-of-line moves.
        let ir = |w: &str| {
            format!(
                "define i64 @f(i64 %a) {{
entry:
  %c = icmp eq i64 %a, 0
  br i1 %c, label %t, label %e{w}
t:
  br label %j
e:
  br label %j
j:
  ret i64 %a
}}
"
            )
        };
        let hinted = func(&ir(", !prof !{!\"branch_weights\", i32 1, i32 9}"));
        let plain = func(&ir(""));
        let p = prob_of(&hinted, &[], 0, 1);
        assert!(p < 0.1, "{p}");
        assert!((prob_of(&plain, &[], 0, 1) - 0.16).abs() < 1e-9);
        // The hint follows the target names, so it is dropped when the
        // branch no longer goes to the named blocks.
        let mut moved = hinted.clone();
        moved.blocks[0].weights[0].0 = "other".to_string();
        assert!((prob_of(&moved, &[], 0, 1) - 0.16).abs() < 1e-9);
    }
}
