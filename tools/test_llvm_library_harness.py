#!/usr/bin/env python3
"""Tests for `--backend llvm-library` in the large-program harnesses.

Nothing is compiled: the harnesses' runners are replaced, and the commands
they would run are checked.
"""

from __future__ import annotations

import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "harness"))

import llvm_library  # noqa: E402
import run_doom  # noqa: E402
import run_lua  # noqa: E402
import run_onetrueawk  # noqa: E402
import run_quickjs  # noqa: E402
import run_sqlite  # noqa: E402
import run_tests  # noqa: E402
import run_cross  # noqa: E402
import run_zlib  # noqa: E402
import windows_library  # noqa: E402

LINK = ["--llvm-driver=library", "--link"]


def result() -> dict:
    return {"rc": 0, "stdout": b"", "stderr": b"", "seconds": 0.1, "timed_out": False}


class Commands(unittest.TestCase):
    def check_object(self, calls: list[list[str]], compiler: Path) -> None:
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][0], str(compiler))
        self.assertIn("-O2", calls[0])
        self.assertIn("-c", calls[0])
        self.assertNotIn("--backend=hcc", calls[0])
        self.assertNotIn("--backend=own", calls[0])
        self.assertEqual(calls[0][-2:], ["-o", "out/a.o"])

    def test_tuple_harnesses(self) -> None:
        cases = [
            (run_lua, lambda m: m.ours_obj(Path("a.c"), Path("out/a.o"), "O2", "gnu11", ["-DX"])),
            (run_doom, lambda m: m.ours_obj(Path("a.c"), Path("out/a.o"), "O2")),
            (run_sqlite, lambda m: m.ours_obj(Path("a.c"), Path("out/a.o"), "O2", "gnu11", Path("ir/a.ll"))),
        ]
        for module, build in cases:
            with self.subTest(module.__name__):
                calls: list[list[str]] = []
                sqlite = module is run_sqlite

                def fake(cmd, timeout, **kw):
                    calls.append(cmd)
                    return (0, "", 0.1, 1, False) if sqlite else (0, "", 0.1)

                with mock.patch.object(module, "run_text" if sqlite else "run", fake), \
                        mock.patch.object(module, "LLVM_LIBRARY", True):
                    self.assertEqual(build(module)["status"], "ok")
                    self.check_object(calls, module.COMPILER)
                    module.link([Path("out/a.o")], Path("out/prog"), ours=True)
                    module.link([Path("ref/a.o")], Path("ref/prog"))
                self.assertEqual(calls[1][:3], [str(module.COMPILER), *LINK])
                self.assertEqual(calls[2][0], module.CLANG)

    def test_dict_harnesses(self) -> None:
        cases = [
            (run_quickjs, lambda m: m.ours_obj(Path("a.c"), Path("out/a.o"), "O2", True)),
            (run_zlib, lambda m: m.ours_obj(Path("a.c"), Path("out/a.o"), "O2")),
        ]
        for module, build in cases:
            with self.subTest(module.__name__):
                calls: list[list[str]] = []

                def fake(cmd, timeout, **kw):
                    calls.append(cmd)
                    return result()

                with mock.patch.object(module, "run", fake), mock.patch.object(module, "LLVM_LIBRARY", True):
                    self.assertEqual(build(module)["status"], "ok")
                self.check_object(calls, module.COMPILER)

    def test_quickjs_links_its_own_programs_and_modules(self) -> None:
        calls: list[list[str]] = []

        def fake(cmd, timeout, **kw):
            calls.append(cmd)
            return result()

        with mock.patch.object(run_quickjs, "run", fake), mock.patch.object(run_quickjs, "LLVM_LIBRARY", True):
            run_quickjs.link([Path("a.o")], Path("a.so"), shared=True, ours=True)
            run_quickjs.link([Path("a.o")], Path("b"))
        self.assertEqual(calls[0][:4], [str(run_quickjs.COMPILER), *LINK, "-shared"])
        self.assertIn("-rdynamic", calls[0])
        self.assertEqual(calls[1][0], run_quickjs.CLANG)

    def test_zlib_links_its_own_programs(self) -> None:
        calls: list[list[str]] = []

        def fake(cmd, timeout, **kw):
            calls.append(cmd)
            return result()

        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(run_zlib, "run", fake), \
                mock.patch.object(run_zlib, "LLVM_LIBRARY", True):
            run_zlib.build("O0", Path(tmp), 2)
        links = {Path(c[c.index("-o") + 1]).parent.name: c for c in calls if "-c" not in c}
        self.assertEqual(links["ours-O0"][:3], [str(run_zlib.COMPILER), *LINK])
        self.assertEqual(links["clang-O0"][0], run_zlib.CLANG)

    def test_metadata_names_the_backend(self) -> None:
        for module, meta in ((run_lua, lambda: run_lua.metadata("gnu11")),
                             (run_sqlite, lambda: run_sqlite.metadata("gnu11")),
                             (run_doom, run_doom.metadata)):
            with mock.patch.object(module, "LLVM_LIBRARY", True):
                self.assertEqual(meta()["backend"], "llvm-library")

    def test_onetrueawk_builds_through_the_library(self) -> None:
        for argv, ref, ours in (([], "clang", "library-O0"), (["--opt", "O2"], "clang-O2", "library-O2")):
            with self.subTest(ours):
                builds: list[tuple[str, dict | None]] = []

                def fake_build(mode, dest, env=None):
                    builds.append((mode, env))
                    return subprocess.CompletedProcess([], 0, "", "")

                with tempfile.TemporaryDirectory() as tmp, \
                        mock.patch.dict(os.environ, {"CC_UNDER_TEST": "/x/hcc", "CLANG": "clang"}), \
                        mock.patch.object(sys, "argv", ["run_onetrueawk.py", "--backend", "llvm-library", *argv]), \
                        mock.patch.object(run_onetrueawk, "SRC", Path(tmp)), \
                        mock.patch.object(run_onetrueawk, "build", fake_build), \
                        mock.patch.object(run_onetrueawk, "testdir_compare", return_value=(0, "")), \
                        mock.patch.object(run_onetrueawk, "bugs_fixed", return_value={}), \
                        mock.patch.object(llvm_library, "isolate", return_value=Path("/w/hcc")) as isolate, \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(run_onetrueawk.main(), 0)
                isolate.assert_called_once_with(Path("/x/hcc"), "clang")
                self.assertEqual(builds[0], (ref, None))
                self.assertEqual(builds[1][0], ours)
                self.assertEqual(builds[1][1]["CC_UNDER_TEST"], "/w/hcc")

    def test_onetrueawk_opt_needs_the_library_backend(self) -> None:
        with mock.patch.object(sys, "argv", ["run_onetrueawk.py", "--opt", "O2"]), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as stop:
            run_onetrueawk.main()
        self.assertEqual(stop.exception.code, 2)


