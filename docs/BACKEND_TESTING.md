# Testing hcc's own native back-end

This is how hcc's own native back-end (PLAN.md step 18, `--backend=hcc`) is
tested: what runs on every pull request, what runs every night, what a
milestone must pass locally before it is offered for review, and how to
reproduce a failure from any of them. It was written for M40, the testing
milestone, and replaces the gate list that lived in the M39 working notes.

The oracle is always the same: a program built by hcc must print exactly
what the same program built by Clang (and, for Csmith, GCC) prints, at
own `-O0`, own `-O1` and, since the `-O2` pull-request job below, own `-O2`. Clang and GCC are used only as black boxes;
their source is never read. The random-program generators (Csmith,
YARPGen) are fetched at pinned commits and run as black boxes too.

## Layers at a glance

| Layer | Where | When | Typical time |
| --- | --- | --- | --- |
| Back-end unit tests, harness, GCC torture, fixed Csmith and YARPGen seeds | `ci.yml`, job "own back end (step 18)" | every pull request into `own-backend` | about 11 minutes |
| The same harness, GCC torture, fixed Csmith and YARPGen seeds at own `-O2`, plus Lua, SQLite, DOOM, QuickJS with test262, zlib and One True AWK at own `-O2` against Clang `-O2` | `ci.yml`, job "own back end -O2 (step 18)" | every pull request into `own-backend`, in parallel with the job above | 7 minutes 25 seconds on GitHub (commit 5807948); about 6 minutes of test steps locally |
| Lua, SQLite, DOOM, QuickJS against Clang, fresh Csmith and YARPGen seeds | `.github/workflows/own-backend-nightly.yml` | nightly (through the dispatcher on main, below), by hand, or on a PR that changes it | 15 to 45 minutes, jobs in parallel |
| The 18 local gates | `scripts/backend_gates.py` | before a milestone is offered for review, and after any `src/` change | about 65 minutes with 4 jobs |
| Long campaigns | `tools/csmith_campaign.py`, `tools/yarpgen_campaign.py` | by hand, for a milestone or a new generator | hours |

## Every pull request: the own-backend CI job

The `own-backend` job in `.github/workflows/ci.yml` runs on every pull
request into `own-backend` (a documentation-only change reports success
without running it). In order:

1. `cargo test --release --lib backend`: the back end's unit tests.
2. The reader round trip (M0) over the harness and the GCC torture tests.
3. Code generation against the system compiler at own `-O0`: the
   differential harness (231 programs) and the GCC torture execute tests,
   with the known-failure list.
4. The same at own `-O1`.
5. The fixed Csmith CI seeds (`harness/run_csmith.py`, 40 seeds) at both
   levels.
6. New in M40: YARPGen seeds 1 to 50 at own `-O0` and own `-O1`
   (`scripts/fetch_yarpgen.sh`, then `tools/yarpgen_campaign.py --backend
   own` and `own-O1`). This step takes about two minutes; the YARPGen
   build is cached by the hash of the fetch script. A failing seed is
   uploaded as the `own-backend-yarpgen-failures` artifact with its sources and a
   `repro.sh`.

## Every pull request: the own-backend-o2 CI job

Until this job was added, pull-request CI tested hcc's own native back end
only at `-O0` and `-O1`; the `-O2` jobs for DOOM, Lua, QuickJS, SQLite and
zlib test hcc's LLVM path. The `-O2` checks of hcc's own native back end
ran only locally, before each milestone was offered for review.

The `own-backend-o2` job in `.github/workflows/ci.yml` now runs those
checks on every pull request into `own-backend`, in parallel with the
required "own back end (step 18)" job, whose `-O0` and `-O1` steps are
unchanged. Like that job, it always reports on pull requests into
`own-backend`, and a documentation-only change reports success without
running it. It is not a required status check. In order, after the
release build:

1. The differential harness (231 programs) and the GCC torture execute
   tests at own `-O2`: `harness/run_tests.py --backend own --own-opt O2`
   and `harness/run_gcc_torture.py --backend own --own-opt O2`. At `-O2`
   the torture runner applies the same known-failure lists as at `-O1`.
2. The 40 fixed Csmith CI seeds at own `-O2`:
   `harness/run_csmith.py --backend own --own-opt O2`.
3. YARPGen seeds 1 to 50 at own `-O2`:
   `tools/yarpgen_campaign.py --backend own-O2 --seed-start 1 --count 50`.
   A failing seed is uploaded as the `own-backend-o2-yarpgen-failures`
   artifact.
4. Whole programs built by hcc's own native back end at `-O2`, each
   compared with the same program built by Clang at `-O2`: Lua with its
   test suite (`harness/run_lua.py --backend own --opt O2`), SQLite
   (`harness/run_sqlite.py --backend own --opt O2`), DOOM frame hashes
   (`harness/run_doom.py --backend own --opt O2`), QuickJS with test262
   (`harness/run_quickjs.py --backend own --opt O2 --test262 O2`), zlib
   (`harness/run_zlib.py --backend own --opt O2`) and One True AWK
   (`harness/run_onetrueawk.py --backend own --own-opt O2`).

For this job, the harnesses that refused own `-O2` now accept it:
`--own-opt O2` in `run_tests.py`, `run_gcc_torture.py` and
`run_csmith.py`, and `--backend own --opt O2` in `run_lua.py`,
`run_sqlite.py`, `run_doom.py` and `run_quickjs.py`. `run_zlib.py` gained
`--backend own`, and `run_onetrueawk.py` gained `--backend own` with
`--own-opt`; `scripts/build_onetrueawk.sh` gained the modes `clang-O1`, `clang-O2`
and `own-O0`, `own-O1` and `own-O2`. Without these options every harness
behaves as before. The nightly workflow still runs `-O0` and `-O1` only.

The same commands can be run locally on x86-64 Linux after `make` and the
`scripts/fetch_*.sh` scripts for the inputs.

## Every night: own-backend-nightly

`.github/workflows/own-backend-nightly.yml` runs whole programs and fresh
random programs that are too slow for every pull request. Every job
builds hcc in release mode on the public ubuntu-24.04 runner (4 cores) and
compares hcc's own native back-end at `-O0` and `-O1` with Clang:

| Job | What it checks | Time (M40 runs) |
| --- | --- | --- |
| plan | validates the inputs, works out the night's seeds, skips the run when asked to and nothing changed in 25 hours | under 15 s |
| lua | Lua 5.4.7: its scripts and its own test suite (`harness/run_lua.py --run-jobs`) | 9 to 12 min |
| sqlite | SQLite shell workloads (`harness/run_sqlite.py`) | 1 to 1.5 min |
| doom | DOOM demo frame hashes (`harness/run_doom.py --play-jobs`) | 5 to 10 min |
| quickjs | QuickJS: qjsc bytecode, its test programs, and test262 built at own `-O0` and `-O1` (`harness/run_quickjs.py --test262 O0 --test262 O1`) | 16 to 41 min |
| csmith own, csmith own-O1 | 1000 fresh Csmith programs per level, against GCC and Clang (`tools/csmith_campaign.py`, one shard per core) | own about 32 min, own-O1 about 13 min |
| yarpgen own, yarpgen own-O1 | 1000 fresh YARPGen programs per level, against Clang (`tools/yarpgen_campaign.py`) | 8 to 12 min |

**Seeds.** The first seed of a night is the date (UTC) as days since
1970-01-01, times 1000: 2026-12-15 is day 20802, so its seeds are
20802000 to 20802999 for both generators. `python3 tools/own_nightly.py
seeds --date 2026-12-15` prints them. Each night's seeds are therefore
new, never overlap another night's (at most 1000 per night), are written
at the top of the run's summary, and can be worked out from the date
alone.

