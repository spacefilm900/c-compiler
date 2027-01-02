//! Constraints on `_Atomic` types that lowering can represent (C11 6.7.2.4,
//! 6.7.3). Lock-free widths are 1, 2, 4, 8, and 16 bytes. Larger atomic
//! objects are not implemented (no locking runtime).

use super::*;
use std::collections::HashSet;

impl Sema<'_> {
    /// Diagnose an atomic type this compiler does not lower, including when
    /// it appears as a typedef, a member, a pointer target, or a parameter.
    pub(super) fn check_atomic_types(
        &self,
        ty: &CType,
        line: usize,
        column: usize,
    ) -> Result<(), Diagnostic> {
        self.check_atomic_types_allowing(ty, line, column, false)
    }

    /// Like [`Self::check_atomic_types`], but an incomplete atomic type is
    /// allowed. A prototype may name an incomplete type (C11 6.7.6.3p12);
    /// a known size that is not lock-free is still diagnosed.
    pub(super) fn check_atomic_types_allowing(
        &self,
        ty: &CType,
        line: usize,
        column: usize,
        allow_incomplete: bool,
    ) -> Result<(), Diagnostic> {
        if !self.uses_atomic {
            // No `_Atomic` token reached the parser, so no type here can be
            // atomic. Walking every reachable struct for each declaration
            // cost more than a fifth of `sqlite3.c`'s compile time.
            debug_assert!(
                bad_atomic(ty, &mut HashSet::new(), allow_incomplete).is_none(),
                "an atomic type in a unit with no _Atomic token"
            );
            return Ok(());
        }
        if let Some(message) = bad_atomic(ty, &mut HashSet::new(), allow_incomplete) {
            return self.err(line, column, message);
        }
        Ok(())
    }

    /// Like a cast, va_arg may name a pointer to an incomplete atomic type.
    pub(super) fn check_va_arg_atomic(
        &self,
        ty: &CType,
        line: usize,
        column: usize,
    ) -> Result<(), Diagnostic> {
        if !self.uses_atomic {
            // Keep the consistency check used for files without atomics.
            return self.check_atomic_types_allowing(ty, line, column, true);
        }
        match find_bad_atomic(ty, &mut HashSet::new(), true, Some(ty)) {
            Some(message) => self.err(line, column, message),
            None => Ok(()),
        }
    }
}

fn bad_atomic(ty: &CType, seen: &mut HashSet<u32>, allow_incomplete: bool) -> Option<String> {
    find_bad_atomic(ty, seen, allow_incomplete, None)
}

fn find_bad_atomic(
    ty: &CType,
    seen: &mut HashSet<u32>,
    allow_incomplete: bool,
    va_type: Option<&CType>,
) -> Option<String> {
    if ty.is_atomic() {
        match ty.size() {
            Some(size) if CType::is_lock_free_atomic_size(size) => {}
            Some(size) => {
                if let Some(name) = va_type {
                    return Some(format!(
                        "va_arg with type '{}': an atomic value in hcc must be 1, 2, 4, 8 or 16 bytes, and this one is {size} bytes",
                        name.display()
                    ));
                }
                return Some(format!(
                    "atomic type '{}' ({size} bytes) is not lock-free; this compiler \
                     supports lock-free atomics of 1, 2, 4, 8, or 16 bytes and does \
                     not implement locking atomics",
                    ty.display()
                ));
            }
            None if allow_incomplete => {}
            None => {
                return Some(format!("atomic type '{}' is incomplete", ty.display()));
            }
        }
    }
    // Recurse through pointers and arrays. Record types are memoized so a
    // self-referential struct, and a nest of unions, stays linear.
    match ty.peel() {
        CType::Pointer(inner) => find_bad_atomic(inner, seen, allow_incomplete, va_type),
        CType::Array(inner, _) => find_bad_atomic(inner, seen, allow_incomplete, va_type),
        CType::Func(func) => {
            find_bad_atomic(&func.ret, seen, allow_incomplete, va_type).or_else(|| {
                func.params
                    .iter()
                    .find_map(|param| find_bad_atomic(param, seen, allow_incomplete, va_type))
            })
        }
        CType::Struct(handle) => {
            if !seen.insert(handle.id()) {
                return None;
            }
            handle.fields_ref().and_then(|fields| {
                fields
                    .iter()
                    .find_map(|field| find_bad_atomic(&field.ty, seen, allow_incomplete, va_type))
            })
        }
        _ => None,
    }
}

