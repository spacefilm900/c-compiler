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

/// Where each value of one function lives, as offsets from `%rbp`.
pub struct Frame {
    /// The slot of each virtual register (`None` for one never defined).
    pub slot: Vec<Option<i64>>,
    /// The incoming slot of each `phi`.
    pub phi_in: HashMap<VReg, i64>,
    /// The memory of each fixed-size `alloca`.
    pub alloca: HashMap<VReg, i64>,
    /// Bytes reserved below `%rbp` (a multiple of 16).
    pub size: u64,
}

/// The largest alignment the frame can provide: `%rbp` is 16-byte aligned.
pub const MAX_ALIGN: u64 = 16;

pub fn plan(func: &Function) -> Result<Frame, String> {
    let mut used: u64 = 0;
    let mut take = |size: u64, align: u64| -> i64 {
        used = (used + size).div_ceil(align) * align;
        -(used as i64)
    };
    let mut slot = vec![None; func.vreg_types.len()];
    for param in &func.params {
        slot[param.reg.0 as usize] = Some(take(8, 8));
    }
    let mut phi_in = HashMap::new();
    let mut alloca = HashMap::new();
    for block in &func.blocks {
        for inst in &block.insts {
            let Some(def) = inst.def else { continue };
            slot[def.0 as usize] = Some(take(8, 8));
            match &inst.op {
                Op::Phi { .. } => {
                    phi_in.insert(def, take(8, 8));
                }
                Op::Alloca {
                    size,
                    count: None,
                    align,
                } => {
                    if *align > MAX_ALIGN {
                        return Err(format!(
                            "an alloca aligned to {align} bytes is not supported yet (milestone M5)"
                        ));
                    }
                    alloca.insert(def, take((*size).max(1), (*align).max(1)));
                }
                Op::Alloca { count: Some(_), .. } => return Err(
                    "a dynamic alloca (variable-length array) is not supported yet (milestone M5)"
                        .into(),
                ),
                _ => {}
            }
        }
    }
    let size = used.div_ceil(16) * 16;
    Ok(Frame {
        slot,
        phi_in,
        alloca,
        size,
    })
}
