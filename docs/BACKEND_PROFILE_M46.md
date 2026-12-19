# M46: `-O1` speed work — hot-call/single-site inlining, memory-operand folding, LICM loads & wide constants, IV strength reduction, and `{i64,i64}` SRA/slot forwarding (base `a8a464f`)

## Question

After M45b ([BACKEND_PROFILE_M45B.md](BACKEND_PROFILE_M45B.md)), hcc's own
native back-end at `-O1` took 1.15 times as long as Clang `-O1` on Lua
(nine workloads together), 1.21x on SQLite, 1.02x on DOOM, 1.74x on
QuickJS and 1.41x on 20 random programs (32-workload geometric mean
1.344x), and ran 1.27x to 3.34x as many instructions (32-workload
geometric mean 2.160x). A fresh Callgrind profile on `a8a464f` identified
five high-leverage `-O1` opportunities:

1. **Inlining thresholds & hot-site awareness** — hot loop call sites were
   capped by the `MANY_SITES = 32` limit, single-site internal callees
   stopped at cost 120, and small `{i64,i64}` aggregate-returning helpers
   were skipped.
2. **Memory-operand & `lea` folding** — single-use loads feeding
   `cmp`/`test` and `indirectbr` (`jmp *mem`) stayed split, and
   single-use `leaq` address calculations before memory instructions
   emitted an extra `lea` + indirect access.
3. **LICM invariant loads, wide 64-bit constants & redundant 32-bit zero
   extensions** — unaliased loop-invariant loads and 64-bit constants in
   call-free loops stayed inside inner loops, and redundant
   `movl %eR, %eR` zero-extensions remained across unreferenced
   fall-through labels and merge blocks whose predecessors all wrote the
   32-bit register.
4. **Induction-variable strength reduction (IVSR)** — inner-loop nested
   array `PtrIndex` with non-SIB scales (`∉ {1, 2, 4, 8}`) and
   induction-variable multiplies by non-power-of-two constants repeatedly
   recomputed `imul` on every iteration.
5. **`{i64,i64}` mixed-type SRA & block-local slot forwarding** —
   union-style structs (such as QuickJS `JSValue`) accessed through
   mixed integer/pointer/float types at the same offset were not scalarised
   by SRA, post-inline `alloca`s were not re-run through SRA/`mem2reg`,
   and frame-slot stores were reloaded within the same basic block.

The owner, Keith Haviland, approved this five-item M46 scope on
2026-12-19, keeping `-O0` output 100% byte-identical against
`origin/own-backend` (`a8a464f`).

## Summary

- **Change.** All changes live in `src/backend/` and affect only `-O1`.
  `-O0` output is 100% byte-identical against `a8a464f` across all
  729 `o0-identity` corpus files (0 differences).
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):**
  hcc's own native back-end at `-O1` cuts total wall-clock time across
  all 32 workloads from **10.251 s to 9.350 s (−8.8%, 1.075x Clang `-O1`
  8.699 s)**, and improves the **32-workload geometric mean from 1.344x
  to 1.157x Clang `-O1`** (hcc via LLVM `-O1` is 1.000x):
  - Lua (9 workloads): **1.148x → 1.068x** Clang `-O1` (−7.0%;
    `tables.lua` −15.1%, down to 1.03x Clang `-O1`).
  - SQLite: **1.212x → 1.201x** Clang `-O1` (−0.8%).
  - DOOM: **1.019x → 0.986x** Clang `-O1` (−3.2%, faster than Clang
    `-O1`).
  - QuickJS: **1.740x → 1.456x** Clang `-O1` (−16.3%).
  - 20 random programs: **1.413x → 1.139x** Clang `-O1` (−19.4%).
- **Instructions (Callgrind summary totals, program + C library):**
  total executed instructions across all 32 workloads drop from
  **140.643 B to 128.019 B (−9.0%, −12.62 B, 1.296x Clang `-O1`
  98.783 B)**, and the **32-workload geometric mean drops from 2.160x to
  1.592x Clang `-O1`** (Random 20 −32.9%, QuickJS −9.2%, Lua −6.2%,
  SQLite −3.4%, DOOM +0.2%).
- **Correctness:** Lua, SQLite, DOOM, QuickJS, and all 20 random
  programs pass and give the same results as Clang. All 18/18 back-end
  gates pass, including `o0-identity` (729/729 identical), 1,000 Csmith
  seeds at `-O0` and `-O1`, and 1,000 YARPGen seeds at `-O0` and `-O1`
  with 0 candidate failures.

