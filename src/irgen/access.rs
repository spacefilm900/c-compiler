//! Memory access: record copies and addresses, loads and stores, bit-fields,
//! and scalar conversions.

use super::*;

impl Gen {
    /// Byte copy of a struct, including padding. `llvm.memmove` allows the
    /// source and destination to be the same object.
    pub(super) fn copy_struct(&mut self, ty: &CType, src: &str, dest: &str, src_volatile: bool) {
        if ty.is_atomic() {
            self.atomic_copy(ty, src, dest, false, true, src_volatile);
            return;
        }
        let size = ty.size().expect("complete struct");
        self.needs_memmove = true;
        // A volatile source or destination is one access. LLVM may drop a
        // non-volatile `memmove` of a volatile object.
        let volatile = if ty.is_volatile() || src_volatile {
            "true"
        } else {
            "false"
        };
        self.emit(&format!(
            "  call void @llvm.memmove.p0.p0.i64(ptr {dest}, ptr {src}, i64 {size}, i1 {volatile})"
        ));
    }

    /// Address of a record value. An atomic lvalue is snapshotted with a
    /// seq_cst load into a fresh, size-aligned slot so later ABI reads
    /// are not torn. Address-only uses go through [`Self::record_ptr`].
    pub(super) fn record_value_ptr(&mut self, expr: &Expr) -> String {
        if !is_atomic_object(expr) {
            return self.record_ptr(expr);
        }
        let ty = expr.ty().expect("typed");
        let src = self.record_ptr(expr);
        let tmp = self.entry_alloca_ir(&ty.ir_type(), ty.align());
        self.atomic_copy(&ty, &src, &tmp, true, false, ty.is_volatile());
        tmp
    }

