#!/usr/bin/env python3
"""Turn a callgrind --dump-instr=yes --compress-pos=no --compress-strings=no
--branch-sim=yes output file plus the executable (linked -no-pie) into:

  * the dynamic instruction mix (loads, stores, register moves, jumps ...),
    for the whole program and per function;
  * the hottest functions by self instructions;
  * an annotated disassembly (instructions executed per line) of chosen
    functions.

Usage:
  cgmix.py mix   CG_OUT EXE            JSON on stdout
  cgmix.py annot CG_OUT EXE FUNC...    annotated disassembly on stdout
"""
from __future__ import annotations
import json, re, subprocess, sys
from collections import defaultdict


def parse_cg(path: str, exe: str):
    """Return {addr: [Ir, Bc, Bcm, Bi, Bim]} for code in `exe`, the
    self-cost per function name, and the total instructions in other objects."""
    ins = defaultdict(lambda: [0, 0, 0, 0, 0])
    fnself = defaultdict(int)
    other = 0
    ob = None
    fn = None
    skip = False
    for line in open(path, errors="replace"):
        if line.startswith("ob="):
            ob = line[3:].strip()
        elif line.startswith("fn="):
            fn = line[3:].strip()
        elif line.startswith("calls="):
            skip = True
        elif line[:2] == "0x" or line[:1] in "+-*":
            if skip:
                skip = False
                continue
            f = line.split()
            costs = [int(x) for x in f[2:]]
            costs += [0] * (5 - len(costs))
            if ob == exe:
                a = int(f[0], 16)
                r = ins[a]
                for i in range(5):
                    r[i] += costs[i]
                fnself[fn] += costs[0]
            else:
                other += costs[0]
    return ins, fnself, other


MEM = re.compile(r"(-?0x[0-9a-f]+|-?\d+)?\((%[a-z0-9]+)?(,%[a-z0-9]+(,\d)?)?\)|%[fgs]s:|[A-Za-z_.][\w.@]*\(%rip\)|0x[0-9a-f]+\(,%")
STACK = re.compile(r"\((%rbp|%rsp)\)")


def disasm(exe: str):
    """{func: [(addr, mnemonic, operands)]} from objdump."""
    out = subprocess.run(["objdump", "-d", "--no-show-raw-insn", "-w", exe], capture_output=True, text=True).stdout
    funcs = {}
    cur = None
    for line in out.splitlines():
        m = re.match(r"^[0-9a-f]+ <(.+)>:$", line)
        if m:
            cur = m.group(1)
            funcs[cur] = []
            continue
        m = re.match(r"^\s*([0-9a-f]+):\s+(\S+)\s*(.*)$", line)
        if m and cur is not None:
            ops = m.group(3).split("#")[0].strip()
            funcs[cur].append((int(m.group(1), 16), m.group(2), ops))
    return funcs


def split_ops(ops: str):
    # split on commas not inside parentheses
    res, depth, cur = [], 0, ""
    for ch in ops:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            res.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        res.append(cur.strip())
    return res


JCC = re.compile(r"^j(?!mp)[a-z]+$")
REGISTER = re.compile(r"^%[a-z0-9]+$")


def classify(mn: str, ops: str):
    """List of class names for one instruction (an instruction may be
    several: add to memory is load+store)."""
    o = split_ops(ops)
    base = mn
    if mn.startswith("rep") or mn.startswith("lock") or mn.startswith("bnd") or mn.startswith("notrack") or mn == "data16":
        return ["other"]
    c = []
    if mn in ("nop", "nopw", "nopl", "xchg", "cs", "endbr64") or mn.startswith("nop"):
        return ["nop"]
    if mn == "ret" or mn == "retq":
        return ["ret", "load_stack"]
    if mn.startswith("call"):
        if o and o[0].startswith("*"):
            return ["call_indirect", "store_stack"]
        return ["call", "store_stack"]
    if mn.startswith("jmp"):
        if o and o[0].startswith("*"):
            return ["jmp_indirect"]
        return ["jmp"]
    if JCC.match(mn):
        return ["jcc"]
    if mn.startswith("push"):
        return ["push", "store_stack"]
    if mn.startswith("pop"):
        return ["pop", "load_stack"]
    if mn.startswith("lea"):
        return ["lea"]
    has_mem = [bool(MEM.search(x)) for x in o]
    is_mov = mn.startswith("mov") or mn.startswith("cvt") and False
    # destination is the last operand in AT&T syntax
    if is_mov and not any(has_mem):
        if o and o[0].startswith("$"):
            return ["mov_imm"]
        return ["mov_rr"]
    if any(has_mem):
        stack = any(STACK.search(x) for x, h in zip(o, has_mem) if h)
        suffix = "_stack" if stack else "_mem"
        dst_mem = has_mem[-1]
        if is_mov or mn.startswith("cvt") or mn.startswith("pxor"):
            c.append(("store" if dst_mem else "load") + suffix)
            return c
        if mn.startswith(("cmp", "test", "ucomis", "comis", "bt")):
            return ["load" + suffix, "cmp"]
        if len(o) >= 1 and dst_mem:
            return ["load" + suffix, "store" + suffix, "alu"]  # read-modify-write
        return ["load" + suffix, "alu"]
    if mn.startswith(("cmp", "test", "ucomis", "comis")):
        return ["cmp"]
    if mn.startswith(("set", "cmov")):
        return ["setcc"]
    return ["alu"]



