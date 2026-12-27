#!/usr/bin/env python3
"""Differential test runner.

Contract: build/hcc INPUT.c -o OUTPUT.ll  -> textual LLVM IR, exit 0.
For each tests/*.c:
  1. project compiler -> .ll; clang (backend only) links .ll -> binary A
  2. clang (black-box oracle) compiles the .c -> binary B
  3. run both; compare exit code, stdout, stderr.

A test may #include "..." relative to its own directory (headers under tests/
are not themselves tests). #include <...> searches this compiler's include/
directory and then the host C library, the same search the compiler uses.
Clang still uses the host headers. The declarations agree, so printf,
strlen, malloc, and the macros in limits.h can be compared.

Harness tests from 119 onward in tests/*.c do not use preprocessor
directives or headers. tests/hosted/*.c may include system headers such
as <math.h> and are run the same way as tests/*.c.
tests/hosted/08_threads.c uses <threads.h> and is linked with `-pthread`.
On macOS, and on Linux when the C library has no <threads.h>, the harness
also compiles and links lib/threads.c and points the Clang oracle at
include/ for the test file only (not for lib/threads.c, which would
otherwise pick up this compiler's <stdatomic.h>).
tests/posix/*.c need POSIX threads (`-pthread`) and are run only by
this native harness, not by the Windows Wine stand-in. On macOS the
harness runs tests/posix/darwin/*.c instead, so each fixture can use
the platform's `pthread_t` without preprocessor directives in the test.

tests/xabi/*_def.c is linked with the matching *_use.c in both directions:
this compiler's IR with a Clang object, and the reverse. Both must match
Clang compiling the two files together.

tests/gnu/*.c are GNU C: this compiler runs with -std=gnu11 and Clang with
-std=gnu11, and the two binaries must match. Each one is also compiled with
this compiler's default (strict C11), where it must be rejected with a
diagnostic and no crash, because every file there uses an extension that
is a C11 constraint violation.

tests/gnu/both/*.c use GNU spellings that strict C11 also accepts
(`__attribute__`, `__builtin_` functions, `__alignof__`): reserved
identifiers, not constraint violations. Each is compared with Clang in
both modes, -std=c11 and -std=gnu11.

On an AArch64 target (read from `clang -dumpmachine`: a native AArch64
Linux host, or wrappers that add the target), the AArch64
calling-convention tests in tests/arm64/ (pairs in tests/arm64/xabi/) are
run too, the same way.

__DATE__ and __TIME__ are also compared with Clang's (`-E`) under fixed
SOURCE_DATE_EPOCH values, and an invalid value must be rejected by both
(label pp/source_date_epoch).

Identifiers with universal character names or UTF-8 characters that C11
forbids (6.4.3p2, Annex D) must be rejected by both this compiler and
Clang, with an ordinary diagnostic (label lex/ucn_constraints).

With --backend llvm-library (PLAN.md step 21, docs/LLVM_LIBRARY.md), this
compiler's programs are built by hcc itself through the LLVM library
(`hcc --llvm-driver=library --link`, at the level `--opt` names; the
default is O0), and its side of each tests/xabi pair with `hcc -c`.
Unless `HCC_LLVM` is set, it uses the libLLVM of the oracle Clang's
release, because LLVM releases differ in one `__int128` calling detail.
A program whose result depends on optimisation (for example one that reads
floating-point exception flags, which LLVM may drop or move) can differ
from the unoptimised oracle at a level above O0. Such a result is accepted
only when Clang, compiling the same IR at the same level, gives it too and
the O0 library build gives the oracle's result.

With --backend own (PLAN.md step 18, docs/BACKEND_DESIGN.md section 13),
this compiler's programs are built with `hcc --backend=own --link` (and
its side of each tests/xabi pair with `--backend=own -c`) instead of IR
plus Clang, and are compared with the Clang oracle as above. The known
failures default to harness/own_backend_known_failures.txt: what the own
back end does not handle yet at its current milestone. `--own-opt O1`
(with --backend own) builds at -O1, which runs the back end's
optimisations (constant folding and dead-code removal); the default is
-O0.

Env: CC_UNDER_TEST, CLANG (default "clang"), TIMEOUT (seconds, default 10),
KNOWN_FAILURES (optional file of test labels, one per line, '#' comments:
those tests may fail without failing the run; the macOS job uses
harness/macos_known_failures.txt).
Exit status 0 only if every test not listed as a known failure passes.
"""
import argparse, os, re, shutil, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "harness"))
from target_arch import arch_of, clang_triple  # noqa: E402
COMPILER = Path(os.environ.get("CC_UNDER_TEST", ROOT / "build" / "hcc"))
OWN_BACKEND = False
# --backend llvm-library: build hcc's programs with hcc --link through the
# LLVM library (PLAN.md step 21) instead of handing the IR to Clang.
LLVM_LIBRARY = False
# `--own-opt`: the -O level of the own back end's builds.
OWN_OPT = "O0"
OWN_KNOWN_FAILURES = ROOT / "harness" / "own_backend_known_failures.txt"
CLANG = os.environ.get("CLANG", "clang")
TIMEOUT = float(os.environ.get("TIMEOUT", "10"))
MIN_CLANG_MAJOR = 18
# Apple numbers its Clang separately from LLVM. Apple Clang 16 (Xcode 16)
# reads the IR this compiler writes; the LLVM 15-17 problem behind
# MIN_CLANG_MAJOR is in the x86_64 backend, which an Apple Silicon Mac does
# not use.
MIN_APPLE_CLANG_MAJOR = 16
# On an Intel Mac the x86_64 backend is used, so Apple's Clang must have
# LLVM's fix too: Apple Clang 17 (Xcode 26) is built on LLVM 19.
MIN_APPLE_CLANG_MAJOR_X86_64 = 17

