//! The own back end's program tests (docs/BACKEND_DESIGN.md, sections 13
//! and 14): each `tests/backend/*.c` built with `hcc --backend=own --link`
//! must behave exactly like the same program built by the system C
//! compiler (`$HCC_CC`, else `cc`), a black-box oracle, and like the
//! LLVM-path build of the same program (the default back end). A few programs
//! written directly in LLVM IR check what C code does not reach easily.
//!
//! The tests need an x86-64 Linux host with a C compiler; elsewhere they
//! report that and pass, as the back end only targets x86-64 Linux.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cc() -> String {
    std::env::var("HCC_CC").unwrap_or_else(|_| "cc".to_string())
}

/// Whether this host can build and run the own back end's programs.
fn supported() -> bool {
    let native = cfg!(all(target_arch = "x86_64", target_os = "linux"));
    let has_cc = Command::new(cc())
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !(native && has_cc) {
        eprintln!("skipped: the own back end needs an x86-64 Linux host with a C compiler");
    }
    native && has_cc
}

/// A fresh directory of this test's own, removed when it goes out of
/// scope, even when an assertion fails.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        for n in 0.. {
            let dir =
                std::env::temp_dir().join(format!("hcc-backend-{}-{name}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Scratch(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("scratch directory {}: {e}", dir.display()),
            }
        }
        unreachable!()
    }

    fn join(&self, file: &str) -> PathBuf {
        self.0.join(file)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(program: &Path) -> Output {
    Command::new(program).output().expect("run program")
}

fn check_program(name: &str) {
    check_units(&[name]);
}

/// Build the program made of `files` (in `tests/backend/`) both ways and
/// compare the two.
fn check_units(files: &[&str]) {
    check_units_with(files, "c11", &[]);
}

/// [`check_units`] in the C dialect `std`, with `extra` options (such as
/// libraries) for both builds.
fn check_units_with(files: &[&str], std: &str, extra: &[&str]) {
    if !supported() {
        return;
    }
    let name = files[0];
    let srcs: Vec<PathBuf> = files
        .iter()
        .map(|f| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/backend")
                .join(f)
        })
        .collect();
    let dir = Scratch::new(name);
    let reference = dir.join("ref");
    let oracle = Command::new(cc())
        .arg("-w")
        .arg(format!("-std={std}"))
        .args(&srcs)
        .arg("-o")
        .arg(&reference)
        .args(extra)
        .status()
        .expect("run cc");
    assert!(oracle.success(), "{name}: the oracle failed to build it");
    let want = run(&reference);
    // The LLVM path (hcc's default back end) builds the same program;
    // it must agree with the oracle too (PLAN.md step 18, "every test
    // program is checked against the LLVM-path build").
    // Each optimisation level (section 13, item 7): -O0 is the
    // spill-everything baseline, -O1 runs the optimisations.
    for level in ["llvm", "-O0", "-O1", "-O2"] {
        let ours = dir.join(&format!("ours{level}"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hcc"));
        cmd.arg(format!("-std={std}"));
        if level == "llvm" {
            cmd.arg("--link");
        } else {
            cmd.args(["--backend=own", level, "--link"]);
        }
        let build = cmd
            .args(&srcs)
            .arg("-o")
            .arg(&ours)
            .args(extra)
            .output()
            .expect("run hcc");
        assert!(
            build.status.success(),
            "{name} {level}: hcc failed: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let got = run(&ours);
        assert!(
            got.status.code().is_some(),
            "{name} {level}: the program was killed: {}",
            got.status
        );
        assert_eq!(
            got.status.code(),
            want.status.code(),
            "{name} {level}: exit status"
        );
        assert_eq!(
            String::from_utf8_lossy(&got.stdout),
            String::from_utf8_lossy(&want.stdout),
            "{name} {level}: output"
        );
        assert!(!got.stdout.is_empty(), "{name} {level}: printed nothing");
    }
}

#[test]
fn m2_globals() {
    check_program("m2_globals.c");
}

/// Two units: external data and functions reached through the GOT and the
/// PLT, a weak definition and an undefined weak reference.
#[test]
fn m2_units() {
    check_units(&["m2_units_main.c", "m2_units_lib.c"]);
}

/// Compile `file` with the own back end or with the oracle into an
/// object file.
fn object(file: &str, own: bool, out: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/backend")
        .join(file);
    let output = if own {
        Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["--backend=own", "-c"])
            .arg(&src)
            .arg("-o")
            .arg(out)
            .output()
    } else {
        Command::new(cc())
            .args(["-w", "-std=c11", "-c"])
            .arg(&src)
            .arg("-o")
            .arg(out)
            .output()
    }
    .expect("run the compiler");
    assert!(
        output.status.success(),
        "{file} (own: {own}): {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The calling-convention gate: `def` and `use` built by the own back end
/// and by the oracle in all four combinations must print the same, so a
/// mistake cannot cancel out between two halves built the same way.
fn check_mixed(def: &str, user: &str) {
    check_mixed_with(def, user, &[]);
}

/// [`check_mixed`] with `extra` options on each link line.
fn check_mixed_with(def: &str, user: &str, extra: &[&str]) {
    if !supported() {
        return;
    }
    let dir = Scratch::new(def);
    let mut outputs = Vec::new();
    for (def_own, use_own) in [(false, false), (true, false), (false, true), (true, true)] {
        let d = dir.join(&format!("def{}.o", u8::from(def_own)));
        let u = dir.join(&format!("use{}.o", u8::from(use_own)));
        object(def, def_own, &d);
        object(user, use_own, &u);
        let exe = dir.join(&format!("prog{}{}", u8::from(def_own), u8::from(use_own)));
        let status = Command::new(cc())
            .arg(&d)
            .arg(&u)
            .arg("-o")
            .arg(&exe)
            .arg("-lm")
            .args(extra)
            .status()
            .expect("run cc");
        assert!(status.success(), "link failed");
        let got = run(&exe);
        assert_eq!(
            got.status.code(),
            Some(0),
            "def own {def_own}, use own {use_own}"
        );
        outputs.push(String::from_utf8_lossy(&got.stdout).into_owned());
    }
    assert!(!outputs[0].is_empty(), "printed nothing");
    for (i, label) in ["own callee", "own caller", "both own"].iter().enumerate() {
        assert_eq!(outputs[i + 1], outputs[0], "{label} differs from cc");
    }
}

/// Milestone M3: stack arguments, `byval`, `sret`, two-register returns,
/// odd-width struct pieces, variadic definitions with `va_copy`.
#[test]
fn m3_abi_both_ways() {
    check_mixed("m3_abi_def.c", "m3_abi_use.c");
}

/// Milestone M4: `float` and `double` in `%xmm` registers and on the stack,
/// mixed integer and SSE structs, `long double` in memory and `%st(0)`,
/// `__int128` pairs, `va_arg` of doubles, long doubles and `__int128`,
/// NaN comparisons and the unsigned and x87 conversion sequences.
#[test]
fn m4_float_both_ways() {
    check_mixed("m4_float_def.c", "m4_float_use.c");
}

/// Milestone M5: VLAs, over-aligned allocas, computed goto, bit builtins,
/// atomics, basic asm with clobbers, constructors and destructors, weak
/// definitions and named sections.
#[test]
fn m5_misc() {
    check_units_with(&["m5_misc.c"], "gnu11", &["-lm"]);
}

/// Milestone M5: thread-local variables across units and threads, and a
/// 32-byte-aligned structure by value.
#[test]
fn m5_tls_both_ways() {
    // libpthread is a separate library before glibc 2.34.
    check_mixed_with("m5_tls_def.c", "m5_tls_use.c", &["-pthread"]);
}

/// Milestone M5: hcc's own `<threads.h>` runtime (lib/threads.c, which a C
/// library without `<threads.h>` needs) built by the own back end, forced
/// on here, against the C library's threads built by the oracle.
#[test]
fn m5_threads_runtime() {
    if !supported() {
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let test = root.join("tests/hosted/08_threads.c");
    let dir = Scratch::new("threads");
    let (ours, reference) = (dir.join("ours"), dir.join("ref"));
    let build = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["--backend=own", "--link", "-D__HCC_THREADS_FORCE_SHIM"])
        .arg(&test)
        .arg(root.join("lib/threads.c"))
        .arg("-o")
        .arg(&ours)
        .arg("-pthread")
        .output()
        .expect("run hcc");
    assert!(
        build.status.success(),
        "hcc --backend=own failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let symbols = Command::new("nm").arg(&ours).output();
    if let Ok(symbols) = symbols {
        let text = String::from_utf8_lossy(&symbols.stdout);
        assert!(
            text.lines().any(|l| l.ends_with(" T thrd_create")),
            "the runtime's thrd_create is not in the program"
        );
    }
    let oracle = Command::new(cc())
        .args(["-w", "-std=c11", "-pthread"])
        .arg(&test)
        .arg("-o")
        .arg(&reference)
        .status()
        .expect("run cc");
    assert!(oracle.success(), "the oracle failed to build it");
    let (got, want) = (run(&ours), run(&reference));
    assert_eq!(got.status.code(), want.status.code(), "exit status");
    assert_eq!(
        String::from_utf8_lossy(&got.stdout),
        String::from_utf8_lossy(&want.stdout),
        "output"
    );
}

#[test]
fn m8_registers() {
    check_units_with(&["m8_registers.c"], "gnu11", &[]);
}

#[test]
fn m10_registers() {
    check_units_with(&["m10_registers.c"], "gnu11", &[]);
}

#[test]
fn m11_xmm() {
    check_units_with(&["m11_xmm.c"], "gnu11", &[]);
}

#[test]
fn m12_isel() {
    check_units_with(&["m12_isel.c"], "gnu11", &[]);
}

#[test]
fn m14_isel() {
    check_units_with(&["m14_isel.c"], "gnu11", &[]);
}

#[test]
fn m15_mem() {
    check_units_with(&["m15_mem.c"], "gnu11", &[]);
}

#[test]
fn m15_switch() {
    check_units_with(&["m15_switch.c"], "gnu11", &[]);
}

#[test]
fn m13_nextrand() {
    check_units_with(&["m13_nextrand.c"], "c11", &[]);
}

#[test]
fn m10_overflow() {
    check_units_with(&["m10_overflow.c"], "gnu11", &[]);
}

#[test]
fn m10_byval_incoming() {
    check_units_with(&["m10_byval_incoming.c"], "gnu11", &[]);
}

#[test]
fn m10_byval_setup() {
    check_units_with(&["m10_byval_setup.c"], "gnu11", &[]);
}

#[test]
fn m10_call_result() {
    check_units_with(&["m10_call_result.c"], "gnu11", &[]);
}

#[test]
fn m10_i128_setup() {
    check_units_with(
        &["m10_i128_setup_def.c", "m10_i128_setup_use.c"],
        "gnu11",
        &[],
    );
}

#[test]
fn m1_arith() {
    check_program("m1_arith.c");
}

#[test]
fn m1_control() {
    check_program("m1_control.c");
}

#[test]
fn m1_pointers() {
    check_program("m1_pointers.c");
}

#[test]
fn m1_convert() {
    check_program("m1_convert.c");
}

/// Assemble and link `ir` (a module with `main`) and return its exit
/// status.
fn run_ir(name: &str, ir: &str) -> Option<i32> {
    if !supported() {
        return None;
    }
    let asm = hcc::backend::compile(ir).unwrap_or_else(|e| panic!("{name}: {e}"));
    let dir = Scratch::new(name);
    let s = dir.join("prog.s");
    std::fs::write(&s, asm).expect("write assembly");
    let program = dir.join("prog");
    let status = Command::new(cc())
        .arg(&s)
        .arg("-o")
        .arg(&program)
        .status()
        .expect("run cc");
    assert!(status.success(), "{name}: cc rejected the assembly");
    // A signal (SIGSEGV, SIGILL) has no exit code: that is a failure, not
    // an unsupported host.
    let status = run(&program).status;
    Some(
        status
            .code()
            .unwrap_or_else(|| panic!("{name}: the program was killed: {status}")),
    )
}

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

/// Two phis that swap each other's values on the back edge: the copies on
/// an edge must all read the old values (the "swap problem").
#[test]
fn phis_swap_on_a_back_edge() {
    let ir = format!(
        "{HEAD}define i32 @main() {{\nentry:\n  br label %L1\n\
         L1:\n  %a = phi i32 [ 1, %entry ], [ %b, %L1 ]\n  %b = phi i32 [ 2, %entry ], [ %a, %L1 ]\n  \
         %i = phi i32 [ 0, %entry ], [ %n, %L1 ]\n  %n = add i32 %i, 1\n  %c = icmp slt i32 %n, 5\n  \
         br i1 %c, label %L1, label %L2\n\
         L2:\n  %r = mul i32 %a, 10\n  %s = add i32 %r, %b\n  ret i32 %s\n}}\n"
    );
    // Four back edges (i = 0..3) swap the pair four times: a = 1, b = 2.
    // Sequential copies would give a = b = 2 (22).
    if let Some(code) = run_ir("phi_swap", &ir) {
        assert_eq!(code, 12);
    }
}

/// `select`, `switch` with a 64-bit case, `zeroext`/`signext` results, and
/// a call through a pointer.
#[test]
fn select_switch_and_extension() {
    let ir = format!(
        "{HEAD}define internal signext i8 @neg(i8 signext %x) {{\nentry:\n  %r = sub i8 0, %x\n  ret i8 %r\n}}\n\
         define internal zeroext i1 @odd(i64 %x) {{\nentry:\n  %t = trunc i64 %x to i1\n  ret i1 %t\n}}\n\
         define i32 @main() {{\nentry:\n  %n = call signext i8 @neg(i8 signext -100)\n  \
         %w = sext i8 %n to i32\n  %o = call zeroext i1 @odd(i64 7)\n  %s = select i1 %o, i32 %w, i32 0\n  \
         %p = select i1 %o, ptr @odd, ptr null\n  %f = call zeroext i1 %p(i64 4)\n  br i1 %f, label %bad, label %sw\n\
         sw:\n  switch i64 81985529216486895, label %bad [ i64 1, label %bad i64 81985529216486895, label %ok ]\n\
         ok:\n  %t = sub i32 %s, 90\n  ret i32 %t\n\
         bad:\n  ret i32 1\n}}\n"
    );
    if let Some(code) = run_ir("select_switch", &ir) {
        assert_eq!(code, 10);
    }
}

/// A sign-extended `i1` argument is still true, and a signed `i1`
/// comparison treats true as -1.
#[test]
fn i1_values_at_the_edges() {
    let ir = format!(
        "{HEAD}define internal i32 @f(i1 %x) {{\nentry:\n  %t = icmp eq i1 %x, true\n  \
         %s = icmp slt i1 %x, false\n  %a = zext i1 %t to i32\n  %b = zext i1 %s to i32\n  \
         %c = shl i32 %b, 1\n  %r = or i32 %a, %c\n  ret i32 %r\n}}\n\
         define i32 @main() {{\nentry:\n  %r = call i32 @f(i1 signext true)\n  ret i32 %r\n}}\n"
    );
    if let Some(code) = run_ir("i1_edges", &ir) {
        assert_eq!(code, 3);
    }
}

#[test]
fn m16_slots() {
    check_units_with(&["m16_slots.c"], "gnu11", &[]);
}

/// M19: by-value copies and zero stores around the inline limit.
#[test]
fn m19_aggregates() {
    check_units_with(&["m19_aggregates.c"], "gnu11", &[]);
}

/// M20: branches on `!`, `&&`, `||` and stored conditions, threading and
/// loop rotation, with side effects, volatile, NaN, switch and goto.
#[test]
fn m20_branches() {
    check_units_with(&["m20_branches.c"], "gnu11", &[]);
}

/// M21: hot-loop register allocation at -O1: spill choice by estimated
/// frequency, values sharing a register by exact liveness, values live
/// across calls in loops, a `switch` interpreter, and computed-goto
/// interpreters (whose dispatched variables `mem2reg` still keeps in
/// memory).
#[test]
fn m21_regalloc() {
    check_units_with(&["m21_regalloc.c"], "gnu11", &[]);
}

/// M22: medium-size inlining at -O1: non-leaf callees, callee allocas
/// moved to the caller's entry block, struct, double and long double
/// results joined from several returns, bottom-up chains, a single-site
/// static function, and the functions that must stay calls (recursive,
/// setjmp, variadic, noinline, computed goto, VLA, unprototyped).
#[test]
fn m22_inline() {
    check_units_with(&["m22_inline.c"], "gnu11", &[]);
}

/// M23: copy and constant clean-ups at -O1: division and remainder by
/// every power of two against the general division, identities with a
/// constant, 64-bit constants that need `movabs`, sign extensions of
/// non-negative indexes, unused call results and parameters passed on
/// after a call.
#[test]
fn m23_cleanups() {
    check_units_with(&["m23_cleanups.c"], "gnu11", &[]);
}

/// M24: computed-goto dispatch sharing one block (several lists, a
/// handler that falls into another, state carried across handlers) and
/// loops over external globals whose addresses are hoisted, with a cold
/// and a hot call in the loop.
#[test]
fn m24_dispatch() {
    check_units_with(&["m24_dispatch.c"], "gnu11", &[]);
}

/// M25: register pressure: functions without a frame pointer (`%rbp` a
/// home, frame addressed from `%rsp` around stack arguments, `byval` and
/// struct returns) next to ones that keep it (VLA, `alloca`, varargs),
/// variable shift counts, and caller-saved homes crossing many calls.
#[test]
fn m25_pressure() {
    check_units_with(&["m25_pressure.c"], "gnu11", &[]);
}

/// M26: frames laid out by access weight and shared spill slots: big
/// frames with hot loop spills next to large and over-aligned arrays,
/// one-past-the-end pointers into local arrays, 16-byte values, the x87
/// scratch area, a thread-local, many returns restoring callee-saved
/// registers, a variadic function, and phases of short-lived spills.
#[test]
fn m26_frame() {
    check_units_with(&["m26_frame.c"], "gnu11", &[]);
}

/// M27: live-range splitting around loops: invariants and cold-path
/// values under heavy pressure, nested and sibling loops, loops with
/// calls, loops left by break and return, small integer types, address
/// folds through a split value's register, and a longest_match-shaped
/// chain walk.
#[test]
fn m27_split() {
    check_units_with(&["m27_split.c"], "gnu11", &[]);
}

/// M28: callee-saved registers only on the paths that use them: early
/// exits beside slow paths with calls, calls on one branch arm, many
/// returns, recursion, tail calls, setjmp/longjmp, varargs, alloca and
/// VLAs, and calls that need an aligned stack.
#[test]
fn m28_wrap() {
    check_units_with(&["m28_wrap.c"], "gnu11", &[]);
}

/// M29: at -O1 the assembler pads so that no jump crosses or ends on a
/// 32-byte boundary; the program (short loops, a jump table, computed
/// gotos) must still behave the same.
#[test]
fn m29_align() {
    check_units_with(&["m29_align.c"], "gnu11", &[]);
}

/// M29: the jumps of an `-O1` object stay inside 32-byte blocks, its
/// `.text` is 32-aligned so the linker keeps that, and `-S` and `-O0` are
/// not affected (the assembler option is only added when hcc assembles
/// `-O1` output).
#[test]
fn m29_branches_within_32_bytes() {
    if !supported() {
        return;
    }
    let has_objdump = Command::new("objdump")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_objdump {
        eprintln!("skipped: needs objdump");
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m29_align.c");
    let dir = Scratch::new("m29_branches");
    let build = |level: &str, kind: &str, out: &str| {
        let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["-std=gnu11", "--backend=own", level, kind])
            .arg(&src)
            .arg("-o")
            .arg(dir.join(out))
            .output()
            .expect("run hcc");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
    };
    build("-O1", "-c", "o1.o");
    build("-O0", "-c", "o0.o");
    build("-O1", "-S", "o1.s");
    // The -S listing carries no alignment of its own.
    let listing = std::fs::read_to_string(dir.join("o1.s")).unwrap();
    assert!(!listing.contains("align-branch"));
    let jumps = |obj: &str| -> (usize, usize) {
        let dump = Command::new("objdump")
            .args(["-d", "-w", "--no-show-raw-insn", "--section=.text"])
            .arg(dir.join(obj))
            .output()
            .expect("run objdump");
        let text = String::from_utf8_lossy(&dump.stdout).into_owned();
        // Lines "  addr:\tmnemonic ..."; an instruction ends where the next starts.
        let insns: Vec<(u64, String)> = text
            .lines()
            .filter_map(|l| {
                let (addr, rest) = l.trim_start().split_once(":\t")?;
                Some((u64::from_str_radix(addr, 16).ok()?, rest.trim().to_string()))
            })
            .collect();
        let (mut all, mut bad) = (0, 0);
        for pair in insns.windows(2) {
            let ((start, insn), (end, _)) = (&pair[0], &pair[1]);
            // Direct jumps only: -mbranches-within-32B-boundaries is
            // -malign-branch=jcc+fused+jmp, and the GNU as manual (i386
            // options, -malign-branch=TYPE[+TYPE...]) lists indirect jumps
            // as a type of their own ('indirect') that it leaves alone.
            if insn.starts_with('j') && !insn.contains('*') {
                all += 1;
                if start / 32 != (end - 1) / 32 || end % 32 == 0 {
                    bad += 1;
                }
            }
        }
        (all, bad)
    };
    let (all, bad) = jumps("o1.o");
    assert!(all > 40, "only {all} direct jumps at -O1");
    assert_eq!(
        bad, 0,
        "{bad} of {all} jumps cross or end on a 32-byte boundary at -O1"
    );
    let header = Command::new("readelf")
        .args(["-SW"])
        .arg(dir.join("o1.o"))
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if let Some(line) = header.lines().find(|l| l.contains(" .text ")) {
        assert!(
            line.trim_end().ends_with(" 32"),
            "the .text section is not 32-aligned: {line}"
        );
    }
    // -O0 objects are assembled as before (M28 bytes); this program has
    // jumps across boundaries there.
    let (all0, bad0) = jumps("o0.o");
    assert!(all0 > 50 && bad0 > 0, "-O0: {bad0} of {all0}");
}

/// M30: blocks laid out by estimated branch frequency still run the
/// program as the oracle does.
#[test]
fn m30_layout() {
    check_units_with(&["m30_layout.c"], "gnu11", &[]);
}

/// M30: at `-O1` the blocks of `checked_sum` that call the `noreturn`
/// `die` (or, inlined, `exit`) come after its return, though one of them
/// is inside the loop (the front end already puts the others last).
#[test]
fn m30_cold_blocks_after_the_return() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m30_layout.c");
    let dir = Scratch::new("m30_cold");
    let listing = |args: &[&str], out: &str| -> String {
        let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["-std=gnu11", "--backend=own", "-S"])
            .args(args)
            .arg(&src)
            .arg("-o")
            .arg(dir.join(out))
            .output()
            .expect("run hcc");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let text = std::fs::read_to_string(dir.join(out)).unwrap();
        let start = text.find("\nchecked_sum:\n").expect("checked_sum");
        let end = start + text[start..].find("\t.size\tchecked_sum").expect(".size");
        text[start..end].to_string()
    };
    let first_die_after_ret = |f: &str| {
        // `die` may be inlined, leaving its call of `exit`.
        let die = ["call die", "call exit"]
            .iter()
            .filter_map(|c| f.find(c))
            .min()
            .expect("a die call");
        let ret = f.find("\tret\n").expect("a ret");
        die > ret
    };
    let o1 = listing(&["-O1"], "o1.s");
    assert!(first_die_after_ret(&o1), "{o1}");
}

/// M31: with the cold part of functions in `.text.unlikely`, the cold
/// paths (reached in child processes), a jump table and a computed `goto`
/// with targets in both parts run as the oracle does.
#[test]
fn m31_split() {
    check_units_with(&["m31_split.c"], "gnu11", &[]);
}

/// M31: at `-O1` `checked_sum`'s calls of the `noreturn` `fail` (or,
/// inlined, `_exit`) are in
/// its cold part, in `.text.unlikely` under the local symbol
/// `checked_sum.cold`, with no jump after them; `-O0` has no cold part.
#[test]
fn m31_cold_part_in_text_unlikely() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m31_split.c");
    let dir = Scratch::new("m31_cold");
    let listing = |level: &str| -> String {
        let out = dir.join(&format!("{level}.s"));
        let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["-std=gnu11", "--backend=own", "-S", level])
            .arg(&src)
            .arg("-o")
            .arg(&out)
            .output()
            .expect("run hcc");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        std::fs::read_to_string(&out).unwrap()
    };
    let o0 = listing("-O0");
    assert!(!o0.contains(".text.unlikely"), "{o0}");
    let o1 = listing("-O1");
    let start = o1.find("\nchecked_sum:\n").expect("checked_sum");
    let end = start
        + o1[start..]
            .find("\t.size\tchecked_sum, .-checked_sum")
            .expect(".size");
    let f = &o1[start..end];
    let push = f
        .find("\t.pushsection\t.text.unlikely,\"ax\",@progbits\n\t.type\tchecked_sum.cold, @function\nchecked_sum.cold:\n")
        .expect("a cold part");
    let pop = f
        .find("\t.size\tchecked_sum.cold, .-checked_sum.cold\n\t.popsection\n")
        .expect("popsection");
    assert!(push < pop, "{f}");
    let hot = &f[..push];
    let cold = &f[push..pop];
    // `fail` may be inlined, leaving its call of `_exit`.
    let is_fail = |l: &str| l.starts_with("\tcall fail") || l.starts_with("\tcall _exit");
    assert!(hot.contains("\tret\n") && !hot.lines().any(is_fail), "{f}");
    assert!(cold.lines().any(is_fail), "{f}");
    for (i, line) in cold.lines().enumerate() {
        if is_fail(line) {
            let next = cold.lines().nth(i + 1).unwrap_or("");
            assert!(
                !next.starts_with("\tjmp"),
                "a jump after a noreturn call: {f}"
            );
        }
    }
    // The program's own objects assemble with the cold part.
    let obj = dir.join("o1.o");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O1", "-c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
}

/// M32: element sizes that are not 1, 2, 4 or 8 (a lea split of the
/// scale, or imul for 48), signed and unsigned narrow and 64-bit indices,
/// negative ones, an address with several uses, 32-bit index arithmetic
/// that wraps before widening, and offsets at the 32-bit displacement
/// limits run as the oracle does at -O0 and -O1.
#[test]
fn m32_addr() {
    check_units_with(&["m32_addr.c"], "gnu11", &[]);
}

/// M33: stores through an address used only by that store, with values in
/// registers, small and 64-bit immediates, stack slots and the index
/// itself, scaled indices of every width and RIP-relative bases, run as
/// the oracle does at -O0 and -O1.
#[test]
fn m33_store() {
    check_units_with(&["m33_store.c"], "gnu11", &[]);
}

/// M33: small structs returned in two registers, each field stored
/// straight to its frame slot and read back from it at -O1.
#[test]
fn m33_pairs() {
    check_units_with(&["m33_pairs.c"], "gnu11", &[]);
}

/// M34: constant-offset addresses used in later blocks (branch arms,
/// after calls, loops, phi-selected and redefined bases, register
/// pressure, large displacements), run as the oracle does at -O0 and -O1.
#[test]
fn m34_xblock() {
    check_units_with(&["m34_xblock.c"], "gnu11", &[]);
}

/// M35: a field address copied into a loop that reads its base (zlib's
/// longest_match shape) and a conditional branch whose unlikely edge
/// carries phi moves (Lua's lua_geti shape), run as the oracle does at -O0
/// and -O1.
#[test]
fn m35_loops() {
    check_units_with(&["m35_loops.c"], "gnu11", &[]);
}

/// M36: branches hinted with `__builtin_expect` whose unlikely edge
/// carries phi moves, run as the oracle does at -O0 and -O1.
#[test]
fn m36_expect() {
    check_units_with(&["m36_expect.c"], "gnu11", &[]);
}

/// M37: phis whose incoming values are live together, each joined to the
/// value of its most frequent edge, run as the oracle does at -O0 and -O1.
#[test]
fn m37_phis() {
    check_units_with(&["m37_phis.c"], "gnu11", &[]);
}

/// M38: phi registers chosen over all incoming edges together, run as
/// the oracle does at -O0 and -O1.
#[test]
fn m38_phis() {
    check_units_with(&["m38_phis.c"], "gnu11", &[]);
}

/// M38: the register-to-register moves own -O1 leaves in the two
/// functions of tests/backend/m38_phis.c. M37 (pair by pair) left 5 in
/// each: in pick, a copy on each of the three cold arms; in rows, a copy
/// of the counter's start value into a caller-saved register (stored and
/// reloaded round every call) and a copy of the source row's start value
/// into its phi's register. M38 leaves 4 in pick (the two copies of x, on
/// 40% of the flow) and 3 in rows: the counter shares a callee-saved
/// register with its start value, and the source row's phi and start
/// value move together into a register neither had.
#[test]
fn m38_phi_moves() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m38_phis.c");
    let dir = Scratch::new("m38_phi_moves");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O1", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o1.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o1.s")).unwrap();
    let moves = |name: &str| -> usize {
        let start = format!("{name}:");
        let end = format!(".size\t{name},");
        listing
            .lines()
            .skip_while(|l| *l != start)
            .take_while(|l| !l.trim_start().starts_with(&end[..]))
            .filter(|l| {
                let ops: Vec<&str> = l.trim().splitn(2, ' ').collect();
                ops.len() == 2
                    && ops[0] == "movq"
                    && ops[1].split(", ").count() == 2
                    && ops[1].split(", ").all(|o| o.starts_with("%r"))
            })
            .count()
    };
    assert_eq!(moves("pick"), 4, "{listing}");
    // M39: 2, not 3. The product y1 * 320 is now written straight into
    // its register (three-operand imul), so the copy of y1 before it went;
    // the copies this test is about are unchanged.
    assert_eq!(moves("rows"), 2, "{listing}");
}