## The change

1. **Inliner tuning (`src/backend/opt/inline.rs`).** Added `HOT_COST = 96`
   for loop call sites (even when `sites > MANY_SITES = 32`), raised
   `SINGLE_COST` from `120` to `320` for single-site internal/private
   callees (zero net module size growth), added `SMALL_AGG_COST = 32`
   for small internal `{i64,i64}` aggregate-returning helpers, and
   guarded large looping callees (`has_loop`) from being inlined into
   non-loop call sites of non-trivial callers. `run_always_inline`
   (`-O0`) is untouched.
2. **Memory-operand & `lea` folding (`src/backend/addr.rs`, `direct.rs`,
   `isel.rs`, `peephole.rs`).** Folded single-use non-volatile scalar
   `Op::Load` (and `Op::Load` + `BinOp::And $mask` + `ICmp eq/ne 0`)
   into memory-operand `cmp`/`test`, folded single-use `Op::Load`
   feeding `Term::IndirectBr` into `jmp *mem`, and added block-local
   `fold_leas` in `peephole.rs` to fold single-use `leaq ADDR, %r`
   (including `sym(%rip)` and scale-16 second `lea`s) into immediately
   following memory instructions when `%r` is provably dead.
3. **LICM invariant loads, wide 64-bit constants & `zext32` elimination
   (`src/backend/opt/loadelim.rs`, `licm.rs`, `mod.rs`, `peephole.rs`).**
   Extended `loadelim::Globals` with guaranteed mapped sizes for
   non-weak, non-TLS globals; hoisted safe, unaliased loop-invariant loads
   (`MAX_HOISTED_LOADS = 6`) and call-free loop wide 64-bit constants
   (`WIDE_CONSTS_PER_LOOP = 4`) in `licm.rs`; and added dataflow-exact
   `drop_redundant_zext32` in `peephole.rs` to drop redundant
   `movl %eR, %eR` across unreferenced fall-through labels and merge
   blocks whose predecessors all wrote 32-bit `%eR`.
4. **Induction-variable strength reduction (`src/backend/opt/ivsr.rs`,
   `mod.rs`).** Added a new `-O1` pass `opt/ivsr` (in `Passes::ALL` and
   `--own-passes=ivsr`) that hoists loop-invariant non-SIB `PtrIndex`
   expressions out of inner loops (`MAX_HOIST_PTRINDEX = 4`) and
   strength-reduces 64-bit `PtrIndex` with non-SIB scales
   (`∉ {1, 2, 4, 8}`) and 32/64-bit `Mul` by non-power-of-two constants
   on single-back-edge basic induction variables in call-free loops
   (`MAX_IVSR_PER_LOOP = 4`).
5. **Mixed-type `{i64,i64}` SRA & block-local slot forwarding
   (`src/backend/opt/sra.rs`, `mod.rs`, `peephole.rs`).** Extended
   `sra.rs` to canonicalise mixed-type accesses at the same byte offset
   (e.g. `i64`/`ptr`/`f64`/`i8`..`i32` in `JSValue`-like unions) into a
   single `i64` field with casts/masks; re-ran `sra` + `mem2reg` after
   `inline::run` when inlining modifies the module; and added block-local
   `forward_slots` in `peephole.rs` (keeping `#VOLATILE..#NO_VOLATILE`
   guards until after slot forwarding) to forward frame-slot stores
   (`N(%rbp)`/`N(%rsp)`) across non-overlapping intervening instructions
   and stores.

## Tests

- Unit tests in `src/backend/opt/tests.rs` and
  `src/backend/codegen_tests.rs` covering all five items.
- Header-free ISO C11 regression test `tests/backend/m46_o1.c`
  exercising all five items (passes at `-O0`, `-O1`, and Clang `-O1`).
- Full verification suite (18/18 gates, 1,000 Csmith seeds at `-O0` and
  `-O1`, 1,000 YARPGen seeds at `-O0` and `-O1`): results recorded in
  `STATUS.md`.

## Method

All measurements ran on the Linux x86-64 box (8 vCPUs, Intel Xeon virtual
machine, **no hardware PMU performance counters** — instruction counts
are Valgrind Callgrind `summary:` totals covering program + C library,
not hardware PMU counters). Quiet wall-clock timing pinned every run to
CPU 7 (`taskset -c 7`), interleaving `own-O1` (baseline `a8a464f`),
`m46-O1`, `llvm-O1`, and `clang-O1` (Debian Clang 19.1.7) across 5
rounds and taking the median of each workload.