impl Sema<'_> {
    /// Type-generic `__hcc_atomic_*` builtins used by <stdatomic.h>.
    pub(super) fn check_atomic_builtin(
        &mut self,
        expr: &mut Expr,
        name: &str,
        op: crate::builtins::AtomicOp,
    ) -> Result<(), Diagnostic> {
        use crate::builtins::AtomicOp;
        let (line, column, argc) = match expr {
            Expr::Call {
                args, line, column, ..
            } => (*line, *column, args.len()),
            _ => unreachable!("atomic builtin"),
        };
        let arity = op.arity();
        if argc != arity {
            return self.err(
                line,
                column,
                format!(
                    "function '{name}' expects {} {}, found {argc}",
                    arity,
                    if arity == 1 { "argument" } else { "arguments" },
                ),
            );
        }
        let Expr::Call { args, .. } = expr else {
            unreachable!("atomic builtin");
        };
        for arg in args.iter_mut() {
            self.check_expr(arg)?;
            self.decay(arg)?;
        }

        let ret = match op {
            AtomicOp::ThreadFence | AtomicOp::SignalFence => {
                require_order_ty(self, &args[0])?;
                check_fence_order(self, &args[0], op, name)?;
                CType::Void
            }
            AtomicOp::IsLockFree => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                let _ = obj.size();
                CType::from_name(TypeName::Bool)
            }
            AtomicOp::Init => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                let dest = obj.unqualified();
                self.can_assign(&dest, &args[1])?;
                CType::Void
            }
            AtomicOp::Load => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                require_order_ty(self, &args[1])?;
                check_named_order(self, &args[1], name, OrderUse::Load)?;
                obj.unqualified()
            }
            AtomicOp::Store => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                self.can_assign(&obj.unqualified(), &args[1])?;
                require_order_ty(self, &args[2])?;
                check_named_order(self, &args[2], name, OrderUse::Store)?;
                CType::Void
            }
            AtomicOp::FlagClear => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                // <stdatomic.h> stores the flag as `_Atomic unsigned char`.
                if obj.unqualified().as_integer() != Some(TypeName::UChar) {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to _Atomic unsigned char"),
                    );
                }
                require_order_ty(self, &args[1])?;
                check_named_order(self, &args[1], name, OrderUse::FlagClear)?;
                CType::Void
            }
            AtomicOp::Exchange => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                let dest = obj.unqualified();
                self.can_assign(&dest, &args[1])?;
                require_order_ty(self, &args[2])?;
                check_named_order(self, &args[2], name, OrderUse::Rmw)?;
                dest
            }
            AtomicOp::CompareExchange => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                let dest = obj.unqualified();
                let expected = args[1].ty().and_then(|ty| ty.pointee().cloned());
                let Some(expected) = expected else {
                    return self.err(
                        args[1].line(),
                        args[1].column(),
                        format!("expected-value argument of {name} must be a pointer"),
                    );
                };
                if expected.is_const() {
                    return self.err(
                        args[1].line(),
                        args[1].column(),
                        format!("expected-value argument of {name} must be a pointer to a non-const type"),
                    );
                }
                if expected.is_atomic() {
                    return self.err(
                        args[1].line(),
                        args[1].column(),
                        format!("expected-value argument of {name} must be a pointer to a non-atomic type"),
                    );
                }
                if !compatible(&expected.unqualified(), &dest) {
                    return self.err(
                        args[1].line(),
                        args[1].column(),
                        format!(
                            "expected-value argument of {name} must be a pointer to '{}'",
                            dest.display()
                        ),
                    );
                }
                self.can_assign(&dest, &args[2])?;
                require_order_ty(self, &args[3])?;
                require_order_ty(self, &args[4])?;
                if !args[5].ty().is_some_and(|ty| ty.is_integer()) {
                    return self.err(
                        args[5].line(),
                        args[5].column(),
                        format!("weak argument of {name} must be an integer"),
                    );
                }
                check_cmpxchg_orders(self, &args[3], &args[4], name)?;
                CType::from_name(TypeName::Bool)
            }
            AtomicOp::FetchAdd | AtomicOp::FetchSub => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                let dest = obj.unqualified();
                if dest.as_integer() == Some(TypeName::Bool) {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("{name} is not applicable to _Atomic _Bool"),
                    );
                }
                let operand = if dest.is_pointer() {
                    let pointee = dest.pointee().expect("pointer dest");
                    if pointee.size().is_none() && !pointee.is_vla() {
                        return self.err(
                            args[0].line(),
                            args[0].column(),
                            format!("{name} requires a pointer to a complete object type"),
                        );
                    }
                    CType::from_name(TypeName::ptrdiff_t())
                } else if dest.is_integer() {
                    dest.clone()
                } else {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("{name} requires an atomic integer or pointer type"),
                    );
                };
                self.can_assign(&operand, &args[1])?;
                require_order_ty(self, &args[2])?;
                check_named_order(self, &args[2], name, OrderUse::Rmw)?;
                dest
            }
            AtomicOp::FetchOr | AtomicOp::FetchXor | AtomicOp::FetchAnd => {
                let obj = atomic_object_ty(self, &args[0], name)?;
                if obj.is_const() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("argument of {name} must be a pointer to a non-const atomic type"),
                    );
                }
                let dest = obj.unqualified();
                if dest.as_integer() == Some(TypeName::Bool) {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("{name} is not applicable to _Atomic _Bool"),
                    );
                }
                if !dest.is_integer() {
                    return self.err(
                        args[0].line(),
                        args[0].column(),
                        format!("{name} requires an atomic integer type"),
                    );
                }
                self.can_assign(&dest, &args[1])?;
                require_order_ty(self, &args[2])?;
                check_named_order(self, &args[2], name, OrderUse::Rmw)?;
                dest
            }
        };

        if let Expr::Call { resolved, .. } = expr {
            *resolved = Some(CallRes {
                name: name.to_string(),
                ret: ret.clone(),
                params: Vec::new(),
                variadic: false,
                indirect: false,
            });
        }
        expr.set_ty(ret);
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrderUse {
    Load,
    Store,
    FlagClear,
    Rmw,
    Fence,
}