def clang_major():
    """(major version, is Apple Clang) from `clang --version`; major is None
    if it cannot be read."""
    try:
        out = subprocess.run([CLANG, "--version"], capture_output=True, text=True,
                             timeout=TIMEOUT).stdout
    except (OSError, subprocess.TimeoutExpired):
        return None, False
    m = re.search(r"version (\d+)", out)
    return (int(m.group(1)) if m else None), "Apple clang" in out

def llvm_library_for(major):
    """The libLLVM of the oracle Clang's major version, or None.

    LLVM releases differ in where an argument after a stacked __int128 goes
    (LLVM 20 moved it to %r9, as GCC has it), so the tests/xabi pairs must
    use the same LLVM release on both sides.
    """
    dirs = [d for d in os.environ.get("LD_LIBRARY_PATH", "").split(":") if d]
    multiarch = f"{os.uname().machine}-linux-gnu"
    dirs += [f"/usr/lib/{multiarch}", f"/lib/{multiarch}", "/usr/local/lib",
             "/usr/local/lib64", "/usr/lib64", "/usr/lib", f"/usr/lib/llvm-{major}/lib",
             f"/usr/lib64/llvm{major}/lib64", f"/usr/lib/llvm{major}/lib", f"/opt/llvm-{major}/lib"]
    pattern = re.compile(rf"libLLVM(\.so\.{major}(\.[0-9]+)*|-{major}(\.[0-9]+)*\.so(\.[0-9]+)*)$")
    for d in dirs:
        try:
            names = sorted(os.listdir(d))
        except OSError:
            continue
        for name in names:
            if pattern.match(name) and os.path.isfile(os.path.join(d, name)):
                return os.path.join(d, name)
    return None

def known_failures_path():
    path = os.environ.get("KNOWN_FAILURES")
    if not path and OWN_BACKEND:
        path = str(OWN_KNOWN_FAILURES)
    return path

def own_rejection(result):
    """Whether a failure is acceptable for a listed test.

    With --backend own, only the back end's clean rejection of a construct
    a later milestone covers is; a crash, a wrong result or any other
    failure of a listed test is still a failure.
    """
    return not OWN_BACKEND or "not supported yet (milestone M" in result

