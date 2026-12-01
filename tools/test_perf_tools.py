"""Unit tests for tools/bench_compile.py, tools/perf_guard.py and tools/perf_scorecard.py."""

from __future__ import annotations

import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_compile  # noqa: E402
import perf_guard  # noqa: E402
import perf_scorecard  # noqa: E402

TOTAL_KEYS = ["front_wall", "front_rss", "ir_bytes"] + [
    f"{o}_{k}" for o in ("O0", "O2") for k in ("back_wall", "back_rss", "clang_wall", "clang_rss", "ours_wall", "ratio")
]


def run(commit: str, units: dict[str, list[str]], rev: str | None = None) -> dict:
    data = {"commit": commit, "clang": "clang", "machine": "m", "runs": 1, "opts": ["O0", "O2"], "groups": {}}
    if rev is not None:
        data["compiler_rev"] = rev
    for name, files in units.items():
        data["groups"][name] = {
            "units": {f: {} for f in files},
            "total": {k: 1.0 for k in TOTAL_KEYS},
        }
    return data


class CompilerRevTest(unittest.TestCase):
    def test_explicit_revision_wins(self) -> None:
        with mock.patch.dict(os.environ, {"CC_UNDER_TEST": "/frozen/compiler"}):
            self.assertEqual(bench_compile.compiler_rev("d57f313", "abc1234"), "d57f313")

    def test_external_compiler_without_revision_is_unknown(self) -> None:
        with mock.patch.dict(os.environ, {"CC_UNDER_TEST": "/frozen/compiler"}):
            self.assertEqual(bench_compile.compiler_rev(None, "abc1234"), "unknown")

    def test_tree_compiler_defaults_to_checkout(self) -> None:
        env = {k: v for k, v in os.environ.items() if k != "CC_UNDER_TEST"}
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(bench_compile.compiler_rev(None, "abc1234"), "abc1234")

    def test_markdown_records_both_revisions(self) -> None:
        data = run("abc1234", {"torture": ["a.c"]}, rev="d57f313")
        data.update({"label": "x", "date": "2026-11-14"})
        text = bench_compile.markdown(data)
        self.assertIn("Measured compiler revision: `d57f313`", text)
        self.assertIn("Benchmark checkout commit: `abc1234`", text)


class ScorecardUnitsTest(unittest.TestCase):
    def write(self, before: dict, after: dict) -> tuple[int, str, Path]:
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        (tmp / "baseline.json").write_text(json.dumps(before))
        (tmp / "after.json").write_text(json.dumps(after))
        err = io.StringIO()
        with mock.patch.object(perf_scorecard, "PERF", tmp), redirect_stderr(err):
            code = perf_scorecard.main()
        return code, err.getvalue(), tmp

    def test_same_files_compare(self) -> None:
        before = run("aaa", {"lua": ["a.c", "b.c"]})
        after = run("bbb", {"lua": ["b.c", "a.c"]}, rev="ccc")
        code, _err, tmp = self.write(before, after)
        self.assertEqual(code, 0)
        card = json.loads((tmp / "scorecard.json").read_text())
        self.assertEqual((card["before_commit"], card["after_commit"]), ("aaa", "ccc"))

    def test_dropped_file_is_rejected(self) -> None:
        code, err, tmp = self.write(run("a", {"lua": ["a.c", "b.c"]}), run("b", {"lua": ["a.c"]}))
        self.assertEqual(code, 1)
        self.assertIn("only in baseline ['b.c']", err)
        self.assertFalse((tmp / "scorecard.json").exists())

    def test_missing_group_is_rejected(self) -> None:
        code, err, _tmp = self.write(run("a", {"lua": ["a.c"], "doom": ["d.c"]}), run("b", {"lua": ["a.c"]}))
        self.assertEqual(code, 1)
        self.assertIn("input doom is missing from the after run", err)


def phases(pre: int, parse: int, sema: int, irgen: int) -> dict[str, int]:
    return {"preprocess": pre, "parse": parse, "sema": sema, "irgen": irgen}


# sqlite3.c on x86-64, millions of instructions from callgrind.
SQLITE_WITH_REGRESSION = phases(4915, 1553, 4384, 1380)  # 44073c7
SQLITE_AFTER_FIX = phases(3311, 1478, 1509, 1377)  # 5bda983
SQLITE_MAIN = phases(2133, 1287, 1507, 1378)  # a2c9f4f, faster preprocessor
SHELL_MAIN = phases(905, 323, 283, 354)

