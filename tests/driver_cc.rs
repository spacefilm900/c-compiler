//! End-to-end tests for Step 25 PR 2 standard `cc` driver defaults:
//! default linking to `a.out` (`a.exe` on Windows), `-c`/`-S` default names,
//! multiple inputs, object linking, `.ll`/`.bc` refusal, `-pthread` with `-c`,
//! and object-file rejection on `--dump-ir`/`-E`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
            "hcc-driver-cc-{}-{}-{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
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

fn run_prog(path: &Path) -> i32 {
    Command::new(path)
        .status()
        .expect("run built program")
        .code()
        .expect("exit code")
}

fn default_exe() -> &'static str {
    if cfg!(windows) {
        "a.exe"
    } else {
        "a.out"
    }
}

fn llvm_library_available(dir: &Path) -> bool {
    let probe = dir.join("_probe.c");
    fs::write(&probe, "int _p(void) { return 0; }\n").unwrap();
    let out = run_in(dir, &["-c", "_probe.c"]);
    let _ = fs::remove_file(&probe);
    let _ = fs::remove_file(dir.join("_probe.o"));
    if out.status.success() {
        return true;
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let missing =
        stderr.contains("cannot find libLLVM") || stderr.contains("cannot find the LLVM library");
    if missing && std::env::var_os("HCC_REQUIRE_LLVM").is_none() {
        return false;
    }
    panic!("LLVM library probe failed: {stderr}");
}

#[test]
fn default_link_and_object_workflow_llvm() {
    let dir = TempDir::new("llvm");
    if !llvm_library_available(dir.path()) {
        return;
    }
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(
        sub.join("a.c"),
        "int helper(void); int main(void) { return helper(); }\n",
    )
    .unwrap();
    fs::write(dir.path().join("b.c"), "int helper(void) { return 42; }\n").unwrap();

    // 1. Default link of two C files -> a.out / a.exe
    let out = run_in(dir.path(), &["sub/a.c", "b.c"]);
    assert!(
        out.status.success(),
        "default link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exe = dir.path().join(default_exe());
    assert!(exe.is_file(), "expected {}", exe.display());
    assert_eq!(run_prog(&exe), 42);

    // 2. -c with multiple inputs -> a.o, b.o in current directory; then link objects with -oFILE
    let out = run_in(dir.path(), &["-c", "sub/a.c", "b.c", "-lm", "-L."]);
    assert!(
        out.status.success(),
        "-c multi failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("a.o").is_file());
    assert!(dir.path().join("b.o").is_file());

    let out = run_in(dir.path(), &["a.o", "b.o", "-olinked"]);
    assert!(
        out.status.success(),
        "object link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let linked_name = if cfg!(windows) && !dir.path().join("linked").is_file() {
        "linked.exe"
    } else {
        "linked"
    };
    assert_eq!(run_prog(&dir.path().join(linked_name)), 42);

    // 3. -S default name in current directory
    let out = run_in(dir.path(), &["-S", "sub/a.c"]);
    assert!(
        out.status.success(),
        "-S failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("a.s").is_file());

    // 4. Passing an object file to --dump-ir or -E gives the clear object-file error
    let out = run_in(dir.path(), &["--dump-ir", "a.o"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("this is an object file, not C source"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 5. Refusing to overwrite input with default output
    let out = run_in(dir.path(), &["-c", "a.o"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to overwrite"));

    // 6. Refusing .ll / .bc link output with --dump-ir hint
    let out = run_in(dir.path(), &["b.c", "-o", "b.ll"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--dump-ir"));
}

#[test]
fn pthread_with_c_defines_reentrant() {
    let dir = TempDir::new("pthread");
    if !llvm_library_available(dir.path()) {
        return;
    }
    fs::write(
        dir.path().join("p.c"),
        "#ifndef _REENTRANT\n#error missing _REENTRANT\n#endif\nint main(void) { return _REENTRANT; }\n",
    )
    .unwrap();
    let out = run_in(dir.path(), &["-c", "-pthread", "p.c"]);
    assert!(
        out.status.success(),
        "-c -pthread failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("p.o").is_file());
    let out = run_in(dir.path(), &["p.o", "-pthread", "-o", "pprog"]);
    assert!(
        out.status.success(),
        "link p.o failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let prog = if cfg!(windows) && !dir.path().join("pprog").is_file() {
        dir.path().join("pprog.exe")
    } else {
        dir.path().join("pprog")
    };
    assert_eq!(run_prog(&prog), 1);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn default_link_and_object_workflow_own_backend() {
    let dir = TempDir::new("own");
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(
        sub.join("a.c"),
        "int helper(void); int main(void) { return helper(); }\n",
    )
    .unwrap();
    fs::write(dir.path().join("b.c"), "int helper(void) { return 27; }\n").unwrap();

    // 1. Default link without --link -> a.out
    let out = run_in(dir.path(), &["--backend=hcc", "sub/a.c", "b.c"]);
    assert!(
        out.status.success(),
        "own default link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(run_prog(&dir.path().join("a.out")), 27);

    // 2. -c multiple inputs -> a.o, b.o; then link objects
    let out = run_in(dir.path(), &["--backend=hcc", "-c", "sub/a.c", "b.c"]);
    assert!(
        out.status.success(),
        "own -c failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("a.o").is_file());
    assert!(dir.path().join("b.o").is_file());
    let out = run_in(
        dir.path(),
        &["--backend=hcc", "a.o", "b.o", "-o", "own_prog"],
    );
    assert!(
        out.status.success(),
        "own object link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(run_prog(&dir.path().join("own_prog")), 27);

    // 3. -S default name
    let out = run_in(dir.path(), &["--backend=hcc", "-S", "sub/a.c"]);
    assert!(
        out.status.success(),
        "own -S failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("a.s").is_file());

    // 4. .ll output refused
    let out = run_in(dir.path(), &["--backend=hcc", "b.c", "-o", "b.ll"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--dump-ir"));
}

#[test]
fn dumps_and_preprocess_refuse_to_overwrite_their_input() {
    let dir = TempDir::new("dump-overwrite");
    let source = "int x;\n";
    for stage in [
        "--dump-ir",
        "-E",
        "--dump-tokens",
        "--dump-ast",
        "--dump-sema",
    ] {
        fs::write(dir.path().join("a.c"), source).unwrap();
        let out = run_in(dir.path(), &[stage, "a.c", "-o", "a.c"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{stage} -o a.c should be refused: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to overwrite"));
        assert_eq!(fs::read_to_string(dir.path().join("a.c")).unwrap(), source);

        // `-o -` and a different output name still work.
        let out = run_in(dir.path(), &[stage, "a.c", "-o", "-"]);
        assert!(out.status.success(), "{stage} -o - failed");
        let out = run_in(dir.path(), &[stage, "a.c", "-o", "a.out.txt"]);
        assert!(out.status.success(), "{stage} -o a.out.txt failed");
    }
    // An output that is a symlink to the input is refused too.
    #[cfg(unix)]
    {
        fs::write(dir.path().join("a.c"), source).unwrap();
        std::os::unix::fs::symlink("a.c", dir.path().join("link.ll")).unwrap();
        let out = run_in(dir.path(), &["--dump-ir", "a.c", "-o", "link.ll"]);
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(fs::read_to_string(dir.path().join("a.c")).unwrap(), source);
    }
}

#[test]
fn werror_and_w_across_modes() {
    let dir = TempDir::new("werror-modes");
    fs::write(
        dir.path().join("warn.c"),
        "int main(void) { int c = 'ab'; return c - c; }\n",
    )
    .unwrap();
    fs::write(dir.path().join("ok.c"), "int helper(void) { return 0; }\n").unwrap();

    let out = run_in(dir.path(), &["-Werror", "-c", "warn.c"]);
    assert_eq!(out.status.code(), Some(1), "expected -Werror -c failure");
    assert!(!dir.path().join("warn.o").exists());

    let out = run_in(dir.path(), &["-Werror", "warn.c", "-o", "prog"]);
    assert_eq!(out.status.code(), Some(1), "expected -Werror link failure");

    let out = run_in(dir.path(), &["-Werror", "-c", "ok.c", "warn.c"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected -Werror multi-input -c failure"
    );

    let out = run_in(dir.path(), &["-w", "-Werror", "-c", "warn.c"]);
    assert!(
        out.status.success(),
        "-w -Werror -c failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).trim().is_empty());

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let out = run_in(
            dir.path(),
            &["--backend=hcc", "-Werror", "-c", "warn.c", "-o", "own.o"],
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected own -Werror -c failure"
        );
        let out = run_in(
            dir.path(),
            &["--backend=hcc", "-Werror", "warn.c", "-o", "own_prog"],
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected own -Werror link failure"
        );
        let out = run_in(
            dir.path(),
            &["--backend=hcc", "-w", "-Werror", "warn.c", "-o", "own_prog"],
        );
        assert!(
            out.status.success(),
            "own -w -Werror link failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn cpath_stdin_x_and_probes_end_to_end() {
    let dir = TempDir::new("cpath-stdin-probes");
    let inc = dir.path().join("inc");
    fs::create_dir_all(&inc).unwrap();
    fs::write(inc.join("from_cpath.h"), "#define CPATH_VAL 42\n").unwrap();
    fs::write(
        dir.path().join("plain_c"),
        "#include <from_cpath.h>\nint main(void) { return CPATH_VAL - 42; }\n",
    )
    .unwrap();

    let exe = if cfg!(windows) { "prog.exe" } else { "prog" };
    let out = Command::new(hcc())
        .current_dir(dir.path())
        .env("CPATH", &inc)
        .args(["-x", "c", "plain_c", "-o", exe])
        .output()
        .expect("run hcc");
    assert!(
        out.status.success(),
        "CPATH + -x c link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.path().join(exe))
        .output()
        .expect("run prog");
    assert!(run.status.success());

    fs::write(
        dir.path().join("wp.c"),
        "int main(void) { return WP_VAL - 7; }\n",
    )
    .unwrap();
    let out = run_in(dir.path(), &["-Wp,-DWP_VAL=7", "wp.c", "-o", exe]);
    assert!(
        out.status.success(),
        "-Wp,-D failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    for flag in ["-dumpmachine", "-dumpversion", "--print-search-dirs"] {
        let out = run_in(dir.path(), &[flag]);
        assert!(out.status.success(), "{flag} failed");
        assert!(!String::from_utf8_lossy(&out.stdout).trim().is_empty());
    }
    let out = run_in(dir.path(), &["-v"]);
    assert!(out.status.success(), "-v failed");
    assert!(!String::from_utf8_lossy(&out.stderr).trim().is_empty());

    let out = run_in(dir.path(), &["-Wl,--as-needed"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no input file"));
}

#[test]
fn assemble_s_and_s_files() {
    let dir = TempDir::new("asm-c");
    // Generate valid host assembly from a tiny C file with -S, then assemble it with -c.
    fs::write(
        dir.path().join("helper.c"),
        "int add_one(int x) { return x + 1; }\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("main.c"),
        "int add_one(int);\nint main(void) { return add_one(41) - 42; }\n",
    )
    .unwrap();
    let out = run_in(dir.path(), &["-S", "helper.c", "-o", "helper.s"]);
    assert!(
        out.status.success(),
        "-S failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_in(dir.path(), &["-c", "helper.s"]);
    assert!(
        out.status.success(),
        "-c helper.s failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("helper.o").exists());

    let asm_body = fs::read_to_string(dir.path().join("helper.s")).unwrap();
    fs::write(
        dir.path().join("helper_pp.S"),
        format!("#ifdef ENABLE_HELPER\n{asm_body}#endif\n"),
    )
    .unwrap();
    let out = run_in(
        dir.path(),
        &["-DENABLE_HELPER", "-c", "helper_pp.S", "-o", "helper_pp.o"],
    );
    assert!(
        out.status.success(),
        "-c helper_pp.S failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exe = if cfg!(windows) { "prog.exe" } else { "prog" };
    let out = run_in(dir.path(), &["main.c", "helper_pp.o", "-o", exe]);
    assert!(
        out.status.success(),
        "link with assembled .o failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(dir.path().join(exe))
        .output()
        .expect("run prog");
    assert!(run.status.success());

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let out = run_in(
            dir.path(),
            &["--backend=hcc", "-c", "helper.s", "-o", "own_helper.o"],
        );
        assert!(
            out.status.success(),
            "own -c helper.s failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = run_in(
            dir.path(),
            &[
                "--backend=hcc",
                "-DENABLE_HELPER",
                "-c",
                "helper_pp.S",
                "-o",
                "own_pp.o",
            ],
        );
        assert!(
            out.status.success(),
            "own -c helper_pp.S failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = run_in(
            dir.path(),
            &["--backend=hcc", "main.c", "own_pp.o", "-o", "own_prog"],
        );
        assert!(
            out.status.success(),
            "own link with assembled .o failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let run = Command::new(dir.path().join("own_prog"))
            .output()
            .expect("run own_prog");
        assert!(run.status.success());
    }
}

#[test]
fn assembler_options_are_refused_where_they_cannot_apply() {
    let dir = TempDir::new("wa-refused");
    fs::write(dir.path().join("prog.c"), "int f(void) { return 1; }\n").unwrap();
    let out = run_in(dir.path(), &["-S", "prog.c", "-o", "prog.s"]);
    assert!(
        out.status.success(),
        "-S failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // C input: -c, linking, -S, -E and mixed -c are refused with exit status 2.
    for args in [
        vec!["-Wa,--noexecstack", "-c", "prog.c"],
        vec!["-Wa,--noexecstack", "prog.c", "-o", "prog"],
        vec!["-Wa,--noexecstack", "-S", "prog.c", "-o", "prog2.s"],
        vec!["-Wa,--noexecstack", "-E", "prog.c"],
        vec!["-Wa,--noexecstack", "-c", "prog.s", "prog.c"],
        vec!["-Wa,--noexecstack", "-x", "c", "-c", "prog.s"],
    ] {
        let out = run_in(dir.path(), &args);
        assert_eq!(out.status.code(), Some(2), "{args:?} should be refused");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("-Wa, passes options to the assembler"),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!dir.path().join("prog.o").exists());

    // Assembly input with -c still accepts -Wa, except on Windows when the
    // LLVM library assembles the file itself and cannot take assembler options.
    let windows_library = cfg!(windows)
        && std::env::var_os("HCC_AS").is_none()
        && std::env::var_os("HCC_CLANG").is_none();
    for args in [
        vec!["-Wa,--noexecstack", "-c", "prog.s", "-o", "prog_s.o"],
        vec![
            "-x",
            "assembler",
            "-Wa,--noexecstack",
            "-c",
            "prog.s",
            "-o",
            "prog_x.o",
        ],
    ] {
        let out = run_in(dir.path(), &args);
        if windows_library {
            assert_eq!(
                out.status.code(),
                Some(2),
                "{args:?} should be refused on Windows"
            );
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("-Wa, cannot be passed on"),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        } else {
            assert!(
                out.status.success(),
                "{args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let out = run_in(
            dir.path(),
            &[
                "--backend=hcc",
                "-Wa,--noexecstack",
                "-c",
                "prog.c",
                "-o",
                "own.o",
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "own -Wa, with C input should be refused"
        );
        let out = run_in(
            dir.path(),
            &[
                "--backend=hcc",
                "-Wa,--noexecstack",
                "-c",
                "prog.s",
                "-o",
                "own_s.o",
            ],
        );
        assert!(
            out.status.success(),
            "own -Wa, -c prog.s failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn dump_macros_without_preprocess_only_is_ignored_like_gcc() {
    let dir = TempDir::new("dm-no-e");
    fs::write(dir.path().join("prog.c"), "int main(void) { return 0; }\n").unwrap();
    let out = run_in(dir.path(), &["-dM", "-c", "prog.c", "-o", "prog.o"]);
    assert!(
        out.status.success(),
        "-dM -c failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("prog.o").exists());
    assert!(out.stdout.is_empty(), "-dM -c should not print macros");
    let exe = if cfg!(windows) { "prog.exe" } else { "prog" };
    let out = run_in(dir.path(), &["-dM", "prog.c", "-o", exe]);
    assert!(
        out.status.success(),
        "-dM link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join(exe).exists());
}

#[test]
fn repeated_input_keeps_each_x_language() {
    let dir = TempDir::new("repeat-x");
    fs::write(dir.path().join("unit"), "int f(void) { return 0; }\n").unwrap();
    // The second occurrence is assembly, so assembling C text must fail.
    let out = run_in(
        dir.path(),
        &["-c", "-x", "c", "unit", "-x", "assembler", "unit"],
    );
    assert!(
        !out.status.success(),
        "second occurrence marked -x assembler was compiled as C"
    );
    // The reverse order fails on the first occurrence, which is assembly.
    let out = run_in(
        dir.path(),
        &["-c", "-x", "assembler", "unit", "-x", "c", "unit"],
    );
    assert!(!out.status.success());
}

#[test]
fn preprocess_assembly_defines_assembler() {
    let dir = TempDir::new("asm-e");
    let body = "#ifdef __ASSEMBLER__\nYES\n#else\nNO\n#endif\n";
    fs::write(dir.path().join("a.s"), body).unwrap();
    fs::write(dir.path().join("a.S"), body).unwrap();
    for args in [
        ["-E", "-x", "assembler-with-cpp", "a.s"].as_slice(),
        ["-E", "a.S"].as_slice(),
    ] {
        let out = run_in(dir.path(), args);
        assert!(out.status.success(), "{args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("YES"), "{args:?}: {text}");
        assert!(!text.contains("NO"), "{args:?}: {text}");
    }
    for args in [
        ["-E", "-dM", "-x", "assembler-with-cpp", "a.s"].as_slice(),
        ["-E", "-dM", "a.S"].as_slice(),
    ] {
        let out = run_in(dir.path(), args);
        assert!(out.status.success(), "{args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("#define __ASSEMBLER__ 1"), "{args:?}: {text}");
    }
    let out = run_in(dir.path(), &["-E", "-x", "c", "a.s"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("NO"));
}

#[test]
fn c_include_path_headers_are_system_headers() {
    let dir = TempDir::new("c-include-path");
    let sys = dir.path().join("sys");
    fs::create_dir_all(&sys).unwrap();
    fs::write(
        sys.join("cmp.h"),
        "static int hdr_cmp(void) { int a; double b; return &a < &b; }\n",
    )
    .unwrap();
    fs::write(dir.path().join("u.c"), "#include <cmp.h>\nint x;\n").unwrap();
    let out = Command::new(hcc())
        .current_dir(dir.path())
        .env("C_INCLUDE_PATH", &sys)
        .env_remove("CPATH")
        .args(["-std=c11", "-c", "u.c"])
        .output()
        .expect("run hcc");
    assert!(
        out.status.success(),
        "C_INCLUDE_PATH header should be a system header: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(hcc())
        .current_dir(dir.path())
        .env("CPATH", &sys)
        .env_remove("C_INCLUDE_PATH")
        .args(["-std=c11", "-c", "u.c"])
        .output()
        .expect("run hcc");
    assert!(
        !out.status.success(),
        "CPATH header should not be a system header"
    );
}

#[test]
fn preprocess_plain_asm_is_empty_and_dm_asm_handles_apostrophe() {
    let dir = TempDir::new("asm-e-deferred");
    let body =
        "# it's an assembler comment\n#ifdef __ASSEMBLER__\n#define SAW_ASM 1\n#endif\nnop\n";
    fs::write(dir.path().join("plain.s"), body).unwrap();
    fs::write(dir.path().join("prep.S"), body).unwrap();

    // Plain .s and -x assembler write empty output under -E and -E -dM, matching GCC and Clang.
    for args in [
        ["-E", "plain.s"].as_slice(),
        ["-E", "-dM", "plain.s"].as_slice(),
        ["-E", "-x", "assembler", "prep.S"].as_slice(),
        ["-E", "-dM", "-x", "assembler", "prep.S"].as_slice(),
    ] {
        let out = run_in(dir.path(), args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "{args:?} expected empty stdout, got: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // -E -dM on .S and -x assembler-with-cpp runs in assembly mode, so unmatched apostrophe succeeds.
    for args in [
        ["-E", "-dM", "prep.S"].as_slice(),
        ["-E", "-dM", "-x", "assembler-with-cpp", "plain.s"].as_slice(),
    ] {
        let out = run_in(dir.path(), args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("#define __ASSEMBLER__ 1"), "{args:?}: {text}");
        assert!(text.contains("#define SAW_ASM 1"), "{args:?}: {text}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn fvisibility_hidden_and_stack_protector_end_to_end() {
    let dir = TempDir::new("fopts-e2e");
    let llvm = llvm_library_available(dir.path());
    fs::write(
        dir.path().join("lib.c"),
        r#"
int hidden_var = 10;
__attribute__((visibility("default"))) int visible_var = 20;
int hidden_fn(void) { return hidden_var; }
__attribute__((visibility("default"))) int visible_fn(void);
int visible_fn(void) { return hidden_fn() + visible_var; }
"#,
    )
    .unwrap();

    // Test both LLVM and hcc's own native back-end for -shared -fPIC -fvisibility=hidden.
    for (name, extra) in [("llvm", &[][..]), ("own", &["--backend=hcc"][..])] {
        if name == "llvm" && !llvm {
            continue;
        }
        let so = format!("lib_{name}.so");
        let mut args = vec![
            "-shared",
            "-fPIC",
            "-fvisibility=hidden",
            "lib.c",
            "-o",
            &so,
        ];
        args.extend_from_slice(extra);
        let out = run_in(dir.path(), &args);
        assert!(
            out.status.success(),
            "{name} shared build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let nm = Command::new("nm")
            .current_dir(dir.path())
            .args(["-D", "--defined-only", &so])
            .output()
            .expect("run nm");
        assert!(nm.status.success());
        let syms = String::from_utf8_lossy(&nm.stdout);
        assert!(syms.contains("visible_fn"), "{name}: {syms}");
        assert!(syms.contains("visible_var"), "{name}: {syms}");
        assert!(!syms.contains("hidden_fn"), "{name}: {syms}");
        assert!(!syms.contains("hidden_var"), "{name}: {syms}");
    }

    // Stack protector on LLVM emits __stack_chk_fail reference; own back-end rejects it.
    fs::write(
        dir.path().join("ssp.c"),
        "void touch(char *p);\nint f(void) { char buf[32]; touch(buf); return buf[0]; }\n",
    )
    .unwrap();
    if llvm {
        let out = run_in(
            dir.path(),
            &["-fstack-protector-strong", "-c", "ssp.c", "-o", "ssp.o"],
        );
        assert!(
            out.status.success(),
            "ssp build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let nm = Command::new("nm")
            .current_dir(dir.path())
            .args(["-u", "ssp.o"])
            .output()
            .expect("run nm");
        let syms = String::from_utf8_lossy(&nm.stdout);
        assert!(
            syms.contains("__stack_chk_fail"),
            "expected __stack_chk_fail in ssp.o: {syms}"
        );
    }

    let own_ssp = run_in(
        dir.path(),
        &["--backend=hcc", "-fstack-protector-strong", "-c", "ssp.c"],
    );
    assert!(!own_ssp.status.success());
    assert!(String::from_utf8_lossy(&own_ssp.stderr).contains("stack protection"));
}
