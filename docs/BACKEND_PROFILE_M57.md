# M57 profile: `-O2` extended inlining, loop-carried scalar promotion, and hoisted-pattern 64-byte SSE2 `memfill64` loops (`inline_o2_ext`, `scalar_prom_o2`, `memfill64_loop_o2`)

Written 2026-12-25 (Europe/London). Branch `backend-m57`, based on `own-backend` at `72513c44d9ec84cfa03ffd4599841ac427a9d3f6` (after M56 PR #154 and CI `-O2` PR #155 merged). Approved by Keith Haviland on 2026-12-25 (Option C).

- **Measurement note:** this computer has **no hardware PMU counters**. Executed instruction counts come from Valgrind Callgrind `totals:` (program + C library), generated freshly in a brand-new output directory strictly after all final binaries were built. Wall-clock timings are quiet single-core interleaved runs pinned to CPU 7 (`taskset -c 7`), reported as medians of 15 pooled samples across three 5-round runs, alongside the three per-run 5-round medians. The harness timer reports in ~50 ms steps on this box.
- **Total vs average:** the *total* ratio is the sum of the 32 workloads divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both 32-workload and 31-workload (excluding freshly generated `rand:csmith-20802273`, whose seed generates a heavier binary than M56's stored copy) totals and geometric means are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `72513c4`. Every M57 pass is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, the GNU `as` manual, the Intel SDM / AMD APM, and textbook optimisation concepts. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`inline_o2_ext`** (`src/backend/opt/inline.rs`, wired via `inline::run_o2_ext`):
   - Raises the single-site internal callee cost cap from `SINGLE_COST_O2` (2,000) to `SINGLE_COST_O2_EXT` (4,000) — because the callee body is deleted after inlining, net module growth is zero.
   - Allows single-site internal callees with small `alloca`s (within `CALLER_ALLOCA_MAX`) and into `big` callers up to `SINGLE_BIG_MAX_O2_EXT` (600).
   - Extends the `-O2` small-helper caller-growth budget exemption (`cost <= SMALL_COST`, `alloca_bytes == 0`) to small non-leaf fast-path/cold-call helpers via a separate `small_helper` flag, while keeping `small_leaf` strictly leaf-only for `setjmp` callers and external-linkage `inline_leaf_o2` checks.

2. **`scalar_prom_o2`** (new `src/backend/opt/scalar_prom.rs`, wired in `src/backend/opt/mod.rs`):
   - Loop-carried scalar register promotion for natural loops (innermost-first, up to 64 blocks, up to 4 promoted scalars per loop) without calls, inline assembly, volatiles, atomics, or indirect branches.
   - Promotes loop-invariant scalar memory locations (writable distinct non-const globals within known `safe_size`, or non-escaping static entry-block `alloca`s at constant in-bounds offset) that have zero aliasing accesses in the loop into a temporary entry `alloca` loaded once in the preheader and stored back on dedicated loop exits, then runs `mem2reg` to build minimal SSA phis.
   - **C11 data-race-free must-store soundness:** promotes only when every exiting block is dominated by a matching store, OR when a top-tested loop header is proven to enter the loop body on iteration 1 (evaluating its `ICmp` on preheader phi inputs) and every latch and non-header exiting block is dominated by a matching store. Never introduces a speculative store on a 0-trip or non-storing path.

3. **`memfill64_loop_o2`** (`src/backend/memops.rs`, `src/backend/opt/loop_idiom.rs`, `src/backend/opt/loop_idiom_o2.rs`):
   - Allows constant-length `llvm.hcc.memfill64.p0.i64` fills above `MEMFILL64_MAX` (256 B) to be emitted as a single call in BIR rather than a BIR loop that reloads and re-splats `%xmm0` on every iteration.
   - Lowers `n > MEMFILL64_MAX` in `memops::inline_memfill64_loop` (dispatched before `mem_ptr`) as a tight **64-byte-per-iteration** SSE2 `movdqu` loop (4 `movdqu` stores + `addq $64, %r11` + `subq $1, %rcx` + `jne`) with `%xmm0` loaded and splatted once before the loop, plus exact 16-byte and 8-byte tails. Using a 64-byte loop (instead of the scoping prototype's 128-byte loop) turns Random `.text` from +2.50% into **−2.54%**.

## 2. Correctness, identity, tests, and fuzzing

- **`-O0` and `-O1` byte-identity (`tools/own_identity.py` vs `72513c4`):** 745/745 identical at `-O0` and 745/745 identical at `-O1` (0 differ, 0 accept-mismatch).
- **`-O1` real-program object identity:** 146/146 object files byte-identical across Lua, SQLite, DOOM, QuickJS, zlib, and One True AWK.
- **Unit & program tests:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, all 765 unit tests (including 8 new M57 unit tests covering `scalar_prom_o2` positive and negative soundness cases, `inline_o2_ext` including `setjmp` protection, and `memfill64_loop_o2`), and all 84 `backend_programs` tests (including header-free `tests/backend/m57_o2.c` and `m57_o2_asm`) pass.
- **Real-program differential checks (34/34):** Lua (9), SQLite, DOOM, QuickJS, zlib, One True AWK, and 20 random programs give the same results as Clang `-O2` for combined `m57-O2` and for each flag enabled alone (`m57-fill`, `m57-inl`, `m57-sprom`).
- **Fuzzing at `--backend=own -O2`:**
  - YARPGen seeds 1–1,000: **1,000/1,000 agreement** (0 failures).
  - Csmith seeds 1–1,000: **909 agreement**, 91 `reference-timeout`, **0 candidate-timeout**, **0 wrong output**, **0 crashes**.

## 3. Fresh Callgrind instruction counts (program + C library)

All 160 Callgrind `.cg` files (baseline `own-O2` and all 4 M57 variants across 32 workloads) were generated freshly in `/workspace/m57/cg_impl_fresh/` strictly after all final binaries were built.

*Binary-identity note on Lua:* `m57-fill` and `m57-sprom` produce byte-identical Lua binaries to baseline `own-O2` (`72513c4`); their raw Lua Callgrind differences (+21.5 M and +42.2 M) are purely Lua's ~20–50 M run-to-run GC/hash-seed variance, so their real Lua change is **0.0 M**.

### 32 workloads (including freshly generated `rand:csmith-20802273`)

| Variant | Lua (9) | SQLite | DOOM | QuickJS | Random 20 | Total (32) | Delta vs base | Ratio vs Clang | Geomean (32) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Clang `-O2` | 64.622 B | 2.856 B | 19.459 B | 3.573 B | 4.248 B | 94.759 B | – | 1.000x | 1.000x |
| Baseline `own-O2` (`72513c4`) | 67.281 B | 3.677 B | 22.175 B | 4.983 B | 7.920 B | 106.036 B | – | 1.119x | 1.474x |
| `m57-fill` (`memfill64_loop_o2`) | 0.0 M* | −0.0 M | −0.0 M | −0.0 M | −84.2 M | 105.974 B | −62.8 M (−0.06%) | 1.118x | 1.462x |
| `m57-inl` (`inline_o2_ext`) | −31.4 M | −40.0 M | +0.0 M | −83.8 M | −634.2 M | 105.247 B | −789.5 M (−0.74%) | 1.111x | 1.450x |
| `m57-sprom` (`scalar_prom_o2`) | 0.0 M* | +0.0 M | +0.0 M | −0.0 M | −479.2 M | 105.599 B | −437.0 M (−0.41%) | 1.114x | 1.403x |
| **`m57-O2` (combined)** | **−77.0 M** | **−40.0 M** | **−0.0 M** | **−83.8 M** | **−1,197.7 M** | **104.638 B** | **−1,398.6 M (−1.32%)** | **1.104x** | **1.368x** |

*Real per-pass savings excluding identical-binary Lua noise:* `m57-fill` **−84.2 M**, `m57-inl` **−789.5 M**, `m57-sprom` **−479.2 M** (sum −1,352.9 M; combined `m57-O2` −1,398.6 M).

### 31 workloads (excluding `rand:csmith-20802273`, comparable to M56)

| Variant | Total (31) | Delta vs base | Ratio vs Clang | Geomean (31) |
| --- | ---: | ---: | ---: | ---: |
| Clang `-O2` | 94.103 B | – | 1.000x | 1.000x |
| Baseline `own-O2` (`72513c4`) | 104.408 B | – | 1.110x | 1.449x |
| `m57-fill` (`memfill64_loop_o2`) | 104.345 B | −62.8 M (−0.06%) | 1.109x | 1.437x |
| `m57-inl` (`inline_o2_ext`) | 104.253 B | −155.2 M (−0.15%) | 1.108x | 1.448x |
| `m57-sprom` (`scalar_prom_o2`) | 103.971 B | −437.0 M (−0.42%) | 1.105x | 1.378x |
| **`m57-O2` (combined)** | **103.644 B** | **−764.3 M (−0.73%)** | **1.101x** | **1.364x** |

## 4. Quiet single-core interleaved wall-clock timings (CPU 7, 3 × 5 = 15 pooled samples)

All runs were pinned to CPU 7 (`taskset -c 7`) on an otherwise idle box. Because the harness timer quantizes in ~50 ms steps, single-tick shifts on short workloads (~0.31 s for SQLite and QuickJS) are ~15%, so Callgrind remains the steadier measure for small changes.

| Suite | Clang `-O2` | Baseline `own-O2` | `m57-O2` | `m57-O2` vs Clang | Delta vs base |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.834 s | 4.833 s (1.000x) | 4.934 s | 1.021x | +100.2 ms |
| SQLite | 0.314 s | 0.364 s (1.159x) | 0.314 s | 1.000x | −49.9 ms |
| DOOM | 2.067 s | 2.168 s (1.049x) | 2.168 s | 1.049x | +0.1 ms |
| QuickJS | 0.314 s | 0.364 s (1.159x) | 0.364 s | 1.159x | −0.0 ms |
| Random 20 | 1.622 s | 1.736 s (1.070x) | 1.636 s | 1.009x | −99.6 ms |
| **Total (sum of 32)** | **9.151 s** | **9.466 s (1.034x)** | **9.416 s** | **1.029x** | **−49.2 ms** |
| **Average per workload (32 geomean)** | **1.000x** | **1.091x** | **1.058x** | **1.058x** | **−0.033x** |
| **Total (31, excl. csmith)** | **8.987 s** | **9.351 s (1.041x)** | **9.302 s** | **1.035x** | **−49.3 ms** |
| **Average per workload (31 geomean)** | **1.000x** | **1.107x** | **1.072x** | **1.072x** | **−0.035x** |

Per-run 5-round medians (total / 32-workload geomean):
- Run 1: Clang 9.152 s, `own-O2` 9.467 s (1.034x, gm 1.091x), `m57-O2` 9.566 s (1.045x, gm 1.065x).
- Run 2: Clang 9.101 s, `own-O2` 9.365 s (1.029x, gm 1.086x), `m57-O2` 9.333 s (1.026x, gm 1.027x).
- Run 3: Clang 9.202 s, `own-O2` 9.633 s (1.047x, gm 1.089x), `m57-O2` 9.567 s (1.040x, gm 1.081x).

## 5. Code size (`.text` bytes via `size -B`)

Every target shrinks or stays identical — zero growth anywhere:

| Target | Baseline `own-O2` | `m57-fill` | `m57-inl` | `m57-sprom` | `m57-O2` | Delta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua | 337,344 | +0 | −2,352 | +0 | 334,992 | −2,352 (−0.70%) |
| SQLite | 2,038,475 | +0 | −4,752 | +0 | 2,033,723 | −4,752 (−0.23%) |
| DOOM | 457,633 | −48 | −64 | −80 | 457,441 | −192 (−0.04%) |
| QuickJS | 1,309,961 | +0 | −8,144 | +0 | 1,301,817 | −8,144 (−0.62%) |
| zlib | 108,410 | +0 | −64 | +0 | 108,346 | −64 (−0.06%) |
| AWK | 167,448 | +0 | +0 | +0 | 167,448 | 0 (0.00%) |
| Random 20 | 1,945,065 | −49,424 | −135 | −78,320 | 1,817,186 | −127,879 (−6.57%) |
| **Total (7 targets)** | **6,364,336** | **−49,472** | **−15,511** | **−78,400** | **6,220,953** | **−143,383 (−2.25%)** |

## 6. Review follow-up

CodeRabbit found two valid issues on PR #156, both fixed on this branch:

- **Large symbol offsets in the 64-byte fill loop.** When the fill destination was a symbol plus an offset outside the signed 32-bit range, `inline_memfill64_loop` loaded it into `%r11` with `Gen::load`, and `add_offset` then wrote the offset into `%r11`, overwriting the symbol address. The emitted sequence was `movq buf@GOTPCREL(%rip), %r11`, `movabsq $2400000000, %r11`, `addq %r11, %r11`, so the fill wrote to `2 * offset`. Reproduced on a minimal IR case: the pre-fix program exited 1 (wrong contents), and the fixed program exits 0. The fix loads the symbol with offset 0 and adds a large offset through `%rdx`, which the loop does not otherwise use; `%rax` still holds the 8-byte tail pattern. The same path covers thread-local symbols. Regression test: `m57_memfill64_loop_large_symbol_offset_keeps_the_symbol_address` (positive and negative large offsets, a small offset unchanged, and a thread-local destination).
- **Inlining assembly check.** `m57_o2_asm` looked for `callq single_site_with_alloca` and `callq small_fast_helper`, but hcc's own native back-end emits `call`, so the check could not fail. It now rejects both `call` and `callq` forms.

After the fix, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, 765 unit tests and 84 `backend_programs` tests pass; `-O0` and `-O1` are 745/745 byte-identical to `72513c4`, and 146/146 `-O1` objects are identical. All 185 `-O2` object files of the six real programs and the 20 random programs are byte-identical to the pre-fix M57 objects, so the Callgrind, wall-clock and code-size figures above still apply.
