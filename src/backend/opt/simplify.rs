//! Algebraic clean-ups at `-O1` (milestone M23, docs/BACKEND_DESIGN.md).
//!
//! Three rewrites of integer operations whose second operand is a
//! constant, all with the semantics the LLVM Language Reference gives
//! the operations (integer arithmetic wraps at the type's width):
//!
//! 1. *Identities.* `x + 0`, `x - 0`, `x | 0`, `x ^ 0`, `x << 0`,
//!    `x >> 0`, `x * 1`, `x & -1`, `x / 1` are `x`; `x * 0`, `x & 0`,
//!    `x % 1` are 0. Constant folding only handles operations whose
//!    operands are all constants, so these used to reach the assembly
//!    as `addl $0, ...` and `orq $0, ...`.
//! 2. *Division and remainder by a power of two* `2^k` become shifts and
//!    masks (Granlund and Montgomery, "Division by Invariant Integers
//!    using Multiplication", PLDI 1994, section 4 for the signed case):
//!    `udiv x, 2^k` is `lshr x, k`, `urem x, 2^k` is `and x, 2^k - 1`;
//!    `sdiv x, 2^k` adds `2^k - 1` to a negative `x` before the
//!    arithmetic shift, so the quotient rounds toward zero as C11 6.5.5
//!    requires: `t = lshr (ashr x, n - 1), n - k; q = ashr (x + t), k`
//!    (for `k = 1`, `t = lshr x, n - 1`); and `srem x, 2^k` is
//!    `x - ((x + t) & -2^k)`. The general path loads the divisor into a
//!    register and runs `div`/`idiv`, tens of cycles each.
//! 3. *Sign extension of a value whose sign bit is known to be zero*
//!    becomes a zero extension: the value is an `and` with a constant
//!    whose top bit is clear (or with such a value), a logical shift
//!    right by a nonzero constant, a zero extension from a narrower
//!    type, an unsigned remainder by a constant no larger than `2^(n-1)`,
//!    or an unsigned division by a constant above 1. A 32-to-64-bit zero
//!    extension of a value just written by a 32-bit instruction costs
//!    nothing (the write already cleared the upper half, Intel SDM
//!    vol. 1, 3.4.1.1; the peephole pass drops the `movl`), where
//!    `movslq` was one more instruction.
//!
//! 4. *An equality test of `x` against a constant, after `y = x + c` in
//!    the same block,* tests `y` against the constant plus `c` (addition
//!    wraps, so `x == k` exactly when `x + c == k + c`). In
//!    `while (n--)` the old `n` then dies at the subtraction and the
//!    register allocator can give `n` and `n - 1` one register, which
//!    removes the copy on the loop's back edge. Only a sum that is live
//!    on its own (it reaches a terminator, an edge or an instruction
//!    with a side effect through its uses) is a target, so the rewrite
//!    never keeps alive a sum that dead-code elimination would delete.
//!
//! 5. *A sum moves below the other uses of its operand* in its block
//!    ([`sink_sums`]), for the same reason.
//!
//! Only plain integer types of 8, 16, 32 and 64 bits are rewritten.
//! `-O0` does not run this pass, so its assembly stays byte-identical.

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::reverse_postorder;
use super::constfold::{rewrite_op, rewrite_term};

/// Simplify `func`. Returns whether anything changed.
pub fn run(func: &mut Function) -> bool {
    let mut subst: FastMap<VReg, Val> = FastMap::default();
    let mut nonneg: FastSet<VReg> = FastSet::default();
    let mut changed = false;
    // Liveness before any rewrite: a compare is only rebased onto a sum
    // the function already needs.
    let live = live_values(func);
    for b in reverse_postorder(func) {
        let old = std::mem::take(&mut func.blocks[b.0 as usize].insts);
        let mut insts = Vec::with_capacity(old.len());
        // `y = x + c` seen earlier in this block, by `x`.
        let mut sums: FastMap<VReg, (VReg, u128)> = FastMap::default();
        for mut inst in old {
            rewrite_op(&mut inst.op, &subst);
            if compare_sum(&mut inst.op, &sums) {
                changed = true;
            }
            if let (Some(def), Some((x, c))) = (inst.def, offset_of(&inst.op)) {
                if live.get(def.0 as usize).copied().unwrap_or(false) {
                    sums.entry(x).or_insert((def, c));
                }
            }
            if let (Some(def), Some(val)) = (inst.def, identity(&inst.op)) {
                subst.insert(def, val);
                changed = true;
                continue;
            }
            if let Some(def) = inst.def {
                if divide(func, &mut insts, def, &inst.op) {
                    changed = true;
                    if let Some(last) = insts.last() {
                        if known_nonneg(&last.op, &nonneg) {
                            nonneg.insert(def);
                        }
                    }
                    continue;
                }
            }
            if let Op::Cast {
                op: op @ CastOp::SExt,
                from,
                a: Val::Reg(v),
                ..
            } = &mut inst.op
            {
                if plain_bits(from).is_some() && nonneg.contains(v) {
                    *op = CastOp::ZExt;
                    changed = true;
                }
            }
            if let Some(def) = inst.def {
                if known_nonneg(&inst.op, &nonneg) {
                    nonneg.insert(def);
                }
            }
            insts.push(inst);
        }
        func.blocks[b.0 as usize].insts = insts;
    }
    if !subst.is_empty() {
        for block in &mut func.blocks {
            for inst in &mut block.insts {
                rewrite_op(&mut inst.op, &subst);
            }
            rewrite_term(&mut block.term, &subst);
        }
    }
    changed | sink_sums(func)
}

