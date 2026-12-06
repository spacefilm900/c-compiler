#!/usr/bin/env python3
"""Pass-by-pass compile time of the own back end (M17 helper).

Runs `hcc --backend=own -O1 -c --time-phases` on every translation unit of
a program, several times, keeps the median of each region per unit, and
adds the units up. Output: a JSON file and a Markdown table.

  compile_phases.py lua|sqlite [--runs 3] [--opt O1] [--json OUT] [--md OUT]

Regions are named `group/step` (src/backend/phase.rs). A region can
contain others (`regalloc/*` is part of `codegen/regalloc`, which is part of
`codegen/function`, which is part of `emit`), so the table lists each region's own share of `emit` and `opt`
and the "other" row is what the named parts do not cover.

Env: CC_UNDER_TEST (default build/hcc).
"""
from __future__ import annotations
import argparse, json, os, statistics, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HCC = os.environ.get("CC_UNDER_TEST", str(ROOT / "build" / "hcc"))
sys.path.insert(0, str(ROOT / "harness"))

# Leaf regions (not prefixes of one another) that make up the back end's
# compile time, in pipeline order. Anything else inside `emit` or `opt` is
# reported as "other (not timed)".
OPT_PARTS = ["opt/address-taken", "opt/mem2reg", "opt/inline", "opt/constfold", "opt/gvn",
             "opt/licm", "opt/dce", "opt/verify"]
CODEGEN_PARTS = ["regalloc/liveness", "regalloc/hints", "regalloc/allow-sets",
                 "regalloc/linear-scan", "regalloc/live-sets", "regalloc/coalesce",
                 "regalloc/split", "regalloc/call-saves", "regalloc/xmm", "regalloc/slots",
                 "regalloc/shrink-wrap", "codegen/frame-plan", "codegen/peephole"]


def units(program: str):
    if program == "lua":
        import run_lua
        files = [f for f in run_lua.config_files("release") if f.stem != "luac"]
        return files, run_lua.config_flags("release"), "gnu11"
    if program == "sqlite":
        import run_sqlite
        return [run_sqlite.SRC / n for n in run_sqlite.SOURCES], run_sqlite.flags(), "gnu11"
    raise SystemExit(f"unknown program {program}")


def one_run(src: Path, flags, std: str, opt: str, tmp: Path) -> dict:
    cmd = [HCC, f"-std={std}", "--backend=own", f"-{opt}", "-c", "--time-phases", *flags,
           str(src), "-o", str(tmp / "x.o")]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode:
        raise SystemExit(f"FAILED {' '.join(cmd)}\n{r.stderr[-1500:]}")
    front = back = None
    for line in r.stderr.splitlines():
        if line.startswith("time-phases: "):
            front = json.loads(line[len("time-phases: "):])
        elif line.startswith("time-phases-backend: "):
            back = json.loads(line[len("time-phases-backend: "):])
    if front is None or back is None:
        raise SystemExit(f"no timing lines for {src}:\n{r.stderr[-800:]}")
    return {"front": front, "back": back}


def median(xs):
    return statistics.median(xs)


def measure(program: str, runs: int, opt: str) -> dict:
    files, flags, std = units(program)
    regions: dict[str, float] = {}
    front_tot: dict[str, float] = {}
    per_unit = []
    with tempfile.TemporaryDirectory(prefix="cphase-") as t:
        tmp = Path(t)
        for src in files:
            samples = [one_run(src, flags, std, opt, tmp) for _ in range(runs)]
            names = set().union(*(s["back"]["regions"] for s in samples))
            med = {n: median([s["back"]["regions"].get(n, {"s": 0.0})["s"] for s in samples]) for n in names}
            fmed = {k: median([s["front"][k] for s in samples]) for k in samples[0]["front"]}
            for n, v in med.items():
                regions[n] = regions.get(n, 0.0) + v
            for k, v in fmed.items():
                front_tot[k] = front_tot.get(k, 0.0) + v
            # the sample with the median total back end time gives the top functions
            samples.sort(key=lambda s: s["back"]["regions"].get("emit", {"s": 0})["s"])
            top = samples[len(samples) // 2]["back"]["top_functions"]
            per_unit.append({"unit": src.name, "emit": med.get("emit", 0.0), "opt": med.get("opt", 0.0),
                             "assemble": med.get("assemble", 0.0), "top_functions": top})
    return {"program": program, "opt": opt, "runs": runs, "units": len(files), "regions": regions,
            "frontend": front_tot, "per_unit": per_unit}


def table(res: dict) -> str:
    r = res["regions"]
    g = lambda k: r.get(k, 0.0)
    total = sum(res["frontend"].get(k, 0.0) for k in ("lex", "preprocess", "parse", "sema", "irgen")) \
        + g("front/read") + g("front/verify") + g("opt") + g("emit") + g("assemble")
    select = g("codegen/function") - g("codegen/regalloc") - g("codegen/frame-plan") - g("codegen/peephole")
    rows = []
    for k in ("lex", "preprocess", "parse", "sema", "irgen"):
        rows.append((f"frontend: {k}", res["frontend"].get(k, 0.0)))
    rows += [("back end: read IR", g("front/read")), ("back end: verify IR", g("front/verify"))]
    for k in OPT_PARTS:
        rows.append((k, g(k)))
    rows.append(("opt: other (loop bookkeeping)", g("opt") - sum(g(k) for k in OPT_PARTS)))
    for k in CODEGEN_PARTS:
        rows.append((k, g(k)))
    reg_parts = [k for k in CODEGEN_PARTS if k.startswith("regalloc/")]
    rows.append(("regalloc: other (candidate set-up)", g("codegen/regalloc") - sum(g(k) for k in reg_parts)))
    rows.append(("codegen: instruction selection + emit (rest of codegen/function)", select))
    rows.append(("emit: data, directives (rest of emit)", g("emit") - g("codegen/function")))
    rows.append(("assemble (system assembler via cc)", g("assemble")))
    out = [f"{res['program']} own -{res['opt']}, {res['units']} translation units, median of {res['runs']} runs per unit, "
           f"serial, summed (s). Total {total:.3f} s.", "",
           "| Region | Seconds | % of total |", "|---|---:|---:|"]
    for name, v in rows:
        out.append(f"| {name} | {v:.3f} | {100 * v / total:.1f} |")
    out += ["", "Slowest units (back end = opt + emit, s):", "", "| Unit | opt | emit | assemble | hottest function (opt+codegen s) |",
            "|---|---:|---:|---:|---|"]
    for u in sorted(res["per_unit"], key=lambda u: -(u["opt"] + u["emit"]))[:6]:
        tf = u["top_functions"][0] if u["top_functions"] else None
        hot = f"{tf['name']} ({tf['opt'] + tf['codegen']:.3f})" if tf else ""
        out.append(f"| {u['unit']} | {u['opt']:.3f} | {u['emit']:.3f} | {u['assemble']:.3f} | {hot} |")
    return "\n".join(out) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("program")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--opt", default="O1")
    ap.add_argument("--json")
    ap.add_argument("--md")
    a = ap.parse_args()
    res = measure(a.program, a.runs, a.opt)
    md = table(res)
    print(md)
    if a.json:
        Path(a.json).write_text(json.dumps(res, indent=1))
    if a.md:
        Path(a.md).write_text(md)
    return 0


if __name__ == "__main__":
    sys.exit(main())
