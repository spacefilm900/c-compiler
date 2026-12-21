# M51: `-O2` scalar IR depth — known bits and value ranges, multi-field SROA, extended GVN, and bounded jump threading (base `36fdecb`)

## Question

After M50 ([BACKEND_PROFILE_M50.md](BACKEND_PROFILE_M50.md)) was merged into
`own-backend` (`36fdecb`), Callgrind profiles across the 32 workloads (Lua 9,
SQLite, DOOM, QuickJS, and 20 random programs) showed remaining `-O2` scalar
IR headroom in four areas:

1. **Known bits and value ranges:** redundant `and`/`test` pairs, `setcc`
   followed by `and $1`, `movslq` where a dominating branch proves the value
   non-negative, and Lua shift-and-mask operand decoding.
2. **Multi-field SROA:** by-value struct arguments and returns copied as
   overlapping 8-byte ABI chunks, which the M39/M46 scalar-replacement pass
   left in memory.
3. **Extended GVN:** swapped compare predicates, associative constant
   reassociation, and congruent phis.
4. **Bounded jump threading:** correlated branches and small non-empty join
   blocks that M20 `branch` does not thread.

On 2026-12-21 the owner, Keith Haviland, approved Option A: all four pillars
in one pull request, each behind its own `-O2`-only `Passes` flag
(`known_bits_o2`, `sroa_o2`, `gvn_o2`, `jump_thread_o2`), so `-O0` and `-O1`
stay 100% byte-identical and each pillar can be measured on its own.

*Measurement note:* this computer has no hardware PMU counters, so instruction
counts come from Valgrind Callgrind (`totals:` across program plus C library)
and timings come from quiet single-core interleaved medians on CPU 7 (5
rounds). Clang `-O2`, M50 `own -O2` built from `36fdecb`, and M51 `own -O2`
were measured on the same 32 workloads.

## Summary

- **Change.** New modules `src/backend/opt/known_bits.rs` and
  `src/backend/opt/jump_thread.rs`, extensions in `sra.rs` and `gvn.rs`,
  `-O2`-gated code-generation and peephole cleanups in `direct.rs` and
  `peephole.rs`, pipeline hooks in `mod.rs`, `emit.rs`, and `isel.rs`, unit
  tests in `opt/tests.rs`, and two new header-free back-end program tests,
  `tests/backend/m51_scalar.c` and `tests/backend/m51_thread.c`.
  `known_bits_o2`, `sroa_o2`, and `gvn_o2` are `true` in `Passes::O2`.
  `jump_thread_o2` stays implemented and tested behind its flag, but is
  `false` in `Passes::O2`, because its per-flag Callgrind ablation was
  **+7.8 M instructions (+0.01%)**. It can still be enabled with
  `--own-passes=...,jump_thread_o2`.
- **Byte identity.** Against `36fdecb`, `-O0` and `-O1` assembly are **100%
  byte-identical**: **735/735** corpus files identical at `-O0` and
  **735/735** at `-O1` (0 differ, 0 accept-mismatch, 43 rejected by both).
  The corpus is the previous 733 files plus the two new M51 tests, which the
  `36fdecb` compiler also accepts.
- **Instructions (Callgrind `totals:`, program + C library, 32 workloads):**
  total executed instructions drop from **117.521 B to 113.561 B (−3.960 B,
  −3.37%)**, moving hcc's own native back-end from **1.249x to 1.207x Clang
  `-O2`** (94.093 B). The **32-workload geometric mean drops from 2.096x to
  2.033x Clang `-O2`**. By suite: **Lua −5.10%** (−3.739 B, `1.135x →
  1.077x`), **QuickJS −3.79%** (−202.5 M, `1.494x → 1.437x`), **Random 20
  −2.89%** (−328.7 M, `3.163x → 3.071x`), **SQLite −0.88%** (−33.2 M,
  `1.325x → 1.314x`), and **DOOM +1.45%** (+343.3 M, `1.217x → 1.235x`).
  Every Lua workload and every Random 20 program executes fewer instructions.
- **Speed (quiet wall-clock, CPU 7, 5 interleaved rounds, medians):** total
  wall-clock improves **−1.48%** (`10.195 s → 10.045 s`, `1.098x → 1.082x`
  Clang `-O2` 9.283 s). The **32-workload geometric mean moves from 1.210x to
  1.230x Clang `-O2`**, because two short Lua workloads (`lua:strings`
  `0.064 s → 0.114 s`, `lua:gc` `0.265 s → 0.315 s`) and `yarpgen-101`
  (`0.465 s → 0.515 s`) stepped across a 50 ms timer boundary while executing
  fewer instructions. DOOM wall-clock improves **−4.30%** despite executing
  more instructions, and QuickJS improves **−12.08%**.
