#!/usr/bin/env python3
"""Before and after tables for a change to the own back end's -O0 code (M42).

Reads the timing JSON written by "o0_profile.py time --variants
own-O0-base,own-O0,llvm-O0,clang-O0" (own-O0-base is the -O0 build before
the change, own-O0 the build after it) and the o0_patterns.py profiles of
both builds, and prints markdown tables:

  - median CPU seconds per workload for the four builds, with own / Clang
    before and after and the speed-up;
  - the same summed per program set (Lua, SQLite, DOOM, QuickJS, the random
    programs), with geometric means of the per-workload ratios;
  - executed instructions and failed store forwards (narrow store reloaded
    wide) before and after, per program set.

The profiles: --base-cg and --new-cg hold <prog>/<workload>.own-O0.patterns.json
for the big programs (o0_patterns.py beside run_cg.py's profiles), and
--clang-cg the clang-O0 ones; the random programs keep own-O0-base, own-O0
and clang-O0 .patterns.json in their directories under --random.

Usage:
  o0_compare.py --times JSON --base-cg DIR --new-cg DIR --clang-cg DIR --random DIR [--json OUT]
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path

PROGRAMS = ["lua", "sqlite", "doom", "qjs"]
SETS = PROGRAMS + ["random"]
NAMES = {"lua": "Lua", "sqlite": "SQLite", "doom": "DOOM", "qjs": "QuickJS", "random": "Random (20)"}
BASE, NEW, LLVM, CLANG = "own-O0-base", "own-O0", "llvm-O0", "clang-O0"


def geomean(xs):
    xs = list(xs)
    return math.exp(sum(math.log(x) for x in xs) / len(xs)) if xs else float("nan")


def pattern_totals(files) -> dict | None:
    tot, found = {"_ir": 0, "sfwd": 0}, False
    for f in files:
        js = json.loads(Path(f).read_text())
        found = True
        tot["_ir"] += js["exe_ir"] + js["other_ir"]
        tot["sfwd"] += js["categories"].get("reload_sfwd_fail", 0)
    return tot if found else None


def big_ids(d: Path, variant: str) -> dict:
    """{workload: profile} of the <workload>.<variant>.patterns.json files in d."""
    suffix = f".{variant}.patterns.json"
    return {f.name[:-len(suffix)]: f for f in d.glob("*" + suffix)}


def counts(a) -> dict:
    """{set: {variant: {"_ir": instructions, "sfwd": failed forwards}}}.

    A program set whose three builds do not have profiles for exactly the
    same workloads (a run stopped early, say) gets None for every variant,
    printed as "coverage differs", so that sums over different workloads are
    never compared.
    """
    out = {}

    def same(sets: dict) -> dict:
        ids = [set(s) for s in sets.values()]
        if any(i != ids[0] for i in ids) or not ids[0]:
            return {v: None for v in sets}
        return {v: pattern_totals(sorted(s.values())) for v, s in sets.items()}

    for p in PROGRAMS:
        out[p] = same({
            BASE: big_ids(Path(a.base_cg) / p, "own-O0"),
            NEW: big_ids(Path(a.new_cg) / p, "own-O0"),
            CLANG: big_ids(Path(a.clang_cg) / p, "clang-O0"),
        })
    rand = Path(a.random)
    kept = json.loads((rand / "kept.json").read_text())
    out["random"] = same({v: {k["dir"]: rand / k["dir"] / f"{v}.patterns.json" for k in kept
                              if (rand / k["dir"] / f"{v}.patterns.json").exists()}
                          for v in (BASE, NEW, CLANG)})
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    for opt in ("--times", "--base-cg", "--new-cg", "--clang-cg", "--random"):
        ap.add_argument(opt, required=True)
    ap.add_argument("--json")
    a = ap.parse_args()
    times = json.loads(Path(a.times).read_text())
    med = times["medians"]
    variants = (BASE, NEW, LLVM, CLANG)
    keys = sorted(k for k in med if all(v in med[k] for v in variants))
    lines = ["### Median CPU seconds per workload\n",
             "| Workload | own -O0 before | own -O0 after | hcc via LLVM -O0 | Clang -O0 | own / Clang before | own / Clang after | speed-up |",
             "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for k in keys:
        m = med[k]
        lines.append(f"| {k} | {m[BASE]:.3f} | {m[NEW]:.3f} | {m[LLVM]:.3f} | {m[CLANG]:.3f} | "
                     f"{m[BASE] / m[CLANG]:.2f}x | {m[NEW] / m[CLANG]:.2f}x | {m[BASE] / m[NEW]:.2f}x |")
    res = {"sets": {}, "geomean": {}}
    lines += ["", "### Per program set (sums of the medians; geometric means of the per-workload ratios)\n",
              "| Program set | own -O0 before (s) | own -O0 after (s) | LLVM path (s) | Clang -O0 (s) | own / Clang before | own / Clang after | speed-up | geomean own / Clang after |",
              "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for s in SETS:
        ks = [k for k in keys if k.startswith(s + "/")]
        if not ks:
            continue
        t = {v: sum(med[k][v] for k in ks) for v in variants}
        g = geomean(med[k][NEW] / med[k][CLANG] for k in ks)
        res["sets"][s] = {"time": t, "geomean_after": g}
        lines.append(f"| {NAMES[s]} | {t[BASE]:.2f} | {t[NEW]:.2f} | {t[LLVM]:.2f} | {t[CLANG]:.2f} | "
                     f"{t[BASE] / t[CLANG]:.1f}x | {t[NEW] / t[CLANG]:.1f}x | {t[BASE] / t[NEW]:.2f}x | {g:.2f}x |")
    for label, sel in (("Lua workloads", "lua/"), ("random programs", "random/"), ("all workloads", "")):
        ks = [k for k in keys if k.startswith(sel)]
        res["geomean"][label] = {v: geomean(med[k][v] / med[k][CLANG] for k in ks) for v in (BASE, NEW, LLVM)}
    lines += ["", "Geometric mean of own / Clang over workloads: "
              + "; ".join(f"{label} {g[BASE]:.1f}x before, {g[NEW]:.1f}x after (LLVM path {g[LLVM]:.2f}x)"
                          for label, g in res["geomean"].items()) + "."]
    c = counts(a)
    res["counts"] = c
    lines += ["", "### Executed instructions and failed store forwards (billions, program and C library)\n",
              "| Program set | instructions before | instructions after | Clang -O0 | own / Clang before | own / Clang after | failed forwards before | failed forwards after |",
              "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for s in SETS:
        b, n, k = c[s][BASE], c[s][NEW], c[s][CLANG]
        if not (b and n and k):
            lines.append(f"| {NAMES[s]} | profiles missing or coverage differs | | | | | | |")
            continue
        lines.append(f"| {NAMES[s]} | {b['_ir'] / 1e9:.2f} | {n['_ir'] / 1e9:.2f} | {k['_ir'] / 1e9:.2f} | "
                     f"{b['_ir'] / k['_ir']:.2f}x | {n['_ir'] / k['_ir']:.2f}x | {b['sfwd'] / 1e9:.3f} | {n['sfwd'] / 1e9:.3f} |")
    print("\n".join(lines))
    if a.json:
        Path(a.json).write_text(json.dumps(res, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
