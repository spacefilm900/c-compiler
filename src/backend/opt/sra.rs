//! Scalar replacement of small aggregates (docs/BACKEND_DESIGN.md,
//! section 11, milestone M39).
//!
//! A small local struct or array (an entry-block `alloca` of at most
//! [`MAX_BYTES`] bytes) whose address never escapes is split into one
//! `alloca` per scalar field the function reads or writes, so that
//! register promotion ([`super::mem2reg`], which runs next) can keep each
//! field in an SSA value. Only what is easy to prove is split:
//!
//! - every use of the address, directly or through constant `PtrOff`
//!   offsets, is a non-`volatile`, non-atomic scalar load or store, a
//!   whole-object non-`volatile` `llvm.memcpy` / `llvm.memmove` into or
//!   out of it, or a whole-object `MemZero`; any other use (a call
//!   argument, a stored pointer, a compare, a variable index, a phi, ...)
//!   keeps the aggregate in memory;
//! - the fields are the distinct (offset, type) pairs of the scalar
//!   accesses; two of them must be equal or must not overlap;
//! - when the aggregate is copied out, the fields must cover every byte,
//!   so the copy loses nothing (padding included).
//!
//! A copy in becomes one load from the source and one store per field; a
//! copy out, one load per field and one store to the destination; a
//! `MemZero`, one store of zero per field. Both intrinsics copy the
//! bytes as if through a temporary (LLVM Language Reference,
//! "'llvm.memcpy' Intrinsic" and "'llvm.memmove' Intrinsic"), and the
//! other operand of such a copy cannot point into the aggregate: its
//! address is used nowhere else, and C reaches an object only through
//! pointers derived from it (N1570 6.5.6p8). A function that calls
//! `setjmp` is left alone, as register promotion leaves it. `-O0` does
//! not run the pass.

use super::super::bir::*;
use super::super::fasthash::{FastMap, FastSet};
use super::super::verify::{for_each_op_use, for_each_term_use, reverse_postorder};
use super::mem2reg::calls_setjmp;

/// The largest aggregate that is split.
pub const MAX_BYTES: u64 = 64;

/// The bytes of a scalar field type this pass splits out.
fn field_bytes(ty: &Ty) -> Option<u64> {
    match ty {
        Ty::Int(bits) if matches!(bits, 8 | 16 | 32 | 64) => Some(u64::from(*bits / 8)),
        Ty::Ptr | Ty::F64 => Some(8),
        Ty::F32 => Some(4),
        _ => None,
    }
}

/// `(dest, src, length)` of a non-`volatile` `llvm.memcpy` or
/// `llvm.memmove` with a constant length.
fn mem_copy(op: &Op) -> Option<(&Val, &Val, u64)> {
    let Op::Call {
        callee: Callee::Direct(name),
        args,
        ..
    } = op
    else {
        return None;
    };
    if !(name.starts_with("llvm.memcpy.") || name.starts_with("llvm.memmove.")) || args.len() != 4 {
        return None;
    }
    let (Val::Int(len), Val::Int(0)) = (&args[2].2, &args[3].2) else {
        return None;
    };
    Some((&args[0].2, &args[1].2, u64::try_from(*len).ok()?))
}

/// What the uses of one aggregate allow.
#[derive(Default)]
struct Aggregate {
    size: u64,
    fields: Vec<(u64, Ty)>,
    copied_out: bool,
    /// A copy, a `MemZero`, or an access through an offset: something
    /// register promotion alone cannot handle.
    needs_split: bool,
    bad: bool,
}

impl Aggregate {
    fn access(&mut self, offset: u64, ty: &Ty) {
        match field_bytes(ty) {
            Some(b) if offset + b <= self.size => {
                if !self.fields.iter().any(|(o, t)| *o == offset && t == ty) {
                    self.fields.push((offset, ty.clone()));
                }
            }
            _ => self.bad = true,
        }
    }

