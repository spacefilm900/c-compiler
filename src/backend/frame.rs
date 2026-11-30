//! Stack frame layout for the spill-everything baseline
//! (docs/BACKEND_DESIGN.md, sections 6 and 7).
//!
//! Every virtual register gets its own 8-byte slot below `%rbp`, every
//! `phi` a second "incoming" slot that its predecessors write (so that the
//! copies on an edge never read a value another copy on the same edge has
//! already overwritten), and every fixed-size `alloca` its own area with
//! the alignment the IR asks for. The frame size is a multiple of 16, so
//! `%rsp` is 16-byte aligned at every call (psABI 3.2.2).

use std::collections::HashMap;

use super::bir::*;
use super::layout::{align_up, Layout};

/// Where each value of one function lives, as offsets from `%rbp`.
pub struct Frame {
    /// The slot of each virtual register (`None` for one never defined).
    pub slot: Vec<Option<i64>>,
    /// The incoming slot of each `phi`.
    pub phi_in: HashMap<VReg, i64>,
    /// The memory of each fixed-size `alloca`.
    pub alloca: HashMap<VReg, i64>,
    /// The register save area of a variadic function (psABI 3.5.7): the
    /// six integer argument registers, then `%xmm0` to `%xmm7`, 176
    /// bytes, 16-byte aligned.
    pub reg_save: Option<i64>,
    /// Bytes reserved below `%rbp` (a multiple of 16).
    pub size: u64,
}

/// Whether a value of this type is an aggregate (kept in memory in a
/// frame area of its own size, not in an 8-byte slot).
pub fn is_aggregate(ty: &Ty) -> bool {
    matches!(ty, Ty::Struct(..) | Ty::Named(_) | Ty::Array(..))
}

/// The size of the register save area of a variadic function.
pub const REG_SAVE_SIZE: u64 = 176;

/// The largest alignment the frame can provide: `%rbp` is 16-byte aligned.
pub const MAX_ALIGN: u64 = 16;

/// The largest frame: its size and offsets must fit a signed 32-bit
/// immediate, rounded down to a multiple of 16.
/// The largest aggregate SSA value (`insertvalue` result, aggregate call
/// result) a frame holds.
pub const MAX_AGGREGATE: u64 = 64;

const MAX_FRAME: u64 = (i32::MAX as u64) & !15;

fn too_big() -> String {
    "a stack frame of 2 GiB or more is not supported".into()
}

pub fn plan(func: &Function, layout: &Layout) -> Result<Frame, String> {
    let mut used: u64 = 0;
    // `subq $N, %rsp` and every `N(%rbp)` take a signed 32-bit
    // displacement, so the frame must stay below 2 GiB.
    let mut take = |size: u64, align: u64| -> Result<i64, String> {
        used = used
            .checked_add(size)
            .map(|end| end.div_ceil(align) * align)
            .filter(|&end| end <= MAX_FRAME)
            .ok_or_else(too_big)?;
        Ok(-(used as i64))
    };
    let mut slot = vec![None; func.vreg_types.len()];
    for param in &func.params {
        slot[param.reg.0 as usize] = Some(take(8, 8)?);
    }
    let mut phi_in = HashMap::new();
    let mut alloca = HashMap::new();
    for (index, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            let ty = &func.vreg_types[def.0 as usize];
            let size = if is_aggregate(ty) {
                // Aggregate values are what hcc returns in registers or
                // builds for a return: at most two eight-byte pieces. A
                // small cap keeps the word-by-word copies in isel short.
                let size = layout.alloc_size(ty)?;
                if size > MAX_AGGREGATE {
                    return Err(format!(
                        "an aggregate value of {size} bytes is not supported (at most {MAX_AGGREGATE})"
                    ));
                }
                align_up(size.max(1), 8)
            } else {
                8
            };
            slot[def.0 as usize] = Some(take(size, 8)?);
            match &inst.op {
                Op::Phi { .. } => {
                    phi_in.insert(def, take(8, 8)?);
                }
                Op::Alloca {
                    size,
                    count: None,
                    align,
                } => {
                    if index != 0 {
                        // A fixed area would be shared by every execution
                        // (a loop), while each must get fresh memory.
                        return Err(
                            "an alloca outside the entry block is not supported yet (milestone M5)"
                                .into(),
                        );
                    }
                    if *align > MAX_ALIGN {
                        return Err(format!(
                            "an alloca aligned to {align} bytes is not supported yet (milestone M5)"
                        ));
                    }
                    alloca.insert(def, take((*size).max(1), (*align).max(1))?);
                }
                Op::Alloca { count: Some(_), .. } => return Err(
                    "a dynamic alloca (variable-length array) is not supported yet (milestone M5)"
                        .into(),
                ),
                _ => {}
            }
        }
    }
    let reg_save = if func.variadic {
        Some(take(REG_SAVE_SIZE, 16)?)
    } else {
        None
    };
    let size = used.div_ceil(16) * 16;
    if size > MAX_FRAME {
        return Err(too_big());
    }
    Ok(Frame {
        slot,
        phi_in,
        alloca,
        reg_save,
        size,
    })
}
