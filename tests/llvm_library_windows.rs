//! Step 21 on Windows x64: the LLVM path writes COFF objects and PE
//! programs through the LLVM library, without Clang (docs/LLVM_LIBRARY.md).
//!
//! On Windows the programs run natively, for the target HCC_WINDOWS_TARGET
//! names or else this build's own; HCC_WINDOWS_LD names the linker and
//! MINGW_SYSROOT the MinGW-w64 root. On Linux the tests cross-compile for
//! MinGW-w64 and run the programs under Wine. They are skipped when libLLVM
//! or the toolchain is missing, unless `HCC_REQUIRE_WINDOWS` is set.

#![cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HCC: &str = env!("CARGO_BIN_EXE_hcc");
const GNU: &str = "x86_64-w64-windows-gnu";
const MSVC: &str = "x86_64-pc-windows-msvc";
const NATIVE: bool = cfg!(windows);
/// IMAGE_FILE_MACHINE_AMD64 (Microsoft's PE Format documentation).
const AMD64: u16 = 0x8664;

/// A scratch directory removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hcc-llvm-win-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        Dir(dir)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn name(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn find_on_path(tool: &str) -> Option<PathBuf> {
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

fn path_text(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// The Windows toolchain under test.
struct Tools {
    target: &'static str,
    linker: Option<String>,
    sysroot: Option<String>,
}

impl Tools {
    fn msvc(&self) -> bool {
        self.target == MSVC
    }
}

fn discover() -> Result<Tools, String> {
    let target = match env("HCC_WINDOWS_TARGET").as_deref() {
        Some(GNU) => GNU,
        Some(MSVC) => MSVC,
        Some(other) => panic!("HCC_WINDOWS_TARGET cannot be {other}"),
        None if cfg!(target_env = "msvc") => MSVC,
        None => GNU,
    };
    let mut linker = env("HCC_WINDOWS_LD");
    let sysroot = env("MINGW_SYSROOT").filter(|_| target == GNU);
    if !NATIVE {
        linker = linker.or_else(|| find_on_path("x86_64-w64-mingw32-ld").map(|p| path_text(&p)));
        if linker.is_none() || find_on_path("wine").is_none() {
            return Err("the MinGW-w64 cross toolchain or Wine is missing".into());
        }
        if sysroot.is_none() && !Path::new("/usr/x86_64-w64-mingw32/lib/crt2.o").is_file() {
            return Err("the MinGW-w64 libraries are missing".into());
        }
    }
    // With an empty PATH on Windows and no named linker, hcc finds the
    // toolchain in its usual installation directory.
    Ok(Tools {
        target,
        linker,
        sysroot,
    })
}

fn command(dir: &Dir, tools: &Tools, args: &[&str]) -> Command {
    let mut command = Command::new(HCC);
    if !args.iter().any(|a| a.starts_with("-std=")) {
        command.arg("-std=c11");
    }
    command.args(["-target", tools.target]);
    if let Some(root) = &tools.sysroot {
        command.args(["-isysroot", root]);
    }
    command
        .args(args)
        .env("PATH", dir.0.join("empty"))
        .env_remove("HCC_CLANG")
        .env_remove("HCC_LD")
        .env_remove("HCC_AS");
    if let Some(linker) = &tools.linker {
        command.env("HCC_LD", linker);
    }
    command
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn hcc(dir: &Dir, tools: &Tools, args: &[&str]) -> Output {
    let mut all = Vec::new();
    if args.contains(&"--link") {
        all.push("--llvm-driver=library");
    }
    all.extend_from_slice(args);
    command(dir, tools, &all).output().expect("run hcc")
}

fn ok(dir: &Dir, tools: &Tools, args: &[&str]) {
    let out = hcc(dir, tools, args);
    assert!(
        out.status.success(),
        "hcc {args:?} failed: {}",
        stderr(&out)
    );
}

fn run(program: &str) -> (Option<i32>, String) {
    let mut command = if NATIVE {
        Command::new(program)
    } else {
        let mut wine = Command::new("wine");
        wine.arg(program)
            .env("WINEDEBUG", "-all")
            .env("WINEDLLOVERRIDES", "mscoree,mshtml=;winedbg.exe=d");
        wine
    };
    let out = command.output().expect("run program");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
    )
}

/// The toolchain, when a program can be built with it here.
fn tools(dir: &Dir) -> Option<Tools> {
    let probe = discover().and_then(|tools| {
        let src = dir.write("probe.c", "int main(void) { return 0; }\n");
        let out = hcc(dir, &tools, &["--link", &src, "-o", &dir.name("probe.exe")]);
        if out.status.success() {
            Ok(tools)
        } else {
            // Only a missing library, linker or runtime skips the tests.
            let err = stderr(&out);
            assert!(
                err.starts_with("hcc: error: cannot find ") || err.contains("built without the"),
                "hcc could not build a trivial program: {err}"
            );
            Err(err)
        }
    });
    match probe {
        Ok(tools) => Some(tools),
        Err(why) => {
            assert!(env("HCC_REQUIRE_WINDOWS").is_none(), "{why}");
            eprintln!("skipped: {why}");
            None
        }
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// The Characteristics field of an x64 PE32+ image.
fn pe_characteristics(file: &str) -> u16 {
    let bytes = std::fs::read(file).unwrap();
    assert_eq!(&bytes[..2], b"MZ", "{file}");
    let at = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&bytes[at..at + 4], b"PE\0\0", "{file}");
    assert_eq!(u16_at(&bytes, at + 4), AMD64, "{file}");
    assert_eq!(u16_at(&bytes, at + 24), 0x20b, "{file} is not PE32+");
    u16_at(&bytes, at + 22)
}

const IS_DLL: u16 = 0x2000;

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
/// `twice` in preprocessed assembly: the first argument is in ecx.
const TWICE_ASM: &str =
    "# helper routine\n#define SCALE 2\n.text # don't\n.globl twice\ntwice:\n  \
movl %ecx, %eax\n  imull $SCALE, %eax\n  ret\n";

fn assert_ninety(program: &str) {
    assert_eq!(pe_characteristics(program) & IS_DLL, 0, "{program}");
    assert_eq!(run(program), (Some(0), "90 1.4\n".to_string()), "{program}");
}

#[test]
fn links_a_program_without_clang_at_every_level() {
    let dir = Dir::new("levels");
    let Some(tools) = tools(&dir) else { return };
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);
    for level in ["-O0", "-O1", "-O2", "-O3", "-Os"] {
        let prog = dir.name(&format!("prog{level}.exe"));
        ok(
            &dir,
            &tools,
            &["--link", level, &main, &twice, "-lm", "-o", &prog],
        );
        assert_ninety(&prog);
    }
    let fixed = dir.name("static.exe");
    ok(
        &dir,
        &tools,
        &["--link", "-static", &main, &twice, "-o", &fixed],
    );
    assert_ninety(&fixed);
}

#[test]
fn writes_coff_objects_and_links_every_kind_of_input() {
    let dir = Dir::new("inputs");
    let Some(tools) = tools(&dir) else { return };
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);
    let obj = dir.name("twice.o");
    ok(&dir, &tools, &["-c", "-O2", &twice, "-o", &obj]);
    let bytes = std::fs::read(&obj).unwrap();
    assert_eq!(u16_at(&bytes, 0), AMD64, "not an x64 COFF object");
    assert_eq!(u16_at(&bytes, 16), 0, "an object has no optional header");

    let asm = dir.name("main.s");
    ok(&dir, &tools, &["-S", "-O1", &main, "-o", &asm]);
    assert!(std::fs::read_to_string(&asm).unwrap().contains("main:"));
    let prog = dir.name("from-asm.exe");
    ok(&dir, &tools, &["--link", &asm, &obj, "-o", &prog]);
    assert_ninety(&prog);

    let ll = dir.name("main.ll");
    ok(&dir, &tools, &["--dump-ir", &main, "-o", &ll]);
    let twice_asm = dir.write("twice.S", TWICE_ASM);
    let prog = dir.name("from-ir.exe");
    let option = if tools.msvc() {
        "-Wl,/OPT:REF"
    } else {
        "-Wl,--gc-sections"
    };
    ok(
        &dir,
        &tools,
        &["--link", "-O2", &ll, &twice_asm, option, "-o", &prog],
    );
    assert_ninety(&prog);
}

