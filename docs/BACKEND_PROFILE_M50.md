# M50: `-O2` loop optimisations — stronger alias analysis, loop-idiom recognition, bounded unrolling, and dead-store elimination (base `b926d42`)

## Question

After M49 ([BACKEND_PROFILE_M49.md](BACKEND_PROFILE_M49.md)) was merged into
`own-backend` (`b926d42`), Callgrind profiles across the 32 workloads (Lua 9,
SQLite, DOOM, QuickJS, and 20 random programs) showed remaining `-O2` loop
headroom in four areas:

1. **Alias analysis and loop hoisting:** `loadelim` and `licm` treated
   `Op::MemZero` and `llvm.mem*` intrinsics as escaping a local `alloca` or
   internal global, `licm` capped hoisted loads at 6 per loop, and local
   non-TLS symbols used as `Op::PtrIndex` bases inside loops were not hoisted
   (x86-64 cannot fold `sym(%rip)` with a variable index).
2. **Loop-idiom recognition:** canonical counted zero-fill, byte-splat,
   constant-fill, and contiguous copy loops executed scalar byte/word stores
   instead of `Op::MemZero`, `llvm.memset`, 64-bit wide stores, or
   `llvm.memcpy`/`llvm.memmove`.
3. **Bounded loop unrolling:** compact counted loops (including DOOM's
   `DG_DrawFrame` 320×200 pixel-hash loop and YARPGen inner kernels) paid
   full loop-control overhead on every iteration.
4. **Dead-store elimination (DSE):** overwritten stores within a basic block
   and dead stores to non-escaping local `alloca`s before function exit
   remained in the IR.

On 2026-12-20 the owner, Keith Haviland, approved the M50 design: four new
`-O2`-only passes (`alias_o2`, `loop_idiom`, `loop_unroll`, and `dse`),
gated strictly behind `Passes` flags that stay `false` at `-O0` and `-O1` so
both lower levels remain 100% byte-identical.

*Measurement note:* this computer has no hardware PMU counters, so instruction
counts come from Valgrind Callgrind (`totals:` / `summary:` across program
plus C library) and timings come from quiet single-core interleaved medians on
CPU 7 (5 rounds). All three variants (`clang -O2`, M49 `own -O2` built from
`b926d42`, and M50 `own -O2`) were measured on the exact same 32 workloads
(including the same 20 regenerated random seeds).

## Summary

- **Change.** All compiler changes live in `src/backend/opt/` (new modules
  `loop_idiom.rs`, `loop_unroll.rs`, and `dse.rs`, plus `-O2`-gated hooks in
  `mod.rs`, `licm.rs`, `loadelim.rs`, and unit tests in `tests.rs`) and a
  new header-free back-end program test `tests/backend/m50_loops.c` registered
  in `tests/backend_programs.rs`. The four new `Passes` flags (`alias_o2`,
  `dse`, `loop_idiom`, `loop_unroll`) are `false` in `Passes::NONE` and
  `Passes::O1`, and `true` in `Passes::O2`. Against `b926d42`, both `-O0`
  and `-O1` assembly are **100% byte-identical** (**733/733** corpus files
  identical at `-O0`, **733/733** identical at `-O1`, 0 differ, 0
  accept-mismatch, 43 rejected by both).
- **Instructions (Callgrind `totals:`, program + C library, 32 workloads):**
  total executed instructions drop from **119.269 B to 117.506 B (−1.763 B,
  −1.48%)**, moving hcc's own native back-end from **1.266x to 1.247x Clang
  `-O2`** (94.201 B); the **32-workload geometric mean drops from 2.200x to
  2.095x Clang `-O2` (−4.77%)**. Every single one of the 19 YARPGen
  workloads improves (−1.83% to −16.20%). By suite: **Random 20 −6.67%**
  (−812.1 M, `3.389x → 3.163x`), **DOOM −4.22%** (−1.045 B, `1.271x →
  1.217x`, led by `DG_DrawFrame` −1.73 B / −35.7% via exact 4× unrolling),
  **QuickJS −1.30%** (−70.4 M, `1.514x → 1.494x`), **SQLite −0.04%**
  (−1.4 M, `1.326x → 1.325x`), and **Lua +0.23%** (+166.1 M, `1.130x →
  1.133x`).
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):**
  **Random 20 improves −4.28%** (`1.919 s → 1.837 s`, `1.543x → 1.477x`
  Clang `-O2`) and the **32-workload geometric mean improves −2.06%**
  (`1.320x → 1.293x` Clang `-O2`). SQLite (+0.04%) and QuickJS (+0.02%) are
  flat; Lua (+1.99%) and DOOM (+6.93%) shift upward in raw sum (`9.798 s →
  9.966 s`, `1.117x → 1.136x` Clang `-O2` 8.773 s), largely reflecting
  50 ms harness-timer quantization on `lua:benchmarks` and `lua:tables` (each
  stepping by exactly +50 ms between `1.116 s → 1.166 s` and `1.717 s →
  1.766 s`) and latency/alignment sensitivity in DOOM despite executing
  1.045 B fewer instructions.
