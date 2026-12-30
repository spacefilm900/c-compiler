# Fuzzing and random-program testing

Step 14 of `PLAN.md` (hardening). Most of this does not run in pull-request
CI. It runs locally, or by hand through the manual-only `fuzz` workflow, so
it costs nothing unless someone starts it. The exceptions are the fixed Csmith and YARPGen seeds of hcc's own native
back-end, which run on every pull request into
`own-backend`, and its nightly fresh seeds; see
[BACKEND_TESTING.md](BACKEND_TESTING.md).

All the tools here are used as black boxes. Their source is not read or
adapted into this compiler: cargo-fuzz and libFuzzer drive the fuzz
targets, Csmith and YARPGen generate programs, and Clang (and GCC for
Csmith) are the reference compilers.

## Fuzzing the compiler itself (cargo-fuzz)

The `fuzz/` crate is separate from the compiler's build: it has its own
`Cargo.toml` and workspace, and needs a nightly toolchain, while the
compiler stays on the stable toolchain in `rust-toolchain.toml`.

| Target | What it runs on each input |
| --- | --- |
| `lex` | `lexer::lex` |
| `preprocess` | `pp::preprocess` with the default options (host headers) |
| `parse` | preprocessing and parsing (`dump_stage(.., Stage::Ast)`) in `-std=c11` and `-std=gnu11` |
| `frontend` | the whole front end to LLVM IR, in both dialects |
| `roundtrip` | the front end on the input and on its `-E` output; the two IR modules must be identical |

The oracle: no panic, no hang (libFuzzer's `-timeout`, 10 seconds), no
internal compiler error, and with `HCC_FUZZ_VERIFY=1` the `frontend`
target runs `llvm-as` (or `$LLVM_AS`) on every module the compiler
accepts, so invalid IR from an accepted input is a failure. `roundtrip` adds its own check: when an
input compiles, its preprocessed text must compile to the same IR. An ordinary
error diagnostic for an invalid program is the expected result, not a
failure. Inputs over 64 KiB, inputs that are not UTF-8, and inputs that
mention `/dev`, `/proc` or `/sys` are skipped: an `#include` of a device
file would hang for a reason that is not a compiler bug.

By default `#include <...>` finds only this compiler's own headers
(`include/`), so an input naming `<stdio.h>` fails at once instead of
spending most of a second in the C library's headers; that made the
targets about twenty times faster. `HCC_FUZZ_HOST_HEADERS=1` searches the
host's headers as well.

Setup, once:

    rustup toolchain install nightly --profile minimal
    cargo +nightly install cargo-fuzz --locked
    # libFuzzer is C++ (needs g++ or libstdc++ headers); llvm-as is the
    # verifier for HCC_FUZZ_VERIFY=1 (Debian/Ubuntu package names)
    sudo apt-get install -y g++ llvm
    python3 tools/fuzz_seed.py        # seed fuzz/corpus/* from tests/

Run one target for an hour, continuing past failures so every distinct
one is collected in `fuzz/artifacts/<target>/`:

    tools/fuzz_run.sh parse 3600
    HCC_FUZZ_VERIFY=1 tools/fuzz_run.sh frontend 3600

Reproduce and minimise a failure:

    cargo +nightly fuzz run -O parse fuzz/artifacts/parse/crash-...
    cargo +nightly fuzz tmin -O parse fuzz/artifacts/parse/crash-...

Leak detection is off. Record types are reference counted and a record
can point at itself, so a compilation keeps them until the process exits.
In a compiler process that is not a bug, but LeakSanitizer reports it for
every input that declares such a struct. A fuzz worker does keep that memory
until it exits, so its memory can grow during a job (one job runs many
inputs). `tools/fuzz_run.sh` uses `-fork=1`, so each worker runs one job
and is then replaced, and nothing carries over between jobs.
`-rss_limit_mb=4096` stops a worker that goes over 4 GB, and with
`-ignore_ooms=1` the run carries on with a new worker, keeping that input
as an `oom-*` artifact. The first campaign had no out-of-memory exits.

Each failure gets a regression test in the ordinary test suite first
(usually a unit test next to the code, or a `tests/` program), then the
fix.

## Random programs at scale

### Csmith

`tools/csmith_campaign.py` (see its docstring) is the existing runner. CI
runs a small fixed batch; the hardening campaigns run thousands of seeds
locally in shards:

    python3 tools/csmith_campaign.py --compiler build/hcc \
        --seed-start 200001 --count 1500 --out /tmp/csmith-hardening \
        --discard-binaries

### YARPGen

`tools/yarpgen_campaign.py` builds each `yarpgen --std=c` program with
Clang at `-O0` and `-O2` as the reference, then with this compiler, and
compares the printed checksums. `--backend llvm` (the default) links this
compiler's IR with Clang at `-O0` and `-O2`; `--backend own` and
`--backend own-O1` build objects with hcc's own native back-end (step 18) at `-O0`
or `-O1` and only link them with Clang. YARPGen (Apache License 2.0) is
fetched and built at a pinned commit by `scripts/fetch_yarpgen.sh` (needs
CMake and a C++17 compiler); it is not vendored. The generator is run with
`--max-array-dims=4` by default: its own default gives about one program
in five a data segment of gigabytes that no run can map. A failing seed
keeps its sources, both outputs and a `repro.sh` in `OUT/fail/<seed>/`. A rerun into the same `OUT` skips the seeds it has, so it must use the same back end, `--timeout` and generator options (recorded in `OUT/BACKEND` and `OUT/SETTINGS.json`).

    scripts/fetch_yarpgen.sh
    python3 tools/yarpgen_campaign.py --seed-start 1 --count 500 --jobs 4 \
        --out /tmp/yarpgen-campaign
    python3 tools/yarpgen_campaign.py --backend own-O1 --count 500 --jobs 4 \
        --out /tmp/yarpgen-own-O1

How these campaigns fit into the testing of hcc's own native back-end (the per-PR seeds,
the nightly fresh seeds and the local gates) is described in
[BACKEND_TESTING.md](BACKEND_TESTING.md).

