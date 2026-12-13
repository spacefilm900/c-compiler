# M35 profile: loop live ranges and cold edge moves at own `-O1` (base M34, `879e11d`)

## Question

M34 ([docs/BACKEND_PROFILE_M34.md](BACKEND_PROFILE_M34.md)) left two findings. First, letting `addrsink.rs` copy addresses past a loop that does not read the base (variant S1) gave QuickJS −3.6% `Ir`, but cost zlib +3% to +7% in `longest_match`, so M34 kept a rule ("no idle loop crossed") that also gave back most of the QuickJS gain. Second, `lua/tables` took 32% more branches in `lua_geti` and `lua_seti`, because a block holding the phi copy of a cold edge sat between two hot blocks. Can the register allocator, or the block layout, remove both costs?

## Sources

- Callgrind `Ir` and taken-branch counts of the six programs (Lua, SQLite, QuickJS, DOOM, zlib, awk), as in M31 to M34; the M34 `taken.py` with its symlink fix.
- The assembly of `longest_match` (zlib `deflate.c`) and `lua_geti` (Lua `lapi.c`) from the M34 compiler and each candidate.

## What the profile showed

**zlib `longest_match`.** With M34's rule switched off, `s` (the `deflate_state` pointer) stays in `%rdi` across the chain loop, and the cross-block pointer `&s->window` (`lea 96(%rdi)`) loses its register: it is stored to the frame and reloaded on every pass (`movq 0(%rsp), %rbp; movq (%rbp), %rbp`), where M34 kept it in `%rbp` and spilled `s` instead. `s` is read inside the chain loop (on the path that records a longer match), so the loop is not "idle" for `s`; and `s` lives in a caller-saved register. The expected fix, splitting the interval of a value that a loop does not use, does not apply here. The address is the problem: its copy into the loop was refused only because the loop runs more often than the address's block (M34 rule 1), although the base is in a register throughout the loop anyway.

**Lua `lua_geti`.** The branch `if (tag == 0)` goes to a block that needs a register move for a phi (the cold edge). Instruction selection then took the M14 shape "jump away on the edge without moves, make the moves inline", which puts the moves (and a `jmp`) right after the branch, so the likely successor no longer follows its block.

## Implementation (kept)

1. **Copies into loops that read the base** (`src/backend/opt/addrsink.rs`). A later use block that runs more often than the pointer's block now qualifies when every natural loop that holds the use block but not the pointer's block reads the base itself. The base is then live through that loop anyway, so the copy folds into `c(%base)` at no cost in instructions or registers, and the pointer no longer holds a register across the loop. M34's rule 2 ("no idle loop crossed") is removed: with the new rule it only cost instructions (see Candidates).
2. **Cold edge moves out of line** (`src/backend/isel.rs`, `edges.rs`, `blockorder.rs`). For a conditional branch where one edge needs register moves:
   - if the true edge falls through to the next block and the false edge has moves, the moves' code (a "trampoline") is emitted after the function's blocks instead of right after this block, so the fall-through stays (before, the trampoline followed the block and the true edge needed a `jmp`);
   - if the true edge has moves, the false edge is the next block, and the branch estimate of M30 says the true edge is the less likely one (`Layout::unlikely`), the branch jumps to an out-of-line trampoline and falls through to the false edge.
   Out-of-line code of the hot part is placed before the cold section (`.text.unlikely`), so it never crosses into it. A loop back edge, which is the likely edge, keeps its moves inline as in M14.

Both changes are `-O1` only; `-O0` emits no edge moves and does not run `addrsink`.

## Candidates

Callgrind `Ir` of the program code against M34 (`879e11d`), in percent; a blank means not measured. Candidates were selected by temporary environment switches, removed before the final commit.

| Candidate | zlib | QuickJS | SQLite | awk | Lua |
|---|---|---|---|---|---|
| E1: evict a value around a loop it does not use (below), M34 rules | −0.00 | +0.26 | | | |
| E1 without M34 rule 2 | +7.19 | −2.31 | | | |
| E3: E1 + cold edge layout | +0.00 | +0.29 | | | −0.16 |
| H3: E3 + copies into loops that read the base, rule 2 kept | −0.71 | +0.17 | | | |
| H3 without rule 2 | −1.60 | −2.40 | −1.07 | −0.80 | −0.21 |
| **H3 without rule 2 and without eviction (kept)** | **−1.59** | **−2.89** | **−1.63** | **−0.80** | **−0.16** |

**Eviction (dropped).** Extending the M27 loop split (`regalloc/region.rs`): when the register a loop split wants is held in the loop by a value that the loop never uses, store that value to its slot at the end of the preheader and reload it at the top of each loop exit where it is live (only exits whose predecessors are all in the loop), instead of spilling it for its whole life; chosen when the preheader's and exits' frequency is below the value's spill cost (splitting at loop boundaries as in Traub, Holloway and Smith, and Wimmer and Mössenböck). It was correct on the unit tests and `backend_programs`, but it did not touch the zlib case (above) and cost QuickJS and SQLite about 0.5 percentage points against the same build without it, so it was removed.

