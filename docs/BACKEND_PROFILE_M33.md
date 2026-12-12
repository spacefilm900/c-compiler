# M33 profile: store and multi-use address folding at own `-O1` (base M32, `f17c875`)

## Question

M32 left three address-mode opportunities ([docs/BACKEND_PROFILE_M32.md](BACKEND_PROFILE_M32.md), "Not done, and next"): folding an address into a store, addresses used several times, and QuickJS's frame-slot addresses kept in a register (3.3% of QuickJS instructions). Which of them can be folded soundly at `-O1`, and which pay?

## Sources

- Profile: callgrind `--dump-instr=yes` counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk) built by the M32 compiler, read by `tools/addrprof.py` (box tool, kept with the milestone notes, as in M32), and a new companion `addrtop.py` that lists the hottest individual `lea` instructions with the code around them.
- Share of executed instructions that compute an address read next by a memory operand, after M32: zlib 20.7%, Lua 13.8%, QuickJS 10.5%, SQLite 9.5%, awk 5.9%.

## What the profile showed

| Shape (M32 `-O1`) | Where | Share of program `Ir` |
|---|---|---|
| `lea N(%rbp), %rcx; mov %rax, (%rcx)` and `lea N(%rbp), %rcx; mov (%rcx), %rax` | QuickJS `JS_CallInternal` and most callers of functions returning a `JSValue` | 3.3% |
| `lea (%b,%i,s), %r` (the 16-byte `TValue` index), used by several loads and stores | Lua `luaV_execute`, `index2value` | 3.2% |
| `lea c(%r), %r; mov (%r), ...; mov ..., (%r)`: an offset in the register its base dies in, used several times | Lua `lua_geti`, `lua_seti` | ~0.7% |
| `lea ...; mov value, (%r)`: an address used only by the next store | all | ≤ 0.8% |

