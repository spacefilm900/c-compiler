# M30 profile: block layout by static branch frequency at own `-O1` (base M29, `f3694d1`)

Written 2026-12-10 21:50 (Europe/London), before any change. Base compiler: `own-backend` at
`f3694d1` (M29 merged). CPU: Intel Xeon, family 6 model 207, 8 vCPUs; timings pinned to CPU 7.

## Question

The own back end emits basic blocks in the order of the IR (with loop preheaders appended),
so error paths, unlikely branches and calls to `noreturn` functions sit inside hot code, and
the hot successor of a branch is often reached by a taken jump. M30 asks whether ordering
blocks by statically estimated branch frequencies makes hot paths fall through, keeps loops
compact and moves cold blocks out of the way, and what that is worth in wall time once layout
noise is accounted for.

## Sources

- T. Ball and J. R. Larus, "Branch Prediction for Free", PLDI 1993: static heuristics for
  the likely direction of a branch (loop branch, pointer, opcode, guard, loop exit, loop
  header, call, store and return heuristics) and their measured hit rates.
- Y. Wu and J. R. Larus, "Static Branch Frequency and Program Profile Analysis", MICRO 1994:
  combining the heuristics' probabilities with the Dempster–Shafer rule, and propagating
  branch probabilities to block and edge frequencies, loop by loop, with cyclic probabilities.
- K. Pettis and R. C. Hansen, "Profile Guided Code Positioning", PLDI 1990: basic-block
  positioning by merging chains along the heaviest edges first, then placing chains so the
  likely successor follows, and moving never-or-rarely executed blocks out of line.
- M29's layout-randomised timing method (docs/BACKEND_PROFILE_M29.md) and Mytkowicz et al.,
  ASPLOS 2009, for why one binary is not a measurement.

## Method

- Taken branches: callgrind with `--dump-instr=yes --collect-jumps=yes` on each workload;
  conditional branches executed and taken (`jcnd=` records) and unconditional or indirect
  jumps (`jump=`), in the program's own code. A fall-through layout lowers taken branches.
- `Ir`, `.text`, compile time and `own_big_bench` as in M28/M29.
- Wall time: seven random layouts per build (M29's `layout.py`; the M29 assembler option is
  kept for every layout), median of 9 interleaved, pinned, stall guard; median of the layout
  medians and spread.

## Baseline (M29)

(pending)