def known_failures():
    path = known_failures_path()
    if not path:
        return set()
    names = set()
    for line in Path(path).read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            names.add(line)
    return names

def run(cmd):
    try:
        p = subprocess.run(cmd, capture_output=True, timeout=TIMEOUT)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return "timeout", b"", b""
    except OSError as e:
        return "oserror", b"", str(e).encode()

def incomplete(result):
    """A reason when a program did not run to completion, else None."""
    if not isinstance(result[0], int):
        return f"{result[0]}: {result[2].decode(errors='replace')[:200]}".rstrip(": ")
    if result[0] < 0:
        return f"killed by signal {-result[0]}"
    return None


# Prefix of a result where the Clang oracle's own program did not finish.
# A known-failure entry does not cover it: there is no reference result.
ORACLE_INCOMPLETE = "oracle program did not complete"


THREADS_RUNTIME = ROOT / "lib" / "threads.c"


def uses_c11_threads(src):
    return src.name == "08_threads.c"


def native_needs_threads_shim():
    """macOS has no C library <threads.h>; some Linux C libraries also lack it."""
    if sys.platform == "darwin":
        return True
    return not Path("/usr/include/threads.h").is_file()


def test(src, tmp, std="c11", link=None, extra_srcs=None, oracle_flags=None):
    name = src.stem
    ll, a, b = tmp / f"{name}.ll", tmp / f"{name}.mine", tmp / f"{name}.ref"
    extras = link if link is not None else ["-lm"]
    extra_srcs = list(extra_srcs or [])
    oracle_flags = list(oracle_flags or [])
    ours = [str(COMPILER)] + ([f"-std={std}"] if std != "c11" else [])
    extra_lls = []
    for i, es in enumerate(extra_srcs if not (OWN_BACKEND or LLVM_LIBRARY) else []):
        ell = tmp / f"{name}.extra{i}.ll"
        rc, _, err = run(ours + [str(es), "-o", str(ell)])
        if rc != 0:
            return (f"compiler failed on {es.name} ({rc}): "
                    + err.decode(errors="replace").strip()[:300])
        extra_lls.append(str(ell))
    if OWN_BACKEND:
        rc, _, err = run(ours + ["--backend=own", f"-{OWN_OPT}", "--link", str(src),
                                 *map(str, extra_srcs), "-o", str(a)] + extras)
        if rc != 0:
            # Show the error, not the warnings (and caret lines) before it.
            text = err.decode(errors="replace").strip()
            errors = [line for line in text.splitlines() if "error:" in line]
            return f"own back end failed ({rc}): {(errors[-1] if errors else text)[:300]}"
    elif LLVM_LIBRARY:
        rc, _, err = run(ours + ["--llvm-driver=library", f"-{OWN_OPT}", "--link", str(src),
                                 *map(str, extra_srcs), "-o", str(a)] + extras)
        if rc != 0:
            return f"LLVM library build failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
    else:
        rc, _, err = run(ours + [str(src), "-o", str(ll)])
        if rc != 0:
            return f"compiler failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
        rc, _, err = run([CLANG, "-w", str(ll), *extra_lls, "-o", str(a)] + extras)
        if rc != 0:
            return f"clang rejected IR ({rc}): {err.decode(errors='replace').strip()[:300]}"
    oracle_extra_objs = []
    for i, es in enumerate(extra_srcs):
        # Do not pass oracle_flags here: -I include/ would shadow the host
        # <stdatomic.h> when compiling lib/threads.c.
        ob = tmp / f"{name}.extra{i}.ref.o"
        rc, _, err = run([CLANG, "-w", f"-std={std}", "-c", str(es), "-o", str(ob)])
        if rc != 0:
            return (f"oracle compile failed on {es.name} ({rc}): "
                    + err.decode(errors="replace").strip()[:300])
        oracle_extra_objs.append(str(ob))
    rc, _, err = run(
        [CLANG, "-w", f"-std={std}", str(src), *oracle_extra_objs, "-o", str(b)]
        + extras + oracle_flags
    )
    if rc != 0:
        return f"oracle compile failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
    got, exp = run([str(a)]), run([str(b)])
    reason = incomplete(exp)
    if reason:
        return f"{ORACLE_INCOMPLETE} ({reason})"
    reason = incomplete(got)
    if reason:
        return f"this compiler's program did not complete ({reason})"
    if got != exp and not (LLVM_LIBRARY and OWN_OPT != "O0" and
                           optimisation_explains(ours, [src, *extra_srcs], extras, tmp, got, exp)):
        return f"mismatch: got exit={got[0]} out={got[1][:100]!r}, expected exit={exp[0]} out={exp[1][:100]!r}"
    if uses_c11_threads(src) and got[0] != 0:
        return f"ours run failed (exit {got[0]}, expected 0)"
    return None