ANNOTATE = """\
--------------------------------------------------------------------------------
Ir                      file:function
--------------------------------------------------------------------------------
6,382,082,178 (100.0%)  PROGRAM TOTALS

--------------------------------------------------------------------------------
Ir                      file:function
--------------------------------------------------------------------------------
6,306,480,450 (98.82%)  ???:hcc::compile_impl [/w/build/hcc]
2,132,884,927 (33.41%)  ???:hcc::pp::preprocess_tokens [/w/build/hcc]
1,506,992,453 (23.61%)  ???:hcc::sema::analyze_dialect [/w/build/hcc]
1,378,394,684 (21.60%)  ???:hcc::irgen::render [/w/build/hcc]
1,287,387,449 (20.17%)  src/parser/mod.rs:hcc::parser::parse_with [/w/build/hcc]
  900,000,000 (14.10%)  ???:hcc::sema::analyze_dialect'2 [/w/build/hcc]
   12,000,000  ???:hcc::sema::analyze_dialect_helper [/w/build/hcc]
"""


class PerfGuardPhaseTest(unittest.TestCase):
    def failures(self, run: dict[str, int]) -> list[str]:
        return perf_guard.phase_failures(run, 0.55, 0.50)

    def test_the_semantic_analysis_regression_is_caught(self) -> None:
        failures = self.failures(SQLITE_WITH_REGRESSION)
        self.assertEqual(len(failures), 1)
        self.assertIn("sema", failures[0])

    def test_healthy_compilers_pass_with_room(self) -> None:
        for run in (SQLITE_AFTER_FIX, SQLITE_MAIN, SHELL_MAIN):
            self.assertEqual(self.failures(run), [])
            shares = perf_guard.phase_shares(run)
            self.assertLess(shares["sema"] * 1.2, 0.55)
            self.assertLess(shares["irgen"] * 1.2, 0.50)

    def test_a_slow_irgen_is_caught_too(self) -> None:
        failures = self.failures(phases(2133, 1287, 1507, 2000))
        self.assertEqual(len(failures), 1)
        self.assertIn("irgen", failures[0])

    def test_default_limits(self) -> None:
        args = perf_guard.parse_args([])
        self.assertEqual((args.max_sema_share, args.max_irgen_share), (0.55, 0.50))
        args = perf_guard.parse_args(["--max-sema-share", "0.6", "--max-irgen-share", "0.4"])
        self.assertEqual((args.max_sema_share, args.max_irgen_share), (0.6, 0.4))

    def test_docstring_names_the_default_limits(self) -> None:
        self.assertIn("--max-sema-share 0.55", perf_guard.__doc__)
        self.assertIn("--max-irgen-share 0.50", perf_guard.__doc__)

    def test_no_front_half_instructions_is_an_error(self) -> None:
        with self.assertRaises(ValueError):
            perf_guard.phase_shares(phases(0, 0, 100, 100))

    def test_annotate_output_is_read_by_function(self) -> None:
        self.assertEqual(
            perf_guard.phases_from_annotate(ANNOTATE),
            {"preprocess": 2132884927, "parse": 1287387449, "sema": 1506992453, "irgen": 1378394684},
        )

    def test_annotate_without_percentages_is_read_too(self) -> None:
        text = "\n".join(
            f"{count:,}  ???:{function} [/w/build/hcc]"
            for count, function in zip((4, 3, 2, 1), perf_guard.PHASE_FUNCTIONS.values())
        )
        self.assertEqual(sorted(perf_guard.phases_from_annotate(text).values()), [1, 2, 3, 4])

    def test_a_missing_phase_function_is_an_error(self) -> None:
        text = ANNOTATE.replace("hcc::irgen::render", "hcc::irgen::render_module")
        with self.assertRaisesRegex(ValueError, "hcc::irgen::render"):
            perf_guard.phases_from_annotate(text)

    def test_phase_functions_exist_in_the_source(self) -> None:
        root = Path(__file__).resolve().parent.parent
        lib = (root / "src" / "lib.rs").read_text()
        for function in perf_guard.PHASE_FUNCTIONS.values():
            module, name = function.split("::")[1:]
            self.assertIn(f"{module}::{name}(", lib, f"compile_impl no longer calls {function}")


if __name__ == "__main__":
    unittest.main()
