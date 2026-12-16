#!/usr/bin/env python3
"""Tests for the tools/prof scripts that need no compiler run or profile:
compile_phases.py (table arithmetic), gen_awk_input.py, loss_table.py, and the
M41 -O0 tools o0_patterns.py (instruction categories) and ir_dyn.py (IR classes
and debugify line mapping)."""
import sys, unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compile_phases as cp


def fake():
    r = {"opt": 1.0, "opt/gvn": 0.25, "opt/verify": 0.5, "emit": 4.0, "codegen/function": 3.5,
         "codegen/regalloc": 1.0, "regalloc/liveness": 0.5, "regalloc/coalesce": 0.5,
         "codegen/frame-plan": 0.1, "codegen/peephole": 0.4, "assemble": 0.5, "front/read": 0.2,
         "front/verify": 0.1}
    return {"program": "x", "opt": "O1", "runs": 1, "units": 1, "regions": r,
            "frontend": {"lex": 0.1, "preprocess": 0.1, "parse": 0.1, "sema": 0.1, "irgen": 0.1},
            "per_unit": [{"unit": "a.c", "emit": 4.0, "opt": 1.0, "assemble": 0.5,
                          "top_functions": [{"name": "f", "opt": 0.5, "codegen": 2.5}]}]}


class Table(unittest.TestCase):
    def test_rest_of_codegen_and_totals(self):
        md = cp.table(fake())
        # total = frontend 0.5 + read 0.2 + verify 0.1 + opt 1.0 + emit 4.0 + assemble 0.5
        self.assertIn("Total 6.300 s", md)
        # selection = 3.5 - 1.0 - 0.1 - 0.4 = 2.0
        self.assertIn("rest of codegen/function) | 2.000 |", md)
        # other opt = 1.0 - 0.25 - 0.5
        self.assertIn("opt: other (loop bookkeeping) | 0.250 |", md)
        self.assertIn("rest of emit) | 0.500 |", md)
        self.assertIn("regalloc: other (candidate set-up) | 0.000 |", md)
        self.assertIn("| a.c | 1.000 | 4.000 | 0.500 | f (3.000) |", md)

    def test_unknown_program(self):
        with self.assertRaises(SystemExit):
            cp.units("nope")


class AwkInput(unittest.TestCase):
    def test_shape_and_determinism(self):
        import gen_awk_input as g
        a = list(g.lines(500, 1))
        self.assertEqual(a, list(g.lines(500, 1)))
        self.assertNotEqual(a, list(g.lines(500, 2)))
        for i, line in enumerate(a):
            f = line.split()
            self.assertEqual(int(f[0]), i)
            self.assertTrue(1 <= int(f[1]) <= 1000)
            self.assertEqual(len(f[2].split(".")[1]), 3)
            self.assertTrue(6 <= len(f) <= 12)
            for tok in f[3:]:
                stem = tok.rstrip("0123456789")
                self.assertIn(stem, g.STEMS)
                self.assertTrue(0 <= int(tok[len(stem):]) <= 50)


class LossTable(unittest.TestCase):
    def test_categories_and_candidates(self):
        import json, tempfile
        import loss_table as lt

        def js(variant, exe, other, mix, pat):
            return {"variant": variant, "exe_ir": exe, "other_ir": other, "cond_branches": 0,
                    "ind_branches": 0, "mix": mix, "patterns": pat}

        with tempfile.TemporaryDirectory() as t:
            d = Path(t) / "cg" / "zlib"
            d.mkdir(parents=True)
            own = js("own-O1", 800, 200, {"load_stack": 150, "store_stack": 50, "jmp": 20, "mov_rr": 100, "setcc": 10},
                     {"mov_to_scratch": 30, "mov_from_scratch": 20, "prologue_insns": 10, "epilogue_insns": 10,
                      "jcc_over_jmp": 5, "jmp_backward": 15, "bool_chain_insns": 40, "const_bool_branch_insns": 30,
                      "calls_made": 10, "imm_via_register": 4})
            o2 = js("llvm-O2", 300, 200, {"load_stack": 20, "store_stack": 10, "jmp": 5, "mov_rr": 60}, {"calls_made": 5})
            o0 = js("llvm-O0", 900, 200, {}, {})
            for name, j in (("w.own-O1.json", own), ("w.llvm-O2.json", o2), ("w.llvm-O0.json", o0)):
                (d / name).write_text(json.dumps(j))
            row = lt.row(Path(t))["zlib"]
            # A = (30 + 20) / 1000 instructions; B+C = 200 stack ops / 1000
            self.assertAlmostEqual(row["cats"]["A"], 5.0)
            self.assertAlmostEqual(row["cats"]["B+C"], 20.0)
            self.assertAlmostEqual(row["cats"]["F"], 2.5)
            c = lt.candidates(Path(t))["zlib"]
            self.assertAlmostEqual(c["M19"], 9.0)             # 15 + 5 + 40 + 30 over 1000
            self.assertAlmostEqual(c["M20"], 1.0)             # (10 + 10) * (1 - 5/10) over 1000
            self.assertAlmostEqual(c["M21"], 17.0)            # (200 - 30) over 1000
            self.assertAlmostEqual(c["M22"], 4.4)             # (100 - 60) + 4 over 1000


