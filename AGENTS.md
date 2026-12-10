# Agent instructions for hcc

hcc is a clean-room C11 compiler written in Rust. It emits textual LLVM IR
and uses Clang only as a black-box differential oracle. Read
[CONTRIBUTING.md](CONTRIBUTING.md) and the [clean-room rule](DESIGN.md#clean-room)
before changing compiler code.

This project follows three working practices adapted from
[Superpowers](https://github.com/obra/superpowers) (MIT Licence,
Copyright 2025 Jesse Vincent). The skills themselves are not vendored
here. The hcc-specific recipes — the mismatch-debugging steps and the
exact gates to run before claiming a change is done — are in
[docs/AGENT_WORKFLOW.md](docs/AGENT_WORKFLOW.md).

## Clean-room (mandatory)

Write compiler code only from C11 (N1570), the LLVM Language Reference,
the platform ABI documents, and, for GNU extensions, the public GCC
manual. On the `own-backend` branch, the extra references approved in
PLAN.md step 18 also apply, and only for that back end: the Intel and
AMD architecture manuals, the GNU assembler manual, the System V gABI
and Drepper's TLS note, and the named papers on linear-scan register
allocation, SSA construction and dominators. Do not read, copy or adapt
the source of Clang, GCC, LLVM, any other C compiler, assembler, linker,
reducer or C library, and do not paste compiler code produced by an AI
assistant. Clang and GCC may be run as black boxes.

## External references

Any change that relies on a new external source (a standard, ABI
document, manual, paper, tutorial, test suite, benchmark program, tool
or oracle) adds or updates its entry in
[docs/REFERENCES.md](docs/REFERENCES.md) in the same pull request. Give
the full citation, a stable URL, what it was used for, where it is
cited, and the branch it applies to, and check the details against the
source's own page. Write `unverified` where you cannot check them.
Adding a source to the clean-room list in `PLAN.md` still needs the
owner's approval: the register records what is cited, and it does not
grant permission.

## Systematic debugging

When a test fails, a program miscompares with Clang, or the compiler
crashes, do not guess a fix. Reproduce the failure, reduce the input,
then locate the phase at fault (preprocessor, parser, semantic analysis,
IR generation, or, on the `own-backend` branch, the own back end) before
changing code. The recipe is in [docs/AGENT_WORKFLOW.md](docs/AGENT_WORKFLOW.md)
and the tool details in [docs/DEBUGGING.md](docs/DEBUGGING.md).

## Test-driven development

For a change in compiler behaviour, add a failing test first and watch it
fail for the expected reason, then write the fix. That test is usually a
program `tests/NNN_*.c` (next free number) that
`python3 harness/run_tests.py` compares with Clang, or a unit test beside
the code. A failure found by Csmith, YARPGen, cargo-fuzz or a large
program is reduced first with `tools/reduce/reduce.py` (or by `--reduce` on
the fuzzer or `tools/auto_reduce.py`, which uses C-Vise when installed); the
reduced program then becomes that failing test. Docs-only work, comments, and
refactors that must keep output byte-identical do not need a new failing
test, but they do need the verification gates below.

## Verification before completion

Do not claim a change is done, fixed or passing from memory, from an
earlier run, or because the code "looks right". Run the gates in
[docs/AGENT_WORKFLOW.md](docs/AGENT_WORKFLOW.md) for that kind of change,
read the full output and the exit status, and quote the pass line in the
report. If a gate was not run in this session, say so.
