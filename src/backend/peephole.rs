//! A small peephole pass over the assembly already emitted at `-O1`
//! (Davidson and Fraser, "The Design and Application of a Retargetable
//! Peephole Optimizer", ACM TOPLAS 1980).
//!
//! The window is two adjacent instructions. A move or `lea` that writes
//! a register with its own contents is dropped. `-O0` does not run this
//! pass, so its assembly stays byte-identical.

/// Rewrite `asm` in place, leaving labels and directives alone.
pub fn run(asm: &str) -> String {
    let mut out = String::with_capacity(asm.len());
    let mut prev: Option<String> = None;
    for line in asm.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if let Some(p) = prev.take() {
            if let Some(kept) = combine(&p, body) {
                prev = Some(kept);
                continue;
            }
            out.push_str(&p);
            if !p.ends_with('\n') {
                out.push('\n');
            }
        }
        if is_instruction(body) && is_identity(body) {
            continue;
        }
        if is_instruction(body) {
            prev = Some(body.to_string());
        } else {
            out.push_str(line);
        }
    }
    if let Some(p) = prev {
        out.push_str(&p);
        if !p.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn is_instruction(line: &str) -> bool {
    let t = line.trim_end();
    t.starts_with('\t') && !t[1..].starts_with('.') && !t.ends_with(':')
}

fn is_identity(line: &str) -> bool {
    let t = line.trim();
    // `movq %rax, %rax`, `movaps %xmm2, %xmm2`, `leaq 0(%rax), %rax`.
    // Not `movl`: a 32-bit move clears the upper half of the register.
    if let Some(rest) = t
        .strip_prefix("movq ")
        .or_else(|| t.strip_prefix("movaps "))
        .or_else(|| t.strip_prefix("movss "))
        .or_else(|| t.strip_prefix("movsd "))
    {
        if let Some((a, b)) = rest.split_once(", ") {
            return a == b;
        }
    }
    if let Some(rest) = t.strip_prefix("leaq 0(") {
        // `leaq 0(%rax), %rax`
        if let Some((inner, dest)) = rest.split_once("), ") {
            return inner == dest;
        }
    }
    false
}

/// Fold two adjacent instructions, or `None` to keep both (the first
/// is then flushed and the second becomes the new previous).
fn combine(_a: &str, _b: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_moves_and_leas_are_dropped() {
        let src = "\tmovq %rax, %rbx\n\tmovq %rax, %rax\n\tleaq 0(%rcx), %rcx\n\taddq $1, %rax\n";
        let out = run(src);
        assert_eq!(out, "\tmovq %rax, %rbx\n\taddq $1, %rax\n");
        // A 32-bit move is a zero-extend, not a no-op.
        let src = "\tmovl %eax, %eax\n\tmovq %rax, %rsi\n";
        assert_eq!(run(src), src);
    }

    #[test]
    fn labels_and_directives_are_kept() {
        let src = ".LBB0_0:\n\tmovq %rax, %rax\n\t.p2align 4\n";
        let out = run(src);
        assert_eq!(out, ".LBB0_0:\n\t.p2align 4\n");
    }
}
