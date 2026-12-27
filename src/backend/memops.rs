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
//! form in [`super::call`]. Since M45, `-O0` also copies small constant
//! lengths inline (with no register homes to evict).
//!
//! Milestone M19 uses the same pieces for the two other places that
//! emitted `rep` for small objects: a `byval` argument copy
//! ([`Gen::inline_byval`]) and an aggregate zero store
//! ([`Gen::inline_zero`]), up to [`AGGREGATE_MAX`] bytes.

use super::addr::Mem;
use super::bir::*;
use super::isel::{Gen, Reg};

/// Longest `memcpy` or `memset` copied inline.
pub const MEMCPY_MAX: u64 = 64;
/// Longest `memmove` copied inline: two 16-byte and three 8-byte
/// registers, all loaded before the first store.
pub const MEMMOVE_MAX: u64 = 56;
/// Longest `byval` argument copy or aggregate zero store done inline
/// (M19). Measured on this box (docs/BACKEND_PERF.md, "M19 results"):
/// `rep movsb` and `rep stosb` cost 2.3 to 3.4 ns up to 128 bytes and
/// 8.3 to 8.8 ns from 129, while the inline form costs 0.3 to 1.4 ns up
/// to 128, so the cut follows the point where `rep` itself gets slower
/// and keeps a copy at 16 or fewer instructions.
pub const AGGREGATE_MAX: u64 = 128;
/// Longest `llvm.hcc.memfill64.p0.i64` 64-bit pattern fill emitted inline
/// with baseline SSE2 `movdqu` stores (M52, `-O2`, `fill_nest_o2`).
pub const MEMFILL64_MAX: u64 = 256;

