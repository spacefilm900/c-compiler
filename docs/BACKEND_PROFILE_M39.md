# M39 profile: multiply selection, scalar replacement of small aggregates and load elimination at own `-O1` (base M38, `d875340`)

## Question

M38 ([docs/BACKEND_PROFILE_M38.md](BACKEND_PROFILE_M38.md)) left two kinds of cost in its profile. First, a product by a constant was always the two-address `imul $k, r`, so when its source stayed live the allocator copied it first: awk's `lookup` rose 6% because its hash loop gained `movq %r9, %r12` before `imull $31`. Second, nothing in the back end's IR removed a memory reload: DOOM's `cmap_to_fb` kept a four-byte `struct color` in a stack slot and read it three times per pixel, and read `s_Fb.bits_per_pixel` again for each test. Can instruction selection use the three-operand multiply (or one `lea`), and can the optimiser keep small aggregates in registers and reuse loads, soundly with respect to stores through pointers, calls and `volatile`, without costing compile time and with `-O0` unchanged? And do SQLite's `moveToRoot` (+6.4% after M38), QuickJS's `JS_ValueToAtom` (+4.6%) and Lua's `luaD_precall` (+1.3%) share awk's cause?

## Sources

- Callgrind `Ir` and taken-branch counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk), as in M31 to M38.
- The own `-O1` assembly of awk's `lookup` (`tran.c`), DOOM's `cmap_to_fb` (`i_video.c`), zlib's `longest_match`, SQLite's `moveToRoot` and QuickJS's `JS_ValueToAtom`, from the M38 compiler and each candidate.
- Callgrind of the compiler itself compiling sqlite3.c (own `-O1`, `-S`), with self and caller costs per function.
- Wall time over 7 random link orders per build, median of 9 samples each (`lspread.py`, as in M29 to M38).
- The instruction descriptions of `LEA` and `IMUL` in the Intel SDM, volume 2, and the LLVM Language Reference's `llvm.memcpy` / `llvm.memmove` intrinsics.

## What the profile showed

**awk `lookup`.** The hash loop at M38 loads `*s` twice per character (once in the loop test, once in the body) and copies the running hash before the two-address multiply:

```
.LBB851_8:
	movsbl (%rdi), %r13d
	movq %r9, %r12
	imull $31, %r12d, %r12d
	leal (%r13,%r12), %r9d
.LBB851_9:
	leaq 1(%rdi), %rdi
	movsbl (%rdi), %r12d
	testl %r12d, %r12d
	jne .LBB851_8
```

M39 multiplies from the source register and reuses the character the loop test loaded:

```
.LBB851_8:
	imull $31, %r9d, %r12d
	leal (%r13,%r12), %r9d
.LBB851_9:
	leaq 1(%rdi), %rdi
	movsbl (%rdi), %r13d
	testl %r13d, %r13d
	jne .LBB851_8
```

**DOOM `cmap_to_fb`.** `struct color c = colors[*in]` reached the back end as a stack object filled by a four-byte `llvm.memmove` and read field by field, so it lived in `92(%rsp)` and was reloaded three times per pixel. Scalar replacement turns it into one `movl (%r10,%rdi,4), %esi` kept in a register, and load elimination reuses `s_Fb+16` (an internal global whose address is only ever loaded from or stored to) for the second test. The function's frame shrinks from 104 to 88 bytes and its stack references from 75 to 63. `fb_scaling` is still reloaded in the inner loops: it is an external global, and the 32-bit stores through `out` may change it, so keeping it would be wrong without better alias information.

**The other three regressions.** Only Lua's `luaD_precall` shares awk's cause: at M38 it copies a register before each of its three `imulq $24` instructions (`movq %rdi, %rdx; imulq $24, %rdx, %rdx`); with the three-operand form and load elimination it is −5.6% against M38. SQLite's `moveToRoot` and QuickJS's `JS_ValueToAtom` contain no multiply at all, so their M38 regressions came from elsewhere (register allocation). `JS_ValueToAtom` is +0.6% against M38 in the final build; `moveToRoot` is +2.1% against M38: its assembly differs from M38's only by one load fewer and a different register assignment, so the cost is allocation, not a missing optimisation (a candidate for M40).

