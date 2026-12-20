//! Phi copies on control-flow edges, with values in registers
//! (milestone M8, docs/BACKEND_DESIGN.md section 6).
//!
//! A `phi` without a home has an incoming slot that every predecessor
//! writes before its terminator, and the phi copies it to its own slot at
//! the top of its block (the spill-everything scheme). A `phi` with a home
//! register is written on the edge itself, after the branch: the moves of
//! one edge form a parallel move, made in an order that reads every
//! register before it is overwritten, with `%rax` breaking a cycle (the
//! "swap" problem). They cannot run before the branch, since the phi's
//! old value may still be needed on another edge (the "lost copy"
//! problem). A conditional branch or `switch` reaches an edge with moves
//! through a label of its own whose code makes them and jumps on.

use super::bir::*;
use super::isel::{Gen, Reg, Xmm, SCRATCH};

/// The register moves the phis (and M49 split edges) need on the edge to a block.
pub(super) type EdgeMoves = (
    BlockId,
    Vec<(Reg, Ty, Val)>,
    Vec<(Xmm, Ty, Val)>,
    Vec<super::regalloc::o2::SplitMove>,
);

impl Gen<'_> {
    /// Copy the values the phis of `targets` take on the edges from
    /// `from` into their incoming slots, before the terminator, whichever
    /// edge it takes. For the phis with a home, return the register moves
    /// each edge needs: those run on the edge itself, after the branch
    /// ([`Gen::term`]), since the old value of a phi may still be needed
    /// on another edge. A phi with a home is live at the end of each
    /// predecessor ([`super::regalloc::liveness`]), so its register holds
    /// nothing else there.
    pub(super) fn edges(
        &mut self,
        from: BlockId,
        targets: &[BlockId],
    ) -> Result<Vec<EdgeMoves>, String> {
        let mut copies = Vec::new();
        let mut out = Vec::new();
        let tops = self
            .alloc
            .o2
            .as_deref()
            .map(|_| super::regalloc::liveness::number_positions(self.func).0);
        for to in targets {
            let mut moves: Vec<(Reg, Ty, Val)> = Vec::new();
            let mut xmm_moves: Vec<(Xmm, Ty, Val)> = Vec::new();
            let block = &self.func.blocks[to.0 as usize];
            for inst in &block.insts {
                if let (Op::Phi { ty, incoming }, Some(def)) = (&inst.op, inst.def) {
                    let val = incoming
                        .iter()
                        .find(|(_, b)| *b == from)
                        .map(|(v, _)| v.clone())
                        .ok_or("a phi without a value for an edge")?;
                    let dest_home = match &tops {
                        Some(t) => self.alloc.home_at(def, t[to.0 as usize]),
                        None => self.home(def),
                    };
                    if let Some(home) = dest_home {
                        // A coalesced incoming value already sits in
                        // the phi's register; the move would be a no-op.
                        let same = matches!(&val, Val::Reg(v) if self.home(*v) == Some(home));
                        if !same {
                            moves.push((home, ty.clone(), val));
                        }
                    } else if let Some(home) = self.xmm_home(def) {
                        let same = matches!(&val, Val::Reg(v) if self.xmm_home(*v) == Some(home));
                        if !same {
                            xmm_moves.push((home, ty.clone(), val));
                        }
                    } else if self.alloc.is_direct_phi(def) {
                        // M16: written straight into the phi's slot; a
                        // value already sharing that slot needs no copy.
                        let class = self.alloc.slot_class(def);
                        let same = class.is_some()
                            && matches!(&val, Val::Reg(v) if self.alloc.slot_class(*v) == class);
                        if !same {
                            let slot = self.slot(def)?;
                            copies.push((ty.clone(), val, slot));
                        }
                    } else {
                        copies.push((ty.clone(), val, self.frame.phi_in[&def]));
                    }
                }
            }
            let split_moves: Vec<super::regalloc::o2::SplitMove> = self
                .alloc
                .o2
                .as_deref()
                .and_then(|o2| o2.edge_moves.get(&(from, *to)))
                .cloned()
                .unwrap_or_default();
            let mut reg_spills = Vec::new();
            for m in split_moves {
                if self.folded_ptrs.contains_key(&m.vreg) {
                    continue;
                }
                match (m.src, m.dst) {
                    (
                        super::regalloc::o2::MoveLoc::Reg(_),
                        super::regalloc::o2::MoveLoc::Slot(_),
                    ) => {
                        reg_spills.push(m);
                    }
                    (_, super::regalloc::o2::MoveLoc::Reg(dst)) => {
                        let ty = self.func.vreg_types[m.vreg.0 as usize].clone();
                        moves.push((dst, ty, Val::Reg(m.vreg)));
                    }
                    _ => {}
                }
            }
            if !moves.is_empty() || !xmm_moves.is_empty() || !reg_spills.is_empty() {
                out.push((*to, moves, xmm_moves, reg_spills));
            }
        }
        // The slot copies read their sources before any register changes.
        for (ty, val, slot) in copies {
            if self.copy_to_slot_direct(&ty, &val, slot) {
                continue;
            }
            if let Some(from) = self.f80_slot(&ty, &val) {
                // M43: one 10-byte store (see [`Gen::load_f80`]).
                self.ins(&format!("fldt {from}(%rbp)"));
                self.ins(&format!("fstpt {slot}(%rbp)"));
                continue;
            }
            self.load_any(&ty, &val)?;
            self.store_any(&ty, slot)?;
        }
        Ok(out)
    }

    /// The label a branch to `to` jumps to: the block's own, or for an
    /// edge with register moves, a new label whose code (emitted by
    /// [`Gen::trampolines`]) makes them and then jumps to the block.
    pub(super) fn target(
        &mut self,
        to: BlockId,
        moves: &[EdgeMoves],
        tramps: &mut Vec<(String, BlockId)>,
    ) -> String {
        if !moves.iter().any(|(t, _, _, _)| *t == to) {
            return format!("{}{}", self.prefix, to.0);
        }
        if let Some((label, _)) = tramps.iter().find(|(_, t)| *t == to) {
            return label.clone();
        }
        let label = self.label();
        tramps.push((label.clone(), to));
        label
    }

    /// Make the register moves of the edge to `to` (if any) and jump
    /// there. With `tramps` to follow, the jump cannot fall through.
    pub(super) fn goto(
        &mut self,
        to: BlockId,
        moves: &[EdgeMoves],
        tramps: &[(String, BlockId)],
    ) -> Result<(), String> {
        if let Some((_, list, xmm_list, spills)) = moves.iter().find(|(t, _, _, _)| *t == to) {
            if !spills.is_empty() {
                self.emit_split_moves(spills)?;
            }
            self.parallel_move(list.clone())?;
            self.parallel_move_xmm(xmm_list.clone())?;
        }
        if tramps.is_empty() {
            self.jump(to);
        } else {
            self.ins(&format!("jmp {}{}", self.prefix, to.0));
        }
        Ok(())
    }

    /// Emit the code of the edge labels [`Gen::target`] handed out.
    pub(super) fn trampolines(
        &mut self,
        moves: &[EdgeMoves],
        tramps: Vec<(String, BlockId)>,
    ) -> Result<(), String> {
        let count = tramps.len();
        for (i, (label, to)) in tramps.into_iter().enumerate() {
            self.line(&format!("{label}:"));
            if let Some((_, list, xmm_list, spills)) = moves.iter().find(|(t, _, _, _)| *t == to) {
                if !spills.is_empty() {
                    self.emit_split_moves(spills)?;
                }
                self.parallel_move(list.clone())?;
                self.parallel_move_xmm(xmm_list.clone())?;
            }
            if i + 1 == count {
                self.jump(to);
            } else {
                self.ins(&format!("jmp {}{}", self.prefix, to.0));
            }
        }
        Ok(())
    }

    /// M35: like [`Gen::trampolines`], but the code goes after the
    /// function's blocks (or after its hot part) instead of after this
    /// block, so the block's likely successor can follow it directly.
    /// Each edge ends in an explicit jump.
    pub(super) fn defer_trampolines(
        &mut self,
        moves: &[EdgeMoves],
        tramps: Vec<(String, BlockId)>,
    ) -> Result<(), String> {
        let mark = self.out.len();
        for (label, to) in tramps {
            self.line(&format!("{label}:"));
            if let Some((_, list, xmm_list, spills)) = moves.iter().find(|(t, _, _, _)| *t == to) {
                if !spills.is_empty() {
                    self.emit_split_moves(spills)?;
                }
                self.parallel_move(list.clone())?;
                self.parallel_move_xmm(xmm_list.clone())?;
            }
            self.ins(&format!("jmp {}{}", self.prefix, to.0));
        }
        let code = self.out.split_off(mark);
        self.deferred.push_str(&code);
        Ok(())
    }

    /// Set each register to its value as if all at once: register sources
    /// are read before any is overwritten, using `%rax` to break a cycle;
    /// other sources (slots, constants) are loaded last.
    pub(super) fn parallel_move(&mut self, moves: Vec<(Reg, Ty, Val)>) -> Result<(), String> {
        let mut regs: Vec<(Reg, Reg)> = Vec::new();
        let mut rest = Vec::new();
        for (dst, ty, val) in moves {
            match val {
                Val::Reg(v) if self.evac.contains_key(&v) => rest.push((dst, ty, val)),
                Val::Reg(v) if self.home(v).is_some() => {
                    let src = self.home(v).expect("checked");
                    if src != dst {
                        regs.push((dst, src));
                    }
                }
                _ => rest.push((dst, ty, val)),
            }
        }
        while !regs.is_empty() {
            let ready = regs
                .iter()
                .position(|(dst, _)| !regs.iter().any(|(_, src)| src == dst));
            match ready {
                Some(i) => {
                    let (dst, src) = regs.remove(i);
                    self.ins(&format!("movq {}, {}", src.name(8), dst.name(8)));
                }
                None => {
                    // Every move is in a cycle: free the first one's source.
                    let src = regs[0].1;
                    let tmp = SCRATCH[0];
                    self.ins(&format!("movq {}, {}", src.name(8), tmp.name(8)));
                    for m in regs.iter_mut().filter(|(_, s)| *s == src) {
                        m.1 = tmp;
                    }
                }
            }
        }
        for (dst, ty, val) in rest {
            self.load(&ty, &val, dst)?;
        }
        Ok(())
    }

    /// Set each SSE register to its value as if all at once. `%xmm0`
    /// breaks a cycle; it is never an allocated home.
    pub(super) fn parallel_move_xmm(&mut self, moves: Vec<(Xmm, Ty, Val)>) -> Result<(), String> {
        let mut regs: Vec<(Xmm, Xmm)> = Vec::new();
        let mut rest = Vec::new();
        for (dst, ty, val) in moves {
            match val {
                Val::Reg(v) if self.evac.contains_key(&v) => rest.push((dst, ty, val)),
                Val::Reg(v) if self.xmm_home(v).is_some() => {
                    let src = self.xmm_home(v).expect("checked");
                    if src != dst {
                        regs.push((dst, src));
                    }
                }
                _ => rest.push((dst, ty, val)),
            }
        }
        while !regs.is_empty() {
            let ready = regs
                .iter()
                .position(|(dst, _)| !regs.iter().any(|(_, src)| src == dst));
            match ready {
                Some(i) => {
                    let (dst, src) = regs.remove(i);
                    self.ins(&format!("movaps {}, {}", src.name(), dst.name()));
                }
                None => {
                    let src = regs[0].1;
                    let tmp = Xmm(0);
                    self.ins(&format!("movaps {}, {}", src.name(), tmp.name()));
                    for m in regs.iter_mut().filter(|(_, s)| *s == src) {
                        m.1 = tmp;
                    }
                }
            }
        }
        for (dst, ty, val) in rest {
            self.xmm(&ty, &val, u32::from(dst.0))?;
        }
        Ok(())
    }

    /// Restore the callee-saved registers the prologue saved.
    pub(super) fn restore_saved(&mut self) {
        let block = self.block.0 as usize;
        for (reg, at) in self.frame.saved.clone() {
            // M16: a shrink-wrapped register is restored only by the
            // returns its save dominates.
            if let Some(w) = self.alloc.wrap.iter().find(|w| w.reg == reg) {
                if !w.restore.get(block).copied().unwrap_or(false) {
                    continue;
                }
            }
            self.ins(&format!("movq {at}(%rbp), {}", reg.name(8)));
        }
    }
}