def optimisation_explains(ours, srcs, extras, tmp, got, exp):
    """Whether a mismatch of an optimised --backend llvm-library build comes
    from LLVM's optimiser alone: Clang compiling the same IR at the same
    level gives the same result, and the O0 library build gives the
    oracle's."""
    name = srcs[0].stem
    lls = []
    for i, s in enumerate(srcs):
        ll = tmp / f"{name}.opt{i}.ll"
        rc, _, _ = run(ours + [str(s), "-o", str(ll)])
        if rc != 0:
            return False
        lls.append(str(ll))
    same_level = tmp / f"{name}.opt"
    rc, _, _ = run([CLANG, "-w", f"-{OWN_OPT}", *lls, "-o", str(same_level)] + extras)
    if rc != 0 or run([str(same_level)]) != got:
        return False
    plain = tmp / f"{name}.o0"
    rc, _, _ = run(ours + ["--llvm-driver=library", "-O0", "--link", *map(str, srcs),
                           "-o", str(plain)] + extras)
    return rc == 0 and run([str(plain)]) == exp

def test_gnu(src, tmp):
    """GNU C: differential at -std=gnu11, and rejected in strict C11."""
    ll = tmp / f"{src.stem}.strict.ll"
    rc, _, err = run([str(COMPILER), str(src), "-o", str(ll)])
    if rc == 0:
        return "strict C11 accepted a GNU-only program"
    if not isinstance(rc, int) or rc < 0 or rc >= 100:
        return f"strict C11 did not exit with a diagnostic ({rc})"
    if b"error:" not in err:
        return "strict C11 rejected the program without an error message"
    return test(src, tmp, "gnu11")

def test_both(src, tmp):
    """Accepted in both modes: differential at -std=c11 and -std=gnu11."""
    return test(src, tmp) or test(src, tmp, "gnu11")


