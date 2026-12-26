# Own back end profile: M58 — `use_def_slots_o2` and `spec_licm_o2` (`-O2` only)

- **Date:** 2026-12-26 (Europe/London)
- **Branch:** `backend-m58` (branched from `own-backend` at `4d1da5d`, post-M57)
- **Scope:** two strictly `-O2`-only passes in hcc's own native back-end, each behind its own flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`):
  - `use_def_slots_o2` (`src/backend/regalloc/coalesce.rs`, `src/backend/regalloc/o2/{alloc,mod,ranges,resolve}.rs`, `src/backend/emit.rs`, `src/backend/isel.rs`)
  - `spec_licm_o2` (`src/backend/opt/licm.rs`, `src/backend/opt/mod.rs`)
- **Measurement notes:** this computer has no hardware PMU counters, so fresh Valgrind Callgrind instruction counts (`Ir`) are the primary steady metric. Quiet wall-clock runs are pinned to CPU 7 (`taskset -c 7`, 3×5 = 15 pooled rounds); the harness wall-clock timer quantises in ~50 ms steps.
- **Total vs average:** the *total* ratio is the sum of the 32 workloads divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both 32-workload and 31-workload (excluding `rand:csmith-20802273`) totals and geometric means are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `4d1da5d`. Every M58 pass is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, the GNU `as` manual, the Intel SDM / AMD APM, and published compiler papers. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`use_def_slots_o2`** (`src/backend/regalloc/coalesce.rs`, `src/backend/regalloc/o2/{alloc,mod,ranges,resolve}.rs`):
   - Computes exact liveness with separate read (`2*p`) and write (`2*p + 1`) sub-slots per instruction position `p` (`live_for_coalesce_2x`). An operand whose last use is at instruction `p` occupies only `2*p`, while the instruction's definition occupies `2*p + 1`, so dying operands no longer artificially interfere with the destination register. Live-through values occupy both `2*p` and `2*p + 1`.
   - Uses these 2× occupancy runs across `regalloc_o2` segment occupancy, split-occupancy conflict filtering, union-find coalescing (`coalesce`), second-chance promotion (`second_chance`), and `free_callee_saved`.
   - Adds partner hints for `PtrOff` and integer `ZExt`/`SExt`/`Trunc` casts (weighted higher when the source operand dies at the instruction), reducing register-to-register copies and frame pressure.
2. **`spec_licm_o2`** (`src/backend/opt/licm.rs`, `src/backend/opt/mod.rs`):
   - In `-O2` LICM (both the main loop and post-loop LICM invocations), allows frequency-guarded speculative hoisting of expensive, strictly trap-free loop-invariant operations out of non-must-execute loop blocks whose estimated static frequency satisfies `bf * 2 >= header_freq`:
     - integer multiplies (`BinOp::Mul`),
     - `PtrIndex` address computations whose scale cannot fold directly into an x86-64 SIB addressing mode (i.e. non-power-of-two or scale > 8), and
     - `ZExt`/`SExt` casts that directly feed one of those expensive operations inside the loop.
   - Cheap operations (e.g. `Add`, SIB-scale `PtrIndex`) and cold blocks (`bf * 2 < header_freq`) are left in place to avoid unnecessary live-range expansion and code growth.

## 2. Correctness and invariants

- **Unit tests:** 769/769 `cargo test --lib` pass (including 4 new M58 tests covering `live_for_coalesce_2x` read/write separation, `use_def_slots_o2` dying-operand register reuse, `spec_licm_o2` hot-branch hoisting, and `spec_licm_o2` cold-branch rejection).
- **Back-end program tests:** 86/86 `cargo test --test backend_programs` pass (including new header-free `tests/backend/m58_o2.c` and assembly check `m58_o2_asm`).
- **`cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`:** clean.
- **`-O0` and `-O1` byte-identity:**
  - `tools/own_identity.py` against baseline `4d1da5d`: **745/745** corpus files byte-identical at both `-O0` and `-O1` (0 differ, 0 accept-mismatch), plus `tests/backend/m58_o2.c` verified byte-identical at `-O0` and `-O1` (**746/746** total).
  - Real-program `-O1` objects (Lua, SQLite, DOOM, QuickJS, zlib, One True AWK): **146/146** byte-identical (0 differ).
- **Real programs vs Clang `-O2`:** **34/34** workloads give the same results as Clang `-O2` for each individual flag (`m58-usedef`, `m58-speclicm`) and for combined default `-O2` (`m58-O2`).
- **Fuzzing (`--backend own-O2`):**
  - **YARPGen (1,000 seeds, 1..1000):** **1,000/1,000** agreement, 0 candidate failures.
  - **Csmith (1,000 seeds, 1..1000):** **909** agreement, **91** reference-compiler timeouts, **0** candidate timeouts, **0** wrong outputs, **0** crashes/ICEs.

## 3. Fresh Callgrind instruction counts (32 workloads)

All **128** `.cg` profiles (baseline `own-O2`, `m58-usedef`, `m58-speclicm`, and combined `m58-O2` across all 32 workloads) were recorded freshly in `/workspace/m58/cg_impl_fresh` strictly after all binaries were built (verified `mtime(cg) > mtime(exe)` for 128/128 files, minimum margin 237.18 s).

### Overall totals and per-pass attribution

