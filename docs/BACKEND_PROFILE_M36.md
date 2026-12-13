# M36 profile: branch hints and static branch probabilities at own `-O1` (base M35, `31cfe31`)

## Question

M35 ([docs/BACKEND_PROFILE_M35.md](BACKEND_PROFILE_M35.md)) moves the register moves of a conditional edge out of line only when the static estimate (M30) gives the edge a probability below 0.1, because an out-of-line edge that is in fact common costs two taken jumps instead of one. Few edges reach that limit: the Ball and Larus heuristics give 0.16 to 0.4 for most single tests. Can better estimates let more genuinely cold edges qualify, without the taken-branch increase M35 saw at 0.16? M35 also left two open points: no unit test showed an edge below 0.1 actually going out of line (CodeRabbit on PR #130), and `lua/strings` took 3.5% more branches than under M34.

## Sources

- Callgrind `Ir` and taken-branch counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk), as in M31 to M35, with the M35 `taken.py`.
- The programs' own sources, for how they mark expected branches: Lua 5.4.7 `luaconf.h` defines `luai_likely(x)` as `__builtin_expect(((x) != 0), 1)` (114 uses in its `.c` files); QuickJS `cutils.h` defines `likely` and `unlikely` the same way; the SQLite amalgamation defines `likely(X)` as `(X)`; zlib, awk and DOOM use none.
- The assembly of Lua's `match` (`lstrlib.c`) from the M34 and M35 compilers.

## What the profile showed

**`__builtin_expect` was ignored.** hcc's front end evaluated `__builtin_expect(e, c)` to `e` and dropped `c`, so the hundreds of branches Lua and QuickJS mark as likely or unlikely were laid out by the generic heuristics alone. The GCC manual describes the builtin as branch-prediction information and gives the probability it implies: GCC's `builtin-expect-probability` parameter, 90% by default. LLVM IR has a standard place for such a hint, `branch_weights` metadata on the branch.

**`lua/strings` +3.5% taken under M35.** The whole increase (+1.17M) is in `match` (two copies). M35's address-copy rule changed the register assignment there, and the edge `p == ms->p_end` (to the end of the function) now needs one register move that M34's assignment avoided. The estimate rates that edge about 0.14 (pointer equality 0.4 combined with loop exit 0.2), above the 0.1 limit, so the move stays in an inline trampoline and the common path takes a jump each time round. It is a side effect of register assignment, not of out-of-line moves. Lua's own hints remove it (below).

## Implementation (kept)

1. **Front end** (`src/irgen/expr.rs` `expected_truth`, `src/irgen/mod.rs` `br_cond_hint`). When the condition of `if`, `while`, `do`, `for`, `?:`, or the left operand of `&&` or `||`, is a `__builtin_expect` call with expected value 0 or 1 (possibly under `!`, casts, or a comparison with zero, as the Lua and QuickJS macros write it), the branch carries `!prof !{!"branch_weights", i32 9, i32 1}` for the predicted edge, the GCC manual's 90%. This IR also goes to LLVM on the default path; at `-O0` the own back end ignores it, so `-O0` assembly is unchanged.
2. **IR reader and passes** (`src/backend/reader_func.rs`, `bir.rs` `Block::weights`). The inline `!prof` attachment of a conditional branch is read and kept per block by target block name, so it survives renumbering and swapped targets. Inlining renames it with the callee's blocks, a new loop preheader takes the header's weight, and jump threading copies it with the branch; a branch whose target changed otherwise loses the hint, which only falls back to the heuristics.
3. **Estimate** (`src/backend/blockorder.rs` `Estimate::hint`). The weights' probability is one more term in the existing Dempster–Shafer combination of Wu and Larus. A hint that agrees with a heuristic (for example 0.9 with the opcode heuristic's 0.84) puts the other edge below the M35 limit of 0.1, so its moves go out of line; a hint alone (0.1) does not.
4. **Tests.** `codegen_tests.rs` `m36_deferral`: IR with `branch_weights` 1 to 99 shows both M35 cases (true edge unlikely; false edge unlikely under a fall-through) jumping to a trampoline placed after the function's `ret`, with the likely block following the branch, and even weights keeping the moves inline. With the deferral switched off in a scratch copy of the compiler, the two positive tests fail and the even-weights test passes, so the tests do check the out-of-line path. `blockorder.rs` `branch_weights_set_the_edge_probability`, `irgen/tests.rs` `builtin_expect_conditions_carry_branch_weights`, and `tests/backend/m36_expect.c` (header-free) with `m36_expect` in `tests/backend_programs.rs` against the oracle at `-O0` and `-O1`.

## Candidates

Callgrind against M35 (`31cfe31`), in percent, program code only. Candidates were selected by a temporary environment switch, removed before the final commit. Hint variants were measured on the two programs that use `__builtin_expect`; heuristic variants (hints off) on five programs.

| Candidate | Lua `Ir` | QuickJS `Ir` | SQLite `Ir` | zlib `Ir` | awk `Ir` | Taken branches |
|---|---|---|---|---|---|---|
| **X1: hint 0.9 as one more Dempster–Shafer term (kept)** | **−0.68** | **−0.12** | | | | **Lua −2.5 to −23.2, QuickJS −4.3** |
| X2: hint 0.9 replaces the heuristics | −0.84 | −0.01 | | | | Lua −2.4 to −23.2, QuickJS −4.7 |
| X3: as X1, hint strength 0.98 | −0.78 | −0.04 | | | | Lua −2.4 to −20.4, QuickJS −4.5 |
| X4: as X2, hint strength 0.98 | −0.64 | −0.08 | | | | Lua −2.4 to −20.4, QuickJS −5.1 |
| Y1: Ball and Larus store heuristic (0.55) | −0.25 | +0.06 | −0.07 | +0.07 | −0.10 | up on 10 of 13 workloads, `lua/math` +4.0 |
| Y2: Ball and Larus guard heuristic (0.62) | −0.04 | +0.02 | +0.08 | −0.12 | +0.05 | down on 11 of 13, `lua/math` +0.7 |
| Y3: store and guard together | −0.11 | +0.01 | +0.31 | −0.05 | +0.00 | mixed: QuickJS −2.6, SQLite −1.2, `lua/closures` +2.3, `lua/math` +1.5 |

