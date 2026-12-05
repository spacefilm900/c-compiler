//! A small peephole pass over the assembly already emitted at `-O1`
//! (Davidson and Fraser, "The Design and Application of a Retargetable
//! Peephole Optimizer", ACM TOPLAS 1980).
//!
//! The window is two adjacent instructions. A move or `lea` that writes
//! a register with its own contents is dropped. `-O0` does not run this
//! pass, so its assembly stays byte-identical.

/// Instruction selection brackets a volatile access with these lines;
/// the pass copies what is between them unchanged and drops the markers.
pub const VOLATILE_START: &str = "#VOLATILE";
pub const VOLATILE_END: &str = "#NO_VOLATILE";

/// Rewrite `asm` in place, leaving labels and directives alone. Inline
/// asm (between `#APP` and `#NO_APP`) and volatile accesses are copied
/// unchanged; neither is ever the instruction a rule drops or rewrites.
pub fn run(asm: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut guard: Option<&str> = None;
    for line in asm.lines() {
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
                if end == VOLATILE_END {
                    continue;
                }
            }
            out.push(line.to_string());
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            out.push(line.to_string());
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            continue;
        }
        if is_instruction(line) {
            if is_identity(line) {
                continue;
            }
            if let Some(last) = out.last().filter(|l| is_instruction(l)) {
                match combine(last, line) {
                    Some(Fold::Drop) => continue,
                    Some(Fold::Replace(new)) => {
                        out.push(new);
                        continue;
                    }
                    None => {}
                }
            }
        }
        out.push(line.to_string());
    }
    let out = jumps(out);
    let mut text = out.join("\n");
    if asm.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// What [`combine`] does with the second of two instructions.
enum Fold {
    Drop,
    Replace(String),
}

/// `jcc L1; jmp L2; L1:` becomes `j!cc L2; L1:`, and a `jmp` to the
/// label right after it is dropped.
fn jumps(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut in_asm = false;
    while i < lines.len() {
        let line = &lines[i];
        match line.trim() {
            "#APP" => in_asm = true,
            "#NO_APP" => in_asm = false,
            _ => {}
        }
        if in_asm {
            out.push(line.clone());
            i += 1;
            continue;
        }
        if let (Some(next), Some(label)) = (lines.get(i + 1), lines.get(i + 2)) {
            if let (Some((cc, l1)), Some(l2)) = (jcc(line), jmp(next)) {
                if label.strip_suffix(':') == Some(l1) {
                    if let Some(inv) = invert(cc) {
                        out.push(format!("\tj{inv} {l2}"));
                        i += 2;
                        continue;
                    }
                }
            }
        }
        if let (Some(l), Some(label)) = (jmp(line), lines.get(i + 1)) {
            if label.strip_suffix(':') == Some(l) {
                i += 1;
                continue;
            }
        }
        out.push(line.clone());
        i += 1;
    }
    out
}

fn jmp(line: &str) -> Option<&str> {
    let t = line.strip_prefix('\t')?.strip_prefix("jmp ")?;
    (!t.starts_with('*') && !t.contains(' ')).then_some(t)
}

fn jcc(line: &str) -> Option<(&str, &str)> {
    let t = line.strip_prefix('\t')?.strip_prefix('j')?;
    let (cc, label) = t.split_once(' ')?;
    (cc != "mp" && !label.contains(' ')).then_some((cc, label))
}

