#!/usr/bin/env python3
"""Run the Package step of .github/workflows/release.yml with a fake binary.

It checks the contents of the archives for Linux, macOS and Windows without
building or downloading LLVM.
"""

import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def package_script():
    lines = (ROOT / ".github/workflows/release.yml").read_text().splitlines()
    start = lines.index("      - name: Package")
    run = next(i for i in range(start, len(lines)) if lines[i] == "        run: |")
    body = []
    for line in lines[run + 1:]:
        if line.strip() and not line.startswith("          "):
            break
        body.append(line)
    return textwrap.dedent("\n".join(body)) + "\n"


@unittest.skipUnless(
    sys.platform != "win32" and shutil.which("bash") and shutil.which("tar"),
    "runs the release workflow's bash packaging step on Linux or macOS",
)
class ReleasePackage(unittest.TestCase):
    def package(self, system, platform):
        temp = tempfile.TemporaryDirectory(prefix="hcc-release-package-")
        self.addCleanup(temp.cleanup)
        base = Path(temp.name)
        repo = base / "repo"
        repo.mkdir()
        tools = base / "tools"
        tools.mkdir()

        version = re.search(
            r'^version\s*=\s*"([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M
        ).group(1)
        exe = "hcc.exe" if system == "Windows" else "hcc"
        files = [
            "LICENSE", "README.md", "CHANGELOG.md", "SECURITY.md",
            "CONTRIBUTING.md", "STATUS.md", "DESIGN.md", "PLAN.md",
            "CODING_STANDARDS.md",
        ]
        for name in files:
            (repo / name).write_text(name + "\n")
        for directory in ["include", "lib", "docs", "man"]:
            (repo / directory).mkdir()
        shutil.copy(ROOT / "man/hcc.1", repo / "man/hcc.1")
        (repo / "include/stddef.h").write_text("")
        (repo / "lib/threads.c").write_text("")
        (repo / "docs/release-notes").mkdir()
        (repo / f"docs/release-notes/v{version}.md").write_text("release notes\n")

        binary = repo / "target/test-target/dist" / exe
        binary.parent.mkdir(parents=True)
        binary.write_text("fake binary\n")

        (repo / "scripts").mkdir()
        (repo / "scripts/bundle_llvm.py").write_text("")
        (repo / "build").mkdir()
        empty = repo / "build/llvm-content/lib"
        empty.mkdir(parents=True)
        with tarfile.open(repo / "build/windows-llvm.tar", "w") as tar:
            tar.add(empty, arcname="lib")

        # Use Python for the zip so the test does not depend on 7-Zip.
        fake_7z = tools / "7z"
        fake_7z.write_text(
            f"#!{sys.executable}\n"
            "import os, sys, zipfile\n"
            "archive, folder = sys.argv[-2], sys.argv[-1]\n"
            "with zipfile.ZipFile(archive, 'w') as z:\n"
            "    for base, _, names in os.walk(folder):\n"
            "        for name in names:\n"
            "            path = os.path.join(base, name)\n"
            "            z.write(path, path)\n"
        )
        fake_7z.chmod(0o755)

        values = {
            "steps.version.outputs.version": version,
            "matrix.name": platform,
            "matrix.rust_target": "test-target",
            "matrix.exe": exe,
            "runner.os": system,
        }

        def substitute(match):
            key = match.group(1).strip()
            if key not in values:
                raise AssertionError(f"unknown workflow expression: {key}")
            return values[key]

        script = re.sub(r"\$\{\{(.*?)\}\}", substitute, package_script())
        env = dict(os.environ)
        env["PATH"] = str(tools) + os.pathsep + env.get("PATH", "")
        env["GITHUB_STEP_SUMMARY"] = str(base / "summary")
        env["GITHUB_OUTPUT"] = str(base / "output")
        result = subprocess.run(
            ["bash", "-c", script], cwd=repo, env=env,
            text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

        name = f"hcc-{version}-{platform}"
        if system == "Windows":
            with zipfile.ZipFile(repo / "dist" / f"{name}.zip") as z:
                contents = {n: z.read(n) for n in z.namelist() if not n.endswith("/")}
        else:
            with tarfile.open(repo / "dist" / f"{name}.tar.gz", "r:gz") as tar:
                contents = {
                    m.name: tar.extractfile(m).read()
                    for m in tar.getmembers() if m.isfile()
                }
        return name, exe, contents

    def check_manual(self, system, platform):
        name, exe, contents = self.package(system, platform)
        self.assertIn(f"{name}/bin/{exe}", contents)
        manual = f"{name}/man/hcc.1"
        self.assertTrue(
            manual in contents, f"{platform} archive is missing man/hcc.1"
        )
        self.assertEqual(contents[manual], (ROOT / "man/hcc.1").read_bytes())

    def test_linux_archive_includes_manual(self):
        self.check_manual("Linux", "linux-x86_64")
        self.check_manual("Linux", "linux-arm64")

    def test_macos_archive_includes_manual(self):
        self.check_manual("macOS", "macos-arm64")

    def test_windows_zip_includes_manual(self):
        self.check_manual("Windows", "windows-x86_64")

    def test_smoke_test_checks_manual(self):
        smoke = (ROOT / "scripts/release_smoke.sh").read_text()
        self.assertIn('test -s "$prefix/man/hcc.1"', smoke)


if __name__ == "__main__":
    unittest.main()