| Variant | 32-wl Total `Ir` | Delta vs `4d1da5d` | 32-wl Total Ratio | 32-wl Geomean | 31-wl Ratio / Geomean (excl. `csmith-20802273`) |
|---|---:|---:|---:|---:|---:|
| Clang `-O2` | 94,814,621,482 | — | 1.000x | 1.000x | 1.000x / 1.000x |
| Baseline `own-O2` (`4d1da5d`) | 104,682,226,931 | — | 1.104x (1.1041x) | 1.368x (1.3677x) | 1.101x (1.1012x) / 1.363x (1.3631x) |
| `m58-usedef` (`use_def_slots_o2`) | 104,117,705,121 | −564.5 M (−0.54%) | 1.098x (1.0981x) | 1.353x (1.3531x) | 1.095x (1.0952x) / 1.348x (1.3482x) |
| `m58-speclicm` (`spec_licm_o2`) | 104,524,563,272 | −157.7 M (−0.15%) | 1.102x (1.1024x) | 1.339x (1.3389x) | 1.100x (1.0995x) / 1.334x (1.3335x) |
| **`m58-O2` (combined default `-O2`)** | **103,911,683,035** | **−770.5 M (−0.74%)** | **1.096x (1.0959x)** | **1.324x (1.3242x)** | **1.093x (1.0930x) / 1.318x (1.3185x)** |

The two passes are super-additive (−770.5 M combined vs −564.5 M + −157.7 M = −722.2 M individually), breaking **below 1.10x Clang** in total instruction count with **0 regressions across all 32 workloads**.

### Per-suite breakdown (`m58-O2` vs baseline `4d1da5d`)

| Suite | Clang `-O2` | Baseline `own-O2` | `m58-O2` | Delta | Ratio vs Clang |
|---|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 64,678,240,359 | 67,248,654,615 | 66,929,832,560 | −318.8 M (−0.47%) | 1.040x → 1.035x |
| SQLite (1 workload) | 2,856,374,768 | 3,637,273,383 | 3,622,279,736 | −15.0 M (−0.41%) | 1.273x → 1.268x |
| DOOM (1 workload) | 19,458,802,668 | 22,174,970,204 | 22,061,937,896 | −113.0 M (−0.51%) | 1.140x → 1.134x |
| QuickJS (1 workload) | 3,572,836,262 | 4,899,281,936 | 4,827,045,156 | −72.2 M (−1.47%) | 1.371x → 1.351x |
| Random 20 (20 workloads) | 4,248,367,425 | 6,722,046,793 | 6,470,587,687 | −251.5 M (−3.74%) | 1.582x → 1.523x |
| **All 32 workloads** | **94,814,621,482** | **104,682,226,931** | **103,911,683,035** | **−770.5 M (−0.74%)** | **1.104x → 1.096x** |

Largest individual workload improvements: `lua:benchmarks` −172.2 M (−1.12%), `doom:freedoom2-demo1` −113.0 M (−0.51%), `qjs:mixed` −72.2 M (−1.47%), `rand:yarpgen-101` −70.6 M (−3.94%), `lua:tables` −64.1 M (−0.22%), `rand:yarpgen-174` −32.9 M (−16.53%), `rand:yarpgen-224` −29.7 M (−8.41%), `lua:gc` −24.4 M (−0.83%). Regressions (> 0 instructions): **none (0/32)**.

## 4. Code size (`.text`, 7 targets)

Every target shrank under `m58-O2`, saving **58,680 bytes (−0.94%)** across all 7 targets:

| Target | Baseline `own-O2` | `m58-O2` | Delta |
|---|---:|---:|---:|
| Lua | 334,992 B | 333,744 B | −1,248 B (−0.37%) |
| SQLite | 2,033,723 B | 2,030,315 B | −3,408 B (−0.17%) |
| DOOM | 457,441 B | 452,001 B | −5,440 B (−1.19%) |
| QuickJS | 1,301,817 B | 1,295,193 B | −6,624 B (−0.51%) |
| zlib | 108,346 B | 107,351 B | −995 B (−0.92%) |
| One True AWK | 167,448 B | 166,168 B | −1,280 B (−0.76%) |
| Random 20 | 1,817,186 B | 1,777,501 B | −39,685 B (−2.18%) |
| **Total (7 targets)** | **6,220,953 B** | **6,162,273 B** | **−58,680 B (−0.94%)** |

(Individually: `m58-usedef` −71,022 B / −1.14%; `m58-speclicm` +8,629 B / +0.14%.)

## 5. Quiet wall-clock timing (CPU 7, 15 pooled rounds)

Measured on an idle box pinned to CPU 7 (`taskset -c 7`, three independent 5-round runs pooled into 15 samples per workload; the harness timer steps in ~50 ms increments):

| Suite | Clang `-O2` | Baseline `own-O2` | `m58-O2` | Delta |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 4.835 s | 4.886 s (1.010x) | 4.785 s (0.990x) | −100.6 ms |
| SQLite | 0.314 s | 0.315 s (1.000x) | 0.315 s (1.000x) | 0.0 ms |
| DOOM | 2.068 s | 2.168 s (1.048x) | 2.118 s (1.024x) | −49.8 ms |
| QuickJS | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | 0.0 ms |
| Random 20 | 1.591 s | 1.705 s (1.072x) | 1.655 s (1.040x) | −49.6 ms |
| **Total (32 workloads)** | **9.123 s** | **9.438 s (1.034x)** | **9.238 s (1.013x)** | **−199.9 ms** |
| **Geometric mean** | **1.000x** | **1.084x** | **1.067x** | — |

All three individual 5-round runs also improved consistently (total 1.037x → 1.024x, 1.041x → 1.030x, and 1.024x → 1.009x).
