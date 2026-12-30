#!/usr/bin/env python3
"""YARPGen differential campaign: this compiler against Clang.

YARPGen (https://github.com/intel/yarpgen) is used only as a black-box
program generator. `yarpgen --std=c` writes driver.c, func.c and init.h:
a program free of undefined behaviour that prints a checksum of its
results. For each seed:

1. Clang builds the program at -O0 and at -O2 (the reference). The seed
   counts only if both builds run to completion and print the same thing.
2. This compiler turns driver.c and func.c into LLVM IR (-std=gnu11, since
   the generator emits `__attribute__((aligned))`), Clang links that IR at
   -O0 and at -O2, and each run must print the reference output.

With `--backend own` or `--backend own-O1`, step 2 builds each file with
this compiler's own x86-64 back end instead (`--backend=hcc -c`, at -O0 or
-O1, PLAN.md step 18), Clang links the two objects, and the single run
must print the reference output.

Results go to OUT/results.jsonl, one line per seed, and the totals to
OUT/SUMMARY.json. A failing seed keeps its sources, both outputs and a
repro.sh with the exact commands in OUT/fail/<seed>/. Re-running skips
seeds already in results.jsonl. One OUT directory holds one back end's
results (recorded in OUT/BACKEND).

Exit status: 0 when no seed in the range has a candidate-* status, 1
otherwise.

Usage (from the repository root, after `make`):

  scripts/fetch_yarpgen.sh
  python3 tools/yarpgen_campaign.py --seed-start 1 --count 200 --jobs 4 \\
      --out /tmp/yarpgen-campaign
  python3 tools/yarpgen_campaign.py --backend own-O1 --count 200 --jobs 4 \\
      --out /tmp/yarpgen-own-O1

--yarpgen defaults to the binary scripts/fetch_yarpgen.sh builds.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import resource
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPILE_TIMEOUT = 300
DEFAULT_YARPGEN = ROOT / "tests" / "external" / "yarpgen" / "bin" / "yarpgen"
BACKENDS = ("llvm", "own", "own-O1", "own-O2")
SOURCES = ("driver.c", "func.c")
# YARPGen's default array shapes give about one program in five a data
# segment of several to hundreds of gigabytes, which no run can map
# (seeds 1-24 of the pinned generator: 7 programs from 0.5 GB to 443 GB).
# Up to four dimensions keeps every program well under 1 GB (60 seeds
# checked), so nearly every seed is a comparison.
DEFAULT_YARPGEN_OPTIONS = ("--max-array-dims=4",)


def set_run_limits():
    """Generated programs may keep large arrays on the stack: allow 1 GiB of
    stack, and cap the address space at 4 GiB so one program cannot take
    the machine's memory. Set once in this process (before any worker
    thread starts) and inherited by every child: `preexec_fn` is not safe
    with threads."""
    resource.setrlimit(resource.RLIMIT_STACK, (1 << 30, 1 << 30))
    resource.setrlimit(resource.RLIMIT_AS, (4 << 30, 4 << 30))


def call(cmd, cwd, timeout):
    try:
        proc = subprocess.run(
            cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout,
            errors="replace",
        )
        return proc.returncode, proc.stdout, proc.stderr
    except subprocess.TimeoutExpired:
        return "timeout", "", ""


def tail(text, n=1500):
    return text[-n:]


def run_seed(seed, args):
    work = Path(tempfile.mkdtemp(prefix=f"yg{seed}-"))
    rec = {"seed": seed}
    try:
        code, _, err = call(
            [args.yarpgen, "--std=c", *args.yarpgen_options, f"--seed={seed}", "-o", str(work)],
            work, 120,
        )
        if code != 0:
            rec.update(status="generation-failed", detail=tail(err))
            return rec
        sources = list(SOURCES)
        ref = {}
        for opt in ("O0", "O2"):
            exe = work / f"clang-{opt}"
            code, _, err = call(
                [args.clang, f"-{opt}", "-w", "-mcmodel=medium", *sources, "-o", str(exe)],
                work, COMPILE_TIMEOUT,
            )
            if code != 0:
                rec.update(status="reference-build-failed", detail=tail(err))
                return rec
            code, out, err = call([str(exe)], work, args.timeout)
            if code != 0:
                rec.update(status="reference-run-failed", opt=opt, code=code)
                return rec
            ref[opt] = out
        if ref["O0"] != ref["O2"]:
            rec.update(status="reference-disagreement")
            return rec
        (work / "reference.out").write_text(ref["O0"])
        ref_out = ref["O0"]
        for cmd in candidate_compiles(args):
            code, _, err = call(cmd, work, COMPILE_TIMEOUT)
            if code == "timeout":
                rec.update(status="candidate-timeout", file=cmd[-3], stage="compile")
                return rec
            if code != 0:
                status = "candidate-crash-or-ice" if code != 1 else "candidate-rejects"
                rec.update(status=status, file=cmd[-3], code=code, detail=tail(err))
                return rec
        for opt, link_cmd in candidate_links(args):
            exe = link_cmd[-1]
            code, _, err = call(link_cmd, work, COMPILE_TIMEOUT)
            if code == "timeout":
                rec.update(status="candidate-timeout", opt=opt, stage="link")
                return rec
            if code != 0:
                status = "candidate-bad-ir" if args.backend == "llvm" else "candidate-link-failed"
                rec.update(status=status, opt=opt, detail=tail(err))
                return rec
            code, out, err = call([exe], work, args.timeout)
            if code == -9:
                # Killed from outside (memory pressure on a loaded machine):
                # run it once more before calling it a failure.
                code, out, err = call([exe], work, args.timeout)
            if code == "timeout":
                rec.update(status="candidate-timeout", opt=opt)
                return rec
            if code != 0 or out != ref_out:
                (work / "candidate.out").write_text(out)
                rec.update(
                    status="candidate-wrong-output", opt=opt, code=code,
                    expected=tail(ref_out, 200), got=tail(out, 200),
                )
                return rec
        rec.update(status="agreement")
        return rec
    finally:
        if rec.get("status") not in (None, "agreement", "reference-disagreement",
                                     "reference-run-failed"):
            dest = Path(args.out) / "fail" / str(seed)
            dest.mkdir(parents=True, exist_ok=True)
            for name in ("driver.c", "func.c", "init.h", "reference.out", "candidate.out"):
                if (work / name).is_file():
                    shutil.copy(work / name, dest / name)
            write_repro(dest, seed, args)
        shutil.rmtree(work, ignore_errors=True)


def candidate_compiles(args):
    """This compiler's commands for the two sources (run in the seed's
    directory). The source file is always the third item from the end."""
    cmds = []
    for src in SOURCES:
        if args.backend == "llvm":
            cmds.append([args.compiler, "--dump-ir", "-std=gnu11", src, "-o", src + ".ll"])
        else:
            level = ["-O2"] if args.backend == "own-O2" else (["-O1"] if args.backend == "own-O1" else [])
            cmds.append([args.compiler, "-std=gnu11", "--backend=hcc", *level, "-c",
                         src, "-o", src + ".o"])
    return cmds


def candidate_links(args):
    """(label, command) pairs that build the candidate executables; the
    executable is always the last item. The LLVM path lets Clang compile
    the IR at -O0 and at -O2; the own back end's objects are only linked."""
    if args.backend == "llvm":
        return [(opt, [args.clang, f"-{opt}", "-w", "-mcmodel=medium", "driver.c.ll",
                       "func.c.ll", "-o", f"./hcc-{opt}"]) for opt in ("O0", "O2")]
    return [(args.backend, [args.clang, "-w", "driver.c.o", "func.c.o", "-o", "./hcc-own"])]


