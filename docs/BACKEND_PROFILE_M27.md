# M27 profile: spills and reloads in hot loops at own `-O1` (base M26, `9fc42ec`)

Written 2026-12-09 23:20 (Europe/London), before any change, and completed with the results on
2026-12-10. Base compiler: `own-backend` at `9fc42ec` (M26 merged), 8 CPUs. M27 asks whether
long-lived values are spilled through hot loops by the linear-scan allocator, and splits their live
ranges where that pays.

## Method

- Callgrind runs of the M26 own `-O1` builds of the six programs (the M26 result runs).
- A temporary build of the compiler (a patch to `isel.rs`, never committed, whose `.text` is
  byte-identical) writes, for every function, which frame offsets are spill slots, callee-saved
  save slots and caller-saved call-save slots. A session script (`spillprof2.py`, not committed)
  joins this with the executed count of every instruction with a `(%rsp)`/`(%rbp)` operand
  (objdump plus callgrind) and classes each executed frame operand:
  - *reload*: a load from a spill slot, including a memory operand of an ALU instruction;
  - *spill*: a store to a spill slot;
  - *save*: a callee-saved save or restore;
  - *callsave*: a caller-saved home saved and restored around a call or a TEMP eviction;
  - *local*: any other frame object (address-taken locals, arrays).
- In functions without a frame pointer `%rbp` may hold data; only operands whose base is the
  frame register are counted.

## Baseline (M26)

Executed frame operands, millions:

| program | Ir | reload | spill | save | callsave | local | top reloaders |
|---|---:|---:|---:|---:|---:|---:|---|
| Lua | 89.07G | 1,198.5 | 418.0 | 8,447.3 | 792.7 | 480.7 | `luaV_execute` 1,148 |
| SQLite | 4.575G | 251.1 | 169.6 | 375.8 | 154.5 | 89.0 | `sqlite3VdbeExec` 151, `sqlite3BtreeTableMoveto` 39 |
| DOOM | 30.18G | 24.0 | 17.7 | 305.0 | 118.3 | 1,384.6 | `R_RenderSegLoop` 14 |
| QuickJS | 6.855G | 350.3 | 249.6 | 409.3 | 201.2 | 638.3 | `JS_CallInternal` 151, `lre_exec_backtrack` 148 |
| zlib | 5.797G | 915.8 | 19.9 | 19.9 | 37.3 | 0.1 | `longest_match` 883 |
| awk | 2.763G | 8.1 | 5.7 | 301.4 | 26.7 | 57.1 | `pmatch` 2 |

Findings:

- **zlib `longest_match`** is the one place where reloads in a hot loop are a large share of the
  run: 4 reloads per step of the hash chain (`&s->window`, `wmask`, `prev`, `limit`; 850M of its
  883M). The chain loop runs 212.6M times and 93% of the steps take the quick
  `match[best_len] != scan_end` exit. Meanwhile `nice_match`, `scan` and `scan_end1`, used only on
  the cold 7%, hold callee-saved registers through the loop: linear scan gives a value one
  register, or none, for its whole interval, and `nice_match` (cost 1,280) beat the four
  invariants (about 8,000 each, nearly all of it inside the loop) because its interval started
  first and they could not evict it.
- **Lua**'s largest frame cost is callee-saved saves and restores (8.4G, 9.5% of `Ir`) in
  short functions such as `lua_geti`/`lua_seti`, whose hot path keeps values across one call.
  Splitting live ranges does not touch that (a shrink-wrapping question).
- **DOOM**'s frame traffic is address-taken locals (`cmap_to_fb`'s `pix`), not spills.
- **Block order.** The allocator numbers positions in reverse postorder with successors in
  order. A `for` loop's body then comes after all the code that follows the loop, so a value
  carried round an early loop looks live through every later loop of the function and takes
  their registers too (found with the `two_phases` test of `tests/backend/m27_split.c`).

## Changes kept

