"""Unit tests for harness/run_cc_acceptance.py."""

from __future__ import annotations

import hashlib
import re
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


if __name__ == "__main__":
    unittest.main()
