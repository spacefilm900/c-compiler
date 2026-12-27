# Back-end profile: M60 (`-O2` separate-file GOT global-variable access)

*Date: 2026-12-27. Base: M59 (`12b9998`, merged into `own-backend` as `6a62766`). Branch: `backend-m60`.*

## 1. Scope and design

M59 kept GOT-based addressing (`movq sym@GOTPCREL(%rip), %reg`) for external data symbols in separately compiled `-O2` objects (`-c` and `-S`) so they remain compatible with `-shared` libraries and `-Wl,-z,nocopyreloc`. In separately compiled multi-file programs, each access to an external global still emitted a fresh GOT load even when the same symbol was read or written multiple times in a basic block (for example `g = g + x`) or across dominated blocks, and read-modify-write / ALU / compare / load-extend patterns could not fold the GOT address.

M60 adds a single strictly `-O2`-only optimisation, `got_addr_o2` (`false` in `Passes::NONE` and `Passes::O1`), with three coordinated pieces in `src/backend/`:

1. **Dominator-tree GOT-address CSE (`src/backend/opt/got_addr.rs`)**: for non-local, non-TLS symbols with 32-bit signed offsets used at least twice in a dominated region, materialises `Op::PtrOff { base: Val::Sym(name, 0), offset: 0 }` once at the first dominating use (strictly non-speculative) and rewrites dominated uses to reuse that virtual register (directly for offset 0, or via a local `Op::PtrOff { base: Val::Reg(r), offset }` folded into `off(%reg)`). Because `regalloc_o2` classifies `Op::PtrOff { base: Val::Sym(..), .. }` as `RematKind::Sym`, a materialised address that does not win a register is never spilled to the stack; it is rematerialised at its uses.
2. **Instruction-selection GOT folding (`src/backend/direct.rs`)**: loads zero-offset GOT addresses into scratch `%r11` (`movq sym@GOTPCREL(%rip), %r11`) and folds `(%r11)` into read-modify-write, ALU, compare, and load-extend patterns without clobbering the destination register.
3. **Peephole redundant GOT-load elimination (`src/backend/peephole.rs`)**: `drop_redundant_got_loads` tracks registers holding `sym@GOTPCREL(%rip)` within a basic block (respecting labels, calls, implicit-register ops, inline assembly `#APP`..`#NO_APP`, and volatile regions `#VOLATILE`..`#NO_VOLATILE`), drops duplicate loads into the same register, and substitutes an already-loaded register into an immediately following memory operand when the redundant destination register is purely overwritten or dead.

Every separately compiled `-O2` object still emits `@GOTPCREL(%rip)` for external data symbols, preserving full `-shared` library and `-Wl,-z,nocopyreloc` compatibility.

## 2. Method

- **Instruction counts**: Valgrind Callgrind (`--cache-sim=no`) across all 32 workloads (Lua 9, SQLite 1, DOOM 1, QuickJS 1, random 20 — 19 YARPGen + 1 Csmith). Every Callgrind output file was verified newer than its binary (`min_mtime_margin = 696.7 s`). This computer has no hardware PMU counters.
- **Wall-clock time**: `taskset -c 7`, 2 runs of 5 interleaved rounds pooled (10 samples per workload per compiler), taking per-workload medians and summing per suite. Wall-clock measurements on this VM exhibit ~50 ms timer quantization.
- **Code size**: `.text` section size from `size -A` across all 7 linked targets (Lua, SQLite, DOOM, QuickJS, zlib, awk, and the 20 random programs combined).
- **Correctness**: byte-identity checks at `-O0` and `-O1` against M59 (`12b9998`), 34-workload differential testing against Clang `-O2`, 1,000-seed YARPGen and 1,000-seed Csmith campaigns at `--backend=own -O2`, 5x compilation determinism across all 185 benchmark objects, and shared-library (`cc -shared`) + `-pie -Wl,-z,nocopyreloc` link/run tests.

## 3. Instruction counts (Callgrind, 32 workloads)

| Suite | Clang `-O2` | M58 `own-O2` | M59 `own-O2` (`12b9998`) | M60 `own-O2` | M60 vs M59 | M60 vs Clang |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9) | 64,678,240,359 | 66,938,934,292 | 66,958,238,078 | 66,919,196,763 | −0.058% | 1.035x |
| SQLite (1) | 2,856,374,768 | 3,595,398,449 | 3,601,218,279 | 3,601,218,279 | +0.000% | 1.261x |
| DOOM (1) | 19,458,802,668 | 22,061,373,403 | 22,092,038,316 | 21,977,017,630 | −0.521% | 1.129x |
| QuickJS (1) | 3,572,836,262 | 4,826,216,007 | 4,830,465,060 | 4,830,465,060 | +0.000% | 1.352x |
| Random 20 | 4,248,367,425 | 6,497,726,016 | 5,942,547,763 | 5,906,243,198 | −0.611% | 1.390x |
| **Total (32 wl)** | **94,814,621,482** | **103,919,648,167** | **103,424,507,496** | **103,234,140,930** | **−0.184%** | **1.089x** |
| **Geometric mean (32 wl)** | **1.000x** | **1.326x** | **1.244x** | **1.239x** | **−0.38%** | **1.239x** |

