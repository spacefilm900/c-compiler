"""Unit tests for harness/run_cc_acceptance.py."""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import stat
import sys
import tempfile
import unittest
from pathlib import Path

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


if __name__ == "__main__":
    unittest.main()
