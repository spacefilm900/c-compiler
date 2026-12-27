//! A small peephole pass over the assembly already emitted at `-O1`
//! (Davidson and Fraser, "The Design and Application of a Retargetable
//! Peephole Optimizer", ACM TOPLAS 1980).
//!
//! The window is two adjacent instructions. A move or `lea` that writes
//! a register with its own contents is dropped. `-O0` does not run this
//! pass, so its assembly stays byte-identical.

use std::collections::{HashMap, HashSet};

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

/// `-O2` peephole switches (all `false` at `-O0` and `-O1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// M51: drop redundant `test %r, %r` after logic ops.
    pub known_bits_o2: bool,
    /// M55: allow `fold_leas` dead-register scan to look through block labels
    /// and treat non-return caller-saved registers as dead at `ret`.
    pub lea_fold_labels_o2: bool,
    /// M56: fold `leaq A, %d` into multiple later `disp(%d)` uses across
    /// labels and conditional jumps when dominance and all-paths checks hold.
    pub lea_fold_multi_o2: bool,
    /// M55: sink `movq %rX, %rax` into the defining chain of `%rX`.
    pub ret_copy_sink_o2: bool,
    /// M55: fold commutative `OP s, d; movq d, s` into `OP d, s` when `d` is dead.
    pub commute_copy_o2: bool,
    /// M59: fuse `set<cc> %r; [flag-preserving mov/lea]; testb $1, %r; cmov[n]e` into `cmov<cc>`.
    pub cmov_o2: bool,
    /// M60: drop redundant `movq sym@GOTPCREL(%rip), %r` loads within a basic block.
    pub got_addr_o2: bool,
}

/// As [`run_with_data_labels`], with `-O2` known-bits peepholes enabled when
/// `known_bits_o2` is true.
pub fn run_with_options(asm: &str, data_labels: &HashSet<String>, known_bits_o2: bool) -> String {
    run_with(
        asm,
        data_labels,
        Options {
            known_bits_o2,
            ..Options::default()
        },
    )
}

/// As [`run_with_data_labels`], with explicit `-O2` peephole [`Options`].
pub fn run_with(asm: &str, data_labels: &HashSet<String>, opts: Options) -> String {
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
    if opts.known_bits_o2 {
        out = drop_redundant_tests(out);
    }
    if opts.ret_copy_sink_o2 {
        out = ret_copy_sink(out, data_labels);
    }
    if opts.commute_copy_o2 {
        out = commute_copy(out);
    }
    if opts.lea_fold_multi_o2 {
        out = fold_leas_multi(out, data_labels);
    }
    out.retain(|l| {
        let t = l.trim();
        t != VOLATILE_START && t != VOLATILE_END
    });
    let mut out = jumps(rotate(drop_redundant_zext32(
        fold_leas(copies(out), opts.lea_fold_labels_o2),
        data_labels,
    )));
    if opts.cmov_o2 {
        out = fuse_setcc_cmov(out);
    }
    if opts.got_addr_o2 {
        out = drop_redundant_got_loads(out);
    }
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

/// M60 (`got_addr_o2`): drop redundant `movq sym@GOTPCREL(%rip), %r` loads
/// within a basic block when `%r` already holds `sym@GOTPCREL(%rip)`, or
/// substitute another register holding the same symbol into an immediately
/// following memory operand when `%r` is overwritten or dead.
fn drop_redundant_got_loads(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut got_reg: [Option<String>; 16] = Default::default();
    let mut guard: Option<&str> = None;
    let mut i = 0usize;
    while i < lines.len() {
        let line = &lines[i];
        let t = line.trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            got_reg = Default::default();
            out.push(line.clone());
            i += 1;
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            got_reg = Default::default();
            out.push(line.clone());
            i += 1;
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            got_reg = Default::default();
            out.push(line.clone());
            i += 1;
            continue;
        }
        if is_label(line) || !is_instruction(line) {
            if is_label(line) {
                got_reg = Default::default();
            }
            out.push(line.clone());
            i += 1;
            continue;
        }
        if let Some((m, ops)) = split(line) {
            if m == "movq" && ops.len() == 2 {
                if let (Some(sym), Some((d, 8))) =
                    (ops[0].strip_suffix("@GOTPCREL(%rip)"), reg16(&ops[1]))
                {
                    if got_reg[d].as_deref() == Some(sym) {
                        // %d already holds sym@GOTPCREL(%rip): drop duplicate load.
                        i += 1;
                        continue;
                    }
                    // If another register %s already holds sym@GOTPCREL(%rip) and
                    // the very next instruction only uses (%d)/disp(%d) and either
                    // overwrites %d or leaves %d dead, substitute %s and drop this load.
                    if let Some(s) = (0..16).find(|&r| r != d && got_reg[r].as_deref() == Some(sym))
                    {
                        if let Some(next_line) = lines.get(i + 1) {
                            if is_instruction(next_line) {
                                if let Some(rewritten) =
                                    try_sub_got_base(next_line, d, s, &lines, i + 1)
                                {
                                    // Update got_reg for the rewritten next instruction.
                                    if let Some((nm, nops)) = split(&rewritten) {
                                        invalidate_got_regs(&mut got_reg, nm, &nops);
                                    } else {
                                        got_reg = Default::default();
                                    }
                                    out.push(rewritten);
                                    i += 2;
                                    continue;
                                }
                            }
                        }
                    }
                    got_reg[d] = Some(sym.to_string());
                    out.push(line.clone());
                    i += 1;
                    continue;
                }
            }
            invalidate_got_regs(&mut got_reg, m, &ops);
        } else {
            got_reg = Default::default();
        }
        out.push(line.clone());
        i += 1;
    }
    out
}

fn invalidate_got_regs(got_reg: &mut [Option<String>; 16], m: &str, ops: &[String]) {
    if m.starts_with('j') || m == "ret" || is_implicit_for_multi_lea(m, ops) {
        *got_reg = Default::default();
        return;
    }
    for (r, slot) in got_reg.iter_mut().enumerate() {
        if slot.is_some() && inst_clobbers_mask(m, ops, 1u16 << r) {
            *slot = None;
        }
    }
}

fn reg16_dead_after_in_block(lines: &[String], after: usize, r: usize) -> bool {
    for line in &lines[after + 1..] {
        let t = line.trim();
        if t.is_empty() || t.starts_with('.') {
            continue;
        }
        if is_label(line) || t == "#APP" || t == VOLATILE_START || !is_instruction(line) {
            return false;
        }
        let Some((m, ops)) = split(line) else {
            return false;
        };
        if m == "ret" {
            // Non-return caller-saved registers are dead at ret.
            return (CALLER_SAVED_MASK16 & (1u16 << r)) != 0 && r != 0 && r != 2;
        }
        if m.starts_with('j') || m.starts_with("call") || is_implicit_for_multi_lea(m, &ops) {
            return false;
        }
        if is_pure_full_write16(m, &ops, r) {
            return true;
        }
        if ops.iter().any(|op| mentions_reg16(op, r)) {
            return false;
        }
    }
    false
}

