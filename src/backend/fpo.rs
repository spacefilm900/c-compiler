//! Frame-pointer omission for milestone M25 (`-O1` only).
//!
//! Every function keeps `%rbp` as its frame pointer at `-O0` and, before
//! M25, at `-O1`: frame slots are `N(%rbp)`, and `%rbp` is never a home.
//! At `-O1` a function that does not need a frame pointer may give `%rbp`
//! to the register allocator as a sixth callee-saved home ([`eligible`],
//! [`super::regalloc::POOL`]). Only when the allocator really uses it
//! does the function lose its frame pointer: the frame is then addressed
//! from `%rsp`, which stays at the same place for the whole body except
//! for the short, straight-line adjustments around a call with stack
//! arguments and the x87 patterns.
//!
//! Instruction selection does not change. It still writes frame slots as
//! `N(%rbp)` and writes the `%rbp` home under the placeholder names
//! [`BP_NAMES`]; the prologue and the epilogue are the markers
//! [`ENTER`] and [`LEAVE`]. [`rewrite`] then turns the function's text
//! into real assembly: `N(%rbp)` becomes `M(%rsp)`, with `M = N + size +
//! adjust` (the body's `%rsp` is the old `%rbp` minus the frame size;
//! `adjust` is what the body has pushed since), the placeholders become
//! `%rbp`, `%ebp`, `%bp` and `%bpl`, and the markers become `subq` and
//! `addq` of the frame size plus the 8 bytes `pushq %rbp` used to take,
//! which keeps `%rsp` 16-byte aligned at calls (psABI 3.2.2). The saved
//! `%rbp` of the caller has a frame slot like the other callee-saved
//! registers (psABI 3.2.1, figure 3.4: `%rbp` is callee-saved; its use as
//! a frame pointer is optional, 3.2.2).
//!
//! A function needs its frame pointer, and is not eligible, when `%rsp`
//! moves by an amount not known at compile time (a dynamic `alloca`, one
//! outside the entry block, `llvm.stackrestore`, a call whose `byval`
//! argument is aligned to more than 16 bytes), when it reads the frame
//! chain (`llvm.frameaddress`, `llvm.returnaddress`, `llvm.stacksave`),
//! when it is variadic (`va_start` addresses the register save area and
//! the stack arguments), when it holds inline `asm`, and when it calls
//! `setjmp` (no homes at all). Code that walks the `%rbp` chain through
//! such a frame (a `__builtin_frame_address(1)` in a callee) then sees
//! the value the home holds, as with any compiler's frame-pointer
//! omission.

use super::bir::*;
use super::frame::MAX_ALIGN;
use super::opt::mem2reg::calls_setjmp;

/// Placeholder names of the `%rbp` home at 1, 2, 4 and 8 bytes.
pub const BP_NAMES: [&str; 4] = ["%_bpb", "%_bpw", "%_bpl", "%_bpq"];

/// The prologue's `%rsp` adjustment in a function without a frame pointer.
pub const ENTER: &str = "#FPO_ENTER";

/// The epilogue's `%rsp` adjustment before `ret`.
pub const LEAVE: &str = "#FPO_LEAVE";

const REAL: [&str; 4] = ["%bpl", "%bp", "%ebp", "%rbp"];

