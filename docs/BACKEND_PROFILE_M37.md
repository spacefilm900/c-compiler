# M37 profile: phi registers chosen by edge frequency at own `-O1` (base M36, `221975d`)

## Question

M36 ([docs/BACKEND_PROFILE_M36.md](BACKEND_PROFILE_M36.md)) traced the `lua/strings` taken-branch increase of M35 to register assignment: in Lua's `match` (`lstrlib.c`) the edge `p == ms->p_end` needed one register move (`movq %r14, %r13`) that an earlier assignment avoided, so the common path took a jump to an inline trampoline. Can the register allocator choose phi homes so that the most frequent incoming edges, judged by the existing branch estimate (including M36's `branch_weights`), need no moves at all? And, with that in place, does the guard heuristic that M36 measured and dropped win on wall time?

## Sources

- Callgrind `Ir` and taken-branch counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk), as in M31 to M36.
- The assembly of Lua's `match` and DOOM's `cmap_to_fb` (`i_video.c`) from the M36 compiler and the candidates.
- Wall time over 7 random link orders per build, median of 9 samples each (`lspread.py`, as in M29 to M36).

## What the profile showed

**Coalescing ignored frequency.** After linear scan, `coalesce` tries to give each copy pair (a phi and one of its incoming values, or an identity cast) one register, in the order the pairs appear in the IR, and a later pair could recolour a value that an earlier pair had already joined. When a phi's incoming values are live at the same time, only one of them can share the phi's register; which one won depended on IR order, so a hot edge could get the move and a cold edge none.

**Ordering alone is not enough.** Sorting the pairs hottest first (C1 below) made Lua slower: later, colder pairs still recoloured values the hot pairs had joined. Forbidding that (C2) fixed Lua but cost DOOM 2.5% in `cmap_to_fb`: the pointer carried round two inner loops had been joined with each loop's increment first (the hottest pairs), and the outer loop's phi could then join neither group, so two moves ran on every outer iteration. Moving a whole joined group into its partner's register when no member clashes there (C3) removes both effects.

## Implementation (kept)

1. **Pair weights** (`src/backend/regalloc/coalesce.rs` `pair_weights`). The branch estimate of the block layout (`blockorder::Estimate`: Wu and Larus's Dempster–Shafer combination of the static heuristics and M36's `branch_weights`, and their frequency propagation) gives each phi pair the frequency of the edges that carry its value (predecessor frequency times edge probability), and every other instruction adds its block frequency to the pair of its result and each operand (an identity cast; a loop-carried value's update). `regalloc::allocate_in` takes the module's `noreturn` functions for the estimate.
2. **Order and protection.** Copy pairs are tried hottest first (a stable sort, so ties keep IR order); operation pairs (M14) follow as before. A value that a copy pair has joined no longer moves alone for a later pair.
3. **Group moves.** When neither value of a pair can move alone, the whole joined group of one of them moves to the other's register if every member may use it and none clashes there with a value outside the group.
4. **Guard heuristic** (`src/backend/blockorder.rs`). Ball and Larus's guard heuristic (a successor that uses an operand of the compare and does not postdominate is taken), at the 62% hit rate that Wu and Larus give for it, joins the Dempster–Shafer combination; see the wall-time test below.
5. **Tests.** `regalloc/tests.rs` `a_phi_shares_its_register_with_the_value_of_its_most_frequent_edge`: two values live together reach a phi over a hot and a cold edge (`branch_weights` 2000 to 1, in both orders); the phi must take the hot value's register. With the frequency order switched off (IR order, the M36 behaviour) the case where the hot value is listed first fails. `tests/backend/m37_phis.c` (header-free) with `m37_phis` in `tests/backend_programs.rs` against the oracle at `-O0` and `-O1`.

6. **Compile time** (`regalloc/coalesce.rs`, `blockorder.rs`, `isel.rs`). The first version (f8223ef) cost 3.3% more instructions to compile sqlite3.c (callgrind, 32.70 G to 33.79 G): it built the branch estimate and its frequencies a second time in the allocator, scanned every value to find a joined group's members, and put every operand pair of every instruction in a hash map. The final commit (451d645) builds one estimate per function for both the allocator and the layout, caches its frequencies, keeps group members per root, and records only pairs whose two values are in copy pairs: 33.00 G (+0.9%), with byte-identical assembly (own `-O1` assembly of all six programs' sources, sqlite3.c as one unit and 1,752 test programs compared).

### Changed existing tests

Three existing tests changed (the two M36 deferral tests share one IR helper):

- `m29_branches_within_32_bytes` now counts direct jumps only, and needs more than 40 of them (it was more than 50 jumps of any kind). The assembler option hcc passes, `-mbranches-within-32B-boundaries`, is `-malign-branch=jcc+fused+jmp`; the GNU `as` manual's i386 option `-malign-branch=TYPE[+TYPE...]` lists indirect jumps as a type of their own (`indirect`), which that option does not align. M37's assignment moved an indirect `jmp *%r8` (a 3-byte encoding) across a boundary in `m29_align.c`; earlier passes were by chance.
- `m36_deferral` (two positive tests and the even-weights test share one IR function): `%n` now stays live after the join (`%t = add i64 %s, %n`). M37 had joined the phi with both incoming values, so the edge had no move left to defer. The tests check the same thing as before (a move on an edge below 0.1 goes to a trampoline after the last block), and with the deferral switched off in a scratch copy of the compiler (`UNLIKELY_EDGE` 0) the two positive tests fail again and the even-weights test passes.