## Implementation (kept)

1. **Multiply by a constant** (`src/backend/direct.rs` `mul_imm`). A product of a register or stack operand by an immediate is one `lea (r,r,k−1)` for 3, 5 and 9 at 4 and 8 bytes from a register, and otherwise the three-operand `imul{w,l,q} $k, src, dst` (16 bits at least; SDM vol. 2, "LEA", "IMUL"). Coalescing (`regalloc/coalesce.rs`) no longer makes such a product an operation pair with its source, since it needs no shared register.
2. **Scalar replacement of small aggregates** (new `src/backend/opt/sra.rs`, before `mem2reg`). An entry-block `alloca` of at most 64 bytes whose address never escapes, used only by scalar loads and stores at constant offsets (i8 to i64, pointers, f32, f64), by whole-object non-volatile `llvm.memcpy`/`llvm.memmove` in or out and by whole-object zeroing, is split into one slot per field. Fields must be equal or disjoint, and must cover every byte if the object is copied out. A copy between two such objects splits the destination first and defers the source. Functions that call `setjmp` are left alone. `mem2reg` then promotes the new slots.
3. **Load elimination** (new `src/backend/opt/loadelim.rs`, after `gvn` in each round). Walking blocks in reverse postorder, each block starts from the intersection of its predecessors' available loads and stores (empty after a back edge or an unvisited predecessor; at most 32 entries). A later non-volatile load of the same address, type and size reuses the value. An address is a base (a local slot, a distinct global, a register, or unknown) plus a constant offset; two locations may alias unless their bases are provably different or their byte ranges are disjoint on the same base (N1570 6.5.6p8). A store kills every entry it may alias. Calls, atomics and fences keep only constant values of locals whose address never escapes. A value forwarded from a store is not reused across a call (it would lengthen its live range across the call, which cost QuickJS's `JS_ValueToAtom` 14.7% in candidate E3). Internal globals whose address is used only as a load or store address anywhere in the module are distinct from every pointer.
4. **Narrow spill reloads** (`isel.rs` `Gen::load`). At `-O1` a spilled value of 1, 2 or 4 bytes is stored with its own width; it is now also reloaded with its own width (`movzbl`, `movzwl`, `movl`) instead of `movq`. An 8-byte load of a slot that a narrower store has just written cannot take its data from that store and waits until the store has completed. This was found through SQLite's wall time (below). `-O0` is unchanged.
5. **Compile time.** The two new passes and the extra rounds they cause cost 4.8% of compiling sqlite3.c at first (E7). The new passes now exit early on functions with fewer than two memory accesses, use the fast hasher and move block states instead of copying them (+3.2%). The compiler's own profile then showed the standard library's SipHash at about 2.9 G instructions inclusive, mostly in the optimiser (`gvn`, `constfold`, `mem2reg`) and the IR reader; moving those maps to the back end's existing fast hasher (M18) leaves the output byte-identical and brings the total below M38's.
6. **Tests.** `opt/tests.rs`: three SRA tests and three load-elimination tests (a dominating load and a stored value reused; loads that may see a new value kept; a private local kept across calls and stores through pointers). `codegen_tests.rs` `m39_mul`: a live source is not copied before its product; ×3, ×5, ×9 are one `lea`; a 16-bit product uses `imulw`. `tests/backend/m39_loads.c` (header-free; output matches Clang) with `m39_loads` and `m39_load_counts`, which counts loads in the assembly: the hash loop loads its character once, the `cmap_to_fb` shape has no stack traffic and one global load, a call or a `volatile` access keeps its reloads, a struct copied then changed keeps no stack slot, and `press` (sixteen 32-bit values live round a loop) reloads its 4-byte spills with 4-byte loads (the first M39 build failed this check on 8 of its 9 spill slots).

