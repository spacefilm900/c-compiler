#!/usr/bin/env python3
"""Loss-category table of own -O1 for one or two callgrind result sets (M17).

  loss_table.py NEW_DIR [OLD_DIR]      each DIR holds cg/PROGRAM/*.json (run_cg.py output)
  loss_table.py --candidates DIR       % of instructions each of M19-M22 could remove

Categories are the A-H and M rows of the profile report, as a percentage
of the program's total executed instructions (program code plus libc):
  A  mov to/from the scratch registers rax/rcx/rdx
  B+C stack loads/stores (slot-to-slot copies counted twice, then the rest
     of the stack traffic)
  D  switch lowered as a compare chain
  E  constants put in a register before use
  F  unconditional jmp + jcc-over-jmp
  G  prologue, epilogue, call, ret
  H  booleans: setcc, `test $1` branches, constant-bool branches
  M  libc instructions above what llvm-O2 spends (memcpy/memmove/memset
     calls for small copies)
Also prints own-O1 / llvm-O2 and own-O1 / llvm-O0 instruction ratios.
"""
from __future__ import annotations
import json, sys
from collections import defaultdict
from pathlib import Path

PROGRAMS = ["lua", "sqlite", "doom", "qjs", "zlib", "awk"]
VARIANTS = ["own-O1", "llvm-O0", "llvm-O2"]


def totals(cg_root: Path, prog: str) -> dict | None:
    d = cg_root / "cg" / prog
    if not d.exists():
        return None
    tot = {v: defaultdict(float) for v in VARIANTS}
    for f in d.glob("*.json"):
        js = json.loads(f.read_text())
        t = tot[js["variant"]]
        for k in ("exe_ir", "other_ir", "cond_branches", "ind_branches"):
            t[k] += js[k]
        for k, x in js["mix"].items():
            t["mix:" + k] += x
        for k, x in js["patterns"].items():
            t["pat:" + k] += x
    return tot if tot["own-O1"]["exe_ir"] else None


def categories(t, o2) -> dict:
    p = lambda k: t.get("pat:" + k, 0)
    m = lambda k: t.get("mix:" + k, 0)
    stack = m("load_stack") + m("store_stack")
    return {
        "A": p("mov_to_scratch") + p("mov_from_scratch"),
        "B+C": stack - m("ret") - m("call") - m("push") - m("pop"),
        "D": p("switch_chain_insns"),
        "E": p("imm_via_register"),
        "F": m("jmp") + p("jcc_over_jmp"),
        "G": p("prologue_insns") + p("epilogue_insns") + m("call") + m("ret"),
        "H": m("setcc") + p("bool_test_branch") + p("const_bool_branch"),
        "M": max(0.0, t["other_ir"] - o2["other_ir"]),
    }


def row(root: Path):
    out = {}
    for prog in PROGRAMS:
        t = totals(root, prog)
        if t is None:
            continue
        own, o2, o0 = t["own-O1"], t["llvm-O2"], t["llvm-O0"]
        total = own["exe_ir"] + own["other_ir"]
        cats = {k: 100 * v / total for k, v in categories(own, o2).items()}
        o2cats = {k: 100 * v / (o2["exe_ir"] + o2["other_ir"]) for k, v in categories(o2, o2).items()}
        out[prog] = dict(cats=cats, o2cats=o2cats, own=own["exe_ir"], o0=o0["exe_ir"], o2=o2["exe_ir"],
                         own_total=total, o2_total=o2["exe_ir"] + o2["other_ir"])
    return out


