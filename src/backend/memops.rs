//! Small fixed-size `llvm.memcpy`, `llvm.memmove` and `llvm.memset`
//! copied inline at `-O1` (milestone M15, docs/BACKEND_DESIGN.md).
//!
//! The LLVM Language Reference defines these intrinsics by their effect
//! on memory, so a non-volatile one with a constant length may be done
//! with ordinary moves instead of a call to the C library. Each copy is
//! split into 16-byte `movdqu` chunks (SSE2, Intel SDM vol. 2, "MOVDQU")
//! and 8-, 4-, 2- or 1-byte general-register moves; a tail that is not a
//! whole chunk is covered by one more chunk that ends at the last byte
//! and overlaps the one before it.
//!
//! - `memcpy` operands do not overlap (or are the same object), so each
//!   chunk is loaded and stored in turn, reusing `%xmm0` / `%rax`.
//! - `memmove` operands may overlap, so every chunk is loaded before any
//!   is stored, into `%xmm0`, `%xmm1`, `%rax`, `%rcx` and `%rdx`; that
//!   bounds its length at [`MEMMOVE_MAX`] bytes.
//! - `memset` stores the fill byte repeated in `%rax` (and `%xmm0`).
//!
//! The pointers are read in place when they are a register home, a frame
//! address or a local symbol, and otherwise loaded into `%r10` (source)
//! and `%r11` (destination). Volatile operations keep the `rep movsb`
//! form in [`super::call`]. `-O0` still calls the library, so its
//! assembly is unchanged.

use super::addr::Mem;
use super::bir::*;
use super::isel::{Gen, Reg};

/// Longest `memcpy` or `memset` copied inline.
pub const MEMCPY_MAX: u64 = 64;
/// Longest `memmove` copied inline: two 16-byte and three 8-byte
/// registers, all loaded before the first store.
pub const MEMMOVE_MAX: u64 = 56;

/// The library function (`memcpy`, `memmove`, `memset`) and constant
/// length of an `llvm.mem*` intrinsic that `-O1` copies inline, or
/// `None`. `name` is the intrinsic name without `llvm.`.
pub fn inline_len(name: &str, args: &[(Ty, ArgAttrs, Val)]) -> Option<(&'static str, u64)> {
    let base = match name {
        "memcpy.p0.p0.i64" | "memcpy.p0.p0.i32" => "memcpy",
        "memmove.p0.p0.i64" | "memmove.p0.p0.i32" => "memmove",
        "memset.p0.i64" | "memset.p0.i32" => "memset",
        _ => return None,
    };
    if args.len() != 4 || args[3].2 != Val::Int(0) {
        return None;
    }
    let Val::Int(n) = args[2].2 else {
        return None;
    };
    let n = u64::try_from(n).ok()?;
    let max = if base == "memmove" {
        MEMMOVE_MAX
    } else {
        MEMCPY_MAX
    };
    (n <= max).then_some((base, n))
}

/// One piece of a copy: `size` bytes at `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub offset: u64,
    pub size: u64,
}

/// How `n` bytes are split. With `wide` at most that many 16-byte
/// chunks come first (`None`: as many as fit), then 8-byte chunks; a
/// remainder is covered by a last chunk that ends at byte `n` and
/// overlaps its neighbour. Below 8 bytes, two overlapping halves.
pub fn chunks(n: u64, wide: Option<u64>) -> Vec<Chunk> {
    let mut out = Vec::new();
    let c = |offset, size| Chunk { offset, size };
    if n == 0 {
        return out;
    }
    if n < 8 {
        for size in [4, 2, 1] {
            if n >= size {
                out.push(c(0, size));
                if n > size {
                    out.push(c(n - size, size));
                }
                return out;
            }
        }
    }
    let mut at = 0;
    let mut wide_left = wide.unwrap_or(u64::MAX);
    while n - at >= 16 && wide_left > 0 {
        out.push(c(at, 16));
        at += 16;
        wide_left -= 1;
    }
    if at < n && wide.is_none() && at >= 16 {
        // Only 16-byte chunks: one more that ends at byte n.
        out.push(c(n - 16, 16));
        return out;
    }
    while n - at >= 8 {
        out.push(c(at, 8));
        at += 8;
    }
    if at < n {
        out.push(c(n - 8, 8));
    }
    out
}

fn gpr_suffix(size: u64) -> &'static str {
    match size {
        8 => "q",
        4 => "l",
        2 => "w",
        _ => "b",
    }
}

