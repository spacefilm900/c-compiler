#!/usr/bin/env python3
"""Run the own back end's verification gates (PLAN.md step 18).

Every own-back-end milestone must pass these gates before it is offered
for review; docs/BACKEND_TESTING.md describes what each one checks, why,
and how long it takes. The gates run one after another; each gate's
programs use --jobs worker processes. Every gate writes its full output
to LOG_DIR/<gate>.log; LOG_DIR/SUMMARY.txt and LOG_DIR/summary.json
record the verdicts, the key result line of each gate and its run time.

Usage (from anywhere in the repository, on x86-64 Linux):

  scripts/backend_gates.py --fetch                 # every gate
  scripts/backend_gates.py --gate harness-own-o1 --gate lua
  scripts/backend_gates.py --skip csmith-campaign --skip yarpgen
  scripts/backend_gates.py --list

By default the compiler under test is build/hcc, built first with
`make`; --compiler PATH tests another binary (the cargo gates still
build and test the source tree). The o0-identity gate compares the -O0
assembly of the compiler under test with a baseline compiler built from
--identity-base (default origin/own-backend, the branch a milestone
merges into), or given by --identity-baseline-hcc.

A gate whose inputs are missing (Csmith, the GCC torture tests, Lua,
SQLite, DOOM, QuickJS, YARPGen) is reported as MISSING and fails the run;
--fetch runs the scripts/fetch_*.sh scripts it needs first.

Exit status: 0 when every selected gate passed, 1 otherwise, 2 for a
usage error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parent.parent
EXTERNAL = ROOT / "tests" / "external"


@dataclass(frozen=True)
class Input:
    """A test input fetched by a script, and how to tell it is present."""

    probe: Callable[[], bool]
    fetch: tuple[tuple[str, ...], ...]
    env: tuple[tuple[str, str], ...] = ()


def _glob(pattern: str) -> Callable[[], bool]:
    return lambda: any(EXTERNAL.glob(pattern))


INPUTS = {
    "csmith": Input(_glob("csmith/install/bin/csmith"), (("scripts/fetch_csmith.sh",),)),
    "torture": Input(_glob("gcc-torture/gcc"), (("scripts/fetch_gcc_torture.sh",),)),
    "lua": Input(_glob("lua/lua-*-tests/all.lua"), (("scripts/fetch_lua.sh",),)),
    "sqlite": Input(_glob("sqlite/*/sqlite3.c"), (("scripts/fetch_sqlite.sh",),)),
    "doom": Input(
        lambda: any(EXTERNAL.glob("doomgeneric/doomgeneric/doomgeneric.c"))
        and any(EXTERNAL.glob("freedoom/freedoom2.wad")),
        (("scripts/fetch_doomgeneric.sh",), ("scripts/fetch_freedoom.sh",)),
    ),
    # test262 is not needed by the gate, so it is not fetched.
    "quickjs": Input(_glob("quickjs/quickjs-*/quickjs.c"), (("scripts/fetch_quickjs.sh",),),
                     (("QUICKJS_NO_TEST262", "1"),)),
    "yarpgen": Input(_glob("yarpgen/bin/yarpgen"), (("scripts/fetch_yarpgen.sh",),)),
}
TOOLS = ("cargo", "python3", "clang", "gcc", "make", "git")


@dataclass
class Context:
    args: argparse.Namespace
    compiler: str
    log_dir: Path
    baseline: str | None = None
    notes: dict[str, str] = field(default_factory=dict)

    @property
    def jobs(self) -> str:
        return str(self.args.jobs)


Commands = Callable[[Context], list[list[str]]]
Check = Callable[[Context], "str | None"]


@dataclass(frozen=True)
class Gate:
    name: str
    title: str
    commands: Commands
    result: str  # regex for the line that sums up the gate's outcome
    inputs: tuple[str, ...] = ()
    check: Check | None = None


def py(*argv: str) -> list[str]:
    return [sys.executable, *argv]


def program_levels(ctx: Context) -> list[str]:
    return [f"--opt={opt}" for opt in ctx.args.program_opt]


def program(script: str, name: str) -> Commands:
    def commands(ctx: Context) -> list[list[str]]:
        out = ctx.log_dir / name
        return [py(script, "--backend", "own", *program_levels(ctx), "--jobs", ctx.jobs,
                   "--out", str(out), "--json", str(ctx.log_dir / f"{name}.json"))]
    return commands


def identity_commands(ctx: Context) -> list[list[str]]:
    baseline = ensure_baseline(ctx)
    extra = []
    if ctx.args.identity_expect_o0_change:
        extra.append("--expect-o0-change")
    if ctx.args.identity_expect_front_end_change:
        extra.append("--expect-front-end-change")
    return [py("tools/own_identity.py", baseline, ctx.compiler, "--jobs", ctx.jobs, *extra)]


def claim_campaign_dir(ctx: Context, out: Path) -> None:
    """The campaign tools resume: a seed with a result is not run again. A
    reused --log-dir must therefore hold results from this same compiler,
    or the gate would report another compiler's results."""
    marker = out / "COMPILER.sha256"
    digest = sha256(ctx.compiler)
    if out.is_dir() and any(out.iterdir()):
        if not marker.is_file() or marker.read_text().strip() != digest:
            raise RuntimeError(f"{out} holds results from another compiler; use a new --log-dir")
    out.mkdir(parents=True, exist_ok=True)
    marker.write_text(digest + "\n")


