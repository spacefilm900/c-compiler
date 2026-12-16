#!/usr/bin/env python3
"""Dynamic counts of LLVM IR instructions, from a callgrind profile (M41).

How often each IR instruction ran says what work a front end asked for,
whatever back end then translates it. This tool gets those counts with
LLVM tools used as black boxes:

  build  PROGRAM_DIR   for every module in PROGRAM_DIR/ll (hcc's IR) and
                       PROGRAM_DIR/clang-ll (Clang's -O0 IR), as written by
                       build_prog.py with PROF_VARIANTS including clang-O0,
                       run 'opt -passes=debugify' (which gives every IR
                       instruction its own source line), compile the result
                       with 'clang -O0' and link PROGRAM_DIR/llvm-O0-dbg/EXE
                       and PROGRAM_DIR/clang-O0-dbg/EXE (-no-pie). Debug
                       information does not change -O0 code generation.
  count CG EXE DBG_DIR run after run_cg.py on one of those executables:
                       maps each executed machine instruction to its IR line
                       (objdump --dwarf=decodedline), takes each IR basic
                       block's execution count as the largest execution count
                       of any machine instruction attributed to it, and writes
                       JSON with the dynamic count of every IR instruction
                       class (CLASSES below) and per function. const_arith is
                       an arithmetic, cast or compare instruction whose
                       operands are all constants or other const_arith
                       results: work a front end could have folded;
                       const_arith_narrow is the part with a result narrower
                       than 64 bits (the own back end stores those narrow and
                       reloads them wide at -O0).

Usage:
  ir_dyn.py build PROGRAM_DIR EXE_NAME [--jobs N] [--libs="-lm -ldl"]
  ir_dyn.py count CG_OUT EXE DBG_LL_DIR > out.json
  ir_dyn.py --self-test
Env: CLANG, OPT (default clang, opt).
"""
from __future__ import annotations

import argparse
import concurrent.futures as cf
import json
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from cgmix import parse_cg  # noqa: E402

CLANG = os.environ.get("CLANG", "clang")
OPT = os.environ.get("OPT", "opt")

CLASSES = ["alloca", "load", "store", "gep_zero", "gep", "call", "br_uncond", "br_cond", "switch", "phi",
           "cmp", "cast", "const_arith", "const_arith_narrow", "arith", "select", "ret", "other"]

DBG = re.compile(r", !dbg !(\d+)")
LOC = re.compile(r"^!(\d+) = !DILocation\(line: (\d+)")
DEFINE = re.compile(r"^define .*@(\"[^\"]+\"|[\w.$]+)\(")
LABEL = re.compile(r"^([\w.$-]+|\d+):")
RESULT = re.compile(r"^\s+(%[\w.$-]+) = ")
OPERAND = re.compile(r"%[\w.$-]+")
INSN = re.compile(r"^\s+(?:%[\w.$-]+ = )?(\w+)")
CONST = r"(?:-?\d+|true|false|null|undef|poison)"
BINOPS = {"add", "sub", "mul", "sdiv", "udiv", "srem", "urem", "shl", "lshr", "ashr", "and", "or", "xor",
          "fadd", "fsub", "fmul", "fdiv", "frem", "fneg"}
CASTS = {"sext", "zext", "trunc", "bitcast", "ptrtoint", "inttoptr", "fpext", "fptrunc", "sitofp",
         "uitofp", "fptosi", "fptoui", "addrspacecast"}


def _split_top(s: str) -> list[str]:
    """Split s on the commas that are outside (), [], {} and <>."""
    parts, depth, cur = [], 0, ""
    for ch in s:
        if ch in "([{<":
            depth += 1
        elif ch in ")]}>":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += ch
    return [p.strip() for p in parts + [cur]]


def gep_indices(text: str) -> list[str]:
    """The index operands of a getelementptr instruction: the operands after
    the source element type and the base pointer. Splitting at top-level
    commas keeps the fields of a literal struct type ({ i64, i64 }) or of an
    array type out of the indices."""
    body = text.split(", !dbg")[0].strip()
    rest = body[body.find("getelementptr") + len("getelementptr"):]
    parts = _split_top(rest)
    idx = []
    for p in parts[2:]:
        toks = p.split()
        idx.append(toks[-1] if toks else "")
    return idx


