# M49: General `-O2` register allocator — hole-aware liveness, live-range splitting, rematerialisation, and frequency-weighted coalescing (base `b293927`)

## Question

After M48 ([BACKEND_PROFILE_M48.md](BACKEND_PROFILE_M48.md)) was merged into
`own-backend` (`b293927`), Callgrind profiles across all 32 workloads
(Lua 9, SQLite, DOOM, QuickJS, and 20 random programs) showed that hcc's own
native back-end executed **4.01 B extra spill/reload instructions** (5.54 B vs
1.53 B) and **2.50 B extra register-to-register copies** compared with Clang
`-O2` — a **6.51 B** ceiling of allocator-driven overhead, concentrated in
`luaV_execute`, `JS_CallInternal`, `sqlite3VdbeExec`, DOOM's pixel loops
(`DG_DrawFrame`, `cmap_to_fb`, `R_RenderSegLoop`), and the 20 random
programs.

On 2026-12-20 the owner, Keith Haviland, approved the M49 design: a dedicated
`-O2` register allocator (`src/backend/regalloc/o2/`), gated strictly behind
`Passes::regalloc_o2` so `-O0` and `-O1` stay 100% byte-identical.

*Measurement note:* this computer has no hardware PMU counters, so instruction
counts come from Valgrind Callgrind (`totals:` / `summary:` across program
plus C library) and timings come from quiet single-core interleaved medians on
CPU 7 (5 rounds).

## Summary

- **Change.** All compiler changes live in `src/backend/` (new module
  `src/backend/regalloc/o2/` plus hooks in `opt/mod.rs`, `emit.rs`,
  `isel.rs`, `edges.rs`, `addr.rs`, `frame.rs`, `direct.rs`,
  `slot_order.rs`, and `regalloc/{mod,region,slots,split,stab,wrap}.rs`).
  `Passes::regalloc_o2` is enabled only at `-O2`+ (`false` at `-O0` and
  `-O1`). Against `b293927`, both `-O0` and `-O1` assembly are **100%
  byte-identical** (**732/732** corpus files identical at `-O0`, **732/732**
  identical at `-O1`, 0 differ, 0 accept-mismatch).
- **Instructions (Callgrind `totals:`, program + C library, 32 workloads):**
  total executed instructions drop from **124.812 B to 123.347 B (−1.465 B,
  −1.17%)**, moving from **1.316x to 1.300x Clang `-O2`** (94.856 B); the
  **32-workload geometric mean drops from 2.345x to 2.303x Clang `-O2`**.
  Four of five suites improve: **QuickJS −2.43%** (`1.551x → 1.514x`),
  **Lua −1.65%** (−1.223 B, `1.148x → 1.129x`), **Random 20 −0.95%**
  (`3.883x → 3.846x`), and **SQLite −0.16%** (`1.328x → 1.326x`); DOOM is
  slightly higher (+0.22%, `1.268x → 1.271x`).
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):**
  total wall-clock time across all 32 workloads moves from **9.437 s to
  9.419 s (−0.19%, 1.099x → 1.097x Clang `-O2` 8.588 s)**; the 32-workload
  geometric mean moves from 1.300x to 1.315x Clang `-O2`. Against Clang
  `-O2`: **QuickJS 1.520x → 1.414x (−6.96%)**, **Lua 1.039x → 1.024x
  (−1.42%)**, **SQLite 1.219x → 1.206x (−1.07%)**, **DOOM 0.973x → 0.988x**
  (+1.61%, still faster than Clang `-O2`), and **Random 20 1.451x → 1.491x**
  (+2.78%).
- **Correctness:** all 32 workloads give the same results as Clang `-O2`
  (32/32 agree, 0 mismatches); zlib (`-O2`, 17/17 files, 60/60 round-trips)
  and One True AWK (`-O2`, 31/31 bugs-fixed) give the same results as Clang;
  723/723 unit tests and 63/63 backend program tests (including new
  header-free `tests/backend/m49_regalloc.c`) pass; **1,000/1,000 YARPGen
  `-O2`** seeds agree (0 candidate failures); **909/909 valid Csmith `-O2`**
  comparisons agree (0 wrong-output, 0 crash/ICE, 0 bad-IR; 1 slow seed #139
  exceeded the 8 s CPU limit — identical to M48 `b293927`, and gives the same
  checksum `BFDCFA1F` as Clang `-O2` when run without the 8 s cap).