    /// Fields equal or disjoint, and covering every byte when copied out.
    /// M46: multiple scalar types at the same offset whose widest access is
    /// 8 bytes (e.g. `i64` / `ptr` / `f64` / narrow `i8`..`i32` in a union
    /// such as `JSValue`) canonicalize to one 8-byte `i64` field.
    fn fields_ok(&mut self) -> bool {
        self.fields.sort_by_key(|(o, t)| (*o, field_bytes(t)));
        let mut canon: Vec<(u64, Ty)> = Vec::new();
        let mut i = 0;
        while i < self.fields.len() {
            let off = self.fields[i].0;
            let mut j = i + 1;
            while j < self.fields.len() && self.fields[j].0 == off {
                j += 1;
            }
            if j - i == 1 {
                canon.push(self.fields[i].clone());
            } else {
                // Mixed types at the same offset: allow if widest is 8 bytes
                // and every type is i64, ptr, f64, or narrow int (8/16/32).
                let all_ok = self.fields[i..j]
                    .iter()
                    .all(|(_, t)| matches!(t, Ty::Int(8 | 16 | 32 | 64) | Ty::Ptr | Ty::F64));
                let has_8 = self.fields[i..j]
                    .iter()
                    .any(|(_, t)| field_bytes(t) == Some(8));
                if !all_ok || !has_8 {
                    return false;
                }
                canon.push((off, Ty::Int(64)));
            }
            i = j;
        }
        let mut end = 0;
        for (o, t) in &canon {
            if *o < end {
                return false;
            }
            if self.copied_out && *o != end {
                return false;
            }
            end = o + field_bytes(t).expect("checked");
        }
        if self.copied_out && end != self.size {
            return false;
        }
        self.fields = canon;
        true
    }
}

/// Split what can be split in `func`. Returns whether anything changed.
pub fn run(func: &mut Function) -> bool {
    if func.blocks.is_empty() || calls_setjmp(func) {
        return false;
    }
    let mut changed = false;
    // A copy between two aggregates splits the destination first; the
    // source is looked at again in the next round.
    for _ in 0..3 {
        if !round(func) {
            break;
        }
        changed = true;
    }
    changed
}