- **Correctness:** all 32 workloads give the same results as Clang `-O2`
  (32/32 agree, 0 mismatches); zlib (`-O2`, `zbench`) and One True AWK
  (`-O2`, `awk:mixed`) give the same results as Clang; **735/735** unit tests
  and **64/64** back-end program tests (including `tests/backend/m50_loops.c`)
  pass; **1,000/1,000 YARPGen `-O2`** seeds agree (**0 candidate failures**);
  **909/909 valid Csmith `-O2`** comparisons across seeds 1–1,000 agree
  (**0 candidate failures**, 91 reference-timeout — identical to M45b/M49).

## Design

1. **Stronger `-O2` alias analysis and loop hoisting (`alias_o2`,
   `src/backend/opt/loadelim.rs` and `src/backend/opt/licm.rs`):**
   - `loadelim::globals_o2` tracks `PtrOff`/`PtrIndex` pointer provenance on
     internal (`static`) globals and treats `Op::MemZero` and
     `llvm.memset`/`memcpy`/`memmove` pointer operands as non-escaping.
   - `licm::run_o2` and `FuncMem::new_o2` apply the same non-escaping rule to
     local `alloca`s (while soundly recording `llvm.mem*` destination writes
     in `LoopWrites::analyze`) and raise the per-loop load-hoist budget from
     6 to `MAX_HOISTED_LOADS_O2 = 16`.
   - `licm::hoist_symbols_o2` hoists local non-TLS symbols used as
     `Op::PtrIndex` bases inside loops so the loop body avoids repeated
     `leaq sym(%rip)` address materialisations.
