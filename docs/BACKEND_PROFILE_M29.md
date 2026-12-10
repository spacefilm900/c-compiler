# M29 profile: code layout sensitivity and alignment at own `-O1` (base M28, `3bb9b7d`)

Written 2026-12-10 15:25 (Europe/London), before any change. Base compiler: `own-backend` at
`3bb9b7d` (M28 merged). CPU: Intel Xeon, family 6 model 207, 8 vCPUs; every timing is pinned to
CPU 7.

M28 found that Lua's `tables.lua` got 7.2% slower in wall time while its executed instructions
(`Ir`) fell 7.5%, and that putting 16 or 32 bytes of padding in front of a cold function in
`lapi.s` (a function `tables.lua` never calls) cost about 9% on its own. Aligning every `lapi`
function to 32 or 64 bytes did not remove it. M29 asks how large such layout effects are across
the benchmark set, and whether aligning hot code makes wall time faster or less sensitive to
unrelated layout changes, without growing `.text` much.

## Sources

- The GNU `as` manual: `.p2align`/`.balign` (alignment with an optional fill and a maximum
  number of bytes to skip; no alignment is done when more than the maximum would be needed),
  and the x86 option `-mbranches-within-32B-boundaries`.
- The Intel SDM (Vol. 3, CPUID and model identification) for what the CPU is.
- Mytkowicz, Diwan, Hauswirth and Sweeney, "Producing Wrong Data Without Doing Anything
  Obviously Wrong!" (ASPLOS 2009): link order and environment size alone move run time by
  several percent, so one layout measures that layout, not the compiler change; set-up
  randomisation and many layouts are needed.
- Curtsinger and Berger, "STABILIZER: Statistically Sound Performance Evaluation" (ASPLOS 2013):
  randomising code layout turns layout bias into variance that can be measured.
- Clang/GCC output asm only as an oracle (no source read).

## Method

- Layouts: `layout.py` (session tool) takes the own `-O1` listings of a build and makes layout
  variants. Layout 0 reassembles the listings unchanged (byte-identical to the `hcc -c`
  executable). Layout k > 0 shuffles the link order of the objects and puts random padding of
  16, 32 or 48 bytes before about half of the functions and 0–48 bytes at the start of each
  object's `.text`. Each function's address modulo 64, and the program's overall placement,
  change; the instructions do not.
- Timing: `lspread.py` (session tool) times each workload (each Lua benchmark script on its
  own, the SQLite speed script, QuickJS, awk, zlib and the DOOM `demo1` timedemo) for every
  layout, interleaved, median of 9, pinned to one CPU, with the M25 stall guard.
- Spread of a workload = (slowest layout median − fastest layout median) / median of the layout
  medians.

## Baseline spread (M28)

Nine layouts (0–8) of the M28 build plus `N0`, a second copy of layout 0 (the same bytes at another
path), interleaved, median of 9 each (`spread-base.json` in the notes). "Noise" is the range that
sampling noise alone would give 7–9 layouts: 2.7 × the standard error of a median of 9, from the
pooled median absolute deviation of the samples.

| Workload | Median of layout medians (s) | Fastest | Slowest | Spread | Noise | Copy of layout 0 vs layout 0 |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.151 | 1.121 | 1.170 | 4.2% | 5.2% | −1.6% |
| lua/closures | 0.141 | 0.135 | 0.147 | 8.0% | 5.5% | +3.7% |
| lua/coroutines | 0.098 | 0.097 | 0.099 | 2.5% | 5.1% | +1.0% |
| lua/format | 0.113 | 0.110 | 0.120 | 8.4% | 4.8% | +0.9% |
| lua/gc | 0.259 | 0.254 | 0.265 | 4.2% | 2.8% | +2.7% |
| lua/math | 1.069 | 1.051 | 1.093 | 4.0% | 3.4% | +0.8% |
| lua/objects | 0.233 | 0.231 | 0.241 | 4.3% | 2.9% | +3.0% |
| lua/strings | 0.061 | 0.060 | 0.063 | 4.3% | 1.1% | 0.0% |
| **lua/tables** | 2.167 | 1.972 | 2.402 | **19.8%** | 1.3% | +0.0% |
| sqlite | 0.319 | 0.315 | 0.335 | 6.1% | 2.4% | +4.7% |
| qjs | 0.670 | 0.666 | 0.680 | 2.1% | 1.4% | +0.6% |
| awk | 0.400 | 0.394 | 0.408 | 3.4% | 2.0% | +0.5% |
| zlib | 0.987 | 0.971 | 0.995 | 2.5% | 1.0% | +0.4% |
| **doom** | 1.950 | 1.792 | 2.029 | **12.2%** | 1.8% | 0.0% |

