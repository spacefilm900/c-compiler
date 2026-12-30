#!/usr/bin/env python3
"""Build one big program several ways for profiling (profile-m14 helper).

  own-O1   hcc --backend=hcc -O1 (-c for the object, -S for the listing)
  llvm-O0  hcc IR, then clang -O0
  llvm-O2  hcc IR, then clang -O2
  own-O0   hcc --backend=hcc -O0 (-c and -S), added for the M41 -O0 profile
  clang-O0 Clang compiles the C sources at -O0 (-c and -S, plus Clang's own
           -O0 IR in clang-ll/ for comparison with hcc's IR in ll/)

The default is the first three (PROF_VARIANTS chooses others). The own and
llvm builds start from the same hcc front end, so any difference between
them is the back end; clang-O0 also has Clang's front end. Executables are linked with -no-pie so addresses in objdump and in
callgrind output are the same. Listings (.s) are kept beside the objects.

Usage: build_prog.py PROGRAM OUTDIR [--jobs N]
PROGRAM is one of lua sqlite doom qjs zlib awk.
Env: CC_UNDER_TEST (default build/hcc), CLANG.
"""
from __future__ import annotations
import argparse, concurrent.futures as cf, os, shutil, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HCC = os.environ.get("CC_UNDER_TEST", str(ROOT / "build" / "hcc"))
CLANG = os.environ.get("CLANG", "clang")
EXT = ROOT / "tests" / "external"
sys.path.insert(0, str(ROOT / "harness"))


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode:
        raise SystemExit(f"FAILED: {' '.join(map(str, cmd))}\n{r.stderr[-1500:]}")
    return r


