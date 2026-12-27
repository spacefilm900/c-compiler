# Own back end profile: M59 — `periodic_fill_o2`, `cmov_o2` and `rip_global_o2` (`-O2` only)

- **Date:** 2026-12-27 (Europe/London)
- **Branch:** `backend-m59` (branched from `own-backend` at `9918225`, post-M58)
- **Scope:** three strictly `-O2`-only optimisations in hcc's own native back-end, each behind its own flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`):
  - `periodic_fill_o2` (`src/backend/opt/loop_idiom_o2.rs`, `src/backend/opt/loop_idiom.rs`, `src/backend/memops.rs`, `src/backend/call.rs`)
  - `cmov_o2` (`src/backend/opt/cmov.rs`, `src/backend/peephole.rs`, `src/backend/isel.rs`, `src/backend/emit.rs`)
  - `rip_global_o2` (`src/backend/emit.rs`)
- **Why these three:** after M58, the 20 randomly generated benchmark programs had a much larger instruction gap to Clang than the real programs (random 20: 1.529x Clang in total; 12 real-program workloads: about 1.08x). The investigation found three general causes: loops that fill arrays with a repeating constant pattern decided the value for every element; simple choices such as minimum and maximum used branches; and addresses of external global variables were loaded from the GOT, often repeatedly inside loops. The owner, Keith Haviland, approved combining all three on 2026-12-27.
- **Measurement notes:** this computer has no hardware PMU counters, so fresh Valgrind Callgrind instruction counts (`Ir`) are the primary steady metric. Quiet wall-clock runs are pinned to CPU 7 (`taskset -c 7`, three independent 5-round runs, pooled into 15 samples per workload); the wall-clock samples cluster in steps of about 50 ms, so differences of one step on a short workload are not meaningful.
- **Total vs average:** the *total* ratio is the sum of the 32 workloads divided by Clang's sum. The *average per workload* is the 32-workload geometric mean of the per-workload ratios. Both 32-workload and 31-workload (excluding `rand:csmith-20802273`) totals and geometric means are reported separately below.
- **Hard invariant:** `-O0` and `-O1` stay **100% byte-identical** to `9918225`. Every M59 pass is gated on its own `-O2`-only flag in `Passes` (`false` in `Passes::NONE` and `Passes::O1`).
- **Clean room:** written solely from our own profiles, assembly, and compiler source, N1570, the LLVM Language Reference, the System V AMD64 ABI / ELF psABI, the GNU `as` manual, the Intel SDM / AMD APM, and published compiler papers. No Clang, GCC, LLVM, or libc source was read, and the Intel optimisation manual was not used. Clang was used only as a black-box oracle and baseline.

## 1. What changed (strictly `-O2`-only)

1. **`periodic_fill_o2`** (`src/backend/opt/loop_idiom_o2.rs`):
   - Recognises counted loops that store a value which is a pure function of the induction variable modulo a power-of-two period (2, 4 or 8) and constants, for example `a[i] = (i & 1) ? B : A` or a four-way repeating pattern, including such stores selected by branches or `select`. The stored values are evaluated for each residue of the induction variable, and the repeating byte pattern is packed into two 64-bit halves.
   - Replaces the loop with an internal `llvm.hcc.memfill128` call, lowered in `src/backend/memops.rs` to a 64-byte-per-iteration SSE2 loop that loads the 16-byte pattern into `%xmm0` once and stores it with `movdqu`, with an exact element-sized tail. Volatile stores and loops whose stored value is not periodic are left alone.