Two workloads move far beyond noise: `tables.lua` (19.8%, 1.97–2.40 s, for the same instructions)
and DOOM (12.2%). The rest move 2–8%, and identical bytes at another path differ by up to 4.7%
(sqlite), so on this VM a wall-time change below about 5% on the short workloads is not
separable from layout and noise without many layouts.

### Why DOOM moves

81% of DOOM's instructions are in `cmap_to_fb` (56.5%) and `DG_DrawFrame` (25.3%). The hot part
of `cmap_to_fb` is a 21-byte inner loop (store a pixel, step, compare, `jl`) at offset 0x13c in
the function. The function's start mod 64 decides where the loop falls:

| Layout | `cmap_to_fb` mod 64 | Loop bytes mod 64 | Crosses a 64-byte line | DOOM (s) |
|---|---:|---|---|---:|
| 4 | 32 | 28–48 | no | 1.792 |
| 8 | 16 | 12–32 | no | 1.798 |
| 7 | 16 | 12–32 | no | 1.848 |
| 0 | 0 | 60–80 | yes (at byte 4) | 1.930 |
| 5, 2, 1, 3, 6 | 48 | 44–64 | yes (the `jl`) | 1.950–2.029 |

Every layout where the loop sits inside one 64-byte line is fast, and every layout where it
crosses one is 5–13% slower. So the effect is the alignment of a small hot loop relative to
64-byte lines, which the function alignment of 16 leaves to chance.

### Why `tables.lua` moves

81% of its instructions are in three small loop-free functions, `lua_geti` (30.9%), `lua_seti`
(30.8%) and `index2value` (19.7%), called from the loops of `tinsert`/`tremove`. Their start
mod 64 per layout:

| Layout | `lua_geti` | `lua_seti` | `index2value` | tables.lua (s) |
|---|---:|---:|---:|---:|
| 2 | 0 | 16 | 0 | 1.972 |
| 5 | 0 | 32 | 16 | 2.096 |
| 3 | 0 | 32 | 48 | 2.137 |
| 7 | 32 | 16 | 32 | 2.157 |
| 1 | 32 | 48 | 16 | 2.167 |
| 0 | 48 | 32 | 32 | 2.222 |
| 6 | 32 | 48 | 32 | 2.291 |
| 8 | 16 | 0 | 48 | 2.324 |
| 4 | 32 | 48 | 32 | 2.402 |

The three fastest layouts all start `lua_geti` on a 64-byte line; layouts 4 and 6, the same mod 64
for all three, are both slow. Several functions interact here, so no single rule fits all nine.

## Candidates

Each candidate was made at the assembly level from the M28 listings (a session script,
`align.py`, or an assembler option), then given the same seven layouts (0–6) as the baseline, and
all were timed in two interleaved runs (c1: B F L J; c2: B J I K A S), median of 9 each. Every
cell is the change of the median of the seven layout medians vs B of the same run, then the
spread over the seven layouts.

- **F**: every function `.p2align 6` (64 bytes) instead of 4.
- **L**: every loop head (a label that a later jump in the same function targets) `.p2align 4,,10`.
- **I**: innermost loop heads only, `.p2align 5,,31` (32 bytes).
- **J**: GNU `as -mbranches-within-32B-boundaries`: the assembler pads with segment prefixes or
  NOPs so that no conditional jump, fused compare-and-jump or unconditional jump crosses or ends
  on a 32-byte boundary (GNU `as` manual, i386 options).
- **K**: J and I together.
- **A**: J extended to calls, returns and indirect branches (`-malign-branch=jcc+fused+jmp+call+ret+indirect`).
- **S**: J with a 64-byte boundary (`-malign-branch-boundary=64`).