fn round(func: &mut Function) -> bool {
    let mut aggs: FastMap<VReg, Aggregate> = FastMap::default();
    // Each address derived from an aggregate: (aggregate, offset).
    let mut root: FastMap<VReg, (VReg, u64)> = FastMap::default();
    for inst in &func.blocks[0].insts {
        if let (
            Op::Alloca {
                size, count: None, ..
            },
            Some(def),
        ) = (&inst.op, inst.def)
        {
            if (1..=MAX_BYTES).contains(size) {
                aggs.insert(
                    def,
                    Aggregate {
                        size: *size,
                        ..Aggregate::default()
                    },
                );
                root.insert(def, (def, 0));
            }
        }
    }
    if aggs.is_empty() {
        return false;
    }
    // Definitions dominate their uses, so reverse postorder sees an
    // address before any offset from it (phis are uses, never offsets).
    for b in reverse_postorder(func) {
        for inst in &func.blocks[b.0 as usize].insts {
            if let (
                Op::PtrOff {
                    base: Val::Reg(base),
                    offset,
                },
                Some(def),
            ) = (&inst.op, inst.def)
            {
                if let Some(&(a, o)) = root.get(base) {
                    let size = aggs[&a].size;
                    match o.checked_add_signed(*offset) {
                        Some(n) if n <= size => {
                            root.insert(def, (a, n));
                        }
                        _ => aggs.get_mut(&a).expect("known").bad = true,
                    }
                }
            }
        }
    }
    let at = |v: &Val| match v {
        Val::Reg(r) => root.get(r).copied(),
        _ => None,
    };
    let mut deferred: FastSet<VReg> = FastSet::default();
    for block in &func.blocks {
        for inst in &block.insts {
            match &inst.op {
                Op::PtrOff { base, .. } if at(base).is_some() => {
                    // Already followed; a use of the offset is classified
                    // where it is used. (Unreachable code is not in the
                    // reverse postorder: its offsets are unknown, so a use
                    // of one keeps nothing unsound, but mark it anyway.)
                    if inst.def.is_none_or(|d| !root.contains_key(&d)) {
                        let (a, _) = at(base).expect("checked");
                        aggs.get_mut(&a).expect("known").bad = true;
                    }
                }
                Op::Load {
                    ty,
                    ptr,
                    volatile: false,
                    atomic: None,
                    ..
                } if at(ptr).is_some() => {
                    let (a, o) = at(ptr).expect("checked");
                    let agg = aggs.get_mut(&a).expect("known");
                    agg.access(o, ty);
                    agg.needs_split |= *ptr != Val::Reg(a);
                }
                Op::Store {
                    ty,
                    val,
                    ptr,
                    volatile: false,
                    atomic: None,
                    ..
                } if at(ptr).is_some() => {
                    let (a, o) = at(ptr).expect("checked");
                    let agg = aggs.get_mut(&a).expect("known");
                    agg.access(o, ty);
                    agg.needs_split |= *ptr != Val::Reg(a);
                    if let Some((v, _)) = at(val) {
                        aggs.get_mut(&v).expect("known").bad = true;
                    }
                }
                Op::MemZero {
                    ptr,
                    size,
                    volatile: false,
                    ..
                } if at(ptr).is_some() => {
                    let (a, o) = at(ptr).expect("checked");
                    let agg = aggs.get_mut(&a).expect("known");
                    agg.needs_split = true;
                    if o != 0 || *size != agg.size {
                        agg.bad = true;
                    }
                }
                op => {
                    if let Some((dst, src, len)) = mem_copy(op) {
                        let (d, s) = (at(dst), at(src));
                        if let Some((a, o)) = d {
                            let agg = aggs.get_mut(&a).expect("known");
                            agg.needs_split = true;
                            if o != 0 || len != agg.size || s.is_some_and(|(b, _)| b == a) {
                                agg.bad = true;
                            }
                        }
                        if let Some((a, o)) = s {
                            let agg = aggs.get_mut(&a).expect("known");
                            agg.needs_split = true;
                            agg.copied_out = true;
                            if o != 0 || len != agg.size {
                                agg.bad = true;
                            }
                            if d.is_some() {
                                deferred.insert(a);
                            }
                        }
                        continue;
                    }
                    for_each_op_use(op, &mut |v| {
                        if let Some((a, _)) = at(v) {
                            aggs.get_mut(&a).expect("known").bad = true;
                        }
                    });
                }
            }
        }
        for_each_term_use(&block.term, &mut |v| {
            if let Some((a, _)) = at(v) {
                aggs.get_mut(&a).expect("known").bad = true;
            }
        });
    }
    // Phi operands from unreachable predecessors and the like are uses
    // too: for_each_op_use above saw every operand of every instruction.
    let mut split: FastMap<VReg, Vec<(u64, Ty)>> = FastMap::default();
    for (a, mut agg) in aggs {
        if !agg.bad && agg.needs_split && !deferred.contains(&a) && agg.fields_ok() {
            split.insert(a, agg.fields);
        }
    }
    if split.is_empty() {
        return false;
    }
    rewrite(func, &split, &root);
    true
}

fn new_reg(func: &mut Function, ty: Ty) -> VReg {
    let r = VReg(func.vreg_types.len() as u32);
    func.vreg_types.push(ty);
    r
}

fn zero(ty: &Ty) -> Val {
    match ty {
        Ty::Ptr => Val::Null,
        Ty::F32 | Ty::F64 => Val::Float(0),
        _ => Val::Int(0),
    }
}

