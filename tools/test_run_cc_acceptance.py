"""Unit tests for harness/run_cc_acceptance.py."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "harness"))
import run_cc_acceptance as m  # noqa: E402


class TestRunCcAcceptance(unittest.TestCase):
    def test_archive_specs_have_valid_sha256_and_urls(self) -> None:
        hex64 = re.compile(r"^[0-9a-f]{64}$")
        for key, spec in m.ARCHIVES.items():
            self.assertRegex(spec.sha256, hex64, f"invalid sha256 for {key}")
            self.assertTrue(spec.urls, f"missing urls for {key}")
            for url in spec.urls:
                self.assertTrue(url.startswith("https://"), f"non-https url for {key}: {url}")

    def test_expand_projects_groups_and_dedup(self) -> None:
        self.assertEqual(m.expand_projects("ci"), ["plain-make", "libjpeg", "cjson", "lz4"])
        self.assertEqual(
            m.expand_projects("own-backend"),
            ["plain-make", "onetrueawk", "lua", "quickjs"],
        )
        self.assertEqual(m.expand_projects("cmake"), ["cjson", "zlib-cmake", "expat"])
        self.assertEqual(m.expand_projects("cjson,cjson,lz4"), ["cjson", "lz4"])
        with self.assertRaises(SystemExit):
            m.expand_projects("nonexistent-project")

    def test_all_projects_cover_four_build_systems(self) -> None:
        systems = {m.BUILD_SYSTEMS[p] for p in m.ALL_PROJECTS}
        for required in ("make", "autotools", "cmake", "meson"):
            self.assertIn(required, systems)

    def test_parse_ctest_results(self) -> None:
        sample = """
Test project /tmp/build
      Start  1: cJSON_test
 1/22 Test  #1: cJSON_test .......................   Passed    0.00 sec
 2/22 Test  #2: parse_examples ...................   Failed    0.01 sec
"""
        self.assertEqual(
            m.parse_ctest_results(sample),
            {"cJSON_test": "Passed", "parse_examples": "Failed"},
        )

    def test_parse_meson_test_results(self) -> None:
        sample = """
 1/3 checkFrame                     OK               0.03s
 2/3 lz4-basic                      FAIL             1.29s   exit status 1
 3/3 datagen                        OK               0.04s
