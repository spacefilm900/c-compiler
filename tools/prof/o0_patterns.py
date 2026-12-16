#!/usr/bin/env python3
"""Where unoptimised (-O0) code spends its instructions: a classifier (M41).

Reads a callgrind profile (run with --dump-instr=yes --compress-pos=no
--compress-strings=no, as tools/prof/run_cg.py does) and the executable it
profiled (linked -no-pie, so callgrind's addresses are objdump's), and
puts every executed instruction of the program's own code into exactly one
category. The categories describe the shapes -O0 code is made of, so the
same rules can be applied to the own back end's -O0 code and to Clang's
-O0 code and the two compared category by category:

  frame_call        push, pop, call, ret, leave and stack-pointer set-up
  addr_setup        the address of a frame object (lea X(%rbp)) stored into
                    another frame slot (both instructions)
  addr_load         a load from such a slot: the address of a local is
                    reloaded before every access to the local
  reload_fwd        a load from a frame slot that a store in the last
                    WINDOW instructions of the same straight-line region
                    wrote, and that fits inside that store (the processor
                    can forward the stored value)
  reload_sfwd_fail  as reload_fwd, but the load reads bytes the store did
                    not write (a narrow store reloaded wide, or a
                    misaligned overlap); the processor cannot forward the
                    value and the load waits for the store to complete
  temp_store_local  a store to a frame slot whose every load is a
                    reload_fwd or reload_sfwd_fail (the value only lives
                    between neighbouring instructions)
  slot_store        any other store to a frame slot
  slot_load         any other load from a frame slot (also an ALU
                    instruction with a frame-slot operand)
  imm_via_reg       mov $imm, %r directly followed by an instruction that
                    only reads %r as its first operand (the constant could
                    be an immediate operand)
  setcc_bool        setcc, and test $1 of a boolean
  jmp               unconditional direct jumps
  jcc               conditional jumps
  mov_rr            register-to-register moves
  mem_load          loads from memory that is not a frame slot
  mem_store         stores to memory that is not a frame slot
  mem_rmw           read-modify-write of memory that is not a frame slot
  lea               other lea
  alu               everything else (arithmetic, compares, extensions,
                    floating point ...)

A straight-line region ends at a branch target (a store before a label
need not have run before the load after it), so reload_* counts are lower
bounds. Frame slots are memory operands based on %rbp or %rsp.

Usage:
  o0_patterns.py CG_OUT EXE [--top N]       JSON on stdout
  o0_patterns.py --self-test
"""
from __future__ import annotations

import argparse
import json
import subprocess
import re
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from cgmix import full, parse_cg, split_ops  # noqa: E402

WINDOW = 12


def disasm_copies(exe: str) -> list[tuple[str, list]]:
    """[(name, [(addr, mnemonic, operands)])] for every function body in the
    executable. Unlike cgmix.disasm, which keys bodies by name, this keeps
    every copy of a static function that several translation units define
    (QuickJS's header inline functions, for example) as its own body."""
    out = subprocess.run(["objdump", "-d", "--no-show-raw-insn", "-w", exe], capture_output=True, text=True).stdout
    bodies: list[tuple[str, list]] = []
    cur = None
    for line in out.splitlines():
        m = re.match(r"^[0-9a-f]+ <(.+)>:$", line)
        if m:
            cur = []
            bodies.append((m.group(1), cur))
            continue
        m = re.match(r"^\s+([0-9a-f]+):\s+(\S+)\s*(.*)$", line)
        if m and cur is not None:
            cur.append((int(m.group(1), 16), m.group(2), m.group(3).split("#")[0].strip()))
    return bodies

CATEGORIES = [
    "frame_call", "addr_setup", "addr_load", "reload_fwd", "reload_sfwd_fail",
    "temp_store_local", "slot_store", "slot_load", "imm_via_reg", "setcc_bool",
    "jmp", "jcc", "mov_rr", "mem_load", "mem_store", "mem_rmw", "lea", "alu",
]

