"""Tests for scripts/bundle_llvm.py and scripts/ci-library-mode.sh."""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import bundle_llvm  # noqa: E402


class Manifest(unittest.TestCase):
    def test_every_release_platform_is_pinned(self):
        manifest = bundle_llvm.load_manifest()
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertEqual(sorted(re.findall(r"- name: (\S+)\n\s+os:", workflow)), sorted(manifest["platforms"]))
        pins = list(manifest["notices"])
        for name, spec in manifest["platforms"].items():
            files = []
            for c in spec["components"]:
                pins.append(c)
                pins += c.get("notices", [])
                self.assertTrue(c["license"])
                if c["name"] in ("llvm", "compiler-rt"):
                    self.assertEqual(c["version"], manifest["llvm_version"], name)
                if c["kind"] in ("tar.zst", "tar.xz"):
                    self.assertTrue(c["notices"])
                files += list(c.get("files", {}).values()) + ([c["dest"]] if "dest" in c else [])
            self.assertEqual(len(files), len(set(files)))
            self.assertTrue(any("LLVM" in f for f in files))
            self.assertTrue(any("clang_rt" in f for f in files))
        dests = {n["dest"] for n in manifest["notices"]}
        self.assertLessEqual({"llvm/COPYRIGHT.regex", "llvm/BLAKE3-LICENSE", "compiler-rt/CREDITS.TXT"}, dests)
        for notice in manifest["notices"]:
            self.assertIn(f"/llvmorg-{manifest['llvm_version']}/", notice["url"])
        for pin in pins:
            self.assertTrue(pin["url"].startswith("https://"))
            self.assertRegex(pin["sha256"], "^[0-9a-f]{64}$")


class Files(unittest.TestCase):
    def test_paths_stay_inside(self):
        for bad in ("../x", "/x", "a/../../x", "C:/x", "a\\b"):
            with self.assertRaises(bundle_llvm.BundleError):
                bundle_llvm.inside(Path("/r"), bad)

    def test_leading_notice(self):
        self.assertEqual(bundle_llvm.leading_notice("/* Copyright X */\nint x;"), "/* Copyright X */\n")
        with self.assertRaises(bundle_llvm.BundleError):
            bundle_llvm.leading_notice("int x; /* Copyright X */")

    def test_macho_minimum(self):
        import struct
        header = struct.pack("<8I", 0xFEEDFACF, 0, 0, 6, 1, 24, 0, 0)
        with tempfile.TemporaryDirectory() as tmp:
            lib = Path(tmp) / "lib.dylib"
            lib.write_bytes(header + struct.pack("<6I", 0x32, 24, 1, 11 << 16, 15 << 16, 0))
            bundle_llvm.check_minimum([lib], "macos")
            lib.write_bytes(header + struct.pack("<6I", 0x32, 24, 1, (12 << 16) | (1 << 8), 15 << 16, 0))
            self.assertEqual(bundle_llvm.macho_minimum(lib.read_bytes()), "12.1")
            with self.assertRaises(bundle_llvm.BundleError):
                bundle_llvm.check_minimum([lib], "macos")

    def test_checksum_mismatch_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = hashlib.sha256(b"good").hexdigest()
            cached = Path(tmp) / f"{pin[:16]}-f"
            cached.write_bytes(b"good")
            self.assertEqual(bundle_llvm.fetch("https://example.invalid/f", pin, Path(tmp)), cached)
            cached.write_bytes(b"bad")
            with self.assertRaises(bundle_llvm.BundleError):
                bundle_llvm.fetch("https://example.invalid/f", pin, Path(tmp))


@unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("cc"), "needs Linux and cc")
class Closure(unittest.TestCase):
    def lib(self, libdir, name, source, *flags):
        src = libdir.parent / "x.c"
        src.write_text(source)
        subprocess.run(["cc", "-shared", "-fPIC", str(src), "-o", str(libdir / name), *flags], check=True)

    def test_closure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            libdir = root / "lib"
            libdir.mkdir()
            self.lib(libdir, "libdep.so", "int dep(void) { return 1; }")
            use = "int dep(void); int use(void) { return dep(); }"
            self.lib(libdir, "libuse.so", use, f"-L{libdir}", "-ldep", "-Wl,-rpath,$ORIGIN")
            bundle_llvm.check_closure(root, "linux")
            self.lib(libdir, "libuse.so", use, f"-L{libdir}", "-ldep", f"-Wl,-rpath,{libdir}")
            with self.assertRaises(bundle_llvm.BundleError):
                bundle_llvm.check_closure(root, "linux")
            self.lib(libdir, "libuse.so", use, f"-L{libdir}", "-ldep", "-Wl,-rpath,$ORIGIN")
            (libdir / "libdep.so").unlink()
            with self.assertRaises(bundle_llvm.BundleError):
                bundle_llvm.check_closure(root, "linux")

    def test_strip_and_versions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            libdir = root / "lib"
            libdir.mkdir()
            self.lib(libdir, "libv.so", '#include <stdio.h>\nstatic int hidden(void) { return puts("x"); }\n'
                                        'int shown(void) { return hidden(); }')
            lib = libdir / "libv.so"
            before = bundle_llvm.elf_versions(lib.read_bytes())
            self.assertIn("GLIBC", before)
            bundle_llvm.strip_linux(root)
            self.assertEqual(bundle_llvm.elf_versions(lib.read_bytes()), before)
            self.assertNotIn(b"hidden", lib.read_bytes())
            self.assertIn(b"shown", lib.read_bytes())
            saved = dict(bundle_llvm.LINUX_LIMITS)
            bundle_llvm.LINUX_LIMITS["GLIBC"] = "1.0"
            try:
                with self.assertRaises(bundle_llvm.BundleError):
                    bundle_llvm.check_minimum([lib], "linux")
            finally:
                bundle_llvm.LINUX_LIMITS.update(saved)


@unittest.skipUnless(shutil.which("git") and shutil.which("bash") and os.name == "posix", "needs git and bash")
class Mode(unittest.TestCase):
    def test_modes(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*args):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                                       "-c", "commit.gpgsign=false", *args], cwd=tmp, check=True,
                                      capture_output=True, text=True).stdout.strip()

            def mode(event, base):
                return subprocess.run(["bash", str(ROOT / "scripts/ci-library-mode.sh"), event, base], cwd=tmp,
                                      check=True, capture_output=True, text=True).stdout.strip()

            git("init", "-q")
            git("commit", "-q", "--allow-empty", "-m", "base")
            for path, on_pr, on_push in (("docs/a.txt", "skip", "skip"), ("README.md", "skip", "skip"),
                                         ("src/lexer.rs", "quick", "full"), ("src/link_coff.rs", "full", "full"),
                                         ("scripts/llvm_bundle.json", "full", "full"),
                                         (".github/workflows/step21-macos.yml", "full", "full")):
                base = git("rev-parse", "HEAD")
                (Path(tmp) / path).parent.mkdir(parents=True, exist_ok=True)
                (Path(tmp) / path).write_text("x")
                git("add", ".")
                git("commit", "-q", "-m", path)
                self.assertEqual((mode("pull_request", base), mode("push", base)), (on_pr, on_push), path)
            self.assertEqual(mode("workflow_dispatch", ""), "full")


if __name__ == "__main__":
    unittest.main()
