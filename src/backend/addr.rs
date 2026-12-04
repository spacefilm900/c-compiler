//! Addressing-mode folding and compare-and-branch fusion at `-O1`
//! (docs/BACKEND_DESIGN.md, M12; Intel 64 and IA-32 SDM vol. 1, 3.7.5;
//! AMD64 Architecture Programmer's Manual vol. 1, 1.4.2).
//!
//! A load or store uses a memory operand (`disp(base)`,
//! `disp(base, index, scale)` with scale 1, 2, 4 or 8, or `sym+disp(%rip)`)
//! when the address is already in a general register, is a frame slot, or
//! is a local symbol, instead of copying the pointer into `%rcx` first.
//! An `icmp` whose only use is the block's `condbr`, and which is the last
//! instruction of that block, leaves flags for the branch to read, so the
//! `setcc` / `test` / `jcc` sequence collapses to `cmp` / `jcc`.
//! `-O0` does not take either path.

use super::bir::*;
use super::isel::{is_sse, move_width, suffix, Gen, Reg};
use super::verify::{op_uses, term_and_edge_uses};

/// An x86-64 memory operand in AT&T syntax.
#[derive(Clone, Debug)]
pub(super) struct Mem {
    /// Displacement, fitting in a signed 32-bit field once formatted.
    disp: i64,
    /// Base register name (`%rax`, `%rbp`, ...), if any.
    base: Option<&'static str>,
    /// Index register and scale (1, 2, 4 or 8).
    index: Option<(&'static str, i32)>,
    /// A local symbol addressed relatively: `sym+disp(%rip)`.
    rip: Option<String>,
}

impl Mem {
    fn sib(disp: i64, base: &'static str) -> Option<Mem> {
        i32::try_from(disp).ok()?;
        Some(Mem {
            disp,
            base: Some(base),
            index: None,
            rip: None,
        })
    }

    fn rip(sym: String, disp: i64) -> Option<Mem> {
        i32::try_from(disp).ok()?;
        Some(Mem {
            disp,
            base: None,
            index: None,
            rip: Some(sym),
        })
    }

    fn plus(&self, extra: i64) -> Option<Mem> {
        let disp = self.disp.checked_add(extra)?;
        i32::try_from(disp).ok()?;
        let mut m = self.clone();
        m.disp = disp;
        Some(m)
    }

    /// True if this operand names `%rax` or `%rdx`, which a store fills
    /// with the value first.
    fn uses_ax_or_dx(&self) -> bool {
        let hit = |r: &str| r == "%rax" || r == "%rdx";
        self.base.is_some_and(hit) || self.index.is_some_and(|(r, _)| hit(r))
    }

    pub(super) fn operand(&self) -> String {
        if let Some(sym) = &self.rip {
            return match self.disp.cmp(&0) {
                std::cmp::Ordering::Equal => format!("{sym}(%rip)"),
                std::cmp::Ordering::Greater => format!("{sym}+{}(%rip)", self.disp),
                std::cmp::Ordering::Less => format!("{sym}{}(%rip)", self.disp),
            };
        }
        let disp = if self.disp == 0 {
            String::new()
        } else {
            self.disp.to_string()
        };
        match (self.base, self.index) {
            (Some(base), Some((index, scale))) => {
                format!("{disp}({base},{index},{scale})")
            }
            (Some(base), None) => format!("{disp}({base})"),
            (None, Some((index, scale))) => format!("{disp}(,{index},{scale})"),
            (None, None) => format!("{}", self.disp),
        }
    }
}

impl Gen<'_> {
    /// A memory operand for `ptr` that needs no scratch address register,
    /// at `-O1` only.
    pub(super) fn folded_addr(&self, ptr: &Val) -> Option<Mem> {
        if !self.info.regalloc {
            return None;
        }
        match ptr {
            // A slot in `evac` holds the pointer, not the object, so
            // it is not a memory operand for the load or store.
            Val::Reg(v) if self.home(*v).is_some() && !self.evac.contains_key(v) => {
                Mem::sib(0, self.home(*v).expect("checked").name(8))
            }
            Val::Reg(v) if self.frame.fixed.contains_key(v) => {
                Mem::sib(self.frame.fixed[v], "%rbp")
            }
            // PtrOff / PtrIndex folding is only safe if the lea is
            // skipped and the base (and index) are still in the same
            // homes at the use. That comes in a later slice.
            Val::Sym(name, offset)
                if !self.info.thread_locals.contains(name) && self.info.local.contains(name) =>
            {
                let sym = super::isel::symbol(name).ok()?;
                Mem::rip(sym, *offset)
            }
            _ => None,
        }
    }

