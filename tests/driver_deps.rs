//! End-to-end tests for Step 25 part 5 dependency output: `-M`, `-MM`,
//! `-MD`, `-MMD`, `-MF`, `-MT`, `-MQ` and `-MP`, checked against the
//! behaviour of GCC and Clang.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn hcc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hcc"))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hcc-driver-deps-{}-{}-{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        let dir = Self(path);
        dir.write("inc/a.h", "#include \"b.h\"\n#define A 1\n");
        dir.write("inc/b.h", "#define B 2\n");
        dir.write(
            "d.c",
            "#include \"inc/a.h\"\n#include <stdio.h>\nint main(void) { return A; }\n",
        );
        dir.write("e.c", "int e;\n");
        fs::create_dir_all(dir.path().join(".deps")).unwrap();
        fs::create_dir_all(dir.path().join("build")).unwrap();
        dir
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|err| panic!("read {name}: {err}"))
    }

    fn exists(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(hcc())
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run hcc")
}

fn run_stdin(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(hcc())
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run hcc");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().expect("wait for hcc")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Join continuation lines and collapse spaces, so line wrapping does
/// not matter.
fn flat(text: &str) -> String {
    text.replace("\\\n", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn backends() -> Vec<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        vec!["--backend=llvm", "--backend=hcc"]
    } else {
        vec!["--backend=llvm"]
    }
}

#[test]
fn mm_lists_the_source_and_user_headers_only() {
    let dir = TempDir::new("mm");
    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "d.o: d.c inc/a.h inc/b.h");
    assert!(!dir.exists("d.o") && !dir.exists("a.out"));
}

