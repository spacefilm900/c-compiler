//! A small peephole pass over the assembly already emitted at `-O1`
//! (Davidson and Fraser, "The Design and Application of a Retargetable
//! Peephole Optimizer", ACM TOPLAS 1980).
//!
//! The window is two adjacent instructions. A move or `lea` that writes
//! a register with its own contents is dropped. `-O0` does not run this
//! pass, so its assembly stays byte-identical.

use std::collections::HashMap;

/// Instruction selection brackets a volatile access with these lines;
/// the pass copies what is between them unchanged and drops the markers.
pub const VOLATILE_START: &str = "#VOLATILE";
pub const VOLATILE_END: &str = "#NO_VOLATILE";

/// Rewrite `asm` in place, leaving labels and directives alone. Inline
/// asm (between `#APP` and `#NO_APP`) and volatile accesses are copied
/// unchanged; neither is ever the instruction a rule drops or rewrites.
pub fn run(asm: &str) -> String {
    run_with_data_labels(asm, &std::collections::HashSet::new())
}

/// As [`run`], also treating every label in `data_labels` (blocks whose
/// address is stored in initialized data) as address-taken.
pub fn run_with_data_labels(asm: &str, data_labels: &std::collections::HashSet<String>) -> String {
    run_with_options(asm, data_labels, false)
}

/// As [`run_with_data_labels`], with `-O2` known-bits peepholes enabled when
/// `known_bits_o2` is true.
pub fn run_with_options(
    asm: &str,
    data_labels: &std::collections::HashSet<String>,
    known_bits_o2: bool,
) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut guard: Option<&str> = None;
    for line in asm.lines() {
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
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
            out.push(line.to_string());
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
    let mut out = collapse_width_copies(forward_slots(out));
    if known_bits_o2 {
        out = drop_redundant_tests(out);
    }
    out.retain(|l| {
        let t = l.trim();
        t != VOLATILE_START && t != VOLATILE_END
    });
    let out = jumps(rotate(drop_redundant_zext32(
        fold_leas(copies(out)),
        data_labels,
    )));
    let mut text = out.join("\n");
    if asm.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Instructions that read or write registers their operands do not
/// name (Intel SDM vol. 2), or several at once; [`copies`] forgets what
/// it knows at each of them.
const IMPLICIT: [&str; 34] = [
    "rep", "div", "idiv", "mul", "cqto", "cltd", "cwtd", "cltq", "cwtl", "cbtw", "cmpxchg", "lock",
    "xchg", "xadd", "syscall", "cpuid", "rdtsc", "lods", "stos", "scas", "cmps", "loop", "jrcxz",
    "jecxz", "lahf", "sahf", "xlat", "enter", "leave", "ret", "fnstsw", "fstsw", "jmp", "xgetbv",
];

/// Parse a frame-pointer or stack-pointer slot `N(%rbp)` or `N(%rsp)`.
fn parse_frame_slot(op: &str) -> Option<(bool, i64)> {
    if let Some(p) = op.strip_suffix("(%rbp)") {
        let off = if p.is_empty() {
            0
        } else {
            p.parse::<i64>().ok()?
        };
        return Some((false, off));
    }
    if let Some(p) = op.strip_suffix("(%rsp)") {
        let off = if p.is_empty() {
            0
        } else {
            p.parse::<i64>().ok()?
        };
        return Some((true, off));
    }
    None
}

/// M46: block-local store-to-load forwarding for frame slots (`N(%rbp)` /
/// `N(%rsp)`). Tracks the register last stored to each frame slot within a
/// basic block and forwards it to later reads of the exact same slot (at no
/// more than the stored width), even when non-overlapping slot stores or
/// unrelated instructions lie in between (such as 16-byte `{i64,i64}` struct
/// copies). Conservatively clears on any non-frame memory store, label, call,
/// jump, `#APP`, or implicit-register instruction, and invalidates entries
/// whose register is overwritten or whose slot overlaps a new frame store.
fn forward_slots(lines: Vec<String>) -> Vec<String> {
    // (is_rsp, offset) -> (reg_idx, stored_width_bytes)
    let mut map: HashMap<(bool, i64), (usize, u32)> = HashMap::new();
    let mut out = Vec::with_capacity(lines.len());
    let mut guard: Option<&str> = None;
    for line in lines {
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            map.clear();
            out.push(line);
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            map.clear();
            out.push(line);
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            map.clear();
            out.push(line);
            continue;
        }
        if !is_instruction(&line) {
            map.clear();
            out.push(line);
            continue;
        }
        let Some((m, ops)) = split(&line) else {
            map.clear();
            out.push(line);
            continue;
        };
        if m == "jmp" && ops.len() == 1 {
            if let Some(target) = ops[0].strip_prefix('*') {
                if let Some(slot) = parse_frame_slot(target) {
                    if let Some(&(r_idx, sw)) = map.get(&slot) {
                        if sw == 8 {
                            if let Some(rname) = name(r_idx, 8) {
                                map.clear();
                                out.push(format!("\tjmp *{rname}"));
                                continue;
                            }
                        }
                    }
                }
            }
        }
        if m.starts_with("call") || m.starts_with('j') || IMPLICIT.iter().any(|p| m.starts_with(p))
        {
            map.clear();
            out.push(line);
            continue;
        }
        if moves_rsp(t) {
            map.retain(|&(is_rsp, _), _| !is_rsp);
        }
        // Check if this instruction reads a tracked frame slot as ops[0].
        let mut emitted = line.clone();
        if ops.len() == 2 {
            if let (Some(slot), Some(rw)) = (parse_frame_slot(&ops[0]), read_width(m)) {
                if let Some(&(r_idx, sw)) = map.get(&slot) {
                    if rw <= sw {
                        if let Some(rname) = name(r_idx, rw) {
                            // Drop identity movq %r, %r after forwarding.
                            if m == "movq" && ops[1] == rname {
                                continue;
                            }
                            emitted = format!("\t{m} {rname}, {}", ops[1]);
                        }
                    }
                }
            }
        }
        // Re-parse emitted to update map based on writes.
        let Some((em, eops)) = split(&emitted) else {
            map.clear();
            out.push(emitted);
            continue;
        };
        // Track frame-slot stores; clear map on any non-frame memory write.
        if eops.len() == 2 {
            if let Some(dst_slot) = parse_frame_slot(&eops[1]) {
                if let Some(sw) = store_width(em) {
                    // Invalidate overlapping frame slots with the same base.
                    map.retain(|&(is_rsp, off), &mut (_, old_w)| {
                        if is_rsp != dst_slot.0 {
                            return true;
                        }
                        let a0 = dst_slot.1;
                        let a1 = a0.saturating_add(i64::from(sw));
                        let b0 = off;
                        let b1 = b0.saturating_add(i64::from(old_w));
                        a1 <= b0 || b1 <= a0
                    });
                    if let Some((r_idx, rw)) = reg(&eops[0]) {
                        if rw == sw {
                            map.insert(dst_slot, (r_idx, sw));
                        }
                    }
                } else {
                    // Unknown store width (e.g. 16-byte movaps/movups/movdqu):
                    // conservatively invalidate all tracked slots.
                    map.clear();
                }
            } else if eops[1].contains('(') && !em.starts_with("cmp") && !em.starts_with("test") {
                // Store to an arbitrary pointer: could alias an escaped alloca.
                map.clear();
            } else if let Some((dst_r, _)) = reg(&eops[1]) {
                if !em.starts_with("cmp") && !em.starts_with("test") {
                    map.retain(|_, &mut (r, _)| r != dst_r);
                    // M47: load-to-load reuse within the basic block: if this
                    // instruction loaded a frame slot into `dst_r`, record
                    // `slot -> (dst_r, lw)` so a second read of the same slot
                    // reuses `dst_r` without hitting memory again.
                    if let Some(src_slot) = parse_frame_slot(&eops[0]) {
                        let load_w = match em {
                            "movq" => Some(8),
                            "movl" => Some(4),
                            "movzwl" => Some(2),
                            "movzbl" => Some(1),
                            _ => None,
                        };
                        if let Some(lw) = load_w {
                            map.insert(src_slot, (dst_r, lw));
                        }
                    }
                }
            } else if matches!(eops[1].as_str(), "%rbp" | "%ebp" | "%bp" | "%bpl") {
                map.retain(|&(is_rsp, _), _| is_rsp);
            }
        } else if let Some(last) = eops.last() {
            if last.contains('(') {
                map.clear();
            } else if let Some((dst_r, _)) = reg(last) {
                map.retain(|_, &mut (r, _)| r != dst_r);
            }
        }
        out.push(emitted);
    }
    out
}

