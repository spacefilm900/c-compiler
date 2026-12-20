# M48: `-O2` tier foundation — broader inlining, sibling tail calls, and addressing-mode/RMW code generation (base `7260b6e`)

## Question

After M47 ([BACKEND_PROFILE_M47.md](BACKEND_PROFILE_M47.md)) was merged
into `own-backend` (`7260b6e`), a fresh profile compared hcc's own native
back-end at `-O1` with Clang `-O2` on 32 workloads (Lua 9, SQLite, DOOM,
QuickJS and 20 random programs). hcc's own native back-end took 1.108x as
long as Clang `-O2` in total wall-clock time (1.309x geometric mean) and
executed 1.356x as many instructions (+33.7 B). Compiling hcc's own
front-end IR with Clang `-O2` ran in 0.989x the time of Clang `-O2`, so
the gap is in the back end's optimiser and code generator, not in the
front end. The largest parts of the instruction gap were address
calculations (+10.3 B), alignment `nop` padding (+5.6 B), register
spilling in interpreter loops (+5.2 B), loops and array fills (+6.2 B),
and conservative inlining and missing tail calls (+3.6 B).

On 2026-12-20 the owner, Keith Haviland, approved the `-O2` roadmap
M48–M52:

| Milestone | Theme |
| --- | --- |
| **M48** | `-O2` tier foundation, broader inlining, sibling tail calls, addressing-mode and read-modify-write code generation |
| **M49** | `-O2` register allocator: general live-range splitting and rematerialisation |
| **M50** | `-O2` loop optimisations: unrolling, wide constant fills, dead-store elimination, stronger hoisting |
| **M51** | Deeper scalar IR passes: value ranges / known bits, jump threading, struct splitting, redundancy elimination |
| **M52** | SSE2 auto-vectorisation of simple inner loops and alignment-padding tuning |

## Summary

- **Change.** All compiler changes live in `src/backend/` and
  `src/driver.rs`. A new `-O2` tier (`-O2`, `-O3`, `-Os` and `-Oz` select
  it) enables three new passes (`inline_o2`, `tailcall`, `addr_fold_o2`)
  that are off at `-O0` and `-O1`. Against `7260b6e`, both `-O0` and
  `-O1` assembly are 100% byte-identical (731/731 files identical at each
  level, 0 differ, 0 accept-mismatch).
- **Instructions (Callgrind `summary:` totals, program + C library):**
  total executed instructions across all 32 workloads drop from
  **128.380 B to 124.721 B (−2.85%, −3.659 B)**, moving from **1.354x to
  1.315x Clang `-O2`** (94.810 B); the 32-workload geometric mean moves
  from **2.371x to 2.345x Clang `-O2`**. Every suite total falls: Lua
  −3.97%, SQLite −1.70%, QuickJS −1.41%, Random 20 −1.13%, DOOM −1.01%.
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):**
  total wall-clock time across all 32 workloads drops from **9.396 s to
  9.281 s (−1.2%, 1.106x → 1.093x Clang `-O2` 8.492 s)**; the
  **32-workload geometric mean moves from 1.311x to 1.301x Clang `-O2`**.
  Against Clang `-O2`: Lua **1.048x → 1.025x**, SQLite **1.225x →
  1.207x**, DOOM **0.984x → 0.985x** (faster than Clang `-O2`), QuickJS
  **1.491x → 1.471x**, 20 random programs **1.456x → 1.457x** (+0.1%,
  within noise).
- **Correctness:** Lua, SQLite, DOOM, QuickJS and all 20 random programs
  pass at `-O2` and give the same results as Clang. All 18/18 back-end
  gates pass, including `o0-identity` (731/731) and a separate
  `o1-identity` run (731/731). 1,000 Csmith seeds at `-O2` give 909
  agreements, 91 reference timeouts and **0 candidate failures**; 1,000
  YARPGen seeds at `-O2` give 1,000 agreements and **0 candidate
  failures**.

**Actual gain against the scoping estimate.** Scoping estimated −10 to
−14 B instructions and −0.45 to −0.65 s of wall-clock time for M48. The
measured −3.66 B and −0.12 s are well short of that. The main reasons:

