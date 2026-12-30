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