def write_repro(dest, seed, args):
    """A shell script that repeats the failing comparison by hand. HCC and
    CLANG in the environment override the tools the campaign used."""
    lines = [
        "#!/bin/sh",
        f"# YARPGen seed {seed}, --backend {args.backend}; written by tools/yarpgen_campaign.py.",
        "# The sources beside this script are what the generator wrote; to make",
        f"# them again: yarpgen --std=c {' '.join(args.yarpgen_options)} --seed={seed} -o .",
        "set -eu",
        'cd "$(dirname "$0")"',
        f'HCC="${{HCC:-{args.compiler}}}"',
        f'CLANG="${{CLANG:-{args.clang}}}"',
        '"$CLANG" -O0 -w -mcmodel=medium driver.c func.c -o ./clang-O0',
        "./clang-O0 > reference.out",
    ]
    for cmd in candidate_compiles(args):
        lines.append(" ".join(['"$HCC"', *cmd[1:]]))
    for _, cmd in candidate_links(args):
        lines.append(" ".join(['"$CLANG"', *cmd[1:]]))
        # The campaign fails a candidate that exits non-zero even when its
        # output matches, so the script does too.
        lines.append(f"status=0; {cmd[-1]} > candidate.out || status=$?")
        lines.append("cmp reference.out candidate.out")
        lines.append('[ "$status" -eq 0 ] || { echo "candidate exit status $status"; exit 1; }')
        lines.append("echo SAME")
    path = dest / "repro.sh"
    path.write_text("\n".join(lines) + "\n")
    path.chmod(0o755)