def test_cross(def_src, use_src, tmp):
    """Link one translation unit from this compiler with one from Clang.

    `*_def.c` is the callee and `*_use.c` is main. Both directions must match
    a binary Clang built from both files.
    """
    name = def_src.name[: -len("_def.c")]
    ref = tmp / f"{name}.ref"

    def compile_ours(src, ll):
        if LLVM_LIBRARY:
            return run([str(COMPILER), f"-{OWN_OPT}", "-c", str(src), "-o", str(ll)])
        if OWN_BACKEND:
            # An object file; Clang links it like the .ll below.
            return run([str(COMPILER), "--backend=own", f"-{OWN_OPT}", "-c", str(src), "-o", str(ll)])
        return run([str(COMPILER), str(src), "-o", str(ll)])

    def clang_obj(src, obj):
        return run([CLANG, "-w", "-std=c11", "-c", str(src), "-o", str(obj)])

    rc, _, err = run([CLANG, "-w", "-std=c11", str(def_src), str(use_src), "-o", str(ref), "-lm"])
    if rc != 0:
        return f"oracle compile failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
    expected = run([str(ref)])
    reason = incomplete(expected)
    if reason:
        return f"{ORACLE_INCOMPLETE} ({reason})"

    def mixed(our_src, clang_src, label):
        # Ours is an object file with the own back end (not the Clang .o).
        ll = tmp / (f"{name}.{label}.own.o" if OWN_BACKEND or LLVM_LIBRARY else f"{name}.{label}.ll")
        obj = tmp / f"{name}.{label}.o"
        binary = tmp / f"{name}.{label}"
        rc, _, err = compile_ours(our_src, ll)
        if rc != 0:
            return f"{label}: compiler failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
        rc, _, err = clang_obj(clang_src, obj)
        if rc != 0:
            return f"{label}: clang failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
        if LLVM_LIBRARY:
            rc, _, err = run([str(COMPILER), "--llvm-driver=library", "--link", str(ll), str(obj),
                              "-o", str(binary), "-lm"])
        else:
            rc, _, err = run([CLANG, "-w", str(ll), str(obj), "-o", str(binary), "-lm"])
        if rc != 0:
            return f"{label}: link failed ({rc}): {err.decode(errors='replace').strip()[:300]}"
        got = run([str(binary)])
        reason = incomplete(got)
        if reason:
            return f"{label}: program did not complete ({reason})"
        if got != expected:
            return (
                f"{label}: mismatch got exit={got[0]} out={got[1][:80]!r}, "
                f"expected exit={expected[0]} out={expected[1][:80]!r}"
            )
        return None

    return mixed(def_src, use_src, "our-def") or mixed(use_src, def_src, "our-use")


def test_source_date_epoch(tmp):
    """__DATE__ and __TIME__ under SOURCE_DATE_EPOCH, against Clang's."""
    src = tmp / "date_time.c"
    src.write_text("__DATE__ __TIME__\n")

    def preprocess(cmd, epoch):
        """(exit status, the string literals printed, stderr)."""
        env = {**os.environ, "SOURCE_DATE_EPOCH": epoch}
        try:
            done = subprocess.run(cmd, env=env, capture_output=True, text=True,
                                  errors="replace", timeout=TIMEOUT)
        except (OSError, subprocess.TimeoutExpired) as e:
            return None, [], str(e)
        return done.returncode, re.findall(r'"[^"]*"', done.stdout), done.stderr

    ours = [str(COMPILER), "-E", str(src)]
    ref = [CLANG, "-E", "-P", str(src)]
    # The epoch, a leap day in a century year, a one-digit day, the maximum.
    for epoch in ("0", "951827696", "1772323200", "253402300799"):
        got, expected = preprocess(ours, epoch), preprocess(ref, epoch)
        if got[0] != 0 or expected[0] != 0:
            return (f"SOURCE_DATE_EPOCH={epoch}: preprocessing failed: ours exit={got[0]} "
                    f"{got[2][:200]!r}, clang exit={expected[0]} {expected[2][:200]!r}")
        if len(got[1]) != 2 or got[1] != expected[1]:
            return f"SOURCE_DATE_EPOCH={epoch}: got {got[1]}, expected {expected[1]}"
    invalid = ["abc", "-1", " 5", "", "253402300800"]
    if os.name == "posix":
        invalid.append("1\udcff")  # byte 0xff: not valid UTF-8
    for epoch in invalid:
        got, expected = preprocess(ours, epoch), preprocess(ref, epoch)
        # An ordinary diagnostic: exit status 1, no panic (101) or signal.
        if got[0] != 1 or "panicked" in got[2]:
            return f"SOURCE_DATE_EPOCH={epoch!r} must be rejected with exit 1: got exit={got[0]} {got[2][:200]!r}"
        if not isinstance(expected[0], int) or expected[0] <= 0:
            return f"SOURCE_DATE_EPOCH={epoch!r}: Clang did not reject it (exit={expected[0]})"
    return None