def csmith_campaign_commands(ctx: Context) -> list[list[str]]:
    out = ctx.log_dir / "csmith-campaign"
    claim_campaign_dir(ctx, out)
    return [py("tools/csmith_campaign.py", "--compiler", ctx.compiler, "--backend", "own-O1",
               "--seed-start", str(ctx.args.csmith_seed_start), "--count", str(ctx.args.csmith_count),
               "--discard-binaries", "--out", str(out))]


def csmith_range_totals(out: Path, seeds: range) -> dict[str, dict[str, int]]:
    """Totals by -O level and status over the requested seeds only: a
    reused log directory may also hold other seeds' results."""
    totals: dict[str, dict[str, int]] = {}
    for seed in seeds:
        for result in sorted((out / "seeds" / str(seed)).glob("*/result.json")):
            rec = json.loads(result.read_text())
            level = totals.setdefault(str(rec.get("opt", result.parent.name)), {})
            level[rec["status"]] = level.get(rec["status"], 0) + 1
    return totals


def csmith_campaign_check(ctx: Context) -> str | None:
    """csmith_campaign.py exits 0 whatever it finds, so the gate reads the
    results of the requested seeds itself. Any candidate-* result, a seed
    without a result, a generator failure, or no comparison at all fails
    the gate."""
    out = ctx.log_dir / "csmith-campaign"
    path = out / "SUMMARY.json"
    if not path.is_file():
        return f"{path} was not written"
    backend = json.loads(path.read_text()).get("backend", "own-O1")
    first, count = ctx.args.csmith_seed_start, ctx.args.csmith_count
    totals = csmith_range_totals(out, range(first, first + count))
    if not totals:
        return f"no results for seeds {first} to {first + count - 1}"
    lines, problem = [], None
    for opt, counts in totals.items():
        # The campaign keys its results by its own -O level, which is O0 for
        # the own back ends; name the back end the gate tested instead.
        label = backend if len(totals) == 1 else f"{backend} {opt}"
        bad = {k: v for k, v in counts.items() if k.startswith("candidate-") and v}
        reference = sum(v for k, v in counts.items() if not k.startswith("candidate-") and k != "agreement")
        done = sum(counts.values())
        lines.append(f"{label}: {counts.get('agreement', 0)} agreement / {sum(bad.values())} candidate failures"
                     f" / {reference} not comparable (reference or generator), {done} seeds")
        if bad:
            problem = f"candidate failures {bad}"
        elif counts.get("generation-failed"):
            problem = f"Csmith failed to generate {counts['generation-failed']} programs"
        elif not counts.get("agreement"):
            problem = "no program was compared"
        elif done < count:
            problem = f"only {done} of {count} seeds have a result"
    ctx.notes["csmith-campaign"] = "; ".join(lines)
    return problem