fn try_sub_got_base(
    next_line: &str,
    d: usize,
    s: usize,
    lines: &[String],
    next_idx: usize,
) -> Option<String> {
    let (m, ops) = split(next_line)?;
    if ops.len() != 2
        || m.starts_with('j')
        || m.starts_with("call")
        || is_implicit_for_multi_lea(m, &ops)
    {
        return None;
    }
    let s64 = REGS[s][3];
    // Case A: memory source disp(%d) -> dst (e.g. movl (%r10), %eax or movl (%rax), %eax).
    // Only pure full-register writes (not RMW like addl/cmpl/cmov*) overwrite %d without reading it.
    if let Some(disp) = parse_base_mem16(&ops[0], d) {
        let pure_overwrite_d = matches!(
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
        ) && matches!(reg16(&ops[1]), Some((dst, 4 | 8)) if dst == d);
        let other_uses_d = !pure_overwrite_d && mentions_reg16(&ops[1], d);
        if other_uses_d {
            return None;
        }
        if !pure_overwrite_d && !reg16_dead_after_in_block(lines, next_idx, d) {
            return None;
        }
        let new_mem = if disp == 0 {
            format!("({s64})")
        } else {
            format!("{disp}({s64})")
        };
        return Some(format!("\t{m} {new_mem}, {}", ops[1]));
    }
    // Case B: src -> memory dest disp(%d) (e.g. movl %eax, (%r11))
    if let Some(disp) = parse_base_mem16(&ops[1], d) {
        if mentions_reg16(&ops[0], d) {
            return None;
        }
        if !reg16_dead_after_in_block(lines, next_idx, d) {
            return None;
        }
        let new_mem = if disp == 0 {
            format!("({s64})")
        } else {
            format!("{disp}({s64})")
        };
        return Some(format!("\t{m} {}, {new_mem}", ops[0]));
    }
    None
}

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
    if ra != rb && !reg_dead_after(lines, after, ra, false) {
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
fn fold_leas(mut lines: Vec<String>, lea_fold_labels_o2: bool) -> Vec<String> {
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
                if let Some(rewritten) = try_fold_lea_pair(&lines, i, lea_fold_labels_o2) {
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

/// Caller-saved GPRs that are never live at `ret` under the System V AMD64
/// psABI (3.2.1 / 3.2.3). `%rax` (0) and `%rdx` (2) are excluded because both
/// can carry integer/pointer/struct return values.
const CALLER_SAVED_NON_RET: [usize; 7] = [1, 4, 5, 6, 7, 8, 9];

fn reg_dead_after(
    lines: &[String],
    start: usize,
    r_idx: usize,
    look_through_labels_and_ret: bool,
) -> bool {
    for line in &lines[start..] {
        let t = line.trim();
        if look_through_labels_and_ret
            && matches!(t, "ret" | "retq")
            && CALLER_SAVED_NON_RET.contains(&r_idx)
        {
            return true;
        }
        if t == "#APP" || !is_instruction(line) {
            if look_through_labels_and_ret && is_label(line) {
                continue;
            }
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

/// True if `use_idx` is in a loop that does not contain `lea_idx`:
/// some path from the use returns to the use without passing through
/// the `leaq`.
fn use_in_loop_without(cfg: &MultiLeaCfg, use_idx: usize, lea_idx: usize) -> bool {
    let n = cfg.succ.len();
    if use_idx >= n {
        return false;
    }
    let mut seen = vec![false; n];
    let mut stack: Vec<usize> = cfg.succ[use_idx].clone();
    while let Some(x) = stack.pop() {
        if x == lea_idx || x >= n || seen[x] {
            continue;
        }
        if x == use_idx {
            return true;
        }
        seen[x] = true;
        stack.extend(cfg.succ[x].iter().copied());
    }
    false
}

/// M56 (`-O2`, `lea_fold_multi_o2`): fold `leaq A, %d` into one or more
/// later uses of `%d` as a plain memory base (`disp(%d)`), across labels and
/// conditional jumps, when:
/// 1. The `leaq` dominates every rewritten use (from function entry and any
///    address-taken label).
/// 2. On every CFG path from the `leaq` to each rewritten use, neither `%d`
///    nor any base/index register of `A` is modified (tracked with a 3-bit
///    forward dataflow lattice: `VALID`, `STALE`, `REDEF`).
/// 3. No path from the `leaq` reaches a non-foldable use of `%d`, an
///    implicit/protected (`#APP..#NO_APP`, `#VOLATILE..#NO_VOLATILE`)
///    region, an indirect/tail jump, a `call` (for caller-saved `%d`), or
///    `ret` (for return/callee-saved `%d`) while `%d` still holds the
///    `leaq`'s value.
fn fold_leas_multi(mut lines: Vec<String>, data_labels: &HashSet<String>) -> Vec<String> {
    if lines.len() > 12_000 {
        return lines;
    }
    for _ in 0..8 {
        let cfg = MultiLeaCfg::build(&lines, data_labels);
        let mut changed = false;
        let mut i = 0;
        while i < lines.len() {
            if !cfg.bad[i] && is_instruction(&lines[i]) {
                if let Some((m, ops)) = split(&lines[i]) {
                    if m == "leaq" && ops.len() == 2 {
                        if let Some((r, 8)) = reg16(&ops[1]) {
                            // Never fold writes to %rsp (14).
                            if r != 14 {
                                if let Some((addr, addr_mask)) = parse_multi_lea_addr(&ops[0]) {
                                    let self_in_addr = (addr_mask & (1u16 << r)) != 0;
                                    let other_addr_mask = addr_mask & !(1u16 << r);
                                    if let Some(rewrites) = analyze_multi_lea(
                                        &lines,
                                        &cfg,
                                        i,
                                        r,
                                        self_in_addr,
                                        other_addr_mask,
                                        &addr,
                                    ) {
                                        // M59 (`-O2`): keep `leaq sym(%rip), %r`
                                        // when a rewritten use sits in a loop
                                        // that does not contain the `leaq`.
                                        // The address is then computed once
                                        // before the loop and read as `(%r)`;
                                        // folding repeats `sym(%rip)` on every
                                        // iteration.
                                        if matches!(addr, LeaAddr::Rip { .. })
                                            && rewrites
                                                .iter()
                                                .any(|&(j, _, _)| use_in_loop_without(&cfg, j, i))
                                        {
                                            i += 1;
                                            continue;
                                        }
                                        for (j, mem_idx, disp2) in rewrites {
                                            if let Some((mj, mut oj)) = split(&lines[j]) {
                                                if let Some(new_mem) = format_lea_addr(&addr, disp2)
                                                {
                                                    oj[mem_idx] = new_mem;
                                                    lines[j] = format!("\t{mj} {}", oj.join(", "));
                                                }
                                            }
                                        }
                                        lines[i].clear();
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            i += 1;
        }
        if !changed {
            break;
        }
        lines.retain(|l| !l.is_empty());
    }
    lines
}

/// All 16 GP registers (including %rsp=14, %rbp=15) plus high-8-bit %ah..%bh.
fn reg16(op: &str) -> Option<(usize, u32)> {
    match op {
        "%ah" => return Some((0, 1)),
        "%ch" => return Some((1, 1)),
        "%dh" => return Some((2, 1)),
        "%bh" => return Some((3, 1)),
        _ => {}
    }
    for (i, names) in REGS.iter().enumerate() {
        for (k, n) in names.iter().enumerate() {
            if *n == op {
                return Some((i, [1, 2, 4, 8][k]));
            }
        }
    }
    None
}

fn mentions_reg16(text: &str, r_idx: usize) -> bool {
    let high = match r_idx {
        0 => Some("%ah"),
        1 => Some("%ch"),
        2 => Some("%dh"),
        3 => Some("%bh"),
        _ => None,
    };
    let matches_name = |n: &str| {
        text.match_indices(n).any(|(pos, _)| {
            text.as_bytes()
                .get(pos + n.len())
                .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        })
    };
    REGS[r_idx].iter().any(|n| matches_name(n)) || high.is_some_and(matches_name)
}

fn parse_base_mem16(op: &str, r_idx: usize) -> Option<i64> {
    let r64 = REGS[r_idx][3];
    let suffix = format!("({r64})");
    let prefix = op.strip_suffix(&suffix)?;
    if prefix.is_empty() {
        Some(0)
    } else {
        prefix.parse::<i64>().ok()
    }
}

/// Parse a `leaq` address operand and return `(LeaAddr, mask_of_gp_regs)`.
fn parse_multi_lea_addr(op: &str) -> Option<(LeaAddr, u16)> {
    let addr = parse_lea_addr(op)?;
    match &addr {
        LeaAddr::Rip { .. } => Some((addr, 0)),
        LeaAddr::Sib { inside, .. } => {
            let parts: Vec<&str> = inside.split(',').map(|s| s.trim()).collect();
            if parts.is_empty() || parts.len() > 3 {
                return None;
            }
            let mut mask = 0u16;
            if !parts[0].is_empty() {
                let (b, 8) = reg16(parts[0])? else {
                    return None;
                };
                mask |= 1u16 << b;
            }
            if parts.len() >= 2 && !parts[1].is_empty() {
                let (idx, 8) = reg16(parts[1])? else {
                    return None;
                };
                mask |= 1u16 << idx;
            }
            if parts.len() == 3 && !matches!(parts[2], "1" | "2" | "4" | "8") {
                return None;
            }
            Some((addr, mask))
        }
    }
}

/// System V AMD64 caller-saved GPRs in `REGS` indexing:
/// %rax(0), %rcx(1), %rdx(2), %rsi(4), %rdi(5), %r8(6), %r9(7), %r10(8), %r11(9).
/// Note: %rbx(3), %r12..%r15(10..13), %rsp(14), %rbp(15) are callee-saved.
const CALLER_SAVED_MASK16: u16 = (1 << 0)
    | (1 << 1)
    | (1 << 2)
    | (1 << 4)
    | (1 << 5)
    | (1 << 6)
    | (1 << 7)
    | (1 << 8)
    | (1 << 9);

/// Caller-saved GPRs dead at `ret` (excludes %rax(0) and %rdx(2)).
const CALLER_SAVED_NON_RET_MASK16: u16 =
    (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 9);

struct MultiLeaCfg {
    succ: Vec<Vec<usize>>,
    bad: Vec<bool>,
    is_ret: Vec<bool>,
    is_unknown_exit: Vec<bool>,
    entry_succ: Vec<usize>,
}

impl MultiLeaCfg {
    fn build(lines: &[String], data_labels: &HashSet<String>) -> Self {
        let n = lines.len();
        let mut labels: HashMap<&str, usize> = HashMap::new();
        for (i, l) in lines.iter().enumerate() {
            if is_label(l) {
                if let Some(name) = l.trim().strip_suffix(':') {
                    labels.insert(name, i);
                }
            }
        }
        let mut bad = vec![false; n];
        let mut guard: Option<&str> = None;
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim();
            if let Some(end) = guard {
                bad[i] = true;
                if t == end {
                    guard = None;
                }
                continue;
            }
            if t == "#APP" {
                guard = Some("#NO_APP");
                bad[i] = true;
            } else if t == VOLATILE_START {
                guard = Some(VOLATILE_END);
                bad[i] = true;
            }
        }
        // Labels that may be entered indirectly: those in data_labels or
        // referenced on any non-label line other than a direct jmp/jcc.
        let mut addr_taken: HashSet<usize> = HashSet::new();
        for (&name, &idx) in &labels {
            if data_labels.contains(name) {
                addr_taken.insert(idx);
            }
        }
        for (i, l) in lines.iter().enumerate() {
            if is_label(l) {
                continue;
            }
            let direct_target = if !bad[i] && is_instruction(l) {
                jmp(l).or_else(|| jcc(l).map(|(_, t)| t))
            } else {
                None
            };
            if direct_target.is_some() {
                continue;
            }
            if l.contains(".L") {
                for (&name, &idx) in &labels {
                    if l.contains(name) {
                        addr_taken.insert(idx);
                    }
                }
            }
        }
        let mut entry_succ = Vec::new();
        if n > 0 {
            entry_succ.push(0);
        }
        for idx in addr_taken {
            if idx != 0 {
                entry_succ.push(idx);
            }
        }
        entry_succ.sort_unstable();

        let mut succ = vec![Vec::new(); n];
        let mut is_ret = vec![false; n];
        let mut is_unknown_exit = vec![false; n];

        for (i, l) in lines.iter().enumerate() {
            if bad[i] || !is_instruction(l) {
                if i + 1 < n {
                    succ[i].push(i + 1);
                }
                continue;
            }
            let t = l.trim();
            if matches!(t, "ret" | "retq") {
                is_ret[i] = true;
                continue;
            }
            if matches!(t, "ud2" | "hlt") {
                continue;
            }
            if let Some(target) = jmp(l) {
                if let Some(&ti) = labels.get(target) {
                    succ[i].push(ti);
                } else {
                    // Tailcall to external symbol.
                    is_unknown_exit[i] = true;
                }
                continue;
            }
            if t.starts_with("jmp ") || t.starts_with("jmp\t") || t.starts_with("jmpq ") {
                // Indirect jump.
                is_unknown_exit[i] = true;
                continue;
            }
            if let Some((_, target)) = jcc(l) {
                if i + 1 < n {
                    succ[i].push(i + 1);
                }
                if let Some(&ti) = labels.get(target) {
                    succ[i].push(ti);
                } else {
                    is_unknown_exit[i] = true;
                }
                continue;
            }
            if i + 1 < n {
                succ[i].push(i + 1);
            }
        }

        MultiLeaCfg {
            succ,
            bad,
            is_ret,
            is_unknown_exit,
            entry_succ,
        }
    }

    /// True iff `dom` dominates `target` from function entry and all
    /// address-taken labels.
    fn dominates(&self, dom: usize, target: usize) -> bool {
        if dom == target {
            return true;
        }
        let mut seen = vec![false; self.succ.len()];
        let mut stack = Vec::new();
        for &s in &self.entry_succ {
            if s != dom && !seen[s] {
                seen[s] = true;
                stack.push(s);
            }
        }
        while let Some(u) = stack.pop() {
            if u == target {
                return false;
            }
            for &v in &self.succ[u] {
                if v != dom && !seen[v] {
                    seen[v] = true;
                    stack.push(v);
                }
            }
        }
        true
    }
}

fn is_pure_full_write16(m: &str, ops: &[String], r: usize) -> bool {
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
        return m == "xorl" && ops[0] == ops[1] && reg16(&ops[0]) == Some((r, 4));
    }
    matches!(reg16(&ops[1]), Some((d, 4 | 8)) if d == r) && !mentions_reg16(&ops[0], r)
}

fn is_implicit_for_multi_lea(m: &str, ops: &[String]) -> bool {
    IMPLICIT.iter().any(|p| m.starts_with(p))
        || (m.starts_with("movs") && ops.is_empty())
        || (m.starts_with("imul") && ops.len() < 2)
        || matches!(m, "cdq" | "cqo" | "cwd" | "cdqe" | "cwde" | "cbw")
}

fn inst_clobbers_mask(m: &str, ops: &[String], mask: u16) -> bool {
    if mask == 0 {
        return false;
    }
    if m.starts_with("call") {
        return (mask & CALLER_SAVED_MASK16) != 0;
    }
    if m.starts_with("push") || m.starts_with("pop") {
        if (mask & (1u16 << 14)) != 0 {
            return true;
        }
        if m.starts_with("pop") {
            if let Some(op0) = ops.first() {
                if let Some((d, _)) = reg16(op0) {
                    if (mask & (1u16 << d)) != 0 {
                        return true;
                    }
                }
            }
        }
        return false;
    }
    if is_implicit_for_multi_lea(m, ops) {
        return true;
    }
    if m.starts_with("cmp")
        || m.starts_with("test")
        || m.starts_with("ucomis")
        || m.starts_with("comis")
        || m.starts_with('j')
        || m == "nop"
        || m.starts_with("prefetch")
    {
        return false;
    }
    if let Some(last) = ops.last() {
        if let Some((d, _)) = reg16(last) {
            return (mask & (1u16 << d)) != 0;
        }
    }
    false
}

fn is_foldable_multi_lea_op(m: &str) -> bool {
    matches!(
        m,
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
    )
}

#[allow(clippy::too_many_arguments)]
fn analyze_multi_lea(
    lines: &[String],
    cfg: &MultiLeaCfg,
    lea_idx: usize,
    r: usize,
    self_in_addr: bool,
    addr_mask: u16,
    addr: &LeaAddr,
) -> Option<Vec<(usize, usize, i64)>> {
    const VALID: u8 = 1;
    const STALE: u8 = 2;
    const REDEF: u8 = 4;

    let n = lines.len();
    let mut in_state = vec![0u8; n];
    let mut worklist = Vec::new();
    for &s in &cfg.succ[lea_idx] {
        if (in_state[s] & VALID) == 0 {
            in_state[s] |= VALID;
            worklist.push(s);
        }
    }

    let r_bit = 1u16 << r;
    let r_is_caller_saved = (CALLER_SAVED_MASK16 & r_bit) != 0;
    let r_dead_at_ret = (CALLER_SAVED_NON_RET_MASK16 & r_bit) != 0;

    // Candidate rewrites collected during fixed-point: line -> (mem_idx, disp2).
    let mut rewrites: HashMap<usize, (usize, i64)> = HashMap::new();

    while let Some(k) = worklist.pop() {
        let st = in_state[k];
        if k == lea_idx {
            // Returning to the lea itself: if r is in its own address operand,
            // any live VALID/STALE value of r reaching lea_idx is a self-loop use.
            if self_in_addr && (st & (VALID | STALE)) != 0 {
                return None;
            }
            continue;
        }
        let has_live = (st & (VALID | STALE)) != 0;

        if cfg.bad[k] {
            if has_live {
                return None;
            }
            let out = st;
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        if cfg.is_ret[k] {
            if has_live && !r_dead_at_ret {
                return None;
            }
            continue;
        }
        if cfg.is_unknown_exit[k] {
            if has_live {
                return None;
            }
            continue;
        }

        if !is_instruction(&lines[k]) {
            let out = st;
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        let Some((m, ops)) = split(&lines[k]) else {
            // Operand-less instruction (`mfence`, `nop`, `cqto`, ...).
            // If `r` still holds the `leaq` value on a path reaching it, reject
            // the candidate: `cqto`/`cltd` overwrite `%rdx`, and rejecting is
            // always safe. Otherwise only `REDEF` (or nothing) reached it, and
            // that state must still flow on to the successors so that a later
            // join sees the redefined path.
            if has_live {
                return None;
            }
            for &sx in &cfg.succ[k] {
                if (in_state[sx] & st) != st {
                    in_state[sx] |= st;
                    worklist.push(sx);
                }
            }
            continue;
        };

        // Direct branches (jmp / jcc) do not read or write GP registers.
        if jmp(&lines[k]).is_some() || jcc(&lines[k]).is_some() {
            let out = st;
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        if m.starts_with("call") {
            let reads_r = ops.iter().any(|op| mentions_reg16(op, r));
            if has_live && (reads_r || r_is_caller_saved) {
                return None;
            }
            let mut out = st;
            if r_is_caller_saved {
                out = REDEF;
            } else if (addr_mask & CALLER_SAVED_MASK16) != 0 && (out & VALID) != 0 {
                out = (out & !VALID) | STALE;
            }
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        if is_implicit_for_multi_lea(m, &ops) {
            if has_live {
                return None;
            }
            let out = REDEF;
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        // Pure full overwrite of r (without reading r).
        if is_pure_full_write16(m, &ops, r) {
            let out = REDEF;
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        let mentions_r = ops.iter().any(|op| mentions_reg16(op, r));
        if mentions_r {
            if !has_live {
                // Only REDEF reached here; r holds a different value.
                let out = REDEF;
                for &s in &cfg.succ[k] {
                    if (in_state[s] & out) != out {
                        in_state[s] |= out;
                        worklist.push(s);
                    }
                }
                continue;
            }
            // Live value from the lea reaches an instruction that mentions r.
            // It is foldable iff state is strictly VALID (neither STALE nor REDEF).
            if st != VALID || ops.len() != 2 || !is_foldable_multi_lea_op(m) {
                return None;
            }
            let m0 = parse_base_mem16(&ops[0], r);
            let m1 = parse_base_mem16(&ops[1], r);
            let (mem_idx, disp2) = match (m0, m1) {
                (Some(d), None) => (0usize, d),
                (None, Some(d)) => (1usize, d),
                _ => return None,
            };
            format_lea_addr(addr, disp2)?;
            let other_idx = 1 - mem_idx;
            let pure_load_overwrites_r = mem_idx == 0
                && matches!(
                    m,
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
                && matches!(reg16(&ops[1]), Some((d, 4 | 8)) if d == r);
            if !pure_load_overwrites_r && mentions_reg16(&ops[other_idx], r) {
                return None;
            }
            rewrites.insert(k, (mem_idx, disp2));
            let out = if pure_load_overwrites_r {
                REDEF
            } else if inst_clobbers_mask(m, &ops, addr_mask) {
                STALE
            } else {
                VALID
            };
            for &s in &cfg.succ[k] {
                if (in_state[s] & out) != out {
                    in_state[s] |= out;
                    worklist.push(s);
                }
            }
            continue;
        }

        // Instruction does not mention r.
        let mut out = st;
        if (out & VALID) != 0 && inst_clobbers_mask(m, &ops, addr_mask) {
            out = (out & !VALID) | STALE;
        }
        for &s in &cfg.succ[k] {
            if (in_state[s] & out) != out {
                in_state[s] |= out;
                worklist.push(s);
            }
        }
    }

    if rewrites.is_empty() {
        return None;
    }

    // Final check: every rewritten use must still have in_state == VALID
    // (no STALE or REDEF arrived later in fixed-point) AND be dominated by lea_idx.
    let mut out_list: Vec<(usize, usize, i64)> = Vec::with_capacity(rewrites.len());
    for (k, (mem_idx, disp2)) in rewrites {
        if in_state[k] != VALID || !cfg.dominates(lea_idx, k) {
            return None;
        }
        out_list.push((k, mem_idx, disp2));
    }
    out_list.sort_unstable_by_key(|&(k, _, _)| k);
    Some(out_list)
}

fn try_fold_lea_pair(lines: &[String], i: usize, lea_fold_labels_o2: bool) -> Option<String> {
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
        if !reg_dead_after(lines, i + 2, r_idx, lea_fold_labels_o2) {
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

/// Collect all local `.L...` labels referenced anywhere in `lines` (outside
/// label definitions) plus `data_labels`, so `ret_copy_sink` never walks back
/// across a label that can be branched to from elsewhere.
fn collect_referenced_labels(lines: &[String], data_labels: &HashSet<String>) -> HashSet<String> {
    let mut refs = data_labels.clone();
    for line in lines {
        let t = line.trim();
        if t.ends_with(':') {
            continue;
        }
        let bytes = t.as_bytes();
        let mut idx = 0;
        while idx + 1 < bytes.len() {
            if bytes[idx] == b'.' && bytes[idx + 1] == b'L' {
                let start = idx;
                idx += 2;
                while idx < bytes.len()
                    && (bytes[idx].is_ascii_alphanumeric()
                        || bytes[idx] == b'_'
                        || bytes[idx] == b'.'
                        || bytes[idx] == b'$')
                {
                    idx += 1;
                }
                refs.insert(t[start..idx].to_string());
            } else {
                idx += 1;
            }
        }
    }
    refs
}

/// Replace every whole-register mention of `from` in `operand` with the
/// matching-width spelling of `to`.
fn replace_reg_mentions(operand: &str, from: usize, to: usize) -> String {
    let mut out = operand.to_string();
    let mut pairs: Vec<(&str, &str)> = (0..4).map(|k| (REGS[from][k], REGS[to][k])).collect();
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    for (old, new) in pairs {
        let mut replaced = String::with_capacity(out.len());
        let mut pos = 0;
        while let Some(rel) = out[pos..].find(old) {
            let start = pos + rel;
            let end = start + old.len();
            let boundary = !out[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            if boundary {
                replaced.push_str(&out[pos..start]);
                replaced.push_str(new);
                pos = end;
            } else {
                replaced.push_str(&out[pos..end]);
                pos = end;
            }
        }
        replaced.push_str(&out[pos..]);
        out = replaced;
    }
    out
}

/// M55 (`-O2`, `ret_copy_sink_o2`): sink a return copy `movq %rX, %rax`
/// backwards into the chain of instructions computing `%rX`, rewriting every
/// instruction in the chain to compute into `%rax` directly when `%rX` is dead
/// after the copy, `%rax` is untouched in between, and no referenced label,
/// jump, call, inline-asm/volatile guard, or implicit-register instruction lies
/// in between.
fn ret_copy_sink(mut lines: Vec<String>, data_labels: &HashSet<String>) -> Vec<String> {
    const PURE_MOVES: [&str; 9] = [
        "movq", "movl", "movzbl", "movzwl", "movzbq", "movzwq", "movsbl", "movswl", "movslq",
    ];
    const OK: [&str; 16] = [
        "movq", "movl", "movzbl", "movzwl", "movzbq", "movzwq", "movsbl", "movswl", "movslq",
        "andl", "orl", "xorl", "andq", "orq", "xorq", "addl",
    ];
    let refs = collect_referenced_labels(&lines, data_labels);
    let mut guard: Option<&str> = None;
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            i += 1;
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            i += 1;
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            i += 1;
            continue;
        }
        if is_instruction(&lines[i]) {
            if let Some((m, ops)) = split(&lines[i]) {
                if m == "movq" && ops.len() == 2 && ops[1] == "%rax" {
                    if let Some((x, 8)) = reg(&ops[0]) {
                        if x != 0 && reg_dead_after(&lines, i + 1, x, true) {
                            let mut chain: Vec<usize> = Vec::new();
                            let mut j = i;
                            let mut ok = false;
                            while j > 0 {
                                j -= 1;
                                if is_label(&lines[j]) {
                                    if refs.contains(lines[j].trim_end_matches(':')) {
                                        break;
                                    }
                                    continue;
                                }
                                if !is_instruction(&lines[j]) {
                                    break;
                                }
                                let Some((mj, oj)) = split(&lines[j]) else {
                                    break;
                                };
                                if mj.starts_with("call")
                                    || mj.starts_with('j')
                                    || IMPLICIT.iter().any(|p| mj.starts_with(p))
                                {
                                    break;
                                }
                                if oj.iter().any(|o| mentions_reg(o, 0)) {
                                    break;
                                }
                                let writes_x =
                                    oj.last().and_then(|l| reg(l)).is_some_and(|(r, _)| r == x)
                                        && !mj.starts_with("cmp")
                                        && !mj.starts_with("test");
                                if writes_x {
                                    if oj.len() != 2
                                        || !OK.contains(&mj)
                                        || !matches!(reg(&oj[1]), Some((r, 4 | 8)) if r == x)
                                    {
                                        break;
                                    }
                                    chain.push(j);
                                    let is_zero_idiom = mj == "xorl"
                                        && oj[0] == oj[1]
                                        && reg(&oj[0]) == Some((x, 4));
                                    let is_pure_move =
                                        PURE_MOVES.contains(&mj) && !mentions_reg(&oj[0], x);
                                    if is_zero_idiom || is_pure_move {
                                        ok = true;
                                        break;
                                    }
                                    continue;
                                }
                                if oj.iter().any(|o| mentions_reg(o, x)) {
                                    break;
                                }
                            }
                            if ok && !chain.is_empty() {
                                for &c in &chain {
                                    let (mc, oc) = split(&lines[c]).unwrap();
                                    let oc2: Vec<String> = oc
                                        .iter()
                                        .map(|op| replace_reg_mentions(op, x, 0))
                                        .collect();
                                    lines[c] = format!("\t{mc} {}", oc2.join(", "));
                                }
                                lines[i].clear();
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    lines.retain(|l| !l.is_empty());
    lines
}

/// M59 (`cmov_o2`): fuse `set<cc> %r8; [0..3 flag-preserving mov/lea]; testb $1, %r8; cmov[n]e`
/// into `[mov/lea]; cmov<cc>/<inv_cc>` when `%r8` is dead after `testb` and no later
/// instruction reads the flags produced by `testb`.
fn fuse_setcc_cmov(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut guard: Option<&str> = None;
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        if let Some((new_lines, next_i)) = try_fuse_setcc_cmov(&lines, i) {
            out.extend(new_lines);
            i = next_i;
            continue;
        }
        out.push(lines[i].clone());
        i += 1;
    }
    out
}

fn is_flag_preserving_move(m: &str) -> bool {
    matches!(
        m,
        "movq"
            | "movl"
            | "movw"
            | "movb"
            | "movabsq"
            | "movzbl"
            | "movzbq"
            | "movzwl"
            | "movzwq"
            | "movsbl"
            | "movsbq"
            | "movswl"
            | "movswq"
            | "movslq"
            | "leaq"
            | "leal"
    )
}

fn reads_flags(line: &str) -> bool {
    if !is_instruction(line) {
        return false;
    }
    let Some((m, _)) = split(line) else {
        return true;
    };
    (m.starts_with('j') && m != "jmp" && m != "jmpq")
        || m.starts_with("set")
        || m.starts_with("cmov")
        || m.starts_with("adc")
        || m.starts_with("sbb")
        || matches!(m, "lahf" | "pushf" | "pushfq")
}

fn parse_cmov_eq(m: &str) -> Option<(bool, &'static str)> {
    match m {
        "cmoveq" => Some((true, "q")),
        "cmovel" => Some((true, "l")),
        "cmovew" => Some((true, "w")),
        "cmovneq" => Some((false, "q")),
        "cmovnel" => Some((false, "l")),
        "cmovnew" => Some((false, "w")),
        _ => None,
    }
}

/// Instructions that leave the flags unchanged (and do not read them).
fn keeps_flags(m: &str) -> bool {
    is_flag_preserving_move(m)
        || m.starts_with("movz")
        || m.starts_with("movs")
        || m.starts_with("cmov")
        || m.starts_with("set")
        || matches!(m, "nop" | "pushq" | "popq" | "movsbq" | "movswq")
}

/// Instructions that overwrite the flags, so earlier flag values are dead.
fn writes_flags(m: &str) -> bool {
    [
        "add", "sub", "cmp", "test", "and", "or", "xor", "neg", "inc", "dec", "shl", "shr", "sar",
        "sal", "imul", "mul", "bt",
    ]
    .iter()
    .any(|p| m.starts_with(p))
}

/// True when no instruction reachable after line `start` reads the flags
/// before they are overwritten. Conditional jumps end a block, so a label
/// ends the scan; an unconditional jump continues at its target when that
/// target is known. Anything unclear is treated as a read.
fn flags_unread_after(lines: &[String], start: usize) -> bool {
    let mut idx = start;
    let mut hops = 0;
    let mut steps = 0;
    while idx < lines.len() && steps < 64 {
        steps += 1;
        let line = &lines[idx];
        let t = line.trim();
        if is_label(line) {
            return true;
        }
        if !is_instruction(line) {
            if t.is_empty() || t.starts_with('.') || t.starts_with('#') {
                idx += 1;
                continue;
            }
            return false;
        }
        let Some((m, _)) = split(line) else {
            return false;
        };
        if reads_flags(line) {
            return false;
        }
        if m == "jmp" || m == "jmpq" {
            let Some((_, target)) = split(line).and_then(|(_, ops)| {
                ops.first()
                    .map(|o| ((), o.trim_start_matches('*').to_string()))
            }) else {
                return false;
            };
            if hops >= 4 || !target.starts_with(".L") {
                return false;
            }
            let lbl = format!("{target}:");
            let Some(t_idx) = lines.iter().position(|l| l.trim() == lbl) else {
                return false;
            };
            hops += 1;
            idx = t_idx + 1;
            continue;
        }
        if m.starts_with("call") || matches!(m, "ret" | "retq") {
            return true;
        }
        if writes_flags(m) {
            return true;
        }
        if keeps_flags(m) {
            idx += 1;
            continue;
        }
        return false;
    }
    idx >= lines.len()
}

/// Is the byte register `r_idx` dead from line `start` on? Besides full
/// writes, a later `setcc %r` (which redefines the byte before any read)
/// ends the value. With `allow_back_edge`, a single conditional back edge
/// to a label at or before `set_idx` is followed as in
/// [`reg_dead_after_setcc`].
fn byte_dead_after(
    lines: &[String],
    start: usize,
    r_idx: usize,
    set_idx: usize,
    allow_back_edge: bool,
) -> bool {
    for (off, line) in lines[start..].iter().enumerate() {
        let idx = start + off;
        let t = line.trim();
        if matches!(t, "ret" | "retq") && CALLER_SAVED_NON_RET.contains(&r_idx) {
            return true;
        }
        if !is_instruction(line) {
            if is_label(line) {
                continue;
            }
            if t.starts_with('#') || t.starts_with('.') || t.is_empty() {
                continue;
            }
            return false;
        }
        let Some((m, ops)) = split(line) else {
            return false;
        };
        if m.starts_with("set")
            && ops.len() == 1
            && matches!(reg(&ops[0]), Some((r, 1)) if r == r_idx)
        {
            return true;
        }
        if is_pure_full_write(m, &ops, r_idx) {
            return true;
        }
        if let Some((_, target)) = jcc(line) {
            if !allow_back_edge {
                return false;
            }
            if !byte_dead_after(lines, idx + 1, r_idx, set_idx, false) {
                return false;
            }
            let lbl = format!("{target}:");
            let Some(t_idx) = lines.iter().position(|l| l.trim() == lbl) else {
                return false;
            };
            if t_idx > set_idx {
                return false;
            }
            for l in &lines[t_idx + 1..set_idx] {
                if !is_instruction(l) {
                    if is_label(l) {
                        continue;
                    }
                    return false;
                }
                let Some((tm, tops)) = split(l) else {
                    return false;
                };
                if tm.starts_with("set")
                    && tops.len() == 1
                    && matches!(reg(&tops[0]), Some((r, 1)) if r == r_idx)
                {
                    return true;
                }
                if is_pure_full_write(tm, &tops, r_idx) {
                    return true;
                }
                if tops.iter().any(|op| mentions_reg(op, r_idx))
                    || tm.starts_with("call")
                    || tm.starts_with('j')
                {
                    return false;
                }
            }
            return true;
        }
        if m == "jmp" || m == "jmpq" || m.starts_with("call") {
            // An unconditional jump: follow one local target.
            if m.starts_with("call") {
                // A call reads the System V integer argument registers and
                // any register named by the call operand, so those are not
                // dead at the call even when they are caller-saved.
                const SYSV_INT_ARG_REGS: [usize; 6] = [5, 4, 2, 1, 6, 7];
                let read_by_call = SYSV_INT_ARG_REGS.contains(&r_idx)
                    || ops.iter().any(|op| mentions_reg(op, r_idx));
                return !read_by_call
                    && CALLER_SAVED_NON_RET.contains(&r_idx)
                    && byte_dead_after_call(lines, idx + 1, r_idx);
            }
            let Some(target) = ops.first().map(|o| o.trim()) else {
                return false;
            };
            if !target.starts_with(".L") || !allow_back_edge {
                return false;
            }
            let lbl = format!("{target}:");
            let Some(t_idx) = lines.iter().position(|l| l.trim() == lbl) else {
                return false;
            };
            return byte_dead_after(lines, t_idx + 1, r_idx, set_idx, false);
        }
        if IMPLICIT.iter().any(|p| m.starts_with(p)) {
            return false;
        }
        if ops.iter().any(|op| mentions_reg(op, r_idx)) {
            return false;
        }
    }
    false
}

/// After a call, caller-saved registers are dead unless read before a write.
fn byte_dead_after_call(lines: &[String], start: usize, r_idx: usize) -> bool {
    byte_dead_after(lines, start, r_idx, start, false)
}

/// M59 (`cmov_o2`): `set<cc> %r; ...; testb $1, %t; cmov[n]e ...` where `%t`
/// holds the `setcc` byte (directly or through flag-preserving copies).
/// Returns the replacement lines and the index after the last rewritten cmov.
fn try_fuse_setcc_cmov(lines: &[String], i: usize) -> Option<(Vec<String>, usize)> {
    if !is_instruction(&lines[i]) {
        return None;
    }
    let (m_set, ops_set) = split(&lines[i])?;
    let cc = m_set.strip_prefix("set")?;
    let inv_cc = invert(cc)?;
    if ops_set.len() != 1 {
        return None;
    }
    let (r_idx, 1) = reg(&ops_set[0])? else {
        return None;
    };

    // Registers that currently hold the setcc byte (zero- or sign-extended
    // copies keep bit 0).
    let mut holders: Vec<usize> = vec![r_idx];
    let mut kept: Vec<(String, bool)> = Vec::new();
    let mut k = i + 1;
    let mut test_reg = None;
    while k < lines.len() && k <= i + 8 {
        if !is_instruction(&lines[k]) {
            return None;
        }
        let (m, ops) = split(&lines[k])?;
        if m == "testb" && ops.len() == 2 && ops[0] == "$1" {
            if let Some((tr, 1)) = reg(&ops[1]) {
                if holders.contains(&tr) {
                    test_reg = Some(tr);
                    break;
                }
            }
            return None;
        }
        if !is_flag_preserving_move(m) {
            return None;
        }
        // A copy from a holder to a register makes the destination a holder.
        if ops.len() == 2 {
            if let (Some((sr, _)), Some((dr, dw))) = (reg(&ops[0]), reg(&ops[1])) {
                if holders.contains(&sr) && sr != dr {
                    holders.retain(|&h| h != dr);
                    holders.push(dr);
                    kept.push((lines[k].clone(), true));
                    k += 1;
                    continue;
                }
                if holders.contains(&dr) {
                    // Destination overwritten: no longer a holder.
                    holders.retain(|&h| h != dr);
                    if holders.is_empty() {
                        return None;
                    }
                    kept.push((lines[k].clone(), false));
                    k += 1;
                    continue;
                }
                let _ = dw;
            }
        }
        if ops
            .iter()
            .any(|op| holders.iter().any(|&h| mentions_reg(op, h)))
        {
            return None;
        }
        kept.push((lines[k].clone(), false));
        k += 1;
    }
    test_reg?;
    if k >= lines.len() {
        return None;
    }

    let mut c_end = k + 1;
    let mut rewritten_cmovs: Vec<String> = Vec::new();
    while c_end < lines.len() && rewritten_cmovs.len() < 2 && is_instruction(&lines[c_end]) {
        let (mc, ops_c) = split(&lines[c_end])?;
        let Some((is_eq, suf)) = parse_cmov_eq(mc) else {
            break;
        };
        if ops_c.len() != 2 {
            return None;
        }
        // The rewritten cmov reads its operands after the setcc and its
        // copies are removed. Keep the original sequence when either
        // operand names a holder of the condition byte.
        if ops_c
            .iter()
            .any(|op| holders.iter().any(|&h| mentions_reg(op, h)))
        {
            return None;
        }
        let new_cc = if is_eq { inv_cc } else { cc };
        rewritten_cmovs.push(format!("\tcmov{new_cc}{suf} {}, {}", ops_c[0], ops_c[1]));
        c_end += 1;
    }
    if rewritten_cmovs.is_empty() {
        return None;
    }
    if !flags_unread_after(lines, c_end) {
        return None;
    }

    // The setcc can be removed only when its byte is dead after the cmovs
    // and none of the copies kept in between is needed later. Copies of the
    // byte are kept only if their destination is live; otherwise drop them.
    let mut live_holders_after = false;
    for &h in &holders {
        if !byte_dead_after(lines, c_end, h, i, true) {
            live_holders_after = true;
        }
    }
    let mut out = Vec::new();
    if live_holders_after {
        // Keep the setcc (its value is used elsewhere) and only drop the test.
        out.push(lines[i].clone());
        out.extend(kept.iter().map(|(l, _)| l.clone()));
    } else {
        // Drop the setcc. Copies whose destination is dead afterwards are
        // dropped too; copies still live must stay only if the source lives,
        // which it does not once setcc is removed, so require them dead.
        for (line, is_copy) in &kept {
            if *is_copy {
                // A copy of the boolean byte is useless once the setcc is gone;
                // it can be dropped only when its destination is dead.
                let (_, ops) = split(line)?;
                let (dr, _) = reg(&ops[1])?;
                if !byte_dead_after(lines, c_end, dr, i, true) {
                    return None;
                }
                continue;
            }
            out.push(line.clone());
        }
    }
    out.extend(rewritten_cmovs);
    Some((out, c_end))
}

/// M55 (`-O2`, `commute_copy_o2`): fold a commutative 64-bit register ALU
/// instruction followed by a copy back to the source register
/// (`OP %s, %d; movq %d, %s`) into `OP %d, %s` when `%d` is dead afterwards.
fn commute_copy(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut guard: Option<&str> = None;
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if let Some(end) = guard {
            if t == end {
                guard = None;
            }
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        if t == "#APP" {
            guard = Some("#NO_APP");
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        if t == VOLATILE_START {
            guard = Some(VOLATILE_END);
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        let mut done = false;
        if i + 1 < lines.len() && is_instruction(&lines[i]) && is_instruction(&lines[i + 1]) {
            if let (Some((m1, o1)), Some((m2, o2))) = (split(&lines[i]), split(&lines[i + 1])) {
                let commutative = matches!(m1, "xorq" | "addq" | "andq" | "orq" | "imulq");
                if commutative && o1.len() == 2 && m2 == "movq" && o2.len() == 2 {
                    if let (Some((s, 8)), Some((d, 8)), Some((a, 8)), Some((b, 8))) =
                        (reg(&o1[0]), reg(&o1[1]), reg(&o2[0]), reg(&o2[1]))
                    {
                        if s != d && a == d && b == s && reg_dead_after(&lines, i + 2, d, true) {
                            out.push(format!("\t{m1} {}, {}", o1[1], o1[0]));
                            i += 2;
                            done = true;
                        }
                    }
                }
            }
        }
        if !done {
            out.push(lines[i].clone());
            i += 1;
        }
    }
    out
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

    #[test]
    fn m55_lea_fold_labels_looks_through_labels_and_non_ret_caller_saved_at_ret() {
        let empty = HashSet::new();
        let o1 = Options::default();
        let o2 = Options {
            lea_fold_labels_o2: true,
            ..Options::default()
        };

        // Across a block label where %r9 is overwritten after the label.
        let asm_label =
            "\tleaq -16(%rdi), %r9\n\tmovzbl (%r9), %eax\n.LBB0_1:\n\tmovq $0, %r9\n\tret\n";
        assert!(run_with(asm_label, &empty, o1).contains("leaq -16(%rdi), %r9"));
        let folded_label = run_with(asm_label, &empty, o2);
        assert!(
            !folded_label.contains("leaq") && folded_label.contains("movzbl -16(%rdi), %eax"),
            "expected lea to fold across label:\n{folded_label}"
        );

        // Non-return caller-saved %r9 dead at ret.
        let asm_ret = "\tleaq -16(%rdi), %r9\n\tmovzbl (%r9), %eax\n\tret\n";
        assert!(run_with(asm_ret, &empty, o1).contains("leaq -16(%rdi), %r9"));
        let folded_ret = run_with(asm_ret, &empty, o2);
        assert!(
            !folded_ret.contains("leaq") && folded_ret.contains("movzbl -16(%rdi), %eax"),
            "expected lea to fold when %r9 is dead at ret:\n{folded_ret}"
        );

        // Return registers %rax and %rdx MUST NOT be treated as dead at ret.
        let asm_rax = "\tleaq 16(%rdi), %rax\n\tmovl (%rax), %ecx\n\tret\n";
        assert!(
            run_with(asm_rax, &empty, o2).contains("leaq 16(%rdi), %rax"),
            "%rax is a return register and must not be folded away at ret"
        );
        let asm_rdx = "\tleaq 16(%rdi), %rdx\n\tmovl (%rdx), %ecx\n\tret\n";
        assert!(
            run_with(asm_rdx, &empty, o2).contains("leaq 16(%rdi), %rdx"),
            "%rdx is a return register and must not be folded away at ret"
        );

        // Callee-saved %rbx MUST NOT be treated as dead at ret.
        let asm_rbx = "\tleaq 16(%rdi), %rbx\n\tmovl (%rbx), %eax\n\tret\n";
        assert!(
            run_with(asm_rbx, &empty, o2).contains("leaq 16(%rdi), %rbx"),
            "callee-saved %rbx must not be folded away at ret"
        );
    }

    #[test]
    fn m55_ret_copy_sink_handles_chains_and_soundness_guards() {
        let empty = HashSet::new();
        let o2 = Options {
            ret_copy_sink_o2: true,
            ..Options::default()
        };

        // 1. Two-operand ALU chain: movzbl + andl + movq %r9, %rax.
        let asm1 = "\tmovzbl (%rdi), %r9d\n\tandl $15, %r9d\n\tmovq %r9, %rax\n\tret\n";
        let out1 = run_with(asm1, &empty, o2);
        assert!(
            out1.contains("movzbl (%rdi), %eax")
                && out1.contains("andl $15, %eax")
                && !out1.contains("movq %r9, %rax"),
            "expected ALU chain to sink into %eax:\n{out1}"
        );

        // 2. Two-operand ALU with NO pure producer (live-in %r9): must NOT rewrite.
        let asm2 = ".LBB0_1:\n\tandl $15, %r9d\n\tmovq %r9, %rax\n\tret\n";
        let mut refs = HashSet::new();
        refs.insert(".LBB0_1".to_string());
        let out2 = run_with(asm2, &refs, o2);
        assert!(
            out2.contains("andl $15, %r9d") && out2.contains("movq %r9, %rax"),
            "must not retarget two-operand ALU without its producer:\n{out2}"
        );

        // 3. Chain where intermediate instruction reads %r9 in its source operand.
        let asm3 =
            "\tmovq (%rdi), %r9\n\tmovq 8(%r9), %r9\n\taddl %r9d, %r9d\n\tmovq %r9, %rax\n\tret\n";
        let out3 = run_with(asm3, &empty, o2);
        assert!(
            out3.contains("movq (%rdi), %rax")
                && out3.contains("movq 8(%rax), %rax")
                && out3.contains("addl %eax, %eax")
                && !out3.contains("%r9"),
            "expected source mentions of %r9 in chain to rewrite to %rax:\n{out3}"
        );

        // 4. Partial-width write in chain (movb): must NOT rewrite.
        let asm4 = "\tmovl (%rdi), %r9d\n\tmovb $1, %r9b\n\tmovq %r9, %rax\n\tret\n";
        let out4 = run_with(asm4, &empty, o2);
        assert!(
            out4.contains("movq %r9, %rax"),
            "must not sink past partial-width write movb:\n{out4}"
        );

        // 5. Return register %rdx at ret: must NOT rewrite.
        let asm5 = "\tmovq (%rdi), %rdx\n\tmovq %rdx, %rax\n\tret\n";
        let out5 = run_with(asm5, &empty, o2);
        assert!(
            out5.contains("movq %rdx, %rax"),
            "must not sink %rdx at ret (second SysV return register):\n{out5}"
        );

        // 6. Referenced label via (%rip) in between: must NOT cross it.
        let asm6 =
            "\tleaq .LBB0_2(%rip), %rcx\n\tmovq (%rdi), %r9\n.LBB0_2:\n\tmovq %r9, %rax\n\tret\n";
        let out6 = run_with(asm6, &empty, o2);
        assert!(
            out6.contains("movq %r9, %rax"),
            "must not sink across label referenced via (%rip):\n{out6}"
        );
    }

    #[test]
    fn m55_commute_copy_folds_when_dest_dead_and_respects_abi() {
        let empty = HashSet::new();
        let o1 = Options::default();
        let o2 = Options {
            commute_copy_o2: true,
            ..Options::default()
        };

        // Commutative xorq + movq with dead %r8.
        let asm1 = "\txorq %rcx, %r8\n\tmovq %r8, %rcx\n\tret\n";
        assert!(run_with(asm1, &empty, o1).contains("movq %r8, %rcx"));
        let out1 = run_with(asm1, &empty, o2);
        assert!(
            out1.contains("xorq %r8, %rcx") && !out1.contains("movq %r8, %rcx"),
            "expected commutative xorq+movq fold:\n{out1}"
        );

        // Non-commutative subq must NOT fold.
        let asm2 = "\tsubq %rcx, %r8\n\tmovq %r8, %rcx\n\tret\n";
        let out2 = run_with(asm2, &empty, o2);
        assert!(
            out2.contains("subq %rcx, %r8") && out2.contains("movq %r8, %rcx"),
            "non-commutative subq must not fold:\n{out2}"
        );

        // Return register %rax as d at ret must NOT fold.
        let asm3 = "\taddq %rcx, %rax\n\tmovq %rax, %rcx\n\tret\n";
        let out3 = run_with(asm3, &empty, o2);
        assert!(
            out3.contains("addq %rcx, %rax") && out3.contains("movq %rax, %rcx"),
            "must not treat %rax as dead at ret:\n{out3}"
        );
    }

    #[test]
    fn m56_lea_fold_multi_keeps_redef_across_operandless_instructions() {
        let opts = Options {
            lea_fold_multi_o2: true,
            ..Options::default()
        };
        let empty = HashSet::new();

        // Review finding (PR #154): the path that redefines %r8 passes through
        // an operand-less instruction before the join. That redefined path must
        // still reach `.Ljoin`, so the load there must not be rewritten.
        for op in ["mfence", "nop", "cqto"] {
            let src = format!(
                "\tleaq 8(%rbx), %r8\n\ttestl %edx, %edx\n\tje .Ljoin\n\tmovq %rdi, %r8\n\t{op}\n.Ljoin:\n\tmovq (%r8), %rax\n\tret\n"
            );
            let got = run_with(&src, &empty, opts);
            assert!(
                got.contains("leaq 8(%rbx), %r8") && got.contains("movq (%r8), %rax"),
                "must not fold a use reached by a redefinition through {op}:\n{got}"
            );
        }

        // Operand-less instructions that overwrite registers (`cqto` writes
        // %rdx) reached while the `leaq` value is live reject the candidate.
        let src = "\tleaq 8(%rbx), %rdx\n\tcqto\n\tmovq (%rdx), %rax\n\tret\n";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("movq (%rdx), %rax"),
            "must not fold a use of %rdx after cqto:\n{got}"
        );
    }

    #[test]
    fn m56_lea_fold_multi_folds_across_branches_and_respects_soundness_guards() {
        let opts = Options {
            lea_fold_multi_o2: true,
            ..Options::default()
        };
        let empty = HashSet::new();

        // 1. Multi-use SIB lea across labels and conditional jumps folds all uses.
        let src = "	leaq 16(%rbx,%rcx,8), %r8
	testl %edx, %edx
	je .L1
	movq (%r8), %rax
	addq 8(%r8), %rax
	ret
.L1:
	movq 24(%r8), %rax
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            !got.contains("leaq"),
            "expected lea to fold:
{got}"
        );
        assert!(
            got.contains("16(%rbx,%rcx,8)"),
            "got:
{got}"
        );
        assert!(
            got.contains("24(%rbx,%rcx,8)"),
            "got:
{got}"
        );
        assert!(
            got.contains("40(%rbx,%rcx,8)"),
            "got:
{got}"
        );

        // 2. Prototype bug #3 (sqlite3VdbeSorterWrite): %rbp is callee-saved,
        // so a call does NOT clobber %rbp or %rbx; the post-call store folds.
        let src = "	leaq 56(%rbx), %rbp
	call flush
	movq %rax, 16(%rbp)
	movq $0, %rbp
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            !got.contains("leaq"),
            "expected callee-saved %rbp lea to fold:
{got}"
        );
        assert!(
            got.contains("movq %rax, 72(%rbx)"),
            "got:
{got}"
        );

        // 2b. Callee-saved %rbp across call with CALLER-saved base %rsi must NOT fold.
        let src = "	leaq 56(%rsi), %rbp
	call flush
	movq %rax, 16(%rbp)
	movq $0, %rbp
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 56(%rsi), %rbp"),
            "must not fold across call clobbering base:
{got}"
        );

        // 3. Prototype bug #1 (luaS_remove): loop backedge redefines %r8 before
        // reaching the use at .L1 -> must NOT fold.
        let src = "	leaq 8(%rbx), %r8
.L1:
	movq (%r8), %rax
	movq (%rax), %r8
	testq %r8, %r8
	jne .L1
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rbx), %r8"),
            "must not fold when loop redefines %r8:
{got}"
        );

        // 4. Prototype bug #2 (lua_pushvalue): non-dominating lea on one branch
        // into a join .Ljoin -> must NOT fold.
        let src = "	testl %edx, %edx
	je .Ljoin
	leaq (%rsi,%r11,8), %rsi
.Ljoin:
	movq 16(%rsi), %rax
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq (%rsi,%r11,8), %rsi"),
            "must not fold non-dominating lea:
{got}"
        );

        // 5. Partial-width write to %r8 reads upper bits -> must NOT fold.
        let src = "	leaq 8(%rbx), %r8
	movq (%r8), %rax
	movb $1, %r8b
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rbx), %r8"),
            "must not fold with partial-width write:
{got}"
        );

        // 6. Inline asm (#APP..#NO_APP) and volatile (#VOLATILE..#NO_VOLATILE) block folding.
        let src = "	leaq 8(%rbx), %r8
#APP
	nop
#NO_APP
	movq (%r8), %rax
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rbx), %r8"),
            "must not fold across #APP:
{got}"
        );

        let src = "	leaq 8(%rbx), %r8
#VOLATILE
	movq (%r8), %rax
#NO_VOLATILE
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rbx), %r8"),
            "must not fold inside #VOLATILE:
{got}"
        );

        // 7. Address-taken label in data_labels breaks dominance -> must NOT fold.
        let mut dlabels = HashSet::new();
        dlabels.insert(".Ltarget".to_string());
        let src = "	leaq 8(%rbx), %r8
.Ltarget:
	movq (%r8), %rax
	ret
";
        let got = run_with(src, &dlabels, opts);
        assert!(
            got.contains("leaq 8(%rbx), %r8"),
            "must not fold across address-taken label:
{got}"
        );

        // 8. Caller-saved %rdi live into a call -> must NOT fold.
        let src = "	leaq 8(%rbx), %rdi
	movq (%rdi), %rax
	call sink
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rbx), %rdi"),
            "must not fold when caller-saved %rdi reaches call:
{got}"
        );

        // 9. Self-referencing leaq in a loop -> must NOT fold.
        let src = ".Lloop:
	leaq 8(%rsi), %rsi
	addl (%rsi), %eax
	subl $1, %edx
	jne .Lloop
	ret
";
        let got = run_with(src, &empty, opts);
        assert!(
            got.contains("leaq 8(%rsi), %rsi"),
            "must not fold self-referencing loop lea:
{got}"
        );
    }

    #[test]
    fn m59_setcc_cmov_fusion_keeps_boolean_read_by_call() {
        let opts = Options {
            cmov_o2: true,
            ..Options::default()
        };
        let empty = HashSet::new();
        // The zero-extended boolean is the first argument of `sink`.
        let arg = "\tcmpl %esi, %edi\n\tsetl %al\n\tmovzbl %al, %edi\n\ttestb $1, %al\n\tcmovel %ecx, %ebx\n\tcall sink\n\tret\n";
        let out = run_with(arg, &empty, opts);
        assert!(out.contains("movzbl %al, %edi"), "{out}");
        assert!(out.contains("setl %al"), "{out}");
        // The boolean itself is in an argument register.
        let direct = "\tcmpl %esi, %edi\n\tsetl %sil\n\ttestb $1, %sil\n\tcmovel %ecx, %ebx\n\tcall sink\n\tret\n";
        let out = run_with(direct, &empty, opts);
        assert!(out.contains("setl %sil"), "{out}");
        // An indirect call reads the register it jumps through.
        let indirect = "\tcmpl %esi, %edi\n\tsetl %al\n\tmovzbl %al, %r10d\n\ttestb $1, %al\n\tcmovel %ecx, %ebx\n\tcall *%r10\n\tret\n";
        let out = run_with(indirect, &empty, opts);
        assert!(out.contains("movzbl %al, %r10d"), "{out}");
        // A boolean in a caller-saved register that is not an argument is
        // still dead at the call, so the fusion still applies.
        let dead = "\tcmpl %esi, %edi\n\tsetl %r10b\n\ttestb $1, %r10b\n\tcmovel %ecx, %ebx\n\tcall sink\n\tret\n";
        let out = run_with(dead, &empty, opts);
        assert!(!out.contains("setl %r10b"), "{out}");
        assert!(!out.contains("testb"), "{out}");
    }

    #[test]
    fn m60_drop_redundant_got_loads_eliminates_duplicates_and_respects_clobbers() {
        let opts = Options {
            got_addr_o2: true,
            ..Options::default()
        };
        let empty = HashSet::new();
        // Same register reloads same GOT symbol without clobber: second load dropped.
        let dup = "	movq g@GOTPCREL(%rip), %r11
	movl (%r11), %eax
	addl %edi, %eax
	movq g@GOTPCREL(%rip), %r11
	movl %eax, (%r11)
	ret
";
        let out = run_with(dup, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 1, "{out}");
        assert!(out.contains("movl %eax, (%r11)"), "{out}");

        // Caller-saved %r11 clobbered by call must NOT be reused after call.
        let across_call = "	movq g@GOTPCREL(%rip), %r11
	movl (%r11), %edi
	call foo
	movq g@GOTPCREL(%rip), %r11
	movl %eax, (%r11)
	ret
";
        let out = run_with(across_call, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 2, "{out}");

        // Callee-saved %r12 survives call, so a second load into %r12 is dropped.
        let callee_saved = "	movq g@GOTPCREL(%rip), %r12
	movl (%r12), %edi
	call foo
	movq g@GOTPCREL(%rip), %r12
	movl %eax, (%r12)
	ret
";
        let out = run_with(callee_saved, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 1, "{out}");

        // Label resets tracking.
        let with_label = "	movq g@GOTPCREL(%rip), %r11
.L1:
	movq g@GOTPCREL(%rip), %r11
	movl (%r11), %eax
	ret
";
        let out = run_with(with_label, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 2, "{out}");

        // RMW/cmp instruction whose destination register reads %rax must NOT drop the GOT load.
        let rmw_reads_dst = "	movq g@GOTPCREL(%rip), %r11
	movq g@GOTPCREL(%rip), %rax
	addq (%rax), %rax
	ret
";
        let out = run_with(rmw_reads_dst, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 2, "{out}");

        // Pure full write into %rax (movl (%rax), %eax) CAN substitute %r11 and drop the second load.
        let pure_overwrite = "	movq g@GOTPCREL(%rip), %r11
	movq g@GOTPCREL(%rip), %rax
	movl (%rax), %eax
	ret
";
        let out = run_with(pure_overwrite, &empty, opts);
        assert_eq!(out.matches("g@GOTPCREL(%rip)").count(), 1, "{out}");
        assert!(out.contains("movl (%r11), %eax"), "{out}");
    }
}
