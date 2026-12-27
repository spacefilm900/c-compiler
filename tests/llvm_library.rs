//! Step 21: the LLVM path writes objects and programs through the LLVM
//! library, without Clang (docs/LLVM_LIBRARY.md).
//!
//! These tests run on x86-64 Linux only. When libLLVM is not installed
//! they are skipped, unless `HCC_REQUIRE_LLVM` is set (CI sets it).

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HCC: &str = env!("CARGO_BIN_EXE_hcc");

/// A scratch directory removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hcc-llvm-lib-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.path(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn name(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn find_on_path(tool: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(tool))
        .find(|path| path.is_file())
}

/// A `PATH` directory that holds only the linker and the assembler.
fn bare_path(dir: &Dir) -> PathBuf {
    let bin = dir.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["ld", "as"] {
        let found = find_on_path(tool).unwrap_or_else(|| panic!("{tool} is needed"));
        let link = bin.join(tool);
        if !link.exists() {
            std::os::unix::fs::symlink(std::path::absolute(found).unwrap(), link).unwrap();
        }
    }
    bin
}

/// hcc with no Clang reachable: a `PATH` of only `ld` and `as`.
fn hcc(dir: &Dir, args: &[&str]) -> Output {
    Command::new(HCC)
        .args(args)
        .env("PATH", bare_path(dir))
        .env_remove("HCC_CLANG")
        .env_remove("HCC_LD")
        .env_remove("HCC_AS")
        .output()
        .expect("run hcc")
}

fn ok(dir: &Dir, args: &[&str]) {
    let out = hcc(dir, args);
    assert!(
        out.status.success(),
        "hcc {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run(program: &str) -> (Option<i32>, String) {
    let out = Command::new(program).output().expect("run program");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Whether libLLVM can be loaded; skips the test otherwise.
fn available(dir: &Dir) -> bool {
    let src = dir.write("probe.c", "int probe(void) { return 1; }\n");
    let out = hcc(dir, &["-c", &src, "-o", &dir.name("probe.o")]);
    if out.status.success() {
        return true;
    }
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("libLLVM") && std::env::var_os("HCC_REQUIRE_LLVM").is_none(),
        "hcc -c failed: {err}"
    );
    eprintln!("skipped: {err}");
    false
}

const MAIN: &str = "int printf(const char *, ...);\n\
double sqrt(double);\n\
int twice(int);\n\
int main(void) {\n\
  int sum = 0;\n\
  for (int i = 0; i < 10; i++) sum += twice(i);\n\
  printf(\"%d %.1f\\n\", sum, sqrt(2.0));\n\
  return sum == 90 ? 0 : 1;\n\
}\n";
const TWICE: &str = "int twice(int x) { return 2 * x; }\n";

#[test]
fn links_a_program_without_clang_at_every_level() {
    let dir = Dir::new("levels");
    if !available(&dir) {
        return;
    }
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);
    for level in ["-O0", "-O", "-O1", "-O2", "-O3", "-Os", "-Oz"] {
        let prog = dir.name(&format!("prog{level}"));
        ok(&dir, &["--link", level, &main, &twice, "-lm", "-o", &prog]);
        assert_eq!(run(&prog), (Some(0), "90 1.4\n".to_string()), "{level}");
    }
}

#[test]
fn writes_objects_and_assembly() {
    let dir = Dir::new("objects");
    if !available(&dir) {
        return;
    }
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);
    let obj = dir.name("twice.o");
    ok(&dir, &["-c", "-O2", &twice, "-o", &obj]);
    let bytes = std::fs::read(&obj).unwrap();
    assert_eq!(&bytes[..4], b"\x7fELF");
    let asm = dir.name("main.s");
    ok(&dir, &["-S", "-O1", &main, "-o", &asm]);
    assert!(std::fs::read_to_string(&asm).unwrap().contains("main:"));
    let prog = dir.name("prog");
    ok(&dir, &["--link", &asm, &obj, "-l", "m", "-o", &prog]);
    assert_eq!(run(&prog), (Some(0), "90 1.4\n".to_string()));
}