fn require_order_ty(sema: &Sema<'_>, expr: &Expr) -> Result<(), Diagnostic> {
    if expr.ty().is_some_and(|ty| ty.is_integer()) {
        Ok(())
    } else {
        sema.err(
            expr.line(),
            expr.column(),
            "memory_order argument must be an integer",
        )
    }
}

/// A folded `memory_order` value, a non-constant expression, or a
/// constant that does not fit in `i64` (and so cannot be 0–5).
fn const_order(expr: &Expr) -> Result<Option<i64>, u128> {
    match const_index(expr) {
        Ok(code) => Ok(Some(code)),
        Err(ConstError::Overflow(_)) => {
            let bits = eval_const_expr(expr)
                .map(|value| value.bits & value.ty.mask())
                .unwrap_or(0);
            Err(bits)
        }
        Err(_) => Ok(None),
    }
}

fn invalid_order_err(
    sema: &Sema<'_>,
    expr: &Expr,
    name: &str,
    code: impl std::fmt::Display,
) -> Result<(), Diagnostic> {
    sema.err(
        expr.line(),
        expr.column(),
        format!("invalid memory_order value {code} in {name}"),
    )
}

fn check_named_order(
    sema: &Sema<'_>,
    expr: &Expr,
    name: &str,
    use_: OrderUse,
) -> Result<(), Diagnostic> {
    let code = match const_order(expr) {
        Ok(Some(code)) => code,
        Ok(None) => return Ok(()),
        Err(bits) => return invalid_order_err(sema, expr, name, bits),
    };
    let Some(order) = memory_order_name(code) else {
        return invalid_order_err(sema, expr, name, code);
    };
    let ok = match use_ {
        OrderUse::Load => matches!(code, 0 | 1 | 2 | 5),
        OrderUse::Store => matches!(code, 0 | 3 | 5),
        // C11 7.17.8.2: flag clear forbids acquire and acq_rel, not consume.
        OrderUse::FlagClear => matches!(code, 0 | 1 | 3 | 5),
        OrderUse::Rmw | OrderUse::Fence => true,
    };
    if !ok {
        return sema.err(
            expr.line(),
            expr.column(),
            format!("memory_order_{order} is not valid for {name}"),
        );
    }
    Ok(())
}

