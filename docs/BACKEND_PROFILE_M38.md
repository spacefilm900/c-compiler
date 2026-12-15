# M38 profile: phi registers chosen over all incoming edges at own `-O1` (base M37, `c6fcc57`)

## Question

M37 ([docs/BACKEND_PROFILE_M37.md](BACKEND_PROFILE_M37.md)) coalesces copy pairs one at a time, hottest first, and lets a joined group move only into its partner's current register. Two limits follow. A phi's register is decided by its single hottest pair, so a phi whose cold edges together carry more flow than its hottest edge (for example three arms at 20% each whose values already share a register, against one value at 40%) keeps the copies on the larger share. And when a phi's group and an incoming value's group each have a value in the way in the other's register, they stay apart even when a third register is free for both. Can the allocator weigh all of a phi's incoming edges together, and move a phi's group with its incoming groups into any register they fit, without costing compile time, and with `-O0` unchanged?

## Sources

- Callgrind `Ir` and taken-branch counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk), as in M31 to M37.
- The own `-O1` assembly of DOOM's `cmap_to_fb` and `I_Scale1x` (`i_video.c`, `i_scale.c`), QuickJS's `string_indexof_char` and awk's `lookup`, from the M37 compiler and the candidates.
- Static counts of register-to-register moves over DOOM's 84 translation units.
- Wall time over 7 random link orders per build, median of 9 samples each (`lspread.py`, as in M29 to M37).

## What the profile showed

**DOOM `cmap_to_fb` has no phi copies left.** The suggested test case was already fixed by M37's group moves: the output pointer stays in `%r13` through both inner loops and the outer loop. Its hot 32-bit loop at M37:

```
.LBB351_10:
	movl (%r12), %edi
	cmpl %edi, %r8d
	jge .LBB351_13
.LBB351_11:
	movl %r9d, (%r13)
	leaq 4(%r13), %r13
.LBB351_12:
	addl $1, %r8d
	movl (%r12), %edi
	cmpl %edi, %r8d
	jl .LBB351_11
```

M38 emits the same function byte for byte (before and after are identical). What remains slow in it is not register coalescing: the `struct color c` is kept in a stack slot (`92(%rsp)`) and reloaded three times per pixel, `s_Fb.bits_per_pixel` is reloaded for each test, and `fb_scaling` is reloaded on every inner iteration (it is a global that the stores through `out` might alias). Those are candidates for a later milestone (scalar replacement of small aggregates, alias analysis), not for this one.

**Where M38's two changes act.** Over DOOM's 82 assembly files the own `-O1` register-to-register `movl`/`movq` instructions fall from 5,262 (M37) to 5,175. Typical cases:

- `I_Scale1x` (DOOM): the loop counter's phi was in caller-saved `%r8`, stored and reloaded round `memcpy` on every row; it now shares callee-saved `%r15` with its start value. The source-row pointer's phi and its start value, which M37 kept in `%r13` and `%rdi` with a copy before the loop, now meet in `%rbp`, a register neither had.
- `string_indexof_char` (QuickJS, a reduced copy in the notes): the second loop's counter and its start value now share a register; 4 register moves instead of 5.

