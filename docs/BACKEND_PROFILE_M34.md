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

A BIR pass at `-O1` only, `src/backend/opt/addrsink.rs`, run last in `opt::run` when the register allocator is on. For a `PtrOff` `p = base + c` with a register base whose every use is the address of a plain (non-atomic) load or store (no phi, terminator or stored-value use), each later block that uses `p` gets its own copy `p' = base + c` just before its first use, and that block's uses read `p'`. The copy is then an ordinary same-block offset, which M12/M33 folding turns into `c(%base)` operands with no `lea`. The copy computes the same value: `base` is an SSA value whose definition dominates `p`, which dominates the use (LLVM LangRef, SSA form and `getelementptr`). A pointer is rewritten only when all of these hold, so afterwards `p` is live only in its own block:

1. every later block that uses `p` reads the base itself, so the base is already live into that block and on every path to it, and the copy lengthens its range only inside the block;
2. the blocks between `p`'s block and each such block form an acyclic region of at most 32 blocks (a backward walk from the use, stopping at the definition, crosses no retreating edge in reverse postorder), so no copy lands in a loop that `p` was outside;
3. no loop header lies between the base's definition and its last use in reverse postorder.

Rule 3 came from measurement. Without it (variants S1 to S3 below) zlib's `longest_match` ran 4% more instructions: with the copies the base `s` had more (folded) uses, so linear scan kept it in a register for its whole range, across the hot loop where it is not used, and the loop's `&s->window` pointer lost its register (one more load per iteration).

The work is linear in the size of the function (one scan for uses, reverse postorder, and at most 32 blocks walked per use block); the `cargo test --lib` scaling guard still passes.

## Candidates

- **S1 (dropped): copies into any later block no more frequent than the definition** (static block frequency). QuickJS `Ir` −3.57%, SQLite −2.46%, awk −2.49%, Lua −0.59%, DOOM −0.19%, `.text` QuickJS −3.23%, SQLite −2.39%; but zlib +2.99% (`longest_match` +4.13%). Dropped for the zlib loss.
- **S2 (dropped): acyclic region instead of frequency.** zlib still +3.33%.
- **S3 (dropped): also require the use block to read the base.** zlib +3.12%, Lua only −0.17%.
- **S4 (kept): S3 plus rule 3.** Results below.
- **Instruction-selection liveness check (dropped):** fold a later use only when the base is live there by exact liveness. Sound, but almost never applies (see above); no change on the reproducer.
- **Not done: Lua's multi-use `TValue` index** (3.2% of Lua). Folding it into each use keeps both base and index live instead of one address register, raising pressure in `luaV_execute`, the function rule 3 is meant to protect; it needs a pressure-aware decision inside the allocator.
- **Not done: in-place pointer bumps across blocks** (zlib `inflate_fast`, `longest_match`, 0.28% of zlib): they feed loop phis, so they are not address-only values.

## Result

@@RESULT@@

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