/// M47: eliminate redundant narrow zero-extensions (`movzbl %r8b, %r8d`
/// after `movzbl`, `movzwl %r8w, %r8d` after `movzwl`/`movzbl`) and fold
/// dead-temp copy / width-conversion chains (`movzbl (%r14), %r8d;
/// movzbl %r8b, %r9d; movl %r9d, %eax` -> `movzbl (%r14), %eax`).
fn collapse_width_copies(lines: Vec<String>) -> Vec<String> {
    // Pass 1: drop redundant block-local self-zext (`movzbl %rb, %rd` when
    // bits 63..8 are already zero; `movzwl %rw, %rd` when bits 63..16 are 0).
    let mut pass1: Vec<String> = Vec::with_capacity(lines.len());
    let mut z8: u16 = 0;
    let mut z16: u16 = 0;
    let mut guard: Option<&str> = None;
    for line in lines {
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        }
        if !is_instruction(&line) {
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        }
        let Some((m, ops)) = split(&line) else {
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        };
        if m.starts_with("call") || m.starts_with('j') || IMPLICIT.iter().any(|p| m.starts_with(p))
        {
            z8 = 0;
            z16 = 0;
            pass1.push(line);
            continue;
        }
        if ops.len() == 2 {
            if m == "movzbl" {
                if let (Some((a, 1)), Some((b, 4))) = (reg(&ops[0]), reg(&ops[1])) {
                    if a == b && (z8 & (1 << a)) != 0 {
                        continue;
                    }
                }
            } else if m == "movzwl" {
                if let (Some((a, 2)), Some((b, 4))) = (reg(&ops[0]), reg(&ops[1])) {
                    if a == b && (z16 & (1 << a)) != 0 {
                        continue;
                    }
                }
            }
        }
        // Update z8/z16 based on destination register.
        if ops.len() == 2 && !m.starts_with("cmp") && !m.starts_with("test") {
            if let Some((dst, _)) = reg(&ops[1]) {
                let bit = 1u16 << dst;
                if m == "movzbl" || m == "movzbq" {
                    z8 |= bit;
                    z16 |= bit;
                } else if m == "movzwl" || m == "movzwq" {
                    z8 &= !bit;
                    z16 |= bit;
                } else if m == "xorl" && ops[0] == ops[1] {
                    z8 |= bit;
                    z16 |= bit;
                } else if m == "andl" {
                    if let Some(imm) = ops[0].strip_prefix('$').and_then(|s| s.parse::<i64>().ok())
                    {
                        if (0..=255).contains(&imm) {
                            z8 |= bit;
                            z16 |= bit;
                        } else if (0..=65535).contains(&imm) {
                            z8 &= !bit;
                            z16 |= bit;
                        } else {
                            z8 &= !bit;
                            z16 &= !bit;
                        }
                    } else {
                        z8 &= !bit;
                        z16 &= !bit;
                    }
                } else if m == "movl" || m == "movq" {
                    if let Some((src, sw)) = reg(&ops[0]) {
                        if sw >= 4 {
                            if (z8 & (1 << src)) != 0 {
                                z8 |= bit;
                            } else {
                                z8 &= !bit;
                            }
                            if (z16 & (1 << src)) != 0 {
                                z16 |= bit;
                            } else {
                                z16 &= !bit;
                            }
                        } else {
                            z8 &= !bit;
                            z16 &= !bit;
                        }
                    } else {
                        z8 &= !bit;
                        z16 &= !bit;
                    }
                } else {
                    z8 &= !bit;
                    z16 &= !bit;
                }
            }
        } else if let Some(last) = ops.last() {
            if let Some((dst, _)) = reg(last) {
                z8 &= !(1u16 << dst);
                z16 &= !(1u16 << dst);
            }
        }
        pass1.push(line);
    }

    // Pass 2: fold dead-temp flagless load/move/lea -> compatible copy/zext.
    let mut out: Vec<String> = Vec::with_capacity(pass1.len());
    let mut guard2: Option<&str> = None;
    let mut i = 0;
    while i < pass1.len() {
        let t = pass1[i].trim();
        if let Some(end) = guard2 {
            if t == end {
                guard2 = None;
            }
            out.push(pass1[i].clone());
            i += 1;
            continue;
        }
        if t == "#APP" {
            guard2 = Some("#NO_APP");
            out.push(pass1[i].clone());
            i += 1;
            continue;
        }
        if t == VOLATILE_START {
            guard2 = Some(VOLATILE_END);
            out.push(pass1[i].clone());
            i += 1;
            continue;
        }
        let mut cur = pass1[i].clone();
        while i + 1 < pass1.len() {
            let nt = pass1[i + 1].trim();
            if nt == "#APP" || nt == VOLATILE_START || !is_instruction(&pass1[i + 1]) {
                break;
            }
            if let Some(folded) = try_fold_copy_pair(&cur, &pass1[i + 1], &pass1, i + 2) {
                cur = folded;
                i += 1;
            } else {
                break;
            }
        }
        out.push(cur);
        i += 1;
    }
    out
}

fn try_fold_copy_pair(first: &str, second: &str, lines: &[String], after: usize) -> Option<String> {
    let (m1, ops1) = split(first)?;
    let (m2, ops2) = split(second)?;
    if ops1.len() != 2 || ops2.len() != 2 {
        return None;
    }
    let (ra, wa) = reg(&ops1[1])?;
    let (s2, ws2) = reg(&ops2[0])?;
    let (rb, wb) = reg(&ops2[1])?;
    if s2 != ra {
        return None;
    }
    // Verify the second instruction is a compatible register copy / no-op zext
    // that preserves the exact 64-bit value written by the first instruction.
    let (ok, dst_width) = match (m1, wa, m2, ws2, wb) {
        ("movzbl", 4, "movzbl", 1, 4)
        | ("movzbl", 4, "movzwl", 2, 4)
        | ("movzbl", 4, "movl", 4, 4)
        | ("movzbl", 4, "movq", 8, 8) => (true, 4u32),
        ("movzwl", 4, "movzwl", 2, 4)
        | ("movzwl", 4, "movl", 4, 4)
        | ("movzwl", 4, "movq", 8, 8) => (true, 4u32),
        ("movl" | "movsbl" | "movswl", 4, "movl", 4, 4)
        | ("movl" | "movsbl" | "movswl", 4, "movq", 8, 8) => (true, 4u32),
        ("movq" | "leaq" | "movslq", 8, "movq", 8, 8) => (true, 8u32),
        _ => (false, 0),
    };
    if !ok {
        return None;
    }
    if ra != rb && !reg_dead_after(lines, after, ra) {
        return None;
    }
    let dst_name = name(rb, dst_width)?;
    Some(format!("\t{m1} {}, {dst_name}", ops1[0]))
}

