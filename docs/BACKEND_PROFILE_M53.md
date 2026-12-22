# M53 profile: `-O2` small-leaf inlining, loop base hoisting, and leaf frames (`inline_leaf_o2`, `base_hoist_o2`, `leaf_frame_o2`)

Written 2026-12-22 (Europe/London). Branch `backend-m53`, based on `own-backend` at `cec970db30a9b3fb99dbcd1f5f74c60fb1c7f32a` (PR #150, M52). Approved by Keith Haviland on 2026-12-22 (Option A: all three `-O2`-only flags in one PR).

- **Measurement note:** this computer has **no hardware PMU counters**. Executed instruction counts come from Valgrind Callgrind `totals:` (program + C library). Wall-clock timings are quiet single-core interleaved runs pinned to CPU 7 (`taskset -c 7`), reported as medians of 15 pooled samples across three 5-round runs (and verified against medians of the three per-run medians). The harness timer reports in ~50 ms steps on short workloads.
- **Total vs average:** the *total* wall-clock ratio is the sum of the 32 workload times divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `cec970db`. Every M53 change is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, and textbook optimisation concepts. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`inline_leaf_o2`** (`src/backend/opt/inline.rs`, `src/backend/opt/mod.rs`):
   - At `-O2` only, allows small leaf callees (`c.leaf && c.alloca_bytes == 0 && cost <= SMALL_COST`) defined in the same module whose address never escapes (`referenced_otherwise`) to be treated as warm at loop call sites regardless of external linkage.
   - Scales the per-caller small-leaf growth budget with caller size (`SMALL_LEAF_BUDGET_O2.max(caller_cost).min(SMALL_LEAF_BUDGET_MAX_O2)`, capped at `12288` and bounded by the module growth budget), so large callers with hundreds of small-leaf call sites (such as YARPGen `checksum` calling `hash`) can inline them while keeping worst-case code growth bounded.
   - All existing legality guards remain unchanged: declarations, weak/`ExternWeak` definitions, `noinline`/`optnone`/`naked`/`returns_twice`, variadic functions, `byval` parameters, dynamic `alloca`s, indirect branches, taken block addresses, recursion, and `setjmp` callers are still rejected.
   - **Soundness note:** inlining an external-linkage function means a link- or load-time interposition (`LD_PRELOAD`) would not be seen at that site. hcc's own native back-end already inlined some external-linkage callees at `-O2` (e.g. 256 of 701 `hash` sites at `cec970db`) and does not emit `-fPIC` today; keeping the rule narrow (same-module, non-escaping, small leaf) bounds the policy.

2. **`base_hoist_o2`** (`src/backend/opt/licm.rs`, `src/backend/opt/loadelim.rs`, `src/backend/regalloc/o2/{mod,ranges,alloc}.rs`):
   - Tracks non-TLS, non-`ExternWeak` constant globals in `Globals::constant` and teaches `LoopWrites` that pure LLVM intrinsics do not clobber memory and `llvm.mem*` intrinsics write only their destination address; invariant loads of constant globals and non-clobbered globals can then be hoisted out of loops (only when nothing in the loop can write that global).
   - Extends symbol hoisting (`hoist_symbols_with`) to hoist local `PtrIndex` table bases out of loops even when the loop contains calls, falling back to the entry block when an `IndirectBr` (computed `goto`, as in Lua's `luaV_execute`) prevents inserting a loop preheader.
   - In `regalloc_o2`, gives hoisted `RematKind::Sym` table bases used as loop `PtrIndex` bases at 8 or more sites full spill/priority weight (`remat_scale = 1.0` in `ranges.rs`, `3.0` in `alloc.rs`) so the allocator keeps the dispatch table base in a register rather than rematerialising `leaq sym(%rip)` at every handler.

3. **`leaf_frame_o2`** (`src/backend/regalloc/o2/resolve.rs`, `src/backend/fpo.rs`, `src/backend/isel.rs`):
   - In true leaf functions (no `Op::Call` or `Op::MemZero`), reserves `leaf_saved` slots only for scratch `TEMP` registers actually used, rather than all caller-saved registers.
   - In `fpo::rewrite_with_leaf`, omits the `subq`/`addq` stack-frame adjustment completely when an eligible FPO function has no `call` instructions and no `(%rbp)` frame accesses below `16(%rbp)` (shifting stack arguments at `16(%rbp)` to `8(%rsp)`).

## 2. Correctness and invariants

- **Byte-identity against `cec970db`:** `tools/own_identity.py` passes **737/737** identical at `-O0` and **737/737** identical at `-O1` (0 differ, 0 accept-mismatch); **146/146** `-O1` object files (`-c`) are byte-identical.
- **Formatting, lint, and tests:** `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are clean; **751/751** unit tests and **73/73** back-end program tests pass, including new header-free `tests/backend/m53_inline.c` (small external-linkage leaf inlining, `static` twin, address-taken and `noinline` negative cases, and frameless leaf functions including 8-argument stack parameters) and `tests/backend/m53_base.c` (computed-`goto` interpreter dispatch table hoisting, indexed local tables in loops, invariant global loads, and loops that modify a global), plus assembly assertions in `tests/backend_programs.rs`.
- **Real programs (34/34):** all 32 benchmark workloads plus zlib (`-O2`) and One True AWK (`-O2`) give the same results as Clang `-O2` across all four M53 variants (combined `m53-O2`, and each flag alone: `m53-inl`, `m53-bh`, `m53-lf`).
- **Fuzzing (`-O2`):**
  - **YARPGen (1,000 seeds, 1–1000):** **1,000/1,000 agreement**, 0 candidate failures.
  - **Csmith (1,000 seeds, 1–1000):** **909 agreement**, 91 `reference-timeout`, **0 candidate failures** (0 wrong results, 0 crashes, 0 timeouts).

## 3. Executed instructions (32 workloads, Callgrind `totals:`, `-O2`)

| Suite | Clang `-O2` | `cec970db` `own -O2` | `inline_leaf_o2` alone | `base_hoist_o2` alone | `leaf_frame_o2` alone | **M53 combined** | M53 vs `cec970db` | M53 / Clang |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.629 B | 69.439 B | 69.411 B (−0.028 B) | 68.999 B (−0.440 B) | 69.397 B (−0.042 B) | **68.958 B** | **−0.481 B (−0.69%)** | **1.067x** |
| SQLite | 2.856 B | 3.736 B | 3.736 B (0.000 B) | 3.736 B (0.000 B) | 3.722 B (−0.014 B) | **3.722 B** | **−0.014 B (−0.37%)** | **1.303x** |
| DOOM | 19.459 B | 23.668 B | 23.668 B (0.000 B) | 23.668 B (0.000 B) | 23.634 B (−0.034 B) | **23.634 B** | **−0.034 B (−0.14%)** | **1.215x** |
| QuickJS | 3.573 B | 5.108 B | 5.108 B (0.000 B) | 5.108 B (0.000 B) | 5.088 B (−0.020 B) | **5.087 B** | **−0.021 B (−0.41%)** | **1.424x** |
| Random 20 | 3.593 B | 9.339 B | 6.337 B (−3.002 B) | 9.339 B (0.000 B) | 8.890 B (−0.449 B) | **6.337 B** | **−3.002 B (−32.14%)** | **1.764x** |
| **All 32** | **94.110 B** | **111.289 B** | **108.259 B (−3.030 B)** | **110.849 B (−0.440 B)** | **110.730 B (−0.559 B)** | **107.738 B** | **−3.551 B (−3.19%)** | **1.145x** |
| **32-workload geo mean** | – | **1.833x** | **1.469x** | **1.830x** | **1.782x** | **1.467x** | **−20.0%** | **1.467x** |

- **Comparison with scoping expectation:** scoping projected **−2.7 B to −4.0 B** (−2.4% to −3.6%), moving from 1.183x to ~1.14x–1.15x Clang `-O2`. M53 achieves **−3.551 B (−3.19%)**, moving from **1.183x** to **1.145x** Clang `-O2` (32-workload geometric mean **1.833x → 1.467x**), squarely inside the projected range.
- **Per-flag attribution:**
  - `inline_leaf_o2` delivers **−3.030 B** (−2.72% overall), recovering 3.002 B of the 3.14 B `hash` gap on Random 20 (largest wins: `yarpgen-101` −755.8 M, `yarpgen-40` −469.6 M, `yarpgen-107` −275.0 M, `yarpgen-178` −265.1 M, `yarpgen-224` −242.7 M) and −28 M on Lua.
  - `base_hoist_o2` delivers **−0.440 B** (−0.40% overall), concentrated in Lua's `luaV_execute` dispatch loop (`lua:math` −244.8 M, `lua:benchmarks` −155.0 M; small register-pressure trade-off on `lua:tables` +26.1 M). DOOM `cmap_to_fb` stayed unchanged because `regalloc_o2`'s `table_base >= 8` threshold targets multi-handler dispatch tables and does not override rematerialisation for single-site loop table bases.
  - `leaf_frame_o2` delivers **−0.559 B** alone (−0.449 B on Random 20 `hash` frames plus −0.110 B across Lua, DOOM, QuickJS, and SQLite); combined with `inline_leaf_o2`, where `hash` is already inlined, it contributes the remaining **−0.110 B** across the four real programs and shrinks `.text` on every benchmark.

### Code-size check (`.text` bytes)

| Program | Clang `-O2` | `cec970db` `own -O2` | `inline_leaf_o2` alone | `base_hoist_o2` alone | `leaf_frame_o2` alone | **M53 combined** | M53 vs `cec970db` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua | 259,384 | 341,968 | 341,968 | 341,936 | 341,328 | **341,296** | −0.20% |
| SQLite | 1,789,567 | 2,061,323 | 2,061,323 | 2,061,531 | 2,057,115 | **2,057,323** | −0.19% |
| DOOM | 397,640 | 465,153 | 465,153 | 465,249 | 463,633 | **463,729** | −0.31% |
| QuickJS | 1,045,080 | 1,338,488 | 1,338,488 | 1,337,832 | 1,336,952 | **1,336,296** | −0.16% |
| zlib | 79,500 | 109,747 | 109,747 | 109,731 | 109,571 | **109,555** | −0.17% |
| One True AWK | 141,348 | 169,528 | 169,720 | 169,528 | 169,352 | **169,544** | +0.01% |
| Random 20 (sum) | 2,459,852 | 1,693,722 | 1,962,314 | 1,693,628 | 1,693,418 | **1,961,916** | **+15.83%** |

- **Explanation of Random 20 `.text` growth:** `inline_leaf_o2` grows Random 20 `.text` from 1,693,722 to 1,962,314 bytes (+15.86%, +268.6 KB across 20 programs; combined M53 is 1,961,916 bytes, +15.83%). This is the direct cost of inlining hundreds of small `hash` call sites into `checksum` in each YARPGen program, bounded by the design's code-size guard (`SMALL_LEAF_BUDGET_MAX_O2 = 12288` per caller plus the module growth budget). Even after this growth, M53's Random 20 `.text` is still **20.2% smaller than Clang `-O2`** (2,459,852 bytes), and all five big C programs (Lua, SQLite, DOOM, QuickJS, zlib) have **0.00%** growth from `inline_leaf_o2` and shrink by **0.16%–0.31%** overall thanks to `leaf_frame_o2` (AWK is +16 bytes, +0.01%).

## 4. Quiet wall-clock timings (CPU 7, three interleaved 5-round runs, medians of 15 samples)

| Suite | Clang `-O2` | `cec970db` `own -O2` | **M53 `-O2`** | M53 vs `cec970db` | `cec970db` / Clang | **M53 / Clang** |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.885 s | 4.985 s | **4.935 s** | −1.01% | 1.020x | **1.010x** |
| SQLite | 0.314 s | 0.365 s | **0.364 s** | −0.01% | 1.159x | **1.159x** |
| DOOM | 2.068 s | 2.168 s | **2.168 s** | +0.02% | 1.048x | **1.048x** |
| QuickJS | 0.314 s | 0.365 s | **0.365 s** | 0.00% | 1.159x | **1.159x** |
| Random 20 | 1.378 s | 1.775 s | **1.542 s** | **−13.10%** | 1.288x | **1.119x** |
| **All 32 total** | **8.960 s** | **9.656 s** | **9.374 s** | **−2.92%** | **1.078x** | **1.046x** |
| **32-workload geo mean** | – | **1.177x** | **1.095x** | – | **1.177x** | **1.095x** |

- Individual 5-round runs:
  - Run 1: total `1.078x → 1.046x` Clang `-O2`, geometric mean `1.207x → 1.093x`.
  - Run 2: total `1.072x → 1.043x` Clang `-O2`, geometric mean `1.186x → 1.080x`.
  - Run 3: total `1.061x → 1.035x` Clang `-O2`, geometric mean `1.153x → 1.083x`.
- Pooling as the median of the three per-run medians gives the same headline: total **`9.607 s (1.072x) → 9.373 s (1.046x)`** (−2.43%), 32-workload geometric mean **`1.180x → 1.093x`**.
- Both headline numbers land inside the scoping projection (total 1.04x–1.06x, geometric mean 1.08x–1.12x Clang `-O2`).