    /// Pointer to the object representation of a struct or union expression.
    ///
    /// Lvalues are their address. A call, a conditional, or an assignment is
    /// materialized first, so `f().x` and `s = f()` see the returned bytes.
    pub(super) fn record_ptr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Var { .. }
            | Expr::Index { .. }
            | Expr::Str { .. }
            | Expr::Unary {
                op: UnaryOp::Deref, ..
            }
            | Expr::Member { .. }
            | Expr::CompoundLit { .. } => self.gen_addr(expr),
            Expr::VaArg { .. } => self.gen_va_record(expr),
            Expr::Assign { target, value, .. } => {
                let src_ty = value.ty().expect("typed");
                let src = self.record_value_ptr(value);
                let src_volatile = src_ty.is_volatile() && !is_atomic_object(value);
                let dest = self.gen_addr(target);
                let ty = target.ty().expect("struct assignment");
                if ty.is_atomic() {
                    // The expression value is the bytes stored, not a later
                    // read of the atomic destination (C11 6.5.16p3).
                    let result = self.entry_alloca_ir(&ty.ir_type(), ty.align());
                    self.copy_struct(&ty.non_atomic(), &src, &result, src_volatile);
                    self.atomic_copy(&ty, &result, &dest, false, true, false);
                    result
                } else {
                    self.copy_struct(&ty, &src, &dest, src_volatile);
                    dest
                }
            }
            Expr::Call { .. } => self.materialize_call(expr),
            Expr::Cond {
                cond,
                then_expr,
                else_expr,
                ty,
                ..
            } => {
                let ty = ty.clone().expect("typed conditional");
                let tmp = self.entry_alloca(&ty);
                let cond = self.gen_cond(cond);
                let then_label = self.label();
                let else_label = self.label();
                let end_label = self.label();
                self.br_cond(&cond, &then_label, &else_label);
                self.start(then_label);
                let then_volatile = then_expr.ty().is_some_and(|ty| ty.is_volatile());
                let then_src = self.record_value_ptr(then_expr);
                self.copy_struct(&ty, &then_src, &tmp, then_volatile);
                self.br(&end_label);
                self.start(else_label);
                let else_volatile = else_expr.ty().is_some_and(|ty| ty.is_volatile());
                let else_src = self.record_value_ptr(else_expr);
                self.copy_struct(&ty, &else_src, &tmp, else_volatile);
                self.br(&end_label);
                self.start(end_label);
                tmp
            }
            Expr::Comma { left, right, .. } => {
                let _ = self.gen_expr(left);
                self.record_ptr(right)
            }
            // GNU cast of a struct or union to its own type: the value, as a
            // copy, so it is not an alias of the operand's object.
            Expr::Cast { ty_name, expr, .. } => {
                let ty = ty_name.unqualified();
                let src_volatile = expr.ty().is_some_and(|t| t.is_volatile());
                let src = self.record_value_ptr(expr);
                let tmp = self.entry_alloca(&ty);
                self.copy_struct(&ty, &src, &tmp, src_volatile);
                tmp
            }
            Expr::StmtExpr { body, ty, .. } => {
                let ty = ty.clone().expect("typed statement expression");
                let depth = self.vla_depth();
                let Some(last) = self.gen_stmt_expr_body(body) else {
                    return self.ice_in(
                        expr,
                        "a struct or union statement expression does not end in an expression",
                    );
                };
                let volatile = last.ty().is_some_and(|ty| ty.is_volatile());
                let src = self.record_value_ptr(last);
                self.ensure_block();
                // The block's objects end with it; the value is a copy.
                let tmp = self.entry_alloca(&ty);
                self.copy_struct(&ty, &src, &tmp, volatile);
                self.leave_vla_to(depth);
                tmp
            }
            _ => self.ice_in(expr, "struct or union expression has no address"),
        }
    }

    /// Load the bytes that hold a bit-field which is not inside one
    /// declared-size storage unit, least significant byte first.
    fn load_bytes_i128(
        &mut self,
        addr: &str,
        container_off: u64,
        first: u64,
        bytes: u32,
        volatile: bool,
    ) -> String {
        let vol = if volatile { " volatile" } else { "" };
        let mut acc: Option<String> = None;
        for i in 0..bytes {
            let at = first + u64::from(i);
            let ptr = if at == container_off {
                addr.to_string()
            } else {
                self.offset_ptr(addr, at - container_off)
            };
            self.unaligned.insert(ptr.clone());
            let byte = self.fresh();
            self.emit(&format!("  {byte} = load{vol} i8, ptr {ptr}, align 1"));
            let wide = self.fresh();
            self.emit(&format!("  {wide} = zext i8 {byte} to i128"));
            let placed = if i == 0 {
                wide
            } else {
                let shifted = self.fresh();
                self.emit(&format!("  {shifted} = shl i128 {wide}, {}", i * 8));
                shifted
            };
            acc = Some(match acc {
                None => placed,
                Some(prev) => {
                    let merged = self.fresh();
                    self.emit(&format!("  {merged} = or i128 {prev}, {placed}"));
                    merged
                }
            });
        }
        acc.unwrap_or_else(|| "0".to_string())
    }

    fn store_bytes_i128(
        &mut self,
        addr: &str,
        container_off: u64,
        first: u64,
        bytes: u32,
        value: &str,
        volatile: bool,
    ) {
        let vol = if volatile { " volatile" } else { "" };
        for i in 0..bytes {
            let at = first + u64::from(i);
            let ptr = if at == container_off {
                addr.to_string()
            } else {
                self.offset_ptr(addr, at - container_off)
            };
            self.unaligned.insert(ptr.clone());
            let piece = if i == 0 {
                value.to_string()
            } else {
                let shifted = self.fresh();
                self.emit(&format!("  {shifted} = lshr i128 {value}, {}", i * 8));
                shifted
            };
            let byte = self.fresh();
            self.emit(&format!("  {byte} = trunc i128 {piece} to i8"));
            self.emit(&format!("  store{vol} i8 {byte}, ptr {ptr}, align 1"));
        }
    }

    fn store_bitfield_bytes(
        &mut self,
        addr: &str,
        info: &BitInfo,
        value: &str,
        from: &CType,
        expr: &Expr,
    ) -> String {
        let abs_bit = u64::from(info.abs_bit);
        let first = abs_bit / 8;
        let shift = (abs_bit % 8) as u32;
        let bytes = (shift + info.width).div_ceil(8);
        let volatile = expr.ty().is_some_and(|ty| ty.is_volatile());
        let raw = self.load_bytes_i128(addr, info.container_off, first, bytes, volatile);
        let declared_ty = CType::from_name(info.declared);
        let as_declared = self.convert(value, from, &declared_ty);
        let wide_ty = CType::from_name(TypeName::UInt128);
        let wide = self.convert(&as_declared, &declared_ty, &wide_ty);
        let mask = width_mask_u128(info.width);
        let masked = self.fresh();
        self.emit(&format!("  {masked} = and i128 {wide}, {mask}"));
        let placed = if shift == 0 {
            masked.clone()
        } else {
            let tmp = self.fresh();
            self.emit(&format!("  {tmp} = shl i128 {masked}, {shift}"));
            tmp
        };
        let clear = !(mask << shift);
        let cleared = self.fresh();
        self.emit(&format!("  {cleared} = and i128 {raw}, {clear}"));
        let merged = self.fresh();
        self.emit(&format!("  {merged} = or i128 {cleared}, {placed}"));
        self.store_bytes_i128(addr, info.container_off, first, bytes, &merged, volatile);
        let container = container_type(
            info.container_bits,
            info.signed_field,
            expr.ty().expect("typed").quals(),
        );
        let narrowed = self.convert(&masked, &wide_ty, &container);
        let value_ty = expr.ty().expect("bit-field value type");
        self.finish_bitfield(&narrowed, info, &container, &value_ty)
    }

    fn write_bits_bytes(&mut self, addr: &str, info: &BitStore, value_ty: &CType, value: &str) {
        let first = info.abs_bit / 8;
        let shift = (info.abs_bit % 8) as u32;
        let bytes = (shift + info.width).div_ceil(8);
        // Initializers are not volatile accesses, even when the object is
        // volatile: the container path writes them with plain loads and stores.
        let raw = self.load_bytes_i128(addr, info.container_off, first, bytes, false);
        let wide_ty = CType::from_name(TypeName::UInt128);
        let wide = self.convert(value, value_ty, &wide_ty);
        let mask = width_mask_u128(info.width);
        let masked = self.fresh();
        self.emit(&format!("  {masked} = and i128 {wide}, {mask}"));
        let placed = if shift == 0 {
            masked
        } else {
            let tmp = self.fresh();
            self.emit(&format!("  {tmp} = shl i128 {masked}, {shift}"));
            tmp
        };
        let clear = !(mask << shift);
        let cleared = self.fresh();
        self.emit(&format!("  {cleared} = and i128 {raw}, {clear}"));
        let merged = self.fresh();
        self.emit(&format!("  {merged} = or i128 {cleared}, {placed}"));
        self.store_bytes_i128(addr, info.container_off, first, bytes, &merged, false);
    }

    fn load_bitfield_bytes(&mut self, addr: &str, info: &BitInfo, expr: &Expr) -> String {
        let abs_bit = u64::from(info.abs_bit);
        let first = abs_bit / 8;
        let shift = (abs_bit % 8) as u32;
        let bytes = (shift + info.width).div_ceil(8);
        let volatile = expr.ty().is_some_and(|ty| ty.is_volatile());
        let raw = self.load_bytes_i128(addr, info.container_off, first, bytes, volatile);
        let shifted = if shift == 0 {
            raw
        } else {
            let tmp = self.fresh();
            self.emit(&format!("  {tmp} = lshr i128 {raw}, {shift}"));
            tmp
        };
        let mask = width_mask_u128(info.width);
        let masked = self.fresh();
        self.emit(&format!("  {masked} = and i128 {shifted}, {mask}"));
        let field = if info.signed_field && info.width < 128 {
            let up = 128 - info.width;
            let hi = self.fresh();
            self.emit(&format!("  {hi} = shl i128 {masked}, {up}"));
            let down = self.fresh();
            self.emit(&format!("  {down} = ashr i128 {hi}, {up}"));
            down
        } else {
            masked
        };
        let value_ty = expr.ty().expect("bit-field value type");
        self.convert_i128(&field, info.signed_field, &value_ty)
    }

    fn convert_i128(&mut self, value: &str, signed_field: bool, to: &CType) -> String {
        let from = CType::from_name(if signed_field {
            TypeName::Int128
        } else {
            TypeName::UInt128
        });
        self.convert(value, &from, to)
    }

    pub(super) fn load_bitfield(&mut self, expr: &Expr) -> String {
        let addr = self.gen_addr(expr);
        self.load_bitfield_at(&addr, expr)
    }

    pub(super) fn load_bitfield_at(&mut self, addr: &str, expr: &Expr) -> String {
        let Some(info) = bit_info(expr) else {
            return self.ice_in(
                expr,
                "bit-field load from an expression that is not a bit-field",
            );
        };
        if !bitfield_in_container(
            u64::from(info.abs_bit),
            info.width,
            info.container_off,
            info.container_bits,
        ) {
            return self.load_bitfield_bytes(addr, &info, expr);
        }
        let container = container_type(
            info.container_bits,
            info.signed_field,
            expr.ty().expect("typed").quals(),
        );
        let raw = self.load(&container, addr);
        let shift = info.abs_bit - (info.container_off as u32) * 8;
        let shifted = if shift == 0 {
            raw
        } else {
            let tmp = self.fresh();
            self.emit(&format!(
                "  {tmp} = lshr {} {raw}, {shift}",
                container.ir_type()
            ));
            tmp
        };
        let mask = if info.width >= 64 {
            u64::MAX
        } else {
            (1u64 << info.width) - 1
        };
        let masked = self.fresh();
        self.emit(&format!(
            "  {masked} = and {} {shifted}, {mask}",
            container.ir_type()
        ));
        let value_ty = expr.ty().expect("bit-field value type");
        self.finish_bitfield(&masked, &info, &container, &value_ty)
    }

    /// The value of a bit-field after it is stored: the written bits, masked
    /// to the field width, sign-extended when the field is signed, then
    /// converted to the promoted type. C11 6.5.16 says an assignment
    /// expression has that value. Reloading the container would be a second
    /// volatile access.
    pub(super) fn finish_bitfield(
        &mut self,
        masked: &str,
        info: &BitInfo,
        container: &CType,
        value_ty: &CType,
    ) -> String {
        let field = if info.signed_field && info.width < info.container_bits {
            let up = info.container_bits - info.width;
            let ir = container.ir_type();
            let hi = self.int_binary("shl", &ir, masked, &up.to_string());
            self.int_binary("ashr", &ir, &hi, &up.to_string())
        } else {
            masked.to_string()
        };
        self.convert(&field, container, value_ty)
    }

    pub(super) fn write_bits(
        &mut self,
        addr: &str,
        info: &BitStore,
        value_ty: &CType,
        value: &str,
    ) {
        if !bitfield_in_container(
            info.abs_bit,
            info.width,
            info.container_off,
            info.container_bits,
        ) {
            self.write_bits_bytes(addr, info, value_ty, value);
            return;
        }
        let container = container_type(info.container_bits, info.signed_field, value_ty.quals());
        let raw = self.load(&container, addr);
        let narrow = self.convert(value, value_ty, &container);
        let shift = (info.abs_bit - info.container_off.saturating_mul(8)) as u32;
        let mask = width_mask(info.width);
        let masked = self.int_binary("and", &container.ir_type(), &narrow, &mask.to_string());
        let placed = if shift == 0 {
            masked
        } else {
            self.int_binary("shl", &container.ir_type(), &masked, &shift.to_string())
        };
        let clear_mask = (!((mask as u128) << shift)) & width_mask_u128(info.container_bits);
        let cleared = self.fresh();
        self.emit(&format!(
            "  {cleared} = and {} {raw}, {clear_mask}",
            container.ir_type()
        ));
        let merged = self.fresh();
        self.emit(&format!(
            "  {merged} = or {} {cleared}, {placed}",
            container.ir_type()
        ));
        self.store(&container, &merged, addr);
    }

    pub(super) fn store_bitfield(
        &mut self,
        addr: &str,
        expr: &Expr,
        value: &str,
        from: &CType,
    ) -> String {
        let Some(info) = bit_info(expr) else {
            return self.ice_in(
                expr,
                "bit-field store to an expression that is not a bit-field",
            );
        };
        if !bitfield_in_container(
            u64::from(info.abs_bit),
            info.width,
            info.container_off,
            info.container_bits,
        ) {
            return self.store_bitfield_bytes(addr, &info, value, from, expr);
        }
        let container = container_type(
            info.container_bits,
            info.signed_field,
            expr.ty().expect("typed").quals(),
        );
        let raw = self.load(&container, addr);
        let value_ty = expr.ty().expect("bit-field value type");
        // Assignment converts to the declared type. `_Bool` is 0 or 1, so
        // masking the original bits would turn 2 into 0.
        let declared_ty = CType::from_name(info.declared);
        let as_declared = self.convert(value, from, &declared_ty);
        let from_ty = declared_ty;
        let narrow = self.convert(&as_declared, &from_ty, &container);
        let shift = info.abs_bit - (info.container_off as u32) * 8;
        let mask = width_mask(info.width);
        let masked = self.int_binary("and", &container.ir_type(), &narrow, &mask.to_string());
        let placed = if shift == 0 {
            masked.clone()
        } else {
            self.int_binary("shl", &container.ir_type(), &masked, &shift.to_string())
        };
        let clear_mask = (!((mask as u128) << shift)) & width_mask_u128(info.container_bits);
        let cleared = self.fresh();
        self.emit(&format!(
            "  {cleared} = and {} {raw}, {clear_mask}",
            container.ir_type()
        ));
        let merged = self.fresh();
        self.emit(&format!(
            "  {merged} = or {} {cleared}, {placed}",
            container.ir_type()
        ));
        self.store(&container, &merged, addr);
        self.finish_bitfield(&masked, &info, &container, &value_ty)
    }

    pub(super) fn store(&mut self, ty: &CType, value: &str, slot: &str) {
        if ty.is_atomic() {
            self.atomic_store(ty, value, slot);
            return;
        }
        let align = self.access_align(ty, slot);
        self.emit(&format!(
            "  store{} {} {value}, ptr {slot}, align {align}",
            vol_attr(ty),
            ty.ir_type(),
        ));
    }

    pub(super) fn load(&mut self, ty: &CType, slot: &str) -> String {
        if ty.is_atomic() {
            return self.atomic_load(ty, slot);
        }
        let tmp = self.fresh();
        let align = self.access_align(ty, slot);
        self.emit(&format!(
            "  {tmp} = load{} {}, ptr {slot}, align {align}",
            vol_attr(ty),
            ty.ir_type(),
        ));
        tmp
    }

    /// The alignment of an access through `slot`: the type's, or 1 for a
    /// member of a packed record.
    pub(super) fn access_align(&self, ty: &CType, slot: &str) -> u32 {
        if self.unaligned.contains(slot) {
            1
        } else {
            ty.align()
        }
    }

    /// Convert `value` from `from` to `to`.
    ///
    /// Integer conversions are `sext`, `zext`, or `trunc`. Same-width
    /// signed/unsigned changes need no instruction. Pointer-to-pointer is a
    /// no-op with opaque pointers. Integer-to-pointer sign- or zero-extends
    /// to i64 and uses `inttoptr`; a constant 0 becomes `null`. Pointer-to-
    /// integer is `ptrtoint` to the destination width. That is the
    /// implementation-defined conversion Clang uses on x86_64-pc-linux-gnu.
    pub(super) fn convert(&mut self, value: &str, from: &CType, to: &CType) -> String {
        // C11 6.3.1.2: a pointer converts to `_Bool` as 0 when null and 1
        // otherwise. Truncating the address to a byte is not that conversion.
        if from.is_pointer() && to.as_integer() == Some(TypeName::Bool) {
            let cmp = self.fresh();
            let tmp = self.fresh();
            self.emit(&format!("  {cmp} = icmp ne ptr {value}, null"));
            self.emit(&format!("  {tmp} = zext i1 {cmp} to i8"));
            return tmp;
        }
        if let (Some(from_i), Some(to_i)) = (from.as_integer(), to.as_integer()) {
            // `_Bool` is 0 or 1. A same-width truncation would keep the low
            // byte, so `( _Bool )2` would stay 2.
            if to_i == TypeName::Bool && from_i != TypeName::Bool {
                let cmp = self.int_icmp("ne", from_i.ir_type(), value, "0");
                return self.int_cast("zext", "i1", &cmp, "i8");
            }
            if from_i.width() == to_i.width() {
                return value.to_string();
            }
            let op = if to_i.width() < from_i.width() {
                "trunc"
            } else if from_i.is_signed() {
                "sext"
            } else {
                "zext"
            };
            return self.int_cast(op, from_i.ir_type(), value, to_i.ir_type());
        }
        if let (Some(from_f), Some(to_f)) = (from.as_float(), to.as_float()) {
            if from_f == to_f || from.ir_type() == to.ir_type() {
                return value.to_string();
            }
            let op = if float_rank(to_f) > float_rank(from_f) {
                "fpext"
            } else {
                "fptrunc"
            };
            let tmp = self.fresh();
            self.emit(&format!(
                "  {tmp} = {op} {} {value} to {}",
                from.ir_type(),
                to.ir_type()
            ));
            return tmp;
        }
        if from.is_pointer() && to.is_pointer() {
            return value.to_string();
        }
        if from.is_integer() && to.is_pointer() {
            if value == "0" {
                return "null".to_string();
            }
            let wide = self.convert(value, from, &CType::from_name(TypeName::int64(true)));
            let tmp = self.fresh();
            self.emit(&format!("  {tmp} = inttoptr i64 {wide} to ptr"));
            return tmp;
        }
        if from.is_pointer() && to.is_integer() {
            let tmp = self.fresh();
            self.emit(&format!(
                "  {tmp} = ptrtoint ptr {value} to {}",
                to.ir_type()
            ));
            return tmp;
        }
        if let (Some(kind), Some(TypeName::Bool)) = (from.float_kind(), to.as_integer()) {
            let cmp = self.fresh();
            let tmp = self.fresh();
            let zero = crate::float::llvm_const(kind, 0);
            self.emit(&format!(
                "  {cmp} = fcmp une {} {value}, {zero}",
                from.ir_type()
            ));
            self.emit(&format!("  {tmp} = zext i1 {cmp} to i8"));
            return tmp;
        }
        if from.is_float() && to.is_integer() {
            let op = if to.as_integer().is_some_and(TypeName::is_signed) {
                "fptosi"
            } else {
                "fptoui"
            };
            let tmp = self.fresh();
            self.emit(&format!(
                "  {tmp} = {op} {} {value} to {}",
                from.ir_type(),
                to.ir_type()
            ));
            return tmp;
        }
        if from.is_integer() && to.is_float() {
            let op = if from.as_integer().is_some_and(TypeName::is_signed) {
                "sitofp"
            } else {
                "uitofp"
            };
            let tmp = self.fresh();
            self.emit(&format!(
                "  {tmp} = {op} {} {value} to {}",
                from.ir_type(),
                to.ir_type()
            ));
            return tmp;
        }
        value.to_string()
    }

    pub(super) fn extend_i64(&mut self, value: &str, ty: &CType) -> String {
        self.convert(value, ty, &CType::from_name(TypeName::int64(true)))
    }

    /// A pointer operand, or a null pointer constant turned into `ptr null`.
    pub(super) fn as_ptr(&mut self, expr: &Expr) -> String {
        let value = self.gen_val(expr);
        let ty = expr.ty().expect("typed");
        if ty.is_pointer() {
            value
        } else {
            self.convert(&value, &ty, &CType::pointer(CType::Void))
        }
    }
}