/// M46: drop redundant `movl %eR, %eR` zero-extensions when bits 63..32 of
/// register `%r` are already known to be zero on every path reaching the
/// instruction — including across unreferenced fall-through labels (such as
/// DOOM `DG_DrawFrame`) and merge labels whose predecessors all wrote `%eR`.
fn drop_redundant_zext32(
    lines: Vec<String>,
    data_labels: &std::collections::HashSet<String>,
) -> Vec<String> {
    // 1. Collect address-taken labels (mentioned outside direct jumps).
    let mut addr_taken: std::collections::HashSet<&str> = std::collections::HashSet::new();
    // Labels stored in global initializers are outside this function's
    // text, so they are supplied by the caller.
    for line in &lines {
        if let Some(lbl) = line.strip_suffix(':').filter(|_| is_label(line)) {
            if data_labels.contains(lbl) {
                addr_taken.insert(lbl);
            }
        }
    }
    let mut in_asm = false;
    for line in &lines {
        let t = line.trim();
        if t == "#APP" {
            in_asm = true;
            continue;
        }
        if t == "#NO_APP" {
            in_asm = false;
            continue;
        }
        if in_asm || is_label(line) {
            continue;
        }
        if jmp(line).is_some() || jcc(line).is_some() {
            continue;
        }
        // Any .L... token in a non-jump line (e.g. leaq .LBB0_1(%rip), .quad .LBB0_1)
        let mut rest = t;
        while let Some(pos) = rest.find(".L") {
            let sub = &rest[pos..];
            let end = sub
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(sub.len());
            addr_taken.insert(&sub[..end]);
            rest = &sub[end..];
        }
    }

    // 2. Track per-label incoming z32 masks (bit r set => bits 63..32 of REGS[r] are 0).
    // Two passes: pass 1 computes z32_out for every edge into every label; pass 2 drops
    // redundant `movl %eR, %eR`.
    const CALLER_SAVED_MASK: u16 = (1 << 0)
        | (1 << 1)
        | (1 << 2)
        | (1 << 4)
        | (1 << 5)
        | (1 << 6)
        | (1 << 7)
        | (1 << 8)
        | (1 << 9);

    let step = |line: &str, mask: &mut u16| {
        let Some((m, ops)) = split(line) else {
            *mask = 0;
            return;
        };
        if m.starts_with("call") {
            *mask &= !CALLER_SAVED_MASK;
            return;
        }
        if IMPLICIT.iter().any(|p| m.starts_with(p)) {
            *mask = 0;
            return;
        }
        if m.starts_with('j')
            || m.starts_with("cmp")
            || m.starts_with("test")
            || m.starts_with("ucomis")
            || m.starts_with("comis")
        {
            return;
        }
        if let Some(last) = ops.last() {
            if let Some((r, w)) = reg(last) {
                let writes32 = w == 4
                    && matches!(
                        m,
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
                if writes32 {
                    *mask |= 1 << r;
                } else {
                    *mask &= !(1 << r);
                }
            }
        }
    };

    let mut label_in: HashMap<&str, u16> = HashMap::new();
    let mut cur: u16;
    let mut converged = false;
    for _ in 0..16 {
        let mut changed = false;
        cur = 0;
        let mut falls_through = false;
        in_asm = false;
        for line in &lines {
            let t = line.trim();
            if t == "#APP" {
                in_asm = true;
                cur = 0;
                falls_through = false;
                continue;
            }
            if t == "#NO_APP" {
                in_asm = false;
                cur = 0;
                falls_through = true;
                continue;
            }
            if in_asm {
                continue;
            }
            if let Some(lbl) = line.strip_suffix(':').filter(|_| is_label(line)) {
                if addr_taken.contains(lbl) {
                    if label_in.insert(lbl, 0) != Some(0) {
                        changed = true;
                    }
                } else if falls_through {
                    let prev = label_in.get(lbl).copied();
                    let next = prev.map_or(cur, |m| m & cur);
                    if prev != Some(next) {
                        label_in.insert(lbl, next);
                        changed = true;
                    }
                }
                cur = label_in.get(lbl).copied().unwrap_or(0);
                falls_through = true;
                continue;
            }
            if !is_instruction(line) {
                cur = 0;
                continue;
            }
            if let Some(to) = jmp(line) {
                let prev = label_in.get(to).copied();
                let next = prev.map_or(cur, |m| m & cur);
                if prev != Some(next) {
                    label_in.insert(to, next);
                    changed = true;
                }
                cur = 0;
                falls_through = false;
                continue;
            }
            if let Some((_, to)) = jcc(line) {
                let prev = label_in.get(to).copied();
                let next = prev.map_or(cur, |m| m & cur);
                if prev != Some(next) {
                    label_in.insert(to, next);
                    changed = true;
                }
                falls_through = true;
                continue;
            }
            if t.starts_with("jmp *") || t == "ret" || t == "ud2" {
                cur = 0;
                falls_through = false;
                continue;
            }
            step(line, &mut cur);
            falls_through = true;
        }
        if !changed {
            converged = true;
            break;
        }
    }
    if !converged {
        return lines;
    }

    // Pass 2: drop movl %eR, %eR whenever bit r is set in cur.
    let mut out = Vec::with_capacity(lines.len());
    cur = 0;
    in_asm = false;
    for line in &lines {
        let t = line.trim();
        if t == "#APP" {
            in_asm = true;
            cur = 0;
            out.push(line.clone());
            continue;
        }
        if t == "#NO_APP" {
            in_asm = false;
            cur = 0;
            out.push(line.clone());
            continue;
        }
        if in_asm {
            out.push(line.clone());
            continue;
        }
        if let Some(lbl) = line.strip_suffix(':').filter(|_| is_label(line)) {
            cur = if addr_taken.contains(lbl) {
                0
            } else {
                label_in.get(lbl).copied().unwrap_or(0)
            };
            out.push(line.clone());
            continue;
        }
        if !is_instruction(line) {
            cur = 0;
            out.push(line.clone());
            continue;
        }
        if let Some((m, ops)) = split(line) {
            if m == "movl" && ops.len() == 2 && ops[0] == ops[1] {
                if let Some((r, 4)) = reg(&ops[0]) {
                    if (cur & (1 << r)) != 0 {
                        continue;
                    }
                }
            }
        }
        if jmp(line).is_some() || t.starts_with("jmp *") || t == "ret" || t == "ud2" {
            cur = 0;
        } else {
            step(line, &mut cur);
        }
        out.push(line.clone());
    }
    out
}

/// M46: fold a single-use `leaq ADDR, %r` into an immediately following
/// memory instruction that reads or writes `disp2(%r)` (or `jmp *disp2(%r)`)
/// when `%r` is provably dead after that instruction (overwritten in full by
/// the instruction itself, or overwritten before any read in the same basic
/// block). Handles `sym(%rip)`, SIB addresses, and scale-16 `lea` pairs.
fn fold_leas(mut lines: Vec<String>) -> Vec<String> {
    for _ in 0..2 {
        let mut out: Vec<String> = Vec::with_capacity(lines.len());
        let mut changed = false;
        let mut in_asm = false;
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim();
            if t == "#APP" {
                in_asm = true;
            }
            if !in_asm
                && i + 1 < lines.len()
                && is_instruction(&lines[i])
                && is_instruction(&lines[i + 1])
            {
                if let Some(rewritten) = try_fold_lea_pair(&lines, i) {
                    out.push(rewritten);
                    i += 2;
                    changed = true;
                    continue;
                }
            }
            if t == "#NO_APP" {
                in_asm = false;
            }
            out.push(lines[i].clone());
            i += 1;
        }
        lines = out;
        if !changed {
            break;
        }
    }
    lines
}

