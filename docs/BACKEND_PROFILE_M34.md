# M34 profile: cross-block constant-offset folding at own `-O1` (base M33, `d9d39cd`)

## Question

M33 folded a constant offset `base + c` into its loads and stores only when every use was in the offset's own block ([docs/BACKEND_PROFILE_M33.md](BACKEND_PROFILE_M33.md), "Not done"). Where is the remaining address arithmetic whose uses cross a block boundary, and can it be folded soundly without raising register pressure?

## Sources

- Profile: callgrind `--dump-instr=yes` counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk) built by the M33 compiler, read by a new box tool `xblock.py` (kept with the milestone notes, as in M32 and M33). For every executed `lea c(%b), %r` without an index it follows the code forward (through conditional branches and jumps, up to 24 instructions) to the first read of `%r`, and classifies it as a memory base read in the same block or in a later one.
- The M32/M33 tools `addrprof.py`, `addrtop.py` and `fndelta.py` (per-function `Ir` deltas).

## What the profile showed

| Shape (M33 `-O1`) | Where | Executions of the `lea` |
|---|---|---|
| `lea 8(%rsi), %rdi`, read in its block and again in the next one | Lua `lua_geti`, `lua_seti` (`&slot->tt_`) | about 0.8G, ~1% of Lua `Ir` |
| `lea c(%b), %r` whose first read is in a later block | Lua 0.24%, zlib 0.28% (pointer bumps in place, which feed a phi), others < 0.1% | small |
| Lua's multi-use 16-byte `TValue` index (`lea (%b,%i,8)`) | Lua `luaV_execute`, `index2value` | 3.2% of Lua `Ir` (unchanged from M33) |