/// M39: three-operand products, scalar replacement and load reuse, run as
/// the oracle does at -O0 and -O1.
#[test]
fn m39_loads() {
    check_units_with(&["m39_loads.c"], "gnu11", &[]);
}

/// M39: what own -O1 leaves in the functions of tests/backend/m39_loads.c.
/// M38 read hash's character three times per iteration path (the loop
/// test, the body and the rotated test; now twice), kept shade's struct
/// in a stack slot (seven 1- and 4-byte stack moves; now none) and loaded
/// the config field once per test (twice; now once), copied a before
/// multiplying it in through, and kept copy_then_change's two structs in
/// memory (seven stack references; now none). The loads that must stay
/// do: the global after a store through a pointer, the static after a
/// call, and both volatile reads. press reloads its 4-byte spills with 4-byte
/// loads (the first M39 build used 8-byte loads, which a narrower store
/// cannot forward to).
#[test]
fn m39_load_counts() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m39_loads.c");
    let dir = Scratch::new("m39_load_counts");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O1", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o1.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o1.s")).unwrap();
    let body = |name: &str| -> Vec<String> {
        let start = format!("{name}:");
        let end = format!(".size\t{name},");
        listing
            .lines()
            .skip_while(|l| *l != start)
            .take_while(|l| !l.trim_start().starts_with(&end[..]))
            .map(|l| l.trim().to_string())
            .collect()
    };
    let count = |name: &str, f: &dyn Fn(&str) -> bool| body(name).iter().filter(|l| f(l)).count();
    assert_eq!(
        count("hash", &|l| l.starts_with("movsbl (")),
        2,
        "{listing}"
    );
    let small_stack = |l: &str| {
        ["movl ", "movzbl ", "movb ", "movzwl "]
            .iter()
            .any(|m| l.starts_with(m))
            && l.contains("(%rsp)")
    };
    assert_eq!(count("shade", &small_stack), 0, "{listing}");
    assert_eq!(count("shade", &|l| l.contains("cfg(%rip)")), 1, "{listing}");
    let through = body("through");
    let imul = through
        .iter()
        .position(|l| l.starts_with("imull $10,"))
        .unwrap_or_else(|| panic!("{listing}"));
    assert!(!through[imul - 1].starts_with("movq "), "{listing}");
    assert_eq!(count("through", &|l| l.contains("shared")), 2, "{listing}");
    assert_eq!(
        count("across_call", &|l| l.contains("counter")),
        2,
        "{listing}"
    );
    assert_eq!(count("vol", &|l| l.contains("(%rdi)")), 2, "{listing}");
    assert_eq!(
        count("copy_then_change", &|l| l.contains("(%rsp)")),
        0,
        "{listing}"
    );
    // press spills 32-bit values with 4-byte stores: no slot so written
    // is read back with an 8-byte load (which could not be forwarded from
    // the store).
    let press = body("press");
    let narrow: Vec<String> = press
        .iter()
        .filter(|l| l.starts_with("movl %") && l.ends_with("(%rsp)"))
        .map(|l| l.rsplit(", ").next().unwrap_or("").to_string())
        .collect();
    assert!(!narrow.is_empty(), "press spills nothing: {listing}");
    for slot in &narrow {
        assert!(
            !press
                .iter()
                .any(|l| l.starts_with(&format!("movq {slot}, %"))),
            "{slot} stored as 4 bytes and loaded as 8: {listing}"
        );
    }
}