#[derive(Clone)]
enum LeaAddr {
    Rip { sym: String, disp: i64 },
    Sib { disp: i64, inside: String },
}

fn parse_lea_addr(op: &str) -> Option<LeaAddr> {
    let open = op.find('(')?;
    if !op.ends_with(')') {
        return None;
    }
    let prefix = &op[..open];
    let inside = &op[open + 1..op.len() - 1];
    if inside == "%rip" {
        if prefix.is_empty() || prefix.contains('@') {
            return None;
        }
        // Split optional +N or -N displacement from symbol name.
        if let Some(pos) = prefix.rfind(['+', '-']) {
            if pos > 0 {
                if let Ok(d) = prefix[pos..].parse::<i64>() {
                    return Some(LeaAddr::Rip {
                        sym: prefix[..pos].to_string(),
                        disp: d,
                    });
                }
            }
        }
        return Some(LeaAddr::Rip {
            sym: prefix.to_string(),
            disp: 0,
        });
    }
    let disp = if prefix.is_empty() {
        0
    } else {
        prefix.parse::<i64>().ok()?
    };
    Some(LeaAddr::Sib {
        disp,
        inside: inside.to_string(),
    })
}

fn format_lea_addr(addr: &LeaAddr, extra: i64) -> Option<String> {
    match addr {
        LeaAddr::Rip { sym, disp } => {
            let total = disp.checked_add(extra)?;
            i32::try_from(total).ok()?;
            Some(match total.cmp(&0) {
                std::cmp::Ordering::Equal => format!("{sym}(%rip)"),
                std::cmp::Ordering::Greater => format!("{sym}+{total}(%rip)"),
                std::cmp::Ordering::Less => format!("{sym}{total}(%rip)"),
            })
        }
        LeaAddr::Sib { disp, inside } => {
            let total = disp.checked_add(extra)?;
            i32::try_from(total).ok()?;
            if total == 0 {
                Some(format!("({inside})"))
            } else {
                Some(format!("{total}({inside})"))
            }
        }
    }
}

/// Parse `disp(%r)` (no index register) for register index `r_idx`.
fn parse_base_mem(op: &str, r_idx: usize) -> Option<i64> {
    let r64 = REGS[r_idx][3];
    let suffix = format!("({r64})");
    let prefix = op.strip_suffix(&suffix)?;
    if prefix.is_empty() {
        Some(0)
    } else {
        prefix.parse::<i64>().ok()
    }
}