## Result

Against M34 (`879e11d`), measured on the build of `c1b298f`; full tables in [docs/BACKEND_PERF.md](BACKEND_PERF.md), "M35 results":

- `.text` −2.12% to −0.33%, every program smaller; largest change zlib.
- Callgrind `Ir` (program code): awk −0.80%, SQLite −1.63%, QuickJS −2.89%, DOOM −0.05%, zlib −1.59%; Lua scripts `lua/benchmarks` −0.13%, `lua/closures` −0.99%, `lua/coroutines` −1.86%, `lua/format` −0.39%, `lua/gc` −0.77%, `lua/math` −0.35%, `lua/objects` +0.35%, `lua/strings` −1.96%, `lua/tables` −0.09%.
- Wall time, 7 random layouts per build, median of 9: geomean +0.12%; beyond the layout spread: qjs −2.3%.
- Taken branches: `lua/tables` 2191M (M34) → 1682M (M35), −23.3%; M33 had 1652M; but more than +3% in lua/benchmarks +7.2%, lua/closures +6.3%, lua/coroutines +6.6%, lua/format +4.1%, lua/objects +5.6%, sqlite +6.0% (see [docs/BACKEND_PERF.md](BACKEND_PERF.md)); the cause was not investigated, M36 candidate.
- Compile time: DOOM 2.518 s → 2.528 s (+0.4%), SQLite 4.669 s → 4.668 s (−0.0%).
- `own_big_bench` (one layout): own `-O1` / llvm `-O2` 1.20× → 1.19× by medians.
- Gates: all 16 pass on `c1b298f`; Csmith campaign at own `-O1`: 909 valid comparisons, all agree, 0 candidate failures, 91 reference-compiler crashes; `-O0` byte-identical to M34 on 718 files.

## References

1. Massimiliano Poletto and Vivek Sarkar. "Linear Scan Register Allocation". *ACM Transactions on Programming Languages and Systems* 21(5), 1999, pages 895–913. doi:10.1145/330249.330250.
   *Used for:* why a value with more uses keeps its register over its whole interval, which is what made M34's rule necessary and what the new copy rule avoids. Already cited by `src/backend/regalloc/mod.rs`.
2. Omri Traub, Glenn Holloway and Michael D. Smith. "Quality and Speed in Linear-scan Register Allocation". PLDI 1998, pages 142–151. doi:10.1145/277650.277714.
   *Used for:* the idea of the dropped eviction candidate (a value in its slot for part of its life, split at block boundaries). Already cited by `src/backend/regalloc/region.rs` (M27).
3. Christian Wimmer and Hanspeter Mössenböck. "Optimized Interval Splitting in a Linear Scan Register Allocator". VEE 2005, pages 132–141. doi:10.1145/1064979.1064998.
   *Used for:* moving spill and reload code to the loop boundaries in the dropped candidate. Already cited by `src/backend/regalloc/region.rs` (M27).
4. Thomas Ball and James R. Larus. "Branch Prediction for Free". PLDI 1993, pages 300–313. doi:10.1145/155090.155119; and Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis". MICRO 27, 1994, pages 1–11. doi:10.1145/192724.192725.
   *Used for:* the branch probabilities that decide which edge is unlikely (already computed by `src/backend/blockorder.rs`, M30).
5. Karl Pettis and Robert C. Hansen. "Profile Guided Code Positioning". PLDI 1990, pages 16–27. doi:10.1145/93542.93550.
   *Used for:* keeping the likely successor as the fall-through (the M30 layout these edge moves now respect).
6. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*, release 3.24.0 (the version on the box, `valgrind --version`), chapter 6, "Callgrind" (`--dump-instr=yes`, `--collect-jumps=yes`). https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* instruction and taken-branch counts. (As in M31 to M34.)
7. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS XIV, 2009, pages 265–276. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders. (As in M31 to M34.)
8. LLVM Project. *LLVM Language Reference Manual* (edition not recorded, as in `docs/REFERENCES.md` L1), "Introduction" (static single assignment form) and "'`getelementptr`' Instruction". https://llvm.org/docs/LangRef.html.
   *Used for:* why a copy of `base + c` computes the same address where the base is available. Already listed in `docs/REFERENCES.md` on `main`.

Verification (2026-12-13): the DOI, title, authors, venue, year and pages of references 1 to 5 and 7 were checked against the Crossref record of each DOI (7: both the proceedings DOI used here and the *SIGPLAN Notices* DOI 10.1145/1508284.1508275 that `docs/REFERENCES.md` P20 lists resolve to the same paper, pages 265–276); they match the entries P1, P2, P3, P14, P19, P20 and P23 of `docs/REFERENCES.md` on `main`. The Valgrind options were checked against the Callgrind manual page. No compiler source code was read.
