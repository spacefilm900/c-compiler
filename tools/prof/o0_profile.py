#!/usr/bin/env python3
"""Profile of the own back end's -O0 code against Clang -O0 (M41).

Measurement only: nothing here changes the compiler. Three builds of every
program are compared:

  own-O0    hcc --backend=hcc -O0
  llvm-O0   hcc's LLVM IR compiled by clang -O0 (hcc's LLVM path)
  clang-O0  Clang compiles the C sources at -O0 (the yardstick)

The big programs (Lua, SQLite, DOOM, QuickJS) are built by build_prog.py
(PROF_VARIANTS="own-O0 llvm-O0 clang-O0") and profiled by run_cg.py; this
tool adds the random programs, the timing and the report.

  random OUT        generate Csmith and YARPGen programs (seeds in ascending
                    order from --csmith-start / --yarpgen-start), keep the first --per-generator of each
                    whose clang-O0 build runs cleanly for at least --min-cpu
                    seconds of CPU time and at most --max-cpu, build them
                    three ways (-no-pie) and check all three print the same
  cg-random OUT     run callgrind on every kept random program, three builds,
                    and write o0_patterns.py JSON beside each profile
  time JSON         median CPU time of --repeat interleaved runs (the build
                    order rotates every round) of the big programs' workloads
                    (run_cg.py's) and of the random programs, pinned to one
                    CPU with taskset; resumable (finished samples are kept)
  report            tables (markdown) from the profiles, the timing JSON,
                    the sfwd_bench JSON and ir_dyn.py's counts

Usage:
  o0_profile.py random OUT [--per-generator 10] [--csmith-count N] [--yarpgen-count N]
                         [--min-cpu 0.1] [--max-cpu 10]
                         [--csmith-start 1] [--yarpgen-start 1] [--max-seeds 1000] [--jobs 4]
  o0_profile.py cg-random OUT [--jobs 4]
  o0_profile.py time JSON --build DIR --random OUT [--repeat 5] [--cpu 7]
  o0_profile.py report --build DIR --cg DIR --random OUT --times JSON --sfwd JSON [--json OUT]
Env: CC_UNDER_TEST (default build/hcc), CLANG.
"""
from __future__ import annotations

import argparse
import concurrent.futures as cf
import datetime
import hashlib
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / "tools"))

HCC = os.environ.get("CC_UNDER_TEST", str(ROOT / "build" / "hcc"))
CLANG = os.environ.get("CLANG", "clang")
VARIANTS = ["own-O0", "llvm-O0", "clang-O0"]
PROGRAMS = ["lua", "sqlite", "doom", "qjs"]
EXE = {"lua": "lua", "sqlite": "sqlite3", "doom": "doom", "qjs": "qjs"}
CSMITH = ROOT / "tests" / "external" / "csmith" / "install" / "bin" / "csmith"
CSMITH_INC = ROOT / "tests" / "external" / "csmith" / "install" / "include" / "csmith-2.3.0"
YARPGEN = ROOT / "tests" / "external" / "yarpgen" / "bin" / "yarpgen"


def sh(cmd, cwd=None, timeout=600):
    r = subprocess.run([str(c) for c in cmd], cwd=cwd, capture_output=True, text=True, timeout=timeout)
    if r.returncode:
        raise RuntimeError(f"{' '.join(map(str, cmd))}: {r.stderr[-800:]}")
    return r


def run_timed(cmd, cwd=None, stdin=None, cpu_limit=900.0, pin=None, env=None):
    """(returncode, cpu seconds, wall seconds, stdout sha256)."""
    # Limits through prlimit (util-linux, like taskset) rather than
    # preexec_fn, which is not safe in the threaded screening.
    cmd = ["prlimit", f"--cpu={int(cpu_limit) + 1}:{int(cpu_limit) + 2}",
           f"--stack={1 << 30}:{1 << 30}", *cmd]
    if pin is not None:
        cmd = ["taskset", "-c", str(pin), *cmd]
    t0 = time.perf_counter()
    with open(stdin, "rb") if stdin else open(os.devnull, "rb") as fin, \
            tempfile.TemporaryFile() as fout:
        p = subprocess.Popen([str(c) for c in cmd], cwd=cwd, stdin=fin, stdout=fout,
                             stderr=subprocess.DEVNULL, env=env)
        _, status, ru = os.wait4(p.pid, 0)
        p.returncode = os.waitstatus_to_exitcode(status)
        wall = time.perf_counter() - t0
        fout.seek(0)
        digest = hashlib.sha256(fout.read()).hexdigest()
    return p.returncode, ru.ru_utime + ru.ru_stime, wall, digest