### Constant folding (own generator)

`tools/constfold_fuzz.py` writes one random arithmetic expression per
program (every integer type, `float` and `double`, casts, shifts,
division, `?:`, logical operators) and evaluates it twice: as a static
initializer, which this compiler folds, and at run time from `volatile`
copies of the constants. Clang builds the same program with
`-fsanitize=undefined`; programs with undefined behaviour or that Clang
does not accept as constant are discarded.

    python3 tools/constfold_fuzz.py --count 20000 --jobs 2 --out /tmp/constfold

### Record layout (own generator)

`tools/layout_fuzz.py` declares random structs and unions (bit-fields of
every integer type including zero-width ones, `_Alignas`, arrays, nesting;
with `--gnu` also `packed` and `aligned` on records without bit-fields)
and prints `sizeof`, `_Alignof`, `offsetof`, each member read from a byte
pattern, and the bytes after storing every member.

    python3 tools/layout_fuzz.py --count 5000 --out /tmp/layout [--gnu]

## Shrinking failures automatically (`--reduce`)

`harness/run_csmith.py`, `tools/csmith_campaign.py`, `tools/constfold_fuzz.py`
and `tools/layout_fuzz.py` take an optional `--reduce`. When a run records a
new unexpected failure (a wrong result, an internal error or panic, a
rejection of valid C, or IR that Clang rejects), the runner shrinks the
program with `tools/auto_reduce.py` and saves the result next to the
failure. The failure itself is reported and counted exactly as without the
flag, and the exit status does not change. Where the result goes:

| Runner | Reduced program |
| --- | --- |
| `harness/run_csmith.py --reduce` | `build/reduced/csmith-SEED.reduced.c` (`--reduce-dir`), with the original `csmith-SEED.c` and a `.reduced.json` record |
| `tools/csmith_campaign.py --reduce` | `OUT/SEED/OPT/reduced.c` and `reduced.json`, and a `reduced` entry in `result.json` |
| `tools/constfold_fuzz.py`, `tools/layout_fuzz.py` with `--reduce` | `OUT/reduced/SEED.reduced.c`, after the run, from `OUT/fail/SEED.c` |

`build/` is git-ignored. Reduction is for local runs and takes minutes per
failure; CI never runs it (CI runs only the quick plumbing tests,
`tools/test_auto_reduce.py`, which need no C-Vise).

The reducer is C-Vise (`apt install cvise`) when it is on `PATH` (or named by
`$CVISE`), and the in-tree `tools/reduce/reduce.py` otherwise or when C-Vise
fails. `--reduce-tool cvise|reduce` forces one; `--reduce-time-limit SECONDS`
(default 900) bounds a reduction. C-Vise keeps what it has by then, and so
does the in-tree reducer: `reduce.py --time-limit` writes the best result
so far and exits, with auto_reduce's process-tree kill only as a backstop.
C-Vise is a black box here: it is run as a program, its source is not read.

Both reducers use the same interestingness test, `reduce.py --check`, whose
modes follow the classifier of the runner that found the failure:

| Failure | `reduce.py` mode | Interesting when |
| --- | --- | --- |
| wrong result | `miscompile` | Clang (the oracle) compiles the file and a sanitizer build of it (`-fsanitize=address,undefined`) reports nothing; this compiler's build differs from Clang's in exit status or standard output |
| internal error | `ice` | exit status 3, with the same diagnostic text |
| panic or signal | `crash` | exit 101 or a signal, with the same panic source file in the diagnostic (two panics can share a file, so this does not by itself identify the same bug) |
| crash while linking IR | `link-crash` | this compiler writes IR; Clang's link of it dies from a signal or a panic |
| crash when the program is run | `run-crash` | Clang's build runs to completion; this compiler's build runs and dies from a signal |
| valid C rejected | `reject` | this compiler says `error:` with the same wording, and Clang accepts the file |
| bad IR | `bad-ir` | this compiler's IR is rejected by Clang with the same wording |

The `reject`, `ice`, `crash`, `link-crash`, `run-crash` and `bad-ir` modes also check the diagnostic
text of the original failure (up to its first quote or digit, or the Rust
file of the panic). That keeps many reductions on the same bug, but it is
not a guarantee: two panics can occur in the same source file, and the
`crash` predicate accepts either one. For every mode, check the reduced
program against the original symptom.

hcc's own native back-end (`--backend own`, on the `own-backend` branch) works in the
same way: `python3 tools/auto_reduce.py failing.c --mode miscompile --backend
own` builds each candidate with `--backend=hcc --link` instead of IR plus
Clang. `harness/run_csmith.py --reduce` and `tools/csmith_campaign.py` pass
`--backend own` on, and `-O1` to hcc's own native back-end when that was the level that
failed, so their Csmith failures reduce the same way. Check a reduction of an
`-O1` failure at `-O0` too: if it still fails there, the bug is older than M8's
register work. `tools/abi_fuzz.py` (two-file cases) and the cargo-fuzz targets are not
covered; use `reduce.py --mode cmd` with your own predicate for them.

You can also run it on any saved failure:

    python3 tools/auto_reduce.py failing.c --mode miscompile --std gnu11 \
        --flags '-I tests/external/csmith/src/runtime' \
        --clang-flags '-I tests/external/csmith/src/runtime' -o small.c

Exit status 2 means the interestingness check did not succeed: usually the
failure did not reproduce with those options (the check is run first), but
it can also mean a needed tool was missing, for example Clang for
`link-crash` or `run-crash`. Check the message on stderr. `--preprocess`
reduces Clang's `-E` output, so the result has no `#include` of its own.

## Results

See `reports/hardening/README.md`.