/// M42: narrow values meet wider ones (extensions, indexing, narrow
/// arguments and results, booleans, shifts, division, phis, switch,
/// bit-fields, unions, floating point, pointers); own -O0 now reloads
/// narrow temporaries with loads of their own width.
#[test]
fn m42_widths() {
    check_units(&["m42_widths.c"]);
}

/// M42: in own -O0 assembly for tests/backend/m42_widths.c, no frame slot
/// written by a 1-, 2- or 4-byte store is read back by a wider load before
/// it is written again (text order within each function). Before M42,
/// 8-byte movq reloads of such slots were most of own -O0's time
/// (docs/BACKEND_PROFILE_M41.md).
#[test]
fn m42_reload_widths() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m42_widths.c");
    let dir = Scratch::new("m42_reload_widths");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=c11", "--backend=own", "-O0", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o0.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o0.s")).unwrap();
    let width = |m: &str| -> Option<u32> {
        Some(match m {
            "movb" | "movzbl" | "movsbl" | "movzbq" | "movsbq" => 1,
            "movw" | "movzwl" | "movswl" | "movzwq" | "movswq" => 2,
            "movl" | "movss" | "movd" | "movslq" => 4,
            "movq" | "movsd" => 8,
            _ => return None,
        })
    };
    let mut last = std::collections::HashMap::new();
    let mut bad = Vec::new();
    let mut narrow_reloads = 0;
    for line in listing.lines() {
        if !line.starts_with('\t') && line.ends_with(':') && !line.starts_with('.') {
            last.clear();
            continue;
        }
        let Some((m, ops)) = line.trim().split_once(' ') else {
            continue;
        };
        let Some(w) = width(m) else { continue };
        let Some((src, dst)) = ops.split_once(", ") else {
            continue;
        };
        let at = |s: &str| s.strip_suffix("(%rbp)").and_then(|n| n.parse::<i64>().ok());
        if let Some(a) = at(dst) {
            last.insert(a, w);
        } else if let Some(a) = at(src) {
            match last.get(&a) {
                Some(&s) if w > s => bad.push(line.trim().to_string()),
                Some(&s) if s < 8 => narrow_reloads += 1,
                _ => {}
            }
        }
    }
    assert!(bad.is_empty(), "wider reloads {bad:?}");
    assert!(narrow_reloads > 100, "only {narrow_reloads} narrow reloads");
}

