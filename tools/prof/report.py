#!/usr/bin/env python3
"""Summarise the callgrind JSON files of one program as markdown.
Usage: report.py PROGRAM [WORKLOAD]  (reads /workspace/backend-notes/profile/cg/PROGRAM)"""
import json, sys
import os
from pathlib import Path
P = Path(os.environ.get("PROF_DIR", "/workspace/backend-notes/profile")) / "cg"
V = ["own-O1", "llvm-O0", "llvm-O2"]
CLASSES = ["mov_rr", "mov_imm", "load_stack", "store_stack", "load_mem", "store_mem", "lea", "alu", "cmp", "setcc", "jcc", "jmp", "call", "ret", "push", "pop"]
PATS = ["mov_to_scratch", "mov_from_scratch", "mov_scratch_scratch", "mov_no_scratch", "mov_rr_scratch", "mov_rr_other", "mov_same_reg(ext)", "stack_copy_pair", "bool_test_branch", "const_bool_branch", "cmp_jcc_adjacent", "jmp_to_next", "jcc_over_jmp", "imm_via_register", "switch_chain_insns", "rep_string_ops", "tailcall_jmp", "prologue_insns", "epilogue_insns", "calls_made"]


def load(prog, wl):
    return {v: json.load(open(P / prog / f"{wl}.{v}.json")) for v in V if (P / prog / f"{wl}.{v}.json").exists()}


def fmt(n):
    return f"{n/1e6:,.0f}M" if n < 1e9 else f"{n/1e9:,.2f}G"


def report(prog, wl):
    d = load(prog, wl)
    out = [f"### {prog} / {wl}", ""]
    out.append("| | " + " | ".join(d) + " |")
    out.append("|---|" + "---:|" * len(d))
    out.append("| instructions in program code | " + " | ".join(fmt(x["exe_ir"]) for x in d.values()) + " |")
    out.append("| instructions in libc/libm | " + " | ".join(fmt(x["other_ir"]) for x in d.values()) + " |")
    o2 = d.get("llvm-O2")
    if o2:
        out.append("| program-code instr vs llvm-O2 | " + " | ".join(f"{x['exe_ir']/o2['exe_ir']:.2f}x" for x in d.values()) + " |")
    out.append("| cond. branches / mispredicted (sim) | " + " | ".join(f"{fmt(x['cond_branches'])} / {x['cond_mispred']/max(1,x['cond_branches'])*100:.1f}%" for x in d.values()) + " |")
    out.append("| indirect jumps+calls | " + " | ".join(fmt(x["ind_branches"]) for x in d.values()) + " |")
    out.append("")
    out.append("Dynamic instruction mix (% of program-code instructions):")
    out.append("")
    out.append("| class | " + " | ".join(d) + " |")
    out.append("|---|" + "---:|" * len(d))
    for c in CLASSES:
        out.append(f"| {c} | " + " | ".join(f"{x['mix'].get(c,0)/x['exe_ir']*100:.1f}%" for x in d.values()) + " |")
    out.append("")
    out.append("Wasteful shapes (% of program-code instructions; prologue/epilogue/calls in absolute counts):")
    out.append("")
    out.append("| shape | " + " | ".join(d) + " |")
    out.append("|---|" + "---:|" * len(d))
    for c in PATS:
        if c in ("prologue_insns", "epilogue_insns", "calls_made", "rep_string_ops"):
            out.append(f"| {c} | " + " | ".join(fmt(x['patterns'].get(c, 0)) for x in d.values()) + " |")
        else:
            out.append(f"| {c} | " + " | ".join(f"{x['patterns'].get(c,0)/x['exe_ir']*100:.1f}%" for x in d.values()) + " |")
    out.append("")
    own = d["own-O1"]
    out.append("Hottest functions (own-O1 self instructions; others by same name):")
    out.append("")
    out.append("| function | own-O1 | llvm-O0 | llvm-O2 | own/O2 | own share |")
    out.append("|---|---:|---:|---:|---:|---:|")
    for t in own["top"][:14]:
        f = t["fn"]
        o0v = d.get("llvm-O0", {}).get("fn_ir", {}).get(f, 0)
        o2v = d.get("llvm-O2", {}).get("fn_ir", {}).get(f, 0)
        out.append(f"| {f} | {fmt(t['_ir'])} | {fmt(o0v)} | {fmt(o2v)} | {(t['_ir']/o2v if o2v else float('nan')):.1f}x | {t['_ir']/own['exe_ir']*100:.1f}% |")
    out.append("")
    return "\n".join(out)


if __name__ == "__main__":
    prog = sys.argv[1]
    wls = sys.argv[2:] or sorted({p.name.rsplit(".", 2)[0] for p in (P / prog).glob("*.json")})
    for wl in wls:
        print(report(prog, wl))