"""
        self.assertEqual(
            m.parse_meson_test_results(sample),
            {"checkFrame": "OK", "lz4-basic": "FAIL", "datagen": "OK"},
        )

    def test_sha256_file(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "sample.bin"
            data = b"hcc step 25 acceptance"
            p.write_bytes(data)
            self.assertEqual(m.sha256_file(p), hashlib.sha256(data).hexdigest())

    def test_verify_cmake_compiler(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            fake_hcc = tdp / "hcc"
            fake_hcc.write_text("", encoding="utf-8")
            cache = tdp / "CMakeCache.txt"
            cache.write_text(f"CMAKE_C_COMPILER:STRING={fake_hcc}\n", encoding="utf-8")
            ok, _ = m.verify_cmake_compiler(cache, fake_hcc)
            self.assertTrue(ok)
            cache.write_text("CMAKE_C_COMPILER:FILEPATH=/usr/bin/gcc\n", encoding="utf-8")
            ok, msg = m.verify_cmake_compiler(cache, fake_hcc)
            self.assertFalse(ok)
            self.assertIn("/usr/bin/gcc", msg)

    def test_verify_meson_compiler(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            fake_hcc = tdp / "hcc"
            fake_hcc.write_text("", encoding="utf-8")
            intro = tdp / "intro-compilers.json"
            intro.write_text(
                json.dumps({"host": {"c": {"exelist": [str(fake_hcc)]}}}),
                encoding="utf-8",
            )
            ok, _ = m.verify_meson_compiler(intro, fake_hcc)
            self.assertTrue(ok)
            intro.write_text(
                json.dumps({"host": {"c": {"exelist": ["/usr/bin/cc"]}}}),
                encoding="utf-8",
            )
            ok, msg = m.verify_meson_compiler(intro, fake_hcc)
            self.assertFalse(ok)
            self.assertIn("/usr/bin/cc", msg)

    def test_verify_makefile_cc(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            fake_hcc = tdp / "hcc"
            fake_hcc.write_text("", encoding="utf-8")
            mk = tdp / "Makefile"
            mk.write_text(f"CC = {fake_hcc}\n", encoding="utf-8")
            ok, _ = m.verify_makefile_cc(mk, fake_hcc)
            self.assertTrue(ok)
            mk.write_text("CC = /usr/bin/cc\n", encoding="utf-8")
            ok, _ = m.verify_makefile_cc(mk, fake_hcc)
            self.assertFalse(ok)

    @unittest.skipIf(os.name == "nt", "POSIX shell negative control")
    def test_plain_make_negative_control_catches_miscompile(self) -> None:
        clang_path = shutil.which("clang")
        if not clang_path or not shutil.which("make"):
            self.skipTest("clang or make not available")
        clang = Path(clang_path).resolve()
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            bad_cc = tdp / "bad-cc"
            bad_cc.write_text(
                f'#!/bin/sh\nexec "{clang}" -Dcompute=bad_compute -include /dev/stdin "$@" <<EOF\n'
                f'int bad_compute(int x, int y) {{ return 999; }}\nEOF\n',
                encoding="utf-8",
            )
            # Simpler portable miscompile wrapper using python3
            bad_cc.write_text(
                f'#!/usr/bin/env python3\n'
                f'import subprocess, sys\n'
                f'from pathlib import Path\n'
                f'args, tmps = [], []\n'
                f'for a in sys.argv[1:]:\n'
                f'    if a.endswith("helper.c") and Path(a).is_file():\n'
                f'        t = Path(a).with_name("_bad_helper.c")\n'
                f'        t.write_text(Path(a).read_text().replace("x * 7 + y * 3", "999"))\n'
                f'        tmps.append(t)\n'
                f'        args.append(str(t))\n'
                f'    else:\n'
                f'        args.append(a)\n'
                f'try:\n'
                f'    sys.exit(subprocess.call(["{clang}", *args]))\n'
                f'finally:\n'
                f'    for t in tmps:\n'
                f'        t.unlink(missing_ok=True)\n',
                encoding="utf-8",
            )
            bad_cc.chmod(bad_cc.stat().st_mode | stat.S_IXUSR)
            ok, msg = m.compare_plain_make(bad_cc, clang, "2", tdp / "work", tdp / "cache", 1)
            self.assertFalse(ok)
            self.assertIn("stdout mismatch", msg)


    def test_awk_regress_detects_timing_test_mismatches(self) -> None:
        def check(stderr: str) -> list[str]:
            return m.awk_regress_problems(subprocess.CompletedProcess([], 0, "", stderr))

        self.assertEqual(check("tt.1 (old vs new):\n"), [])
        for diagnostic in (
            "foo1 foo2 differ: byte 3, line 1",
            "foo1 foo2 differ: char 3, line 1",
            "cmp: EOF on foo1 after byte 3, line 1",
            "t.1: BAD",
        ):
            self.assertEqual(check(diagnostic), [diagnostic])

    def test_zlib_cmake_forwards_windows_target(self) -> None:
        with patch.object(m, "compare_cmake_project", return_value=(True, "ok")) as compare:
            p = Path("unused")
            m.compare_zlib_cmake(p, p, "2", p, p, 1, "Ninja", "x86_64-w64-windows-gnu")
        self.assertEqual(compare.call_args.args[-1], "x86_64-w64-windows-gnu")

    def test_cjson_disables_custom_compiler_flags_on_every_platform(self) -> None:
        p = Path("unused")
        for generator, target in ((None, None), ("Ninja", "x86_64-w64-windows-gnu")):
            with self.subTest(target=target):
                with patch.object(m, "compare_cmake_project", return_value=(True, "ok")) as compare:
                    m.compare_cjson(p, p, "2", p, p, 1, generator, target)
                self.assertIn("-DENABLE_CUSTOM_COMPILER_FLAGS=OFF", compare.call_args.args[1])

    def test_cjson_enables_unity_weak_functions_for_both_compilers_on_windows(self) -> None:
        cases = [
            ("Ninja", "x86_64-w64-windows-gnu", True),
            (None, "x86_64-linux-gnu", False),
            (None, "arm64-apple-macos", False),
            (None, None, os.name == "nt"),
        ]
        for generator, target, windows in cases:
            with self.subTest(target=target), tempfile.TemporaryDirectory() as td:
                p = Path(td)
                configure: list[list[str]] = []

                def fake_run(cmd, cwd, timeout):
                    if cmd[:2] == ["cmake", "-S"]:
                        configure.append(list(cmd))
                    return subprocess.CompletedProcess(cmd, 0, "", "")

                with contextlib.ExitStack() as stack:
                    stack.enter_context(patch.object(m, "ensure_archive", return_value=p / "archive"))
                    stack.enter_context(patch.object(m, "extract_archive", side_effect=lambda archive, dest: dest))
                    stack.enter_context(patch.object(m, "run_cmd", side_effect=fake_run))
                    stack.enter_context(patch.object(m, "verify_cmake_compiler", return_value=(True, "")))
                    ok, detail = m.compare_cjson(
                        p / "hcc", p / "clang", "2", p, p, 1, generator, target
                    )
                self.assertTrue(ok, detail)
                self.assertEqual(len(configure), 2)
                base = f"-target {target} -O2" if target else "-O2"
                expected = base + (' "-DUNITY_WEAK_ATTRIBUTE=__attribute__((weak))"') if windows else base
                for cmd in configure:
                    flags = [arg for arg in cmd if arg.startswith("-DCMAKE_C_FLAGS=")]
                    self.assertEqual(flags, [f"-DCMAKE_C_FLAGS={expected}"])

    @unittest.skipIf(os.name == "nt", "symbolic links need extra privileges on Windows")
    def test_meson_target_path_with_symlinked_build_directory(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            real = Path(td) / "real"
            (real / "lib").mkdir(parents=True)
            link = Path(td) / "link"
            link.symlink_to(real, target_is_directory=True)
            filename = str(real.resolve() / "lib" / "liblz4.1.dylib")
            self.assertEqual(m.meson_target_path(filename, link), os.path.join("lib", "liblz4.1.dylib"))

    def test_empty_selections_are_rejected(self) -> None:
        exe = sys.executable
        for extra in (["--projects", ""], ["--opt", ","]):
            with contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as raised:
                    m.main(["--compiler", exe, "--clang", exe, *extra])
            self.assertEqual(raised.exception.code, 2)

    def test_command_timeout_preserves_defaults_and_scales_project_commands(self) -> None:
        exe = sys.executable
        with tempfile.TemporaryDirectory() as td:
            work = Path(td)
            bugs = work / "bugs"
            bugs.mkdir()
            (bugs / "test.awk").write_text("", encoding="utf-8")
            for extra, expected in [
                ([], [300, 120, 30, 30]),
                (["--command-timeout", "300"], [300, 120, 30, 30]),
                (["--command-timeout", "900"], [900, 360, 90, 90]),
            ]:
                with self.subTest(extra=extra):
                    observed: list[int] = []

                    def fake_subprocess(cmd, **kwargs):
                        observed.append(kwargs["timeout"])
                        return subprocess.CompletedProcess(cmd, 0, b"", b"")

                    def fake_one(*args):
                        m.run_cmd(["default"], cwd=work)
                        m.run_cmd(["build"], cwd=work, timeout=120)
                        m.run_cmd(["test"], cwd=work, timeout=30)
                        m.run_awk_bugs_fixed(work / "awk", bugs)
                        return m.RunResult("plain-make", "make", "-O0", "llvm", True, "ok", 0.0)

                    with patch.object(m.subprocess, "run", side_effect=fake_subprocess), \
                         patch.object(m, "run_one", side_effect=fake_one), \
                         contextlib.redirect_stdout(io.StringIO()):
                        code = m.main([
                            "--compiler", exe, "--clang", exe,
                            "--projects", "plain-make", "--opt", "0",
                            "--work-dir", str(work / "work"), *extra,
                        ])
                    self.assertEqual(code, 0)
                    self.assertEqual(observed, expected)
                    self.assertEqual(m.effective_timeout(300), 300)

        for value in ("0", "-1", "abc"):
            with self.subTest(value=value), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as raised:
                    m.main(["--command-timeout", value])
                self.assertEqual(raised.exception.code, 2)

    def test_hosted_meson_tests_excludes_bare_and_qualified_freestanding(self) -> None:
        for prefix in ("", "lz4:"):
            with self.subTest(prefix=prefix):
                output = "\n".join(prefix + name for name in (
                    "checkFrame", "freestanding", "not-freestanding", "lz4-basic"
                )) + "\n\n"
                expected = [prefix + name for name in ("checkFrame", "not-freestanding", "lz4-basic")]
                self.assertEqual(m.hosted_meson_tests(output), expected)

if __name__ == "__main__":
    unittest.main()