- **Correctness:** all 32 workloads, zlib (`-O2`), and One True AWK (`-O2`,
  over the regenerated `awk_input.txt`, exit status 0) give the same results
  as Clang `-O2` (34/34 agree, 0 mismatches). **744/744** unit tests and
  **66/66** back-end program tests (including the two new header-free tests)
  pass. **1,000/1,000 YARPGen `-O2`** seeds agree (**0 candidate failures**).
  **909/909 valid Csmith `-O2`** comparisons across seeds 1–1,000 agree
  (**0 wrong output, 0 crash/ICE**), with 90 reference-timeouts. One seed
  (139) is a candidate-timeout: the M50 `36fdecb` compiler's own `-O2` binary
  for that seed also exceeds the same timeout, and its own `-O1` binary does
  too, so it is not an M51 regression. `cargo fmt --check` and
  `cargo clippy --all-targets -- -D warnings` are clean.

## Design

1. **Known bits and value ranges (`known_bits_o2`,
   `src/backend/opt/known_bits.rs`):** per integer SSA value of 1–64 bits, a
   pair of known-zero/known-one masks plus signed and unsigned bounds.
   Transfer functions cover constants, `zext`/`sext`/`trunc`,
   `and`/`or`/`xor`, constant shifts, `urem`/`udiv` by constants, `add`/`sub`
   only when the interval cannot wrap, `select`, and phis. Dominating
   conditional-branch edges refine the compared value (Wegman and Zadeck,
   TOPLAS 1991). Rewrites: drop an `and`/`or` whose effect is already known;
   `sext` → `zext` when the sign bit is known zero, including after a
   non-negative branch edge; collapse double extensions and `trunc` of an
   extension; fold compares decided by ranges; turn `sdiv`/`srem` of a
   non-negative dividend by a positive constant into `udiv`/`urem`; and fold
   `((x >> k) & m) << s`, including the `PtrIndex` form used by Lua operand
   decoding, into `(x >> (k − s)) & (m << s)` when that is bit-exact and the
   intermediate values have a single use.
   Code generation, gated on the same flag: a `zext` of an `i1` produced by a
   compare in the same block uses `movzbl` instead of `and $1`, and
   `load` → `zext` → `and $imm` → `icmp eq/ne 0` of a narrow load becomes
   `test $imm, mem` when the mask fits the loaded width. The `-O2` peephole
   drops `test %r, %r` immediately after `and`/`or`/`xor` of the same
   register and width.
2. **Multi-field SROA (`sroa_o2`, `src/backend/opt/sra.rs`):** extends scalar
   replacement to overlapping scalar accesses whose combined span is at most
   8 bytes, rewriting chunk loads and stores as shifts, masks, and `or`s on
   one integer slice (little-endian). Constant-index `PtrIndex` into a local
   aggregate is followed, and the size cap is 128 bytes when every access is
   constant-offset. `extractvalue` of an `insertvalue` chain folds to the
   inserted value. Volatile accesses, escaped aggregates, and functions that
   call `setjmp` stay in memory.
3. **Extended GVN (`gvn_o2`, `src/backend/opt/gvn.rs`):** canonicalises
   compare operands by swapping the predicate (`slt b, a` → `sgt a, b`);
   folds `x & x`, `x | x`, `x ^ x`, `x - x`, `icmp` of a value with itself,
   and `select c, x, x`; reassociates `(x op c1) op c2` for `and`/`or`/`xor`,
   and for `add` only when the inner sum has a single use (reassociating a
   shared sum duplicated work and cost instructions); numbers phis whose
   incoming values are congruent once every incoming value is numbered; and
   treats a dominating branch condition as known inside the successor.
4. **Bounded jump threading (`jump_thread_o2`,
   `src/backend/opt/jump_thread.rs`):** threads a predecessor edge through a
   small join block (at most 6 non-phi instructions, no calls) when the
   block's conditional branch is decided on that edge by a phi constant or by
   a correlated earlier compare. Loop headers, address-taken blocks, and
   functions that call `setjmp` are skipped. At most 8 edges per round, at
   most 2 rounds, and growth bounded to about 10% of the function.
   **Left disabled at `-O2`** after the ablation below.

