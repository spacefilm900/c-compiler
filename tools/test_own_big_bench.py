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


class Stalls(unittest.TestCase):
    def test_kernel_log_markers(self):
        log = (
            "[100.0] systemd[1]: systemd-journald.service: Failed with result 'watchdog'.\n"
            "[100.1] random: crng reseeded due to virtual machine fork\n"
            "[100.2] CPU Watchdog Timeout (hard): clang.exe\n"
            "[100.3] eth0: link up\n"
        )
        # Only the watchdog line marks a stall; a VM fork is counted
        # separately, for information.
        self.assertEqual(own_big_bench.count_stall_marks(log), 1)
        self.assertEqual(own_big_bench.count_stall_marks(log, own_big_bench.FORK_MARKERS), 1)
        self.assertEqual(own_big_bench.count_stall_marks(""), 0)

    def test_reasons(self):
        reason = own_big_bench.stall_reason
        self.assertIsNone(reason(3, 3, 0.05, 0.04, 1.0, [1.0, 1.1]))
        self.assertIsNone(reason(None, None, None, None, 1.0, []))
        self.assertIn("kernel log", reason(3, 4, 0.05, 0.04, 1.0, [1.0, 1.1]))
        self.assertIn("calibration", reason(3, 3, 0.2, 0.04, 1.0, [1.0, 1.1]))
        self.assertIn("median", reason(3, 3, 0.05, 0.04, 2.5, [1.0, 1.1, 1.2]))
        # One earlier sample is not enough to call a sample an outlier.
        self.assertIsNone(reason(3, 3, 0.05, 0.04, 2.5, [1.0]))
        # A failed run (no wall time) is judged by the log and calibration only.
        self.assertIsNone(reason(3, 3, 0.05, 0.04, None, [1.0, 1.1]))

    def test_spoiled_runs_are_repeated(self):
        log = iter([0, 1, 1, 1, 1, 1])
        runs = iter([5.0, 1.05])
        res, why, thrown = own_big_bench.guarded(
            lambda: next(runs), lambda w: w, [1.0, 1.1], None, marks=lambda: next(log))
        self.assertEqual((res, why), (1.05, None))
        self.assertEqual(len(thrown), 1)
        # Out of retries: the last run comes back with its reason.
        res, why, thrown = own_big_bench.guarded(
            lambda: 9.0, lambda w: w, [1.0, 1.1], None, retries=2, marks=lambda: 0)
        self.assertEqual((res, len(thrown)), (9.0, 2))
        self.assertIn("median", why)

    def test_marked_samples_leave_the_median(self):
        result = {"workloads": [{"samples": {"own-O1": [
            {"wall": 1.0, "cpu": 1.0, "spoiled": []},
            {"wall": 9.0, "cpu": 9.0, "stall": "x", "spoiled": [{}, {}, {}, {}]},
            {"wall": 1.2, "cpu": 1.2, "spoiled": [{}]},
        ]}}]}
        own_big_bench.fill_medians(result)
        self.assertEqual(result["workloads"][0]["median_wall"]["own-O1"], 1.1)
        self.assertEqual(own_big_bench.stall_counts(result), (4, 1))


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
