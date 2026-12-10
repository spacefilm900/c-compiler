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

(pending)
