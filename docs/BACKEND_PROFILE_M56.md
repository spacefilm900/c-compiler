# M56 profile: `-O2` multi-use `lea` folding and hoisted-address register pinning (`lea_fold_multi_o2`, `hoist_addr_pin_o2`)

Written 2026-12-24 (Europe/London). Branch `backend-m56`, based on `own-backend` at `d3d0d7531a6b301a20db7bfb52f5e84bceac7644` (PR #153, M55). Approved by Keith Haviland on 2026-12-24 (Option B plus the generality check for the hoisted-address register pin).

- **Measurement note:** this computer has **no hardware PMU counters**. Executed instruction counts come from Valgrind Callgrind `totals:` (program + C library). Wall-clock timings are quiet single-core interleaved runs pinned to CPU 7 (`taskset -c 7`), reported as medians of 15 pooled samples across three 5-round runs, alongside the three per-run 5-round medians. The harness timer reports in ~50 ms steps on this box.
- **Total vs average:** the *total* wall-clock ratio is the sum of the 32 workload times divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `d3d0d75`. Every M56 change is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, the GNU `as` manual, the Intel SDM / AMD APM, and textbook optimisation concepts. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`lea_fold_multi_o2`** (`src/backend/peephole.rs`, wired through `peephole::Options`):
   - Folds `leaq A, %d` into one or more later uses of `%d` as a plain memory base (`disp(%d)`), across local block labels and conditional jumps, using a 3-bit forward CFG dataflow lattice (`VALID`, `STALE`, `REDEF`) plus a dominance check from function entry and every address-taken label (`data_labels` and any `.L...` label referenced outside direct `jmp`/`jcc`).
   - Reproduces all three soundness fixes identified during M56 scoping: (1) `REDEF` tracking rejects folds when a loop backedge or join redefines `%d` before a rewritten use; (2) dominance rejects folds when another path reaches a join without executing the `leaq`; (3) `%rbp` is treated as callee-saved across `call` (preserving `leaq 56(%rbx), %rbp` uses across calls when base/index registers are callee-saved, while marking caller-saved base/index registers `STALE` across calls).
   - Also guards all 16 GP registers including `%rsp`/`%rbp` and high-byte `%ah`–`%bh`, rejects partial-width writes, implicit-register instructions, caller-saved `%d` live into a `call`, return/callee-saved `%d` live at `ret`, indirect/tail jumps, self-referencing `leaq` across a loop backedge, inline assembly (`#APP`..`#NO_APP`), and volatile regions (`#VOLATILE`..`#NO_VOLATILE`).

2. **`hoist_addr_pin_o2`** (`src/backend/regalloc/o2/resolve.rs`, wired through `o2::allocate_with`):
   - General post-allocation pass running right after `coalesce::free_callee_saved` and before `a.used` / frame layout / shrink-wrapping. It never lowers the global `table_base` priority threshold and never evicts or perturbs any already-allocated register.
   - When a function still has unused callee-saved registers in `facts.pool` (respecting `no_fp`), it pins unassigned hoisted loop-invariant `RematKind::Sym` addresses whose unscaled loop-use weight exceeds the prologue/epilogue save/restore + preheader `leaq` cost into those unused callee-saved registers. `frame.rs` and `wrap.rs` handle saving, restoring, stack alignment, and shrink-wrapping automatically. Does not special-case any program or function by name or shape.

## 2. Executed instructions (Callgrind `totals:`, 32 workloads)

| Suite | Clang `-O2` | `d3d0d75` own `-O2` | M56 own `-O2` | Ratio vs Clang | Delta vs `d3d0d75` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 64.675 B | 67.820 B | 66.187 B | 1.023x | −1,633.1 M (−2.41%)* |
| SQLite | 2.856 B | 3.706 B | 3.677 B | 1.287x | −29.0 M (−0.78%) |
| DOOM | 19.459 B | 22.576 B | 22.175 B | 1.140x | −400.8 M (−1.78%) |
| QuickJS | 3.573 B | 5.019 B | 4.983 B | 1.395x | −35.7 M (−0.71%) |
| Random 20 | 3.593 B | 6.318 B | 6.292 B | 1.751x | −26.0 M (−0.41%) |
| **All 32 total (raw)** | **94.156 B** | **105.439 B** | **103.314 B** | **1.097x** | **−2,124.5 M (−2.02%)* ** |
| **32-workload geometric mean** | – | **1.454x** | **1.443x** | – | **−0.74%** |

*Lua run-to-run variation note:* Lua's `lua:tables` workload varies across runs by ~1 B instructions due to runtime hash/GC seeding. Because `m56-pin`'s Lua binary is **byte-identical** to `d3d0d75` `own-O2`, comparing `m56-O2` against `m56-pin` on Lua (−506.6 M) and `m56-lea` against `d3d0d75` on Lua (−472.6 M) isolates the real, noise-free saving: **−491.5 M deterministic non-Lua saving** (DOOM −400.8 M, QuickJS −35.7 M, SQLite −29.0 M, Random −26.0 M) plus **~−473 M to −507 M on Lua**, for a reliable combined saving of **~−964 M to −998 M (−0.91% to −0.95%, reliable ratio 1.120x → ~1.110x)**.

### Per-flag ablation (32 workloads, Callgrind `totals:` vs `d3d0d75`)

| Variant | Lua | SQLite | DOOM | QuickJS | Random 20 | All 32 total | Delta vs `d3d0d75` | Ratio vs Clang | Geomean |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `d3d0d75` own `-O2` | 67.820 B | 3.706 B | 22.576 B | 5.019 B | 6.318 B | 105.439 B | – | 1.120x | 1.454x |
| `lea_fold_multi_o2` alone | 67.347 B | 3.677 B | 22.566 B | 4.983 B | 6.292 B | 104.866 B | −572.5 M (−0.54%) | 1.114x | 1.445x |
| `hoist_addr_pin_o2` alone | 66.693 B* | 3.706 B | 22.184 B | 5.019 B | 6.318 B | 103.921 B* | −391.5 M real (−1,518.0 M raw*) | 1.104x* | 1.451x* |
| **M56 combined** | **66.187 B*** | **3.677 B** | **22.175 B** | **4.983 B** | **6.292 B** | **103.314 B*** | **~−964 M to −998 M real (−2,124.5 M raw*)** | **1.097x*** | **1.443x*** |

## 3. Generality check for `hoist_addr_pin_o2` (all 34 real programs)

Keith asked for a plain check of whether the general `hoist_addr_pin_o2` pass helps beyond DOOM or regresses anything across all 34 real programs.

- **Codegen reach (general pass, no DOOM special-casing):** `hoist_addr_pin_o2` changed **11 functions across 3 of the 6 real-world C codebases**:
  - **DOOM** (9 functions across 4 units): `cmap_to_fb`, `cmap_to_rgb565`, `I_GetPaletteIndex`, `I_SetPalette` (`i_video.o`), `P_LoadLineDefs` (`p_setup.o`), `R_DrawColumnLow`, `R_DrawSpan`, `R_DrawTranslatedColumn` (`r_draw.o`), and `R_DrawMaskedColumn` (`r_things.o`).
  - **SQLite** (1 function): `pragmaFunclistLine` (`sqlite3.o`).
  - **QuickJS** (1 function): `bc_byte_swap` (`quickjs.o`).
  - **Lua, zlib, One True AWK, Random 20:** 0 object files changed (binaries byte-identical to `d3d0d75`).
- **Measured instruction changes (`m56-pin` alone vs `d3d0d75` `own-O2`):**
  - **DOOM (`doom:freedoom2-demo1`):** 22,575.75 M → 22,184.26 M (**−391.49 M / −1.73%**).
  - **SQLite (`sqlite:bench`):** 3,706.26 M → 3,706.26 M (**+0.00 M / 0.00%**; `pragmaFunclistLine` is not exercised by `sqlite:bench`).
  - **QuickJS (`qjs:mixed`):** 5,018.80 M → 5,018.80 M (**+0.00 M / 0.00%**; `bc_byte_swap` is not exercised by `qjs:mixed`).
  - **zlib (`zlib:deflate-inflate`):** 5,994.18 M → 5,994.18 M (**0.00%**, binary identical).
  - **One True AWK (`awk:mixed`):** 4,075.04 M → 4,075.04 M (**0.00%**, binary identical).
  - **Random 20 (all 20 workloads):** **0.00%** on every workload (binaries identical).
  - **Lua (9 workloads):** **0.00% real change** (binary byte-identical to `d3d0d75`; raw Callgrind differed by −1,126.5 M solely from `lua:tables` runtime hash/GC variation).
- **Verdict:** **zero regressions anywhere across all 34 programs**, and the pass genuinely fires on 3 codebases (DOOM, SQLite, QuickJS) — **however, on the measured 34 benchmark workloads, all of its measured instruction saving (−391.5 M, −1.73% of DOOM) comes from DOOM**, because the SQLite and QuickJS functions it improved are not hot in the benchmark workloads.

## 4. Quiet wall-clock timings (CPU 7, 3 × 5 interleaved rounds = 15 samples)

### Pooled 15-sample medians

| Suite | Clang `-O2` | `d3d0d75` own `-O2` | M56 own `-O2` | `d3d0d75` / Clang | M56 / Clang | Delta (M56 vs `d3d0d75`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua (9) | 4.831 s | 4.731 s | 4.831 s | 0.979x | 1.000x | +100.4 ms |
| SQLite | 0.314 s | 0.314 s | 0.314 s | 1.000x | 1.000x | +0.0 ms |
| DOOM | 2.067 s | 2.117 s | 2.167 s | 1.024x | 1.049x | +50.4 ms |
| QuickJS | 0.314 s | 0.364 s | 0.364 s | 1.160x | 1.159x | −0.0 ms |
| Random 20 | 1.292 s | 1.425 s | 1.424 s | 1.102x | 1.102x | −0.2 ms |
| **Total (sum of 32)** | **8.818 s** | **8.951 s** | **9.101 s** | **1.015x** | **1.032x** | **+150.6 ms (+1.68%)** |
| **32-workload geometric mean** | – | – | – | **1.055x** | **1.074x** | – |

### Per-run 5-round medians

| Run | Clang total | `d3d0d75` total (ratio) | M56 total (ratio) | `d3d0d75` geomean | M56 geomean |
| --- | ---: | ---: | ---: | ---: | ---: |
| Run 1 | 8.869 s | 9.033 s (1.018x) | 9.184 s (1.036x) | 1.077x | 1.098x |
| Run 2 | 8.850 s | 9.032 s (1.021x) | 9.133 s (1.032x) | 1.060x | 1.074x |
| Run 3 | 8.818 s | 8.954 s (1.015x) | 9.152 s (1.038x) | 1.055x | 1.075x |

**Wall-clock quantization note:** on this box, process wall-clock measurements quantize in exact **50 ms steps** (every workload median lands on `0.064, 0.114, 0.314, 0.364, 1.015, 1.065, 2.067, 2.117, 2.167 s`). The entire +150.6 ms pooled difference comes from exactly three workloads stepping by one 50 ms tick each (`lua:math` 1.015 → 1.065 s, `lua:strings` 0.064 → 0.114 s, `doom:freedoom2-demo1` 2.117 → 2.167 s); the single +50 ms tick on `lua:strings` (1.78x) alone accounts for almost all of the geometric-mean shift (1.055x → 1.074x). As noted during scoping, ~1% wall-clock noise/quantization is larger than a ~1% instruction saving; Callgrind executed instructions are the dependable measure here (no hardware PMU counters on this box).

## 5. Code size (`.text` bytes, `size -B`)

| Program | Clang `-O2` | `d3d0d75` own `-O2` | `m56-lea` | `m56-pin` | M56 own `-O2` | Delta vs `d3d0d75` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Lua | 259,384 | 337,952 | 337,344 | 337,952 | 337,344 | −608 B (−0.18%) |
| SQLite | 1,789,567 | 2,041,675 | 2,038,475 | 2,041,675 | 2,038,475 | −3,200 B (−0.16%) |
| DOOM | 397,640 | 458,961 | 457,553 | 459,041 | 457,633 | −1,328 B (−0.29%) |
| QuickJS | 1,045,080 | 1,312,984 | 1,309,912 | 1,312,984 | 1,309,896 | −3,088 B (−0.24%) |
| zlib | 79,500 | 108,826 | 108,410 | 108,826 | 108,410 | −416 B (−0.38%) |
| One True AWK | 141,348 | 167,576 | 167,448 | 167,576 | 167,448 | −128 B (−0.08%) |
| Random 20 (sum) | 2,459,852 | 1,959,381 | 1,956,494 | 1,959,381 | 1,956,494 | −2,887 B (−0.15%) |

Every target shrinks under M56 `-O2` (−0.08% to −0.38%).

## 6. Correctness and identity verification

- **`-O0` and `-O1` byte-identity (`tools/own_identity.py` vs `d3d0d75`):**
  - `-O0`: 743/743 identical, 0 differ, 0 accept-mismatch (43 rejected by both).
  - `-O1`: 743/743 identical, 0 differ, 0 accept-mismatch (43 rejected by both).
  - `-O1` object files (`-c`): **146/146 identical** across Lua (33), SQLite (2), DOOM (82), QuickJS (8), zlib (12), and One True AWK (9).
- **Unit and back-end program tests:** `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean; 755/755 unit tests and 82/82 back-end program tests pass, including new unit tests in `src/backend/peephole.rs` (covering multi-use folding across branches, `%rbp` callee-saved across `call`, loop-redef rejection, non-dominating join rejection, partial-width writes, `#APP`..`#NO_APP`, `#VOLATILE`..`#NO_VOLATILE`, address-taken labels, caller-saved live into `call`, and self-referencing loop `leaq`) and header-free `tests/backend/m56_o2.c` (plus `m56_o2_asm` verifying hoisted `leaq lut(%rip)` pinning). Three legacy M34/M35 tests in `src/backend/codegen_tests.rs` were updated to test their `-O1` rules at `Passes::O1`, matching M55.
- **Real programs:** 34/34 real programs (32 benchmark workloads plus zlib and One True AWK) give the same results as Clang `-O2` both combined (`m56-O2`) and with each flag enabled alone (`lea_fold_multi_o2`, `hoist_addr_pin_o2`).
- **Fuzzing at `-O2`:**
  - YARPGen: **1,000/1,000** seeds give the same results as Clang `-O2` (0 failures).
  - Csmith: **909/1,000** agreements, 90 reference-timeouts, **1 pre-existing candidate-timeout on seed 139** (same seed as M54 and M55), 0 wrong outputs, 0 crashes or ICEs.
