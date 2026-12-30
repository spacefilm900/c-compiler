#!/usr/bin/env python3
"""Compare the assembly two builds of hcc write with the own back end.

The own back end's -O0 output must not change unless a milestone means it
to (PLAN.md step 18). This tool compiles one corpus with an old and a new
hcc (`--backend=hcc -S`, -std=gnu11; an older baseline that knows only `--backend=own` is run with that alias) at -O0 and at -O1 and compares the
assembly byte for byte.

Corpus: every tests/**/*.c outside tests/external, every harness/**/*.c,
and, when their sources have been fetched, every Lua 5.4.7 translation
unit (release configuration), the SQLite amalgamation (sqlite3.c and
shell.c) and DOOM (doomgeneric), with the flags their harnesses use.

Verdict (exit status 0 or 1):
- -O0: every file must give identical assembly, or be rejected by both.
- -O1: differences are expected when the optimiser changes; only a file
  that one compiler accepts and the other rejects fails the run.

With --expect-o0-change (a milestone the owner approved to change the -O0
translation, such as M42) the roles swap: -O0 differences are counted and
do not fail, and -O1 must give identical assembly for every file. Once
such a milestone merges, its -O0 output is the new frozen baseline: the
o0-identity gate builds its baseline from origin/own-backend.

With --expect-front-end-change (a milestone the owner approved to change
the IR the front end writes, such as M44, so both back-end levels see new
input) differences at both -O0 and -O1 are counted and do not fail; only a
file that one compiler accepts and the other rejects fails the run. The
counts are printed for the milestone report.
A missing program source fails the run unless --allow-missing is given,
so a passing result always covers the whole corpus.

Usage (from the repository root):

  python3 tools/own_identity.py OLD_HCC NEW_HCC [--jobs N] [--keep DIR]

scripts/backend_gates.py builds OLD_HCC from a git revision for its
`o0-identity` gate.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "harness"))

import run_doom  # noqa: E402
import run_lua  # noqa: E402
import run_sqlite  # noqa: E402

LEVELS = ("O0", "O1")


def corpus() -> tuple[list[tuple[str, Path, list[str]]], list[str]]:
    """(label, source, flags) for every file, and the programs not found."""
    items: list[tuple[str, Path, list[str]]] = []
    for path in sorted((ROOT / "tests").rglob("*.c")):
        if "external" in path.relative_to(ROOT).parts:
            continue
        items.append((f"tests/{path.relative_to(ROOT / 'tests')}", path, []))
    for path in sorted((ROOT / "harness").rglob("*.c")):
        items.append((f"harness/{path.relative_to(ROOT / 'harness')}", path, []))
    missing = []
    if (run_lua.SRC / "lua.c").is_file():
        for path in run_lua.config_files("release"):
            items.append((f"lua/{path.name}", path, run_lua.config_flags("release")))
    else:
        missing.append("lua (scripts/fetch_lua.sh)")
    if (run_sqlite.SRC / "sqlite3.c").is_file():
        for name in run_sqlite.SOURCES:
            items.append((f"sqlite/{name}", run_sqlite.SRC / name, run_sqlite.flags()))
    else:
        missing.append("sqlite (scripts/fetch_sqlite.sh)")
    if (run_doom.SRC / "doomgeneric.c").is_file():
        for path in run_doom.sources():
            items.append((f"doom/{path.name}", path, [*run_doom.DEFINES, "-I", str(run_doom.SRC)]))
    else:
        missing.append("doom (scripts/fetch_doomgeneric.sh)")
    return items, missing


def assemble(hcc: str, src: Path, flags: list[str], opt: str, out: Path) -> str | None:
    """SHA-256 of the assembly, or None when the compiler rejects the file.

    The baseline may be an older hcc that knows only --backend=own, so the
    alias is tried when --backend=hcc is not accepted."""
    out.parent.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [hcc, "-std=gnu11", "--backend=hcc", f"-{opt}", "-S", *flags, str(src), "-o", str(out)],
        capture_output=True, check=False,
    )
    if proc.returncode == 2 and b"unknown back end 'hcc'" in proc.stderr:
        proc = subprocess.run(
            [hcc, "-std=gnu11", "--backend=own", f"-{opt}", "-S", *flags, str(src), "-o", str(out)],
            capture_output=True, check=False,
        )
    if proc.returncode != 0:
        return None
    return hashlib.sha256(out.read_bytes()).hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("old", help="the baseline hcc")
    ap.add_argument("new", help="the hcc under test")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("--keep", type=Path, help="keep the assembly here (old/ and new/ per level)")
    ap.add_argument("--allow-missing", action="store_true",
                    help="pass even if Lua, SQLite or DOOM sources are missing")
    ap.add_argument("--expect-o0-change", action="store_true",
                    help="the -O0 translation changes by design: -O0 differences do not fail, "
                         "and -O1 must be identical")
    ap.add_argument("--expect-front-end-change", action="store_true",
                    help="the front end's IR changes by design: -O0 and -O1 differences are "
                         "counted and do not fail; an accept mismatch still fails")
    args = ap.parse_args()
    if args.expect_o0_change and args.expect_front_end_change:
        print("--expect-o0-change and --expect-front-end-change are exclusive", file=sys.stderr)
        return 2
    old, new = (str(Path(p).resolve()) for p in (args.old, args.new))
    for path in (old, new):
        if not Path(path).is_file():
            print(f"compiler not found: {path}", file=sys.stderr)
            return 2

    items, missing = corpus()
    for name in missing:
        print(f"MISSING {name}", file=sys.stderr)
    scratch = None if args.keep else tempfile.TemporaryDirectory(prefix="own-identity-")
    keep = args.keep.resolve() if args.keep else Path(scratch.name)

    def one(job: tuple[str, Path, list[str], str]) -> tuple[str, str, str | None, str | None]:
        label, src, flags, opt = job
        name = label.replace("/", "__") + ".s"
        return (label, opt,
                assemble(old, src, flags, opt, keep / "old" / opt / name),
                assemble(new, src, flags, opt, keep / "new" / opt / name))

    jobs = [(label, src, flags, opt) for (label, src, flags) in items for opt in LEVELS]
    counts = {opt: {"identical": 0, "differ": 0, "accept-mismatch": 0, "rejected-by-both": 0}
              for opt in LEVELS}
    problems = []
    with ThreadPoolExecutor(args.jobs) as pool:
        for label, opt, a, b in pool.map(one, jobs):
            if a is None and b is None:
                counts[opt]["rejected-by-both"] += 1
            elif a is None or b is None:
                counts[opt]["accept-mismatch"] += 1
                problems.append(f"ACCEPT-MISMATCH {opt} {label} (old {'rejects' if a is None else 'accepts'})")
            elif a == b:
                counts[opt]["identical"] += 1
            else:
                counts[opt]["differ"] += 1
                if args.expect_front_end_change:
                    continue
                if opt == ("O1" if args.expect_o0_change else "O0"):
                    problems.append(f"DIFF {opt} {label}")
    if scratch is not None:
        scratch.cleanup()
    for opt in LEVELS:
        c = counts[opt]
        print(f"{opt}: identical {c['identical']}, differ {c['differ']}, "
              f"accept-mismatch {c['accept-mismatch']}, rejected by both {c['rejected-by-both']}")
    for line in problems:
        print(line)
    if args.keep:
        print(f"assembly kept in {keep}")
    ok = (not problems and (args.allow_missing or not missing))
    if args.expect_front_end_change:
        print(f"OWN IDENTITY: {'PASS' if ok else 'FAIL'} (front-end change expected: "
              f"{counts['O0']['differ']} files differ at -O0, "
              f"{counts['O1']['differ']} files differ at -O1)")
    elif args.expect_o0_change:
        print(f"OWN IDENTITY: {'PASS' if ok else 'FAIL'} (-O0 change expected: "
              f"{counts['O0']['differ']} files differ at -O0; "
              f"{counts['O1']['identical']} files identical at -O1)")
    else:
        print(f"OWN IDENTITY: {'PASS' if ok else 'FAIL'} ({counts['O0']['identical']} files identical at -O0)")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