def spec(name: str) -> dict:
    if name == "lua":
        import run_lua
        files = [f for f in run_lua.config_files("release") if f.stem != "luac"]
        return dict(files=files, flags=run_lua.config_flags("release"), exe="lua",
                    libs=list(run_lua.LIBS), std="gnu11")
    if name == "sqlite":
        import run_sqlite
        return dict(files=[run_sqlite.SRC / n for n in run_sqlite.SOURCES], flags=run_sqlite.flags(),
                    exe="sqlite3", libs=list(run_sqlite.LIBS), std="gnu11")
    if name == "doom":
        import run_doom
        return dict(files=run_doom.sources(), flags=list(run_doom.DEFINES) + ["-I", str(run_doom.SRC)],
                    exe="doom", libs=["-lm"], std="gnu11")
    if name == "qjs":
        src = EXT / "quickjs" / "quickjs-2026-06-04"
        units = ["quickjs", "dtoa", "libregexp", "libunicode", "cutils", "quickjs-libc", "qjs"]
        return dict(files=[src / f"{u}.c" for u in units] + ["REPL"], src=src,
                    flags=["-D_GNU_SOURCE", '-DCONFIG_VERSION="2026-06-04"', "-I", str(src)],
                    exe="qjs", libs=["-lm", "-lpthread", "-ldl", "-rdynamic"], std="gnu11")
    if name == "zlib":
        src = EXT / "zlib" / "zlib-1.3.1"
        units = "adler32 compress crc32 deflate infback inffast inflate inftrees trees uncompr zutil".split()
        return dict(files=[src / f"{u}.c" for u in units] + [ROOT / "tools" / "prof" / "zbench.c"],
                    flags=["-I", str(src), "-D_LARGEFILE64_SOURCE=1"], exe="zbench", libs=[], std="gnu11")
    if name == "awk":
        src = EXT / "onetrueawk"
        if not (src / "awkgram.tab.c").exists():
            sh(["bison", "-d", "awkgram.y"], cwd=src)
        if not (src / "proctab.c").exists():
            sh(["cc", "-g", "maketab.c", "-o", "maketab"], cwd=src)
            (src / "proctab.c").write_text(sh([str(src / "maketab"), "awkgram.tab.h"], cwd=src).stdout)
        units = "awkgram.tab b main parse proctab tran lib run lex".split()
        return dict(files=[src / f"{u}.c" for u in units], flags=["-D_DEFAULT_SOURCE", "-I", str(src)],
                    exe="awk", libs=["-lm"], std="c11")
    raise SystemExit(f"unknown program {name}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("program")
    ap.add_argument("out")
    ap.add_argument("--jobs", type=int, default=4)
    a = ap.parse_args()
    sp = spec(a.program)
    out = Path(a.out).resolve()
    shutil.rmtree(out, ignore_errors=True)
    (out / "ll").mkdir(parents=True)
    files = list(sp["files"])
    if "REPL" in files:  # QuickJS embeds repl.js as bytecode made by qjsc
        src = sp["src"]
        qs = ["quickjs", "dtoa", "libregexp", "libunicode", "cutils", "quickjs-libc", "qjsc"]
        objs = []
        for u in qs:
            o = out / f"qjsc_{u}.o"
            sh([CLANG, "-O1", "-w", "-std=gnu11", *sp["flags"], "-c", str(src / f"{u}.c"), "-o", str(o)])
            objs.append(str(o))
        sh([CLANG, "-o", str(out / "qjsc"), *objs, "-lm", "-lpthread", "-ldl"])
        sh([str(out / "qjsc"), "-s", "-c", "-o", str(out / "repl.c"), "-m", "repl.js"], cwd=src)
        files[files.index("REPL")] = out / "repl.c"
    variants = os.environ.get("PROF_VARIANTS", "own-O1 llvm-O0 llvm-O2").split()
    known = {"own-O0", "own-O1", "llvm-O0", "llvm-O2", "clang-O0"}
    unknown = [v for v in variants if v not in known]
    if unknown:
        raise SystemExit(f"unknown variant(s) {' '.join(unknown)}; choose from {' '.join(sorted(known))}")
    for v in variants:
        (out / v).mkdir()
    if "clang-O0" in variants:
        (out / "clang-ll").mkdir()

    def one(src: Path):
        stem = src.stem
        ll = out / "ll" / f"{stem}.ll"
        std = sp["std"]
        sh([HCC, "--dump-ir", f"-std={std}", *sp["flags"], str(src), "-o", str(ll)])
        for lvl in ("O0", "O1"):
            if f"own-{lvl}" in variants:
                d = out / f"own-{lvl}"
                sh([HCC, f"-std={std}", "--backend=hcc", f"-{lvl}", *sp["flags"], "-S", str(src), "-o", str(d / f"{stem}.s")])
                sh([HCC, f"-std={std}", "--backend=hcc", f"-{lvl}", *sp["flags"], "-c", str(src), "-o", str(d / f"{stem}.o")])
        if "clang-O0" in variants:
            d = out / "clang-O0"
            base = [CLANG, "-O0", "-w", f"-std={std}", *sp["flags"]]
            sh([*base, "-c", str(src), "-o", str(d / f"{stem}.o")])
            sh([*base, "-S", str(src), "-o", str(d / f"{stem}.s")])
            sh([*base, "-S", "-emit-llvm", str(src), "-o", str(out / "clang-ll" / f"{stem}.ll")])
        for o in [x[5:] for x in variants if x.startswith("llvm-")]:
            sh([CLANG, f"-{o}", "-w", "-c", str(ll), "-o", str(out / f"llvm-{o}" / f"{stem}.o")])
            sh([CLANG, f"-{o}", "-w", "-S", str(ll), "-o", str(out / f"llvm-{o}" / f"{stem}.s")])
        return stem

    with cf.ThreadPoolExecutor(a.jobs) as pool:
        stems = list(pool.map(one, files))
    for v in variants:
        sh([CLANG, "-no-pie", "-o", str(out / v / sp["exe"]), *[str(out / v / f"{s}.o") for s in stems], *sp["libs"]])
    print("built", out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
