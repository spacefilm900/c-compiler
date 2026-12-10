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