The largest cross-block cost was hidden in the "same block" bucket: an offset whose first use is in its own block but which is also used in a later one, so M33's same-block rule refused it everywhere. The obvious fix at instruction selection, folding the later use when the base's register still holds the base, almost never applies: in the later block the base is usually dead by the time of the use, so the allocator has already given its register to another value (in `lua_geti`, `leaq 8(%r8), %rsi` reuses the base's register just before `movzbl (%rdi)`). That variant was written, measured to change nothing, and removed. The base has to be kept live up to the use, which means deciding before register allocation.

## Implementation (kept)

A BIR pass at `-O1` only, `src/backend/opt/addrsink.rs`, run last in `opt::run` when the register allocator is on. For a `PtrOff` `p = base + c` with a register base whose every use is the address of a plain (non-atomic) load or store (no phi, terminator or stored-value use), each later block that uses `p` gets its own copy `p' = base + c` just before its first use, and that block's uses read `p'`. The copy is then an ordinary same-block offset, which M12/M33 folding turns into `c(%base)` operands with no `lea`. The copy computes the same value: `base` is an SSA value whose definition dominates `p`, which dominates the use (LLVM LangRef, SSA form and `getelementptr`). A pointer is rewritten only when every one of its later use blocks qualifies (so afterwards `p` is live only in its own block), under two rules ("freq-live"):

1. **Frequency.** Every later use block runs at most as often as `p`'s block by static block frequency (`regalloc::cost::block_freqs`, M30): no loop-invariant address is moved back into its loop, and a copy that does not fold runs no more often than the original `lea`.
2. **No idle loop crossed** (`idle_loop_crossed`). After the copies, the base must not be live on entry to any loop that does not read it. The live-in blocks are found exactly, by walking predecessors back from every block that reads the base (a phi use counts in its incoming block, and each copy's block counts too) and stopping at the base's definition; each loop header among them must belong to a natural loop that reads the base. A walk of more than 4,096 blocks, or a loop of more than 256 blocks, counts as crossing (the copy is refused).

Rule 2 comes from measurement. A copy keeps the base live up to it, and with more (folded) uses linear scan prefers to keep the base in a register over its whole interval (Poletto and Sarkar), loops included. When a hot loop never reads the base, the loop's own values lose their registers: zlib's `longest_match` kept `s` in a register across its match loop, and `&s->window` was then reloaded from the stack every iteration (+3% to +7% instructions for the variants without the rule). A loop that reads the base needs it in a register anyway.

The work is linear in the size of the function for each base (one backward walk, bounded), and memoised per base; the `cargo test --lib` scaling guard still passes.

## Candidates

Callgrind `Ir` of the whole program code against M33 (`d9d39cd`); a dash means not measured for that variant. Variants S6 and later were selected by a temporary environment switch (measurement only, removed before the final commit).

| Variant | Rules | zlib | QuickJS | Others |
|---|---|---|---|---|
| S1 | frequency, each block on its own | +2.99% | −3.57% | SQLite −2.46%, awk −2.49%, Lua −0.59%, DOOM −0.19% |
| S2 | acyclic region (no loop between the address and the use, at most 32 blocks) | +3.33% | – | – |
| S3 | S2 + the use block reads the base | +3.12% | – | Lua −0.17% |
| S4 | S3 + no loop header in the base's reverse-postorder span | −0.00% | −0.45% | Lua −0.10% |
| S5 | S3 + only loops in that span that do not read the base | −0.12% | −0.50% | – |
| no-cycle | acyclic region only | – | −1.42% | – |
| S1 all-or-nothing | frequency, every later block or none | +6.98% | −3.80% | – |
| **freq-live (kept)** | frequency + no idle loop crossed (exact liveness) | **−0.20%** | **−1.14%** | see Result |

- **Dropped: S1 and its all-or-nothing form.** The largest QuickJS gain (in `JS_CallInternal`, −6.96%, and `lre_exec_backtrack`), but zlib +3% to +7%; both look like linear-scan side effects (see rule 2).
- **Dropped: S2 to S5 and no-cycle.** Each protects zlib but gives up most of QuickJS's gain; the acyclic-region rule alone removes most of it, and the exact-liveness form of the loop rule measured the same as the reverse-postorder span.
- **Dropped: an instruction-selection liveness check** (fold a later use only when the base is live there by exact liveness). Sound, but almost never applies: in the later block the base is usually already dead (see above).
- **Not done: Lua's multi-use `TValue` index** (3.2% of Lua). Folding it into each use keeps both base and index live instead of one address register, raising pressure in `luaV_execute`; it needs a pressure-aware decision inside the allocator.
- **Not done: in-place pointer bumps across blocks** (zlib `inflate_fast`, `longest_match`, 0.28% of zlib): they feed loop phis, so they are not address-only values.
- **Also for M35:** place a phi-copy block that serves only a cold edge out of line, so the hot path falls through (the `lua/tables` taken-branch increase above).
- **Next (M35):** recovering S1's QuickJS gain cleanly needs the allocator to split a value's interval around a loop that does not use it, so a base with more uses no longer holds a register through such a loop.

## Result

Against M33 (`d9d39cd`), measured on the build of `90cabb2`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M34 results":

- `.text` −2.43% to −0.31%, every program smaller; largest change QuickJS.
- Callgrind `Ir` (program code): awk −2.24%, SQLite −1.58%, QuickJS −1.14%, DOOM −0.18%, zlib −0.20%; Lua scripts `lua/benchmarks` −0.28%, `lua/closures` −0.13%, `lua/coroutines` −0.88%, `lua/format` −1.95%, `lua/gc` −1.20%, `lua/math` −0.28%, `lua/objects` −2.04%, `lua/strings` −1.21%, `lua/tables` −0.10%.
- Wall time, 7 random layouts per build, median of 9: geomean −0.45%; beyond the layout spread: none.
- Compile time: DOOM 2.646 s → 2.676 s (+1.1%), SQLite 5.004 s → 4.953 s (−1.0%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.20× → 1.19× by medians.
- Taken branches (conditional taken plus jumps): unchanged within 2% everywhere except `lua/tables`, +32% (1652M → 2188M), all of it in `lua_geti` and `lua_seti` (the phi copy for the cold path now has its own block, so the hot path jumps to the value copy where M33 fell through). Wall time for that script is within the layout spread (+0.2%, spreads 7% and 10%). Not fixed in M34.
- Gates: all 16 pass on `90cabb2`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M33 on 717 files.

## References

1. Intel Corporation. *Intel 64 and IA-32 Architectures Software Developer's Manual*, combined volumes (version 093 was current at the PR #124 audit; the edition consulted for M34 was not separately recorded). Volume 1, 3.7.5, "Specifying an Offset" (base, index, scale, signed 32-bit displacement); volume 2, instruction set reference, MOV and LEA. https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html.
   *Used for:* the memory operand forms the copies fold into and the signed 32-bit displacement limit. Milestone M34, branch `backend-m34` → `own-backend`. Already listed in `docs/REFERENCES.md` on `main` (M3).
2. Advanced Micro Devices. *AMD64 Architecture Programmer's Manual*, Volume 1: Application Programming, publication 24592, revision 3.25; and Volume 3: General-Purpose and System Instructions, publication 24594. https://docs.amd.com/.
   *Used for:* the same addressing-mode rules, cross-checked. Milestone M34, branch `backend-m34`. Volume 1 is already on `main` (M4); Volume 3 was first used in M32 and must be added to `docs/REFERENCES.md` when `own-backend` reaches `main`.
3. LLVM Project. *LLVM Language Reference Manual* (LLVM 18), "Introduction" (static single assignment form) and "'`getelementptr`' Instruction". https://llvm.org/docs/LangRef.html.
   *Used for:* why a copy of `base + c` placed where the original is available computes the same address. Already listed in `docs/REFERENCES.md` on `main`.
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind" (`--dump-instr=yes`, `--collect-jumps=yes`). https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* per-instruction execution counts in the profile and the taken-branch counts. (As in M31 to M33.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M33.)
6. Massimiliano Poletto and Vivek Sarkar. "Linear Scan Register Allocation". *ACM Transactions on Programming Languages and Systems* 21(5), 1999, pages 895–913. doi:10.1145/330249.330250.
   *Used for:* why a value with more uses keeps its register over its whole interval, loops included (rule 3). Already cited by `src/backend/regalloc/mod.rs`.