@unittest.skipUnless(sys.platform.startswith("linux"), "the LLVM library path is Linux only")
class Isolation(unittest.TestCase):
    def test_tool_names(self) -> None:
        self.assertEqual(llvm_library.tool_names("x86_64", "x86_64"), ["ld", "as"])
        self.assertEqual(llvm_library.tool_names("x86_64", "aarch64"),
                         ["aarch64-linux-gnu-ld", "aarch64-linux-gnu-as"])

    def test_wrapper_hides_clang(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for name in ("ld", "as", "clang"):
                (d / name).write_text("#!/bin/sh\nexit 0\n")
                (d / name).chmod(0o755)
            compiler = d / "compiler"
            compiler.write_text('#!/bin/sh\necho "$PATH"\necho "$HCC_LLVM"\necho "${HCC_CLANG-unset}"\necho "$@"\n')
            compiler.chmod(0o755)
            env = {"PATH": str(d), "HCC_LLVM": "/lib/libLLVM.so.19", "HCC_CLANG": str(d / "clang")}
            with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(io.StringIO()):
                wrapper = llvm_library.isolate(compiler, str(d / "clang"))
                out = subprocess.run([str(wrapper), "-c", "a b.c"], capture_output=True, text=True,
                                     check=True).stdout.splitlines()
            self.assertEqual(sorted(os.listdir(out[0])), ["as", "ld"])
            self.assertEqual(out[1:], ["/lib/libLLVM.so.19", "unset", "-c a b.c"])

    def test_cross_wrapper_builds_for_the_oracle_target(self) -> None:
        host = llvm_library.arch_of(os.uname().machine)
        target = "x86_64" if host == "aarch64" else "aarch64"
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for name in llvm_library.tool_names(host, target):
                (d / name).write_text("#!/bin/sh\nexit 0\n")
                (d / name).chmod(0o755)
            compiler = d / "compiler"
            compiler.write_text('#!/bin/sh\necho "$@"\n')
            compiler.chmod(0o755)
            with mock.patch.dict(os.environ, {"PATH": str(d), "HCC_LLVM": "/lib/libLLVM.so.19"}), \
                    mock.patch.object(llvm_library, "clang_triple", return_value=f"{target}-unknown-linux-gnu"), \
                    contextlib.redirect_stdout(io.StringIO()):
                wrapper = llvm_library.isolate(compiler, "clang")
                out = subprocess.run([str(wrapper), "-c", "a.c"], capture_output=True, text=True,
                                     check=True).stdout.strip()
            self.assertEqual(out, f"-target {target}-linux-gnu -c a.c")

    def test_other_targets_are_refused(self) -> None:
        for triple in ("riscv64-linux-gnu", "x86_64-pc-windows-msvc"):
            with self.subTest(triple), mock.patch.object(llvm_library, "clang_triple", return_value=triple), \
                    self.assertRaises(SystemExit) as stop:
                llvm_library.isolate(Path("/x/hcc"), "clang")
            self.assertIn("supports only", str(stop.exception.code))


class Windows(unittest.TestCase):
    def adapter(self, target, **kw):
        ours, theirs = ["-target", target], ["-target", target]
        return windows_library.Adapter("/w/hcc", "/b/hcc", ours, {"PATH": "/e"}, "clang", theirs, **kw)

    def test_routes_compilers_and_programs(self):
        a = self.adapter(windows_library.GNU, link_reference="gcc", runner=["wine"])
        self.assertEqual(a.rewrite(["/w/hcc", "-c", "a.c", "-o", "a.o"], None),
                         (["/b/hcc", "-target", windows_library.GNU, "-c", "a.c", "-o", "a.o"], {"PATH": "/e"}))
        self.assertEqual(a.rewrite(["clang", "-c", "a.c"], None)[0], ["clang", "-target", windows_library.GNU, "-c", "a.c"])
        self.assertEqual(a.rewrite(["clang", "--version"], None)[0], ["clang", "--version"])
        self.assertEqual(a.rewrite(["clang", "-o", "/w/p", "a.o"], None)[0], ["gcc", "-o", "/w/p.exe", "a.o"])
        cmd, env = a.rewrite([Path("/w/p"), "x"], {"K": "1"})
        self.assertEqual(cmd, ["wine", "/w/p.exe", "x"])
        self.assertEqual(env["K"], "1")
        self.assertEqual(a.rewrite(["git"], None), (["git"], None))

    def test_msvc_reference_link(self):
        a = self.adapter(windows_library.MSVC)
        self.assertEqual(a.rewrite(["clang", "a.o", "-o", "p"], None)[0][-3:], ["p.exe", "-Wl,/STACK:8388608", "-llegacy_stdio_definitions"])
        self.assertEqual(a.rewrite(["/w/hcc", "--link", "a.o", "-o", "p"], None)[0][-3:], ["-o", "p.exe", "-Wl,/STACK:8388608"])
        self.assertEqual(a.rewrite(["p"], None), (["p.exe"], None))

    def test_isolated_environment(self):
        with mock.patch.dict(os.environ, {"HCC_CLANG": "clang", "HCC_LD": "x", "KEEP": "1"}):
            env = windows_library.compiler_env("/e", "/lib", "/ld")
        self.assertEqual((env["PATH"], env["HCC_LLVM"], env["HCC_LD"], env["KEEP"]), ("/e", "/lib", "/ld", "1"))
        self.assertNotIn("HCC_CLANG", env)

    def test_toolchain_flags_and_library_names(self):
        with mock.patch.dict(os.environ, {"MINGW_SYSROOT": "R"}):
            self.assertEqual(windows_library.toolchain_flags(windows_library.GNU, native=True),
                             (["-target", windows_library.GNU, "-isysroot", "R"],
                              ["-target", windows_library.GNU, "--sysroot=R"]))
        with self.assertRaises(SystemExit):
            windows_library.toolchain_flags(windows_library.MSVC, native=False)
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, {"PATH": d}):
            (Path(d) / "LTO.dll").touch()
            self.assertIsNone(windows_library.llvm_dll("no-such-clang"))
            (Path(d) / "libLLVM-22.dll").touch()
            self.assertEqual(windows_library.llvm_dll("no-such-clang"), os.path.join(d, "libLLVM-22.dll"))

    def test_run_plain_and_exit_status(self):
        res = windows_library.run_plain([sys.executable, "-c", "print('hi')"], 30)
        self.assertEqual((res["rc"], res["stdout"].strip()), (0, b"hi"))
        res = windows_library.run_plain([sys.executable, "-c", "import time; time.sleep(30)"], 0.2)
        self.assertEqual((res["rc"], res["timed_out"]), (124, True))
        with mock.patch.object(windows_library, "ACTIVE", True):
            self.assertEqual(windows_library.exit_status(4294967295), 255)

    def test_core_harness_levels(self):
        target = windows_library.GNU
        self.assertNotIn("39_unsigned.c", run_cross.known_failures(target))
        with mock.patch.object(run_cross.win, "NATIVE", False):
            self.assertIn("39_unsigned.c", run_cross.known_failures(target, "O2"))
        tc = run_cross.Toolchain(target, Path("/w"))
        tc.library_env, tc.level = {"PATH": "/e"}, ["-O2"]
        with mock.patch.object(run_cross, "run", return_value=(0, b"", b"")) as run:
            run_cross.build_ours(tc, Path("a.c"), Path("a"), "c11")
            run_cross.build_ref(tc, Path("a.c"), Path("a"), "c11")
            tc.link(["a.o"], "a.ours")
            tc.link(["a.o"], "a.refbin")
        ours, ref, link, ref_link = [c.args[0] for c in run.call_args_list]
        self.assertIn("-O2", ours)
        self.assertIn("-c", ours)
        self.assertNotIn("-O2", ref)
        self.assertIn("--llvm-driver=library", link)
        self.assertNotIn("--llvm-driver=library", ref_link)