class O0Patterns(unittest.TestCase):
    """The -O0 categories on hand-written objdump-style listings."""

    def classify(self, lst):
        import o0_patterns as op
        return op.classify_function(lst, [1] * len(lst))

    def test_own_o0_shapes(self):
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
        self.assertEqual(self.classify(lst), [
            "addr_setup", "addr_setup", "addr_load", "mem_load", "slot_store", "reload_sfwd_fail",
            "temp_store_local", "reload_fwd", "imm_via_reg", "alu", "setcc_bool", "jcc", "slot_load",
            "frame_call"])

    def test_clang_o0_shapes(self):
        lst = [
            (0x0, "push", "%rbp"),
            (0x1, "mov", "%rsp,%rbp"),
            (0x4, "mov", "%edi,-0x14(%rbp)"),
            (0x8, "cmpl", "$0x0,-0x14(%rbp)"),
            (0xc, "movslq", "-0x14(%rbp),%rcx"),
            (0x10, "shl", "$0x4,%rcx"),
            (0x14, "add", "%rcx,%rax"),
            (0x18, "mov", "%rax,(%rdx)"),
            (0x1c, "jmp", "30 <g+0x30>"),
        ]
        self.assertEqual(self.classify(lst), [
            "frame_call", "frame_call", "temp_store_local", "reload_fwd", "reload_fwd", "alu", "alu",
            "mem_store", "jmp"])

    def test_window_and_widths(self):
        import o0_patterns as op
        self.assertEqual(op.access_width("movzbl", ["-0x1(%rbp)", "%eax"], 0), 1)
        self.assertEqual(op.access_width("movslq", ["-0x4(%rbp)", "%rax"], 0), 4)
        self.assertEqual(op.access_width("movsd", ["%xmm0", "-0x8(%rbp)"], 1), 8)
        self.assertEqual(op.access_width("movq", ["$0x0", "-0x8(%rbp)"], 1), 8)
        # A reload more than WINDOW instructions after its store is an older value.
        lst = [(0, "mov", "%eax,-0x8(%rbp)")] + [(4 + 4 * i, "add", "$0x1,%rcx") for i in range(op.WINDOW)] + \
              [(100, "mov", "-0x8(%rbp),%rax")]
        self.assertEqual(self.classify(lst)[-1], "slot_load")


class IrDyn(unittest.TestCase):
    def test_classes(self):
        import ir_dyn
        self.assertEqual(ir_dyn.self_test(), 0)

    def test_parse_module(self):
        import tempfile
        import ir_dyn
        text = "\n".join([
            "define i32 @f(i32 %a) !dbg !5 {",
            "entry:",
            "  %x = add i32 %a, 1, !dbg !13",
            "    #dbg_value(i32 %x, !9, !DIExpression(), !13)",
            "  call void @llvm.dbg.value(metadata i32 %x, metadata !9, metadata !DIExpression()), !dbg !13",
            "  br i1 true, label %t, label %e, !dbg !14",
            "t:",
            "  ret i32 %x, !dbg !15",
            "e:",
            "  %k = add i32 0, 7, !dbg !16",
            "  %k2 = shl i32 %k, 2, !dbg !18",
            "  %k3 = sext i32 %k2 to i64, !dbg !19",
            "  %k4 = add i32 %k2, %a, !dbg !20",
            "  ret i32 %k, !dbg !17",
            "}",
            "!13 = !DILocation(line: 1, column: 1, scope: !5)",
            "!14 = !DILocation(line: 2, column: 1, scope: !5)",
            "!15 = !DILocation(line: 3, column: 1, scope: !5)",
            "!16 = !DILocation(line: 4, column: 1, scope: !5)",
            "!17 = !DILocation(line: 5, column: 1, scope: !5)",
            "!18 = !DILocation(line: 6, column: 1, scope: !5)",
            "!19 = !DILocation(line: 7, column: 1, scope: !5)",
            "!20 = !DILocation(line: 8, column: 1, scope: !5)",
        ])
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "m.ll"
            p.write_text(text)
            got = ir_dyn.parse_module(p)
        self.assertEqual(got, {1: ("f", "entry", "arith"), 2: ("f", "entry", "br_cond"), 3: ("f", "t", "ret"),
                               4: ("f", "e", "const_arith_narrow"), 5: ("f", "e", "ret"),
                               6: ("f", "e", "const_arith_narrow"), 7: ("f", "e", "const_arith"), 8: ("f", "e", "arith")})


if __name__ == "__main__":
    unittest.main()
