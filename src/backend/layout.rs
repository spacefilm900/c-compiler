//! Sizes, alignments and field offsets of BIR types for x86-64 Linux.
//!
//! The rules are the LLVM Language Reference's for the data layout hcc
//! writes, `e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128`
//! ("Data Layout"): pointers are 8 bytes, `i64` is 8-aligned, `i128` and
//! `x86_fp80` are 16-aligned, and the other integer and floating types are
//! naturally aligned. An integer width that is not listed takes the
//! alignment of the next larger listed one. The allocation size of a type
//! is its store size rounded up to its alignment. A struct places each
//! field at the next multiple of its alignment (no padding when packed)
//! and rounds its size up to its own alignment, the largest of its
//! fields'.

use super::bir::{NamedType, Ty};

/// The data layout string hcc writes for `x86_64-pc-linux-gnu`.
pub const DATA_LAYOUT: &str =
    "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128";

/// Size, alignment and offsets of types, resolving named structs.
pub struct Layout<'a> {
    types: &'a [NamedType],
}

impl<'a> Layout<'a> {
    pub fn new(types: &'a [NamedType]) -> Self {
        Self { types }
    }

    fn body(&self, ty: &'a Ty) -> Result<(&'a [Ty], bool), String> {
        match ty {
            Ty::Struct(fields, packed) => Ok((fields, *packed)),
            Ty::Named(id) => match self.types.get(id.0 as usize) {
                Some(NamedType {
                    body: Some((fields, packed)),
                    ..
                }) => Ok((fields, *packed)),
                Some(named) => Err(format!("opaque struct type '%{}' has no size", named.name)),
                None => Err("unknown struct type".to_string()),
            },
            _ => Err("not a struct type".to_string()),
        }
    }

    /// ABI alignment in bytes.
    pub fn align(&self, ty: &Ty) -> Result<u64, String> {
        Ok(match ty {
            Ty::Void => return Err("'void' has no alignment".to_string()),
            Ty::Int(bits) => int_align(*bits),
            Ty::Ptr | Ty::F64 => 8,
            Ty::F32 => 4,
            Ty::F80 => 16,
            Ty::Vector(..) => self.alloc_size(ty)?.next_power_of_two(),
            Ty::Array(_, elem) => self.align(elem)?,
            Ty::Struct(..) | Ty::Named(_) => {
                let (fields, packed) = self.body(ty)?;
                if packed {
                    1
                } else {
                    let mut align = 1;
                    for field in fields {
                        align = align.max(self.align(field)?);
                    }
                    align
                }
            }
        })
    }

    /// Store size in bytes: the bytes a load or store of the type touches.
    pub fn store_size(&self, ty: &Ty) -> Result<u64, String> {
        Ok(match ty {
            Ty::Int(bits) => u64::from(bits.div_ceil(8)),
            Ty::F80 => 10,
            Ty::Vector(len, elem) => u64::from(*len) * self.store_size(elem)?,
            _ => self.alloc_size(ty)?,
        })
    }

    /// Allocation size in bytes: the distance between array elements.
    pub fn alloc_size(&self, ty: &Ty) -> Result<u64, String> {
        Ok(match ty {
            Ty::Void => return Err("'void' has no size".to_string()),
            Ty::Int(_) | Ty::F80 => align_up(self.store_size(ty)?, self.align(ty)?),
            Ty::Ptr | Ty::F64 => 8,
            Ty::F32 => 4,
            Ty::Vector(len, elem) => u64::from(*len) * self.alloc_size(elem)?,
            Ty::Array(len, elem) => len
                .checked_mul(self.alloc_size(elem)?)
                .ok_or_else(|| "array too large".to_string())?,
            Ty::Struct(..) | Ty::Named(_) => {
                let (offsets, size) = self.struct_layout(ty)?;
                let _ = offsets;
                size
            }
        })
    }

    /// Field offsets and the allocation size of a struct type.
    pub fn struct_layout(&self, ty: &Ty) -> Result<(Vec<u64>, u64), String> {
        let (fields, packed) = self.body(ty)?;
        let mut offsets = Vec::with_capacity(fields.len());
        let mut at = 0u64;
        let mut max_align = 1u64;
        for field in fields {
            let align = if packed { 1 } else { self.align(field)? };
            max_align = max_align.max(align);
            at = checked_align_up(at, align).ok_or_else(too_large)?;
            offsets.push(at);
            at = at
                .checked_add(self.alloc_size(field)?)
                .ok_or_else(too_large)?;
        }
        let size = checked_align_up(at, max_align).ok_or_else(too_large)?;
        Ok((offsets, size))
    }

    /// The offset of field `index` of a struct type, and the field's type.
    pub fn field(&self, ty: &'a Ty, index: u64) -> Result<(u64, &'a Ty), String> {
        let (fields, _) = self.body(ty)?;
        let (offsets, _) = self.struct_layout(ty)?;
        let index = usize::try_from(index).map_err(|_| "bad field index".to_string())?;
        match (offsets.get(index), fields.get(index)) {
            (Some(offset), Some(field)) => Ok((*offset, field)),
            _ => Err(format!("field index {index} out of range")),
        }
    }

    /// Replace named struct types by their literal bodies.
    pub fn literal(&self, ty: &Ty) -> Result<Ty, String> {
        Ok(match ty {
            Ty::Named(_) => {
                let (fields, packed) = self.body(ty)?;
                let fields = fields
                    .iter()
                    .map(|field| self.literal(field))
                    .collect::<Result<Vec<_>, _>>()?;
                Ty::Struct(fields, packed)
            }
            Ty::Struct(fields, packed) => Ty::Struct(
                fields
                    .iter()
                    .map(|field| self.literal(field))
                    .collect::<Result<Vec<_>, _>>()?,
                *packed,
            ),
            Ty::Array(len, elem) => Ty::Array(*len, Box::new(self.literal(elem)?)),
            other => other.clone(),
        })
    }
}

/// The alignment of an integer of `bits` bits.
fn int_align(bits: u32) -> u64 {
    match bits {
        0..=8 => 1,
        9..=16 => 2,
        17..=32 => 4,
        33..=64 => 8,
        _ => 16,
    }
}

fn too_large() -> String {
    "struct too large".to_string()
}

/// `align_up`, or `None` when the result does not fit in 64 bits.
fn checked_align_up(value: u64, align: u64) -> Option<u64> {
    if align <= 1 {
        Some(value)
    } else {
        value.div_ceil(align).checked_mul(align)
    }
}

pub fn align_up(value: u64, align: u64) -> u64 {
    if align <= 1 {
        value
    } else {
        value.div_ceil(align) * align
    }
}
