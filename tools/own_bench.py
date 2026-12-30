#!/usr/bin/env python3
"""Speed and size of the own back end's code (PLAN.md step 18, M7 and M8).

docs/BACKEND_DESIGN.md (section 14) fixes a benchmark set at milestone M7
for the M8 speed gate: the longest-running harness and torture programs
plus a few Csmith programs. This tool builds each of them with
`hcc --backend=hcc` at every level asked for (default -O0 and -O1) and
with Clang at -O0 and -O2 (reported, not gated), checks that every build
prints what Clang's -O0 build prints, and reports the median CPU time of
`--repeat` runs, rotating the build order from one run to the next
(the JSON keeps each order and every sample). Lua and SQLite times come from harness/run_lua.py and
harness/run_sqlite.py, which run their own workloads.

It also reports code size: the total size of the `.text` sections of
the object files `hcc --backend=hcc -c` writes for every harness program
(`tests/*.c`) at each level, which is the M7 gate "generated code is
measurably smaller on the harness".

Usage: python3 tools/own_bench.py [--repeat 5] [--level O0 --level O1]
                                  [--json FILE] [--work DIR]
"""
from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import resource
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPILER = Path(os.environ.get("CC_UNDER_TEST", ROOT / "build" / "hcc"))
CLANG = os.environ.get("CLANG", "clang")
TORTURE = ROOT / "tests" / "external" / "gcc-torture" / "gcc" / "testsuite" / "gcc.c-torture" / "execute"
CSMITH = Path(os.environ.get("CSMITH", ROOT / "tests" / "external" / "csmith" / "install" / "bin" / "csmith"))
CSMITH_INCLUDE = ROOT / "tests" / "external" / "csmith" / "src" / "runtime"

# The fixed set, chosen on 2 December 2026 by timing every harness
# program, every torture test and every CI Csmith seed built with the
# own back end at -O0 and keeping the slowest. Csmith programs with the
# harness's size caps all run in about a millisecond, so those three are
# mostly start-up time; they are kept because the design names them.
HARNESS = ["95_do_while.c", "155_vla.c"]
TORTURE_TESTS = ["strcpy-1.c", "memcpy-2.c", "20011008-3.c", "pr43220.c"]
CSMITH_SEEDS = ["31", "33", "21"]


def run(cmd: list[str], cwd: Path | None = None, timeout: float = 300) -> tuple[int, str]:
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, errors="replace", timeout=timeout)
        return p.returncode, p.stdout + p.stderr
    except subprocess.TimeoutExpired:
        return 124, "timeout"


def cpu_run(exe: Path, timeout: float = 120) -> tuple[float, int | None, str]:
    """CPU seconds (user + system), exit status (None after a timeout) and
    standard output."""
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    try:
        p = subprocess.run([str(exe)], capture_output=True, text=True, errors="replace",
                           timeout=timeout, stdin=subprocess.DEVNULL)
        code, out = p.returncode, p.stdout
    except subprocess.TimeoutExpired:
        code, out = None, ""
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    secs = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    return secs, code, out


def text_size(obj: Path) -> int:
    """Total size of the `.text` sections (`.text`, `.text.*`) of an
    ELF64 little-endian object file, from its section headers (ELF
    specification, "Sections")."""
    data = obj.read_bytes()
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise ValueError(f"{obj}: not an ELF64 little-endian file")
    shoff = struct.unpack_from("<Q", data, 0x28)[0]
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x3A)
    headers = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize) for i in range(shnum)]
    strtab = headers[shstrndx]
    names = data[strtab[4]:strtab[4] + strtab[5]]
    total = 0
    for h in headers:
        name = names[h[0]:names.index(b"\0", h[0])].decode()
        if name == ".text" or name.startswith(".text."):
            total += h[5]
    return total


def programs(work: Path) -> list[tuple[str, Path, list[str]]]:
    """(label, source, extra compile flags) for the fixed set."""
    out = [(f"harness/{n}", ROOT / "tests" / n, []) for n in HARNESS]
    out += [(f"torture/{n}", TORTURE / n, ["-std=gnu11"]) for n in TORTURE_TESTS if (TORTURE / n).is_file()]
    if CSMITH.is_file():
        sys.path.insert(0, str(ROOT / "harness"))
        from run_csmith import CSMITH_OPTIONS  # noqa: E402

        for seed in CSMITH_SEEDS:
            src = work / f"csmith{seed}.c"
            code, _ = run([str(CSMITH), "--seed", seed, *CSMITH_OPTIONS, "-o", str(src)], cwd=work)
            if code == 0:
                out.append((f"csmith/{seed}", src, ["-std=gnu11", "-I", str(CSMITH_INCLUDE)]))
    return out