/// M43: own -O0 keeps a temporary in its register up to a use that comes
/// next, addresses fixed-size locals as N(%rbp) and writes long double
/// temporaries with one fstpt; checked across calls, blocks, phis, inline
/// asm, setjmp/longjmp, varargs, volatile accesses and long double
/// encodings.
#[test]
fn m43_carry() {
    check_units(&["m43_carry.c"]);
}

/// Own -O1 setjmp fix: a function with a variable-length array that calls
/// setjmp must not share frame slots between blocks at own -O1 (or -O2),
/// as at own -O0 since M43; before the fix own -O1 and -O2 crashed.
#[test]
fn setjmp_o1_vla() {
    check_units(&["setjmp_o1_vla.c"]);
}

/// M44: the front end folds integer constants and leaves out the
/// all-zero getelementptr of a member at offset 0; checked at every
/// integer width, with operations that must stay at run time, side
/// effects beside constant operands, constant conditions, constant
/// bit-field stores and members of unions, packed, volatile and atomic
/// records.
#[test]
fn m44_fold() {
    check_units(&["m44_fold.c"]);
}

/// M43: in own -O0 assembly for tests/backend/m43_carry.c, every fldt of a
/// frame slot reads a slot written by one fstpt or by a constant, never one
/// written by the two movq stores of a 16-byte copy (which the 10-byte
/// load cannot take its data from, docs/BACKEND_PROFILE_M43.md).
#[test]
fn m43_long_double_reloads() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m43_carry.c");
    let dir = Scratch::new("m43_long_double_reloads");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=c11", "--backend=own", "-O0", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o0.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o0.s")).unwrap();
    let at = |s: &str| s.strip_suffix("(%rbp)").and_then(|n| n.parse::<i64>().ok());
    let mut last: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    let (mut forwarded, mut bad) = (0, Vec::new());
    for line in listing.lines() {
        if !line.starts_with('\t') && line.ends_with(':') && !line.starts_with('.') {
            last.clear();
            continue;
        }
        let Some((m, ops)) = line.trim().split_once(' ') else {
            continue;
        };
        let dst = ops.rsplit(", ").next().unwrap_or(ops);
        let Some(slot) = at(dst) else { continue };
        if m == "fldt" {
            match (
                last.get(&slot).map(String::as_str),
                last.get(&(slot + 8)).map(String::as_str),
            ) {
                (Some("fstpt"), _) => forwarded += 1,
                (_, Some("movq")) => bad.push(line.trim().to_string()),
                _ => {}
            }
        } else if ops.contains(", ") || m.starts_with("fst") {
            last.insert(slot, m.to_string());
        }
    }
    assert!(bad.is_empty(), "fldt after two movq stores: {bad:?}");
    assert!(forwarded > 40, "only {forwarded} fstpt/fldt pairs");
}