    /// Load a non-aggregate value from `addr` into `%rax` (and `%rdx`).
    pub(super) fn load_from(&mut self, ty: &Ty, addr: &Mem) -> Result<(), String> {
        let at = |extra: i64| -> Result<String, String> {
            addr.plus(extra)
                .map(|m| m.operand())
                .ok_or_else(|| "an address offset that does not fit in 32 bits".to_string())
        };
        match ty {
            Ty::Int(128) => {
                self.ins(&format!("movq {}, %rdx", at(8)?));
                self.ins(&format!("movq {}, %rax", at(0)?));
            }
            Ty::F80 => {
                self.ins(&format!("movzwl {}, %edx", at(8)?));
                self.ins(&format!("movq {}, %rax", at(0)?));
            }
            _ => {
                let total = super::isel::mem_bytes(ty)?;
                let bytes = move_width(ty)?;
                if total == bytes {
                    let s = suffix(bytes);
                    self.ins(&format!("mov{s} {}, {}", at(0)?, Reg::Ax.name(bytes)));
                    return Ok(());
                }
                let mut pieces = Vec::new();
                let mut off = 0;
                while off < total {
                    let piece = if total - off >= 4 {
                        4
                    } else if total - off >= 2 {
                        2
                    } else {
                        1
                    };
                    pieces.push((off, piece));
                    off += piece;
                }
                self.ins("xorl %eax, %eax");
                for (off, piece) in pieces.into_iter().rev() {
                    let src = at(off as i64)?;
                    match piece {
                        4 => self.ins(&format!("movl {src}, %edx")),
                        2 => self.ins(&format!("movzwl {src}, %edx")),
                        _ => self.ins(&format!("movzbl {src}, %edx")),
                    }
                    self.ins(&format!("shlq ${}, %rax", 8 * piece));
                    self.ins("orq %rdx, %rax");
                }
            }
        }
        Ok(())
    }

    /// Store `%rax` (and `%rdx`) to `addr`.
    pub(super) fn store_to(&mut self, ty: &Ty, addr: &Mem) -> Result<(), String> {
        let at = |extra: i64| -> Result<String, String> {
            addr.plus(extra)
                .map(|m| m.operand())
                .ok_or_else(|| "an address offset that does not fit in 32 bits".to_string())
        };
        match ty {
            Ty::Int(128) => {
                self.ins(&format!("movq %rax, {}", at(0)?));
                self.ins(&format!("movq %rdx, {}", at(8)?));
            }
            Ty::F80 => {
                self.ins(&format!("movq %rax, {}", at(0)?));
                self.ins(&format!("movw %dx, {}", at(8)?));
            }
            _ => {
                let total = super::isel::mem_bytes(ty)?;
                let mut off = 0i64;
                while off < total as i64 {
                    let piece = [8, 4, 2, 1]
                        .into_iter()
                        .find(|&p| p as i64 <= total as i64 - off)
                        .unwrap_or(1);
                    self.ins(&format!(
                        "mov{} {}, {}",
                        suffix(piece),
                        Reg::Ax.name(piece),
                        at(off)?
                    ));
                    off += piece as i64;
                    if off < total as i64 {
                        self.ins(&format!("shrq ${}, %rax", 8 * piece));
                    }
                }
            }
        }
        Ok(())
    }