# C11 6.4.3p2 and Annex D: each must be rejected (strict C11, both compilers).
UCN_INVALID = {
    "basic_char": "int a\\u0041;\n",            # U+0041 is 'A'
    "control": "int a\\u0009;\n",
    "dollar": "int a\\u0024b;\n",               # allowed by 6.4.3, not by D.1
    "surrogate": "int a\\uD800;\n",
    "too_large": "int a\\U00110000;\n",
    "initial_combining_ucn": "int \\u0301x;\n",   # D.2
    "initial_combining_utf8": "int \u0301x;\n",
    "not_in_annex_d": "int a\\u00D7;\n",        # multiplication sign
    "utf8_not_in_annex_d": "int a\u00d7b;\n",
}


def test_ucn_constraints(tmp):
    """Identifiers that C11 forbids are rejected by both compilers."""
    problems = []
    for name, text in UCN_INVALID.items():
        src = tmp / f"ucn_{name}.c"
        src.write_bytes(text.encode("utf-8"))
        rc, _, err = run([str(COMPILER), str(src), "-o", str(tmp / f"ucn_{name}.ll")])
        if rc != 1 or b"panicked" in err or b"error:" not in err:
            problems.append(f"{name}: this compiler exit={rc} {err.decode(errors='replace')[:160]!r}")
        crc, _, _ = run([CLANG, "-std=c11", "-fsyntax-only", str(src)])
        if not isinstance(crc, int) or crc <= 0:
            problems.append(f"{name}: Clang accepted it (exit={crc})")
    return "; ".join(problems) or None


