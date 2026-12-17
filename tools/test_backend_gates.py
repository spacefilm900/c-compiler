#!/usr/bin/env python3
"""Tests for scripts/backend_gates.py: gate selection, the commands a gate
runs and the Csmith campaign verdict. No gate is run."""

from __future__ import annotations

import argparse
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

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

    def test_identity_expected_change_flags(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = ["--identity-baseline-hcc", "/opt/old-hcc"]
            (plain,) = gates.identity_commands(context(base, Path(tmp)))
            (o0,) = gates.identity_commands(context([*base, "--identity-expect-o0-change"], Path(tmp)))
            (front,) = gates.identity_commands(
                context([*base, "--identity-expect-front-end-change"], Path(tmp)))
            self.assertFalse(any(a.startswith("--expect") for a in plain))
            self.assertEqual(o0[-1], "--expect-o0-change")
            self.assertEqual(front[-1], "--expect-front-end-change")


class Runner(unittest.TestCase):
    def test_a_check_that_cannot_read_its_results_fails_only_its_gate(self) -> None:
        broken = gates.Gate("broken", "a check that meets a truncated record", lambda ctx: [], r"^x",
                            check=lambda ctx: json.loads("{"))
        shaped = gates.Gate("shaped", "a check that meets a list where it wants an object", lambda ctx: [],
                            r"^x", check=lambda ctx: json.loads("[]").get("backend"))
        fine = gates.Gate("fine", "a gate with nothing to do", lambda ctx: [], r"^x")
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(gates, "GATES", (broken, shaped, fine)), \
                mock.patch.object(gates, "GATE_NAMES", ["broken", "shaped", "fine"]), \
                mock.patch.object(gates.shutil, "which", lambda tool: "/usr/bin/" + tool), \
                redirect_stdout(io.StringIO()):
            code = gates.main(["--compiler", fake_compiler(Path(tmp)), "--log-dir", str(Path(tmp) / "logs")])
            summary = json.loads((Path(tmp) / "logs" / "summary.json").read_text())
        self.assertEqual(code, 1)
        self.assertEqual([g["status"] for g in summary["gates"]], ["FAIL", "FAIL", "OK"])
        self.assertIn("could not read the results", summary["gates"][0]["detail"])
        self.assertIn("AttributeError", summary["gates"][1]["detail"])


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
            statuses = [status for status, n in totals.items() for _ in range(n)]
            for backend in ("own", "own-O1"):
                (Path(tmp) / f"yarpgen-{backend}").mkdir()
                (Path(tmp) / f"yarpgen-{backend}" / "results.jsonl").write_text("".join(
                    json.dumps({"seed": seed, "status": status}) + "\n"
                    for seed, status in enumerate(statuses, start=1)))
            return gates.yarpgen_check(ctx), ctx.notes["yarpgen"]

    def test_only_the_requested_seeds_count(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "yarpgen.log").write_text("YARPGEN own: 1\nYARPGEN own-O1: 1\n")
            for backend in ("own", "own-O1"):
                (Path(tmp) / f"yarpgen-{backend}").mkdir()
                (Path(tmp) / f"yarpgen-{backend}" / "results.jsonl").write_text(
                    '{"seed": 1, "status": "agreement"}\n{"seed": 2, "status": "reference-run-failed"}\n')
            ctx = context(["--yarpgen-seed-start", "2", "--yarpgen-count", "1"], Path(tmp))
            self.assertEqual(gates.yarpgen_check(ctx), "own: no program was compared")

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


def write_csmith_results(out: Path, statuses: dict[int, str]) -> None:
    for seed, status in statuses.items():
        d = out / "seeds" / str(seed) / "O0"
        d.mkdir(parents=True)
        (d / "result.json").write_text(json.dumps({"seed": seed, "opt": "O0", "status": status}))


class CsmithCampaignCheck(unittest.TestCase):
    def run_check(self, totals: dict, count: int = 3) -> str | None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "csmith-campaign"
            out.mkdir()
            (out / "SUMMARY.json").write_text(json.dumps({"totals": {"O0": totals}}))
            statuses = [status for status, n in totals.items() for _ in range(n)]
            write_csmith_results(out, {seed: status for seed, status in enumerate(statuses, start=1)})
            return gates.csmith_campaign_check(context(["--csmith-count", str(count)], Path(tmp)))

    def test_only_the_requested_seeds_count(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "csmith-campaign"
            out.mkdir()
            (out / "SUMMARY.json").write_text(json.dumps({"totals": {}}))
            write_csmith_results(out, {1: "agreement", 2: "reference-timeout"})
            ctx = context(["--csmith-seed-start", "2", "--csmith-count", "1"], Path(tmp))
            self.assertEqual(gates.csmith_campaign_check(ctx), "no program was compared")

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
                json.dumps({"backend": "own-O1", "totals": {}}))
            write_csmith_results(out, {1: "agreement", 2: "agreement", 3: "reference-timeout"})
            ctx = context(["--csmith-count", "3"], Path(tmp))
            self.assertIsNone(gates.csmith_campaign_check(ctx))
            self.assertEqual(ctx.notes["csmith-campaign"],
                             "own-O1: 2 agreement / 0 candidate failures / 1 not comparable (reference or generator), 3 seeds")


if __name__ == "__main__":
    unittest.main()