class QuietComparison(unittest.TestCase):
    NAME = "04_fp_compare_macros.c"
    QUIET = (0, b"1 1 0 2 50 14\n", b"")
    RAISED = (1, b"", b"")

    def cross(self, got, exp, target="aarch64-linux-gnu"):
        tc = run_cross.Toolchain(target, Path("/w"))
        results = {".mine": got, ".refbin": exp}
        with mock.patch.object(run_cross, "build_ours", return_value=("a.o", None)), \
                mock.patch.object(run_cross, "build_ref", return_value=("b.o", None)), \
                mock.patch.object(tc, "link", return_value=(0, b"", b"")), \
                mock.patch.object(tc, "execute", side_effect=lambda b: results[Path(b).suffix]):
            return run_cross.test(tc, Path(self.NAME), Path("/w"))

    def native(self, got, exp, triple="aarch64-unknown-linux-gnu"):
        def fake(cmd):
            if len(cmd) > 1:
                return (0, b"", b"")
            return got if cmd[0].endswith(".mine") else exp
        with mock.patch.object(run_tests, "TRIPLE", triple), \
                mock.patch.object(run_tests, "run", side_effect=fake):
            return run_tests.test(Path(self.NAME), Path("/w"))

    def test_c11_result_is_required_on_aarch64_linux(self):
        for check in (self.cross, self.native):
            self.assertIsNone(check(self.QUIET, self.RAISED))
            self.assertIsNone(check(self.QUIET, self.QUIET))
            self.assertIn("mismatch", check(self.RAISED, self.RAISED))
            self.assertIn("mismatch", check(self.RAISED, self.QUIET))
            self.assertIn("mismatch", check(self.QUIET, (2, b"", b"")))
            self.assertIn("mismatch", check((0, b"other\n", b""), self.RAISED))

    def test_other_targets_and_tests_follow_the_oracle(self):
        self.assertIsNone(self.native(self.RAISED, self.RAISED, "x86_64-pc-linux-gnu"))
        self.assertIsNone(self.native(self.RAISED, self.RAISED, "arm64-apple-darwin"))
        self.assertIn("mismatch", self.native(self.QUIET, self.RAISED, "x86_64-pc-linux-gnu"))
        self.assertEqual(
            run_cross.expected_result("aarch64-linux-gnu", "01_math_macros.c", self.RAISED),
            self.RAISED)


if __name__ == "__main__":
    unittest.main()