2. **`cmov_o2`** (`src/backend/opt/cmov.rs`, `src/backend/peephole.rs`):
   - Multi-step boolean simplification runs early in the iterative pipeline (before dead-code removal) and removes redundant compare/extend/negate chains such as `icmp eq (zext i1 %c), 0`, `trunc (zext i1 %c)`, `xor i1 %c, 1`, and `icmp eq (sub a, b), 0`.
   - If-conversion runs late, after loop-idiom recognition, loop unrolling and the post-loop pipeline, so that it cannot hide fill loops from `periodic_fill_o2`. It turns side-effect-free, trap-free diamonds and triangles into `Op::Select`, which instruction selection lowers to x86-64 `cmov`. It never speculates loads, stores, calls, divisions, remainders, floating-point operations, atomics or volatile accesses.
   - Profitability limits, added after the first implementation made the geometric mean worse (1.327x → 1.512x with `cmov_o2` alone): only arms that compute nothing (no non-phi instructions) are converted, so the select form does no work that the branch form would have skipped; and a diamond or triangle whose merge would choose between two different constants is left as branches, because a `select` must materialise both constants.
   - The peephole pass fuses `setcc`/`testb`/`cmov` sequences produced by lowered selects, following flag-preserving copies of the `setcc` byte and dropping copies of the boolean that become dead.
3. **`rip_global_o2`** (`src/backend/emit.rs`):
   - At `-O2`, non-weak, non-TLS external data globals (and external aliases of such symbols) are addressed directly as `sym(%rip)` instead of loading the address from the GOT (`sym@GOTPCREL(%rip)`) first. hcc's own native back-end emits non-PIC x86-64 Linux code linked with `-no-pie`, where a PC-relative reference to a global defined in the program or in another object of the same link resolves directly. Weak, `extern_weak` and thread-local symbols keep their GOT or TLS access, because their address may be zero or must use TLS relocations. Later review changes limit this direct access to executable links and keep separately compiled objects linkable into shared libraries; see "Follow-up in the same milestone" and "Final version" below.

## 2. Correctness and invariants

- **Unit tests:** 776/776 `cargo test --lib` pass, including 4 new M59 tests: `m59_periodic_fill_lowers_alternating_u64_to_memfill128`, `m59_cmov_if_converts_min_max_and_respects_trapping_ops`, `m59_cmov_simplifies_multistep_boolean_chains`, and `m59_rip_global_o2_folds_external_data_and_keeps_weak_and_tls_safe`.
- **Back-end program tests:** 88/88 `cargo test --test backend_programs` pass, including the new header-free `tests/backend/m59_o2.c` and the assembly check `m59_o2_asm` (SSE2 `movdqu` in the alternating fill, `cmov` in the clamp, `g_ext(%rip)` and no `GOTPCREL` for the external global).
- **`cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`:** clean.
- **`-O0` and `-O1` byte-identity:**
  - `tools/own_identity.py` against baseline `9918225`: **747/747** corpus files byte-identical at both `-O0` and `-O1` (0 differ, 0 accept-mismatch), including `tests/backend/m59_o2.c`.
  - Real-program objects (Lua, SQLite, DOOM, QuickJS, zlib, One True AWK): **146/146** byte-identical at `-O0` and **146/146** at `-O1`.
- **Real programs vs Clang `-O2`:** **34/34** workloads give the same results as Clang `-O2` for each individual flag (`m59-periodic`, `m59-cmov`, `m59-rip`) and for combined default `-O2` (`m59-O2`).
- **Fuzzing (`--backend own-O2`):**
  - **YARPGen (1,000 seeds, 1..1000):** **1,000/1,000** agreement, 0 candidate failures.
  - **Csmith (1,000 seeds, 1..1000):** **909** agreement, **91** reference-compiler timeouts, **0** candidate timeouts, **0** wrong outputs, **0** crashes/ICEs.
- **Reproducible output:** 185 benchmark objects compiled 5 times each at `-O2` were identical across repetitions.

## 3. Fresh Callgrind instruction counts (32 workloads)

All **160** `.cg` profiles (baseline `own-O2`, `m59-periodic`, `m59-cmov`, `m59-rip` and combined `m59-O2` across all 32 workloads) were recorded freshly in `/workspace/m59/cg_final` strictly after all binaries were built (`mtime(cg) > mtime(exe)` for 160/160 files, minimum margin 112.8 s).