fn check_fence_order(
    sema: &Sema<'_>,
    expr: &Expr,
    op: crate::builtins::AtomicOp,
    name: &str,
) -> Result<(), Diagnostic> {
    let _ = op;
    check_named_order(sema, expr, name, OrderUse::Fence)
}

fn check_cmpxchg_orders(
    sema: &Sema<'_>,
    success: &Expr,
    failure: &Expr,
    name: &str,
) -> Result<(), Diagnostic> {
    check_named_order(sema, success, name, OrderUse::Rmw)?;
    let fail = match const_order(failure) {
        Ok(Some(fail)) => fail,
        Ok(None) => return Ok(()),
        Err(bits) => return invalid_order_err(sema, failure, name, bits),
    };
    let Some(fail_name) = memory_order_name(fail) else {
        return invalid_order_err(sema, failure, name, fail);
    };
    // C11 7.17.7.4p2: failure is not release or acq_rel, and is no
    // stronger than success.
    if fail == 3 || fail == 4 {
        return sema.err(
            failure.line(),
            failure.column(),
            format!("memory_order_{fail_name} is not valid as a compare-exchange failure order"),
        );
    }
    if let Ok(Some(succ)) = const_order(success) {
        if fail > succ {
            return sema.err(
                failure.line(),
                failure.column(),
                format!(
                    "compare-exchange failure order memory_order_{fail_name} is stronger than the success order"
                ),
            );
        }
    }
    Ok(())
}

fn memory_order_name(code: i64) -> Option<&'static str> {
    Some(match code {
        0 => "relaxed",
        1 => "consume",
        2 => "acquire",
        3 => "release",
        4 => "acq_rel",
        5 => "seq_cst",
        _ => return None,
    })
}

/// The atomic object type pointed to by `arg`, or a diagnostic.
fn atomic_object_ty(sema: &Sema<'_>, arg: &Expr, name: &str) -> Result<CType, Diagnostic> {
    let Some(ty) = arg.ty() else {
        return sema.err(
            arg.line(),
            arg.column(),
            format!("argument of {name} is untyped"),
        );
    };
    let Some(inner) = ty.pointee() else {
        return sema.err(
            arg.line(),
            arg.column(),
            format!("argument of {name} must be a pointer to an atomic type"),
        );
    };
    if !inner.is_atomic() {
        return sema.err(
            arg.line(),
            arg.column(),
            format!("argument of {name} must be a pointer to an atomic type"),
        );
    }
    Ok(inner.clone())
}