#[test]
fn links_ir_archives_and_preprocessed_assembly() {
    let dir = Dir::new("inputs");
    if !available(&dir) {
        return;
    }
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);
    let ll = dir.name("main.ll");
    ok(&dir, &[&main, "-o", &ll]);
    let obj = dir.name("twice.o");
    ok(&dir, &["-c", &twice, "-o", &obj]);
    let archive = dir.name("libtwice.a");
    let ar = Command::new("ar")
        .args(["rcs", &archive, &obj])
        .status()
        .unwrap();
    assert!(ar.success());
    let prog = dir.name("prog");
    let libdir = dir.0.to_string_lossy().into_owned();
    ok(
        &dir,
        &[
            "--link",
            "-O2",
            &ll,
            "-L",
            &libdir,
            "-ltwice",
            "-lm",
            "-pthread",
            "-Wl,--as-needed",
            "-o",
            &prog,
        ],
    );
    assert_eq!(run(&prog), (Some(0), "90 1.4\n".to_string()));

    if let Some(llvm_as) = find_on_path("llvm-as") {
        let bc = dir.name("main.bc");
        assert!(Command::new(llvm_as)
            .args([&ll, "-o", &bc])
            .status()
            .unwrap()
            .success());
        let prog_bc = dir.name("prog_bc");
        ok(&dir, &["--link", &bc, &archive, "-lm", "-o", &prog_bc]);
        assert_eq!(run(&prog_bc), (Some(0), "90 1.4\n".to_string()));
    }

    let asm = dir.write(
        "twice.S",
        "# helper routine\n#define SCALE 2\n.text # don't\n.globl twice\ntwice:\n  movl %edi, %eax\n  imull $SCALE, %eax\n  ret\n\
         .section .note.GNU-stack,\"\",@progbits\n",
    );
    let prog2 = dir.name("prog2");
    ok(&dir, &["--link", &main, &asm, "-lm", "-o", &prog2]);
    assert_eq!(run(&prog2), (Some(0), "90 1.4\n".to_string()));
}

#[test]
fn static_and_thread_programs_link() {
    let dir = Dir::new("static");
    if !available(&dir) {
        return;
    }
    let src = dir.write(
        "t.c",
        "#include <threads.h>\nstatic int v;\nstatic int body(void *a) { v = *(int *)a; return 0; }\n\
         int main(void) { int x = 7; thrd_t t; if (thrd_create(&t, body, &x) != thrd_success) return 1;\n\
         thrd_join(t, 0); return v; }\n",
    );
    let prog = dir.name("t");
    ok(&dir, &["--link", &src, "-o", &prog]);
    assert_eq!(run(&prog).0, Some(7));
    let stat = dir.name("s");
    ok(&dir, &["--link", "-static", &src, "-o", &stat]);
    assert_eq!(run(&stat).0, Some(7));
}

#[test]
fn reports_bad_ir_and_link_errors() {
    let dir = Dir::new("errors");
    if !available(&dir) {
        return;
    }
    let bad = dir.write("bad.ll", "this is not IR\n");
    let out = hcc(&dir, &["--link", &bad, "-o", &dir.name("x")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad.ll"));
    let missing = dir.write(
        "m.c",
        "int nowhere(void);\nint main(void) { return nowhere(); }\n",
    );
    let out = hcc(&dir, &["--link", &missing, "-o", &dir.name("y")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nowhere"));
}

#[test]
fn clang_driver_stays_selectable() {
    let dir = Dir::new("clang");
    let src = dir.write("a.c", "int main(void) { return 0; }\n");
    let out = hcc(
        &dir,
        &["--llvm-driver=clang", "--link", &src, "-o", &dir.name("a")],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot run 'clang'"));
    let out = Command::new(HCC)
        .args([
            "--llvm-driver=library",
            "--link",
            &src,
            "-o",
            &dir.name("b"),
        ])
        .env("HCC_LLVM", "/nonexistent/libLLVM.so")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("/nonexistent/libLLVM.so"));
}

#[test]
fn corpus_programs_give_the_same_results_as_clang() {
    let dir = Dir::new("corpus");
    if !available(&dir) {
        return;
    }
    let Some(clang) = find_on_path("clang") else {
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for name in ["01_return_const.c", "02_add.c", "62_hello.c"] {
        let src = root.join(name).to_string_lossy().into_owned();
        let ours = dir.name("ours");
        let theirs = dir.name("theirs");
        ok(&dir, &["--link", "-O2", &src, "-lm", "-o", &ours]);
        let built = Command::new(&clang)
            .args(["-w", "-std=c11", &src, "-lm", "-o", &theirs])
            .status()
            .unwrap();
        assert!(built.success());
        assert_eq!(run(&ours), run(&theirs), "{name}");
    }
}