- **E1, loop splits.** A spilled value live into a loop header whose loop has a preheader (the
  header's single outside predecessor, ending in a plain branch to it) gets a callee-saved
  register inside the loop and in the preheader's bottom. It is loaded from its slot before the
  preheader's branch; leaving the loop needs no store, since the value is SSA and its slot is
  written at its definition. A value holding that register in the loop is spilled instead for
  its whole life when its cost is below the saving (the split value's frequency-weighted uses in
  the loop less the preheader's reload; plus a save and restore if the register was unused). The
  spill and reload code thereby moves to the lowest-frequency edge into the loop (as in Traub,
  Holloway and Smith, PLDI 1998, and Wimmer and Mössenböck, VEE 2005). Address folding and every
  emitter read the home through one position-aware lookup.
- **E4, loop-contiguous block order.** Positions follow a depth-first order that visits the
  successors leaving a block's innermost loop first, so every loop body follows its header with
  no outside code inside its position range. Live intervals become much tighter: values of one
  loop no longer appear live through later ones.
- **E4b/E4c, copy groups stay together.** With the new order an operand-pair hint could
  recolour a value out of its `phi`/copy group (DOOM `DG_DrawFrame`, +2.3% `Ir`). Operand pairs
  may no longer recolour a value that joined a copy group, and that mark spreads through the
  operand pairs that succeed.

## Experiments

`Ir` against M26 (callgrind, all six workloads):

| run | change | Lua | SQLite | DOOM | QuickJS | zlib | awk |
|---|---|---:|---:|---:|---:|---:|---:|
| e1 | E1 loop splits (callee-saved) | −0.14 | −0.01 | 0.00 | +0.03 | −3.61 | 0.00 |
| e4 | + E2/E3 + E4 block order | −0.18 | −0.42 | +2.29 | −0.56 | −3.67 | −0.28 |
| e6 | + E4b copy groups | −0.55 | −0.70 | +2.24 | −0.51 | −3.91 | −1.47 |
| e7 | + E5 (dropped) | −0.46 | −0.38 | +2.22 | +1.40 | −3.91 | −2.82 |
| e8 | E4c (marks spread) | −0.59 | −0.70 | −0.05 | −0.51 | −3.91 | −1.60 |
| e9 | e8 without E3 (= final) | −0.51 | −0.70 | −0.05 | −0.51 | −3.91 | −1.60 |
| e10 | e8 without E1 | −0.56 | −0.72 | −0.05 | −0.55 | −0.30 | −1.60 |

Lua varies by ±0.1–0.15% between runs (hash seed); e8 and e9 differ only in 32 bytes of SQLite.

Dropped:

- **E3, caller-saved registers for splits in call-free loops** (`%rdi`, `%rsi`, `%r8`, `%r9`):
  no change in `Ir` or `.text` in any program (e9 against e8) — the loops that need a split
  have callee-saved registers to spare once E4 tightens the intervals. Removed for simplicity.
- **E5, caller-saved homes first for values that cross only cold calls**: QuickJS +1.40% `Ir`
  (more saves around calls that are not as cold as the static estimate says), SQLite `.text`
  +3.3%, awk −2.8%. Removed.

E1 pays only in zlib (−3.6% of the run, all in `longest_match`) and is within ±0.04% elsewhere
(e10); it is kept because it is the change the profile asked for and costs nothing measurable
elsewhere.

## Results

All numbers are against M26 (`9fc42ec`, binary `hcc-m26`) with the final compiler (`f64c19e`).
Clang 19.1.7, 8 CPUs, 10 December 2026 (Europe/London).

### Instructions and code size

Callgrind program `Ir` (executable only; DOOM is the timedemo), own `-O1`, and `.text`:

| Program | M26 Ir | M27 Ir | Change | M26 .text | M27 .text | Change |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 89.0727G | 88.7051G | −0.41% | 256,063 | 253,343 | −1.06% |
| SQLite | 4.5753G | 4.5435G | −0.70% | 1,761,646 | 1,714,526 | −2.67% |
| DOOM (timedemo) | 30.1821G | 30.1675G | −0.05% | 307,054 | 300,798 | −2.04% |
| QuickJS | 6.8551G | 6.8203G | −0.51% | 1,545,150 | 1,525,694 | −1.26% |
| zlib | 5.7973G | 5.5709G | −3.91% | 72,410 | 72,722 | +0.43% |
| awk | 2.7626G | 2.7183G | −1.60% | 109,233 | 107,505 | −1.58% |

Lua's `Ir` varies by ±0.1–0.15% from run to run (it seeds its string hashes from addresses
and the time); the same compiler measured −0.59% and −0.41% in two runs. By function, the gains
are `longest_match` −4.8% (−212M), `execute` in awk −5.6%, `luaV_execute` −1.0% (−336M),
`luaH_getshortstr` −8.6%, `lre_exec_backtrack` −1.8%, `pcache1Fetch` −19%; the largest losses
are `JS_CallInternal` +1.0% (+17M), `moveresults` in Lua +5.1% (+22M) and `crc32_z` +2.1%
(+2M).

### Executed spill-slot traffic

Executed frame operands in millions, M26 → M27 (slot trace of the final source):

| program | reload | spill | save | callsave |
|---|---:|---:|---:|---:|
| Lua | 1,198.5 → 1,195.9 | 418.0 → 418.0 | 8,447.3 → 8,423.0 | 792.7 → 736.4 |
| SQLite | 251.1 → 240.8 | 169.6 → 163.8 | 375.8 → 369.0 | 154.5 → 143.7 |
| DOOM | 24.0 → 24.8 | 17.7 → 18.4 | 305.0 → 321.8 | 118.3 → 118.4 |
| QuickJS | 350.3 → 332.3 | 249.6 → 233.6 | 409.3 → 409.0 | 201.2 → 191.5 |
| zlib | 915.8 → 708.6 | 19.9 → 19.9 | 19.9 → 19.9 | 37.3 → 37.3 |
| awk | 8.1 → 8.7 | 5.7 → 6.2 | 301.4 → 282.0 | 26.7 → 19.1 |

zlib's `longest_match` reloads fell from 883M to 675M: one of the four per hash-chain step
(`&s->window`) is gone. The other three (`wmask`, `prev`, `limit`) remain, and the goal of
this milestone, taking all four out of the chain loop, was **not** reached (see below).

### Why `longest_match` keeps three reloads

A debug print of every split candidate in `longest_match` (the chain loop is the only loop with
candidates) shows the four invariants with a benefit of about 7,000 each (4 reloads per step
weighted by the loop's frequency) and, for every callee-saved register, victims whose
whole-life spill cost is higher: the chain loop's own carried values (`cur_match`,
`chain_length`, `best_len`, `scan_end`, with costs of 12,000 to 29,000) hold `%r12`, `%r14`, `%rbx`
and `%r13`; `%rbp` and `%r15` hold values of the same kind. Inside the loop the function
needs about ten values in registers (four carried values, the window pointer, `wmask`, `prev`,
`limit`, `scan`, `scan_end1` and the temporary for `match`), and it has six callee-saved and
four leaf registers. `scan` and `scan_end1` are used only after the four byte comparisons
that fail 93% of the time, but the static estimate gives all branch directions equal odds and
sees the inner `do … while` that follows them as hotter than the chain step.

### Wall time

Median of 9 interleaved runs of each build on one pinned CPU (`taskset -c 7`), stall guard on
(no sample spoiled; the stall guard reran none). Changes under 2–3% are noise.

| Program | M26 | M27 | Change | Fastest run change |
|---|---:|---:|---:|---:|
| QuickJS | 0.682 s | 0.679 s | −0.3% | 0.0% |
| awk | 0.403 s | 0.397 s | −1.5% | −1.3% |
| zlib | 0.952 s | 0.974 s | +2.3% | +2.4% |
| SQLite | 0.334 s | 0.343 s | +2.5% | −0.3% |
| Lua (all harness scripts) | 5.257 s | 5.369 s | +2.1% | +0.4% |

zlib was timed again with the intermediate builds (9 interleaved runs): M26 0.967 s, E4 alone
(block order and copy groups, no splits) 0.969 s (+0.1%), E1 alone (splits, old order)
0.975 s (+0.8%), final 0.984 s (+1.7%). So the instructions saved in zlib (−3.9%) do not
show as time. The removed reload is an L1 hit, and the cause of the slight loss was not
found (code layout and alignment changes are one candidate; no hardware counters were
available). Nothing here is faster than the noise except awk. M27 is a smaller-code, fewer-instructions change with neutral wall time.

### own_big_bench

Median of 5 runs per build, 8 jobs, the M27 compiler and the M26 compiler in the same session
(M27 first; the M26 run had 2 spoiled samples rerun, none left out).

| Workload | M26 own -O1 (s) | M27 own -O1 (s) | Change (median) | Change (fastest of 5) | M27 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.213 | 1.184 | -2.4% | +1.6% | 1.46× |
| lua/closures.lua | 0.177 | 0.171 | -3.4% | +0.2% | 0.91× |
| lua/coroutines.lua | 0.109 | 0.097 | -11.4% | -6.4% | 1.28× |
| lua/format.lua | 0.107 | 0.103 | -3.3% | +0.1% | 1.15× |
| lua/gc.lua | 0.268 | 0.253 | -5.4% | -5.2% | 1.26× |
| lua/math.lua | 1.184 | 1.208 | +2.1% | -2.6% | 1.44× |
| lua/objects.lua | 0.252 | 0.260 | +3.2% | +0.3% | 1.49× |
| lua/strings.lua | 0.065 | 0.065 | +0.6% | -1.4% | 1.19× |
| lua/tables.lua | 2.339 | 2.238 | -4.3% | -5.5% | 1.59× |
| sqlite/own_big_bench_sqlite.sql | 0.385 | 0.356 | -7.5% | -9.0% | 1.42× |
| doom/freedoom2/demo1 | 1.923 | 1.837 | -4.5% | -2.0% | 1.13× |

geomean own-O1 time M27/M26: medians -3.4%, fastest -2.8%; own-O1/llvm-O2 geomean M26 1.31x M27 1.29x

### Compile time

Own `-O1`, one compiler process at a time, 5 interleaved runs, median wall: DOOM (all files)
2.748 s to 2.697 s (−1.9%); SQLite (`sqlite3.c`) 5.099 s to 5.032 s (−1.3%); one DOOM sample of
the M27 run (383 s) was a VM stall, left out by the median. Lua (luawall, 7 rounds, 8 jobs, two
interleaved pairs, own `-O1` wall): M26 0.357 and 0.363 s, M27 0.365 and 0.383 s (CPU
1.561/1.578 against 1.539/1.575 s: no change). The new pass is bounded by
`CAND_MAX` (256 candidates) and `CHECK_MAX` (2^21 interval checks) per function; the scaling guard
test passes.

### Tried and dropped

| Experiment | Result | Why dropped |
|---|---|---|
| E3: caller-saved registers (`%rdi`, `%rsi`, `%r8`, `%r9`) for splits in call-free loops | no change in `Ir` or `.text` in any program (SQLite −32 bytes) | does nothing; the registers are held by hotter values |
| E5: caller-saved homes first for values that cross only cold calls | QuickJS +1.40% `Ir`, SQLite `.text` +3.3% (against E4), awk −2.8% | the static "cold" calls are not cold enough |
| X1: assume `==` and `!=` comparisons of two registers are mostly unequal (0.3/0.7 branch odds, after Ball and Larus's "Branch prediction for free", PLDI 1993) in the block frequencies | zlib −4.12% (against −3.91%), SQLite −0.77%, Lua −0.56%, awk −1.61%, QuickJS **+0.89%** | `longest_match` still had three reloads (its carried values outweigh the invariants); costs QuickJS |
| E1 without E4 | zlib −3.61%, nothing elsewhere (e1) | E4 and E4b/c carry the other programs' gains |
| E4 without E1 | zlib −0.30%, others as final (e10) | E1 is the only change that touches zlib's `longest_match` |
| E4 without copy-group marks | DOOM +2.2% (e4, e6) | the `phi` group in `DG_DrawFrame` recoloured; fixed by E4b/E4c |

### Limits

- `longest_match` is not fixed: registers are exhausted in its chain loop, and a victim is evicted
  for its whole life rather than split too. Splitting the victims at the loop boundary (store
  at the preheader, reload after the loop) and a branch-probability model that knows the
  `match[best_len] != scan_end` exit is taken 93% of the time would be needed.
- A loop is split only when its header has a single outside predecessor ending in a plain branch.
- Values already in registers are never split; only spilled ones get a register in a loop.
- Lua's biggest frame cost, 8.4G callee-saved saves and restores (9.5% of `Ir`), is a
  shrink-wrapping question and is untouched.