_REG_WIDTH = {}
for _q, _d, _w, _b in [("rax", "eax", "ax", "al"), ("rbx", "ebx", "bx", "bl"), ("rcx", "ecx", "cx", "cl"),
                       ("rdx", "edx", "dx", "dl"), ("rsi", "esi", "si", "sil"), ("rdi", "edi", "di", "dil"),
                       ("rbp", "ebp", "bp", "bpl"), ("rsp", "esp", "sp", "spl")]:
    _REG_WIDTH.update({_q: 8, _d: 4, _w: 2, _b: 1})
for _n in range(8, 16):
    _REG_WIDTH.update({f"r{_n}": 8, f"r{_n}d": 4, f"r{_n}w": 2, f"r{_n}b": 1})
_REG_WIDTH.update({"ah": 1, "bh": 1, "ch": 1, "dh": 1})

SLOT = re.compile(r"^(-?(?:0x[0-9a-f]+|\d+))?\(%(rbp|rsp)\)$")
MEMOP = re.compile(r"\(")
JCC = re.compile(r"^j(?!mp)[a-z]+$")
SUFFIX_BASES = ("mov", "add", "sub", "and", "or", "xor", "cmp", "test", "inc", "dec", "neg", "not",
                "imul", "shl", "shr", "sar", "lea", "push", "pop")
EXTEND = re.compile(r"^mov([sz])([bwl])([wlq])$")


def slot_of(op: str):
    """(base, offset) of a frame-slot operand, else None."""
    m = SLOT.match(op)
    if not m:
        return None
    off = m.group(1) or "0"
    return m.group(2), int(off, 16) if "x" in off else int(off)


def reg_width(op: str) -> int | None:
    if op.startswith("%xmm"):
        return 16
    if op.startswith("%"):
        return _REG_WIDTH.get(op[1:])
    return None


def access_width(mn: str, ops: list[str], mem_index: int) -> int:
    """Bytes read or written at the memory operand ops[mem_index]."""
    m = EXTEND.match(mn)
    if m:
        return {"b": 1, "w": 2, "l": 4}[m.group(2)]
    if mn in ("movss", "movd", "cvtss2sd", "addss", "subss", "mulss", "divss", "ucomiss", "comiss"):
        return 4
    if mn in ("movsd", "cvtsd2ss", "addsd", "subsd", "mulsd", "divsd", "ucomisd", "comisd") or \
            (mn == "movq" and any(o.startswith("%xmm") for o in ops)):
        return 8
    if mn in ("movaps", "movups", "movdqa", "movdqu", "movapd", "movupd"):
        return 16
    if mn.startswith("cvtsi2") or mn.startswith("cvtts"):
        last = mn[-1]
        if last in "lq" and mn.startswith("cvtsi2"):
            return 4 if last == "l" else 8
    for i, o in enumerate(ops):
        if i != mem_index:
            w = reg_width(o)
            if w and not o.startswith("%xmm"):
                return w
    for base in SUFFIX_BASES:
        if mn.startswith(base) and len(mn) == len(base) + 1 and mn[-1] in "bwlq":
            return {"b": 1, "w": 2, "l": 4, "q": 8}[mn[-1]]
    return 8


def is_store_insn(mn: str, ops: list[str], mem_index: int) -> tuple[bool, bool]:
    """(reads memory, writes memory) for the memory operand."""
    dst = mem_index == len(ops) - 1 and len(ops) >= 2
    if mn.startswith(("mov", "cvt")) or mn in ("movss", "movsd"):
        return (not dst, dst)
    if mn.startswith(("cmp", "test", "ucomis", "comis", "bt", "push")) or len(ops) == 1 and mn.startswith(("imul", "mul", "div", "idiv")):
        return (True, False)
    if mn.startswith("set"):
        return (False, True)
    if len(ops) == 1 and mn.startswith(("inc", "dec", "neg", "not")):
        return (True, True)
    return (True, dst)


def branch_targets(lst) -> set[int]:
    t = set()
    for _, mn, ops in lst:
        if mn.startswith("j") or mn.startswith("call"):
            m = re.match(r"([0-9a-f]+) <", ops)
            if m:
                t.add(int(m.group(1), 16))
    return t