/// Whether `func` can run without a frame pointer.
pub fn eligible(func: &Function) -> bool {
    if func.blocks.is_empty() || func.variadic || calls_setjmp(func) {
        return false;
    }
    for (b, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match &inst.op {
                Op::Alloca { count, .. } => {
                    if count.is_some() || b != 0 {
                        return false;
                    }
                }
                Op::Call { callee, args, .. } => {
                    match callee {
                        Callee::Asm { .. } => return false,
                        Callee::Direct(name) => {
                            if let Some(i) = name.strip_prefix("llvm.") {
                                let base = i.split('.').next().unwrap_or("");
                                if matches!(
                                    base,
                                    "stacksave"
                                        | "stackrestore"
                                        | "frameaddress"
                                        | "returnaddress"
                                        | "va_start"
                                ) {
                                    return false;
                                }
                            }
                        }
                        Callee::Indirect(_) => {}
                    }
                    if args
                        .iter()
                        .any(|(_, a, _)| a.byval.is_some() && a.align.unwrap_or(0) > MAX_ALIGN)
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    true
}

/// Rewrite the text of a function whose frame is `size` bytes below the
/// old frame pointer so it addresses the frame from `%rsp`. Fails (and the
/// caller then emits the function with a frame pointer) when the text
/// moves `%rsp` in a way this cannot follow or names `%rbp` otherwise.
pub fn rewrite(text: &str, size: u64) -> Result<String, String> {
    rewrite_with_leaf(text, size, false)
}

/// Whether `text` is a true frameless leaf under `leaf_frame_o2`: no
/// `call` instructions and no `(%rbp` frame accesses below `16(%rbp)`
/// (stack arguments start at `16(%rbp)` and shift to `8(%rsp)` when no
/// `subq` is emitted).
fn is_frameless_leaf(text: &str) -> bool {
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('.') || t.starts_with('#') || !line.starts_with('\t') {
            continue;
        }
        let m = t.split_whitespace().next().unwrap_or("");
        if matches!(m, "call" | "callq") {
            return false;
        }
        let mut rest = line;
        while let Some(at) = rest.find("(%rbp") {
            let head = &rest[..at];
            let start = head
                .rfind(|c: char| !(c.is_ascii_digit() || c == '-'))
                .map_or(0, |i| i + 1);
            let disp = &head[start..];
            let n: i64 = if disp.is_empty() {
                0
            } else if let Ok(v) = disp.parse() {
                v
            } else {
                return false;
            };
            if n < 16 {
                return false;
            }
            rest = &rest[at + "(%rbp".len()..];
        }
    }
    true
}

pub fn rewrite_with_leaf(text: &str, size: u64, leaf_frame_o2: bool) -> Result<String, String> {
    let size = i64::try_from(size).map_err(|_| "frame too large")?;
    let frameless = leaf_frame_o2 && is_frameless_leaf(text);
    let whole = if frameless { 0 } else { size + 8 };
    let disp_shift = if frameless { -8 } else { size };
    if i32::try_from(whole).is_err() {
        return Err("frame too large".into());
    }
    let mut adjust: i64 = 0;
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for line in text.lines() {
        let t = line.trim();
        if t == ENTER {
            if whole > 0 {
                out.push_str(&format!("\tsubq ${whole}, %rsp\n"));
            }
            continue;
        }
        if t == LEAVE {
            if adjust != 0 {
                return Err("an unbalanced %rsp at a return".into());
            }
            if whole > 0 {
                out.push_str(&format!("\taddq ${whole}, %rsp\n"));
            }
            continue;
        }
        if t.is_empty() || t.starts_with('.') || t.starts_with('#') || !line.starts_with('\t') {
            // A label, a directive or a marker line.
            if t.ends_with(':') && adjust != 0 {
                return Err("%rsp is adjusted at a label".into());
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let mut s = String::with_capacity(line.len() + 8);
        let mut rest = line;
        while let Some(at) = rest.find("(%rbp") {
            let head = &rest[..at];
            // The displacement: the digits (and sign) right before.
            let start = head
                .rfind(|c: char| !(c.is_ascii_digit() || c == '-'))
                .map_or(0, |i| i + 1);
            let disp = &head[start..];
            let n: i64 = if disp.is_empty() {
                0
            } else {
                disp.parse()
                    .map_err(|_| format!("a frame operand in `{t}`"))?
            };
            s.push_str(&head[..start]);
            // A displacement must fit a signed 32 bits; the framed
            // fallback can still address the same place from `%rbp`.
            let off = n
                .checked_add(disp_shift)
                .and_then(|x| x.checked_add(adjust))
                .filter(|x| i32::try_from(*x).is_ok())
                .ok_or_else(|| format!("the frame operand in `{t}` is out of range"))?;
            s.push_str(&format!("{off}(%rsp"));
            rest = &rest[at + "(%rbp".len()..];
        }
        s.push_str(rest);
        for r in REAL {
            if names_register(&s, r) {
                return Err(format!("`{t}` names {r}"));
            }
        }
        for (k, p) in BP_NAMES.iter().enumerate() {
            if s.contains(p) {
                s = s.replace(p, REAL[k]);
            }
        }
        // %rsp moves: only by known amounts, in straight-line code.
        let st = s.trim();
        let (m, ops) = st.split_once(char::is_whitespace).unwrap_or((st, ""));
        let ops = ops.trim();
        if ops.ends_with("%rsp") && !ops.ends_with("(%rsp") {
            let imm = ops
                .strip_prefix('$')
                .and_then(|o| o.strip_suffix(", %rsp"))
                .and_then(|o| o.parse::<i64>().ok());
            match (m, imm) {
                ("subq", Some(k)) => adjust += k,
                ("addq", Some(k)) => adjust -= k,
                _ => return Err(format!("`{st}` moves %rsp")),
            }
        } else if m.starts_with("push") {
            adjust += 8;
        } else if m.starts_with("pop") {
            adjust -= 8;
        } else if m.ends_with("%esp") || ops.ends_with("%esp") || ops.ends_with("%sp") {
            return Err(format!("`{st}` writes %esp"));
        }
        out.push_str(&s);
        out.push('\n');
    }
    if !text.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    if adjust != 0 {
        return Err("an unbalanced %rsp at the end".into());
    }
    Ok(out)
}

/// Whether `line` names the register `r` as a whole token.
fn names_register(line: &str, r: &str) -> bool {
    let mut from = 0;
    while let Some(i) = line[from..].find(r) {
        let end = from + i + r.len();
        let next = line[end..].chars().next();
        if !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            return true;
        }
        from = end;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_operands_move_to_the_stack_pointer() {
        let text = "\t#FPO_ENTER\n\tmovq %_bpq, -8(%rbp)\n\tmovl -12(%rbp), %_bpl\n.LBB0_1:\n\tsubq $16, %rsp\n\tmovq -16(%rbp,%rcx,8), %rax\n\tmovq %rax, 8(%rsp)\n\tcall f@PLT\n\taddq $16, %rsp\n\tmovzbl %_bpb, %eax\n\tleaq 16(%rbp), %rax\n\tmovq -8(%rbp), %_bpq\n\t#FPO_LEAVE\n\tret\n";
        let out = rewrite(text, 32).unwrap();
        assert_eq!(
            out,
            "\tsubq $40, %rsp\n\tmovq %rbp, 24(%rsp)\n\tmovl 20(%rsp), %ebp\n.LBB0_1:\n\tsubq $16, %rsp\n\tmovq 32(%rsp,%rcx,8), %rax\n\tmovq %rax, 8(%rsp)\n\tcall f@PLT\n\taddq $16, %rsp\n\tmovzbl %bpl, %eax\n\tleaq 48(%rsp), %rax\n\tmovq 24(%rsp), %rbp\n\taddq $40, %rsp\n\tret\n"
        );
    }

    #[test]
    fn leaf_frame_o2_omits_unused_leaf_frame_and_shifts_stack_args() {
        let text =
            "\t#FPO_ENTER\n\tmovq 16(%rbp), %rax\n\taddq 24(%rbp), %rax\n\t#FPO_LEAVE\n\tret\n";
        let out = rewrite_with_leaf(text, 32, true).unwrap();
        assert_eq!(out, "\tmovq 8(%rsp), %rax\n\taddq 16(%rsp), %rax\n\tret\n");
        // With a call, frame adjustment stays for 16-byte stack alignment.
        let with_call = "\t#FPO_ENTER\n\tcall foo@PLT\n\t#FPO_LEAVE\n\tret\n";
        let out_call = rewrite_with_leaf(with_call, 0, true).unwrap();
        assert_eq!(
            out_call,
            "\tsubq $8, %rsp\n\tcall foo@PLT\n\taddq $8, %rsp\n\tret\n"
        );
        // With a local frame slot (-8(%rbp)), frame adjustment stays.
        let with_slot =
            "\t#FPO_ENTER\n\tmovq %rdi, -8(%rbp)\n\tmovq -8(%rbp), %rax\n\t#FPO_LEAVE\n\tret\n";
        let out_slot = rewrite_with_leaf(with_slot, 16, true).unwrap();
        assert!(out_slot.contains("subq $24, %rsp"));
    }

    #[test]
    fn displacements_out_of_range_are_refused() {
        // `16(%rbp)` (the first stack argument) in a frame near the limit
        // would need `2147483648(%rsp)`.
        assert!(rewrite("\tmovq 16(%rbp), %rax\n", 2_147_483_632).is_err());
        assert!(rewrite("\tmovq 16(%rbp), %rax\n", 2_147_483_631 - 16).is_ok());
    }

    #[test]
    fn what_needs_a_frame_pointer_is_refused() {
        assert!(rewrite("\tmovq %rbp, %rax\n", 16).is_err());
        assert!(rewrite("\tsubq %rax, %rsp\n", 16).is_err());
        assert!(rewrite("\tandq $-32, %rsp\n", 16).is_err());
        assert!(rewrite("\tsubq $16, %rsp\n.LBB0_1:\n\taddq $16, %rsp\n", 16).is_err());
        assert!(rewrite("\tsubq $16, %rsp\n\t#FPO_LEAVE\n", 16).is_err());
        assert!(rewrite("\tmovq %rax, %rsp\n", 16).is_err());
    }
}

/// M28: how many memory operands of `text` address the frame from `base`
/// with a displacement outside the 8-bit range, which takes three more
/// bytes each.
pub fn far_frame_refs(text: &str, base: &str) -> usize {
    let pat = format!("({base}");
    let mut n = 0;
    for line in text.lines() {
        let mut rest = line;
        while let Some(i) = rest.find(&pat) {
            let head = &rest[..i];
            let start = head
                .rfind(|c: char| !(c.is_ascii_digit() || c == '-'))
                .map_or(0, |j| j + 1);
            if let Ok(d) = head[start..].parse::<i64>() {
                if !(-128..=127).contains(&d) {
                    n += 1;
                }
            }
            rest = &rest[i + pat.len()..];
        }
    }
    n
}

#[cfg(test)]
mod far_tests {
    use super::far_frame_refs;

    #[test]
    fn counts_wide_displacements() {
        let t = "\tmovq %rax, -8(%rbp)\n\tmovq -136(%rbp), %rcx\n\tleaq 200(%rsp), %rdx\n\tmovq (%rbp), %rax\n";
        assert_eq!(far_frame_refs(t, "%rbp"), 1);
        assert_eq!(far_frame_refs(t, "%rsp"), 1);
    }
}
