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

## Plan

1. **E1, exact call crossing.** When the allocator builds a value's allowed registers, decide
   whether it is live across a call from exact liveness instead of its interval. A value whose
   interval spans a call it is dead at prefers the leaf (caller-saved) registers, as values that
   cross no call already do, and the call does not save or restore it. Target: `lua_geti`/
   `lua_seti` (up to 2.2G, 2.4% of Lua's `Ir`).
2. **E2, returns not dominated by the save block.** Extend M16's placement: a return block whose
   predecessors are each either dominated by the save block or unreachable from it restores on the
   edges from the dominated ones (a copy of the return block when the block is only a `ret`).
3. Measure each; keep only measured wins.