def yarpgen_range_totals(out: Path, seeds: range) -> dict[str, int]:
    """Totals by status over the requested seeds only (the last record of
    each seed counts)."""
    latest: dict[int, str] = {}
    results = out / "results.jsonl"
    for line in results.read_text().splitlines() if results.is_file() else []:
        if line.strip():
            rec = json.loads(line)
            if rec["seed"] in seeds:
                latest[rec["seed"]] = rec["status"]
    totals: dict[str, int] = {}
    for status in latest.values():
        totals[status] = totals.get(status, 0) + 1
    return totals


def yarpgen_check(ctx: Context) -> str | None:
    """Both levels must have printed their summary line; both lines go in
    the gate's note (the campaign's exit status already fails the gate on
    a candidate failure)."""
    log = ctx.log_dir / "yarpgen.log"
    lines = [ln.strip() for ln in log.read_text(errors="replace").splitlines() if ln.startswith("YARPGEN ")]
    ctx.notes["yarpgen"] = "; ".join(lines)
    if len(lines) != 2:
        return f"expected a YARPGEN summary line for each of the 2 levels, found {len(lines)}"
    # The campaign exits 0 when no program could be generated or built by
    # the reference, so check that the requested programs were compared.
    first, count = ctx.args.yarpgen_seed_start, ctx.args.yarpgen_count
    for backend, _ in YARPGEN_LEVELS:
        totals = yarpgen_range_totals(ctx.log_dir / f"yarpgen-{backend}", range(first, first + count))
        seeds = sum(totals.values())
        if totals.get("generation-failed"):
            return f"{backend}: YARPGen failed to generate {totals['generation-failed']} programs"
        if seeds < count:
            return f"{backend}: only {seeds} of {count} seeds have a result"
        if not totals.get("agreement"):
            return f"{backend}: no program was compared"
    return None


# Own -O0 code can run about 40 times slower than Clang's -O0 on a hot
# loop, so its runs get 300 s instead of the default 60 s.
YARPGEN_LEVELS = (("own", "300"), ("own-O1", "60"))


def yarpgen_commands(ctx: Context) -> list[list[str]]:
    for backend, _ in YARPGEN_LEVELS:
        claim_campaign_dir(ctx, ctx.log_dir / f"yarpgen-{backend}")
    return [py("tools/yarpgen_campaign.py", "--compiler", ctx.compiler, "--backend", backend,
               "--seed-start", str(ctx.args.yarpgen_seed_start), "--count", str(ctx.args.yarpgen_count),
               "--timeout", timeout, "--jobs", ctx.jobs, "--out", str(ctx.log_dir / f"yarpgen-{backend}"))
            for backend, timeout in YARPGEN_LEVELS]


