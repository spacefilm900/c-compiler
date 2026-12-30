#!/usr/bin/env python3
"""Four-way performance of the own back end against hcc's LLVM path (M9).

Builds Lua (the release interpreter), the SQLite shell, and headless
DOOM four ways, and optionally a Clang -O2 oracle:

  own-O0    hcc --backend=hcc -O0 -c, linked by Clang
  own-O1    hcc --backend=hcc -O1 -c, linked by Clang
  llvm-O0   hcc emits LLVM IR; Clang compiles that IR at -O0
  llvm-O2   hcc emits LLVM IR; Clang compiles that IR at -O2
  clang-O2  Clang compiles the C sources at -O2 (oracle; off with --no-clang-oracle)

Reports compile wall and CPU time, the total size of the `.text` sections
of the object files, and the median wall and CPU time of `--repeat`
(default 5) interleaved runs of:

  the nine Lua workloads in harness/lua
  tools/own_big_bench_sqlite.sql (the harness/sqlite scripts are too short)
  one DOOM timedemo (default: freedoom2 DEMO1, the shortest Freedoom demo)

The sample is the outer loop; the build order rotates from one sample to
the next, as in tools/own_bench.py. Workloads run one at a time. After
every sample the JSON is rewritten so a stopped run can be resumed with
`--resume` on the same `--work` and `--json` paths.

A sample spoiled by a stall of the whole virtual machine (the host
pauses it for seconds or minutes, and the pause is counted as the
program's own wall and CPU time) is detected and run again, up to
`--stall-retries` times (M25). A sample counts as spoiled when the kernel
log gained a line that marks the end of such a stall while it ran
(systemd's watchdog firing, "Failed with result 'watchdog'"), when a short
fixed calibration loop right after it took more than twice as long as at
the start, or when its wall time is more than twice the median of the
same build's earlier samples of that workload. A sample still spoiled
after the retries is kept in the JSON, marked, and left out of the
median. The random driver's "crng reseeded due to virtual machine fork"
lines are only counted and recorded with each sample ("forks"): on this
VM they come every few minutes (host snapshots) without the run being
slowed, so treating them as stalls would throw away most long samples;
a fork that does pause the machine shows up in the calibration and
median tests anyway.

Usage: python3 tools/own_big_bench.py [--repeat 5] [--jobs N]
       [--json FILE] [--work DIR] [--markdown FILE] [--resume]
       [--doom WAD/DEMO] [--no-clang-oracle] [--stall-retries 3]
"""
from __future__ import annotations

import argparse
import concurrent.futures
import importlib
import json
import os
import resource
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPILER = Path(os.environ.get("CC_UNDER_TEST", ROOT / "build" / "hcc"))
CLANG = os.environ.get("CLANG", "clang")
SQL_SCRIPT = Path(__file__).resolve().parent / "own_big_bench_sqlite.sql"
DEFAULT_DOOM = "freedoom2/demo1"

sys.path.insert(0, str(ROOT / "harness"))
run_lua = importlib.import_module("run_lua")
run_sqlite = importlib.import_module("run_sqlite")
run_doom = importlib.import_module("run_doom")


BUILDS = [
    ("own-O0", "own", "O0"),
    ("own-O1", "own", "O1"),
    ("llvm-O0", "llvm", "O0"),
    ("llvm-O2", "llvm", "O2"),
    ("clang-O2", "clang", "O2"),
]


def rotate(items: list, k: int) -> list:
    """`items` rotated left by `k` places (the start of sample `k`)."""
    if not items:
        return []
    k %= len(items)
    return items[k:] + items[:k]


def text_size(obj: Path) -> int:
    """Total size of the `.text` sections of an ELF64 little-endian file."""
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


def objects_text(objs: list[Path]) -> int:
    return sum(text_size(o) for o in objs)


def loadavg() -> tuple[float, float, float]:
    return os.getloadavg()


def run(cmd: list[str], timeout: float, cwd: Path | None = None,
        env: dict | None = None, stdin_bytes: bytes | None = None) -> dict:
    """Run `cmd` once; return wall seconds, CPU seconds (children), status, output."""
    start = time.perf_counter()
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    timed_out = False
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            env=env,
            input=stdin_bytes,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL if stdin_bytes is None else None,
            timeout=timeout,
            check=False,
        )
        rc, out, err = proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired as exc:
        timed_out = True
        rc = 124
        out = exc.stdout or b""
        err = (exc.stderr or b"") + f"timed out after {timeout}s\n".encode()
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    return {
        "rc": rc,
        "timed_out": timed_out,
        "wall": time.perf_counter() - start,
        "cpu": (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime),
        "stdout": out,
        "stderr": err,
    }


