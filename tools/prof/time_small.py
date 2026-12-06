#!/usr/bin/env python3
"""Median wall time of zlib / qjs / awk workloads, variants interleaved. Usage: time_small.py [repeat]"""
import json, statistics, subprocess, sys, time
import os
from pathlib import Path
P = Path(os.environ.get("PROF_DIR", "/workspace/backend-notes/profile")); H = Path(__file__).resolve().parent
V = ["own-O1", "llvm-O0", "llvm-O2"]
cmds = {
 "zlib": lambda v: [str(P/"build/zlib"/v/"zbench"), "3"],
 "qjs": lambda v: [str(P/"build/qjs"/v/"qjs"), str(H/"qjs_work.js")],
 "awk": lambda v: [str(P/"build/awk"/v/"awk"), "-f", str(H/"awk_work.awk"), str(P/"awk_input.txt")],
}
n = int(sys.argv[1]) if len(sys.argv) > 1 else 5
res = {}
for prog, f in cmds.items():
    t = {v: [] for v in V}
    for i in range(n):
        for v in V[i % 3:] + V[:i % 3]:
            start = time.perf_counter()
            run = subprocess.run(["taskset", "-c", "7"] + f(v), capture_output=True)
            elapsed = time.perf_counter() - start
            if run.returncode != 0:
                sys.stderr.buffer.write(run.stderr or run.stdout or b"")
                sys.exit(f"time_small: {prog} {v} exited {run.returncode}; not writing times-small.json")
            t[v].append(elapsed)
    res[prog] = {v: statistics.median(x) for v, x in t.items()}
    print(prog, {v: round(x, 3) for v, x in res[prog].items()}, "own/O0 %.2f own/O2 %.2f" % (res[prog]["own-O1"]/res[prog]["llvm-O0"], res[prog]["own-O1"]/res[prog]["llvm-O2"]))
json.dump(res, open(P / "times-small.json", "w"))
