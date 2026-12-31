#!/usr/bin/env python3
"""Compile-time guard for CI: fail when the frontend gets noticeably slower.

For sqlite3.c and shell.c it makes two checks.

1. Against Clang. It times this compiler's frontend (C to LLVM IR) and
   `clang -O0 -c` on the same file, best of `--runs`, and fails when the
   frontend takes more than `--max-ratio` times as long as Clang, or more
   than `--max-seconds` outright. At the time of writing the frontend is
   about 1.0 to 1.3 times `clang -O0 -c` on CI, so 3.0 leaves more than two
   times of room for a noisy runner and still catches anything quadratic
   (sqlite3.c's frontend was 90 times Clang -O0 before the performance
   phase).

2. Against itself. A slowdown of one phase of 0.1 to 0.4 s on a 2 s
   compile hides inside runner noise on a ratio to Clang (a `_Atomic` check
   that ran for every declaration took sqlite3.c's semantic analysis from
   0.15 s to 0.55 s and was not noticed for two weeks: the ratio to Clang
   moved from about 1.0 to 1.5). So the phases are compared with each other
   instead, counted in machine instructions rather than seconds: one run
   under Valgrind's callgrind gives the instructions executed inside each
   phase's entry function (`PHASE_FUNCTIONS`, callees included). Instruction
   counts do not depend on the speed or load of the machine, so one run is
   enough: repeated runs differ by less than 0.5% (hash seeds and memory
   addresses change between runs). Semantic analysis may
   execute at most `--max-sema-share` of the instructions spent
   preprocessing (lexing included) and parsing, and IR emission at most
   `--max-irgen-share` of them.

   Measured on x86-64 (millions of instructions; shell.c is far below
   both limits at 0.23 and 0.29):

       sqlite3.c              preprocess  parse  sema  irgen  sema   irgen
                                                              share  share
       44073c7, regression          4915   1553  4384   1380   0.68   0.21
       5bda983, fixed               3311   1478  1509   1377   0.32   0.29
       a2c9f4f to main              2133   1287  1507   1378   0.44   0.40

   The step 17 preprocessor work (a2c9f4f) shrank the denominator, not the
   numerator: sema's own count did not change. The limits, 0.55 and 0.50,
   are 25% above today's shares, and the sema regression is 23% above its
   limit. Wall-clock shares were used before; after a2c9f4f they read 0.40
   to 0.45 against a 0.45 limit and failed at random on CI.

Usage: tools/perf_guard.py [--runs 2] [--max-ratio 3] [--max-seconds 10]
                           [--max-sema-share 0.55] [--max-irgen-share 0.50]
Env: CC_UNDER_TEST (default build/hcc), CLANG (default clang),
     VALGRIND (default valgrind), CALLGRIND_ANNOTATE (default
     callgrind_annotate).
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_compile as bench  # noqa: E402

VALGRIND = os.environ.get("VALGRIND", "valgrind")
CALLGRIND_ANNOTATE = os.environ.get("CALLGRIND_ANNOTATE", "callgrind_annotate")

# The function `compile_impl` in src/lib.rs calls for each phase. Lexing
# happens inside preprocessing, so it is counted there.
PHASE_FUNCTIONS = {
    "preprocess": "hcc::pp::preprocess_tokens_with_packs",
    "parse": "hcc::parser::parse_with_packs",
    "sema": "hcc::sema::analyze_dialect",
    "irgen": "hcc::irgen::render_with_options",
}
FRONT_PHASES = ("preprocess", "parse")

# A line of `callgrind_annotate --inclusive=yes`: the count, an optional
# percentage, then `file:function [object]`. Recursive copies of a function
# are written `name'2` and do not match.
_ANNOTATE_LINE = re.compile(r"^\s*([\d,]+)\s+(?:\([^)]*\)\s+)?\S*?:(hcc::[\w:]+)(?:\s|$)")


def phase_shares(phases: dict[str, int]) -> dict[str, float]:
    """Sema and irgen instructions as a fraction of preprocess + parse instructions."""
    front = sum(phases[name] for name in FRONT_PHASES)
    if front <= 0:
        raise ValueError("no front-half instructions recorded")
    return {name: phases[name] / front for name in ("sema", "irgen")}


def phase_failures(
    phases: dict[str, int], max_sema: float, max_irgen: float
) -> list[str]:
    """Which phase-share limits `phases` breaks, as readable messages."""
    shares = phase_shares(phases)
    out = []
    if shares["sema"] > max_sema:
        out.append(f"sema is {shares['sema']:.2f} of preprocess+parse (limit {max_sema})")
    if shares["irgen"] > max_irgen:
        out.append(f"irgen is {shares['irgen']:.2f} of preprocess+parse (limit {max_irgen})")
    return out


def phases_from_annotate(text: str) -> dict[str, int]:
    """Inclusive instruction counts of `PHASE_FUNCTIONS` in callgrind_annotate output.

    A missing function is an error rather than a zero: it means the function
    was renamed or inlined, and the guard would otherwise pass silently.
    """
    wanted = {function: phase for phase, function in PHASE_FUNCTIONS.items()}
    found: dict[str, int] = {}
    for line in text.splitlines():
        match = _ANNOTATE_LINE.match(line)
        if match and match.group(2) in wanted:
            phase = wanted[match.group(2)]
            found[phase] = max(found.get(phase, 0), int(match.group(1).replace(",", "")))
    missing = [PHASE_FUNCTIONS[phase] for phase in PHASE_FUNCTIONS if phase not in found]
    if missing:
        raise ValueError(
            "callgrind found no instructions for " + ", ".join(missing)
            + " (renamed or inlined? update PHASE_FUNCTIONS in tools/perf_guard.py)"
        )
    return found


def count_phases(cmd: list[str], work: Path) -> dict[str, int]:
    """Run `cmd` once under callgrind and count each phase's instructions."""
    out = work / "callgrind.out"
    subprocess.run(
        [VALGRIND, "--tool=callgrind", f"--callgrind-out-file={out}", *cmd],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    text = subprocess.run(
        [CALLGRIND_ANNOTATE, "--inclusive=yes", "--threshold=100", str(out)],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return phases_from_annotate(text)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    """The command line; `argv` defaults to `sys.argv[1:]`."""
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--runs", type=int, default=2)
    ap.add_argument("--max-ratio", type=float, default=3.0)
    ap.add_argument("--max-seconds", type=float, default=10.0)
    ap.add_argument("--max-sema-share", type=float, default=0.55)
    ap.add_argument("--max-irgen-share", type=float, default=0.50)
    return ap.parse_args(argv)


def main() -> int:
    args = parse_args()
    failed = False
    checked = 0
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for group in ("sqlite3", "shell"):
            for src, flags in bench.group_units(group):
                ours = min(
                    bench.measure([bench.COMPILER, "--dump-ir", *flags, str(src), "-o", str(work / "out.ll")])[0]
                    for _ in range(args.runs)
                )
                clang = min(
                    bench.measure([bench.CLANG, "-O0", "-w", *flags, "-c", str(src), "-o", str(work / "out.o")])[0]
                    for _ in range(args.runs)
                )
                ratio = ours / clang
                bad = ratio > args.max_ratio or ours > args.max_seconds
                failed |= bad
                checked += 1
                print(
                    f"{src.name}: frontend {ours:.2f} s, clang -O0 {clang:.2f} s, "
                    f"ratio {ratio:.2f}x (limit {args.max_ratio}x, {args.max_seconds} s)"
                    + (" FAIL" if bad else " ok")
                )
                phases = count_phases([bench.COMPILER, "--dump-ir", *flags, str(src), "-o", str(work / "out.ll")], work)
                problems = phase_failures(phases, args.max_sema_share, args.max_irgen_share)
                failed |= bool(problems)
                shares = phase_shares(phases)
                print(
                    f"{src.name}: instructions (millions) preprocess {phases['preprocess'] / 1e6:.0f}, "
                    f"parse {phases['parse'] / 1e6:.0f}, sema {phases['sema'] / 1e6:.0f} "
                    f"({shares['sema']:.3f} of preprocess+parse, limit {args.max_sema_share}), "
                    f"irgen {phases['irgen'] / 1e6:.0f} ({shares['irgen']:.3f}, limit {args.max_irgen_share})"
                    + "".join(f" FAIL: {problem}" for problem in problems)
                    + ("" if problems else " ok")
                )
                sys.stdout.flush()
    if checked == 0:
        print("no SQLite sources; run scripts/fetch_sqlite.sh", file=sys.stderr)
        return 1
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