## Design

`src/backend/regalloc/o2/` implements five cooperating stages, preserving
all existing safety boundaries (`calls_setjmp` bailout, `indirectbr`
phi-in-memory and no-split guard, fixed-register / leaf / TLS / inline-asm
clobbers, M48 tail-call exclusions, and `TEMP` strictly intra-block):

1. **Exact hole-aware liveness & frequency weighting (`ranges.rs`):**
   Uses exact `PosSet` multi-range liveness (`live_for_coalesce`) and
   `blockorder::Estimate` block frequencies (with a depth-scaled floor for
   non-cold blocks inside loops so large N-way interpreter switches are not
   starved), backed by an O(log k) hole-aware `RegOccupancy` table.
2. **SSA rematerialisation (`remat.rs`):**
   Identifies cheap recomputable SSA values (integer constants, non-TLS global
   RIP addresses with constant offsets, fixed-`alloca` frame addresses with
   constant offsets, and `blockaddress` constants) and lowers spilled uses
   via `emit_remat` without allocating a spill slot or emitting a spill store.
3. **Priority-guided allocation with eviction and live-range splitting (`alloc.rs`):**
   Assigns segments in priority order with frequency-weighted ABI, phi, and
   two-address (including commutative) partner hints. Non-call-crossing
   segments prefer `LEAF` and already-used `POOL` registers before opening
   new callee-saved registers, keeping `TEMP` (`%rax/%rcx/%rdx`) strictly
   last. Eviction requires both strictly lower victim priority and strictly
   lower combined victim weight. Exact-CFG-boundary-cost block-level splitting
   splits across call sites, loop regions (including loop-carried `Phi`s),
   and conflict-free subsets, guarded by a profitability threshold and a
   12-edge fanout cap so high-fanout switch headers are not shredded.
4. **Resolution, coalescing, and spill-slot reuse (`resolve.rs`, `edges.rs`, `wrap.rs`):**
   Resolves split segments via `Alloc::home_at(reg, pos)`, CFG-induction
   parallel edge moves (`edges.rs`), and mid-block split moves, followed by
   union-find group coalescing, `second_chance`, single-block hot-stretch
   splitting, `free_callee_saved`, exact call/def saves, `slots::share`,
   and `wrap::shrink_wrap` (extended for split segments and split-phi
   predecessors).
5. **Hole-aware XMM allocation (`xmm.rs`):**
   Priority-guided hole-aware allocation across `%xmm2`–`%xmm15` weighted by
   `blockorder::Estimate`, with exact `xmm_call_saves`.

## Detailed Results (32 Workloads)

