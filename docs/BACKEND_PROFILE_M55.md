# M55 profile: `-O2` peephole cleanups (`lea_fold_labels_o2`, `ret_copy_sink_o2`, `commute_copy_o2`)

Written 2026-12-23 (Europe/London). Branch `backend-m55`, based on `own-backend` at `e3cbf1920f82b1b3589bd9f5957d775463ed01f6` (PR #152, M54). Approved by Keith Haviland on 2026-12-23 (Option A: all three measured `-O2`-only peephole flags in one PR).

- **Measurement note:** this computer has **no hardware PMU counters**. Executed instruction counts come from Valgrind Callgrind `totals:` (program + C library). Wall-clock timings are quiet single-core interleaved runs pinned to CPU 7 (`taskset -c 7`), reported as medians of 15 pooled samples across three 5-round runs, alongside the three per-run 5-round medians. The harness timer reports in ~50 ms steps on short workloads.
- **Total vs average:** the *total* wall-clock ratio is the sum of the 32 workload times divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `e3cbf19`. Every M55 change is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, the GNU `as` manual, the Intel SDM / AMD APM, and textbook optimisation concepts. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

All three changes live in `src/backend/peephole.rs`, wired via `peephole::Options` from `Passes` (`src/backend/opt/mod.rs`, `src/backend/emit.rs`, `src/backend/isel.rs`):

1. **`lea_fold_labels_o2`**:
   - Extends `reg_dead_after` inside `fold_leas` to look through local block labels (`.L...:`) on the fall-through path and treat non-return caller-saved GPRs (`%rcx`, `%rsi`, `%rdi`, `%r8`–`%r11`) as dead at `ret`/`retq`.
   - Excludes `%rax` and `%rdx` (System V AMD64 integer/struct return registers) and all callee-saved registers (`%rbx`, `%r12`–`%r15`, `%rsp`, `%rbp`).

2. **`ret_copy_sink_o2`**:
   - Sinks a return copy `movq %rX, %rax` backwards into the defining chain of instructions computing `%rX`, retargeting every instruction in the chain to compute directly into `%rax` when `%rX` is dead after the copy, `%rax` is untouched in between, and no referenced label (including `data_labels` and `.L...` operands such as `.LBB(%rip)`), jump, call, inline-asm/volatile guard (`#APP`/`#NO_APP`, `#VOLATILE`/`#NO_VOLATILE`), or implicit-register instruction lies in between.
   - Handles multi-instruction chains properly: two-operand ALU instructions (`andl`, `orl`, `xorl`, `andq`, `orq`, `xorq`, `addl`) read their destination, so the walk continues past them until a pure full 32/64-bit producer (or `xorl %eX, %eX` zeroing idiom) is found; any partial-width write aborts; and every whole-register mention of `%rX` in both source and destination operands of chain instructions is rewritten to the matching width of `%rax`.

3. **`commute_copy_o2`**:
   - Folds a commutative 64-bit register ALU instruction followed by a copy back into its source register (`OP %s, %d; movq %d, %s` for `OP` in `xorq`, `addq`, `andq`, `orq`, `imulq`) into `OP %d, %s` when `%d` is dead afterwards, outside inline-asm and volatile guards.

## 2. Executed instructions (Callgrind `totals:`, 32 workloads)

| Suite | Clang `-O2` | `e3cbf19` own `-O2` | M55 own `-O2` | Ratio vs Clang | Delta vs `e3cbf19` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.593 B | 68.292 B | 67.817 B | 1.050x | −474.2 M (−0.69%) |
| SQLite | 2.856 B | 3.711 B | 3.706 B | 1.298x | −4.4 M (−0.12%) |
| DOOM | 19.459 B | 22.764 B | 22.576 B | 1.160x | −188.6 M (−0.83%) |
| QuickJS | 3.573 B | 5.042 B | 5.019 B | 1.405x | −23.0 M (−0.46%) |
| Random 20 | 3.593 B | 6.319 B | 6.318 B | 1.758x | −1.1 M (−0.02%) |
| **All 32 total** | **94.074 B** | **106.127 B** | **105.436 B** | **1.121x** | **−691.3 M (−0.65%)** |
| **32-workload geometric mean** | – | **1.456x** | **1.455x** | – | **−0.09%** |

### Per-flag ablation (32 workloads, Callgrind `totals:` vs `e3cbf19`)

| Variant | Lua | SQLite | DOOM | QuickJS | Random 20 | All 32 total | Delta vs `e3cbf19` | Ratio vs Clang | Geomean |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `e3cbf19` own `-O2` | 68.292 B | 3.711 B | 22.764 B | 5.042 B | 6.319 B | 106.127 B | – | 1.128x | 1.456x |
| `lea_fold_labels_o2` alone | 68.015 B | 3.709 B | 22.764 B | 5.027 B | 6.318 B | 105.833 B | −294.8 M (−0.28%) | 1.125x | 1.455x |
| `ret_copy_sink_o2` alone | 67.996 B | 3.708 B | 22.749 B | 5.034 B | 6.319 B | 105.806 B | −321.1 M (−0.30%) | 1.125x | 1.455x |
| `commute_copy_o2` alone | 68.249 B | 3.711 B | 22.591 B | 5.042 B | 6.319 B | 105.912 B | −215.8 M (−0.20%) | 1.126x | 1.455x |
| **M55 combined** | **67.817 B** | **3.706 B** | **22.576 B** | **5.019 B** | **6.318 B** | **105.436 B** | **−691.3 M (−0.65%)** | **1.121x** | **1.455x** |

Every flag reduces executed instructions independently. Combined savings (−691.3 M) are slightly less than the sum of the three standalone flags (−831.7 M) because `lea_fold_labels_o2` and `ret_copy_sink_o2` overlap on some Lua hot paths.

## 3. Quiet wall-clock timings (CPU 7, 3 × 5 interleaved rounds = 15 samples)

### Pooled 15-sample medians

| Suite | Clang `-O2` | `e3cbf19` own `-O2` | M55 own `-O2` | `e3cbf19` / Clang | M55 / Clang | Delta (M55 vs `e3cbf19`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.833 s | 4.833 s | 4.734 s | 1.000x | 0.979x | −99.0 ms |
| SQLite | 0.314 s | 0.364 s | 0.364 s | 1.159x | 1.159x | −0.1 ms |
| DOOM | 2.117 s | 2.167 s | 2.119 s | 1.024x | 1.001x | −48.8 ms |
| QuickJS | 0.314 s | 0.364 s | 0.364 s | 1.159x | 1.159x | −0.0 ms |
| Random 20 | 1.409 s | 1.623 s | 1.591 s | 1.152x | 1.129x | −32.4 ms |
| **Total (sum of 32)** | **8.988 s** | **9.352 s** | **9.172 s** | **1.041x** | **1.020x** | **−180.3 ms (−1.93%)** |
| **32-workload geometric mean** | – | – | – | **1.105x** | **1.076x** | – |

### Per-run 5-round medians

| Run | Clang total | `e3cbf19` total (ratio) | M55 total (ratio) | `e3cbf19` geomean | M55 geomean |
| --- | ---: | ---: | ---: | ---: | ---: |
| Run 1 | 8.936 s | 9.219 s (1.032x) | 9.119 s (1.020x) | 1.061x | 1.064x |
| Run 2 | 8.988 s | 9.403 s (1.046x) | 9.369 s (1.042x) | 1.092x | 1.086x |
| Run 3 | 9.039 s | 9.372 s (1.037x) | 9.273 s (1.026x) | 1.084x | 1.071x |

Note: the harness timer reports in ~50 ms steps on short workloads, so single-step shifts (such as ±50 ms on DOOM or Lua) sit near the measurement granularity; M55 is faster than `e3cbf19` on total wall-clock in all three 5-round runs and in the pooled 15-sample median.

## 4. Code size (`.text` bytes, `size -B`)

| Program | Clang `-O2` | `e3cbf19` own `-O2` | M55 own `-O2` | Delta vs `e3cbf19` |
| --- | ---: | ---: | ---: | ---: |
| Lua | 259,384 | 338,400 | 337,952 | −448 B (−0.13%) |
| SQLite | 1,789,567 | 2,043,483 | 2,041,675 | −1,808 B (−0.09%) |
| DOOM | 397,640 | 459,185 | 458,961 | −224 B (−0.05%) |
| QuickJS | 1,045,080 | 1,320,712 | 1,312,984 | −7,728 B (−0.59%) |
| zlib | 79,500 | 108,890 | 108,826 | −64 B (−0.06%) |
| One True AWK | 141,348 | 167,784 | 167,576 | −208 B (−0.12%) |
| Random 20 (sum) | 2,459,852 | 1,959,966 | 1,959,381 | −585 B (−0.03%) |

Every target shrinks slightly (all three peepholes remove instructions).

## 5. Correctness and identity verification

- **`-O0` and `-O1` byte-identity (`tools/own_identity.py` vs `e3cbf19`):**
  - `-O0`: 742/742 identical, 0 differ, 0 accept-mismatch (43 rejected by both).
  - `-O1`: 742/742 identical, 0 differ, 0 accept-mismatch (43 rejected by both).
  - `-O1` object files (`-c`): **146/146 identical** across Lua (33), SQLite (2), DOOM (82), QuickJS (8), zlib (12), and One True AWK (9).
- **Unit and back-end program tests:** `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean; 754/754 unit tests and 80/80 back-end program tests pass, including new unit tests in `src/backend/peephole.rs` (covering label look-through, `%rax`/`%rdx` return-register preservation, callee-saved preservation, two-operand ALU chains with and without pure producers, chains reading the register in source operands, partial-width writes, `(%rip)` label references, and commutative vs non-commutative folds) and header-free `tests/backend/m55_peephole_o2.c`.
- **Real programs:** 34/34 real programs (32 benchmark workloads plus zlib and One True AWK) give the same results as Clang `-O2` both combined (`m55-O2`) and with each flag enabled alone (`lea_fold_labels_o2`, `ret_copy_sink_o2`, `commute_copy_o2`).
- **Fuzzing at `-O2`:**
  - YARPGen: **1,000/1,000** seeds give the same results as Clang `-O2` (0 failures).
  - Csmith: **909/1,000** agreements, 90 reference-timeouts, **1 pre-existing candidate-timeout on seed 139** (same seed as M54), 0 wrong outputs, 0 crashes or ICEs.