**Third registers and `free_callee_saved`.** The first version (C1) put a group into whatever register fitted it, often a callee-saved one, even when no member is live across a call. M28's `free_callee_saved` then empties such a register value by value, and could put a phi and its loop update into different registers again: QuickJS's `string_indexof_char` got a `leal 1(%r9), %r8d; movq %r8, %r9` pair inside its loop (+6.8% `Ir` in that function, 8 register moves instead of M37's 5). Two fixes were measured: offering only caller-saved or already-used registers as third registers (C2, C4), which lost most of the SQLite gain, and making `free_callee_saved` move the values a copy joined only together, into one leaf register that fits them all, leaving the register alone otherwise (kept).

## Implementation (kept)

1. **Phi units** (`src/backend/regalloc/coalesce.rs` `copy_units`). Each phi becomes one unit with all of its distinct incoming values and M37's pair weights (the frequency of the edges that carry each value, plus the block frequency of a loop-carried update); an identity cast stays a single pair. Units are taken hottest first by their summed weight (a stable sort). Operation pairs (M14) follow as before.
2. **Weighted register choice** (`Join::place_phi`, `Join::score`). For each candidate register the score is the summed weight, then the number, of the incoming values whose group can be in that register together with the phi's group; incoming groups are taken hottest first, each tested against the groups taken before it, so the score is exactly what the move then achieves. Candidates are the phi's own register and those of its incoming values; when some incoming value is still left out, every other register the phi may use. The best score wins and ties keep the earlier candidate, so the phi moves only when that saves something. The phi's group then moves, and each incoming group joins it where it still fits. At most 4,096 extra candidates are tried per function (`EXTRA_MAX`).
3. **Groups move whole.** As in M37, a value that a copy has joined never moves alone; groups move as a whole into the chosen register, so an inner loop's group and an outer loop's phi can move together.
4. **`free_callee_saved` keeps joined values together** (M28's pass, `coalesce.rs`). The values in the register being emptied that copies joined (connected copy partners) move only together, into one leaf register that fits them all; if none does, the register keeps all its values.
5. **Tests.** `regalloc/tests.rs`: `a_phi_takes_the_register_that_saves_the_most_copies_over_all_its_edges` (three incoming edges at 40/30/30%, the two 30% values sharing a register) and `a_phi_and_its_incoming_value_move_together_into_a_third_register` (a hand-made colouring in which neither may move into the other's register). `tests/backend/m38_phis.c` (header-free) with `m38_phis` (against the oracle at `-O0` and `-O1`) and `m38_phi_moves` (own `-O1` leaves 4 register moves in `pick` and 3 in `rows`, where M37 left 5 and 5) in `tests/backend_programs.rs`. Each fails without the change: the unit tests and `m38_phi_moves` were run with temporary switches restoring M37's pairwise order (all fail) and with third registers switched off (the third-register test and `rows` fail); the switches were removed before the final commit.

No existing test changed.

## Candidates

Callgrind `Ir` against M37 (`c6fcc57`), in percent, program code only (Lua: the nine scripts together), selected by temporary environment switches removed before the final commit. C1 and its variant used the first trigger for third registers (only while the joined weight was below the phi's total); the others try them whenever an incoming value is left out.

| Candidate | Lua | SQLite | QuickJS | awk | zlib | DOOM |
|---|---|---|---|---|---|---|
| C1: phi units, weighted choice, any third register | −0.84 | −1.05 | +0.25 | +0.12 | +0.06 | −0.02 |
| C1 without third registers | −0.72 | −0.31 | +0.17 | +0.13 | +0.11 | −0.02 |
| C2: third registers only caller-saved or already used; `free_callee_saved` moves joined values together, else one by one | −0.63 | −0.35 | +0.18 | +0.12 | +0.01 | −0.03 |
| C3: any third register; `free_callee_saved` as in C2 | −0.87 | −1.12 | +0.25 | +0.12 | +0.01 | −0.03 |
| C4: third registers as in C2; `free_callee_saved` never splits | −0.76 | −0.35 | +0.18 | +0.12 | −0.08 | −0.03 |
| Kept variant as first built (`b655e37`) | −0.94 | −1.04 | +0.14 | +0.12 | −0.08 | −0.03 |
| **Kept, with the review fixes (`218a1bb`): any third register; `free_callee_saved` never splits** | **−0.77** | **−1.04** | **−0.00** | **+0.12** | **−0.08** | **−0.03** |

C2 with `free_callee_saved` unchanged, and C2 with units ordered by their hottest pair instead of their summed weight, were within 0.5 points of C2 on every program and are not listed. The kept variant keeps C1's SQLite gain, has the smallest QuickJS cost and removes C1's `string_indexof_char` regression; as first built it also had the largest Lua gain. Four review comments on the pull request (a quadratic duplicate check over a phi's inputs, an extra-candidate budget charged after scoring, a phi marked as copy-joined when nothing had joined, and a later input of an already taken group scored against its own group) were all valid and are fixed in `218a1bb`. The first two do not change code generation; the last two do (15 of 150 translation units of the six programs differ), and the figures in this document are those of `218a1bb`. Lua's total gain fell from −0.94% to −0.77% and QuickJS's cost vanished (+0.14% to −0.00%).

**Regressions that remain** (final build against M37). Per function: awk `lookup` +6.05% (3.1 M instructions; its hash loop's phi now sits in `%r9` and the two-address `imull $31` needs a copy first, `movq %r9, %r12`, where M37 multiplied in place; a three-operand `imul` in instruction selection would remove it), awk `pmatch` +1.9%, Lua `luaD_precall` +1.3%, QuickJS `JS_ValueToAtom` +4.6% (1.2 M) and `js_string_split` +1.5%, SQLite `moveToRoot` +6.4% (4 M). The QuickJS `lre_exec_backtrack` regression of the first build (+0.55%) is gone. Per Lua script the build is a gain on `tables.lua` (−1.61%), `benchmarks.lua` (−0.34%), `format.lua` (−0.29%) and `closures.lua` (−0.13%), and a loss on `gc.lua` (+0.80%), `coroutines.lua` (+0.77%), `objects.lua` (+0.35%), `math.lua` (+0.31%) and `strings.lua` (+0.24%); the total is −0.77%, carried by `tables.lua`. Taken branches rise on zlib (+0.5%) and fall by about 1% on SQLite and on Lua `coroutines` and `objects`.

Some of Lua's per-script movement is not code generation. `luaH_getshortstr` is +19% (+131 M) in the final build and −8% in the first build although `ltable.s` is byte-identical in the two (string hashing in Lua depends on addresses, as M32 to M37 noted), so differences of a few tenths of a percent in a Lua script are not reliable; the SQLite, QuickJS, awk, zlib and DOOM figures are not affected this way. The regressions are smaller than the gains in SQLite and Lua overall; awk (+0.12%) is a net loss.

**Review follow-up (`cef4602`).** The last review comment asked for the list of accepted group roots in phi scoring to become a set, so membership is not a linear scan. `cef4602` keeps them in a `FastSet`, which is only tested for membership and inserted into, never iterated, so the order of the work is unchanged. The own `-O0` and `-O1` assembly of `cef4602` is byte-identical to `218a1bb` on 721 files (all test programs and harness programs, Lua, SQLite and DOOM, by `ident20.py`) and on the 29 files of QuickJS, zlib and awk, so every runtime, size and taken-branch figure above, measured on `218a1bb`, stands. Only compile time was measured again: compiling sqlite3.c (own `-O1`, `-S`) takes 33.188 G instructions under callgrind, against 33.151 G for `218a1bb` and 33.004 G for M37 (+0.56% against M37, +0.11% against `218a1bb`; the count varies by about 0.01% between runs of one binary). Timed medians of 5 interleaved rounds against `218a1bb`: DOOM 3.168 s → 3.202 s (+1.1%), SQLite 5.973 s → 5.992 s (+0.3%), within the round-to-round spread. All 16 gates pass on `cef4602`.

**Compile time.** Compiling sqlite3.c (own `-O1`, `-S`) takes 33.155 G instructions under callgrind against M37's 33.004 G (+0.46%), below the 1% budget; no profiling fix was needed.

## Result

Against M37 (`c6fcc57`), measured on the build of `218a1bb`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M38 results":

- Taken branches: `lua/benchmarks` −0.1%, `lua/closures` −0.0%, `lua/coroutines` −1.1%, `lua/format` +0.0%, `lua/gc` −0.1%, `lua/math` +0.0%, `lua/objects` −0.9%, `lua/strings` −0.0%, `lua/tables` +0.1%, `sqlite` −1.1%, `qjs` −0.0%, `awk` +0.0%, `zlib` +0.5%, `doom` −0.0%.
- Callgrind `Ir` (program code): QuickJS −0.00%, SQLite −1.04%, zlib −0.08%, awk +0.12%, DOOM −0.03%; Lua scripts `lua/benchmarks` −0.34%, `lua/closures` −0.13%, `lua/coroutines` +0.77%, `lua/format` −0.29%, `lua/gc` +0.80%, `lua/math` +0.31%, `lua/objects` +0.35%, `lua/strings` +0.24%, `lua/tables` −1.61%.
- `.text` −0.43% to +0.07%.
- Wall time, 7 random layouts per build, median of 9: geomean −1.08%; beyond the layout spread: sqlite −4.2%.
- Compile time: sqlite3.c compiler instructions 33.004 G → 33.155 G (+0.46%); timed DOOM 3.216 s → 3.216 s (+0.0%), SQLite 6.365 s → 6.130 s (−3.7%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.18× → 1.19× by medians.
- DOOM `cmap_to_fb`: unchanged (byte-identical to M37; see above).
- Gates: all 16 pass on `218a1bb`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M37 on 721 files.

**Reading the result.** M38 removes instructions on SQLite (−1.04%, taken branches −1.1%) and on Lua as a whole (−0.77% over the nine scripts, almost all of it from `tables.lua` at −1.61%, while `gc.lua` +0.80% and `coroutines.lua` +0.77% go the other way), and not by more than 0.1% elsewhere; awk is +0.12% instructions. The layout-randomised wall time has geomean −1.08%, but only SQLite (−4.2%) is beyond the layout spread, and the geomean is strongly influenced by `lua/closures` (−7.0%, with layout spreads of 11.3% and 9.6%, so within noise). The single-layout `own_big_bench` run shows no gain: geomean +0.3% by medians (+0.7% by the fastest samples), Lua `gc` +6.5%, `benchmarks` +3.7%, DOOM +2.8%, against SQLite −7.6%. The own `-O1` / llvm `-O2` ratio moved from 1.18× to 1.19× on that run. The milestone's instruction-level goal (choose each phi's register over all its edges) is met and tested; a reliable wall-time benefit is shown only for SQLite.

## References

1. Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis". MICRO 27, 1994, pages 1–11. doi:10.1145/192724.192725.
   *Used for:* the edge and block frequencies that weigh each phi's incoming values (the branch estimate of M30 to M37, unchanged). Register entry P14.
2. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind". https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* instruction and taken-branch counts, and the compiler's own instruction count. (As in M31 to M37.)
3. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M37.)

Verification (2026-12-14): the DOI, title, authors, venue, year and pages of references 1 and 3 were checked against Crossref on this date (10.1145/192724.192725 "Static branch frequency and program profile analysis", Wu, Larus, MICRO 27, 1994, pages 1–11; 10.1145/1508244.1508275 "Producing wrong data without doing anything obviously wrong!", Mytkowicz, Diwan, Hauswirth, Sweeney, ASPLOS 2009, pages 265–276). No compiler source code was read; the design is this project's own, built on M37's coalescer.