impl Gen<'_> {
    /// Copy or fill an `llvm.mem*` inline (see the module comment).
    /// Called only at `-O1`, with `%rax`, `%rcx` and `%rdx` homes already
    /// evicted around the instruction.
    pub(super) fn inline_mem(
        &mut self,
        base: &str,
        n: u64,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        if n == 0 {
            return Ok(());
        }
        let src = if base == "memset" {
            None
        } else {
            Some(self.mem_ptr(&args[1].2, Reg::R10, n)?)
        };
        let dst = self.mem_ptr(&args[0].2, Reg::R11, n)?;
        let at = |m: &Mem, off: u64| -> Result<String, String> {
            m.plus(off as i64)
                .map(|m| m.operand())
                .ok_or_else(|| "internal error: an inline copy offset".to_string())
        };
        match (base, src) {
            ("memset", _) => {
                let (ty, _, val) = &args[1];
                match val {
                    Val::Int(b) => {
                        let byte = (*b as u64) & 0xff;
                        let pattern = byte.wrapping_mul(0x0101_0101_0101_0101);
                        if pattern == 0 {
                            self.ins("xorl %eax, %eax");
                        } else {
                            self.ins(&format!("movabsq ${}, %rax", pattern as i64));
                        }
                    }
                    _ => {
                        self.load(ty, val, Reg::Ax)?;
                        self.ins("movzbl %al, %eax");
                        self.ins("movabsq $72340172838076673, %rcx");
                        self.ins("imulq %rcx, %rax");
                    }
                }
                let pieces = chunks(n, None);
                if pieces.iter().any(|c| c.size == 16) {
                    self.ins("movq %rax, %xmm0");
                    self.ins("punpcklqdq %xmm0, %xmm0");
                }
                for c in pieces {
                    let d = at(&dst, c.offset)?;
                    if c.size == 16 {
                        self.ins(&format!("movdqu %xmm0, {d}"));
                    } else {
                        let r = Reg::Ax.name(c.size as u32);
                        self.ins(&format!("mov{} {r}, {d}", gpr_suffix(c.size)));
                    }
                }
            }
            ("memcpy", Some(src)) => {
                for c in chunks(n, None) {
                    let (s, d) = (at(&src, c.offset)?, at(&dst, c.offset)?);
                    if c.size == 16 {
                        self.ins(&format!("movdqu {s}, %xmm0"));
                        self.ins(&format!("movdqu %xmm0, {d}"));
                    } else {
                        let r = Reg::Ax.name(c.size as u32);
                        let x = gpr_suffix(c.size);
                        self.ins(&format!("mov{x} {s}, {r}"));
                        self.ins(&format!("mov{x} {r}, {d}"));
                    }
                }
            }
            ("memmove", Some(src)) => {
                // Every load before the first store: the operands may
                // overlap.
                let pieces = chunks(n, Some(2));
                let mut xmm = ["%xmm0", "%xmm1"].into_iter();
                let mut gpr = [Reg::Ax, Reg::Cx, Reg::Dx].into_iter();
                let mut held = Vec::new();
                for c in &pieces {
                    let s = at(&src, c.offset)?;
                    if c.size == 16 {
                        let x = xmm.next().ok_or("internal error: memmove registers")?;
                        self.ins(&format!("movdqu {s}, {x}"));
                        held.push((*c, x.to_string()));
                    } else {
                        let r = gpr.next().ok_or("internal error: memmove registers")?;
                        let name = r.name(c.size as u32);
                        self.ins(&format!("mov{} {s}, {name}", gpr_suffix(c.size)));
                        held.push((*c, name.to_string()));
                    }
                }
                for (c, r) in held {
                    let d = at(&dst, c.offset)?;
                    if c.size == 16 {
                        self.ins(&format!("movdqu {r}, {d}"));
                    } else {
                        self.ins(&format!("mov{} {r}, {d}", gpr_suffix(c.size)));
                    }
                }
            }
            _ => return Err("internal error: an inline memory operation".into()),
        }
        Ok(())
    }

    /// The memory operand for the `n` bytes `ptr` points at: in place
    /// when it is a home, a frame address or a local symbol that does not
    /// use `%rax`/`%rcx`/`%rdx` and whose displacement still fits at byte
    /// `n`, otherwise `ptr` loaded into `scratch`. `%rax` is free here
    /// (the data moves come after both pointers).
    fn mem_ptr(&mut self, ptr: &Val, scratch: Reg, n: u64) -> Result<Mem, String> {
        if let Some(m) = self.folded_addr(ptr) {
            let text = m.operand();
            let temp = ["%rax", "%rcx", "%rdx", "%r10", "%r11"];
            if !temp.iter().any(|t| text.contains(t)) && m.plus(n as i64).is_some() {
                return Ok(m);
            }
        }
        if let Val::Sym(name, offset) = ptr {
            if i32::try_from(*offset).is_err() {
                // `load` would add the offset through %r11, which may be
                // `scratch` or hold the other pointer.
                self.load(&Ty::Ptr, &Val::Sym(name.clone(), 0), scratch)?;
                self.ins(&format!("movabsq ${offset}, %rax"));
                self.ins(&format!("addq %rax, {}", scratch.name(8)));
                return Mem::sib(0, scratch.name(8))
                    .ok_or_else(|| "internal error: a pointer register".into());
            }
        }
        self.load(&Ty::Ptr, ptr, scratch)?;
        Mem::sib(0, scratch.name(8)).ok_or_else(|| "internal error: a pointer register".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covered(n: u64, cs: &[Chunk]) -> bool {
        let mut seen = vec![false; n as usize];
        for c in cs {
            if c.offset + c.size > n {
                return false;
            }
            for b in c.offset..c.offset + c.size {
                seen[b as usize] = true;
            }
        }
        seen.into_iter().all(|x| x)
    }

    #[test]
    fn chunks_cover_every_byte_once_in_range() {
        for n in 0..=MEMCPY_MAX {
            let cs = chunks(n, None);
            assert!(covered(n, &cs), "memcpy {n}: {cs:?}");
        }
        for n in 0..=MEMMOVE_MAX {
            let cs = chunks(n, Some(2));
            assert!(covered(n, &cs), "memmove {n}: {cs:?}");
            assert!(cs.iter().filter(|c| c.size == 16).count() <= 2);
            assert!(
                cs.iter().filter(|c| c.size < 16).count() <= 3,
                "memmove {n}: {cs:?}"
            );
        }
        assert_eq!(chunks(24, None).len(), 2);
        assert_eq!(
            chunks(3, None),
            vec![Chunk { offset: 0, size: 2 }, Chunk { offset: 1, size: 2 }]
        );
    }
}