# ---------------------------------------------------------------- random

def gen_csmith(seed: int, d: Path) -> tuple[list[Path], list[str]]:
    import csmith_campaign
    sh([CSMITH, "--seed", seed, *csmith_campaign.DEFAULT_CSMITH_OPTIONS, "-o", d / "source.c"], timeout=60)
    return [d / "source.c"], ["-I", str(CSMITH_INC)]


def gen_yarpgen(seed: int, d: Path) -> tuple[list[Path], list[str]]:
    import yarpgen_campaign
    sh([YARPGEN, "--std=c", *yarpgen_campaign.DEFAULT_YARPGEN_OPTIONS, f"--seed={seed}", "-o", d], timeout=60)
    return [d / "driver.c", d / "func.c"], []


def build_random(d: Path, srcs: list[Path], inc: list[str], variant: str) -> Path:
    out = d / variant
    out.mkdir(exist_ok=True)
    objs = []
    for s in srcs:
        o = out / (s.stem + ".o")
        if variant == "clang-O0":
            sh([CLANG, "-O0", "-w", "-mcmodel=medium", *inc, "-c", s, "-o", o])
        elif variant == "llvm-O0":
            ll = out / (s.stem + ".ll")
            sh([HCC, "--dump-ir", "-std=gnu11", *inc, s, "-o", ll])
            sh([CLANG, "-O0", "-w", "-mcmodel=medium", "-c", ll, "-o", o])
        else:
            sh([HCC, "-std=gnu11", "--backend=hcc", "-O0", *inc, "-c", s, "-o", o])
            sh([HCC, "-std=gnu11", "--backend=hcc", "-O0", *inc, "-S", s, "-o", out / (s.stem + ".s")])
        objs.append(o)
    exe = out / "prog"
    sh([CLANG, "-no-pie", "-mcmodel=medium", *objs, "-o", exe, "-lm"])
    return exe


def screen(gen: str, seed: int, out: Path, a) -> tuple[str, dict | None]:
    """Build one program three ways; (verdict, kept record or None)."""
    fn = gen_csmith if gen == "csmith" else gen_yarpgen
    d = out / f"{gen}-{seed}"
    shutil.rmtree(d, ignore_errors=True)
    d.mkdir()
    verdict = "kept"
    try:
        srcs, inc = fn(seed, d)
        exe = build_random(d, srcs, inc, "clang-O0")
        rc, cpu, _, ref = run_timed([exe], cwd=d, cpu_limit=a.max_cpu)
        if rc != 0:
            verdict = f"clang-O0 exit {rc}"
        elif cpu < a.min_cpu:
            verdict = f"clang-O0 cpu {cpu:.3f}s < {a.min_cpu}"
        else:
            for v in ("own-O0", "llvm-O0"):
                e = build_random(d, srcs, inc, v)
                rc2, _, _, dig = run_timed([e], cwd=d, cpu_limit=a.max_cpu * 60)
                if rc2 != 0 or dig != ref:
                    verdict = f"{v} differs from clang-O0 (exit {rc2})"
                    break
            else:
                verdict = f"kept (clang-O0 cpu {cpu:.3f}s)"
    except (RuntimeError, subprocess.TimeoutExpired) as e:
        verdict = f"build failed: {str(e)[:200]}"
    if not verdict.startswith("kept"):
        shutil.rmtree(d, ignore_errors=True)
        return verdict, None
    return verdict, {"generator": gen, "seed": seed, "dir": d.name, "inc": inc,
                     "sources": [s.name for s in srcs]}


