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

These are the numbers after the review fix to `addr_chain_o2` described in section 5. Before that fix, M54 combined executed 105.824 B (1.124x Clang `-O2`, geometric mean 1.455x).

| Suite | Clang `-O2` | `92005b8` own `-O2` | M54 own `-O2` | Ratio vs Clang | Delta vs `92005b8` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.702 B | 69.051 B | 68.317 B | 1.056x | −733.7 M (−1.06%) |
| SQLite | 2.856 B | 3.722 B | 3.711 B | 1.299x | −10.9 M (−0.29%) |
| DOOM | 19.459 B | 23.634 B | 22.764 B | 1.170x | −869.7 M (−3.68%) |
| QuickJS | 3.573 B | 5.087 B | 5.042 B | 1.411x | −45.2 M (−0.89%) |
| Random 20 | 3.593 B | 6.337 B | 6.319 B | 1.759x | −17.7 M (−0.28%) |
| **All 32 total** | **94.183 B** | **107.830 B** | **106.153 B** | **1.127x** | **−1.677 B (−1.56%)** |
| **32-workload geometric mean** | – | **1.467x** | **1.457x** | – | **−0.73%** |

### Per-flag ablation (32 workloads, Callgrind `totals:` vs `92005b8`, after the review fix)

| Variant | Lua | SQLite | DOOM | QuickJS | Random 20 | All 32 total | Delta vs `92005b8` | Ratio vs Clang | Geomean |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `92005b8` own `-O2` | 69.051 B | 3.722 B | 23.634 B | 5.087 B | 6.337 B | 107.830 B | – | 1.145x | 1.467x |
| `mem_alu_o2` alone | 68.477 B | 3.721 B | 22.941 B | 5.085 B | 6.336 B | 106.561 B | −1.270 B (−1.18%) | 1.131x | 1.464x |
| `short_temp_hint_o2` alone | 68.657 B | 3.711 B | 23.630 B | 5.043 B | 6.330 B | 107.372 B | −0.459 B (−0.43%) | 1.140x | 1.462x |
| `unroll_iv_o2` alone | 69.011 B | 3.722 B | 23.461 B | 5.087 B | 6.326 B | 107.607 B | −0.223 B (−0.21%) | 1.142x | 1.464x |
| `addr_chain_o2` alone | 69.295 B | 3.722 B | 23.634 B | 5.087 B | 6.337 B | 108.074 B | +0.244 B (+0.23%) | 1.148x | 1.467x |
| **M54 combined** | **68.317 B** | **3.711 B** | **22.764 B** | **5.042 B** | **6.319 B** | **106.153 B** | **−1.677 B (−1.56%)** | **1.127x** | **1.457x** |

`mem_alu_o2`, `short_temp_hint_o2` and `unroll_iv_o2` each reduce executed instructions on their own. `addr_chain_o2` alone no longer does: the review fix keeps a parent address materialised whenever a folded `PtrOff` child still holds a cached operand that reads the parent's home, and it also drops stale cached operands after a failed retry. That costs about 244 M instructions (+0.23%), almost all in Lua `tables` (+248 M), and turns the earlier −0.142 B saving of `addr_chain_o2` alone into a small loss. With all four flags on, M54 still executes 1.677 B fewer instructions than `92005b8` (−1.56%), so the combined result is positive, but 0.329 B of the pre-fix saving (2.006 B) is given back by the soundness fix.

## 3. Quiet wall-clock timings (CPU 7, 3 × 5 interleaved rounds = 15 samples)

These runs were repeated after the review fix. The `92005b8` Lua binary used here was rebuilt with its original link options (`-Wl,-E`) after an accidental 11:40 relink without them; the rebuilt binary links its code at the same address as the other Lua variants, and the `92005b8` Lua `benchmarks` median in the full suite is the same 1.066 s as in the runs before the fix, so the baseline is comparable.

### Pooled 15-sample medians

| Suite | Clang `-O2` | `92005b8` own `-O2` | M54 own `-O2` | `92005b8` ratio | M54 ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.884 s | 4.934 s | 4.884 s | 1.010x | 1.000x |
| SQLite | 0.314 s | 0.364 s | 0.365 s | 1.159x | 1.159x |
| DOOM | 2.068 s | 2.168 s | 2.167 s | 1.048x | 1.048x |
| QuickJS | 0.314 s | 0.365 s | 0.365 s | 1.160x | 1.159x |
| Random 20 | 1.409 s | 1.591 s | 1.592 s | 1.129x | 1.130x |
| **All 32 total** | **8.989 s** | **9.422 s** | **9.372 s** | **1.048x** | **1.043x** |
| **32-workload geometric mean** | – | – | – | **1.095x** | **1.082x** |

### Per-run 5-round medians (timer-step sensitivity)