SCRATCH = {"rax","eax","ax","al","rcx","ecx","cx","cl","rdx","edx","dx","dl","r10","r10d","r10w","r10b","r11","r11d","r11w","r11b"}
REG = re.compile(r"%([a-z0-9]+)")
CALLEE = {"rbx","r12","r13","r14","r15","rbp"}
FULL = {"eax":"rax","ax":"rax","al":"rax","ecx":"rcx","cx":"rcx","cl":"rcx","edx":"rdx","dx":"rdx","dl":"rdx",
        "ebx":"rbx","bx":"rbx","bl":"rbx","esi":"rsi","si":"rsi","sil":"rsi","edi":"rdi","di":"rdi","dil":"rdi"}
for _n in ("r8","r9","r10","r11","r12","r13","r14","r15"):
    for _s in ("d","w","b"):
        FULL[_n+_s] = _n


def full(r):
    return FULL.get(r, r)


def patterns(ins, funcs):
    """Dynamic counts of wasteful code shapes, weighted by executions of the
    first instruction of the shape."""
    pat = defaultdict(int)
    perfn = defaultdict(lambda: defaultdict(int))
    for fn, lst in funcs.items():
        n = len(lst)
        cnt = [ins.get(a, [0])[0] for a, _, _ in lst]
        if not any(cnt):
            continue
        def add(k, w, i=None):
            pat[k] += w
            perfn[fn][k] += w
        for i, (a, mn, ops) in enumerate(lst):
            w = cnt[i]
            if not w:
                continue
            o = split_ops(ops)
            nxt = lst[i + 1] if i + 1 < n else None
            # mov between registers: scratch involved or not
            cl = classify(mn, ops)
            if cl == ["mov_rr"]:
                regs = REG.findall(ops)
                if len(regs) == 2:
                    ds, ss = regs[1] in SCRATCH, regs[0] in SCRATCH
                    add("mov_to_scratch" if ds and not ss else "mov_from_scratch" if ss and not ds else
                        "mov_scratch_scratch" if ds and ss else "mov_no_scratch", w)
                if any(r in SCRATCH for r in regs):
                    add("mov_rr_scratch", w)
                else:
                    add("mov_rr_other", w)
                if len(regs) == 2 and full(regs[0]) == full(regs[1]):
                    add("mov_same_reg(ext)", w)
            # stack slot to stack slot copy through a register
            if cl == ["load_stack"] and nxt and classify(nxt[1], nxt[2]) == ["store_stack"]:
                no = split_ops(nxt[2])
                if o and no and REG.findall(o[-1]) and REG.findall(no[0]) and full(REG.findall(o[-1])[0]) == full(REG.findall(no[0])[0]):
                    add("stack_copy_pair", w)
            # boolean test and branch
            if mn.startswith("test") and ops.startswith("$0x1,") and nxt and JCC.match(nxt[1]):
                add("bool_test_branch", w)
            if mn.startswith("set"):
                add("setcc", w)
            # compare directly followed by conditional jump (fused)
            if mn.startswith(("cmp", "test", "ucomis", "comis")) and nxt and JCC.match(nxt[1]):
                add("cmp_jcc_adjacent", w)
            # constant loaded just to be tested: mov $imm,%r ... test within 3
            if mn.startswith("mov") and o and o[0].startswith("$") and i + 3 < n:
                if any(lst[j][1].startswith("test") and lst[j][2].startswith("$0x1,") for j in range(i + 1, i + 4)):
                    add("const_bool_branch", w)
            # M17: a setcc whose value is only massaged (xor/and $1, extend, copy)
            # and tested before a conditional jump: everything from the setcc
            # to the test is waste a fused cmp+jcc would not have.
            if mn.startswith("set") and not mn.startswith("setp"):
                k, reg = i + 1, full(REG.findall(ops)[-1]) if REG.findall(ops) else None
                while reg and k < n and k < i + 8 and cnt[k]:
                    m2, o2 = lst[k][1], lst[k][2]
                    r2 = [full(x) for x in REG.findall(o2)]
                    if m2.startswith(("xor", "and")) and o2.startswith(("$0x1,", "$0xff,")) and r2 == [reg] or \
                       m2.startswith(("movz", "movs")) and r2 and r2[0] == reg or \
                       m2.startswith("mov") and len(r2) == 2 and r2[0] == reg and not o2.startswith("$"):
                        if m2.startswith("mov") and len(r2) == 2:
                            reg = r2[1]
                        k += 1
                    else:
                        break
                if reg and k < n and k + 1 < n and lst[k][1].startswith("test") and \
                        [full(x) for x in REG.findall(lst[k][2])] in ([reg, reg], [reg]) and JCC.match(lst[k + 1][1]):
                    add("bool_chain_insns", w * (k + 1 - i))
            # M17: backward unconditional jump = the back edge of a loop that was not rotated
            if mn == "jmp":
                m = re.match(r"([0-9a-f]+) <([^+>]+)", ops)
                if m and int(m.group(1), 16) <= a and m.group(2) == fn:
                    add("jmp_backward", w)
            # M17: a constant bool materialised only to be tested: the mov, the test and the jcc
            if mn.startswith("mov") and o and o[0].startswith("$") and i + 3 < n and \
               any(lst[j][1].startswith("test") and lst[j][2].startswith("$0x1,") for j in range(i + 1, i + 4)):
                add("const_bool_branch_insns", 3 * w)
            # conditional jump over an unconditional jump (branch not inverted)
            if JCC.match(mn) and nxt and nxt[1] == "jmp" and i + 2 < n:
                m = re.match(r"([0-9a-f]+)", ops)
                if m and int(m.group(1), 16) == lst[i + 2][0]:
                    add("jcc_over_jmp", w + w * 0)
            # immediate loaded into a register just to be used by the next ALU/cmp op
            if mn.startswith("mov") and o and o[0].startswith("$") and nxt and len(o) == 2:
                d = o[1]
                if re.match(r"(add|sub|and|or|xor|cmp|imul|shl|shr|sar|test)", nxt[1]) and nxt[2].startswith(d.replace("%rcx", "%ecx") + ",") or \
                   (re.match(r"(add|sub|and|or|xor|cmp|imul|test)", nxt[1]) and nxt[2].startswith(d + ",")):
                    add("imm_via_register", w)
            # jmp to the next instruction
            if mn == "jmp" and nxt and ops.startswith(("%x" , "0x")) is False:
                m = re.match(r"([0-9a-f]+)", ops)
                if m and int(m.group(1), 16) == nxt[0]:
                    add("jmp_to_next", w)
            if mn == "jmp":
                m = re.match(r"([0-9a-f]+) <([^+>]+)(\+0x[0-9a-f]+)?>", ops)
                if m and not m.group(3) and m.group(2) != fn:
                    add("tailcall_jmp", w)
                elif m and not m.group(3) and m.group(2) == fn:
                    add("jmp_to_self_entry", w)
                else:
                    add("jmp_intra", w)
            # lea whose result is only copied then used as an address
            if mn.startswith("lea") and nxt and classify(nxt[1], nxt[2]) == ["mov_rr"] and i + 2 < n:
                x = lst[i + 2]
                if "(" + (REG.findall(nxt[2])[-1:] or ["?"])[0].join(["%", ""])[1:] in x[2] or True:
                    d = REG.findall(nxt[2])[-1:]
                    if d and ("(%" + d[0] + ")") in x[2]:
                        add("lea_copy_then_use", w)
        # switch lowered as a chain of compare-immediate + conditional jump
        run = []
        def flush():
            if len(run) >= 3:
                add("switch_chain_insns", sum(2 * cnt[i] for i in run))
            run.clear()
        i = 0
        while i + 1 < n:
            if lst[i][1].startswith("cmp") and lst[i][2].startswith("$") and JCC.match(lst[i + 1][1]):
                reg = lst[i][2].split(",")[-1]
                if run and lst[run[-1]][2].split(",")[-1] != reg:
                    flush()
                run.append(i)
                i += 2
            else:
                flush()
                i += 1
        flush()
        for i, (a, mn, ops) in enumerate(lst):
            if mn.startswith("rep") and cnt[i]:
                add("rep_string_ops", cnt[i])
        # prologue: leading frame set-up instructions
        entry = cnt[0]
        j = 0
        while j < n:
            mn, ops = lst[j][1], lst[j][2]
            if mn == "push" or (mn == "mov" and ops == "%rsp,%rbp") or (mn == "sub" and ops.endswith(",%rsp")) or \
               (mn == "mov" and re.match(r"%(rbx|r1[2-5]),-0x[0-9a-f]+\(%rbp\)$", ops)):
                j += 1
            else:
                break
        add("prologue_insns", entry * j)
        # epilogue: instructions before each ret that restore the frame
        for i, (a, mn, ops) in enumerate(lst):
            if mn in ("ret", "retq") and cnt[i]:
                k = i - 1
                m = 0
                while k >= 0 and (lst[k][1] in ("pop", "leave") or (lst[k][1] == "mov" and re.match(r"-0x[0-9a-f]+\(%rbp\),%(rbx|r1[2-5])$", lst[k][2])) or
                                  (lst[k][1] in ("mov", "add") and lst[k][2] in ("%rbp,%rsp",) ) or (lst[k][1] == "add" and lst[k][2].endswith(",%rsp"))):
                    m += 1
                    k -= 1
                add("epilogue_insns", cnt[i] * (m + 1))
        add("calls_made", sum(cnt[i] for i, (a, mn, ops) in enumerate(lst) if mn.startswith("call")))
    return pat, perfn


