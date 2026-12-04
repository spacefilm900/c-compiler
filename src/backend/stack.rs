//! Stack memory and thread-local addresses for the spill-everything
//! baseline (milestone M5, docs/BACKEND_DESIGN.md sections 6 and 7).
//!
//! - `alloca`: a fixed one in the entry block has a frame area
//!   ([`super::frame`]); one aligned to more than 16 bytes has spare bytes
//!   there and its address is rounded up at run time. A dynamic one (a
//!   variable-length array), or any `alloca` outside the entry block, is
//!   taken from below `%rsp` each time it runs, in a multiple of 16 bytes
//!   so `%rsp` stays 16-byte aligned for calls (psABI 3.2.2).
//! - `llvm.stacksave` and `llvm.stackrestore` read and write `%rsp`.
//! - `llvm.frameaddress` and `llvm.returnaddress` follow the chain of
//!   saved `%rbp` values every function here keeps (psABI 3.2.2, figure
//!   3.3: the return address sits just above the saved `%rbp`).
//! - Thread-local addresses use the general dynamic model of the ELF
//!   thread-local storage specification (x86-64 section): a call to
//!   `__tls_get_addr` with the exact padded sequence the linker may relax
//!   to a cheaper model. The call clobbers the caller-saved registers, so
//!   it runs at the start of an instruction, when every value is in its
//!   slot, and leaves the address in a frame slot that operand loads read.

use super::bir::*;
use super::frame::MAX_ALIGN;
use super::isel::{symbol, Gen, Reg};

impl Gen<'_> {
    pub(super) fn alloca(
        &mut self,
        def: Option<VReg>,
        size: u64,
        count: Option<&(Ty, Val)>,
        align: u64,
    ) -> Result<(), String> {
        let def = def.ok_or("an alloca without a name")?;
        if !align.max(1).is_power_of_two() {
            return Err(format!("an alloca aligned to {align} bytes"));
        }
        if self.frame.fixed.contains_key(&def) {
            // Operands compute the address where they use it.
            return Ok(());
        }
        if let (Some(&at), None) = (self.frame.alloca.get(&def), count) {
            if align > MAX_ALIGN {
                // The area has `align - 16` spare bytes; round up into it.
                let top = at + (align - MAX_ALIGN) as i64;
                self.ins(&format!("leaq {top}(%rbp), %rax"));
                self.ins(&format!("andq $-{align}, %rax"));
            } else {
                self.ins(&format!("leaq {at}(%rbp), %rax"));
            }
            self.store_def(def, Reg::Ax, 8);
            return Ok(());
        }
        let size = i64::try_from(size).map_err(|_| "an alloca too large")?;
        match count {
            Some((ty, val)) => {
                // The element count is unsigned (LLVM Language Reference,
                // `alloca`).
                self.load(ty, val, Reg::Ax)?;
                self.zero_extend64(ty, Reg::Ax)?;
                if size != 1 {
                    if i32::try_from(size).is_ok() {
                        self.ins(&format!("imulq ${size}, %rax, %rax"));
                    } else {
                        self.ins(&format!("movabsq ${size}, %rcx"));
                        self.ins("imulq %rcx, %rax");
                    }
                }
            }
            None => self.ins(&format!("movabsq ${size}, %rax")),
        }
        // Round up to a multiple of 16 bytes (at least 16, so that each
        // alloca has its own address).
        self.ins("addq $15, %rax");
        self.ins("andq $-16, %rax");
        self.ins("movl $16, %ecx");
        self.ins("cmpq %rcx, %rax");
        self.ins("cmovbq %rcx, %rax");
        self.ins("subq %rax, %rsp");
        if align > MAX_ALIGN {
            self.ins(&format!("andq $-{align}, %rsp"));
        }
        self.ins("movq %rsp, %rax");
        self.store_def(def, Reg::Ax, 8);
        Ok(())
    }

    /// Zero-extend an integer of type `ty` in `reg` to 64 bits.
    pub(super) fn zero_extend64(&mut self, ty: &Ty, reg: Reg) -> Result<(), String> {
        let (bytes, is_bool) = super::isel::width(ty)?;
        self.normalize(reg, ty, false);
        self.extend32(reg, bytes, is_bool, false);
        if bytes <= 4 {
            self.ins(&format!("movl {0}, {0}", reg.name(4)));
        }
        Ok(())
    }

    pub(super) fn stacksave(&mut self, def: Option<VReg>) {
        if let Some(def) = def {
            self.ins("movq %rsp, %rax");
            self.store_def(def, Reg::Ax, 8);
        }
    }

    pub(super) fn stackrestore(&mut self, ptr: &Val) -> Result<(), String> {
        self.load(&Ty::Ptr, ptr, Reg::Ax)?;
        self.ins("movq %rax, %rsp");
        Ok(())
    }

    /// `llvm.frameaddress` (`ret_addr` false) or `llvm.returnaddress` of
    /// the frame `level` steps up the chain.
    pub(super) fn frame_chain(
        &mut self,
        def: Option<VReg>,
        level: &Val,
        ret_addr: bool,
    ) -> Result<(), String> {
        let Val::Int(level) = level else {
            return Err("llvm.frameaddress or llvm.returnaddress with a variable level".into());
        };
        let level = u32::try_from(*level).map_err(|_| "a frame level out of range")?;
        self.ins("movq %rbp, %rax");
        for _ in 0..level {
            self.ins("movq (%rax), %rax");
        }
        if ret_addr {
            self.ins("movq 8(%rax), %rax");
        }
        if let Some(def) = def {
            self.store_def(def, Reg::Ax, 8);
        }
        Ok(())
    }

    /// Compute the address of each thread-local symbol among `uses` into
    /// its frame slot. Called at the start of an instruction or
    /// terminator, when no value is held in a register.
    pub(super) fn thread_locals(&mut self, uses: Vec<&Val>) -> Result<(), String> {
        let mut done: Vec<&str> = Vec::new();
        for val in uses {
            let Val::Sym(name, _) = val else { continue };
            if !self.info.thread_locals.contains(name) || done.contains(&name.as_str()) {
                continue;
            }
            done.push(name);
            let slot = *self
                .frame
                .tls
                .get(name)
                .ok_or_else(|| format!("@{name}: a thread-local address without a slot"))?;
            let sym = symbol(name)?;
            // The general dynamic sequence, padded to 16 bytes as the
            // specification requires so the linker can rewrite it.
            // SSE homes are saved before that sequence, not inside it.
            let xmm = self.save_xmm_homes();
            self.ins(".byte 0x66");
            self.ins(&format!("leaq {sym}@tlsgd(%rip), %rdi"));
            self.ins(".value 0x6666");
            self.ins("rex64");
            self.ins("call __tls_get_addr@PLT");
            self.restore_xmm_homes(&xmm, None);
            self.ins(&format!("movq %rax, {slot}(%rbp)"));
        }
        Ok(())
    }
}
