//! Step 21: the LLVM path writes objects and programs through the LLVM
//! library, without Clang (docs/LLVM_LIBRARY.md).
//!
//! These tests run on x86-64 and AArch64 Linux. When libLLVM is not
//! installed they are skipped, unless `HCC_REQUIRE_LLVM` is set (CI sets
//! it). The cross-compilation test needs the other architecture's cross
//! toolchain and qemu, and is skipped without them unless
//! `HCC_REQUIRE_CROSS` is set.

#![cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos"
))]

/// Whether the tests run on macOS, where the output is Mach-O.
const MACOS: bool = cfg!(target_os = "macos");

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HCC: &str = env!("CARGO_BIN_EXE_hcc");

/// The ELF `e_machine` values (gABI) of the two Linux architectures.
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// This host's architecture, and the other Linux architecture.
#[cfg(target_arch = "x86_64")]
const HOST: (&str, u16, &str) = ("x86_64", EM_X86_64, "/lib64/ld-linux-x86-64.so.2");
#[cfg(target_arch = "x86_64")]
const OTHER: (&str, u16, &str) = ("aarch64", EM_AARCH64, "/lib/ld-linux-aarch64.so.1");
#[cfg(target_arch = "aarch64")]
const HOST: (&str, u16, &str) = ("aarch64", EM_AARCH64, "/lib/ld-linux-aarch64.so.1");
#[cfg(target_arch = "aarch64")]
const OTHER: (&str, u16, &str) = ("x86_64", EM_X86_64, "/lib64/ld-linux-x86-64.so.2");

/// Checks that `file` is a Mach-O file for this Mac's architecture.
fn assert_macho(file: &str) -> Vec<u8> {
    let bytes = std::fs::read(file).unwrap();
    // MH_MAGIC_64, little-endian.
    assert_eq!(&bytes[..4], b"\xcf\xfa\xed\xfe", "{file}");
    let cpu = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let expected = if cfg!(target_arch = "aarch64") {
        0x0100_000c // CPU_TYPE_ARM64
    } else {
        0x0100_0007 // CPU_TYPE_X86_64
    };
    assert_eq!(cpu, expected, "{file}");
    bytes
}

/// The Mach-O file type (`filetype`) of a 64-bit Mach-O file.
fn macho_filetype(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]])
}

/// Checks that `file` is an ELF file for `machine`.
fn assert_elf(file: &str, machine: u16) -> Vec<u8> {
    let bytes = std::fs::read(file).unwrap();
    assert_eq!(&bytes[..4], b"\x7fELF", "{file}");
    assert_eq!(
        u16::from_le_bytes([bytes[18], bytes[19]]),
        machine,
        "{file}"
    );
    bytes
}

/// Checks that `file` is a relocatable object file for `machine`.
fn assert_object(file: &str, machine: u16) {
    if MACOS {
        let bytes = assert_macho(file);
        assert_eq!(macho_filetype(&bytes), 1, "{file} is not MH_OBJECT");
        return;
    }
    let bytes = assert_elf(file, machine);
    assert_eq!(
        u16::from_le_bytes([bytes[16], bytes[17]]),
        1,
        "{file} is not ET_REL"
    );
}

/// Checks that `file` is a dynamically linked program for an architecture.
fn assert_program(file: &str, (_, machine, loader): (&str, u16, &str)) {
    if MACOS {
        let bytes = assert_macho(file);
        assert_eq!(macho_filetype(&bytes), 2, "{file} is not MH_EXECUTE");
        return;
    }
    let bytes = assert_elf(file, machine);
    assert!(
        bytes
            .windows(loader.len())
            .any(|window| window == loader.as_bytes()),
        "{file} does not name {loader}"
    );
}

