# M52 profile: `-O2` branch-alignment policy and nested/conditional fill idiom (`align_o2`, `fill_nest_o2`)

Measured 2026-12-21 (Europe/London) on `backend-m52` vs `own-backend` base
`c34d7624edf8346f835094c39c06045d1b94ca5a` (M51, PR #149).

**Measurement note:** this computer has **no hardware PMU counters**. Dynamic
instruction counts are Valgrind Callgrind `totals:` (program + C library).
Padding `nop` and `cs`/`data16`-prefixed instruction counts come from
`--dump-instr=yes` profiles mapped onto `objdump -d`. Wall-clock timings are
quiet single-core interleaved medians on CPU 7 (three independent 5-round
runs, 15 samples per workload and variant; the harness timer steps in ~50 ms
increments, so single runs vary).

## 1. What changed (strictly `-O2`-only)

Two independent `-O2`-only `Passes` flags were added, both `false` in
`Passes::NONE` (`-O0`) and `Passes::O1` (`-O1`), and both `true` in
`Passes::O2` (`-O2`):

1. **`align_o2` (`src/link_own.rs`):** At `-O2` only, stop passing
   `-Wa,-mbranches-within-32B-boundaries` (GNU `as`) /
   `-mbranches-within-32B-boundaries` (Clang driver) when assembling hcc's
   output. `-O0` and `-O1` keep today's behaviour, so `-O1` assembly and
   object files stay 100% byte-identical.
2. **`fill_nest_o2` (`src/backend/opt/loop_idiom_o2.rs`, `src/backend/memops.rs`,
   `src/backend/call.rs`):** Extends M50's `loop_idiom` at `-O2` only:
   - **Invariant-branch fill unswitching:** canonical counted loops with an
     internal diamond (or `select`) whose fill value is chosen by a
     loop-invariant condition (including pure in-loop chains of loop-invariant
     operands) or whose two arms produce the same value are unswitched in the
     preheader into straight-line fills.
   - **Nested contiguous fill & copy collapsing:** multi-dimensional fills
     (uniform-byte, non-uniform 16/32/64-bit, and invariant-branch fills) and
     nested `MemZero`/`llvm.memset`/`llvm.memcpy`/`llvm.memmove` loops whose
     outer pointer stride equals the inner byte length collapse into a single
     contiguous operation. Non-aliasing for outer IVSR pointer phis is resolved
     to the underlying object with conservative unknown offset.
   - **Baseline SSE2 16-byte `movdqu` wide fills:** non-uniform 16/32/64-bit
     fills (constant or loop-invariant) emit `llvm.hcc.memfill64.p0.i64`
     inline up to 256 bytes and as a 64-byte-per-iteration SSE2 loop above
     that, with exact scalar tails. Strictly baseline x86-64 SSE2 (`movq`,
     `punpcklqdq`, `movdqu`); zero SSE4.1 or newer instructions.

## 2. Correctness and invariants

- **Byte-identity vs `c34d7624`:** `tools/own_identity.py` passes with
  **737/737** identical at `-O0` and **737/737** identical at `-O1` (0 differ,
  0 accept-mismatch; 735 baseline corpus files plus `m52_fill.c` and
  `m52_align.c`). `-O1` object files (`-c`) are also 100% byte-identical
  (5/5 checked, including `m29_align.c`, `m52_align.c`, and `m52_fill.c`).
- **Tests:** `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`
  clean; **750/750** unit tests pass (including 6 new M52 unit tests plus
  `link_own` assembler-option tests); **69/69** back-end program tests pass
  (including new header-free `tests/backend/m52_fill.c`,
  `tests/backend/m52_align.c`, and `m52_sse2_only_opcodes`).
- **Review fix:** review of PR #150 found that `emit_byte_len_i64` computed a
  runtime length by shifting left by `trailing_zeros()` of its multiplier.
  That is right for M50's power-of-two element sizes, but M52's nested fills
  pass a whole row length (inner trip count times element size), which need
  not be a power of two; for example a runtime outer count of `n` over rows
  of 26 bytes produced `n << 1` instead of `n * 26`. The helper now multiplies
  when the multiplier is not a power of two and keeps the shift otherwise.
  The frontend's own `-O2` output did not reach this path on the tests tried,
  but hand-written IR in the new unit test
  `m52_runtime_outer_non_power_of_two_row_uses_multiply` does, and
  `tests/backend/m52_fill.c` gained runtime-outer-count cases with
  non-power-of-two rows. The review also tightened two unit-test assertions
  (the gapped 2D fill must not become a contiguous 32-byte fill and must keep
  per-row writes; the unswitching test counts `memset` calls, not the
  declaration) and replaced a misaligned `unsigned short *` access into an
  `unsigned char` array in `m52_fill.c` with aligned short storage. After the
  fix, all `-O2` workload objects are byte-identical to the pre-review build
  (QuickJS `quickjs.c` differs only by its known nondeterministic stack-slot
  assignment), 34/34 real programs still give the same results as Clang
  `-O2`, and the YARPGen and Csmith `-O2` campaigns were rerun with the same
  results.
- **Real programs (34/34):** all 32 benchmarks (9 Lua, SQLite, DOOM, QuickJS,
  20 Random) plus zlib (`-O2`) and One True AWK (`-O2`) give the same results
  as Clang `-O2`.
- **Fuzzing:**
  - **YARPGen `-O2`:** 1,000/1,000 seeds give the same results as Clang (0
    candidate failures).
  - **Csmith `-O2`:** 1,000 seeds (4 shards × 250) — 909 agreements, 0 wrong
    results, 0 crashes/ICEs, 0 rejected valid GNU C, 0 bad IR, 90
    reference-timeouts, and 1 pre-existing candidate-timeout on seed 139 (also
    seen on M50 and M51).

## 3. Executed instructions (32 workloads, Callgrind `totals:`, `-O2`)

| Suite | Clang `-O2` | M51 (`c34d7624`) | `align_o2` alone | `fill_nest_o2` alone | M52 combined | M52 vs M51 | M52 vs Clang |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.676 B | 69.512 B | 69.405 B | 69.628 B | **69.338 B** | −0.25% | 1.072x |
| SQLite | 2.856 B | 3.752 B | 3.736 B | 3.752 B | **3.736 B** | −0.43% | 1.308x |
| DOOM | 19.459 B | 24.033 B | 23.668 B | 24.033 B | **23.668 B** | −1.52% | 1.216x |
| QuickJS | 3.574 B | 5.137 B | 5.109 B | 5.137 B | **5.109 B** | −0.54% | 1.430x |
| Random 20 | 3.593 B | 11.035 B | 11.028 B | 9.346 B | **9.339 B** | −15.38% | 2.599x |
| **All 32** | **94.158 B** | **113.470 B** | **112.946 B** | **111.895 B** | **111.188 B** | **−2.01% (−2.281 B)** | **1.181x** |
| **32-wl geomean vs Clang** | – | **2.032x** | **2.027x** | **1.837x** | **1.832x** | **−9.84%** | – |

Per-flag deltas vs M51: `align_o2` alone **−0.524 B (−0.46%)**, `fill_nest_o2`
alone **−1.574 B (−1.39%)**, combined M52 **−2.281 B (−2.01%)**.

### Padding `nop`s, prefixed instructions, and `.text` size

| Variant | Executed real `nop`s | Executed `cs`/`data16`-prefixed real insns | Prefix bytes executed |
| --- | ---: | ---: | ---: |
| Clang `-O2` | 415.8 M | 0.0 M | 0.0 M |
| M51 (`c34d7624`) | 560.4 M | 3,188.4 M | 8,665.5 M |
| **M52 (`align_o2` + `fill_nest_o2`)** | **0.0 M** | **0.0 M** | **0.0 M** |

Static `.text` sizes shrink across all four big programs: Lua `315,217 →
306,339 B` (−8,878 B), SQLite `1,977,006 → 1,916,014 B` (−60,992 B), DOOM
`367,710 → 359,966 B` (−7,744 B), QuickJS `1,249,646 → 1,221,006 B`
(−28,640 B).

## 4. Quiet wall-clock timings (CPU 7, three interleaved 5-round runs, medians of 15 samples)

Three independent 5-round runs were taken after all fuzzing and Callgrind jobs
had finished. Individual runs vary because of the ~50 ms timer steps and
occasional outliers: the M52-vs-M51 total change was −1.99%, −0.32% and +0.56%
in the three runs (the last driven by Lua `tables.lua` outliers). The table
uses the median of all 15 samples per workload and variant.

| Suite | Clang `-O2` | M51 (`c34d7624`) | M52 combined | M52 vs M51 | M52 vs Clang |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.988 s | 5.087 s (1.020x) | **5.039 s** | −0.95% | 1.010x |
| SQLite | 0.315 s | 0.365 s (1.160x) | **0.365 s** | −0.01% | 1.160x |
| DOOM | 2.119 s | 2.219 s (1.047x) | **2.171 s** | −2.19% | 1.024x |
| QuickJS | 0.315 s | 0.365 s (1.160x) | **0.365 s** | −0.02% | 1.159x |
| Random 20 | 1.412 s | 1.873 s (1.327x) | **1.777 s** | −5.12% | 1.259x |
| **All 32** | **9.148 s** | **9.910 s (1.083x)** | **9.717 s** | **−1.95% (−0.193 s)** | **1.062x** |
| **32-wl geomean vs Clang** | – | **1.231x** | **1.152x** | **−6.42%** | – |

Wall-clock geometric mean by flag: M51 `1.231x`, `align_o2` alone `1.221x`,
`fill_nest_o2` alone `1.166x`, combined M52 **`1.152x`**. Much of the
geometric-mean improvement comes from three short Random 20 programs
(`yarpgen-54`, `yarpgen-170`, `yarpgen-174`) that drop from about 64 ms to
about 32 ms, one timer step.