/// The library function (`memcpy`, `memmove`, `memset`, `memfill64`) and constant
/// length of an `llvm.mem*` intrinsic that `-O1` copies inline, or
/// `None`. `name` is the intrinsic name without `llvm.`.
pub fn inline_len(name: &str, args: &[(Ty, ArgAttrs, Val)]) -> Option<(&'static str, u64)> {
    let base = match name {
        "memcpy.p0.p0.i64" | "memcpy.p0.p0.i32" => "memcpy",
        "memmove.p0.p0.i64" | "memmove.p0.p0.i32" => "memmove",
        "memset.p0.i64" | "memset.p0.i32" => "memset",
        "hcc.memfill64.p0.i64" => "memfill64",
        "hcc.memfill128.p0.i64" => "memfill128",
        _ => return None,
    };
    if base == "memfill128" {
        if args.len() != 5 || args[4].2 != Val::Int(0) {
            return None;
        }
        let Val::Int(n) = args[3].2 else {
            return None;
        };
        let n = u64::try_from(n).ok()?;
        return (n > 0 && n % 16 == 0).then_some((base, n));
    }
    if args.len() != 4 || args[3].2 != Val::Int(0) {
        return None;
    }
    let Val::Int(n) = args[2].2 else {
        return None;
    };
    let n = u64::try_from(n).ok()?;
    if base == "memfill64" {
        return (n > 0 && n % 8 == 0).then_some((base, n));
    }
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
/// chunks come first (`None`: as many as fit), then 8-byte chunks. A
/// remainder that is 1, 2 or 4 bytes (or 8 after 16-byte chunks) is one
/// exact piece; any other remainder is covered by a last chunk that ends
/// at byte `n` and overlaps its neighbour, which costs no more
/// instructions. Below 8 bytes: exact pieces for 1, 2, 3, 4, 5 and 6
/// bytes, and two overlapping 4-byte halves for 7. Exact pieces matter
/// because a later load that spans two overlapping stores cannot be
/// satisfied by either store alone.
pub fn chunks(n: u64, wide: Option<u64>) -> Vec<Chunk> {
    let mut out = Vec::new();
    let c = |offset, size| Chunk { offset, size };
    if n == 0 {
        return out;
    }
    if n < 8 {
        match n {
            3 => out.extend([c(0, 2), c(2, 1)]),
            5 => out.extend([c(0, 4), c(4, 1)]),
            6 => out.extend([c(0, 4), c(4, 2)]),
            7 => out.extend([c(0, 4), c(3, 4)]),
            _ => out.push(c(0, n)),
        }
        return out;
    }
    let mut at = 0;
    let mut wide_left = wide.unwrap_or(u64::MAX);
    while n - at >= 16 && wide_left > 0 {
        out.push(c(at, 16));
        at += 16;
        wide_left -= 1;
    }
    if at < n && wide.is_none() && at >= 16 {
        let rest = n - at;
        if matches!(rest, 1 | 2 | 4 | 8) {
            out.push(c(at, rest));
        } else {
            // One more 16-byte chunk that ends at byte n.
            out.push(c(n - 16, 16));
        }
        return out;
    }
    while n - at >= 8 {
        out.push(c(at, 8));
        at += 8;
    }
    let rest = n - at;
    if matches!(rest, 1 | 2 | 4) {
        out.push(c(at, rest));
    } else if rest > 0 {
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
    /// Called at `-O1`, with `%rax`, `%rcx` and `%rdx` homes already
    /// evicted around the instruction, and at `-O0` (M45), where there are
    /// no register homes: every value lives in a frame slot, and the
    /// `memmove` path may use `%rax`, `%rcx` and `%rdx` freely.
    pub(super) fn inline_mem(
        &mut self,
        base: &str,
        n: u64,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        if n == 0 {
            return Ok(());
        }
        if base == "memfill64" && n > MEMFILL64_MAX {
            return self.inline_memfill64_loop(n, args);
        }
        if base == "memfill128" && n > MEMFILL64_MAX {
            return self.inline_memfill128_loop(n, args);
        }
        let src = if base == "memset" || base == "memfill64" || base == "memfill128" {
            None
        } else {
            Some(self.mem_ptr(&args[1].2, Reg::R10, Reg::Ax, n)?)
        };
        let dst = self.mem_ptr(&args[0].2, Reg::R11, Reg::Ax, n)?;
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
                            let dst = dst.clone();
                            return self.zero_pieces(&dst, n);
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
            ("memfill128", _) => {
                let (ty_lo, _, lo) = &args[1];
                let (ty_hi, _, hi) = &args[2];
                self.load(ty_lo, lo, Reg::Ax)?;
                self.ins("movq %rax, %xmm0");
                self.load(ty_hi, hi, Reg::Cx)?;
                self.ins("movq %rcx, %xmm1");
                self.ins("punpcklqdq %xmm1, %xmm0");
                let mut off = 0u64;
                while off + 16 <= n {
                    let d = at(&dst, off)?;
                    self.ins(&format!("movdqu %xmm0, {d}"));
                    off += 16;
                }
            }
            ("memfill64", _) => {
                let (ty, _, val) = &args[1];
                match val {
                    Val::Int(0) => {
                        let dst = dst.clone();
                        return self.zero_pieces(&dst, n);
                    }
                    Val::Int(pat) => {
                        self.ins(&format!("movabsq ${}, %rax", *pat as u64 as i64));
                    }
                    _ => {
                        self.load(ty, val, Reg::Ax)?;
                    }
                }
                if n >= 16 {
                    self.ins("movq %rax, %xmm0");
                    self.ins("punpcklqdq %xmm0, %xmm0");
                }
                let mut off = 0u64;
                while off + 16 <= n {
                    let d = at(&dst, off)?;
                    self.ins(&format!("movdqu %xmm0, {d}"));
                    off += 16;
                }
                if off + 8 <= n {
                    let d = at(&dst, off)?;
                    self.ins(&format!("movq %rax, {d}"));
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

    /// M59 (`periodic_fill_o2`): emit a tight 64-byte-per-iteration SSE2
    /// 16-byte periodic fill loop with `%xmm0` holding `[lo, hi]` loaded once
    /// before the loop and exact 16-byte tails. Uses `%rax`, `%rcx`, `%rdx`,
    /// `%r11`, `%xmm0`, and `%xmm1`.
    fn inline_memfill128_loop(
        &mut self,
        n: u64,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        let (ty_lo, _, lo) = &args[1];
        let (ty_hi, _, hi) = &args[2];
        self.load(ty_lo, lo, Reg::Ax)?;
        self.ins("movq %rax, %xmm0");
        self.load(ty_hi, hi, Reg::Cx)?;
        self.ins("movq %rcx, %xmm1");
        self.ins("punpcklqdq %xmm1, %xmm0");
        match &args[0].2 {
            Val::Sym(name, offset) if i32::try_from(*offset).is_err() => {
                self.load(&Ty::Ptr, &Val::Sym(name.clone(), 0), Reg::R11)?;
                self.ins(&format!("movabsq ${offset}, %rdx"));
                self.ins("addq %rdx, %r11");
            }
            dst => self.load(&Ty::Ptr, dst, Reg::R11)?,
        }
        let chunks64 = n / 64;
        let rem = n % 64;
        if chunks64 > 0 {
            let lbl = self.label();
            if i32::try_from(chunks64).is_ok() {
                self.ins(&format!("movq ${chunks64}, %rcx"));
            } else {
                self.ins(&format!("movabsq ${chunks64}, %rcx"));
            }
            self.out.push_str(&format!("{lbl}:\n"));
            for off in (0..64).step_by(16) {
                if off == 0 {
                    self.ins("movdqu %xmm0, (%r11)");
                } else {
                    self.ins(&format!("movdqu %xmm0, {off}(%r11)"));
                }
            }
            self.ins("addq $64, %r11");
            self.ins("subq $1, %rcx");
            self.ins(&format!("jne {lbl}"));
        }
        let mut off = 0u64;
        while off + 16 <= rem {
            if off == 0 {
                self.ins("movdqu %xmm0, (%r11)");
            } else {
                self.ins(&format!("movdqu %xmm0, {off}(%r11)"));
            }
            off += 16;
        }
        Ok(())
    }

    /// M57 (`memfill64_loop_o2`): emit a tight 64-byte-per-iteration SSE2
    /// fill loop with `%xmm0` loaded/splatted once before the loop and
    /// exact 16/8-byte tails. Uses `%rax`, `%rcx`, `%r11`, and `%xmm0`.
    fn inline_memfill64_loop(
        &mut self,
        n: u64,
        args: &[(Ty, ArgAttrs, Val)],
    ) -> Result<(), String> {
        let (ty, _, val) = &args[1];
        match val {
            Val::Int(0) => {
                self.ins("xorl %eax, %eax");
                self.ins("pxor %xmm0, %xmm0");
            }
            Val::Int(pat) => {
                let signed = *pat as u64 as i64;
                if i32::try_from(signed).is_ok() {
                    self.ins(&format!("movq ${signed}, %rax"));
                } else {
                    self.ins(&format!("movabsq ${signed}, %rax"));
                }
                self.ins("movq %rax, %xmm0");
                self.ins("punpcklqdq %xmm0, %xmm0");
            }
            _ => {
                self.load(ty, val, Reg::Ax)?;
                self.ins("movq %rax, %xmm0");
                self.ins("punpcklqdq %xmm0, %xmm0");
            }
        }
        match &args[0].2 {
            // `load` adds an offset outside the signed 32-bit range through
            // %r11, which would overwrite the symbol address already in
            // %r11. Add it through %rdx instead (%rax still holds the
            // 8-byte tail pattern).
            Val::Sym(name, offset) if i32::try_from(*offset).is_err() => {
                self.load(&Ty::Ptr, &Val::Sym(name.clone(), 0), Reg::R11)?;
                self.ins(&format!("movabsq ${offset}, %rdx"));
                self.ins("addq %rdx, %r11");
            }
            dst => self.load(&Ty::Ptr, dst, Reg::R11)?,
        }
        let chunks64 = n / 64;
        let rem = n % 64;
        if chunks64 > 0 {
            let lbl = self.label();
            if i32::try_from(chunks64).is_ok() {
                self.ins(&format!("movq ${chunks64}, %rcx"));
            } else {
                self.ins(&format!("movabsq ${chunks64}, %rcx"));
            }
            self.out.push_str(&format!("{lbl}:\n"));
            for off in (0..64).step_by(16) {
                if off == 0 {
                    self.ins("movdqu %xmm0, (%r11)");
                } else {
                    self.ins(&format!("movdqu %xmm0, {off}(%r11)"));
                }
            }
            self.ins("addq $64, %r11");
            self.ins("subq $1, %rcx");
            self.ins(&format!("jne {lbl}"));
        }
        let mut off = 0u64;
        while off + 16 <= rem {
            if off == 0 {
                self.ins("movdqu %xmm0, (%r11)");
            } else {
                self.ins(&format!("movdqu %xmm0, {off}(%r11)"));
            }
            off += 16;
        }
        if off + 8 <= rem {
            if off == 0 {
                self.ins("movq %rax, (%r11)");
            } else {
                self.ins(&format!("movq %rax, {off}(%r11)"));
            }
        }
        Ok(())
    }

    /// Store `n` zero bytes at `dst`: `%xmm0` cleared once for 16-byte
    /// pieces, and an immediate zero for the narrower ones (Intel SDM
    /// vol. 2, "MOV", "PXOR"), so no general register is used.
    fn zero_pieces(&mut self, dst: &Mem, n: u64) -> Result<(), String> {
        let pieces = chunks(n, None);
        if pieces.iter().any(|c| c.size == 16) {
            self.ins("pxor %xmm0, %xmm0");
        }
        for c in pieces {
            let d = dst
                .plus(c.offset as i64)
                .map(|m| m.operand())
                .ok_or_else(|| "internal error: an inline zero offset".to_string())?;
            if c.size == 16 {
                self.ins(&format!("movdqu %xmm0, {d}"));
            } else {
                self.ins(&format!("mov{} $0, {d}", gpr_suffix(c.size)));
            }
        }
        Ok(())
    }

    /// Whether [`Gen::inline_zero`] stores this aggregate zero.
    pub(super) fn zero_inline(&self, size: u64, volatile: bool) -> bool {
        !volatile && size <= AGGREGATE_MAX
    }

    /// An aggregate `zeroinitializer` store of `size` bytes at `ptr`,
    /// inline (M19). Uses `%r11` for the pointer and `%xmm0`.
    pub(super) fn inline_zero(&mut self, ptr: &Val, size: u64) -> Result<(), String> {
        if size == 0 {
            return Ok(());
        }
        let dst = self.mem_ptr(ptr, Reg::R11, Reg::R10, size)?;
        self.zero_pieces(&dst, size)
    }

    /// Whether [`Gen::inline_byval`] copies a `byval` argument of
    /// `size` bytes.
    pub(super) fn byval_inline(&self, size: u64) -> bool {
        size <= AGGREGATE_MAX
    }

    /// Copy a `byval` argument of `size` bytes from `src` to `at(%rsp)`,
    /// inline (M19). Only `%r10` (source pointer), `%r11` (data) and
    /// `%xmm0` are written, so no argument register or home is.
    pub(super) fn inline_byval(&mut self, at: u64, size: u64, src: &Val) -> Result<(), String> {
        let src = self.mem_ptr(src, Reg::R10, Reg::R11, size)?;
        for c in chunks(size, None) {
            let s = src
                .plus(c.offset as i64)
                .map(|m| m.operand())
                .ok_or_else(|| "internal error: an inline copy offset".to_string())?;
            let d = format!("{}(%rsp)", at + c.offset);
            if c.size == 16 {
                self.ins(&format!("movdqu {s}, %xmm0"));
                self.ins(&format!("movdqu %xmm0, {d}"));
            } else {
                let r = Reg::R11.name(c.size as u32);
                let x = gpr_suffix(c.size);
                self.ins(&format!("mov{x} {s}, {r}"));
                self.ins(&format!("mov{x} {r}, {d}"));
            }
        }
        Ok(())
    }

    /// The memory operand for the `n` bytes `ptr` points at: in place
    /// when it is a home, a frame address or a local symbol that does not
    /// use `%rax`/`%rcx`/`%rdx` and whose displacement still fits at byte
    /// `n`, otherwise `ptr` loaded into `scratch`. `spare` is a register
    /// free to add a far symbol offset (`%rax` for `llvm.mem*`, where
    /// the data moves come after both pointers; `%r10` or `%r11` where
    /// `%rax` may hold a live argument).
    fn mem_ptr(&mut self, ptr: &Val, scratch: Reg, spare: Reg, n: u64) -> Result<Mem, String> {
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
                self.ins(&format!("movabsq ${offset}, {}", spare.name(8)));
                self.ins(&format!("addq {}, {}", spare.name(8), scratch.name(8)));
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
            vec![Chunk { offset: 0, size: 2 }, Chunk { offset: 2, size: 1 }]
        );
    }

    /// Every size up to the inline limit is covered, in range, with no
    /// more instructions than one 16-byte piece per 16 bytes plus three.
    #[test]
    fn chunks_cover_every_size_up_to_the_aggregate_limit() {
        for n in 0..=AGGREGATE_MAX {
            let cs = chunks(n, None);
            assert!(covered(n, &cs), "{n}: {cs:?}");
            assert!(cs.len() as u64 <= n / 16 + 3, "{n}: {cs:?}");
            assert!(
                cs.iter().all(|c| matches!(c.size, 1 | 2 | 4 | 8 | 16)),
                "{n}: {cs:?}"
            );
        }
    }

    /// Pieces overlap only when an exact split would take more of them.
    #[test]
    fn exact_pieces_do_not_overlap() {
        let overlaps = |cs: &[Chunk]| cs.windows(2).any(|w| w[0].offset + w[0].size > w[1].offset);
        for n in [
            1, 2, 3, 4, 5, 6, 8, 9, 10, 12, 24, 40, 56, 72, 104, 120, 128,
        ] {
            assert!(!overlaps(&chunks(n, None)), "{n}: {:?}", chunks(n, None));
        }
        for n in [7, 11, 13, 14, 15, 23, 31] {
            assert!(overlaps(&chunks(n, None)), "{n}: {:?}", chunks(n, None));
        }
    }
}
