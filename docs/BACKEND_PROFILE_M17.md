# M17 profile: own -O1 at M16 against LLVM -O0 / -O2 (6 December 2026)

This is the fresh profile milestone M17 of [BACKEND_DESIGN.md](BACKEND_DESIGN.md), taken after M16 was merged. It repeats the profile that led to M14–M16 (hcc `5a024c4`, M13; its numbers are the "was" figures below), times the own back end's compile passes for M18, and recommended a re-rank of the later speed steps, which the owner approved on 2026-12-06 (new M19, then M20–M23 in execution order). No compiler output changes in this milestone.

- Compiler under test: `own-backend` at `65b4049` (M16 merged, plan PR #107), built fresh, `CC_UNDER_TEST` pinned to that binary. The LLVM columns are hcc's own LLVM IR compiled by Clang 19.1.7 at `-O0` / `-O2`, so only the back end differs. Programs: Lua (9 harness scripts), SQLite (`tools/own_big_bench_sqlite.sql`), DOOM (freedoom2 `demo1`), QuickJS (`tools/prof/qjs_work.js`), zlib (`tools/prof/zbench.c`) and one-true-awk (`tools/prof/awk_work.awk` over the M14 input file, 60,000 lines, sha256 `2ea01951f9fac903…`, reused so counts stay comparable).
- Method: the box has no hardware counters, so instruction counts come from valgrind callgrind (exact, deterministic, one run per workload and variant); wall times come from `tools/own_big_bench.py` (5 interleaved runs, medians) for Lua, SQLite and DOOM and from `tools/prof/time_small.py` (5 runs, one pinned CPU, medians) for zlib, QuickJS and awk. The scripts are in `tools/prof/` (README there) and the new ones have tests (`tools/prof/test_prof_tools.py`).
- Caveat on wall times: the benchmark started with a 1-minute load of 4.7 left over from the callgrind runs and warned about it. Its Lua, SQLite and DOOM ratios agree with the quiet M16 run (`docs/BACKEND_PERF.md`) to within about 3%, so they are usable, but the compile-time rows of that run are not the best Lua figure; a separate quiet interleaved run is in section 7.

## 1. Summary

1. **Speed against LLVM.** Own `-O1` now executes 1.8–3.4x the instructions of LLVM `-O2` (was 3.3–8.4x) and takes 1.3–4.4x its time (was 1.6–5.7x). Against LLVM `-O0` it is faster on Lua (0.77x), SQLite (0.95x), DOOM (0.89x) and awk (0.83x), but **not on zlib (1.68x) or QuickJS (1.17x)**. The earlier statement that every benchmark beats LLVM `-O0` covers only the 11 `own_big_bench` workloads (Lua, SQLite, DOOM). zlib and QuickJS spend 0.18 and 0.11 ns per instruction against 0.09 and 0.10 for LLVM `-O0`, so instruction counts understate how far behind they are.
2. **What is left.** The scratch-register shuffling (27–43% of instructions at M13), `switch` compare chains, constants-in-registers and small `memmove` calls are all gone. What remains, by size: stack loads and stores above LLVM `-O2`'s level (5–38% of instructions; zlib 38%, QuickJS 21%, SQLite 21%, Lua 14%), booleans and branch layout (Lua 10%, QuickJS 10%, zlib 16%, DOOM 7%), call overhead and missed inlining (SQLite 11%, QuickJS 9%, Lua 8%) and leftover register copies (6–10% in five programs).
3. **Approved order** (the owner accepted this re-rank on 2026-12-06; the new step is M19 and later milestones were renumbered in execution order): **M18** first as planned, then **M19** (QuickJS spends about 13% of its time in 37 million `rep movsb`/`rep stosb` on 8–16 byte objects), then **M20** (loop rotation, branch inversion and boolean chains; formerly M19, scope widened), then **M21** (hot-loop registers) before **M22** (medium inlining; formerly M20), then **M23** (leftover clean-ups; formerly M22). Details and numbers are in section 6.
4. **Compile time (M18).** The hot spot is instruction selection, not an optimisation pass. `fold_away_ptr` (address folding, `addr.rs`) rescans the whole function and rebuilds its block numbering for every pointer-arithmetic instruction, and `icmp_feeds_condbr` rescans the whole function for every compare-and-branch, so selection is quadratic in function size. It is 48–61% of all compiler instructions on `lvm.c` and `sqlite3.c`. One function, `luaV_execute`, is 1.0 s of Lua's 1.24 s of back-end time, so it alone sets Lua's compile wall time (1.36 s against LLVM `-O2` 1.14 s in the same quiet run). Measured only; not fixed here.

## 2. Time (wall seconds)

| Program | own-O1 | LLVM-O0 | LLVM-O2 | own / O0 | own / O2 | was own / O0 | was own / O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lua (9 scripts, summed) | 6.82 | 8.81 | 3.69 | 0.77x | 1.85x | 1.49x | 3.50x |
| SQLite (sql script) | 0.59 | 0.62 | 0.35 | 0.95x | 1.71x | 1.82x | 3.73x |
| DOOM (freedoom2 demo1) | 2.88 | 3.24 | 1.74 | 0.89x | 1.65x | 1.47x | 2.75x |
| QuickJS (mixed JS script) | 1.01 | 0.87 | 0.23 | 1.17x | 4.37x | 1.53x | 5.67x |
| zlib (deflate+inflate, 3 rounds) | 2.08 | 1.23 | 0.84 | 1.68x | 2.48x | 2.11x | 3.18x |
| one-true-awk (mixed script) | 0.47 | 0.57 | 0.36 | 0.83x | 1.32x | 1.00x | 1.57x |

Per script (`own_big_bench`, own `-O1` over LLVM `-O0` / `-O2`): benchmarks 0.69x / 1.88x, closures 0.92x / 1.34x, coroutines 0.91x / 1.66x, format 0.91x / 1.27x, gc 0.91x / 1.58x, math 0.73x / 1.77x, objects 0.81x / 1.91x, strings 0.93x / 1.33x, tables 0.81x / 2.03x, SQLite 0.95x / 1.71x, DOOM 0.89x / 1.65x. The benchmark's full table is in `backend-notes/m17/bench/m17.md` (not committed).

## 3. Instructions executed (program code, billions)

| Program | own-O1 | LLVM-O0 | LLVM-O2 | own / O2 | libc instrs own vs O2 | was own (M13) |
|---|---:|---:|---:|---:|---|---:|
| Lua | 111.4 | 165.0 | 57.6 | 1.93x | 4.95G vs 4.92G | 254.2 |
| SQLite | 5.4 | 5.8 | 2.7 | 2.01x | 0.08G vs 0.05G | 15.5 |
| DOOM | 38.8 | 54.1 | 19.7 | 1.97x | 0.04G vs 0.03G | 87.9 |
| QuickJS | 8.9 | 8.4 | 3.5 | 2.51x | 0.16G vs 0.15G | 18.1 |
| zlib | 11.7 | 14.0 | 3.5 | 3.35x | 0.05G vs 0.05G | 29.3 |
| awk | 3.3 | 3.7 | 1.8 | 1.79x | 1.86G vs 1.85G | 6.1 |

Time per instruction (ns, wall over instructions including libc): Lua 0.059 own / 0.052 O0 / 0.059 O2; SQLite 0.107 / 0.105 / 0.125; DOOM 0.074 / 0.060 / 0.088; QuickJS 0.112 / 0.102 / 0.063; zlib 0.176 / 0.088 / 0.236; awk 0.091 / 0.102 / 0.097. zlib and QuickJS are the two programs where our code is slow per instruction, not just long.

## 4. Where the instructions go (own-O1)

Categories are the A–H and M rows of the M13 profile, **recomputed with the same script on both data sets** (`tools/prof/loss_table.py`), so the "was" figures differ slightly from the percentages published in the M13 report where its definition of F and M was looser. Percentages are of each program's total executed instructions; the second table gives the same in billions, because shares rise when the total falls.

| Loss (% of own-O1 instructions) | lua | sqlite | doom | qjs | zlib | awk | llvm-O2 (range) |
|---|---:|---:|---:|---:|---:|---:|---|
| A | 4.0 (was 41.0) | 4.1 (was 27.6) | 6.5 (was 43.4) | 5.2 (was 27.6) | 0.5 (was 38.5) | 3.3 (was 26.5) | 2.4-6.8 |
| B+C | 15.3 (was 9.3) | 25.2 (was 25.2) | 7.5 (was 4.8) | 25.2 (was 20.0) | 37.9 (was 26.5) | 9.3 (was 7.6) | 1.0-10.1 |
| D | 0.2 (was 0.2) | 0.0 (was 14.4) | 0.0 (was 0.0) | 0.0 (was 6.1) | 0.0 (was 0.0) | 0.0 (was 0.1) | 0.0-0.2 |
| E | 0.0 (was 4.6) | 0.1 (was 2.3) | 1.8 (was 6.0) | 0.3 (was 2.5) | 0.0 (was 2.1) | 0.1 (was 4.0) | 0.0-0.2 |
| F | 3.1 (was 5.0) | 4.2 (was 4.6) | 9.6 (was 8.3) | 4.1 (was 4.3) | 4.3 (was 3.8) | 2.3 (was 7.9) | 0.5-3.2 |
| G | 16.7 (was 9.3) | 17.5 (was 6.3) | 1.5 (was 1.4) | 11.6 (was 6.4) | 0.3 (was 0.1) | 14.6 (was 9.8) | 0.8-14.4 |
| H | 3.8 (was 1.7) | 1.6 (was 0.6) | 0.5 (was 0.2) | 1.9 (was 0.9) | 15.4 (was 6.2) | 4.6 (was 3.0) | 0.3-1.0 |
| M | 0.0 (was 3.5) | 0.5 (was 0.2) | 0.0 (was 5.2) | 0.1 (was 6.6) | 0.0 (was 0.0) | 0.1 (was 0.3) | 0.0-0.0 |

| Loss | lua | sqlite | doom | qjs | zlib | awk |
|---|---:|---:|---:|---:|---:|---:|
| A | 4.64 (110.19) | 0.23 (4.29) | 2.53 (40.27) | 0.46 (5.41) | 0.06 (11.29) | 0.17 (2.12) |
| B+C | 17.82 (24.92) | 1.39 (3.92) | 2.93 (4.44) | 2.28 (3.92) | 4.46 (7.78) | 0.48 (0.61) |
| D | 0.27 (0.51) | 0.00 (2.24) | 0.00 (0.00) | 0.00 (1.20) | 0.00 (0.00) | 0.00 (0.01) |
| E | 0.00 (12.36) | 0.01 (0.36) | 0.70 (5.55) | 0.02 (0.49) | 0.00 (0.63) | 0.01 (0.32) |
| F | 3.57 (13.55) | 0.23 (0.72) | 3.73 (7.65) | 0.37 (0.84) | 0.51 (1.12) | 0.12 (0.63) |
| G | 19.47 (25.00) | 0.97 (0.99) | 0.59 (1.32) | 1.05 (1.26) | 0.03 (0.03) | 0.75 (0.78) |
| H | 4.45 (4.44) | 0.09 (0.09) | 0.18 (0.18) | 0.17 (0.17) | 1.81 (1.81) | 0.24 (0.24) |
| M | 0.03 (9.29) | 0.03 (0.03) | 0.01 (4.85) | 0.01 (1.30) | 0.00 (0.00) | 0.01 (0.03) |

A. Operands in and out of `%rax`/`%rcx`/`%rdx`: finished (M14). The 4–6% left is in the O2 range.
B+C. Stack loads and stores: now the largest category. Slot-to-slot phi copies are gone (M16); what is left is genuine spilling of loop variables (section 5).
D. `switch` compare chains: gone (M15). E. Constants in a register before use: gone except DOOM (1.8%, `movabs` constants and global addresses rebuilt inside loops). M. Small `memmove`/`memcpy` calls: gone for Lua, DOOM and QuickJS (libc instructions are within 0.5% of LLVM `-O2`); but see R below.
F. Jumps: absolute counts fell 50–85% (M14 inverted jcc-over-jmp and removed jumps to the next block), but total instructions fell as much, so the share did not; DOOM stays the outlier (9.6%).
G. Prologue, epilogue, call, ret: absolute counts barely moved (Lua 25.0G to 19.5G, the rest unchanged), so their share doubled. Own makes 1.9x (Lua), 2.7x (SQLite), 4.9x (QuickJS), 1.3x (awk), 1.2x (DOOM) and 1.0x (zlib) the calls LLVM `-O2` makes.
H. Booleans: **unchanged in absolute terms** (Lua 4.45G, zlib 1.81G both before and after), because nothing since M13 touched them. The H row undercounts: section 5 measures the whole chains.
R (new, not in the M13 table). `rep movsb`/`rep stosb` on small objects, QuickJS only; section 5.

## 5. Evidence from the hottest functions

Listings are produced by `cgmix.py annot` (kept in `backend-notes/m17/annot/`, not committed).

- **zlib `longest_match`: 84% of zlib's instructions, 9.89G against 2.67G at LLVM `-O2` (3.7x), and 9.89G against LLVM `-O0`'s 11.3G.** The hot loop is 31 instructions per iteration against LLVM `-O2`'s 5 (`and`, `movzwl`, `cmp`, `jae`, `dec`/`jne`). Of the 31: seven loop-carried values are stored to stack slots at the bottom (`mov %esi,-0xa0(%rbp)` … `mov %r13d,-0xc8(%rbp)`) and reloaded at the top, and each `&&` of the C condition is a constant true/false boolean that is tested (`mov $1,%r13; test $1,%r13b; jne`, three times in a row, then `setne %dil; test $1,%dil; jne`). The constant-boolean branch sequences (`mov`, `test`, `jcc`) alone are 16% of all zlib instructions.
- **Lua `luaV_execute`: 18% of the Lua program instructions (20.0G of 111.4G), 20.0G against 10.5G at `-O2` (1.9x).** The hottest opcode handler (run 41.6M times) is 73 instructions per run including dispatch, against 37 at `-O2`: `base`, `pc`, the current instruction `i` and `trap` live in stack slots (`-0xb0`, `-0xb8`, `-0xc0`, `-0xbc`) and are reloaded two or three times per opcode, and `!(type == 0x45)` is `cmp $0x45; sete; xor $1; and $1; test $1; je` (five instructions for `cmp; jne`), twice per handler. Index arithmetic is `movslq; imul $16; lea` where `-O2` has `shr; and; add`. Dispatch is a jump table, but the table address is rebuilt with two `lea`s on every dispatch.
- **SQLite `sqlite3VdbeExec`: 1.53G against 0.93G (1.6x), 28% of SQLite;** the switch is now a jump table. Remaining loss is the same two things: loop variables in slots (stack loads/stores are 25% of SQLite's instructions) and call overhead (17.5% in prologue/epilogue/call/ret; 90M calls against 33M, with `sqlite3VarintValue` alone 254M instructions that `-O2` inlines).
- **QuickJS: 4.4x slower than `-O2` in time but 2.5x in instructions.** Three causes are measured and one is not. (1) `lre_exec_backtrack` is 2.31G instructions (26% of QuickJS) that `-O2` folds into its only caller `lre_exec` (1.29G in total there): a single-call-site `static` function. (2) 37.1 million `rep stosb` (12.7M of 8 bytes, 12.0M of 16 bytes) and `rep movsb` (12.4M of 16 bytes) on `JSValue`-sized objects, from by-value argument copies (`call.rs` around line 878) and zero stores (`isel.rs` line 1181), which M15's inline path (`memops.rs`) does not cover. On this box one `rep stosb` of 16 bytes costs 2.3 ns and one `rep movsb` of 16 bytes 6.2 ns, against 0.25–0.28 ns for the same work as `mov`/`movups` (microbenchmark, 37M iterations), so about 0.13 s of QuickJS's 1.01 s. Callgrind counts every iteration of a `rep` as an instruction and as a conditional branch, which is why QuickJS shows 492M extra instructions (5.5%), 0.88G conditional branches against 0.43G at `-O0`, and 39M simulated mispredicts against 9M; most of that excess is this artefact, not extra branches. (3) Call overhead: 167M calls against 34M, G 11.6%. (4) Not explained: with the `rep` cost removed QuickJS would still be about 3.9x `-O2` in time against 2.5x in instructions; stack traffic (21% of instructions, M21) is the likely remainder, but I have not measured it.
- **DOOM: `DG_DrawFrame` 10.4G against 2.5G (4.2x, 27% of DOOM)** is an FNV hash loop over 256,000 pixels per frame: 15 instructions and three unconditional jumps per iteration (loop not rotated; `-O2` unrolls it five times, 17 instructions per five pixels), `mov $0x4c2130,%rdi; mov (%rdi),%rdi` (a global's address and value) reloaded every iteration, and `movabs $0x100000001b3,%rcx` rebuilt every iteration. **`cmap_to_fb`** (55% of DOOM, 21.5G against 12.8G, 1.7x): per pixel 62 instructions against 37: the loop counter and the pixel live in stack slots (`-0x58(%rbp)`, `-0x4c(%rbp)`, reloaded four times), the inner copy loop is not rotated (`cmp; jge exit; …; jmp header`), and `lea table(%rip),%r10; lea (%r10,%rdi,4),%rdi; mov (%rdi),%eax` is not folded into one load.
- **Cause of the spills, from the source:** the register allocator is classic linear scan (Poletto and Sarkar 1999, `regalloc/linear.rs`), which spills the active interval that ends last. A long-lived loop variable (`pc`, `base`, a loop counter) always ends last, so it is the one sent to the stack while short temporaries keep registers. The pool is five callee-saved registers, four caller-saved leaf registers and three scratch registers that are evicted around instructions. This is a hypothesis for M21 to test first, not a measured result: choose the spill victim by loop-depth-weighted use density instead of interval end.
- Not a problem: tail calls (0.0%), heap loads (1.0–1.6x O2), `switch` (done), alias analysis (not needed yet).

## 6. Gain estimates and re-ranking

Instructions each step could remove, as a percentage of own-O1's executed instructions (`tools/prof/loss_table.py --candidates`; definitions in that script). Headings use the numbers approved after this profile (that script's labels M19, M20, M21, M22 are now M20, M22, M21, M23). The new M19 (small `rep`) is not a row here; it is a time cost, discussed in the list below.

| Step | lua | sqlite | doom | qjs | zlib | awk |
|---|---:|---:|---:|---:|---:|---:|
| M20 (was M19) | 10.1 | 2.4 | 7.2 | 10.4 | 16.4 | 4.9 |
| M22 (was M20) | 8.1 | 11.1 | 0.3 | 9.2 | 0.0 | 3.0 |
| M21 | 14.1 | 20.5 | 4.7 | 21.1 | 37.6 | 7.4 |
| M23 (was M22) | 7.2 | 9.7 | 10.3 | 8.0 | 0.0 | 5.8 |

Model-predicted speed-up of own-O1 time if the whole category were removed (`tools/prof/costmodel.py`, fitted on 42 measured points; **median fit error 18.6%, worst 74.5%, and zlib's measured time is 2.7 times what the model predicts**, because the model does not see dependency chains through stack slots, so treat it as the order of magnitude):

| | Lua | SQLite | DOOM | QuickJS | zlib | awk |
|---|---:|---:|---:|---:|---:|---:|
| M20 loops, branches, boolean chains | 1.09x | 1.02x | 1.08x | 1.09x | 1.16x | 1.04x |
| M22 inline medium functions | 1.08x | 1.11x | 1.00x | 1.09x | 1.00x | 1.03x |
| M21 hot-loop registers | 1.19x | 1.33x | 1.06x | 1.33x | 1.89x | 1.05x |
| M23 leftover copies and constants | 1.18x | 1.24x | 1.28x | 1.18x | 1.00x | 1.12x |

M23's model figures are probably too high: the fit gives a register-to-register move 0.14 ns, but moves are close to free on this CPU, so I would read M23 as 1.03–1.08x.

**Approved order, with reasons** (the owner accepted this re-rank on 2026-12-06):

1. **M18 (Lua compile time), unchanged and first.** Cheap, independent, and every later pass adds compile time on top of it.
2. **M19 (new): small `rep movsb`/`rep stosb` become inline moves** (by-value copies and zero stores up to 64 bytes, reusing `memops.rs`). QuickJS about 12% faster (1.01 s to about 0.89 s), nothing else changes. A few hours of work, low risk.
3. **M20 (loops, branches, boolean chains; formerly M19), the cheap and well-understood step.** Bigger than the plan assumed: setcc/xor/and/test chains before a branch are 8.6% of Lua's and 7.7% of QuickJS's instructions, constant-boolean branches 16% of zlib's, unrotated loops 6.7% of DOOM's (all 1.8% or less at `-O2`). Two independent parts: fuse `!(cmp)` and `setcc`-then-test into the plain `cmp; jcc`, with jump threading for branches on constants; and loop rotation. Instructions removed: Lua 10%, QuickJS 10%, zlib 16%, DOOM 7%, awk 5%, SQLite 2%.
4. **M21 (register allocation), before M22.** It is the biggest pool (stack traffic above `-O2`: zlib 38%, SQLite 21%, QuickJS 21%, Lua 14%, DOOM 5%) and the only step that fixes the programs that are slow per instruction (zlib, QuickJS). The cause is concrete (spill choice) so a first experiment is small. If only one of M20–M23 gets done, do this one. Inlining (M22) raises register pressure, which is a second reason to improve allocation first.
5. **M22 (inline medium functions; formerly M20), after M21.** Removable: SQLite 11%, QuickJS 9%, Lua 8%, awk 3%, and about 0% for zlib and DOOM. It also costs compile time and code size, so it depends on M18. One cheap part could go earlier: inline a `static` function with a single call site (QuickJS `lre_exec_backtrack` is 2.31G instructions, 26% of QuickJS; it is the only call site, so code size does not grow).
6. **M23 (leftover clean-ups; formerly M22), last.** 6–10% of instructions in five programs but cheap ones in time. DOOM's loop-invariant `movabs` and global-address reloads belong to M21 once registers are available, so M23 shrinks further.

No other new candidate came out of the data above M19. Anything that would help zlib/QuickJS time more than instruction count (store-to-load forwarding stalls on loop-carried slots) is covered by M21.

## 7. Compile time of own -O1, pass by pass (for M18)

`hcc --backend=own -O1 -c --time-phases` now prints a second line, `time-phases-backend`, with the time of each back-end region, summed here over every translation unit (median of runs per unit, one unit at a time on a quiet box). Instrumentation is in `src/backend/phase.rs`; off by default; the assembly is byte-identical with and without the flag (checked on all 33 Lua units at `-O0` and `-O1`, and by `tests/own_time_phases.rs`).

**lua own -O1, 33 translation units, median of 5 runs per unit, serial, summed (s). Total 2.498 s.**

| Region | Seconds | % of total |
|---|---:|---:|
| frontend: lex | 0.287 | 11.5 |
| frontend: preprocess | 0.472 | 18.9 |
| frontend: parse | 0.128 | 5.1 |
| frontend: sema | 0.040 | 1.6 |
| frontend: irgen | 0.045 | 1.8 |
| back end: read IR | 0.118 | 4.7 |
| back end: verify IR | 0.008 | 0.3 |
| opt/address-taken | 0.002 | 0.1 |
| opt/mem2reg | 0.022 | 0.9 |
| opt/inline | 0.002 | 0.1 |
| opt/constfold | 0.007 | 0.3 |
| opt/gvn | 0.013 | 0.5 |
| opt/licm | 0.036 | 1.5 |
| opt/dce | 0.006 | 0.3 |
| opt/verify | 0.024 | 1.0 |
| opt: other (loop bookkeeping) | 0.003 | 0.1 |
| regalloc/liveness | 0.027 | 1.1 |
| regalloc/hints | 0.001 | 0.1 |
| regalloc/allow-sets | 0.008 | 0.3 |
| regalloc/linear-scan | 0.004 | 0.2 |
| regalloc/coalesce | 0.147 | 5.9 |
| regalloc/split | 0.002 | 0.1 |
| regalloc/call-saves | 0.001 | 0.1 |
| regalloc/xmm | 0.003 | 0.1 |
| regalloc/slots | 0.036 | 1.4 |
| regalloc/shrink-wrap | 0.047 | 1.9 |
| codegen/frame-plan | 0.004 | 0.2 |
| codegen/peephole | 0.030 | 1.2 |
| regalloc: other (candidate set-up) | 0.004 | 0.1 |
| codegen: instruction selection + emit (rest of codegen/function) | 0.802 | 32.1 |
| emit: data, directives (rest of emit) | 0.006 | 0.2 |
| assemble (system assembler via cc) | 0.162 | 6.5 |

Slowest units (back end = opt + emit, s):

| Unit | opt | emit | assemble | hottest function (opt+codegen s) |
|---|---:|---:|---:|---|
| lvm.c | 0.055 | 0.955 | 0.010 | luaV_execute (0.997) |
| lapi.c | 0.007 | 0.017 | 0.007 | lua_gc (0.004) |
| lstrlib.c | 0.006 | 0.017 | 0.009 | str_pack (0.003) |
| lparser.c | 0.007 | 0.016 | 0.009 | check_conflict (0.001) |
| lgc.c | 0.006 | 0.015 | 0.006 | traverseephemeron (0.002) |
| lcode.c | 0.005 | 0.013 | 0.007 | addk (0.001) |

**sqlite own -O1, 2 translation units, median of 3 runs per unit, serial, summed (s). Total 12.871 s.**

| Region | Seconds | % of total |
|---|---:|---:|
| frontend: lex | 0.238 | 1.9 |
| frontend: preprocess | 0.339 | 2.6 |
| frontend: parse | 0.320 | 2.5 |
| frontend: sema | 0.315 | 2.5 |
| frontend: irgen | 0.250 | 1.9 |
| back end: read IR | 0.605 | 4.7 |
| back end: verify IR | 0.082 | 0.6 |
| opt/address-taken | 0.024 | 0.2 |
| opt/mem2reg | 0.149 | 1.2 |
| opt/inline | 0.049 | 0.4 |
| opt/constfold | 0.071 | 0.5 |
| opt/gvn | 0.090 | 0.7 |
| opt/licm | 0.104 | 0.8 |
| opt/dce | 0.042 | 0.3 |
| opt/verify | 0.231 | 1.8 |
| opt: other (loop bookkeeping) | 0.011 | 0.1 |
| regalloc/liveness | 0.178 | 1.4 |
| regalloc/hints | 0.009 | 0.1 |
| regalloc/allow-sets | 0.056 | 0.4 |
| regalloc/linear-scan | 0.025 | 0.2 |
| regalloc/coalesce | 0.724 | 5.6 |
| regalloc/split | 0.065 | 0.5 |
| regalloc/call-saves | 0.011 | 0.1 |
| regalloc/xmm | 0.014 | 0.1 |
| regalloc/slots | 0.243 | 1.9 |
| regalloc/shrink-wrap | 0.293 | 2.3 |
| codegen/frame-plan | 0.028 | 0.2 |
| codegen/peephole | 0.202 | 1.6 |
| regalloc: other (candidate set-up) | 0.030 | 0.2 |
| codegen: instruction selection + emit (rest of codegen/function) | 7.597 | 59.0 |
| emit: data, directives (rest of emit) | 0.082 | 0.6 |
| assemble (system assembler via cc) | 0.393 | 3.1 |

Slowest units (back end = opt + emit, s):

| Unit | opt | emit | assemble | hottest function (opt+codegen s) |
|---|---:|---:|---:|---|
| sqlite3.c | 0.638 | 7.889 | 0.312 | sqlite3VdbeExec (4.326) |
| shell.c | 0.133 | 1.669 | 0.081 | do_meta_command (0.951) |

Lua compile wall time (8 parallel jobs, 7 interleaved rounds on a quiet box): own `-O1` 1.363 s (CPU 2.54 s), LLVM `-O2` 1.144 s (CPU 4.77 s), own `-O0` 0.303 s, LLVM `-O0` 0.307 s. The M16 table had 1.335 s against 1.016 s; LLVM's own figure moved by 0.13 s between runs, so M18's target ("own `-O1` at or below LLVM `-O2`") should be measured in one interleaved run, as here. Own already uses 47% less CPU than LLVM `-O2`; the wall time is the critical path through one translation unit, `lvm.c`, because `luaV_execute` takes 1.0 s of back-end time on its own while the other 32 units together take 0.23 s. SQLite (12.2 s CPU and 9.9 s wall, against LLVM `-O2`'s 24.4 s and 21.2 s) is the same: `sqlite3VdbeExec` is 4.3 s of the 12.9 s serial total in the table below.

**The hot spot: instruction selection (`isel::function_body` and the address and compare-and-branch folding helpers in `addr.rs`), not an optimisation pass.** The whole optimiser (`opt`, including GVN, LICM and inlining) is 54 ms of `lvm.c`'s 1.0 s; the M13 passes are not the problem. Callgrind (inclusive instruction counts) on the `-S` compile of `lvm.c` (16.9G instructions) and `sqlite3.c` (96.8G):

| Where | lvm.c | sqlite3.c |
|---|---:|---:|
| `Gen::fold_away_ptr` (inclusive) | 60.7% | 48.2% |
| of which `liveness::number_positions` (block order and numbering rebuilt) | 37.5% (3,173 calls) | 15.6% (83,305 calls) |
| `Gen::icmp_feeds_condbr` → `vreg_uses` (whole-function use count) | 11.6% | 18.0% |
| `operand_reg_redefined` → `number_positions` | 2.9% | 1.5% |
| `malloc` + `free` (libc; largely the `Vec` that `op_uses` returns per instruction) | 32% | 27% |
| `regalloc::coalesce` | 8.8% | 5.4% |

Likely cause: `fold_away_ptr` runs for every `PtrOff`/`PtrIndex`, and each call runs `address_only_uses`, which scans every instruction of the function and recomputes `number_positions` (reverse postorder plus program order, fresh allocations). `icmp_feeds_condbr` runs `vreg_uses` over the whole function for every compare that feeds a branch. Both are O(function size) per query, so the cost is quadratic in function size; only functions with thousands of instructions (`luaV_execute` 7,459 instructions, `sqlite3VdbeExec` 11,134) suffer, which is why Lua's wall time is one unit. Secondary: `regalloc/coalesce` 5.6–5.9%, shrink-wrap 1.9–2.3%, slot sharing 1.4–1.9%, the verifier after every optimisation pass (`opt/verify`) 1.0–1.8%, reading the IR 4.7%. Lexing and preprocessing are 30% of Lua's serial time but are the same for every variant, so they are not an own-`-O1` problem.

For M18, not done here: build a per-function use table (use counts and address-only use positions) and the block numbering once, before instruction selection, and have the three helpers read them. By the callgrind shares that is 68–75% of all compiler instructions on these two files, so a back end three times faster or better on large functions is plausible (Lua wall about 0.4–0.5 s, SQLite from 12 s to about 4–5 s of CPU), to be confirmed when it is built.

## 8. Reproduce

    export PROF_DIR=…/m17/prof CC_UNDER_TEST=…/hcc
    python3 tools/prof/build_prog.py PROGRAM $PROF_DIR/build/PROGRAM     # six programs
    python3 tools/prof/run_cg.py PROGRAM $PROF_DIR/build/PROGRAM $PROF_DIR/cg/PROGRAM
    python3 tools/prof/loss_table.py $PROF_DIR /workspace/backend-notes/profile
    python3 tools/prof/loss_table.py --candidates $PROF_DIR
    python3 tools/own_big_bench.py --repeat 5 --jobs 8 --work WORK --json OUT.json   # then copy to $PROF_DIR/bench.json
    python3 tools/prof/time_small.py 5; python3 tools/prof/costmodel.py
    python3 tools/prof/compile_phases.py lua --runs 5; python3 tools/prof/compile_phases.py sqlite --runs 3

## 9. Limits

- Callgrind gives one deterministic count per workload and variant; wall times are medians of 5 runs with the load caveat above. The cost model is rough (median error 18.6%) and underrates zlib; the instruction percentages are exact, the time gains are estimates.
- The loss categories are shapes found by pattern matching on disassembly (`tools/prof/cgmix.py`); a shape can be under- or over-counted, and the new patterns `bool_chain_insns`, `jmp_backward` and `const_bool_branch_insns` measure the chains described in section 5, not every boolean.
- The spill-choice explanation for B+C is read from the allocator's design and the listings; it has not been tested by changing the allocator.
- The `rep` microbenchmark is from this box's CPU (it has `erms` and `fsrm`); other CPUs differ, older ones are slower.
- `tools/prof/test_prof_tools.py` is not run by CI (`ci.yml` is being changed on another branch); run `python3 tools/prof/test_prof_tools.py`.
- Raw outputs (callgrind files, JSON, annotated listings, benchmark JSON) are in `/workspace/backend-notes/m17/` on the box and are not committed.