/// How many instructions below a sum [`sink_sums`] looks for the first
/// use of its result.
const SINK_WINDOW: usize = 64;

/// Rewrite 5: `y = x + c` (or `x - c`, or a constant byte offset from a
/// pointer `x`) moves down to just before the first use of `y` in its
/// block (or the end of the block), when every other use of `x` is in
/// this block before that point. `*p++ = v` then stores through `p`
/// before computing `p + 1`, so `p` dies first and the allocator can give
/// `p` and `p + 1` one register, without the copy on the loop's back
/// edge. The sum has no side effect, so moving it later in its block
/// changes nothing else. Returns whether anything moved.
fn sink_sums(func: &mut Function) -> bool {
    let uses = use_counts(func);
    let mut changed = false;
    for block in &mut func.blocks {
        let insts = &mut block.insts;
        // Each instruction moves at most once, which bounds the work (two
        // sums of one `x` would otherwise keep swapping).
        let mut moved = vec![false; insts.len()];
        let mut i = 0;
        while i < insts.len() {
            let target = (!moved[i])
                .then_some(())
                .and_then(|_| sum_operand(&insts[i].op))
                .and_then(|x| {
                    let y = insts[i].def?;
                    let end = insts.len().min(i + 1 + SINK_WINDOW);
                    // The first use of `y` (or the end of the block), and the
                    // uses of `x` before it.
                    let mut first_y = None;
                    let mut x_seen = 0u32;
                    // Uses of `x` other than further sums of `x`: only
                    // moving past one of those shortens `x`'s life.
                    let mut x_real = 0u32;
                    for (j, inst) in insts.iter().enumerate().take(end).skip(i + 1) {
                        let mut x_here = 0u32;
                        let mut y_here = false;
                        super::super::verify::for_each_op_use(&inst.op, &mut |v: &Val| {
                            if *v == Val::Reg(x) {
                                x_here += 1;
                            }
                            if *v == Val::Reg(y) {
                                y_here = true;
                            }
                        });
                        if y_here {
                            first_y = Some(j);
                            break;
                        }
                        x_seen += x_here;
                        if x_here > 0 && sum_operand(&inst.op) != Some(x) {
                            x_real += 1;
                        }
                    }
                    let stop = match first_y {
                        Some(k) => k,
                        None if end == insts.len() => end,
                        None => return None,
                    };
                    // Every other use of `x` comes before that point (the sum
                    // itself is one use), so `x` dies there.
                    let total = uses.get(x.0 as usize).copied().unwrap_or(0);
                    (x_real > 0 && x_seen + 1 == total && stop > i + 1).then_some(stop - 1)
                });
            match target {
                Some(j) => {
                    // Rotate rather than remove and insert, so a move
                    // costs its distance and not the rest of the block.
                    insts[i..=j].rotate_left(1);
                    moved[i..=j].rotate_left(1);
                    moved[j] = true;
                    changed = true;
                    // The instruction now at `i` has not been looked at.
                }
                None => i += 1,
            }
        }
    }
    changed
}