# Kernel log lines that mark the end of a stall of the whole VM (M25).
STALL_MARKERS = ("Failed with result 'watchdog'",)

# Kernel log lines recorded for information only (see the module notes).
FORK_MARKERS = ("crng reseeded due to virtual machine fork",)

# A sample (or calibration) this many times slower than its reference is
# taken to have been stalled.
STALL_FACTOR = 2.0


def stall_records(log: str, markers: tuple[str, ...] = STALL_MARKERS) -> frozenset[str]:
    """The lines of a kernel log that mark the end of a VM stall (or, with
    `markers=FORK_MARKERS`, a VM fork). Each line carries its timestamp,
    so a new record is told apart from an old one even when the ring
    buffer has dropped old records and the count stays the same."""
    return frozenset(line for line in log.splitlines() if any(m in line for m in markers))


def count_stall_marks(log: str, markers: tuple[str, ...] = STALL_MARKERS) -> int:
    """How many lines of a kernel log [`stall_records`] finds."""
    return len(stall_records(log, markers))


def kernel_marks() -> tuple[frozenset[str] | None, frozenset[str] | None]:
    """Stall and fork records in the kernel log now (None if unreadable)."""
    try:
        proc = subprocess.run(["dmesg"], capture_output=True, text=True, timeout=30, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return None, None
    if proc.returncode != 0:
        return None, None
    return stall_records(proc.stdout), stall_records(proc.stdout, FORK_MARKERS)


def calibrate() -> float:
    """Wall seconds of a fixed piece of CPU work (tens of milliseconds)."""
    start = time.perf_counter()
    x = 0
    for i in range(1_500_000):
        x ^= i * i
    return time.perf_counter() - start


def calibration_base(runs: int = 5) -> float:
    """The median of a few calibration runs, the reference for [`stall_reason`]."""
    return statistics.median(calibrate() for _ in range(runs))


def stall_reason(marks_before: frozenset[str] | None, marks_after: frozenset[str] | None,
                 cal: float | None, cal_base: float | None,
                 wall: float | None, earlier: list[float]) -> str | None:
    """Why a sample looks spoiled by a VM stall, or None if it does not.

    `marks_before` and `marks_after` are the stall records of
    [`kernel_marks`] around the sample; `earlier` holds the wall times of
    the same build's earlier good samples of the workload; the outlier
    test needs at least two.
    """
    if marks_before is not None and marks_after is not None and marks_after - marks_before:
        return "kernel log marks a VM stall"
    if cal is not None and cal_base and cal > STALL_FACTOR * cal_base:
        return f"calibration {cal:.3f}s vs {cal_base:.3f}s at start"
    good = [w for w in earlier if w is not None]
    if wall is not None and len(good) >= 2 and wall > STALL_FACTOR * statistics.median(good):
        return f"wall {wall:.3f}s > {STALL_FACTOR:g}x median {statistics.median(good):.3f}s"
    return None


def guarded(sample, wall_of, earlier: list[float], cal_base: float | None,
            retries: int = 3, marks=kernel_marks, ok_of=lambda res: True):
    """Run `sample()` until it is not spoiled by a VM stall (M25).

    Used by the benchmark runner here and by the scripts that time things
    one at a time (the notes' wallcmp, luawall and ctime). `wall_of` reads
    the wall time from a result; `ok_of` says whether the run succeeded
    (a failed run is judged by the kernel log and the calibration loop
    only). `marks()` returns the stall and fork records of the kernel log.
    Returns the last result, the reason it is still spoiled (None if it is
    not), the `(reason, result)` of each run thrown away, and the number
    of VM forks logged during the last run (for information only).
    """
    thrown: list[tuple[str, object]] = []
    while True:
        before, forks_before = marks()
        res = sample()
        after, forks_after = marks()
        cal = calibrate() if cal_base else None
        wall = wall_of(res) if ok_of(res) else None
        why = stall_reason(before, after, cal, cal_base, wall, earlier)
        forks = (len(forks_after - forks_before)
                 if forks_before is not None and forks_after is not None else 0)
        if why is None or len(thrown) >= retries:
            return res, why, thrown, forks
        thrown.append((why, res))


def compile_one(kind: str, opt: str, src: Path, obj: Path, std: str,
                flags: list[str], timeout: float) -> dict:
    """Compile `src` to `obj`. `kind` is own, llvm or clang."""
    obj.parent.mkdir(parents=True, exist_ok=True)
    if kind == "own":
        cmd = [str(COMPILER), f"-std={std}", "--backend=hcc", f"-{opt}", "-c",
               *flags, str(src), "-o", str(obj)]
        res = run(cmd, timeout)
        res["cmd"] = cmd
        res["frontend_wall"] = res["wall"]
        res["backend_wall"] = 0.0
        return res
    if kind == "clang":
        cmd = [CLANG, f"-std={std}", f"-{opt}", "-w", *flags, "-c", str(src), "-o", str(obj)]
        res = run(cmd, timeout)
        res["cmd"] = cmd
        res["frontend_wall"] = 0.0
        res["backend_wall"] = res["wall"]
        return res
    ll = obj.with_suffix(".ll")
    front_cmd = [str(COMPILER), "--dump-ir", f"-std={std}", *flags, str(src), "-o", str(ll)]
    front = run(front_cmd, timeout)
    if front["rc"] != 0 or front["timed_out"]:
        front["cmd"] = front_cmd
        front["frontend_wall"] = front["wall"]
        front["backend_wall"] = 0.0
        return front
    back_cmd = [CLANG, f"-{opt}", "-w", "-c", str(ll), "-o", str(obj)]
    back = run(back_cmd, timeout)
    return {
        "rc": back["rc"],
        "timed_out": back["timed_out"],
        "wall": front["wall"] + back["wall"],
        "cpu": front["cpu"] + back["cpu"],
        "stdout": front["stdout"] + back["stdout"],
        "stderr": front["stderr"] + back["stderr"],
        "cmd": front_cmd + ["&&"] + back_cmd,
        "frontend_wall": front["wall"],
        "backend_wall": back["wall"],
    }


def link_exe(objs: list[Path], exe: Path, libs: list[str]) -> dict:
    cmd = [CLANG, "-o", str(exe), *map(str, objs), *libs]
    res = run(cmd, 300)
    res["cmd"] = cmd
    return res


def compile_program(name: str, kind: str, opt: str, files: list[Path], flags: list[str],
                    stems_for_exe: list[str], exe_name: str, libs: list[str],
                    out: Path, jobs: int, std: str, timeout: float) -> dict:
    """Compile every file, link `exe_name`, return times and `.text` size."""
    obj_dir = out / f"{name}-{kind}-{opt}"
    obj_dir.mkdir(parents=True, exist_ok=True)
    exe = obj_dir / exe_name
    objs = [obj_dir / f"{src.stem}.o" for src in files]
    start = time.perf_counter()
    before = resource.getrusage(resource.RUSAGE_CHILDREN)

    def one(pair: tuple[Path, Path]) -> dict:
        src, obj = pair
        return compile_one(kind, opt, src, obj, std, flags, timeout)

    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        results = list(pool.map(one, zip(files, objs)))
    failed = [files[i].name for i, r in enumerate(results) if r["rc"] != 0 or r["timed_out"]]
    if failed:
        err = results[[files[i].name for i in range(len(files))].index(failed[0])]["stderr"]
        raise SystemExit(f"{name} {kind} -{opt} failed on {failed}:\n{err.decode(errors='replace')[-2000:]}")
    linked = link_exe([obj_dir / f"{s}.o" for s in stems_for_exe], exe, libs)
    if linked["rc"] != 0:
        raise SystemExit(f"{name} {kind} -{opt} failed to link:\n{linked['stderr'].decode(errors='replace')[-2000:]}")
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    wall = time.perf_counter() - start
    cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    used = [obj_dir / f"{s}.o" for s in stems_for_exe]
    return {
        "kind": kind,
        "opt": opt,
        "dir": str(obj_dir),
        "exe": str(exe),
        "files": [f.name for f in files],
        "compile_wall": wall,
        "compile_cpu": cpu,
        "file_wall_sum": sum(r["wall"] for r in results) + linked["wall"],
        "frontend_wall_sum": sum(r["frontend_wall"] for r in results),
        "backend_wall_sum": sum(r["backend_wall"] for r in results),
        "text_bytes": objects_text(used),
    }


def lua_spec() -> dict:
    files = [f for f in run_lua.config_files("release") if f.stem != "luac"]
    return {
        "name": "lua",
        "files": files,
        "flags": run_lua.config_flags("release"),
        "stems": [f.stem for f in files],
        "exe_name": "lua",
        "libs": list(run_lua.LIBS),
        "std": "gnu11",
        "timeout": 300,
    }


def sqlite_spec() -> dict:
    files = [run_sqlite.SRC / n for n in run_sqlite.SOURCES]
    return {
        "name": "sqlite",
        "files": files,
        "flags": run_sqlite.flags(),
        "stems": [Path(n).stem for n in run_sqlite.SOURCES],
        "exe_name": "sqlite3",
        "libs": list(run_sqlite.LIBS),
        "std": "gnu11",
        "timeout": run_sqlite.COMPILE_TIMEOUT,
    }


def doom_spec() -> dict:
    files = run_doom.sources()
    return {
        "name": "doom",
        "files": files,
        "flags": list(run_doom.DEFINES) + ["-I", str(run_doom.SRC)],
        "stems": [f.stem for f in files],
        "exe_name": "doom",
        "libs": ["-lm"],
        "std": "gnu11",
        "timeout": 300,
    }


def parse_doom(spec: str) -> tuple[Path, str]:
    wad_stem, _, demo = spec.partition("/")
    if not wad_stem or not demo:
        raise SystemExit(f"bad --doom {spec!r}; expected WAD/DEMO, for example freedoom2/demo1")
    by_stem = {w.stem: w for w in run_doom.WADS}
    if wad_stem not in by_stem:
        raise SystemExit(f"no WAD named {wad_stem!r}; have {sorted(by_stem)}")
    return by_stem[wad_stem], demo


def lua_workloads() -> list[dict]:
    scripts = sorted((ROOT / "harness" / "lua").glob("*.lua"))
    return [{"name": f"lua/{s.name}", "kind": "lua", "script": s} for s in scripts]


def sqlite_workload() -> dict:
    return {"name": "sqlite/own_big_bench_sqlite.sql", "kind": "sqlite", "script": SQL_SCRIPT}


def doom_workload(spec: str) -> dict:
    wad, demo = parse_doom(spec)
    return {"name": f"doom/{wad.stem}/{demo}", "kind": "doom", "wad": wad, "demo": demo}


def run_workload(item: dict, exe: Path, scratch: Path, timeout: float) -> dict:
    scratch.mkdir(parents=True, exist_ok=True)
    if item["kind"] == "lua":
        return run([str(exe), item["script"].name], timeout, cwd=item["script"].parent)
    if item["kind"] == "sqlite":
        db = scratch / "speed.db"
        db.unlink(missing_ok=True)
        for extra in (str(db) + "-journal", str(db) + "-wal", str(db) + "-shm"):
            Path(extra).unlink(missing_ok=True)
        cmd = [str(exe), "-batch", "-init", os.devnull, "-bail", str(db)]
        return run(cmd, timeout, cwd=scratch, stdin_bytes=item["script"].read_bytes())
    # DOOM: a fresh HOME, as the correctness harness does.
    home = Path(tempfile.mkdtemp(prefix="doom-home-", dir=scratch))
    log = scratch / f"{item['wad'].stem}-{item['demo']}.log"
    log.unlink(missing_ok=True)
    cmd = [str(exe), "-iwad", str(item["wad"]), "-timedemo", item["demo"],
           "-nogui", "--frames", "100000", "--log", str(log)]
    env = dict(os.environ, HOME=str(home))
    try:
        res = run(cmd, timeout, cwd=home, env=env)
    finally:
        shutil.rmtree(home, ignore_errors=True)
    # -timedemo ends with status 255 and "timed N gametics".
    err = res["stderr"].decode(errors="replace")
    timed = run_doom.TIMED.search(err)
    res["end"] = "demo end" if res["rc"] == 255 and timed else ("frame cap" if res["rc"] == 0 else None)
    res["gametics"] = int(timed.group(1)) if timed else None
    # A finished demo ends with status 255; treat that as success.
    # A run stopped by the frame cap also exits 0, but is not a full demo.
    if res["end"] == "demo end":
        res["rc"] = 0
    elif res["rc"] == 0:
        res["rc"] = 1
    return res


def sample_ok(item: dict, res: dict) -> bool:
    """A timed sample is usable only if the program finished cleanly.

    A DOOM timedemo counts only when `-timedemo` reached the end of the
    demo (`end == "demo end"`). A run stopped by the frame cap has a
    raw exit status of 0, but its time is not a full demo and must not
    enter the median.
    """
    if res.get("timed_out") or res.get("rc") != 0:
        return False
    if item["kind"] == "doom":
        return res.get("end") == "demo end"
    return True


def stall_counts(result: dict) -> tuple[int, int]:
    """Spoiled runs that were repeated, and samples still spoiled (M25)."""
    again = kept = 0
    for w in result.get("workloads", []):
        for samples in w.get("samples", {}).values():
            for s in samples:
                again += len(s.get("spoiled", [])) - (1 if s.get("stall") else 0)
                kept += 1 if s.get("stall") else 0
    return again, kept


def fmt_secs(x: float | None) -> str:
    if x is None:
        return "-"
    if x < 10:
        return f"{x:.3f}"
    if x < 100:
        return f"{x:.2f}"
    return f"{x:.1f}"


def ratio(num: float | None, den: float | None) -> str:
    if num is None or den is None or den == 0:
        return "-"
    return f"{num / den:.2f}×"


def markdown(result: dict) -> str:
    build_names = result["build_names"]
    lines = [
        "# Own back end, performance against LLVM (M9)",
        "",
        "Four ways of building the same sources with hcc, plus an optional",
        "Clang `-O2` oracle. `own-*` is `hcc --backend=hcc -c`; `llvm-*` is",
        "hcc's LLVM IR compiled by Clang at that level; `clang-O2` compiles",
        "the C sources with Clang. Times are the median of "
        f"{result['repeat']} interleaved runs (build order rotates each sample).",
        f"Samples spoiled by a VM stall and run again: {stall_counts(result)[0]}; "
        f"left out of the median: {stall_counts(result)[1]}.",
        "",
        f"- Compiler: `{result['meta'].get('compiler_commit', '')}`; Clang: {result['meta'].get('clang', '')}",
        f"- Host: {result['meta'].get('nproc', '')} CPUs, load at start "
        f"{result['meta'].get('load_start', '')}, at end {result['meta'].get('load_end', '')}",
        f"- Compile jobs: {result['meta'].get('jobs', '')}",
        "",
        "## Compile time and `.text` size",
        "",
        "| Program | Measure | " + " | ".join(build_names) + " |",
        "|---|---|" + "---:|" * len(build_names),
    ]
    measures = [
        ("compile wall (s)", "compile_wall"),
        ("compile CPU (s)", "compile_cpu"),
        (".text bytes", "text_bytes"),
    ]
    for label, key in measures:
        for prog in ("lua", "sqlite", "doom"):
            cells = []
            for b in build_names:
                val = result["builds"].get(b, {}).get(prog, {}).get(key)
                if val is None:
                    cells.append("-")
                elif key == "text_bytes":
                    cells.append(f"{val:,}")
                else:
                    cells.append(fmt_secs(val))
            lines.append(f"| {prog} | {label} | " + " | ".join(cells) + " |")
    lines += [
        "",
        "## Run time",
        "",
        "Wall and CPU seconds, median of the interleaved samples. Ratios are",
        "own-O1 divided by llvm-O0 and by llvm-O2 (smaller is faster).",
        "",
        "| Workload | own-O0 wall | own-O1 wall | llvm-O0 wall | llvm-O2 wall |"
        + (" clang-O2 wall |" if "clang-O2" in build_names else "")
        + " own-O1 / llvm-O0 | own-O1 / llvm-O2 |",
        "|---|---:|---:|---:|---:|"
        + ("---:|" if "clang-O2" in build_names else "")
        + "---:|---:|",
    ]
    for w in result["workloads"]:
        med = w.get("median_wall", {})
        row = [w["name"]]
        for b in ("own-O0", "own-O1", "llvm-O0", "llvm-O2"):
            row.append(fmt_secs(med.get(b)))
        if "clang-O2" in build_names:
            row.append(fmt_secs(med.get("clang-O2")))
        row.append(ratio(med.get("own-O1"), med.get("llvm-O0")))
        row.append(ratio(med.get("own-O1"), med.get("llvm-O2")))
        lines.append("| " + " | ".join(row) + " |")
    lines += [
        "",
        "CPU seconds (median):",
        "",
        "| Workload | own-O0 CPU | own-O1 CPU | llvm-O0 CPU | llvm-O2 CPU |"
        + (" clang-O2 CPU |" if "clang-O2" in build_names else ""),
        "|---|---:|---:|---:|---:|"
        + ("---:|" if "clang-O2" in build_names else ""),
    ]
    for w in result["workloads"]:
        med = w.get("median_cpu", {})
        row = [w["name"]]
        for b in ("own-O0", "own-O1", "llvm-O0", "llvm-O2"):
            row.append(fmt_secs(med.get(b)))
        if "clang-O2" in build_names:
            row.append(fmt_secs(med.get("clang-O2")))
        lines.append("| " + " | ".join(row) + " |")
    return "\n".join(lines) + "\n"


def dump(path: Path, result: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(result, indent=2) + "\n")
    tmp.replace(path)


def fill_medians(result: dict) -> None:
    for w in result["workloads"]:
        w["median_wall"] = {}
        w["median_cpu"] = {}
        for name, samples in w.get("samples", {}).items():
            kept = [s for s in samples if not s.get("stall")]
            walls = [s["wall"] for s in kept if s.get("wall") is not None]
            cpus = [s["cpu"] for s in kept if s.get("cpu") is not None]
            w["median_wall"][name] = statistics.median(walls) if walls else None
            w["median_cpu"][name] = statistics.median(cpus) if cpus else None


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--repeat", type=int, default=5, help="runs per build; the median is reported")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="parallel compiles")
    ap.add_argument("--json", type=Path, help="write (and, with --resume, reread) the results")
    ap.add_argument("--work", type=Path, required=True, help="keep the builds here")
    ap.add_argument("--markdown", type=Path, help="write the results table here")
    ap.add_argument("--resume", action="store_true", help="reuse builds and finished samples in --work/--json")
    ap.add_argument("--doom", default=DEFAULT_DOOM, help="WAD/DEMO to time (default freedoom2/demo1)")
    ap.add_argument("--no-clang-oracle", action="store_true", help="do not build or time Clang -O2")
    ap.add_argument("--timeout", type=float, default=900, help="per-run timeout in seconds")
    ap.add_argument("--stall-retries", type=int, default=3,
                    help="reruns of a sample spoiled by a VM stall (0: detect and mark only)")
    args = ap.parse_args()
    if args.repeat <= 0:
        ap.error("--repeat must be at least 1")
    if args.stall_retries < 0:
        ap.error("--stall-retries must not be negative")
    if not COMPILER.is_file():
        sys.exit(f"compiler not found: {COMPILER}")
    if not SQL_SCRIPT.is_file():
        sys.exit(f"missing {SQL_SCRIPT}")

    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    names = [n for n, _, _ in BUILDS if not (args.no_clang_oracle and n == "clang-O2")]
    kind_of = {n: (k, o) for n, k, o in BUILDS}

    result = None
    if args.resume and args.json and args.json.is_file():
        result = json.loads(args.json.read_text())
        if result.get("build_names") != names or result.get("repeat") != args.repeat:
            sys.exit("--resume JSON does not match this --repeat / build list")
    if result is None:
        clang_ver = run([CLANG, "--version"], 30)
        clang_line = clang_ver["stdout"].decode(errors="replace").splitlines()
        result = {
            "build_names": names,
            "repeat": args.repeat,
            "meta": {
                "compiler_commit": run(["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"], 30)["stdout"].decode().strip(),
                "clang": clang_line[0] if clang_line else "",
                "nproc": os.cpu_count() or 1,
                "jobs": args.jobs,
                "load_start": list(loadavg()),
                "compiler": str(COMPILER),
                "doom": args.doom,
            },
            "builds": {},
            "workloads": [],
        }

    cal_base = calibration_base()
    result["meta"]["calibration_s"] = cal_base
    print(f"load {loadavg()} on {os.cpu_count()} CPUs; work {work}; calibration {cal_base:.3f}s", flush=True)
    if loadavg()[0] > 1.5:
        print("warning: 1-minute load is above 1.5; times may be noisy", flush=True)

    specs = [lua_spec(), sqlite_spec(), doom_spec()]
    for label in names:
        if label in result["builds"] and all(p in result["builds"][label] for p in ("lua", "sqlite", "doom")):
            print(f"reuse builds for {label}", flush=True)
            continue
        kind, opt = kind_of[label]
        slot = result["builds"].setdefault(label, {})
        for spec in specs:
            if spec["name"] in slot and Path(slot[spec["name"]]["exe"]).is_file():
                print(f"reuse {label} {spec['name']}", flush=True)
                continue
            print(f"compile {label} {spec['name']}...", flush=True)
            slot[spec["name"]] = compile_program(
                spec["name"], kind, opt, spec["files"], spec["flags"],
                spec["stems"], spec["exe_name"], spec["libs"], work,
                args.jobs, spec["std"], spec["timeout"],
            )
            print(
                f"  wall {slot[spec['name']]['compile_wall']:.2f}s "
                f"cpu {slot[spec['name']]['compile_cpu']:.2f}s "
                f".text {slot[spec['name']]['text_bytes']:,}",
                flush=True,
            )
        result["builds"][label] = slot
        if args.json:
            dump(args.json, result)

    wanted = lua_workloads() + [sqlite_workload(), doom_workload(args.doom)]
    by_name = {w["name"]: w for w in result["workloads"]}
    workloads = []
    for item in wanted:
        row = by_name.get(item["name"], {"name": item["name"], "kind": item["kind"],
                                         "order": [], "samples": {n: [] for n in names}})
        for n in names:
            row["samples"].setdefault(n, [])
        workloads.append((item, row))
    result["workloads"] = [row for _, row in workloads]

    for item, row in workloads:
        for sample in range(args.repeat):
            have = min(len(row["samples"][n]) for n in names)
            if have > sample:
                continue
            order = rotate(names, sample)
            row["order"].append(order)
            print(f"{item['name']} sample {sample + 1}/{args.repeat} order {order}", flush=True)
            for label in order:
                exe = Path(result["builds"][label][item["kind"]]["exe"])
                scratch = work / "run" / label / item["name"].replace("/", "_")
                earlier = [s["wall"] for s in row["samples"][label]
                           if s.get("wall") is not None and not s.get("stall")]
                res, reason, thrown, forks = guarded(
                    lambda: run_workload(item, exe, scratch, args.timeout),
                    lambda r: r["wall"], earlier, cal_base, args.stall_retries,
                    ok_of=lambda r: sample_ok(item, r))
                ok = sample_ok(item, res)
                attempts = thrown + ([(reason, res)] if reason else [])
                spoiled = [{"wall": r["wall"], "cpu": r["cpu"], "rc": r["rc"], "reason": why}
                           for why, r in attempts]
                for n, (why, r) in enumerate(attempts):
                    print(f"  {label}: wall {r['wall']:.3f}s spoiled ({why})"
                          + ("; again" if n < len(thrown) else "; kept, marked"), flush=True)
                row["samples"][label].append({
                    "wall": res["wall"] if ok else None,
                    "cpu": res["cpu"] if ok else None,
                    "rc": res["rc"],
                    "timed_out": res["timed_out"],
                    "end": res.get("end"),
                    "gametics": res.get("gametics"),
                    "stderr_tail": res["stderr"].decode(errors="replace")[-400:] if not ok else "",
                    "stall": reason,
                    "spoiled": spoiled,
                    "forks": forks,
                })
                state = "ok" if ok else f"FAIL rc={res['rc']}"
                print(f"  {label}: wall {res['wall']:.3f}s cpu {res['cpu']:.3f}s {state}", flush=True)
            fill_medians(result)
            if args.json:
                dump(args.json, result)

    fill_medians(result)
    result["meta"]["load_end"] = list(loadavg())
    text = markdown(result)
    print(text, end="")
    if args.json:
        dump(args.json, result)
    if args.markdown:
        args.markdown.parent.mkdir(parents=True, exist_ok=True)
        args.markdown.write_text(text)
    failed = [w["name"] for w in result["workloads"]
              if any(s.get("wall") is None for samples in w["samples"].values() for s in samples)]
    stalled = [w["name"] for w in result["workloads"]
               if any(s.get("stall") for samples in w["samples"].values() for s in samples)]
    if stalled:
        print("samples left out of the median after VM stalls: " + ", ".join(stalled), file=sys.stderr)
    if failed:
        print("runs that failed or timed out: " + ", ".join(failed), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
