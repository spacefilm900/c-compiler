# M31 profile: the cold part of a function in `.text.unlikely` at own `-O1` (base M30, `4386947`)

Written 2026-12-11 (Europe/London). Base compiler: `own-backend` at `4386947` (M30 merged).

## Question
M30 orders blocks by estimated branch frequency and puts cold blocks (those that cannot
return, and those estimated below 1% of the entry) at the end of their function. That cut
taken branches 19–55% and wall time 5.9% (geomean), but grew `.text` 0.6–6.3%, and the cold
code still sits between hot functions. M31 asks whether moving each function's cold part to
a separate section (`.text.unlikely`, which the GNU linker gathers apart from the rest of
`.text`) packs the hot code tighter, and whether that is worth anything in wall time once
layout noise is accounted for; and whether some of the size can be won back.

## Sources
Pettis and Hansen's procedure splitting [1] (the primary/fallback split of a procedure into
a frequently and a rarely executed part, the latter placed away from the hot code); the
GNU `as` manual for `.pushsection`/`.popsection`, `.type` and `.size` [2]; the GNU `ld`
manual's default linker script behaviour for `.text.unlikely` input sections [3]; the
measurement method [4] with callgrind [5]. M30's estimate [6][7] decides what is cold.

## Implementation
- `blockorder::layout` returns M30's order and `cold_from`: `order[cold_from..]` is the cold
  part. Knob `split` (`HCC_M30=split=off|noret|cold`): `off` (M30), `noret` (only chains that
  cannot return), `cold` (every chain M30 defers to the end).
- Instruction selection writes the cold part between `.pushsection .text.unlikely,"ax",@progbits`
  and `.popsection`, labelled by a local symbol `NAME.cold` (with `.type`/`.size`, so profilers
  and debuggers name it); the last hot block never falls into it. Only functions in the plain
  `.text` section are split (not those with a `section` attribute or in `llvm.used`); the
  `.cold` name is left out when the module already has it or it would need quoting.
- A `br` right after a call of a `noreturn` function emits nothing at `-O1` (no jump, no phi
  copies): the code after the call never runs.
- Constraints checked: the own back end emits no CFI or DWARF yet (step 22 will need a
  separate FDE for the cold part); jump tables (`.long L - table`, in `.text`) and
  `blockaddress` labels may point into the cold part (cross-section PC-relative and absolute
  relocations; `tests/backend/m31_split.c` runs them); `-O0` is unchanged.


## Candidates

All candidates keep M30's block order and drop the jump after a `noreturn` call; they
differ in what leaves the hot section (knob `split`). Builds of `4a49152` with
`HCC_M30=split=…`; base M30 (`4386947`).