- Total instructions drop by **190.4 M (−0.184%)** vs M59: total ratio to Clang improves from **1.091x** to **1.089x** (`1.088800x`), and the 32-workload geometric mean improves from **1.244x** to **1.239x** (`1.239300x`).
- Biggest wins: `rand:yarpgen-174` (−4.16%), `rand:yarpgen-22` (−1.48%), `rand:yarpgen-101` (−1.26%), `rand:yarpgen-163` (−1.13%), `rand:yarpgen-103` (−0.91%), `rand:yarpgen-167` (−0.82%), `lua:objects` (−0.72%), and `doom:freedoom2-demo1` (−0.52%, −115.0 M instructions).
- Individual workload regressions (3 non-trivial, all in Lua; Lua as a suite improves −0.058%): `lua:coroutines` (+1.57%), `lua:format` (+0.16%), `lua:strings` (+0.02%). `rand:yarpgen-91` is +2 instructions (+0.000%). No suite regresses.

## 4. Code size (`.text` of linked programs, 7 targets)

| Target | Clang `-O2` | M59 `own-O2` (`12b9998`) | M60 `own-O2` | M60 vs M59 |
|---|---:|---:|---:|---:|
| Lua | 191,684 B | 298,133 B | 297,960 B | −173 B (−0.06%) |
| SQLite | 1,467,614 B | 1,883,438 B | 1,883,086 B | −352 B (−0.02%) |
| DOOM | 248,574 B | 346,718 B | 339,790 B | −6,928 B (−2.00%) |
| QuickJS | 824,270 B | 1,175,102 B | 1,175,022 B | −80 B (−0.01%) |
| zlib | 55,948 B | 69,462 B | 69,462 B | 0 B (+0.00%) |
| awk | 89,480 B | 129,501 B | 126,701 B | −2,800 B (−2.16%) |
| Random 20 | 2,379,557 B | 1,737,735 B | 1,727,599 B | −10,136 B (−0.58%) |
| **Total (7 targets)** | **5,257,127 B** | **5,640,089 B** | **5,619,620 B** | **−20,469 B (−0.36%)** |

Every target shrinks or stays unchanged.

## 5. Wall-clock time (CPU 7, 10 pooled rounds)

| Suite | Clang `-O2` | M59 `own-O2` (`12b9998`) | M60 `own-O2` | M60 vs Clang |
|---|---:|---:|---:|---:|
| Lua (9) | 4.886 s | 4.861 s (0.995x) | 4.986 s (1.020x) | 1.020x |
| SQLite (1) | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | 1.159x |
| DOOM (1) | 2.118 s | 2.119 s (1.000x) | 2.118 s (1.000x) | 1.000x |
| QuickJS (1) | 0.315 s | 0.365 s (1.159x) | 0.365 s (1.159x) | 1.159x |
| Random 20 | 1.739 s | 1.788 s (1.029x) | 1.788 s (1.029x) | 1.029x |
| **Total (32 wl)** | **9.371 s** | **9.497 s (1.013x)** | **9.622 s (1.027x)** | **1.027x** |
| **Geometric mean (32 wl)** | **1.000x** | **1.025x** | **1.032x** | **1.032x** |

Note: Python's `subprocess.run(..., timeout=300)` polls child exit in 50 ms steps, which quantized the pooled 10-round table above. To separate real timing changes from polling quantization, Lua (all 9 workloads) and DOOM were remeasured on an otherwise idle machine (CPU 7) using `os.wait4` + `time.perf_counter()` (sub-millisecond resolution, no timeout polling), alternating M59 and M60 (flipping order each rep) over 15 repetitions after 1 warmup each:

| Workload | M59 wall median (IQR) | M60 wall median (IQR) | Paired wall diff median | Paired CPU diff mean ± stdev |
|---|---:|---:|---:|---:|
| `lua:benchmarks` | 1.0616 s (51.4 ms) | 1.1016 s (52.5 ms) | +45.9 ms | +42.2 ± 49.0 ms |
| `lua:closures` | 0.2511 s (67.5 ms) | 0.2353 s (34.7 ms) | −8.6 ms | −17.7 ± 24.6 ms |
| `lua:coroutines` | 0.0896 s (3.6 ms) | 0.0909 s (5.0 ms) | −0.1 ms | −1.3 ± 5.6 ms |
| `lua:format` | 0.1169 s (5.9 ms) | 0.1175 s (6.5 ms) | +0.4 ms | +0.9 ± 4.5 ms |
| `lua:gc` | 0.2462 s (47.5 ms) | 0.2473 s (100.9 ms) | +0.6 ms | +26.2 ± 84.5 ms |
| `lua:math` | 1.0441 s (39.1 ms) | 1.0682 s (17.5 ms) | +20.1 ms | +17.2 ± 20.1 ms |
| `lua:objects` | 0.2287 s (15.7 ms) | 0.2323 s (17.1 ms) | +0.2 ms | +0.8 ± 16.5 ms |
| `lua:strings` | 0.0625 s (0.2 ms) | 0.0609 s (0.6 ms) | −1.6 ms | −1.5 ± 1.1 ms |
| `lua:tables` | 1.6626 s (11.2 ms) | 1.6687 s (12.4 ms) | +9.6 ms | +4.7 ± 10.9 ms |
| **Lua total (9)** | **4.7632 s** | **4.8227 s** | **+59.4 ms (+1.25%)** | **CPU +61.8 ms (+1.30%)** |
| `doom:freedoom2-demo1` | 2.0958 s (10.5 ms) | 2.0967 s (13.8 ms) | +2.2 ms | −1.5 ± 24.4 ms |

**The Lua wall-clock increase is real, and it is a link-layout effect, not extra instructions and not timer noise.** `lua:benchmarks` was slower in 14 of 15 paired repetitions, `lua:math` in 12 of 15, and `lua:tables` in 12 of 15. Comparing every compiled Lua `.o` by SHA-256 shows that the hot VM, table, math, GC and runtime objects (`lvm.o`, `ltable.o`, `lmathlib.o`, `lgc.o`, `ldo.o`, `lcorolib.o`, `lstrlib.o`, `ltablib.o`) are byte-identical between M59 and M60. Six other objects changed (`lauxlib.o`, `lbaselib.o`, `ldblib.o`, `liolib.o`, `llex.o`, `lua.o`). `llex.o`, which is linked before `ltable.o` and `lvm.o`, lost 16 bytes of `.text`. That moved the unchanged `luaH_get` from `0x42b8d0` to `0x42b8c0` and the unchanged `luaV_execute` from `0x4303f0` to `0x4303e0`. `luaV_execute` is 48 mod 64 in the M59 executable and 32 mod 64 in the M60 executable.

Two relinks confirm the cause. Linking the M60 objects but substituting the M59 `llex.o` restores both addresses. Inserting a 16-byte NOP pad immediately after the M60 `llex.o` does the same. On CPU 7, with `os.wait4` and `time.perf_counter()`, 12 rotated repetitions gave these CPU-time medians:

| Workload | M59 | M60 | M60 objects + M59 `llex.o` | M60 objects + 16-byte pad after `llex.o` |
|---|---:|---:|---:|---:|
| `lua:benchmarks` | 1027.6 ms | 1062.4 ms (+34.8 ms) | 1029.0 ms (+1.4 ms) | 1033.0 ms (+5.4 ms) |
| `lua:math` | 1030.1 ms | 1055.2 ms (+25.1 ms) | 1033.3 ms (+3.2 ms) | 1032.2 ms (+2.1 ms) |
| `lua:strings` | 62.7 ms | 60.8 ms (−1.9 ms) | 62.0 ms (−0.7 ms) | 61.6 ms (−1.1 ms) |
| `lua:closures` | 150.6 ms | 151.0 ms (+0.3 ms) | 149.6 ms (−1.0 ms) | 151.0 ms (+0.4 ms) |

Restoring the M59 placement restores the M59 time, so the slower Lua runs execute the same hot machine code at a different address. Functions are emitted with `.p2align 4`, so a 16-byte shift changes placement within a 64-byte cache line. Changing that alignment for every function would be a separate layout change affecting every program, and aligning to 32 bytes would not restore the M59 placement (`luaV_execute` is 16 mod 32 in M59 and 0 mod 32 in M60). No compiler change was made for this layout effect. DOOM is tied: paired wall median +2.2 ms, paired CPU mean −1.5 ± 24.4 ms.

## 6. Correctness and verification

- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` are clean.
- 781/781 unit tests and 95/95 back-end program tests pass (including new `m60_o2`, `m60_o2_got_shared_and_nocopyreloc`, codegen, and peephole tests).
- `-O0` and `-O1` output is 100% byte-identical to M59 (`12b9998`): 745/745 corpus files at `-O0` and `-O1`, 146/146 real-program objects at `-O0` and `-O1`, and 503/503 executables built directly with `--link` at `-O0` and `-O1`.
- 34/34 benchmark workloads give the same results as Clang `-O2`.
- YARPGen, 1,000 seeds (`--backend=own -O2`): 1,000/1,000 agreement, 0 candidate failures.
- Csmith, 1,000 seeds (`--backend=own -O2`): 909 agreement, 91 reference-compiler timeouts, 0 candidate failures.
- `-O2` output is reproducible: 185/185 benchmark objects compiled 5 times each are byte-identical across repetitions.