## Candidates

Callgrind against M36 (`221975d`), in percent, program code only, selected by temporary environment switches removed before the final commit.

| Candidate | Lua `Ir` | SQLite `Ir` | QuickJS `Ir` | awk `Ir` | zlib `Ir` | DOOM `Ir` | Taken (SQLite, QuickJS, awk, zlib, DOOM) |
|---|---|---|---|---|---|---|---|
| C1: pairs hottest first | +1.06 | −0.06 | +0.21 | +0.26 | +0.21 | +2.4 | +3.31, +0.25, −0.04, +0.00, +0.08 |
| C2: C1, joined values do not move alone | −0.61 | −0.71 | +0.17 | −0.08 | −0.11 | +2.48 | −0.55, −0.26, +0.08, +0.22, −0.02 |
| **C3: C2 with group moves** | **−0.68** | **−1.16** | **−0.12** | **−0.13** | **−0.15** | **−0.00** | **−0.71, −0.29, +0.08, +0.11, −0.03** |
| **G: C3 with the guard heuristic (kept)** | **−0.77** | **−1.21** | **−0.12** | **−0.16** | **−0.24** | **−0.00** | **−1.71, −2.57, −0.27, −0.50, −0.10** |

In C3, `lua/strings` `Ir` fell 1.78%: the `p == ms->p_end` edge of `match` is now a plain `je` to the join, with no trampoline.

**Guard heuristic, wall time.** C3 (no guard) against G, 7 layouts each, median of 9: geomean −0.33% for G; faster on 9 of 14 workloads (largest: `lua/coroutines` −1.7%, `zlib` −1.5%, `sqlite` −0.7%), slower on `lua/benchmarks` (+0.9%) and `lua/format` (+0.4%); no workload moved by more than its layout spread. With `Ir` lower on every program, SQLite included, and taken branches lower on all five measured programs, it meets the rule set for it (a wall-time win with no `Ir` or SQLite regression) and is kept. The win is small: it is within the spread of layouts for every workload.

## Result

Against M36 (`221975d`), measured on the build of `451d645`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M37 results":

- Taken branches: `lua/benchmarks` −0.1%, `lua/closures` −0.0%, `lua/coroutines` −1.1%, `lua/format` −2.7%, `lua/gc` −1.7%, `lua/math` −0.4%, `lua/objects` −0.2%, `lua/strings` −6.8%, `lua/tables` +0.0%, `sqlite` −1.7%, `qjs` −2.6%, `awk` −0.3%, `zlib` −0.5%, `doom` −0.1%.
- Callgrind `Ir` (program code): QuickJS −0.12%, SQLite −1.21%, zlib −0.24%, awk −0.16%, DOOM −0.00%; Lua scripts `lua/benchmarks` −1.05%, `lua/closures` −0.80%, `lua/coroutines` −1.62%, `lua/format` −1.04%, `lua/gc` −1.66%, `lua/math` −1.40%, `lua/objects` −1.66%, `lua/strings` −1.26%, `lua/tables` −0.23%.
- `.text` −0.37% to −0.03%.
- Wall time, 7 random layouts per build, median of 9: geomean −0.32%; beyond the layout spread: none.
- Guard heuristic alone: `−0.33%` wall-time geomean, which is within layout spread (see above).
- Compile time: DOOM 3.022 s → 3.072 s (+1.7%), SQLite 5.898 s → 5.794 s (−1.8%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.20× → 1.19× by medians.
- Gates: all 16 pass on `451d645`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M36 on 720 files.

## References

1. Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis". MICRO 27, 1994, pages 1–11. doi:10.1145/192724.192725.
   *Used for:* the branch probabilities and block frequencies that weigh the copy pairs (Dempster–Shafer combination and frequency propagation, as in M30 to M36), and the 62% hit rate of the guard heuristic (their Table 1). Register entry P14.
2. Thomas Ball and James R. Larus. "Branch Prediction for Free". PLDI 1993, pages 300–313. doi:10.1145/155090.155119.
   *Used for:* the guard heuristic. Register entry P19.
3. Free Software Foundation. *Using as* (the GNU assembler manual), section "i386-Dependent Features", "Options", entries `-malign-branch=TYPE[+TYPE...]` and `-mbranches-within-32B-boundaries`. https://sourceware.org/binutils/docs/as/i386_002dOptions.html (online manual, read 2026-12-13).
   *Used for:* which branch types `-mbranches-within-32B-boundaries` aligns (`jcc`, `fused`, `jmp`; not `indirect`), for the `m29` test change.
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind". https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* instruction and taken-branch counts. (As in M31 to M36.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M36.)

Verification (2026-12-13): the DOI, title, authors, venue, year and pages of references 1, 2 and 5 were checked against Crossref on this date (10.1145/192724.192725 "Static branch frequency and program profile analysis", Wu, Larus, MICRO 27, 1994, pages 1–11; 10.1145/155090.155119 "Branch prediction for free", Ball, Larus, PLDI 1993, pages 300–313; 10.1145/1508244.1508275 "Producing wrong data without doing anything obviously wrong!", Mytkowicz, Diwan, Hauswirth, Sweeney, ASPLOS 2009, pages 265–276). The GNU `as` manual page was read on this date; it has no entry named `-malign-branch-type`, and the branch types are listed under `-malign-branch=TYPE[+TYPE...]`. No compiler source code was read.