def main():
    global OWN_BACKEND, OWN_OPT, LLVM_LIBRARY
    ap = argparse.ArgumentParser(usage=f"{sys.argv[0]} [--backend llvm|own|llvm-library [--own-opt O0|O1|O2] [--opt O0|O1|O2|O3|Os|Oz]]")
    ap.add_argument("--backend", choices=["llvm", "own", "llvm-library"], default="llvm")
    ap.add_argument("--own-opt", choices=["O0", "O1", "O2"], default=None)
    ap.add_argument("--opt", choices=["O0", "O1", "O2", "O3", "Os", "Oz"], default=None)
    args = ap.parse_args()
    OWN_BACKEND = args.backend == "own"
    LLVM_LIBRARY = args.backend == "llvm-library"
    if args.own_opt and not OWN_BACKEND:
        ap.error("--own-opt needs --backend own")
    if args.opt and not LLVM_LIBRARY:
        ap.error("--opt needs --backend llvm-library")
    OWN_OPT = args.own_opt or args.opt or "O0"
    tests = sorted((ROOT / "tests").glob("*.c"))
    hosted = sorted((ROOT / "tests" / "hosted").glob("*.c"))
    posix_root = ROOT / "tests" / "posix"
    if sys.platform == "darwin":
        posix = sorted((posix_root / "darwin").glob("*.c"))
    else:
        posix = sorted(posix_root.glob("*.c"))
    crosses = sorted((ROOT / "tests" / "xabi").glob("*_def.c"))
    gnu = sorted((ROOT / "tests" / "gnu").glob("*.c"))
    both = sorted((ROOT / "tests" / "gnu" / "both").glob("*.c"))
    problems = []
    triple = ""
    if shutil.which(CLANG):
        # The target decides whether tests/arm64 runs; a run that cannot
        # read it must not pass with that coverage silently missing.
        triple = clang_triple(CLANG)
        if not triple:
            problems.append(f"cannot read the target from `{CLANG} -dumpmachine`")
        elif arch_of(triple) == "aarch64":
            hosted += sorted((ROOT / "tests" / "arm64").glob("*.c"))
            crosses += sorted((ROOT / "tests" / "arm64" / "xabi").glob("*_def.c"))
    if not (COMPILER.is_file() and os.access(COMPILER, os.X_OK)):
        problems.append(f"compiler not found/executable: {COMPILER}")
    if shutil.which(CLANG) is None:
        problems.append(f"clang not found: {CLANG}")
    else:
        major, apple = clang_major()
        if apple:
            need = MIN_APPLE_CLANG_MAJOR
            if arch_of(triple) == "x86_64":
                need = MIN_APPLE_CLANG_MAJOR_X86_64
            if major is None or major < need:
                problems.append(f"Apple Clang >= {need} is required here; got: {major}")
        elif major is None or major < MIN_CLANG_MAJOR:
            problems.append(
                f"Clang/LLVM >= {MIN_CLANG_MAJOR} is required (LLVM 15-17 split an "
                f"i128 argument between a register and the stack); got: {major}"
            )
    if LLVM_LIBRARY and not problems and not os.environ.get("HCC_LLVM"):
        library = llvm_library_for(clang_major()[0])
        if library:
            os.environ["HCC_LLVM"] = library
            print(f"LLVM library: {library}")
        else:
            # Without a pin, hcc would load the newest libLLVM it finds,
            # which may be another release with the __int128 difference.
            problems.append(
                f"no libLLVM {clang_major()[0]} found for the oracle Clang's release; "
                "install it or set HCC_LLVM to its path"
            )
    total = len(tests) + len(hosted) + len(posix) + len(crosses) + len(gnu) + len(both) + 2
    if problems:
        for t in tests:
            print(f"FAIL {t.name}: " + "; ".join(problems))
        for t in hosted:
            print(f"FAIL {t.parent.name}/{t.name}: " + "; ".join(problems))
        for t in posix:
            print(f"FAIL {t.relative_to(ROOT / 'tests').as_posix()}: " + "; ".join(problems))
        for t in crosses + gnu:
            print(f"FAIL {t.parent.name}/{t.name}: " + "; ".join(problems))
        for t in both:
            print(f"FAIL gnu/both/{t.name}: " + "; ".join(problems))
        print("FAIL pp/source_date_epoch: " + "; ".join(problems))
        print("FAIL lex/ucn_constraints: " + "; ".join(problems))
        print(f"\n0/{total} passed")
        return 1
    known = known_failures()
    passed = 0
    expected_failures = []
    now_passing = []

    def report(label, r):
        nonlocal passed
        if r is None:
            passed += 1
            if label in known:
                now_passing.append(label)
            print(f"PASS {label}")
        elif label in known and not r.startswith(ORACLE_INCOMPLETE) and own_rejection(r):
            expected_failures.append(label)
            print(f"KNOWN {label}: {r}")
        else:
            print(f"FAIL {label}: {r}")

    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        for t in tests:
            report(t.name, test(t, tmp))
        for t in hosted:
            label = f"{t.parent.relative_to(ROOT / 'tests').as_posix()}/{t.name}"
            if uses_c11_threads(t):
                extra = [THREADS_RUNTIME] if native_needs_threads_shim() else []
                flags = ["-I", str(ROOT / "include")] if extra else []
                report(label, test(t, tmp, link=["-lm", "-pthread"],
                                   extra_srcs=extra, oracle_flags=flags))
            else:
                report(label, test(t, tmp))
        for t in posix:
            report(f"{t.relative_to(ROOT / 'tests').as_posix()}", test(t, tmp, link=["-lm", "-pthread"]))
        for t in crosses:
            use = t.with_name(t.name[: -len("_def.c")] + "_use.c")
            label = f"{t.parent.relative_to(ROOT / 'tests').as_posix()}/{t.name[: -len('_def.c')]}"
            report(label, f"missing {use.name}" if not use.is_file() else test_cross(t, use, tmp))
        for t in gnu:
            report(f"{t.parent.name}/{t.name}", test_gnu(t, tmp))
        for t in both:
            report(f"gnu/both/{t.name}", test_both(t, tmp))
        report("pp/source_date_epoch", test_source_date_epoch(tmp))
        report("lex/ucn_constraints", test_ucn_constraints(tmp))
    unexpected = total - passed - len(expected_failures)
    if known:
        print(f"\n{passed}/{total} passed, {len(expected_failures)} known failures, "
              f"{unexpected} unexpected failures")
        for label in now_passing:
            print(f"now passing (remove from {known_failures_path()}): {label}")
    else:
        print(f"\n{passed}/{total} passed")
    return 0 if unexpected == 0 else 1

if __name__ == "__main__":
    sys.exit(main())