def classify(text: str) -> str:
    m = INSN.match(text)
    op = m.group(1) if m else ""
    if op in ("alloca", "load", "store", "phi", "switch", "select", "ret", "call"):
        return op
    if op == "br":
        return "br_cond" if text.strip().startswith("br i1") else "br_uncond"
    if op == "getelementptr":
        # Every index operand, including %values and constant expressions, so
        # that a variable index after a constant 0 is not taken for zero.
        idx = gep_indices(text)
        return "gep_zero" if idx and all(x == "0" for x in idx) else "gep"
    if op in ("icmp", "fcmp"):
        return "cmp"
    if op in CASTS:
        return "cast"
    if op in BINOPS:
        body = text.split(", !dbg")[0]
        ops = re.findall(r"(?:i\d+|float|double|x86_fp80|fp128) (" + CONST + r"|%[\w.$-]+), (" + CONST + r"|%[\w.$-]+)$", body)
        if ops and not ops[0][0].startswith("%") and not ops[0][1].startswith("%"):
            return "const_arith"
        return "arith"
    return "other"


def result_bits(text: str) -> int:
    """Width in bits of an integer arithmetic, cast or compare result (64 if
    it is not a narrow integer)."""
    body = text.split(" = ", 1)[1]
    if re.match(r"\s*[if]cmp ", body):
        return 1
    m = re.search(r" to i(\d+)", body) or re.match(r"\s*\w+(?: (?:nuw|nsw|exact|disjoint))* i(\d+) ", body)
    return int(m.group(1)) if m else 64


def parse_module(path: Path):
    """{line: (function, block, class)} for one debugified module."""
    text = path.read_text(errors="replace").splitlines()
    locs = {}
    for ln in text:
        m = LOC.match(ln)
        if m:
            locs[m.group(1)] = int(m.group(2))
    out = {}
    fn = block = None
    consts: set[str] = set()  # values computed only from constants (per function)
    for ln in text:
        m = DEFINE.match(ln)
        if m:
            fn, block = m.group(1).strip('"'), "entry"
            consts = set()
            continue
        if ln.startswith("}"):
            fn = None
            continue
        if fn is None:
            continue
        m = LABEL.match(ln)
        if m:
            block = m.group(1)
            continue
        d = DBG.search(ln)
        # Skip debug records (#dbg_*, LLVM 19) and debug intrinsic calls
        # (call void @llvm.dbg.*, LLVM 18 and older): they can carry the
        # location of the instruction they describe.
        if (d and d.group(1) in locs and not ln.lstrip().startswith("#dbg")
                and "@llvm.dbg." not in ln):
            cls = classify(ln)
            res = RESULT.match(ln)
            if cls in ("arith", "cast", "cmp", "const_arith") and res:
                used = [x for x in OPERAND.findall(ln.split(" = ", 1)[1].split(", !dbg")[0])]
                if all(x in consts for x in used):
                    cls = "const_arith_narrow" if result_bits(ln) < 64 else "const_arith"
                    consts.add(res.group(1))
            out[locs[d.group(1)]] = (fn, block, cls)
    return out


def line_table(exe: str):
    """{address: (file basename, line)} from the DWARF line table."""
    r = subprocess.run(["objdump", "--dwarf=decodedline", exe], capture_output=True, text=True, check=True)
    table = {}
    for ln in r.stdout.splitlines():
        f = ln.split()
        if len(f) >= 3 and f[0].endswith(".ll") and f[1].isdigit() and f[2].startswith("0x"):
            table[int(f[2], 16)] = (Path(f[0]).name, int(f[1]))
    return table


def count(cg: str, exe: str, dbg_dir: str) -> dict:
    ins, _, other = parse_cg(cg, exe)
    starts = sorted(line_table(exe).items())
    modules = {p.name: parse_module(p) for p in Path(dbg_dir).glob("*.ll")}
    # Address ranges: a line-table row covers addresses up to the next row.
    block_count = defaultdict(int)
    addrs = sorted(ins)
    j = 0
    for k, (a0, (fname, line)) in enumerate(starts):
        a1 = starts[k + 1][0] if k + 1 < len(starts) else a0 + 64
        while j < len(addrs) and addrs[j] < a0:
            j += 1
        jj = j
        mx = 0
        while jj < len(addrs) and addrs[jj] < a1:
            mx = max(mx, ins[addrs[jj]][0])
            jj += 1
        info = modules.get(fname, {}).get(line)
        if info and mx:
            key = (fname, info[0], info[1])
            block_count[key] = max(block_count[key], mx)
    tot = defaultdict(int)
    per_fn = defaultdict(lambda: defaultdict(int))
    for fname, mod in modules.items():
        for line, (fn, block, cls) in mod.items():
            c = block_count.get((fname, fn, block), 0)
            if c:
                tot[cls] += c
                per_fn[fn][cls] += c
                per_fn[fn]["_all"] += c
    exe_ir = sum(v[0] for v in ins.values())
    hot = sorted(per_fn.items(), key=lambda kv: -kv[1]["_all"])[:40]
    return {"ir_executed": sum(tot.values()), "machine_ir": exe_ir, "other_ir": other,
            "classes": {c: tot.get(c, 0) for c in CLASSES},
            "top": [{"fn": fn, **dict(d)} for fn, d in hot]}


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode:
        raise SystemExit(f"FAILED: {' '.join(map(str, cmd))}\n{r.stderr[-1500:]}")