1. **YARPGen `hash` is still not inlined.** The small-leaf exemption from
   the caller-growth cap requires a leaf callee with no `alloca`s, but
   `hash` keeps its spilled parameters in frame slots (it has a
   `sub $0x28, %rsp` frame in the own `-O2` build), so it does not
   qualify, and it has external linkage. The 19 YARPGen programs are
   therefore flat (between −0.2 M and +16.7 M instructions each); the
   Random 20 saving comes from `csmith-20802273` (−211 M).
2. **Lua address arithmetic.** `shlq` + `addq` for scale-16 indexing and
   same-block address-chain folding remove part of Lua's `lea`
   overhead, but many `lea`s compute addresses that are reused or cross
   blocks, which M48 does not fold. Lua still saves 3.08 B instructions
   (−3.97%), the largest suite saving.
3. **QuickJS `JS_CallInternal` and the SQLite/Lua interpreter loops** are
   dominated by register spilling and stack traffic. M48 deliberately
   keeps the giant-caller guard, so inlining does not grow these loops,
   and M48 does not change register allocation. QuickJS saves 77.3 M
   instructions (−1.41%) and 1.3% wall-clock.

These are the targets of M49 (general live-range splitting) and M50
(loop optimisations); inlining small helpers that keep their parameters
in frame slots is a candidate follow-up.

## The change

1. **`-O2` tier plumbing (`src/driver.rs`, `src/backend/opt/mod.rs`,
   `isel.rs`, `emit.rs`).** `-O0` selects level 0, `-O`/`-O1` level 1,
   and `-O2`/`-O3`/`-Os`/`-Oz` level 2. `Passes::O1` is frozen as the M47
   `-O1` set; `Passes::O2` adds the booleans `inline_o2`, `tailcall` and
   `addr_fold_o2`, each individually selectable with
   `--own-passes=...`.
2. **`-O2` inlining (`src/backend/opt/inline.rs`, `opt/mod.rs`).** A new
   `Mode::O2` raises the single-site internal callee limit
   (`SINGLE_COST` 320 → `SINGLE_COST_O2` 2000), the hot/loop-site limit
   (`HOT_COST` 96 → 160) and the medium limit (`MEDIUM_COST` 40 → 80),
   doubles the module growth budget, and exempts small leaf callees
   (≤ `SMALL_COST` = 16 instructions, no `alloca`s) from the 50%
   caller-growth cap within `SMALL_LEAF_BUDGET_O2` = 2048 and the module
   budget. The `CALLER_MAX` = 8000 guard still keeps non-tiny callees out
   of giant interpreter loops. Post-inline cleanup (`sra`, `mem2reg`,
   constant folding, dead-code elimination) runs as at `-O1`.
3. **Sibling tail calls (`src/backend/call.rs`, `isel.rs`,
   `regalloc/liveness.rs`, `regalloc/mod.rs`, `regalloc/wrap.rs`).** A
   direct or indirect call whose result is returned, either directly or
   through a branch to a shared block that only returns (with or without
   phis), becomes `jmp target` / `jmp *%r10` after restoring the
   callee-saved registers and tearing down the frame. Tail calls are
   refused when any outgoing argument would go on the stack, for
   variadic callers or callees, `setjmp` callers, `sret`/`byval`,
   `x86_fp80`, mismatched return types or return attributes, functions
   that are not frame-pointer-elimination eligible, and callers whose
   `alloca`s may escape. Tail-call sites are not treated as call
   boundaries for callee-saved pressure, and shrink-wrapping treats
   tail-call blocks as exits, so fast paths that end in a tail call can
   be shrink-wrapped (for example SQLite `getCellInfo`).
4. **Addressing modes and read-modify-write (`src/backend/addr.rs`,
   `direct.rs`, `isel.rs`).** Same-block `PtrOff`/`PtrIndex` chains fold
   into one `disp(base, index, scale)` memory operand when the folded
   registers are not overwritten by a reload or clobbered before the use;
   power-of-two scales above 8 use `shlq $k` + `addq` instead of two
   `lea`s; single-use non-volatile load–op–store patterns to the same
   address (including C-promoted `i8`/`i16` forms and pointer
   `PtrOff`) become memory read-modify-write instructions such as
   `orb $2, 1(%rdi)` and `subq $16, (%rdi)`; and `Load` →
   `ZExt`/`SExt` → `ICmp`/`test` becomes `cmp`/`test $imm, mem`. Two
   correctness fixes came out of this work: `fold_in_place` no longer
   folds through a base that is itself a folded pointer (a QuickJS
   `js_object_seal` crash), and the compare fold keeps volatile loads
   unfolded at `-O1`. The pull request review added two more fixes: the
   same-block `-O2` fold now rejects a fold when an implicit scratch write
   recorded by `leaf_clobbers` (pair `select`, `rep stosb`, wide and
   floating helpers, atomics, TLS lookups, calls) between the pointer
   definition and its last use names the base or index register, and
   `term` clears `tail_called` when it returns early after a tail-called
   `noreturn` call, so a later block keeps its branch or `ret`.