/// `twice` in preprocessed assembly for `arch`.
fn twice_assembly(arch: &str) -> &'static str {
    if MACOS && arch == "aarch64" {
        "// helper routine\n#define SCALE 1\n.text // don't\n.globl _twice\n.p2align 2\n_twice:\n  lsl w0, w0, #SCALE\n  ret\n"
    } else if MACOS {
        "# helper routine\n#define SCALE 2\n.text # don't\n.globl _twice\n_twice:\n  movl %edi, %eax\n  imull $SCALE, %eax\n  ret\n"
    } else if arch == "aarch64" {
        "// helper routine\n#define SCALE 1\n.text // don't\n.globl twice\ntwice:\n  lsl w0, w0, #SCALE\n  ret\n\
         .section .note.GNU-stack,\"\",%progbits\n"
    } else {
        "# helper routine\n#define SCALE 2\n.text # don't\n.globl twice\ntwice:\n  movl %edi, %eax\n  imull $SCALE, %eax\n  ret\n\
         .section .note.GNU-stack,\"\",@progbits\n"
    }
}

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
    let mut cmd = Command::new(HCC);
    if !args.iter().any(|a| a.starts_with("-std=")) {
        cmd.arg("-std=c11");
    }
    cmd.args(args)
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
        assert_program(&prog, HOST);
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
    assert_object(&obj, HOST.1);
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
    ok(&dir, &["--dump-ir", &main, "-o", &ll]);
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
            if MACOS {
                "-Wl,-dead_strip"
            } else {
                "-Wl,--as-needed"
            },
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

    let asm = dir.write("twice.S", twice_assembly(HOST.0));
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
    if MACOS {
        // macOS has no static system libraries.
        let out = hcc(&dir, &["--link", "-static", &src, "-o", &dir.name("s")]);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("-static is not supported"));
        return;
    }
    let stat = dir.name("s");
    ok(&dir, &["--link", "-static", &src, "-o", &stat]);
    assert_eq!(run(&stat).0, Some(7));
}

/// A shared library that calls back into the program loading it.
const PLUGIN: &str = "int host_base(void);\n\
int plugin_count = 2;\n\
static _Thread_local int plugin_tls = 3;\n\
int plugin_value(void) { return host_base() + plugin_count + plugin_tls; }\n";

/// A program that loads the shared library named by `PLUGIN_PATH`.
const LOADER: &str = "void *dlopen(const char *, int);\n\
void *dlsym(void *, const char *);\n\
int host_base(void) { return 30; }\n\
int main(void) {\n\
  void *lib = dlopen(PLUGIN_PATH, 2);\n\
  if (!lib) return 1;\n\
  int (*value)(void) = (int (*)(void))dlsym(lib, \"plugin_value\");\n\
  return value ? value() : 2;\n\
}\n";

/// Checks that `file` is a shared library: an ELF shared object with no
/// program interpreter.
fn assert_shared(file: &str, (_, machine, loader): (&str, u16, &str)) {
    if MACOS {
        let bytes = assert_macho(file);
        assert_eq!(macho_filetype(&bytes), 6, "{file} is not MH_DYLIB");
        return;
    }
    let bytes = assert_elf(file, machine);
    assert_eq!(u16::from_le_bytes([bytes[16], bytes[17]]), 3, "{file}");
    assert!(
        !bytes
            .windows(loader.len())
            .any(|window| window == loader.as_bytes()),
        "{file} names {loader}"
    );
}

