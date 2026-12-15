#!/usr/bin/env python3
"""Tests for tools/own_nightly.py: the nightly seed formula and the
campaign verdicts. Nothing is compiled; the campaign results are written
by hand in the formats the two campaign tools use."""

from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import own_nightly  # noqa: E402


class Seeds(unittest.TestCase):
    def test_formula(self) -> None:
        self.assertEqual(own_nightly.seed_start(date(1970, 1, 2)), 1000)
        self.assertEqual(own_nightly.seed_start(date(2026, 12, 15)), 20802000)

    def test_nights_never_overlap_and_avoid_the_fixed_seeds(self) -> None:
        a = own_nightly.seed_start(date(2026, 12, 15))
        b = own_nightly.seed_start(date(2026, 12, 16))
        self.assertEqual(b - a, own_nightly.SEEDS_PER_NIGHT)
        self.assertGreater(a, 1000)
        self.assertLess(own_nightly.seed_start(date(2999, 12, 31)), 2**32)

    def test_cli_prints_github_outputs(self) -> None:
        buf = io.StringIO()
        with redirect_stdout(buf):
            self.assertEqual(own_nightly.main(["seeds", "--date", "2026-12-15"]), 0)
        self.assertEqual(buf.getvalue().split(), ["date=2026-12-15", "seed_start=20802000"])


class YarpgenVerdict(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.out = Path(self.tmp.name) / "out"
        self.out.mkdir()
        (self.out / "BACKEND").write_text("own-O1\n")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, records: list[dict]) -> None:
        (self.out / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))

    def verdict(self, expect: int) -> tuple[int, Path]:
        dest = Path(self.tmp.name) / "failures"
        with redirect_stdout(io.StringIO()):
            return own_nightly.verdict("yarpgen", self.out, expect, dest), dest

    def test_all_agreement_passes(self) -> None:
        self.write([{"seed": 5, "status": "agreement"}, {"seed": 6, "status": "reference-run-failed"}])
        self.assertEqual(self.verdict(2)[0], 0)

    def test_a_failing_seed_fails_and_is_collected(self) -> None:
        self.write([{"seed": 5, "status": "agreement"}, {"seed": 6, "status": "candidate-wrong-output"}])
        fail = self.out / "fail" / "6"
        fail.mkdir(parents=True)
        (fail / "func.c").write_text("int f;\n")
        (fail / "hcc-own").write_text("binary")
        (fail / "candidate.o").write_text("object")
        code, dest = self.verdict(2)
        self.assertEqual(code, 1)
        kept = dest / "yarpgen-own-O1" / "6"
        self.assertTrue((kept / "func.c").is_file())
        self.assertFalse((kept / "candidate.o").exists())
        self.assertIn("--seed-start 6 --count 1", (kept / "REPRODUCE.md").read_text())

    def test_missing_results_fail(self) -> None:
        self.write([{"seed": 5, "status": "agreement"}])
        self.assertEqual(self.verdict(2)[0], 1)


class CsmithVerdict(unittest.TestCase):
    def test_reads_the_seed_tree(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / "BACKEND").write_text("own\n")
            for seed, status in ((7, "agreement"), (8, "reference-crash"), (9, "candidate-crash-or-ice")):
                d = out / "seeds" / str(seed) / "O0"
                d.mkdir(parents=True)
                (d / "result.json").write_text(json.dumps({"seed": seed, "opt": "O0", "status": status,
                                                            "backend": "own"}))
                (d.parent / "source.c").write_text("int main(void){return 0;}\n")
            dest = out / "failures"
            buf = io.StringIO()
            with redirect_stdout(buf):
                code = own_nightly.verdict("csmith", out, 3, dest)
            self.assertEqual(code, 1)
            self.assertIn("1 agreement, 1 candidate failures, 1 not comparable", buf.getvalue())
            self.assertTrue((dest / "csmith-own" / "9" / "source.c").is_file())


if __name__ == "__main__":
    unittest.main()