**Choice among the hint variants.** All four cut Lua's taken branches by 2% to 23% and QuickJS's by 4% to 5%; their `Ir` differs by at most 0.2 percentage points on Lua, within Lua's address-dependent noise (string hashing seeded by addresses), and X1 is best on QuickJS. X1 is also the simplest rule: the hint is weighed like every other heuristic, with no override and no strength of its own.

**Store heuristic (dropped).** It raised taken branches on most workloads (`lua/math` +4.0%, `lua/closures` +2.6%, zlib +1.7%) for `Ir` changes within ±0.25%.

**Guard heuristic (dropped for now).** It lowered taken branches on most workloads (QuickJS −2.6%, SQLite −1.0%, `lua/strings` −5.1%) but raised `lua/math` by 0.7% and `Ir` by up to 0.08% (SQLite), so it is not free of regressions on either count; it is a candidate for a later milestone with wall-time measurement. Together with the store heuristic (Y3) it raised SQLite `Ir` by 0.31%.

## Result

Against M35 (`31cfe31`), measured on the build of `2d3a17c`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M36 results":

- Taken branches: `lua/benchmarks` −19.2%, `lua/closures` −20.4%, `lua/coroutines` −21.9%, `lua/format` −8.1%, `lua/gc` −7.7%, `lua/math` −10.2%, `lua/objects` −11.3%, `lua/strings` −3.0%, `lua/tables` −2.4%, `sqlite` +0.0%, `qjs` −4.3%, `awk` +0.0%, `zlib` +0.0%, `doom` +0.0%.
- Callgrind `Ir` (program code): QuickJS −0.12%, SQLite +0.00%, zlib +0.00%, awk +0.00%, DOOM +0.00%; Lua scripts `lua/benchmarks` −1.08%, `lua/closures` −0.76%, `lua/coroutines` −1.31%, `lua/format` −0.68%, `lua/gc` +0.13%, `lua/math` −2.28%, `lua/objects` −0.12%, `lua/strings` −0.17%, `lua/tables` +0.14%.
- `.text` +0.00% to +0.30%.
- Wall time, 7 random layouts per build, median of 9: geomean −1.09%; beyond the layout spread: none.
- Compile time: DOOM 3.160 s → 3.106 s (−1.7%), SQLite 5.818 s → 5.705 s (−1.9%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.20× → 1.19× by medians.
- Gates: all 16 pass on `2d3a17c`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M35 on 719 files.

## References

1. Thomas Ball and James R. Larus. "Branch Prediction for Free". PLDI 1993, pages 300–313. doi:10.1145/155090.155119.
   *Used for:* the store and guard heuristics measured here, and the heuristics the hint is combined with (M30). Register entry P19.
2. Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis". MICRO 27, 1994, pages 1–11. doi:10.1145/192724.192725.
   *Used for:* combining evidence by the Dempster–Shafer rule, which now also takes the hint, and the hit rates of the store (55%) and guard (62%) heuristics (their Table 1, which gives Ball and Larus's measurements). Register entry P14.
3. Free Software Foundation. *Using the GNU Compiler Collection (GCC)*, section "Other Built-in Functions Provided by GCC", `__builtin_expect`. https://gcc.gnu.org/onlinedocs/gcc/Other-Builtins.html (online manual for the current release, read 2026-12-13; edition not recorded in the page).
   *Used for:* the meaning of `__builtin_expect(exp, c)` ("it is expected that exp == c") and the 90% default of the `builtin-expect-probability` parameter, used as the hint's weight. Register entry M1.
4. LLVM Project. "Branch Weight Metadata", LLVM documentation (24.0.0git edition, read 2026-12-13). https://llvm.org/docs/BranchWeightMetadata.html; and *LLVM Language Reference Manual*, metadata attachments. https://llvm.org/docs/LangRef.html.
   *Used for:* the form of `!prof !{!"branch_weights", i32 T, i32 F}` on a conditional branch (first operand the string, then one 32-bit weight per successor). Register entry L1 for the Language Reference.
5. Karl Pettis and Robert C. Hansen. "Profile Guided Code Positioning". PLDI 1990, pages 16–27. doi:10.1145/93542.93550.
   *Used for:* the block layout (M30) that the hints now steer. Register entry P23.
6. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind" (`--dump-instr=yes`, `--collect-jumps=yes`). https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* instruction and taken-branch counts. (As in M31 to M35.)
7. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M35.)

Verification (2026-12-13): the DOI, title, authors, venue, year and pages of references 1, 2, 5 and 7 were checked against Crossref (1 and 2 by search on this date: 10.1145/155090.155119 "Branch prediction for free", Ball, Larus, PLDI 1993, pages 300–313; 10.1145/192724.192725 "Static branch frequency and program profile analysis", Wu, Larus, MICRO 27, 1994, pages 1–11) and match the entries P19, P14, P23 and P20 of `docs/REFERENCES.md` on `main`. The hit rates 55% and 62% were read from Table 1 of reference 2. The GCC manual text and the LLVM page were read on this date. No compiler source code was read.
