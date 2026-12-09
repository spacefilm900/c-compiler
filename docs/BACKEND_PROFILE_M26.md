# M26 profile: frame operands at own `-O1` (base M25, `c5e3723`)

Written 2026-12-09 16:00 (Europe/London), before any tuning. Base compiler:
`own-backend` at `c5e3723` (M25 merged; compiler sources as `f0634fa`), Clang
19.1.7, 8 CPUs. M25 made `%rbp` allocatable and addressed the frames of
functions without a frame pointer from `%rsp`, which grew `.text` by 2–10%
([BACKEND_PERF.md](BACKEND_PERF.md), M25). This profile counts where the
frame operands with 32-bit displacements are and how often they run.

## Method

- Base executables and callgrind runs: the M25 own `-O1` builds of the six programs
  (compiler `ec4271b`, whose `-O0` and `-O1` assembly is byte-identical to `f0634fa`'s on
  the 707 identity files), the same runs as the M25 results.
- A session script (`fopstat.py`, not committed): every instruction of the executable
  (objdump) with a `(%rsp)`/`(%rbp)` memory operand, by displacement class: none, 8-bit
  (-128..127) or 32-bit; push/pop/call/ret/leave left out. `--dyn` joins callgrind per
  instruction, so the executed count of each class is known.
- A second script (`framesz.py`): frame size per function (from the `subq $N, %rsp` of the prologue) and
  the 32-bit displacement operands in it.

## Baseline (M25)

| program | .text | rsp d0 | rsp d8 | rsp d32 | rbp d8 | rbp d32 | disp32 bytes (3 per operand over disp8) |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua | 262,335 | 147 | 4,520 | 2,080 | 5,424 | 269 | 7,047 (2.7% of .text) |
| sqlite | 1,873,342 | 1,481 | 46,047 | 45,651 | 19,972 | 1,556 | 141,621 (7.6%) |
| doom | 310,990 | 260 | 5,633 | 1,180 | 4,483 | 228 | 4,224 (1.4%) |
| qjs | 1,638,654 | 2,674 | 31,864 | 45,463 | 22,312 | 31,108 | 229,713 (14.0%) |
| zlib | 76,870 | 50 | 1,379 | 2,009 | 429 | 14 | 6,069 (7.9%) |
| awk | 116,003 | 28 | 1,979 | 1,936 | 1,624 | 84 | 6,060 (5.2%) |

Executed frame operands (millions; rsp none+d8 / rsp d32, rbp d8 / rbp d32):

| program | rsp short / d32 | rbp d8 / d32 | program Ir |
|---|---:|---:|---:|
| lua | 7,903 / 1,765 | 3,543 / 28 | 89.02G |
| sqlite | 359 / 509 | 212 / 1 | 4.58G |
| doom | 1,686 / 2 | 194 / 1 | 30.18G |
| qjs | 351 / 648 | 436 / 705 | 6.86G |
| zlib | 975 / 19 | 24 / 0 | 5.80G |
| awk | 187 / 49 | 195 / 2 | 2.76G |

The "disp32 bytes" column counts 3 bytes for each operand with a 32-bit displacement: the
saving when that operand becomes an 8-bit one. It is not an upper bound on what a layout can
save: an operand moved to `0(%rsp)` or `0(%rbp)` needs no displacement byte at all (4 bytes
from a 32-bit one, 1 from an 8-bit one), and an 8-bit displacement that becomes zero saves a
byte too. Nor is it always reachable, since a large frame holds more than 128 bytes of
objects. Lua executes 1.77G frame operands with a 32-bit displacement
(mostly `luaV_execute`, frame 744 bytes), QuickJS 1.35G, SQLite 0.51G (more than its short
ones).

## Where the long displacements are

By frame size (functions; disp32 operands):

| program | FPO ≤128 | FPO 129–512 | FPO >512 | framed 129–512 | framed >512 |
|---|---|---|---|---|---|
| sqlite | 839; 41 | 391; 27,773 | 37; 17,915 | 127; 1,449 | 7; 28 |
| qjs | 288; 33 | 285; 21,727 | 105; 23,793 | 443; 22,418 | 20; 8,599 |
| lua | 248; 28 | 31; 516 | 13; 1,561 | 26; 167 | 12; 69 |
| zlib | 42; 3 | 16; 1,101 | 1; 919 | – | – |

Largest: SQLite `sqlite3VdbeExec` (frame 2,712, 3,090 disp32), `KeccakF1600Step` (8,456;
1,947); QuickJS `JS_CallInternal` (framed, 9,776; 5,155); Lua `luaV_execute` (744; 907); zlib
`inflate` (696; 919).

Cause: `frame::plan` takes the areas top-down in a fixed order: callee-saved saves, caller-saved
call-save slots, SSE saves, parameters, values in definition order (with their phi incoming
slots and the entry block's `alloca`s), the register save area, TLS slots, the `%rsp` save,
the 32-byte FP scratch, and the block-local region last. Without a frame pointer (M25) the
frame is addressed from `%rsp`, the bottom, so the slots used most (spills of loop values,
call-save slots) sit at the largest offsets and the cold ones (scratch, block-local region,
large arrays) next to `%rsp`. Example, zlib `crc32_z` (frame 216): the slots at 128–152(%rsp)
are accessed 12–24 times each, those at 8–100 2–5 times. In framed functions the large
`alloca`s and the spills of late values sit far from `%rbp`.

Ir: frame layout changes only displacements, so it cannot change the instruction count (except
by accident through the peephole, which works on text); the gains are code size and, through
it, instruction fetch (wall time).

## Plan (before tuning)

- E1: lay the frame out by access weight at -O1: each area an object with its estimated
  accesses (block-frequency-weighted definitions and uses; call-save slots by the calls they
  are saved around; fixed `alloca`s by the uses of their address and of addresses derived from
  it); place by weight per byte from `%rsp` (no frame pointer) or `%rbp`.
- E2: weight by static count rather than frequency (smaller code everywhere vs. in hot code).
- E3: share slots between spilled values whose live ranges do not overlap (colouring), so
  more hot slots fit in the first 128 bytes, and smaller frames.
- E4: fill alignment holes when packing (8-byte objects before 16-byte ones).

## Outcome

Kept, all at `-O1`:

- E1: layout by access weight, upwards from `%rsp` (no frame pointer) or downwards from
  `%rbp`.
- E2-mixed: each access counted at its block's estimated frequency plus the entry block's
  (`.text` QuickJS −4.68% against −2.03% with the frequency alone, SQLite −5.47% against
  −5.03%).
- E3: shared spill slots for spilled 8-byte values with disjoint live intervals.
- E4: the callee-saved weight counts each restoring return; alignment gaps filled first-fit.

Dropped: E2-static, each access counted by its static count only (smaller `.text`, but more
executed long displacements; see the table in [BACKEND_PERF.md](BACKEND_PERF.md), M26
results).
