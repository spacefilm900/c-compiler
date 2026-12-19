# M47: `-O1` register allocation — call-boundary splitting, 16-byte struct copies, multi-preheader loop splits & direct `indirectbr`, and copy-elimination polish (base `1cd5eac`)

## Question

After M46 ([BACKEND_PROFILE_M46.md](BACKEND_PROFILE_M46.md)), hcc's own
native back-end at `-O1` took 1.068x as long as Clang `-O1` on Lua
(nine workloads together), 1.201x on SQLite, 0.986x on DOOM, 1.456x on
QuickJS and 1.139x on 20 random programs (32-workload geometric mean
1.157x), and ran 1.194x to 2.242x as many instructions (32-workload
geometric mean 1.592x). A fresh Callgrind profile on `1cd5eac` (the
merge of M46 into `own-backend`) found the largest register- and
stack-allocation shares of the remaining gap:

1. **QuickJS stack traffic**, mostly in `JS_CallInternal` and its
   helpers: about 116M instructions in `JS_CallInternal` alone are a
   store followed by a reload of the same slot (16-byte `JSValue`
   halves copied through `%rax` and temporary slots).
2. **Values saved to the stack around calls** in all suites (call-adjacent
   stores and reloads of several hundred million instructions in Lua,
   about 160M in QuickJS and about 78M in SQLite, as upper bounds).
3. **Interpreter-loop state kept in slots**: the `sqlite3VdbeExec`
   program counter and state bytes reloaded and stored for every opcode,
   and the QuickJS dispatch target stored to a slot before `jmp *slot`.
4. **Register-to-register copies**, partly left by width conversions
   (`movzbl`/`movzwl` chains) and by moves the coalescer misses.

The existing hole-based live-range splitting (`regalloc/split.rs`) was
left disabled: scratch experiments found three defects in it (it discards
the holes it records; `sync_holes` reloads past the end of a live
range; and holes derived from interval segments miss folded and scratch
physical-register reads). M47 therefore uses explicit split points instead.

## Summary

- **Change.** All changes live in `src/backend/` and affect only `-O1`.
  `-O0` output is 100% byte-identical against `1cd5eac` across all
  730 `o0-identity` corpus files (0 differences).
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):**
  hcc's own native back-end at `-O1` cuts total wall-clock time across
  all 32 workloads from **9.349 s to 9.310 s (−0.4%, 1.077x Clang `-O1`
  8.642 s)**, and the **32-workload geometric mean moves from 1.197x to
  1.195x Clang `-O1` (−0.1%)**:
  - Lua (9 workloads): **1.077x → 1.070x** Clang `-O1` (−0.7%;
    `strings.lua` −5.3%).
  - SQLite: **1.187x → 1.192x** Clang `-O1` (+0.4%, within noise).
  - DOOM: **0.958x → 0.957x** Clang `-O1` (−0.0%, faster than Clang
    `-O1`).
  - QuickJS: **1.434x → 1.396x** Clang `-O1` (−2.7%).
  - 20 random programs: **1.203x → 1.205x** Clang `-O1` (+0.2%, within
    noise).
- **Instructions (Callgrind `summary:` totals, program + C library):**
  total executed instructions across all 32 workloads drop from
  **128.968 B to 128.557 B (−0.32%, −0.411 B, 1.306x → 1.301x Clang `-O1`
  98.783 B)**, and the **32-workload geometric mean drops from 1.818x to
  1.812x Clang `-O1`** (−0.33%; QuickJS −5.38%, SQLite −1.36%,
  Random 20 −0.16%, DOOM −0.03%, Lua −0.01%). Every suite total falls.
- **Correctness:** Lua, SQLite, DOOM, QuickJS, and all 20 random
  programs pass and give the same results as Clang. All 18/18 back-end
  gates pass, including `o0-identity` (730/730 identical), 1,000 Csmith
  seeds at `-O0` and `-O1`, and 1,000 YARPGen seeds at `-O0` and `-O1`
  with 0 candidate failures.

The gain is well below the scoping estimate of 1.0–1.8 B instructions.
Most of the estimated opportunity (general splitting around calls and
cross-block allocation of interpreter state) needs the general splitter
deferred to `-O2`; M47's explicit split points cover the safe,
common cases and are the base for that work.

## The change