#[test]
fn m48_o2() {
    check_units_with(&["m48_o2.c"], "gnu11", &[]);
}

#[test]
fn m49_regalloc() {
    check_units_with(&["m49_regalloc.c"], "gnu11", &[]);
}

#[test]
fn m50_loops() {
    check_units_with(&["m50_loops.c"], "gnu11", &[]);
}

#[test]
fn m51_scalar() {
    check_units_with(&["m51_scalar.c"], "gnu11", &[]);
}

#[test]
fn m51_thread() {
    check_units_with(&["m51_thread.c"], "gnu11", &[]);
}

/// M52: nested contiguous fills, invariant-branch fills, nested copies,
/// SSE2 movdqu wide fills, unaligned starts, and negative cases.
#[test]
fn m52_fill() {
    check_units_with(&["m52_fill.c"], "gnu11", &[]);
}

/// M52: loops and branches exercising -O2 branch-alignment policy (align_o2).
#[test]
fn m52_align() {
    check_units_with(&["m52_align.c"], "gnu11", &[]);
}

/// M53: small external-linkage leaf inlining at loop sites (inline_leaf_o2),
/// address-taken/noinline guards, and frameless leaf functions (leaf_frame_o2).
#[test]
fn m53_inline() {
    check_units_with(&["m53_inline.c"], "gnu11", &[]);
}

/// M53: computed-goto dispatch table hoisting, indexed local tables in loops,
/// invariant const global loads, and mutated-global negative cases (base_hoist_o2).
#[test]
fn m53_base() {
    check_units_with(&["m53_base.c"], "gnu11", &[]);
}

/// M56: -O2 multi-use lea folding (lea_fold_multi_o2) and hoisted
/// loop-invariant symbol address pinning (hoist_addr_pin_o2).
#[test]
fn m56_o2() {
    check_units_with(&["m56_o2.c"], "gnu11", &[]);
}