## Per-flag ablation (Callgrind `totals:`, each flag added alone to the M50 `-O2` pass set)

| Flag alone | All 32 Ir | Δ vs M50 | Lua | SQLite | DOOM | QuickJS | Random 20 | Geo mean vs Clang |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| M50 `36fdecb` `-O2` | 117.521 B | — | — | — | — | — | — | 2.096x |
| `known_bits_o2` | 113.733 B | −3.789 B (−3.22%) | −3.718 B | −34.0 M | +343.6 M | −56.4 M | −324.2 M | 2.036x |
| `sroa_o2` | 117.398 B | −122.9 M (−0.10%) | +30.0 M | −0.0 M | +0.0 M | −153.0 M | +0.0 M | 2.094x |
| `gvn_o2` (refined) | 117.441 B | −80.6 M (−0.07%) | −66.4 M | +0.2 M | −0.4 M | −10.1 M | −3.9 M | 2.095x |
| `jump_thread_o2` | 117.529 B | **+7.8 M (+0.01%)** | +25.5 M | −3.4 M | −0.2 M | −14.1 M | +0.0 M | 2.096x |
| M51 `-O2` (three enabled flags) | 113.561 B | −3.960 B (−3.37%) | −3.739 B | −33.2 M | +343.3 M | −202.5 M | −328.7 M | 2.033x |

An earlier `gvn_o2` that reassociated shared `add` chains measured **+81.8 M
(+0.07%)**, including **+168.4 M on DOOM**. Restricting `add` reassociation to
single-use inner sums removed that regression: refined `gvn_o2` alone is
**−80.6 M**, and DOOM's combined regression fell from +512.0 M to +343.3 M.

## Detailed results (32 workloads)