## Tests

- New unit tests: `m48_inline_o2_single_site_and_small_leaf`
  (`opt/tests.rs`); `m48_tailcall_direct_indirect_and_negative_guards`,
  `m48_addr_fold_o2_chain_shift_rmw_and_volatile_guard` and
  `m48_addr_fold_o2_chain_coalesce_and_narrow_cmp` (`codegen_tests.rs`);
  `levels_and_pass_lists` and `own_backend_levels_choose_the_passes`
  updated for the `-O2` tier. The review of the pull request added
  `m48_addr_fold_o2_rejects_implicit_pair_select_clobber` and
  `m48_tailcall_noreturn_clears_flag_for_later_blocks`. All 720 library
  tests pass.
- Header-free C test `tests/backend/m48_o2.c`, registered in
  `tests/backend_programs.rs`; all 62 back-end programs pass through the
  LLVM path and at own `-O0`, `-O1` and `-O2`.
- `tools/csmith_campaign.py` and `tools/yarpgen_campaign.py` accept
  `--backend own-O2`.

## Method

All measurements ran on the Linux x86-64 box (8 vCPUs, Intel Xeon virtual
machine, **no hardware PMU performance counters** — instruction counts
are Valgrind Callgrind `summary:` totals covering program + C library,
not hardware PMU counters). `own-O1` binaries were built with `7260b6e`
and `own-O2` binaries with the M48 compiler on branch `backend-m48`
  after the review fixes.
Quiet wall-clock timing pinned every run to CPU 7 (`taskset -c 7`) on an
otherwise idle box (load average 1.04–1.29), interleaving `own-O1`
(`7260b6e`), `own-O2` (M48) and `clang-O2` (Debian Clang 19.1.7) across 5
rounds and taking the median of each workload. The timing tool reported
0 consistency problems: every variant of every workload produced the same
output and exit status; DOOM exits with status 255 for all three
variants, as in earlier milestones.

## Timing

Quiet wall-clock medians (seconds, CPU 7, 5 interleaved rounds):