/// Which vregs of `func` are live: used, directly or through other
/// live values, by a terminator, an edge or an instruction that
/// dead-code elimination keeps whether or not its result is used.
fn live_values(func: &Function) -> Vec<bool> {
    let n = func.vreg_types.len();
    let mut def_op: Vec<Option<&Op>> = vec![None; n];
    let mut live = vec![false; n];
    let mut stack: Vec<VReg> = Vec::new();
    let mark = |val: &Val, live: &mut [bool], stack: &mut Vec<VReg>| {
        if let Val::Reg(v) = val {
            if let Some(l) = live.get_mut(v.0 as usize) {
                if !*l {
                    *l = true;
                    stack.push(*v);
                }
            }
        }
    };
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match inst.def {
                Some(d) if super::dce::removable(&inst.op) => {
                    if let Some(slot) = def_op.get_mut(d.0 as usize) {
                        *slot = Some(&inst.op);
                    }
                }
                _ => super::super::verify::for_each_op_use(&inst.op, &mut |v: &Val| {
                    mark(v, &mut live, &mut stack)
                }),
            }
        }
        super::super::verify::for_each_term_and_edge_use(
            func,
            BlockId(b as u32),
            &block.term,
            &mut |v: &Val| mark(v, &mut live, &mut stack),
        );
    }
    while let Some(v) = stack.pop() {
        if let Some(op) = def_op[v.0 as usize] {
            super::super::verify::for_each_op_use(op, &mut |u: &Val| {
                mark(u, &mut live, &mut stack)
            });
        }
    }
    live
}

/// How many times each vreg of `func` is used, by instructions,
/// terminators and edges.
fn use_counts(func: &Function) -> Vec<u32> {
    let mut uses = vec![0u32; func.vreg_types.len()];
    for (b, block) in func.blocks.iter().enumerate() {
        let mut count = |val: &Val| {
            if let Val::Reg(v) = val {
                if let Some(c) = uses.get_mut(v.0 as usize) {
                    *c += 1;
                }
            }
        };
        for inst in &block.insts {
            super::super::verify::for_each_op_use(&inst.op, &mut count);
        }
        super::super::verify::for_each_term_and_edge_use(
            func,
            BlockId(b as u32),
            &block.term,
            &mut count,
        );
    }
    uses
}

/// The register operand `x` of `x + c`, `x - c` or a constant pointer
/// offset from `x`.
fn sum_operand(op: &Op) -> Option<VReg> {
    match op {
        Op::Bin {
            op: BinOp::Add | BinOp::Sub,
            ty,
            a: Val::Reg(x),
            b: Val::Int(_),
        } if plain_bits(ty).is_some() => Some(*x),
        Op::PtrOff {
            base: Val::Reg(x), ..
        } => Some(*x),
        _ => None,
    }
}

/// 8, 16, 32 or 64 for those integer types.
fn plain_bits(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Int(n @ (8 | 16 | 32 | 64)) => Some(*n),
        _ => None,
    }
}

fn mask(bits: u32) -> u128 {
    (1u128 << bits) - 1
}

/// The constant `val` reduced to `bits` bits.
fn constant(val: &Val, bits: u32) -> Option<u128> {
    match val {
        Val::Int(x) => Some(x & mask(bits)),
        _ => None,
    }
}

/// `(x, c)` when `op` is `x + c` or `x - c` (as `x + (-c)`) on a plain
/// integer type.
fn offset_of(op: &Op) -> Option<(VReg, u128)> {
    let Op::Bin { op, ty, a, b } = op else {
        return None;
    };
    let bits = plain_bits(ty)?;
    let (Val::Reg(x), Some(c)) = (a, constant(b, bits)) else {
        return None;
    };
    if c == 0 {
        return None;
    }
    match op {
        BinOp::Add => Some((*x, c)),
        BinOp::Sub => Some((*x, c.wrapping_neg() & mask(bits))),
        _ => None,
    }
}

/// Rewrite `icmp eq|ne x, k` into `icmp eq|ne y, k + c` for an earlier
/// `y = x + c` of the same type in `sums`, keeping the constant within a
/// 32-bit immediate. Returns whether it did.
fn compare_sum(op: &mut Op, sums: &FastMap<VReg, (VReg, u128)>) -> bool {
    let Op::ICmp { pred, ty, a, b } = op else {
        return false;
    };
    let (Some(bits), true) = (plain_bits(ty), matches!(*pred, "eq" | "ne")) else {
        return false;
    };
    let (Val::Reg(x), Some(k)) = (&*a, constant(b, bits)) else {
        return false;
    };
    let Some(&(y, c)) = sums.get(x) else {
        return false;
    };
    let new = k.wrapping_add(c) & mask(bits);
    let shift = 128 - bits;
    let signed = ((new << shift) as i128) >> shift;
    if i32::try_from(signed).is_err() {
        return false;
    }
    *a = Val::Reg(y);
    *b = Val::Int(new);
    true
}