def cmd_random(a) -> int:
    out = Path(a.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    kept = json.loads((out / "kept.json").read_text()) if (out / "kept.json").exists() else []
    log = open(out / "selection.log", "a")
    starts = {"csmith": a.csmith_start, "yarpgen": a.yarpgen_start}
    want = {"csmith": a.csmith_count, "yarpgen": a.yarpgen_count}
    for gen in ("csmith", "yarpgen"):
        need = a.per_generator if want[gen] is None else want[gen]
        have = sum(1 for k in kept if k["generator"] == gen)
        seed = max([k["seed"] for k in kept if k["generator"] == gen], default=starts[gen] - 1) + 1
        last = starts[gen] + a.max_seeds - 1
        # Screen a batch in parallel, then keep in ascending seed order so
        # the sample is the first qualifying seeds whatever the timing.
        while have < need and seed <= last:
            batch = list(range(seed, min(seed + a.jobs * 2, last + 1)))
            with cf.ThreadPoolExecutor(a.jobs) as pool:
                results = list(pool.map(lambda s: screen(gen, s, out, a), batch))
            for s, (verdict, rec) in zip(batch, results):
                if rec and have < need:
                    kept.append(rec)
                    have += 1
                elif rec:
                    shutil.rmtree(out / rec["dir"], ignore_errors=True)
                    verdict = "qualified, not needed (sample full)"
                log.write(f"{gen} {s}: {verdict}\n")
            log.flush()
            (out / "kept.json").write_text(json.dumps(kept, indent=1))
            seed = batch[-1] + 1
        print(f"{gen}: kept {have}, seeds {starts[gen]}..{seed - 1}")
    return 0


def cmd_cg_random(a) -> int:
    import run_cg
    import o0_patterns
    out = Path(a.out).resolve()
    kept = json.loads((out / "kept.json").read_text())

    def one(job):
        k, v = job
        d = out / k["dir"]
        exe = d / v / "prog"
        cg = d / f"{v}.cg"
        js = d / f"{v}.patterns.json"
        if not js.exists():
            env = dict(os.environ, VALGRIND_LIB=run_cg.VGLIB)
            sh([run_cg.VG, "--tool=callgrind", "--dump-instr=yes", "--compress-pos=no",
                "--compress-strings=no", f"--callgrind-out-file={cg}", exe], cwd=d, timeout=7200)
            js.write_text(json.dumps(o0_patterns.analyse(str(cg), str(exe))))
            cg.unlink()
        return k["dir"], v

    jobs = [(k, v) for k in kept for v in a.variants.split(",")]
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for res in pool.map(one, jobs):
            print("done", *res, flush=True)
    return 0


# ---------------------------------------------------------------- timing

def big_items(build: Path, variants=VARIANTS):
    import run_cg
    items = []
    for prog in PROGRAMS:
        for name, args, cwd, stdin in run_cg.workloads(prog):
            items.append({"key": f"{prog}/{name}", "prog": prog, "args": args, "cwd": cwd, "stdin": stdin,
                          "exe": {v: build / prog / v / EXE[prog] for v in variants}})
    return items


def random_items(rand: Path, variants=VARIANTS):
    kept = json.loads((rand / "kept.json").read_text())
    return [{"key": f"random/{k['dir']}", "prog": "random", "args": [], "cwd": rand / k["dir"], "stdin": None,
             "exe": {v: rand / k["dir"] / v / "prog" for v in variants}} for k in kept]


def run_item(item: dict, v: str, pin) -> dict:
    scratch = Path(tempfile.mkdtemp(prefix="o0t-", dir="/tmp"))
    try:
        args = [str(x).replace("{scratch}", str(scratch)) for x in item["args"]]
        cwd = scratch if item["cwd"] == "HOME" else item["cwd"]
        env = dict(os.environ, HOME=str(scratch))
        rc, cpu, wall, dig = run_timed([item["exe"][v], *args], cwd=cwd, stdin=item["stdin"], pin=pin, env=env)
        return {"rc": rc, "cpu": cpu, "wall": wall, "stdout": dig, "load": os.getloadavg()[0]}
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def consistency_problems(samples: dict) -> list[str]:
    """Workloads whose variants did not all end the same way.

    A variant that crashes or stops early would otherwise enter the medians
    as a fast run. The exit status and the digest of standard output are
    compared across the variants of each workload and across its runs, so
    DOOM's normal exit status 255 is accepted when every variant has it.
    """
    out = []
    for key, per in sorted(samples.items()):
        rcs = {v: sorted({s["rc"] for s in lst}) for v, lst in per.items() if lst}
        digs = {v: sorted({s["stdout"] for s in lst}) for v, lst in per.items() if lst}
        if len({tuple(x) for x in rcs.values()}) > 1:
            out.append(f"{key}: exit status differs between variants: "
                       + ", ".join(f"{v} {x}" for v, x in rcs.items()))
        for v, x in rcs.items():
            if len(x) > 1:
                out.append(f"{key} {v}: exit status differs between runs: {x}")
        for v, x in digs.items():
            if len(x) > 1:
                out.append(f"{key} {v}: standard output differs between runs")
        if len({tuple(x) for x in digs.values()}) > 1:
            out.append(f"{key}: standard output differs between variants")
    return out


def cmd_time(a) -> int:
    path = Path(a.json)
    res = json.loads(path.read_text()) if path.exists() else {}
    variants = a.variants.split(",")
    items = big_items(Path(a.build).resolve(), variants) + random_items(Path(a.random).resolve(), variants)
    if a.only:
        items = [i for i in items if any(i["key"].startswith(o) for o in a.only)]
    res.setdefault("meta", {}).update({
        "cpus": os.cpu_count(), "pinned_cpu": a.cpu, "repeat": a.repeat,
        "cpu_model": next((l.split(":", 1)[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "?"),
        "compiler": HCC, "clang": sh([CLANG, "--version"]).stdout.splitlines()[0]})
    res["meta"].setdefault("started", datetime.datetime.now().astimezone().isoformat(timespec="seconds"))
    samples = res.setdefault("samples", {})
    for r in range(a.repeat):
        for n, item in enumerate(items):
            k = (r + n) % len(variants)
            order = variants[k:] + variants[:k]
            for v in order:
                lst = samples.setdefault(item["key"], {}).setdefault(v, [])
                if len(lst) > r:
                    continue
                s = run_item(item, v, a.cpu)
                s["round"] = r
                lst.append(s)
                print(item["key"], v, r, f"{s['cpu']:.3f}s rc={s['rc']}", flush=True)
            res["meta"]["finished"] = datetime.datetime.now().astimezone().isoformat(timespec="seconds")
            path.write_text(json.dumps(res, indent=1))
    medians = {}
    for key, per in samples.items():
        medians[key] = {v: statistics.median(s["cpu"] for s in lst) for v, lst in per.items() if lst}
    res["medians"] = medians
    path.write_text(json.dumps(res, indent=1))
    problems = consistency_problems(samples)
    for p in problems:
        print("WARNING:", p, file=sys.stderr)
    return 1 if problems else 0


# ---------------------------------------------------------------- report

GROUPS = [
    ("Values kept in frame slots: store then reload of each temporary",
     ["temp_store_local", "reload_fwd", "slot_store", "slot_load"]),
    ("Narrow store reloaded wide (instructions only; the stall is estimated separately)", ["reload_sfwd_fail"]),
    ("Locals addressed through a pointer kept in a frame slot", ["addr_setup", "addr_load"]),
    ("Booleans and branches (setcc, test $1, jmp, jcc)", ["setcc_bool", "jmp", "jcc"]),
    ("Constants loaded into a register before use", ["imm_via_reg"]),
    ("Calls, frames and C library code", ["frame_call", "_libc"]),
    ("Register-to-register moves", ["mov_rr"]),
    ("Memory, arithmetic and address arithmetic", ["mem_load", "mem_store", "mem_rmw", "lea", "alu"]),
]


def load_patterns(cg_dir: Path, prog: str, variant: str, build: Path) -> dict | None:
    """Summed o0_patterns categories over a program's workloads (cached)."""
    import o0_patterns
    tot = {}
    found = False
    for cg in sorted((cg_dir / prog).glob(f"*.{variant}.cg")):
        cache = cg.with_suffix(".patterns.json")
        if not cache.exists() or cache.stat().st_mtime < cg.stat().st_mtime:
            cache.write_text(json.dumps(o0_patterns.analyse(str(cg), str(build / prog / variant / EXE[prog]))))
        js = json.loads(cache.read_text())
        found = True
        for k, x in js["categories"].items():
            tot[k] = tot.get(k, 0) + x
        tot["_exe"] = tot.get("_exe", 0) + js["exe_ir"]
        tot["_libc"] = tot.get("_libc", 0) + js["other_ir"]
    return tot if found else None


def load_ir_dyn(cg_dir: Path, prog: str, variant: str, build: Path) -> dict | None:
    """Summed ir_dyn.py counts over a program's workloads (cached)."""
    import ir_dyn
    tot = {}
    found = False
    for cg in sorted((cg_dir / prog).glob(f"*.{variant}.cg")):
        cache = cg.with_suffix(".irdyn.json")
        if not cache.exists() or cache.stat().st_mtime < cg.stat().st_mtime:
            exe = build / prog / variant / EXE[prog]
            cache.write_text(json.dumps(ir_dyn.count(str(cg), str(exe), str(build / prog / variant / "ll"))))
        js = json.loads(cache.read_text())
        found = True
        for k, x in js["classes"].items():
            tot[k] = tot.get(k, 0) + x
        tot["_executed"] = tot.get("_executed", 0) + js["ir_executed"]
    return tot if found else None


def fn_totals(cg_dir: Path, prog: str, variant: str) -> dict:
    """Instructions per function summed over workloads, from the pattern caches."""
    tot = {}
    for f in (cg_dir / prog).glob(f"*.{variant}.patterns.json"):
        for fn, x in json.loads(f.read_text()).get("fn_ir", {}).items():
            tot[fn] = tot.get(fn, 0) + x
    return tot


def cmd_report(a) -> int:
    build, cgd, rand = Path(a.build).resolve(), Path(a.cg).resolve(), Path(a.random).resolve()
    times = json.loads(Path(a.times).read_text())
    sf = json.loads(Path(a.sfwd).read_text())
    for p in consistency_problems(times.get("samples", {})):
        print("WARNING:", p, file=sys.stderr)
    pen_lo, pen_hi = sorted([sf["indep_penalty_ns"], sf["chain_penalty_ns"]])
    med = times["medians"]
    out = {"programs": {}}
    # Per program: CPU time medians summed over workloads, patterns summed.
    sets = {p: [k for k in med if k.startswith(p + "/")] for p in PROGRAMS}
    sets["random"] = [k for k in med if k.startswith("random/")]
    pats = {}
    for p in PROGRAMS:
        pats[p] = {v: load_patterns(cgd, p, v, build) for v in VARIANTS}
    rp = {v: {} for v in VARIANTS}
    for k in json.loads((rand / "kept.json").read_text()):
        for v in VARIANTS:
            f = rand / k["dir"] / f"{v}.patterns.json"
            if f.exists():
                js = json.loads(f.read_text())
                for c, x in js["categories"].items():
                    rp[v][c] = rp[v].get(c, 0) + x
                rp[v]["_exe"] = rp[v].get("_exe", 0) + js["exe_ir"]
                rp[v]["_libc"] = rp[v].get("_libc", 0) + js["other_ir"]
    pats["random"] = {v: (rp[v] or None) for v in VARIANTS}
    lines = []
    lines.append("### Time per workload (median CPU seconds)\n")
    lines.append("| Workload | own -O0 | hcc via LLVM -O0 | Clang -O0 | own / Clang | LLVM path / Clang |")
    lines.append("|---|---:|---:|---:|---:|---:|")
    for k in sorted(med):
        m = med[k]
        if all(v in m for v in VARIANTS):
            lines.append(f"| {k} | {m['own-O0']:.3f} | {m['llvm-O0']:.3f} | {m['clang-O0']:.3f} | "
                         f"{m['own-O0'] / m['clang-O0']:.2f}x | {m['llvm-O0'] / m['clang-O0']:.2f}x |")
    lines.append("\n### Per program\n")
    lines.append("| Program | own -O0 s | LLVM path s | Clang s | time own/Clang | instr. own/Clang | "
                 "instr. LLVM path/Clang | failed forwards (G) | est. stall s | est. stall share of gap |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for p, keys in sets.items():
        if not keys or not pats[p]["own-O0"] or not pats[p]["clang-O0"]:
            continue
        t = {v: sum(med[k][v] for k in keys) for v in VARIANTS}
        ir = {v: (pats[p][v]["_exe"] + pats[p][v]["_libc"]) if pats[p][v] else None for v in VARIANTS}
        nf = pats[p]["own-O0"]["reload_sfwd_fail"]
        if p == "random":  # profiled programs are the timed ones, run once each
            pass
        gap = t["own-O0"] - t["clang-O0"]
        st_lo, st_hi = nf * pen_lo * 1e-9, nf * pen_hi * 1e-9
        out["programs"][p] = {"time": t, "ir": ir, "sfwd_fail": nf, "stall_s": [st_lo, st_hi], "gap_s": gap,
                              "patterns": pats[p]}
        lines.append(f"| {p} | {t['own-O0']:.2f} | {t['llvm-O0']:.2f} | {t['clang-O0']:.2f} | "
                     f"{t['own-O0'] / t['clang-O0']:.1f}x | {ir['own-O0'] / ir['clang-O0']:.2f}x | "
                     f"{(ir['llvm-O0'] / ir['clang-O0']) if ir['llvm-O0'] else float('nan'):.2f}x | "
                     f"{nf / 1e9:.2f} | {st_lo:.1f}-{st_hi:.1f} | {st_lo / gap * 100:.0f}-{st_hi / gap * 100:.0f}% |")
    lines.append("\n### The gap split into extra work and stalls (estimates; see the method)\n")
    lines.append("| Program | gap own - Clang (s) | of which front end: LLVM path - Clang (s) | extra work at Clang's ns per instruction (s) | "
                 "failed-forward stalls (s) | unexplained (s) | Clang ns / instruction | own ns / instruction |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|")
    for p, d in out["programs"].items():
        t, ir = d["time"], d["ir"]
        npi = t["clang-O0"] / ir["clang-O0"] * 1e9
        work = (ir["own-O0"] - ir["clang-O0"]) * npi * 1e-9
        st = sum(d["stall_s"]) / 2
        d.update(work_s=work, unexplained_s=d["gap_s"] - work - st, clang_ns_per_insn=npi,
                 own_ns_per_insn=t["own-O0"] / ir["own-O0"] * 1e9)
        lines.append(f"| {p} | {d['gap_s']:.2f} | {t['llvm-O0'] - t['clang-O0']:.2f} | {work:.2f} | "
                     f"{d['stall_s'][0]:.2f}-{d['stall_s'][1]:.2f} | {d['unexplained_s']:.2f} | {npi:.3f} | {d['own_ns_per_insn']:.3f} |")
    lines.append("\n### Executed instructions by category, own -O0 against Clang -O0 (share of the excess)\n")
    progs = list(out["programs"])
    lines.append("| Category | " + " | ".join(progs) + " | all |")
    lines.append("|---|" + "---:|" * (len(progs) + 1))
    excess_all = 0
    rows = []
    for title, cats in GROUPS:
        row, tot_ex = [], 0
        for p in progs:
            o, c = pats[p]["own-O0"], pats[p]["clang-O0"]
            ex = sum(o.get(k, 0) - c.get(k, 0) for k in cats)
            exall = (o["_exe"] + o["_libc"]) - (c["_exe"] + c["_libc"])
            row.append(ex / exall * 100)
            tot_ex += ex
        rows.append((title, row, tot_ex))
        excess_all += tot_ex
    for title, row, tot_ex in rows:
        lines.append(f"| {title} | " + " | ".join(f"{x:.1f}%" for x in row) + f" | {tot_ex / excess_all * 100:.1f}% |")
    out["groups"] = [{"title": t, "share_by_program": dict(zip(progs, r)), "share_all": e / excess_all} for t, r, e in rows]
    out["penalty_ns"] = [pen_lo, pen_hi]
    lines.append("\n### Hot functions: executed instructions (millions), own -O0 against Clang -O0\n")
    lines.append("| Program | Function | own -O0 | Clang -O0 | own / Clang | share of the program's excess |")
    lines.append("|---|---|---:|---:|---:|---:|")
    for p in PROGRAMS:
        if p not in out["programs"]:
            continue
        fo, fc = fn_totals(cgd, p, "own-O0"), fn_totals(cgd, p, "clang-O0")
        o, c = pats[p]["own-O0"], pats[p]["clang-O0"]
        exall = (o["_exe"] + o["_libc"]) - (c["_exe"] + c["_libc"])
        for fn in sorted(fo, key=lambda f: -(fo[f] - fc.get(f, 0)))[:5]:
            lines.append(f"| {p} | {fn} | {fo[fn] / 1e6:.0f} | {fc.get(fn, 0) / 1e6:.0f} | "
                         f"{fo[fn] / max(fc.get(fn, 0), 1):.1f}x | {(fo[fn] - fc.get(fn, 0)) / exall * 100:.1f}% |")
    lines.append("\n### Front end: executed LLVM IR instructions (millions), hcc's IR against Clang's -O0 IR\n")
    dyn = {p: {v: load_ir_dyn(cgd, p, v, build) for v in ("llvm-O0-dbg", "clang-O0-dbg")} for p in PROGRAMS}
    dprogs = [p for p in PROGRAMS if all(dyn[p].values())]
    if dprogs:
        import ir_dyn
        lines.append("| IR class | " + " | ".join(f"{p} hcc | {p} Clang" for p in dprogs) + " |")
        lines.append("|---|" + "---:|---:|" * len(dprogs))
        for cls in ir_dyn.CLASSES + ["_executed"]:
            lines.append(f"| {cls.strip('_')} | " + " | ".join(
                f"{dyn[p]['llvm-O0-dbg'][cls] / 1e6:.0f} | {dyn[p]['clang-O0-dbg'][cls] / 1e6:.0f}" for p in dprogs) + " |")
        out["ir_dyn"] = {p: dyn[p] for p in dprogs}
    if a.json:
        Path(a.json).write_text(json.dumps(out, indent=1))
    print("\n".join(lines))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("random")
    r.add_argument("out")
    r.add_argument("--per-generator", type=int, default=10)
    r.add_argument("--min-cpu", type=float, default=0.1)
    r.add_argument("--max-cpu", type=float, default=10.0)
    r.add_argument("--csmith-count", type=int, help="Csmith programs to keep (default --per-generator)")
    r.add_argument("--yarpgen-count", type=int, help="YARPGen programs to keep (default --per-generator)")
    r.add_argument("--csmith-start", type=int, default=1, help="first Csmith seed")
    r.add_argument("--yarpgen-start", type=int, default=1, help="first YARPGen seed")
    r.add_argument("--max-seeds", type=int, default=1000, help="seeds to try per generator at most")
    r.add_argument("--jobs", type=int, default=4, help="programs screened in parallel")
    c = sub.add_parser("cg-random")
    c.add_argument("out")
    c.add_argument("--jobs", type=int, default=4)
    c.add_argument("--variants", default=",".join(VARIANTS),
                   help="comma-separated builds to profile (default %(default)s)")
    t = sub.add_parser("time")
    t.add_argument("json")
    t.add_argument("--build", required=True)
    t.add_argument("--random", required=True)
    t.add_argument("--repeat", type=int, default=5)
    t.add_argument("--cpu", type=int, default=7, help="CPU to pin to with taskset (-1: no pinning)")
    t.add_argument("--only", nargs="*", help="key prefixes, e.g. lua/ random/")
    t.add_argument("--variants", default=",".join(VARIANTS),
                   help="comma-separated build directories to time, in rotating order "
                        "(default %(default)s; M42 adds own-O0-base, the -O0 build before the change)")
    p = sub.add_parser("report")
    for opt in ("--build", "--cg", "--random", "--times", "--sfwd"):
        p.add_argument(opt, required=True)
    p.add_argument("--json")
    a = ap.parse_args()
    if a.cmd == "time" and a.cpu < 0:
        a.cpu = None
    return {"random": cmd_random, "cg-random": cmd_cg_random, "time": cmd_time, "report": cmd_report}[a.cmd](a)


if __name__ == "__main__":
    sys.exit(main())
