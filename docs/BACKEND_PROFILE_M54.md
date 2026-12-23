# M54 profile: `-O2` load-ALU folding, unrolled IV displacements, multi-use address chains, and short-range `TEMP` hints (`mem_alu_o2`, `unroll_iv_o2`, `addr_chain_o2`, `short_temp_hint_o2`)

Written 2026-12-23 (Europe/London). Branch `backend-m54`, based on `own-backend` at `92005b8aed9d72bef0ae6d50740abe8d613bad22` (PR #151, M53). Approved by Keith Haviland on 2026-12-23 (Option A: all four `-O2`-only flags in one PR).

- **Measurement note:** this computer has **no hardware PMU counters**. Executed instruction counts come from Valgrind Callgrind `totals:` (program + C library). Wall-clock timings are quiet single-core interleaved runs pinned to CPU 7 (`taskset -c 7`), reported as medians of 15 pooled samples across three 5-round runs, alongside the three per-run 5-round medians. The harness timer reports in ~50 ms steps on short workloads.
- **Total vs average:** the *total* wall-clock ratio is the sum of the 32 workload times divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `92005b8`. Every M54 change is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, and textbook optimisation concepts. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`mem_alu_o2`** (`src/backend/direct.rs`, `src/backend/isel.rs`):
   - Folds a single-use, non-volatile 32/64-bit `Load` from a folded non-`TEMP` address into a same-block `BinOp` (`add`/`sub`/`and`/`or`/`xor mem, reg`) or power-of-two `PtrIndex` (`scale > 8`, emitting `shlq + addq mem, dr`), looking up to 3 pure, non-trapping, non-memory-writing, non-calling instructions ahead when no intervening instruction, split reload, `-O2` mid-block split move, or implicit clobber touches the folded address registers.
   - For `Sub`, folds only the right-hand operand (`a - *p`). For `PtrIndex`, requires `bytes == 8` and `dest` not aliasing any address register.
   - Also lowers `and $0xff/$0xffff` into `movzbl`/`movzwl` when `src != dst` (4/8-byte), exploiting x86-64's implicit 32-to-64-bit zero extension.

2. **`unroll_iv_o2`** (`src/backend/opt/loop_unroll.rs`):
   - In 4× exact partial unrolling, rewrites `PtrIndex(base, iv + iter*step, scale)` to `PtrOff(PtrIndex(base, iv, scale), iter*step*scale)` when the displacement fits in `i32` and sign-extension commutes (`iv_bits >= 64`, signed loop predicate, or constant trip count within signed bounds), reusing the `iter == 0` `PtrIndex` node when the mapped base matches.
   - Emits direct `iv + (iter+1)*step` updates (masked to `iv_bits`) instead of chained `iv_{iter} + step` increments.

3. **`addr_chain_o2`** (`src/backend/addr.rs`):
   - Allows multi-use `PtrOff` chain children whose displacement combines cleanly (`mem.plus(off2).is_some()`) and whose own uses are all same-block address uses to fold into their memory operands without triggering a register-clobber rejection on the parent address.

4. **`short_temp_hint_o2`** (`src/backend/regalloc/o2/alloc.rs`, `src/backend/regalloc/o2/mod.rs`):
   - Honours explicit `TEMP` physical hints (`%rax`/`%rcx`/`%rdx`) ahead of other pools for single-block, single-run, non-call-crossing live ranges of length ≤ 3 with zero clobbers on that register.

Note: lowering M53's `table_base >= 8` threshold was tested during scoping and rejected because it regressed DOOM.

## 2. Executed instructions (Callgrind `totals:`, 32 workloads)

| Suite | Clang `-O2` | `92005b8` own `-O2` | M54 own `-O2` | Ratio vs Clang | Delta vs `92005b8` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.702 B | 69.051 B | 68.000 B | 1.051x | −1,051.1 M (−1.52%) |
| SQLite | 2.856 B | 3.722 B | 3.700 B | 1.295x | −21.3 M (−0.57%) |
| DOOM | 19.459 B | 23.634 B | 22.764 B | 1.170x | −869.7 M (−3.68%) |
| QuickJS | 3.573 B | 5.087 B | 5.041 B | 1.411x | −46.1 M (−0.91%) |
| Random 20 | 3.593 B | 6.337 B | 6.319 B | 1.759x | −17.7 M (−0.28%) |
| **All 32 total** | **94.183 B** | **107.830 B** | **105.824 B** | **1.124x** | **−2.006 B (−1.86%)** |
| **32-workload geometric mean** | – | **1.467x** | **1.455x** | – | **−0.85%** |

### Per-flag ablation (32 workloads, Callgrind `totals:` vs `92005b8`)

| Variant | Lua | SQLite | DOOM | QuickJS | Random 20 | All 32 total | Delta vs `92005b8` | Ratio vs Clang | Geomean |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `92005b8` own `-O2` | 69.051 B | 3.722 B | 23.634 B | 5.087 B | 6.337 B | 107.830 B | – | 1.145x | 1.467x |
| `mem_alu_o2` alone | 68.359 B | 3.721 B | 22.941 B | 5.085 B | 6.336 B | 106.442 B | −1.388 B (−1.29%) | 1.130x | 1.463x |
| `short_temp_hint_o2` alone | 68.660 B | 3.711 B | 23.630 B | 5.043 B | 6.330 B | 107.374 B | −0.456 B (−0.42%) | 1.140x | 1.462x |
| `unroll_iv_o2` alone | 68.959 B | 3.722 B | 23.461 B | 5.087 B | 6.326 B | 107.555 B | −0.275 B (−0.25%) | 1.142x | 1.464x |
| `addr_chain_o2` alone | 68.921 B | 3.711 B | 23.634 B | 5.086 B | 6.337 B | 107.688 B | −0.142 B (−0.13%) | 1.143x | 1.466x |
| **M54 combined** | **68.000 B** | **3.700 B** | **22.764 B** | **5.041 B** | **6.319 B** | **105.824 B** | **−2.006 B (−1.86%)** | **1.124x** | **1.455x** |

Every individual flag improves executed instructions with zero regressions on any suite. Reusing the `iter == 0` `PtrIndex` node in `unroll_iv_o2` also turned Lua from a minor scoping interaction into a −92 M win on Lua alone. The combined savings (−2.006 B, 1.124x) land right in the middle of the scoping estimate (−1.8 B to −2.1 B, ~1.12x–1.13x).

## 3. Quiet wall-clock timings (CPU 7, 3 × 5 interleaved rounds = 15 samples)

### Pooled 15-sample medians

| Suite | Clang `-O2` | `92005b8` own `-O2` | M54 own `-O2` | `92005b8` ratio | M54 ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.833 s | 4.833 s | 4.883 s | 1.000x | 1.010x |
| SQLite | 0.314 s | 0.364 s | 0.364 s | 1.159x | 1.159x |
| DOOM | 2.067 s | 2.167 s | 2.167 s | 1.048x | 1.048x |
| QuickJS | 0.314 s | 0.365 s | 0.364 s | 1.160x | 1.159x |
| Random 20 | 1.409 s | 1.541 s | 1.541 s | 1.094x | 1.094x |
| **All 32 total** | **8.938 s** | **9.271 s** | **9.320 s** | **1.037x** | **1.043x** |
| **32-workload geometric mean** | – | – | – | **1.062x** | **1.062x** |

### Per-run 5-round medians (timer-step sensitivity)

| Run | Clang total | `92005b8` total (ratio) | M54 total (ratio) | `92005b8` geomean | M54 geomean |
| --- | ---: | ---: | ---: | ---: | ---: |
| Run 1 | 8.937 s | 9.269 s (1.037x) | 9.369 s (1.048x) | 1.063x | 1.076x |
| Run 2 | 9.038 s | 9.326 s (1.032x) | 9.270 s (1.026x) | 1.068x | 1.043x |
| Run 3 | 9.021 s | 9.424 s (1.045x) | 9.272 s (1.028x) | 1.093x | 1.052x |
| **Median of 3 runs** | **9.021 s** | **9.326 s (1.037x)** | **9.272 s (1.028x)** | **1.068x** | **1.052x** |

### Wall-clock conclusion

**Wall-clock time is roughly neutral overall, and one workload, Lua `benchmarks`, has a small but real regression.** The executed-instruction reduction (−1.86%) does not turn into a clear wall-clock win.

**Total (sum of the 32 workload times, relative to Clang `-O2`):**

| Method | `92005b8` own `-O2` | M54 own `-O2` |
| --- | ---: | ---: |
| Pooled 15-sample medians | 1.037x | 1.043x |
| Median of the 3 per-run medians | 1.037x | 1.028x |
| Pooled 15-sample means | 1.036x | 1.032x |

**Average per workload (32-workload geometric mean, relative to Clang `-O2`):**

| Method | `92005b8` own `-O2` | M54 own `-O2` |
| --- | ---: | ---: |
| Pooled 15-sample medians | 1.062x | 1.062x |
| Median of the 3 per-run medians | 1.068x | 1.052x |
| Pooled 15-sample means | 1.080x | 1.063x |

The two median-based pooling methods disagree on the total because the harness timer reports in ~50 ms steps and the changes are of about that size. Per-round paired sums (M54 minus `92005b8`, all 32 workloads) swing between about −390 ms and +280 ms, so no run-level total difference is reliable on its own.

**Lua `benchmarks` regressed consistently.** Its per-run medians were 1.066 s for `92005b8` and 1.116 s for M54 in all three runs. Across the 15 paired samples, M54 was slower in 13, faster in 2, and the pooled means were 1.089 s vs 1.123 s (+33 ms, about +3%). A separate focused 12-round interleaved timing of the Lua `benchmarks` workload alone, with sub-millisecond resolution, confirmed it: medians were 1.055 s for `92005b8`, 1.092 s for M54, 1.089 s for `mem_alu_o2` alone and 1.074 s for `short_temp_hint_o2` alone, while `unroll_iv_o2` alone (1.052 s) and `addr_chain_o2` alone (1.058 s) were unchanged. So the regression comes mainly from `mem_alu_o2`, with a smaller contribution from `short_temp_hint_o2`.

Other Lua workloads did not regress consistently. Lua `tables` was faster on pooled means (1.724 s to 1.694 s, M54 faster in 13 of 15 paired samples), and the other Lua workloads moved by less than 7 ms in either direction.

**Investigation of the Lua `benchmarks` regression.** In `luaV_execute`, which accounts for about 72% of that workload's instructions, M54 executes 0.36% fewer instructions (Callgrind). Cachegrind showed essentially identical cache misses, and branch mispredicts were 182.8 M for `92005b8`, 181.5 M for `mem_alu_o2` alone and 187.3 M for M54 combined. The dynamic instruction mix in `luaV_execute` changes only slightly: about 23 M load+`add` pairs become `add mem, reg` (19.5 M at one site), plus `mov`+`and $0xff` to `movzbl`, and two `lea` sequences become `mov`+`shl`+`add mem`. None of these accounts for a ~3% slowdown by instruction count. Re-linking the same object files with 0–56 bytes of padding inserted before `lvm.o` moved the same `92005b8` code between about 1.05 s and 1.09 s, so this workload is sensitive to code placement, but that experiment was too noisy, and the padded layouts differ in more than alignment, to assign the regression to alignment specifically. The cause is therefore a microarchitectural effect that instruction, cache and branch counts do not capture; this computer has no hardware PMU counters, so cycles could not be measured directly. Removing the regression is left for a later milestone.

Without Lua `benchmarks`, the pooled-median total is 1.049x for both `92005b8` and M54.

## 4. Code size (`.text` bytes)

| Target | Clang `-O2` | `92005b8` own `-O2` | M54 own `-O2` | Delta vs `92005b8` |
| --- | ---: | ---: | ---: | ---: |
| Lua | 259,384 | 341,296 | 338,240 | −0.90% |
| SQLite | 1,789,567 | 2,057,323 | 2,042,587 | −0.72% |
| DOOM | 397,640 | 463,729 | 459,201 | −0.98% |
| QuickJS | 1,045,080 | 1,336,296 | 1,319,560 | −1.25% |
| zlib | 79,500 | 109,555 | 108,842 | −0.65% |
| One True AWK | 141,348 | 169,544 | 167,768 | −1.05% |
| Random 20 | 2,459,852 | 1,961,916 | 1,959,919 | −0.10% |

Every target's `.text` size decreased (−0.10% to −1.25%).

## 5. Verification summary

- **Byte-identity (`-O0` / `-O1`):** `tools/own_identity.py` against `92005b8` — **739/739** files byte-identical at both `-O0` and `-O1` (0 differ, 43 rejected by both); **146/146** `-O1` object files (`-c`) byte-identical across Lua, SQLite, DOOM, QuickJS, zlib, and One True AWK.
- **Formatting, lint, unit and back-end tests:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, **751/751** unit tests, and **77/77** back-end program tests pass (including new header-free tests `tests/backend/m54_mem_alu.c` and `tests/backend/m54_unroll_addr.c` plus assembly checks).
- **Real programs:** all **34/34** real programs (32 benchmark workloads + zlib `-O2` + One True AWK `-O2`) give the same results as Clang `-O2` for M54 combined and for each of the four new flags enabled on its own (**170/170** checks).
- **Fuzzing (`-O2`):**
  - YARPGen: **1,000/1,000** agreements, **0** candidate failures.
  - Csmith (seeds 1–1000): **909** agreements, **90** reference timeouts, **1** pre-existing candidate timeout on seed 139, **0** wrong outputs, **0** crashes/ICEs, **0** bad IR.
- **Review fixes (after the first push):** CodeRabbit asked for a soundness tightening in `addr_chain_o2`: a multi-use `PtrOff` chain child is now exempt from the parent's home-write check only when that child is itself folded, so an unfolded child's `lea` cannot overwrite a register a folded operand reads. Two assembly assertions in the M54 tests were tightened. After these fixes, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, 751/751 unit tests and 77/77 back-end program tests pass, and `tools/own_identity.py` against `92005b8` reports 741/741 files identical at both `-O0` and `-O1`. The `-O2` object files of Lua, SQLite, DOOM, QuickJS, zlib and AWK rebuilt with the fixed compiler are byte-identical to those built before the fix, so the performance numbers above still apply.
