# M32 profile: address-mode folding at own `-O1` (base M31, `311a7a5`)

## Question

Where does own `-O1` still compute an address in a separate instruction that an x86-64 memory operand (`disp(base, index, scale)`) could absorb, and which of those cases can be folded soundly and profitably? Address folding already existed (M12, M14, M18, M21, M28; `src/backend/addr.rs`): an address used only by loads and stores of its own block, with its base and index in stable registers, folds into them. M32 measures what is left.

## Sources

- Profile: callgrind `--dump-instr=yes` counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk) built by the M31 compiler, read by `tools/addrprof.py` (box tool, kept with the milestone notes): every executed instruction that writes a general register whose next read, within four instructions and before any jump, is the base or index of a memory operand.
- Share of all executed instructions that are such address computations: zlib 24.1%, Lua 13.2%, QuickJS 10.7%, SQLite 9.8%, awk 6.4%, DOOM 5.7%.

## What the profile showed

| Shape (M31 `-O1`) | Where | Share of program `Ir` |
|---|---|---|
| `mov slot, %r10; lea (%r10,%i,2), %r; movzwl (%r), ...`: spilled base, address used once by the next load | zlib `longest_match` | 3.8% |
| `imul $16, %i, %r11; lea (%b,%r11,1), %r`: element size 16 (Lua `TValue`) is not a SIB scale | Lua `luaV_execute` | 3.3% |
| `lea sym(%rip), %r10; lea (%r10,%i,8), %r; mov (%r), ...`: RIP-relative addressing takes no index register | Lua dispatch table, DOOM `cmap_to_fb` | 1.6%, 1.2% |
| `lea (%b,%i,s), %r` used by several loads or in other blocks | all | 1–5% |
| `and $0x7f, %i` before indexing (the index itself) | Lua | 1.6% (not foldable) |

## Implementation (kept)

`src/backend/direct.rs`, `-O1` only; `-O0` never takes these paths.

1. **Scales a×b.** A `PtrIndex` scale that is a product a×b with a in {2, 3, 5, 9} and b in {1, 2, 4, 8} (`lea_scale_split`: 3, 5, 6, 9, 10, 12, 16, 18, 20, 24, 36, 40, 72, ...) multiplies the index by a with one `lea (i,i,a-1)` and leaves b to the addressing mode, instead of `imul`. Both compute the product modulo 2^64 (the index is first sign-extended to 64 bits, as before), and nothing reads the flags `imul` would have set, so the address is identical; `lea` has a one-cycle latency where `imul` has three (Intel SDM vol. 2, LEA and IMUL). Other scales (48, 64, ...) keep `imul`.
2. **Address used only by the next load** (`fold_into_next_load`). When a `PtrIndex` has exactly one use and that use is the load right after it, or a constant offset (`PtrOff`) used only by the load right after that, no address is materialised: the base is read from its home register (not `%rax`/`%rcx`/`%rdx`, which a load may evict) or loaded into `%r10` (from its frame slot, as `sym(%rip)`, or from the GOT); the index stays in its own 64-bit home when the scale is 1, 2, 4 or 8, and otherwise goes to `%r11` (sign-extended, and multiplied by a for a split scale). The load then reads `disp(base,index,scale)`. This also covers the RIP-relative case without a new value in the register allocator. Stores are left as before, because a store may move its value through `%r10` first.

Soundness: the displacement is added with `Mem::plus`, which refuses the fold unless the sum fits a signed 32-bit field; `%rsp` is never an index (it is never a home and `%r10`/`%r11` are the only scratch indices); a RIP-relative operand never gets an index (`Mem::with_index` refuses it); between the address and the load nothing is emitted (the offset folds), and a load's pattern only evicts `%rax`/`%rcx`/`%rdx` before reading its address, so `%r10` and `%r11` still hold the base and index. The work is constant per instruction (it looks at the next two instructions only), so compile time stays linear.

## Candidates

