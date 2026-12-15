#!/usr/bin/env python3
"""Tests for scripts/backend_gates.py: gate selection, the commands a gate
runs and the Csmith campaign verdict. No gate is run."""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("backend_gates", ROOT / "scripts" / "backend_gates.py")
assert SPEC and SPEC.loader
gates = importlib.util.module_from_spec(SPEC)
sys.modules["backend_gates"] = gates  # dataclasses look their module up here
SPEC.loader.exec_module(gates)


def context(argv: list[str], log_dir: Path, compiler: str = "/opt/hcc") -> "gates.Context":
    return gates.Context(gates.parse_args(argv), compiler, log_dir)


def fake_compiler(directory: Path, contents: str = "hcc") -> str:
    path = directory / f"hcc-{contents}"
    path.write_text(contents)
    return str(path)


class Selection(unittest.TestCase):
    def test_every_gate_by_default_in_order(self) -> None:
        chosen = gates.select(gates.parse_args([]))
        self.assertEqual([g.name for g in chosen], gates.GATE_NAMES)
        self.assertEqual(len(chosen), 18)

    def test_gate_and_skip(self) -> None:
        chosen = gates.select(gates.parse_args(["--gate", "lua", "--gate", "doom", "--skip", "doom"]))
        self.assertEqual([g.name for g in chosen], ["lua"])

    def test_unknown_gate_is_an_error(self) -> None:
        with self.assertRaises(SystemExit):
            gates.select(gates.parse_args(["--gate", "nope"]))

    def test_names_are_unique_and_inputs_known(self) -> None:
        self.assertEqual(len(set(gates.GATE_NAMES)), len(gates.GATE_NAMES))
        for gate in gates.GATES:
            for name in gate.inputs:
                self.assertIn(name, gates.INPUTS)


class Commands(unittest.TestCase):
    def test_programs_use_the_own_back_end_at_the_chosen_levels(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ctx = context(["--program-opt", "O0", "--program-opt", "O1", "--jobs", "3"], Path(tmp))
            lua = next(g for g in gates.GATES if g.name == "lua")
            (cmd,) = lua.commands(ctx)
            self.assertIn("harness/run_lua.py", cmd)
            self.assertEqual(cmd[cmd.index("--backend") + 1], "own")
            self.assertIn("--opt=O0", cmd)
            self.assertIn("--opt=O1", cmd)
            self.assertEqual(cmd[cmd.index("--jobs") + 1], "3")

    def test_yarpgen_runs_both_levels(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ctx = context(["--yarpgen-count", "7"], Path(tmp), fake_compiler(Path(tmp)))
            cmds = gates.yarpgen_commands(ctx)
            self.assertEqual([c[c.index("--backend") + 1] for c in cmds], ["own", "own-O1"])
            self.assertTrue(all(c[c.index("--count") + 1] == "7" for c in cmds))

    def test_identity_uses_a_given_baseline(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ctx = context(["--identity-baseline-hcc", "/opt/old-hcc"], Path(tmp))
            (cmd,) = gates.identity_commands(ctx)
            self.assertEqual(cmd[-4:-2], ["/opt/old-hcc", "/opt/hcc"])


class CampaignDirectory(unittest.TestCase):
    def test_a_directory_from_another_compiler_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            old = context([], Path(tmp), fake_compiler(Path(tmp), "old"))
            gates.csmith_campaign_commands(old)
            (Path(tmp) / "csmith-campaign" / "SUMMARY.json").write_text("{}")
            gates.csmith_campaign_commands(old)  # the same compiler may resume
            new = context([], Path(tmp), fake_compiler(Path(tmp), "new"))
            with self.assertRaisesRegex(RuntimeError, "another compiler"):
                gates.csmith_campaign_commands(new)

    def test_unmarked_results_are_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "yarpgen-own").mkdir()
            (Path(tmp) / "yarpgen-own" / "results.jsonl").write_text("{}\n")
            with self.assertRaisesRegex(RuntimeError, "another compiler"):
                gates.yarpgen_commands(context([], Path(tmp), fake_compiler(Path(tmp))))


class YarpgenCheck(unittest.TestCase):
    def run_check(self, log: str, totals: dict | None = None, count: int = 1) -> tuple[str | None, str]:
        totals = {"agreement": 1} if totals is None else totals
        with tempfile.TemporaryDirectory() as tmp:
            ctx = context(["--yarpgen-count", str(count)], Path(tmp))
            (Path(tmp) / "yarpgen.log").write_text(log)
            for backend in ("own", "own-O1"):
                (Path(tmp) / f"yarpgen-{backend}").mkdir()
                (Path(tmp) / f"yarpgen-{backend}" / "SUMMARY.json").write_text(json.dumps(
                    {"totals": totals, "agreement": totals.get("agreement", 0)}))
            return gates.yarpgen_check(ctx), ctx.notes["yarpgen"]

    def test_no_comparison_fails(self) -> None:
        log = "YARPGEN own: 0 compared\nYARPGEN own-O1: 0 compared\n"
        self.assertIn("no program was compared", self.run_check(log, {"reference-build-failed": 1})[0] or "")
        self.assertIn("failed to generate", self.run_check(log, {"generation-failed": 1})[0] or "")
        self.assertIn("only 1 of 2", self.run_check(log, {"agreement": 1}, count=2)[0] or "")

    def test_both_levels_are_noted(self) -> None:
        problem, note = self.run_check("SEED 1 agreement\nYARPGEN own: 1 compared\nYARPGEN own-O1: 1 compared\n")
        self.assertIsNone(problem)
        self.assertEqual(note, "YARPGEN own: 1 compared; YARPGEN own-O1: 1 compared")

    def test_a_missing_level_fails(self) -> None:
        problem, _ = self.run_check("YARPGEN own: 1 compared\n")
        self.assertIn("found 1", problem or "")


class CsmithCampaignCheck(unittest.TestCase):
    def run_check(self, totals: dict, count: int = 3) -> str | None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "csmith-campaign"
            out.mkdir()
            (out / "SUMMARY.json").write_text(json.dumps({"totals": {"O0": totals}}))
            return gates.csmith_campaign_check(context(["--csmith-count", str(count)], Path(tmp)))

    def test_agreement_and_reference_failures_pass(self) -> None:
        self.assertIsNone(self.run_check({"agreement": 2, "reference-crash": 1, "candidate-bad-ir": 0}))

    def test_a_candidate_failure_fails(self) -> None:
        self.assertIn("candidate-wrong-output", self.run_check({"agreement": 2, "candidate-wrong-output": 1}))

    def test_missing_seeds_fail(self) -> None:
        self.assertIn("only 2 of 3", self.run_check({"agreement": 2}))

    def test_no_comparison_fails(self) -> None:
        self.assertIn("no program was compared", self.run_check({"reference-timeout": 3}))
        self.assertIn("failed to generate", self.run_check({"generation-failed": 3}))

    def test_note_names_the_back_end(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "csmith-campaign"
            out.mkdir()
            (out / "SUMMARY.json").write_text(
                json.dumps({"backend": "own-O1", "totals": {"O0": {"agreement": 2, "reference-timeout": 1}}}))
            ctx = context(["--csmith-count", "3"], Path(tmp))
            self.assertIsNone(gates.csmith_campaign_check(ctx))
            self.assertEqual(ctx.notes["csmith-campaign"],
                             "own-O1: 2 agreement / 0 candidate failures / 1 not comparable (reference or generator), 3 seeds")


if __name__ == "__main__":
    unittest.main()