#[test]
fn shared_libraries_load_into_exporting_programs() {
    let dir = Dir::new("shared");
    if !available(&dir) {
        return;
    }
    let plugin = dir.write("plugin.c", PLUGIN);
    let loader = dir.write("loader.c", LOADER);
    let lib = dir.name("libplugin.so");
    let define = format!("-DPLUGIN_PATH=\"{lib}\"");
    let prog = dir.name("loader");
    for level in ["-O0", "-O2"] {
        ok(&dir, &["--link", level, "-shared", &plugin, "-o", &lib]);
        assert_shared(&lib, HOST);
        ok(
            &dir,
            &[
                "--link",
                level,
                &define,
                &loader,
                "-ldl",
                "-rdynamic",
                "-o",
                &prog,
            ],
        );
        assert_program(&prog, HOST);
        assert_eq!(run(&prog).0, Some(35), "{level}");
    }
    let obj = dir.name("plugin.o");
    ok(&dir, &["-c", "-O2", &plugin, "-o", &obj]);
    ok(&dir, &["--link", "-shared", &obj, "-o", &lib]);
    assert_shared(&lib, HOST);
    assert_eq!(run(&prog).0, Some(35));

    let out = hcc(
        &dir,
        &[
            "--llvm-driver=library",
            "--link",
            "-shared",
            "-static",
            &obj,
            "-o",
            &lib,
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be combined"));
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
            "-std=c11",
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

#[test]
fn runtime_helpers_and_thread_locals_link() {
    let dir = Dir::new("runtime");
    if !available(&dir) {
        return;
    }
    // 128-bit division and long double arithmetic need the compiler
    // runtime on AArch64; thread locals need the linker's TLS handling.
    let src = dir.write(
        "r.c",
        "static _Thread_local int tls = 5;\n\
         volatile unsigned long long big = 1000000007ULL;\n\
         volatile long double third = 3.0L;\n\
         int main(void) {\n\
           unsigned __int128 n = (unsigned __int128)big * big * big;\n\
           unsigned __int128 q = n / ((unsigned __int128)big * big);\n\
           long double x = (long double)(unsigned long long)q / third;\n\
           return q == big && x > 333333335.0L && x < 333333336.0L ? tls : 1;\n\
         }\n",
    );
    for level in ["-O0", "-O2"] {
        let prog = dir.name("r");
        ok(&dir, &["--link", level, &src, "-o", &prog]);
        assert_eq!(run(&prog).0, Some(5), "{level}");
        if MACOS {
            continue;
        }
        ok(&dir, &["--link", level, "-static", &src, "-o", &prog]);
        assert_elf(&prog, HOST.1);
        assert_eq!(run(&prog).0, Some(5), "{level} -static");
    }
}

/// The C11 7.12.14 comparison builtins on `long double`: every pair of
/// ordered values gives the right relations, and a quiet NaN leaves
/// `FE_INVALID` clear. Exit 1 means the flag was raised, 2 or 3 a wrong
/// result. This is not a differential test, because Clang's own builtins
/// raise the flag for binary128 when linked with libgcc.
const QUIET_COMPARE: &str = r#"#include <fenv.h>
#include <float.h>

/* Bit 5 gt, 4 ge, 3 lt, 2 le, 1 lg, 0 unordered. */
int relations(long double a, long double b) {
    return __builtin_isgreater(a, b) << 5 | __builtin_isgreaterequal(a, b) << 4
        | __builtin_isless(a, b) << 3 | __builtin_islessequal(a, b) << 2
        | __builtin_islessgreater(a, b) << 1 | __builtin_isunordered(a, b);
}

int branchy(long double a, long double b) {
    int r = 0;
    if (__builtin_isgreater(a, b)) r |= 32;
    if (__builtin_isgreaterequal(a, b)) r |= 16;
    if (__builtin_isless(a, b)) r |= 8;
    if (__builtin_islessequal(a, b)) r |= 4;
    if (__builtin_islessgreater(a, b)) r |= 2;
    if (__builtin_isunordered(a, b)) r |= 1;
    return r;
}

volatile long double values[] = {
    -__builtin_infl(), -LDBL_MAX, -2.0L, -1.0L - LDBL_EPSILON, -1.0L, -LDBL_MIN,
    -LDBL_TRUE_MIN, -0.0L, 0.0L, LDBL_TRUE_MIN, LDBL_MIN, 1.0L, 1.0L + LDBL_EPSILON,
    2.0L, LDBL_MAX, __builtin_infl(),
};
volatile long double nans[] = { __builtin_nanl(""), -__builtin_nanl(""), __builtin_nanl("1") };
volatile double dnan = __builtin_nan("");
volatile float fnan = __builtin_nanf("");
volatile int sink;

#define COUNT(a) ((int)(sizeof(a) / sizeof((a)[0])))

int main(void) {
    int i, j;
    for (i = 0; i < COUNT(values); i++)
        for (j = 0; j < COUNT(values); j++) {
            /* Indexes 7 and 8 are -0 and +0. */
            int x = i > 7 ? i - 1 : i, y = j > 7 ? j - 1 : j;
            int want = x > y ? 0x32 : x < y ? 0x0e : 0x14;
            if (relations(values[i], values[j]) != want || branchy(values[i], values[j]) != want)
                return 2;
        }
    feclearexcept(FE_ALL_EXCEPT);
    for (i = 0; i < COUNT(nans); i++) {
        for (j = 0; j < COUNT(values); j++)
            if (relations(nans[i], values[j]) != 1 || relations(values[j], nans[i]) != 1
                || branchy(nans[i], values[j]) != 1 || branchy(values[j], nans[i]) != 1)
                return 3;
        if (relations(nans[i], nans[0]) != 1 || branchy(nans[i], nans[2]) != 1)
            return 3;
        sink = __builtin_isgreater(nans[i], 1) + __builtin_islessequal(0.5, nans[i]);
        if (sink)
            return 3;
    }
    sink = __builtin_isless(dnan, values[3]) + __builtin_isgreaterequal(values[3], fnan);
    if (sink)
        return 3;
    return fetestexcept(FE_INVALID) ? 1 : 0;
}
"#;

#[test]
fn comparison_builtins_are_quiet_for_nan() {
    let dir = Dir::new("quiet");
    if !available(&dir) {
        return;
    }
    let src = dir.write("quiet.c", QUIET_COMPARE);
    let prog = dir.name("quiet");
    for level in ["-O0", "-O1", "-O2", "-O3"] {
        ok(&dir, &["--link", level, &src, "-lm", "-o", &prog]);
        assert_eq!(run(&prog).0, Some(0), "{level}");
    }
}

#[test]
fn cross_compiles_for_the_other_linux_architecture() {
    if MACOS {
        return;
    }
    let dir = Dir::new("cross");
    if !available(&dir) {
        return;
    }
    let (arch, machine, _) = OTHER;
    let target = format!("--target={arch}-linux-gnu");
    let main = dir.write("main.c", MAIN);
    let twice = dir.write("twice.c", TWICE);

    // Without the cross tools, a plain cross --link falls back to Clang,
    // and with no Clang either it says what the library path lacks.
    let fake = dir.path("fake-bin");
    std::fs::create_dir_all(&fake).unwrap();
    let clang = fake.join("clang");
    std::fs::write(&clang, "#!/bin/sh\necho stand-in-clang >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&clang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let plain = |path: &Path| {
        Command::new(HCC)
            .args([
                "-std=c11",
                target.as_str(),
                "--link",
                &main,
                "-o",
                &dir.name("a"),
            ])
            .env("PATH", path)
            .env_remove("HCC_LLVM")
            .env_remove("HCC_CLANG")
            .env_remove("HCC_LD")
            .env_remove("HCC_AS")
            .output()
            .expect("run hcc")
    };
    let out = plain(&fake);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("stand-in-clang"));
    let out = plain(&bare_path(&dir));
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("cannot run 'clang'"), "{err}");

    let obj = dir.name("twice.o");
    let out = hcc(&dir, &[&target, "-c", "-O2", &twice, "-o", &obj]);
    if !out.status.success() {
        // A libLLVM built for this host's architecture only.
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("libLLVM") && std::env::var_os("HCC_REQUIRE_CROSS").is_none(),
            "hcc {target} -c failed: {err}"
        );
        eprintln!("skipped: {err}");
        return;
    }
    assert_object(&obj, machine);
    let asm = dir.name("main.s");
    ok(&dir, &[&target, "-S", "-O1", &main, "-o", &asm]);

    let ld = format!("{arch}-linux-gnu-ld");
    let assembler = format!("{arch}-linux-gnu-as");
    let qemu = format!("qemu-{arch}");
    let sysroot = format!("/usr/{arch}-linux-gnu");
    let tools = [&ld, &assembler, &qemu].map(|tool| find_on_path(tool));
    let [Some(ld_path), Some(as_path), Some(qemu_path)] = tools else {
        assert!(
            std::env::var_os("HCC_REQUIRE_CROSS").is_none(),
            "{ld}, {assembler} and {qemu} are needed"
        );
        eprintln!("skipped: no {arch} cross toolchain and qemu");
        return;
    };
    let bin = dir.path("cross-bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, path) in [(&ld, ld_path), (&assembler, as_path)] {
        std::os::unix::fs::symlink(std::path::absolute(path).unwrap(), bin.join(name)).unwrap();
    }
    let link = |args: &[&str]| {
        let out = Command::new(HCC)
            .args([
                "-std=c11",
                target.as_str(),
                "--llvm-driver=library",
                "--link",
            ])
            .args(args)
            .env("PATH", &bin)
            .env_remove("HCC_CLANG")
            .env_remove("HCC_LD")
            .env_remove("HCC_AS")
            .output()
            .expect("run hcc");
        assert!(
            out.status.success(),
            "hcc {target} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let emulate = |program: &str| {
        let out = Command::new(&qemu_path)
            .args(["-L", &sysroot, program])
            .output()
            .expect("run qemu");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let expected = (Some(0), "90 1.4\n".to_string());
    let prog = dir.name("prog");
    link(&["-O2", &main, &twice, "-lm", "-o", &prog]);
    assert_program(&prog, OTHER);
    assert_eq!(emulate(&prog), expected);
    // With the cross tools installed, that is the default too, provided
    // hcc finds a library without HCC_LLVM.
    let unforced = |path: &Path, args: &[&str]| {
        Command::new(HCC)
            .arg("-std=c11")
            .arg(&target)
            .args(args)
            .env("PATH", path)
            .env_remove("HCC_LLVM")
            .env_remove("HCC_CLANG")
            .env_remove("HCC_LD")
            .env_remove("HCC_AS")
            .output()
            .expect("run hcc")
    };
    if unforced(&bin, &["-c", &twice, "-o", &dir.name("probe2.o")])
        .status
        .success()
    {
        let default = dir.name("default");
        let out = unforced(&bin, &["--link", &main, &twice, "-lm", "-o", &default]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_program(&default, OTHER);
        assert_eq!(emulate(&default), expected);
        // Assembly that needs a missing cross assembler goes to Clang.
        std::os::unix::fs::symlink(bin.join(&ld), fake.join(&ld)).unwrap();
        let out = unforced(&fake, &["--link", &asm, &obj, "-o", &dir.name("b")]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("stand-in-clang"), "{err}");
    } else {
        eprintln!("skipped the default cross link: no libLLVM without HCC_LLVM");
    }
    link(&[&asm, &obj, "-lm", "-o", &prog]);
    assert_eq!(emulate(&prog), expected);
    let pre = dir.write("twice.S", twice_assembly(arch));
    link(&["-static", &main, &pre, "-lm", "-o", &prog]);
    assert_elf(&prog, machine);
    assert_eq!(emulate(&prog), expected);

    let plugin = dir.write("plugin.c", PLUGIN);
    let loader = dir.write("loader.c", LOADER);
    let lib = dir.name("libplugin.so");
    let define = format!("-DPLUGIN_PATH=\"{lib}\"");
    link(&["-O2", "-shared", &plugin, "-o", &lib]);
    assert_shared(&lib, OTHER);
    link(&["-O2", &define, &loader, "-ldl", "-rdynamic", "-o", &prog]);
    assert_eq!(emulate(&prog).0, Some(35));

    let quiet = dir.write("quiet.c", QUIET_COMPARE);
    for level in ["-O0", "-O2"] {
        link(&[level, &quiet, "-lm", "-o", &prog]);
        assert_eq!(emulate(&prog).0, Some(0), "{level}");
    }
}

/// The library a release archive ships in `lib/llvm/lib`, beside `bin`.
#[test]
fn bundled_library_comes_before_installed_ones() {
    let dir = Dir::new("bundled");
    let prefix = dir.path("prefix");
    let lib = prefix.join("lib/llvm/lib");
    std::fs::create_dir_all(prefix.join("bin")).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    let exe = prefix.join("bin/hcc");
    // A hard link, because writing an executable while other tests start
    // processes can leave it busy. Copy only across file systems.
    if std::fs::hard_link(HCC, &exe).is_err() {
        std::fs::copy(HCC, &exe).unwrap();
    }
    let bundled = lib.join(if MACOS { "libLLVM.dylib" } else { "libLLVM.so" });
    std::fs::write(&bundled, "not a library").unwrap();
    let link = dir.path("hcc-link");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    let src = dir.write("a.c", "int f(void) { return 1; }\n");
    let compile = |program: &Path, named: Option<&str>| {
        let mut command = Command::new(program);
        command
            .args(["-std=c11", "-c", &src, "-o", &dir.name("a.o")])
            .env_remove("HCC_LLVM");
        if let Some(named) = named {
            command.env("HCC_LLVM", named);
        }
        run_copy(&mut command)
    };
    // The bundled library is chosen, also through a symbolic link to hcc,
    // and a broken one is reported instead of being passed over.
    for program in [&exe, &link] {
        let out = compile(program, None);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(err.contains("lib/llvm/lib/libLLVM"), "{err}");
    }
    // A plain --link reports it too, even with a Clang to fall back on.
    let fake = dir.path("fake-bin");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(fake.join("clang"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(
        fake.join("clang"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let out = run_copy(
        Command::new(&exe)
            .args(["-std=c11", "--link", &src, "-o", &dir.name("a")])
            .env("PATH", &fake)
            .env_remove("HCC_LLVM")
            .env_remove("HCC_CLANG"),
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("bundled libLLVM"), "{err}");
    // HCC_LLVM overrides it.
    let out = compile(&exe, Some("/nonexistent/libLLVM.so"));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("HCC_LLVM=/nonexistent/libLLVM.so"), "{err}");
}

/// Runs a copied executable. ETXTBSY means another test's child still
/// holds the copy open for writing.
fn run_copy(command: &mut Command) -> Output {
    loop {
        match command.output() {
            Err(err) if err.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => break result.expect("run hcc"),
        }
    }
}
