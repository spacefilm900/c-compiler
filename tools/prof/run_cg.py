#!/usr/bin/env python3
"""Run callgrind on three builds of a program over its workloads, then
write a JSON summary per (workload, variant). profile-m14 helper.

Usage: run_cg.py PROGRAM BUILD_DIR OUT_DIR [--jobs N] [--only WORKLOAD...] [--variants own-O1 llvm-O0 llvm-O2]
"""
from __future__ import annotations
import argparse, concurrent.futures as cf, json, os, shutil, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
VG = "/workspace/tools-prof/usr/bin/valgrind"
VGLIB = "/workspace/tools-prof/usr/libexec/valgrind"
EXT = ROOT / "tests" / "external"
PROF = Path(os.environ.get("PROF_DIR", "/workspace/backend-notes/profile"))


def workloads(prog: str):
    """[(name, args (list), cwd or None, stdin file or None)]; args are after the exe."""
    if prog == "lua":
        d = ROOT / "harness" / "lua"
        return [(s.stem, [s.name], d, None) for s in sorted(d.glob("*.lua"))]
    if prog == "sqlite":
        return [("bench", ["-batch", "-init", os.devnull, "-bail", "{scratch}/speed.db"], None,
                 ROOT / "tools" / "own_big_bench_sqlite.sql")]
    if prog == "doom":
        return [("freedoom2-demo1", ["-iwad", str(EXT / "freedoom" / "freedoom2.wad"), "-timedemo", "demo1",
                                     "-nogui", "--frames", "100000", "--log", "{scratch}/doom.log"], "HOME", None)]
    if prog == "qjs":
        return [("mixed", [str(HERE / "qjs_work.js")], None, None)]
    if prog == "zlib":
        return [("deflate-inflate", ["3"], None, None)]
    if prog == "awk":
        return [("mixed", ["-f", str(HERE / "awk_work.awk"), str(PROF / "awk_input.txt")], None, None)]
    raise SystemExit("unknown program")


def run_one(prog, build, out, wl, variant, extra_args=()):
    name, args, cwd, stdin = wl
    exe = {"lua": "lua", "sqlite": "sqlite3", "doom": "doom", "qjs": "qjs", "zlib": "zbench", "awk": "awk"}[prog]
    # Absolute so a relative BUILD_DIR / OUT_DIR still works when the
    # child runs with cwd set (Lua under harness/lua, DOOM under scratch).
    build = Path(build).resolve()
    out = Path(out).resolve()
    exe_path = build / variant / exe
    scratch = Path(tempfile.mkdtemp(prefix="cg-", dir="/tmp"))
    try:
        args = [a.replace("{scratch}", str(scratch)) for a in args]
        if cwd == "HOME":
            cwd = scratch
        cgout = out / f"{name}.{variant}.cg"
        cmd = [VG, "--tool=callgrind", "--dump-instr=yes", "--compress-pos=no", "--compress-strings=no",
               "--branch-sim=yes", f"--callgrind-out-file={cgout}", str(exe_path), *args]
        env = dict(os.environ, VALGRIND_LIB=VGLIB, HOME=str(scratch))
        t0 = time.time()
        r = subprocess.run(cmd, cwd=cwd, env=env, stdin=open(stdin, "rb") if stdin else subprocess.DEVNULL,
                           capture_output=True)
        dt = time.time() - t0
        (out / f"{name}.{variant}.stdout").write_bytes(r.stdout[-4000:])
        (out / f"{name}.{variant}.stderr").write_bytes(r.stderr[-4000:])
        if r.returncode != 0:
            return name, variant, r.returncode, 0, 0, dt
        m = subprocess.run([sys.executable, str(HERE / "cgmix.py"), "mix", str(cgout), str(exe_path)],
                           capture_output=True, text=True)
        if m.returncode != 0:
            sys.stderr.write(m.stderr)
            return name, variant, m.returncode, 0, 0, dt
        js = json.loads(m.stdout)
        js.update(workload=name, variant=variant, rc=r.returncode, cg_seconds=dt)
        (out / f"{name}.{variant}.json").write_text(json.dumps(js))
        return name, variant, r.returncode, js["exe_ir"], js["other_ir"], dt
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("program"); ap.add_argument("build"); ap.add_argument("out")
    ap.add_argument("--jobs", type=int, default=6)
    ap.add_argument("--only", nargs="*")
    ap.add_argument("--variants", nargs="*", default=["own-O1", "llvm-O0", "llvm-O2"])
    a = ap.parse_args()
    a.build = str(Path(a.build).resolve())
    a.out = str(Path(a.out).resolve())
    Path(a.out).mkdir(parents=True, exist_ok=True)
    wls = [w for w in workloads(a.program) if not a.only or w[0] in a.only]
    jobs = [(w, v) for w in wls for v in a.variants]
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        futs = [pool.submit(run_one, a.program, a.build, a.out, w, v) for w, v in jobs]
        failed = []
        for f in cf.as_completed(futs):
            res = f.result()
            print(res, flush=True)
            if res[2] != 0:
                failed.append((res[0], res[1], res[2]))
    if failed:
        sys.exit("run_cg: failed: " + ", ".join(f"{n}/{v} rc={rc}" for n, v, rc in failed))


if __name__ == "__main__":
    main()