| Workload | Clang `-O2` Ir | M50 `own -O2` Ir | M51 `own -O2` Ir | Ir Δ | Clang `-O2` WC | M50 `own -O2` WC | M51 `own -O2` WC | WC Δ |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lua:benchmarks` | 15.092 B | 16.791 B | 15.879 B | −5.43% | 1.167 s | 1.167 s | 1.117 s | −4.29% |
| `lua:closures` | 1.241 B | 1.413 B | 1.370 B | −3.02% | 0.265 s | 0.215 s | 0.215 s | −0.15% |
| `lua:coroutines` | 0.729 B | 0.883 B | 0.859 B | −2.77% | 0.114 s | 0.114 s | 0.114 s | −0.00% |
| `lua:format` | 1.216 B | 1.301 B | 1.288 B | −1.03% | 0.164 s | 0.164 s | 0.164 s | −0.07% |
| `lua:gc` | 2.767 B | 3.039 B | 2.976 B | −2.06% | 0.265 s | 0.265 s | 0.315 s | +18.95% |
| `lua:math` | 12.594 B | 13.766 B | 12.955 B | −5.89% | 1.067 s | 1.167 s | 1.067 s | −8.57% |
| `lua:objects` | 2.738 B | 3.294 B | 3.157 B | −4.15% | 0.264 s | 0.265 s | 0.265 s | −0.04% |
| `lua:strings` | 0.612 B | 0.665 B | 0.656 B | −1.26% | 0.064 s | 0.064 s | 0.114 s | +77.94% |
| `lua:tables` | 27.623 B | 32.192 B | 30.464 B | −5.37% | 1.719 s | 1.768 s | 1.768 s | +0.00% |
| **Lua (9)** | **64.611 B** | **73.343 B (1.135x)** | **69.604 B (1.077x)** | **−5.10%** | **5.089 s** | **5.189 s (1.020x)** | **5.139 s (1.010x)** | **−0.97%** |
| **SQLite** | **2.856 B** | **3.785 B (1.325x)** | **3.752 B (1.314x)** | **−0.88%** | **0.315 s** | **0.365 s (1.160x)** | **0.365 s (1.159x)** | **−0.05%** |
| **DOOM** | **19.459 B** | **23.690 B (1.217x)** | **24.033 B (1.235x)** | **+1.45%** | **2.119 s** | **2.320 s (1.094x)** | **2.220 s (1.047x)** | **−4.30%** |
| **QuickJS** | **3.574 B** | **5.339 B (1.494x)** | **5.137 B (1.437x)** | **−3.79%** | **0.315 s** | **0.415 s (1.319x)** | **0.365 s (1.160x)** | **−12.08%** |
| **Random 20** | **3.593 B** | **11.364 B (3.163x)** | **11.035 B (3.071x)** | **−2.89%** | **1.445 s** | **1.906 s (1.319x)** | **1.956 s (1.354x)** | **+2.62%** |
| **All 32 sum** | **94.093 B** | **117.521 B (1.249x)** | **113.561 B (1.207x)** | **−3.37%** | **9.283 s** | **10.195 s (1.098x)** | **10.045 s (1.082x)** | **−1.48%** |
| **Geo mean vs Clang** | **1.000x** | **2.096x** | **2.033x** | | **1.000x** | **1.210x** | **1.230x** | |

## Honest accounting

The scoping estimate was **−1.4 B to −3.6 B** instructions (−1.2% to −3.1%)
and a geometric mean of roughly 2.02x–2.06x Clang `-O2`. M51 delivered
**−3.960 B (−3.37%)** and a geometric mean of **2.033x**, at the optimistic
end of that range, led by `known_bits_o2` on Lua.

DOOM is the exception: **+343.3 M (+1.45%)**, almost all from
`known_bits_o2` (+343.6 M alone). The extra instructions are concentrated in
`cmap_to_fb` and `DG_DrawFrame`. In `DG_DrawFrame`, the unrolled hash loop
keeps the same instruction mix but changes register assignment and inserts
one extra copy and one extra alignment prefix relative to M50; in
`cmap_to_fb`, alignment padding (`nopl`, `cs` prefixes) shifts. These are
code-generation and alignment side effects of changed IR, not a correctness
issue: DOOM gives the same results as Clang `-O2`, and its wall-clock median
improves by 4.30%.

Wall-clock geometric mean is pulled up by 50 ms timer steps on short
workloads (`lua:strings`, `lua:gc`, `yarpgen-101`) even though those
workloads execute fewer instructions. Total wall-clock still falls 1.48%.

## Review fixes

The pull request review found three issues, all confirmed and fixed:

- **Folded load-compare read after a thread-local lookup.** A load folded
  into a compare (`fuse_load_cmp`) is read at the compare. When that compare
  feeds the block's `condbr`, it is emitted with the terminator, after the
  `__tls_get_addr` calls that a thread-local symbol among the terminator's
  operands or successor phi operands needs. That call clobbers `%rdi` and the
  other caller-saved registers, so a folded memory operand based on `%rdi`
  read the wrong address. The M51 fold (`load` → `zext` → `and` → `icmp`)
  had this gap, and so did the earlier `-O2` folds (plain `load` → `icmp`,
  `load` → `and` → `icmp`, and `load` → `zext`/`sext` → `icmp`), which the
  M50 `36fdecb` compiler also miscompiled in the same case. An executable
  usually hides it, because the linker relaxes the call to a `%fs`-relative
  access that keeps `%rdi`; a shared object does not. A reproducer built as a
  shared object gave wrong results before the fix. The fix refuses all four
  folds when the delayed compare feeds the `condbr`, the terminator looks up
  a thread-local address, and the address names a caller-saved register. The
  reproducer then gives the same results as Clang. The unit test
  `m51_review_folded_load_cmp_is_not_read_after_terminator_tls_lookup` fails
  without the fix.
- **Jump-threading growth budget.** `jump_thread_o2` counted only the cloned
  non-phi instructions against its growth budget, not the phis it can insert
  at the target. The full cost is now checked and charged. The flag stays
  disabled in `Passes::O2`.
- **Mask assertion in a unit test.** The assertion that the redundant
  `and …, 255` after `zext i8` is dropped searched for the unprinted name
  `%z`. It now checks for any `and` by 255.

After these fixes, `-O0` and `-O1` stay 735/735 byte-identical to
`36fdecb`, all 34 workloads still give the same results as Clang `-O2`,
YARPGen `-O2` agrees on 1,000/1,000 seeds, and Csmith `-O2` has 0 wrong
results, crashes, or internal errors (908 agreements, 91
reference-timeouts because the gcc reference build of seed 552 timed out
under load, and the pre-existing seed 139 candidate-timeout). The `-O2`
objects of the workloads are unchanged apart from a pre-existing
nondeterministic stack-slot assignment in QuickJS `quickjs.c`, which both
the earlier and the fixed compiler produce.