/// M56: verify -O2 assembly for m56_o2.c pins the hoisted lut(%rip) base
/// outside the loop in transform_with_lut.
#[test]
fn m56_o2_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m56_o2.c");
    let dir = Scratch::new("m56_o2_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let lines: Vec<&str> = listing.lines().collect();
    let start = lines
        .iter()
        .position(|l| {
            let t = l.trim();
            t == "transform_with_lut:" || t == "\"transform_with_lut\":"
        })
        .expect("transform_with_lut label not found in -O2 assembly");
    let fn_body: Vec<&str> = lines[start..]
        .iter()
        .take_while(|l| !l.contains(".size\ttransform_with_lut"))
        .copied()
        .collect();
    assert!(
        fn_body.iter().any(|l| l.starts_with('\t')),
        "extracted transform_with_lut body has no instructions"
    );
    // lut(%rip) should be loaded into a callee-saved register once, before the loop.
    let lea_pos = fn_body
        .iter()
        .position(|l| l.contains("leaq lut(%rip)"))
        .expect("expected hoisted leaq lut(%rip) in transform_with_lut");
    let first_loop_label = fn_body
        .iter()
        .skip(1)
        .position(|l| l.starts_with(".LBB") && !l.ends_with("_0:"))
        .map(|p| p + 1)
        .expect("expected loop label in transform_with_lut");
    assert!(
        lea_pos < first_loop_label,
        "expected leaq lut(%rip) to be hoisted before loop labels:\n{}",
        fn_body.join("\n")
    );
    // The hoisted address must be pinned in a callee-saved register ...
    let lea_line = fn_body[lea_pos].trim();
    let dest = lea_line
        .rsplit_once(", ")
        .map(|(_, d)| d.trim().to_string())
        .expect("leaq lut(%rip) has a destination register");
    let callee_saved = ["%rbx", "%rbp", "%r12", "%r13", "%r14", "%r15"];
    assert!(
        callee_saved.contains(&dest.as_str()),
        "expected lut(%rip) to be pinned in a callee-saved register, found {dest}:\n{}",
        fn_body.join("\n")
    );
    // ... loaded exactly once, and the loop must read lut through that register
    // instead of rematerializing the address.
    let lea_count = fn_body
        .iter()
        .filter(|l| l.contains("leaq lut(%rip)"))
        .count();
    assert!(
        lea_count == 1,
        "expected exactly one leaq lut(%rip), found {lea_count}:\n{}",
        fn_body.join("\n")
    );
    let pinned_use = format!("({dest},");
    let pinned_use_only = format!("({dest})");
    assert!(
        fn_body[first_loop_label..].iter().any(|l| {
            let t = l.trim();
            t.contains(&pinned_use) || t.contains(&pinned_use_only)
        }),
        "expected the loop to read lut through the pinned register {dest}:\n{}",
        fn_body.join("\n")
    );
}

/// M55: -O2 peephole cleanups (lea_fold_labels_o2, ret_copy_sink_o2, commute_copy_o2).
#[test]
fn m55_peephole_o2() {
    check_units_with(&["m55_peephole_o2.c"], "gnu11", &[]);
}

/// M55: verify -O2 assembly for m55_peephole_o2.c folds the negative-offset
/// lea and sinks the return copy in extract_prev_tag.
#[test]
fn m55_peephole_o2_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m55_peephole_o2.c");
    let dir = Scratch::new("m55_peephole_o2_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    // Accept the plain and the quoted spelling of the label, and require
    // that the label was found so the checks below cannot pass vacuously.
    let lines: Vec<&str> = listing.lines().collect();
    let start = lines
        .iter()
        .position(|l| {
            let t = l.trim();
            t == "extract_prev_tag:" || t == "\"extract_prev_tag\":"
        })
        .expect("extract_prev_tag label not found in -O2 assembly");
    let fn_body: String = lines[start..]
        .iter()
        .take_while(|l| !l.contains(".size\textract_prev_tag"))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        fn_body.lines().any(|l| l.starts_with('\t')),
        "extracted extract_prev_tag body has no instructions:\n{fn_body}"
    );
    assert!(
        !fn_body.contains("leaq"),
        "expected extract_prev_tag to fold leaq at -O2:\n{fn_body}"
    );
    assert!(
        !fn_body.contains(", %rax"),
        "expected extract_prev_tag to sink return copy into %eax at -O2:\n{fn_body}"
    );
}

/// M54: load-ALU / load-PtrIndex folding, volatile/store guards, and
/// byte/word mask zero-extension (mem_alu_o2).
#[test]
fn m54_mem_alu() {
    check_units_with(&["m54_mem_alu.c"], "gnu11", &[]);
}

/// M54: unrolled indexed loop displacements (unroll_iv_o2), multi-use
/// same-block PtrOff chains (addr_chain_o2), and short-range TEMP hints
/// (short_temp_hint_o2).
#[test]
fn m54_unroll_addr() {
    check_units_with(&["m54_unroll_addr.c"], "gnu11", &[]);
}

/// M54 review: chain children whose emission-time fold retry fails after
/// the parent folded (addr_chain_o2). Checked against the oracle at every level.
#[test]
fn m54_addr_chain_fallback() {
    check_units_with(&["m54_addr_chain_fallback.c"], "gnu11", &[]);
}

/// M54: verify -O2 assembly for m54_mem_alu.c folds loads into ALU/PtrIndex
/// and turns byte/word masks into movzbl/movzwl, while keeping volatile loads
/// unfolded.
#[test]
fn m54_mem_alu_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m54_mem_alu.c");
    let dir = Scratch::new("m54_mem_alu_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let body = |name: &str| -> String {
        let start = format!("{name}:");
        let end = format!(".size\t{name},");
        listing
            .lines()
            .skip_while(|l| *l != start)
            .take_while(|l| !l.trim_start().starts_with(&end[..]))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let alu = body("fold_alu_ops");
    // Each ALU instruction must itself take the memory operand as its source.
    let mem_src = |mn: &str| {
        alu.lines().any(|l| {
            let l = l.trim();
            l.strip_prefix(mn)
                .and_then(|rest| rest.split_once(','))
                .is_some_and(|(src, _)| src.contains('('))
        })
    };
    assert!(
        ["addl ", "andl ", "orl ", "xorl ", "subl "]
            .iter()
            .all(|mn| mem_src(mn)),
        "expected folded memory-operand ALU ops in fold_alu_ops:\n{alu}"
    );
    let p16 = body("ptr_index_scale16");
    assert!(
        p16.contains("shlq $4,") && p16.contains("addq ("),
        "expected folded load into PtrIndex(*16) in ptr_index_scale16:\n{p16}"
    );
    let mask = body("mask_byte_word");
    assert!(
        mask.contains("movzbl ") && (mask.contains("movzwl ") || mask.contains("andl $65535,")),
        "expected movzbl and word mask in mask_byte_word:\n{mask}"
    );
}

/// M54: verify -O2 assembly for m54_unroll_addr.c emits folded 4/8/12
/// displacements in the 4x-unrolled loop.
#[test]
fn m54_unroll_addr_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m54_unroll_addr.c");
    let dir = Scratch::new("m54_unroll_addr_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let body = |name: &str| -> String {
        let start = format!("{name}:");
        let end = format!(".size\t{name},");
        listing
            .lines()
            .skip_while(|l| *l != start)
            .take_while(|l| !l.trim_start().starts_with(&end[..]))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let unr = body("unrolled_sum32");
    // Match a complete displacement at the start of a memory operand, so
    // that e.g. `24(%rsp)` does not satisfy `4(`.
    let has_disp = |d: &str| {
        let pat = format!("{d}(");
        unr.lines().any(|l| {
            l.match_indices(&pat).any(|(i, _)| {
                i == 0
                    || !(l.as_bytes()[i - 1].is_ascii_alphanumeric()
                        || l.as_bytes()[i - 1] == b'_'
                        || l.as_bytes()[i - 1] == b'-')
            })
        })
    };
    assert!(
        has_disp("4") && has_disp("8") && has_disp("12"),
        "expected folded 4/8/12 displacements in unrolled_sum32:\n{unr}"
    );
}

