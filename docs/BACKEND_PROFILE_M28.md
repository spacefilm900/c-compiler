# M28 profile: callee-saved saves and restores at own `-O1` (base M27, `3eca2c0`)

Written 2026-12-10 09:30 (Europe/London), before any change. Base compiler: `own-backend` at
`3eca2c0` (M27 merged; the compiler sources are those of `f64c19e`, so the M27 result builds and
callgrind runs are the baseline). 8 CPUs.

The M27 profile found that Lua executes 8.4G instructions saving and restoring callee-saved
registers, 9.5% of its `Ir`. M28 asks how much of that shrink-wrapping can remove.

## Method

- The M27 own `-O1` executables and callgrind runs of the six programs.
- The slot trace of M27 (a temporary build of the compiler, never committed, with byte-identical
  `.text`) names each function's callee-saved save slots, so its save and restore instructions
  are known exactly.
- A session script (`swprof.py`, not committed) builds each function's control-flow graph from
  the disassembly, joins it with the executed count of every instruction, and for each saved
  register `R`:
  - counts the save and restore instructions of `R` executed;
  - finds the uses of `R` (any instruction naming it or a sub-register, other than its save and
    restores) and the returns that no use of `R` can reach. Every execution of such a return is a
    call of the function that never needed `R`, so `2 × (entries − those returns)` is a lower
    bound on the save and restore instructions `R` needs. What is executed above that bound is
    what better placement could still remove ("left" below);
  - runs liveness of `R` over the machine code and checks whether `R` is live across any call.
    A callee-saved register that is live across no call holds only values that a caller-saved
    register could hold with no save at all.

## Baseline (M27)

Callee-saved save and restore instructions executed (millions):

| program | Ir | save + restore | share of Ir | left for better placement | in registers live across no call |
|---|---:|---:|---:|---:|---:|
| Lua | 88.71G | 8,414.6 | 9.5% | 221.5 (2.6%) | 3,017.6 (36%) |
| SQLite | 4.543G | 369.0 | 8.1% | 56.3 (15%) | 195.1 (53%) |
| QuickJS | 6.820G | 406.7 | 6.0% | ≤ 159.2 (39%; see below) | 138.3 (34%) |
| awk | 2.718G | 281.2 | 10.3% | 36.8 (13%) | 47.4 (17%) |
| DOOM | 30.17G | 321.7 | 1.1% | 31.3 (10%) | 60.6 (19%) |
| zlib | 5.571G | 19.9 | 0.4% | 0.0 | 19.9 (100%) |