def candidates(root: Path) -> dict:
    """Instructions each planned step could remove, % of own-O1's total.

    M19 loops/branches/bool chains: backward jmp + jcc-over-jmp + setcc..test
        chains + the mov/test/jcc of constant-bool branches
    M20 inlining: prologue/epilogue/call/ret instructions times the share of
        calls llvm-O2 does not make
    M21 hot-loop registers: stack loads/stores above llvm-O2's count
    M22 leftover copies/constants: reg-reg moves above llvm-O2's count plus
        constants put in a register before use
    """
    out = {}
    for prog in PROGRAMS:
        t = totals(root, prog)
        if t is None:
            continue
        own, o2 = t["own-O1"], t["llvm-O2"]
        total = own["exe_ir"] + own["other_ir"]
        pc = lambda k: own.get("pat:" + k, 0)
        mx = lambda t_, k: t_.get("mix:" + k, 0)
        calls_o, calls_2 = pc("calls_made"), o2.get("pat:calls_made", 0)
        share = max(0.0, 1 - calls_2 / calls_o) if calls_o else 0.0
        g = pc("prologue_insns") + pc("epilogue_insns") + mx(own, "call") + mx(own, "ret")
        stack = lambda t_: mx(t_, "load_stack") + mx(t_, "store_stack") - mx(t_, "ret") - mx(t_, "call") - mx(t_, "push") - mx(t_, "pop")
        out[prog] = {
            "M19": pc("jmp_backward") + pc("jcc_over_jmp") + pc("bool_chain_insns") + pc("const_bool_branch_insns"),
            "M20": g * share,
            "M21": max(0, stack(own) - stack(o2)),
            "M22": max(0, mx(own, "mov_rr") - mx(o2, "mov_rr")) + pc("imm_via_register"),
        }
        out[prog] = {k: 100 * v / total for k, v in out[prog].items()}
    return out


def main() -> int:
    if len(sys.argv) > 1 and sys.argv[1] == "--candidates":
        c = candidates(Path(sys.argv[2]))
        print("| Step | " + " | ".join(c) + " |")
        print("|---|" + "---:|" * len(c))
        for k in ("M19", "M20", "M21", "M22"):
            print(f"| {k} | " + " | ".join(f"{c[p][k]:.1f}" for p in c) + " |")
        return 0
    new = row(Path(sys.argv[1]))
    old = row(Path(sys.argv[2])) if len(sys.argv) > 2 else {}
    progs = [p for p in PROGRAMS if p in new]
    print("Absolute (billions of executed instructions; old in brackets)\n")
    print("| Loss | " + " | ".join(progs) + " |")
    print("|---|" + "---:|" * len(progs) + "")
    for k in ("A", "B+C", "D", "E", "F", "G", "H", "M"):
        cells = []
        for p in progs:
            n = new[p]["cats"][k] * new[p]["own_total"] / 100 / 1e9
            o = old.get(p)
            cells.append(f"{n:.2f}" + (f" ({o['cats'][k] * o['own_total'] / 100 / 1e9:.2f})" if o else ""))
        print(f"| {k} | " + " | ".join(cells) + " |")
    print()
    print("| Loss (% of own-O1 instructions) | " + " | ".join(progs) + " | llvm-O2 (range) |")
    print("|---|" + "---:|" * len(progs) + "---|")
    for k in ("A", "B+C", "D", "E", "F", "G", "H", "M"):
        cells = []
        for p in progs:
            n = new[p]["cats"][k]
            o = old.get(p, {}).get("cats", {}).get(k)
            cells.append(f"{n:.1f}" + (f" (was {o:.1f})" if o is not None else ""))
        lo = min(new[p]["o2cats"][k] for p in progs)
        hi = max(new[p]["o2cats"][k] for p in progs)
        print(f"| {k} | " + " | ".join(cells) + f" | {lo:.1f}-{hi:.1f} |")
    print()
    print("| Program | own-O1 instrs (G) | / llvm-O2 | / llvm-O0 |" + (" was / llvm-O2 |" if old else ""))
    print("|---|---:|---:|---:|" + ("---:|" if old else ""))
    for p in progs:
        n = new[p]
        line = f"| {p} | {n['own'] / 1e9:.2f} | {n['own'] / n['o2']:.2f}x | {n['own'] / n['o0']:.2f}x |"
        if p in old:
            line += f" {old[p]['own'] / old[p]['o2']:.2f}x |"
        print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