| Workload | B (c1) | F fn 64 | L loops 16 | J (c1) | B (c2) | J (c2) | I inner 32 | K = J+I | A J+call/ret | S 64-byte |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 4.7% | -2.6% / 5.1% | -0.0% / 4.2% | -0.2% / 4.0% | 4.5% | -1.9% / 2.3% | -1.7% / 3.6% | -1.2% / 1.9% | -2.0% / 3.0% | -1.2% / 2.7% |
| lua/closures | 7.6% | +2.6% / 4.8% | +2.5% / 6.8% | +0.6% / 11.1% | 2.6% | +1.0% / 8.3% | -1.1% / 6.2% | -0.2% / 5.8% | +3.0% / 4.7% | +2.6% / 6.9% |
| lua/coroutines | 3.5% | -0.7% / 3.1% | +1.1% / 6.1% | +0.6% / 4.3% | 2.6% | +1.6% / 3.7% | +2.3% / 4.2% | +1.5% / 4.4% | +2.0% / 2.8% | +2.1% / 1.6% |
| lua/format | 1.9% | +0.0% / 2.4% | +0.2% / 1.7% | +0.4% / 0.5% | 1.6% | +0.5% / 3.7% | -0.7% / 1.8% | -0.4% / 1.5% | +0.6% / 3.2% | -0.2% / 1.4% |
| lua/gc | 3.3% | +0.5% / 5.7% | +2.2% / 3.1% | +1.0% / 7.8% | 1.7% | -0.5% / 3.4% | -0.3% / 2.7% | +0.2% / 4.1% | -0.6% / 5.7% | -0.9% / 2.5% |
| lua/math | 3.4% | -0.4% / 2.5% | -1.8% / 7.8% | -1.5% / 1.4% | 4.1% | -1.6% / 3.2% | +0.1% / 4.5% | -1.8% / 2.2% | -1.2% / 5.1% | -0.6% / 2.3% |
| lua/objects | 4.8% | -6.0% / 4.1% | -2.7% / 3.2% | -1.7% / 7.6% | 4.2% | +0.6% / 6.2% | +0.4% / 5.7% | +1.5% / 4.1% | +1.6% / 4.5% | +0.0% / 2.3% |
| lua/strings | 1.8% | -2.2% / 3.8% | -0.5% / 4.6% | +0.1% / 5.7% | 2.0% | -0.4% / 5.4% | -2.2% / 2.3% | -1.6% / 4.1% | -0.4% / 4.1% | -0.9% / 5.3% |
| lua/tables | 21.2% | +4.7% / 4.1% | -0.2% / 17.5% | -6.6% / 8.8% | 18.1% | -6.0% / 11.9% | +1.6% / 30.2% | -3.7% / 18.0% | -3.8% / 17.2% | -4.5% / 15.3% |
| sqlite | 3.2% | +2.0% / 5.2% | +2.9% / 4.0% | +0.2% / 4.7% | 3.0% | -0.4% / 3.9% | -0.6% / 3.7% | -0.8% / 7.6% | -0.2% / 3.9% | +0.1% / 2.9% |
| qjs | 3.3% | -1.7% / 1.3% | -0.2% / 4.1% | +0.4% / 2.4% | 1.8% | +1.0% / 1.7% | +0.4% / 3.4% | -0.3% / 2.8% | +0.4% / 1.5% | -0.4% / 2.2% |
| awk | 2.3% | +1.8% / 3.6% | +0.8% / 3.9% | +1.2% / 3.7% | 5.0% | +0.7% / 3.4% | -0.2% / 5.6% | -2.7% / 6.9% | -0.6% / 2.3% | +1.1% / 5.0% |
| zlib | 2.2% | -0.6% / 1.2% | -1.5% / 2.0% | -1.0% / 1.9% | 1.8% | -1.7% / 2.4% | +0.3% / 5.1% | +0.3% / 1.8% | -1.1% / 2.9% | -1.2% / 3.1% |
| doom | 13.3% | -3.9% / 3.3% | -6.2% / 7.4% | -4.4% / 10.7% | 11.3% | -5.1% / 10.6% | -6.1% / 3.1% | -3.6% / 9.7% | -2.9% / 12.7% | -3.7% / 9.6% |