- **Dropped: a separate value for a local symbol base** (an `-O1` pass giving `PtrIndex sym, i` a `PtrOff sym, 0` base before it). The dispatch load folded as planned, but the extra short-lived value changed register assignment in `luaV_execute`: `xchg` executions went from 5M to 67M and moves rose by 53M; Lua `Ir` +0.12% in total. Replaced by item 2, which uses `%r10` and adds no value.
- **Kept: items 1 and 2** (screened as `v3`): callgrind `Ir` against M31 zlib −4.13%, Lua −0.69% (math −1.87%, benchmarks −1.17%, coroutines +0.38%, objects +0.44%), awk −0.78%, SQLite −0.60%, QuickJS −0.46%, DOOM −0.10%; `.text` −0.08% to −0.33%; 5-layout wall screen (median of 5) geomean −0.96%, zlib −9.5%, every other workload within its layout spread. Kept.

## Result

Against M31 (`311a7a5`), measured on the build of `e9f9fda` (same code as `9c4cb58`); full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M32 results":

- `.text` −0.08% (QuickJS) to −0.33% (zlib), every program smaller.
- Callgrind `Ir` (program code) lower on every workload: zlib −4.10%, `lua/math` −2.08%, `lua/benchmarks` −0.95%, SQLite −0.57%, awk −0.45%, QuickJS −0.41%, DOOM −0.10%; taken branches unchanged to within 0.5%.
- Wall time, 7 random layouts per build, median of 9: geomean −0.95%; zlib −8.0% (beyond its 3.5–4.1% layout spread); every other workload within its spread (`lua/strings` +1.7%, `lua/coroutines` +1.1%, `lua/benchmarks` −1.9%).
- Compile time within noise (DOOM −2.5%, SQLite −2.3%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.19× → 1.20× by medians; geomean +1.2% by medians (one outlier, `lua/format.lua` +30.3%) and −1.0% by the fastest samples, i.e. single-layout noise.
- `f6504d9` (a `clippy` fix) and `9c4cb58` (review: no fold through an offset whose load pieces could leave the 32-bit displacement) emit byte-identical `-O1` assembly for the six programs (146 files), so the numbers hold for `9c4cb58`, the last `src/` change.
- Gates: all 16 pass on `9c4cb58` (details in [docs/BACKEND_PERF.md](BACKEND_PERF.md)); Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M31 on 714 files.

## Not done, and next

- Folding into stores (needs the store patterns to take their value through a register other than `%r10`).
- Addresses used by several loads, or in several blocks, still take a `lea` (no instruction saved by folding a single use while the `lea` stays).
- Frame-slot addresses kept in a register (QuickJS `JS_CallInternal`, `lea frame -> load/store`, 3.3% of QuickJS) were not examined in detail.

## References

1. Intel Corporation. *Intel 64 and IA-32 Architectures Software Developer's Manual*, combined volumes (version 093 was current at the PR #124 audit; edition consulted for M32 not separately recorded). Volume 2: instruction set reference, LEA and IMUL; section 2.2.1.6, RIP-relative addressing (no index register); volume 1, 3.7.5, specifying an offset (base, index, scale, displacement). https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html.
   *Used for:* the scale split (lea computes base + index×scale + displacement modulo 2^64 without changing flags), the restriction that a RIP-relative operand has no index, and the signed 32-bit displacement. Milestone M32, branch `backend-m32` → `own-backend`. Already listed in `docs/REFERENCES.md` on `main` (M3).
2. Advanced Micro Devices. *AMD64 Architecture Programmer's Manual*, Volume 1: Application Programming, publication 24592, revision 3.25; and Volume 3: General-Purpose and System Instructions, publication 24594, section 1.7 (RIP-relative addressing). https://docs.amd.com/.
   *Used for:* the same addressing-mode rules, cross-checked. Milestone M32, branch `backend-m32`. Volume 1 is already listed on `main` (M4); Volume 3 is new and must be added to `docs/REFERENCES.md` when `own-backend` reaches `main`.
3. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind" (`--dump-instr=yes`). https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* per-instruction execution counts in the profile. (As in M31.)
4. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31.)