#[test]
fn links_sdk_libraries() {
    let dir = Dir::new("libs");
    let Some(tools) = tools(&dir) else { return };
    // GetTickCount is in kernel32, GetSystemMetrics in user32.
    let src = dir.write(
        "w.c",
        "int GetSystemMetrics(int);\nunsigned long GetTickCount(void);\n\
         int main(void) { GetTickCount(); return GetSystemMetrics(0x7fff) == 0 ? 9 : 1; }\n",
    );
    let prog = dir.name("w.exe");
    ok(&dir, &tools, &["--link", &src, "-luser32", "-o", &prog]);
    assert_eq!(run(&prog).0, Some(9));
}

#[test]
fn c11_threads_runtime_is_linked() {
    let dir = Dir::new("threads");
    let Some(tools) = tools(&dir) else { return };
    let src = dir.write(
        "t.c",
        "#include <threads.h>\nstatic int v;\nstatic int body(void *a) { v = *(int *)a; return 0; }\n\
         int main(void) { int x = 7; thrd_t t; if (thrd_create(&t, body, &x) != thrd_success) return 1;\n\
         thrd_join(t, 0); return v; }\n",
    );
    let prog = dir.name("t.exe");
    ok(&dir, &tools, &["--link", &src, "-o", &prog]);
    assert_eq!(run(&prog).0, Some(7));
}

#[test]
fn shared_libraries_load() {
    let dir = Dir::new("shared");
    let Some(tools) = tools(&dir) else { return };
    let plugin = dir.write(
        "plugin.c",
        "int plugin_count = 32;\nstatic _Thread_local int plugin_tls = 3;\n\
         int plugin_value(void) { return plugin_count + plugin_tls; }\n",
    );
    let loader = dir.write(
        "loader.c",
        "void *LoadLibraryA(const char *);\nvoid *GetProcAddress(void *, const char *);\n\
         int main(void) {\n  void *lib = LoadLibraryA(PLUGIN_PATH);\n  if (!lib) return 1;\n\
         int (*value)(void) = (int (*)(void))GetProcAddress(lib, \"plugin_value\");\n\
         return value ? value() : 2;\n}\n",
    );
    let lib = dir.name("plugin.dll");
    let export = if tools.msvc() {
        "-Wl,/EXPORT:plugin_value"
    } else {
        "-Wl,--export-all-symbols"
    };
    ok(
        &dir,
        &tools,
        &["--link", "-O2", "-shared", &plugin, export, "-o", &lib],
    );
    assert_ne!(pe_characteristics(&lib) & IS_DLL, 0, "{lib} is not a DLL");
    let define = format!("-DPLUGIN_PATH=\"{}\"", lib.replace('\\', "/"));
    let prog = dir.name("loader.exe");
    ok(&dir, &tools, &["--link", &define, &loader, "-o", &prog]);
    assert_eq!(run(&prog).0, Some(35));
}

#[test]
fn thread_locals_and_wide_arithmetic_link() {
    let dir = Dir::new("runtime");
    let Some(tools) = tools(&dir) else { return };
    let mut text = String::from(
        "static _Thread_local int tls = 5;\n\
         volatile unsigned long long big = 1000000007ULL;\n\
         volatile long double third = 3.0L;\n",
    );
    if tools.msvc() {
        // The Microsoft libraries have no 128-bit division.
        text.push_str("static unsigned long long quotient(void) { return big * 1000 / 1000; }\n");
    } else {
        text.push_str(
            "static unsigned long long quotient(void) {\n\
             unsigned __int128 n = (unsigned __int128)big * big * big;\n\
             return (unsigned long long)(n / ((unsigned __int128)big * big));\n}\n",
        );
    }
    text.push_str(
        "int main(void) {\n  unsigned long long q = quotient();\n\
         long double x = (long double)q / third;\n\
         return q == big && x > 333333335.0L && x < 333333336.0L ? tls : 1;\n}\n",
    );
    let src = dir.write("r.c", &text);
    for level in ["-O0", "-O2"] {
        let prog = dir.name("r.exe");
        ok(&dir, &tools, &["--link", level, &src, "-o", &prog]);
        assert_eq!(run(&prog).0, Some(5), "{level}");
    }
}