GATES = (
    Gate("ci-form", "fmt, clippy, debug unit tests and doc links (the CI form)",
         lambda ctx: [["cargo", "fmt", "--check"],
                      ["cargo", "clippy", "--offline", "--all-targets", "--", "-D", "warnings"],
                      ["cargo", "test", "--offline", "--lib"],
                      py("tools/check_docs.py")],
         r"^test result: "),
    Gate("cargo-release", "release back-end unit tests, back-end programs and the phase-time guard",
         lambda ctx: [["cargo", "test", "--release", "--lib", "backend"],
                      ["cargo", "test", "--release", "--test", "backend_programs"],
                      ["cargo", "test", "--release", "--test", "own_time_phases"]],
         r"^test result: "),
    Gate("harness-own-o0", "differential harness, own back end at -O0",
         lambda ctx: [py("harness/run_tests.py", "--backend", "own")], r"passed"),
    Gate("harness-llvm", "differential harness, LLVM path",
         lambda ctx: [py("harness/run_tests.py")], r"passed"),
    Gate("harness-own-o1", "differential harness, own back end at -O1",
         lambda ctx: [py("harness/run_tests.py", "--backend", "own", "--own-opt", "O1")], r"passed"),
    Gate("torture-own-o0", "GCC torture execute tests, own back end at -O0",
         lambda ctx: [py("harness/run_gcc_torture.py", "--backend", "own", "--jobs", ctx.jobs)],
         r"passed, .* unexpected", ("torture",)),
    Gate("torture-own-o1", "GCC torture execute tests, own back end at -O1",
         lambda ctx: [py("harness/run_gcc_torture.py", "--backend", "own", "--own-opt", "O1",
                         "--jobs", ctx.jobs)],
         r"passed, .* unexpected", ("torture",)),
    Gate("csmith-ci-own-o0", "the fixed CI Csmith seeds, own back end at -O0",
         lambda ctx: [py("harness/run_csmith.py", "--backend", "own")], r"passed, .* seeds", ("csmith",)),
    Gate("csmith-ci-own-o1", "the fixed CI Csmith seeds, own back end at -O1",
         lambda ctx: [py("harness/run_csmith.py", "--backend", "own", "--own-opt", "O1")],
         r"passed, .* seeds", ("csmith",)),
    Gate("abi-fuzz", "random calling-convention pairs (with __int128), own back end at -O1",
         lambda ctx: [py("tools/abi_fuzz.py", "--int128", "--backend", "own", "--own-opt", "O1",
                         "--count", str(ctx.args.abi_count))],
         r"seeds agree"),
    Gate("constfold", "random constant expressions, folded and at run time, own back end",
         lambda ctx: [py("tools/constfold_fuzz.py", "--compiler", ctx.compiler, "--backend", "own",
                         "--count", str(ctx.args.constfold_count), "--jobs", ctx.jobs,
                         "--out", str(ctx.log_dir / "constfold"))],
         r"agreement"),
    Gate("lua", "Lua 5.4.7 and its test suite against Clang, own back end",
         program("harness/run_lua.py", "lua"), r"^LUA: ", ("lua",)),
    Gate("sqlite", "SQLite shell workloads against Clang, own back end",
         program("harness/run_sqlite.py", "sqlite"), r"^SQLITE: ", ("sqlite",)),
    Gate("doom", "DOOM demo frame hashes against Clang, own back end",
         program("harness/run_doom.py", "doom"), r"^DOOM: ", ("doom",)),
    Gate("o0-identity", "-O0 assembly identical to the baseline compiler's",
         identity_commands, r"^O0: ", ("lua", "sqlite", "doom")),
    Gate("csmith-campaign", "Csmith campaign, own back end at -O1, against GCC and Clang",
         csmith_campaign_commands, r"valid_comparisons", ("csmith",), csmith_campaign_check),
    Gate("quickjs", "QuickJS: qjsc bytecode and the test programs against Clang, own back end",
         program("harness/run_quickjs.py", "quickjs"), r"^QUICKJS: ", ("quickjs",)),
    Gate("yarpgen", "YARPGen campaign, own back end at -O0 and -O1, against Clang",
         yarpgen_commands, r"^YARPGEN ", ("yarpgen",), yarpgen_check),
)
GATE_NAMES = [g.name for g in GATES]


def run_logged(cmd: list[str], log, env: dict[str, str]) -> int:
    log.write(f"$ {' '.join(cmd)}\n")
    log.flush()
    proc = subprocess.run(cmd, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, env=env, check=False)
    log.write(f"[exit status {proc.returncode}]\n")
    log.flush()
    return proc.returncode


def ensure_baseline(ctx: Context) -> str:
    """The baseline compiler for o0-identity: given, or built once from the
    --identity-base revision and kept under build/backend-gates/baselines."""
    if ctx.baseline:
        return ctx.baseline
    if ctx.args.identity_baseline_hcc:
        ctx.baseline = str(Path(ctx.args.identity_baseline_hcc).resolve())
        ctx.notes["o0-identity"] = f"baseline {ctx.baseline}"
        return ctx.baseline
    rev = subprocess.run(["git", "rev-parse", "--verify", f"{ctx.args.identity_base}^{{commit}}"],
                         cwd=ROOT, capture_output=True, text=True, check=False)
    if rev.returncode != 0:
        raise RuntimeError(f"cannot resolve --identity-base {ctx.args.identity_base}: {rev.stderr.strip()}")
    sha = rev.stdout.strip()
    cache = ROOT / "build" / "backend-gates" / "baselines"
    hcc = cache / sha / "hcc"
    if not hcc.is_file():
        work = Path(tempfile.mkdtemp(prefix="hcc-baseline-"))
        try:
            subprocess.run(["git", "worktree", "add", "--detach", str(work / "src"), sha], cwd=ROOT,
                           check=True, capture_output=True)
            subprocess.run(["cargo", "build", "--release", "--manifest-path", str(work / "src" / "Cargo.toml"),
                            "--target-dir", str(cache / "target")], check=True, capture_output=True)
            hcc.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(cache / "target" / "release" / "hcc", hcc)
        finally:
            subprocess.run(["git", "worktree", "remove", "--force", str(work / "src")], cwd=ROOT,
                           capture_output=True, check=False)
            shutil.rmtree(work, ignore_errors=True)
    ctx.baseline = str(hcc)
    ctx.notes["o0-identity"] = f"baseline {ctx.args.identity_base} = {sha[:12]}"
    return ctx.baseline