**Existing tests changed** (both legitimate improvements): `opt::tests::levels_and_pass_lists` lists the two new passes `sra` and `loadelim`; `register_aware_selection_at_o1` now expects `leal (%rdi,%rdi,2)` for a product by 3 instead of `imull $3`; `m38_phi_moves` expects 2 register moves instead of 3 in its row loop (the copy before `y1*320` is gone).

## Two wall-time results explained

The first final build (`4a55546`) showed two wall-time changes that its instruction counts did not explain: QuickJS −27.8% with `Ir` −3.6%, and SQLite +5.4% (beyond the 2.8% layout spread) with `Ir` −0.57%. (The final build, which includes the fix below, measures QuickJS −39.8% and SQLite −1.0%; the only difference between the two builds is the narrow-reload commit.) Both are store-forwarding stalls: a load that reads bytes a recent store wrote, but is wider than that store or covers more than one store, cannot take its data from the store buffer and waits for the stores to complete. Callgrind counts instructions, not these waits.

**QuickJS: a stall removed, not work skipped.** The workload's output is byte-identical (54 bytes, the same MD5) and its exit status is 0 for the M38 build, the M39 build and a Clang `-O2` build of the same LLVM IR. Timing each part of the workload separately (3 repetitions each) shows the interpreter-bound parts about twice as fast and the regular-expression part unchanged: `fib` 69 → 33 ms, sort 474 → 234, objects 366 → 213, `Map` 156 → 74, floating point 456 → 247, strings and regular expressions 902 → 943 (Clang `-O2`: 13, 88, 83, 37, 76, 531). At M38, QuickJS's 16-byte `JSValue` temporaries were built in a stack slot by two 8-byte stores and then copied out with one 16-byte `movdqu` load of the same slot, for example in `JS_CallInternal`'s dispatch loop:

```
	movq %rdi, -4672(%rbp)
	movq -8664(%rbp), %rdi
	movq %rdi, -4664(%rbp)
	leaq 16(%r14), %rdi
	movdqu -4672(%rbp), %xmm0
	movdqu %xmm0, (%r14)
```

Scalar replacement keeps those temporaries in registers. Counting the 16-byte frame loads that a narrower store to the same bytes wrote within the previous 12 instructions (a static count, not a profile): 2,213 in `quickjs.c` at M38 (190 in `JS_CallInternal`), 519 in M39 (24).

**SQLite: a stall added, then fixed.** The output is the same for both builds. Shifting the whole of `sqlite3.o`'s code by 16, 32 or 48 bytes left M39 3–5% slower at every shift, so it was not code alignment. A cache and branch simulation (Cachegrind) showed M39 with fewer instruction-cache misses (4.5 M against 12.2 M), the same data-cache misses and fewer mispredicted branches. With load elimination off the build was as fast as M38, and turning it off one function at a time (a temporary switch, since removed) found `checkTreePage`, into which `btreeHeapPull`'s heap loop is inlined. Load elimination removed two loads there; the extra register pressure spilled a 32-bit index, stored with `movl %r9d, 240(%rsp)` and read back on the next iteration by the phi copy as `movq 240(%rsp), %rdi`, an 8-byte load of a 4-byte store. Item 4 above fixes this for every narrow spill: over `sqlite3.c`, frame loads that overlap a recent narrower or differently placed store fall from 359 to 18, and the SQLite workload went from +6.7% to −2.7% against M38 in an interleaved run of 11 samples.

## Candidates

Callgrind `Ir` against M38 (`d875340`), in percent, program code only (Lua: the nine scripts together), selected by temporary environment switches removed before the final commit. All candidates include the multiply selection and SRA.

| Candidate | Lua | SQLite | QuickJS | awk | zlib | DOOM |
|---|---|---|---|---|---|---|
| E3: load elimination reuses any value | −1.30 | −0.47 | −3.49 | −1.72 | +3.24 | −5.28 |
| E4: E3, and no operation pair for a product by an immediate | −1.21 | −0.48 | −3.49 | −1.72 | +3.24 | −5.28 |
| E6: E4, and no value reused across a call | −0.32 | −1.19 | −3.72 | −1.55 | +3.26 | − |
| **E7 (kept): E4, and no store-forwarded value reused across a call** | **−1.26** | **−0.57** | **−3.60** | **−1.72** | **+3.24** | **−5.28** |

