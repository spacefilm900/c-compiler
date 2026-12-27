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

- **Unit tests:** 772/772 `cargo test --lib` pass (including 4 new M58 tests covering `live_for_coalesce_2x` read/write separation, `use_def_slots_o2` dying-operand register reuse, `spec_licm_o2` hot-branch hoisting, and `spec_licm_o2` cold-branch rejection, plus 3 review regression tests checking that in 2x mode no copy exclusions are recorded, a copy pair that overlaps at a later instruction still interferes, a dying source still shares with its copy, and 1x exclusion positions applied to 2x liveness would hide an unrelated overlap).
- **Back-end program tests:** 86/86 `cargo test --test backend_programs` pass (including new header-free `tests/backend/m58_o2.c` and assembly check `m58_o2_asm`).
- **`cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`:** clean.
- **`-O0` and `-O1` byte-identity:**
  - `tools/own_identity.py` against baseline `4d1da5d`: **746/746** corpus files byte-identical at both `-O0` and `-O1` (0 differ, 0 accept-mismatch), including `tests/backend/m58_o2.c`.
  - Real-program `-O1` objects (Lua, SQLite, DOOM, QuickJS, zlib, One True AWK): **146/146** byte-identical (0 differ).
- **Real programs vs Clang `-O2`:** **34/34** workloads give the same results as Clang `-O2` for each individual flag (`m58-usedef`, `m58-speclicm`) and for combined default `-O2` (`m58-O2`).
- **Fuzzing (`--backend own-O2`):**
  - **YARPGen (1,000 seeds, 1..1000):** **1,000/1,000** agreement, 0 candidate failures.
  - **Csmith (1,000 seeds, 1..1000):** **909** agreement, **91** reference-compiler timeouts, **0** candidate timeouts, **0** wrong outputs, **0** crashes/ICEs.
- **Reproducible output:** repeated compilation of `quickjs.c` at `-O2` on the pre-fix M58 compiler (and on the `4d1da5d` baseline) produced two different objects that differ only in spill-slot offsets in `js_bigint_logic`. The cause was `natural_loops` in `src/backend/opt/licm.rs` and `src/backend/opt/ivsr.rs` collecting loops from a `std::collections::HashMap`, whose iteration order varies between runs; later stable sorts by loop size kept that order for equal-sized loops, so loop preheaders were appended in a varying order and slot colours were first assigned in a varying order. Both functions now sort the collected loops by header. After the fix, 185 benchmark objects compiled 5 times each at `-O2` (and twice each at `-O0` and `-O1`) were identical across repetitions.

## 3. Fresh Callgrind instruction counts (32 workloads)

Measured after the review fixes and the reproducibility fix. All **128** `.cg` profiles (baseline `own-O2`, `m58-usedef`, `m58-speclicm`, and combined `m58-O2` across all 32 workloads) were recorded freshly in `/workspace/m58/cg_impl_fresh` strictly after all binaries were built (verified `mtime(cg) > mtime(exe)` for 128/128 files, minimum margin 257.11 s).

### Overall totals and per-pass attribution

| Variant | 32-wl Total `Ir` | Delta vs `4d1da5d` | 32-wl Total Ratio | 32-wl Geomean | 31-wl Ratio / Geomean (excl. `csmith-20802273`) |
|---|---:|---:|---:|---:|---:|
| Clang `-O2` | 94,814,621,482 | — | 1.000x | 1.000x | 1.000x / 1.000x |
| Baseline `own-O2` (`4d1da5d`) | 104,708,618,625 | — | 1.104x (1.1044x) | 1.368x (1.3676x) | 1.101x (1.1015x) / 1.363x (1.3630x) |
| `m58-usedef` (`use_def_slots_o2`) | 104,196,996,871 | −511.6 M (−0.49%) | 1.099x (1.0990x) | 1.356x (1.3560x) | 1.096x (1.0961x) / 1.351x (1.3512x) |
| `m58-speclicm` (`spec_licm_o2`) | 104,505,655,748 | −203.0 M (−0.19%) | 1.102x (1.1022x) | 1.338x (1.3384x) | 1.099x (1.0993x) / 1.333x (1.3330x) |
| **`m58-O2` (combined default `-O2`)** | **103,995,871,087** | **−712.7 M (−0.68%)** | **1.097x (1.0968x)** | **1.327x (1.3265x)** | **1.094x (1.0939x) / 1.321x (1.3208x)** |