| Run | Clang total | `92005b8` total (ratio) | M54 total (ratio) | `92005b8` geomean | M54 geomean |
| --- | ---: | ---: | ---: | ---: | ---: |
| Run 1 | 9.049 s | 9.423 s (1.041x) | 9.374 s (1.036x) | 1.065x | 1.071x |
| Run 2 | 8.989 s | 9.473 s (1.054x) | 9.471 s (1.054x) | 1.117x | 1.096x |
| Run 3 | 8.956 s | 9.420 s (1.052x) | 9.270 s (1.035x) | 1.118x | 1.096x |
| **Median of 3 runs** | **8.989 s** | **9.423 s (1.052x)** | **9.374 s (1.036x)** | **1.117x** | **1.096x** |

### Wall-clock conclusion

**Wall-clock time is roughly neutral overall, with a small lean in M54's favour, and the earlier Lua `benchmarks` regression is no longer present.** The executed-instruction reduction (−1.56%) does not turn into a clear, reliable wall-clock win.

**Total (sum of the 32 workload times, relative to Clang `-O2`):**

| Method | `92005b8` own `-O2` | M54 own `-O2` |
| --- | ---: | ---: |
| Pooled 15-sample medians | 1.048x | 1.043x |
| Median of the 3 per-run medians | 1.052x | 1.036x |
| Pooled 15-sample means | 1.048x | 1.043x |

**Average per workload (32-workload geometric mean, relative to Clang `-O2`):**

| Method | `92005b8` own `-O2` | M54 own `-O2` |
| --- | ---: | ---: |
| Pooled 15-sample medians | 1.095x | 1.082x |
| Median of the 3 per-run medians | 1.117x | 1.096x |
| Pooled 15-sample means | 1.099x | 1.089x |

Every summary puts M54 at or slightly below `92005b8`, but the margins are small next to the ~50 ms timer step and the round-to-round noise. Per-round paired sums (M54 minus `92005b8`, all 32 workloads) have a median of −49 ms and range from about −484 ms to +186 ms; M54 was faster in 10 of the 15 rounds. Before the fix, the same comparison gave pooled-median totals of 1.037x → 1.043x and a median of per-run totals of 1.037x → 1.028x. The baseline ratios are higher in the rerun than before (for example 1.048x against 1.037x for the pooled-median total), so only comparisons within the same set of runs are meaningful.

**Lua `benchmarks`.** Before the fix this workload was about 3% slower with M54. After the fix it is not slower:

| Lua `benchmarks`, focused interleaved timing (ms) | Clang `-O2` | `92005b8` | M54 | `mem_alu_o2` alone | `unroll_iv_o2` alone | `addr_chain_o2` alone | `short_temp_hint_o2` alone |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Before the fix, 12 rounds (medians) | 1105.6 | 1055.3 | 1091.6 | 1088.7 | 1051.8 | 1057.5 | 1074.3 |
| After the fix, run A, 12 rounds (medians) | 1110.7 | 1070.1 | 1056.5 | 1090.8 | 1053.3 | 1083.7 | 1077.7 |
| After the fix, run B, 12 rounds (medians) | 1119.9 | 1071.9 | 1066.5 | 1102.2 | 1072.2 | 1094.8 | 1071.2 |
| **After the fix, pooled 24 samples (medians)** | **1112.2** | **1071.5** | **1062.0** | **1100.0** | **1060.5** | **1090.6** | **1075.0** |

- After the fix, M54 was slower than `92005b8` in 9 of the 24 paired samples, and its pooled median is 9.5 ms (about 0.9%) lower. In the full-suite runs, the pooled medians are equal (1.066 s each), the pooled means are 1.093 s vs 1.083 s, and M54 was slower in 6 of 15 paired samples.
- `unroll_iv_o2` does not change the Lua binary: its Lua executable is byte-identical to the `92005b8` one. It is therefore a control. In run A it measured 1053.3 ms against 1070.1 ms for `92005b8`, a 17 ms gap between identical binaries; in run B the two agreed (1072.2 vs 1071.9 ms). Differences of this size on this workload are within noise.
- `mem_alu_o2` alone (1100.0 ms, slower than `92005b8` in 19 of 24 paired samples) and `addr_chain_o2` alone (1090.6 ms, slower in 19 of 24) are still slower than `92005b8` on this workload, while `short_temp_hint_o2` alone (1075.0 ms) is about the same. The combined build is not slower, so the single-flag slowdowns cancel or reverse when the flags are combined; this is consistent with the earlier finding that this workload is sensitive to code placement.
- The earlier investigation found that instruction, cache and branch counts did not explain the pre-fix regression. This computer has no hardware PMU counters, so cycles cannot be measured directly.

Other workloads show no consistent change. Differences in pooled means are within the timer step and the paired counts are close to even (for example Lua `tables` means 1.754 s vs 1.734 s, M54 faster in 8 of 15; DOOM means 2.178 s vs 2.161 s, M54 faster in 10 of 15).

## 4. Code size (`.text` bytes, after the review fix)