| Workload / Suite | `own-O1` (`7260b6e`) | M48 `own-O2` | Change | Clang `-O2` | `own-O1` / Clang `-O2` | M48 `own-O2` / Clang `-O2` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lua/benchmarks` | 1.147 | 1.104 | −3.8% | 1.098 | 1.044x | 1.005x |
| `lua/closures` | 0.144 | 0.147 | +1.7% | 0.139 | 1.040x | 1.058x |
| `lua/coroutines` | 0.099 | 0.090 | −9.4% | 0.085 | 1.164x | 1.054x |
| `lua/format` | 0.117 | 0.116 | −0.6% | 0.109 | 1.070x | 1.063x |
| `lua/gc` | 0.260 | 0.247 | −5.3% | 0.239 | 1.090x | 1.032x |
| `lua/math` | 1.084 | 1.086 | +0.1% | 1.054 | 1.028x | 1.030x |
| `lua/objects` | 0.233 | 0.221 | −5.1% | 0.207 | 1.129x | 1.072x |
| `lua/strings` | 0.063 | 0.064 | +2.5% | 0.053 | 1.176x | 1.205x |
| `lua/tables` | 1.754 | 1.719 | −2.0% | 1.693 | 1.036x | 1.015x |
| **Lua (9 sum)** | **4.901** | **4.793** | **−2.2%** | **4.678** | **1.048x** | **1.025x** |
| **SQLite** | **0.324** | **0.320** | **−1.5%** | **0.265** | **1.225x** | **1.207x** |
| **DOOM** | **2.096** | **2.099** | **+0.1%** | **2.131** | **0.984x** | **0.985x** |
| **QuickJS** | **0.382** | **0.377** | **−1.3%** | **0.256** | **1.491x** | **1.471x** |
| **Random (20 sum)** | **1.692** | **1.693** | **+0.1%** | **1.162** | **1.456x** | **1.457x** |
| **All 32 sum** | **9.396** | **9.281** | **−1.2%** | **8.492** | **1.106x** | **1.093x** |
| **32-workload geo mean (vs Clang `-O2`)** | **1.311x** | **1.301x** | **−0.7%** | **1.000x** | **1.311x** | **1.301x** |

The medians of CPU time give the same picture: all 32 workloads
9.381 s → 9.268 s (−1.2%), 1.107x → 1.093x Clang `-O2`, geometric mean
1.313x → 1.304x. The short Lua workloads (`closures`, `strings`, each
under 0.2 s) and the small random programs vary by a few percent between
runs; their changes are within noise.

## Instructions

Executed instructions (Callgrind `summary:` totals, program + C library):

| Suite / workload | `own-O1` (`7260b6e`) | M48 `own-O2` | Change | Clang `-O2` | M48 `own-O2` / Clang `-O2` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lua/coroutines` | 935,495,311 | 910,742,001 | −2.65% | 728,382,415 | 1.250x |
| `lua/closures` | 1,482,274,995 | 1,456,475,183 | −1.74% | 1,240,591,623 | 1.174x |
| `lua/format` | 1,315,473,314 | 1,306,922,091 | −0.65% | 1,220,461,652 | 1.071x |
| `lua/gc` | 3,195,019,273 | 3,020,662,208 | −5.46% | 2,777,010,095 | 1.088x |
| `lua/objects` | 3,402,563,675 | 3,272,849,971 | −3.81% | 2,740,468,045 | 1.194x |
| `lua/strings` | 686,552,019 | 678,287,613 | −1.20% | 611,555,883 | 1.109x |
| `lua/math` | 14,444,565,549 | 14,092,631,074 | −2.44% | 12,637,624,916 | 1.115x |
| `lua/benchmarks` | 18,183,962,211 | 17,303,392,787 | −4.84% | 15,074,163,502 | 1.148x |
| `lua/tables` | 33,784,431,717 | 32,311,135,734 | −4.36% | 27,644,107,639 | 1.169x |
| **Lua (9 sum)** | **77,430,338,064** | **74,353,098,662** | **−3.97%** | **64,674,365,770** | **1.150x** |
| **SQLite** | **3,857,725,600** | **3,792,192,752** | **−1.70%** | **2,856,374,225** | **1.328x** |
| **DOOM** | **24,931,083,733** | **24,680,459,710** | **−1.01%** | **19,458,209,872** | **1.268x** |
| **QuickJS** | **5,475,835,169** | **5,398,541,909** | **−1.41%** | **3,572,836,826** | **1.511x** |
| `random/csmith-20802273` | 4,228,464,801 | 4,017,051,314 | −5.00% | 655,565,308 | 6.128x |
| **Random (20 sum)** | **16,685,023,719** | **16,497,028,712** | **−1.13%** | **4,248,364,650** | **3.883x** |
| **All 32 sum** | **128,380,006,285** | **124,721,321,745** | **−2.85%** | **94,810,151,343** | **1.315x** |
| **32-workload geo mean (vs Clang `-O2`)** | **2.371x** | **2.345x** | **−1.10%** | **1.000x** | **2.345x** |

The 19 YARPGen programs change by between −0.2 M and +16.7 M
instructions each (`yarpgen-40` +1.11%, `yarpgen-101` +0.14%); none of
them inlines `hash`.

## What remains

With hcc's own native back-end at `-O2` at **1.093x** Clang `-O2` total
wall-clock (1.301x geometric mean) and **1.315x** in instructions, the
largest remaining gaps are the 20 random programs (3.88x Clang `-O2` in
instructions, largely uninlined `hash` calls and loop overhead),
QuickJS (1.51x instructions, 1.47x wall-clock, dominated by
`JS_CallInternal` spills) and SQLite (1.33x instructions). M49 (general
live-range splitting and rematerialisation) targets the interpreter-loop
spills; M50 targets loops; inlining small helpers whose parameters live
in frame slots is a further candidate.