#[test]
fn setjmp_survives_optimisation() {
    let dir = Dir::new("setjmp");
    let Some(tools) = tools(&dir) else { return };
    let src = dir.write(
        "j.c",
        "#include <setjmp.h>\nstatic jmp_buf env;\n\
         static void jump(int n) { if (n > 2) longjmp(env, n); }\n\
         int main(void) {\n  volatile int kept = 0;\n  int count = 0;\n  for (int i = 0; i < 5; i++) count += i;\n\
         int r = setjmp(env);\n  if (r == 0) { kept = 31; jump(count - 7); return 1; }\n\
         return kept + r; }\n",
    );
    let ll = dir.name("j.ll");
    ok(&dir, &tools, &["--dump-ir", &src, "-o", &ll]);
    assert!(std::fs::read_to_string(&ll)
        .unwrap()
        .contains("returns_twice"));
    for level in ["-O0", "-O1", "-O2"] {
        let prog = dir.name("j.exe");
        ok(&dir, &tools, &["--link", level, &src, "-o", &prog]);
        assert_eq!(run(&prog).0, Some(34), "{level}");
    }
}

#[test]
fn windows_headers_compile_in_gnu_mode() {
    let dir = Dir::new("windows-h");
    let Some(tools) = tools(&dir) else { return };
    let src = dir.write(
        "h.c",
        "#include <windows.h>\n#include <process.h>\n\
         static volatile LONG total;\n\
         static unsigned __stdcall body(void *a) { for (int i = 0; i < 1000; i++) InterlockedIncrement(&total);\n\
         return (unsigned)(UINT_PTR)a; }\n\
         int main(void) {\n  HANDLE t[2];\n  for (int i = 0; i < 2; i++) t[i] = (HANDLE)_beginthreadex(NULL, 0, body, (void *)3, 0, NULL);\n\
         WaitForMultipleObjects(2, t, TRUE, INFINITE);\n\
         DWORD code = 0; GetExitCodeThread(t[1], &code);\n\
         LARGE_INTEGER big; big.QuadPart = 0; big.LowPart = 4;\n\
         MemoryBarrier();\n  return InterlockedIncrement(&total) == 2001 ? (int)(code + big.QuadPart) : 1; }\n",
    );
    for level in ["-O0", "-O2"] {
        let prog = dir.name("h.exe");
        ok(
            &dir,
            &tools,
            &["-std=gnu11", "--link", level, &src, "-o", &prog],
        );
        assert_eq!(run(&prog).0, Some(7), "{level}");
    }
}

#[test]
fn legacy_atomic_builtins() {
    let dir = Dir::new("sync");
    let Some(tools) = tools(&dir) else { return };
    if tools.msvc() {
        return;
    }
    let src = dir.write(
        "s.c",
        "#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)\n\
         static volatile int v = 10; static void *p;\n\
         int main(void) {\n\
         CHECK(__sync_fetch_and_add(&v, 2) == 10 && v == 12);\n\
         CHECK(__sync_fetch_and_sub(&v, 2) == 12 && v == 10);\n\
         CHECK(__sync_add_and_fetch(&v, 5) == 15 && v == 15);\n\
         CHECK(__sync_sub_and_fetch(&v, 3) == 12 && v == 12);\n\
         CHECK(__sync_fetch_and_or(&v, 3) == 12 && v == 15);\n\
         CHECK(__sync_fetch_and_and(&v, 6) == 15 && v == 6);\n\
         CHECK(__sync_fetch_and_xor(&v, 3) == 6 && v == 5);\n\
         CHECK(__sync_val_compare_and_swap(&v, 4, 8) == 5 && v == 5);\n\
         CHECK(__sync_val_compare_and_swap(&v, 5, 8) == 5 && v == 8);\n\
         CHECK(!__sync_bool_compare_and_swap(&v, 5, 1) && v == 8);\n\
         CHECK(__sync_bool_compare_and_swap(&v, 8, 1) && v == 1);\n\
         CHECK(__sync_lock_test_and_set(&v, 9) == 1 && v == 9);\n\
         CHECK(__sync_val_compare_and_swap(&p, 0, (void *)&v) == 0 && p == (void *)&v);\n\
         int e = 9;
         CHECK(__atomic_load_n(&v, __ATOMIC_ACQUIRE) == 9);
         __atomic_store_n(&v, 3, __ATOMIC_RELEASE);
         CHECK(__atomic_exchange_n(&v, 6, __ATOMIC_SEQ_CST) == 3);
         CHECK(__atomic_fetch_add(&v, 1, __ATOMIC_RELAXED) == 6);
         CHECK(__atomic_or_fetch(&v, 8, __ATOMIC_ACQ_REL) == 15);
         CHECK(__sync_xor_and_fetch(&v, 6) == 9);
         CHECK(__atomic_compare_exchange_n(&v, &e, 2, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST) && v == 2);
         e = 7; CHECK(!__atomic_compare_exchange_n(&v, &e, 3, 0, 5, 5) && e == 2 && v == 2);
         CHECK(__sync_and_and_fetch(&v, 3) == 2 && __sync_or_and_fetch(&v, 4) == 6);
         CHECK(__atomic_add_fetch(&v, 2, 5) == 8 && __atomic_sub_fetch(&v, 3, 5) == 5);
         CHECK(__atomic_fetch_sub(&v, 1, 5) == 5 && __atomic_fetch_and(&v, 7, 5) == 4);
         CHECK(__atomic_and_fetch(&v, 6, 5) == 4 && __atomic_fetch_or(&v, 1, 5) == 4);
         CHECK(__atomic_fetch_xor(&v, 1, 5) == 5 && __atomic_xor_fetch(&v, 3, 5) == 7);
         __sync_lock_release(&v); CHECK(v == 0); __atomic_thread_fence(__ATOMIC_SEQ_CST);
         /* Narrow objects keep their width, and neighbours are untouched. */
         volatile unsigned char bytes[4] = {250, 9, 9, 9}; volatile short half = -3;
         CHECK(sizeof(__sync_fetch_and_add(&bytes[0], 0)) == 1 && sizeof(__atomic_load_n(&bytes[0], 5)) == 1);
         CHECK(__sync_fetch_and_add(&bytes[0], 10) == 250 && bytes[0] == 4);
         CHECK(__sync_add_and_fetch(&bytes[0], 300) == 48 && sizeof(__sync_add_and_fetch(&half, 0)) == 2);
         CHECK(__sync_add_and_fetch(&half, 1u) == -2);
         CHECK(__atomic_exchange_n(&bytes[0], 0x80, 5) == 48 && __sync_val_compare_and_swap(&bytes[0], 0x80, 5) == 0x80);
         __atomic_store_n(&bytes[0], 6, 5);
         CHECK(__sync_bool_compare_and_swap(&bytes[0], 6, 7) && bytes[0] == 7 && bytes[1] == 9 && bytes[3] == 9);
         /* Pointers move by a number of bytes. */
         int cells[4]; int *q = cells;
         CHECK(__atomic_fetch_add(&q, 4, 5) == &cells[0] && q == &cells[1]);
         CHECK(__atomic_add_fetch(&q, 8, 5) == &cells[3] && q == &cells[3]);
         CHECK(__atomic_fetch_sub(&q, 4, 5) == &cells[3] && __sync_sub_and_fetch(&q, 4) == &cells[1]);
         CHECK(__sync_val_compare_and_swap(&q, cells, cells) == &cells[1]);
         int k = 0; __atomic_fetch_add(&v, 1, (k++, 5)); CHECK(k == 1 && v == 1);
         /* Every argument is evaluated before *expected is read. */
         int x = 1, want = 0;
         CHECK(__atomic_compare_exchange_n(&x, &want, (want = 1, 2), 0.0, 5, 5) && x == 2);
         CHECK(__atomic_compare_exchange_n(&x, &want, 3, 0, 5, (want = 2, 5)) && x == 3);
         /* Success does not write *expected. */
         CHECK(__atomic_compare_exchange_n(&x, &x, 4, 0, 5, 5) && x == 4);
         /* Bitwise operations treat pointers as uintptr_t. */
         int *bits = (int *)0x7ff0;
         CHECK(__atomic_fetch_or(&bits, 3, 5) == (int *)0x7ff0 && bits == (int *)0x7ff3);
         CHECK(__atomic_and_fetch(&bits, 0xff1, 5) == (int *)0xff1);
         CHECK(__sync_xor_and_fetch(&bits, 0x10) == (int *)0xfe1 && bits == (int *)0xfe1);
         __sync_synchronize(); __builtin_ia32_pause(); __builtin_ia32_mfence();\n\
         return 0; }\n",
    );
    let prog = dir.name("s.exe");
    for level in ["-O0", "-O2"] {
        ok(
            &dir,
            &tools,
            &["-std=gnu11", "--link", level, &src, "-o", &prog],
        );
        assert_eq!(run(&prog).0, Some(0), "{level}");
    }
}