def sha256(path: str) -> str:
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def fmt_time(seconds: float) -> str:
    minutes, secs = divmod(int(round(seconds)), 60)
    return f"{minutes}m{secs:02d}s"


def result_line(log_path: Path, pattern: str) -> str:
    lines = [ln.strip() for ln in log_path.read_text(errors="replace").splitlines() if re.search(pattern, ln)]
    return lines[-1] if lines else ""


def select(args: argparse.Namespace) -> list[Gate]:
    for name in args.gate + args.skip:
        if name not in GATE_NAMES:
            raise SystemExit(f"unknown gate {name!r}; --list shows the gates")
    chosen = [g for g in GATES if (not args.gate or g.name in args.gate) and g.name not in args.skip]
    if not chosen:
        raise SystemExit("no gate selected")
    return chosen


def parse_args(argv: list[str] | None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                 formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog="gates: " + ", ".join(GATE_NAMES))
    ap.add_argument("--list", action="store_true", help="list the gates and exit")
    ap.add_argument("--gate", action="append", default=[], metavar="NAME", help="run only this gate (repeatable)")
    ap.add_argument("--skip", action="append", default=[], metavar="NAME", help="leave this gate out (repeatable)")
    ap.add_argument("--compiler", help="the hcc binary under test (default: build/hcc, built by make)")
    ap.add_argument("--no-build", action="store_true", help="do not run make first")
    ap.add_argument("--fetch", action="store_true", help="fetch missing test inputs first (network)")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 2, help="parallel jobs inside each gate")
    ap.add_argument("--log-dir", type=Path,
                    help="where logs go (default build/backend-gates/<UTC date and time>)")
    ap.add_argument("--identity-base", default="origin/own-backend",
                    help="git revision whose compiler is the o0-identity baseline (default origin/own-backend)")
    ap.add_argument("--identity-baseline-hcc", help="use this binary as the o0-identity baseline instead")
    ap.add_argument("--identity-expect-o0-change", action="store_true",
                    help="o0-identity for a milestone that changes -O0 by design: "
                         "-O0 may differ, -O1 must be identical")
    ap.add_argument("--identity-expect-front-end-change", action="store_true",
                    help="o0-identity for a milestone that changes the front end's IR by design: "
                         "-O0 and -O1 may differ (counted); an accept mismatch still fails")
    ap.add_argument("--program-opt", action="append", choices=["O0", "O1"],
                    help="own back-end level for lua, sqlite, doom and quickjs (repeatable; default O1)")
    ap.add_argument("--csmith-count", type=int, default=1000, help="csmith-campaign seeds (default 1000)")
    ap.add_argument("--csmith-seed-start", type=int, default=1, help="first csmith-campaign seed (default 1)")
    ap.add_argument("--yarpgen-count", type=int, default=300, help="yarpgen seeds per level (default 300)")
    ap.add_argument("--yarpgen-seed-start", type=int, default=1, help="first yarpgen seed (default 1)")
    ap.add_argument("--abi-count", type=int, default=1000, help="abi-fuzz seeds (default 1000)")
    ap.add_argument("--constfold-count", type=int, default=2000, help="constfold programs (default 2000)")
    args = ap.parse_args(argv)
    args.program_opt = args.program_opt or ["O1"]
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.list:
        for g in GATES:
            needs = f"  [needs {', '.join(g.inputs)}]" if g.inputs else ""
            print(f"{g.name:18} {g.title}{needs}")
        return 0
    gates = select(args)
    missing_tools = [t for t in TOOLS if not shutil.which(t)]
    if missing_tools:
        print(f"missing tools on PATH: {', '.join(missing_tools)}", file=sys.stderr)
        return 2

    stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%SZ")
    log_dir = (args.log_dir or ROOT / "build" / "backend-gates" / stamp).resolve()
    log_dir.mkdir(parents=True, exist_ok=True)
    summary_txt = log_dir / "SUMMARY.txt"
    summary_txt.write_text("")

    def say(line: str) -> None:
        print(line, flush=True)
        with summary_txt.open("a") as f:
            f.write(line + "\n")

    env = dict(os.environ)
    if args.compiler:
        compiler = str(Path(args.compiler).resolve())
    else:
        compiler = str(ROOT / "build" / "hcc")
        if not args.no_build:
            with (log_dir / "build.log").open("w") as log:
                if run_logged(["make"], log, env) != 0:
                    print(f"make failed; see {log_dir / 'build.log'}", file=sys.stderr)
                    return 1
    if not Path(compiler).is_file():
        print(f"compiler not found: {compiler}", file=sys.stderr)
        return 2
    env["CC_UNDER_TEST"] = compiler
    ctx = Context(args, compiler, log_dir)

    head = subprocess.run(["git", "rev-parse", "--short=12", "HEAD"], cwd=ROOT, capture_output=True,
                          text=True, check=False).stdout.strip()
    say(f"=== own back-end gates at {head or '(no git)'}, "
        f"{datetime.now(timezone.utc).strftime('%Y-%m-%d %H:%M:%S UTC')} ===")
    say(f"compiler {compiler} (sha256 {sha256(compiler)[:16]}), jobs {args.jobs}, logs {log_dir}")

    records = []
    for gate in gates:
        start = time.monotonic()
        log_path = log_dir / f"{gate.name}.log"
        status, detail = "OK", ""
        with log_path.open("w") as log:
            log.write(f"=== {gate.name}: {gate.title} ===\n")
            absent = [i for i in gate.inputs if not INPUTS[i].probe()]
            if absent and args.fetch:
                for name in absent:
                    inp = INPUTS[name]
                    fetch_env = dict(env, **dict(inp.env))
                    for cmd in inp.fetch:
                        run_logged(list(cmd), log, fetch_env)
                absent = [i for i in gate.inputs if not INPUTS[i].probe()]
            if absent:
                hint = "; ".join(" && ".join(" ".join(c) for c in INPUTS[i].fetch) for i in absent)
                status, detail = "MISSING", f"inputs {', '.join(absent)} not found: run {hint} (or --fetch)"
                log.write(detail + "\n")
            else:
                try:
                    for cmd in gate.commands(ctx):
                        code = run_logged(cmd, log, env)
                        if code != 0:
                            status, detail = "FAIL", f"exit status {code} from {' '.join(cmd[:3])}"
                            break
                except (RuntimeError, subprocess.CalledProcessError) as exc:
                    status, detail = "FAIL", f"setup failed: {exc}"
                    log.write(detail + "\n")
        if status == "OK" and gate.check:
            try:
                problem = gate.check(ctx)
            except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
                # A truncated or malformed record (a run killed mid-write)
                # fails this gate; the other gates still run.
                problem = f"could not read the results: {exc!r}"
            if problem:
                status, detail = "FAIL", problem
        seconds = time.monotonic() - start
        key = ctx.notes.get(gate.name) or result_line(log_path, gate.result)
        if gate.name == "o0-identity" and key:
            key = f"{result_line(log_path, gate.result)} ({ctx.notes['o0-identity']})"
        say(f"{status:7} {gate.name:18} {fmt_time(seconds):>8}  {key}{'  -- ' + detail if detail else ''}")
        records.append({"gate": gate.name, "title": gate.title, "status": status, "seconds": round(seconds, 1),
                        "result": key, "detail": detail, "log": str(log_path)})

    passed = sum(r["status"] == "OK" for r in records)
    say(f"GATES: {passed}/{len(records)} OK")
    (log_dir / "summary.json").write_text(json.dumps({
        "head": head, "compiler": compiler, "compiler_sha256": sha256(compiler), "jobs": args.jobs,
        "gates": records, "passed": passed, "total": len(records)}, indent=2) + "\n")
    return 0 if passed == len(records) else 1


if __name__ == "__main__":
    sys.exit(main())