def summarize(results, backend):
    """Totals by status from results.jsonl, as SUMMARY.json holds them."""
    totals = {}
    for line in results.read_text().splitlines() if results.is_file() else []:
        if line.strip():
            status = json.loads(line)["status"]
            totals[status] = totals.get(status, 0) + 1
    failures = sum(v for k, v in totals.items() if k.startswith("candidate-"))
    return {"backend": backend, "totals": dict(sorted(totals.items())),
            "compared": totals.get("agreement", 0) + failures,
            "agreement": totals.get("agreement", 0), "failures": failures}


def resolve_tool(path):
    """`path` made absolute when it names a file relative to here."""
    return os.path.abspath(path) if os.sep in path else path

def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--compiler", default=str(ROOT / "build" / "hcc"))
    parser.add_argument("--clang", default=os.environ.get("CLANG", "clang"))
    parser.add_argument("--yarpgen", default=str(DEFAULT_YARPGEN),
                        help="generator binary (default: the one scripts/fetch_yarpgen.sh builds)")
    parser.add_argument("--yarpgen-option", action="append", default=[],
                        help="extra generator option (repeatable), after the defaults")
    parser.add_argument("--no-default-yarpgen-options", action="store_true",
                        help=f"do not pass {' '.join(DEFAULT_YARPGEN_OPTIONS)}")
    parser.add_argument("--backend", choices=BACKENDS, default="llvm",
                        help="this compiler's IR linked by Clang at -O0 and -O2 (llvm), or its own "
                        "back end at -O0 (own) or -O1 (own-O1)")
    parser.add_argument("--seed-start", type=int, default=1)
    parser.add_argument("--count", type=int, default=100)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=int, default=60,
                        help="run timeout in seconds")
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    args.yarpgen_options = ([] if args.no_default_yarpgen_options
                            else list(DEFAULT_YARPGEN_OPTIONS)) + args.yarpgen_option
    # Each seed runs in its own temporary directory, so a relative tool
    # path must be made absolute first; a bare name is left to PATH.
    args.compiler = resolve_tool(args.compiler)
    args.clang = resolve_tool(args.clang)
    args.yarpgen = resolve_tool(args.yarpgen)

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    marker = out / "BACKEND"
    results = out / "results.jsonl"
    if marker.is_file():
        previous = marker.read_text().strip()
    elif results.is_file() and results.read_text().strip():
        previous = "llvm"  # results from before OUT/BACKEND existed are LLVM-path results
    else:
        previous = args.backend
    if previous != args.backend:
        parser.error(f"{out} holds results for --backend {previous}; "
                     f"use another --out for --backend {args.backend}")
    marker.write_text(args.backend + "\n")
    # Recorded seeds are not run again, so a resume must use the settings
    # they were run with: other generator options make other programs, and
    # the time limit is part of each seed's result.
    settings = {"timeout": args.timeout, "yarpgen_options": args.yarpgen_options}
    settings_file = out / "SETTINGS.json"
    if settings_file.is_file():
        previous_settings = json.loads(settings_file.read_text())
        if previous_settings != settings:
            parser.error(f"{out} was run with {previous_settings}; use the same settings or another --out")
    elif results.is_file() and results.read_text().strip():
        parser.error(f"{out} holds results whose settings were not recorded; use another --out")
    else:
        # Written once, before the first seed, and atomically: a resume
        # with the same settings leaves it alone.
        partial = settings_file.with_suffix(".json.tmp")
        partial.write_text(json.dumps(settings) + "\n")
        partial.replace(settings_file)
    done = set()
    if results.is_file():
        for line in results.read_text().splitlines():
            if line.strip():
                done.add(json.loads(line)["seed"])
    seeds = [s for s in range(args.seed_start, args.seed_start + args.count)
             if s not in done]
    if seeds:
        set_run_limits()
    totals = {}
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool, \
            results.open("a") as log:
        for rec in pool.map(lambda s: run_seed(s, args), seeds):
            log.write(json.dumps(rec) + "\n")
            log.flush()
            totals[rec["status"]] = totals.get(rec["status"], 0) + 1
            print(f"SEED {rec['seed']} {rec['status']}", flush=True)
    print(json.dumps(totals, indent=2))
    # The verdict covers every seed in the range, including those an
    # earlier run had already recorded.
    wanted = set(range(args.seed_start, args.seed_start + args.count))
    records = [json.loads(line) for line in results.read_text().splitlines() if line.strip()]
    bad = [rec for rec in records
           if rec["seed"] in wanted and rec["status"].startswith("candidate-")]
    summary = summarize(results, args.backend)
    summary["yarpgen_options"] = args.yarpgen_options
    summary["timeout"] = args.timeout
    (out / "SUMMARY.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(f"YARPGEN {args.backend}: {summary['compared']} compared, "
          f"{summary['agreement']} agreement, {summary['failures']} candidate failures")
    for rec in bad:
        print(f"FAILED seed {rec['seed']}: {rec['status']}", file=sys.stderr)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