#[test]
fn reports_errors_and_keeps_the_clang_driver() {
    let dir = Dir::new("errors");
    let Some(tools) = tools(&dir) else { return };
    let out_file = dir.name("x.exe");
    let bad = dir.write("bad.ll", "this is not IR\n");
    let out = hcc(&dir, &tools, &["--link", &bad, "-o", &out_file]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("bad.ll"));

    let missing = dir.write(
        "m.c",
        "int nowhere(void);\nint main(void) { return nowhere(); }\n",
    );
    let out = hcc(&dir, &tools, &["--link", &missing, "-o", &out_file]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("nowhere"), "{}", stderr(&out));
    assert!(out.stdout.is_empty());

    let src = dir.write("a.c", "int main(void) { return 6; }\n");
    if tools.msvc() {
        let out = hcc(
            &dir,
            &tools,
            &["--link", "-rdynamic", &src, "-o", &out_file],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr(&out).contains("/EXPORT"));
    } else {
        ok(
            &dir,
            &tools,
            &["--link", "-rdynamic", &src, "-o", &dir.name("e.exe")],
        );
        assert_eq!(run(&dir.name("e.exe")).0, Some(6));
    }

    let out = command(
        &dir,
        &tools,
        &["--llvm-driver=clang", "--link", &src, "-o", &out_file],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("clang"), "{}", stderr(&out));
    let out = command(
        &dir,
        &tools,
        &["--llvm-driver=library", "--link", &src, "-o", &out_file],
    )
    .env("HCC_LLVM", dir.name("no-such-llvm"))
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("no-such-llvm"));
}

#[test]
fn default_link_uses_the_library() {
    // On Windows itself and when cross-building from Linux.
    let dir = Dir::new("default");
    let Some(tools) = tools(&dir) else { return };
    let src = dir.write("a.c", "int main(void) { return 6; }\n");
    let prog = dir.name("default.exe");
    let mut plain = command(&dir, &tools, &["--link", &src, "-o", &prog]);
    if !NATIVE {
        plain.env_remove("HCC_LLVM");
        let probe = command(&dir, &tools, &["-c", &src, "-o", &dir.name("probe2.o")])
            .env_remove("HCC_LLVM")
            .output()
            .unwrap();
        if !probe.status.success() {
            eprintln!("skipped: no libLLVM without HCC_LLVM");
            return;
        }
    }
    let out = plain.output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(run(&prog).0, Some(6));
}

/// The library a release archive ships in `lib\llvm\bin`, beside `bin`.
#[cfg(windows)]
#[test]
fn bundled_library_comes_before_installed_ones() {
    let dir = Dir::new("bundled");
    let bundled = dir.write("prefix/lib/llvm/bin/LLVM-C.dll", "not a library");
    let src = dir.write("prefix/bin/a.c", "int f(void) { return 1; }\n");
    let exe = dir.name("prefix/bin/hcc.exe");
    std::fs::copy(HCC, &exe).unwrap();
    let compile = |named: Option<&str>| {
        let mut command = Command::new(&exe);
        command
            .args(["-std=c11", "-c", &src, "-o", &dir.name("a.obj")])
            .env("PATH", dir.0.join("empty"))
            .env_remove("HCC_LLVM");
        if let Some(named) = named {
            command.env("HCC_LLVM", named);
        }
        command.output().expect("run hcc")
    };
    let out = compile(None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("lib\\llvm\\bin"), "{}", stderr(&out));
    let out = compile(Some("C:\\no-such-llvm.dll"));
    assert!(stderr(&out).contains("no-such-llvm"), "{}", stderr(&out));
    if let Some(real) = env("HCC_LLVM") {
        std::fs::copy(real, &bundled).unwrap();
        let out = compile(None);
        assert!(out.status.success(), "{}", stderr(&out));
    }
}

