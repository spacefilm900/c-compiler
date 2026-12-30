//! `--time-phases` with the own back end (M17): the back end's phase
//! times are reported on stderr, and asking for them never changes the
//! generated assembly.

use std::path::PathBuf;
use std::process::{Command, Output};

fn hcc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hcc"))
        .args(args)
        .output()
        .expect("run hcc")
}

fn source() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/backend/m16_slots.c")
        .to_string_lossy()
        .into_owned()
}

fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("hcc-time-phases-{}-{name}.s", std::process::id()))
}

fn backend_line(out: &Output) -> Option<String> {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("time-phases-backend: ").map(str::to_string))
}

#[test]
fn reports_back_end_phases_without_changing_the_assembly() {
    let src = source();
    let plain = scratch("plain");
    let timed = scratch("timed");
    let a = hcc(&[
        "-std=c11",
        "--backend=hcc",
        "-O1",
        "-S",
        &src,
        "-o",
        plain.to_str().unwrap(),
    ]);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    assert!(backend_line(&a).is_none(), "no timing unless asked for");
    let b = hcc(&[
        "-std=c11",
        "--backend=hcc",
        "-O1",
        "--time-phases",
        "-S",
        &src,
        "-o",
        timed.to_str().unwrap(),
    ]);
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let same = std::fs::read(&plain).unwrap() == std::fs::read(&timed).unwrap();
    let _ = std::fs::remove_file(&plain);
    let _ = std::fs::remove_file(&timed);
    assert!(same, "--time-phases changed the assembly");
    let line = backend_line(&b).expect("a time-phases-backend line");
    for key in [
        "\"front/read\"",
        "\"opt/gvn\"",
        "\"opt/licm\"",
        "\"opt/verify\"",
        "\"regalloc/liveness\"",
        "\"regalloc/coalesce\"",
        "\"codegen/function\"",
        "\"codegen/peephole\"",
        "\"emit\"",
        "\"top_functions\"",
    ] {
        assert!(line.contains(key), "{key} missing from {line}");
    }
    // The frontend line is still there, before the back end's.
    let err = String::from_utf8_lossy(&b.stderr);
    assert!(err.contains("time-phases: {\"lex\""), "{err}");
}

#[test]
fn the_llvm_path_prints_no_back_end_line() {
    let out = scratch("llvm");
    let r = hcc(&[
        "-std=c11",
        "--dump-ir",
        "--time-phases",
        &source(),
        "-o",
        out.to_str().unwrap(),
    ]);
    let _ = std::fs::remove_file(&out);
    assert!(r.status.success());
    assert!(backend_line(&r).is_none());
    assert!(String::from_utf8_lossy(&r.stderr).contains("time-phases: {"));
}