impl Sema<'_> {
    /// GNU's `__sync_*` and `__atomic_*` builtin functions.
    pub(super) fn check_sync_builtin(
        &mut self,
        expr: &mut Expr,
        name: &str,
        op: crate::builtins::SyncOp,
    ) -> Result<(), Diagnostic> {
        use crate::builtins::SyncOp;
        let Expr::Call {
            args, line, column, ..
        } = expr
        else {
            unreachable!("atomic builtin");
        };
        let (line, column) = (*line, *column);
        let arity = crate::builtins::SyncOp::arity_of(name, op);
        if args.len() != arity {
            return self.err(
                line,
                column,
                format!(
                    "function '{name}' expects {} {}, found {}",
                    arity,
                    if arity == 1 { "argument" } else { "arguments" },
                    args.len()
                ),
            );
        }
        for arg in args.iter_mut() {
            self.check_expr(arg)?;
            self.decay(arg)?;
        }
        // Legacy `__sync_*` calls have no memory-order arguments.
        if !name.starts_with("__sync_") {
            let orders = match op {
                SyncOp::Fence { .. } => 0,
                SyncOp::Load => 1,
                SyncOp::Swap { .. } => 3,
                SyncOp::CompareExchange => {
                    // The `weak` flag is a `bool`, not a memory order.
                    self.can_assign(&CType::from_name(TypeName::Bool), &args[3])?;
                    4
                }
                _ => 2,
            };
            for order in &args[orders..] {
                require_order_ty(self, order)?;
            }
        }
        let ret = if matches!(op, SyncOp::Fence { .. }) {
            CType::Void
        } else {
            let object = args[0].ty().and_then(|ty| ty.pointee().cloned());
            let Some(object) = object else {
                return self.err(
                    line,
                    column,
                    format!("argument of {name} must be a pointer"),
                );
            };
            let dest = object.unqualified();
            if !(dest.is_integer() || dest.is_pointer())
                || !dest.size().is_some_and(CType::is_lock_free_atomic_size)
            {
                return self.err(
                    line,
                    column,
                    format!(
                        "{name} needs an integer or pointer object, not '{}'",
                        dest.display()
                    ),
                );
            }
            if op != SyncOp::Load && object.is_const() {
                return self.err(
                    line,
                    column,
                    format!("argument of {name} must not point to a const object"),
                );
            }
            match op {
                SyncOp::Fence { .. } | SyncOp::Load => dest,
                SyncOp::Store => {
                    // `__sync_lock_release(p)` stores zero.
                    if let Some(value) = args.get(1) {
                        self.can_assign(&dest, value)?;
                    }
                    CType::Void
                }
                SyncOp::Exchange => {
                    self.can_assign(&dest, &args[1])?;
                    dest
                }
                SyncOp::Rmw { .. } => {
                    // GNU allows pointers for every operation, treating
                    // them as `uintptr_t` values.
                    if dest.as_integer() == Some(TypeName::Bool) {
                        return self.err(
                            line,
                            column,
                            format!("{name} is not applicable to '{}'", dest.display()),
                        );
                    }
                    if !args[1].ty().is_some_and(|ty| ty.is_integer()) {
                        return self.err(
                            line,
                            column,
                            format!("the operand of {name} must be an integer"),
                        );
                    }
                    dest
                }
                SyncOp::Swap { old_value } => {
                    self.can_assign(&dest, &args[1])?;
                    self.can_assign(&dest, &args[2])?;
                    if old_value {
                        dest
                    } else {
                        CType::from_name(TypeName::Bool)
                    }
                }
                SyncOp::CompareExchange => {
                    let expected = args[1].ty().and_then(|ty| ty.pointee().cloned());
                    if !expected.is_some_and(|ty| {
                        !ty.is_const() && !ty.is_atomic() && compatible(&ty.unqualified(), &dest)
                    }) {
                        return self.err(
                            line,
                            column,
                            format!(
                                "expected-value argument of {name} must be a pointer to '{}'",
                                dest.display()
                            ),
                        );
                    }
                    self.can_assign(&dest, &args[2])?;
                    CType::from_name(TypeName::Bool)
                }
            }
        };
        if let Expr::Call { resolved, .. } = expr {
            *resolved = Some(CallRes {
                name: name.to_string(),
                ret: ret.clone(),
                params: Vec::new(),
                variadic: false,
                indirect: false,
            });
        }
        expr.set_ty(ret);
        Ok(())
    }
}