**Verdicts and artifacts.** The campaign steps never stop the job; the
step after them (`tools/own_nightly.py verdict`) reads the campaign's
summary, writes one line to the job summary, and fails the job if any
seed has a candidate failure (wrong output, a compiler crash, a candidate
crash or timeout, a link failure) or if any seed is missing. Each failing
seed is uploaded as the artifact `own-nightly-<generator>-<backend>-failures`:
the generated sources, both outputs, the commands, and a `REPRODUCE.md`.
The program jobs always upload their `result.json`.

**Inputs** (Actions > own-backend-nightly > Run workflow, or `gh workflow
run own-backend-nightly.yml --ref BRANCH`): `date` (reruns a past night's
seeds), `csmith_count` and `yarpgen_count` (1 to 1000, default 1000), and
`only_if_changed` (skip when the branch has had no commit in the last 25
hours, as `linux-arm64.yml` does).

**Triggers.** GitHub starts scheduled workflows only from the default
branch, `main`, and this workflow lives on `own-backend`. It therefore
runs by hand (`workflow_dispatch`), on any pull request into
`own-backend` that changes the workflow or `tools/own_nightly.py` (so a
change to the nightly is proven before it merges), and nightly once the
dispatcher below is on `main`.

### The dispatcher on main (not yet added)

Adding this one file to `main` makes the nightly run every night at
03:00 UTC on `own-backend`, and only when `own-backend` changed in the
last 25 hours. All the logic stays on `own-backend`; the file on `main`
never needs to change when the nightly does. `GITHUB_TOKEN` may start a
`workflow_dispatch` run, so no personal token is involved, and the job
needs only the `actions: write` permission.

```yaml
# .github/workflows/own-backend-nightly-trigger.yml (on main)
name: own-backend-nightly-trigger

on:
  schedule:
    - cron: '0 3 * * *'
  workflow_dispatch:

permissions:
  actions: write

jobs:
  dispatch:
    name: start own-backend-nightly on own-backend
    runs-on: ubuntu-24.04
    timeout-minutes: 5
    steps:
      - name: Dispatch
        env:
          GH_TOKEN: ${{ github.token }}
          REPO: ${{ github.repository }}
        run: gh workflow run own-backend-nightly.yml --repo "$REPO" --ref own-backend -f only_if_changed=true
```

The nightly's results then appear under the own-backend-nightly
workflow, as `workflow_dispatch` runs on `own-backend`.

## Before review: the local gates

`scripts/backend_gates.py` runs every check a back-end milestone must
pass, one gate after another, and writes each gate's full output to
`LOG_DIR/<gate>.log` and the verdicts to `LOG_DIR/SUMMARY.txt` and
`LOG_DIR/summary.json`. The last line is `GATES: k/n OK`. It exits 0
only when every selected gate passed.

### Prerequisites

x86-64 Linux with Rust 1.85.1 (`rust-toolchain.toml`), Clang and LLVM,
GCC and g++, make, Python 3, git, and CMake (for YARPGen). Ubuntu 24.04
works with `apt-get install clang llvm gcc g++ make cmake python3 git unzip`.
The test inputs are not in the repository; each has a fetch script that
downloads it at a pinned version (a checked hash or a git commit) into
`tests/external/`, which git ignores:

| Input | Fetch script | Used by |
| --- | --- | --- |
| Csmith | `scripts/fetch_csmith.sh` | csmith-ci-own-o0, csmith-ci-own-o1, csmith-campaign |
| GCC torture tests | `scripts/fetch_gcc_torture.sh` | torture-own-o0, torture-own-o1 |
| Lua 5.4.7 and its tests | `scripts/fetch_lua.sh` | lua, o0-identity |
| SQLite | `scripts/fetch_sqlite.sh` | sqlite, o0-identity |
| DOOM (doomgeneric and Freedoom) | `scripts/fetch_doomgeneric.sh`, `scripts/fetch_freedoom.sh` | doom, o0-identity |
| QuickJS | `scripts/fetch_quickjs.sh` | quickjs |
| YARPGen | `scripts/fetch_yarpgen.sh` | yarpgen |