    /// Load `ty` from `ptr`: a folded operand at `-O1`, otherwise through
    /// `%rcx`.
    pub(super) fn load_ptr(&mut self, ty: &Ty, ptr: &Val) -> Result<(), String> {
        if let Some(addr) = self.folded_addr(ptr) {
            return self.load_from(ty, &addr);
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.load_mem_any(ty)
    }

    /// Store the value already in `%rax` (and `%rdx`) to `ptr`.
    pub(super) fn store_ptr(&mut self, ty: &Ty, ptr: &Val) -> Result<(), String> {
        if let Some(addr) = self.folded_addr(ptr) {
            if !addr.uses_ax_or_dx() {
                return self.store_to(ty, &addr);
            }
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.store_mem_any(ty)
    }

    /// Direct SSE load into an xmm home, when the type and home allow it.
    pub(super) fn load_sse_home(&mut self, def: VReg, ty: &Ty, ptr: &Val) -> Result<bool, String> {
        let Some(home) = self.xmm_home(def) else {
            return Ok(false);
        };
        if !is_sse(ty) {
            return Ok(false);
        }
        let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
        if let Some(addr) = self.folded_addr(ptr) {
            self.ins(&format!("{op} {}, {}", addr.operand(), home.name()));
            return Ok(true);
        }
        self.load(&Ty::Ptr, ptr, Reg::Cx)?;
        self.ins(&format!("{op} (%rcx), {}", home.name()));
        Ok(true)
    }

    /// Direct SSE store from an xmm home (or a foldable source).
    pub(super) fn store_sse(&mut self, ty: &Ty, val: &Val, ptr: &Val) -> Result<bool, String> {
        if !is_sse(ty) {
            return Ok(false);
        }
        let op = if *ty == Ty::F32 { "movss" } else { "movsd" };
        let addr = if let Some(addr) = self.folded_addr(ptr) {
            if addr.uses_ax_or_dx() {
                self.load(&Ty::Ptr, ptr, Reg::Cx)?;
                Mem::sib(0, "%rcx").expect("zero fits")
            } else {
                addr
            }
        } else {
            self.load(&Ty::Ptr, ptr, Reg::Cx)?;
            Mem::sib(0, "%rcx").expect("zero fits")
        };
        let mem = addr.operand();
        match val {
            Val::Reg(v) if self.evac.contains_key(v) => {
                let at = self.evac[v];
                // Through a scratch: memory-to-memory is two moves.
                self.ins(&format!("{op} {at}(%rbp), %xmm0"));
                self.ins(&format!("{op} %xmm0, {mem}"));
            }
            Val::Reg(v) if self.xmm_home(*v).is_some() => {
                let home = self.xmm_home(*v).expect("checked");
                self.ins(&format!("{op} {}, {mem}", home.name()));
            }
            _ => {
                self.xmm(ty, val, 0)?;
                self.ins(&format!("{op} %xmm0, {mem}"));
            }
        }
        Ok(true)
    }

    /// Whether `def` is an `icmp` that is the last instruction of `here`
    /// and whose only use is this block's `condbr`.
    pub(super) fn icmp_feeds_condbr(&self, def: VReg, here: BlockId) -> bool {
        if !self.info.regalloc {
            return false;
        }
        let block = &self.func.blocks[here.0 as usize];
        let Term::CondBr(Val::Reg(cond), _, _) = &block.term else {
            return false;
        };
        if *cond != def {
            return false;
        }
        let last = block
            .insts
            .iter()
            .rev()
            .find(|inst| !matches!(inst.op, Op::Phi { .. }));
        let Some(inst) = last else {
            return false;
        };
        if inst.def != Some(def) {
            return false;
        }
        match &inst.op {
            Op::ICmp { ty, .. } if *ty != Ty::Int(128) && *ty != Ty::Int(256) => {}
            _ => return false,
        }
        self.vreg_uses(def) == 1
    }

    fn vreg_uses(&self, v: VReg) -> usize {
        let is_v = |val: &&Val| matches!(val, Val::Reg(r) if *r == v);
        let mut n = 0;
        for (b, block) in self.func.blocks.iter().enumerate() {
            for inst in &block.insts {
                n += op_uses(&inst.op).iter().filter(|val| is_v(val)).count();
            }
            n += term_and_edge_uses(self.func, BlockId(b as u32), &block.term)
                .iter()
                .filter(|val| is_v(val))
                .count();
        }
        n
    }

    /// The `jcc` suffix that jumps when `cc` is false.
    pub(super) fn invert_cc(cc: &str) -> &'static str {
        match cc {
            "e" => "ne",
            "ne" => "e",
            "a" => "be",
            "ae" => "b",
            "b" => "ae",
            "be" => "a",
            "g" => "le",
            "ge" => "l",
            "l" => "ge",
            "le" => "g",
            _ => unreachable!("not a jcc suffix: {cc}"),
        }
    }
}