## Timing

Quiet wall-clock medians (seconds, CPU 7, 5 interleaved rounds):

| Workload / Suite | Baseline `own-O1` (`a8a464f`) | M46 `own-O1` | Change | `llvm-O1` | Clang `-O1` | M46 / Clang `-O1` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `lua/benchmarks` | 1.150 | 1.123 | −2.4% | 1.081 | 1.031 | 1.09x |
| `lua/closures` | 0.154 | 0.149 | −3.1% | 0.145 | 0.143 | 1.04x |
| `lua/coroutines` | 0.109 | 0.098 | −10.3% | 0.087 | 0.083 | 1.18x |
| `lua/format` | 0.118 | 0.116 | −1.4% | 0.107 | 0.110 | 1.05x |
| `lua/gc` | 0.267 | 0.252 | −5.3% | 0.235 | 0.234 | 1.08x |
| `lua/math` | 1.093 | 1.112 | +1.8% | 0.974 | 1.021 | 1.09x |
| `lua/objects` | 0.240 | 0.223 | −7.1% | 0.199 | 0.203 | 1.10x |
| `lua/strings` | 0.065 | 0.064 | −1.8% | 0.060 | 0.058 | 1.11x |
| `lua/tables` | 2.026 | 1.719 | −15.1% | 1.623 | 1.667 | 1.03x |
| **Lua (9 sum)** | **5.222** | **4.857** | **−7.0%** | **4.512** | **4.549** | **1.068x** (was 1.148x) |
| **SQLite** | **0.328** | **0.325** | **−0.8%** | **0.260** | **0.271** | **1.201x** (was 1.212x) |
| **DOOM** | **2.241** | **2.170** | **−3.2%** | **1.952** | **2.200** | **0.986x** (was 1.019x) |
| **QuickJS** | **0.472** | **0.395** | **−16.3%** | **0.268** | **0.271** | **1.456x** (was 1.740x) |
| **Random (20 sum)** | **1.988** | **1.603** | **−19.4%** | **1.404** | **1.407** | **1.139x** (was 1.413x) |
| **All 32 sum** | **10.251** | **9.350** | **−8.8%** | **8.396** | **8.699** | **1.075x** (was 1.178x) |
| **32-workload geo mean (vs Clang `-O1`)** | **1.344x** | **1.157x** | **−13.9%** | **1.000x** | **1.000x** | **1.157x** |

## Instructions

Executed instructions (billions, Callgrind `summary:` totals, program + C library):

| Suite | Baseline `own-O1` (`a8a464f`) | M46 `own-O1` | Change | Clang `-O1` | M46 / Clang `-O1` |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Lua (9 sum)** | 82.149 | 77.056 | −6.2% | 64.528 | 1.194x (was 1.273x) |
| **SQLite** | 4.086 | 3.947 | −3.4% | 2.913 | 1.355x (was 1.402x) |
| **DOOM** | 27.112 | 27.158 | +0.2% | 21.335 | 1.273x (was 1.271x) |
| **QuickJS** | 6.528 | 5.929 | −9.2% | 3.795 | 1.562x (was 1.720x) |
| **Random (20 sum)** | 20.768 | 13.928 | −32.9% | 6.212 | 2.242x (was 3.343x) |
| **All 32 sum** | **140.643** | **128.019** | **−9.0%** | **98.783** | **1.296x** (was 1.424x) |
| **32-workload geo mean (vs Clang `-O1`)** | **2.160x** | **1.592x** | **−26.3%** | **1.000x** | **1.592x** |

On DOOM, `DG_DrawFrame` dropped from 6.228 B to 4.844 B instructions
(−1.384 B) while `cmap_to_fb` was inlined into `I_FinishUpdate`'s loop
(+0.2% total Ir), improving DOOM wall-clock time by −3.2% to 0.986x
Clang `-O1`.

## What remains

With hcc's own native back-end at `-O1` now at **1.157x** Clang `-O1`
geometric mean (and **1.075x** total wall-clock across all 32 workloads),
the main remaining gaps are QuickJS (1.46x Clang `-O1`) and SQLite
(1.20x Clang `-O1`), where large interpreter dispatch loops
(`JS_CallInternal`, `sqlite3VdbeExec`) still spill hot values across
cold call paths (live-range splitting around calls / shrink-wrapping)
and where cross-block register allocation for multi-word structs and
wider GVN/LICM could trim further instructions.