E6 had the best SQLite figure but gave up most of Lua's gain; E7 keeps Lua's and removes E3's `JS_ValueToAtom` regression (+14.7% → +0.6%). The compile-time variants (round-0-only load elimination; load elimination not asking for another round) changed the assembly of 3 and 7 files and were not needed once the hashing was fixed; the first final build's `-O1` assembly was byte-identical to E7's on all 149 sources of the six programs; the final build adds the narrow reloads of item 4.

**zlib +3.24%, disclosed.** zlib's `longest_match` is +5.05% (+197 M instructions). Bisecting: with load elimination off zlib is +0.01%; with SRA off still +3.23%; with load elimination everywhere except `longest_match` −0.53%. A single reuse there (`s->strstart` loaded once instead of twice in the entry block) changes the allocation of the chain loop: the `and` result lands in callee-saved `%r15` while `cur_match` is a phi in `%rsi`, and since an operation pair never trades a callee-saved register for a caller-saved one, a `movq %rsi, %r15` appears inside the loop. Limiting how far loads are reused did not help. The fix belongs in the coalescer (let an operation pair leave a callee-saved register when no member is live across a call), which is proposed for M40.

## Result

Against M38 (`d875340`), measured on the build of `09bd005`, the last commit that changes `src/`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M39 results":

- Callgrind `Ir` (program code): Lua scripts together −1.30% (`benchmarks` −0.77%, `closures` +0.57%, `coroutines` −0.55%, `format` −0.53%, `gc` −1.46%, `math` −0.23%, `objects` −0.78%, `strings` −0.12%, `tables` −2.08%), SQLite −0.52%, QuickJS −3.61%, awk −1.72%, **zlib +3.24%**, DOOM −5.28%.
- Taken branches: within ±2.6% on every workload (QuickJS −0.75%, zlib −0.60%, SQLite +0.15%, DOOM +0.09%).
- `.text`: lua −0.87%, SQLite −1.79%, DOOM −3.60%, QuickJS −4.81%, zlib −2.96%, awk −2.48%.
- Wall time, 7 random layouts per build, median of 9: geomean −4.35%. Beyond both builds' layout spread: QuickJS −39.8%, DOOM −5.1% (six of seven layouts are faster than every M38 layout; the seventh overlaps); every other change is within its spread, including SQLite −1.0%.
- Compile time: compiling sqlite3.c (own `-O1`, `-S`) takes 32.962 G instructions under callgrind (final build, `09bd005`) against M38's 33.188 G (−0.68%), inside the +1% budget (callgrind instruction count is the authoritative figure). Timed compile medians are noisy on this machine. `ctime.py`, own `-O1`, M38 and M39 interleaved: first build (`4a55546`-era, 5 rounds) DOOM 3.140 s → 3.149 s (+0.3%), SQLite 6.016 s → 6.073 s (+0.9%); final build, 5 rounds: DOOM 3.569 s → 3.379 s (−5.3%), SQLite 6.723 s → 6.953 s (+3.4%); a second 5-round run: DOOM 3.193 s → 3.288 s (+3.0%), SQLite 6.267 s → 6.528 s (+4.2%); 11 rounds, no stalls: DOOM 3.180 s → 3.243 s (+2.0%), SQLite 6.184 s → 6.261 s (+1.2%). The medians scatter by about ±3% from run to run, so their sign is not reliable; the instruction count above is the sharp measure and shows the compiler doing less work. Honest summary: compile time is flat to slightly slower by wall clock (up to about +2% over 11 rounds), −0.68% by instructions; the budget is met by instruction count and not demonstrated by the timed medians.
- `own_big_bench` (one layout): geomean −3.3% by medians (−2.0% fastest), own `-O1` / llvm `-O2` 1.21× → 1.15×.
- awk `lookup` −11.41%; DOOM `cmap_to_fb` −8.15%; Lua `luaD_precall` −5.82%; SQLite `moveToRoot` +0.00% (it was +2.1% in the first build); QuickJS `JS_ValueToAtom` +0.61%.
- Gates: all 16 pass on `09bd005`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M38 on 722 files.