The combined result stays **below 1.10x Clang** in total instruction count. Two workloads regress: `lua:math` +60.1 M (+0.48%) and `lua:objects` +11.6 M (+0.38%); the Lua suite as a whole still improves.

### Per-suite breakdown (`m58-O2` vs baseline `4d1da5d`)

| Suite | Clang `-O2` | Baseline `own-O2` | `m58-O2` | Delta | Ratio vs Clang |
|---|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 64,678,240,359 | 67,275,045,478 | 67,015,157,192 | −259.9 M (−0.39%) | 1.040x → 1.036x |
| SQLite (1 workload) | 2,856,374,768 | 3,637,273,388 | 3,595,398,490 | −41.9 M (−1.15%) | 1.273x → 1.259x |
| DOOM (1 workload) | 19,458,802,668 | 22,174,971,247 | 22,061,373,455 | −113.6 M (−0.51%) | 1.140x → 1.134x |
| QuickJS (1 workload) | 3,572,836,262 | 4,899,281,884 | 4,826,216,034 | −73.1 M (−1.49%) | 1.371x → 1.351x |
| Random 20 (20 workloads) | 4,248,367,425 | 6,722,046,628 | 6,497,725,916 | −224.3 M (−3.34%) | 1.582x → 1.529x |
| **All 32 workloads** | **94,814,621,482** | **104,708,618,625** | **103,995,871,087** | **−712.7 M (−0.68%)** | **1.104x → 1.097x** |

Largest individual workload improvements: `lua:benchmarks` −222.2 M (−1.44%), `doom:freedoom2-demo1` −113.6 M (−0.51%), `qjs:mixed` −73.1 M (−1.49%), `rand:yarpgen-101` −54.7 M (−3.06%), `lua:tables` −49.2 M (−0.17%), `sqlite:bench` −41.9 M (−1.15%), `rand:yarpgen-174` −31.6 M (−15.89%), `lua:gc` −31.4 M (−1.07%). Regressions (> 0 instructions): `lua:math` +60.1 M (+0.48%), `lua:objects` +11.6 M (+0.38%).

## 4. Code size (`.text`, 7 targets)

Every target shrank under `m58-O2`, saving **64,334 bytes (−1.03%)** across all 7 targets:

| Target | Baseline `own-O2` | `m58-O2` | Delta |
|---|---:|---:|---:|
| Lua | 334,992 B | 333,600 B | −1,392 B (−0.42%) |
| SQLite | 2,033,723 B | 2,025,851 B | −7,872 B (−0.39%) |
| DOOM | 457,441 B | 451,713 B | −5,728 B (−1.25%) |
| QuickJS | 1,301,817 B | 1,293,721 B | −8,096 B (−0.62%) |
| zlib | 108,346 B | 107,191 B | −1,155 B (−1.07%) |
| One True AWK | 167,448 B | 166,296 B | −1,152 B (−0.69%) |
| Random 20 | 1,817,186 B | 1,778,247 B | −38,939 B (−2.14%) |
| **Total (7 targets)** | **6,220,953 B** | **6,156,619 B** | **−64,334 B (−1.03%)** |

(Individually: `m58-usedef` −78,648 B / −1.26%; `m58-speclicm` +8,629 B / +0.14%.)

## 5. Quiet wall-clock timing (CPU 7, 15 pooled rounds)

Measured on an idle box pinned to CPU 7 (`taskset -c 7`, three independent 5-round runs run one after another and pooled into 15 samples per workload; the harness timer steps in ~50 ms increments):

| Suite | Clang `-O2` | Baseline `own-O2` | `m58-O2` | Delta |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 4.888 s | 4.988 s (1.021x) | 4.838 s (0.990x) | −149.7 ms |
| SQLite | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.158x) | −0.2 ms |
| DOOM | 2.069 s | 2.220 s (1.073x) | 2.120 s (1.024x) | −99.7 ms |
| QuickJS | 0.315 s | 0.365 s (1.160x) | 0.365 s (1.160x) | 0.0 ms |
| Random 20 | 1.791 s | 1.791 s (1.000x) | 1.791 s (1.000x) | 0.0 ms |
| **Total (32 workloads)** | **9.377 s** | **9.729 s (1.037x)** | **9.479 s (1.011x)** | **−249.6 ms** |
| **Geometric mean** | **1.000x** | **1.022x** | **1.002x** | — |

All three individual 5-round runs also improved in total time (total 1.037x → 1.011x, 1.051x → 1.013x, and 1.042x → 1.026x). Because the timer steps in ~50 ms increments, differences of one or two ticks are not meaningful on their own; Callgrind is the steadier measure.
