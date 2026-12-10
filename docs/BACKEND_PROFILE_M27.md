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

RESULTS_PLACEHOLDER
