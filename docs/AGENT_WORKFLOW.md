# Agent workflow

How an agent should debug a mismatch with Clang, when to write a test,
and what must be run before calling a change done. This is a short
companion to [DEBUGGING.md](DEBUGGING.md), [CONTRIBUTING.md](../CONTRIBUTING.md)
and [CODING_STANDARDS.md](../CODING_STANDARDS.md).

The three practices below are adapted from
[Superpowers](https://github.com/obra/superpowers) (MIT Licence,
Copyright 2025 Jesse Vincent). That project is not vendored in this
repository; this note is an original, hcc-specific description of the
same ideas. The project-level summary is in [AGENTS.md](../AGENTS.md).

## 1. Debugging a Clang-versus-hcc mismatch

Do not propose a compiler fix until the failure has been reproduced,
reduced, and placed in a phase. Guessing a patch from a large Csmith or
SQLite file wastes time and often fixes a symptom.

1. **Reproduce and classify.** Run hcc the way the failing build did
   (same `-std`, `-target`, `-I` and `-D`). Use the exit-status table in
   [DEBUGGING.md](DEBUGGING.md) to choose a reducer mode (`miscompile`,
   `bad-ir`, `reject`, `accept`, `ice`, `crash`).
2. **Reduce.** Shrink the program with the in-tree reducer, which treats
   Clang as a black-box oracle. In `miscompile` mode it checks selected
   warnings and sanitizer results; it does not rule out all undefined
   behaviour. If no sanitizer compiler is available, it continues
   without that check. A reduced program can therefore still have
   undefined behaviour, so check the result yourself:

   ```sh
   make
   python3 tools/reduce/reduce.py big.c --mode miscompile -o small.c
   ```

   If the mismatch is in a later phase, a preprocessed file often
   shrinks further. Pass the same `-I` and `-D` flags the original build
   used, so headers are found and the program does not change
   (`build/hcc -E -I include -DNAME=1 big.c -o big.i`, then rename to
   `.c`). If the mismatch is in the preprocessor itself, reduce the
   original source instead: preprocessing with hcc can expand the bug
   away, so both compilers then see the same text. Modes and flags are in
   [tools/reduce/README.md](../tools/reduce/README.md).

   For a failure a fuzzer or Csmith run just found, rerun that run with
   `--reduce`, or run `python3 tools/auto_reduce.py big.c --mode MODE`
   on the saved file: it uses C-Vise when installed and `reduce.py`
   otherwise, with the same Clang-as-oracle test (see
   [FUZZING.md](FUZZING.md)). The result is a candidate, not a proof:
   confirm it still shows the original symptom before you rely on it.
3. **Locate the phase.** Walk the stage dumps forwards, as in
   [DEBUGGING.md](DEBUGGING.md), and stop at the first dump that is
   wrong:

   | Option | Phase | What to compare |
   |---|---|---|
   | `-E` or `--dump-pp` | preprocessor (lexing included) | `clang -E` as an oracle |
   | `--dump-tokens` | tokens the parser reads | spellings, types, values |
   | `--dump-ast` | syntax tree | structure, not types |
   | `--dump-sema` | tree after analysis | types, conversions, layouts, folded constants |
   | `--dump-ir` | LLVM IR | the IR a normal compile writes; also `clang -S -emit-llvm` for behaviour, never Clang's source |

   If the sema dump is right and the IR is wrong, the bug is in
   `src/irgen/`. A wrong type, conversion or layout is in `src/sema/`
   (or `src/ast/record.rs`). A wrong tree is in `src/parser/`. Wrong
   tokens are in `src/pp/` or `src/lexer.rs`. On the `own-backend`
   branch, if the LLVM-path IR is right and the own-backend binary
   disagrees, the bug is in that back end: compare its assembly or
   runtime result with the LLVM-path build of the same reduced program,
   as that branch's docs describe.