`--fetch` runs the scripts a selected gate needs when its input is
missing. Without it, a gate whose input is missing is reported as
`MISSING` and the run fails: a gate that did not run is never counted as
passed.

### Usage

```sh
scripts/backend_gates.py --fetch                    # every gate
scripts/backend_gates.py --list                     # names and what they need
scripts/backend_gates.py --gate harness-own-o1 --gate lua
scripts/backend_gates.py --skip csmith-campaign --skip yarpgen
scripts/backend_gates.py --compiler /path/to/hcc --no-build
```

By default the compiler under test is `build/hcc`, built first with
`make`. `--jobs` sets the parallel jobs inside each gate (default: all
cores). `--log-dir` defaults to `build/backend-gates/<UTC time>`. The campaign gates resume from what a reused log directory holds, so they refuse one whose results came from a different compiler binary; the Csmith and YARPGen gates also fail if no program was compared or the generator failed.

`o0-identity` needs a baseline compiler: `--identity-base REV` (default
`origin/own-backend`, the branch a milestone merges into) builds it in a
temporary git worktree and caches the binary under
`build/backend-gates/baselines/<sha>/`; `--identity-baseline-hcc PATH`
uses a binary you already have. A milestone the owner has approved to
change the `-O0` translation (M42 to M45 in PLAN.md) runs the gate with
`--identity-expect-o0-change` (`tools/own_identity.py --expect-o0-change`):
then `-O0` differences are counted but do not fail, and every file must
give identical `-O1` assembly. When such a milestone merges, its `-O0`
output is the new frozen baseline, because the gate's default baseline is
built from `origin/own-backend`. A milestone approved to change the IR
the front end writes (M44) runs it with
`--identity-expect-front-end-change` (`tools/own_identity.py
--expect-front-end-change`) instead: differences at both `-O0` and
`-O1` are counted for the milestone report and do not fail, and a file
that one compiler accepts and the other rejects still fails. Other options set the campaign sizes
(`--csmith-count`, `--yarpgen-count`, `--abi-count`,
`--constfold-count`, and the first seeds) and the levels of the program
gates (`--program-opt O0` and/or `O1`; default `O1`, because `-O0` is
covered by o0-identity and by the nightly).

### The gates

Times are from the M40 run on the M39 compiler (`e2fa7f1`), 8-core box,
`--jobs 4`.

| Gate | What it checks | Expected result | Time |
| --- | --- | --- | --- |
| ci-form | `cargo fmt --check`, clippy with `-D warnings`, the debug unit tests, the documentation links (the same commands as CI) | `test result: ok. 651 passed` (the count grows with the tests) | 1m04s |
| cargo-release | the release back-end unit tests, the back-end test programs and the phase-time guard | all pass | 1m38s |
| harness-own-o0 | the differential harness, hcc's own native back-end at `-O0` | `231/231 passed` | 0m29s |
| harness-llvm | the differential harness, LLVM path | `231/231 passed` | 0m28s |
| harness-own-o1 | the differential harness, hcc's own native back-end at `-O1` | `231/231 passed` | 0m22s |
| torture-own-o0 | GCC torture execute tests, own `-O0` | 1413 passed, 333 known failures, 0 unexpected | 0m20s |
| torture-own-o1 | GCC torture execute tests, own `-O1` | 1415 passed, 331 known failures, 0 unexpected | 0m22s |
| csmith-ci-own-o0 | the 40 fixed CI Csmith seeds, own `-O0` | 34 passed, 6 known, 0 unexpected | 1m44s |
| csmith-ci-own-o1 | the same at own `-O1` | 34 passed, 6 known, 0 unexpected | 1m45s |
| abi-fuzz | 1000 random caller/callee pairs (with `__int128`), one side built by hcc and one by Clang | `1000/1000 seeds agree` | 5m58s |
| constfold | 2000 random constant expressions, folded at compile time and computed at run time | no mismatch (`agreement` 1266, `invalid` 734, the programs with undefined behaviour) | 1m42s |
| lua | Lua 5.4.7, its scripts and its test suite, against Clang | `LUA: PASS` | 0m39s |
| sqlite | SQLite shell workloads against Clang | `SQLITE: PASS` | 0m28s |
| doom | DOOM demo frame hashes against Clang | `DOOM: PASS` | 1m06s |
| o0-identity | own `-S` output at `-O0` byte-identical to the baseline's over the harness, the tests, Lua, SQLite and DOOM (722 files); at `-O1` only a file one compiler accepts and the other rejects fails | `O0: identical 722, differ 0, accept-mismatch 0` | 0m26s |
| csmith-campaign | 1000 Csmith seeds (1 to 1000), own `-O1`, against GCC and Clang | `own-O1: 909 agreement / 0 candidate failures / 91 not comparable` (the 91 are reference timeouts) | 41m21s |
| quickjs | QuickJS: qjsc bytecode and its test programs against Clang | `QUICKJS: PASS` | 0m16s |
| yarpgen | 300 YARPGen seeds at own `-O0` and 300 at own `-O1`, against Clang | 300 agreement at each level | 4m00s |