/// Front-end support for the Windows system headers. This needs no
/// toolchain: the headers are written here.
mod headers {
    use super::*;

    fn compile(dir: &Dir, target: &str, mode: &str, body: &str) -> Output {
        let src = dir.write("u.c", &format!("#include <sys_under_test.h>\n{body}"));
        Command::new(HCC)
            .args([
                "--dump-ir",
                "-target",
                target,
                mode,
                "-isysroot",
                &dir.name("root"),
                &src,
                "-o",
                &dir.name("u.ll"),
            ])
            .output()
            .unwrap()
    }

    fn accepted(out: Output) {
        assert!(out.status.success(), "{}", stderr(&out));
    }

    #[test]
    fn redefinition_in_system_headers_only() {
        let dir = Dir::new("redef");
        dir.write(
            "root/include/sys_under_test.h",
            "#define V 1\n#define V 2\n",
        );
        for target in [GNU, MSVC] {
            accepted(compile(
                &dir,
                target,
                "-std=c11",
                "_Static_assert(V == 2, \"later\");\n",
            ));
            let out = compile(&dir, target, "-std=c11", "#define V 3\n");
            assert!(stderr(&out).contains("redefined"));
        }
        dir.write(
            "root/usr/include/sys_under_test.h",
            "#define V 1\n#define V 2\n",
        );
        assert!(!compile(&dir, "x86_64-linux-gnu", "-std=c11", "")
            .status
            .success());
    }