def build(prog_dir: Path, exe: str, jobs: int, libs: list[str]) -> None:
    for src, variant in (("ll", "llvm-O0-dbg"), ("clang-ll", "clang-O0-dbg")):
        d = prog_dir / variant
        (d / "ll").mkdir(parents=True, exist_ok=True)
        mods = sorted((prog_dir / src).glob("*.ll"))
        if not mods:
            raise SystemExit(f"no modules in {prog_dir / src}")

        def one(m: Path) -> str:
            dbg = d / "ll" / m.name
            # Run opt from the module's directory with a bare file name so
            # the DIFile name (and the line table's file name) is the base name.
            sh([OPT, "-passes=debugify", "-S", m.name, "-o", str(dbg)], cwd=m.parent)
            sh([CLANG, "-O0", "-w", "-c", str(dbg), "-o", str(d / (m.stem + ".o"))])
            return str(d / (m.stem + ".o"))

        with cf.ThreadPoolExecutor(jobs) as pool:
            objs = list(pool.map(one, mods))
        sh([CLANG, "-no-pie", "-o", str(d / exe), *objs, *libs])
        print("built", d / exe)


def self_test() -> int:
    cases = {
        "  %t68 = add i32 0, 7, !dbg !5": "const_arith",
        "  %t82 = add i32 %t81, 8, !dbg !5": "arith",
        "  %t2 = getelementptr inbounds i8, ptr %t1, i64 0, !dbg !5": "gep_zero",
        "  %t2 = getelementptr inbounds %struct.S, ptr %t1, i32 0, i32 8, !dbg !5": "gep",
        "  %t3 = getelementptr inbounds [4 x i32], ptr %p, i64 0, i64 %i, !dbg !5": "gep",
        "  %t4 = getelementptr inbounds [4 x i32], ptr %p, i64 0, i64 0, !dbg !5": "gep_zero",
        "  %t5 = getelementptr i32, ptr %p, i64 0, !dbg !5": "gep_zero",
        "  %t6 = getelementptr inbounds { i64, i64 }, ptr %p, i32 0, i32 0, !dbg !5": "gep_zero",
        "  %t7 = getelementptr inbounds { i64, i64 }, ptr %p, i32 0, i32 1, !dbg !5": "gep",
        "  %t8 = getelementptr inbounds [4 x [2 x i32]], ptr %p, i64 0, i64 0, i64 %i, !dbg !5": "gep",
        "  br i1 %c, label %a, label %b, !dbg !5": "br_cond",
        "  br label %a, !dbg !5": "br_uncond",
        "  %x = load i32, ptr %p, align 4, !dbg !5": "load",
        "  store i32 1, ptr %p, align 4, !dbg !5": "store",
        "  %y = sext i32 %x to i64, !dbg !5": "cast",
        "  %z = icmp eq i32 %x, 0, !dbg !5": "cmp",
        "  %w = phi i1 [ %a, %b ], [ false, %c ], !dbg !5": "phi",
        "  %v1 = alloca ptr, align 8, !dbg !5": "alloca",
    }
    bad = [(t, classify(t), w) for t, w in cases.items() if classify(t) != w]
    for b in bad:
        print("BAD", b)
    if not bad:
        print("ir_dyn self-test: ok")
    return 1 if bad else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--self-test", action="store_true")
    sub = ap.add_subparsers(dest="cmd")
    b = sub.add_parser("build")
    b.add_argument("prog_dir", type=Path)
    b.add_argument("exe")
    b.add_argument("--jobs", type=int, default=4)
    b.add_argument("--libs", default="-lm -lpthread -ldl", help="link flags, one string (default %(default)s)")
    c = sub.add_parser("count")
    c.add_argument("cg")
    c.add_argument("exe")
    c.add_argument("dbg_dir")
    a = ap.parse_args()
    if a.self_test:
        return self_test()
    if a.cmd == "build":
        build(a.prog_dir.resolve(), a.exe, a.jobs, a.libs.split())
    elif a.cmd == "count":
        json.dump(count(a.cg, str(Path(a.exe).resolve()), a.dbg_dir), sys.stdout)
    else:
        ap.print_help()
    return 0


if __name__ == "__main__":
    sys.exit(main())
