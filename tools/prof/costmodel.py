#!/usr/bin/env python3
"""Fit a simple cost model (ns per instruction by class) to measured wall
times, then predict the time if a category of instructions disappeared.
Needs callgrind JSON (cg/*/*.json), bench.json and times-small.json.
Non-negative least squares by projected gradient (no scipy needed)."""
import json, statistics
from pathlib import Path
import numpy as np
P = Path("/workspace/backend-notes/profile")
GROUPS = {
    "mov_rr": ["mov_rr"], "stack_mem": ["load_stack", "store_stack"], "heap_mem": ["load_mem", "store_mem"],
    "branch": ["jcc", "jmp", "jmp_indirect", "call", "call_indirect", "ret", "push", "pop"],
    "alu_etc": ["alu", "lea", "cmp", "setcc", "other", "nop", "mov_imm"],
}
KEYS = list(GROUPS) + ["libc"]
V = ["own-O1", "llvm-O0", "llvm-O2"]


def feats(js):
    row = [sum(js["mix"].get(c, 0) for c in cl) for cl in GROUPS.values()]
    # a few instructions (ret/call) are double counted as stack ops in the mix; fine for a rough fit
    row.append(js["other_ir"])
    return np.array(row, float)


def collect():
    bench = json.load(open(P / "bench.json"))
    small = json.load(open(P / "times-small.json"))
    data = []
    for w in bench["workloads"]:
        name = w["name"]
        prog = name.split("/")[0]
        wl = name.split("/")[1].replace(".lua", "").replace("own_big_bench_sqlite.sql", "bench") if prog != "doom" else "freedoom2-demo1"
        for v in V:
            f = P / "cg" / prog / f"{wl}.{v}.json"
            if not f.exists():
                continue
            t = statistics.median(s["wall"] for s in w["samples"][v])
            data.append((f"{prog}/{wl}", v, feats(json.load(open(f))), t))
    for prog, wl in [("zlib", "deflate-inflate"), ("qjs", "mixed"), ("awk", "mixed")]:
        for v in V:
            f = P / "cg" / prog / f"{wl}.{v}.json"
            data.append((f"{prog}/{wl}", v, feats(json.load(open(f))), small[prog][v]))
    return data


def nnls(A, b, iters=200000):
    scale = A.max(axis=0)
    scale[scale == 0] = 1
    An = A / scale
    w = np.zeros(A.shape[1])
    lr = 1.0 / (np.linalg.norm(An, 2) ** 2)
    for _ in range(iters):
        w = np.maximum(0, w - lr * An.T @ (An @ w - b))
    return w / scale


def main():
    data = collect()
    A = np.array([d[2] for d in data]) / 1e9
    b = np.array([d[3] for d in data])
    # weight so every point counts in relative terms
    wts = 1.0 / b
    w = nnls(A * wts[:, None], b * wts)
    print("fitted cost (ns per instruction; 1 ns ~ 3-4 cycles at ~3 GHz is NOT implied, it is per-instr time):")
    for k, x in zip(KEYS, w):
        print(f"  {k:12s} {x:.3f} ns")
    pred = A @ w
    err = np.abs(pred - b) / b
    print(f"fit error: median {np.median(err)*100:.1f}%, max {err.max()*100:.1f}%  ({len(b)} points)")
    for d, p, t in zip(data, pred, b):
        if d[1] == "own-O1":
            print(f"  {d[0]:28s} own-O1 measured {t:7.3f}s predicted {p:7.3f}s")
    json.dump(dict(zip(KEYS, w)), open(P / "costmodel.json", "w"))


def scenarios():
    """Predicted own-O1 time if a whole category of instructions vanished."""
    w = json.load(open(P / "costmodel.json"))
    out = {}
    for prog, wl in [("lua", None), ("sqlite", "bench"), ("doom", "freedoom2-demo1"), ("qjs", "mixed"), ("zlib", "deflate-inflate"), ("awk", "mixed")]:
        files = sorted((P / "cg" / prog).glob("*.own-O1.json")) if wl is None else [P / "cg" / prog / f"{wl}.own-O1.json"]
        base = 0.0
        sc = {k: 0.0 for k in ("A isel (scratch moves+imm folding)", "B phi/spill slot copies", "C switch jump tables",
                              "D small memcpy/memset inline", "E loop rotation/jump cleanup", "F all of A-E", "G spills+stack locals down to O2 level")}
        for f in files:
            js = json.load(open(f)); pat = js["patterns"]; mix = js["mix"]
            row = dict(zip(KEYS, feats(js)))
            t = lambda r: sum(w[k] * r[k] for k in KEYS) / 1e9
            base += t(row)
            def minus(**d):
                r = dict(row)
                for k, v in d.items():
                    r[k] = max(0, r[k] - v)
                return r
            a = minus(mov_rr=pat.get("mov_to_scratch", 0) + pat.get("mov_from_scratch", 0) - 0.0, alu_etc=pat.get("imm_via_register", 0))
            b = minus(stack_mem=2 * pat.get("stack_copy_pair", 0))
            c = minus(alu_etc=pat.get("switch_chain_insns", 0) / 2, branch=pat.get("switch_chain_insns", 0) / 2)
            # memcpy: remove libc work down to the O2 level (approximated by 0) and the call sequence (~8 instr per call)
            o2 = json.load(open(str(f).replace("own-O1", "llvm-O2")))
            extra_libc = max(0, js["other_ir"] - o2["other_ir"])
            d = minus(libc=extra_libc)
            e = minus(branch=mix.get("jmp", 0) * 0.6 + pat.get("jcc_over_jmp", 0))
            o2s = o2["mix"].get("load_stack", 0) + o2["mix"].get("store_stack", 0)
            gs = max(0, mix.get("load_stack", 0) + mix.get("store_stack", 0) - o2s)
            sc["G spills+stack locals down to O2 level"] += t(minus(stack_mem=gs))
            sc["A isel (scratch moves+imm folding)"] += t(a)
            sc["B phi/spill slot copies"] += t(b)
            sc["C switch jump tables"] += t(c)
            sc["D small memcpy/memset inline"] += t(d)
            sc["E loop rotation/jump cleanup"] += t(e)
            # all together (multiplicative approximation: apply each delta to row)
            r = dict(row)
            for rr in (a, b, c, d, e):
                for k in KEYS:
                    r[k] -= row[k] - rr[k]
            sc["F all of A-E"] += t({k: max(0, v) for k, v in r.items()})
        out[prog] = (base, sc)
    return out


def report_scenarios():
    print("\nPredicted own-O1 time (model seconds) and speed-up if one category were fixed completely:")
    for prog, (base, sc) in scenarios().items():
        print(f"  {prog:7s} model-base {base:7.2f}s  " + "  ".join(f"{k.split()[0]}:{base/v:.2f}x" for k, v in sc.items()))


main()
report_scenarios()