/// What `op` always equals, when it is an identity.
fn identity(op: &Op) -> Option<Val> {
    let Op::Bin { op, ty, a, b } = op else {
        return None;
    };
    let bits = plain_bits(ty)?;
    let ones = mask(bits);
    let (x, c) = match (constant(a, bits), constant(b, bits)) {
        (_, Some(c)) => (a, c),
        (Some(c), None)
            if matches!(
                op,
                BinOp::Add | BinOp::Or | BinOp::Xor | BinOp::Mul | BinOp::And
            ) =>
        {
            (b, c)
        }
        _ => return None,
    };
    let keep = |v: &Val| matches!(v, Val::Reg(_) | Val::Int(_)).then(|| v.clone());
    match (op, c) {
        (BinOp::Add | BinOp::Sub | BinOp::Or | BinOp::Xor, 0)
        | (BinOp::Shl | BinOp::LShr | BinOp::AShr, 0)
        | (BinOp::Mul | BinOp::UDiv | BinOp::SDiv, 1) => keep(x),
        (BinOp::And, c) if c == ones => keep(x),
        (BinOp::Mul | BinOp::And, 0) | (BinOp::URem | BinOp::SRem, 1) => Some(Val::Int(0)),
        _ => None,
    }
}

/// Rewrite a division or remainder of `def` by a power of two into
/// shifts and masks appended to `out`; returns whether it did.
fn divide(func: &mut Function, out: &mut Vec<Inst>, def: VReg, op: &Op) -> bool {
    let Op::Bin { op, ty, a, b } = op else {
        return false;
    };
    let Some(bits) = plain_bits(ty) else {
        return false;
    };
    let Some(c) = constant(b, bits) else {
        return false;
    };
    if c < 2 || !c.is_power_of_two() || !matches!(a, Val::Reg(_)) {
        return false;
    }
    let k = c.trailing_zeros();
    let int = |x: u128| Val::Int(x & mask(bits));
    let bin = |op, a: Val, b: Val| Op::Bin {
        op,
        ty: ty.clone(),
        a,
        b,
    };
    match op {
        BinOp::UDiv => out.push(Inst {
            def: Some(def),
            op: bin(BinOp::LShr, a.clone(), int(k as u128)),
        }),
        BinOp::URem => out.push(Inst {
            def: Some(def),
            op: bin(BinOp::And, a.clone(), int(c - 1)),
        }),
        // A signed divisor must be positive: 2^(n-1) is the most
        // negative value, not a power of two.
        BinOp::SDiv | BinOp::SRem if k < bits - 1 => {
            let mut fresh = |out: &mut Vec<Inst>, op: Op| {
                let v = VReg(func.vreg_types.len() as u32);
                func.vreg_types.push(ty.clone());
                out.push(Inst { def: Some(v), op });
                Val::Reg(v)
            };
            // t = 2^k - 1 when x < 0, else 0.
            let t = if k == 1 {
                fresh(out, bin(BinOp::LShr, a.clone(), int(bits as u128 - 1)))
            } else {
                let sign = fresh(out, bin(BinOp::AShr, a.clone(), int(bits as u128 - 1)));
                fresh(out, bin(BinOp::LShr, sign, int((bits - k) as u128)))
            };
            let biased = fresh(out, bin(BinOp::Add, a.clone(), t));
            if *op == BinOp::SDiv {
                out.push(Inst {
                    def: Some(def),
                    op: bin(BinOp::AShr, biased, int(k as u128)),
                });
            } else {
                let down = fresh(out, bin(BinOp::And, biased, int(c.wrapping_neg())));
                out.push(Inst {
                    def: Some(def),
                    op: bin(BinOp::Sub, a.clone(), down),
                });
            }
        }
        _ => return false,
    }
    true
}

/// Whether the result of `op` has its sign bit clear, given the
/// registers already known to.
fn known_nonneg(op: &Op, nonneg: &FastSet<VReg>) -> bool {
    let pos = |v: &Val, bits: u32| match v {
        Val::Reg(r) => nonneg.contains(r),
        Val::Int(x) => (x & mask(bits)) >> (bits - 1) == 0,
        _ => false,
    };
    match op {
        Op::Bin { op, ty, a, b } => {
            let Some(bits) = plain_bits(ty) else {
                return false;
            };
            let c = constant(b, bits);
            match op {
                BinOp::And => pos(a, bits) || pos(b, bits),
                BinOp::Or | BinOp::Xor => pos(a, bits) && pos(b, bits),
                BinOp::LShr => matches!(c, Some(k) if k >= 1 && k < bits as u128),
                BinOp::URem => matches!(c, Some(d) if d >= 1 && d <= 1u128 << (bits - 1)),
                BinOp::UDiv => matches!(c, Some(d) if d >= 2),
                _ => false,
            }
        }
        Op::Cast {
            op: CastOp::ZExt,
            from,
            to,
            ..
        } => match (from.int_bits(), plain_bits(to)) {
            (Some(f), Some(t)) => f < t,
            _ => false,
        },
        _ => false,
    }
}