A `src/` change reruns all of them. A change to tools or documentation
only reruns the gates that use what changed.

## The random-program generators

**Csmith** (BSD licence, `scripts/fetch_csmith.sh`) generates programs
that print a checksum of their globals. `tools/csmith_campaign.py` builds
each with GCC and Clang as references and with hcc, and sorts the result:
`agreement`; a candidate failure (`candidate-wrong-output`,
`candidate-crash-or-ice`, `candidate-timeout`, ...); or "not comparable"
(the references disagree with each other, crash, or time out, in which
case the program is thrown away). The fixed CI seeds and their known
failures are in `harness/run_csmith.py`.

**YARPGen** (Intel, Apache License 2.0; read in its `LICENSE.txt`) is a
second generator with a different design: it builds loops, arrays and
arithmetic that Csmith rarely produces, and avoids undefined behaviour by
construction, so every program is comparable. `scripts/fetch_yarpgen.sh`
clones it at commit `95bbeab657f1dbcbc37d3b55c6f06455aed02b54`, builds it
with CMake into `tests/external/yarpgen/bin/yarpgen` and records the pin;
nothing of it is vendored. `tools/yarpgen_campaign.py` runs
`yarpgen --std=c`, builds the program with Clang at `-O0` and `-O2` as the
references and with hcc, and compares the printed checksums.
`--backend own` and `--backend own-O1` compile both source files with the
hcc's own native back-end and only link with Clang. The generator runs with
`--max-array-dims=4` by default (`--yarpgen-option` adds options,
`--no-default-yarpgen-options` drops it): with YARPGen's own defaults
about one program in five declares arrays of several gigabytes that
cannot be loaded, which says nothing about the compiler.

**abi-fuzz** (`tools/abi_fuzz.py`) and **constfold**
(`tools/constfold_fuzz.py`) are our own generators, for calling
conventions and constant folding; [FUZZING.md](FUZZING.md) describes them
and the front-end fuzz targets.

### Timeouts

A program gets 8 seconds of CPU time by default. Own `-O0` code was once
much slower than Clang's `-O0` code on a hot loop (see the limitations
below), so the nightly gives own `-O0` Csmith programs 60
seconds (`--candidate-timeout 60`; the references keep 8) and own `-O0`
YARPGen programs 300 seconds. Since M40 the runners set the CPU limit
with a hard limit one second above the soft one, so a program that runs
out of time gets `SIGXCPU` and is reported as a timeout; with equal
limits the kernel sent `SIGKILL`, which was reported as a crash.

## Reproducing a failure

Every failing seed keeps what is needed to rerun it:

- `tools/csmith_campaign.py`: `OUT/fail/<seed>/` with the program, the
  outputs and the commands; `--seed-start N --count 1` reruns one seed.