The QuickJS case was not address folding at all. A function returning a small struct in `%rax`:`%rdx` (System V psABI 3.2.3, "Returning of Values"; QuickJS's `JSValue` is two 8-byte fields) had its result stored to a frame slot one element at a time through `leaq N(%rbp), %rcx`, and each `extractvalue` read an element back through `%rcx` and then `%rax`: about six extra instructions per call.

## Implementation (kept)

All at `-O1` only; `-O0` never takes these paths.

1. **Stores** (`src/backend/direct.rs`, `adjacent_load_base`, `plain_access`, `direct_store`). M32's fold of an address used only by the next load (`fold_into_next_load`) also takes the store right after it, when `direct_store` emits that store: a plain integer or pointer of 1, 2, 4 or 8 bytes, not atomic, whose value is not the address. The store's value is looked up at the store's own position. If it is in a register or is a 32-bit immediate, it is stored as it is. If it needs a scratch register (a stack slot, a 64-bit constant, a symbol address), it goes through whichever of `%r10` and `%r11` the address does not read; if the address needs both (a base in `%r10` and a computed index in `%r11`), the fold is refused. The fold is also refused while any live range has holes, so that nothing can be reloaded into a register between the address and the store; that splitting (M10) is disabled, so this costs nothing today.
2. **Two-register call results** (`src/backend/call.rs`, `src/backend/isel.rs`, `direct.rs` `direct_extract`). Each element of an aggregate call result goes straight to its frame slot: when every element is an 8-byte integer or pointer, from `%rax` and `%rdx` directly; otherwise through `%rax` and `store_to`. `extractvalue` of an integer element is one load from that slot into the element's home (`direct_extract`); other element types use `load_from` on the slot operand. No `%rcx` address is formed.
3. **An offset in its base's register** (`src/backend/addr.rs`, `fold_in_place`). When the allocator gives `base + c` the register its base dies in, so that `lea c(%r), %r` would be emitted, and every use of the offset is a load or store address in its own block, nothing is emitted and each use reads `c(%r)`. The register belongs to the offset from there to its last use, so no other value writes it in between (checked again, as in `fold_away_ptr`); it is not one of `%rax`/`%rcx`/`%rdx`, so no eviction touches it; and a save around a call or at the definition saves and restores what it holds (the base), which is what the folded uses expect. Each use must still find the offset in that register, and the displacement plus and minus 16 bytes must fit a signed 32-bit field.

Soundness checks common to all three: displacements go through `Mem::sib`/`Mem::plus` (signed 32-bit, with 16 bytes of headroom for the widest piece); `%rsp` is never an index (only homes, `%r10` and `%r11` are used); a RIP-relative operand never takes an index (`Mem::with_index`); nothing between an address and its access writes the registers it reads. Each check looks at the next one or two instructions or at the offset's own uses, so the work stays linear in the size of the function; the `cargo test --lib` scaling guard still passes.

## Candidates

- **Kept: store folding.** Small: `.text` −0.01% to −0.04% (QuickJS +0.01%, where a base in `%rax` is now copied to `%r10`, a longer encoding than the `lea` it replaces); `Ir` unchanged to 0.01% on five programs, Lua −0.03% (noise from address-dependent hashing). Kept because it is never worse in instructions executed and makes most programs smaller.
- **Kept: two-register call results.** QuickJS `Ir` −3.2% with the `extractvalue` change and −4.0% once integer results are stored straight from `%rax`/`%rdx`; QuickJS `.text` −4.1%.
- **Kept: an offset in its base's register.** Lua `Ir` −0.6 points more (total −0.88%), SQLite −0.16%; `.text` smaller on every program.
- **Not done: Lua's multi-use `TValue` address** (`lea (%b,%i,8)` after the `lea` scale split, 3.2% of Lua): folding it into each use would keep base and index live instead of one address register, raising pressure in `luaV_execute`; and cross-block uses of an offset (Lua `lea 0x8(%rsi), %rdi` read in a later block) need the base to be known live there. Both are left for a later milestone.

## Result

Against M32 (`f17c875`), measured on the build of `8969965`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M33 results":

- `.text` −5.10% to −0.08%, every program smaller; largest change QuickJS.
- Callgrind `Ir` (program code): QuickJS −3.61%, SQLite −0.18%, `lua/tables` −1.47%, awk +0.00%, zlib +0.00%, DOOM +0.00%; the other Lua scripts `lua/benchmarks` −0.43%, `lua/closures` −0.39%, `lua/coroutines` +1.33%, `lua/format` −0.15%, `lua/gc` −0.47%, `lua/math` +0.29%, `lua/objects` −0.44%, `lua/strings` −0.26%.
- Wall time, 7 random layouts per build, median of 9: geomean −0.08%; beyond the layout spread: none.
- Compile time: DOOM 2.686 s → 2.683 s (−0.1%), SQLite 4.983 s → 4.889 s (−1.9%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.19× → 1.17× by medians.
- Gates: all 16 pass on `8969965`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M32 on 716 files.

## References

1. Intel Corporation. *Intel 64 and IA-32 Architectures Software Developer's Manual*, combined volumes (version 093 was current at the PR #124 audit; the edition consulted for M33 was not separately recorded). Volume 1, 3.7.5, "Specifying an Offset" (base, index, scale, displacement); volume 2, instruction set reference, MOV and LEA; volume 2, 2.2.1.6, RIP-relative addressing (no index register). https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html.
   *Used for:* the memory operand forms the folds produce, the signed 32-bit displacement, and the rule that a RIP-relative operand takes no index. Milestone M33, branch `backend-m33` → `own-backend`. Already listed in `docs/REFERENCES.md` on `main` (M3).
2. Advanced Micro Devices. *AMD64 Architecture Programmer's Manual*, Volume 1: Application Programming, publication 24592, revision 3.25; and Volume 3: General-Purpose and System Instructions, publication 24594, section 1.7 (RIP-relative addressing). https://docs.amd.com/.
   *Used for:* the same addressing-mode rules, cross-checked. Milestone M33, branch `backend-m33`. Volume 1 is already on `main` (M4); Volume 3 was first used in M32 and must be added to `docs/REFERENCES.md` when `own-backend` reaches `main`.
3. H. J. Lu, Michael Matz, Milind Girkar, Jan Hubička, Andreas Jaeger and Mark Mitchell (editors). *System V Application Binary Interface, AMD64 Architecture Processor Supplement (With LP64 and ILP32 Programming Models)*, version 1.0, 12 March 2025. Section 3.2.3, "Parameter Passing", "Returning of Values" (a class-INTEGER eightbyte returned in the next of `%rax`, `%rdx`; class SSE in `%xmm0`, `%xmm1`). https://gitlab.com/x86-psABIs/x86-64-ABI.
   *Used for:* which register holds each element of a two-register aggregate call result, stored straight to its slot. Milestone M33, branch `backend-m33`. Already listed in `docs/REFERENCES.md` on `main` (the same version as docs/BACKEND_DESIGN.md section 7).
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind" (`--dump-instr=yes`, `--collect-jumps=yes`). https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* per-instruction execution counts in the profile and the taken-branch counts. (As in M31 and M32.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 and M32.)