Code size (bytes; `tot` is the executable's whole `.text` output section, which the linker
fills with both parts; `cold` is the sum of the objects' `.text.unlikely`; hot = tot − cold):

| Program | M30 `.text` | off: tot | noret: tot / hot / cold | cold: tot / hot / cold |
|---|---:|---:|---:|---:|
| lua | 262,553 | −0.39% | −0.18% / −2.53% / 6,152 | +0.02% / −4.32% / 11,376 |
| sqlite | 1,792,062 | −0.06% | −0.06% / −0.36% / 5,498 | +0.24% / −24.46% / 442,610 |
| doom | 316,430 | 0.00% | +0.02% / −0.11% / 406 | +0.24% / −6.59% / 21,618 |
| qjs | 1,539,726 | −0.18% | −0.17% / −0.65% / 7,447 | −0.07% / −24.81% / 380,815 |
| zlib | 77,118 | 0.00% | 0.00% / 0.00% / 0 | +0.04% / −18.94% / 14,641 |
| awk | 114,236 | −0.03% | 0.00% / −0.25% / 289 | +0.36% / −10.91% / 12,880 |

Screening wall time: five layouts per build (M29 `layout.py`, seeds 1–5, M29 assembler
option on), median of 5 interleaved runs per layout, pinned CPU 7, stall guard; change of
the median of the layout medians vs M30.

| Workload | off | noret | cold |
|---|---:|---:|---:|
| lua/benchmarks | +1.1% | +1.2% | +0.7% |
| lua/closures | −4.8% | −5.6% | +0.8% |
| lua/coroutines | +2.2% | +1.1% | +1.1% |
| lua/format | 0.0% | 0.0% | +1.0% |
| lua/gc | 0.0% | −1.4% | −0.5% |
| lua/math | −0.2% | −0.7% | −0.5% |
| lua/objects | −1.0% | −2.4% | +0.5% |
| lua/strings | 0.0% | −1.8% | −1.8% |
| lua/tables | 0.0% | −1.1% | −0.4% |
| sqlite | +2.7% | +1.0% | +0.7% |
| qjs | −0.8% | −0.8% | −0.3% |
| awk | −1.6% | −0.8% | +1.0% |
| zlib | +0.4% | −0.1% | −0.7% |
| doom | −1.3% | −1.1% | +1.3% |
| geomean | −0.25% | −0.90% | +0.20% |

(`lua/closures` has a 20% layout spread, so its moves are noise.)

Kept: `noret` (the default, `SPLIT`), with the jump after a `noreturn` call dropped. Its
total code is flat (−0.18% to +0.02%), the hot code shrinks 0.1% to 2.5%, and it is the best
of the three in wall time, though within the noise of a five-layout screen. Dropped as the
default: `cold`. It shrinks the hot code most (4% to 25%), but it is not faster, grows the
total code up to 0.36% (every jump between the parts needs a 32-bit displacement), and a
block the static estimate wrongly calls rare would pay a far jump and an instruction-cache
miss each time it runs. It stays available as `HCC_M30=split=cold`.

What splitting costs on the hot path: a loop block whose cold arm used to follow it now
ends in `jcc cold; jmp back` instead of `jcc back` and a fall-through into the arm, one more
instruction per iteration where such an arm exists.

## Result

The final compiler is `aa7cd93` (last `src/` change, a review fix: no split in a module that
puts a global in `.text.unlikely`); the gates ran on its build. The final measurements used
the build of `eb030ad`, whose `-O1` assembly for the six programs is byte-identical to
`aa7cd93`'s. Against M30 (`4386947`): `.text` −0.18% to +0.02%, of which 0 to 7.4 KB is now
the cold part, so the hot code is 0.1% to 2.5% smaller (Lua −2.5%, QuickJS −0.65%); `Ir`
and taken branches unchanged outside Lua (Lua scripts −1.3% to +0.33% `Ir`); wall time,
seven layouts per build and median of 9, geomean −0.44%, every workload within its layout
spread; compile time within noise; `own_big_bench` (one layout) geomean 0.0% by medians, own `-O1` /
llvm `-O2` 1.20× → 1.19×. Full tables: [docs/BACKEND_PERF.md](BACKEND_PERF.md),
M31 results.

What this says: in these programs very little code is on paths that cannot return (at most
2.5% of the code, in Lua), and the programs' hot loops already fit the instruction caches, so
packing the hot code tighter does not show in wall time. The larger M30 growth comes from
unlikely arms that do return (moved out of line by the layout, each with a jump back and a
longer branch), which this split leaves where M30 put them.

All gates:
All 16 gates pass on the build of `aa7cd93` (`backend-notes/m31/gates-final2/SUMMARY.txt`): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M30 (`4386947`), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, all agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## Not done, and next

- The `.text` growth from M30 (+0.6% to +6.3%) is not won back: the cold code moves, it does
  not shrink. Options, none tried in M31: (a) a size-aware fall-through rule that keeps an
  unlikely arm inline when it is only a few instructions (it then costs a taken branch over
  it instead of a jump back and a 32-bit branch); M30's `bias` knob (0.8, 0.9), which does
  this for every arm, cut the growth by about half and gave back about half the
  `tables.lua` gain; (b) rechecking whether M29's `-mbranches-within-32B-boundaries` padding
  still pays on M30's order, since it pads the longer branches too.
- `split=cold` stays available for programs with large cold code (it moves 25% of SQLite's
  and QuickJS's code), should a workload show instruction-cache pressure.
- `__builtin_expect` still has no IR hint.
- Step 22 (DWARF): the cold part needs a frame description entry of its own.
- Recommended next milestone: address-mode folding, next on the M24 list; or, if code size is
  the priority, the size-aware rule (a).

## References

1. Karl Pettis and Robert C. Hansen. "Profile Guided Code Positioning". In *Proceedings of the
   ACM SIGPLAN 1990 Conference on Programming Language Design and Implementation (PLDI '90)*,
   White Plains, New York, USA, June 1990, pages 16–27. ACM. Also *ACM SIGPLAN Notices*
   25(6). doi:10.1145/93542.93550.
   *Used for:* procedure splitting: a function's rarely executed blocks form a separate part
   placed away from the frequently executed code (`Layout::cold_from` and the
   `.text.unlikely` part in `isel.rs`); M30's static estimate stands in for their profile.
   (Already used in M30 for block positioning.)
2. Free Software Foundation. *Using as: The GNU Assembler*, for GNU Binutils 2.44 (the
   version on the box), sections "`.pushsection`", "`.popsection`", "`.section` (ELF
   version)", "`.type`" and "`.size`".
   https://sourceware.org/binutils/docs-2.44/as/index.html.
   *Used for:* writing the cold part into another section and back within one function, its
   flags (`"ax"`, `@progbits`), and the `NAME.cold` symbol's type and size. (Option
   `-mbranches-within-32B-boundaries`, from M29, still applies to both parts.)
3. Free Software Foundation. *The GNU linker* (`ld`), for GNU Binutils 2.44, section 3.6.4
   "Input Section Description" and the default linker script printed by `ld --verbose`.
   https://sourceware.org/binutils/docs-2.44/ld/index.html.
   *Used for:* the fact that the default ELF x86-64 script places `.text.unlikely` (and
   `.text.unlikely.*`) input sections together at the start of the output `.text`, apart
   from the ordinary `.text` input sections; read from `ld --verbose` output (documentation,
   not source).
4. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney. "Producing Wrong Data
   Without Doing Anything Obviously Wrong!". ASPLOS XIV, Washington, DC, USA, March 2009,
   pages 265–276. ACM. doi:10.1145/1508244.1508275.
   *Used for:* judging wall time over several random link orders and paddings.
5. Valgrind Developers. *Valgrind User Manual*, release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* `Ir` and taken-branch counts (`--collect-jumps=yes`, `--dump-instr=yes`).
6. Thomas Ball and James R. Larus. "Branch Prediction for Free". PLDI '93, pages 300–313.
   doi:10.1145/155090.155119. *Used for:* nothing new; M30's heuristics decide what is cold.
7. Youfeng Wu and James R. Larus. "Static Branch Frequency and Program Profile Analysis".
   MICRO-27, 1994, pages 1–11. doi:10.1145/192724.192725. *Used for:* nothing new; M30's
   block frequencies decide what is cold.
