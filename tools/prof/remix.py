#!/usr/bin/env python3
"""Recompute the JSON summaries from existing callgrind files.
Usage: remix.py PROGRAM   (uses $PROF_DIR/{build,cg}/PROGRAM; PROF_DIR defaults to /workspace/backend-notes/profile)"""
import json, os, subprocess, sys, concurrent.futures as cf
from pathlib import Path
P = Path(os.environ.get("PROF_DIR", "/workspace/backend-notes/profile"))
HERE = Path(__file__).resolve().parent
EXE = {"lua": "lua", "sqlite": "sqlite3", "doom": "doom", "qjs": "qjs", "zlib": "zbench", "awk": "awk"}

def one(prog, cg):
    wl, variant = cg.name[:-3].rsplit(".", 1)
    exe = P / "build" / prog / variant / EXE[prog]
    m = subprocess.run([sys.executable, str(HERE / "cgmix.py"), "mix", str(cg), str(exe)], capture_output=True, text=True)
    js = json.loads(m.stdout)
    js.update(workload=wl, variant=variant)
    (cg.with_suffix(".json")).write_text(json.dumps(js))
    return cg.name

prog = sys.argv[1]
cgs = sorted((P / "cg" / prog).glob("*.cg"))
with cf.ThreadPoolExecutor(2) as pool:
    for n in pool.map(lambda c: one(prog, c), cgs):
        print(n)
