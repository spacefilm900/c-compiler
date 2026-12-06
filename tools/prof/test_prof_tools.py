#!/usr/bin/env python3
"""Tests for compile_phases.py (table arithmetic, no compiler run) and gen_awk_input.py."""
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


if __name__ == "__main__":
    unittest.main()