fn invert(cc: &str) -> Option<&'static str> {
    Some(match cc {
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
        "s" => "ns",
        "ns" => "s",
        "p" => "np",
        "np" => "p",
        "o" => "no",
        "no" => "o",
        _ => return None,
    })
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
///
/// M14 rules, all with the first instruction kept:
/// - a store of a register to a frame slot followed by an instruction
///   that reads the same slot at no more than the stored width reads the
///   register instead (store-to-load forwarding);
/// - `movq N(%rbp), %r` followed by `movq %r, N(%rbp)` drops the store;
/// - `movq %a, %b` followed by `movq %b, %a` drops the second;
/// - a conditional jump over an unconditional one is inverted ([`jumps`]).
fn combine(a: &str, b: &str) -> Option<Fold> {
    let (am, aops) = split(a)?;
    let (bm, bops) = split(b)?;
    // movq %a, %b ; movq %b, %a
    if am == "movq" && bm == "movq" && aops.len() == 2 && bops.len() == 2 {
        let place = |op: &str| reg(op).is_some_and(|(_, w)| w == 8) || is_slot(op);
        let one_reg = reg(&aops[0]).is_some() || reg(&aops[1]).is_some();
        if aops[0] == bops[1] && aops[1] == bops[0] && one_reg && place(&aops[0]) && place(&aops[1])
        {
            return Some(Fold::Drop);
        }
    }
    // A 32-bit write already clears bits 63..32 (Intel SDM vol. 1,
    // 3.4.1.1), so `movl %eR, %eR` right after one is a no-op.
    if bm == "movl"
        && bops.len() == 2
        && bops[0] == bops[1]
        && reg(&bops[0]).is_some_and(|(_, w)| w == 4)
    {
        let writes32 = matches!(
            am,
            "addl"
                | "subl"
                | "andl"
                | "orl"
                | "xorl"
                | "shll"
                | "shrl"
                | "sarl"
                | "imull"
                | "movl"
                | "leal"
                | "negl"
                | "notl"
                | "movzbl"
                | "movzwl"
                | "movsbl"
                | "movswl"
        );
        if writes32 && aops.last() == Some(&bops[0]) {
            return Some(Fold::Drop);
        }
    }
    // Store of a register to a slot, then a read of that slot.
    let store_w = store_width(am)?;
    if aops.len() != 2 || !is_slot(&aops[1]) {
        return None;
    }
    let (src, src_w) = reg(&aops[0])?;
    if src_w != store_w {
        return None;
    }
    let slot = &aops[1];
    if bops.len() != 2 || bops[0] != *slot || bops[1] == *slot {
        return None;
    }
    let read_w = read_width(bm)?;
    if read_w > store_w {
        return None;
    }
    let dst = reg(&bops[1]);
    // The same register reloaded at the same width is already there.
    if bm == "movq" && store_w == 8 && dst.is_some_and(|(r, _)| r == src) {
        return Some(Fold::Drop);
    }
    Some(Fold::Replace(format!(
        "\t{bm} {}, {}",
        name(src, read_w)?,
        bops[1]
    )))
}

/// The mnemonic and comma-separated operands of an instruction line.
fn split(line: &str) -> Option<(&str, Vec<String>)> {
    let t = line.trim();
    let (m, rest) = t.split_once(' ')?;
    if rest.contains('(') && rest.matches(',').count() > 1 {
        // A scaled-index operand has commas inside parentheses.
        let mut ops = Vec::new();
        let mut depth = 0;
        let mut cur = String::new();
        for c in rest.chars() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if c == ',' && depth == 0 {
                ops.push(cur.trim().to_string());
                cur.clear();
            } else {
                cur.push(c);
            }
        }
        ops.push(cur.trim().to_string());
        return Some((m, ops));
    }
    Some((m, rest.split(", ").map(|s| s.trim().to_string()).collect()))
}

/// `N(%rbp)`.
fn is_slot(op: &str) -> bool {
    op.strip_suffix("(%rbp)").is_some_and(|n| {
        !n.is_empty()
            && n.trim_start_matches('-')
                .bytes()
                .all(|b| b.is_ascii_digit())
    })
}

const REGS: [[&str; 4]; 16] = [
    ["%al", "%ax", "%eax", "%rax"],
    ["%cl", "%cx", "%ecx", "%rcx"],
    ["%dl", "%dx", "%edx", "%rdx"],
    ["%bl", "%bx", "%ebx", "%rbx"],
    ["%sil", "%si", "%esi", "%rsi"],
    ["%dil", "%di", "%edi", "%rdi"],
    ["%r8b", "%r8w", "%r8d", "%r8"],
    ["%r9b", "%r9w", "%r9d", "%r9"],
    ["%r10b", "%r10w", "%r10d", "%r10"],
    ["%r11b", "%r11w", "%r11d", "%r11"],
    ["%r12b", "%r12w", "%r12d", "%r12"],
    ["%r13b", "%r13w", "%r13d", "%r13"],
    ["%r14b", "%r14w", "%r14d", "%r14"],
    ["%r15b", "%r15w", "%r15d", "%r15"],
    ["%spl", "%sp", "%esp", "%rsp"],
    ["%bpl", "%bp", "%ebp", "%rbp"],
];

/// A general-purpose register operand: its index in [`REGS`] and width.
fn reg(op: &str) -> Option<(usize, u32)> {
    for (i, names) in REGS.iter().enumerate().take(14) {
        for (k, n) in names.iter().enumerate() {
            if *n == op {
                return Some((i, [1, 2, 4, 8][k]));
            }
        }
    }
    None
}

fn name(r: usize, bytes: u32) -> Option<&'static str> {
    let k = match bytes {
        1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => return None,
    };
    Some(REGS[r][k])
}

/// The width a plain register-to-memory move stores.
fn store_width(m: &str) -> Option<u32> {
    Some(match m {
        "movb" => 1,
        "movw" => 2,
        "movl" => 4,
        "movq" => 8,
        _ => return None,
    })
}