#[test]
fn m_also_lists_system_headers() {
    let dir = TempDir::new("m");
    let out = run_in(dir.path(), &["-M", "-Iinc", "d.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = flat(&stdout(&out));
    assert!(text.starts_with("d.o: d.c inc/a.h inc/b.h "), "{text}");
    assert!(text.contains("stdio.h"), "{text}");
}

#[test]
fn mmd_with_c_writes_a_d_file_beside_the_object() {
    for backend in backends() {
        let dir = TempDir::new("mmd");
        let out = run_in(dir.path(), &[backend, "-MMD", "-Iinc", "-c", "d.c"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(dir.exists("d.o"));
        assert_eq!(flat(&dir.read("d.d")), "d.o: d.c inc/a.h inc/b.h");

        let out = run_in(
            dir.path(),
            &[backend, "-MMD", "-Iinc", "-c", "d.c", "-o", "build/x.o"],
        );
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(
            flat(&dir.read("build/x.d")),
            "build/x.o: d.c inc/a.h inc/b.h"
        );
    }
}

#[test]
fn mmd_with_link_names_the_target_after_the_output() {
    let dir = TempDir::new("link");
    let out = run_in(dir.path(), &["-MMD", "-Iinc", "d.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("d.d")), "d.o: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MMD", "-Iinc", "d.c", "-o", "prog"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("prog.d")), "prog: d.c inc/a.h inc/b.h");
}

#[test]
fn mmd_with_s_and_e() {
    let dir = TempDir::new("se");
    let out = run_in(dir.path(), &["-MMD", "-Iinc", "-S", "d.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("d.d")), "d.o: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MMD", "-Iinc", "-E", "d.c", "-o", "d.i"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    assert_eq!(flat(&dir.read("d.d")), "d.i: d.c inc/a.h inc/b.h");
}

#[test]
fn m_with_e_writes_only_dependencies() {
    let dir = TempDir::new("me");
    let out = run_in(dir.path(), &["-E", "-MM", "-Iinc", "d.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "d.o: d.c inc/a.h inc/b.h");
}

#[test]
fn mf_chooses_the_file_and_automake_style_options_work() {
    let dir = TempDir::new("mf");
    let out = run_in(
        dir.path(),
        &[
            "-MMD",
            "-MP",
            "-Iinc",
            "-c",
            "d.c",
            "-o",
            "build/x.o",
            "-MF",
            ".deps/x.Tpo",
            "-MT",
            "build/x.o",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        dir.read(".deps/x.Tpo"),
        "build/x.o: d.c inc/a.h inc/b.h\ninc/a.h:\ninc/b.h:\n"
    );

    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MF", ".deps/j.d"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    assert_eq!(flat(&dir.read(".deps/j.d")), "d.o: d.c inc/a.h inc/b.h");

    // `-M` writes to `-o` unless `-MF` is given.
    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-o", "build/m.u"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("build/m.u")), "d.o: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MF", "-"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "d.o: d.c inc/a.h inc/b.h");
}

#[test]
fn mt_and_mq_set_the_targets() {
    let dir = TempDir::new("mt");
    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MT", "a", "-MT", "b"]);
    assert_eq!(flat(&stdout(&out)), "a b: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MQ", "a b"]);
    assert_eq!(flat(&stdout(&out)), "a\\ b: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MT", "a b"]);
    assert_eq!(flat(&stdout(&out)), "a b: d.c inc/a.h inc/b.h");

    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "-MQ", "x$y"]);
    assert_eq!(flat(&stdout(&out)), "x$$y: d.c inc/a.h inc/b.h");
}

#[test]
fn special_characters_in_header_names_are_quoted() {
    let dir = TempDir::new("quote");
    dir.write("a b.h", "\n");
    dir.write("c#d.h", "\n");
    dir.write("e$f.h", "\n");
    dir.write(
        "q.c",
        "#include \"a b.h\"\n#include \"c#d.h\"\n#include \"e$f.h\"\nint q;\n",
    );
    let out = run_in(dir.path(), &["-MM", "-MP", "q.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "q.o: q.c a\\ b.h c\\#d.h e$$f.h\na\\ b.h:\nc\\#d.h:\ne$$f.h:\n"
    );
}

#[test]
fn multiple_inputs() {
    let dir = TempDir::new("multi");
    let out = run_in(dir.path(), &["-MM", "-Iinc", "-c", "d.c", "e.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "d.o: d.c inc/a.h inc/b.h\ne.o: e.c\n");

    let out = run_in(dir.path(), &["-MMD", "-Iinc", "-c", "d.c", "e.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("d.d")), "d.o: d.c inc/a.h inc/b.h");
    assert_eq!(flat(&dir.read("e.d")), "e.o: e.c");

    // One `-MF` file: the last input's rule remains.
    let out = run_in(
        dir.path(),
        &["-MMD", "-Iinc", "-c", "d.c", "e.c", "-MF", ".deps/both.d"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read(".deps/both.d")), "e.o: e.c");
}

#[test]
fn stdin_input() {
    let dir = TempDir::new("stdin");
    let source = "#include \"inc/a.h\"\nint s;\n";
    let out = run_stdin(dir.path(), &["-MM", "-Iinc", "-x", "c", "-"], source);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "-.o: inc/a.h inc/b.h");

    let out = run_stdin(dir.path(), &["-MMD", "-Iinc", "-E", "-x", "c", "-"], source);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&dir.read("-.d")), "-.o: inc/a.h inc/b.h");
}

#[test]
fn skipped_includes_are_not_listed_and_pragma_once_headers_are() {
    let dir = TempDir::new("cond");
    dir.write("inc/z.h", "int z;\n");
    dir.write("inc/p.h", "#pragma once\nint p;\n");
    dir.write(
        "g.c",
        "#if 0\n#include \"inc/z.h\"\n#endif\n#include \"inc/p.h\"\n#include \"inc/p.h\"\nint g;\n",
    );
    let out = run_in(dir.path(), &["-MM", "g.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "g.o: g.c inc/p.h");
}

#[test]
fn failed_compilation_writes_no_dependency_file() {
    let dir = TempDir::new("fail");
    dir.write("bad.c", "#include \"inc/a.h\"\nint x = ;\n");
    let out = run_in(dir.path(), &["-MMD", "-c", "bad.c"]);
    assert!(!out.status.success());
    assert!(!dir.exists("bad.d"));

    // `-MM` only preprocesses, so a syntax error does not stop it.
    let out = run_in(dir.path(), &["-MM", "bad.c"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "bad.o: bad.c inc/a.h inc/b.h");
}

#[test]
fn side_options_without_a_dependency_option_are_refused() {
    let dir = TempDir::new("side");
    let out = run_in(dir.path(), &["-MF", "x.d", "-c", "e.c"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("-MF, -MT, -MQ and -MP only work with -M, -MM, -MD or -MMD"),
        "{}",
        stderr(&out)
    );
    let out = run_in(dir.path(), &["-MMD", "-c", "e.c", "-MF"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("-MF"), "{}", stderr(&out));
}

#[test]
fn assembly_inputs() {
    let dir = TempDir::new("asm");
    dir.write("s.S", ".text\n#include \"inc/a.h\"\n");
    let out = run_in(dir.path(), &["-MM", "-Iinc", "-c", "s.S"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "s.o: s.S inc/a.h inc/b.h");
}

#[test]
fn mm_skips_object_and_archive_inputs() {
    let dir = TempDir::new("linker-inputs");
    let out = run_in(dir.path(), &["-c", "e.c", "-o", "helper.o"]);
    assert!(out.status.success(), "{}", stderr(&out));
    fs::write(dir.path().join("libh.a"), b"!<arch>\n\0\0\0\0").unwrap();
    let out = run_in(dir.path(), &["-MM", "-Iinc", "d.c", "helper.o", "libh.a"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "d.o: d.c inc/a.h inc/b.h");
}

#[test]
fn mm_with_c_from_stdin_needs_no_output_name() {
    let dir = TempDir::new("stdin-c");
    let out = run_stdin(
        dir.path(),
        &["-MM", "-Iinc", "-c", "-x", "c", "-"],
        "#include \"inc/b.h\"\nint s;\n",
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(flat(&stdout(&out)), "-.o: inc/b.h");
}

#[test]
fn dependency_file_does_not_replace_the_compiled_output() {
    let dir = TempDir::new("collide");
    let out = run_in(dir.path(), &["-MMD", "-c", "e.c", "-MF", "e.o"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let bytes = fs::read(dir.path().join("e.o")).unwrap();
    assert!(!bytes.starts_with(b"e.o: e.c"), "object was replaced");

    let out = run_in(dir.path(), &["-MMD", "-c", "e.c", "-o", "e.d"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let bytes = fs::read(dir.path().join("e.d")).unwrap();
    assert!(!bytes.starts_with(b"e.d: e.c"), "object was replaced");
}

#[test]
fn assembly_dependency_files_when_compiling_and_linking() {
    for backend in backends() {
        let dir = TempDir::new("asm-md");
        dir.write("s.S", ".text\n#include \"inc/a.h\"\n");
        let out = run_in(dir.path(), &[backend, "-MMD", "-Iinc", "-c", "s.S"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(flat(&dir.read("s.d")), "s.o: s.S inc/a.h inc/b.h");

        let out = run_in(
            dir.path(),
            &[backend, "-MMD", "-Iinc", "s.S", "d.c", "-o", "prog"],
        );
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(flat(&dir.read("prog.d")), "prog: d.c inc/a.h inc/b.h");

        // The earlier `-c` wrote `s.d`; remove it so a stale file cannot pass.
        fs::remove_file(dir.path().join("s.d")).unwrap();
        let out = run_in(dir.path(), &[backend, "-MMD", "-Iinc", "s.S", "d.c"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(flat(&dir.read("s.d")), "s.o: s.S inc/a.h inc/b.h");
    }
}

#[test]
fn dependency_file_errors_show_the_plain_system_reason() {
    let dir = TempDir::new("errors");
    let out = run_in(dir.path(), &["-MM", "e.c", "-MF", "nodir/x.d"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("cannot write the dependency file 'nodir/x.d': "),
        "{err}"
    );
    assert!(!err.contains("os error"), "{err}");
}