fn mentions_reg(text: &str, r_idx: usize) -> bool {
    REGS[r_idx].iter().any(|n| {
        text.match_indices(n).any(|(pos, _)| {
            let end = pos + n.len();
            !text[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

fn is_pure_full_write(m: &str, ops: &[String], r_idx: usize) -> bool {
    if ops.len() != 2 {
        return false;
    }
    let writes_full = matches!(
        m,
        "movq"
            | "movl"
            | "leaq"
            | "leal"
            | "movzbl"
            | "movzbq"
            | "movzwl"
            | "movzwq"
            | "movsbl"
            | "movsbq"
            | "movswl"
            | "movswq"
            | "movslq"
            | "movabsq"
    );
    if !writes_full {
        // xorl %eR, %eR also overwrites all 64 bits without depending on prior value.
        if m == "xorl" && ops[0] == ops[1] && reg(&ops[0]) == Some((r_idx, 4)) {
            return true;
        }
        return false;
    }
    let dest_is_full = matches!(reg(&ops[1]), Some((r, 4 | 8)) if r == r_idx);
    dest_is_full && !mentions_reg(&ops[0], r_idx)
}

fn reg_dead_after(lines: &[String], start: usize, r_idx: usize) -> bool {
    for line in &lines[start..] {
        let t = line.trim();
        if t == "#APP" || !is_instruction(line) {
            return false;
        }
        let Some((m, ops)) = split(line) else {
            return false;
        };
        if m.starts_with("call") || m.starts_with('j') || IMPLICIT.iter().any(|p| m.starts_with(p))
        {
            return false;
        }
        if is_pure_full_write(m, &ops, r_idx) {
            return true;
        }
        if ops.iter().any(|op| mentions_reg(op, r_idx)) {
            return false;
        }
    }
    false
}

fn try_fold_lea_pair(lines: &[String], i: usize) -> Option<String> {
    let (m1, ops1) = split(&lines[i])?;
    if m1 != "leaq" || ops1.len() != 2 {
        return None;
    }
    let (r_idx, 8) = reg(&ops1[1])? else {
        return None;
    };
    let addr = parse_lea_addr(&ops1[0])?;
    let (m2, ops2) = split(&lines[i + 1])?;

    // Indirect jump: leaq ADDR, %r ; jmp *disp(%r) -> jmp *ADDR+disp
    // (only when %r is dead; jmp ends the block so we only fold if %r is not live,
    //  or wait: for jmp *(%r), we only fold if %r is not read at target — conservative: skip jmp here,
    //  BIR-level fuse_load_indirectbr handles jmp *MEM soundly!)

    if ops2.len() != 2 {
        return None;
    }
    let allowed = matches!(
        m2,
        "movb"
            | "movw"
            | "movl"
            | "movq"
            | "movzbl"
            | "movzbq"
            | "movzbw"
            | "movzwl"
            | "movzwq"
            | "movsbl"
            | "movsbq"
            | "movsbw"
            | "movswl"
            | "movswq"
            | "movslq"
            | "cmpb"
            | "cmpw"
            | "cmpl"
            | "cmpq"
            | "testb"
            | "testw"
            | "testl"
            | "testq"
            | "addb"
            | "addw"
            | "addl"
            | "addq"
            | "subb"
            | "subw"
            | "subl"
            | "subq"
            | "andb"
            | "andw"
            | "andl"
            | "andq"
            | "orb"
            | "orw"
            | "orl"
            | "orq"
            | "xorb"
            | "xorw"
            | "xorl"
            | "xorq"
            | "movss"
            | "movsd"
            | "addss"
            | "addsd"
            | "subss"
            | "subsd"
            | "mulss"
            | "mulsd"
            | "divss"
            | "divsd"
            | "ucomiss"
            | "ucomisd"
            | "leaq"
    );
    if !allowed {
        return None;
    }
    let m0 = parse_base_mem(&ops2[0], r_idx);
    let m1_base = parse_base_mem(&ops2[1], r_idx);
    let (mem_idx, disp2) = match (m0, m1_base) {
        (Some(d), None) => (0usize, d),
        (None, Some(d)) => (1usize, d),
        _ => return None,
    };
    let other_idx = 1 - mem_idx;
    let pure_load_overwrites_r = mem_idx == 0
        && matches!(
            m2,
            "movq"
                | "movl"
                | "leaq"
                | "movzbl"
                | "movzbq"
                | "movzwl"
                | "movzwq"
                | "movsbl"
                | "movsbq"
                | "movswl"
                | "movswq"
                | "movslq"
        )
        && matches!(reg(&ops2[1]), Some((r, 4 | 8)) if r == r_idx);

    if !pure_load_overwrites_r {
        if mentions_reg(&ops2[other_idx], r_idx) {
            return None;
        }
        if !reg_dead_after(lines, i + 2, r_idx) {
            return None;
        }
    }
    let new_mem = format_lea_addr(&addr, disp2)?;
    if mem_idx == 0 {
        Some(format!("\t{m2} {new_mem}, {}", ops2[1]))
    } else {
        Some(format!("\t{m2} {}, {new_mem}", ops2[0]))
    }
}

/// M23: block-local copy propagation of 64-bit register-to-register
/// moves. Within a run of instructions with no label in it, `movq %a,
/// %b` makes `%b` hold the same value as `%a` until either is written
/// again; a later `movq %a, %b` (or `movq %b, %a`) while that holds is
/// dropped. This removes, for example, the copy of a parameter back into
/// its argument register for a call after it was saved in a callee-saved
/// register. Any label, directive, inline asm, or instruction with
/// implicit register effects ([`IMPLICIT`]) forgets everything; a `call`
/// forgets the caller-saved registers (psABI 3.2.1); every other
/// instruction is assumed to write only its last operand, which is what
/// AT&T syntax puts the destination in (GNU `as` manual, "AT&T Syntax
/// versus Intel Syntax").
fn copies(lines: Vec<String>) -> Vec<String> {
    const CALLER_SAVED: [usize; 9] = [0, 1, 2, 4, 5, 6, 7, 8, 9];
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    // class[r]: registers with the same class hold the same 64 bits.
    let mut class = [0u32; 14];
    let mut next = 0u32;
    fn fresh(class: &mut [u32; 14], r: usize, next: &mut u32) {
        *next += 1;
        class[r] = *next;
    }
    fn forget(class: &mut [u32; 14], next: &mut u32) {
        for c in class.iter_mut() {
            *next += 1;
            *c = *next;
        }
    }
    forget(&mut class, &mut next);
    // The entry block's label (`.LBB<n>_0`) is reached only by falling
    // through from the prologue: the entry block has no predecessors and
    // its address cannot be taken (LLVM Language Reference, "Functions"
    // and "Addresses of Basic Blocks"). Unless something in the function
    // names it after all, it does not end what is known.
    let entry = lines.iter().find_map(|l| {
        let name = l.strip_suffix(':')?;
        let n = name.strip_prefix(".LBB")?.strip_suffix("_0")?;
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| name.to_string())
    });
    let entry = entry.filter(|name| {
        !lines
            .iter()
            .any(|l| !l.ends_with(':') && l.contains(name.as_str()))
    });
    let mut in_asm = false;
    for line in lines {
        let t = line.trim();
        if t == "#APP" {
            in_asm = true;
        }
        if !in_asm
            && entry
                .as_deref()
                .is_some_and(|e| line.strip_suffix(':') == Some(e))
        {
            out.push(line);
            continue;
        }
        if in_asm || !is_instruction(&line) {
            if t == "#NO_APP" {
                in_asm = false;
            }
            forget(&mut class, &mut next);
            out.push(line);
            continue;
        }
        let Some((m, ops)) = split(&line) else {
            forget(&mut class, &mut next);
            out.push(line);
            continue;
        };
        if m == "movq" && ops.len() == 2 {
            if let (Some((a, 8)), Some((b, 8))) = (reg(&ops[0]), reg(&ops[1])) {
                if class[a] == class[b] {
                    continue;
                }
                class[b] = class[a];
                out.push(line);
                continue;
            }
        }
        if m.starts_with("call") {
            for r in CALLER_SAVED {
                fresh(&mut class, r, &mut next);
            }
        } else if IMPLICIT.iter().any(|p| m.starts_with(p))
            || (m.starts_with("movs") && ops.is_empty())
            || (m.starts_with("imul") && ops.len() < 2)
        {
            forget(&mut class, &mut next);
        } else if let Some(last) = ops.last() {
            match reg(last) {
                Some((r, _)) => fresh(&mut class, r, &mut next),
                None if last.starts_with('%')
                    && !["%xmm", "%ymm", "%st", "%mm", "%rsp", "%esp", "%rbp", "%ebp"]
                        .iter()
                        .any(|p| last.starts_with(p)) =>
                {
                    // %ah and the like: be safe.
                    forget(&mut class, &mut next);
                }
                None => {}
            }
        }
        out.push(line);
    }
    out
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

/// The most instructions before the compare that [`rotate`] copies.
const ROTATE_MAX: usize = 4;

/// How a block that [`rotate`] may copy ends.
enum Tail<'a> {
    /// Only `jmp L`: jumps to the block go to `L` instead.
    Jump(&'a str),
    /// Lines `start..end`: a few instructions, a compare and one or two
    /// `jcc`s; then `jmp L` or a fall-through into the block labelled `L`.
    Test(usize, usize, &'a str),
    /// Only `jmp *OPERAND` at this line (M24: the shared computed-goto
    /// dispatch block, [`super::opt::dispatch`]): a `jmp` to the block
    /// becomes a copy of that jump.
    Indirect(usize),
}

/// The block that starts at label line `at`, if [`rotate`] can use it.
fn tail_of<'a>(
    lines: &'a [String],
    at: usize,
    labels: &HashMap<&'a str, usize>,
) -> Option<Tail<'a>> {
    let mut i = at + 1;
    while lines.get(i).is_some_and(|l| is_label(l)) {
        i += 1;
    }
    let start = i;
    loop {
        let line = lines.get(i)?;
        if !is_instruction(line) {
            return None;
        }
        if let Some(to) = jmp(line) {
            return (i == start).then_some(Tail::Jump(to));
        }
        if jcc(line).is_some() {
            break;
        }
        let t = line.trim();
        if i == start && t.starts_with("jmp *") && !t.contains("%rsp") {
            return Some(Tail::Indirect(i));
        }
        let op = t.split_whitespace().next().unwrap_or("");
        if i - start == ROTATE_MAX + 1
            || moves_rsp(t)
            || op.starts_with('j')
            || matches!(
                op,
                "call" | "callq" | "ret" | "leave" | "pushq" | "popq" | "syscall"
            )
        {
            return None;
        }
        i += 1;
    }
    // The flags the jumps read must come from the copied block itself.
    if i == start {
        return None;
    }
    let last = lines[i - 1].trim();
    if !["cmp", "test", "ucomis", "comis"]
        .iter()
        .any(|p| last.starts_with(p))
    {
        return None;
    }
    let first_jump = i;
    while lines.get(i).is_some_and(|l| jcc(l).is_some()) {
        i += 1;
    }
    if i - first_jump > 2 {
        return None;
    }
    let next = lines.get(i)?;
    if let Some(to) = jmp(next) {
        return Some(Tail::Test(start, i, to));
    }
    let label = next
        .strip_suffix(':')
        .filter(|l| is_label(next) && labels.contains_key(*l))?;
    Some(Tail::Test(start, i, label))
}

/// Whether an instruction writes `%rsp`. A block that only addresses
/// memory from `%rsp` (a frame without a frame pointer, M25) can be
/// copied: `%rsp` is the same at every block boundary.
fn moves_rsp(t: &str) -> bool {
    let op = t.split_whitespace().next().unwrap_or("");
    op.starts_with("push")
        || op.starts_with("pop")
        || t.ends_with("%rsp")
        || t.ends_with("%esp")
        || t.ends_with("%sp")
        || t.ends_with("%spl")
}

fn is_label(line: &str) -> bool {
    line.starts_with(".L") && line.ends_with(':') && !line.contains(' ')
}

/// Where a jump to `to` ends up after jump-only blocks, a bounded number
/// of hops (a cycle of them is an empty infinite loop, left alone).
fn resolve_jump<'a>(tails: &HashMap<&'a str, Tail<'a>>, mut to: &'a str) -> &'a str {
    for _ in 0..8 {
        match tails.get(to) {
            Some(Tail::Jump(next)) if *next != to => to = next,
            _ => break,
        }
    }
    to
}

/// M20: loop rotation and jump threading on the emitted text. A `jmp` to
/// a block of at most [`ROTATE_MAX`] instructions that ends in a compare
/// and conditional jumps becomes a copy of that block when that saves a
/// jump: a loop's latch then tests the condition itself and branches back
/// to the body, so each iteration runs one jump fewer, and [`jumps`]
/// turns the copied `jcc L1; jmp L2; L1:` into one inverted `jcc`. A jump
/// to a block that only jumps on goes straight to the final target. The
/// copy is the same instructions with the same registers, run in the
/// same state, so it computes what the original would; it holds no
/// label, call or stack adjustment, and inline asm is never copied or
/// rewritten.
fn rotate(lines: Vec<String>) -> Vec<String> {
    let mut edits: Vec<(usize, Vec<String>)> = Vec::new();
    {
        let mut labels: HashMap<&str, usize> = HashMap::new();
        let mut in_asm = false;
        for (i, line) in lines.iter().enumerate() {
            match line.trim() {
                "#APP" => in_asm = true,
                "#NO_APP" => in_asm = false,
                _ => {}
            }
            if !in_asm && is_label(line) {
                labels.insert(&line[..line.len() - 1], i);
            }
        }
        let mut tails: HashMap<&str, Tail> = HashMap::new();
        for (name, &at) in &labels {
            if let Some(tail) = tail_of(&lines, at, &labels) {
                tails.insert(name, tail);
            }
        }
        if tails.is_empty() {
            return lines;
        }
        let resolve = |to: &'_ str| -> String { resolve_jump(&tails, to).to_string() };
        let mut in_asm = false;
        for (i, line) in lines.iter().enumerate() {
            match line.trim() {
                "#APP" => in_asm = true,
                "#NO_APP" => in_asm = false,
                _ => {}
            }
            if in_asm {
                continue;
            }
            let after = lines.get(i + 1).and_then(|l| l.strip_suffix(':'));
            if let Some((cc, to)) = jcc(line) {
                let new = resolve_jump(&tails, to);
                if new != to {
                    edits.push((i, vec![format!("\tj{cc} {new}")]));
                }
                continue;
            }
            let Some(to) = jmp(line) else { continue };
            // A jump to the next label is dropped by [`jumps`]; keep it
            // pointing there rather than at where that block jumps.
            if after == Some(to) {
                continue;
            }
            let to = resolve_jump(&tails, to);
            let falls = after == Some(to);
            // `jcc X; jmp L; X:` already becomes one inverted jump.
            let absorbed = i > 0
                && jcc(&lines[i - 1]).is_some_and(|(_, x)| Some(resolve_jump(&tails, x)) == after);
            let mut copy = None;
            if let (false, Some(Tail::Indirect(at))) = (falls, tails.get(to)) {
                copy = Some(vec![lines[*at].clone()]);
            }
            if let (false, false, Some(Tail::Test(start, end, next))) =
                (falls, absorbed, tails.get(to))
            {
                let conds: Vec<&str> = lines[*start..*end]
                    .iter()
                    .filter_map(|b| jcc(b).map(|(_, l)| resolve_jump(&tails, l)))
                    .collect();
                let gains = after.is_some_and(|a| {
                    resolve_jump(&tails, next) == a || (conds.len() == 1 && conds[0] == a)
                });
                if gains {
                    let mut body: Vec<String> = lines[*start..*end]
                        .iter()
                        .map(|b| match jcc(b) {
                            Some((cc, l)) => format!("\tj{cc} {}", resolve(l)),
                            None => b.clone(),
                        })
                        .collect();
                    body.push(format!("\tjmp {}", resolve(next)));
                    copy = Some(body);
                } else if conds.len() == 1 && labels.get(to).is_some_and(|&at| at < i) {
                    // M25: a loop's back edge to its test, where neither
                    // way out of the test is the block after the jump:
                    // copy the test with its condition inverted, so the
                    // loop branches back to the body and only leaving it
                    // runs the `jmp`.
                    let mut body = Vec::new();
                    for b in &lines[*start..*end] {
                        match jcc(b) {
                            Some((cc, l)) => match invert(cc) {
                                Some(inv) => {
                                    body.push(format!("\tj{inv} {}", resolve(next)));
                                    body.push(format!("\tjmp {}", resolve(l)));
                                }
                                None => {
                                    body.clear();
                                    break;
                                }
                            },
                            None => body.push(b.clone()),
                        }
                    }
                    if !body.is_empty() {
                        copy = Some(body);
                    }
                }
            }
            match copy {
                Some(body) => edits.push((i, body)),
                None if to != jmp(line).unwrap_or(to) => {
                    edits.push((i, vec![format!("\tjmp {to}")]))
                }
                None => {}
            }
        }
    }
    if edits.is_empty() {
        return lines;
    }
    let mut out = Vec::with_capacity(lines.len() + 4 * edits.len());
    let mut next_edit = edits.into_iter().peekable();
    for (i, line) in lines.into_iter().enumerate() {
        if next_edit.peek().is_some_and(|(at, _)| *at == i) {
            out.extend(next_edit.next().expect("peeked").1);
        } else {
            out.push(line);
        }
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

/// M51 (`-O2`, `known_bits_o2`): drop `test{s} %r, %r` immediately after
/// `and{s}`/`or{s}`/`xor{s} X, %r` of the same width and destination register.
/// Per Intel SDM Vol. 2, `AND`/`OR`/`XOR` clear CF and OF and set SF, ZF, PF
/// from the result identically to `TEST %r, %r`.
fn drop_redundant_tests(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut guard: Option<&str> = None;
    for line in lines {
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            out.push(line);
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            out.push(line);
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            out.push(line);
            continue;
        }
        if is_instruction(&line) {
            if let Some(prev) = out.last().filter(|l| is_instruction(l)) {
                if is_redundant_test_after_logic(prev, &line) {
                    continue;
                }
            }
        }
        out.push(line);
    }
    out
}

fn is_redundant_test_after_logic(prev: &str, cur: &str) -> bool {
    let (Some((pm, pops)), Some((cm, cops))) = (split(prev), split(cur)) else {
        return false;
    };
    if pops.len() != 2 || cops.len() != 2 {
        return false;
    }
    let test_suffix = match cm {
        "testb" => "b",
        "testw" => "w",
        "testl" => "l",
        "testq" => "q",
        _ => return false,
    };
    if cops[0] != cops[1] {
        return false;
    }
    let Some((tr, tw)) = reg(&cops[0]) else {
        return false;
    };
    let logic_suffix = match pm {
        "andb" | "orb" | "xorb" => "b",
        "andw" | "orw" | "xorw" => "w",
        "andl" | "orl" | "xorl" => "l",
        "andq" | "orq" | "xorq" => "q",
        _ => return false,
    };
    if logic_suffix != test_suffix {
        return false;
    }
    reg(&pops[1]).is_some_and(|(pr, pw)| pr == tr && pw == tw)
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

/// `N(%rbp)` or `N(%rsp)`.
fn is_slot(op: &str) -> bool {
    // M25: a function without a frame pointer has its slots at `N(%rsp)`.
    let n = op
        .strip_suffix("(%rbp)")
        .or_else(|| op.strip_suffix("(%rsp)"));
    n.is_some_and(|n| {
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
    fn m46_forward_slots_across_intervening_stores() {
        // 16-byte {i64, i64} store pair followed by reload pair (non-adjacent!)
        let src = "\tmovq %rax, -16(%rbp)\n\tmovq %rdx, -8(%rbp)\n\tmovq -16(%rbp), %rcx\n\tmovq -8(%rbp), %rsi\n";
        assert_eq!(
            run(src),
            "\tmovq %rax, -16(%rbp)\n\tmovq %rdx, -8(%rbp)\n\tmovq %rax, %rcx\n\tmovq %rdx, %rsi\n"
        );
        // Arbitrary pointer store invalidates forwarding
        let src = "\tmovq %rax, -16(%rbp)\n\tmovq %rcx, (%rdi)\n\tmovq -16(%rbp), %rdx\n";
        assert_eq!(run(src), src);
    }

    #[test]
    fn m46_drop_redundant_zext32_across_labels() {
        // Fall-through label between 32-bit load and movl %r9d, %r9d (DOOM DG_DrawFrame)
        let src = "\tmovl (%r9,%r8,4), %r9d\n.LBB254_15:\n\tmovl %r9d, %r9d\n\tret\n";
        assert_eq!(run(src), "\tmovl (%r9,%r8,4), %r9d\n.LBB254_15:\n\tret\n");
        // Merge label where one branch wrote 64-bit %r9 must KEEP movl %r9d, %r9d
        let src = "\tmovq (%rdi), %r9\n\tjmp .L1\n.L0:\n\tmovl (%rsi), %r9d\n.L1:\n\tmovl %r9d, %r9d\n\tret\n";
        assert!(run(src).contains("\tmovl %r9d, %r9d\n"), "{}", run(src));
    }

    #[test]
    fn m46_fold_leas_into_memory_operands() {
        // rip-relative lea folded into load that overwrites the temp register
        let src = "\tleaq g_var(%rip), %rax\n\tmovl (%rax), %eax\n";
        assert_eq!(run(src), "\tmovl g_var(%rip), %eax\n");
        // scale-16 second lea folded into load with displacement
        let src = "\tleaq (%rbx,%rcx,8), %rcx\n\tmovq 8(%rcx), %rcx\n";
        assert_eq!(run(src), "\tmovq 8(%rbx,%rcx,8), %rcx\n");
        // lea folded into cmp when register is overwritten next
        let src = "\tleaq 16(%rdi,%rsi,4), %rax\n\tcmpl $0, (%rax)\n\tmovq %rdx, %rax\n";
        assert_eq!(run(src), "\tcmpl $0, 16(%rdi,%rsi,4)\n\tmovq %rdx, %rax\n");
        // live register is NOT folded
        let src = "\tleaq 8(%rdi), %rax\n\tmovl (%rax), %ecx\n\taddq %rax, %rdx\n";
        assert_eq!(run(src), src);
        // GOTPCREL is NOT folded
        let src = "\tleaq ext@GOTPCREL(%rip), %rax\n\tmovq (%rax), %rax\n";
        assert_eq!(run(src), src);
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
    fn a_jump_to_a_shared_indirect_jump_takes_a_copy() {
        // M24: a `jmp` to a block that is only `jmp *REG` (the shared
        // computed-goto dispatch) becomes that indirect jump, so each
        // handler again ends in its own one (Ertl and Gregg, JILP 2003).
        let src =
            ".LBB0_1:\n\tjmp *%rax\n.LBB0_2:\n\taddl $1, %ebx\n\tjmp .LBB0_1\n.LBB0_3:\n\tret\n";
        let out = run(src);
        assert_eq!(out.matches("jmp *%rax").count(), 2, "{out}");
        assert!(!out.contains("jmp .LBB0_1"), "{out}");
        // A jump through the stack pointer is left alone.
        let src =
            ".LBB0_1:\n\tjmp *(%rsp)\n.LBB0_2:\n\taddl $1, %ebx\n\tjmp .LBB0_1\n.LBB0_3:\n\tret\n";
        assert_eq!(run(src), src);
    }

    #[test]
    fn a_loop_latch_gets_a_copy_of_the_header_test() {
        // M20 loop rotation: the latch's `jmp` to the header becomes the
        // header's compare and a conditional jump back into the body.
        let src = ".LBB0_1:\n\tcmpl %esi, %ebx\n\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tjmp .LBB0_1\n.LBB0_3:\n\tret\n";
        assert_eq!(
            run(src),
            ".LBB0_1:\n\tcmpl %esi, %ebx\n\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tcmpl %esi, %ebx\n\tjl .LBB0_2\n.LBB0_3:\n\tret\n"
        );
        // M25: when neither way out of the test follows the latch, the
        // copy branches back with the inverted condition and only the
        // loop's exit runs a `jmp`.
        let src = ".LBB0_1:\n\tcmpl %esi, %ebx\n\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tjmp .LBB0_1\n.LBB0_5:\n\tret\n.LBB0_3:\n\tret\n";
        assert_eq!(
            run(src),
            ".LBB0_1:\n\tcmpl %esi, %ebx\n\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tcmpl %esi, %ebx\n\tjl .LBB0_2\n\tjmp .LBB0_3\n.LBB0_5:\n\tret\n.LBB0_3:\n\tret\n"
        );
        // A forward jump to a test is not copied without a gain.
        let src = "\tjmp .LBB0_1\n.LBB0_5:\n\tret\n.LBB0_1:\n\tcmpl %esi, %ebx\n\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tret\n.LBB0_3:\n\tret\n";
        assert_eq!(run(src), src);
    }

    #[test]
    fn blocks_that_are_not_copied() {
        // A call, a stack adjustment, a label inside, too many
        // instructions, no compare right before the jump, or inline asm.
        for body in [
            "\tcall g\n\ttestl %eax, %eax\n",
            "\tsubq $8, %rsp\n\tcmpl %esi, %ebx\n",
            "\tmovl %eax, %ecx\n.LBB0_9:\n\tcmpl %esi, %ebx\n",
            "\tmovl %eax, %ecx\n\tmovl %eax, %ecx\n\tmovl %eax, %edx\n\tmovl %eax, %r8d\n\tmovl %eax, %r9d\n\tcmpl %esi, %ebx\n",
            "\tcmpl %esi, %ebx\n\tmovl $0, %ecx\n",
            "#APP\n\tcmpl %esi, %ebx\n#NO_APP\n",
        ] {
            let src = format!(".LBB0_1:\n{body}\tjge .LBB0_3\n.LBB0_2:\n\taddl $1, %ebx\n\tjmp .LBB0_1\n.LBB0_3:\n\tret\n");
            assert_eq!(run(&src), src, "{body}");
        }
    }

    #[test]
    fn jumps_to_jumps_go_to_the_final_target() {
        let src = "\tjne .LBB0_4\n\tret\n.LBB0_4:\n\tjmp .LBB0_6\n.LBB0_5:\n\tjmp .LBB0_4\n.LBB0_6:\n\tret\n";
        assert_eq!(
            run(src),
            "\tjne .LBB0_6\n\tret\n.LBB0_4:\n\tjmp .LBB0_6\n.LBB0_5:\n.LBB0_6:\n\tret\n"
        );
        // A cycle of jumps is an empty infinite loop and stays one.
        let src = ".LBB0_1:\n\tjmp .LBB0_2\n.LBB0_2:\n\tjmp .LBB0_1\n";
        assert_eq!(run(src), ".LBB0_1:\n.LBB0_2:\n\tjmp .LBB0_1\n");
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
    fn copies_of_registers_that_already_agree_are_dropped() {
        // M23: a parameter saved in %rbx, then passed again.
        let src = "\tmovq %rdi, %rbx\n\tmovl %esi, %r12d\n\tmovq %rbx, %rdi\n\tcall g\n\tmovq %rbx, %rdi\n";
        assert_eq!(
            run(src),
            "\tmovq %rdi, %rbx\n\tmovl %esi, %r12d\n\tcall g\n\tmovq %rbx, %rdi\n"
        );
        // The entry block's label is reached only from the prologue.
        let src = "f:\n\tmovq %rdi, %rbx\n.LBB3_0:\n\tmovq %rbx, %rdi\n\tret\n";
        assert_eq!(run(src), "f:\n\tmovq %rdi, %rbx\n.LBB3_0:\n\tret\n");
        // Kept: a write to either register in between (at any width), a
        // label, an instruction with implicit effects, a 32-bit copy, and
        // a jump to the entry label.
        for src in [
            "\tmovq %rdi, %rbx\n\taddl $1, %edi\n\tmovq %rbx, %rdi\n",
            "\tmovq %rdi, %rbx\n\tsetne %bl\n\tmovq %rbx, %rdi\n",
            "\tmovq %rdi, %rbx\n.LBB0_2:\n\tmovq %rbx, %rdi\n",
            "\tmovq %rax, %rbx\n\tcqto\n\tmovq %rbx, %rax\n",
            "\tmovq %rdi, %rbx\n\tcall g\n\tmovq %rbx, %rdi\n",
            "\tmovq %rax, %rbx\n\tmovb $1, %ah\n\tmovq %rbx, %rax\n",
            "\tmovl %edi, %ebx\n\tmovq %rbx, %rdi\n",
            "\tmovq %rdi, %rbx\n#APP\n\tnop\n#NO_APP\n\tmovq %rbx, %rdi\n",
            "\tmovq %rdi, %rbx\n.LBB1_0:\n\tmovq %rbx, %rdi\n\tjne .LBB1_0\n",
        ] {
            assert_eq!(run(src), src, "{src}");
        }
    }

    #[test]
    fn labels_and_directives_are_kept() {
        let src = ".LBB0_0:\n\tmovq %rax, %rax\n\t.p2align 4\n";
        let out = run(src);
        assert_eq!(out, ".LBB0_0:\n\t.p2align 4\n");
    }
    #[test]
    fn forward_slots_invalidates_on_16byte_store() {
        let lines = vec![
            "\tmovq %rax, -16(%rbp)".to_string(),
            "\tmovq %rbx, -8(%rbp)".to_string(),
            "\tmovups %xmm0, -16(%rbp)".to_string(),
            "\tmovq -8(%rbp), %rcx".to_string(),
        ];
        let out = forward_slots(lines);
        assert!(
            out.iter().any(|l| l.trim() == "movq -8(%rbp), %rcx"),
            "16-byte movups to -16(%rbp) must invalidate -8(%rbp):\n{out:?}"
        );
    }

    #[test]
    fn drop_zext32_keeps_movl_after_inline_asm_fallthrough() {
        let lines = vec![
            "\tmovl %edi, %eax".to_string(),
            "\tje .LBB0_2".to_string(),
            "#APP".to_string(),
            "\tmovq $-1, %rax".to_string(),
            "#NO_APP".to_string(),
            ".LBB0_2:".to_string(),
            "\tmovl %eax, %eax".to_string(),
            "\tret".to_string(),
        ];
        let out = drop_redundant_zext32(lines, &std::collections::HashSet::new());
        assert!(
            out.iter().any(|l| l.trim() == "movl %eax, %eax"),
            "movl %eax, %eax must survive fall-through from #NO_APP:\n{out:?}"
        );
    }
    #[test]
    fn drop_zext32_keeps_movl_at_label_stored_in_data() {
        let lines = vec![
            "\tmovl %edi, %eax".to_string(),
            "\tjmp .LBB0_2".to_string(),
            ".LBB0_2:".to_string(),
            "\tmovl %eax, %eax".to_string(),
            "\tmovq %rax, %rdi".to_string(),
            "\tret".to_string(),
        ];
        let without = drop_redundant_zext32(lines.clone(), &std::collections::HashSet::new());
        assert!(
            !without.iter().any(|l| l.trim() == "movl %eax, %eax"),
            "without a data reference the redundant movl is dropped:\n{without:?}"
        );
        let mut data = std::collections::HashSet::new();
        data.insert(".LBB0_2".to_string());
        let with = drop_redundant_zext32(lines, &data);
        assert!(
            with.iter().any(|l| l.trim() == "movl %eax, %eax"),
            "a label stored in initialized data can be entered indirectly:\n{with:?}"
        );
    }

    #[test]
    fn m47_forward_slots_reuses_repeated_frame_load() {
        let asm = "\tmovq -96(%rbp), %r15\n\tmovq -96(%rbp), %r9\n\tret\n";
        let out = run(asm);
        assert!(
            !out.contains("movq -96(%rbp), %r9"),
            "second load of -96(%rbp) should reuse %r15:\n{out}"
        );
        assert!(
            out.contains("movq %r15, %r9"),
            "expected register move %r15 -> %r9:\n{out}"
        );
    }

    #[test]
    fn m47_forward_slots_forwards_indirect_jmp_through_slot() {
        let asm = "\tmovq (%r10,%r9,8), %r9\n\tmovq %r9, -3440(%rbp)\n\tjmp *-3440(%rbp)\n";
        let out = run(asm);
        assert!(
            out.contains("jmp *%r9"),
            "expected indirect jump to forward through %r9:\n{out}"
        );
        assert!(
            !out.contains("jmp *-3440(%rbp)"),
            "indirect jump should not reload from stack slot:\n{out}"
        );
    }

    #[test]
    fn m47_collapse_width_copies_drops_redundant_zext_and_dead_chain() {
        // Self-zext after movzbl is dropped even when %r8 is live.
        let asm1 = "\tmovzbl (%r14), %r8d\n\tmovzbl %r8b, %r8d\n\tret\n";
        let out1 = run(asm1);
        assert!(
            !out1.contains("movzbl %r8b"),
            "redundant movzbl %r8b, %r8d should be dropped:\n{out1}"
        );
        // Dead-temp 3-step width-conversion chain collapses into one movzbl.
        let asm2 = "\tmovzbl (%r14), %r8d\n\tmovzbl %r8b, %r9d\n\tmovl %r9d, %eax\n\tmovl $0, %r8d\n\tmovl $0, %r9d\n\tret\n";
        let out2 = run(asm2);
        assert!(
            out2.contains("movzbl (%r14), %eax"),
            "expected dead-temp chain to collapse to movzbl (%r14), %eax:\n{out2}"
        );
    }
}