def classify_function(lst, counts, shapes=None):
    """Category of each instruction of one function (list of names). If
    `shapes` is a dict, it gets, for each reload_sfwd_fail instruction's
    index, the shape "store W1 -> load W2" (widths in bytes)."""
    n = len(lst)
    cats = [None] * n
    targets = branch_targets(lst)
    parsed = [split_ops(ops) for _, _, ops in lst]
    # Address slots: lea X(%rbp), %r ; mov %r, S(%rbp)
    addr_slots = set()
    for i in range(n - 1):
        mn, o = lst[i][1], parsed[i]
        if mn.startswith("lea") and len(o) == 2 and slot_of(o[0]) and lst[i + 1][1].startswith("mov"):
            o2 = parsed[i + 1]
            if len(o2) == 2 and o2[0] == o[1] and slot_of(o2[1]) and reg_width(o[1]) == 8:
                addr_slots.add(slot_of(o2[1]))
                cats[i] = cats[i + 1] = "addr_setup"
    # Pass 1: frame-slot loads matched against recent stores.
    recent = []  # (index, base, off, width)
    slot_loads = defaultdict(list)  # (base, off) -> [kind]
    load_kind = {}
    stores = {}
    for i, (a, mn, _) in enumerate(lst):
        o = parsed[i]
        if a in targets:
            recent = []
        if mn.startswith(("call", "push", "pop", "ret", "leave")) or mn.startswith("j"):
            if mn.startswith(("call", "j", "ret")):
                recent = []
            continue
        for k, op in enumerate(o):
            s = slot_of(op)
            if not s:
                continue
            if mn.startswith("lea"):
                break
            rd, wr = is_store_insn(mn, o, k)
            w = access_width(mn, o, k)
            if rd:
                kind = "old"
                for (j, b, off, sw) in reversed(recent):
                    if b != s[0] or off + sw <= s[1] or s[1] + w <= off:
                        continue
                    kind = "fwd" if off <= s[1] and s[1] + w <= off + sw else "sfwd_fail"
                    if kind == "sfwd_fail" and shapes is not None:
                        shapes[i] = f"store {sw} -> load {w}" + ("" if off == s[1] else " (offset)")
                    break
                load_kind[i] = kind
                slot_loads[s].append(kind)
            if wr:
                stores[i] = s
                recent.append((i, s[0], s[1], w))
                recent = recent[-WINDOW:]
            break
        recent = [r for r in recent if i - r[0] < WINDOW]
    local_slots = {s for s, kinds in slot_loads.items() if all(k != "old" for k in kinds)}
    for i, (a, mn, _) in enumerate(lst):
        if cats[i]:
            continue
        o = parsed[i]
        if mn.startswith(("push", "pop", "call", "ret", "leave")) or \
                (mn.startswith("mov") and o == ["%rsp", "%rbp"]) or \
                (mn.startswith(("sub", "add", "and")) and len(o) == 2 and o[1] == "%rsp"):
            cats[i] = "frame_call"
        elif mn.startswith("jmp"):
            cats[i] = "jmp"
        elif JCC.match(mn):
            cats[i] = "jcc"
        elif i in load_kind and i in stores:
            cats[i] = "slot_load"
        elif i in load_kind:
            s = next(slot_of(x) for x in o if slot_of(x))
            if s in addr_slots:
                cats[i] = "addr_load"
            else:
                cats[i] = {"fwd": "reload_fwd", "sfwd_fail": "reload_sfwd_fail", "old": "slot_load"}[load_kind[i]]
        elif i in stores:
            cats[i] = "temp_store_local" if stores[i] in local_slots and stores[i] not in addr_slots else "slot_store"
        elif mn.startswith("set") or (mn.startswith("test") and o and o[0] == "$0x1"):
            cats[i] = "setcc_bool"
        elif mn.startswith("mov") and len(o) == 2 and o[0].startswith("$") and o[1].startswith("%") and i + 1 < n:
            no = parsed[i + 1]
            nmn = lst[i + 1][1]
            if no and no[0].startswith("%") and full(no[0][1:]) == full(o[1][1:]) and not nmn.startswith(("mov", "lea", "push")) and len(no) == 2:
                cats[i] = "imm_via_reg"
            else:
                cats[i] = "alu"
        elif mn.startswith("lea"):
            cats[i] = "lea"
        elif any(MEMOP.search(x) for x in o):
            k = next(j for j, x in enumerate(o) if MEMOP.search(x))
            rd, wr = is_store_insn(mn, o, k)
            cats[i] = "mem_rmw" if rd and wr else "mem_store" if wr else "mem_load"
        elif mn.startswith("mov") and len(o) == 2 and o[0].startswith("%") and o[1].startswith("%"):
            cats[i] = "mov_rr"
        else:
            cats[i] = "alu"
    return cats


