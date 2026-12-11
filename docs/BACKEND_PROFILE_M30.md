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

Taken branches per workload at M29 (`f3694d1`), callgrind, program code only: conditional
branches executed / taken, and unconditional or indirect jumps. Every M29 `-O1` block is
emitted in IR order, so the hot successor is often reached by a taken jump.

| Workload | cond executed | cond taken | jumps | taken + jumps |
|---|---:|---:|---:|---:|
| lua/benchmarks | 930.1M | 602.1M | 1243.8M | 1845.9M |
| lua/closures | 61.6M | 48.5M | 52.9M | 101.5M |
| lua/coroutines | 46.4M | 32.9M | 34.1M | 66.9M |
| lua/format | 30.0M | 18.1M | 14.5M | 32.6M |
| lua/gc | 152.3M | 84.0M | 77.0M | 161.0M |
| lua/math | 918.6M | 529.3M | 1020.2M | 1549.6M |
| lua/objects | 191.2M | 117.3M | 110.2M | 227.6M |
| lua/strings | 46.5M | 29.5M | 23.0M | 52.5M |
| lua/tables | 3501.5M | 1768.3M | 991.5M | 2759.8M |
| sqlite | 296.1M | 180.2M | 183.9M | 364.1M |
| qjs | 293.6M | 204.8M | 335.6M | 540.4M |
| awk | 264.6M | 214.3M | 37.4M | 251.7M |
| zlib | 816.8M | 525.3M | 37.9M | 563.2M |
| doom | 2488.2M | 2048.4M | 1759.8M | 3808.1M |

M29 `.text` (bytes): lua 255,886; sqlite 1,717,038; doom 305,774; qjs 1,530,542; zlib
72,525; awk 107,685.

## Implementation

`src/backend/blockorder.rs` (new), used by instruction selection (`isel.rs`) when
`Passes.layout` (`--own-passes=layout`, part of `all`, so on at `-O1`) and register
allocation are both on (an explicit list needs `regalloc,layout`). Steps, with the sources:

1. Branch probabilities. Ball–Larus heuristics [1] for each two-way branch: loop branch
   (back edge 0.88), loop exit (0.80), pointer (`== null`, `p == q` unlikely, 0.60), opcode
   (`< 0`, `<= 0`, `== constant` unlikely, 0.84), and for a successor that does not
   postdominate the branch [4]: loop header (0.75), call (0.78), return (0.72). The hit
   rates are the ones Ball and Larus measured, as Wu and Larus use them [2]; the heuristics
   that apply are combined by Dempster–Shafer [2]. In addition a successor from which every
   path ends in `unreachable` or in a call to a `noreturn` function gets 0.001 when the other
   arm can return (that probability is fixed; the heuristics are not applied to such a
   branch). A switch weights each edge (every case and the default) equally, 1 for an edge to
   a block that can return and 0.001 for an edge to one that cannot, and adds the weights of
   edges that reach the same block before normalising: a default and one case to A and a
   second case to B give A 2/3 and B 1/3.
2. Block frequencies by Wu–Larus propagation [2]: innermost loop first, cyclic probability
   per header, capped at 0.99.
3. Positioning after Pettis–Hansen [3]: chains merged along edges heaviest first (an edge
   joins the chain ending at its source to the chain starting at its target); then chains
   placed from the entry's, each time the chain reached by the heaviest edge from blocks
   already placed; chains whose blocks all run below 1% of the entry, or cannot return, go
   last. Paths that cannot return are never chained with the others.

Not done: `__builtin_expect` (the front end accepts it but emits no hint the back end could
read; that needs an IR change, left for a later milestone), and Pettis–Hansen procedure
splitting (cold code stays in its function, at its end).

Bug found on the way: instruction selection numbered ABI calls by a running counter
(`call_i`) that assumed blocks are emitted in block order; with another order a call took
another call's save list (`m21_regalloc.c` printed a wrong hash). Each block now starts at
its own first call index.

## Candidates

All candidates are the same estimate and chains; they differ in when a branch may leave its
IR fall-through. Knob `bias` (environment `HCC_M30=bias=X` for experiments): a branch whose IR
order falls through to one successor gives that up only for a successor at least X likely.
Placement orders tried on `.text` only (heaviest edge from any placed block, from the chain
placed last, chains in IR order) changed `.text` by under 1%, so the default (heaviest) stayed.

Screening: five layouts per build (M29 `layout.py`, seeds 1–5, the M29 assembler option
on), median of 5 interleaved runs per layout, pinned, stall guard; change of the median of
the layout medians vs M29.