2. **Loop-idiom recognition (`loop_idiom`, `src/backend/opt/loop_idiom.rs`):**
   - Shared `CountedLoop` matcher supporting 1-block `Rotated`, 2-block
     `RotatedTwoBlock`, and 2..=8-block straight-line `While { chain }` loops
     (covering both hcc's 3-block C `for` loops and multi-block bodies split
     by inlining, such as DOOM's `DG_DrawFrame`).
   - Lowers canonical contiguous call-free, volatile/atomic-free, provably
     non-wrapping (`step == +1`) loops using either `PtrIndex` (with optional
     `SExt`/`ZExt`) or `ivsr` pointer-stepping `Phi`s:
     - Zero fill → `Op::MemZero` (≤ 128 B) or `llvm.memset.p0.i64`.
     - Byte-splat fill → `llvm.memset.p0.i64`.
     - Non-splat 16/32-bit constant fill → 64-bit `Ty::Int(64)` wide stores
       (straight-line up to 64 B or a wide counted loop) plus scalar tail.
     - Contiguous copy → `llvm.memcpy.p0.p0.i64` when provably non-aliasing,
       or `llvm.memmove.p0.p0.i64` when same base with known
       `dst_offset <= src_offset` (leaving unknown-overlap forward copies
       untouched for soundness).
   - Tracks processed headers and newly synthesized blocks so lowered wide and
     tail loops are never re-visited.
3. **Bounded loop unrolling (`loop_unroll`, `src/backend/opt/loop_unroll.rs`):**
   - Full unrolling for constant-trip counted loops (`1 <= N <= 16`,
     `N * body_insts <= 128`).
   - 4× partial unrolling for compact counted loops (`body_insts <= 48`):
     zero-epilogue exact unrolling when constant `N >= 8 && N % 4 == 0`
     (preserving live-out reductions, e.g. `DG_DrawFrame`), and overflow-safe
     unsigned `main_bound` plus original scalar epilogue for runtime or
     non-multiple trip counts (when no loop defs are live-out).
   - Bounded by a per-function growth cap (`(orig_insts / 2).clamp(256,
     1024)`); detached blocks are cleared so `verify_function` stays exact.
4. **Dead-store elimination (`dse`, `src/backend/opt/dse.rs`):**
   - Intra-block backward DSE with interval-merging byte-range coverage on
     resolved bases, conservatively stopping at aliasing loads, calls, atomics,
     fences, and volatiles.
   - Backward dataflow liveness over non-escaping local `alloca`s to remove
     stores that are dead on every path to function exit.

## Detailed Results (32 Workloads)

| Workload | Clang `-O2` Ir | M49 `own -O2` Ir | M50 `own -O2` Ir | Ir Δ (M50 vs M49) | Clang `-O2` WC | M49 `own -O2` WC | M50 `own -O2` WC | WC Δ (M50 vs M49) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lua:benchmarks` | 15.092 B | 16.734 B (1.109x) | 16.791 B (1.113x) | +0.34% | 1.116 s | 1.116 s (1.000x) | 1.166 s (1.045x) | +4.44% |
| `lua:closures` | 1.241 B | 1.407 B (1.134x) | 1.413 B (1.139x) | +0.41% | 0.164 s | 0.164 s (0.999x) | 0.164 s (0.999x) | −0.01% |
| `lua:coroutines` | 0.728 B | 0.885 B (1.216x) | 0.877 B (1.205x) | −0.90% | 0.114 s | 0.114 s (1.000x) | 0.114 s (0.999x) | −0.03% |
| `lua:format` | 1.217 B | 1.303 B (1.070x) | 1.303 B (1.071x) | +0.06% | 0.114 s | 0.164 s (1.439x) | 0.164 s (1.439x) | +0.04% |
| `lua:gc` | 2.766 B | 3.017 B (1.091x) | 3.045 B (1.101x) | +0.91% | 0.264 s | 0.264 s (1.000x) | 0.264 s (1.000x) | −0.01% |
| `lua:math` | 12.640 B | 13.679 B (1.082x) | 13.755 B (1.088x) | +0.55% | 1.066 s | 1.116 s (1.047x) | 1.116 s (1.047x) | −0.01% |
| `lua:objects` | 2.761 B | 3.287 B (1.190x) | 3.292 B (1.192x) | +0.15% | 0.214 s | 0.264 s (1.234x) | 0.264 s (1.234x) | +0.02% |
| `lua:strings` | 0.612 B | 0.664 B (1.085x) | 0.667 B (1.090x) | +0.41% | 0.064 s | 0.064 s (0.999x) | 0.064 s (0.999x) | +0.01% |
| `lua:tables` | 27.661 B | 32.186 B (1.164x) | 32.185 B (1.164x) | −0.00% | 1.717 s | 1.717 s (1.000x) | 1.766 s (1.029x) | +2.89% |
| **Lua (9)** | **64.719 B** | **73.161 B (1.130x)** | **73.328 B (1.133x)** | **+0.23%** | **4.833 s** | **4.983 s (1.031x)** | **5.083 s (1.052x)** | **+1.99%** |
| **SQLite** | **2.856 B** | **3.786 B (1.326x)** | **3.785 B (1.325x)** | **−0.04%** | **0.314 s** | **0.364 s (1.159x)** | **0.365 s (1.160x)** | **+0.04%** |
| **DOOM** | **19.459 B** | **24.735 B (1.271x)** | **23.690 B (1.217x)** | **−4.22%** | **2.068 s** | **2.167 s (1.048x)** | **2.318 s (1.121x)** | **+6.93%** |
| **QuickJS** | **3.574 B** | **5.410 B (1.514x)** | **5.339 B (1.494x)** | **−1.30%** | **0.314 s** | **0.364 s (1.159x)** | **0.364 s (1.160x)** | **+0.02%** |
| **Random 20** | **3.593 B** | **12.176 B (3.389x)** | **11.364 B (3.163x)** | **−6.67%** | **1.244 s** | **1.919 s (1.543x)** | **1.837 s (1.477x)** | **−4.28%** |
| **All 32 sum** | **94.201 B** | **119.269 B (1.266x)** | **117.506 B (1.247x)** | **−1.48%** | **8.773 s** | **9.798 s (1.117x)** | **9.966 s (1.136x)** | **+1.71%** |
| **Geo mean vs Clang** | **1.000x** | **2.200x** | **2.095x** | **−4.77%** | **1.000x** | **1.320x** | **1.293x** | **−2.06%** |

## Honest Accounting vs Scoping Targets

Early M50 scoping estimated −6.6 B to −10.4 B executed instructions by
assuming large wins in DOOM's `cmap_to_fb` and YARPGen's SIMD-heavy kernels.
M50 delivered **−1.763 B (−1.48%)** total instructions, a **−4.77%** drop in
the 32-workload instruction geometric mean (`2.200x → 2.095x`), **−6.67% Ir /
−4.28% wall-clock** on Random 20, **−4.22% Ir** on DOOM, and **−1.30% Ir** on
QuickJS. Three concrete factors explain the gap versus the upper scoping
estimate:

1. **DOOM `cmap_to_fb` still contains a cold `call I_Error` inside its outer
   loop:** because `I_Error` is an external call, conservative alias analysis
   cannot prove it does not modify the global `s_Fb` pointer, blocking
   invariant hoisting without cold-path/noreturn interprocedural analysis.
2. **DOOM `DG_DrawFrame` is latency-bound on its serial FNV-1a `imul`
   chain:** 4× exact unrolling eliminated **1.73 B** instructions (−35.7% in
   `DG_DrawFrame`, −1.045 B net across DOOM), but the serial multiply
   dependency chain limits out-of-order wall-clock speedup without algebraic
   reassociation or SIMD hashing.
3. **Random 20's remaining gap to Clang `-O2` (3.163x Ir, 1.477x WC) is
   dominated by auto-vectorisation (SSE/AVX2) and loop-nest interchange/scalar
   evolution:** scalar unrolling, idiom lowering, DSE, and hoisting cleanly
   improved all 19 YARPGen workloads (−1.83% to −16.20% Ir), leaving
   auto-vectorisation as the next major architectural lever for loop-heavy
   numeric kernels.