def mix(cg: str, exe: str):
    ins, fnself, other = parse_cg(cg, exe)
    funcs = disasm(exe)
    addr_info = {}
    for fn, lst in funcs.items():
        for a, mn, ops in lst:
            addr_info[a] = (fn, mn, ops)
    tot = defaultdict(int)
    per = defaultdict(lambda: defaultdict(int))
    total_ir = 0
    bc = bcm = bi = bim = 0
    unknown = 0
    for a, c in ins.items():
        info = addr_info.get(a)
        if info is None:
            unknown += c[0]
            continue
        fn, mn, ops = info
        for k in classify(mn, ops):
            tot[k] += c[0]
            per[fn][k] += c[0]
        per[fn]["_ir"] += c[0]
        per[fn]["_bc"] += c[1]
        per[fn]["_bcm"] += c[2]
        per[fn]["_bi"] += c[3]
        per[fn]["_bim"] += c[4]
        total_ir += c[0]
        bc += c[1]; bcm += c[2]; bi += c[3]; bim += c[4]
    pat, perfn = patterns(ins, funcs)
    top = sorted(per.items(), key=lambda kv: -kv[1]["_ir"])[:60]
    return {
        "exe_ir": total_ir, "other_ir": other, "unknown_ir": unknown,
        "cond_branches": bc, "cond_mispred": bcm, "ind_branches": bi, "ind_mispred": bim,
        "mix": dict(tot), "patterns": dict(pat),
        "top": [{"fn": fn, **dict(d), "pat": dict(perfn.get(fn, {}))} for fn, d in top],
        "fn_ir": {fn: d["_ir"] for fn, d in per.items()},
    }


def annot(cg: str, exe: str, names: list[str]):
    ins, _, _ = parse_cg(cg, exe)
    funcs = disasm(exe)
    for name in names:
        lst = funcs.get(name)
        if not lst:
            print(f"# {name}: not found")
            continue
        tot = sum(ins.get(a, [0])[0] for a, _, _ in lst)
        print(f"# {name}: {len(lst)} instructions, {tot} executed")
        for a, mn, ops in lst:
            n = ins.get(a, [0])[0]
            print(f"{n:>12} {a:x}: {mn} {ops}")
        print()


if __name__ == "__main__":
    if sys.argv[1] == "mix":
        json.dump(mix(sys.argv[2], sys.argv[3]), sys.stdout)
    elif sys.argv[1] == "annot":
        annot(sys.argv[2], sys.argv[3], sys.argv[4:])