/// True when the bit-field lies entirely inside the storage unit that
/// starts at `container_off`.
fn bitfield_in_container(
    abs_bit: u64,
    width: u32,
    container_off: u64,
    container_bits: u32,
) -> bool {
    let start = container_off.saturating_mul(8);
    abs_bit >= start && abs_bit - start + u64::from(width) <= u64::from(container_bits)
}

pub(super) struct BitInfo {
    pub(super) width: u32,
    pub(super) signed_field: bool,
    pub(super) container_bits: u32,
    pub(super) abs_bit: u32,
    pub(super) container_off: u64,
    pub(super) declared: TypeName,
}

pub(super) fn bit_info(expr: &Expr) -> Option<BitInfo> {
    match expr {
        Expr::Member {
            bit_width: Some(width),
            bit_signed,
            container_bits,
            abs_bit,
            bit_declared,
            offset,
            ..
        } => Some(BitInfo {
            width: *width,
            signed_field: *bit_signed,
            container_bits: *container_bits,
            abs_bit: *abs_bit,
            container_off: offset.unwrap_or(0),
            declared: *bit_declared,
        }),
        _ => None,
    }
}

pub(super) fn container_type(bits: u32, signed_field: bool, quals: Quals) -> CType {
    let name = match (bits, signed_field) {
        (8, true) => TypeName::SChar,
        (8, false) => TypeName::UChar,
        (16, true) => TypeName::Short,
        (16, false) => TypeName::UShort,
        (32, true) => TypeName::Int,
        (32, false) => TypeName::UInt,
        (_, signed) => TypeName::int64(signed),
    };
    CType::from_name(name).with_quals(quals)
}

pub(super) fn width_mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

pub(super) fn width_mask_u128(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    }
}

/// Whether `expr` names an atomic object, as opposed to a temporary that
/// already holds a value (a call, an assignment result, a conditional).
pub(super) fn is_atomic_object(expr: &Expr) -> bool {
    match expr {
        Expr::Comma { right, .. } => is_atomic_object(right),
        Expr::Var { .. }
        | Expr::Index { .. }
        | Expr::Unary {
            op: UnaryOp::Deref, ..
        }
        | Expr::Member { .. }
        | Expr::CompoundLit { .. } => expr.ty().is_some_and(|ty| ty.is_atomic()),
        _ => false,
    }
}
