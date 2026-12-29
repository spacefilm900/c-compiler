"""The target a harness run builds for, read from the oracle Clang.

The harnesses compare this compiler with Clang for the same target. On an
x86_64 host that is x86_64 Linux; on a native AArch64 Linux host (or with
CLANG and CC_UNDER_TEST wrappers that add `--target=aarch64-linux-gnu`) it
is AArch64 Linux. Suites whose expected results were written for x86_64
(the Writing a C Compiler book's tests assume a signed `char`, and some link
x86-64 assembly) use this to pick Clang as the oracle elsewhere.
"""

import subprocess


def clang_triple(clang: str) -> str:
    """`clang -dumpmachine`, or "" when Clang cannot be run."""
    try:
        proc = subprocess.run([clang, "-dumpmachine"], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return ""
    return proc.stdout.strip() if proc.returncode == 0 else ""


def arch_of(triple: str) -> str:
    """The architecture part of a triple: x86_64, aarch64, ..."""
    arch = triple.split("-", 1)[0]
    return "aarch64" if arch == "arm64" else arch


# tests/hosted/04_fp_compare_macros.c: the result C11 7.12.14 requires,
# and the result of a build whose comparisons raise FE_INVALID.
FP_COMPARE_TEST = "04_fp_compare_macros.c"
FP_COMPARE_QUIET = (0, b"1 1 0 2 50 14\n", b"")
FP_COMPARE_RAISED = (1, b"", b"")


def expected_result(triple: str, name: str, oracle: tuple) -> tuple:
    """The result this compiler's build of test `name` must give.

    That is the Clang oracle's result, with one exception. On AArch64
    Linux, Clang's comparison builtins raise FE_INVALID for a quiet NaN
    in a `long double` when linked with libgcc, and glibc releases before
    the one that works around this for Clang expand the <math.h> macros
    to those builtins (docs/LLVM_LIBRARY.md). There the C11 result is
    required even when the oracle raises the flag, so a build of this
    compiler that raises it too still fails. Any other oracle result is
    kept.
    """
    if (name == FP_COMPARE_TEST and arch_of(triple) == "aarch64" and "linux" in triple
            and tuple(oracle) == FP_COMPARE_RAISED):
        return FP_COMPARE_QUIET
    return oracle