4. **Add a failing test, then fix.** Put the reduced program in
   `tests/NNN_*.c` (next free number; GNU C under `tests/gnu/`, a
   cross-ABI case under `tests/xabi/`) or add a unit test beside the
   code. Run that test and confirm it fails for the expected reason.
   Only then write the fix, from N1570, the LLVM LangRef and the ABI
   documents — not from Clang or GCC source. Confirm the test now
   passes, and run the gates in the next section.

For a performance regression, `--time-phases` and `tools/perf_guard.py`
(instruction counts, not wall-clock shares) take the place of a
behaviour mismatch; the "reduce, then locate the phase" order still
applies.

## 2. Test-driven development, with one exception

A change in compiler behaviour starts with a failing test, and you must
watch it fail before writing the fix. That is already a project rule
([CONTRIBUTING.md](../CONTRIBUTING.md),
[CODING_STANDARDS.md](../CODING_STANDARDS.md)).

The exception is a bug found by Csmith, YARPGen, cargo-fuzz, GCC torture
or a large program (DOOM, Lua, SQLite, …). Do not invent a test before
you have a minimal input: reduce first, then add the reduced program as
the failing test, watch it fail, and only then fix. Rigid "write the
test before investigating" does not fit those findings.

Docs-only edits, comments, and refactors or performance work that must
keep IR, `-E` output and diagnostics byte-identical do not need a new
failing test. They do need the identity checks and the other gates
below.

## 3. Definition of done

Before claiming a change is done, fixed or passing, run the gates for
that kind of change in this session, read the full output and the exit
status, and quote the summary line (for example `231/231 passed`,
`test result: ok. 382 passed`, or `docs: 11 claims, 6 stale phrases, 0
problems`). A previous run, a partial run, or "it should pass" is not
evidence.

### Compiler behaviour (`src/`, a new `tests/` program, or a diagnostic)

```sh
cargo fmt --all -- --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline --lib
make && python3 harness/run_tests.py
python3 harness/run_dump_tests.py
```

If the bug was an ICE, a crash, or a reducer change, also run
`python3 -m unittest tools/reduce/test_reduce.py tools/test_auto_reduce.py`. If a language claim
in the docs changed, also run `python3 tools/check_docs.py`. If output
must stay identical, say so and show an identity check (for example the
in-tree comparison used for that work). If the change can affect
GNU-mode coverage, also run `make torture` and quote unexpected
failures (must be 0).

For a bug fix, the report must also show the new test failing without
the fix and passing with it.

### Tools, harness or `perf_guard` only

Run the unit tests for the tools you touched (for example
`python3 -m unittest tools/test_perf_tools.py`) and any script those
tools drive that is cheap enough to run locally. A `perf_guard` change
must leave the documented limits passing on current main and still
failing the `44073c7` regression; quote both readings.

### Documentation only

```sh
make
python3 tools/check_docs.py
```

`tools/check_docs.py` runs `build/hcc`, so `make` is required on a fresh
checkout. Pull-request CI skips the full `ci.yml` suite for a change
that touches only Markdown or `docs/`; the documentation-claims job
still runs for those paths. A change that touches only `LICENSE` runs
neither `ci.yml` nor the documentation-claims job, so check the claims
locally. Do not take a skipped compiler suite as evidence that the
compiler was tested.

### hcc's own native back-end (`src/backend/`, or any milestone of step 18)

Run every gate on the final head and quote the `GATES: k/n OK` line:

```sh
scripts/backend_gates.py --fetch
```

The gates, their expected results and their run times are listed in
[BACKEND_TESTING.md](BACKEND_TESTING.md). A `src/` change reruns all of
them, including `o0-identity` (own `-O0` output must stay byte-identical
unless the owner approved a change to it).

### Own back-end documentation

Whenever hcc's own native back-end gains or changes a supported platform
or option, update every user-facing description of it in the same pull
request: `README.md`, `docs/USER_GUIDE.md`, `docs/USER_GUIDE_MACOS.md`
where relevant, `--help`, and `--version`.

### All pull requests

CI must be green (or skipped only for the docs-only case above) and
CodeRabbit threads resolved before a merge. The owner merges. Do not
merge, tag or push to `main` unless the owner has asked for that exact
action.
