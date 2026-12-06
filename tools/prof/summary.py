#!/usr/bin/env python3
"""Cross-program summary of where own-O1 spends instructions.
Usage: summary.py   (reads /workspace/backend-notes/profile/cg/*/*.json)"""
import json
import os
from collections import defaultdict
from pathlib import Path
P = Path(os.environ.get("PROF_DIR", "/workspace/backend-notes/profile")) / "cg"
V = ["own-O1", "llvm-O0", "llvm-O2"]


def agg(prog):
    tot = {v: defaultdict(float) for v in V}
    for f in P.joinpath(prog).glob("*.json"):
        d = json.load(open(f))
        v = d["variant"]
        t = tot[v]
        for k in ("exe_ir", "other_ir", "cond_branches", "cond_mispred", "ind_branches"):
            t[k] += d[k]
        for k, x in d["mix"].items():
            t["mix:" + k] += x
        for k, x in d["patterns"].items():
            t["pat:" + k] += x
    return tot


def cats(t):
    m = lambda k: t.get("mix:" + k, 0)
    p = lambda k: t.get("pat:" + k, 0)
    stack = m("load_stack") + m("store_stack")
    return {
        "A scratch-register shuffles (mov to/from rax/rcx...)": p("mov_to_scratch") + p("mov_from_scratch"),
        "B spilled-phi slot-to-slot copies": 2 * p("stack_copy_pair"),
        "C other stack loads/stores (spills, locals)": stack - 2 * p("stack_copy_pair") - m("ret") - m("call") - m("push") - m("pop"),
        "D switch as compare chain": p("switch_chain_insns"),
        "E unfused immediates (mov $n,%rcx then use)": p("imm_via_register"),
        "F extra jumps (unconditional jmp)": m("jmp"),
        "G prologue+epilogue+call/ret": p("prologue_insns") + p("epilogue_insns") + m("call") + m("ret"),
        "H i1/bool materialise (setcc, test $1)": m("setcc") + p("bool_test_branch") + p("const_bool_branch"),
        "I libc instrs (memcpy/memset calls)": t["other_ir"],
    }


def main():
    out = []
    for prog in ["lua", "sqlite", "doom", "qjs", "zlib", "awk"]:
        if not P.joinpath(prog).exists():
            continue
        t = agg(prog)
        if not t["own-O1"]["exe_ir"]:
            continue
        own, o2, o0 = t["own-O1"], t["llvm-O2"], t["llvm-O0"]
        out.append(f"#### {prog}")
        out.append(f"own-O1 {own['exe_ir']/1e9:.2f}G, O0 {o0['exe_ir']/1e9:.2f}G, O2 {o2['exe_ir']/1e9:.2f}G program instrs; libc own {own['other_ir']/1e9:.2f}G O2 {o2['other_ir']/1e9:.2f}G; "
                   f"calls+ind branches own {own['ind_branches']/1e6:.0f}M O2 {o2['ind_branches']/1e6:.0f}M; cond branches own {own['cond_branches']/1e9:.2f}G O2 {o2['cond_branches']/1e9:.2f}G")
        out.append("")
        out.append("| category | own-O1 instrs | % of own total | llvm-O2 instrs | % of O2 total |")
        out.append("|---|---:|---:|---:|---:|")
        co, c2 = cats(own), cats(o2)
        ownT = own["exe_ir"] + own["other_ir"]
        o2T = o2["exe_ir"] + o2["other_ir"]
        for k in co:
            out.append(f"| {k} | {co[k]/1e9:.2f}G | {co[k]/ownT*100:.1f}% | {c2[k]/1e9:.2f}G | {c2[k]/o2T*100:.1f}% |")
        hl = lambda t: (t.get("mix:load_mem", 0), t.get("mix:store_mem", 0))
        (ol, os_), (ql, qs) = hl(own), hl(o2)
        out.append(f"Heap (non-stack) loads/stores: own {ol/1e9:.2f}G/{os_/1e9:.2f}G, O2 {ql/1e9:.2f}G/{qs/1e9:.2f}G (own/O2 = {ol/max(ql,1):.2f}x / {os_/max(qs,1):.2f}x); tail-call jumps own {own.get('pat:tailcall_jmp',0)/1e6:.1f}M O2 {o2.get('pat:tailcall_jmp',0)/1e6:.1f}M; indirect jumps own {own.get('mix:jmp_indirect',0)/1e6:.1f}M O2 {o2.get('mix:jmp_indirect',0)/1e6:.1f}M")
        out.append("")
    print("\n".join(out))


main()