1. **Explicit call-boundary live-range splitting
   (`src/backend/regalloc/region.rs`, `mod.rs`, `wrap.rs`, `isel.rs`,
   `direct.rs`).** `Region::pre` becomes `reloads: Vec<SplitReload>`
   (`SplitReload::BlockEnd` / `SplitReload::BeforePos`).
   `assign_call_splits` gives a spilled value that is used at least
   three times in a call-free stretch a free `LEAF` or `POOL` register
   there (or a free `POOL` register across a block with calls), and
   reloads it before the stretch. Same-block stretches with no intervening
   call since the definition are skipped, because those uses are usually
   already folded into memory operands or served by `forward_slots`.
   `split.rs` keeps hole-based splitting disabled and records its three
   defects.
2. **16-byte struct copies and slot round trips
   (`src/backend/direct.rs`, `peephole.rs`).** `direct_insert` lowers
   `Op::InsertValue` by copying only the uncovered 8-byte chunks through
   `%r11`, skipping uncovered chunks of `undef`/`poison`, and writes the
   inserted field straight to `N(%rbp)` instead of
   `leaq N(%rbp), %rcx; mov %rax, (%rcx)`, which invalidated
   `forward_slots`. `forward_slots` also reuses a repeated frame load
   from an earlier load of the same slot within the block and treats
   writes through `%rbp` as invalidating.
3. **Multi-preheader loop splits and direct-table `indirectbr`
   (`src/backend/regalloc/region.rs`, `direct.rs`, `peephole.rs`).**
   Loop-boundary splitting now also covers loops with 1 to 8 outside
   entry blocks that end in an unconditional `br` to the header,
   emitting `SplitReload::BlockEnd` on every entry edge, so loop
   invariants can stay in registers. `fuse_load_indirectbr` keeps a
   table address held in a temporary register (such as `%r10` from
   `leaq table(%rip), %r10`) when no destination has phis, and
   `forward_slots` forwards `jmp *slot(%rbp)` to `jmp *%reg`.
4. **Copy-elimination polish (`src/backend/peephole.rs`).**
   `collapse_width_copies` (after `forward_slots`, respecting `#APP`
   and volatile regions) drops redundant `movzbl %rb, %rd` /
   `movzwl %rw, %rd` self-extensions and folds width-conversion chains
   through dead temporaries that do not set flags.

A first version also coalesced width casts in `regalloc/coalesce.rs` and
split call-free stretches used only twice. Callgrind showed that this
overrode two-address coalescing before `imul`/`sub` and added reloads for
values already folded, regressing DOOM (`R_DrawColumn`, `FixedMul`), Lua
`math` and one random program. Commit `50ede16` removed the width-cast
coalescing (keeping the peephole) and raised the split threshold to three
uses, after which every suite total improved.

## Tests

- Seven new unit tests: `m47_call_boundary_split_gives_spilled_value_register_in_hot_stretch`
  and `m47_multi_preheader_loop_splits_invariant_into_register`
  (`regalloc/tests.rs`); `m47_struct16_insertvalue_avoids_leaq_rcx_and_stack_reload`
  and `m47_indirectbr_folds_rip_table_load_through_r10`
  (`codegen_tests.rs`); `m47_forward_slots_reuses_repeated_frame_load`,
  `m47_forward_slots_forwards_indirect_jmp_through_slot` and
  `m47_collapse_width_copies_drops_redundant_zext_and_dead_chain`
  (`peephole.rs`). All 712 library tests pass.
- Header-free ISO C11 regression test `tests/backend/m47_o1.c`
  exercising all four items; its output gives the same results as Clang
  `-O1`.
- Full verification suite (18/18 gates, 1,000 Csmith seeds at `-O0` and
  `-O1`, 1,000 YARPGen seeds at `-O0` and `-O1`): results recorded in
  `STATUS.md`.

## Method

All measurements ran on the Linux x86-64 box (8 vCPUs, Intel Xeon virtual
machine, **no hardware PMU performance counters** — instruction counts
are Valgrind Callgrind `summary:` totals covering program + C library,
not hardware PMU counters). The "before" binaries were built with
`1cd5eac` and the "after" binaries with `50ede16`. Quiet wall-clock
timing pinned every run to CPU 7 (`taskset -c 7`) on an otherwise idle
box, interleaving `own-O1` before (`1cd5eac`), M47 `own-O1`
(`50ede16`) and `clang-O1` (Debian Clang 19.1.7) across 5 rounds and
taking the median wall-clock time of each workload. Every variant of
every workload produced the same output; DOOM exits with status 255 for
all three variants, as in earlier milestones.