fn rewrite(
    func: &mut Function,
    split: &FastMap<VReg, Vec<(u64, Ty)>>,
    root: &FastMap<VReg, (VReg, u64)>,
) {
    // The field allocas, in field order, keyed by (aggregate, offset) -> (alloca_reg, canon_ty).
    let mut field_reg: FastMap<(VReg, u64), (VReg, Ty)> = FastMap::default();
    let mut entry_new: FastMap<VReg, Vec<Inst>> = FastMap::default();
    let mut keys: Vec<&VReg> = split.keys().collect();
    keys.sort();
    for &a in keys {
        let mut insts = Vec::new();
        for (o, ty) in &split[&a] {
            let bytes = field_bytes(ty).expect("checked");
            let r = new_reg(func, Ty::Ptr);
            insts.push(Inst {
                def: Some(r),
                op: Op::Alloca {
                    size: bytes,
                    count: None,
                    align: bytes,
                },
            });
            field_reg.insert((a, *o), (r, ty.clone()));
        }
        entry_new.insert(a, insts);
    }
    let split_at = |v: &Val| match v {
        Val::Reg(r) => root.get(r).copied().filter(|(a, _)| split.contains_key(a)),
        _ => None,
    };
    for b in 0..func.blocks.len() {
        let old = std::mem::take(&mut func.blocks[b].insts);
        let mut out = Vec::with_capacity(old.len());
        for inst in old {
            if let Some(d) = inst.def {
                if let Some(new) = entry_new.remove(&d) {
                    // The aggregate's own alloca: its fields instead.
                    out.extend(new);
                    continue;
                }
                if matches!(inst.op, Op::PtrOff { .. }) && split_at(&Val::Reg(d)).is_some() {
                    continue;
                }
            }
            match &inst.op {
                Op::Load { ty, ptr, .. } if split_at(ptr).is_some() => {
                    let (a, o) = split_at(ptr).expect("checked");
                    let (freg, fty) = field_reg[&(a, o)].clone();
                    if *ty == fty {
                        let slot_align = field_bytes(&fty).expect("checked");
                        let mut inst = inst;
                        if let Op::Load { ptr, align, .. } = &mut inst.op {
                            *ptr = Val::Reg(freg);
                            if *align > slot_align {
                                *align = slot_align;
                            }
                        }
                        out.push(inst);
                    } else {
                        // Canonical i64 field read as ptr / f64 / narrow int.
                        let raw = new_reg(func, Ty::Int(64));
                        out.push(Inst {
                            def: Some(raw),
                            op: Op::Load {
                                ty: Ty::Int(64),
                                ptr: Val::Reg(freg),
                                align: 8,
                                volatile: false,
                                atomic: None,
                            },
                        });
                        let cast_op = match ty {
                            Ty::Ptr => CastOp::IntToPtr,
                            Ty::F64 => CastOp::Bitcast,
                            Ty::Int(_) => CastOp::Trunc,
                            _ => unreachable!("checked in fields_ok"),
                        };
                        out.push(Inst {
                            def: inst.def,
                            op: Op::Cast {
                                op: cast_op,
                                from: Ty::Int(64),
                                a: Val::Reg(raw),
                                to: ty.clone(),
                            },
                        });
                    }
                    continue;
                }
                Op::Store { ty, val, ptr, .. } if split_at(ptr).is_some() => {
                    let (a, o) = split_at(ptr).expect("checked");
                    let (freg, fty) = field_reg[&(a, o)].clone();
                    if *ty == fty {
                        let slot_align = field_bytes(&fty).expect("checked");
                        let mut inst = inst;
                        if let Op::Store { ptr, align, .. } = &mut inst.op {
                            *ptr = Val::Reg(freg);
                            if *align > slot_align {
                                *align = slot_align;
                            }
                        }
                        out.push(inst);
                    } else {
                        let val = val.clone();
                        match ty {
                            Ty::Ptr | Ty::F64 => {
                                let cast_op = if *ty == Ty::Ptr {
                                    CastOp::PtrToInt
                                } else {
                                    CastOp::Bitcast
                                };
                                let bits = new_reg(func, Ty::Int(64));
                                out.push(Inst {
                                    def: Some(bits),
                                    op: Op::Cast {
                                        op: cast_op,
                                        from: ty.clone(),
                                        a: val,
                                        to: Ty::Int(64),
                                    },
                                });
                                out.push(Inst {
                                    def: None,
                                    op: Op::Store {
                                        ty: Ty::Int(64),
                                        val: Val::Reg(bits),
                                        ptr: Val::Reg(freg),
                                        align: 8,
                                        volatile: false,
                                        atomic: None,
                                    },
                                });
                            }
                            Ty::Int(k) => {
                                let old = new_reg(func, Ty::Int(64));
                                out.push(Inst {
                                    def: Some(old),
                                    op: Op::Load {
                                        ty: Ty::Int(64),
                                        ptr: Val::Reg(freg),
                                        align: 8,
                                        volatile: false,
                                        atomic: None,
                                    },
                                });
                                let keep_mask = (!((1u64 << k) - 1)) as u128;
                                let hi = new_reg(func, Ty::Int(64));
                                out.push(Inst {
                                    def: Some(hi),
                                    op: Op::Bin {
                                        op: BinOp::And,
                                        ty: Ty::Int(64),
                                        a: Val::Reg(old),
                                        b: Val::Int(keep_mask),
                                    },
                                });
                                let lo = new_reg(func, Ty::Int(64));
                                out.push(Inst {
                                    def: Some(lo),
                                    op: Op::Cast {
                                        op: CastOp::ZExt,
                                        from: ty.clone(),
                                        a: val,
                                        to: Ty::Int(64),
                                    },
                                });
                                let merged = new_reg(func, Ty::Int(64));
                                out.push(Inst {
                                    def: Some(merged),
                                    op: Op::Bin {
                                        op: BinOp::Or,
                                        ty: Ty::Int(64),
                                        a: Val::Reg(hi),
                                        b: Val::Reg(lo),
                                    },
                                });
                                out.push(Inst {
                                    def: None,
                                    op: Op::Store {
                                        ty: Ty::Int(64),
                                        val: Val::Reg(merged),
                                        ptr: Val::Reg(freg),
                                        align: 8,
                                        volatile: false,
                                        atomic: None,
                                    },
                                });
                            }
                            _ => unreachable!("checked in fields_ok"),
                        }
                    }
                    continue;
                }
                Op::MemZero { ptr, .. } if split_at(ptr).is_some() => {
                    let (a, _) = split_at(ptr).expect("checked");
                    for (o, ty) in &split[&a] {
                        let (freg, _) = &field_reg[&(a, *o)];
                        out.push(Inst {
                            def: None,
                            op: Op::Store {
                                ty: ty.clone(),
                                val: zero(ty),
                                ptr: Val::Reg(*freg),
                                align: field_bytes(ty).expect("checked"),
                                volatile: false,
                                atomic: None,
                            },
                        });
                    }
                    continue;
                }
                _ => {}
            }
            let Some((dst, src, _)) = mem_copy(&inst.op) else {
                out.push(inst);
                continue;
            };
            let (dst, src) = (dst.clone(), src.clone());
            if let Some((a, _)) = split_at(&dst) {
                // Copy in: load each field from the source.
                for (o, ty) in &split[&a] {
                    let from = offset_ptr(func, &mut out, &src, *o);
                    let t = new_reg(func, ty.clone());
                    out.push(Inst {
                        def: Some(t),
                        op: Op::Load {
                            ty: ty.clone(),
                            ptr: from,
                            align: 1,
                            volatile: false,
                            atomic: None,
                        },
                    });
                    out.push(Inst {
                        def: None,
                        op: Op::Store {
                            ty: ty.clone(),
                            val: Val::Reg(t),
                            ptr: Val::Reg(field_reg[&(a, *o)].0),
                            align: field_bytes(ty).expect("checked"),
                            volatile: false,
                            atomic: None,
                        },
                    });
                }
            } else if let Some((a, _)) = split_at(&src) {
                // Copy out: store each field to the destination.
                for (o, ty) in &split[&a] {
                    let t = new_reg(func, ty.clone());
                    out.push(Inst {
                        def: Some(t),
                        op: Op::Load {
                            ty: ty.clone(),
                            ptr: Val::Reg(field_reg[&(a, *o)].0),
                            align: field_bytes(ty).expect("checked"),
                            volatile: false,
                            atomic: None,
                        },
                    });
                    let to = offset_ptr(func, &mut out, &dst, *o);
                    out.push(Inst {
                        def: None,
                        op: Op::Store {
                            ty: ty.clone(),
                            val: Val::Reg(t),
                            ptr: to,
                            align: 1,
                            volatile: false,
                            atomic: None,
                        },
                    });
                }
            } else {
                out.push(inst);
            }
        }
        func.blocks[b].insts = out;
    }
}

/// `base + offset` as an operand, adding a `PtrOff` to `out` when needed.
fn offset_ptr(func: &mut Function, out: &mut Vec<Inst>, base: &Val, offset: u64) -> Val {
    let offset = i64::try_from(offset).expect("small aggregate");
    match base {
        _ if offset == 0 => base.clone(),
        Val::Sym(name, k) => Val::Sym(name.clone(), k + offset),
        _ => {
            let r = new_reg(func, Ty::Ptr);
            out.push(Inst {
                def: Some(r),
                op: Op::PtrOff {
                    base: base.clone(),
                    offset,
                },
            });
            Val::Reg(r)
        }
    }
}