**Regressions, stated plainly.**

- **zlib +3.24% `Ir`** (`longest_match` +5.05%), explained above and not fixed: one removed reload changes the allocation of the chain loop. Wall time is unchanged (+0.3%, inside its 2.4% spread).
- `sqlite3VdbeExec` +1.84% `Ir` (+23 M of 4.0 G); SQLite as a whole is −0.52%.
- Lua `closures` +0.57% `Ir`; `luaH_getshortstr` is +19% in the first build's run and depends on string-hash addresses (as M32 to M38 noted), so a few tenths of a percent in one Lua script is not reliable.

**Reading the result.** The instruction counts understate M39. The first final build's SQLite and QuickJS wall times moved by amounts their instruction counts could not explain, and both turned out to be store-forwarding stalls: scalar replacement removed a large family of them in QuickJS (−27.8% in the first build), narrow spill reloads removed another and fixed an added one in SQLite (QuickJS −39.8% and SQLite −1.0% in the final build; the only difference between the two builds is `09bd005`). The QuickJS gain is therefore a property of how its 16-byte values were copied, not a general 40%: the other programs move by ±5%. Load elimination costs nothing in compile time once the optimiser's hash maps use the fast hasher.

**Suggested M40.** (1) Let operation-pair coalescing move a value out of a callee-saved register when it is not live across a call (zlib `longest_match`). (2) Scalar replacement and load elimination of aggregate-typed loads and stores such as QuickJS's `{i64, i64}` `JSValue`, and copying the 519 remaining narrow-store/wide-load slots in QuickJS with 8-byte moves. (3) Loop-invariant motion of loads that load elimination can prove unchanged. (4) The allocation difference in SQLite's `sqlite3VdbeExec`.

## References

1. Etienne Morel and Claude Renvoise. "Global Optimization by Suppression of Partial Redundancies". *Communications of the ACM* 22(2), 1979, pages 96–103. doi:10.1145/359060.359069.
   *Used for:* the idea of available expressions over the control-flow graph, the intersection over predecessors that load elimination uses for loads and stores.
2. Raymond Lo, Fred Chow, Robert Kennedy, Shin-Ming Liu and Peng Tu. "Register Promotion by Sparse Partial Redundancy Elimination of Loads and Stores". PLDI 1998, pages 26–37. doi:10.1145/277650.277659.
   *Used for:* treating loads and stores of memory locations as redundancies to remove so values stay in registers.
3. Ron Cytron, Jeanne Ferrante, Barry K. Rosen, Mark N. Wegman and F. Kenneth Zadeck. "Efficiently Computing Static Single Assignment Form and the Control Dependence Graph". *ACM TOPLAS* 13(4), 1991, pages 451–490. doi:10.1145/115372.115320.
   *Used for:* the SSA promotion (`mem2reg`, unchanged) that the slots scalar replacement creates feed into.
4. Massimiliano Poletto and Vivek Sarkar. "Linear Scan Register Allocation". *ACM TOPLAS* 21(5), 1999, pages 895–913. doi:10.1145/330249.330250.
   *Used for:* the one-interval-per-value allocation whose live ranges explain why a store-forwarded value is not reused across a call, and the zlib regression.
5. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind". https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* instruction and taken-branch counts, and the compiler's own instruction count. (As in M31 to M38.)
6. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M38.)
7. ISO/IEC 9899:201x, committee draft N1570, 6.5.6 paragraph 8 (pointer arithmetic stays within one object); Intel 64 and IA-32 Architectures Software Developer's Manual, volume 2, instruction descriptions "LEA" and "IMUL"; LLVM Language Reference Manual, "llvm.memcpy" and "llvm.memmove" intrinsics.

Verification (2026-12-15): the DOI, title, authors, venue, year and pages of references 1 to 4 and 6 were checked against Crossref on this date. No compiler source code was read; the design is this project's own.