    #[test]
    fn inline_bodies_with_asm_operands_are_left_out() {
        let dir = Dir::new("skip");
        dir.write(
            "root/include/sys_under_test.h",
            "static __inline__ int sys_add(int a) { __asm__ __volatile__(\"incl %0\" : \"+r\"(a)); return a; }\n\
             static __inline__ int sys_caller(void) { return sys_add(1); }\n\
             __inline__ int sys_outer(void) { return sys_caller(); }\n\
             static __inline__ int sys_plain(void) { return 3; }\n",
        );
        accepted(compile(
            &dir,
            GNU,
            "-std=gnu11",
            "int f(void) { return sys_plain(); }\n",
        ));
        let out = compile(
            &dir,
            GNU,
            "-std=gnu11",
            "int f(void) { return sys_add(2); }\n",
        );
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("'sys_add' is defined in a system header"),
            "{}",
            stderr(&out)
        );
        // The same spelling bound to something else is no use of it.
        accepted(compile(
            &dir,
            GNU,
            "-std=gnu11",
            "struct s { int sys_add; };\n\
             int f(struct s *v) { int sys_add = 3; return sys_add + v->sys_add; }\n\
             static int (*unused)(void) = sys_caller;\n",
        ));
        // Taking its address, and reaching it through other functions.
        let out = compile(&dir, GNU, "-std=gnu11", "int (*g)(int) = &sys_add;\n");
        assert!(!out.status.success());
        for user in [
            "int f(void) { return sys_caller(); }\n",
            "int f(void) { return sys_outer(); }\n",
            "static int (*table[])(void) = { sys_outer };\nint f(void) { return table[0](); }\n",
        ] {
            let out = compile(&dir, GNU, "-std=gnu11", user);
            assert!(!out.status.success(), "{user}");
            assert!(
                stderr(&out).contains("uses 'sys_add', which is defined in a system header"),
                "{}",
                stderr(&out)
            );
        }
        // The same body in a program is still an error.
        let out = compile(
            &dir,
            GNU,
            "-std=gnu11",
            "static __inline__ int mine(int a) { __asm__(\"incl %0\" : \"+r\"(a)); return a; }\n",
        );
        assert!(!out.status.success());
    }

    #[test]
    fn msvc_runtime_conventions() {
        let dir = Dir::new("msvc-conv");
        dir.write("root/include/sys_under_test.h", "int _setjmp(void *);\n");
        let user = "#ifdef __STDC__\n#error defined\n#endif\n\
                    int f(void *b) { return _setjmp(b); }\n";
        accepted(compile(&dir, MSVC, "-std=gnu11", user));
        let ir = std::fs::read_to_string(dir.name("u.ll")).unwrap();
        assert!(ir.contains("declare i32 @_setjmp(ptr, ptr)"), "{ir}");
        assert!(ir.contains("@llvm.frameaddress.p0(i32 0)"), "{ir}");
        accepted(compile(
            &dir,
            GNU,
            "-std=gnu11",
            "#ifndef __STDC__\n#error missing\n#endif\n",
        ));
    }

    #[test]
    fn msvc_interlocked_increment_and_faststorefence() {
        let dir = Dir::new("msvc-intrinsics");
        dir.write(
            "root/include/sys_under_test.h",
            "long _InterlockedIncrement(long volatile *addend);\nvoid __faststorefence(void);\n",
        );
        let user =
            "long f(long volatile *p) { __faststorefence(); return _InterlockedIncrement(p); }\n";
        accepted(compile(&dir, MSVC, "-std=gnu11", user));
        let ir = std::fs::read_to_string(dir.name("u.ll")).unwrap();
        assert!(ir.contains("fence seq_cst"), "{ir}");
        assert!(ir.contains("atomicrmw volatile add ptr"), "{ir}");
        assert!(!ir.contains("call i32 @_InterlockedIncrement"), "{ir}");
        assert!(!ir.contains("call void @__faststorefence"), "{ir}");
        // Other targets keep ordinary calls.
        accepted(compile(&dir, GNU, "-std=gnu11", user));
        let ir = std::fs::read_to_string(dir.name("u.ll")).unwrap();
        assert!(ir.contains("call i32 @_InterlockedIncrement"), "{ir}");
    }

    #[test]
    fn many_macro_expansions() {
        // More than the 100,000 expansions other targets allow.
        let dir = Dir::new("expansions");
        dir.write("root/include/sys_under_test.h", "");
        let mut user = String::from("#define M0\n");
        for level in 1..=7 {
            let inner = format!("M{} ", level - 1).repeat(5);
            user.push_str(&format!("#define M{level} {inner}\n"));
        }
        user.push_str("M7 M7\nint x;\n");
        accepted(compile(&dir, MSVC, "-std=c11", &user));
        dir.write("root/usr/include/sys_under_test.h", "");
        let out = compile(&dir, "x86_64-linux-gnu", "-std=c11", &user);
        assert!(
            stderr(&out).contains("macro expansion is too large"),
            "{}",
            stderr(&out)
        );
    }

    #[test]
    fn microsoft_literal_suffixes_and_forward_array_parameters() {
        let dir = Dir::new("ms-forms");
        let header = "typedef struct later Later;\n\
                      void take(int n, const Later items[]);\n\
                      struct vt { int (*get)(Later items[4]); };\n\
                      struct later { int v; };\n#define BIG 9223372036854775807i64\n";
        dir.write("root/include/sys_under_test.h", header);
        accepted(compile(
            &dir,
            MSVC,
            "-std=c11",
            "_Static_assert(sizeof(BIG) == 8 && BIG > 0, \"i64\");\n\
             _Static_assert(_Generic(1ui64, unsigned long long: 1, default: 0), \"ui64\");\n\
             _Static_assert(0x10UI64 + 010I64 == 24, \"bases\");\n\
             #if BIG < 1 || 0ui64 - 1 < 0\n#error if\n#endif\n\
             void f(Later *l, struct vt *v) { take(1, l); v->get(l); }\n",
        ));
        let own = "struct other; void g(struct other items[]);\n";
        let out = compile(&dir, MSVC, "-std=c11", own);
        assert!(
            stderr(&out).contains("incomplete element type"),
            "{}",
            stderr(&out)
        );
        dir.write("root/include/sys_under_test.h", "");
        let out = compile(&dir, GNU, "-std=gnu11", "long long x = 1i64;\n");
        assert!(!out.status.success());
        dir.write("root/usr/include/sys_under_test.h", header);
        let out = compile(&dir, "x86_64-linux-gnu", "-std=gnu11", "");
        assert!(
            stderr(&out).contains("incomplete element type"),
            "{}",
            stderr(&out)
        );
    }

    #[test]
    fn msvc_extensions_and_unreached_inline_functions() {
        let dir = Dir::new("ms-inline");
        dir.write(
            "root/include/sys_under_test.h",
            "int elsewhere(void);\n\
             __inline int unused(void) { return elsewhere(); }\n\
             static __inline int unused_too(void) { return unused(); }\n\
             static __inline int helper(void) { return 2; }\n\
             __inline int used(void) { return helper(); }\n\
             __inline int listed(void) { return 1; }\n",
        );
        let user = "#ifndef _MSC_EXTENSIONS\n#error missing\n#endif\n\
                    #if 0xffui8 != 255 || 0xffffui16 != 65535 || 0xffffffffui32 != 4294967295\n#error sized\n#endif\n\
                    _Static_assert(_Generic(0x7fi8, char: 1, default: 0) && _Generic(1i32, int: 1, default: 0), \"sized\");\n\
                    static int (*table[])(void) = { listed };\n\
                    #define D$OLLAR 3\n\
                    #define CAT(a, b) a##b\n\
                    #ifdef D$OLLAR\nint $global = CAT(D$, OLLAR);\n#endif\n\
                    int mine(void) { struct { int x$y; } v = { $global }; return v.x$y; }\n\
                    int f(void) { return used(); }\n";
        accepted(compile(&dir, MSVC, "-std=gnu11", user));
        let ir = std::fs::read_to_string(dir.name("u.ll")).unwrap();
        for kept in ["@helper(", "@used(", "@listed(", "@mine(", "@f("] {
            assert!(ir.contains(kept), "{kept}\n{ir}");
        }
        assert!(
            !ir.contains("unused") && !ir.contains("call i32 @elsewhere"),
            "{ir}"
        );
        let out = compile(&dir, MSVC, "-std=c11", "int x = 300i8;\n");
        assert!(!out.status.success());
        let out = compile(&dir, GNU, "-std=gnu11", "int a$b;\n");
        assert!(!out.status.success());
    }

    #[test]
    fn unsized_arrays_in_msvc_system_header_unions() {
        let dir = Dir::new("ms-union");
        let header = include_str!("../harness/msvc_layout/unions.h");
        dir.write("root/include/sys_under_test.h", header);
        // The values cl (MSVC 14.52) printed. CI compares these layouts with cl.
        let user = r#"_Static_assert(sizeof(only1) == 1 && _Alignof(only1) == 1, "only1");
_Static_assert(sizeof(only2) == 2 && _Alignof(only2) == 2, "only2");
_Static_assert(sizeof(only4) == 4 && _Alignof(only4) == 4, "only4");
_Static_assert(sizeof(only8) == 16 && _Alignof(only8) == 8, "only8");
_Static_assert(sizeof(onlyd) == 8 && _Alignof(onlyd) == 8, "onlyd");
_Static_assert(sizeof(onlyq) == 8 && _Alignof(onlyq) == 8, "onlyq");
_Static_assert(sizeof(only3) == 3 && _Alignof(only3) == 1, "only3");
_Static_assert(sizeof(only24) == 24 && _Alignof(only24) == 8, "only24");
_Static_assert(sizeof(mixed1) == 8 && _Alignof(mixed1) == 8, "mixed1");
_Static_assert(sizeof(mixed2) == 4 && _Alignof(mixed2) == 4, "mixed2");
_Static_assert(sizeof(mixed3) == 24 && _Alignof(mixed3) == 4, "mixed3");
_Static_assert(sizeof(mixed4) == 12 && _Alignof(mixed4) == 4, "mixed4");
_Static_assert(sizeof(mixed5) == 12 && _Alignof(mixed5) == 4, "mixed5");
_Static_assert(sizeof(mixed6) == 4 && _Alignof(mixed6) == 2, "mixed6");
_Static_assert(sizeof(outer8) == 24 && _Alignof(outer8) == 8, "outer8");
_Static_assert(sizeof(outer1) == 2 && _Alignof(outer1) == 1, "outer1");
_Static_assert(sizeof(outer4) == 8 && _Alignof(outer4) == 4, "outer4");
_Static_assert(sizeof(gap8) == 24 && _Alignof(gap8) == 8, "gap8");
_Static_assert(sizeof(odd) == 28 && _Alignof(odd) == 4, "odd");
_Static_assert(sizeof(nested) == 24 && _Alignof(nested) == 8, "nested");
_Static_assert(sizeof(pack1) == 8 && _Alignof(pack1) == 1, "pack1");
_Static_assert(sizeof(pack1o) == 17 && _Alignof(pack1o) == 1, "pack1o");
_Static_assert(sizeof(pack2) == 12 && _Alignof(pack2) == 2, "pack2");
_Static_assert(sizeof(pack2o) == 10 && _Alignof(pack2o) == 2, "pack2o");
_Static_assert(sizeof(pack4o) == 20 && _Alignof(pack4o) == 4, "pack4o");
_Static_assert(sizeof(al16) == 16 && _Alignof(al16) == 16, "al16");
_Static_assert(sizeof(al16e) == 16 && _Alignof(al16e) == 16, "al16e");
_Static_assert(sizeof(al16m) == 16 && _Alignof(al16m) == 16, "al16m");
_Static_assert(sizeof(al32m) == 32 && _Alignof(al32m) == 32, "al32m");
_Static_assert(sizeof(alo) == 32 && _Alignof(alo) == 16, "alo");
_Static_assert(__builtin_offsetof(outer8, b) == 8, "outer8.b");
_Static_assert(__builtin_offsetof(outer1, a) == 1, "outer1.a");
_Static_assert(__builtin_offsetof(outer4, inner) == 4, "outer4.inner");
_Static_assert(__builtin_offsetof(gap8, b) == 16, "gap8.b");
_Static_assert(__builtin_offsetof(odd, a) == 4, "odd.a");
_Static_assert(__builtin_offsetof(nested, inner) == 8, "nested.inner");
_Static_assert(__builtin_offsetof(pack1o, a) == 1, "pack1o.a");
_Static_assert(__builtin_offsetof(pack2o, a) == 2, "pack2o.a");
_Static_assert(__builtin_offsetof(pack4o, a) == 4, "pack4o.a");
_Static_assert(__builtin_offsetof(alo, a) == 16, "alo.a");
only8 g8;
outer8 g;
outer4 h = {7};
gap8 gap = {1, 2};
only8 pass(only8 x) { return x; }
void *f(outer8 *o, int i) {
    only8 copy = g8;
    g = *o;
    g8 = copy;
    return o->a[i].p;
}
"#;
        accepted(compile(&dir, MSVC, "-std=gnu11", user));
        // -std=c11 admits these unions directly in a struct.
        dir.write(
            "root/include/sys_under_test.h",
            "typedef struct elem { int v; void *p; } elem;\n\
             typedef struct outer8 { int v; int n; union { elem a[]; double b[]; }; } outer8;\n",
        );
        accepted(compile(
            &dir,
            MSVC,
            "-std=c11",
            "_Static_assert(sizeof(outer8) == 24, \"outer8\");\n",
        ));
        let header = "typedef union only1 { char a[]; char b[]; } only1;\n";
        dir.write("root/include/sys_under_test.h", header);
        let out = compile(
            &dir,
            MSVC,
            "-std=gnu11",
            "union mine { int v; char t[]; };\n",
        );
        assert!(
            stderr(&out).contains("not allowed in a union"),
            "{}",
            stderr(&out)
        );
        let out = compile(&dir, GNU, "-std=gnu11", "");
        assert!(
            stderr(&out).contains("not allowed in a union"),
            "{}",
            stderr(&out)
        );
        dir.write("root/usr/include/sys_under_test.h", header);
        let out = compile(&dir, "x86_64-linux-gnu", "-std=gnu11", "");
        assert!(
            stderr(&out).contains("not allowed in a union"),
            "{}",
            stderr(&out)
        );
    }

    #[test]
    fn microsoft_anonymous_members() {
        let dir = Dir::new("anon");
        dir.write(
            "root/include/sys_under_test.h",
            "typedef struct pair { int a, b; } pair;\n",
        );
        let user = "struct outer { struct pair; int c; };\nstruct other { pair; };\n\
                    int f(struct outer *o, struct other *p) { return o->b + o->c + p->a; }\n";
        accepted(compile(&dir, GNU, "-std=gnu11", user));
        accepted(compile(&dir, MSVC, "-std=c11", user));
        assert!(!compile(&dir, GNU, "-std=c11", user).status.success());
        dir.write(
            "root/usr/include/sys_under_test.h",
            "typedef struct pair { int a, b; } pair;\n",
        );
        accepted(compile(&dir, "x86_64-linux-gnu", "-std=gnu11", ""));
        assert!(!compile(&dir, "x86_64-linux-gnu", "-std=gnu11", user)
            .status
            .success());
    }

    #[test]
    fn atomic_builtins_work_across_targets_and_strict_c11() {
        let dir = Dir::new("sync-all");
        dir.write("root/include/sys_under_test.h", "");
        dir.write("root/usr/include/sys_under_test.h", "");
        // GCC and Clang do not define these operations as macros.
        let user = "#ifdef __sync_fetch_and_add\n#error sync is a macro\n#endif\n                    #ifdef __atomic_load_n\n#error atomic is a macro\n#endif\n                    int x; int f(void) { return __sync_fetch_and_add(&x, 1) + __atomic_load_n(&x, __ATOMIC_SEQ_CST); }\n";
        for target in [
            GNU,
            MSVC,
            "x86_64-linux-gnu",
            "aarch64-linux-gnu",
            "arm64-apple-macos",
            "x86_64-apple-macos",
        ] {
            for std in ["-std=c11", "-std=gnu11"] {
                accepted(compile(&dir, target, std, user));
            }
            let dm = Command::new(HCC)
                .args(["-target", target, "-dM", "-E", "-x", "c", "-"])
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(dm.status.success(), "{}", stderr(&dm));
            let text = String::from_utf8_lossy(&dm.stdout);
            let atomic: Vec<&str> = text
                .lines()
                .filter(|line| {
                    line.contains("__ATOMIC_")
                        || line.contains("__sync_")
                        || line.contains("__atomic_")
                        || line.contains("__hcc_sync_")
                })
                .collect();
            assert_eq!(
                atomic,
                [
                    "#define __ATOMIC_ACQUIRE 2",
                    "#define __ATOMIC_ACQ_REL 4",
                    "#define __ATOMIC_CONSUME 1",
                    "#define __ATOMIC_RELAXED 0",
                    "#define __ATOMIC_RELEASE 3",
                    "#define __ATOMIC_SEQ_CST 5",
                ],
                "{target}: {text}"
            );
        }
        // A packed member used as the expected value is accessed unaligned.
        accepted(compile(
            &dir,
            GNU,
            "-std=gnu11",
            "struct __attribute__((packed)) e { char c; long long v; } e; long long x;\n\
             int f(void) { return __atomic_compare_exchange_n(&x, &e.v, 2, 0, 5, 5); }\n",
        ));
        let ir = std::fs::read_to_string(dir.name("u.ll")).unwrap();
        let unaligned = ir
            .lines()
            .filter(|l| l.contains("i64") && l.ends_with("align 1"))
            .count();
        assert_eq!(unaligned, 2, "{ir}");
        let out = compile(
            &dir,
            GNU,
            "-std=gnu11",
            "double d; double f(void) { return __atomic_load_n(&d, 5); }\n",
        );
        assert!(
            stderr(&out).contains("integer or pointer"),
            "{}",
            stderr(&out)
        );
    }

    #[test]
    fn windows_dll_storage_and_calling_conventions() {
        let dir = Dir::new("dll-storage");
        let src = dir.write(
            "dll.c",
            "__declspec(dllexport) int __stdcall exported(void) { return 1; }
             __attribute__((dllexport)) int exported2(void) { return 2; }
             __declspec(dllimport) int imported(void);
             int use_import(void) { return imported(); }
             __declspec(dllexport) int exported_var = 3;
             __declspec(dllimport) extern int imported_var;
             int read_import(void) { return imported_var; }
             int __cdecl c(void) { return 4; }
             int __fastcall f(void) { return 5; }
             int __thiscall t(void) { return 6; }
",
        );
        for target in [GNU, MSVC] {
            for opt in ["-O0", "-O1", "-O2"] {
                let out_path = dir.name("dll.ll");
                let out = Command::new(HCC)
                    .args([
                        "--dump-ir",
                        "-target",
                        target,
                        opt,
                        "-Werror",
                        &src,
                        "-o",
                        &out_path,
                    ])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{target} {opt}: {}", stderr(&out));
                let ir = std::fs::read_to_string(&out_path).unwrap();
                assert!(
                    ir.contains("define dllexport i32 @exported()"),
                    "{target} {opt}:\n{ir}"
                );
                assert!(
                    ir.contains("define dllexport i32 @exported2()"),
                    "{target} {opt}:\n{ir}"
                );
                assert!(
                    ir.contains("declare dllimport i32 @imported()"),
                    "{target} {opt}:\n{ir}"
                );
                assert!(
                    ir.contains("@exported_var = dllexport global i32 3"),
                    "{target} {opt}:\n{ir}"
                );
                assert!(
                    ir.contains("@imported_var = external dllimport global i32"),
                    "{target} {opt}:\n{ir}"
                );
                assert!(
                    !stderr(&out).contains("unknown attribute"),
                    "{}",
                    stderr(&out)
                );
            }
        }
        let linux_src = dir.write(
            "linux.c",
            "__attribute__((dllexport)) int exported(void) { return 1; }
",
        );
        let linux = Command::new(HCC)
            .args([
                "--dump-ir",
                "-target",
                "x86_64-linux-gnu",
                &linux_src,
                "-o",
                &dir.name("linux.ll"),
            ])
            .output()
            .unwrap();
        assert!(linux.status.success(), "{}", stderr(&linux));
        assert!(
            stderr(&linux).contains("unknown attribute 'dllexport' ignored"),
            "{}",
            stderr(&linux)
        );
    }

    #[test]
    fn windows_dllimport_rejects_invalid_implicit_extern() {
        let dir = Dir::new("dll-implicit-extern");
        for target in [GNU, MSVC] {
            for (source, message) in [
                (
                    "void f(void) { for (__attribute__((dllimport)) int x; 0; ) {} }\n",
                    "a for-loop declaration cannot have a storage class",
                ),
                (
                    "void f(int n) { __attribute__((dllimport)) int (*p)[n]; (void)p; }\n",
                    "variably modified type cannot have linkage",
                ),
            ] {
                let src = dir.write("bad.c", source);
                let out = Command::new(HCC)
                    .args([
                        "--dump-ir",
                        "-target",
                        target,
                        "-std=c11",
                        &src,
                        "-o",
                        &dir.name("bad.ll"),
                    ])
                    .output()
                    .unwrap();
                assert!(!out.status.success(), "{target}: {source}");
                assert!(stderr(&out).contains(message), "{target}: {}", stderr(&out));
            }
            let src = dir.write(
                "good.c",
                "void f(void) { for (int i = 0; i < 1; i++) {} __attribute__((dllimport)) int *p; (void)p; }\n",
            );
            let out = Command::new(HCC)
                .args([
                    "--dump-ir",
                    "-target",
                    target,
                    "-std=c11",
                    &src,
                    "-o",
                    &dir.name("good.ll"),
                ])
                .output()
                .unwrap();
            assert!(out.status.success(), "{target}: {}", stderr(&out));
        }
    }

    #[test]
    fn windows_dll_storage_edge_cases() {
        let dir = Dir::new("dll-storage-edges");
        let cases = [
            (
                "inline.c",
                "__attribute__((dllexport)) inline int exported(void) { return 1; }\n",
                "dllexport i32 @exported()",
            ),
            (
                "block.c",
                "int read_value(void) { extern __attribute__((dllimport)) int value; return value; }\n",
                "@value = external dllimport global i32",
            ),
            (
                "tent.c",
                "__attribute__((dllimport)) int value; int read_value(void) { return value; }\n",
                "@value = external dllimport global i32",
            ),
            (
                "block_export.c",
                "int read_value(void) { extern __attribute__((dllexport)) int value; return value; } int value = 4;\n",
                "@value = dllexport global i32 4",
            ),
        ];
        for target in [GNU, MSVC] {
            for (name, source, needle) in cases {
                let src = dir.write(name, source);
                let out_path = dir.name("edge.ll");
                let out = Command::new(HCC)
                    .args([
                        "--dump-ir",
                        "-target",
                        target,
                        "-std=c11",
                        &src,
                        "-o",
                        &out_path,
                    ])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{target} {name}: {}", stderr(&out));
                let ir = std::fs::read_to_string(&out_path).unwrap();
                assert!(ir.contains(needle), "{target} {name}:\n{ir}");
                assert!(
                    !ir.contains("available_externally"),
                    "{target} {name}:\n{ir}"
                );
            }
        }
    }
}