def analyse(cg: str, exe: str, top: int = 25) -> dict:
    ins, _, other = parse_cg(cg, exe)
    tot = defaultdict(int)
    shapes = defaultdict(int)
    per_fn = {}
    for fn, lst in disasm_copies(exe):
        counts = [ins.get(a, [0])[0] for a, _, _ in lst]
        if not any(counts):
            continue
        shp = {}
        cats = classify_function(lst, counts, shp)
        for i, s in shp.items():
            if cats[i] == "reload_sfwd_fail" and counts[i]:
                shapes[s] += counts[i]
        d = defaultdict(int)
        for c, w in zip(cats, counts):
            if w:
                d[c] += w
                tot[c] += w
        d["_ir"] = sum(counts)
        if fn in per_fn:  # copies of one static function: add them up
            for k, x in d.items():
                per_fn[fn][k] += x
        else:
            per_fn[fn] = d
    exe_ir = sum(tot.values())
    hot = sorted(per_fn.items(), key=lambda kv: -kv[1]["_ir"])[:top]
    return {"exe_ir": exe_ir, "other_ir": other, "categories": {c: tot.get(c, 0) for c in CATEGORIES},
            "top": [{"fn": fn, **dict(d)} for fn, d in hot],
            "fn_ir": {fn: d["_ir"] for fn, d in per_fn.items()},
            "sfwd_shapes": dict(shapes)}


def self_test() -> int:
    lst = [
        (0x10, "lea", "-0x20(%rbp),%rax"),
        (0x14, "mov", "%rax,-0x18(%rbp)"),
        (0x18, "mov", "-0x18(%rbp),%rcx"),
        (0x1c, "mov", "(%rcx),%eax"),
        (0x20, "mov", "%eax,-0x90(%rbp)"),
        (0x24, "mov", "-0x90(%rbp),%rax"),
        (0x28, "mov", "%rax,-0x98(%rbp)"),
        (0x2c, "mov", "-0x98(%rbp),%rax"),
        (0x30, "mov", "$0x0,%rcx"),
        (0x34, "cmp", "%ecx,%eax"),
        (0x38, "sete", "%al"),
        (0x3c, "jne", "40 <f+0x30>"),
        (0x40, "mov", "-0x90(%rbp),%eax"),
        (0x44, "ret", ""),
    ]
    got = classify_function(lst, [1] * len(lst))
    want = ["addr_setup", "addr_setup", "addr_load", "mem_load", "slot_store", "reload_sfwd_fail",
            "temp_store_local", "reload_fwd", "imm_via_reg", "alu", "setcc_bool", "jcc", "slot_load", "frame_call"]
    if got != want:
        for a, b, x in zip(got, want, lst):
            print("BAD" if a != b else "ok ", x, a, b)
        return 1
    print("o0_patterns self-test: ok")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("cg", nargs="?")
    ap.add_argument("exe", nargs="?")
    ap.add_argument("--top", type=int, default=25)
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        return self_test()
    if not a.cg or not a.exe:
        ap.error("CG_OUT and EXE are required")
    json.dump(analyse(a.cg, a.exe, a.top), sys.stdout)
    return 0


if __name__ == "__main__":
    sys.exit(main())