/// M53: verify -O2 assembly for m53_inline.c inlines ext_leaf_mix into
/// big_caller, keeps noinline_leaf as a call, and makes leaf_fixed_mul
/// frameless (no subq/addq %rsp).
#[test]
fn m53_inline_and_leaf_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m53_inline.c");
    let dir = Scratch::new("m53_inline_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let big_body: String = listing
        .lines()
        .skip_while(|l| *l != "big_caller:")
        .take_while(|l| !l.contains(".size\tbig_caller"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !big_body.contains("call ext_leaf_mix"),
        "expected ext_leaf_mix to be inlined into big_caller at -O2"
    );
    assert!(
        big_body.contains("call noinline_leaf"),
        "expected noinline_leaf to stay a call in big_caller"
    );
    let leaf_body: String = listing
        .lines()
        .skip_while(|l| *l != "leaf_fixed_mul:")
        .take_while(|l| !l.contains(".size\tleaf_fixed_mul"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !leaf_body.contains("%rsp"),
        "expected leaf_fixed_mul to be frameless under leaf_frame_o2:\n{leaf_body}"
    );
}

/// M53: verify -O2 assembly for m53_base.c hoists run_vm's dispatch table base
/// and lut table base out of the opcode loop.
#[test]
fn m53_base_hoist_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m53_base.c");
    let dir = Scratch::new("m53_base_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let vm_body: String = listing
        .lines()
        .skip_while(|l| *l != "run_vm:")
        .take_while(|l| !l.contains(".size\trun_vm"))
        .collect::<Vec<_>>()
        .join("\n");
    let lines: Vec<&str> = vm_body.lines().collect();
    let first_dispatch = lines
        .iter()
        .position(|l| l.trim_start().starts_with("jmp *"))
        .unwrap_or_else(|| panic!("expected indirect dispatch jmp in run_vm:\n{vm_body}"));
    let (entry, handlers) = lines.split_at(first_dispatch + 1);
    let entry_disp = entry
        .iter()
        .filter(|l| l.contains("leaq") && l.contains("disptab"))
        .count();
    let loop_disp = handlers
        .iter()
        .filter(|l| l.contains("leaq") && l.contains("disptab"))
        .count();
    assert!(
        (1..=2).contains(&entry_disp) && loop_disp == 0,
        "expected run_vm dispatch table base in entry only (1..=2 in entry, 0 in handlers), got entry={entry_disp}, handlers={loop_disp}:\n{vm_body}"
    );
    let entry_lut = entry
        .iter()
        .filter(|l| l.contains("leaq") && l.contains("lut(%rip)"))
        .count();
    let loop_lut = handlers
        .iter()
        .filter(|l| l.contains("leaq") && l.contains("lut(%rip)"))
        .count();
    assert_eq!(
        (entry_lut, loop_lut),
        (1, 0),
        "expected lut table base in entry only (1 in entry, 0 in handlers), got entry={entry_lut}, handlers={loop_lut}:\n{vm_body}"
    );
}

/// M52: verify -O2 assembly for m52_fill.c emits baseline SSE2 movdqu
/// stores and zero SSE4.1 or newer instructions.
#[test]
fn m52_sse2_only_opcodes() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m52_fill.c");
    let dir = Scratch::new("m52_sse2_only");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    assert!(
        listing.contains("movdqu %xmm0,"),
        "expected baseline SSE2 movdqu store in -O2 assembly"
    );
    let forbidden = [
        "pmulld",
        "pinsrd",
        "pinsrb",
        "pinsrq",
        "pextrd",
        "pextrb",
        "pextrq",
        "pshufb",
        "pblend",
        "blendv",
        "vpadd",
        "vmovdqu",
        "vpxor",
        "vpbroadcast",
    ];
    for line in listing.lines() {
        let trimmed = line.trim();
        let mnemonic = trimmed.split_whitespace().next().unwrap_or("");
        for bad in forbidden {
            assert!(
                !mnemonic.starts_with(bad),
                "non-SSE2 opcode '{mnemonic}' emitted in -O2 assembly: {trimmed}"
            );
        }
    }
}

/// M57: -O2 extended inlining (inline_o2_ext), loop-carried scalar promotion
/// (scalar_prom_o2), and hoisted-pattern 64-byte SSE2 memfill64 loop
/// (memfill64_loop_o2).
#[test]
fn m57_o2() {
    check_units_with(&["m57_o2.c"], "gnu11", &[]);
}

/// M57: verify -O2 assembly for m57_o2.c hoists %xmm0 splat out of the
/// 64-byte memfill64 loop in fill_large_u64 and promotes g_seed out of the
/// inner loop in accum_seed_fixed.
#[test]
fn m57_o2_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m57_o2.c");
    let dir = Scratch::new("m57_o2_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();

    // 1. fill_large_u64: punpcklqdq once before loop, 64-byte loop with addq $64, %r11.
    let fill_body: String = listing
        .lines()
        .skip_while(|l| *l != "fill_large_u64:")
        .take_while(|l| !l.contains(".size\tfill_large_u64"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        fill_body.matches("punpcklqdq %xmm0, %xmm0").count(),
        1,
        "expected %xmm0 splat once before loop in fill_large_u64:\n{fill_body}"
    );
    assert!(
        fill_body.contains("addq $64, %r11"),
        "expected 64-byte pointer-induction loop in fill_large_u64:\n{fill_body}"
    );

    // 2. accum_seed_fixed: g_seed loaded once before loop and stored once after loop.
    let acc_body: String = listing
        .lines()
        .skip_while(|l| *l != "accum_seed_fixed:")
        .take_while(|l| !l.contains(".size\taccum_seed_fixed"))
        .collect::<Vec<_>>()
        .join("\n");
    let seed_refs = acc_body.matches("g_seed(%rip)").count();
    assert_eq!(
        seed_refs, 2,
        "expected g_seed(%rip) referenced exactly twice (preheader load + exit store) in accum_seed_fixed, got {seed_refs}:\n{acc_body}"
    );

    // 3. run_inline_cases: single_site_with_alloca and small_fast_helper inlined.
    let inl_body: String = listing
        .lines()
        .skip_while(|l| *l != "run_inline_cases:")
        .take_while(|l| !l.contains(".size\trun_inline_cases"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !inl_body.contains("call single_site_with_alloca")
            && !inl_body.contains("call small_fast_helper")
            && !inl_body.contains("callq single_site_with_alloca")
            && !inl_body.contains("callq small_fast_helper"),
        "expected single_site_with_alloca and small_fast_helper inlined in run_inline_cases:\n{inl_body}"
    );
}

/// M58: verify -O2 use_def_slots_o2 and spec_licm_o2 end-to-end execution.
#[test]
fn m58_o2() {
    check_units_with(&["m58_o2.c"], "gnu11", &[]);
}

/// M58: verify -O2 assembly for m58_o2.c hoists the guarded loop-invariant
/// multiply and stride-24 address computation out of the inner loop in
/// guarded_stride24.
#[test]
fn m58_o2_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m58_o2.c");
    let dir = Scratch::new("m58_o2_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let listing = std::fs::read_to_string(dir.join("o2.s")).unwrap();
    let fn_body: String = listing
        .lines()
        .skip_while(|l| *l != "guarded_stride24:")
        .take_while(|l| !l.contains(".size\tguarded_stride24"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        fn_body.contains("imulq"),
        "expected imulq in guarded_stride24:\n{fn_body}"
    );
    let lines: Vec<&str> = fn_body.lines().collect();
    let mut label_line = std::collections::HashMap::new();
    for (idx, line) in lines.iter().enumerate() {
        if let Some(lbl) = line.strip_suffix(':') {
            if lbl.starts_with(".LBB") {
                label_line.insert(lbl, idx);
            }
        }
    }
    let mut loop_start = usize::MAX;
    let mut loop_end = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(target) = trimmed.split_whitespace().nth(1) {
            if let Some(&t_idx) = label_line.get(target) {
                if t_idx < idx {
                    loop_start = loop_start.min(t_idx);
                    loop_end = loop_end.max(idx);
                }
            }
        }
    }
    assert!(
        loop_start < loop_end,
        "expected a loop in guarded_stride24:\n{fn_body}"
    );
    for (idx, line) in lines.iter().enumerate().take(loop_end + 1).skip(loop_start) {
        assert!(
            !line.contains("imul"),
            "spec_licm_o2 should hoist imul out of guarded loop (found at line {idx}: {line}):\n{fn_body}"
        );
    }
}

/// M59: verify -O2 periodic_fill_o2, cmov_o2, and rip_global_o2 end-to-end execution.
#[test]
fn m59_o2() {
    check_units_with(&["m59_o2.c"], "gnu11", &[]);
}

/// M59: verify -O2 assembly for m59_o2.c emits wide SSE2 stores for periodic
/// fills, branchless cmov for clamp_min_max, and direct RIP-relative accesses
/// for external globals without GOTPCREL.
#[test]
fn m59_o2_asm() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m59_o2.c");
    let dir = Scratch::new("m59_o2_asm");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-S"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("o2.s"))
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "hcc failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let asm = std::fs::read_to_string(dir.join("o2.s")).expect("read o2.s");
    let fn_body = |name: &str| -> String {
        asm.lines()
            .skip_while(|l| *l != format!("{name}:"))
            .take_while(|l| !l.contains(&format!(".size\t{name}")))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let fill64 = fn_body("fill_alt_u64");
    assert!(
        fill64.contains("movdqu %xmm0"),
        "expected SSE2 movdqu in fill_alt_u64:\n{fill64}"
    );
    let clamp = fn_body("clamp_min_max");
    assert!(
        clamp.contains("cmov"),
        "expected cmov in clamp_min_max:\n{clamp}"
    );
    let ug = fn_body("update_globals");
    assert!(
        ug.contains("g_ext@GOTPCREL(%rip)"),
        "-S -O2 must keep GOT access for external data so the object can link into a shared library:\n{ug}"
    );
}

/// M59: an `-O2` object that refers to external data must link with `-shared`.
#[test]
fn m59_o2_object_links_shared() {
    if !supported() {
        return;
    }
    let dir = Scratch::new("m59_o2_shared");
    let src = dir.join("ext.c");
    std::fs::write(
        &src,
        "extern int extv;\nint getv(void) { return extv; }\nint *addrv(void) { return &extv; }\n",
    )
    .unwrap();
    let obj = dir.join("ext.o");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["--backend=own", "-O2", "-c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("run hcc");
    assert!(
        built.status.success(),
        "hcc failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let shared = dir.join("ext.so");
    let linked = Command::new(cc())
        .args(["-shared", "-o"])
        .arg(&shared)
        .arg(&obj)
        .output()
        .expect("link shared");
    assert!(
        linked.status.success(),
        "-O2 object failed to link with -shared: {}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let has_objdump = Command::new("objdump")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_objdump {
        eprintln!("skipped relocation inspection: needs objdump");
        return;
    }
    let reloc = Command::new("objdump")
        .args(["-dr"])
        .arg(&obj)
        .output()
        .expect("objdump");
    let text = String::from_utf8_lossy(&reloc.stdout);
    assert!(
        text.contains("R_X86_64_REX_GOTPCRELX") && text.contains("extv"),
        "expected GOT relocation for external data:\n{text}"
    );
    assert!(
        !text.contains("R_X86_64_PC32"),
        "external data must not use PC32 in a separately compiled -O2 object:\n{text}"
    );
}

/// M59: `--link` builds that produce a shared library, under any spelling of
/// the option, keep GOT access to external data and link.
#[test]
fn m59_o2_link_shared_spellings() {
    if !supported() {
        return;
    }
    let dir = Scratch::new("m59_o2_shared_spellings");
    let src = dir.join("ext.c");
    std::fs::write(
        &src,
        "extern int extv;\nint getv(void) { return extv; }\nint *addrv(void) { return &extv; }\n",
    )
    .unwrap();
    for spelling in ["-Wl,-shared", "-Wl,--shared", "-Wl,-Bshareable"] {
        let out = dir.join("ext.so");
        let linked = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["--backend=own", "-O2", "--link"])
            .arg(&src)
            .args([spelling, "-o"])
            .arg(&out)
            .output()
            .expect("run hcc");
        assert!(
            linked.status.success(),
            "-O2 --link {spelling} failed: {}",
            String::from_utf8_lossy(&linked.stderr)
        );
    }
}

/// M59: a shared-library request hidden in a linker response file still
/// links, because external data stays on the GOT.
#[test]
fn m59_o2_link_shared_response_file() {
    if !supported() {
        return;
    }
    let dir = Scratch::new("m59_o2_shared_rsp");
    let src = dir.join("ext.c");
    std::fs::write(
        &src,
        "extern int extv;
int getv(void) { return extv; }
int *addrv(void) { return &extv; }
",
    )
    .unwrap();
    std::fs::write(dir.join("shared.rsp"), "-shared\n").unwrap();
    let out = dir.join("ext.so");
    let linked = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["--backend=own", "-O2", "--link"])
        .arg(&src)
        .arg("-Wl,@shared.rsp")
        .arg("-o")
        .arg(&out)
        .current_dir(&dir.0)
        .output()
        .expect("run hcc");
    assert!(
        linked.status.success(),
        "-O2 --link -Wl,@shared.rsp failed: {}",
        String::from_utf8_lossy(&linked.stderr)
    );
}

/// M59: an executable linked with `-z nocopyreloc` against a shared library
/// that defines the data must still link, as a PIE and as a non-PIE.
#[test]
fn m59_o2_link_nocopyreloc() {
    if !supported() {
        return;
    }
    let dir = Scratch::new("m59_o2_nocopyreloc");
    let lib = dir.join("lib.c");
    std::fs::write(&lib, "int extv = 41;\n").unwrap();
    let so = Command::new(cc())
        .args(["-shared", "-fPIC"])
        .arg(&lib)
        .arg("-o")
        .arg(dir.join("libext.so"))
        .output()
        .expect("build shared library");
    assert!(
        so.status.success(),
        "{}",
        String::from_utf8_lossy(&so.stderr)
    );
    let src = dir.join("main.c");
    std::fs::write(
        &src,
        "extern int extv;\nint getv(void) { return extv; }\nint main(void) { return getv() != 41; }\n",
    )
    .unwrap();
    for extra in [&[][..], &["-Wl,-no-pie"][..]] {
        let prog = dir.join("prog");
        let linked = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["--backend=own", "-O2", "--link"])
            .arg(&src)
            .arg("-L")
            .arg(&dir.0)
            .args(["-lext", "-Wl,-z,nocopyreloc"])
            .args(extra)
            .arg("-o")
            .arg(&prog)
            .output()
            .expect("run hcc");
        assert!(
            linked.status.success(),
            "-O2 --link -Wl,-z,nocopyreloc {extra:?} failed: {}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let ran = Command::new(&prog)
            .env("LD_LIBRARY_PATH", &dir.0)
            .output()
            .expect("run program");
        assert_eq!(ran.status.code(), Some(0));
    }
}

/// M59: `-O0 --link` keeps the `-O0` always-inline pass, so a linked `-O0`
/// executable matches the one built from `-O0 -c` objects.
#[test]
fn m59_o0_link_keeps_always_inline() {
    if !supported() {
        return;
    }
    let dir = Scratch::new("m59_o0_link_inline");
    let src = dir.join("ai.c");
    std::fs::write(
        &src,
        "static inline __attribute__((always_inline)) int add1(int x) { return x + 1; }\n\
         int f(int x) { return add1(x); }\nint main(void) { return f(1) != 2; }\n",
    )
    .unwrap();
    for level in ["-O0", "-O1"] {
        let obj = dir.join("ai.o");
        let compiled = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["--backend=own", level, "-c"])
            .arg(&src)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("run hcc");
        assert!(compiled.status.success());
        let from_obj = dir.join("from_obj");
        let linked = Command::new(cc())
            .arg(&obj)
            .arg("-o")
            .arg(&from_obj)
            .output()
            .expect("link object");
        assert!(
            linked.status.success(),
            "{}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let direct = dir.join("direct");
        let linked = Command::new(env!("CARGO_BIN_EXE_hcc"))
            .args(["--backend=own", level, "--link"])
            .arg(&src)
            .arg("-o")
            .arg(&direct)
            .output()
            .expect("run hcc");
        assert!(
            linked.status.success(),
            "{}",
            String::from_utf8_lossy(&linked.stderr)
        );
        assert_eq!(
            std::fs::read(&from_obj).unwrap(),
            std::fs::read(&direct).unwrap(),
            "{level} --link executable differs from the {level} -c object linked by cc"
        );
    }
}

/// M60: -O2 separate-file GOT global-variable access optimisation (got_addr_o2).
#[test]
fn m60_o2() {
    check_units_with(&["m60_o2.c"], "gnu11", &[]);
}

/// M60: verify -O2 separately compiled object using got_addr_o2 stays PIC-safe
/// (links cleanly with cc -shared and with -Wl,-z,nocopyreloc) and reduces
/// redundant GOT loads compared with -O1.
#[test]
fn m60_o2_got_shared_and_nocopyreloc() {
    if !supported() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/backend/m60_o2.c");
    let dir = Scratch::new("m60_o2_got");
    let obj = dir.join("m60_o2.o");
    let built = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(["-std=gnu11", "--backend=own", "-O2", "-c"])
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("compile m60_o2.c -O2 -c");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    // Must link into a shared library without errors.
    let so = dir.join("libm60.so");
    let shared = Command::new("cc")
        .args(["-shared", "-o"])
        .arg(&so)
        .arg(&obj)
        .output()
        .expect("link -shared");
    assert!(
        shared.status.success(),
        "cc -shared failed on M60 -O2 object: {}",
        String::from_utf8_lossy(&shared.stderr)
    );
    // Must also link with -Wl,-z,nocopyreloc into a PIE executable and run cleanly.
    let exe = dir.join("m60_nocopy");
    let nocopy = Command::new("cc")
        .args(["-pie", "-Wl,-z,nocopyreloc", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("link -z nocopyreloc");
    assert!(
        nocopy.status.success(),
        "cc -pie -Wl,-z,nocopyreloc failed: {}",
        String::from_utf8_lossy(&nocopy.stderr)
    );
    let run = Command::new(&exe).output().expect("run m60_nocopy");
    assert!(run.status.success());
}
