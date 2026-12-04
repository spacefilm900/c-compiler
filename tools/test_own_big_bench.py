from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import own_big_bench  # noqa: E402


class Rotate(unittest.TestCase):
    def test_left_by_sample_index(self):
        names = ["own-O0", "own-O1", "llvm-O0", "llvm-O2"]
        self.assertEqual(own_big_bench.rotate(names, 0), names)
        self.assertEqual(own_big_bench.rotate(names, 1), ["own-O1", "llvm-O0", "llvm-O2", "own-O0"])
        self.assertEqual(own_big_bench.rotate(names, 4), names)
        self.assertEqual(own_big_bench.rotate([], 3), [])


class TextSize(unittest.TestCase):
    def test_text_of_a_small_object(self):
        work = Path(tempfile.mkdtemp(prefix="own-big-bench-test-"))
        src = work / "t.c"
        obj = work / "t.o"
        src.write_text("int f(int x) { return x + 1; }\n")
        import subprocess
        subprocess.run(["cc", "-c", str(src), "-o", str(obj)], check=True)
        size = own_big_bench.text_size(obj)
        self.assertGreater(size, 0)
        self.assertEqual(own_big_bench.objects_text([obj, obj]), size * 2)


class Markdown(unittest.TestCase):
    def test_ratio_and_own_o1_columns(self):
        self.assertEqual(own_big_bench.ratio(8.0, 4.0), "2.00×")
        self.assertEqual(own_big_bench.ratio(None, 4.0), "-")
        result = {
            "repeat": 5,
            "build_names": ["own-O0", "own-O1", "llvm-O0", "llvm-O2", "clang-O2"],
            "meta": {"compiler_commit": "abc", "clang": "clang", "nproc": 8, "jobs": 8,
                     "load_start": [0.1, 0.1, 0.1], "load_end": [0.2, 0.2, 0.2]},
            "builds": {
                "own-O1": {"lua": {"compile_wall": 1.5, "compile_cpu": 8.0, "text_bytes": 1000}},
                "llvm-O0": {"lua": {"compile_wall": 2.0, "compile_cpu": 9.0, "text_bytes": 800}},
                "llvm-O2": {"lua": {"compile_wall": 3.0, "compile_cpu": 10.0, "text_bytes": 400}},
                "own-O0": {"lua": {"compile_wall": 1.4, "compile_cpu": 7.0, "text_bytes": 2000}},
                "clang-O2": {"lua": {"compile_wall": 2.5, "compile_cpu": 9.5, "text_bytes": 350}},
            },
            "workloads": [
                {"name": "lua/tables.lua", "median_wall": {
                    "own-O0": 50.0, "own-O1": 8.0, "llvm-O0": 4.0, "llvm-O2": 2.0, "clang-O2": 1.5,
                }, "median_cpu": {
                    "own-O0": 50.0, "own-O1": 8.0, "llvm-O0": 4.0, "llvm-O2": 2.0, "clang-O2": 1.5,
                }},
            ],
        }
        text = own_big_bench.markdown(result)
        self.assertIn("| lua/tables.lua |", text)
        self.assertIn("2.00×", text)  # 8/4
        self.assertIn("4.00×", text)  # 8/2
        self.assertIn("own-O1 / llvm-O0", text)
        self.assertIn(".text bytes", text)
        self.assertIn("1,000", text)


class SampleOk(unittest.TestCase):
    def test_doom_counts_only_a_finished_demo(self):
        item = {"kind": "doom"}
        self.assertTrue(own_big_bench.sample_ok(item, {"rc": 0, "timed_out": False, "end": "demo end"}))
        self.assertFalse(own_big_bench.sample_ok(item, {"rc": 0, "timed_out": False, "end": "frame cap"}))
        self.assertFalse(own_big_bench.sample_ok(item, {"rc": 1, "timed_out": False, "end": "frame cap"}))
        self.assertFalse(own_big_bench.sample_ok(item, {"rc": 0, "timed_out": True, "end": "demo end"}))

    def test_lua_uses_the_exit_status(self):
        item = {"kind": "lua"}
        self.assertTrue(own_big_bench.sample_ok(item, {"rc": 0, "timed_out": False}))
        self.assertFalse(own_big_bench.sample_ok(item, {"rc": 1, "timed_out": False}))


class Repeat(unittest.TestCase):
    def test_nonpositive_repeat_is_rejected_before_a_build(self):
        from unittest import mock
        with mock.patch.object(own_big_bench.sys, "argv",
                               ["own_big_bench.py", "--repeat", "0", "--work", "/tmp/own-big-bench-x"]):
            with self.assertRaises(SystemExit) as cm:
                own_big_bench.main()
        self.assertEqual(cm.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