| Workload | Clang `-O2` Ir | M48 `own -O2` Ir | M49 `own -O2` Ir | Ir Δ (M49 vs M48) | Clang `-O2` WC | M48 `own -O2` WC | M49 `own -O2` WC | WC Δ (M49 vs M48) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lua:benchmarks` | 15.092 B | 17.310 B (1.147x) | 16.714 B (1.107x) | −3.44% | 1.098 s | 1.112 s (1.012x) | 1.099 s (1.001x) | −1.12% |
| `lua:closures` | 1.241 B | 1.456 B (1.174x) | 1.407 B (1.134x) | −3.40% | 0.151 s | 0.157 s (1.041x) | 0.157 s (1.041x) | +0.06% |
| `lua:coroutines` | 0.734 B | 0.902 B (1.229x) | 0.873 B (1.190x) | −3.16% | 0.084 s | 0.089 s (1.057x) | 0.088 s (1.049x) | −0.68% |
| `lua:format` | 1.221 B | 1.307 B (1.071x) | 1.303 B (1.067x) | −0.33% | 0.110 s | 0.117 s (1.067x) | 0.115 s (1.049x) | −1.69% |
| `lua:gc` | 2.777 B | 3.021 B (1.088x) | 3.017 B (1.087x) | −0.13% | 0.240 s | 0.256 s (1.067x) | 0.253 s (1.052x) | −1.40% |
| `lua:math` | 12.674 B | 14.035 B (1.107x) | 13.679 B (1.079x) | −2.54% | 1.058 s | 1.103 s (1.042x) | 1.097 s (1.037x) | −0.55% |
| `lua:objects` | 2.738 B | 3.264 B (1.192x) | 3.271 B (1.195x) | +0.20% | 0.208 s | 0.222 s (1.069x) | 0.222 s (1.068x) | −0.05% |
| `lua:strings` | 0.612 B | 0.679 B (1.111x) | 0.664 B (1.085x) | −2.31% | 0.055 s | 0.065 s (1.185x) | 0.060 s (1.099x) | −7.33% |
| `lua:tables` | 27.633 B | 32.322 B (1.170x) | 32.147 B (1.163x) | −0.54% | 1.703 s | 1.767 s (1.038x) | 1.727 s (1.014x) | −2.25% |
| **Lua (9)** | **64.720 B** | **74.297 B (1.148x)** | **73.075 B (1.129x)** | **−1.65%** | **4.707 s** | **4.888 s (1.039x)** | **4.819 s (1.024x)** | **−1.42%** |
| **SQLite** | **2.856 B** | **3.792 B (1.328x)** | **3.786 B (1.326x)** | **−0.16%** | **0.270 s** | **0.329 s (1.219x)** | **0.326 s (1.206x)** | **−1.07%** |
| **DOOM** | **19.458 B** | **24.680 B (1.268x)** | **24.735 B (1.271x)** | **+0.22%** | **2.168 s** | **2.109 s (0.973x)** | **2.143 s (0.988x)** | **+1.61%** |
| **QuickJS** | **3.574 B** | **5.544 B (1.551x)** | **5.410 B (1.514x)** | **−2.43%** | **0.257 s** | **0.391 s (1.520x)** | **0.364 s (1.414x)** | **−6.96%** |
| **Random 20** | **4.248 B** | **16.497 B (3.883x)** | **16.341 B (3.846x)** | **−0.95%** | **1.186 s** | **1.720 s (1.451x)** | **1.768 s (1.491x)** | **+2.78%** |
| **All 32 sum** | **94.856 B** | **124.812 B (1.316x)** | **123.347 B (1.300x)** | **−1.17%** | **8.588 s** | **9.437 s (1.099x)** | **9.419 s (1.097x)** | **−0.19%** |
| **Geo mean vs Clang** | **1.000x** | **2.345x** | **2.303x** | — | **1.000x** | **1.300x** | **1.315x** | — |

## Honest Accounting vs Scoping Targets

Scoping estimated −2.6 B to −3.6 B executed instructions (−2.1% to −2.9%) and
−1.5% to −3.0% total wall-clock time. M49 achieved **−1.465 B (−1.17%)**
instructions and **−0.19%** total wall-clock time, with **QuickJS hitting the
wall-clock target (−6.96%)** and **Lua (−1.65% Ir, −1.42% WC)** and
**SQLite (−1.07% WC)** all improving cleanly. Three concrete factors account
for the remaining headroom:

1. **DOOM inner loops (+54.5 M net Ir):** M49 eliminated **692.0 M**
   register-copy instructions in `DG_DrawFrame` (−14.3%), but `cmap_to_fb`
   (+348 M), `R_DrawSpan` (+217 M), and `R_DrawColumn` (+194 M) each added
   1–3 instructions inside their tight pixel loops when values were placed in
   `TEMP` (`%rax/%rcx`) before `free_callee_saved` freed a `POOL`
   register, causing `isel` scratch copies.
2. **SQLite `sqlite3VdbeExec`:** Every other hot SQLite function improved
   strongly (`checkTreePage` −23.0 M, `sqlite3VdbeRecordCompareWithSkip`
   −14.6 M, `sqlite3BtreeTableMoveto` −13.6 M, `vdbeRecordCompareInt`
   −13.4 M, `sqlite3BtreeIndexMoveto` −11.9 M), but `sqlite3VdbeExec`
   (+68 M) still has 4 spilled phis at its 170-way dispatch header.
3. **Random 20 wall-clock (+2.78% despite −0.95% Ir):** Static spill counts
   dropped sharply on the heaviest YARPGen functions (e.g. `yarpgen-40`
   −28% frame ops, `yarpgen-224` −31% frame ops), but microarchitectural
   loop alignment and register-dependency chains in small kernels leave
   wall-clock slightly above M48; M50's loop optimisations (unrolling, wide
   fills, dead-store elimination, stronger hoisting) directly target Random 20.