- `tools/yarpgen_campaign.py`: `OUT/fail/<seed>/` with `driver.c`,
  `func.c`, `init.h`, `reference.out`, `candidate.out` and `repro.sh`,
  which rebuilds and reruns the candidate.
- The nightly: download the `own-nightly-*-failures` artifact; its
  `REPRODUCE.md` gives the seed and the command. The same seed regenerates
  the same program from the pinned generator.

Then follow [AGENT_WORKFLOW.md](AGENT_WORKFLOW.md) section 1: reduce the
program, find the first wrong value, fix it, and add the reduced program
as a regression test.

## M40 campaign results

All on the M39 compiler (`e2fa7f1`), on the 8-core box:

| Generator | Level | Seeds | Agreement | Candidate failures | Not comparable |
| --- | --- | --- | --- | --- | --- |
| YARPGen | own `-O0` | 1 to 5000 | 4998 | 2 timeouts (seeds 4123, 4488) | 0 |
| YARPGen | own `-O1` | 1 to 5000 | 5000 | 0 | 0 |
| Csmith | own `-O0` (`--candidate-timeout 60`) | 1 to 1000 | 909 | 0 | 91 reference timeouts |
| Csmith | own `-O1` (the csmith-campaign gate) | 1 to 1000 | 909 | 0 | 91 reference timeouts |
| YARPGen, nightly (GitHub) | own `-O0` and `-O1` | 20802000 to 20802999 | 1000 at each level | 0 | 0 |
| Csmith, nightly (GitHub) | own `-O0` and `-O1` | 20802000 to 20802999 | 920 at each level | 0 | 80 at each level |
| YARPGen, pull-request CI | own `-O0` and `-O1` | 1 to 50 | 50 at each level | 0 | 0 |

No hcc miscompile was found. Every candidate failure was triaged:

- YARPGen seeds 4123 and 4488 at own `-O0` ran out of the default 60 s
  (they take 59.5 s and 79.7 s; Clang's `-O0` builds take 1.3 s and
  2.2 s). Run to completion, they print exactly Clang's checksum. This is
  the slow `-O0` code that milestones M42 to M45b later fixed (see below); the nightly gives own `-O0` YARPGen
  programs 300 s.
- Csmith seed 20802273 (the first nightly run on the pull request, 400
  seeds) was reported as a candidate crash. The own `-O0` program takes
  27 s (Clang `-O0` 0.7 s, own `-O1` 0.27 s) and prints the right
  checksum; it was killed by the CPU limit, and the runner misread the
  kernel's `SIGKILL` as a crash. Both Csmith runners were fixed (see
  Timeouts), with tests in `tools/test_csmith_campaign.py` (`CpuLimit`).
- The 91 Csmith "not comparable" seeds in 1 to 1000 are programs on which a
  reference build runs out of time; before M40 the same seeds were
  reported as reference crashes, for the same reason as above.
- YARPGen's default array sizes give about one program in five a data
  segment of several gigabytes, which neither compiler's program can load;
  that is a generator setting, not a compiler issue, hence
  `--max-array-dims=4`.

## Known limitations

- **`-O0` speed.** Own `-O0` code was once much slower than Clang's
  `-O0`, because narrow stores followed by wide reloads stalled the
  processor. Since milestones M42 to M45b, its total time per program set
  is about 1.0 to 1.6 times Clang's `-O0` time on the measured programs
  (M45b: DOOM 1.04x, Lua 1.15x, SQLite 1.39x, QuickJS 1.56x). The nightly
  keeps the longer timeouts set before that.
- **`-fPIC` is not accepted as an option.** hcc's own native back-end
  always writes position-independent code, so its objects can go into
  shared libraries. The QuickJS gate still builds QuickJS's two native
  test modules (`bjson.so`, `point.so`) with Clang and says so in its
  summary.
- **Scheduled runs need the dispatcher on main** (above).