| Workload | A: bias 0 | B: bias 0.8 | C: bias 0.9 |
|---|---:|---:|---:|
| lua/benchmarks | −8.1% | −8.7% | −8.9% |
| lua/closures | −2.5% | −2.2% | −3.6% |
| lua/coroutines | −5.1% | −4.7% | −5.2% |
| lua/format | −3.8% | −2.4% | −3.3% |
| lua/gc | −3.2% | −5.0% | −2.8% |
| lua/math | −7.2% | −6.0% | −6.5% |
| lua/objects | −8.6% | −7.0% | −4.9% |
| lua/strings | −9.8% | −8.3% | −7.4% |
| lua/tables | **−15.6%** | −5.9% | −9.6% |
| sqlite | −5.1% | −6.8% | −6.6% |
| qjs | −5.9% | −5.6% | −5.5% |
| awk | −8.2% | −6.0% | −4.0% |
| zlib | −0.1% | −1.5% | −1.4% |
| doom | −4.2% | −4.8% | −5.0% |
| taken + jumps | −19% to −55% | −13% to −47% | −12% to −47% |
| `.text` | +0.3% to +5.8% | −0.1% to +4.6% | −0.7% to +2.7% |
| `Ir` | −3.0% to +0.05% (doom −6.7%) | similar | similar |

Kept: A (bias off). It is fastest on `tables.lua` (the most layout-sensitive workload) and
on most Lua scripts and awk; B and C are 1–2 points better on sqlite, zlib and DOOM, within
about twice the noise, and cost about half of the `tables.lua` gain. The price of A is
`.text`: unlikely arms of `if`s go out of line, so each costs a jump back and the branch to
it often needs a 32-bit displacement (zlib: rel32 conditional branches 222 → 706).
Measured with the M29 assembler option, which pads those longer branches too. (The
screening builds came before the fix that keeps blocks that cannot return out of hot chains and before
the review fixes (fixed cold-edge probability, return heuristic guard, one cold classification for
chains); the final build, measured below, has them, and its `tables.lua` gain is −13.0% instead of
−15.6%.)

## Result

The final compiler is `d119f00` (last `src/` change); the gates ran on its build. The
measurements below were made with the build of `2b92308`. The two later `src/` commits do
not change the emitted code: `4c5cd94` changes how chains are merged internally, and
`d119f00` makes `verify::reverse_postorder` and `verify::predecessors` linear (the former
rebuilt a block's successor list at every step of its walk, so a switch with `k` arms cost
`O(k^2)`; this made the unit test `large_inputs_stay_linear` take 13 s in a debug build and
26 s on the CI runner, over its 20 s wall-clock bound). The assembly for Lua, SQLite, DOOM,
QuickJS, zlib and awk is byte-identical across `2b92308`, `4c5cd94` and `d119f00` (checked
file by file; only a `.file` path differs), so `Ir`, `.text`, taken branches and wall time
are the same for all three. Compile time was not re-measured after `2b92308`; neither later
change adds work (`d119f00` removes some), and the figures below are those of `2b92308`.
The scaling test now compares the time of `order` at `n = 8000` and `n = 32000` over four
wide shapes (ratio bound 10; linear gives about 4, quadratic about 16) instead of an
absolute wall time; with the old `reverse_postorder` it fails (1.1 s against 16.9 s).
Results: taken branches −19% to −55%, `Ir` −0.05% to −6.6%, `.text` +0.6%
to +6.3%, wall time (layout-randomised, 7 layouts per build, median of 9) −0.6% (zlib) to
−13.0% (`tables.lua`), geomean −5.9%, DOOM −4.3% with its spread 10.0% → 1.4%; `tables.lua`'s
spread stays at about 8% to 9%. Full tables: [docs/BACKEND_PERF.md](BACKEND_PERF.md), M30
results. Compile time about +1.5% on DOOM and +4.7% to +6.6% on SQLite (two interleaved runs;
the SQLite samples span 14%). One `own_big_bench` single-layout comparison has `closures.lua`
16% slower, where the layout-randomised run has it 1.7% faster. All 15 gates and the CI form (`cargo fmt --check`, `clippy -D warnings`, debug
`cargo test --lib`) pass at
`d119f00` (cargo tests, three harness runs, torture O0/O1, Csmith CI O0/O1, abi_fuzz,
constfold_fuzz, Lua, SQLite, DOOM, `-O0` identity with M29, 1000-seed Csmith campaign: 909
valid comparisons, no candidate failure; 91 seeds crash the reference compiler and are not
comparisons). The same 15 passed at `4c5cd94`, `2b92308` and `446616f`.

What the profile says about why: the conditional taken rate falls in every workload with a
loop-and-branch-heavy core (zlib 64% → 33%, DOOM 82% → 62%), and the instructions saved by
fewer jumps (DOOM −6.6% `Ir`) come on top of the better fall-through. The M29 padding (`-mbranches-within-32B-boundaries`) stays on and every layout above was
built with it; M30 did not re-measure whether it still pays on the reordered code.

## Not done, and next

- `__builtin_expect`: needs an IR hint (the front end emits none), so the heuristic that
  would use it is absent.
- Procedure splitting (Pettis–Hansen): cold blocks stay at the end of their function.
- The `.text` growth could be cut by letting short unlikely arms stay inline (the `bias` knob
  does that at the cost of about half the `tables.lua` gain); a size-aware rule (inline an arm
  only when it is a few bytes) was not tried.
- Recommended next milestone: hot/cold splitting of functions (with `noreturn` and error
  paths in `.text.unlikely`), or the size-aware fall-through rule, whichever the profile
  after M30 ranks higher; the M24 list otherwise continues with address-mode folding.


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