/// The width at which an instruction reads its first (source) operand,
/// for the instructions whose source may be replaced by a register.
fn read_width(m: &str) -> Option<u32> {
    Some(match m {
        "movb" | "cmpb" | "addb" | "subb" | "andb" | "orb" | "xorb" | "testb" => 1,
        "movw" | "cmpw" | "addw" | "subw" | "andw" | "orw" | "xorw" | "imulw" | "testw" => 2,
        "movl" | "cmpl" | "addl" | "subl" | "andl" | "orl" | "xorl" | "imull" | "testl" => 4,
        "movq" | "cmpq" | "addq" | "subq" | "andq" | "orq" | "xorq" | "imulq" | "testq" => 8,
        "movzbl" | "movzbq" | "movzbw" | "movsbl" | "movsbq" | "movsbw" => 1,
        "movzwl" | "movzwq" | "movswl" | "movswq" => 2,
        "movslq" => 4,
        _ => return None,
    })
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
    fn store_to_load_forwarding() {
        let src = "\tmovq %rcx, -88(%rbp)\n\tcmpl -88(%rbp), %r15d\n";
        assert_eq!(run(src), "\tmovq %rcx, -88(%rbp)\n\tcmpl %ecx, %r15d\n");
        let src = "\tmovq %r11, -104(%rbp)\n\tmovq -104(%rbp), %rbx\n";
        assert_eq!(run(src), "\tmovq %r11, -104(%rbp)\n\tmovq %r11, %rbx\n");
        let src = "\tmovq %rax, -80(%rbp)\n\tmovq -80(%rbp), %rax\n";
        assert_eq!(run(src), "\tmovq %rax, -80(%rbp)\n");
        let src = "\tmovb %dil, -8(%rbp)\n\tmovzbl -8(%rbp), %esi\n";
        assert_eq!(run(src), "\tmovb %dil, -8(%rbp)\n\tmovzbl %dil, %esi\n");
        // A zero-extension right after a 32-bit write to that register.
        let src = "\tandl $127, %edi\n\tmovl %edi, %edi\n";
        assert_eq!(run(src), "\tandl $127, %edi\n");
        let src = "\tcmpl $1, %edi\n\tmovl %edi, %edi\n";
        assert_eq!(run(src), src);
        // A wider read than the store is kept.
        let src = "\tmovl %eax, -8(%rbp)\n\tmovq -8(%rbp), %rcx\n";
        assert_eq!(run(src), src);
        // A label in between is a join point: no forwarding.
        let src = "\tmovq %rax, -8(%rbp)\n.LBB0_1:\n\tmovq -8(%rbp), %rcx\n";
        assert_eq!(run(src), src);
        // A reload into the slot's own register then a store back.
        let src = "\tmovq -8(%rbp), %rax\n\tmovq %rax, -8(%rbp)\n";
        assert_eq!(run(src), "\tmovq -8(%rbp), %rax\n");
    }

    #[test]
    fn jumps_over_jumps_are_inverted() {
        let src = "\tjl .LBB0_2\n\tjmp .LBB0_10\n.LBB0_2:\n\tret\n";
        assert_eq!(run(src), "\tjge .LBB0_10\n.LBB0_2:\n\tret\n");
        let src = "\tjmp .LBB0_3\n.LBB0_3:\n\tret\n";
        assert_eq!(run(src), ".LBB0_3:\n\tret\n");
        let src = "\tjmp *%rax\n.LBB0_3:\n";
        assert_eq!(run(src), src);
    }

    #[test]
    fn inline_asm_and_volatile_accesses_are_left_alone() {
        let src = "#APP\n\tmovq -8(%rbp), %rax\n\tmovq %rax, -8(%rbp)\n\tmovq %rax, %rax\n\tjmp 1f\n1:\n#NO_APP\n";
        assert_eq!(run(src), src);
        // A volatile reload is not forwarded from the store before it,
        // and the markers are dropped.
        let src = "\tmovq %rbx, -8(%rbp)\n#VOLATILE\n\tmovq -8(%rbp), %r12\n#NO_VOLATILE\n";
        assert_eq!(run(src), "\tmovq %rbx, -8(%rbp)\n\tmovq -8(%rbp), %r12\n");
        let src = "#VOLATILE\n\tmovq %rbx, -8(%rbp)\n#NO_VOLATILE\n#VOLATILE\n\tmovq -8(%rbp), %r12\n#NO_VOLATILE\n";
        assert_eq!(run(src), "\tmovq %rbx, -8(%rbp)\n\tmovq -8(%rbp), %r12\n");
    }

    #[test]
    fn labels_and_directives_are_kept() {
        let src = ".LBB0_0:\n\tmovq %rax, %rax\n\t.p2align 4\n";
        let out = run(src);
        assert_eq!(out, ".LBB0_0:\n\t.p2align 4\n");
    }
}
