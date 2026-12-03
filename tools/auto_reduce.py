#!/usr/bin/env python3
"""Automatic test-case reduction for fuzzing and differential failures.

When Csmith, a layout or constant-folding fuzzer, or a harness run finds a
program on which this compiler and Clang disagree, this tool shrinks it to
a minimal reproduction, next to the failure. The runners call it with
`--reduce`; you can also run it by hand:

  python3 tools/auto_reduce.py failing.c --mode miscompile --std gnu11 \\
      --clang-flags '-I tests/external/csmith/src/runtime' \\
      --flags '-I tests/external/csmith/src/runtime' -o small.c
  python3 tools/auto_reduce.py failing.c --mode miscompile --backend own

Which reducer. C-Vise (`cvise`, https://github.com/marxin/cvise) when it is
installed, otherwise the in-tree `tools/reduce/reduce.py`. `--tool cvise`
and `--tool reduce` force one. C-Vise is used strictly as a black box: it
is run as a program and its source is not read. If it fails (for example
it is not installed properly), the in-tree reducer runs instead.

The interestingness test is the same for both: `tools/reduce/reduce.py
--check`, whose modes mirror the campaign classifiers. For `miscompile`:
Clang compiles the file without the undefined-behaviour warnings listed in
reduce.py and runs it; a sanitizer build (-fsanitize=address,undefined)
reports nothing and gives the same result; this compiler's build (LLVM IR
linked by Clang, or `--backend own`) gives a different exit status or
standard output. Clang is the oracle throughout. The other modes are
`ice`, `crash`, `reject` and `bad-ir` (see reduce.py's docstring).

The input is never modified. The result and a small JSON record (tool,
mode, sizes, time) are written next to the output path. Exit status: 0 on
success, 2 when the input is not interesting (the failure does not
reproduce with these options) or a tool is missing, 1 when no reducer
could finish.

Env: CVISE (default `cvise`), CC_UNDER_TEST, CLANG.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from dataclasses import asdict, dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REDUCE_PY = ROOT / "tools" / "reduce" / "reduce.py"
MODES = ("miscompile", "ice", "crash", "link-crash", "run-crash", "reject", "bad-ir", "accept", "cmd")
CVISE_TIME_LIMIT = 900.0
# Seconds the wrapper keeps in hand after reduce.py's own --time-limit, so
# the in-tree reducer can write the best result and exit before the kill.
REDUCE_PY_BACKSTOP_SLACK = 15.0


def reduce_py_internal_limit(time_limit: float) -> float:
    """The --time-limit handed to reduce.py: a little under the wrapper's
    kill, so that kill is only a backstop."""
    if time_limit <= 0:
        return 0.0
    if time_limit > 2 * REDUCE_PY_BACKSTOP_SLACK:
        slack = REDUCE_PY_BACKSTOP_SLACK
    else:
        # At least 0.3 s when the budget allows, so process exit and the
        # write of the result fit before the wrapper kill.
        slack = min(time_limit * 0.5, max(0.3, time_limit * 0.2))
    return max(0.0, time_limit - slack)


@dataclass
class Result:
    tool: str
    mode: str
    backend: str
    opt: str
    input: str
    output: str
    bytes_before: int
    bytes_after: int
    lines_before: int
    lines_after: int
    seconds: float
    note: str = ""


def find_cvise() -> str | None:
    """The C-Vise executable, or None when it is not installed."""
    name = os.environ.get("CVISE", "cvise")
    path = Path(name)
    if path.is_file() and os.access(path, os.X_OK):
        return str(path.resolve())
    return shutil.which(name)


def choose_tool(tool: str) -> str:
    """'cvise' or 'reduce' for a --tool of auto, cvise or reduce."""
    if tool == "reduce":
        return "reduce"
    have = find_cvise() is not None
    if tool == "cvise" and not have:
        raise SystemExit("cvise was asked for but is not installed (apt install cvise)")
    return "cvise" if have else "reduce"


def count_lines(text: str) -> int:
    return len(text.splitlines())


# --- Mapping from a runner's failure record to a reducer mode ---------------

MESSAGE_MODES = ("reject", "ice", "crash", "link-crash", "run-crash", "bad-ir")


def derive_message(text: str) -> str | None:
    """A short stable signature of the diagnostic in `text`, for reduce.py's
    --message, so a reduction cannot drift to a different bug (a Csmith
    program rejected for one reason can shrink to `;`, which a young compiler
    rejects for another). It is the wording of the first `error:` up to the
    first quote or digit ("invalid operands to"), or the Rust source file of a
    panic ("panicked at src/irgen.rs"). None when the text has neither."""
    panic = re.search(r"panicked at ([\w./-]+\.rs)", text)
    if panic:
        return f"panicked at {panic.group(1)}"
    error = re.search(r"error: ([^\n]*)", text)
    if error:
        words = re.split(r"['`\"0-9]", error.group(1), maxsplit=1)[0].strip()
        if len(words) >= 8:
            return words
    return None


def _with_message(mode: str, text: str) -> tuple[str, str | None]:
    return mode, derive_message(text) if mode in MESSAGE_MODES else None


def mode_from_detail(detail: str) -> tuple[str, str | None] | None:
    """(mode, --message) for a failure line of harness/run_csmith.py,
    or None when the failure is not something a reducer can keep (a timeout,
    an inconclusive run, an invalid Csmith program)."""
    low = detail.lower()
    if "panicked at" in low:
        return _with_message("crash", detail)
    if low.startswith("mismatch"):
        return "miscompile", None
    if low.startswith("clang rejected ir"):
        return _with_message("bad-ir", detail)
    match = re.match(r"compiler failed \((-?\d+)\)", low)
    if match:
        code = int(match.group(1))
        if code == 3:
            return _with_message("ice", detail)
        if code == 1:
            return _with_message("reject", detail)
        if code == 101 or code < 0 or code >= 128:  # a Rust panic, or killed by a signal
            return _with_message("crash", detail)
    return None


def mode_from_status(status: str, build_code: object = None,
                     stderr: str = "", *, link_code: object = None,
                     run_code: object = None) -> tuple[str, str | None] | None:
    """The same for a status of tools/csmith_campaign.py; `stderr` is that of
    the failing step (the build, Clang's link, or the run). A
    candidate-crash-or-ice result is a compile-time ice/crash when the
    build failed, `link-crash` when the build succeeded and the link died,
    and `run-crash` when the linked program died."""
    if status == "candidate-wrong-output":
        return "miscompile", None
    if status == "candidate-bad-ir":
        return _with_message("bad-ir", stderr)
    if status == "candidate-rejects-valid-gnu-c":
        return _with_message("reject", stderr)
    if status == "candidate-crash-or-ice":
        if build_code != 0 and build_code is not None:
            return _with_message("ice" if build_code == 3 else "crash", stderr)
        if link_code not in (0, None):
            return _with_message("link-crash", stderr)
        return _with_message("run-crash", stderr)
    return None


def mode_from_fuzz_reason(why: str) -> tuple[str, str | None, str] | None:
    """(mode, message, opt) for the reason text tools/layout_fuzz.py and
    tools/constfold_fuzz.py write beside a kept program ("rejects: ...",
    "crash: ...", "bad-ir -O2: ...", "wrong -O0: ...")."""
    head = why.split(":", 1)[0].split()
    if not head:
        return None
    if "-O2" in head:
        opt = "O2"
    elif "-O1" in head:
        opt = "O1"
    else:
        opt = "O0"
    kinds = {"rejects": "reject", "crash": "crash", "bad-ir": "bad-ir", "wrong": "miscompile"}
    if head[0] not in kinds:
        return None
    mode, message = _with_message(kinds[head[0]], why)
    return mode, message, opt


# --- Running a reducer -------------------------------------------------------

def reduce_py_args(mode: str, *, backend: str, opt: str, ref_opt: str | None, std: str, compiler: str,
                   clang: str, flags: str, clang_flags: str, message: str | None,
                   timeout: float, cmd: str | None, ub_check: bool) -> list[str]:
    """The reduce.py options that define the interestingness test."""
    args = ["--mode", mode, "--backend", backend, "--opt", opt, "--std", std,
            "--compiler", compiler, "--clang", clang, "--timeout", str(timeout)]
    if ref_opt:
        args += ["--ref-opt", ref_opt]
    # Equals form so a value that starts with '-' (for example -O2) is not
    # itself parsed as an option.
    if flags:
        args += [f"--flags={flags}"]
    if clang_flags:
        args += [f"--clang-flags={clang_flags}"]
    if message:
        args += [f"--message={message}"]
    if cmd:
        args += [f"--cmd={cmd}"]
    if not ub_check:
        args.append("--no-ub-check")
    return args


def is_interesting(path: Path, base: list[str]) -> bool:
    """True when `path` passes the interestingness test."""
    proc = subprocess.run([sys.executable, str(REDUCE_PY), str(path), "--check", "-q", *base],
                          capture_output=True, text=True)
    return proc.returncode == 0


def with_source_include(flags: str, directory: Path) -> str:
    """Prepend `-I<directory>` so a source copied into a work directory
    still finds headers that lived beside the original file. The directory
    is shell-quoted so a path with spaces stays one argument."""
    raw = f"-I{directory}"
    flag = "-I" + shlex.quote(str(directory))
    parts = shlex.split(flags or "")
    if raw in parts or flag in parts or str(directory) in parts:
        return flags or ""
    return f"{flag} {flags}".strip() if flags else flag


def _descendant_pids(root: int) -> list[int]:
    """PIDs of processes whose parent chain leads to `root`, via /proc.
    Includes children that called setsid (that does not change the parent)."""
    proc = Path("/proc")
    if not proc.is_dir():
        return []
    by_parent: dict[int, list[int]] = {}
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            text = (entry / "stat").read_text()
            close = text.rfind(")")
            ppid = int(text[close + 2:].split()[1])
        except (OSError, IndexError, ValueError):
            continue
        by_parent.setdefault(ppid, []).append(int(entry.name))
    found: list[int] = []
    stack = list(by_parent.get(root, []))
    while stack:
        pid = stack.pop()
        found.append(pid)
        stack.extend(by_parent.get(pid, []))
    return found


def _kill_one(pid: int) -> None:
    try:
        os.killpg(pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError, OSError):
        try:
            os.kill(pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError, OSError):
            pass


def _kill_tree(proc: subprocess.Popen) -> None:
    """Kill `proc`, its process group, and descendants that started a new
    session (so a looping candidate cannot outlive a timed-out reducer)."""
    for pid in reversed(_descendant_pids(proc.pid)):
        _kill_one(pid)
    _kill_one(proc.pid)
    try:
        proc.wait(timeout=2)
    except subprocess.TimeoutExpired:
        try:
            proc.kill()
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass


def _run_with_time_limit(cmd: list[str], *, cwd: Path | str | None,
                         time_limit: float) -> tuple[int | None, str, str, bool]:
    """Run `cmd`; on a time limit, kill the tree. Returns
    (returncode, stdout, stderr, timed_out)."""
    proc = subprocess.Popen(
        cmd, cwd=cwd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, text=True, start_new_session=True)
    try:
        stdout, stderr = proc.communicate(timeout=time_limit)
        return proc.returncode, stdout, stderr, False
    except subprocess.TimeoutExpired:
        _kill_tree(proc)
        stdout, stderr = proc.communicate()
        return proc.returncode, stdout or "", stderr or "", True


def write_test_script(directory: Path, name: str, base: list[str]) -> Path:
    """The program C-Vise runs on each candidate: it is run in a directory
    holding the candidate under its original file name, and exits 0 when the
    candidate is still interesting."""
    script = directory / "interesting.sh"
    quoted = " ".join(shlex.quote(item) for item in base)
    # Quote the candidate as a path relative to the work directory, so a
    # name with `$`, backticks or spaces is not expanded by the shell.
    candidate = shlex.quote("./" + name)
    script.write_text(
        "#!/bin/sh\n"
        f'exec {shlex.quote(sys.executable)} {shlex.quote(str(REDUCE_PY))} '
        f"{candidate} --check -q {quoted}\n")
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return script


def run_cvise(work_file: Path, base: list[str], jobs: int, timeout: float,
              time_limit: float) -> str:
    """Reduce `work_file` in place with C-Vise. Returns a note ('' on a
    normal finish, or what went wrong)."""
    script = write_test_script(work_file.parent, work_file.name, base)
    cmd = [find_cvise() or "cvise", "--n", str(jobs), "--tidy", "--shaddap",
           "--skip-interestingness-test-check", "--timeout", str(max(30, int(timeout * 4))),
           "--no-timing", str(script), work_file.name]
    try:
        code, stdout, stderr, timed_out = _run_with_time_limit(
            cmd, cwd=work_file.parent, time_limit=time_limit)
    except OSError as err:
        return f"cvise could not start: {err}"
    if timed_out:
        return f"cvise stopped after {time_limit:.0f} s; partial result kept"
    if code != 0:
        tail = (stderr or stdout).strip().splitlines()[-3:]
        return f"cvise exited {code}: {' | '.join(tail)}"
    return ""


def run_reduce_py(source: Path, output: Path, base: list[str], time_limit: float,
                  quiet: bool) -> str:
    # --time-limit is slightly under the wrapper timeout so reduce.py can
    # write the best result so far and exit 0; the wrapper kill is a backstop.
    internal = reduce_py_internal_limit(time_limit)
    cmd = [sys.executable, str(REDUCE_PY), str(source), "-o", str(output), "-q",
           f"--time-limit={internal}", *base]
    code, stdout, stderr, timed_out = _run_with_time_limit(
        cmd, cwd=None, time_limit=time_limit)
    if timed_out:
        # reduce.py checkpoints each accepted candidate to `output`, so a
        # kill during a still-running predicate can still keep progress.
        if output.is_file() and output.stat().st_size > 0:
            return ""
        return f"reduce.py stopped after {time_limit:g} s"
    if code != 0 or not output.is_file():
        return f"reduce.py exited {code}: {(stderr or stdout).strip()[-300:]}"
    return ""


def preprocess(source: Path, clang: str, std: str, clang_flags: str, out: Path) -> bool:
    """Write Clang's `-E` output for `source` to `out` (so the reduction is
    self-contained: no #include of Csmith's runtime header)."""
    proc = subprocess.run([clang, f"-std={std}", "-E", "-P", *shlex.split(clang_flags or ""),
                           f"-I{source.parent}", str(source)], capture_output=True, text=True)
    if proc.returncode != 0:
        return False
    out.write_text(proc.stdout)
    return True


def auto_reduce(source: Path, output: Path, mode: str, *, backend: str = "llvm",
                opt: str = "O0", ref_opt: str | None = None, std: str = "gnu11", compiler: str | None = None,
                clang: str | None = None, flags: str = "", clang_flags: str = "",
                message: str | None = None, tool: str = "auto", timeout: float = 10.0,
                jobs: int | None = None, time_limit: float = CVISE_TIME_LIMIT,
                cmd: str | None = None, ub_check: bool = True,
                do_preprocess: bool = False, quiet: bool = True) -> Result:
    """Reduce `source` into `output`. Raises ValueError when `source` is not
    interesting with these options, RuntimeError when no reducer finishes."""
    compiler = compiler or os.environ.get("CC_UNDER_TEST", str(ROOT / "build" / "hcc"))
    clang = clang or os.environ.get("CLANG", "clang")
    source, output = Path(source).resolve(), Path(output).resolve()
    flags = with_source_include(flags, source.parent)
    clang_flags = with_source_include(clang_flags, source.parent)
    base = reduce_py_args(mode, backend=backend, opt=opt, ref_opt=ref_opt, std=std,
                          compiler=str(Path(compiler).resolve()) if os.sep in compiler else compiler,
                          clang=clang, flags=flags, clang_flags=clang_flags, message=message,
                          timeout=timeout, cmd=cmd, ub_check=ub_check)
    started = time.monotonic()
    text = source.read_text(errors="surrogateescape")
    chosen = choose_tool(tool)
    with tempfile.TemporaryDirectory(prefix="auto-reduce-") as tmp:
        work = Path(tmp) / source.name
        if do_preprocess:
            if not preprocess(source, clang, std, clang_flags, work):
                raise RuntimeError("clang -E failed on the input")
        else:
            work.write_text(text, errors="surrogateescape")
        prepared = work.read_text(errors="surrogateescape")
        if not is_interesting(work, base):
            raise ValueError(
                f"{source.name}: not interesting for --mode {mode} --backend {backend} "
                f"(does the failure reproduce with these options?)")
        note = ""
        used = chosen
        if chosen == "cvise":
            note = run_cvise(work, base, jobs or min(4, os.cpu_count() or 1), timeout, time_limit)
            if note and not note.startswith("cvise stopped"):
                used = "reduce"  # C-Vise itself failed: fall back
            elif not is_interesting(work, base):
                note = (note + "; " if note else "") + "cvise result was not interesting"
                used = "reduce"
        if used == "reduce":
            if chosen == "cvise":
                note = (note + "; " if note else "") + "fell back to tools/reduce/reduce.py"
                work.write_text(prepared, errors="surrogateescape")
            fallback_dir = Path(tmp) / "fallback"
            fallback_dir.mkdir()
            tmp_out = fallback_dir / "out.c"
            problem = run_reduce_py(work, tmp_out, base, time_limit, quiet)
            if problem:
                raise RuntimeError(problem)
            shutil.copyfile(tmp_out, work)
        result_text = work.read_text(errors="surrogateescape")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(result_text, errors="surrogateescape")
    result = Result(used, mode, backend, opt, str(source), str(output), len(text.encode(errors="surrogateescape")),
                    len(result_text.encode(errors="surrogateescape")), count_lines(text),
                    count_lines(result_text), round(time.monotonic() - started, 1), note)
    output.with_suffix(".json").write_text(json.dumps(asdict(result), indent=2) + "\n")
    return result


def reduce_failure(source: Path, dest_dir: Path, name: str, mode: str, **kwargs) -> Result | None:
    """Reduce `source` into `dest_dir/<name>.reduced.c`. Never raises: the
    caller is a test runner that must report its own failure; returns None
    (after printing why) when nothing could be reduced."""
    dest = Path(dest_dir) / f"{name}.reduced.c"
    try:
        result = auto_reduce(Path(source), dest, mode, **kwargs)
    except (ValueError, RuntimeError, SystemExit, OSError) as err:
        print(f"reduce {name}: {err}", file=sys.stderr, flush=True)
        return None
    print(f"REDUCED {name}: {result.lines_before} lines, {result.bytes_before} bytes -> "
          f"{result.lines_after} lines, {result.bytes_after} bytes with {result.tool} in "
          f"{result.seconds} s: {result.output}", flush=True)
    return result


def reduce_fuzz_failures(kept: list[tuple[object, str]], fail_dir: Path, reduce_dir: Path | None,
                         *, std: str, compiler: str, clang: str, tool: str = "auto",
                         time_limit: float = CVISE_TIME_LIMIT, ref_opt: str = "O0",
                         backend: str = "llvm") -> int:
    """Reduce what tools/layout_fuzz.py or tools/constfold_fuzz.py kept:
    `kept` is a list of (seed, reason line), the programs are
    fail_dir/<seed>.c, and the results go to reduce_dir (default
    fail_dir/../reduced). Returns how many were reduced."""
    reduce_dir = Path(reduce_dir) if reduce_dir else Path(fail_dir).parent / "reduced"
    done = 0
    for seed, why in sorted(kept, key=lambda item: str(item[0])):
        picked = mode_from_fuzz_reason(why)
        if picked is None:
            continue
        mode, message, opt = picked
        result = reduce_failure(Path(fail_dir) / f"{seed}.c", reduce_dir, str(seed), mode,
                                backend=backend, opt=opt, ref_opt=ref_opt, std=std,
                                compiler=compiler, clang=clang,
                                message=message, tool=tool, time_limit=time_limit)
        done += result is not None
    return done


def add_reduce_options(parser: argparse.ArgumentParser, default_dir: str | None = None,
                       with_dir: bool = True) -> None:
    """The options the runners share."""
    group = parser.add_argument_group("automatic reduction")
    group.add_argument("--reduce", action="store_true",
                       help="shrink each new unexpected failure to a minimal program "
                       "(C-Vise if installed, else tools/reduce/reduce.py)")
    if with_dir:
        group.add_argument("--reduce-dir", type=Path,
                           default=Path(default_dir) if default_dir else None,
                           help="where reduced programs go"
                           + (f" (default {default_dir})" if default_dir else ""))
    group.add_argument("--reduce-tool", choices=("auto", "cvise", "reduce"), default="auto")
    group.add_argument("--reduce-time-limit", type=float, default=CVISE_TIME_LIMIT,
                       help="seconds one reduction may take (default %(default)s)")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0],
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("input", type=Path)
    p.add_argument("-o", "--output", type=Path, help="default INPUT.reduced.c")
    p.add_argument("--mode", required=True, choices=MODES)
    p.add_argument("--backend", choices=("llvm", "own"), default="llvm")
    p.add_argument("--opt", choices=("O0", "O1", "O2"), default="O0")
    p.add_argument("--ref-opt", choices=("O0", "O1", "O2"), help="Clang reference level (default: --opt)")
    p.add_argument("--std", choices=("c11", "gnu11"), default="gnu11")
    p.add_argument("--compiler", help="this compiler (default $CC_UNDER_TEST or build/hcc)")
    p.add_argument("--clang", help="the oracle (default $CLANG or clang)")
    p.add_argument("--flags", default="", help="extra flags for this compiler")
    p.add_argument("--clang-flags", default="", help="extra flags for Clang")
    p.add_argument("--message", help="text the relevant stderr must contain")
    p.add_argument("--cmd", help="for --mode cmd")
    p.add_argument("--tool", choices=("auto", "cvise", "reduce"), default="auto")
    p.add_argument("--timeout", type=float, default=10.0, help="seconds per test command")
    p.add_argument("--time-limit", type=float, default=CVISE_TIME_LIMIT)
    p.add_argument("--jobs", type=int, help="C-Vise worker count (default min(4, cores))")
    p.add_argument("--no-ub-check", dest="ub_check", action="store_false")
    p.add_argument("--preprocess", action="store_true",
                   help="reduce Clang's -E output, so the result has no #include of its own")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    output = args.output or args.input.with_suffix(".reduced.c")
    try:
        result = auto_reduce(
            args.input, output, args.mode, backend=args.backend, opt=args.opt, ref_opt=args.ref_opt, std=args.std,
            compiler=args.compiler, clang=args.clang, flags=args.flags, clang_flags=args.clang_flags,
            message=args.message, tool=args.tool, timeout=args.timeout, jobs=args.jobs,
            time_limit=args.time_limit, cmd=args.cmd, ub_check=args.ub_check,
            do_preprocess=args.preprocess)
    except ValueError as err:
        print(err, file=sys.stderr)
        return 2
    except RuntimeError as err:
        print(f"no reducer finished: {err}", file=sys.stderr)
        return 1
    print(f"{result.input}: {result.lines_before} lines, {result.bytes_before} bytes -> "
          f"{result.lines_after} lines, {result.bytes_after} bytes in {result.output} "
          f"({result.tool}, {result.seconds} s)" + (f" [{result.note}]" if result.note else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