## Timing

Quiet wall-clock medians (seconds, CPU 7, 5 interleaved rounds):

| Workload / Suite | Before `own-O1` (`1cd5eac`) | M47 `own-O1` | Change | Clang `-O1` | M47 / Clang `-O1` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `lua/benchmarks` | 1.143 | 1.137 | −0.5% | 1.033 | 1.10x |
| `lua/closures` | 0.141 | 0.140 | −1.0% | 0.136 | 1.03x |
| `lua/coroutines` | 0.098 | 0.100 | +2.1% | 0.083 | 1.21x |
| `lua/format` | 0.116 | 0.117 | +0.9% | 0.110 | 1.07x |
| `lua/gc` | 0.259 | 0.262 | +1.3% | 0.236 | 1.11x |
| `lua/math` | 1.095 | 1.085 | −0.9% | 1.018 | 1.07x |
| `lua/objects` | 0.231 | 0.228 | −1.2% | 0.202 | 1.13x |
| `lua/strings` | 0.065 | 0.061 | −5.3% | 0.058 | 1.06x |
| `lua/tables` | 1.732 | 1.717 | −0.9% | 1.654 | 1.04x |
| **Lua (9 sum)** | **4.880** | **4.848** | **−0.7%** | **4.529** | **1.070x** (was 1.077x) |
| **SQLite** | **0.324** | **0.325** | **+0.4%** | **0.273** | **1.192x** (was 1.187x) |
| **DOOM** | **2.098** | **2.097** | **−0.0%** | **2.190** | **0.957x** (was 0.958x) |
| **QuickJS** | **0.390** | **0.379** | **−2.7%** | **0.272** | **1.396x** (was 1.434x) |
| **Random (20 sum)** | **1.658** | **1.661** | **+0.2%** | **1.378** | **1.205x** (was 1.203x) |
| **All 32 sum** | **9.349** | **9.310** | **−0.4%** | **8.642** | **1.077x** (was 1.082x) |
| **32-workload geo mean (vs Clang `-O1`)** | **1.197x** | **1.195x** | **−0.1%** | **1.000x** | **1.195x** |

The medians of CPU time give the same picture: all 32 workloads
9.336 s → 9.296 s (−0.4%), geometric mean 1.198x → 1.196x Clang `-O1`.
Changes of a few tenths of a percent on SQLite and the random programs
are within run-to-run noise.

## Instructions

Executed instructions (billions, Callgrind `summary:` totals, program + C library):

| Suite | Before `own-O1` (`1cd5eac`) | M47 `own-O1` | Change | Clang `-O1` | M47 / Clang `-O1` |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Lua (9 sum)** | 77.461 | 77.456 | −0.01% | 64.528 | 1.200x (was 1.200x) |
| **SQLite** | 3.912 | 3.859 | −1.36% | 2.913 | 1.325x (was 1.343x) |
| **DOOM** | 24.938 | 24.931 | −0.03% | 21.335 | 1.169x (was 1.169x) |
| **QuickJS** | 5.946 | 5.626 | −5.38% | 3.795 | 1.483x (was 1.567x) |
| **Random (20 sum)** | 16.712 | 16.685 | −0.16% | 6.212 | 2.686x (was 2.690x) |
| **All 32 sum** | **128.968** | **128.557** | **−0.32%** | **98.783** | **1.301x** (was 1.306x) |
| **32-workload geo mean (vs Clang `-O1`)** | **1.818x** | **1.812x** | **−0.33%** | **1.000x** | **1.812x** |

Per workload, the largest drops are QuickJS (−320.1M) and SQLite
(−53.0M). A few Lua workloads rise slightly (`math` +45M,
`coroutines` +14M, `tables` +15M), balanced by falls elsewhere in Lua.

## What remains

With hcc's own native back-end at `-O1` at **1.195x** Clang `-O1`
geometric mean (and **1.077x** total wall-clock across all 32 workloads),
the main remaining gaps are the 20 random programs (2.69x Clang `-O1` in
instructions, mostly helper functions that Clang inlines and own `-O1`
leaves out of line), QuickJS (1.40x wall-clock) and SQLite (1.19x).
Candidates: a general live-range splitter on explicit split points for
`-O2`, more aggressive inlining of small helpers, and Lua `TValue`
index arithmetic that emits two `lea`s where one would do.
