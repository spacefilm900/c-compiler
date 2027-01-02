#!/usr/bin/env python3
"""Build real unmodified open-source C projects with CC=hcc and compare with Clang.

This is the Step 25 acceptance harness. Each project is downloaded at a pinned
upstream release, checked against its SHA-256 digest, extracted unmodified into
a fresh working directory, configured and built with CC=<hcc> and with
CC=<clang> at each requested optimisation level (-O0, -O1, -O2), and its own
test suite is compared between the two builds.

Sources are cached in a gitignored directory (default: build/cc-acceptance/cache)
and tests/external/ is never touched.

Projects and build systems:
  - plain-make      (make)       self-contained two-file C program + Makefile
  - onetrueawk      (make)       One True AWK 20260426 (bugs-fixed + testdir)
  - lua             (make)       Lua 5.4.7 (lua-5.4.7-tests user suite)
  - quickjs         (make)       QuickJS 2026-06-04 (make test)
  - libjpeg         (autotools)  IJG libjpeg 9f (./configure && make check)
  - zlib-configure  (configure)  zlib 1.3.1 (./configure && make test)
  - cjson           (cmake)      cJSON 1.7.18 (ctest, 22 tests)
  - zlib-cmake      (cmake)      zlib 1.3.1 (ctest)
  - expat           (cmake)      Expat 2.6.4 (ctest)
  - lz4             (meson)      lz4 1.10.0 (meson test on hosted targets)

Preset groups for --projects:
  all          all 10 projects above
  ci           plain-make,libjpeg,cjson,lz4 (one per build system)
  own-backend  plain-make,onetrueawk,lua,quickjs (plain-make set for --backend=hcc)
  cmake        cjson,zlib-cmake,expat (Windows CMake set)

Timeouts:
  --command-timeout SECONDS sets the base time limit for project build and test
  commands (default: 300). By default, each command keeps its existing limit.
  Other values scale those limits in proportion: for example, 900 triples them.
  Download timeouts are unchanged.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import asdict, dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CACHE = ROOT / "build" / "cc-acceptance" / "cache"
DEFAULT_HCC = ROOT / "target" / "release" / ("hcc.exe" if os.name == "nt" else "hcc")
DEFAULT_COMMAND_TIMEOUT = 300
_command_timeout = DEFAULT_COMMAND_TIMEOUT


@dataclass(frozen=True)
class ArchiveSpec:
    name: str
    filename: str
    sha256: str
    urls: tuple[str, ...]


ARCHIVES: dict[str, ArchiveSpec] = {
    "onetrueawk": ArchiveSpec(
        name="One True AWK 20260426",
        filename="onetrueawk-5739fd79bcfc75ba7526773d0cf634521f8aca3c.tar.gz",
        sha256="14b636bec87f5817012d883b9b318e808eee28881a7b4388f92ef6b5f940d7ef",
        urls=(
            "https://github.com/onetrueawk/awk/archive/5739fd79bcfc75ba7526773d0cf634521f8aca3c.tar.gz",
        ),
    ),
    "lua": ArchiveSpec(
        name="Lua 5.4.7",
        filename="lua-5.4.7.tar.gz",
        sha256="9fbf5e28ef86c69858f6d3d34eccc32e911c1a28b4120ff3e84aaa70cfbf1e30",
        urls=(
            "https://www.lua.org/ftp/lua-5.4.7.tar.gz",
            "https://lua.org/ftp/lua-5.4.7.tar.gz",
        ),
    ),
    "lua-tests": ArchiveSpec(
        name="Lua 5.4.7 tests",
        filename="lua-5.4.7-tests.tar.gz",
        sha256="8a4898ffe4c7613c8009327a0722db7a41ef861d526c77c5b46114e59ebf811e",
        urls=(
            "https://www.lua.org/tests/lua-5.4.7-tests.tar.gz",
            "https://lua.org/tests/lua-5.4.7-tests.tar.gz",
        ),
    ),
    "quickjs": ArchiveSpec(
        name="QuickJS 2026-06-04",
        filename="quickjs-2026-06-04.tar.xz",
        sha256="b376e839b322978313d929fd20663b11ba58b75df5a46c126dd19ea2fa70ad2a",
        urls=(
            "https://bellard.org/quickjs/quickjs-2026-06-04.tar.xz",
        ),
    ),
    "libjpeg": ArchiveSpec(
        name="IJG libjpeg 9f",
        filename="jpegsrc.v9f.tar.gz",
        sha256="04705c110cb2469caa79fb71fba3d7bf834914706e9641a4589485c1f832565b",
        urls=(
            "https://www.ijg.org/files/jpegsrc.v9f.tar.gz",
        ),
    ),
    "zlib": ArchiveSpec(
        name="zlib 1.3.1",
        filename="zlib-1.3.1.tar.gz",
        sha256="9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23",
        urls=(
            "https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz",
            "https://zlib.net/fossils/zlib-1.3.1.tar.gz",
        ),
    ),
    "cjson": ArchiveSpec(
        name="cJSON 1.7.18",
        filename="cJSON-1.7.18.tar.gz",
        sha256="3aa806844a03442c00769b83e99970be70fbef03735ff898f4811dd03b9f5ee5",
        urls=(
            "https://github.com/DaveGamble/cJSON/archive/refs/tags/v1.7.18.tar.gz",
        ),
    ),
    "expat": ArchiveSpec(
        name="Expat 2.6.4",
        filename="expat-2.6.4.tar.gz",
        sha256="fd03b7172b3bd7427a3e7a812063f74754f24542429b634e0db6511b53fb2278",
        urls=(
            "https://github.com/libexpat/libexpat/releases/download/R_2_6_4/expat-2.6.4.tar.gz",
        ),
    ),
    "lz4": ArchiveSpec(
        name="lz4 1.10.0",
        filename="lz4-1.10.0.tar.gz",
        sha256="537512904744b35e232912055ccf8ec66d768639ff3abe5788d90d792ec5f48b",
        urls=(
            "https://github.com/lz4/lz4/releases/download/v1.10.0/lz4-1.10.0.tar.gz",
        ),
    ),
}

ALL_PROJECTS = (
    "plain-make",
    "onetrueawk",
    "lua",
    "quickjs",
    "libjpeg",
    "zlib-configure",
    "cjson",
    "zlib-cmake",
    "expat",
    "lz4",
)

GROUPS: dict[str, tuple[str, ...]] = {
    "all": ALL_PROJECTS,
    "ci": ("plain-make", "libjpeg", "cjson", "lz4"),
    "own-backend": ("plain-make", "onetrueawk", "lua", "quickjs"),
    "cmake": ("cjson", "zlib-cmake", "expat"),
}

BUILD_SYSTEMS: dict[str, str] = {
    "plain-make": "make",
    "onetrueawk": "make",
    "lua": "make",
    "quickjs": "make",
    "libjpeg": "autotools",
    "zlib-configure": "configure",
    "cjson": "cmake",
    "zlib-cmake": "cmake",
    "expat": "cmake",
    "lz4": "meson",
}


@dataclass
class RunResult:
    project: str
    build_system: str
    opt: str
    backend: str
    ok: bool
    detail: str
    duration_s: float


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def ensure_archive(key: str, cache_dir: Path) -> Path:
    spec = ARCHIVES[key]
    cache_dir.mkdir(parents=True, exist_ok=True)
    dest = cache_dir / spec.filename
    if dest.is_file():
        if sha256_file(dest) == spec.sha256:
            return dest
        dest.unlink()

    tmp = cache_dir / f".{spec.filename}.part.{os.getpid()}"
    last_err = ""
    for attempt in range(1, 5):
        for url in spec.urls:
            try:
                req = urllib.request.Request(url, headers={"User-Agent": "hcc-acceptance/1.0"})
                with urllib.request.urlopen(req, timeout=120) as resp, tmp.open("wb") as out:
                    shutil.copyfileobj(resp, out)
                digest = sha256_file(tmp)
                if digest != spec.sha256:
                    tmp.unlink(missing_ok=True)
                    raise RuntimeError(
                        f"SHA-256 mismatch for {spec.filename}: got {digest}, expected {spec.sha256}"
                    )
                tmp.replace(dest)
                return dest
            except Exception as exc:  # noqa: BLE001
                last_err = f"{url}: {exc}"
                tmp.unlink(missing_ok=True)
        time.sleep(attempt)
    raise RuntimeError(f"failed to download {spec.name}: {last_err}")


def extract_archive(archive: Path, dest: Path) -> Path:
    dest.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "r:*") as tf:
        try:
            tf.extractall(dest, filter="data")
        except TypeError:
            tf.extractall(dest)
    entries = [p for p in dest.iterdir() if not p.name.startswith(".")]
    if len(entries) == 1 and entries[0].is_dir():
        return entries[0]
    return dest


def positive_seconds(value: str) -> int:
    try:
        seconds = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError("must be a positive whole number of seconds") from None
    if seconds <= 0:
        raise argparse.ArgumentTypeError("must be a positive whole number of seconds")
    return seconds


def effective_timeout(timeout: int) -> int:
    return math.ceil(timeout * _command_timeout / DEFAULT_COMMAND_TIMEOUT)


def run_cmd(
    cmd: list[str],
    *,
    cwd: Path,
    env: dict[str, str] | None = None,
    timeout: int = 300,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    return subprocess.run(
        cmd,
        cwd=cwd,
        env=merged_env,
        text=True,
        capture_output=True,
        stdin=subprocess.DEVNULL,
        timeout=effective_timeout(timeout),
        check=False,
    )


def tail_output(proc: subprocess.CompletedProcess[str], n: int = 25) -> str:
    combined = (proc.stdout + "\n" + proc.stderr).strip().splitlines()
    return "\n".join(combined[-n:])


def same_executable(recorded: str, expected: Path) -> bool:
    rec = Path(recorded.strip())
    try:
        return rec.resolve() == expected.resolve()
    except OSError:
        return str(rec) == str(expected)


def verify_cmake_compiler(cache_file: Path, expected_cc: Path) -> tuple[bool, str]:
    if not cache_file.is_file():
        return False, f"missing {cache_file.name}"
    for line in cache_file.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith("CMAKE_C_COMPILER:"):
            _, _, val = line.partition("=")
            if same_executable(val, expected_cc):
                return True, val.strip()
            return False, f"CMake used {val.strip()!r}, expected {str(expected_cc)!r}"
    return False, "CMAKE_C_COMPILER not found in CMakeCache.txt"


def verify_meson_compiler(intro_file: Path, expected_cc: Path) -> tuple[bool, str]:
    if not intro_file.is_file():
        return False, f"missing {intro_file.name}"
    data = json.loads(intro_file.read_text(encoding="utf-8"))
    exelist = data.get("host", {}).get("c", {}).get("exelist", [])
    if not exelist:
        return False, "host.c.exelist missing in intro-compilers.json"
    if same_executable(exelist[0], expected_cc):
        return True, exelist[0]
    return False, f"Meson used {exelist[0]!r}, expected {str(expected_cc)!r}"


def verify_makefile_cc(makefile: Path, expected_cc: Path) -> tuple[bool, str]:
    if not makefile.is_file():
        return False, f"missing {makefile.name}"
    for line in makefile.read_text(encoding="utf-8", errors="replace").splitlines():
        m = re.match(r"^\s*CC\s*=\s*(.+?)\s*$", line)
        if m:
            val = m.group(1).strip()
            if same_executable(val, expected_cc):
                return True, val
            return False, f"Makefile CC={val!r}, expected {str(expected_cc)!r}"
    return False, "CC= not found in Makefile"


def make_compiler_wrapper(hcc: Path, backend: str, work_dir: Path) -> Path:
    if backend == "llvm":
        return hcc
    wrapper = work_dir / "hcc-own-backend"
    wrapper.write_text(f'#!/bin/sh\nexec "{hcc}" --backend=hcc "$@"\n', encoding="utf-8")
    wrapper.chmod(wrapper.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return wrapper


def run_plain_make(cc: Path, opt: str, work: Path, jobs: int) -> tuple[bool, str, str]:
    del jobs
    src = work / "proj"
    src.mkdir(parents=True)
    (src / "helper.h").write_text("int compute(int x, int y);\n", encoding="utf-8")
    (src / "helper.c").write_text(
        '#include "helper.h"\nint compute(int x, int y) { return x * 7 + y * 3; }\n',
        encoding="utf-8",
    )
    (src / "main.c").write_text(
        '#include <stdio.h>\n#include "helper.h"\n'
        'int main(void) { printf("%d\\n", compute(6, 5)); return 0; }\n',
        encoding="utf-8",
    )
    (src / "Makefile").write_text(
        "CFLAGS ?= -O2\n"
        "prog: main.o helper.o\n"
        "\t$(CC) $(CFLAGS) -o $@ $^\n"
        "main.o: main.c helper.h\n"
        "\t$(CC) $(CFLAGS) -c -o $@ $<\n"
        "helper.o: helper.c helper.h\n"
        "\t$(CC) $(CFLAGS) -c -o $@ $<\n",
        encoding="utf-8",
    )
    build = run_cmd(["make", f"CC={cc}", f"CFLAGS=-O{opt}"], cwd=src, timeout=120)
    if build.returncode != 0:
        return False, "", f"make failed:\n{tail_output(build)}"
    exe = src / ("prog.exe" if os.name == "nt" else "prog")
    run = run_cmd([str(exe)], cwd=src, timeout=30)
    if run.returncode != 0:
        return False, "", f"prog exited {run.returncode}: {run.stderr}"
    return True, run.stdout, "ok"


def compare_plain_make(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    del cache
    h_ok, h_out, h_msg = run_plain_make(hcc, opt, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_out, c_msg = run_plain_make(clang, opt, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    if h_out != c_out:
        return False, f"stdout mismatch: hcc={h_out!r} clang={c_out!r}"
    return True, "2-file Makefile output matches Clang"


def build_onetrueawk(cc: Path, opt: str, archive: Path, work: Path) -> tuple[bool, Path, str]:
    src = extract_archive(archive, work)
    # Build sequentially because awkgram.tab.h is generated by bison before C objects.
    build = run_cmd(
        ["make", f"CC={cc}", f"HOSTCC={cc}", f"CFLAGS=-O{opt}"],
        cwd=src,
        timeout=240,
    )
    if build.returncode != 0:
        return False, src, f"make failed:\n{tail_output(build)}"
    exe = src / "a.out"
    if not exe.is_file():
        return False, src, "a.out not produced"
    return True, src, "built"


def run_awk_bugs_fixed(binary: Path, bugs_dir: Path) -> dict[str, tuple[int, bytes, bytes]]:
    out: dict[str, tuple[int, bytes, bytes]] = {}
    prefix = os.fsencode(binary) + b": "
    for awk_file in sorted(bugs_dir.glob("*.awk")):
        data = awk_file.with_suffix(".in")
        cmd = [str(binary), "-f", awk_file.name]
        if data.is_file():
            cmd.append(data.name)
        proc = subprocess.run(
            cmd,
            cwd=bugs_dir,
            capture_output=True,
            stdin=subprocess.DEVNULL,
            timeout=effective_timeout(30),
            check=False,
        )
        stderr = b"".join(
            b"awk: " + line[len(prefix):] if line.startswith(prefix) else line
            for line in proc.stderr.splitlines(keepends=True)
        )
        out[awk_file.name] = (proc.returncode, proc.stdout, stderr)
    return out


def awk_regress_problems(proc: subprocess.CompletedProcess[str]) -> list[str]:
    problems: list[str] = []
    for line in (proc.stdout + "\n" + proc.stderr).splitlines():
        if "BAD" in line or "bad:" in line:
            problems.append(line)
        # Compare.tt prints only the diagnostic from cmp when outputs differ.
        elif "foo1 foo2 differ" in line or ("EOF on foo1" in line or "EOF on foo2" in line):
            problems.append(line)
        elif line.startswith("cmp:"):
            problems.append(line)
    return problems


def compare_onetrueawk(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    del jobs
    archive = ensure_archive("onetrueawk", cache)
    h_ok, h_src, h_msg = build_onetrueawk(hcc, opt, archive, work / "hcc")
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_src, c_msg = build_onetrueawk(clang, opt, archive, work / "clang")
    if not c_ok:
        return False, f"clang: {c_msg}"

    h_bin = h_src / "a.out"
    c_bin = c_src / "a.out"
    h_bugs = run_awk_bugs_fixed(h_bin, h_src / "bugs-fixed")
    c_bugs = run_awk_bugs_fixed(c_bin, c_src / "bugs-fixed")
    mismatches = [k for k in sorted(c_bugs) if h_bugs.get(k) != c_bugs[k]]
    if mismatches:
        return False, f"bugs-fixed mismatch on {mismatches[:5]}"

    # Run upstream testdir/REGRESS comparing hcc (awk) against clang (oldawk).
    testdir = h_src / "testdir"
    env = {
        "oldawk": str(c_bin),
        "awk": str(h_bin),
        "PATH": str(testdir) + os.pathsep + os.environ.get("PATH", ""),
    }
    reg_h = run_cmd([str(testdir / "REGRESS")], cwd=testdir, env=env, timeout=240)
    bad_h = awk_regress_problems(reg_h)
    if bad_h:
        # Compare against clang-vs-clang to filter any upstream golden-file-only noise.
        c_testdir = c_src / "testdir"
        c_env = {
            "oldawk": str(c_bin),
            "awk": str(c_bin),
            "PATH": str(c_testdir) + os.pathsep + os.environ.get("PATH", ""),
        }
        reg_c = run_cmd([str(c_testdir / "REGRESS")], cwd=c_testdir, env=c_env, timeout=240)
        bad_c = awk_regress_problems(reg_c)
        if bad_h != bad_c:
            return False, f"testdir REGRESS mismatch: hcc={bad_h[:5]} clang={bad_c[:5]}"

    return True, f"bugs-fixed ({len(c_bugs)}) and testdir REGRESS match Clang"


def build_and_test_lua(
    cc: Path,
    opt: str,
    src_archive: Path,
    tests_archive: Path,
    work: Path,
    jobs: int,
) -> tuple[bool, str]:
    src = extract_archive(src_archive, work / "src")
    tests = extract_archive(tests_archive, work / "tests")
    target = "macosx" if sys.platform == "darwin" else "linux"
    build = run_cmd(
        ["make", f"-j{jobs}", target, f"CC={cc}", f"MYCFLAGS=-O{opt}"],
        cwd=src,
        timeout=240,
    )
    if build.returncode != 0:
        return False, f"make {target} failed:\n{tail_output(build)}"
    lua_bin = src / "src" / "lua"
    test = run_cmd([str(lua_bin), "-e", "_U=true", "all.lua"], cwd=tests, timeout=240)
    if test.returncode != 0 or "final OK !!!" not in test.stdout:
        return False, f"all.lua failed (rc={test.returncode}):\n{tail_output(test)}"
    return True, "final OK !!!"


def compare_lua(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    src_archive = ensure_archive("lua", cache)
    tests_archive = ensure_archive("lua-tests", cache)
    h_ok, h_msg = build_and_test_lua(hcc, opt, src_archive, tests_archive, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_msg = build_and_test_lua(clang, opt, src_archive, tests_archive, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    return True, "lua-5.4.7-tests (_U=true) passed and matches Clang"


def build_and_test_quickjs(
    cc: Path,
    opt: str,
    archive: Path,
    work: Path,
    jobs: int,
) -> tuple[bool, str, str]:
    src = extract_archive(archive, work)
    # Override CFLAGS_OPT via recursive make variable so QuickJS's CFLAGS remain intact.
    common = [f"CC={cc}", f"HOST_CC={cc}", f"CFLAGS_OPT=$(CFLAGS) -O{opt}"]
    build = run_cmd(["make", f"-j{jobs}", *common], cwd=src, timeout=300)
    if build.returncode != 0:
        return False, "", f"make failed:\n{tail_output(build)}"
    test = run_cmd(["make", "test", *common], cwd=src, timeout=300)
    if test.returncode != 0:
        return False, "", f"make test failed (rc={test.returncode}):\n{tail_output(test)}"
    # Normalize the echoed compiler path so only actual test output and flags are compared.
    norm = test.stdout.replace(str(cc), "<CC>")
    return True, norm, "ok"


def compare_quickjs(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    archive = ensure_archive("quickjs", cache)
    h_ok, h_out, h_msg = build_and_test_quickjs(hcc, opt, archive, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_out, c_msg = build_and_test_quickjs(clang, opt, archive, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    if h_out != c_out:
        return False, "make test stdout differs from Clang"
    return True, "make test passed and stdout matches Clang"


LIBJPEG_OUTPUTS = (
    "testout.ppm",
    "testout.gif",
    "testout.bmp",
    "testout.jpg",
    "testoutp.ppm",
    "testoutp.jpg",
    "testoutt.jpg",
)


def build_and_test_libjpeg(
    cc: Path,
    opt: str,
    archive: Path,
    work: Path,
    jobs: int,
) -> tuple[bool, dict[str, bytes], str]:
    src = extract_archive(archive, work / "src")
    bld = work / "build"
    bld.mkdir(parents=True)
    conf = run_cmd(
        [str(src / "configure"), "--disable-shared"],
        cwd=bld,
        env={"CC": str(cc), "CFLAGS": f"-O{opt}"},
        timeout=240,
    )
    if conf.returncode != 0:
        return False, {}, f"configure failed:\n{tail_output(conf)}"
    cc_ok, cc_msg = verify_makefile_cc(bld / "Makefile", cc)
    if not cc_ok:
        return False, {}, f"compiler check failed: {cc_msg}"
    build = run_cmd(["make", f"-j{jobs}"], cwd=bld, timeout=240)
    if build.returncode != 0:
        return False, {}, f"make failed:\n{tail_output(build)}"
    check = run_cmd(["make", "check"], cwd=bld, timeout=120)
    if check.returncode != 0:
        return False, {}, f"make check failed:\n{tail_output(check)}"
    outputs = {name: (bld / name).read_bytes() for name in LIBJPEG_OUTPUTS}
    return True, outputs, "ok"


def compare_libjpeg(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    archive = ensure_archive("libjpeg", cache)
    h_ok, h_files, h_msg = build_and_test_libjpeg(hcc, opt, archive, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_files, c_msg = build_and_test_libjpeg(clang, opt, archive, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    diff = [name for name in LIBJPEG_OUTPUTS if h_files[name] != c_files[name]]
    if diff:
        return False, f"output bytes differ on {diff}"
    return True, f"make check passed; all {len(LIBJPEG_OUTPUTS)} output files match Clang byte-for-byte"


def build_and_test_zlib_configure(
    cc: Path,
    opt: str,
    archive: Path,
    work: Path,
    jobs: int,
) -> tuple[bool, str, str]:
    src = extract_archive(archive, work)
    conf = run_cmd(
        ["./configure"],
        cwd=src,
        env={"CC": str(cc), "CFLAGS": f"-O{opt}"},
        timeout=180,
    )
    if conf.returncode != 0:
        return False, "", f"./configure failed:\n{tail_output(conf)}"
    cc_ok, cc_msg = verify_makefile_cc(src / "Makefile", cc)
    if not cc_ok:
        return False, "", f"compiler check failed: {cc_msg}"
    build = run_cmd(["make", f"-j{jobs}"], cwd=src, timeout=180)
    if build.returncode != 0:
        return False, "", f"make failed:\n{tail_output(build)}"
    test = run_cmd(["make", "test"], cwd=src, timeout=180)
    if test.returncode != 0:
        return False, "", f"make test failed:\n{tail_output(test)}"
    lines = [ln for ln in test.stdout.splitlines() if "test" in ln.lower() or "hello" in ln.lower() or "ok" in ln.lower()]
    return True, "\n".join(lines), "ok"


def compare_zlib_configure(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    archive = ensure_archive("zlib", cache)
    h_ok, h_out, h_msg = build_and_test_zlib_configure(hcc, opt, archive, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_out, c_msg = build_and_test_zlib_configure(clang, opt, archive, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    if h_out != c_out:
        return False, f"make test summary differs:\nhcc:\n{h_out}\nclang:\n{c_out}"
    return True, "make test passed and matches Clang"


def parse_ctest_results(output: str) -> dict[str, str]:
    results: dict[str, str] = {}
    pat = re.compile(r"Test\s+#\d+:\s+(\S+)\s+\.+\s+(\S+)")
    for line in output.splitlines():
        m = pat.search(line)
        if m:
            results[m.group(1)] = m.group(2)
    return results


def build_and_test_cmake(
    cc: Path,
    opt: str,
    archive: Path,
    work: Path,
    jobs: int,
    extra_args: list[str],
    cmake_generator: str | None = None,
    target: str | None = None,
    extra_cflags: str = "",
) -> tuple[bool, dict[str, str], str]:
    src = extract_archive(archive, work / "src")
    bld = work / "build"
    cflags = f"-target {target} -O{opt}" if target else f"-O{opt}"
    if extra_cflags:
        cflags += f" {extra_cflags}"
    cmd = [
        "cmake",
        "-S",
        str(src),
        "-B",
        str(bld),
        f"-DCMAKE_C_COMPILER={cc.as_posix()}",
        f"-DCMAKE_C_FLAGS={cflags}",
        *extra_args,
    ]
    if cmake_generator:
        cmd.extend(["-G", cmake_generator])
    conf = run_cmd(cmd, cwd=work, timeout=240)
    if conf.returncode != 0:
        return False, {}, f"cmake configure failed:\n{tail_output(conf)}"
    cc_ok, cc_msg = verify_cmake_compiler(bld / "CMakeCache.txt", cc)
    if not cc_ok:
        return False, {}, f"compiler check failed: {cc_msg}"
    build = run_cmd(["cmake", "--build", str(bld), f"-j{jobs}"], cwd=work, timeout=300)
    if build.returncode != 0:
        return False, {}, f"cmake --build failed:\n{tail_output(build)}"
    test = run_cmd(["ctest", "--test-dir", str(bld), "--output-on-failure"], cwd=work, timeout=240)
    parsed = parse_ctest_results(test.stdout)
    if test.returncode != 0:
        return False, parsed, f"ctest failed (rc={test.returncode}):\n{tail_output(test)}"
    return True, parsed, "ok"


def compare_cmake_project(
    archive_key: str,
    extra_args: list[str],
    hcc: Path,
    clang: Path,
    opt: str,
    work: Path,
    cache: Path,
    jobs: int,
    cmake_generator: str | None = None,
    target: str | None = None,
    extra_cflags: str = "",
) -> tuple[bool, str]:
    archive = ensure_archive(archive_key, cache)
    h_ok, h_tests, h_msg = build_and_test_cmake(
        hcc, opt, archive, work / "hcc", jobs, extra_args, cmake_generator, target, extra_cflags
    )
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_tests, c_msg = build_and_test_cmake(
        clang, opt, archive, work / "clang", jobs, extra_args, cmake_generator, target, extra_cflags
    )
    if not c_ok:
        return False, f"clang: {c_msg}"
    if h_tests != c_tests:
        return False, f"ctest results differ: hcc={h_tests} clang={c_tests}"
    return True, f"ctest passed ({len(h_tests)}/{len(h_tests)}) and matches Clang"


def compare_cjson(
    hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int, cmake_generator: str | None = None, target: str | None = None
) -> tuple[bool, str]:
    windows = ("windows" in target or "mingw" in target) if target else os.name == "nt"
    # Unity disables weak set-up functions for Clang on Windows, and cJSON
    # supplies fallback functions only for MSVC. Give both compilers the same
    # Unity setting so the tests link with weak default functions.
    # Quotes keep the shell from interpreting the parentheses.
    extra_cflags = '"-DUNITY_WEAK_ATTRIBUTE=__attribute__((weak))"' if windows else ""
    return compare_cmake_project(
        "cjson",
        [
            # cJSON 1.7.18 asks for CMake 3.0, which CMake 4 no longer accepts.
            "-DCMAKE_POLICY_VERSION_MINIMUM=3.5",
            # Use the same flags for hcc and Clang. cJSON's custom flags otherwise
            # differ by compiler, and Clang rejects long long in C89 pedantic mode
            # on Windows, where long is 32-bit.
            "-DENABLE_CUSTOM_COMPILER_FLAGS=OFF",
            "-DENABLE_CJSON_TEST=ON", "-DENABLE_CJSON_UTILS=ON", "-DBUILD_SHARED_LIBS=OFF",
        ],
        hcc, clang, opt, work, cache, jobs, cmake_generator, target,
        extra_cflags=extra_cflags,
    )


def compare_zlib_cmake(
    hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int, cmake_generator: str | None = None, target: str | None = None
) -> tuple[bool, str]:
    return compare_cmake_project(
        "zlib", [], hcc, clang, opt, work, cache, jobs, cmake_generator, target
    )


def compare_expat(
    hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int, cmake_generator: str | None = None, target: str | None = None
) -> tuple[bool, str]:
    return compare_cmake_project(
        "expat",
        [
            "-DEXPAT_BUILD_DOCS=OFF",
            "-DEXPAT_BUILD_EXAMPLES=OFF",
            "-DEXPAT_BUILD_TESTS=ON",
            "-DEXPAT_SHARED_LIBS=OFF",
        ],
        hcc, clang, opt, work, cache, jobs, cmake_generator, target,
    )


def parse_meson_test_results(output: str) -> dict[str, str]:
    results: dict[str, str] = {}
    pat = re.compile(r"^\s*\d+/\d+\s+(\S+)\s+(OK|FAIL|SKIP|EXPECTEDFAIL|UNEXPECTEDPASS|TIMEOUT)\b")
    for line in output.splitlines():
        m = pat.match(line)
        if m:
            results[m.group(1)] = m.group(2)
    return results


def hosted_meson_tests(output: str) -> list[str]:
    # Older Meson lists bare test names; newer versions prefix the project name.
    tests = []
    for line in output.splitlines():
        name = line.strip()
        if name and name.rsplit(":", 1)[-1] != "freestanding":
            tests.append(name)
    return tests


def build_and_test_lz4(
    cc: Path,
    opt: str,
    archive: Path,
    work: Path,
    jobs: int,
) -> tuple[bool, dict[str, str], str]:
    src = extract_archive(archive, work / "src")
    bld = work / "build"
    setup = run_cmd(
        [
            "meson",
            "setup",
            str(bld),
            str(src / "build" / "meson"),
            f"-Doptimization={opt}",
            "-Dtests=true",
            "-Dprograms=true",
            "-Dcontrib=false",
            "-Dexamples=false",
        ],
        cwd=work,
        env={"CC": str(cc)},
        timeout=180,
    )
    if setup.returncode != 0:
        return False, {}, f"meson setup failed:\n{tail_output(setup)}"
    cc_ok, cc_msg = verify_meson_compiler(bld / "meson-info" / "intro-compilers.json", cc)
    if not cc_ok:
        return False, {}, f"compiler check failed: {cc_msg}"

    # List tests to find all hosted tests. On x86-64 Linux, upstream's
    # tests/freestanding.c uses inline assembly operands and -ffreestanding
    # (Step 20, out of scope for Step 25), so build hosted targets explicitly.
    tlist = run_cmd(["meson", "test", "-C", str(bld), "--list"], cwd=work, timeout=60)
    if tlist.returncode != 0:
        return False, {}, f"meson test --list failed:\n{tail_output(tlist)}"
    tests = hosted_meson_tests(tlist.stdout)

    intro = run_cmd(["meson", "introspect", "--targets", str(bld)], cwd=work, timeout=60)
    if intro.returncode != 0:
        return False, {}, f"meson introspect failed:\n{tail_output(intro)}"
    raw_targets = json.loads(intro.stdout)
    targets: list[str] = []
    for t in raw_targets:
        if t.get("name") == "freestanding":
            continue
        for fn in t.get("filename", []):
            targets.append(meson_target_path(fn, bld))

    build = run_cmd(["ninja", "-C", str(bld), f"-j{jobs}", *targets], cwd=work, timeout=300)
    if build.returncode != 0:
        return False, {}, f"ninja failed:\n{tail_output(build)}"

    test = run_cmd(
        ["meson", "test", "-C", str(bld), "--no-rebuild", "--print-errorlogs", *tests],
        cwd=work,
        timeout=300,
    )
    parsed = parse_meson_test_results(test.stdout)
    if len(parsed) != len(tests):
        return False, parsed, f"unexpected meson test output:\n{tail_output(test)}"
    return True, parsed, "ok"


def meson_target_path(filename: str, build_dir: Path) -> str:
    # macOS temporary folders are under /var, a symbolic link to /private/var.
    path = Path(filename)
    if not path.is_absolute():
        path = build_dir / path
    return os.path.relpath(path.parent.resolve() / path.name, build_dir.resolve())


def compare_lz4(hcc: Path, clang: Path, opt: str, work: Path, cache: Path, jobs: int) -> tuple[bool, str]:
    archive = ensure_archive("lz4", cache)
    h_ok, h_tests, h_msg = build_and_test_lz4(hcc, opt, archive, work / "hcc", jobs)
    if not h_ok:
        return False, f"hcc: {h_msg}"
    c_ok, c_tests, c_msg = build_and_test_lz4(clang, opt, archive, work / "clang", jobs)
    if not c_ok:
        return False, f"clang: {c_msg}"
    if h_tests != c_tests:
        return False, f"meson test results differ: hcc={h_tests} clang={c_tests}"
    passed = sum(1 for v in h_tests.values() if v == "OK")
    if passed == 0:
        return False, f"no meson tests passed: {h_tests}"
    return True, f"meson test matches Clang ({passed}/{len(h_tests)} OK; freestanding excluded as Step 20 inline asm)"


def run_one(
    project: str,
    hcc: Path,
    clang: Path,
    opt: str,
    backend: str,
    cache_dir: Path,
    work_root: Path,
    jobs: int,
    cmake_generator: str | None,
    target: str | None = None,
) -> RunResult:
    t0 = time.monotonic()
    pwork = work_root / f"{project}-O{opt}-{backend}"
    if pwork.exists():
        shutil.rmtree(pwork)
    pwork.mkdir(parents=True)

    cc = make_compiler_wrapper(hcc, backend, pwork)
    try:
        if project == "plain-make":
            ok, detail = compare_plain_make(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "onetrueawk":
            ok, detail = compare_onetrueawk(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "lua":
            ok, detail = compare_lua(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "quickjs":
            ok, detail = compare_quickjs(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "libjpeg":
            ok, detail = compare_libjpeg(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "zlib-configure":
            ok, detail = compare_zlib_configure(cc, clang, opt, pwork, cache_dir, jobs)
        elif project == "cjson":
            ok, detail = compare_cjson(cc, clang, opt, pwork, cache_dir, jobs, cmake_generator, target)
        elif project == "zlib-cmake":
            ok, detail = compare_zlib_cmake(cc, clang, opt, pwork, cache_dir, jobs, cmake_generator, target)
        elif project == "expat":
            ok, detail = compare_expat(cc, clang, opt, pwork, cache_dir, jobs, cmake_generator, target)
        elif project == "lz4":
            ok, detail = compare_lz4(cc, clang, opt, pwork, cache_dir, jobs)
        else:
            ok, detail = False, f"unknown project: {project}"
    except Exception as exc:  # noqa: BLE001
        ok, detail = False, f"exception: {exc}"
    elapsed = round(time.monotonic() - t0, 2)
    return RunResult(
        project=project,
        build_system=BUILD_SYSTEMS[project],
        opt=f"-O{opt}",
        backend=backend,
        ok=ok,
        detail=detail,
        duration_s=elapsed,
    )


def expand_projects(raw: str) -> list[str]:
    out: list[str] = []
    for item in raw.split(","):
        tok = item.strip()
        if not tok:
            continue
        if tok in GROUPS:
            for p in GROUPS[tok]:
                if p not in out:
                    out.append(p)
        elif tok in BUILD_SYSTEMS:
            if tok not in out:
                out.append(tok)
        else:
            raise SystemExit(f"unknown project or group: {tok!r} (try --list)")
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Run Step 25 real-project CC=hcc acceptance suite.")
    ap.add_argument("--compiler", type=Path, default=Path(os.environ.get("CC_UNDER_TEST", DEFAULT_HCC)))
    ap.add_argument("--clang", type=str, default=os.environ.get("CLANG", "clang"))
    ap.add_argument("--projects", default="ci", help="Comma-separated projects or groups (all, ci, own-backend, cmake).")
    ap.add_argument("--opt", default="0,1,2", help="Comma-separated optimisation levels (default: 0,1,2).")
    ap.add_argument("--backend", choices=("llvm", "hcc"), default="llvm", help="Compiler back-end (default: llvm).")
    ap.add_argument("--cache-dir", type=Path, default=DEFAULT_CACHE)
    ap.add_argument("--work-dir", type=Path, default=None)
    ap.add_argument("--cmake-generator", default=None, help="Optional CMake -G generator (e.g. Ninja).")
    ap.add_argument("--target", default=None, help="Optional target triple passed via -target (e.g. Windows MSVC/MinGW).")
    ap.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 2))
    ap.add_argument(
        "--command-timeout",
        type=positive_seconds,
        default=DEFAULT_COMMAND_TIMEOUT,
        metavar="SECONDS",
        help="Base time limit for project commands in seconds; shorter limits scale proportionally (default: 300).",
    )
    ap.add_argument("--json", type=Path, default=None, help="Write JSON results to this path.")
    ap.add_argument("--list", action="store_true", help="List available projects and groups, then exit.")
    args = ap.parse_args(argv)

    if args.list:
        print("Projects:")
        for p in ALL_PROJECTS:
            print(f"  {p:16s} ({BUILD_SYSTEMS[p]})")
        print("Groups:")
        for g, items in GROUPS.items():
            print(f"  {g:16s} {', '.join(items)}")
        return 0

    hcc = args.compiler.resolve()
    if not hcc.is_file():
        print(f"error: compiler not found: {hcc}", file=sys.stderr)
        return 2
    clang_found = shutil.which(args.clang) or (str(Path(args.clang).resolve()) if Path(args.clang).is_file() else None)
    if not clang_found:
        print(f"error: clang not found: {args.clang}", file=sys.stderr)
        return 2
    clang = Path(clang_found).resolve()

    projects = expand_projects(args.projects)
    opts = [o.strip().lstrip("-O") for o in args.opt.split(",") if o.strip()]
    if not projects:
        ap.error("--projects must name at least one project or group")
    if not opts:
        ap.error("--opt must name at least one optimisation level")
    if any(o not in ("0", "1", "2") for o in opts):
        ap.error("--opt accepts only 0, 1 and 2")

    temp_ctx: tempfile.TemporaryDirectory[str] | None = None
    if args.work_dir is not None:
        work_root = args.work_dir.resolve()
        work_root.mkdir(parents=True, exist_ok=True)
    else:
        temp_ctx = tempfile.TemporaryDirectory(prefix="hcc-cc-acceptance-")
        work_root = Path(temp_ctx.name)

    global _command_timeout
    previous_timeout = _command_timeout
    _command_timeout = args.command_timeout
    results: list[RunResult] = []
    try:
        for proj in projects:
            for opt in opts:
                print(f"==> {proj} ({BUILD_SYSTEMS[proj]}) -O{opt} [{args.backend}] ...", flush=True)
                res = run_one(
                    proj,
                    hcc,
                    clang,
                    opt,
                    args.backend,
                    args.cache_dir.resolve(),
                    work_root,
                    args.jobs,
                    args.cmake_generator,
                    args.target,
                )
                results.append(res)
                status = "PASS" if res.ok else "FAIL"
                print(f"    {status} ({res.duration_s:.1f}s): {res.detail}", flush=True)
    finally:
        _command_timeout = previous_timeout
        if temp_ctx is not None:
            temp_ctx.cleanup()

    passed = sum(1 for r in results if r.ok)
    print(f"\nSummary ({platform.system()} {platform.machine()}, backend={args.backend}): {passed}/{len(results)} passed")
    if args.json is not None:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps([asdict(r) for r in results], indent=2) + "\n", encoding="utf-8")

    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
