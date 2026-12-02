#!/usr/bin/env python3
"""Tests for tools/auto_reduce.py: the plumbing only, so they are quick and
need no C-Vise. A stand-in `cvise` (a script that follows C-Vise's calling
convention: it runs the interestingness test in the directory of the file,
and rewrites the file while the test exits 0) stands in for the real one.

Run: python3 -m unittest tools/test_auto_reduce.py
"""
from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import stat
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import auto_reduce  # noqa: E402

SAMPLE = textwrap.dedent("""\
    #include <stdio.h>
    int unused(int a) { return a * 2; }
    int main(void) {
      int x = 5;
      printf("needle %d\\n", x);
      return 0;
    }
    """)

# Follows the contract of C-Vise as the plumbing uses it: `cvise [options]
# TEST FILE`, TEST run in FILE's directory, exit 0 = interesting. It drops
# whole lines while the test still passes.
FAKE_CVISE = """\
#!{python}
import subprocess, sys
args = sys.argv[1:]
test, name = args[-2], args[-1]
if "--fail" in {fail!r}:
    sys.stderr.write("clang_delta not found\\n")
    sys.exit(7)
assert "--skip-interestingness-test-check" in args
lines = open(name).read().splitlines(keepends=True)
i = 0
while i < len(lines):
    trial = lines[:i] + lines[i + 1:]
    open(name, "w").write("".join(trial))
    if subprocess.run([test]).returncode == 0:
        lines = trial
    else:
        open(name, "w").write("".join(lines))
        i += 1
"""


def write_executable(path: Path, text: str) -> Path:
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


class ModeMappingTests(unittest.TestCase):
    def test_run_csmith_failures(self):
        f = auto_reduce.mode_from_detail
        self.assertEqual(f("mismatch ours exit=0 out=b'x' clang exit=0 out=b'y'"), ("miscompile", None))
        self.assertEqual(f("clang rejected IR (1): t.ll:3:4: error: invalid forward reference"),
                         ("bad-ir", "invalid forward reference"))
        self.assertEqual(f("compiler failed (1): a.c:1:2: error: invalid operands to '==' (int)"),
                         ("reject", "invalid operands to"))
        self.assertEqual(f("compiler failed (3): internal error"), ("ice", None))
        self.assertEqual(f("compiler failed (101): thread 'main' panicked at src/irgen.rs:4:5"),
                         ("crash", "panicked at src/irgen.rs"))
        self.assertEqual(f("thread 'main' panicked at src/x.rs:1"), ("crash", "panicked at src/x.rs"))
        for skipped in ("inconclusive timeout: ours=timeout clang=0", "oracle compile failed (1): x",
                        "inconclusive exit ours=1 clang=1 out=b''", "csmith failed (1): x", "compiler failed (2): usage: compiler"):
            self.assertIsNone(f(skipped), skipped)

    def test_campaign_statuses(self):
        f = auto_reduce.mode_from_status
        self.assertEqual(f("candidate-wrong-output"), ("miscompile", None))
        self.assertEqual(f("candidate-bad-ir", None, "x.ll:1:1: error: bad operand type"),
                         ("bad-ir", "bad operand type"))
        self.assertEqual(f("candidate-rejects-valid-gnu-c", 1, "a.c:1:1: error: no member named 'x'"),
                         ("reject", "no member named"))
        self.assertEqual(f("candidate-rejects-valid-gnu-c", 1, "unparsable"), ("reject", None))
        self.assertEqual(f("candidate-crash-or-ice", 3), ("ice", None))
        self.assertEqual(f("candidate-crash-or-ice", 101, "thread 'main' panicked at src/a.rs:1:2"),
                         ("crash", "panicked at src/a.rs"))
        for skipped in ("agreement", "candidate-timeout", "invalid-program", "reference-crash"):
            self.assertIsNone(f(skipped), skipped)

    def test_fuzzer_reasons(self):
        f = auto_reduce.mode_from_fuzz_reason
        self.assertEqual(f("rejects: t.c:1:1: error: unknown type name 'foo'"),
                         ("reject", "unknown type name", "O0"))
        self.assertEqual(f("crash: panicked"), ("crash", None, "O0"))
        self.assertEqual(f("bad-ir -O2: error"), ("bad-ir", None, "O2"))
        self.assertEqual(f("wrong -O2: want 'a' got 'b'"), ("miscompile", None, "O2"))
        self.assertEqual(f("wrong -O0:\n--- clang\n1\n--- hcc\n2"), ("miscompile", None, "O0"))
        self.assertIsNone(f("something else"))