| Target | Clang `-O2` | `92005b8` own `-O2` | `mem_alu_o2` alone | `unroll_iv_o2` alone | `addr_chain_o2` alone | `short_temp_hint_o2` alone | M54 own `-O2` | M54 delta vs `92005b8` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua | 259,384 | 341,296 | 340,912 | 341,296 | 341,408 | 338,720 | 338,400 | −0.85% |
| SQLite | 1,789,567 | 2,057,323 | 2,055,595 | 2,057,307 | 2,058,011 | 2,044,587 | 2,043,483 | −0.67% |
| DOOM | 397,640 | 463,729 | 463,137 | 463,761 | 463,793 | 459,665 | 459,185 | −0.98% |
| QuickJS | 1,045,080 | 1,336,296 | 1,335,960 | 1,336,296 | 1,336,504 | 1,320,968 | 1,320,712 | −1.17% |
| zlib | 79,500 | 109,555 | 109,443 | 109,555 | 109,571 | 108,970 | 108,890 | −0.61% |
| One True AWK | 141,348 | 169,544 | 169,544 | 169,544 | 169,560 | 167,768 | 167,784 | −1.04% |
| Random 20 | 2,459,852 | 1,961,916 | 1,961,595 | 1,961,161 | 1,961,945 | 1,961,013 | 1,959,966 | −0.10% |
| **Total** | 6,172,371 | 6,439,659 | 6,436,186 | 6,438,920 | 6,440,792 | 6,401,691 | 6,398,420 | −0.64% |

M54's `.text` is smaller than `92005b8`'s on every target (−0.10% to −1.17%). Most of the reduction comes from `short_temp_hint_o2`; `addr_chain_o2` alone makes `.text` slightly larger on most targets.

## 5. Verification summary

- **Byte-identity (`-O0` / `-O1`):** `tools/own_identity.py` against `92005b8` — **739/739** files byte-identical at both `-O0` and `-O1` (0 differ, 43 rejected by both) at the first commit; **146/146** `-O1` object files (`-c`) byte-identical across Lua, SQLite, DOOM, QuickJS, zlib, and One True AWK.
- **Formatting, lint, unit and back-end tests:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, **751/751** unit tests, and **77/77** back-end program tests pass (including new header-free tests `tests/backend/m54_mem_alu.c` and `tests/backend/m54_unroll_addr.c` plus assembly checks).
- **Real programs:** all **34/34** real programs (32 benchmark workloads + zlib `-O2` + One True AWK `-O2`) give the same results as Clang `-O2` for M54 combined and for each of the four new flags enabled on its own (**170/170** checks).
- **Fuzzing (`-O2`):**
  - YARPGen: **1,000/1,000** agreements, **0** candidate failures.
  - Csmith (seeds 1–1000): **909** agreements, **90** reference timeouts, **1** pre-existing candidate timeout on seed 139, **0** wrong outputs, **0** crashes/ICEs, **0** bad IR.
- **Review fixes (after the first push, `4219fe2`):** CodeRabbit asked for a soundness tightening in `addr_chain_o2`: a multi-use `PtrOff` chain child is now exempt from the parent's home-write check only when that child is itself folded, so an unfolded child's `lea` cannot overwrite a register a folded operand reads. Two assembly assertions in the M54 tests were tightened. After these fixes, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, 751/751 unit tests and 77/77 back-end program tests pass, and `tools/own_identity.py` against `92005b8` reports 741/741 files identical at both `-O0` and `-O1`. The `-O2` object files of Lua, SQLite, DOOM, QuickJS, zlib and AWK rebuilt with the fixed compiler are byte-identical to those built before the fix.
- **Second review fix (`addr_chain_o2` fallback):** CodeRabbit then pointed out that a chain child folded earlier can fail its fold retry when it is emitted, after its parent has folded. This was confirmed as a real miscompilation: the new header-free regression test `tests/backend/m54_addr_chain_fallback.c` gave wrong results at `-O2` in two functions and crashed in a third before the fix. A differential run over 24,001 generated programs found 15 programs where `4219fe2` differed from Clang and none with the fix. The fix in `src/backend/addr.rs` has two parts, and both are needed: a pointer that was folded earlier loses its cached operand if its retry fails, so its address uses read its home; and a parent stays materialised while a folded `PtrOff` child of it still has a cached operand that reads the parent's home. After this fix, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, 751/751 unit tests and 78/78 back-end program tests pass; `tools/own_identity.py` against `92005b8` reports 742/742 files identical at both `-O0` and `-O1`, and 146/146 `-O1` objects are identical; all 34/34 real programs give the same results as Clang `-O2` for M54 combined and for each flag alone; YARPGen gives 1,000/1,000 agreements; Csmith gives 909 agreements, 90 reference timeouts, 1 pre-existing candidate timeout on seed 139, and 0 wrong outputs. This fix changes `-O2` code generation, so the instruction, wall-clock and code-size numbers in sections 2 to 4 were remeasured.