Lua instruction counts vary from run to run for the same binary (for example `lua:math` repeats differ by tens of millions of instructions, and Clang's Lua counts vary too). Three repeated runs of `lua:coroutines`, `lua:gc`, `lua:objects`, `lua:closures` and `lua:format` were used to check the Lua differences below.

### Overall totals and per-pass attribution

| Variant | 32-wl Total `Ir` | Delta vs `9918225` | 32-wl Total Ratio | 32-wl Geomean | 31-wl Ratio / Geomean (excl. `csmith-20802273`) |
|---|---:|---:|---:|---:|---:|
| Clang `-O2` | 94,814,621,482 | — | 1.000x | 1.000x | 1.000x / 1.000x |
| Baseline `own-O2` (`9918225`) | 103,919,648,167 | — | 1.096x (1.0960x) | 1.326x (1.3264x) | 1.093x (1.0931x) / 1.321x (1.3207x) |
| `m59-periodic` (`periodic_fill_o2`) | 103,358,690,567 | −561.0 M (−0.54%) | 1.090x (1.0901x) | 1.244x (1.2441x) | 1.087x (1.0871x) / 1.236x (1.2362x) |
| `m59-cmov` (`cmov_o2`) | 103,929,968,492 | +10.3 M (+0.01%) | 1.096x (1.0961x) | 1.327x (1.3270x) | 1.093x (1.0932x) / 1.321x (1.3213x) |
| `m59-rip` (`rip_global_o2`) | 103,209,695,561 | −710.0 M (−0.68%) | 1.089x (1.0885x) | 1.312x (1.3118x) | 1.086x (1.0856x) / 1.306x (1.3057x) |
| **`m59-O2` (combined default `-O2`)** | **102,674,927,702** | **−1,244.7 M (−1.20%)** | **1.083x (1.0829x)** | **1.228x (1.2284x)** | **1.080x (1.0799x) / 1.220x (1.2201x)** |

`cmov_o2` on its own is now roughly neutral (+0.01% total, geometric mean 1.326x → 1.327x), compared with the first implementation, which raised the geometric mean to 1.512x. `periodic_fill_o2` gives most of the geometric-mean improvement, and `rip_global_o2` gives most of the total saving, mainly from DOOM.

### Per-suite breakdown (`m59-O2` vs baseline `9918225`)

| Suite | Clang `-O2` | Baseline `own-O2` | `m59-O2` | Delta | Ratio vs Clang |
|---|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 64,678,240,359 | 66,938,934,292 | 66,912,237,170 | −26.7 M (−0.04%) | 1.035x → 1.035x |
| SQLite (1 workload) | 2,856,374,768 | 3,595,398,449 | 3,601,216,214 | +5.8 M (+0.16%) | 1.259x → 1.261x |
| DOOM (1 workload) | 19,458,802,668 | 22,061,373,403 | 21,500,012,448 | −561.4 M (−2.54%) | 1.134x → 1.105x |
| QuickJS (1 workload) | 3,572,836,262 | 4,826,216,007 | 4,830,460,909 | +4.2 M (+0.09%) | 1.351x → 1.352x |
| Random 20 (20 workloads) | 4,248,367,425 | 6,497,726,016 | 5,831,000,961 | −666.7 M (−10.26%) | 1.529x → 1.373x |
| **All 32 workloads** | **94,814,621,482** | **103,919,648,167** | **102,674,927,702** | **−1,244.7 M (−1.20%)** | **1.096x → 1.083x** |

Largest individual workload improvements: `rand:yarpgen-101` −215.7 M (−12.43%), `doom:freedoom2-demo1` −561.4 M (−2.54%), `rand:yarpgen-40` −83.6 M (−14.10%), `lua:tables` −46.2 M (−0.16%), `rand:yarpgen-224` −40.8 M (−12.60%), `rand:yarpgen-103` −40.9 M (−13.95%), `rand:yarpgen-91` −37.5 M (−24.14%).

Small instruction-count increases: `sqlite:bench` +5.8 M (+0.16%, from `cmov_o2`), `qjs:mixed` +4.2 M (+0.09%, from `cmov_o2`), `lua:gc` +17.0 M (+0.58%) in the suite run, `lua:objects` +6.0 M (+0.20%), `lua:format` +2.1 M (+0.16%), `lua:closures` +1.0 M (+0.07%). In the three repeated runs, the `lua:gc` median for `m59-O2` equals the baseline median, and `lua:objects` and `lua:format` medians are within 0.2% of baseline, so the Lua differences are within Lua's run-to-run variation. SQLite and QuickJS increases are small and below 0.2%.

## 4. Code size (`.text`, 7 targets)

Across all 7 targets, `m59-O2` saves **97,855 bytes (−1.59%)**:

| Target | Baseline `own-O2` | `m59-O2` | Delta |
|---|---:|---:|---:|
| Lua | 333,600 B | 333,478 B | −122 B (−0.04%) |
| SQLite | 2,025,851 B | 2,027,387 B | +1,536 B (+0.08%) |
| DOOM | 451,713 B | 434,201 B | −17,512 B (−3.88%) |
| QuickJS | 1,293,721 B | 1,292,557 B | −1,164 B (−0.09%) |
| zlib | 107,191 B | 107,111 B | −80 B (−0.07%) |
| One True AWK | 166,296 B | 159,949 B | −6,347 B (−3.82%) |
| Random 20 | 1,778,247 B | 1,704,081 B | −74,166 B (−4.17%) |
| **Total (7 targets)** | **6,156,619 B** | **6,058,764 B** | **−97,855 B (−1.59%)** |

Individually: `m59-periodic` −10,016 B (−0.16%), `m59-cmov` −13,585 B (−0.22%), `m59-rip` −73,750 B (−1.20%). SQLite grows by 1,536 bytes (+0.08%), from `cmov_o2` (+2,736 B on its own, partly offset by `rip_global_o2`).

## 5. Quiet wall-clock timing (CPU 7, 15 pooled rounds)

Measured on an idle box pinned to CPU 7 (three independent 5-round runs, pooled into 15 samples per workload; samples cluster in steps of about 50 ms). Times are the medians of the 15 pooled samples.

| Suite | Clang `-O2` | Baseline `own-O2` | `m59-O2` | `m59-O2` vs baseline |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 4.889 s | 4.939 s (1.010x) | 4.888 s (1.000x) | −51 ms |
| SQLite | 0.315 s | 0.364 s (1.158x) | 0.365 s (1.159x) | +0.3 ms |
| DOOM | 2.069 s | 2.169 s (1.048x) | 2.219 s (1.073x) | +50 ms (+2.3%) |
| QuickJS | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | −0.1 ms |
| Random 20 | 1.659 s | 1.840 s (1.109x) | 1.690 s (1.019x) | −150 ms (−8.1%) |
| **Total (32 workloads)** | **9.246 s** | **9.678 s (1.047x)** | **9.528 s (1.030x)** | **−150 ms (−1.55%)** |
| **Geometric mean** | **1.000x** | **1.089x** | **1.051x** | — |

Each of the three individual 5-round runs improved in total time: 9.423 s → 9.391 s (1.027x → 1.023x), 9.726 s → 9.679 s (1.041x → 1.036x), and 9.683 s → 9.630 s (1.021x → 1.016x). The random programs account for the gain.

### DOOM timing regression

DOOM was slower with `m59-O2` in all three runs (medians 2.168 s → 2.219 s, 2.169 s → 2.220 s, 2.170 s → 2.219 s), although its instruction count fell by 2.54%. A separate quiet run of the DOOM timedemo alone, 9 interleaved rounds on CPU 7 across all variants, confirms that the difference is real and not noise:

| Variant | Median | Samples (sorted) |
|---|---:|---|
| Clang `-O2` | 2.119 s | 2.068 2.069 2.069 2.119 2.119 2.120 2.170 2.170 2.469 |
| Baseline `own-O2` | 2.170 s | 2.119 2.119 2.168 2.170 2.170 2.170 2.170 2.170 2.218 |
| `m59-periodic` | 2.170 s | 2.120 2.169 2.170 2.170 2.170 2.170 2.170 2.170 2.219 |
| `m59-cmov` | 2.169 s | 2.118 2.120 2.120 2.169 2.169 2.169 2.170 2.170 2.220 |
| `m59-rip` | 2.270 s | 2.191 2.269 2.269 2.269 2.270 2.318 2.319 2.320 2.471 |
| `m59-O2` | 2.219 s | 2.218 2.218 2.218 2.219 2.219 2.220 2.270 2.270 2.370 |

The slowdown follows `rip_global_o2`: `m59-periodic` and `m59-cmov` match the baseline, while `m59-rip` is about 100 ms (+4.6%) slower and combined `m59-O2` about 50 ms (+2.3%) slower.

The likely cause is in `cmap_to_fb`, which executes about 66% of DOOM's instructions. It converts the 320×200 paletted screen to a 640×400, 32-bit framebuffer (scaling factor 2). In the baseline, the address of the global `fb_scaling` is held in `%r15`, and the inner scaling loop tests its counter with `cmp (%r15), %r9d` (3 bytes). With `rip_global_o2`, that test becomes `cmp fb_scaling(%rip), %r9d` (8 bytes), and the same happens in the other compares against `fb_scaling`. The number of instructions in `cmap_to_fb` is almost unchanged (14,557.3 M → 14,554.0 M), but each compare is 5 bytes longer, in the hottest loop of the program. Without hardware counters this explanation cannot be confirmed with cycle or cache measurements; it is the main code change in that loop. The combined build is faster than `m59-rip` alone, which suggests that the other two passes change code layout or nearby functions (`R_RenderSegLoop` differs between `m59-rip` and `m59-O2`).

This is a real but limited regression: DOOM executes 2.54% fewer instructions and its `.text` is 3.88% smaller, while it takes about 2.3% longer, and the 32-workload total time still improves.

### Follow-up in the same milestone

Later changes are part of this pull request.

1. **Shared libraries.** Direct `sym(%rip)` access to a global with external linkage produces `R_X86_64_PC32`, which the linker rejects when a separately compiled object is linked with `-shared`. `-c` and `-S` therefore keep GOT access for external data, including external definitions in the same file. Internal and private definitions stay `%rip`-relative. When `hcc --backend=own -O2 --link` builds an executable, external non-weak non-TLS data may still be addressed directly, unless the link line asks for something that is not a plain executable. The driver scans the link line, including options passed with `-Wl,`, and keeps external data on the GOT for a shared library (`-shared`, `--shared`, `-Bshareable`, `-dynamiclib`), a relocatable link (`-r`, `-relocatable`, `--relocatable`, `-Ur`), a link that disables copy relocations (`-z nocopyreloc`; GNU ld ignores `-z copyreloc`, so a later `-z copyreloc` does not undo it), or a linker response file (`-Wl,@file`), whose contents may select one of these modes. `-l` and `-L` values are not treated as options. `tests/backend_programs.rs` checks that an `-O2` object that reads an external global links with `cc -shared` (`m59_o2_object_links_shared`; the relocation inspection is skipped when `objdump` is not installed, while the link check still runs), that `--link` with `-Wl,-shared`, `-Wl,--shared` and `-Wl,-Bshareable` links (`m59_o2_link_shared_spellings`), and that `-Wl,-z,nocopyreloc` links against a shared library both as a PIE and with `-Wl,-no-pie` (`m59_o2_link_nocopyreloc`). `m59_o2_link_shared_response_file` checks a shared-library request passed through `-Wl,@shared.rsp`.
2. **Register-held global addresses in loops.** At `-O2`, the address of a global that `rip_global_o2` would address directly is still hoisted out of a loop when it is used inside the loop. Later folding is refused when that would replace the hoisted address with `sym(%rip)` at uses outside the defining block, if there are several such uses or a use is in a deeper loop. The assembly peephole likewise keeps `leaq sym(%rip), %r` when a use it would rewrite is in a loop that does not contain the `leaq`. This is a general rule, not specific to one program. On the benchmark harness, programs are compiled with `-c`, so external globals stay on the GOT and this rule mainly matters for executable links.
3. **Review fixes that keep `-O0` unchanged and keep call arguments.** Setting the executable-link flag had made the `-O0` pass set differ from `Passes::NONE`, and `opt::run` then skipped the `-O0` always-inline step for `--link` builds. The flag is now set only when `rip_global_o2` is enabled, and `opt::run` ignores it when deciding whether no pass is selected. `m59_o0_link_keeps_always_inline` checks that a `-O0` and a `-O1` `--link` executable equals the corresponding `-c` object linked by `cc`. Separately, the `setcc`/`cmov` fusion treated a caller-saved register as dead at a `call`, even when the register was an integer argument register or was named by an indirect call. It now keeps such registers live, so a boolean passed to a call is not removed.

## 6. Final version

The benchmark builds are `-c` objects linked by `cc -no-pie`, so they keep GOT access for external data. The measurements in this section are for the final compiler, including the review fixes. This computer has no hardware PMU counters.

### Fresh Callgrind instruction counts (32 workloads)

| Suite | Clang `-O2` | Baseline `own-O2` (`9918225`) | Final `m59-O2` | Delta | Ratio vs Clang |
|---|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 64,678,240,359 | 66,938,934,292 | 66,958,238,078 | +19.3 M (+0.03%) | 1.035x → 1.035x |
| SQLite (1 workload) | 2,856,374,768 | 3,595,398,449 | 3,601,218,279 | +5.8 M (+0.16%) | 1.259x → 1.261x |
| DOOM (1 workload) | 19,458,802,668 | 22,061,373,403 | 22,092,038,316 | +30.7 M (+0.14%) | 1.134x → 1.135x |
| QuickJS (1 workload) | 3,572,836,262 | 4,826,216,007 | 4,830,465,060 | +4.2 M (+0.09%) | 1.351x → 1.352x |
| Random 20 (20 workloads) | 4,248,367,425 | 6,497,726,016 | 5,942,547,763 | −555.2 M (−8.54%) | 1.529x → 1.399x |
| **All 32 workloads** | **94,814,621,482** | **103,919,648,167** | **103,424,507,496** | **−495.1 M (−0.48%)** | **1.096x → 1.091x** |

Total ratio: 1.096x → 1.091x Clang (1.0960x → 1.0908x). Geometric mean of the 32 per-workload ratios: 1.326x → 1.244x (1.3264x → 1.2437x). Excluding `rand:csmith-20802273`, the total ratio is 1.093x → 1.088x and the geometric mean is 1.321x → 1.236x. The gain is mostly in the random programs and in the geometric mean, which `periodic_fill_o2` improves. Because the benchmark objects are compiled with `-c`, the earlier direct access to external globals is not used here, and DOOM's instruction count is within 0.14% of the baseline.

Small instruction-count increases remain: SQLite +0.16%, DOOM +0.14%, QuickJS +0.09%, and Lua +0.03% (within Lua's run-to-run variation). `rand:yarpgen-22` increases by 0.7 M (+0.50%).

### Quiet wall-clock timing (CPU 7, 10 pooled rounds)

Two independent 5-round runs, interleaved across Clang `-O2`, the baseline, the first combined `m59-O2` and the final compiler, pooled into 10 samples per workload. Times are medians of the pooled samples. Samples cluster in steps of about 50 ms.

| Suite | Clang `-O2` | Baseline `own-O2` | Final `m59-O2` | Final vs baseline |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 4.936 s | 4.911 s (0.995x) | 4.811 s (0.975x) | −100 ms |
| SQLite | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | 0 ms |
| DOOM | 2.118 s | 2.168 s (1.023x) | 2.119 s (1.001x) | −49 ms (−2.2%) |
| QuickJS | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | 0 ms |
| Random 20 | 1.632 s | 1.723 s (1.056x) | 1.689 s (1.035x) | −34 ms (−2.0%) |
| **Total (32 workloads)** | **9.316 s** | **9.532 s (1.023x)** | **9.349 s (1.004x)** | **−183 ms (−1.9%)** |
| **Geometric mean** | **1.000x** | **1.052x** | **1.034x** | — |

In each separate run the final total was lower than the baseline: 9.541 s → 9.341 s and 9.473 s → 9.325 s. DOOM was 2.168 s → 2.119 s and 2.168 s → 2.120 s, while the first combined `m59-O2` was 2.220 s in both runs, so the earlier DOOM slowdown is gone. The Lua difference is mostly `lua:objects` and `lua:benchmarks`, where medians fall on different sides of a 50 ms step; it is not a reliable speed-up. `rand:yarpgen-22` has a median of 0.064 s for the final compiler and 0.048 s for the baseline, but its samples split between about 32 ms and about 64 ms for every variant (final: 4 samples near 32 ms and 6 near 64 ms; baseline: 5 and 5), so this is timer-step noise.

### Code size (`.text` of the linked `-c` builds, 7 targets)

| Target | Baseline `own-O2` | Final `m59-O2` | Delta |
|---|---:|---:|---:|
| Lua | 297,971 B | 298,133 B | +162 B (+0.05%) |
| SQLite | 1,880,542 B | 1,883,438 B | +2,896 B (+0.15%) |
| DOOM | 346,526 B | 346,718 B | +192 B (+0.06%) |
| QuickJS | 1,176,174 B | 1,175,102 B | −1,072 B (−0.09%) |
| zlib | 69,526 B | 69,462 B | −64 B (−0.09%) |
| One True AWK | 130,013 B | 129,501 B | −512 B (−0.39%) |
| Random 20 | 1,762,668 B | 1,737,735 B | −24,933 B (−1.41%) |
| **Total (7 targets)** | **5,663,420 B** | **5,640,089 B** | **−23,331 B (−0.41%)** |

These sizes are the `.text` section of the linked programs. Section 4 reports the `text` column of `size`, which also counts other read-only code sections, so the two tables use different totals.

### Correctness of the final compiler

- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are clean. 778/778 unit tests and 92/92 back-end program tests pass.
- `-O0` and `-O1` assembly is byte-identical to `9918225` for 747/747 corpus files at each level. Real-program objects are byte-identical for 146/146 at `-O0` and 146/146 at `-O1`.
- Executables built directly with `--link` are byte-identical to `9918225` for 453/453 test programs that link at `-O0` and 453/453 at `-O1`. Before the review fix, the committed `4cfc653` differed on one `-O0` `--link` executable.
- 34/34 workloads give the same results as Clang `-O2`.
- YARPGen, 1,000 seeds: 1,000/1,000 agreement, 0 candidate failures.
- Csmith, 1,000 seeds: 909 agreement, 91 reference-compiler timeouts, 0 candidate failures.
- `-O2` output is reproducible: 185 benchmark objects compiled 5 times each were identical across repetitions.

## 7. Summary

Sections 3 to 5 describe the first combined `-O2`, before separately compiled objects kept GOT access for external data. The final version is section 6.

| Measure | Baseline `own-O2` (`9918225`) | Final `m59-O2` |
|---|---:|---:|
| Instructions, 32-wl total | 1.096x Clang | 1.091x Clang |
| Instructions, 32-wl geometric mean | 1.326x Clang | 1.244x Clang |
| Instructions, random 20 total | 1.529x Clang | 1.399x Clang |
| Wall-clock, 32-wl total (10 pooled rounds) | 1.023x Clang | 1.004x Clang |
| Wall-clock, 32-wl geometric mean | 1.052x Clang | 1.034x Clang |
| `.text`, 7 targets (linked programs) | 5,663,420 B | 5,640,089 B (−0.41%) |

Remaining regressions are small: instruction counts on SQLite (+0.16%), DOOM (+0.14%) and QuickJS (+0.09%), and `.text` on SQLite (+0.15%), Lua (+0.05%) and DOOM (+0.06%). The earlier DOOM wall-clock regression is gone.