class ReduceTests(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.src = self.dir / "fail.c"
        self.src.write_text(SAMPLE)
        env = mock.patch.dict(os.environ, {"CVISE": str(self.dir / "no-such-cvise")})
        env.start()
        self.addCleanup(env.stop)

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)

    def run_tool(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            status = auto_reduce.main([str(self.src), *args])
        return status, out.getvalue()

    def test_falls_back_to_reduce_py_without_cvise(self):
        output = self.dir / "small.c"
        status, text = self.run_tool("--mode", "cmd", "--cmd", "grep -q needle {}", "-o", str(output))
        self.assertEqual(status, 0, text)
        self.assertIn("needle", output.read_text())
        self.assertLess(len(output.read_text()), len(SAMPLE) // 2)
        record = json.loads(output.with_suffix(".json").read_text())
        self.assertEqual(record["tool"], "reduce")
        self.assertEqual(record["mode"], "cmd")
        self.assertEqual(record["bytes_before"], len(SAMPLE))
        self.assertEqual(self.src.read_text(), SAMPLE, "the input is not modified")

    def test_uses_cvise_when_installed(self):
        fake = write_executable(self.dir / "cvise", FAKE_CVISE.format(python=sys.executable, fail=""))
        output = self.dir / "small.c"
        with mock.patch.dict(os.environ, {"CVISE": str(fake)}):
            status, text = self.run_tool("--mode", "cmd", "--cmd", "grep -q needle {}",
                                         "-o", str(output))
        self.assertEqual(status, 0, text)
        self.assertEqual(json.loads(output.with_suffix(".json").read_text())["tool"], "cvise")
        self.assertEqual(output.read_text().strip(), 'printf("needle %d\\n", x);')

    def test_falls_back_when_cvise_itself_fails(self):
        fake = write_executable(self.dir / "cvise",
                                FAKE_CVISE.format(python=sys.executable, fail="--fail"))
        output = self.dir / "small.c"
        with mock.patch.dict(os.environ, {"CVISE": str(fake)}):
            status, text = self.run_tool("--mode", "cmd", "--cmd", "grep -q needle {}",
                                         "-o", str(output))
        self.assertEqual(status, 0, text)
        record = json.loads(output.with_suffix(".json").read_text())
        self.assertEqual(record["tool"], "reduce")
        self.assertIn("clang_delta not found", record["note"])
        self.assertIn("fell back", record["note"])

    def test_tool_cvise_without_cvise_is_an_error(self):
        with self.assertRaises(SystemExit):
            self.run_tool("--mode", "cmd", "--cmd", "true", "--tool", "cvise")

    def test_input_that_is_not_interesting_exits_2(self):
        status, _ = self.run_tool("--mode", "cmd", "--cmd", "grep -q absent {}")
        self.assertEqual(status, 2)
        self.assertFalse(self.src.with_suffix(".reduced.c").exists())

    @unittest.skipUnless(shutil.which(os.environ.get("CLANG", "clang")), "needs clang")
    def test_seeded_miscompile_through_the_whole_stack(self):
        # The stand-in compiler differs from Clang only where OURS is defined,
        # like a seeded wrong-code bug; the result must keep the trigger.
        clang = os.environ.get("CLANG", "clang")
        fake = write_executable(self.dir / "fakecc", textwrap.dedent(f"""\
            #!{sys.executable}
            import subprocess, sys
            args = sys.argv[1:]
            out = args[args.index("-o") + 1]
            src = [a for a in args if a.endswith(".c")][0]
            sys.exit(subprocess.run([{clang!r}, "-w", "-S", "-emit-llvm", "-DOURS=1", src,
                                     "-o", out]).returncode)
            """))
        self.src.write_text(textwrap.dedent("""\
            int putchar(int);
            int square(int x) { return x * x; }
            int main(void) {
                int total = square(3);
            #ifdef OURS
                total++;
            #endif
                putchar('0' + total % 10);
                return 0;
            }
            """))
        dest = self.dir / "reduced"
        result = auto_reduce.reduce_failure(
            self.src, dest, "seed7", "miscompile", compiler=str(fake), clang=clang,
            std="gnu11", ub_check=False)
        self.assertIsNotNone(result)
        text = (dest / "seed7.reduced.c").read_text()
        self.assertIn("#ifdef OURS", text)
        self.assertLess(len(text), len(self.src.read_text()))
        self.assertTrue((dest / "seed7.reduced.json").is_file())

    def test_reduce_failure_never_raises(self):
        self.src.write_text("int main(void) { return 0; }\n")
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertIsNone(auto_reduce.reduce_failure(
                self.src, self.dir / "r", "x", "cmd", cmd="grep -q absent {}"))


if __name__ == "__main__":
    unittest.main()