def speed(work: Path, levels: list[str], repeat: int) -> list[dict]:
    rows = []
    for label, src, flags in programs(work):
        builds = {}
        stem = label.replace("/", "_")
        for opt in ("O0", "O2"):
            exe = work / f"{stem}.clang{opt}"
            code, err = run([CLANG, f"-{opt}", "-w", *flags, str(src), "-o", str(exe), "-lm"])
            builds[f"clang-{opt}"] = exe if code == 0 else err
        for level in levels:
            exe = work / f"{stem}.own{level}"
            std = [] if any(f.startswith("-std=") for f in flags) else ["-std=c11"]
            code, err = run([str(COMPILER), *std, "--backend=hcc", f"-{level}", "--link", *flags,
                             str(src), "-o", str(exe), "-lm"])
            builds[f"own-{level}"] = exe if code == 0 else err
        row = {"program": label, "seconds": {}, "match": {}, "reference": "ok",
               "order": [], "samples": {}}
        results: dict[str, tuple[int, str] | None] = {}
        runnable = []
        for name, exe in builds.items():
            if isinstance(exe, Path):
                runnable.append(name)
                row["samples"][name] = []
            else:
                row["seconds"][name] = None
                row["match"][name] = f"build failed: {exe[-300:]}"
                if name == "clang-O0":
                    row["reference"] = "build failed"
        # The sample is the outer loop and the build order rotates from one
        # sample to the next, so no build always runs first (coldest) or
        # after the same neighbour; the order is kept with the timings.
        for sample in range(repeat):
            k = sample % len(runnable) if runnable else 0
            order = [n for n in runnable[k:] + runnable[:k] if results.get(n, ()) is not None]
            row["order"].append(order)
            for name in order:
                secs, code, out = cpu_run(builds[name])
                if code is None:
                    results[name] = None
                    continue
                row["samples"][name].append(secs)
                results[name] = (code, out)
        ref = results.get("clang-O0")
        if "clang-O0" in runnable and ref is None:
            row["reference"] = "timeout"
        for name in runnable:
            if results.get(name) is None:
                # A run that did not finish has no time and matches nothing.
                row["seconds"][name] = None
                row["match"][name] = "timeout"
                continue
            row["seconds"][name] = statistics.median(row["samples"][name])
            # Without a reference there is nothing to compare with: None.
            row["match"][name] = results[name] == ref if ref is not None else None
        rows.append(row)
    return rows


def sizes(work: Path, levels: list[str], jobs: int) -> dict:
    """Total `.text` bytes over the harness programs every level builds."""
    sources = sorted((ROOT / "tests").glob("*.c"))

    def one(src: Path) -> tuple[str, dict]:
        got = {}
        for level in levels:
            obj = work / f"size_{src.stem}.{level}.o"
            code, _ = run([str(COMPILER), "-std=c11", "--backend=hcc", f"-{level}", "-c", str(src), "-o", str(obj)])
            got[level] = text_size(obj) if code == 0 else None
        return src.name, got

    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        per_file = dict(pool.map(one, sources))
    both = {f: s for f, s in per_file.items() if all(v is not None for v in s.values())}
    totals = {level: sum(s[level] for s in both.values()) for level in levels}
    return {"files": len(both), "skipped": sorted(set(per_file) - set(both)), "text_bytes": totals}


def markdown(result: dict) -> str:
    levels = result["levels"]
    cols = [f"own-{lv}" for lv in levels] + ["clang-O0", "clang-O2"]
    lines = ["| Program | " + " | ".join(f"{c} (s)" for c in cols) + " |",
             "|---|" + "---:|" * len(cols)]
    for row in result["speed"]:
        cells = []
        for c in cols:
            secs = row["seconds"].get(c)
            ok = row["match"].get(c)
            if secs is None:
                cells.append("timeout" if ok == "timeout" else "failed")
            else:
                cells.append(f"{secs:.3f}" + ("" if ok in (True, None) else " (differs)"))
        lines.append(f"| {row['program']} | " + " | ".join(cells) + " |")
    size = result["size"]
    base = size["text_bytes"][levels[0]]
    lines += ["", f"Harness `.text` bytes over {size['files']} programs: " + ", ".join(
        f"{lv} {size['text_bytes'][lv]:,}"
        + ("" if lv == levels[0] or not base else f" ({100 * (size['text_bytes'][lv] - base) / base:+.1f}%)")
        for lv in levels)]
    return "\n".join(lines) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--level", action="append", choices=["O0", "O1"], help="own back end level (repeatable; default O0 and O1)")
    ap.add_argument("--repeat", type=int, default=5, help="runs per build; the median is reported")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="parallel compiles for the size count")
    ap.add_argument("--json", type=Path, help="write the results here")
    ap.add_argument("--work", type=Path, help="keep the builds here (default: a temporary directory)")
    ap.add_argument("--no-speed", action="store_true", help="report code size only")
    args = ap.parse_args()
    levels = args.level or ["O0", "O1"]
    if not COMPILER.is_file():
        sys.exit(f"compiler not found: {COMPILER}")
    # Absolute, because Csmith runs with the work directory as its own.
    work = (args.work or Path(tempfile.mkdtemp(prefix="own-bench-"))).resolve()
    work.mkdir(parents=True, exist_ok=True)
    try:
        result = {"levels": levels, "repeat": args.repeat,
                  "size": sizes(work, levels, args.jobs),
                  "speed": [] if args.no_speed else speed(work, levels, args.repeat)}
    finally:
        if not args.work:
            shutil.rmtree(work, ignore_errors=True)
    if args.json:
        args.json.write_text(json.dumps(result, indent=2) + "\n")
    print(markdown(result), end="")
    no_ref = [r["program"] for r in result["speed"] if r["reference"] != "ok"]
    bad = [r["program"] for r in result["speed"] if r["reference"] == "ok"
           and any(m is not True for k, m in r["match"].items() if k.startswith("own"))]
    if no_ref:
        print("no Clang -O0 reference (build failed or timed out): " + ", ".join(no_ref), file=sys.stderr)
    if bad:
        print("own back end builds that fail, time out or differ from Clang -O0: " + ", ".join(bad),
              file=sys.stderr)
    return 1 if bad or no_ref else 0


if __name__ == "__main__":
    sys.exit(main())
