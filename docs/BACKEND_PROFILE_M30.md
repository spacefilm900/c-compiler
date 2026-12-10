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

Only published work and public manuals, cited in full under [References](#references):
branch heuristics and their hit rates [1], probability combination and frequency
propagation [2], chain-based block positioning [3], postdominators [4], the measurement
method [5] with callgrind [6] and the M29 assembler option [7].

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

## References

1. Thomas Ball and James R. Larus. "Branch Prediction for Free". In *Proceedings of the ACM
   SIGPLAN 1993 Conference on Programming Language Design and Implementation (PLDI '93)*,
   Albuquerque, New Mexico, USA, June 1993, pages 300–313. ACM. Also *ACM SIGPLAN Notices*
   28(6). doi:10.1145/155090.155119.
   *Used for:* the static heuristics in `src/backend/blockorder.rs` (loop branch, loop exit,
   pointer, opcode, loop header, call and return; the last three only for a successor that
   does not postdominate the branch) and their measured hit rates (the constants
   `LOOP_BRANCH` … `RETURN`).
2. Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis". In
   *Proceedings of the 27th Annual International Symposium on Microarchitecture (MICRO-27)*,
   San Jose, California, USA, 30 November – 2 December 1994, pages 1–11. ACM/IEEE.
   doi:10.1145/192724.192725.
   *Used for:* turning the heuristics into branch probabilities and combining the ones that
   apply with the Dempster–Shafer rule; block frequencies by propagation, innermost loop
   first, with cyclic probabilities capped below 1 (`block_freqs`, `propagate`, `CYCLIC_MAX`).
3. Karl Pettis and Robert C. Hansen. "Profile Guided Code Positioning". In *Proceedings of the
   ACM SIGPLAN 1990 Conference on Programming Language Design and Implementation (PLDI '90)*,
   White Plains, New York, USA, June 1990, pages 16–27. ACM. Also *ACM SIGPLAN Notices*
   25(6). doi:10.1145/93542.93550.
   *Used for:* basic-block positioning (`place`): chains built from the heaviest edges first,
   chains placed so the likely successor follows, rarely executed blocks moved to the end of
   the function (our estimate stands in for their profile).
4. Keith D. Cooper, Timothy J. Harvey and Ken Kennedy. "A Simple, Fast Dominance Algorithm".
   Technical Report TR-06-33870, Department of Computer Science, Rice University, Houston,
   Texas, USA, 2006. https://hdl.handle.net/1911/96345 (the repository's file is named
   `TR06-38870.pdf`).
   *Used for:* the iterative immediate-(post)dominator computation, run on the reversed CFG
   with a virtual exit (`postdominators`), as `src/backend/verify.rs` already does for
   dominators.
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data
   Without Doing Anything Obviously Wrong!". In *Proceedings of the 14th International
   Conference on Architectural Support for Programming Languages and Operating Systems
   (ASPLOS XIV)*, Washington, DC, USA, March 2009, pages 265–276. ACM.
   doi:10.1145/1508244.1508275.
   *Used for:* the reason every wall-time claim is judged over several random link orders and
   paddings (M29's `layout.py`/`lspread.py`) rather than one binary.
6. Valgrind Developers. *Valgrind User Manual*, release 3.24.0 (the version on the box),
   chapter 6, "Callgrind: a call-graph generating cache and branch prediction profiler".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* `--collect-jumps=yes` / `--dump-instr=yes` output (`jcnd=` and `jump=` lines)
   that `taken.py` sums into taken-branch counts, and `--branch-sim=yes` for the conditional
   and indirect branch counts in the callgrind JSON.
7. Free Software Foundation. *Using as: The GNU Assembler*, for GNU Binutils 2.44 (the version
   on the box), section "x86 Options", option `-mbranches-within-32B-boundaries`.
   https://sourceware.org/binutils/docs-2.44/as/i386_002dOptions.html.
   *Used for:* nothing new in M30; the M29 option stays on at `-O1`, and every layout variant
   is assembled with it so the variants are the code `-O1` ships.