Geomean over the 14 workloads (vs B, same run): F −0.5%, L −0.3%, J −0.8% (c1) and −0.9% (c2),
I −0.6%, K −0.9%, A −0.4%, S −0.6%.

`.text` growth (Lua / SQLite / DOOM): F +8.4% (Lua); L +1.8% (Lua); J +1.5% / +1.8% / +1.5%;
I +3.2% / +3.1% / +3.3%; K +4.6% / +5.0% / +4.7%; A +2.5% / +2.5% / +2.4%; S +0.9% / +0.9% / +1.2%.

Reading:

- **J is kept.** It is the only candidate that makes both layout-sensitive workloads faster in
  both runs: `tables.lua` −6.6% and −6.0%, DOOM −4.4% and −5.1%, and it narrows the spread of
  `tables.lua` from 21% to 9% and from 18% to 12%. The other twelve workloads change by less than
  their noise. It costs 1.5–1.8% of `.text`.
- J does not remove DOOM's spread (13% → 11%, 11% → 11%): its inner loop can still cross a 64-byte
  line as long as its jump does not cross a 32-byte one.
- **F dropped**: it makes every function start the same mod 64 and so removes most of the spread
  (`tables.lua` 4%), but it fixes `tables.lua` at a slow placement (+4.7%) and costs 8% of `.text`.
  Where the function starts is not what matters; where its branches fall inside it is.
- **I dropped**: it removes DOOM's spread (3%) and is −6.1% there, but `tables.lua` gets a 30%
  spread and +1.6%, and it costs 3.2% of `.text`. **K** (J + I) is worse than J alone on both big
  workloads, so I does not combine with J either.
- **L, A, S dropped**: each is smaller than J on `tables.lua` and DOOM. S is cheaper (+0.9%) but
  gives −4.5%/−3.7% against J's −6.0%/−5.1%.
- Hot/cold block placement was not tried: without a profile the back end has no block
  frequencies beyond loop depth, and the two sensitive workloads are dominated by small hot
  functions and one inner loop that are already contiguous.

## Result: what M29 does

At own `-O1` only, when hcc itself assembles its output (`-c`, and `--link` of C inputs), it
passes `-Wa,-mbranches-within-32B-boundaries` to the system C compiler driver, so the GNU
assembler pads (segment prefixes, else NOPs) so that no conditional jump, fused
compare-and-jump or unconditional jump crosses or ends on a 32-byte boundary. A new pass name
`align` in `--own-passes=` switches it (part of `all`, so `-O1`; absent at `-O0`). The `-S`
listing is unchanged, so `-O0` objects, listings and every `-O1` listing are byte-identical to
M28; only the encoding of `-O1` objects differs. The objects' `.text` sections become 32-byte
aligned, which the linker keeps.

The compiler itself places no alignment directive, because the loop and function alignments I
tried at assembly level (F, L, I) were worse or no better than J (above).

### Measured (final build vs M28, same session)

| | M28 | M29 | Change |
|---|---:|---:|---:|
| Lua `Ir` | 83.7026G | 83.8662G | +0.20% |
| SQLite `Ir` | 4.3606G | 4.3700G | +0.21% |
| DOOM `Ir` | 30.0462G | 30.7405G | +2.31% |
| QuickJS `Ir` | 6.6732G | 6.7042G | +0.47% |
| zlib `Ir` | 5.5766G | 5.5766G | 0.00% |
| awk `Ir` | 2.5806G | 2.5879G | +0.28% |
| `.text` Lua / SQLite / DOOM | 251,998 / 1,686,734 / 301,262 | 255,886 / 1,717,038 / 305,774 | +1.54% / +1.80% / +1.50% |
| `.text` QuickJS / zlib / awk | 1,513,534 / 71,474 / 105,473 | 1,530,542 / 72,525 / 107,685 | +1.12% / +1.47% / +2.10% |

`Ir` rises a little because the padding NOPs execute (DOOM's 21-byte inner loop gets a few).
Callgrind counts them as instructions; the wall time falls where it matters.
