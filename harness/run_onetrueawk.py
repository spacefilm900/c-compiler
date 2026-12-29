#!/usr/bin/env python3
"""Build One True AWK with this compiler and with Clang, then compare.

scripts/build_onetrueawk.sh generates the parser with bison, builds
maketab with the host compiler, and compiles the awk sources at -O0.
The test is the upstream testdir plus bugs-fixed. testdir compares two
awk binaries. bugs-fixed compares each program's output. CI fails when
the two builds disagree, or when this compiler cannot build awk.

`--backend llvm-library --opt LEVEL` builds this compiler's awk through the
LLVM library (`hcc -c` and `hcc --llvm-driver=library --link`, PLAN.md
step 21), with no Clang on hcc's PATH; the Clang reference uses the same
level.

Env: CC_UNDER_TEST, CLANG, OTAWK_ROOT, OTAWK_REGRESS_TIMEOUT (seconds for
one testdir run, default 180; raise it under an emulator such as qemu).

With HCC_WINDOWS_TARGET and --backend llvm-library (see
windows_library.py) both builds use the small POSIX layer in
harness/onetrueawk_windows/. testdir's shell drivers need Unix, so this
script runs the t.* and p.* programs as Compare.t and Compare.p do;
The tt.* timing programs run over an input made the way Compare.tt makes
it. T.*, a set of Unix shell scripts, is not run. The generated parser and proctab.c must already
be in the source tree.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import llvm_library  # noqa: E402
from concurrent.futures import ThreadPoolExecutor  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
SRC = Path(os.environ.get("OTAWK_ROOT", ROOT / "tests" / "external" / "onetrueawk"))
BUILD = ROOT / "scripts" / "build_onetrueawk.sh"
REGRESS_TIMEOUT = float(os.environ.get("OTAWK_REGRESS_TIMEOUT", "180"))


def build(mode: str, dest: Path, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    try:
        return subprocess.run(
            [str(BUILD), mode, str(dest)],
            text=True,
            capture_output=True,
            stdin=subprocess.DEVNULL,
            timeout=300,
            check=False,
            env=env,
        )
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess(
            [str(BUILD), mode, str(dest)], 124, "", f"{mode} build timed out\n"
        )


def bugs_fixed(binary: Path) -> dict[str, tuple[int, bytes, bytes]]:
    """Run each bugs-fixed/*.awk the way that directory's REGRESS does.

    An optional `.in` file is an awk input operand, not stdin.
    """
    out: dict[str, tuple[int, bytes, bytes]] = {}
    for src in sorted((SRC / "bugs-fixed").glob("*.awk")):
        data = src.with_suffix(".in")
        cmd = [str(binary), "-f", str(src)]
        if data.is_file():
            cmd.append(str(data))
        proc = subprocess.run(
            cmd,
            capture_output=True,
            stdin=subprocess.DEVNULL,
            timeout=30,
            check=False,
        )
        # Diagnostics start with argv[0]. The two binaries live at
        # different paths, so strip that prefix before comparing.
        prefix = os.fsencode(binary) + b": "
        stderr = b"".join(
            b"awk: " + line[len(prefix) :] if line.startswith(prefix) else line
            for line in proc.stderr.splitlines(keepends=True)
        )
        out[src.name] = (proc.returncode, proc.stdout, stderr)
    return out


def bad_lines(text: str) -> list[str]:
    """Lines the upstream scripts use to report a mismatch.

    Some tests print the letters BAD as part of the program output, so the
    match is the whole line. ``T.main`` reports a failed ``-F`` check as
    ``bad: awk -F``. A golden-file test uses only ``$awk`` and can fail for
    the Clang build as well; that shared line is not a difference between
    the two binaries.
    """
    return [line for line in text.splitlines() if "BAD" in line or "bad:" in line]


def testdir_compare(clang_awk: Path, our_awk: Path) -> tuple[int, str]:
    """Use the upstream testdir driver with oldawk=clang and awk=ours."""
    env = os.environ.copy()
    env["oldawk"] = str(clang_awk)
    env["awk"] = str(our_awk)
    env["PATH"] = str(SRC / "testdir") + os.pathsep + env.get("PATH", "")
    proc = subprocess.run(
        [str(SRC / "testdir" / "REGRESS")],
        cwd=SRC / "testdir",
        text=True,
        capture_output=True,
        stdin=subprocess.DEVNULL,
        env=env,
        timeout=REGRESS_TIMEOUT,
        check=False,
    )
    text = proc.stdout + proc.stderr
    return proc.returncode, text


AWK_SOURCES = "awkgram.tab.c b.c main.c parse.c proctab.c tran.c lib.c run.c lex.c".split()
WINDOWS_LAYER = ROOT / "harness" / "onetrueawk_windows"


def build_windows(compile_cmd: list[str], link_cmd: list[str], dest: Path) -> subprocess.CompletedProcess[str]:
    """One AWK build for Windows. Each source is compiled after compat.h."""
    dest.mkdir(parents=True)
    flags = ["-std=c11", "-I", str(SRC), "-I", str(WINDOWS_LAYER)]
    if llvm_library.WINDOWS_MSVC:
        flags += ["-I", str(WINDOWS_LAYER / "msvc"), "-D_CRT_SECURE_NO_WARNINGS", "-D_CRT_NONSTDC_NO_WARNINGS"]
    else:
        flags.append("-D__USE_MINGW_ANSI_STDIO=1")
    units = [WINDOWS_LAYER / "random.c"]
    for name in AWK_SOURCES:
        unit = dest / name
        unit.write_text(f'#include "compat.h"\n#include "{(SRC / name).resolve().as_posix()}"\n')
        units.append(unit)

    def one(unit: Path) -> subprocess.CompletedProcess[str]:
        return subprocess.run([*compile_cmd, *flags, "-c", str(unit), "-o", str(dest / (unit.stem + ".o"))],
                              capture_output=True, text=True, errors="replace", timeout=300, check=False)

    with ThreadPoolExecutor(max_workers=os.cpu_count() or 2) as pool:
        done = list(pool.map(one, units))
    failed = [d for d in done if d.returncode != 0]
    if failed:
        return subprocess.CompletedProcess(compile_cmd, 1, "", "".join(d.stderr for d in failed))
    return subprocess.run([*link_cmd, "-o", str(dest / "awk"), *[str(dest / (u.stem + ".o")) for u in units],
                           *([] if llvm_library.WINDOWS_MSVC else ["-lm"])], capture_output=True, text=True, errors="replace", timeout=300, check=False)


def run_windows(binary: Path, args: list[str], cwd: Path) -> tuple[int, bytes, bytes]:
    try:
        proc = subprocess.run([str(binary), *args], cwd=cwd, capture_output=True, stdin=subprocess.DEVNULL,
                              timeout=120, check=False)
    except subprocess.TimeoutExpired:
        return -1, b"", b"timed out"
    # Diagnostics start with argv[0], which Wine spells as a Windows path.
    stderr = proc.stderr.replace(os.fsencode(binary), b"awk").replace(
        os.fsencode(f"{binary}.exe").replace(b"/", b"\\"), b"awk").replace(b"Z:awk", b"awk")
    return proc.returncode, proc.stdout, stderr


def timing_input(testdir: Path) -> bytes:
    """Compare.tt's input: td.1 twice, without its first 24 columns, in
    three and in two columns, then bib."""
    td, bib = (testdir / "td.1").read_bytes(), (testdir / "bib").read_bytes()
    lines = td.splitlines()
    trimmed = b"".join(line[24:] + b"\n" for line in lines)
    three = b"".join(b"\t".join([line] * 3) + b"\n" for line in lines)
    half = (len(lines) + 1) // 2
    two = b"".join(b"\t".join(lines[i::half]) + b"\n" for i in range(half))
    return td + td + trimmed + three + two + bib


def windows_main(level: str) -> int:
    for name in ("awkgram.tab.c", "awkgram.tab.h", "proctab.c"):
        if not (SRC / name).is_file():
            sys.exit(f"{SRC / name} is missing: generate it as scripts/build_onetrueawk.sh does")
    clang = os.environ.get("CLANG") or "clang"
    compiler = llvm_library.isolate(Path(os.environ.get("CC_UNDER_TEST") or ROOT / "build" / "hcc"), clang)
    src = SRC.resolve()
    with tempfile.TemporaryDirectory(prefix="otawk-", ignore_cleanup_errors=True) as tmp:
        work = Path(tmp).resolve()
        reference = build_windows([clang, f"-{level}", "-w"], [clang], work / "clang")
        built = build_windows([str(compiler), f"-{level}"], llvm_library.link_driver(compiler), work / "ccomp")
        if reference.returncode != 0:
            both = f"\nhcc also failed:\n{built.stdout}{built.stderr}" if built.returncode != 0 else ""
            sys.exit(f"clang failed to build One True AWK:\n{reference.stdout}{reference.stderr}{both}")
        if built.returncode != 0:
            print(f"One True AWK did not build with this compiler:\n{built.stdout}{built.stderr}")
            return 1
        cases: dict[str, list] = {}
        # Each side gets its own copy, since some programs write files.
        dirs = [work / "t-clang", work / "t-ccomp"]
        for d in dirs:
            shutil.copytree(src / "testdir", d)
            (d / "hcc.td").write_bytes(timing_input(d))
        # Compare prefixes rather than glob: Windows would also take T.* for t.*.
        for pat, data in (("t.*", ["test.data"]), ("p.*", ["test.countries", "test.countries"]),
                          ("tt.*", ["hcc.td"])):
            cases[f"testdir {pat}"] = [(p.name, ["-f", p.name, *data], dirs) for p in sorted(dirs[0].iterdir()) if p.name.startswith(pat[:-1])]
        cases["bugs-fixed"] = []
        for p in sorted((src / "bugs-fixed").glob("*.awk")):
            data = [str(p.with_suffix(".in"))] if p.with_suffix(".in").is_file() else []
            cases["bugs-fixed"].append((p.name, ["-f", str(p), *data], [work / "t-clang2", work / "t-ccomp2"]))
        for d in ("t-clang2", "t-ccomp2"):
            (work / d).mkdir()
        binaries = [work / "clang" / "awk", work / "ccomp" / "awk"]

        def side(index: int) -> list:
            # In order within a side, so files left by one program match.
            return [run_windows(binaries[index], args, where[index]) for group in cases.values()
                    for _, args, where in group]

        with ThreadPoolExecutor(max_workers=2) as pool:
            ref, ours = pool.map(side, (0, 1))
    at, bad = 0, 0
    for group, items in cases.items():
        agree = 0
        for name, _, _ in items:
            if ref[at] == ours[at] and ref[at][0] != -1:
                agree += 1
            else:
                bad += 1
                print(f"{group}: {name} differs: clang {str(ref[at])[:300]} ours {str(ours[at])[:300]}")
            at += 1
        print(f"{group}: {agree}/{len(items)} programs agree")
    ok = bad == 0 and any(rc == 0 for rc, _, _ in ref)
    print(f"ONETRUEAWK: {'PASS' if ok else 'FAIL'}")
    return 0 if ok else 1


def main() -> int:
    parser = argparse.ArgumentParser(description="Build One True AWK with this compiler and with Clang, then compare.")
    parser.add_argument("--backend", choices=["llvm", "own", llvm_library.BACKEND], default="llvm",
                        help="own: build this compiler's awk with hcc's own native back end; " + llvm_library.HELP)
    parser.add_argument("--opt", choices=["O0", "O1", "O2"], default=None,
                        help="with --backend llvm-library: the -O level (default O0); the Clang reference uses the same level")
    parser.add_argument("--own-opt", choices=["O0", "O1", "O2"], default=None,
                        help="with --backend own: the -O level (default O0); the Clang reference uses the same level")
    args = parser.parse_args()
    if args.own_opt and args.backend != "own":
        parser.error("--own-opt needs --backend own")
    library = args.backend == llvm_library.BACKEND
    if args.opt and not library:
        parser.error("--opt needs --backend llvm-library")
    level = (args.opt if library else args.own_opt) or "O0"
    clang_mode = "clang" if level == "O0" else f"clang-{level}"
    if library:
        our_mode = f"library-{level}"
    elif args.backend == "own":
        our_mode = f"own-{level}"
    else:
        our_mode = "ccomp"
    if not SRC.is_dir():
        sys.exit(f"One True AWK not found: {SRC}. Run scripts/fetch_onetrueawk.sh first.")
    if not (ROOT / "build" / "hcc").is_file() and not os.environ.get("CC_UNDER_TEST"):
        sys.exit("build/hcc not found. Run make first.")
    if library and llvm_library.WINDOWS:
        return windows_main(level)

    with tempfile.TemporaryDirectory(prefix="otawk-") as tmp:
        work = Path(tmp)
        clang_dir = work / "clang"
        our_dir = work / "ccomp"
        clang = build(clang_mode, clang_dir)
        if clang.returncode != 0:
            sys.stdout.write(clang.stdout)
            sys.stderr.write(clang.stderr)
            sys.exit("clang failed to build One True AWK")
        env = None
        if library:
            compiler = Path(os.environ.get("CC_UNDER_TEST") or ROOT / "build" / "hcc")
            wrapper = llvm_library.isolate(compiler, os.environ.get("CLANG") or "clang")
            env = {**os.environ, "CC_UNDER_TEST": str(wrapper)}
        ours = build(our_mode, our_dir, env)
        sys.stdout.write(ours.stdout)
        sys.stderr.write(ours.stderr)
        if ours.returncode != 0:
            print("\nOne True AWK did not build with this compiler.")
            print("The diagnostics above are language gaps, not edits to the awk sources.")
            return 1

        clang_awk = clang_dir / "awk"
        our_awk = our_dir / "awk"
        code, text = testdir_compare(clang_awk, our_awk)
        clang_code, clang_text = testdir_compare(clang_awk, clang_awk)
        bad = bad_lines(text)
        clang_bad = bad_lines(clang_text)
        if bad != clang_bad or code != clang_code:
            print("testdir disagreed with the clang-built awk:")
            only_ours = [line for line in bad if line not in clang_bad]
            only_clang = [line for line in clang_bad if line not in bad]
            if only_ours:
                print("only this compiler's awk:")
                print("\n".join(only_ours[:40]))
            if only_clang:
                print("only the clang-built awk:")
                print("\n".join(only_clang[:40]))
            if code != clang_code:
                print(f"testdir REGRESS exited {code}, clang-built awk exited {clang_code}")
            return 1
        if bad:
            print(
                f"testdir: both builds share {len(bad)} golden-file mismatches"
            )
            print("\n".join(bad))
        else:
            print("testdir: clang-built awk and this compiler's awk agree")

        try:
            clang_bugs = bugs_fixed(clang_awk)
            our_bugs = bugs_fixed(our_awk)
        except subprocess.TimeoutExpired as err:
            print(f"bugs-fixed timed out: {err}")
            return 1
        disagree = []
        for name in sorted(set(clang_bugs) | set(our_bugs)):
            if clang_bugs.get(name) != our_bugs.get(name):
                disagree.append(name)
        if disagree:
            print("bugs-fixed disagreed:")
            for name in disagree:
                print(f"  {name}")
            return 1
        print(f"bugs-fixed: {len(clang_bugs)} programs agree")
    return 0


if __name__ == "__main__":
    sys.exit(main())