(The QuickJS figure is inflated by `JS_CallInternal`, whose first instruction is also a loop
target, so its entry count is overstated; SQLite's `sqlite3VdbeExec` likewise.)

**Shrink-wrapping already exists.** M16 (`regalloc/wrap.rs`, after Chow, PLDI 1988) moves a
register's save to the nearest common dominator of the blocks that touch it, when that block is
not the entry, is on no cycle, and dominates every return reachable from it. In Lua's
`index2value` (592M calls) it already saves `%rbx` and `%r12` on the 4% of calls that need them.
So placement can remove at most a few percent of the remaining traffic in Lua (221M, 0.25% of
`Ir`); more in SQLite, awk and DOOM.

**Most of the cost is not placement.** In Lua, 64% of the save and restore instructions are in
`lua_geti` (2,725M) and `lua_seti` (2,659M). Their first instruction calls `index2value`, so all
five saved registers are used on every path, and no placement can skip a save. Three of the five
(`%rbx`, `%r12`, `%r13`) hold values live across that call. The other two, `%r15` and `%rbp`
(1,090M + 1,063M executed saves and restores, 2.4% of Lua's `Ir`), hold values that are live
across **no** call. They are there because their linear-scan intervals, which have no holes, cover
the `luaH_getint` call on the other arm of a branch. The allocator then counts them as crossing a
call and offers callee-saved registers first. Exact liveness (the position sets coalescing
already computes) shows they are dead at the call. `%r8` and `%r9` are free in the whole
function.

Top functions (save + restore executed, millions):

| program | function | calls (M) | save+restore | left | registers live across no call |
|---|---|---:|---:|---:|---|
| Lua | `lua_geti` | 272.5 | 2,725.1 | 0 | `%r15`, `%rbp` |
| Lua | `lua_seti` | 265.9 | 2,658.5 | 0 | `%r15`, `%rbp` |
| Lua | `luaD_precall` | 28.6 | 284.1 | 0 | – |
| Lua | `luaV_mod` | 38.0 | 152.1 | 76.1 | `%rbx`, `%r12` |
| Lua | `luaV_idiv` | 23.8 | 143.0 | 47.7 | `%r12`, `%r13` |
| SQLite | `vdbeSorterCompareInt` | 3.3 | 40.0 | 0 | 4 of 4 |
| SQLite | `vdbeRecordCompareInt` | 3.4 | 33.6 | 0 | 5 of 5 |
| awk | `u8_rune` | 4.7 | 56.1 | 28.0 | 3 of 6 |
| DOOM | `R_MakeSpans` | 8.7 | 104.9 | 17.5 | `%r12` |

Why the M16 placement fails where something is left: in `luaV_mod` the register `%rbx` is used
only on the `m % n` path, but the function's IR has two returns, and the one after the
remainder is also reached directly from the block that tests `r != 0`, which the save block does
not dominate. Restoring on the edges into such a return (or duplicating a small return block for
the predecessors the save block dominates) would handle it.

## What was tried

1. **E1, exact call crossing (kept).** When the allocator builds a value's allowed registers it
   decides whether the value is live across a call from exact liveness (the position after the
   call is in the value's live set) instead of from its hole-less interval. A value whose interval
   spans a call on the other arm of a branch, where it is dead, now prefers the caller-saved (leaf)
   registers, and the call no longer saves and restores it around itself.
2. **E2, free callee-saved registers (kept).** After linear scan and loop splits, for each
   callee-saved register that holds only values live across no call (and no M27 loop split),
   fewest values first, all of its values move to a caller-saved register that is free by exact
   liveness (all or nothing, with rollback), so the register is never saved. A register holding
   more than 64 values is left alone (compile-time bound).
3. **E3, drop the unused frame pointer (kept, restricted).** M25 drops `%rbp` only when `%rbp`
   holds a value. Once E2 frees `%rbp` in functions that save other registers, the function was
   left with `push %rbp; mov %rsp,%rbp; ... leave`. Dropping the frame pointer everywhere
   shrinks Lua's `Ir` by a further 3.4% but grows `.text` by 4% (QuickJS +5%) because large frames
   need 32-bit `%rsp` displacements where `%rbp` had 8-bit ones. The kept rule builds the frameless
   version, and keeps the frame pointer if that version has more memory operands with a
   displacement outside −128..127 than the framed one.
4. **E4, return duplication (dropped).** An `-O1` pass that copied merging return blocks into
   each predecessor, so that M16's rule "every return dominated by the save block" holds. It moved
   the saves off the entry of about 30 Lua functions, but against E3 it gained only 0.1% of Lua's
   `Ir` (SQLite 0.6%) for +3.5% `.text`.

## Results

`Ir` against M27 (callgrind, program code, same inputs), cumulative:

| Step | Lua | SQLite | DOOM | QuickJS | zlib | awk |
|---|---:|---:|---:|---:|---:|---:|
| E1 exact crossing | −0.46% | −1.64% | −0.10% | −0.67% | +0.01% | −0.23% |
| E1+E2 free callee-saved | −2.36% | −2.39% | −0.18% | −1.10% | +0.10% | −1.25% |
| +E3 frame pointer dropped always | −5.71% | −4.02% | −0.40% | −2.35% | +0.10% | −5.41% |
| +E4 return duplication | −5.81% | −4.61% | −0.40% | −2.40% | +0.10% | −5.42% |
| final before review (E1+E2+restricted E3) | −5.71% | −4.02%** | **−0.40%** | **−2.16%** | **+0.10%** | **−5.07% |
| **final, after the review fix** (`2c20378`) | **−5.69%** | **−4.02%** | **−0.40%** | **−2.16%** | **+0.10%** | **−5.07%** |

`.text` against M27: always-drop E3 +0.3% (Lua), +5.0% (QuickJS), +6.2% with E4; the final build
is −0.53% Lua, −1.62% SQLite, +0.15% DOOM, −0.80% QuickJS, −1.72% zlib, −1.89% awk.

Where Lua's instructions went (final against M27): `index2value` −1,286M (−13.5%), `lua_geti`
−1,093M, `lua_seti` −1,063M, `luaH_getshortstr` −244M, `luaV_mod` −228M (−26%), `l_alloc` −143M,
`luaV_idiv` −143M; `luaV_execute` −0.2% (its saves are executed once per call of the interpreter).
The rest of the gain is spread over small and medium functions that lose saves, the
frame-pointer push/move/`leave`, or both.

zlib is +0.10%: `adler32_z` (+3.6%, +4.5M) loses a value's `%rbp` home to E2 and gets a few
copies; it is the one regression in the six programs.

## Not done

- Placement of the saves themselves (M16's Chow-style rule) is unchanged. `lua_geti`/`lua_seti`
  still save three registers on entry because their first instruction calls `index2value`; only
  an earlier split of the live ranges around that call could remove them.
- `luaV_execute` and the other interpreter loops are untouched.
