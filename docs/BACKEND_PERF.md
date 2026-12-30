# Own back end, performance against LLVM (M9 to M13)

> **Note (2026-12-30).** This report keeps its original wording. The back-end it calls the "own back end" is hcc's own native back-end, and its option, then `--backend=own`, is now `--backend=hcc` (`--backend=own` still works as an alias).

Milestone 9 of [BACKEND_DESIGN.md](BACKEND_DESIGN.md) asks for a true
comparison of the own back end with hcc's LLVM path, after Lua, SQLite
and DOOM have passed at `-O0` and `-O1`. Milestone 10 asked whether
fuller register allocation at `-O1` narrows the gap; milestone 11 asked
the same after `float`, `double` and `<2 x float>` can live in `%xmm`
registers; milestone 12 asks it again after instruction selection
(addressing-mode folding, compare-and-branch fusion, two-address SSE,
and a small peephole); milestone 13 asks it once more after CSE/GVN,
loop-invariant code motion and inlining of small functions. The
correctness results are in [STATUS.md](../STATUS.md).

Five quiet-box runs are recorded here, all on 4 December 2026
(Europe/London), with the same method, the same Clang (Debian 19.1.7),
and the same 8-CPU machine:

- **M9**: 08:07–08:28, compiler `14265f9` (the M8 merge; later
  `backend-m9` commits did not change code generation). 1-minute load
  0.53 at the start and 1.55 at the end.
- **M10**: 10:46–11:09, compiler `705d9a3`. 1-minute load 0.89 at the
  start and 1.42 at the end. The 5- and 15-minute averages at the start
  were still 2.17 and 2.54 from the gates that had just finished, so
  absolute times on this run are a little higher even for llvm and
  Clang. The ratios (own `-O1` over llvm `-O0` and llvm `-O2`) are the
  fair comparison.
- **M11** (after): 14:02–14:24, compiler `50f6fbd`. 1-minute load 0.45
  at the start and 1.53 at the end. The 5- and 15-minute averages at
  the start were still 2.81 and 3.49 from the gates that had just
  finished, the same kind of leftover as on the M10 run. Ratios, not
  absolute times, are the fair comparison with M10.
- **M12** (after): 17:16–17:37, compiler `0f98ee0`. 1-minute load 0.80
  at the start and 2.03 at the end (the run itself). The 5- and
  15-minute averages at the start were 1.32 and 1.52, quieter leftover
  than on the M11 run. Ratios, not absolute times, are the fair
  comparison with M11.
- **M13** (after): 21:00–21:20, compiler `41fa7e9`. 1-minute load 2.42
  at the start and 1.37 at the end. The 5- and 15-minute averages at
  the start were 2.03 and 1.67 from work that had just finished, and
  the bench script warned that a 1-minute load above 1.5 may make
  times noisy. The llvm `-O0` and llvm `-O2` medians also moved
  versus the M12 session, so ratios, not absolute times, are the fair
  comparison with M12.

Reproduce the M13 figures with:

```
python3 tools/own_big_bench.py --repeat 5 --jobs "$(nproc)" \
  --work /tmp/own-big-bench --json /tmp/own-big-bench.json --markdown /tmp/own-big-bench.md
```

`--resume` on the same `--work` and `--json` continues a stopped run.

## Method

Four ways of building the same sources with hcc, plus a Clang `-O2` oracle:

| Label | How the objects are written |
|---|---|
| own-O0 | `hcc --backend=own -O0 -c` (spill everything) |
| own-O1 | `hcc --backend=own -O1 -c` (constfold, dce, mem2reg, linear-scan regalloc; from M13 also inlining, GVN and LICM; from M14 register-aware instruction selection; from M20 branch simplification and loop rotation) |
| llvm-O0 | hcc emits LLVM IR; Clang compiles that IR at `-O0` |
| llvm-O2 | hcc emits LLVM IR; Clang compiles that IR at `-O2` |
| clang-O2 | Clang compiles the C sources at `-O2` (oracle) |

Every executable is linked with Clang, with the same libraries as the
correctness harnesses. The comparison that matters is own against llvm:
the same frontend, two back ends. Clang `-O2` is there to show whether
hcc's IR itself is leaving much on the table.

Each workload is run five times. The sample is the outer loop; the build
order rotates from one sample to the next, as in `tools/own_bench.py`,
so no build always runs first. Workloads run one at a time. The table
reports the median wall time and the median CPU time (user + system).
On these runs they agreed to a few milliseconds, so the box was
compute-bound.

Compile times are the wall and CPU time of compiling every translation
unit with eight jobs and then linking. `.text` is the total size of the
`.text` and `.text.*` sections of the objects that go into the program
(not the linked image).

Workloads:

- The nine Lua scripts in `harness/lua`, run by the release interpreter
  (`lua`, not the `ltests` build).
- `tools/own_big_bench_sqlite.sql`: the same shape as
  `harness/sqlite/09_random_seed.sql` (a fixed LCG, a group-by, a range
  filter, `integrity_check`) but 200,000 rows instead of 8,000. The
  correctness scripts finish in a fraction of a second and are too short
  to time.
- One DOOM timedemo, `freedoom2` DEMO1, the shortest of the eight
  Freedoom demos. All eight demos were compared for correctness; only
  this one is timed, so five interleaved runs stay practical.

## M9 results (before)

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.373 | 0.346 | 0.362 | 1.219 | 0.736 |
| sqlite | compile wall (s) | 3.146 | 3.038 | 2.294 | 23.64 | 22.05 |
| doom | compile wall (s) | 0.494 | 0.506 | 0.602 | 1.053 | 0.896 |
| lua | compile CPU (s) | 1.565 | 1.508 | 1.887 | 4.701 | 4.173 |
| sqlite | compile CPU (s) | 4.039 | 3.820 | 2.883 | 27.71 | 25.56 |
| doom | compile CPU (s) | 2.930 | 2.730 | 3.379 | 7.248 | 5.823 |
| lua | .text bytes | 1,213,448 | 508,554 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 3,400,520 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 654,847 | 348,706 | 248,854 | 247,695 |

`.text` at own `-O1` was 1.60× (Lua), 1.80× (SQLite) and 1.88× (DOOM)
the llvm `-O0` size, and 2.33–2.63× the llvm `-O2` size.

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster).

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 33.09 | 4.410 | 2.345 | 0.873 | 0.982 | 1.88× | 5.05× |
| lua/closures.lua | 1.623 | 0.306 | 0.211 | 0.126 | 0.144 | 1.45× | 2.43× |
| lua/coroutines.lua | 1.464 | 0.251 | 0.129 | 0.072 | 0.070 | 1.95× | 3.47× |
| lua/format.lua | 0.810 | 0.186 | 0.128 | 0.091 | 0.090 | 1.46× | 2.04× |
| lua/gc.lua | 2.868 | 0.579 | 0.344 | 0.203 | 0.205 | 1.69× | 2.85× |
| lua/math.lua | 28.31 | 3.285 | 2.088 | 0.862 | 0.922 | 1.57× | 3.81× |
| lua/objects.lua | 4.577 | 0.760 | 0.402 | 0.195 | 0.190 | 1.89× | 3.91× |
| lua/strings.lua | 0.692 | 0.128 | 0.081 | 0.052 | 0.044 | 1.58× | 2.45× |
| lua/tables.lua | 56.76 | 7.617 | 3.590 | 1.461 | 1.507 | 2.12× | 5.22× |
| sqlite (200,000-row script) | 5.689 | 1.233 | 0.505 | 0.246 | 0.257 | 2.44× | 5.01× |
| doom/freedoom2/demo1 | 46.29 | 6.973 | 3.132 | 1.766 | 1.789 | 2.23× | 3.95× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 33.09 | 4.410 | 2.344 | 0.873 | 0.980 |
| lua/closures.lua | 1.623 | 0.306 | 0.210 | 0.126 | 0.143 |
| lua/coroutines.lua | 1.463 | 0.251 | 0.128 | 0.072 | 0.070 |
| lua/format.lua | 0.810 | 0.186 | 0.127 | 0.091 | 0.090 |
| lua/gc.lua | 2.868 | 0.579 | 0.343 | 0.203 | 0.205 |
| lua/math.lua | 28.30 | 3.284 | 2.088 | 0.862 | 0.921 |
| lua/objects.lua | 4.577 | 0.760 | 0.402 | 0.194 | 0.190 |
| lua/strings.lua | 0.692 | 0.127 | 0.081 | 0.052 | 0.044 |
| lua/tables.lua | 56.75 | 7.616 | 3.588 | 1.460 | 1.506 |
| sqlite (200,000-row script) | 5.661 | 1.216 | 0.495 | 0.238 | 0.244 |
| doom/freedoom2/demo1 | 46.26 | 6.962 | 3.132 | 1.765 | 1.788 |

own `-O1` was 1.45–2.44 times slower than llvm `-O0`, and 2.0–5.2 times
slower than llvm `-O2`. Against its own spill-everything build it was
4.4–8.6 times faster.

## M10 results

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.361 | 0.433 | 0.326 | 1.184 | 0.715 |
| sqlite | compile wall (s) | 3.532 | 3.902 | 2.337 | 23.17 | 23.87 |
| doom | compile wall (s) | 0.464 | 0.398 | 0.493 | 0.994 | 0.966 |
| lua | compile CPU (s) | 1.673 | 1.641 | 1.844 | 4.787 | 4.054 |
| sqlite | compile CPU (s) | 4.430 | 4.939 | 2.930 | 26.88 | 27.87 |
| doom | compile CPU (s) | 2.846 | 2.572 | 3.406 | 6.659 | 6.373 |
| lua | .text bytes | 1,213,448 | 472,620 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 3,267,453 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 611,486 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is byte-for-byte the same size as in M9 on all three
programs, which is what we expect if `-O0` is unchanged. own `-O1`
`.text` is smaller: 1.49× (Lua), 1.73× (SQLite) and 1.75× (DOOM) the
llvm `-O0` size (was 1.60×, 1.80×, 1.88×), and 2.24–2.46× the llvm
`-O2` size (was 2.33–2.63×). Compile time is still in the same band:
SQLite about 4 seconds at own `-O1`, against about 23 seconds for
Clang `-O2`.

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster).

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 35.69 | 4.503 | 2.571 | 0.892 | 1.014 | 1.75× | 5.05× |
| lua/closures.lua | 1.791 | 0.374 | 0.237 | 0.177 | 0.167 | 1.58× | 2.12× |
| lua/coroutines.lua | 1.582 | 0.272 | 0.149 | 0.076 | 0.074 | 1.82× | 3.57× |
| lua/format.lua | 0.881 | 0.202 | 0.143 | 0.103 | 0.103 | 1.41× | 1.96× |
| lua/gc.lua | 3.074 | 0.562 | 0.382 | 0.223 | 0.225 | 1.47× | 2.52× |
| lua/math.lua | 30.14 | 3.573 | 2.258 | 0.924 | 0.991 | 1.58× | 3.87× |
| lua/objects.lua | 4.894 | 0.833 | 0.437 | 0.186 | 0.199 | 1.91× | 4.48× |
| lua/strings.lua | 0.730 | 0.124 | 0.081 | 0.055 | 0.046 | 1.52× | 2.26× |
| lua/tables.lua | 64.86 | 8.220 | 4.123 | 1.685 | 1.566 | 1.99× | 4.88× |
| sqlite (200,000-row script) | 6.654 | 1.307 | 0.597 | 0.299 | 0.295 | 2.19× | 4.37× |
| doom/freedoom2/demo1 | 52.37 | 7.162 | 3.777 | 2.005 | 2.201 | 1.90× | 3.57× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 35.68 | 4.501 | 2.570 | 0.892 | 1.014 |
| lua/closures.lua | 1.790 | 0.373 | 0.236 | 0.176 | 0.166 |
| lua/coroutines.lua | 1.581 | 0.271 | 0.149 | 0.076 | 0.074 |
| lua/format.lua | 0.880 | 0.201 | 0.142 | 0.103 | 0.103 |
| lua/gc.lua | 3.074 | 0.561 | 0.381 | 0.222 | 0.225 |
| lua/math.lua | 30.12 | 3.571 | 2.257 | 0.922 | 0.990 |
| lua/objects.lua | 4.893 | 0.832 | 0.437 | 0.185 | 0.199 |
| lua/strings.lua | 0.729 | 0.123 | 0.081 | 0.055 | 0.046 |
| lua/tables.lua | 64.83 | 8.219 | 4.122 | 1.685 | 1.565 |
| sqlite (200,000-row script) | 6.645 | 1.298 | 0.590 | 0.291 | 0.288 |
| doom/freedoom2/demo1 | 52.37 | 7.161 | 3.776 | 2.005 | 2.199 |

## M9 and M10

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M9 then M10:

| Workload | vs llvm-O0 M9 | vs llvm-O0 M10 | vs llvm-O2 M9 | vs llvm-O2 M10 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.88× | 1.75× | 5.05× | 5.05× |
| lua/closures.lua | 1.45× | 1.58× | 2.43× | 2.12× |
| lua/coroutines.lua | 1.95× | 1.82× | 3.47× | 3.57× |
| lua/format.lua | 1.46× | 1.41× | 2.04× | 1.96× |
| lua/gc.lua | 1.69× | 1.47× | 2.85× | 2.52× |
| lua/math.lua | 1.57× | 1.58× | 3.81× | 3.87× |
| lua/objects.lua | 1.89× | 1.91× | 3.91× | 4.48× |
| lua/strings.lua | 1.58× | 1.52× | 2.45× | 2.26× |
| lua/tables.lua | 2.12× | 1.99× | 5.22× | 4.88× |
| sqlite (200,000-row script) | 2.44× | 2.19× | 5.01× | 4.37× |
| doom/freedoom2/demo1 | 2.23× | 1.90× | 3.95× | 3.57× |

The range against llvm `-O0` tightens from 1.45–2.44× to 1.41–2.19×,
and against llvm `-O2` from 2.0–5.2× to 1.96–5.05×. The heavier
programs, which sat at the slow end in M9, are the ones that move most:
`tables.lua` 2.12×/5.22× to 1.99×/4.88×, the SQLite script 2.44×/5.01×
to 2.19×/4.37×, the DOOM demo 2.23×/3.95× to 1.90×/3.57×,
`benchmarks.lua` 1.88×/5.05× to 1.75×/5.05×. A few shorter workloads
are essentially unchanged or a little noisier (`math.lua` 1.57× to
1.58× against llvm `-O0`; `objects.lua` 3.91× to 4.48× against llvm
`-O2`; `closures.lua` 1.45× to 1.58× against llvm `-O0`).

Against its own spill-everything build, own `-O1` is 4.4–8.4 times
faster (was 4.4–8.6×). On the heavier programs that is 5.1–7.9× (SQLite
5.1×, DOOM 7.3×, `benchmarks` 7.9×, `tables` 7.9×, `math` 8.4×).

That is a modest win for the fuller allocator on most workloads, most
visible on the larger programs and in `.text` size, not a jump to llvm
`-O0`. It is not uniform: `objects.lua` is a little slower against both
llvm `-O0` and llvm `-O2`. Hole-based live-range splitting stayed disabled, because
enabling it miscompiled existing tests; only second-chance unspill of
a whole interval is on. Floats in `%xmm` are still later. llvm `-O2`
still adds the rest of LLVM's optimiser (inlining and so on), which
this back end does not attempt.

Clang `-O2` on the C sources remains essentially the same speed as
Clang `-O2` on hcc's IR, so hcc's IR is still not obviously weak once
LLVM's `-O2` optimiser has run.

## M11 results (after)

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.379 | 0.538 | 0.340 | 1.220 | 0.738 |
| sqlite | compile wall (s) | 3.257 | 3.614 | 2.265 | 23.25 | 22.90 |
| doom | compile wall (s) | 0.454 | 0.423 | 0.560 | 1.195 | 0.987 |
| lua | compile CPU (s) | 1.656 | 1.809 | 1.961 | 5.048 | 4.380 |
| sqlite | compile CPU (s) | 4.122 | 4.570 | 2.846 | 27.18 | 26.50 |
| doom | compile CPU (s) | 2.856 | 2.637 | 3.850 | 7.839 | 6.386 |
| lua | .text bytes | 1,213,448 | 476,790 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 3,272,061 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 611,438 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as in M9 and M10 on all three
programs, which is what we expect if `-O0` is unchanged (the M11
branch also compared `-O0` assembly with M10 on 185 C files: no
differences). own `-O1` `.text` is almost unchanged from M10: Lua
476,790 bytes (was 472,620), SQLite 3,272,061 (was 3,267,453), DOOM
611,438 (was 611,486). Against llvm `-O0` that is still 1.50×, 1.73×
and 1.75× (M10 was 1.49×, 1.73× and 1.75×). Compile time stays in the
same band.

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster).

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 35.20 | 4.338 | 2.439 | 0.883 | 1.040 | 1.78× | 4.91× |
| lua/closures.lua | 1.729 | 0.346 | 0.243 | 0.167 | 0.182 | 1.42× | 2.07× |
| lua/coroutines.lua | 1.589 | 0.257 | 0.143 | 0.077 | 0.076 | 1.80× | 3.33× |
| lua/format.lua | 0.818 | 0.190 | 0.132 | 0.095 | 0.095 | 1.44× | 1.99× |
| lua/gc.lua | 2.996 | 0.541 | 0.379 | 0.226 | 0.212 | 1.43× | 2.40× |
| lua/math.lua | 31.51 | 3.894 | 2.313 | 0.987 | 0.991 | 1.68× | 3.95× |
| lua/objects.lua | 4.985 | 0.783 | 0.436 | 0.175 | 0.200 | 1.80× | 4.48× |
| lua/strings.lua | 0.752 | 0.131 | 0.086 | 0.058 | 0.046 | 1.53× | 2.24× |
| lua/tables.lua | 60.59 | 8.205 | 3.976 | 1.598 | 1.522 | 2.06× | 5.13× |
| sqlite (200,000-row script) | 6.028 | 1.220 | 0.554 | 0.258 | 0.260 | 2.20× | 4.73× |
| doom/freedoom2/demo1 | 47.54 | 6.178 | 3.252 | 1.747 | 1.850 | 1.90× | 3.54× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 35.19 | 4.338 | 2.438 | 0.882 | 1.039 |
| lua/closures.lua | 1.728 | 0.346 | 0.243 | 0.167 | 0.181 |
| lua/coroutines.lua | 1.588 | 0.257 | 0.142 | 0.077 | 0.076 |
| lua/format.lua | 0.817 | 0.189 | 0.131 | 0.095 | 0.095 |
| lua/gc.lua | 2.995 | 0.541 | 0.379 | 0.225 | 0.212 |
| lua/math.lua | 31.49 | 3.893 | 2.312 | 0.987 | 0.991 |
| lua/objects.lua | 4.985 | 0.783 | 0.436 | 0.174 | 0.200 |
| lua/strings.lua | 0.751 | 0.131 | 0.085 | 0.058 | 0.046 |
| lua/tables.lua | 60.59 | 8.204 | 3.973 | 1.598 | 1.522 |
| sqlite (200,000-row script) | 5.994 | 1.208 | 0.537 | 0.243 | 0.249 |
| doom/freedoom2/demo1 | 47.54 | 6.177 | 3.251 | 1.746 | 1.850 |

## M10 and M11

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M10 then M11:

| Workload | vs llvm-O0 M10 | vs llvm-O0 M11 | vs llvm-O2 M10 | vs llvm-O2 M11 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.75× | 1.78× | 5.05× | 4.91× |
| lua/closures.lua | 1.58× | 1.42× | 2.12× | 2.07× |
| lua/coroutines.lua | 1.82× | 1.80× | 3.57× | 3.33× |
| lua/format.lua | 1.41× | 1.44× | 1.96× | 1.99× |
| lua/gc.lua | 1.47× | 1.43× | 2.52× | 2.40× |
| lua/math.lua | 1.58× | 1.68× | 3.87× | 3.95× |
| lua/objects.lua | 1.91× | 1.80× | 4.48× | 4.48× |
| lua/strings.lua | 1.52× | 1.53× | 2.26× | 2.24× |
| lua/tables.lua | 1.99× | 2.06× | 4.88× | 5.13× |
| sqlite (200,000-row script) | 2.19× | 2.20× | 4.37× | 4.73× |
| doom/freedoom2/demo1 | 1.90× | 1.90× | 3.57× | 3.54× |

The range against llvm `-O0` is 1.42–2.20× (was 1.41–2.19× in M10),
and against llvm `-O2` is 1.99–5.13× (was 1.96–5.05×). This is not a
consistent speed win over M10. A few shorter Lua workloads improve
(`closures.lua` 1.58× to 1.42× against llvm `-O0`; `objects.lua` 1.91×
to 1.80×; `gc.lua` 1.47× to 1.43×; `coroutines.lua` 3.57× to 3.33×
against llvm `-O2`). The heavier programs are flat or a little slower
(`tables.lua` 1.99×/4.88× to 2.06×/5.13×, the SQLite script 2.19×/4.37×
to 2.20×/4.73×, `math.lua` 1.58× to 1.68× against llvm `-O0`). The
DOOM demo is unchanged against llvm `-O0` (1.90×) and essentially
unchanged against llvm `-O2` (3.57× to 3.54×).

Against its own spill-everything build, own `-O1` is 4.3–8.1 times
faster (was 4.4–8.4× in M10). On the heavier programs that is 4.9–8.1×
(SQLite 4.9×, `tables` 7.4×, DOOM 7.7×, `math` 8.1×, `benchmarks`
8.1×).

Putting floats in `%xmm` is first of all a correctness and code-shape
change: values no longer bounce through a general register with
`movd`/`movq`. The save and restore around ABI calls and runtime
helpers (every XMM register is caller-saved) can add instructions, and
Lua's `.text` grew by about 4 KiB. The run-time effect on these
workloads is mixed and, on several of them, within the sort of
run-to-run movement already seen between M9 and M10. It is not a jump
toward llvm `-O0`. Instruction selection, CSE and inlining are still
later (M12 and M13).

Clang `-O2` on the C sources remains essentially the same speed as
Clang `-O2` on hcc's IR, so hcc's IR is still not obviously weak once
LLVM's `-O2` optimiser has run.

## M12 results (after)

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.320 | 0.659 | 0.348 | 1.249 | 0.754 |
| sqlite | compile wall (s) | 2.956 | 6.420 | 2.381 | 23.95 | 24.04 |
| doom | compile wall (s) | 0.459 | 0.447 | 0.594 | 1.046 | 0.958 |
| lua | compile CPU (s) | 1.575 | 1.981 | 2.135 | 5.375 | 4.208 |
| sqlite | compile CPU (s) | 3.695 | 8.171 | 3.050 | 27.71 | 27.62 |
| doom | compile CPU (s) | 2.766 | 2.885 | 4.144 | 7.024 | 6.322 |
| lua | .text bytes | 1,213,448 | 401,115 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 2,731,142 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 519,744 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as in M9–M11 on all three programs,
which is what we expect if `-O0` is unchanged (the M12 branch also
compared `-O0` assembly with M11 on 611 C files: no differences). own
`-O1` `.text` shrank from M11: Lua 401,115 bytes (was 476,790), SQLite
2,731,142 (was 3,272,061), DOOM 519,744 (was 611,438). Against llvm
`-O0` that is 1.26×, 1.45× and 1.49× (M11 was 1.50×, 1.73× and 1.75×).
Compile time stays in the same band, except SQLite at own `-O1` is
slower to compile (6.42 s wall, was 3.61 s) because the selector does
more work.

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster).

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 34.38 | 3.352 | 2.375 | 0.871 | 0.971 | 1.41× | 3.85× |
| lua/closures.lua | 1.729 | 0.308 | 0.223 | 0.156 | 0.166 | 1.38× | 1.97× |
| lua/coroutines.lua | 1.559 | 0.209 | 0.138 | 0.076 | 0.075 | 1.51× | 2.73× |
| lua/format.lua | 0.867 | 0.169 | 0.146 | 0.099 | 0.098 | 1.16× | 1.71× |
| lua/gc.lua | 3.219 | 0.507 | 0.402 | 0.233 | 0.231 | 1.26× | 2.18× |
| lua/math.lua | 30.05 | 2.898 | 2.332 | 0.893 | 0.978 | 1.24× | 3.24× |
| lua/objects.lua | 4.767 | 0.594 | 0.409 | 0.180 | 0.173 | 1.45× | 3.30× |
| lua/strings.lua | 0.725 | 0.114 | 0.083 | 0.056 | 0.047 | 1.38× | 2.06× |
| lua/tables.lua | 59.22 | 6.180 | 3.635 | 1.508 | 1.566 | 1.70× | 4.10× |
| sqlite (200,000-row script) | 5.801 | 1.035 | 0.531 | 0.277 | 0.266 | 1.95× | 3.74× |
| doom/freedoom2/demo1 | 48.64 | 5.120 | 3.241 | 1.806 | 1.932 | 1.58× | 2.83× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 34.36 | 3.351 | 2.374 | 0.871 | 0.971 |
| lua/closures.lua | 1.728 | 0.307 | 0.223 | 0.156 | 0.166 |
| lua/coroutines.lua | 1.559 | 0.209 | 0.138 | 0.076 | 0.075 |
| lua/format.lua | 0.866 | 0.168 | 0.145 | 0.098 | 0.097 |
| lua/gc.lua | 3.218 | 0.507 | 0.401 | 0.233 | 0.231 |
| lua/math.lua | 30.05 | 2.898 | 2.331 | 0.893 | 0.977 |
| lua/objects.lua | 4.767 | 0.594 | 0.408 | 0.180 | 0.173 |
| lua/strings.lua | 0.724 | 0.114 | 0.083 | 0.055 | 0.047 |
| lua/tables.lua | 59.21 | 6.175 | 3.634 | 1.508 | 1.565 |
| sqlite (200,000-row script) | 5.789 | 1.019 | 0.521 | 0.257 | 0.255 |
| doom/freedoom2/demo1 | 48.62 | 5.116 | 3.241 | 1.806 | 1.931 |

## M11 and M12

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M11 then M12:

| Workload | vs llvm-O0 M11 | vs llvm-O0 M12 | vs llvm-O2 M11 | vs llvm-O2 M12 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.78× | 1.41× | 4.91× | 3.85× |
| lua/closures.lua | 1.42× | 1.38× | 2.07× | 1.97× |
| lua/coroutines.lua | 1.80× | 1.51× | 3.33× | 2.73× |
| lua/format.lua | 1.44× | 1.16× | 1.99× | 1.71× |
| lua/gc.lua | 1.43× | 1.26× | 2.40× | 2.18× |
| lua/math.lua | 1.68× | 1.24× | 3.95× | 3.24× |
| lua/objects.lua | 1.80× | 1.45× | 4.48× | 3.30× |
| lua/strings.lua | 1.53× | 1.38× | 2.24× | 2.06× |
| lua/tables.lua | 2.06× | 1.70× | 5.13× | 4.10× |
| sqlite (200,000-row script) | 2.20× | 1.95× | 4.73× | 3.74× |
| doom/freedoom2/demo1 | 1.90× | 1.58× | 3.54× | 2.83× |

The range against llvm `-O0` is 1.16–1.95× (was 1.42–2.20× in M11),
and against llvm `-O2` is 1.71–4.10× (was 1.99–5.13×). This is a
consistent speed win on every workload. The float-op overhead that M11
exposed is gone: `math.lua` went from 1.68× to 1.24× against llvm
`-O0` (and 3.95× to 3.24× against llvm `-O2`), which is what two-address
SSE (`addsd %xmmB, %xmmD` into the home, without a bounce through
`%xmm0`/`%xmm1`) was for. The heavier programs also improved
(`tables.lua` 2.06×/5.13× to 1.70×/4.10×, the SQLite script
2.20×/4.73× to 1.95×/3.74×, the DOOM demo 1.90×/3.54× to 1.58×/2.83×,
`benchmarks.lua` 1.78×/4.91× to 1.41×/3.85×). The shortest Lua scripts
improved too (`format.lua` 1.44× to 1.16×, `gc.lua` 1.43× to 1.26×,
`objects.lua` 1.80×/4.48× to 1.45×/3.30×).

Against its own spill-everything build, own `-O1` is 5.1–10.4 times
faster (was 4.3–8.1× in M11). On the heavier programs that is 5.6–10.4×
(SQLite 5.6×, `tables` 9.6×, DOOM 9.5×, `math` 10.4×, `benchmarks`
10.3×).

Instruction selection is the first milestone that clearly narrows the
gap to llvm `-O0` on these workloads. The remaining distance is still
real: even `format.lua` is 1.16× slower than llvm `-O0`, and `tables.lua`
is 1.70×. CSE, loop-invariant motion and inlining are still later
(M13).

Clang `-O2` on the C sources remains essentially the same speed as
Clang `-O2` on hcc's IR, so hcc's IR is still not obviously weak once
LLVM's `-O2` optimiser has run.


## M13 results (after)

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.351 | 1.108 | 0.296 | 1.112 | 0.726 |
| sqlite | compile wall (s) | 2.895 | 9.707 | 2.211 | 22.29 | 21.10 |
| doom | compile wall (s) | 0.375 | 0.430 | 0.488 | 1.042 | 0.906 |
| lua | compile CPU (s) | 1.607 | 2.229 | 1.709 | 4.610 | 4.179 |
| sqlite | compile CPU (s) | 3.629 | 11.83 | 2.778 | 25.86 | 24.44 |
| doom | compile CPU (s) | 2.470 | 2.831 | 3.380 | 7.058 | 5.945 |
| lua | .text bytes | 1,213,448 | 410,126 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 2,805,775 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 536,223 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as in M9–M12 on all three programs,
which is what we expect if `-O0` is unchanged (the M13 branch also
compared `-O0` assembly with M12 on 612 C files: no differences; the
extra accepted file versus earlier identity checks is
`tests/backend/m13_nextrand.c`). own `-O1` `.text` grew a little from
M12: Lua 410,126 bytes (was 401,115), SQLite 2,805,775 (was 2,731,142),
DOOM 536,223 (was 519,744). Against llvm `-O0` that is 1.29×, 1.49× and
1.54× (M12 was 1.26×, 1.45× and 1.49×). The growth is expected: after
GVN, a register-based address is folded only when every use is in the
defining block, so some `lea`s that M12 folded across blocks remain.
Compile time at own `-O1` is higher (Lua 1.11 s wall, was 0.66 s;
SQLite 9.71 s, was 6.42 s) because inlining, GVN and LICM do more work.

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster).

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 34.07 | 3.443 | 2.335 | 0.893 | 1.009 | 1.47× | 3.86× |
| lua/closures.lua | 1.794 | 0.304 | 0.235 | 0.156 | 0.156 | 1.29× | 1.95× |
| lua/coroutines.lua | 1.557 | 0.219 | 0.141 | 0.079 | 0.077 | 1.55× | 2.78× |
| lua/format.lua | 0.819 | 0.160 | 0.132 | 0.093 | 0.093 | 1.21× | 1.72× |
| lua/gc.lua | 2.869 | 0.464 | 0.357 | 0.204 | 0.206 | 1.30× | 2.27× |
| lua/math.lua | 28.96 | 2.812 | 2.116 | 0.873 | 0.936 | 1.33× | 3.22× |
| lua/objects.lua | 4.605 | 0.625 | 0.389 | 0.174 | 0.171 | 1.60× | 3.59× |
| lua/strings.lua | 0.710 | 0.102 | 0.084 | 0.054 | 0.045 | 1.21× | 1.88× |
| lua/tables.lua | 56.35 | 5.694 | 3.462 | 1.436 | 1.487 | 1.64× | 3.97× |
| sqlite (200,000-row script) | 5.497 | 0.948 | 0.482 | 0.248 | 0.250 | 1.97× | 3.82× |
| doom/freedoom2/demo1 | 44.40 | 4.556 | 3.009 | 1.661 | 1.786 | 1.51× | 2.74× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 34.06 | 3.442 | 2.334 | 0.892 | 1.008 |
| lua/closures.lua | 1.794 | 0.304 | 0.235 | 0.156 | 0.156 |
| lua/coroutines.lua | 1.557 | 0.218 | 0.141 | 0.079 | 0.077 |
| lua/format.lua | 0.818 | 0.159 | 0.132 | 0.093 | 0.093 |
| lua/gc.lua | 2.868 | 0.463 | 0.356 | 0.204 | 0.206 |
| lua/math.lua | 28.95 | 2.811 | 2.115 | 0.873 | 0.932 |
| lua/objects.lua | 4.604 | 0.624 | 0.389 | 0.173 | 0.171 |
| lua/strings.lua | 0.710 | 0.101 | 0.084 | 0.054 | 0.045 |
| lua/tables.lua | 56.33 | 5.693 | 3.462 | 1.435 | 1.486 |
| sqlite (200,000-row script) | 5.472 | 0.929 | 0.471 | 0.228 | 0.230 |
| doom/freedoom2/demo1 | 44.39 | 4.555 | 3.008 | 1.660 | 1.785 |

## M12 and M13

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M12 then M13:

| Workload | vs llvm-O0 M12 | vs llvm-O0 M13 | vs llvm-O2 M12 | vs llvm-O2 M13 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.41× | 1.47× | 3.85× | 3.86× |
| lua/closures.lua | 1.38× | 1.29× | 1.97× | 1.95× |
| lua/coroutines.lua | 1.51× | 1.55× | 2.73× | 2.78× |
| lua/format.lua | 1.16× | 1.21× | 1.71× | 1.72× |
| lua/gc.lua | 1.26× | 1.30× | 2.18× | 2.27× |
| lua/math.lua | 1.24× | 1.33× | 3.24× | 3.22× |
| lua/objects.lua | 1.45× | 1.60× | 3.30× | 3.59× |
| lua/strings.lua | 1.38× | 1.21× | 2.06× | 1.88× |
| lua/tables.lua | 1.70× | 1.64× | 4.10× | 3.97× |
| sqlite (200,000-row script) | 1.95× | 1.97× | 3.74× | 3.82× |
| doom/freedoom2/demo1 | 1.58× | 1.51× | 2.83× | 2.74× |

The range against llvm `-O0` is 1.21–1.97× (was 1.16–1.95× in M12),
and against llvm `-O2` is 1.72–3.97× (was 1.71–4.10×). This is not a
consistent speed win. A few workloads improved against llvm `-O0`
(`closures.lua` 1.38× to 1.29×, `strings.lua` 1.38× to 1.21×,
`tables.lua` 1.70× to 1.64×, the DOOM demo 1.58× to 1.51×). Others
moved the other way (`objects.lua` 1.45× to 1.60×, `math.lua` 1.24× to
1.33×, `benchmarks.lua` 1.41× to 1.47×, `format.lua` 1.16× to 1.21×,
`gc.lua` 1.26× to 1.30×, `coroutines.lua` 1.51× to 1.55×, the SQLite
script 1.95× to 1.97×). The same-block restriction on register-based
address folds, which was needed for correctness once GVN ran, is one
reason the picture is mixed: some `lea`s that M12 folded across blocks
are back.

Against its own spill-everything build, own `-O1` is 5.1–10.3 times
faster (was 5.1–10.4× in M12). On the heavier programs that is 5.8–10.3×
(SQLite 5.8×, `tables` 9.9×, DOOM 9.7×, `math` 10.3×, `benchmarks`
9.9×).

CSE, loop-invariant motion and inlining were the last of the three
approved speed-up milestones. They did not reliably narrow the gap to
llvm `-O0` on these workloads. The remaining distance is still real:
even `strings.lua` and `format.lua` are 1.21× slower than llvm `-O0`,
and the SQLite script is 1.97×.

Clang `-O2` on the C sources remains essentially the same speed as
Clang `-O2` on hcc's IR, so hcc's IR is still not obviously weak once
LLVM's `-O2` optimiser has run.

## M14 results (after)

### Executed instructions

Counted with callgrind (`tools/prof` on the `profile-m14` branch, the
same six programs and workloads as the M13 profile, own `-O1` only).
Instructions are billions executed inside the program (C library
excluded). "Scratch moves" adds the profile's four move patterns that
copy into, out of or between `%rax`/`%rcx`/`%rdx` (they overlap, so the
sum can exceed the total); "jcc over jmp" counts a conditional jump that
skips an unconditional one.

| Workload | Instr. M13 | Instr. M14 | M14 / M13 | Scratch moves M13 | Scratch moves M14 | jcc over jmp M13 | jcc over jmp M14 |
|---|---:|---:|---:|---:|---:|---:|---:|
| awk/mixed | 6.13 | 3.33 | 0.54 | 4.57 | 0.35 | 0.30 | 0.01 |
| doom/freedoom2-demo1 | 87.87 | 40.93 | 0.47 | 84.89 | 5.07 | 3.06 | 0.01 |
| lua/benchmarks | 60.64 | 25.74 | 0.42 | 59.28 | 1.08 | 1.53 | 0.00 |
| lua/closures | 3.87 | 1.68 | 0.44 | 3.65 | 0.12 | 0.07 | 0.00 |
| lua/coroutines | 2.66 | 1.33 | 0.50 | 2.32 | 0.14 | 0.06 | 0.00 |
| lua/format | 1.29 | 0.66 | 0.51 | 1.14 | 0.08 | 0.03 | 0.00 |
| lua/gc | 5.79 | 3.13 | 0.54 | 4.73 | 0.39 | 0.15 | 0.00 |
| lua/math | 53.98 | 22.53 | 0.42 | 54.97 | 1.25 | 1.11 | 0.00 |
| lua/objects | 8.74 | 4.44 | 0.51 | 7.52 | 0.53 | 0.22 | 0.00 |
| lua/strings | 1.58 | 0.92 | 0.58 | 1.28 | 0.14 | 0.04 | 0.00 |
| lua/tables | 115.68 | 57.53 | 0.50 | 102.19 | 5.80 | 3.56 | 0.00 |
| qjs/mixed | 18.14 | 11.39 | 0.63 | 12.21 | 1.32 | 0.33 | 0.03 |
| sqlite/bench | 15.49 | 9.20 | 0.59 | 9.94 | 0.46 | 0.33 | 0.02 |
| zlib/deflate-inflate | 29.29 | 14.37 | 0.49 | 25.98 | 0.13 | 0.55 | 0.00 |

Every workload executes 37–58% fewer instructions than at M13, and the
scratch-register moves fell by 89–99%. What is left of the old patterns
includes operations that need a fixed register (division, variable
shifts when `%rcx` holds a value, calls and their arguments), and the
spilled-phi copies between frame slots (`stack_copy_pair`, nearly
unchanged: QuickJS 0.71 to 0.65 billion, SQLite 0.98 to 0.84 billion),
which M16 is for.

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.428 | 1.176 | 0.341 | 1.133 | 0.719 |
| sqlite | compile wall (s) | 3.840 | 9.745 | 2.559 | 21.84 | 23.72 |
| doom | compile wall (s) | 0.446 | 0.436 | 0.504 | 0.950 | 1.037 |
| lua | compile CPU (s) | 1.816 | 2.290 | 1.943 | 4.607 | 3.904 |
| sqlite | compile CPU (s) | 4.773 | 11.95 | 3.159 | 25.38 | 27.04 |
| doom | compile CPU (s) | 2.527 | 2.715 | 3.464 | 6.545 | 5.624 |
| lua | .text bytes | 1,213,448 | 269,000 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,850,647 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 327,472 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as in M9–M13 on all three programs,
as expected if `-O0` is unchanged (the M14 branch also compared `-O0`
assembly with M13 on 641 C files: no differences). own `-O1` `.text`
shrank sharply from M13: Lua 269,000 bytes (was 410,126), SQLite
1,850,647 (was 2,805,775), DOOM 327,472 (was 536,223). That is 0.85×,
0.98× and 0.94× llvm `-O0` (M13 was 1.29×, 1.49× and 1.54×): for the
first time the own back end's `-O1` image is smaller than llvm `-O0` on
all three. Compile time at own `-O1` is essentially the same as M13
(Lua 1.18 s wall, was 1.11 s; SQLite 9.75 s, was 9.71 s).

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster). Same
method, 8 CPUs, 5 December 2026, Europe/London; start load 1.11.

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 33.08 | 1.775 | 2.243 | 0.811 | 0.930 | 0.79× | 2.19× |
| lua/closures.lua | 1.657 | 0.202 | 0.222 | 0.140 | 0.135 | 0.91× | 1.44× |
| lua/coroutines.lua | 1.653 | 0.219 | 0.148 | 0.106 | 0.077 | 1.48× | 2.05× |
| lua/format.lua | 0.840 | 0.141 | 0.175 | 0.102 | 0.109 | 0.81× | 1.39× |
| lua/gc.lua | 2.794 | 0.339 | 0.356 | 0.201 | 0.208 | 0.95× | 1.69× |
| lua/math.lua | 27.55 | 1.486 | 2.022 | 0.828 | 0.894 | 0.73× | 1.80× |
| lua/objects.lua | 4.406 | 0.335 | 0.385 | 0.166 | 0.162 | 0.87× | 2.01× |
| lua/strings.lua | 0.659 | 0.075 | 0.076 | 0.051 | 0.042 | 0.99× | 1.48× |
| lua/tables.lua | 54.15 | 3.803 | 3.325 | 1.379 | 1.396 | 1.14× | 2.76× |
| sqlite (200,000-row script) | 5.358 | 0.652 | 0.485 | 0.240 | 0.239 | 1.35× | 2.71× |
| doom/freedoom2/demo1 | 43.91 | 2.875 | 2.929 | 1.642 | 1.694 | 0.98× | 1.75× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.54 | 1.774 | 2.238 | 0.811 | 0.920 |
| lua/closures.lua | 1.657 | 0.201 | 0.222 | 0.139 | 0.135 |
| lua/coroutines.lua | 1.530 | 0.147 | 0.146 | 0.085 | 0.076 |
| lua/format.lua | 0.800 | 0.122 | 0.127 | 0.093 | 0.091 |
| lua/gc.lua | 2.791 | 0.339 | 0.351 | 0.200 | 0.208 |
| lua/math.lua | 27.55 | 1.486 | 2.022 | 0.828 | 0.893 |
| lua/objects.lua | 4.405 | 0.334 | 0.384 | 0.166 | 0.162 |
| lua/strings.lua | 0.659 | 0.075 | 0.076 | 0.051 | 0.042 |
| lua/tables.lua | 54.14 | 3.796 | 3.325 | 1.372 | 1.395 |
| sqlite (200,000-row script) | 5.342 | 0.635 | 0.471 | 0.228 | 0.225 |
| doom/freedoom2/demo1 | 43.79 | 2.875 | 2.928 | 1.641 | 1.693 |

On the heavier programs, wall and CPU agreed to a few milliseconds.
Two short scripts did not: `coroutines.lua` is 1.48× llvm `-O0` on
wall but 1.01× on CPU (0.147 s against 0.146 s), and `format.lua` is
0.81× on wall but 0.96× on CPU. The wall range 0.73–1.48× therefore
overstates the spread; on CPU it is 0.73–1.35×.

## M13 and M14

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M13 then M14:

| Workload | vs llvm-O0 M13 | vs llvm-O0 M14 | vs llvm-O2 M13 | vs llvm-O2 M14 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.47× | 0.79× | 3.86× | 2.19× |
| lua/closures.lua | 1.29× | 0.91× | 1.95× | 1.44× |
| lua/coroutines.lua | 1.55× | 1.48× | 2.78× | 2.05× |
| lua/format.lua | 1.21× | 0.81× | 1.72× | 1.39× |
| lua/gc.lua | 1.30× | 0.95× | 2.27× | 1.69× |
| lua/math.lua | 1.33× | 0.73× | 3.22× | 1.80× |
| lua/objects.lua | 1.60× | 0.87× | 3.59× | 2.01× |
| lua/strings.lua | 1.21× | 0.99× | 1.88× | 1.48× |
| lua/tables.lua | 1.64× | 1.14× | 3.97× | 2.76× |
| sqlite (200,000-row script) | 1.97× | 1.35× | 3.82× | 2.71× |
| doom/freedoom2/demo1 | 1.51× | 0.98× | 2.74× | 1.75× |

The range against llvm `-O0` is 0.73–1.48× (was 1.21–1.97× in M13),
and against llvm `-O2` is 1.39–2.76× (was 1.72–3.97×). This is a
consistent speed win on every workload that was long enough to time
cleanly. Seven workloads now match or beat llvm `-O0`; the two that
remain behind still moved a long way (`tables.lua` 1.64× to 1.14×, the
SQLite script 1.97× to 1.35×). Against M13's own `-O1` times the
heavier programs are 1.45–1.94 times faster (`math.lua` 2.812 s to
1.486 s, `benchmarks.lua` 3.443 s to 1.775 s, `objects.lua` 0.625 s to
0.335 s, the DOOM demo 4.556 s to 2.875 s, `tables.lua` 5.694 s to
3.803 s, the SQLite script 0.948 s to 0.652 s).

Against its own spill-everything build, own `-O1` is 6.0–18.6 times
faster (was 5.1–10.3× in M13). On the heavier programs that is 8.2–18.6×
(SQLite 8.2×, `tables` 14.2×, DOOM 15.3×, `math` 18.5×, `benchmarks`
18.6×).

What remains against llvm `-O2` is still real: even `format.lua` is
1.39× slower, and `tables.lua` and the SQLite script are 2.7×. The
profile's leftover cost is now spilled-phi copies between frame slots
and operations that need a fixed register, which M15 and M16 are for.

Clang `-O2` on the C sources remains essentially the same speed as
Clang `-O2` on hcc's IR, so hcc's IR is still not obviously weak once
LLVM's `-O2` optimiser has run.

## M15 results (after)

### Executed instructions, library calls and branches

Counted with callgrind as for M14 (`tools/prof`, the same six programs
and workloads, own `-O1` only), against M14. Instructions are billions
executed in the program and the C library together, since the calls
M15 removes ran in the library. "memcpy/memmove calls" are millions of
calls to glibc's shared `memcpy`/`memmove` code (both names reach the
same routine in this glibc build); conditional branches are billions.

| Workload | Instr. M14 | Instr. M15 | M15 / M14 | memcpy/memmove calls M14 | M15 | Cond. branches M14 | M15 |
|---|---:|---:|---:|---:|---:|---:|---:|
| awk/mixed | 5.21 | 5.20 | 1.00 | 3.0 | 1.3 | 0.367 | 0.364 |
| doom/freedoom2-demo1 | 45.81 | 39.58 | 0.86 | 346.4 | 0.4 | 3.257 | 3.257 |
| lua/benchmarks | 28.72 | 26.61 | 0.93 | 133.7 | 1.6 | 1.614 | 1.624 |
| lua/closures | 2.14 | 1.96 | 0.91 | 9.6 | 0.0 | 0.084 | 0.084 |
| lua/coroutines | 1.46 | 1.35 | 0.92 | 6.3 | 0.5 | 0.077 | 0.066 |
| lua/format | 1.57 | 1.54 | 0.98 | 3.1 | 1.1 | 0.041 | 0.040 |
| lua/gc | 4.38 | 4.28 | 0.98 | 9.2 | 2.9 | 0.195 | 0.201 |
| lua/math | 23.29 | 22.83 | 0.98 | 28.4 | 0.0 | 1.200 | 1.207 |
| lua/objects | 5.07 | 4.74 | 0.93 | 18.2 | 0.0 | 0.270 | 0.270 |
| lua/strings | 1.04 | 1.00 | 0.97 | 1.4 | 0.6 | 0.089 | 0.068 |
| lua/tables | 64.50 | 55.97 | 0.87 | 569.2 | 0.6 | 3.628 | 3.628 |
| qjs/mixed | 12.84 | 10.22 | 0.80 | 124.6 | 3.8 | 1.448 | 0.884 |
| sqlite/bench | 9.28 | 7.20 | 0.78 | 4.8 | 4.8 | 1.490 | 0.394 |
| zlib/deflate-inflate | 14.42 | 14.41 | 1.00 | 0.8 | 0.7 | 1.461 | 1.461 |

Small struct copies were the bulk of the library calls: hcc writes a
structure assignment as `llvm.memmove`, and Lua copies its 16-byte
`TValue` that way 569 million times in `tables.lua`, the DOOM demo 346
million times. All but 0.4–3.8 million of those calls are gone, and
the instructions they ran in the library with them (DOOM 4.88 to 0.04
billion, `tables.lua` 6.97 to 0.15 billion). The jump tables matter
where a hot `switch` is dense: SQLite's bytecode interpreter
(`sqlite3VdbeExec`) and QuickJS's both took a chain of compares per
opcode, and SQLite now runs 74% fewer conditional branches (1.49 to
0.39 billion), QuickJS 39% fewer. The cost is indirect branches, which
mispredict more often than a well-predicted compare chain (SQLite 3.0
to 19.6 million indirect mispredictions); the run-time table below is
what decides. zlib and awk have neither pattern and are unchanged.

### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.323 | 1.267 | 0.354 | 1.161 | 0.677 |
| sqlite | compile wall (s) | 3.550 | 9.588 | 2.239 | 23.64 | 21.06 |
| doom | compile wall (s) | 0.442 | 0.443 | 0.539 | 1.010 | 0.890 |
| lua | compile CPU (s) | 1.522 | 2.510 | 1.923 | 4.794 | 3.748 |
| sqlite | compile CPU (s) | 4.388 | 11.81 | 2.804 | 26.63 | 24.23 |
| doom | compile CPU (s) | 2.579 | 2.700 | 3.513 | 6.504 | 5.761 |
| lua | .text bytes | 1,213,448 | 267,614 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,848,135 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 327,822 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as M14 on all three programs (and the
branch compared `-O0` assembly with M14 on 643 C files: no differences).
own `-O1` `.text` moved only a little: Lua 267,614 bytes (was 269,000),
SQLite 1,848,135 (was 1,850,647), DOOM 327,822 (was 327,472). Jump tables
add some 32-bit offsets and a range check; inlining a small copy can
shrink a function or slightly grow it. Compile time at own `-O1` is
essentially the same as M14 (Lua 1.27 s wall, was 1.18 s; SQLite 9.59 s,
was 9.75 s).

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster). Same
method, 8 CPUs, 5 December 2026, Europe/London; start load 0.35.
Compiler `cd0dd34`.

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.13 | 1.534 | 2.170 | 0.827 | 0.920 | 0.71× | 1.86× |
| lua/closures.lua | 1.663 | 0.181 | 0.232 | 0.146 | 0.147 | 0.78× | 1.24× |
| lua/coroutines.lua | 1.462 | 0.116 | 0.132 | 0.071 | 0.070 | 0.88× | 1.63× |
| lua/format.lua | 0.847 | 0.141 | 0.142 | 0.110 | 0.118 | 0.99× | 1.28× |
| lua/gc.lua | 2.969 | 0.324 | 0.345 | 0.218 | 0.201 | 0.94× | 1.49× |
| lua/math.lua | 28.17 | 1.518 | 2.046 | 0.865 | 0.880 | 0.74× | 1.76× |
| lua/objects.lua | 4.478 | 0.303 | 0.379 | 0.165 | 0.165 | 0.80× | 1.84× |
| lua/strings.lua | 0.668 | 0.071 | 0.078 | 0.051 | 0.043 | 0.91× | 1.38× |
| lua/tables.lua | 57.05 | 3.145 | 3.446 | 1.443 | 1.446 | 0.91× | 2.18× |
| sqlite (200,000-row script) | 5.585 | 0.589 | 0.498 | 0.244 | 0.244 | 1.18× | 2.42× |
| doom/freedoom2/demo1 | 45.84 | 2.941 | 3.083 | 1.622 | 1.790 | 0.95× | 1.81× |

CPU seconds (median):

| Workload | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.13 | 1.533 | 2.169 | 0.827 | 0.919 |
| lua/closures.lua | 1.662 | 0.180 | 0.231 | 0.145 | 0.146 |
| lua/coroutines.lua | 1.462 | 0.116 | 0.131 | 0.071 | 0.070 |
| lua/format.lua | 0.846 | 0.139 | 0.142 | 0.109 | 0.113 |
| lua/gc.lua | 2.964 | 0.324 | 0.344 | 0.217 | 0.200 |
| lua/math.lua | 28.16 | 1.517 | 2.045 | 0.864 | 0.879 |
| lua/objects.lua | 4.464 | 0.302 | 0.378 | 0.164 | 0.164 |
| lua/strings.lua | 0.667 | 0.070 | 0.078 | 0.051 | 0.043 |
| lua/tables.lua | 55.71 | 3.070 | 3.433 | 1.419 | 1.404 |
| sqlite (200,000-row script) | 5.562 | 0.556 | 0.479 | 0.231 | 0.228 |
| doom/freedoom2/demo1 | 44.90 | 2.931 | 3.050 | 1.622 | 1.789 |

On the heavier programs, wall and CPU agreed to a few tens of
milliseconds. The short scripts now agree as well (`coroutines.lua` and
`format.lua` had disagreed in M14).

## M14 and M15

Ratios of own `-O1` to llvm `-O0` and to llvm `-O2`, M14 then M15:

| Workload | vs llvm-O0 M14 | vs llvm-O0 M15 | vs llvm-O2 M14 | vs llvm-O2 M15 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 0.79× | 0.71× | 2.19× | 1.86× |
| lua/closures.lua | 0.91× | 0.78× | 1.44× | 1.24× |
| lua/coroutines.lua | 1.48× | 0.88× | 2.05× | 1.63× |
| lua/format.lua | 0.81× | 0.99× | 1.39× | 1.28× |
| lua/gc.lua | 0.95× | 0.94× | 1.69× | 1.49× |
| lua/math.lua | 0.73× | 0.74× | 1.80× | 1.76× |
| lua/objects.lua | 0.87× | 0.80× | 2.01× | 1.84× |
| lua/strings.lua | 0.99× | 0.91× | 1.48× | 1.38× |
| lua/tables.lua | 1.14× | 0.91× | 2.76× | 2.18× |
| sqlite (200,000-row script) | 1.35× | 1.18× | 2.71× | 2.42× |
| doom/freedoom2/demo1 | 0.98× | 0.95× | 1.75× | 1.81× |

The range against llvm `-O0` is 0.71–1.18× (was 0.73–1.48× in M14),
and against llvm `-O2` is 1.24–2.42× (was 1.39–2.76×). Ten of the
eleven workloads now match or beat llvm `-O0`; only the SQLite script
remains behind, and it moved from 1.35× to 1.18×. `tables.lua`, which
was 1.14× llvm `-O0` in M14, is now 0.91×, and `coroutines.lua` went
from 1.48× to 0.88×. `format.lua` looks worse against llvm `-O0` (0.81×
to 0.99×) only because llvm `-O0` itself was faster in this session
(0.175 s to 0.142 s); own `-O1` is unchanged at 0.141 s.

Against M14's own `-O1` times, the programs this milestone was aimed at
are faster: `tables.lua` 3.803 s to 3.145 s (0.83×), `benchmarks.lua`
1.775 s to 1.534 s, the SQLite script 0.652 s to 0.589 s, `objects.lua`
0.335 s to 0.303 s. `coroutines.lua` is nearly twice as fast (0.219 s
to 0.116 s). The DOOM demo (2.875 s to 2.941 s) and `math.lua` (1.486 s
to 1.518 s) are within 2% of M14, which is noise on this box; against
llvm `-O0` in the same session the demo is 0.95× (was 0.98×).

Against its own spill-everything build, own `-O1` is 6.0–20.9 times
faster (was 6.0–18.6× in M14).

What remains against llvm `-O2` is still real: the SQLite script is
2.42× slower and `tables.lua` is 2.18×. The profile's leftover cost is
spilled-phi copies between frame slots, which M16 is for.


## M16 results (after)

### Executed instructions, slot-to-slot copies and saves

Counted with callgrind as for M14 and M15 (`tools/prof`, the same six
programs and workloads, own `-O1` only), against M15. "Instr." is
billions of instructions executed in the program itself (not the C
library, which M16 does not change). "Slot copies" is millions of
executed copies from one frame slot to another through a register (a
load and a store each). "Save/restore" is millions of instructions in
prologues and epilogues, which include the callee-saved saves and
restores.

| Workload | Instr. M15 | Instr. M16 | M16 / M15 | Slot copies M15 | M16 | Save/restore M15 | M16 |
|---|---:|---:|---:|---:|---:|---:|---:|
| awk/mixed | 3.34 | 3.30 | 0.99 | 30.3 | 8.9 | 612 | 590 |
| doom/freedoom2-demo1 | 39.55 | 38.78 | 0.98 | 378.2 | 0.0 | 520 | 489 |
| lua/benchmarks | 25.21 | 25.05 | 0.99 | 60.0 | 0.0 | 1,600 | 1,497 |
| lua/closures | 1.62 | 1.59 | 0.98 | 15.4 | 0.0 | 117 | 100 |
| lua/coroutines | 1.29 | 1.26 | 0.97 | 14.2 | 9.0 | 234 | 215 |
| lua/format | 0.65 | 0.63 | 0.97 | 2.8 | 0.6 | 136 | 122 |
| lua/gc | 3.11 | 3.06 | 0.98 | 14.7 | 0.0 | 740 | 698 |
| lua/math | 22.41 | 22.25 | 0.99 | 13.3 | 0.0 | 1,527 | 1,337 |
| lua/objects | 4.33 | 4.25 | 0.98 | 19.6 | 0.0 | 853 | 791 |
| lua/strings | 0.89 | 0.87 | 0.97 | 8.7 | 2.8 | 218 | 200 |
| lua/tables | 55.82 | 52.43 | 0.94 | 21.9 | 0.0 | 14,434 | 10,975 |
| qjs/mixed | 10.06 | 8.86 | 0.88 | 674.3 | 74.1 | 830 | 802 |
| sqlite/bench | 7.12 | 5.45 | 0.77 | 837.5 | 8.4 | 831 | 811 |
| zlib/deflate-inflate | 14.37 | 11.72 | 0.82 | 1,321.8 | 0.5 | 25 | 25 |

Slot-to-slot copies were the profile's largest leftover after M15, and
almost all of them were spilled phis. They are down 99% on SQLite (837
to 8.4 million), zlib (1,322 to 0.5 million) and the DOOM demo, and 89%
on QuickJS; SQLite now executes 23% fewer instructions, zlib 18% and
QuickJS 12% (`sqlite3VdbeExec` alone 3.04 to 1.56 billion). The copies
that remain are real: an incoming value still needed after the phi is
written (for example a loop's start value that is used again after the
loop) cannot share its slot. Shrink-wrapping cuts prologue and epilogue
work by 3–24%; the largest gain is `tables.lua` (14.4 to 11.0 billion
instructions), almost all of it in Lua's `index2value` (6.32 to 2.92
billion), whose common case returns early on a path that needs no
callee-saved register.


### Compile time and `.text` size

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.336 | 1.335 | 0.292 | 1.016 | 0.609 |
| sqlite | compile wall (s) | 2.863 | 9.077 | 2.113 | 20.03 | 19.64 |
| doom | compile wall (s) | 0.381 | 0.399 | 0.459 | 0.911 | 0.954 |
| lua | compile CPU (s) | 1.461 | 2.397 | 1.692 | 4.258 | 3.482 |
| sqlite | compile CPU (s) | 3.541 | 11.20 | 2.643 | 23.34 | 22.79 |
| doom | compile CPU (s) | 2.427 | 2.651 | 3.161 | 6.143 | 5.230 |
| lua | .text bytes | 1,213,448 | 265,792 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,750,692 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 324,030 | 348,706 | 248,854 | 247,695 |

own `-O0` `.text` is the same size as M15 on all three programs (and the
branch compared `-O0` assembly with M15 on 644 C files: no differences).
own `-O1` `.text` shrank: SQLite 1,750,692 bytes (was 1,848,135, 5%
smaller), Lua 265,792 (was 267,614), DOOM 324,030 (was 327,822), since
the copies at the top of each block holding spilled phis, and most edge
copies, are gone. Compile time at own `-O1` is about the same as M15
(SQLite 9.08 s wall, was 9.59 s; Lua 1.34 s, was 1.27 s).

### Run time

Wall seconds, median of five interleaved runs. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2` (smaller is faster). Same
method, 8 CPUs, 6 December 2026, Europe/London; start load 0.22.
Compiler `4e0fcb9`.



CPU seconds (median):

own-O1 divided by llvm-O0 and by llvm-O2 (smaller is faster).

| Workload | own-O0 wall | own-O1 wall | llvm-O0 wall | llvm-O2 wall | clang-O2 wall | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 31.27 | 1.486 | 2.150 | 0.786 | 0.894 | 0.69× | 1.89× |
| lua/closures.lua | 1.608 | 0.168 | 0.206 | 0.136 | 0.145 | 0.81× | 1.23× |
| lua/coroutines.lua | 1.413 | 0.115 | 0.126 | 0.070 | 0.067 | 0.91× | 1.63× |
| lua/format.lua | 0.758 | 0.110 | 0.121 | 0.087 | 0.086 | 0.91× | 1.27× |
| lua/gc.lua | 2.720 | 0.308 | 0.332 | 0.196 | 0.195 | 0.93× | 1.57× |
| lua/math.lua | 27.36 | 1.441 | 2.088 | 0.816 | 0.862 | 0.69× | 1.77× |
| lua/objects.lua | 4.429 | 0.310 | 0.378 | 0.170 | 0.172 | 0.82× | 1.83× |
| lua/strings.lua | 0.667 | 0.069 | 0.077 | 0.051 | 0.042 | 0.90× | 1.35× |
| lua/tables.lua | 53.51 | 2.658 | 3.211 | 1.324 | 1.331 | 0.83× | 2.01× |
| sqlite (200,000-row script) | 5.252 | 0.423 | 0.461 | 0.233 | 0.234 | 0.92× | 1.82× |
| doom/freedoom2/demo1 | 42.97 | 2.743 | 2.892 | 1.583 | 1.639 | 0.95× | 1.73× |

CPU seconds (median):

| Workload | own-O0 CPU | own-O1 CPU | llvm-O0 CPU | llvm-O2 CPU | clang-O2 CPU |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 31.27 | 1.486 | 2.149 | 0.786 | 0.894 |
| lua/closures.lua | 1.607 | 0.167 | 0.206 | 0.136 | 0.145 |
| lua/coroutines.lua | 1.413 | 0.115 | 0.125 | 0.070 | 0.067 |
| lua/format.lua | 0.757 | 0.110 | 0.121 | 0.087 | 0.086 |
| lua/gc.lua | 2.709 | 0.308 | 0.332 | 0.196 | 0.195 |
| lua/math.lua | 27.35 | 1.441 | 2.088 | 0.816 | 0.861 |
| lua/objects.lua | 4.428 | 0.309 | 0.378 | 0.169 | 0.171 |
| lua/strings.lua | 0.666 | 0.068 | 0.076 | 0.051 | 0.042 |
| lua/tables.lua | 53.50 | 2.656 | 3.211 | 1.323 | 1.330 |
| sqlite (200,000-row script) | 5.227 | 0.407 | 0.444 | 0.215 | 0.218 |
| doom/freedoom2/demo1 | 42.97 | 2.742 | 2.891 | 1.583 | 1.638 |

## M15 and M16

own `-O1` wall time in M15 and M16, and its ratios to llvm `-O0` and
llvm `-O2` in each session:

| Workload | own-O1 M15 (s) | own-O1 M16 (s) | M16 / M15 | vs llvm-O0 M15 | vs llvm-O0 M16 | vs llvm-O2 M15 | vs llvm-O2 M16 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.534 | 1.486 | 0.97 | 0.71× | 0.69× | 1.86× | 1.89× |
| lua/closures.lua | 0.181 | 0.168 | 0.93 | 0.78× | 0.81× | 1.24× | 1.23× |
| lua/coroutines.lua | 0.116 | 0.115 | 0.99 | 0.88× | 0.91× | 1.63× | 1.63× |
| lua/format.lua | 0.141 | 0.110 | 0.78 | 0.99× | 0.91× | 1.28× | 1.27× |
| lua/gc.lua | 0.324 | 0.308 | 0.95 | 0.94× | 0.93× | 1.49× | 1.57× |
| lua/math.lua | 1.518 | 1.441 | 0.95 | 0.74× | 0.69× | 1.76× | 1.77× |
| lua/objects.lua | 0.303 | 0.310 | 1.02 | 0.80× | 0.82× | 1.84× | 1.83× |
| lua/strings.lua | 0.071 | 0.069 | 0.97 | 0.91× | 0.90× | 1.38× | 1.35× |
| lua/tables.lua | 3.145 | 2.658 | 0.85 | 0.91× | 0.83× | 2.18× | 2.01× |
| sqlite (200,000-row script) | 0.589 | 0.423 | 0.72 | 1.18× | 0.92× | 2.42× | 1.82× |
| doom/freedoom2/demo1 | 2.941 | 2.743 | 0.93 | 0.95× | 0.95× | 1.81× | 1.73× |

The SQLite script is the workload this milestone was aimed at: it is
28% faster than in M15 (0.589 s to 0.423 s) and now beats llvm `-O0`
(0.92×, was 1.18×); against llvm `-O2` it went from 2.42× to 1.82×.
`tables.lua` is 15% faster (3.145 s to 2.658 s; 0.83× llvm `-O0`, 2.01×
llvm `-O2`), and the DOOM demo 7%. All eleven `own_big_bench` workloads (the Lua scripts, SQLite and DOOM)
now match or beat llvm `-O0` (0.69–0.95×, was 0.71–1.18× in M15), and
against llvm `-O2` the range is 1.23–2.01× (was 1.24–2.42×). That set
does not include zlib or QuickJS, which the M17 profile found slower
than llvm `-O0` (1.68× and 1.17×); see [docs/BACKEND_PROFILE_M17.md](BACKEND_PROFILE_M17.md). The box ran somewhat
faster this session (llvm `-O2` `tables.lua` 1.443 s to 1.324 s, `format.lua`
0.110 s to 0.087 s), so the ratios to LLVM in the same session are the
fairer measure; `format.lua`'s 0.78× against M15 is mostly that. The
ratio of `objects.lua` to llvm `-O0` (0.80× to 0.82×) is within noise.

What remains against llvm `-O2` is now spread out: register pressure
(five callee-saved registers and values spilled around calls), not
copies between slots.

## M18 results (after)

M18 does not change generated code: `-O0` and `-O1` assembly is
byte-identical to M17 (`17724b1`) on the 1,400 files compared (the test
suite, the harness, Lua, SQLite and DOOM). Run time is therefore
unchanged; the tables below record it against M16. The work is compile
time. Compiler `870f2fa`, Clang 19.1.7, 8 CPUs, 6 December 2026
(Europe/London).

### Compile time and `.text` size

Quiet-box Lua compile wall (7 interleaved rounds, 8 jobs, start load
0.67). The M17 binary and the M18 binary were measured back to back in
this session; the M17 quiet-box figures in
[docs/BACKEND_PROFILE_M17.md](BACKEND_PROFILE_M17.md) were 1.36 s
against llvm `-O2` 1.14 s.

| Compiler | own-O1 wall (s) | llvm-O2 wall (s) | own-O0 wall (s) | llvm-O0 wall (s) | own-O1 CPU (s) | llvm-O2 CPU (s) |
|---|---:|---:|---:|---:|---:|---:|
| M17 (`17724b1`) | 1.297 | 1.077 | 0.309 | 0.293 | 2.48 | 4.51 |
| M18 (`870f2fa`) | 0.340 | 1.096 | 0.310 | 0.331 | 1.47 | 4.61 |

The `own_big_bench` compile table (same method as M16; this run started
at a 1-minute load of 1.73 and warned). `.text` sizes are unchanged
from M16.

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.334 | 0.327 | 0.280 | 1.021 | 0.649 |
| sqlite | compile wall (s) | 3.279 | 3.309 | 2.054 | 20.06 | 20.77 |
| doom | compile wall (s) | 0.401 | 0.363 | 0.469 | 0.963 | 0.809 |
| lua | compile CPU (s) | 1.555 | 1.397 | 1.614 | 4.276 | 3.639 |
| sqlite | compile CPU (s) | 4.088 | 4.041 | 2.566 | 23.58 | 24.08 |
| doom | compile CPU (s) | 2.463 | 2.362 | 3.245 | 6.539 | 5.338 |
| lua | .text bytes | 1,213,448 | 265,792 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,750,692 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 324,030 | 348,706 | 248,854 | 247,695 |

Lua own `-O1` is 0.327 s (was 1.335 s in M16) and is now well below
llvm `-O2` (1.021 s, was 1.016 s). SQLite own `-O1` is 3.309 s (was
9.077 s) against llvm `-O2` 20.06 s (was 20.03 s). DOOM was already
cheap (0.363 s, was 0.399 s).

Serial pass times from `tools/prof/compile_phases.py` (sum of per-unit
medians, so larger than the 8-job wall times above). Instruction
selection was 32% of Lua and 59% of SQLite before; it is now a few
percent, and `luaV_execute` / `sqlite3VdbeExec` no longer set the
compile wall.

| Region | Lua M17 (s) | Lua M18 (s) | SQLite M17 (s) | SQLite M18 (s) |
|---|---:|---:|---:|---:|
| Total (serial) | 2.498 | 1.456 | 12.871 | 4.464 |
| instruction selection + emit | 0.802 | 0.031 | 7.597 | 0.209 |
| hottest function (opt+codegen) | `luaV_execute` 0.997 | 0.058 | `sqlite3VdbeExec` 4.326 | 0.078 |
| regalloc/coalesce | 0.147 | 0.011 | 0.724 | 0.069 |
| regalloc/slots | 0.036 | 0.002 | 0.243 | 0.020 |
| regalloc/shrink-wrap | 0.047 | 0.004 | 0.293 | 0.024 |
| opt/licm | 0.036 | 0.015 | 0.104 | 0.043 |

### Run time

Wall seconds, median of 5 interleaved samples. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2`.

| Workload | own-O0 wall | own-O1 wall | llvm-O0 wall | llvm-O2 wall | clang-O2 wall | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.08 | 1.558 | 2.204 | 0.834 | 0.978 | 0.71× | 1.87× |
| lua/closures.lua | 1.611 | 0.161 | 0.205 | 0.130 | 0.136 | 0.78× | 1.24× |
| lua/coroutines.lua | 1.436 | 0.117 | 0.126 | 0.072 | 0.069 | 0.93× | 1.62× |
| lua/format.lua | 0.806 | 0.117 | 0.128 | 0.092 | 0.094 | 0.91× | 1.26× |
| lua/gc.lua | 2.828 | 0.314 | 0.350 | 0.200 | 0.202 | 0.90× | 1.57× |
| lua/math.lua | 27.93 | 1.495 | 2.020 | 0.864 | 0.888 | 0.74× | 1.73× |
| lua/objects.lua | 4.392 | 0.303 | 0.385 | 0.166 | 0.167 | 0.79× | 1.83× |
| lua/strings.lua | 0.661 | 0.070 | 0.076 | 0.050 | 0.042 | 0.93× | 1.40× |
| lua/tables.lua | 55.06 | 2.737 | 3.308 | 1.367 | 1.383 | 0.83× | 2.00× |
| sqlite (200,000-row script) | 5.378 | 0.437 | 0.504 | 0.236 | 0.232 | 0.87× | 1.85× |
| doom/freedoom2/demo1 | 43.61 | 2.757 | 2.883 | 1.598 | 1.662 | 0.96× | 1.73× |

CPU seconds (median):

| Workload | own-O0 CPU | own-O1 CPU | llvm-O0 CPU | llvm-O2 CPU | clang-O2 CPU |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.07 | 1.558 | 2.203 | 0.834 | 0.977 |
| lua/closures.lua | 1.611 | 0.160 | 0.205 | 0.129 | 0.135 |
| lua/coroutines.lua | 1.436 | 0.117 | 0.126 | 0.072 | 0.069 |
| lua/format.lua | 0.806 | 0.116 | 0.127 | 0.092 | 0.094 |
| lua/gc.lua | 2.827 | 0.314 | 0.350 | 0.200 | 0.202 |
| lua/math.lua | 27.92 | 1.495 | 2.019 | 0.864 | 0.887 |
| lua/objects.lua | 4.387 | 0.303 | 0.384 | 0.166 | 0.167 |
| lua/strings.lua | 0.661 | 0.070 | 0.076 | 0.050 | 0.042 |
| lua/tables.lua | 55.05 | 2.737 | 3.308 | 1.367 | 1.383 |
| sqlite (200,000-row script) | 5.355 | 0.422 | 0.487 | 0.220 | 0.217 |
| doom/freedoom2/demo1 | 43.60 | 2.756 | 2.882 | 1.597 | 1.656 |

## M16 and M18

own `-O1` wall time in M16 and M18, and its ratios to llvm `-O0` and
llvm `-O2` in each session. The generated code did not change, so the
0.96–1.06 ratios against M16 are session noise (this run started at a
1-minute load of 1.73; M16 started at 0.22). In-session ratios to llvm
are the fairer measure: 0.71–0.96× llvm `-O0` (was 0.69–0.95×) and
1.24–2.00× llvm `-O2` (was 1.23–2.01×).

| Workload | own-O1 M16 (s) | own-O1 M18 (s) | M18 / M16 | vs llvm-O0 M16 | vs llvm-O0 M18 | vs llvm-O2 M16 | vs llvm-O2 M18 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.486 | 1.558 | 1.05 | 0.69× | 0.71× | 1.89× | 1.87× |
| lua/closures.lua | 0.168 | 0.161 | 0.96 | 0.81× | 0.78× | 1.23× | 1.24× |
| lua/coroutines.lua | 0.115 | 0.117 | 1.02 | 0.91× | 0.93× | 1.63× | 1.62× |
| lua/format.lua | 0.110 | 0.117 | 1.06 | 0.91× | 0.91× | 1.27× | 1.26× |
| lua/gc.lua | 0.308 | 0.314 | 1.02 | 0.93× | 0.90× | 1.57× | 1.57× |
| lua/math.lua | 1.441 | 1.495 | 1.04 | 0.69× | 0.74× | 1.77× | 1.73× |
| lua/objects.lua | 0.310 | 0.303 | 0.98 | 0.82× | 0.79× | 1.83× | 1.83× |
| lua/strings.lua | 0.069 | 0.070 | 1.02 | 0.90× | 0.93× | 1.35× | 1.40× |
| lua/tables.lua | 2.658 | 2.737 | 1.03 | 0.83× | 0.83× | 2.01× | 2.00× |
| sqlite (200,000-row script) | 0.423 | 0.437 | 1.03 | 0.92× | 0.87× | 1.82× | 1.85× |
| doom/freedoom2/demo1 | 2.743 | 2.757 | 1.01 | 0.95× | 0.96× | 1.73× | 1.73× |

## M19 results (after)

M19 replaces `rep movsb` and `rep stosb` on small by-value copies and
zero stores with inline moves at own `-O1`. `-O0` assembly is
byte-identical to M18 (`cc37c09`) on the 744 files compared. Compiler
`74ec523`, Clang 19.1.7, 8 CPUs, 6 December 2026 (Europe/London).

The 128-byte inline limit is the largest size at which `rep` itself is
still cheap on this box (ERMS and FSRM). A 60-million-iteration
microbenchmark of the sequences the back end emits, aligned and then
with a 3-byte misalignment, and a follow-up with the exact-piece layout
used in the compiler:

| Bytes | copy `rep movsb` (ns) | copy inline (ns) | zero `rep stosb` (ns) | zero inline (ns) |
|---:|---:|---:|---:|---:|
| 1 | 2.76 | 0.27 | 2.43 | 0.26 |
| 4 | 3.02 | 0.32 | 2.59 | 0.26 |
| 8 | 2.61 | 0.52 | 2.37 | 0.26 |
| 12 | 2.59 | 0.30 | 2.36 | 0.27 |
| 16 | 2.84 | 0.56 | 2.50 | 0.28 |
| 24 | 2.59 | 0.37 | 2.40 | 0.53 |
| 32 | 2.95 | 0.32 | 2.39 | 0.54 |
| 48 | 2.63 | 0.53 | 2.45 | 0.53 |
| 64 | 2.71 | 0.56 | 2.40 | 0.52 |
| 96 | 3.40 | 1.39 | 2.38 | 0.80 |
| 128 | 2.61 | 1.06 | 2.38 | 1.03 |
| 129 | 8.69 | 1.30 | 8.79 | 1.51 |
| 160 | 8.39 | 1.38 | 8.29 | 1.31 |
| 256 | 8.34 | 2.14 | 8.39 | 2.24 |

Clang `-O2`, used only as a black-box comparison of assembly, also
inlines `movups` copies and zeroes of a 128-byte `byval` argument and
switches to `rep movsq` (and a `memcpy` call for the copy) at 136
bytes.

QuickJS is the program this step is for. Median of 9 interleaved
samples, one pinned CPU. `rep` instructions in its own `-O1` assembly
fall from 3,218 to 1. zlib and awk have no such `rep`s and do not
change.

| Workload | M18 own-O1 (s) | M19 own-O1 (s) | M19 / M18 | llvm-O0 (s) | llvm-O2 (s) | M19 / llvm-O0 | M19 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| QuickJS (`qjs_work.js`) | 0.985 | 0.815 | 0.83 | 0.854 | 0.229 | 0.95× | 3.56× |
| zlib (`zbench` 3) | 2.032 | 2.049 | 1.01 | 1.273 | 0.819 | 1.61× | 2.50× |
| awk (`awk_work.awk`) | 0.459 | 0.461 | 1.01 | 0.559 | 0.354 | 0.83× | 1.30× |

The M17 profile estimated about 0.13 s of QuickJS's 1.01 s was these
`rep`s (1.01 s to about 0.89 s). The measured drop is 0.170 s (0.985 s
to 0.815 s), and QuickJS is now slightly faster than llvm `-O0` on this
workload (0.95×; it was 1.17× at M17).

### Compile time and `.text` size

Lua compile wall, two 7-round interleaved runs, 8 jobs, start load
about 1.7. M18 compile time does not regress: the second run is
identical at 0.341 s, and both stay well below llvm `-O2`.

| Compiler | run | own-O1 wall (s) | llvm-O2 wall (s) | own-O0 wall (s) | llvm-O0 wall (s) | own-O1 CPU (s) | llvm-O2 CPU (s) |
|---|---:|---:|---:|---:|---:|---:|---:|
| M18 (`cc37c09`) | 1 | 0.333 | 1.134 | 0.321 | 0.301 | 1.47 | 4.72 |
| M19 (`74ec523`) | 1 | 0.356 | 1.122 | 0.323 | 0.324 | 1.54 | 4.74 |
| M18 (`cc37c09`) | 2 | 0.341 | 1.103 | 0.320 | 0.312 | 1.49 | 4.67 |
| M19 (`74ec523`) | 2 | 0.341 | 1.163 | 0.334 | 0.308 | 1.49 | 4.73 |

The `own_big_bench` compile table (same method as M16 and M18). The M18
column in this session started at a 1-minute load of 3.74; the M19
column started at 1.99. In-session ratios to llvm `-O2` are the fairer
compile-time comparison. Lua and SQLite own `-O1` `.text` is unchanged;
DOOM is 16 bytes smaller.

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.363 | 0.317 | 0.287 | 1.126 | 0.652 |
| sqlite | compile wall (s) | 3.108 | 3.477 | 2.087 | 20.57 | 20.87 |
| doom | compile wall (s) | 0.402 | 0.370 | 0.517 | 0.990 | 0.877 |
| lua | compile CPU (s) | 1.391 | 1.336 | 1.555 | 4.536 | 3.663 |
| sqlite | compile CPU (s) | 3.770 | 4.197 | 2.594 | 23.96 | 24.12 |
| doom | compile CPU (s) | 2.276 | 2.282 | 3.279 | 6.134 | 5.419 |
| lua | .text bytes | 1,213,448 | 265,792 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,750,692 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 324,014 | 348,706 | 248,854 | 247,695 |

M18 in the same session (no Clang oracle; higher load at start):

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 |
|---|---|---:|---:|---:|---:|
| lua | compile wall (s) | 0.320 | 0.344 | 0.308 | 1.115 |
| sqlite | compile wall (s) | 3.908 | 3.772 | 2.366 | 21.45 |
| doom | compile wall (s) | 0.416 | 0.396 | 0.494 | 0.928 |
| lua | compile CPU (s) | 1.380 | 1.484 | 1.649 | 4.486 |
| sqlite | compile CPU (s) | 4.817 | 4.601 | 2.920 | 24.88 |
| doom | compile CPU (s) | 2.473 | 2.440 | 3.183 | 6.253 |

Lua own `-O1` is 0.317 s against llvm `-O2` 1.126 s (M18 this session
0.344 s against 1.115 s; the published M18 table was 0.327 s against
1.021 s). SQLite is 3.477 s against 20.57 s (M18 this session 3.772 s
against 21.45 s). DOOM is 0.370 s against 0.990 s (M18 this session
0.396 s against 0.928 s).

### Run time

Wall seconds, median of 5 interleaved samples. Ratios are own `-O1`
divided by llvm `-O0` and by llvm `-O2`. These 11 workloads are not
where the small `rep`s ran; own `-O1` against M18 in this session is
0.91–1.03. Short Lua scripts (strings, closures) have llvm times of a
few tens of milliseconds that move those ratios more than the own
`-O1` times themselves.

| Workload | own-O0 wall | own-O1 wall | llvm-O0 wall | llvm-O2 wall | clang-O2 wall | own-O1 / llvm-O0 | own-O1 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.01 | 1.533 | 2.211 | 0.819 | 0.912 | 0.69× | 1.87× |
| lua/closures.lua | 1.596 | 0.156 | 0.226 | 0.112 | 0.157 | 0.69× | 1.40× |
| lua/coroutines.lua | 1.422 | 0.116 | 0.127 | 0.071 | 0.069 | 0.92× | 1.63× |
| lua/format.lua | 0.763 | 0.112 | 0.126 | 0.087 | 0.088 | 0.89× | 1.28× |
| lua/gc.lua | 2.716 | 0.307 | 0.338 | 0.195 | 0.193 | 0.91× | 1.57× |
| lua/math.lua | 28.23 | 1.480 | 2.085 | 0.828 | 0.898 | 0.71× | 1.79× |
| lua/objects.lua | 4.491 | 0.309 | 0.391 | 0.172 | 0.167 | 0.79× | 1.79× |
| lua/strings.lua | 0.662 | 0.069 | 0.078 | 0.051 | 0.042 | 0.89× | 1.35× |
| lua/tables.lua | 54.20 | 2.707 | 3.302 | 1.354 | 1.393 | 0.82× | 2.00× |
| sqlite (200,000-row script) | 5.370 | 0.431 | 0.464 | 0.247 | 0.236 | 0.93× | 1.75× |
| doom/freedoom2/demo1 | 43.71 | 2.778 | 2.905 | 1.614 | 1.694 | 0.96× | 1.72× |

CPU seconds (median):

| Workload | own-O0 CPU | own-O1 CPU | llvm-O0 CPU | llvm-O2 CPU | clang-O2 CPU |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 32.00 | 1.531 | 2.210 | 0.812 | 0.911 |
| lua/closures.lua | 1.596 | 0.156 | 0.225 | 0.111 | 0.156 |
| lua/coroutines.lua | 1.422 | 0.116 | 0.127 | 0.071 | 0.068 |
| lua/format.lua | 0.763 | 0.112 | 0.126 | 0.087 | 0.088 |
| lua/gc.lua | 2.715 | 0.306 | 0.337 | 0.195 | 0.192 |
| lua/math.lua | 28.21 | 1.480 | 2.085 | 0.827 | 0.897 |
| lua/objects.lua | 4.489 | 0.309 | 0.390 | 0.172 | 0.167 |
| lua/strings.lua | 0.661 | 0.069 | 0.078 | 0.051 | 0.042 |
| lua/tables.lua | 54.19 | 2.706 | 3.301 | 1.353 | 1.393 |
| sqlite (200,000-row script) | 5.355 | 0.418 | 0.450 | 0.235 | 0.219 |
| doom/freedoom2/demo1 | 43.70 | 2.778 | 2.904 | 1.613 | 1.693 |

## M18 and M19

own `-O1` wall time in M18 and M19 in this session, and its ratios to
llvm `-O0` and llvm `-O2`. The 11 workloads here are unchanged within
session noise (M19/M18 = 0.91–1.03). In-session ratios to llvm are
0.69–0.96× llvm `-O0` and 1.28–2.00× llvm `-O2`. The gain is on
QuickJS, in the table above.

| Workload | own-O1 M18 (s) | own-O1 M19 (s) | M19 / M18 | vs llvm-O0 M18 | vs llvm-O0 M19 | vs llvm-O2 M18 | vs llvm-O2 M19 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.572 | 1.533 | 0.97 | 0.70× | 0.69× | 1.90× | 1.87× |
| lua/closures.lua | 0.160 | 0.156 | 0.98 | 0.82× | 0.69× | 1.27× | 1.40× |
| lua/coroutines.lua | 0.128 | 0.116 | 0.91 | 0.93× | 0.92× | 1.70× | 1.63× |
| lua/format.lua | 0.114 | 0.112 | 0.98 | 0.86× | 0.89× | 1.23× | 1.28× |
| lua/gc.lua | 0.311 | 0.307 | 0.98 | 0.90× | 0.91× | 1.51× | 1.57× |
| lua/math.lua | 1.442 | 1.480 | 1.03 | 0.71× | 0.71× | 1.76× | 1.79× |
| lua/objects.lua | 0.304 | 0.309 | 1.02 | 0.82× | 0.79× | 1.87× | 1.79× |
| lua/strings.lua | 0.069 | 0.069 | 1.00 | 0.90× | 0.89× | 0.99× | 1.35× |
| lua/tables.lua | 2.734 | 2.707 | 0.99 | 0.83× | 0.82× | 1.86× | 2.00× |
| sqlite (200,000-row script) | 0.426 | 0.431 | 1.01 | 0.91× | 0.93× | 1.80× | 1.75× |
| doom/freedoom2/demo1 | 2.814 | 2.778 | 0.99 | 0.96× | 0.96× | 1.76× | 1.72× |

## M20 results (after)

M20 folds negations and stored conditions into the branch, threads
`&&`/`||` chains so that no boolean is materialised, and rotates loops
so that a hot loop falls through, all at own `-O1`. `-O0` assembly is
byte-identical to M19 (`ec6b207`) on the 745 files compared (702
compiled by both and identical, 43 rejected by both). The gated
compiler is `6dfcd55`, Clang 19.1.7, 8 CPUs, 7 December 2026
(Europe/London). Full gates were re-run on this head and passed.

Callgrind instruction counts (program `Ir`, own `-O1`) are the clean
comparison: they do not move with box load. Against M19 (`ec6b207`).
Lua, zlib and QuickJS were re-run on `6dfcd55`; SQLite, DOOM and awk
remain the `29dafdb` figures (zlib and QuickJS were identical on the
two compilers; Lua was 98.33G against 98.29G). Wall-time and luawall
tables below were collected on `29dafdb`.

| Program | M19 Ir | M20 Ir | Change |
|---|---:|---:|---:|
| Lua (9 workloads) | 111.39G | 98.33G | −11.7% |
| SQLite | 5.449G | 5.279G | −3.1% |
| DOOM (total `Ir`, timedemo) | 38.82G | 36.77G | −5.3% |
| zlib (`zbench` 3) | 11.72G | 8.14G | −30.5% |
| QuickJS | 8.31G | 7.36G | −11.4% |
| awk | 3.30G | 2.93G | −11.3% |

The boolean-chain, constant-boolean-branch and setcc patterns the M17
profile pointed at drop to zero or near-zero on these programs.

### Wall time

Median of 7 interleaved samples, one pinned CPU, for the three
programs the profile also named. zlib's wall time is unchanged
despite 30.5% fewer instructions: the removed work was cheap,
predictable boolean materialisation and jumps, and the remaining
deflate/inflate loop still dominates the clock.

| Workload | M19 own-O1 (s) | M20 own-O1 (s) | M20 / M19 | llvm-O0 (s) | llvm-O2 (s) | M20 / llvm-O0 | M20 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| QuickJS (`qjs_work.js`) | 0.905 | 0.805 | 0.89 | 0.936 | 0.253 | 0.86× | 3.19× |
| zlib (`zbench` 3) | 2.212 | 2.179 | 0.99 | 1.380 | 0.907 | 1.58× | 2.40× |
| awk (`awk_work.awk`) | 0.509 | 0.468 | 0.92 | 0.627 | 0.397 | 0.75× | 1.18× |

A quieter earlier sample of the same binaries (before the 300-block
cap on carried-phi threading, which changes only `luaV_execute` by
0.7% of Lua's instructions) was QuickJS 0.820 s against 0.763 s
(0.93×), zlib 2.002 s against 2.006 s (1.002×), and awk 0.457 s
against 0.423 s (0.925×). The same conclusion: QuickJS and awk
improve, zlib's wall does not.

### Compile time and `.text` size

Lua compile wall, two 7-round interleaved runs, 8 jobs. M20 stays well
below llvm `-O2`. The first run in each pair started at a 1-minute
load of about 2.4; the session was noisier than the M19 one.

| Compiler | run | own-O1 wall (s) | llvm-O2 wall (s) | own-O0 wall (s) | llvm-O0 wall (s) | own-O1 CPU (s) | llvm-O2 CPU (s) |
|---|---:|---:|---:|---:|---:|---:|---:|
| M19 (`ec6b207`) | 1 | 0.357 | 1.198 | 0.348 | 0.326 | 1.68 | 4.98 |
| M20 (`29dafdb`) | 1 | 0.365 | 1.215 | 0.346 | 0.335 | 1.57 | 5.01 |
| M19 (`ec6b207`) | 2 | 0.352 | 1.269 | 0.355 | 0.342 | 1.52 | 4.93 |
| M20 (`29dafdb`) | 2 | 0.377 | 1.158 | 0.353 | 0.322 | 1.69 | 4.80 |

The `own_big_bench` compile table. The M19 column in this session
started at a 1-minute load of 4.47; the M20 column started at 1.38.
In-session ratios to llvm `-O2` are the fairer compile-time
comparison. Lua, SQLite and DOOM own `-O1` `.text` are all smaller
(Lua 265,792 to 250,640; SQLite 1,750,692 to 1,667,993; DOOM 324,014
to 308,662).

| Program | Measure | own-O0 | own-O1 | llvm-O0 | llvm-O2 | clang-O2 |
|---|---|---:|---:|---:|---:|---:|
| lua | compile wall (s) | 0.378 | 0.389 | 0.327 | 1.193 | 0.781 |
| sqlite | compile wall (s) | 3.727 | 3.996 | 2.646 | 23.71 | 23.30 |
| doom | compile wall (s) | 0.424 | 0.442 | 0.693 | 1.128 | 1.020 |
| lua | compile CPU (s) | 1.691 | 1.634 | 1.936 | 5.121 | 4.169 |
| sqlite | compile CPU (s) | 4.699 | 4.967 | 3.274 | 28.20 | 26.84 |
| doom | compile CPU (s) | 2.746 | 2.833 | 4.622 | 7.647 | 7.063 |
| lua | .text bytes | 1,213,448 | 250,640 | 317,760 | 196,312 | 191,265 |
| sqlite | .text bytes | 7,239,174 | 1,667,993 | 1,886,723 | 1,461,289 | 1,467,355 |
| doom | .text bytes | 1,231,800 | 308,662 | 348,706 | 248,854 | 247,695 |

| Program | own-O1 M19 (s) | own-O1 M20 (s) | M20 / M19 | llvm-O2 M19 (s) | llvm-O2 M20 (s) |
|---|---:|---:|---:|---:|---:|
| lua | 0.359 | 0.389 | 1.09 | 1.103 | 1.193 |
| sqlite | 3.637 | 3.996 | 1.10 | 23.22 | 23.71 |
| doom | 0.391 | 0.442 | 1.13 | 1.023 | 1.128 |

Lua own `-O1` wall is 0.389 s against llvm `-O2` 1.193 s (0.33×). The
+9–13% against M19 in this table is box load: Lua compile CPU is
1.634 s against 1.755 s, and the quieter luawall runs above are
+2% and +7%. The `branch` pass adds work; a cap of 300 blocks on
carried-phi threading keeps `luaV_execute` from paying for a
copy-and-verify of a huge function (without it, `lvm.c` spent 35 ms
in that path and Lua compile wall rose about 12%).

### Run time of the 11 `own_big_bench` workloads

own `-O1` wall time in M19 and M20 in this session, and its ratios to
llvm `-O0` and llvm `-O2`. The ratios M20/M19 are 0.78–1.08. The
outliers (lua/objects 0.78, lua/closures 1.08, DOOM 1.04) move with
session noise: a quieter earlier run of the same programs, on the
binary before the 300-block cap, was 0.86–1.01, with DOOM 1.01 and
closures 0.86. In-session ratios to llvm are 0.62–0.99× llvm `-O0`
and 1.23–1.80× llvm `-O2`.

| Workload | own-O1 M19 (s) | own-O1 M20 (s) | M20 / M19 | vs llvm-O0 M19 | vs llvm-O0 M20 | vs llvm-O2 M19 | vs llvm-O2 M20 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.736 | 1.679 | 0.97 | 0.68× | 0.62× | 1.94× | 1.72× |
| lua/closures.lua | 0.228 | 0.246 | 1.08 | 1.01× | 0.99× | 1.42× | 1.41× |
| lua/coroutines.lua | 0.122 | 0.125 | 1.03 | 0.84× | 0.88× | 1.57× | 1.64× |
| lua/format.lua | 0.136 | 0.121 | 0.89 | 0.88× | 0.78× | 1.29× | 1.23× |
| lua/gc.lua | 0.340 | 0.344 | 1.01 | 0.85× | 0.90× | 1.25× | 1.48× |
| lua/math.lua | 1.787 | 1.603 | 0.90 | 0.72× | 0.68× | 1.82× | 1.73× |
| lua/objects.lua | 0.425 | 0.334 | 0.78 | 0.91× | 0.65× | 1.53× | 1.69× |
| lua/strings.lua | 0.085 | 0.076 | 0.90 | 0.91× | 0.90× | 1.36× | 1.32× |
| lua/tables.lua | 3.123 | 2.925 | 0.94 | 0.80× | 0.75× | 1.87× | 1.77× |
| sqlite (200,000-row script) | 0.494 | 0.493 | 1.00 | 0.87× | 0.83× | 1.73× | 1.74× |
| doom/freedoom2/demo1 | 3.188 | 3.310 | 1.04 | 0.94× | 0.97× | 1.65× | 1.80× |

## M21 results (after)

M21 changes victim choice for both general and XMM homes at own `-O1`
(the second chance pass and the caller-saved home rule apply only to
general registers). Linear scan spills the interval with the lowest
estimated spill cost instead of the one that ends last; the cost counts each definition and use
weighted by a static block frequency (equal branch odds, a loop header
eight times its entry, a loop exit divided by eight per level left;
Chaitin's spill cost with Wu and Larus's static estimate). The second
chance after coalescing tests exact live positions, takes the spilled
values most expensive first, and tries a copy partner's register
first. A value whose crossed calls, weighted the same way, would cost
more to save than its spills drops the caller-saved choices. `-O0`
assembly is byte-identical to M20 (`e1e19ad`) on the 746 files compared
(703 compiled by both and identical, 43 rejected by both); `-O1`
differs on 111 of the 703. The gated compiler is `4842e14`, Clang
19.1.7, 8 CPUs, 7 December 2026 (Europe/London).

Callgrind program `Ir` (the executable, without the C library; DOOM is
the total `Ir` of the timedemo), own `-O1`, against M20 (`e1e19ad`),
both measured in this session on the same inputs:

| Program | M20 Ir | M21 Ir | Change |
|---|---:|---:|---:|
| Lua (9 workloads) | 98.33G | 97.79G | −0.5% |
| SQLite | 5.279G | 5.040G | −4.5% |
| DOOM (total `Ir`, timedemo) | 36.77G | 35.67G | −3.0% |
| zlib (`zbench` 3) | 8.142G | 5.823G | −28.5% |
| QuickJS | 7.360G | 7.358G | −0.0% |
| awk | 2.929G | 2.856G | −2.5% |

Stack loads and stores, net of call, return, push and pop, as a share
of all `Ir` (llvm `-O2` in brackets): zlib 46.6% to 17.1% (1.0%),
QuickJS 30.7% to 28.7% (10.1%), SQLite 26.0% to 23.9% (9.5%), Lua
17.5% to 17.1% (2.2%), awk 10.2% to 8.5% (2.6%).

Most of the zlib gain is `longest_match` (6.34G to 4.38G `Ir`; its
stack traffic 3.52G to 0.92G), then `deflate_slow`, `deflate_fast`,
`compress_block`, `inflate_fast` and `crc32_z`: the loop-carried
pointers and counters, whose intervals end last, used to be spilled
in favour of short temporaries. The interpreters gain least:
`luaV_execute` and `JS_CallInternal` dispatch with computed `goto`,
and their `pc`, stack and base pointers are memory variables that
`mem2reg` does not promote (see the limit below). A few functions
get slower because a cheaper value now takes a register that a long
one had, or the code around a call changes: QuickJS's
`lre_exec_backtrack` +3.0% (2.081G to 2.142G) and `JS_CallInternal`
+0.8%, Lua's `luaH_getshortstr` +11.7% (0.861G to 0.963G, no change in
stack traffic) and `moveresults` +9.5%, SQLite's `checkTreePage` +24%
(46.7M to 57.7M). Lua's `tinsert` falls 23.5% and `luaD_precall`
3.7%; the Lua and QuickJS totals are about flat.

### What did not pay

Measured on the way and dropped (exe `Ir` against M20):

- Promoting every computed-`goto` variable in `mem2reg` so that its
  phis could have homes: Lua +86.8%, QuickJS +1.0%. Each dispatch then
  copies every promoted phi through its incoming slot. Promoting only
  the 2, 4 or 6 busiest such variables: Lua +2.1%, +6.0%, +12.9%,
  QuickJS about +1%. Those variables stay in memory, as at M20.
- Homes for phis of blocks an `indirectbr` reaches (with one parallel
  move before the jump and shared incoming slots for phis taking the
  same values): QuickJS −0.9% instead of −0.0%. Removed after review: the move
  before the jump can overwrite a value that another destination, or
  another edge copy, still reads, so those phis keep their slots.
- Nesting-depth weights (each loop level ×8 for every block in it)
  instead of block frequencies: an interpreter's `switch` arms each
  counted as hot as the loop header. zlib −10%, against −28% with
  frequencies.
- Re-colouring every value by cost after linear scan (a pure
  priority colouring), spill cost divided by interval length, and
  allowing no `%rax`/`%rcx`/`%rdx` homes: none better than the
  shipped rules on all programs.

### Wall time

Median of 9 interleaved samples, one pinned CPU (`taskset -c 7`), on
the final binary (`4842e14`), 1-minute load about 2 (the host's own
daemons; nothing of ours was running).

| Workload | M20 own-O1 (s) | M21 own-O1 (s) | M21 / M20 | llvm-O0 (s) | llvm-O2 (s) | M21 / llvm-O0 | M21 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| QuickJS (`qjs_work.js`) | 0.877 | 0.886 | 1.01 | 0.973 | 0.264 | 0.91× | 3.36× |
| zlib (`zbench` 3) | 2.265 | 1.083 | 0.48 | 1.447 | 0.915 | 0.75× | 1.18× |
| awk (`awk_work.awk`) | 0.488 | 0.469 | 0.96 | 0.643 | 0.406 | 0.73× | 1.16× |

An earlier 7-sample run on `d897039` (the same code apart from
`indirectbr` phi homes, with a campaign running) gave zlib 0.49×, awk
0.96× and QuickJS 0.99×. zlib, which M17 found 1.68× slower than llvm
`-O0`, is now faster than llvm `-O0` and 1.18× llvm `-O2`. QuickJS
and awk move with their instruction counts (flat and −2.5%).

### Compile time

Lua compile wall, 7-round interleaved runs, 8 jobs, on the final
binary (1-minute load 3.9 and 4.9 at the end of the two runs). M21
stays well below llvm `-O2`.

| Compiler | own-O1 wall (s) | llvm-O2 wall (s) | own-O0 wall (s) | llvm-O0 wall (s) | own-O1 CPU (s) | llvm-O2 CPU (s) |
|---|---:|---:|---:|---:|---:|---:|
| M20 (`e1e19ad`) | 0.500 | 1.271 | 0.352 | 0.364 | 1.84 | 5.14 |
| M21 (`4842e14`) | 0.499 | 1.317 | 0.374 | 0.374 | 1.77 | 5.23 |

The new work is bounded: loop discovery stops after
`LOOP_WORK_PER_BLOCK` (16) steps per block plus `LOOP_WORK_MAX`
(4,096), its dominance test is two comparisons on an Euler tour of the
dominator tree, and depth is capped at 4; the second chance revisits
at most `SECOND_CHANCE_MAX` (4,096) values per function. The scaling
guard (`src/backend/scaling_tests.rs`) passes.

The `own_big_bench` compile table (median of 5; the M21 run started at
a 1-minute load of 4.6, the M20 run at 2.0, and both ran after the
other work, so the two columns are not under identical load):

| Program | Measure | M20 own-O1 | M21 own-O1 | llvm-O2 (M21 run) |
|---|---|---:|---:|---:|
| lua | compile wall (s) | 0.453 | 0.458 | 1.226 |
| sqlite | compile wall (s) | 3.897 | 4.119 | 23.49 |
| doom | compile wall (s) | 0.465 | 0.497 | 1.261 |
| lua | compile CPU (s) | 1.696 | 1.631 | 4.977 |
| sqlite | compile CPU (s) | 4.952 | 5.272 | 27.61 |
| doom | compile CPU (s) | 3.035 | 2.972 | 8.230 |
| lua | `.text` bytes | 250,640 | 244,154 | 196,312 |
| sqlite | `.text` bytes | 1,667,993 | 1,578,109 | 1,461,289 |
| doom | `.text` bytes | 308,662 | 305,139 | 248,854 |

Lua compile is unchanged (0.453 to 0.458 s; CPU 1.70 to 1.63 s) and is
0.37× llvm `-O2`. SQLite compile CPU is 6.5% higher (4.95 to 5.27 s).
`.text` falls 2.6% (Lua), 5.4% (SQLite) and 1.1% (DOOM).

### Run time of the 11 `own_big_bench` workloads

Median of 5 interleaved samples per build. The M20 and M21 columns
come from two separate runs of `tools/own_big_bench.py` (M21 first, at a
higher starting load, then M20), so the ratio M21/M20 carries session
noise of the order of 5–10%: lua/objects (M20 0.423 s here, 0.304–0.334
s in earlier M20 sessions) and lua/closures (0.241 s against 0.282 s)
are the outliers. The ratios to llvm are within the M21 run.

| Workload | own-O1 M20 (s) | own-O1 M21 (s) | M21 / M20 | llvm-O0 (s) | llvm-O2 (s) | M21 / llvm-O0 | M21 / llvm-O2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.606 | 1.682 | 1.05 | 2.539 | 0.944 | 0.66× | 1.78× |
| lua/closures.lua | 0.241 | 0.282 | 1.17 | 0.267 | 0.207 | 1.06× | 1.36× |
| lua/coroutines.lua | 0.132 | 0.132 | 1.00 | 0.150 | 0.082 | 0.88× | 1.60× |
| lua/format.lua | 0.119 | 0.128 | 1.08 | 0.147 | 0.103 | 0.87× | 1.24× |
| lua/gc.lua | 0.338 | 0.345 | 1.02 | 0.429 | 0.290 | 0.81× | 1.19× |
| lua/math.lua | 1.508 | 1.542 | 1.02 | 2.416 | 0.978 | 0.64× | 1.58× |
| lua/objects.lua | 0.423 | 0.318 | 0.75 | 0.437 | 0.200 | 0.73× | 1.59× |
| lua/strings.lua | 0.075 | 0.082 | 1.09 | 0.093 | 0.059 | 0.88× | 1.39× |
| lua/tables.lua | 3.115 | 3.244 | 1.04 | 4.049 | 1.681 | 0.80× | 1.93× |
| sqlite (200,000-row script) | 0.497 | 0.451 | 0.91 | 0.566 | 0.268 | 0.80× | 1.68× |
| doom/freedoom2/demo1 | 3.333 | 2.838 | 0.85 | 3.671 | 1.979 | 0.77× | 1.43× |

SQLite (0.91×) and DOOM (0.85×) are faster. The Lua workloads are flat
to slightly slower in this run (1.00–1.09×, closures 1.17×), which
matches their instruction counts (−0.5% in total, with
`luaH_getshortstr` +11.7% and `moveresults` +9.5% more instructions
than at M20); lua/objects at 0.75× is mostly an unusually slow M20
sample. Treat a Lua wall-time regression of up to about 5% as possible.
All 11 workloads are 0.64–1.06× llvm `-O0` and 1.19–1.93× llvm `-O2`.

## M22 results (after)

M22 replaces the M13 small-leaf inliner at own `-O1` with a bottom-up,
frequency-ranked inliner (callees finished before callers, no inlining
inside a call cycle, tiny/small/medium/single-site tiers, per-caller
and per-module growth budgets, callee locals hoisted to the caller's
entry, struct results joined field by field, unreferenced internal
functions deleted; [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M22 as
built). `-O0` assembly is byte-identical to M21 (`5e7f356`) on the 747
files compared (704 identical, 43 rejected by both); `-O1` differs on
270. The gated compiler is `75be70d`, Clang 19.1.7, 8 CPUs, 7–8
December 2026 (Europe/London).

### Choosing the configuration

The first, wide configuration (medium callees at every warm site, no
limit on widely used helpers) cut exe `Ir` by 2.2% (Lua), 2.2%
(QuickJS), 7.6% (SQLite) and 4.3% (awk), but grew `.text` (size(1)) by
14.2%, 22.9%, 22.3% and 18.7%. QuickJS's growth came from small
`JSValue` helpers that keep a 16-byte struct in memory and from
`JS_IsException`-style helpers with hundreds of call sites. Copying a
callee with locals only to sites at least as hot as the caller's entry,
copying helpers with more than 32 call sites only there too (unless
tiny), and keeping medium copies out of callers above 8,000 kept most
of the wall-time gain for single-digit growth. Forcing the computed-`goto`
handlers of `JS_CallInternal` (static frequencies 1–5 of 1,024) to count
as warm made QuickJS slower and bigger, and was dropped.

### Instructions

Callgrind program `Ir` (the executable, without the C library; DOOM is
the total `Ir` of the timedemo), own `-O1`, against M21 (`5e7f356`):

| Program | M21 Ir | M22 Ir | Change |
|---|---:|---:|---:|
| SQLite | 5.040G | 4.665G | −7.4% |
| awk | 2.856G | 2.794G | −2.2% |
| Lua (9 workloads) | 97.68G | 96.11G | −1.6% |
| QuickJS | 7.358G | 7.271G | −1.2% |
| zlib (`zbench` 3) | 5.823G | 5.823G | −0.0% |
| DOOM (total `Ir`, timedemo) | 35.666G | 35.662G | −0.0% |

### Wall time

Median of 9 interleaved runs on one pinned CPU (`taskset -c 7`), 8
December 2026, 01:00 (Europe/London). The 1-minute load was about 2
throughout, from a host daemon on other CPUs; earlier runs of the same
two binaries moved by up to about ±4%.

| Program | M21 | M22 | Change | Fastest run change |
|---|---:|---:|---:|---:|
| QuickJS | 0.897 s | 0.827 s | −7.7% | −6.7% |
| Lua (all harness scripts) | 7.349 s | 7.047 s | −4.1% | −1.8% |
| SQLite | 0.423 s | 0.412 s | −2.7% | −3.2% |
| zlib | 1.113 s | 1.101 s | −1.0% | −0.2% |
| awk | 0.459 s | 0.462 s | +0.6% | +0.5% |

Wall time falls more than `Ir` for QuickJS and Lua: a removed call
also removes its return, argument moves and the stack traffic around
it, which cost more than their instruction count. An earlier run of the
review-time binary (same configuration) under heavier load gave
QuickJS −3.1%, SQLite −4.0%, awk −5.6%, zlib +1.5%, Lua +1.0%; a tuning
run of the same configuration gave QuickJS −9.7%, SQLite −6.7%, Lua
−0.8%, awk +0.1%. Treat Lua, zlib and awk as flat within noise, and
QuickJS and SQLite as faster.

### own_big_bench

Median of 5 runs per build, 8 jobs. The M21 (`5e7f356`) and M22 runs are two separate sessions (7 December 21:30 and 8 December 01:10, Europe/London); in the second, the builds M22 does not change (own `-O0`, llvm `-O0` and `-O2`, clang `-O2`) also ran 2–20% faster, so the last column divides M22/M21 by the geometric mean of those four builds' ratios for the same workload. (One M21 own `-O0` sample of lua/tables took 381.6 s CPU against about 64 s for the others; the median is unaffected.)

| Workload | M21 own -O1 (s) | M22 own -O1 (s) | M22/M21 | M22 vs llvm -O0 | M22 vs llvm -O2 | Normalised |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.760 | 1.580 | 0.90 | 0.63× | 1.67× | 0.95 |
| lua/closures.lua | 0.234 | 0.192 | 0.82 | 0.77× | 1.15× | 1.02 |
| lua/coroutines.lua | 0.142 | 0.114 | 0.81 | 0.81× | 1.39× | 0.91 |
| lua/format.lua | 0.154 | 0.114 | 0.74 | 0.72× | 1.19× | 0.91 |
| lua/gc.lua | 0.396 | 0.302 | 0.76 | 0.76× | 1.32× | 0.80 |
| lua/math.lua | 1.589 | 1.448 | 0.91 | 0.63× | 1.61× | 0.99 |
| lua/objects.lua | 0.422 | 0.298 | 0.71 | 0.67× | 1.55× | 0.86 |
| lua/strings.lua | 0.082 | 0.072 | 0.88 | 0.83× | 1.25× | 0.90 |
| lua/tables.lua | 3.159 | 2.860 | 0.91 | 0.78× | 1.85× | 0.98 |
| sqlite/own_big_bench_sqlite.sql | 0.550 | 0.415 | 0.75 | 0.77× | 1.57× | 0.85 |
| doom/freedoom2/demo1 | 2.772 | 2.260 | 0.82 | 0.70× | 1.27× | 0.91 |

After normalising, SQLite (0.85) and DOOM (0.91) are faster and the Lua workloads flat to faster (0.80–1.02), consistent with the pinned wall-time runs above.

### Code size and compile time

`.text` of the own `-O1` executables (`readelf`), against M21:

| Program | M21 | M22 | Change |
|---|---:|---:|---:|
| QuickJS | 1,428,222 | 1,568,494 | +9.8% |
| SQLite | 1,578,366 | 1,715,646 | +8.7% |
| Lua | 244,607 | 258,956 | +5.9% |
| awk | 105,833 | 108,597 | +2.6% |
| DOOM | 305,966 | 305,086 | −0.3% |
| zlib | 77,154 | 72,562 | −6.0% |

zlib shrinks because static functions whose only call was inlined are
deleted.

Compile time. Lua own `-O1` (7-round interleaved luawall, 8 jobs, same sitting): M22 0.520 s against M21 0.478 s (+8.8%; CPU 1.82 s against 1.69 s); llvm `-O2` 1.363 s and 1.236 s in the two runs, so Lua's own `-O1` compile is still about 0.38× llvm `-O2`. `own_big_bench` compile walls, M21 → M22: Lua 0.508 → 0.535 s, SQLite 4.562 → 4.814 s, DOOM 0.563 → 0.458 s (llvm `-O2`: 1.192 s, 24.42 s, 1.238 s). Each function is visited once, the budgets cap growth at a quarter of the module, and the scaling guard (`src/backend/scaling_tests.rs`) still passes.

### Limits

- The interpreters gain least. `luaV_execute` and `JS_CallInternal`
  dispatch with computed `goto`; the static estimate gives their
  handlers frequencies far below the entry, so the calls in them stay.
- QuickJS passes `JSValue` (16 bytes) through memory; inlining a helper
  still leaves the loads and stores. Scalar replacement of aggregates
  would let more of that go, and is not part of M22.
- No profile feedback: the frequencies are static guesses.

## M23 results (after)

M23 removes leftover copies and constants loaded into registers before
use, at own `-O1` only: 64-bit immediates go straight to `%r10` in the
direct patterns, a new `simplify` pass (identities, power-of-two
division and remainder, `sext` of non-negative values as `zext`,
`icmp` rebased onto `x+c`, `x±c` sunk to its first use), block-local
copy propagation in the peephole, and no copy of an unused call result
([docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M23 as built). `-O0`
assembly is byte-identical to M22 (`46666a4`) on the 748 files compared
(705 identical, 43 rejected by both); `-O1` differs on 510. The gated
compiler is `e7c572a`, Clang 19.1.7, 8 CPUs, 8 December 2026
(Europe/London).

### What the profile pointed at

A callgrind profile of the M22 executables against LLVM `-O2` (same
method as M17) showed these M23-scope losses: `movslq` of values that
are never negative (1.4% of Lua's instructions), 64-bit constants
built in a register and then copied (1.9% of DOOM, mostly the FNV hash
in `DG_DrawFrame`), division by a power of two through `idiv` (34
million divisions in QuickJS), copies between registers that already
held the same value (0.7% of Lua) and identity operations such as
`x+0` (0.2% of QuickJS). Frame-pointer set-up (about 1.7% of Lua),
`imul` by 16 instead of an addressing mode and the interpreters'
dispatch-loop registers are left for M24.

### Instructions

Callgrind program `Ir` (the executable, without the C library; DOOM is
the total `Ir` of the timedemo), own `-O1`, against M22 (`46666a4`):

| Program | M22 Ir | M23 Ir | Change |
|---|---:|---:|---:|
| DOOM (total `Ir`, timedemo) | 35.662G | 33.800G | −5.2% |
| QuickJS | 7.271G | 7.026G | −3.4% |
| Lua (9 workloads) | 96.11G | 93.92G | −2.3% |
| SQLite | 4.665G | 4.620G | −1.0% |
| awk | 2.794G | 2.784G | −0.4% |
| zlib (`zbench` 3) | 5.823G | 5.809G | −0.2% |

An intermediate build without the compare rebasing and sum sinking had
SQLite at −1.2%; with them it is −1.0%, while DOOM, QuickJS, zlib and
awk improve. The SQLite difference is in `sqlite3BtreeTableMoveto`'s
varint loop, where a register copy moved from one path to a hotter
one; it was kept as a register-assignment side effect.

### Wall time

Median of 9 interleaved runs of each build on one pinned CPU
(`taskset -c 7`), 8 December 2026, 10:45–10:48 (Europe/London), with
no other benchmark or gate running (1-minute load 0.41 at 10:17, about
2 at 10:48 from a host daemon on other CPUs). Earlier milestones
saw up to about ±4% between runs of the same two binaries; treat
changes under 2% as noise.

| Program | M22 | M23 | Change | Fastest run change | CPU change |
|---|---:|---:|---:|---:|---:|
| QuickJS | 0.818 s | 0.774 s | −5.4% | −5.4% | −5.4% |
| Lua (all harness scripts) | 6.898 s | 6.754 s | −2.1% | −2.4% | −2.1% |
| zlib | 1.076 s | 1.061 s | −1.5% | −1.2% | −1.5% |
| SQLite | 0.382 s | 0.376 s | −1.3% | −1.6% | −1.2% |
| awk | 0.461 s | 0.458 s | −0.7% | +1.3% | −1.5% |

QuickJS and Lua are faster, in line with their `Ir`; zlib, SQLite and
awk are within noise.

### own_big_bench

Median of 5 runs per build, 8 jobs, 8 December 10:48–11:42 (Europe/London;
1-minute load about 2 from a host daemon). M22 is the run recorded for
M22 (8 December 01:10), so the two are separate sessions; the last
column divides M23/M22 by the geometric mean of the session ratios of
the four builds M23 does not change (own `-O0`, llvm `-O0` and `-O2`,
clang `-O2`), as for M22.

| Workload | M22 own -O1 (s) | M23 own -O1 (s) | M23/M22 | M23 vs llvm -O0 | M23 vs llvm -O2 | Normalised |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.580 | 1.463 | 0.93 | 0.62× | 1.65× | 1.00 |
| lua/closures.lua | 0.192 | 0.182 | 0.95 | 0.57× | 1.28× | 0.94 |
| lua/coroutines.lua | 0.114 | 0.122 | 1.06 | 0.83× | 1.50× | 1.03 |
| lua/format.lua | 0.114 | 0.122 | 1.07 | 0.87× | 1.24× | 1.11 |
| lua/gc.lua | 0.302 | 0.308 | 1.02 | 0.76× | 1.31× | 1.03 |
| lua/math.lua | 1.448 | 1.404 | 0.97 | 0.61× | 1.57× | 0.99 |
| lua/objects.lua | 0.298 | 0.291 | 0.98 | 0.68× | 1.57× | 1.04 |
| lua/strings.lua | 0.072 | 0.071 | 0.98 | 0.85× | 1.29× | 1.07 |
| lua/tables.lua | 2.860 | 2.924 | 1.02 | 0.79× | 1.92× | 1.04 |
| sqlite/own_big_bench_sqlite.sql | 0.415 | 0.417 | 1.01 | 0.66× | 1.54× | 0.96 |
| doom/freedoom2/demo1 | 2.260 | 2.271 | 1.00 | 0.71× | 1.28× | 0.99 |

Across sessions this shows no change: the geometric mean of M23/M22 is
1.00 raw and 1.02 normalised, and the short Lua workloads (0.07–0.3 s)
move by up to 11% either way between sessions. The pinned, interleaved
runs above are the better measure of the M23 change. Within this
session, own `-O1` is 1.24–1.92× llvm `-O2` (geometric mean 1.45×;
the M22 session gave 1.42×) and 0.57–0.87× llvm `-O0`.

### Code size and compile time

`.text` of the own `-O1` executables (`readelf`), against M22:

| Program | M22 | M23 | Change |
|---|---:|---:|---:|
| Lua | 258,956 | 255,119 | −1.5% |
| QuickJS | 1,568,494 | 1,555,054 | −0.9% |
| awk | 108,597 | 107,666 | −0.9% |
| SQLite | 1,715,646 | 1,702,462 | −0.8% |
| DOOM | 305,086 | 302,814 | −0.7% |
| zlib | 72,562 | 72,055 | −0.7% |

Static `div`/`idiv` instructions fall from 107 to 38 (Lua), 249 to 127
(QuickJS), 300 to 167 (DOOM), 595 to 447 (SQLite), 24 to 11 (awk) and
21 to 15 (zlib); register-to-register `mov`s fall 3–6%.

Compile time. Lua own `-O1` (7-round luawall, 8 jobs, the M23 and M22
binaries run one after the other on the same box, 11:41–11:42): M23
0.505 s against M22 0.475 s (+6.3%; CPU 1.82 s against 1.72 s); llvm
`-O2` 1.198 s and 1.210 s in the two runs, so Lua's own `-O1` compile
is about 0.42× llvm `-O2`. Part of the difference may be noise, because
the two runs were not interleaved. Sum sinking looks at most 64
instructions ahead, but the pass as a whole is not proved linear: its
liveness and use counts visit each successor's phis once per incoming
edge (the same helper other passes use), so a large block with many
predecessors costs more than its size. The scaling guard
(`src/backend/scaling_tests.rs`) still passes, but it does not cover
that shape. `own_big_bench`
compile walls, M22 → M23 (separate sessions): Lua 0.535 → 0.465 s,
SQLite 4.814 → 4.576 s, DOOM 0.458 → 0.427 s (llvm `-O2` in the M23
session: 1.128 s, 21.45 s, 1.029 s).

### Limits

- No frame-pointer omission, no addressing-mode selection for scaled
  indices and no return-value register hints; these are M24 candidates.
- The IR reader drops `exact` on `sdiv`, so pointer differences still
  use the bias form (one extra add and shift each).
- The copy propagation is block-local and tracks only 64-bit
  general-purpose registers; live-range splitting (`split.rs`) is
  still disabled.

## M24 results (after)

M24 profiles the six programs against LLVM `-O2` at M23
([docs/BACKEND_PROFILE_M24.md](BACKEND_PROFILE_M24.md)) and fixes the two
causes that were large and cheap: the values of a threaded interpreter's
dispatch loop kept in memory (Lua, QuickJS), and GOT address loads
repeated inside loops (DOOM). All changes are at own `-O1`; `-O0`
assembly is byte-identical to M23 (`5245170`, 748 files compared as for
M23). The gated compiler is built from `a8a6a9c`; later commits on the
branch change tests and documents only. Clang 19.1.7, 8 CPUs,
8 December 2026 (Europe/London).

### Instructions

Callgrind program `Ir` (executable only; DOOM is the timedemo), own
`-O1`, M23 against M24:

| Program | M23 Ir | M24 Ir | Change |
|---|---:|---:|---:|
| DOOM (timedemo) | 33.763G | 31.790G | −5.8% |
| Lua (9 workloads) | 93.758G | 89.726G | −4.3% |
| QuickJS | 7.026G | 6.911G | −1.6% |
| SQLite | 4.620G | 4.618G | −0.0% |
| zlib | 5.809G | 5.814G | +0.1% |
| awk | 2.784G | 2.786G | +0.1% |

`luaV_execute` falls from 36.64G to 32.61G (−11%) and QuickJS's
`JS_CallInternal` by 6%; in DOOM `cmap_to_fb` falls by 5.3% and
`DG_DrawFrame` by 8.3%. A first version of the address hoisting moved
addresses in every loop and cost awk +1.7% (`execute`); the final rule
is described in [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M24.

### Wall time

Median of 9 interleaved runs of each build on one pinned CPU
(`taskset -c 7`). Lua and QuickJS were rerun alone at 18:13–18:16
(1-minute load 1.2–1.9); zlib, SQLite and awk come from an earlier run
at 16:20–16:29 when a host daemon kept the 1-minute load near 5, so
they are less reliable. Treat changes under 2–3% as noise.

| Program | M23 | M24 | Change | Fastest run change |
|---|---:|---:|---:|---:|
| Lua (all harness scripts) | 7.716 s | 7.129 s | −7.6% | −9.4% |
| zlib | 1.282 s | 1.248 s | −2.7% | −2.9% |
| SQLite | 0.518 s | 0.517 s | −0.2% | −0.7% |
| awk | 0.563 s | 0.563 s | −0.1% | +2.4% |
| QuickJS | 0.815 s | 0.825 s | +1.2% | −0.1% |

Lua's gain follows its `Ir` and is larger than the 4.3% in instructions
(fewer loads and stores to the frame, which also cost latency). QuickJS's
`Ir` fall of 1.6% does not show in wall time (+1.2%, minimum −0.1%).
An earlier five-run measurement of the dispatch change alone, at 13:16,
gave Lua −5.1% and QuickJS −4.0%.

**Stalls on this box.** The VM this work ran on was paused for minutes at
a time, several times. A process running then keeps counting CPU time, so
a run can last 5 to 20 times as long with the same output. Evidence:
four independent processes started together all took 284 s instead of
4 s while the sampling script that watched them did not run either; the
kernel log shows the system services' watchdogs failing (`Failed with
result 'watchdog'`) exactly when each slow run ended; and the slow runs
hit M23's own `-O0` DOOM, M24's, and the LLVM-path DOOM alike. One
`own_big_bench` DOOM sample (own `-O0`, 1,045 s, the harness limit) was
killed this way, so that run reports `rc 1`; the medians use the other
four samples. Medians over several runs tolerate one such stall; a mean
or a single timing does not.

### own_big_bench

Median of 5 runs per build, 8 jobs, 8 December 16:29–17:34 (own `-O0`
DOOM: 4 samples, see above). M23 is the run recorded for M23, so the
sessions differ (the llvm `-O2` times also differ between them); the
comparable figure is own `-O1` divided by llvm `-O2` within each session.

| Workload | M24 own -O1 (s) | M24 vs llvm -O0 | M24 vs llvm -O2 | M23 vs llvm -O2 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.388 | 0.47× | 1.16× | 1.65× |
| lua/closures.lua | 0.213 | 0.84× | 1.14× | 1.28× |
| lua/coroutines.lua | 0.129 | 0.79× | 1.38× | 1.50× |
| lua/format.lua | 0.138 | 0.87× | 1.26× | 1.24× |
| lua/gc.lua | 0.316 | 0.75× | 1.32× | 1.31× |
| lua/math.lua | 1.316 | 0.54× | 1.38× | 1.57× |
| lua/objects.lua | 0.305 | 0.67× | 1.46× | 1.57× |
| lua/strings.lua | 0.075 | 0.73× | 1.16× | 1.29× |
| lua/tables.lua | 3.263 | 0.80× | 1.95× | 1.92× |
| sqlite/own_big_bench_sqlite.sql | 0.449 | 0.78× | 1.51× | 1.54× |
| doom/freedoom2/demo1 | 2.304 | 0.59× | 1.14× | 1.28× |

Geometric mean of own `-O1` against llvm `-O2`: **1.33×** (M23 session
1.45×, M22 session 1.42×); against llvm `-O0` 0.70×. The Lua
workloads that run the interpreter loop hard (`benchmarks`, `math`,
`objects`) improve most; `tables.lua` (dominated by `lua_geti`,
`lua_seti` and the unfused `index2value`, not by dispatch) is
unchanged. Separate sessions differ by a few percent either way (the llvm `-O2`
times of the two sessions differ by up to about 14%), so the ratio
columns across sessions are not measured gains. Only `lua/benchmarks` is
backed by an interleaved measurement (Lua wall −7.6%). The DOOM ratio
fell from 1.28× to 1.14× mostly because its llvm `-O2` time differs
between the sessions: its own `-O1` time went from 2.271 s to 2.304 s
(no change within noise), and DOOM's evidence is its −5.8% `Ir`.

### Code size and compile time

`.text` of the own `-O1` executables (`readelf`), M23 against M24:

| Program | M23 | M24 | Change |
|---|---:|---:|---:|
| Lua | 255,119 | 252,703 | −0.9% |
| QuickJS | 1,555,054 | 1,550,958 | −0.3% |
| SQLite | 1,702,462 | 1,702,254 | −0.0% |
| DOOM | 302,814 | 303,902 | +0.4% |
| zlib | 72,055 | 72,119 | +0.1% |
| awk | 107,666 | 109,923 | +2.1% |

awk grows by 2.1 KB, almost all in `yyparse` (+2,114 bytes), whose loops
use many globals.

Compile time, own `-O1`, one compiler process at a time, 5 interleaved
runs, median wall: DOOM (all files) 3.392 s to 3.489 s (+2.9%, CPU
3.330 to 3.450 s); SQLite (`sqlite3.c`) 5.465 s to 5.318 s (−2.7%).
Lua (7-round luawall, 8 jobs, two interleaved pairs of M23 and M24 runs):
M23 0.637 and 0.565 s, M24 0.465 and 0.447 s, own `-O0` unchanged
(0.41 to 0.42 s), so the Lua compile is not slower. The compile walls in
the `own_big_bench` markdown from this session (SQLite 7.9 s, DOOM
1.08 s) ran with eight jobs while the box was loaded and stalled and
should not be compared with M23's.

### Gates

See [STATUS.md](../STATUS.md). The `abi_fuzz` seeds that timed out under
load (42, 84 and 383, 60 s limits) agree when run alone.

### Limits

- Register pressure is the largest remaining cause (stack loads and
  stores are 21% of the instruction gap on average): live-range splitting
  (`split.rs`) is still disabled and `%rbp` is still the frame pointer.
- `index2value` in Lua and `lre_exec_backtrack` in QuickJS are still
  not inlined, and there is no frame shrink-wrapping.
- The dispatch promotion rule (at least a quarter of the destinations,
  at least 8 destinations) and the 8-symbol cap per loop were chosen on
  these programs; they are not tuned further.
- Loop-invariant loads and store-to-load forwarding through memory,
  scaled-index addressing and aggregate returns in registers remain.


## M25 results (after)

M25 profiles where own `-O1` keeps values in memory and copies them
between registers ([docs/BACKEND_PROFILE_M25.md](BACKEND_PROFILE_M25.md)),
then makes `%rbp` allocatable in functions that can run without a frame
pointer, gives variable shift counts a `%rcx` hint, stores call-crossing
caller-saved homes once at their definition when that is cheaper, and
adds a loop-rotation case. All changes are at own `-O1`; `-O0` assembly
is byte-identical to M24 (`0188cbd`) on 750 files (707 identical, 43
rejected by both); `-O1` differs on 161. The gated compiler is built from
`f0634fa`; the measurements were taken with the `ec4271b` binary; on
the same 750 files (707 compiled by both), `ec4271b` and `f0634fa` emit
byte-identical assembly at `-O0` and at `-O1` (`f0634fa` adds only a range
check for frames near the 2 GiB limit and benchmark-script changes). Clang 19.1.7, 8 CPUs, 9 December 2026 (Europe/London).

### Instructions

Callgrind program `Ir` (executable only; DOOM is the timedemo), own
`-O1`, M24 against M25, with the contribution of each change (`Ir`
against M24 after it was added):

| Program | M24 Ir | M25 Ir | Change | + `%rbp` (FPO) | + shift hint | + call-save placement | + rotation |
|---|---:|---:|---:|---:|---:|---:|---:|
| DOOM (timedemo) | 31.790G | 30.182G | −5.06% | −0.70% | −3.97% | −3.97% | −5.06% |
| SQLite | 4.618G | 4.578G | −0.88% | −0.69% | −0.82% | −0.82% | −0.88% |
| awk | 2.786G | 2.762G | −0.86% | −0.67% | −0.67% | −0.67% | −0.86% |
| QuickJS | 6.911G | 6.855G | −0.80% | −0.40% | −0.49% | −0.50% | −0.80% |
| Lua (9 workloads) | 89.718G | 89.021G | −0.78% | −0.62% | −0.57% | −0.73% | −0.78% |
| zlib | 5.814G | 5.797G | −0.29% | +0.56% | −0.26% | −0.26% | −0.29% |

DOOM's `cmap_to_fb` falls by 1.04G (−5.7%), `R_DrawColumn` by 6.4% and
`R_DrawSpan` by 5.0%; Lua's `luaV_execute` by 0.41G (−1.3%) and
`luaD_precall` by 4.2%; SQLite's `sqlite3VdbeExec` by 2.6%. The shift
hint undoes zlib's `crc32_z` regression from the first `%rbp` version
(its shift counts had moved to `%rax`, which is evicted around each
shift) and is most of DOOM's gain. The rotation case undoes a +8.3%
regression in Lua's `tinsert`. zlib's `longest_match`, the largest single
spill site of the profile, is unchanged (+0.1%): its four loop
invariants are still reloaded in the chain loop.

Tried and dropped (`Ir` against M24): `%rcx`/`%rdx` homes across block
boundaries (zlib +7.5%, Lua +1.7%, SQLite +1.0%); counting the cheaper
call-save stores in the caller-saved cost model (QuickJS +0.6%, SQLite
−0.4% instead of −0.8%); frame-pointer omission only in frames up to 112
bytes (Lua −0.2%, SQLite −0.3%; `.text` within about 2%).

### Wall time

Median of 9 interleaved runs of each build on one pinned CPU
(`taskset -c 7`), 9 December 12:47–12:51, 1-minute load about 2 (other
work on the host). Samples are checked for VM stalls (see the stall
guard below); none was spoiled in this run. Treat changes under 2–3% as
noise.

| Program | M24 | M25 | Change | Fastest run change |
|---|---:|---:|---:|---:|
| Lua (all harness scripts) | 6.314 s | 5.830 s | −7.7% | −8.0% |
| SQLite | 0.383 s | 0.360 s | −6.0% | −5.1% |
| QuickJS | 0.773 s | 0.753 s | −2.7% | −3.6% |
| awk | 0.456 s | 0.450 s | −1.4% | −5.0% |
| zlib | 1.027 s | 1.042 s | +1.4% | −0.1% |

The wall-time gains of Lua and SQLite are much larger than their `Ir`
gains (under 1%). The removed instructions are mostly loads and stores
to the frame and the frame-pointer set-up, which cost more than average
instructions, but a single session on a shared host cannot separate that
from noise; `Ir` is the primary measure.

### own_big_bench

Median of 5 runs per build, 8 jobs, 9 December 12:56–13:28, with the
stall guard (one own `-O0` `tables.lua` sample, 123.7 s against a median
of 60.1 s, was spoiled and run again; none was left out). The compiler is
the gated `ec4271b` binary (the markdown header names the checkout,
`3308de5`, whose compiler sources are the same). M24 is the run recorded
for M24, so the sessions differ (this session's llvm `-O2` times are up
to about 20% shorter); the comparable figure is own `-O1` divided by llvm
`-O2` within each session.

| Workload | M25 own -O1 (s) | M25 vs llvm -O0 | M25 vs llvm -O2 | M24 vs llvm -O2 |
|---|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.257 | 0.49× | 1.35× | 1.16× |
| lua/closures.lua | 0.172 | 0.79× | 0.91× | 1.14× |
| lua/coroutines.lua | 0.111 | 0.82× | 1.34× | 1.38× |
| lua/format.lua | 0.112 | 0.75× | 1.16× | 1.26× |
| lua/gc.lua | 0.277 | 0.72× | 1.26× | 1.32× |
| lua/math.lua | 1.208 | 0.53× | 1.34× | 1.38× |
| lua/objects.lua | 0.263 | 0.65× | 1.47× | 1.46× |
| lua/strings.lua | 0.068 | 0.82× | 1.01× | 1.16× |
| lua/tables.lua | 2.690 | 0.71× | 1.74× | 1.95× |
| sqlite/own_big_bench_sqlite.sql | 0.398 | 0.67× | 1.48× | 1.51× |
| doom/freedoom2/demo1 | 2.137 | 0.63× | 1.21× | 1.14× |

Geometric mean of own `-O1` against llvm `-O2`: **1.28×** (M24 session
1.33×); against llvm `-O0` 0.68× (0.70×). The ratios move both ways by
more than the `Ir` changes explain (`lua/benchmarks` 1.16× to 1.35×,
`lua/closures` 1.14× to 0.91×), because the llvm `-O2` reference itself
moved between the sessions; the interleaved wall times above are the
better comparison.

### Code size and compile time

`.text` of the own `-O1` executables, M24 against M25:

| Program | M24 | M25 | Change |
|---|---:|---:|---:|
| SQLite | 1,702,254 | 1,873,342 | +10.1% |
| zlib | 72,119 | 76,870 | +6.6% |
| QuickJS | 1,550,958 | 1,638,654 | +5.7% |
| awk | 109,923 | 116,003 | +5.5% |
| Lua | 252,703 | 262,335 | +3.8% |
| DOOM | 303,902 | 310,990 | +2.3% |

Almost all of the growth comes from frame-pointer omission (SQLite +8.9%
with it alone). A frame operand addressed from `%rsp` needs a SIB byte,
and the slots used most (callee-saved saves, call-save slots, the first
spill slots) sit just below the old `%rbp`, which is the top of the frame
and so the largest `%rsp` offset: in SQLite, 78,499 `%rsp`-relative
operands, of which 37,498 need a 32-bit displacement (M24: 22,188 of
94,324 `%rbp`-relative operands). Placing the most used slots nearest to
`%rsp`, so they take an 8-bit displacement, is the obvious next step.

Compile time, own `-O1`, one compiler process at a time, 5 interleaved
runs, median wall: DOOM (all files) 2.987 s to 2.801 s (−6.2%, CPU 2.930
to 2.760 s); SQLite (`sqlite3.c`) 4.754 s to 4.839 s (+1.8%, CPU 4.750 to
4.840 s). A function that gets a `%rbp` home but whose text cannot be
rewritten is selected twice; this did not happen often enough to show.
Lua (luawall, 7 rounds, 8 jobs, two interleaved pairs): M24 0.416 and
0.389 s, M25 0.397 and 0.388 s.

### Stall guard

`tools/own_big_bench.py` (and the session scripts that time the
interleaved runs above) now treat a sample as spoiled by a pause of the
whole VM when the kernel log gains a systemd `Failed with result
'watchdog'` record while it runs (records are compared by their identity,
not their count, so an overwritten old record cannot hide a new one),
when a fixed calibration loop run right after it takes more than twice
its time at the start, or when the sample takes more than twice the
median of the same build's earlier good samples. If `dmesg` fails or
cannot be read, the watchdog test is skipped for that sample, so a
watchdog record can then go undetected unless the calibration or median
test flags the sample. The median test runs only once two earlier good
samples exist, so a slow first or second sample is not marked by it. A
spoiled sample is run again (`--stall-retries`, default 3) and, if still
spoiled, kept in the JSON, marked and left out of the median. The kernel
log's `crng reseeded due to virtual machine fork` lines, which on this VM
appear every few minutes, are recorded per sample but do not by
themselves mark a stall: they came without slowed runs, and counting
them would have discarded most long samples.

### Gates

See [STATUS.md](../STATUS.md).

### Limits

- `.text` grows by 2–10% (see above) until the frame layout puts the
  hot slots near `%rsp`.
- zlib's `longest_match` still reloads four loop invariants, and values
  crossing calls in the interpreters still spill when the six callee-saved
  registers are taken; live-range splitting (`split.rs`) stays disabled.
- Locals that are not promoted (DOOM's `cmap_to_fb` colour struct,
  QuickJS's `JSValue` temporaries) need scalar replacement of aggregates.

## M26 results (after)

M26 lays the `-O1` frame out by estimated access weight, so the slots
used most sit nearest the register that addresses the frame (`%rsp`
without a frame pointer, `%rbp` with one) and take an 8-bit
displacement; alignment gaps are filled; spilled values whose live
intervals are disjoint share a slot
([docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M26 as built; profile in
[docs/BACKEND_PROFILE_M26.md](BACKEND_PROFILE_M26.md)). `-O0` assembly is
byte-identical to M25 (`c5e3723`). The gated compiler is built from
`c2d4c1d`, the last commit that changes `src/` (the second review round;
the benchmarks of wall time and `own_big_bench` below were run on
the `465c62d` binary, and `c2d4c1d` changes `.text` by at most 64 bytes).
Later commits change documents only. Clang 19.1.7, 8 CPUs, 9 December 2026 (Europe/London).

### Code size

`.text` of the own `-O1` executables, and the frame operands with a
32-bit displacement, statically and executed in the callgrind workloads:

| Program | M25 .text | M26 .text | Change | disp32 operands | executed disp32 (M) |
|---|---:|---:|---:|---:|---:|
| SQLite | 1,873,342 | 1,761,646 | −5.96% | 47,207 → 15,479 | 510 → 224 |
| awk | 116,003 | 109,233 | −5.84% | 2,020 → 126 | 51.3 → 1.4 |
| zlib | 76,870 | 72,410 | −5.80% | 2,023 → 656 | 18.5 → 10.4 |
| QuickJS | 1,638,654 | 1,545,150 | −5.71% | 76,571 → 47,609 | 1,352 → 797 |
| Lua | 262,335 | 256,063 | −2.39% | 2,349 → 635 | 1,793 → 581 |
| DOOM | 310,990 | 307,054 | −1.27% | 1,408 → 421 | 2.5 → 0.9 |

Against M24 (`.text` Lua 252,703, SQLite 1,702,254, DOOM 303,902,
QuickJS 1,550,958, zlib 72,119, awk 109,923), M26 gives back about 65%
of M25's growth in Lua and SQLite, 55% in DOOM, 94% in zlib and all of it
in QuickJS and awk: SQLite is now +3.5% over M24, Lua +1.3%, DOOM +1.0%,
zlib +0.4%, QuickJS −0.4% and awk −0.6% (M25 was +10.1%, +3.8%, +2.3%,
+6.6%, +5.7% and +5.5%). SQLite's frames are the largest: its
remaining 15,460 long displacements are mostly in functions with frames
of 500 to 10,000 bytes (`KeccakF1600Step`, 8,456 bytes; `sqlite3Pragma`,
`sqlite3Select`), where more than 128 bytes of hot slots cannot all fit.
QuickJS keeps 47,587 (`JS_CallInternal`, a 9,408-byte frame with a frame
pointer, alone has 3,186).

Contribution of each step to `.text` (change against M25; the weight is
the estimated block frequency plus the entry block's frequency unless
noted; `—` not measured):

| Step | Lua | SQLite | DOOM | QuickJS | zlib | awk |
|---|---:|---:|---:|---:|---:|---:|
| layout by block frequency only | −2.33% | −5.03% | −0.62% | −2.03% | −4.24% | −5.23% |
| + frequency plus entry weight | −2.34% | −5.47% | — | −4.68% | −5.55% | −5.78% |
| + shared spill slots | −2.38% | −5.60% | — | −4.72% | −5.68% | −5.81% |
| + callee-saved weight by restoring returns | −2.39% | −5.89% | −1.26% | −5.60% | −5.76% | −5.82% |
| + alignment gaps filled (final) | −2.40% | −5.97% | −1.27% | −5.71% | −5.80% | −5.85% |

The entry-block term and the callee-saved weight matter most for
QuickJS, whose functions restore six registers at many returns; the
shared slots matter most for DOOM (+0.5 points: without them −0.72%).

### Instructions

Callgrind program `Ir` (executable only; DOOM is the timedemo), own
`-O1`, M25 against M26:

| Program | M25 Ir | M26 Ir | Change |
|---|---:|---:|---:|
| Lua (9 workloads) | 89.0213G | 89.0727G | +0.06% |
| SQLite | 4.5775G | 4.5753G | −0.05% |
| DOOM (timedemo) | 30.1821G | 30.1821G | 0.00% |
| QuickJS | 6.8552G | 6.8551G | 0.00% |
| zlib | 5.7973G | 5.7973G | 0.00% |
| awk | 2.7622G | 2.7626G | +0.02% |

Layout changes displacements, not the number of instructions, so no
`Ir` change was expected. Lua's +0.05% is in `luaH_getshortstr` (+17M,
+2.0%) and the garbage collector's traversal functions (+2–5% each):
hash-chain lengths that vary from run to run, because Lua seeds its
string hashes from the current time and the addresses of a heap object, a
local variable and a function (`luai_makeseed` in `lstate.c`), as with
M25's `luaH_getshortstr`; the instruction streams of those functions
differ only in displacements.

### Wall time

Median of 9 interleaved runs of each build on one pinned CPU
(`taskset -c 7`), 9 December 16:58–17:01, 1-minute load about 2 (other
work on the host), stall guard on (no sample was spoiled). Treat changes
under 2–3% as noise.

| Program | M25 | M26 | Change | Fastest run change |
|---|---:|---:|---:|---:|
| Lua (all harness scripts) | 5.724 s | 5.438 s | −5.0% | −4.9% |
| QuickJS | 0.770 s | 0.746 s | −3.2% | −0.3% |
| zlib | 1.079 s | 1.063 s | −1.4% | −2.4% |
| awk | 0.454 s | 0.454 s | +0.1% | +0.8% |
| SQLite | 0.365 s | 0.367 s | +0.8% | +1.3% |

Lua's gain (the program that executed the most long displacements,
1.8G) is outside the noise. SQLite's `.text` fell by 6%, but its run
time did not change. The 5% Lua figure is larger than any effect on
instruction count or code size would suggest by itself; it comes from one
session, and the Lua runs of the M25 write-up (−7.7% for M25 against M24
with an `Ir` change of −0.8%) showed the same disproportion, so it is
reported as measured rather than explained.

### own_big_bench

Median of 5 runs per build, 8 jobs, the M25 compiler (`f0634fa`) and
the M26 compiler in the same session, one after the other (M26 17:03–17:46, M25 17:46–18:27; 7 and 6 spoiled samples were
run again, none left out). The box's load was about 2 throughout and the
five samples of a workload spread by up to ±15% (`lua/objects.lua` own
`-O1`: M25 0.254–0.264 s, M26 0.262–0.366 s), so most per-workload
changes in the table are noise.

| Workload | M25 own -O1 (s) | M26 own -O1 (s) | Change (median) | Change (fastest of 5) | M26 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.250 | 1.261 | +0.9% | −3.1% | 1.43× |
| lua/closures.lua | 0.230 | 0.164 | −28.7% | −22.3% | 1.19× |
| lua/coroutines.lua | 0.115 | 0.114 | −0.9% | −1.3% | 1.48× |
| lua/format.lua | 0.119 | 0.117 | −1.7% | +3.6% | 1.11× |
| lua/gc.lua | 0.281 | 0.303 | +7.8% | +0.7% | 1.32× |
| lua/math.lua | 1.298 | 1.221 | −5.9% | +0.5% | 1.34× |
| lua/objects.lua | 0.255 | 0.322 | +26.3% | +3.4% | 1.54× |
| lua/strings.lua | 0.071 | 0.099 | +39.4% | +9.5% | 1.62× |
| lua/tables.lua | 2.660 | 2.625 | −1.3% | −1.1% | 1.73× |
| sqlite | 0.402 | 0.437 | +8.7% | +2.3% | 1.61× |
| doom/demo1 | 2.165 | 2.188 | +1.1% | −6.5% | 1.17× |

Geometric mean of own `-O1` against llvm `-O2`, M25 then M26 in this
session: 1.31× and 1.40× by medians, 1.33× and 1.32× by the fastest of
the five samples; against llvm `-O0` 0.705× and 0.697× (medians). The
geometric mean of the own `-O1` times, M26 over M25, is +2.8% by medians
and −1.6% by the fastest samples: this benchmark cannot tell a change of
a few percent from the session's noise (the M25 results, 1.28× in an
earlier session, show the same spread between sessions). The interleaved
pinned runs above are the better wall-time comparison; they and `Ir`
agree that M26 is neutral to slightly faster.

### Compile time

Own `-O1`, one compiler process at a time, 5 interleaved runs, median
wall: DOOM (all files) 2.949 s to 2.900 s (−1.7%); SQLite (`sqlite3.c`)
4.981 s to 5.075 s (+1.9%; the five samples run 4.91–6.08 s and
4.95–5.71 s, so this is inside the noise). Lua (luawall, 7 rounds, 8
jobs, two interleaved pairs): M25 0.369 and 0.369 s, M26 0.365 and
0.391 s. `own_big_bench` compile walls of the M26 run: Lua 0.428 s,
SQLite 5.168 s, DOOM 0.442 s (M25 run: 0.423, 5.075, 0.500 s). The
layout adds one pass over each function's frame objects and one
interval colouring, linear in the function's size apart from sorting.

### Tried and dropped

| Experiment | Result | Why dropped |
|---|---|---|
| Weight each access by 1 (static count) | `.text` −0.0 to −0.5 points more (QuickJS −6.14% against −5.60%, SQLite −5.95% against −5.89%) but more long displacements executed (Lua 601M against 568M, SQLite 251M against 235M, QuickJS 292M against 281M; Lua `Ir` −0.01% against −0.07%) | The brief asks for hot slots first; the entry-block term already gives most of the size benefit |
| Weight by block frequency alone | `.text` −2.0% (QuickJS) against −5.7%; code in rarely run branches (where the static estimate divides the entry's frequency among many arms) got the far slots | Replaced by frequency plus the entry's frequency |
| No shared slots (compared before gap filling) | `.text` DOOM −0.72% against −1.26%, SQLite −5.77% against −5.89%, zlib −5.64% against −5.76% | Kept the sharing: it is small but positive everywhere, and the colouring passes torture, Csmith and the program test |
| Fixed-order callee-saved weight (two accesses) | QuickJS −4.72% against −5.60% | A register restored at 29 returns is accessed 30 times; replaced by a count of the restoring returns |

### Gates

See [STATUS.md](../STATUS.md).

### Limits

- Frames over about 500 bytes (SQLite's `sqlite3VdbeExec` interpreter
  loop, QuickJS's `JS_CallInternal`) still need 32-bit displacements for
  everything past the first 128 bytes: 15,460 operands in SQLite, 47,587
  in QuickJS. Fewer or smaller objects in those frames (more registers,
  scalar replacement of aggregates, sharing the slots of non-overlapping
  `alloca`s) is what would shrink them further.
- The weights are static estimates. A function whose hot loop the
  estimate misjudges (a computed-`goto` interpreter's handlers) gets its
  hot slots wherever the estimate puts them.
- M26's interval colouring covers 8-byte spilled values only; wide values,
  aggregates and `phi` slots keep their own, and block-local values are
  left out of it (they are in the older shared region, whose offsets start
  again in each block, so block-local values of different blocks can
  already reuse the same bytes).

## M27 results (after)

M27 splits live ranges around loops at `-O1`: a spilled value live into a loop with a preheader
gets a callee-saved register inside the loop, loaded once at the end of the preheader; block
positions follow a loop-contiguous order, so each loop body follows its header; operand-pair
hints no longer recolour values of a `phi` or copy group
([docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M27 as built; profile and the full results in
[docs/BACKEND_PROFILE_M27.md](BACKEND_PROFILE_M27.md)). `-O0` assembly is byte-identical to M26
(`9fc42ec`). The gated compiler is built from `f64c19e`, the last commit that changes `src/`;
later commits change documents only. Clang 19.1.7, 8 CPUs, 10 December 2026 (Europe/London).

### Instructions and code size

| Program | M26 Ir | M27 Ir | Change | .text change |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 89.0727G | 88.7051G | −0.41% (noise ±0.15) | −1.06% |
| SQLite | 4.5753G | 4.5435G | −0.70% | −2.67% |
| DOOM (timedemo) | 30.1821G | 30.1675G | −0.05% | −2.04% |
| QuickJS | 6.8551G | 6.8203G | −0.51% | −1.26% |
| zlib | 5.7973G | 5.5709G | −3.91% | +0.43% |
| awk | 2.7626G | 2.7183G | −1.60% | −1.58% |

zlib's `longest_match` executes 4.38G instructions against 4.17G (−4.8%), and its executed
spill reloads fall from 883M to 675M (one of four per hash-chain step; the other three
remain because the chain loop needs about ten values in registers).

### Wall time

Median of 9 interleaved runs on one pinned CPU, no spoiled sample: QuickJS −0.3%, awk −1.5%,
zlib +2.3% (fastest run +2.4%), SQLite +2.5% (fastest −0.3%), Lua +2.1% (fastest +0.4%). Timed
again with the intermediate builds, zlib is M26 0.967 s, block order only 0.969 s, splits only
0.975 s, final 0.984 s. **The instruction savings do not show as wall time**; the result is
neutral to slightly slower, inside the 2–3% noise.

### own_big_bench

Median of 5, M27 and M26 in one session (M27 first, then M26; 2 spoiled M26 samples rerun,
none left out). Samples of one workload spread by several percent, so single rows are noise.

| Workload | M26 own -O1 (s) | M27 own -O1 (s) | Change (median) | Change (fastest of 5) | M27 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.213 | 1.184 | -2.4% | +1.6% | 1.46× |
| lua/closures.lua | 0.177 | 0.171 | -3.4% | +0.2% | 0.91× |
| lua/coroutines.lua | 0.109 | 0.097 | -11.4% | -6.4% | 1.28× |
| lua/format.lua | 0.107 | 0.103 | -3.3% | +0.1% | 1.15× |
| lua/gc.lua | 0.268 | 0.253 | -5.4% | -5.2% | 1.26× |
| lua/math.lua | 1.184 | 1.208 | +2.1% | -2.6% | 1.44× |
| lua/objects.lua | 0.252 | 0.260 | +3.2% | +0.3% | 1.49× |
| lua/strings.lua | 0.065 | 0.065 | +0.6% | -1.4% | 1.19× |
| lua/tables.lua | 2.339 | 2.238 | -4.3% | -5.5% | 1.59× |
| sqlite/own_big_bench_sqlite.sql | 0.385 | 0.356 | -7.5% | -9.0% | 1.42× |
| doom/freedoom2/demo1 | 1.923 | 1.837 | -4.5% | -2.0% | 1.13× |

geomean own-O1 time M27/M26: medians -3.4%, fastest -2.8%; own-O1/llvm-O2 geomean M26 1.31x M27 1.29x

Geometric mean of own `-O1` against llvm `-O2` is 1.31× (M26) and 1.29× (M27).

### Compile time

Own `-O1`, 5 interleaved runs, median wall: DOOM 2.748 s to 2.697 s (−1.9%), SQLite 5.099 s to
5.032 s (−1.3%); Lua (luawall, two interleaved pairs) 0.357/0.363 s to 0.365/0.383 s with equal
CPU time (1.561/1.578 against 1.539/1.575 s). `own_big_bench` compile walls (M26 run, M27
run): Lua 0.357/0.342 s, SQLite 4.817/4.785 s, DOOM 0.398/0.381 s. The pass is capped at 256
candidates and 2^21 interval checks per function; the scaling guard passes.

### Tried and dropped

| Experiment | Result | Why dropped |
|---|---|---|
| E3 caller-saved registers for splits in call-free loops | no change in `Ir` or `.text` | no effect |
| E5 caller-saved homes first for values crossing only cold calls | QuickJS +1.40% `Ir`, SQLite `.text` +3.3% | the cold calls are not cold |
| X1 equality comparisons assumed unequal (0.3/0.7) in block frequencies | zlib −4.12% (−3.91%), QuickJS +0.89% | does not free the registers `longest_match` needs; costs QuickJS |

### Gates

See [STATUS.md](../STATUS.md).

### Limits

- `longest_match` keeps three of four reloads per chain step: a victim is evicted for its whole
  life instead of being split too, and the static frequencies treat the 7% path as hot.
- Only spilled values are split, only around loops with a single-predecessor preheader, and
  only into callee-saved registers.
- Lua's 8.4G callee-saved saves and restores (9.5% of `Ir`) are untouched.

## M28 results (after)

M28 cuts the callee-saved saves and restores at `-O1`: call crossing is decided by exact
liveness, callee-saved registers whose values cross no call are given up for caller-saved
registers, and a function that no longer needs `%rbp` loses its frame pointer unless that makes
the code bigger ([docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M28 as built; profile and the
step-by-step results in [docs/BACKEND_PROFILE_M28.md](BACKEND_PROFILE_M28.md)). `-O0` assembly
is byte-identical to M27 (`3eca2c0`). The gated compiler is built from `2c20378`, the last
commit that changes `src/` (after the review fix below; before it, `6ca1c38`); later commits change documents only. Clang 19.1.7, 8 CPUs,
10 December 2026 (Europe/London).

### Instructions and code size

| Program | M27 Ir | M28 Ir | Change | .text change |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 88.7051G | 83.6593G | −5.69% | −0.53% |
| SQLite | 4.5435G | 4.3606G | −4.02% | −1.62% |
| DOOM (timedemo) | 30.1675G | 30.0462G | −0.40% | +0.15% |
| QuickJS | 6.8203G | 6.6732G | −2.16% | −0.80% |
| zlib | 5.5709G | 5.5766G | +0.10% | −1.72% |
| awk | 2.7183G | 2.5806G | −5.07% | −1.89% |

Lua's gain is concentrated: `index2value` −1,286M (−13.5%), `lua_geti` −1,093M, `lua_seti`
−1,063M, `luaH_getshortstr` −244M, `luaV_mod` −228M, `l_alloc` −143M, `luaV_idiv` −143M;
`luaV_execute` −0.2%. zlib's one regression is `adler32_z` (+4.5M, +3.6%), which loses a
register home to the freeing pass.

### Wall time

Median of 9 interleaved runs on one pinned CPU, no spoiled sample: QuickJS −2.0% (fastest
−0.8%), awk +0.6% (fastest +0.5%), zlib −0.9% (fastest −0.7%), SQLite −2.5% (fastest −2.5%),
Lua +1.2% (fastest +1.8%). **Lua is slower in wall time although it executes 5.7% fewer
instructions**; see `lua/tables.lua` below.

### own_big_bench

Median of 5, M28 first, then M27, in one session (no spoiled sample). Samples of one workload
spread by several percent.

| Workload | M27 own -O1 (s) | M28 own -O1 (s) | Change (median) | Change (fastest of 5) | M28 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.106 | 1.064 | -3.8% | -2.7% | 1.36× |
| lua/closures.lua | 0.159 | 0.138 | -13.4% | -15.9% | 1.06× |
| lua/coroutines.lua | 0.096 | 0.094 | -2.2% | -3.8% | 1.33× |
| lua/format.lua | 0.101 | 0.100 | -0.4% | -0.1% | 1.15× |
| lua/gc.lua | 0.241 | 0.252 | +4.7% | -2.0% | 1.31× |
| lua/math.lua | 1.109 | 1.056 | -4.7% | -6.6% | 1.30× |
| lua/objects.lua | 0.237 | 0.234 | -1.2% | -1.7% | 1.44× |
| lua/strings.lua | 0.061 | 0.060 | -3.1% | -3.7% | 1.19× |
| lua/tables.lua | 2.078 | 2.229 | +7.2% | +8.2% | 1.64× |
| sqlite/own_big_bench_sqlite.sql | 0.329 | 0.331 | +0.8% | -1.5% | 1.35× |
| doom/freedoom2/demo1 | 1.829 | 1.845 | +0.9% | +0.8% | 1.15× |

Geometric mean of own `-O1` time M28/M27: medians −1.5%, fastest −2.8%; own `-O1` against llvm
`-O2` 1.31× (M27) and 1.29× (M28).

`lua/tables.lua` is the one clear regression: +7.2% by the median and +8.2% by the fastest
sample, while its `Ir` falls by about 7.5% (`lua_geti`, `lua_seti` and `index2value`, which
dominate it, execute 8% to 13% fewer instructions). Interleaved timing (7 runs, pinned CPU) of `tables.lua` alone gave M27 2.07 s, final 2.21 to
2.25 s, and the intermediate builds E1 (exact crossing only) 2.60 s and E1+E2 2.59 s: the
regression is largest before the frame pointer goes. Linking M27's objects with one object of
the M28 build located it in `lapi.o` (M27 + final `lapi.o`: +9%; M27 + E1 `lapi.o`: +26%), and
splicing single functions into M27's `lapi.s` showed that it is **code layout, not the code**:
the final `lua_geti`, `lua_seti` and `index2value` alone make `tables.lua` faster (1.99 s
against 2.10 s), while swapping in the final `lua_compare` or the final `lua_topointer`, which
`tables.lua` never calls (the latter), costs +9%, and adding 16 or 32 `nop`s to the cold
`lua_topointer` of the *M27* build costs +9% too (48 `nop`s: no change). Moving the hot
`lua_geti`/`lua_seti`/`index2value`/`luaH_getint` code by a few bytes changes the time of the
program by up to 25%, which no instruction count shows. Function alignment to 32 or 64 bytes
did not remove it. No code defect was found, so M28 changes no source for it; the row stays in
the table as measured. The same sensitivity means that single-workload wall changes of a few
percent at this scale, in either direction, say little about a change.

### Compile time

Own `-O1`, 5 interleaved runs, median wall, M27 against M28: DOOM 2.502 s to 2.524 s (+0.9%),
SQLite 4.465 s to 4.451 s (−0.3%); Lua (luawall, two interleaved pairs) 0.367/0.356 s to
0.353/0.339 s with equal CPU time (1.536/1.548 against 1.524/1.546 s). No stall was
recorded. The scaling guard passes; the freeing pass skips registers that hold more than 64
values.

### Tried and dropped

| Experiment | Result | Why dropped |
|---|---|---|
| E3 frame pointer dropped in every eligible function | Lua −5.71%, awk −5.41% `Ir` but QuickJS `.text` +5.0%, Lua +0.3% | large frames need 32-bit `%rsp` displacements; kept only where the frameless text has no more wide displacements |
| E4 copy merging return blocks into each predecessor (`opt/retdup.rs`) | Lua −0.1%, SQLite −0.6% `Ir` over E3; `.text` +3.5% (QuickJS +6.2% in total) | the code growth costs more than the saves it removes |
| Frame size cut-off (≤ 112 bytes) instead of counting displacements | Lua −5.76%, awk −4.75%, QuickJS −2.09% | misses frames just over the limit (`setfval`); the displacement count keeps them |

### Gates

See [STATUS.md](../STATUS.md).

### Limits

- Placement of saves is unchanged: `lua_geti` and `lua_seti` still save three registers on
  entry, because their first instruction is a call.
- `lua/tables.lua` is +7.2% slower in wall time because of code layout (above), a sensitivity
  of the processor to where the hot Lua API functions sit, which the compiler does not control
  (it aligns functions to 16 bytes and does not align loops or branch targets).
- Only values live across no call move out of callee-saved registers; a register that holds
  one value live across a call is still saved.

### Review fixes (CodeRabbit, PR #122)

CodeRabbit found a miscompile in the M28 change: a pointer that address folding
folds into a load or store could have a caller-saved base that is dead by exact
liveness at the use but whose interval spans a call in between; since M28 no
call saves that register, and the folded operand read it after the call. With an
IR example (`%q = getelementptr` before `call void @g(%p)`, a load of `%q` after
it, a load of `%p` on the other arm) M27 loads `8(%rbx)` and M28 loaded `8(%rdi)`
after the call; with a `g` that clobbers the caller-saved registers the M28
program crashed. Fixed in `2c20378`: the allocator keeps the exact live
positions of every value in a caller-saved register, and address folding refuses
such a base where it is not exactly live unless every ABI call in between saves
and restores the register. The fix costs 0.02% of Lua's `Ir` (83.6405G to
83.6593G, `luaH_getshortstr` +9M) and nothing measurable elsewhere; `.text` is
unchanged. Two smaller review points were fixed too: the frame-pointer baseline
now counts wide `%rsp` operands that the framed text already has (stack
arguments), and `tests/backend/m28_wrap.c` no longer includes headers and uses
unsigned accumulators.

## M29 results (after)

M29 measures how much wall time depends on where the linker puts code, and at `-O1` has the
assembler keep jumps within 32-byte blocks (`-mbranches-within-32B-boundaries`, GNU `as` manual,
i386 options; hcc passes it when it assembles its own output). Method, layout experiments and
the rejected candidates are in [docs/BACKEND_PROFILE_M29.md](BACKEND_PROFILE_M29.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M29 as built. `-O0` assembly and `-O1` listings
(`-S`) are byte-identical to M28 (`3bb9b7d`). The gated compiler is built from `7c8d061`, the
last commit that changes `src/`. Clang 19.1.7, 8 CPUs, 10 December 2026 (Europe/London).

### Layout sensitivity at M28 (the measurement)

Nine layouts of the M28 executables (shuffled link order, random 16 to 48 bytes of padding
before about half of the functions and at each object's start; layout 0 is the real build) plus
a second copy of layout 0, median of 9 interleaved runs each, one pinned CPU. Spread =
(slowest − fastest layout) / median:

| Workload | Spread | | Workload | Spread |
|---|---:|---|---|---:|
| lua/tables | **19.8%** | | lua/objects, strings, gc, closures | 4% to 8% |
| doom | **12.2%** | | lua/benchmarks, math | 4% |
| sqlite | 6.1% | | awk, zlib, qjs, coroutines | 2% to 3.4% |

Sampling noise alone gives about 1% to 5% (higher for the 0.1 s workloads); only `tables.lua` and
DOOM move far beyond it. DOOM's spread is one 21-byte inner loop in `cmap_to_fb` (56% of its
instructions): the layouts where it crosses a 64-byte line are 5% to 13% slower. `tables.lua`
runs three small functions (`lua_geti`, `lua_seti`, `index2value`) for 81% of its instructions.
The M28 report's "+7.2% with 7.5% fewer instructions" is inside this range.

### What was tried (seven layouts each, median of the layout medians vs the same-run baseline / spread)

| Candidate | `.text` (Lua) | tables | DOOM | Geomean (14 workloads) | Verdict |
|---|---:|---:|---:|---:|---|
| F: functions `.p2align 6` | +8.4% | +4.7% / 4% | −3.9% / 3% | −0.5% | dropped: slower tables, big |
| L: loop heads `.p2align 4,,10` | +1.8% | −0.2% / 18% | −6.2% / 7% | −0.3% | dropped: does not stabilise tables |
| I: inner loops `.p2align 5,,31` | +3.2% | +1.6% / 30% | −6.1% / 3% | −0.6% | dropped: tables worse |
| **J: jumps within 32 bytes** | **+1.5%** | **−6.6% and −6.0%** / 9% and 12% | **−4.4% and −5.1%** / 11% | **−0.8% and −0.9%** | **kept** |
| K: J + I | +4.6% | −3.7% / 18% | −3.6% / 10% | −0.9% | dropped: worse than J |
| A: J + calls, returns, indirect | +2.5% | −3.8% / 17% | −2.9% / 13% | −0.4% | dropped |
| S: J at 64 bytes | +0.9% | −4.5% / 15% | −3.7% / 10% | −0.6% | dropped: smaller gain |

J halves `tables.lua`'s spread (18% to 21% down to 9% to 12%) and speeds up both sensitive
workloads; nothing removes the spread, so M29 does not claim it is cured. The other twelve
workloads change by less than their noise in the layout experiment.

### Instructions and code size (final vs M28)

| Program | M28 Ir | M29 Ir | Change | .text change |
|---|---:|---:|---:|---:|
| Lua (9 workloads) | 83.7026G | 83.8662G | +0.20% | +1.54% |
| SQLite | 4.3606G | 4.3700G | +0.21% | +1.80% |
| DOOM (timedemo) | 30.0462G | 30.7405G | +2.31% | +1.50% |
| QuickJS | 6.6732G | 6.7042G | +0.47% | +1.12% |
| zlib | 5.5766G | 5.5766G | 0.00% | +1.47% |
| awk | 2.5806G | 2.5879G | +0.28% | +2.10% |

`Ir` counts the padding NOPs when they execute.

### Wall time (interleaved, median of 9, pinned CPU, stall guard, nothing left out)

QuickJS −0.2% (fastest +0.6%), awk +0.4% (fastest +1.0%), zlib −0.4% (fastest −0.7%), SQLite
+0.4% (fastest −1.2%), Lua (all nine scripts in one run) **−6.4%** (fastest −5.7%).

### own_big_bench

Median of 5 (fastest of 5), M29 first, then M28, one session; 2 and 1 samples were spoiled by a
VM stall and run again; none left out.

| Workload | M28 own -O1 (s) | M29 own -O1 (s) | Change (median) | Change (fastest of 5) | M29 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.059 | 1.100 | +3.9% | +2.4% | 1.32× |
| lua/closures.lua | 0.165 | 0.183 | +10.5% | +7.5% | 1.03× |
| lua/coroutines.lua | 0.093 | 0.101 | +8.4% | +4.5% | 1.35× |
| lua/format.lua | 0.102 | 0.104 | +2.3% | +1.7% | 1.16× |
| lua/gc.lua | 0.240 | 0.258 | +7.6% | +6.4% | 1.22× |
| lua/math.lua | 1.051 | 1.080 | +2.8% | −0.2% | 1.22× |
| lua/objects.lua | 0.236 | 0.235 | −0.1% | +0.3% | 1.43× |
| lua/strings.lua | 0.060 | 0.061 | +2.9% | +0.7% | 1.22× |
| lua/tables.lua | 2.296 | 1.919 | **−16.4%** | **−13.7%** | 1.42× |
| sqlite/own_big_bench_sqlite.sql | 0.336 | 0.323 | −3.8% | −4.8% | 1.33× |
| doom/freedoom2/demo1 | 1.858 | 1.896 | +2.0% | +1.0% | 1.17× |

Geometric mean of own `-O1` time M29/M28: medians **+1.6%**, fastest **+0.4%**; own `-O1` against
llvm `-O2` 1.27× (M28) and 1.25× (M29). M29 is not a clean win on this table: `tables.lua` and SQLite
are much faster, and most other Lua scripts are a few percent slower. The M28 baseline here
(`tables.lua` 2.296 s) is a slow-layout instance of the M28 build (M28's own run gave 2.229 s, the
layout experiment 1.96 s to 2.40 s), which flatters the `tables.lua` change; comparing layouts,
J's median gain on `tables.lua` was −6%. The interleaved check below settles it.

### Compile time

Own `-O1`, 5 interleaved runs, median wall, M28 against M29: DOOM 2.632 s to 2.644 s (+0.5%),
**SQLite 4.620 s to 4.947 s (+7.1%)**; Lua (luawall, two interleaved pairs) 0.357/0.385 s to
0.359/0.366 s, CPU 1.539/1.548 s to 1.510/1.586 s (no change). SQLite is one 8 MB unit and the
assembler's branch padding costs it 0.33 s; hcc's own phases are unchanged. No stall was
recorded.

### Interleaved check of the final builds (M28 vs M29 executables, one layout each)

Per workload, the M28 executable (`prof/m28`) and the M29 one (`prof/fin`), alternating, median of
9 and of 15, pinned CPU, stall guard, nothing spoiled:

| Workload | Run 1 (9): M29 vs M28 | Run 2 (15): M29 vs M28 |
|---|---:|---:|
| lua/benchmarks | −1.8% | −1.5% |
| lua/closures | +6.4% | +1.1% |
| lua/coroutines | +2.9% | +2.2% |
| lua/format | +1.3% | +1.5% |
| lua/gc | +1.0% | +0.3% |
| lua/math | −0.4% | −0.8% |
| lua/objects | +0.8% | +1.4% |
| lua/strings | +0.5% | +1.0% |
| **lua/tables** | **−13.5%** | **−13.6%** |
| sqlite | +0.3% | +0.2% |
| qjs | +0.3% | +0.6% |
| awk | +0.4% | +0.8% |
| zlib | −0.4% | (not rerun) |
| doom | −4.4% | (not rerun) |

Both builds are at their own single linked layout, so these numbers carry one sample of the layout
sensitivity (M28's `tables.lua` 2.16 s is in the middle of its 1.96 to 2.40 s range; M29's 1.87 s
is below M28's fastest layout). They agree with the layout-randomised runs on the direction:
`tables.lua` and DOOM get faster (layout-randomised: −6% and −5%), the short Lua scripts move
within about ±1.5% except `coroutines.lua` (+2%). The `closures.lua` +6.4% of run 1 did not repeat
(+1.1% in run 2); `own_big_bench`'s +10.5%, +8.4% and +7.6% (closures, coroutines, gc) did not
repeat either.


### Review fix: Clang as the C compiler driver

With `HCC_CC=clang` (Clang 19.1.7), `-O1 -c` failed after `7c8d061` because Clang rejects
`-Wa,-mbranches-within-32B-boundaries` (it takes the option directly for its integrated assembler;
GCC's driver rejects the direct form). `347d75a` reads the driver's `--version` banner once and
passes the direct form to Clang. With GCC's driver the executables of zlib, awk and Lua are
byte-identical before and after the fix, so the numbers above stand. Clang's integrated assembler
pads a little differently from GNU `as` (a `nop` where `as` uses a segment prefix); the M29
measurements used GNU `as`.
### Compile time cause: the assembler

Own `-O1`, SQLite, 5 runs each, pinned CPU: hcc `-S` (no assembler) M28 4.258 s, M29 4.239 s;
hcc `-c` M28 4.450 s, M29 4.660 s; M29 `-c` with `--own-passes=…` without `align` 4.473 s; GNU
`as` 2.44 on M28's SQLite listing alone: 0.261 s, with `-mbranches-within-32B-boundaries` 0.467 s.
So the extra time is the assembler's branch-padding pass, about +0.2 s for this 8 MB unit; hcc's
own code generation costs no more.

## M30 results (after)

M30 orders the basic blocks of each function at `-O1` by statically estimated branch
frequencies (Ball–Larus heuristics, Wu–Larus propagation, Pettis–Hansen chains). Method,
candidates and references are in [docs/BACKEND_PROFILE_M30.md](BACKEND_PROFILE_M30.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M30 as built. `-O0` assembly is byte-identical to
M29 (`f3694d1`, gate "O0 identity"). The gated compiler is built from `d119f00`, the last commit
that changes `src/`; the timing and profile runs, compile time included, used the build of
`2b92308`, whose assembly for Lua, SQLite, DOOM, QuickJS, zlib and awk is byte-identical to
`4c5cd94`'s and to `d119f00`'s (checked file by file; only a `.file` path differs). Clang 19.1.7, 8 CPUs, 11 December
2026 (Europe/London).

### Taken branches (callgrind, program code only; conditional taken + all jumps)

| Workload | M29 | M30 | Change | Conditional taken rate M29 → M30 |
|---|---:|---:|---:|---:|
| lua/benchmarks | 1845.9M | 1437.9M | -22.1% | 65% → 72% |
| lua/closures | 101.5M | 75.3M | -25.7% | 79% → 67% |
| lua/coroutines | 66.9M | 46.8M | -30.1% | 71% → 61% |
| lua/format | 32.6M | 24.9M | -23.7% | 61% → 60% |
| lua/gc | 161.0M | 125.5M | -22.1% | 55% → 50% |
| lua/math | 1549.6M | 1202.5M | -22.4% | 58% → 65% |
| lua/objects | 227.6M | 183.6M | -19.3% | 61% → 60% |
| lua/strings | 52.5M | 33.8M | -35.6% | 63% → 51% |
| lua/tables | 2759.8M | 1654.6M | -40.0% | 51% → 36% |
| sqlite | 364.1M | 249.7M | -31.4% | 61% → 53% |
| qjs | 540.4M | 297.7M | -44.9% | 70% → 56% |
| awk | 251.7M | 158.2M | -37.1% | 81% → 61% |
| zlib | 563.2M | 291.5M | -48.2% | 64% → 33% |
| doom | 3808.1M | 1707.7M | -55.2% | 82% → 62% |

### Instructions and code size

| Program | M29 Ir | M30 Ir | Change | M29 .text | M30 .text | Change |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 83.9273G | 82.2498G | −2.00% | 255,886 | 262,553 | +2.61% |
| SQLite | 4.3700G | 4.3028G | −1.54% | 1,717,038 | 1,792,062 | +4.37% |
| DOOM (timedemo) | 30.7405G | 28.7126G | −6.60% | 305,774 | 316,430 | +3.48% |
| QuickJS | 6.7042G | 6.5070G | −2.94% | 1,530,542 | 1,539,726 | +0.60% |
| zlib | 5.5766G | 5.5660G | −0.19% | 72,525 | 77,118 | +6.33% |
| awk | 2.5879G | 2.5866G | −0.05% | 107,685 | 114,236 | +6.08% |

`.text` grows because the unlikely arm of an `if` goes out of line: it needs a jump back, and
the branch to it often no longer fits an 8-bit displacement (zlib, first version: 32-bit
conditional branches 222 → 706, 8-bit 959 → 546).

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Each build's layouts are the same compiler output with shuffled link order and random padding
(M29's `layout.py`, M29 assembler option on). Columns: median of the layout medians, spread =
(slowest − fastest layout) / median, and the change of the median.

| Workload | M29 (s) | spread | M30 (s) | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.044 | 2.6% | 0.954 | 2.7% | -8.7% |
| lua/closures | 0.129 | 8.9% | 0.127 | 7.6% | -1.7% |
| lua/coroutines | 0.094 | 2.0% | 0.090 | 2.9% | -4.9% |
| lua/format | 0.102 | 1.2% | 0.098 | 1.5% | -3.4% |
| lua/gc | 0.236 | 2.1% | 0.233 | 4.8% | -1.1% |
| lua/math | 1.028 | 2.0% | 0.954 | 1.2% | -7.1% |
| lua/objects | 0.227 | 5.7% | 0.209 | 6.3% | -7.9% |
| lua/strings | 0.061 | 4.5% | 0.055 | 3.4% | -9.2% |
| lua/tables | 2.082 | 8.3% | 1.811 | 8.7% | -13.0% |
| sqlite | 0.317 | 3.1% | 0.299 | 1.8% | -5.8% |
| qjs | 0.674 | 2.1% | 0.631 | 1.8% | -6.4% |
| awk | 0.400 | 3.6% | 0.372 | 2.9% | -7.0% |
| zlib | 0.957 | 1.2% | 0.951 | 1.7% | -0.6% |
| doom | 1.855 | 10.0% | 1.775 | 1.4% | -4.3% |

Geomean of the 14 workloads: **−5.9%**. Sampling noise alone is about 0.5% to 2.4% for most
workloads and up to 9.5% for `closures.lua`, so closures (−1.7%) and gc (−1.1%) and zlib (−0.6%)
are not distinguishable from zero; the other eleven are outside the noise. DOOM's spread falls
from 10.0% to 1.4%; `tables.lua`'s does not (8.3% → 8.7%), so M30 moves `tables.lua` by −13.0%
but does not make it layout-stable. (An earlier build, before the review fixes, measured
`tables.lua` −15.4% with spread 9.5% → 4.7%, geomean −6.2%; the review fixes changed which blocks
are chained and the numbers above are from the build that was kept.) The fall-through bias knob
is off (0); see the profile for the 0.8 and 0.9 candidates, which were screened on the earlier build.

`own_big_bench` (one build each, median of 5 interleaved, a single layout, so not the
authoritative comparison): geomean own-O1 time M30/M29 −4.8% (fastest of 5: −4.8%); own-O1 /
llvm-O2 geomean 1.27× (M29) → 1.20× (M30). Per workload (median): benchmarks −5.6%,
**closures +16.0%** (0.143 s → 0.166 s; the layout-randomised run above has −1.7% with 7.6% to 8.9%
spread, so this is one layout of a layout-sensitive 0.14 s script), coroutines −5.2%, format −3.3%,
gc −8.0%, math −7.1%, objects −10.4%, strings −11.4%, tables −6.6%, sqlite −5.6%, DOOM −3.2%.

### Compile time

Interleaved, 5 rounds each, quiet box (`ctime.py`), median wall of `hcc --backend=own -O1 -c`
(two runs, before and after the review fixes): DOOM (all files) +1.6% then +1.5%; SQLite
amalgamation +6.6% then +4.7% (the second run's fastest samples: 4.676 s against 4.952 s,
+5.9%; the first run's were −0.3%). So a few percent on SQLite, about 1.5% on DOOM. The
`codegen/block-order` phase on the SQLite amalgamation is 0.077 s of about 4.6 s (1.7%); the
rest is the assembler padding the longer branches. `own_big_bench`'s compile table (separate
runs) has lua 0.349 s vs 0.356 s, sqlite 4.958 s vs 5.085 s, doom 0.401 s vs 0.413 s for M30
vs M29, which is the same size as the noise.

## M31 results (after)

M31 moves the part of each function at `-O1` that cannot return (blocks ending in
`unreachable` or a call of a `noreturn` function, which M30 already puts last) to
`.text.unlikely`, and emits nothing after a call of a `noreturn` function. Method,
candidates and references are in [docs/BACKEND_PROFILE_M31.md](BACKEND_PROFILE_M31.md);
design in [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M31 as built. `-O0` assembly is
byte-identical to M30 (`4386947`, gate "O0 identity"). Compiler: the build of `eb030ad`; the last
commit that changes `src/` is `aa7cd93` (a review fix that emits the same code for these
programs, see below), on whose build the gates ran. Base: the build of
`4386947`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs, 11 December 2026 (Europe/London).

### Code size (bytes)

`.text` is the executable's whole `.text` output section, which holds both parts (the GNU
linker gathers the `.text.unlikely` input sections at its start); the cold part is the sum
of the objects' `.text.unlikely`; hot = `.text` − cold.

| Program | M30 `.text` | M31 `.text` | Change | M31 cold part | M31 hot code vs M30 `.text` |
|---|---:|---:|---:|---:|---:|
| lua | 262,553 | 262,073 | −0.18% | 6,152 | −2.53% |
| sqlite | 1,792,062 | 1,791,022 | −0.06% | 5,498 | −0.36% |
| doom | 316,430 | 316,494 | +0.02% | 406 | −0.11% |
| qjs | 1,539,726 | 1,537,150 | −0.17% | 7,447 | −0.65% |
| zlib | 77,118 | 77,118 | 0.00% | 0 | 0.00% |
| awk | 114,236 | 114,236 | 0.00% | 289 | −0.25% |

M30's growth (+0.6% to +6.3% against M29) is not won back: splitting moves cold code, it
does not shrink it. The `cold` candidate (also blocks estimated rare) shrinks the hot code
4% to 25% at the same or slightly larger total size and was not faster (profile, Candidates).

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M30 | `Ir` M31 | Change | Taken M30 | Taken M31 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 19327.2M | 19277.6M | -0.257% | 1441.9M | 1437.9M | -0.277% |
| lua/closures | 1540.8M | 1540.8M | +0.000% | 75.3M | 75.3M | +0.000% |
| lua/coroutines | 990.3M | 990.3M | -0.000% | 46.1M | 46.1M | -0.000% |
| lua/format | 1366.3M | 1363.9M | -0.177% | 25.1M | 24.9M | -0.809% |
| lua/gc | 3430.5M | 3430.6M | +0.003% | 125.4M | 125.4M | +0.006% |
| lua/math | 15968.8M | 16021.9M | +0.332% | 1193.6M | 1198.2M | +0.385% |
| lua/objects | 3708.3M | 3660.3M | -1.294% | 186.6M | 182.6M | -2.144% |
| lua/strings | 760.7M | 761.2M | +0.076% | 33.8M | 33.8M | +0.109% |
| lua/tables | 40189.5M | 40176.7M | -0.032% | 1652.8M | 1652.7M | -0.004% |
| sqlite | 4381.4M | 4381.4M | +0.000% | 249.7M | 249.7M | +0.000% |
| qjs | 7364.2M | 7364.0M | -0.002% | 297.7M | 297.7M | +0.000% |
| awk | 4444.4M | 4444.4M | +0.000% | 158.2M | 158.2M | +0.000% |
| zlib | 5614.6M | 5614.6M | +0.000% | 291.5M | 291.5M | +0.000% |
| doom | 28712.6M | 28712.6M | +0.000% | 1707.7M | 1707.7M | +0.000% |

The only workloads that move are Lua scripts (−1.29% `Ir` on `objects.lua`, +0.33% on
`math.lua`): where a block's cold arm used to follow it, the block now ends in a jump to the
cold part and a jump back to the loop, and the M20 jump threading in the peephole pass sees
different neighbours. Everything else is unchanged to within 0.01%.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median; noise is
the range sampling alone would give (`lsum.py`).

| Workload | M30 | spread | M31 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 0.955 | 2.5% | 0.950 | 2.4% | −0.6% |
| lua/closures | 0.122 | 1.7% | 0.122 | 0.7% | −0.2% |
| lua/coroutines | 0.089 | 3.5% | 0.089 | 3.4% | +0.4% |
| lua/format | 0.097 | 1.5% | 0.096 | 1.9% | −0.8% |
| lua/gc | 0.226 | 4.9% | 0.221 | 2.5% | −2.4% |
| lua/math | 0.944 | 1.1% | 0.944 | 1.2% | −0.1% |
| lua/objects | 0.206 | 4.8% | 0.209 | 4.9% | +1.3% |
| lua/strings | 0.054 | 3.6% | 0.054 | 4.5% | −0.6% |
| lua/tables | 1.791 | 9.4% | 1.758 | 6.7% | −1.8% |
| sqlite | 0.304 | 3.1% | 0.305 | 3.4% | +0.2% |
| qjs | 0.626 | 0.7% | 0.625 | 0.4% | −0.2% |
| awk | 0.368 | 2.7% | 0.362 | 1.5% | −1.7% |
| zlib | 0.947 | 1.9% | 0.943 | 2.3% | −0.4% |
| doom | 1.770 | 1.7% | 1.770 | 2.1% | 0.0% |

Geomean −0.44%. Every change is within the layout spread; `lua/gc` (−2.4%) and `awk`
(−1.7%) are just beyond their sampling noise, `lua/objects` (+1.3%, with 1.3% fewer
instructions) is within its 4.8% spread. M31 is neutral in speed.

### Compile time

`ctime.py`, own `-O1`, M30 and M31 interleaved, 5 rounds, no stalls: DOOM 2.543 s → 2.555 s
(+0.5%), SQLite amalgamation 4.915 s → 4.716 s (−4.0%; its samples span 4.58 s to 5.07 s, so
both are noise). M31 adds no analysis: the cold part is a suffix of M30's order.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The build of `eb030ad` against M30's, run one after the other in one session:

| Workload | M30 own `-O1` (s) | M31 own `-O1` (s) | Change (median) | Change (fastest) | M31 vs llvm `-O2` |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 0.964 | 0.960 | −0.4% | −0.8% | 1.23× |
| lua/closures.lua | 0.137 | 0.136 | −0.7% | +7.2% | 1.10× |
| lua/coroutines.lua | 0.087 | 0.087 | +0.4% | +1.0% | 1.27× |
| lua/format.lua | 0.094 | 0.097 | +3.3% | +1.4% | 1.13× |
| lua/gc.lua | 0.225 | 0.222 | −1.2% | +0.2% | 1.15× |
| lua/math.lua | 0.956 | 0.952 | −0.4% | −0.3% | 1.20× |
| lua/objects.lua | 0.207 | 0.212 | +2.4% | +2.9% | 1.31× |
| lua/strings.lua | 0.052 | 0.053 | +1.1% | +1.0% | 1.04× |
| lua/tables.lua | 1.727 | 1.734 | +0.4% | 0.0% | 1.33× |
| sqlite | 0.305 | 0.291 | −4.6% | −0.2% | 1.26× |
| doom/freedoom2/demo1 | 1.767 | 1.761 | −0.3% | −0.5% | 1.12× |

Geomean of own `-O1` time M31/M30: 0.0% by medians, +1.1% by the fastest samples; own `-O1` /
llvm `-O2` geomean 1.20× (M30) → 1.19× (M31). A single layout, so these are within the
layout noise the randomised run above measures. Compile wall in the same run: Lua 0.348 s,
SQLite 4.758 s, DOOM 0.423 s at own `-O1` (llvm `-O2`: 0.993 s, 18.86 s, 0.911 s).

### Review fix and code identity

CodeRabbit's review found that a module placing a writable global in `.text.unlikely` would
have that section created with the code's `"ax"` flags first; `aa7cd93` turns splitting off
for such a module. The `-O1` assembly of Lua (33 files), SQLite (2), QuickJS (8), awk (9),
zlib (12) and DOOM (82) is byte-identical between `eb030ad` and `aa7cd93` (`.file` lines
aside), so every measurement above holds for `aa7cd93`, the final compiler.

### Gates

All 16 gates pass on the build of `aa7cd93` (`backend-notes/m31/gates-final2/SUMMARY.txt`): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M30 (`4386947`), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, all agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M32 results (after)

M32 folds more address arithmetic into x86-64 memory operands at `-O1`: an index scale a×b
(16, 24, 12, ...) takes one `lea` instead of `imul`, and an address used only by the load
right after it (directly or through one constant offset) is not computed at all, with a
spilled, symbol or GOT base loaded into `%r10` and a narrow or split-scale index in `%r11`.
Method, candidates and references are in [docs/BACKEND_PROFILE_M32.md](BACKEND_PROFILE_M32.md);
design in [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M32 as built. `-O0` assembly is
byte-identical to M31 (`311a7a5`, gate "O0 identity"). Compiler: the build of `e9f9fda`;
the last commit that changes `src/` is `9c4cb58`, which emits the same code for these programs (see Code identity). Base: the build of
`311a7a5`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs, 12 December 2026 (Europe/London).

### Code size (bytes)

| Program | M31 `.text` | M32 `.text` | Change |
|---|---:|---:|---:|
| lua | 262,073 | 261,689 | −0.15% |
| sqlite | 1,791,022 | 1,788,974 | −0.11% |
| doom | 316,494 | 315,918 | −0.18% |
| qjs | 1,537,150 | 1,535,854 | −0.08% |
| zlib | 77,118 | 76,862 | −0.33% |
| awk | 114,236 | 114,044 | −0.17% |

The cold parts (`.text.unlikely`) are unchanged in size.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M31 | `Ir` M32 | Change | Taken M31 | Taken M32 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 19.302G | 19.119G | -0.95% | 1439.9M | 1437.9M | -0.14% |
| lua/closures | 1.541G | 1.531G | -0.65% | 75.3M | 75.3M | +0.00% |
| lua/coroutines | 1.000G | 0.994G | -0.60% | 46.9M | 46.7M | -0.43% |
| lua/format | 1.364G | 1.363G | -0.07% | 24.9M | 24.9M | +0.00% |
| lua/gc | 3.432G | 3.415G | -0.50% | 125.6M | 125.4M | -0.16% |
| lua/math | 16.026G | 15.693G | -2.08% | 1198.5M | 1194.2M | -0.36% |
| lua/objects | 3.654G | 3.653G | -0.03% | 182.1M | 182.6M | +0.27% |
| lua/strings | 0.762G | 0.761G | -0.13% | 34.0M | 33.9M | -0.29% |
| lua/tables | 40.202G | 40.178G | -0.06% | 1653.9M | 1653.1M | -0.05% |
| sqlite | 4.381G | 4.356G | -0.57% | 249.7M | 249.7M | +0.00% |
| qjs | 7.364G | 7.334G | -0.41% | 297.7M | 297.7M | +0.00% |
| awk | 4.444G | 4.424G | -0.45% | 158.2M | 158.2M | +0.00% |
| zlib | 5.615G | 5.385G | -4.10% | 291.5M | 291.5M | +0.00% |
| doom | 28.713G | 28.685G | -0.10% | 1707.7M | 1707.6M | -0.01% |

Every workload executes fewer instructions; zlib's `longest_match` (the load of
`prev[cur_match & wmask]` through a spilled `prev` base) gives −4.1%, Lua's `math.lua` −2.1%. Taken branches are
unchanged to within 0.5%.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M31 | spread | M32 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 0.987 | 2.5% | 0.968 | 1.9% | −1.9% |
| lua/closures | 0.137 | 7.0% | 0.135 | 3.0% | −1.8% |
| lua/coroutines | 0.092 | 4.3% | 0.093 | 4.7% | +1.1% |
| lua/format | 0.101 | 7.6% | 0.099 | 2.4% | −1.7% |
| lua/gc | 0.230 | 7.0% | 0.228 | 1.6% | −1.0% |
| lua/math | 0.972 | 2.5% | 0.966 | 2.3% | −0.6% |
| lua/objects | 0.214 | 5.7% | 0.212 | 5.4% | −0.8% |
| lua/strings | 0.056 | 3.4% | 0.057 | 3.2% | +1.7% |
| lua/tables | 1.821 | 5.7% | 1.836 | 6.4% | +0.8% |
| sqlite | 0.307 | 4.0% | 0.308 | 4.5% | +0.4% |
| qjs | 0.639 | 2.1% | 0.632 | 1.5% | −1.0% |
| awk | 0.369 | 6.7% | 0.371 | 3.2% | +0.5% |
| zlib | 0.974 | 4.1% | 0.896 | 3.5% | −8.0% |
| doom | 1.853 | 3.5% | 1.842 | 2.5% | −0.6% |

Geomean −0.95%. zlib −8.0% is well beyond its spread (3.5% to 4.1%); every other change is
within its layout spread. The 5-layout screen (median of 5) agreed: geomean −0.96%, zlib −9.5%.

### Compile time

`ctime.py`, own `-O1`, M31 and M32 interleaved, 5 rounds, no stalls: DOOM 2.808 s → 2.737 s
(−2.5%), SQLite amalgamation 5.236 s → 5.114 s (−2.3%); both within the sample range, so
noise. M32 looks at most two instructions ahead per address, so it adds no analysis.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The build of `e9f9fda` against M31's, run one after the other in one session (M32 first):

| Workload | M31 own `-O1` (s) | M32 own `-O1` (s) | Change (median) | Change (fastest of 5) | M32 vs llvm `-O2` |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.058 | 0.994 | −6.1% | −4.5% | 1.24× |
| lua/closures.lua | 0.155 | 0.148 | −4.7% | −10.4% | 1.12× |
| lua/coroutines.lua | 0.090 | 0.093 | +3.8% | +4.6% | 1.24× |
| lua/format.lua | 0.098 | 0.127 | +30.3% | +4.2% | 1.41× |
| lua/gc.lua | 0.241 | 0.236 | −2.1% | −3.9% | 1.08× |
| lua/math.lua | 1.024 | 0.993 | −3.1% | −1.2% | 1.19× |
| lua/objects.lua | 0.218 | 0.229 | +4.7% | +0.8% | 1.22× |
| lua/strings.lua | 0.056 | 0.057 | +2.1% | +5.3% | 1.04× |
| lua/tables.lua | 1.870 | 1.776 | −5.0% | −2.2% | 1.28× |
| sqlite/own_big_bench_sqlite.sql | 0.322 | 0.312 | −3.1% | −3.7% | 1.34× |
| doom/freedoom2/demo1 | 1.872 | 1.885 | +0.7% | +0.9% | 1.13× |

Geomean of own `-O1` time M32/M31: +1.2% by medians, −1.0% by the fastest samples; own `-O1` /
llvm `-O2` geomean 1.19× (M31) → 1.20× (M32) by medians. This is a single layout, and the
median geomean is pulled up by one outlier, `lua/format.lua` +30.3% (+4.2% by its fastest
sample; −1.7% in the layout-randomised run above). The layout-randomised run is the speed
result; this table records the ratio to llvm `-O2`. Compile wall in the same run: Lua 0.343 s,
SQLite 2.854 s, DOOM 0.434 s at own `-O1`.

### Code identity

Two commits change `src/` after the measured build. `f6504d9` only merges a nested `if` that
`clippy` flagged (gate 16 failed on `67655c6` for that alone). `9c4cb58`, from review, declines
the fold through a constant offset when the offset, or the offset plus 16 (the furthest piece a
load reads), does not fit a signed 32-bit displacement. The `-O1` assembly of Lua (33 files),
SQLite (2), QuickJS (8), awk (9), zlib (12) and DOOM (82) is byte-identical between the builds
of `e9f9fda`, `f6504d9` and `9c4cb58` (`.file` lines aside), so every measurement above holds
for `9c4cb58`, the final compiler. (A load of an odd-sized integer such as `i24` at an offset
within a few bytes of 2^31 is still refused with "an address offset that does not fit in 32
bits" by the M12 folding path; M31 does the same, so it is not a regression.)

### Gates

All 16 gates pass on the build of `9c4cb58` (`backend-notes/m32/gates-final3/SUMMARY.txt`): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M31 (`311a7a5`: 714 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, all agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons). An earlier run on `67655c6` failed only the CI-form gate (a `clippy` collapsible `if`, fixed in `f6504d9`); the gates were re-run in full after that and after the review fix `9c4cb58`.

## M33 results (after)

M33 folds an address used only by the next store into that store, stores the two halves of a
two-register call result (QuickJS's `JSValue`) straight to their frame slot and reads them
back without a `%rcx` address, and folds a constant offset that the allocator put in the
register its base dies in into each of its uses, all at `-O1`. Method, candidates and
references are in [docs/BACKEND_PROFILE_M33.md](BACKEND_PROFILE_M33.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M33 as built. `-O0` assembly is byte-identical to
M32 (`f17c875`, gate "O0 identity"). Compiler: the build of `8969965`, the last commit that
changes `src/`. Base: the build of `f17c875`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs,
12 December 2026 (Europe/London).

### Code size (bytes)

| Program | M32 `.text` | M33 `.text` | Change |
|---|---:|---:|---:|
| lua | 261,689 | 261,017 | −0.26% |
| sqlite | 1,788,974 | 1,786,638 | −0.13% |
| doom | 315,918 | 315,214 | −0.22% |
| qjs | 1,535,854 | 1,457,518 | −5.10% |
| zlib | 76,862 | 76,766 | −0.12% |
| awk | 114,044 | 113,948 | −0.08% |

Every program is smaller; the cold parts (`.text.unlikely`) change by at most 2 bytes.

### Instructions and taken branches (callgrind, whole process)

| Workload | `Ir` M32 | `Ir` M33 | Change | Taken M32 | Taken M33 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 19.143G | 19.061G | −0.43% | 1439.9M | 1437.3M | −0.18% |
| lua/closures | 1.531G | 1.525G | −0.39% | 75.3M | 75.3M | +0.00% |
| lua/coroutines | 0.979G | 0.992G | +1.33% | 45.5M | 46.8M | +2.86% |
| lua/format | 1.363G | 1.361G | −0.15% | 24.9M | 24.9M | +0.00% |
| lua/gc | 3.415G | 3.399G | −0.47% | 125.5M | 125.5M | +0.00% |
| lua/math | 15.682G | 15.728G | +0.29% | 1193.3M | 1198.2M | +0.41% |
| lua/objects | 3.653G | 3.637G | −0.44% | 182.6M | 182.2M | −0.22% |
| lua/strings | 0.760G | 0.758G | −0.26% | 33.8M | 33.8M | +0.00% |
| lua/tables | 40.169G | 39.580G | -1.47% | 1653.2M | 1651.8M | −0.08% |
| sqlite | 4.356G | 4.348G | −0.18% | 249.7M | 249.7M | +0.00% |
| qjs | 7.334G | 7.069G | -3.61% | 297.7M | 297.7M | +0.00% |
| awk | 4.424G | 4.424G | +0.00% | 158.2M | 158.2M | +0.00% |
| zlib | 5.385G | 5.385G | +0.00% | 291.5M | 291.5M | +0.00% |
| doom | 28.685G | 28.685G | +0.00% | 1707.6M | 1707.6M | +0.00% |

The `Ir` column is callgrind total for the whole process (taken-branch run, as in the M31 and M32 tables). The per-program profile runs, which count program code only, give QuickJS -4.09%, Lua −0.88% in total, SQLite −0.16%, awk −0.01%, zlib and DOOM unchanged (cgcmp.py). The two Lua scripts that rise in the total column, `lua/coroutines` (+1.33%, with 2.86% more taken branches) and `lua/math` (+0.29%), fall in program code (−0.29% and −0.09%). A separate re-run of `coroutines.lua` on the same two binaries counted +0.59% in total, so that column varies between runs; the cause was not traced to a function, so treat these two rises as unexplained run-to-run variation, not as a measured regression or gain. The wall-time table below shows no change beyond layout spread for either script.
### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M32 | spread | M33 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 0.984 | 2.9% | 0.988 | 1.5% | +0.4% |
| lua/closures | 0.165 | 9.9% | 0.164 | 5.4% | −0.5% |
| lua/coroutines | 0.096 | 4.4% | 0.097 | 5.8% | +1.1% |
| lua/format | 0.103 | 5.2% | 0.103 | 3.4% | +0.6% |
| lua/gc | 0.230 | 3.1% | 0.235 | 3.6% | +2.2% |
| lua/math | 0.978 | 1.8% | 0.985 | 2.6% | +0.7% |
| lua/objects | 0.224 | 5.4% | 0.220 | 5.4% | −1.7% |
| lua/strings | 0.058 | 4.2% | 0.056 | 5.3% | −1.9% |
| lua/tables | 1.861 | 5.5% | 1.847 | 5.9% | −0.7% |
| sqlite | 0.306 | 3.5% | 0.302 | 4.0% | −1.3% |
| qjs | 0.635 | 1.3% | 0.637 | 2.1% | +0.4% |
| awk | 0.368 | 4.0% | 0.369 | 1.6% | +0.3% |
| zlib | 0.886 | 2.8% | 0.880 | 2.3% | −0.8% |
| doom | 1.781 | 2.0% | 1.783 | 2.5% | +0.1% |

Geomean −0.08%. No change is beyond both builds' layout spread: every change is within it, so wall time is neutral.

### Compile time

`ctime.py`, own `-O1`, M32 and M33 interleaved, 5 rounds (stalls: none): DOOM 2.686 s → 2.683 s (−0.1%),
SQLite amalgamation 4.983 s → 4.889 s (−1.9%). The new checks look at the next one or two instructions, or
at one offset's own uses, so they add no measurable analysis.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M33 build against M32's, run one after the other in one session (M33 first):

| Workload | M32 own -O1 (s) | M33 own -O1 (s) | Change (median) | Change (fastest of 5) | M33 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 0.956 | 0.967 | +1.1% | +0.3% | 1.22× |
| lua/closures.lua | 0.145 | 0.136 | -6.2% | +2.7% | 0.92× |
| lua/coroutines.lua | 0.090 | 0.089 | -0.6% | -1.0% | 1.27× |
| lua/format.lua | 0.097 | 0.097 | -0.2% | -0.0% | 1.11× |
| lua/gc.lua | 0.227 | 0.231 | +1.9% | +2.6% | 1.16× |
| lua/math.lua | 0.989 | 0.958 | -3.1% | -4.4% | 1.15× |
| lua/objects.lua | 0.207 | 0.203 | -1.9% | -1.7% | 1.24× |
| lua/strings.lua | 0.055 | 0.054 | -1.7% | -0.9% | 1.03× |
| lua/tables.lua | 1.772 | 1.820 | +2.8% | -0.7% | 1.36× |
| sqlite/own_big_bench_sqlite.sql | 0.334 | 0.310 | -7.1% | -5.2% | 1.32× |
| doom/freedoom2/demo1 | 1.895 | 1.820 | -4.0% | -3.2% | 1.13× |

Geomean of own `-O1` time M33/M32: −1.8% by medians, −1.1% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.19× (M32) → 1.17× (M33) by medians. This is a single layout; the
layout-randomised run above is the speed result.

### Gates

All 16 gates pass on the build of `8969965` (`backend-notes/m33/gates-i1/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M32 (`f17c875`: 716 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M34 results (after)

M34 folds a constant offset used in later blocks into those blocks' loads and stores at
`-O1`: a new BIR pass gives each later use block its own copy of the address, which
same-block folding absorbs, when the block runs no more often than the address and the base
does not become live into a loop that does not read it. Method, candidates and
references are in [docs/BACKEND_PROFILE_M34.md](BACKEND_PROFILE_M34.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M34 as built. `-O0` assembly is byte-identical to
M33 (`d9d39cd`, gate "O0 identity"). Compiler: the build of `90cabb2`, the last commit that
changes `src/`. Base: the build of `d9d39cd`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs,
12 December 2026 (Europe/London).

### Code size (bytes)

| Program | M33 `.text` | M34 `.text` | Change |
|---|---:|---:|---:|
| lua | 261,017 | 259,330 | −0.65% |
| sqlite | 1,786,638 | 1,765,038 | −1.21% |
| doom | 315,214 | 312,430 | −0.88% |
| qjs | 1,457,518 | 1,422,094 | −2.43% |
| zlib | 76,766 | 76,286 | −0.63% |
| awk | 113,948 | 113,596 | −0.31% |

Every program is smaller; the cold parts (`.text.unlikely`) change by at most 155 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M33 | `Ir` M34 | Change | Taken M33 | Taken M34 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.685G | 17.636G | −0.28% | 1439.9M | 1437.9M | −0.14% |
| lua/closures | 1.179G | 1.178G | −0.13% | 75.3M | 75.3M | +0.00% |
| lua/coroutines | 0.918G | 0.910G | −0.88% | 46.1M | 45.5M | −1.30% |
| lua/format | 0.477G | 0.468G | −1.95% | 24.9M | 24.9M | −0.02% |
| lua/gc | 2.227G | 2.200G | −1.20% | 125.4M | 125.3M | −0.11% |
| lua/math | 15.312G | 15.270G | −0.28% | 1198.2M | 1193.6M | −0.38% |
| lua/objects | 3.259G | 3.193G | −2.04% | 182.6M | 186.0M | +1.85% |
| lua/strings | 0.650G | 0.642G | −1.21% | 33.8M | 33.8M | −0.02% |
| lua/tables | 39.405G | 39.367G | −0.10% | 1651.7M | 2187.6M | +32.45% |
| sqlite | 4.270G | 4.202G | −1.58% | 249.7M | 250.9M | +0.45% |
| qjs | 6.212G | 6.141G | −1.14% | 297.7M | 298.1M | +0.11% |
| awk | 2.566G | 2.509G | −2.24% | 158.2M | 158.2M | +0.00% |
| zlib | 5.336G | 5.326G | −0.20% | 291.5M | 291.5M | +0.00% |
| doom | 28.649G | 28.597G | −0.18% | 1707.6M | 1707.5M | −0.01% |

Lua's per-script deltas include address-dependent behaviour (string hashing seeded by
addresses), as in M32 and M33. `Ir` counts the program's own code only; taken branches are
conditional branches taken plus unconditional and indirect jumps.

One taken-branch increase is real: `lua/tables` takes 32% more branches (1652M → 2188M)
although `Ir` falls. All of it is in `lua_geti` and `lua_seti`. There the hot "slot is
not nil" test now jumps (`jne`) to the block that copies the value, where M33 fell through to it,
because the phi copy for the cold path sits in its own small block between the test and the cold path.
The hot path is shorter and wall time is within the layout spread
(`lua/tables` +0.2% against spreads of 7% and 10%), so this is recorded as an M35 candidate (place
a phi-copy block that serves a cold edge out of line) and not fixed here.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M33 | spread | M34 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 0.926 | 0.5% | 0.926 | 1.3% | −0.1% |
| lua/closures | 0.114 | 2.7% | 0.113 | 3.3% | −1.2% |
| lua/coroutines | 0.090 | 3.1% | 0.089 | 3.2% | −0.7% |
| lua/format | 0.097 | 3.0% | 0.096 | 1.6% | −0.9% |
| lua/gc | 0.220 | 2.9% | 0.218 | 2.1% | −0.9% |
| lua/math | 0.936 | 2.9% | 0.926 | 2.9% | −1.1% |
| lua/objects | 0.208 | 5.4% | 0.207 | 11.3% | −0.7% |
| lua/strings | 0.054 | 3.6% | 0.054 | 3.2% | +0.4% |
| lua/tables | 1.798 | 7.2% | 1.801 | 9.5% | +0.2% |
| sqlite | 0.300 | 3.4% | 0.299 | 3.3% | −0.5% |
| qjs | 0.628 | 0.4% | 0.626 | 0.7% | −0.3% |
| awk | 0.365 | 2.1% | 0.363 | 2.1% | −0.5% |
| zlib | 0.872 | 2.1% | 0.876 | 1.8% | +0.4% |
| doom | 1.774 | 2.3% | 1.770 | 2.3% | −0.3% |

Geomean −0.45%. No change is beyond both builds' layout spread: every change is within it, so wall time is neutral.

### Compile time

`ctime.py`, own `-O1`, M33 and M34 interleaved, 5 rounds (stalls: none): DOOM 2.646 s → 2.676 s (+1.1%),
SQLite amalgamation 5.004 s → 4.953 s (−1.0%). The new pass walks each candidate base's live range once (bounded),
so it adds no measurable analysis.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M34 build against M33's, run one after the other in one session (M34 first):

| Workload | M33 own -O1 (s) | M34 own -O1 (s) | Change (median) | Change (fastest of 5) | M34 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 0.974 | 0.971 | −0.4% | −2.8% | 1.23× |
| lua/closures.lua | 0.188 | 0.158 | −15.5% | +6.2% | 1.10× |
| lua/coroutines.lua | 0.090 | 0.093 | +3.9% | +3.0% | 1.33× |
| lua/format.lua | 0.101 | 0.097 | −4.1% | −4.3% | 1.08× |
| lua/gc.lua | 0.226 | 0.224 | −1.1% | −0.5% | 1.16× |
| lua/math.lua | 0.957 | 0.960 | +0.2% | +1.2% | 1.09× |
| lua/objects.lua | 0.206 | 0.208 | +0.7% | +0.0% | 1.28× |
| lua/strings.lua | 0.053 | 0.054 | +1.4% | +1.9% | 1.07× |
| lua/tables.lua | 1.760 | 1.890 | +7.4% | +6.6% | 1.40× |
| sqlite/own_big_bench_sqlite.sql | 0.312 | 0.306 | −1.9% | +1.4% | 1.28× |
| doom/freedoom2/demo1 | 1.784 | 1.844 | +3.3% | +1.8% | 1.16× |

Geomean of own `-O1` time M34/M33: −0.7% by medians, +1.3% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.20× (M33) → 1.19× (M34) by medians. This is a single layout; the
layout-randomised run above is the speed result (here `lua/closures` reads −15.5% by median and +6.2% by fastest sample, so single-layout rows of a few percent are noise).

### Gates

All 16 gates pass on the build of `90cabb2` (`backend-notes/m34/gates-final/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M33 (`d9d39cd`: 717 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M35 results (after)

M35 makes two changes at `-O1`. (1) An address `base + c` used in a later block
is copied next to its uses there, where same-block folding absorbs it, now also into a hotter
block when every loop that holds that block but not the address reads the base (M34's "no idle
loop crossed" rule is gone). (2) The register moves of a conditional edge that the static estimate
rates below 0.1 (never a loop's back edge) are emitted after the function's blocks, so the
likely successor follows its branch. The register-allocator candidate (evicting a value around
a loop that does not use it) was measured and dropped. Method, candidates and
references are in [docs/BACKEND_PROFILE_M35.md](BACKEND_PROFILE_M35.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M35 as built. `-O0` assembly is byte-identical to
M34 (`879e11d`, gate "O0 identity"). Compiler: the build of `466c97c`, the last commit that
changes `src/`. Base: the build of `879e11d`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs,
13 December 2026 (Europe/London).

### Code size (bytes)

| Program | M34 `.text` | M35 `.text` | Change |
|---|---:|---:|---:|
| lua | 259,330 | 257,378 | −0.75% |
| sqlite | 1,765,038 | 1,734,190 | −1.75% |
| doom | 312,430 | 309,038 | −1.09% |
| qjs | 1,422,094 | 1,401,614 | −1.44% |
| zlib | 76,286 | 74,206 | −2.73% |
| awk | 113,596 | 112,764 | −0.73% |

Every program is smaller; the cold parts (`.text.unlikely`) change by at most 104 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M34 | `Ir` M35 | Change | Taken M34 | Taken M35 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.636G | 17.587G | −0.28% | 1439.9M | 1439.3M | −0.04% |
| lua/closures | 1.178G | 1.166G | −0.97% | 75.3M | 75.3M | +0.00% |
| lua/coroutines | 0.910G | 0.907G | −0.31% | 46.1M | 46.1M | +0.00% |
| lua/format | 0.468G | 0.469G | +0.16% | 24.9M | 24.9M | −0.01% |
| lua/gc | 2.200G | 2.185G | −0.67% | 125.4M | 125.3M | −0.01% |
| lua/math | 15.270G | 15.275G | +0.04% | 1197.3M | 1198.2M | +0.08% |
| lua/objects | 3.193G | 3.165G | −0.85% | 183.8M | 183.1M | −0.37% |
| lua/strings | 0.642G | 0.626G | −2.51% | 33.8M | 35.0M | +3.46% |
| lua/tables | 39.367G | 39.331G | −0.09% | 2188.5M | 1651.0M | −24.56% |
| sqlite | 4.202G | 4.134G | −1.63% | 250.9M | 255.7M | +1.92% |
| qjs | 6.141G | 5.964G | −2.89% | 298.1M | 298.3M | +0.07% |
| awk | 2.509G | 2.494G | −0.59% | 158.2M | 155.0M | −2.05% |
| zlib | 5.326G | 5.240G | −1.60% | 291.5M | 291.5M | −0.00% |
| doom | 28.597G | 28.592G | −0.02% | 1707.5M | 1707.5M | +0.00% |

Lua's per-script deltas include address-dependent behaviour (string hashing seeded by
addresses), as in M32 and M34. `Ir` counts the program's own code only; taken branches are
conditional branches taken plus unconditional and indirect jumps.

The taken-branch increase that M34 recorded is gone: `lua/tables` took 32% more branches in
M34 than in M33 (1652M → 2188M), all in `lua_geti` and `lua_seti`, because the phi copy for
the cold path sat between two hot blocks. With the moves of that edge emitted out of line the hot
path falls through again: 2189M (M34) → 1651M (M35), −24.6%; M33 had 1652M.

Taken branches against M34 on every measured workload: `lua/benchmarks` −0.0%, `lua/closures` +0.0%, `lua/coroutines` +0.0%, `lua/format` −0.0%, `lua/gc` −0.0%, `lua/math` +0.1%, `lua/objects` −0.4%, `lua/strings` +3.5%, `lua/tables` −24.6%, `sqlite` +1.9%, `qjs` +0.1%, `awk` −2.1%, `zlib` −0.0%, `doom` +0.0%. More than 3% more in lua/strings +3.5%. The first build reviewed in this PR
(`c1b298f`) moved the moves of every less likely edge out of line, including edges the opcode
heuristic rates only 0.16 likely; where such an edge is in fact common, its moves cost two taken jumps
instead of one, and SQLite took 6.0% more branches than M34 (`vdbeSorterCompareInt`,
`sqlite3BtreeTableMoveto`), `lua/benchmarks` 7.2% and `lua/objects` 5.8% more. Since `466c97c` an
edge goes out of line only below probability 0.1 and never on a loop's back edge; with `Ir` unchanged,
that removed the increase (details in [docs/BACKEND_PROFILE_M35.md](BACKEND_PROFILE_M35.md), "Review follow-up").

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M34 | spread | M35 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 0.935 | 2.0% | 0.935 | 1.1% | −0.1% |
| lua/closures | 0.140 | 8.5% | 0.140 | 2.9% | −0.6% |
| lua/coroutines | 0.090 | 5.3% | 0.090 | 3.1% | +0.2% |
| lua/format | 0.097 | 1.8% | 0.097 | 2.3% | +0.3% |
| lua/gc | 0.219 | 2.3% | 0.219 | 1.8% | −0.0% |
| lua/math | 0.937 | 3.6% | 0.939 | 3.0% | +0.2% |
| lua/objects | 0.205 | 9.7% | 0.205 | 6.5% | +0.2% |
| lua/strings | 0.054 | 4.2% | 0.054 | 6.7% | −0.2% |
| lua/tables | 1.793 | 8.3% | 1.753 | 4.5% | −2.2% |
| sqlite | 0.293 | 2.4% | 0.287 | 3.4% | −2.0% |
| qjs | 0.619 | 0.7% | 0.603 | 0.9% | −2.5% |
| awk | 0.362 | 1.5% | 0.361 | 3.4% | −0.4% |
| zlib | 0.875 | 2.5% | 0.882 | 2.2% | +0.8% |
| doom | 1.764 | 2.8% | 1.763 | 1.6% | −0.1% |

Geomean −0.45%. Changes beyond both builds' layout spread: qjs −2.5%; every other change is within its layout spread.

### Compile time

`ctime.py`, own `-O1`, M34 and M35 interleaved, 5 rounds (stalls: none): DOOM 2.543 s → 2.484 s (−2.3%),
SQLite amalgamation 4.540 s → 4.524 s (−0.4%). The new pass walks each candidate base's live range once (bounded),
so it adds no measurable analysis.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M35 build against M34's, run one after the other in one session (M35 first):

| Workload | M34 own -O1 (s) | M35 own -O1 (s) | Change (median) | Change (fastest of 5) | M35 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 0.935 | 0.927 | −1.0% | −1.3% | 1.20× |
| lua/closures.lua | 0.159 | 0.116 | −26.9% | −27.6% | 1.02× |
| lua/coroutines.lua | 0.089 | 0.089 | −0.3% | −1.2% | 1.26× |
| lua/format.lua | 0.096 | 0.095 | −1.4% | −1.4% | 1.10× |
| lua/gc.lua | 0.223 | 0.219 | −1.9% | −3.8% | 1.16× |
| lua/math.lua | 0.996 | 0.932 | −6.4% | −0.4% | 1.17× |
| lua/objects.lua | 0.203 | 0.210 | +3.1% | −1.8% | 1.32× |
| lua/strings.lua | 0.053 | 0.053 | +0.2% | +0.1% | 1.08× |
| lua/tables.lua | 1.842 | 1.813 | −1.5% | −2.1% | 1.35× |
| sqlite/own_big_bench_sqlite.sql | 0.298 | 0.286 | −4.0% | −2.7% | 1.28× |
| doom/freedoom2/demo1 | 1.780 | 1.788 | +0.4% | −0.5% | 1.13× |

Geomean of own `-O1` time M35/M34: −4.0% by medians, −4.2% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.20× (M34) → 1.18× (M35) by medians. This is a single layout; the
layout-randomised run above is the speed result. Single-layout rows can move far more than the code does: `lua/closures` reads −26.9% here but −0.6% across the seven layouts, with `Ir` −0.97%, and it alone pulls this geomean down by about 2.8 points.

### Gates

All 16 gates pass on the build of `466c97c` (`backend-notes/m35/gates-final2/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M34 (`879e11d`: 718 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M36 results (after)

M36 makes `__builtin_expect` count. The front end now writes the hint as `branch_weights`
metadata (9 to 1, the GCC manual's 90% default) on the branch it controls, and at `-O1` the own
back end keeps those weights through its passes and adds them to the Dempster–Shafer combination of
its static branch heuristics (M30), which decides block order and, below probability 0.1, out-of-line
edge moves (M35). Lua and QuickJS mark their likely and unlikely branches this way; SQLite, zlib, awk
and DOOM do not, so their code changes little. The Ball and Larus store and guard heuristics were
measured and not added. Method, candidates and references are in
[docs/BACKEND_PROFILE_M36.md](BACKEND_PROFILE_M36.md); design in [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md),
M36 as built. `-O0` assembly is byte-identical to M35 (`31cfe31`, gate "O0 identity"). Compiler: the
build of `2d3a17c`, the last commit that changes `src/`. Base: the build of `31cfe31`. Clang 19.1.7,
GNU Binutils 2.44, 8 CPUs, 13 December 2026 (Europe/London).

### Code size (bytes)

| Program | M35 `.text` | M36 `.text` | Change |
|---|---:|---:|---:|
| lua | 257,378 | 258,146 | +0.30% |
| sqlite | 1,734,190 | 1,734,190 | +0.00% |
| doom | 309,038 | 309,038 | +0.00% |
| qjs | 1,401,614 | 1,402,382 | +0.05% |
| zlib | 74,206 | 74,206 | +0.00% |
| awk | 112,764 | 112,764 | +0.00% |

The cold parts (`.text.unlikely`) change by at most 15 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M35 | `Ir` M36 | Change | Taken M35 | Taken M36 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.587G | 17.396G | −1.08% | 1439.3M | 1163.6M | −19.16% |
| lua/closures | 1.166G | 1.158G | −0.76% | 75.3M | 60.0M | −20.43% |
| lua/coroutines | 0.907G | 0.895G | −1.31% | 46.1M | 36.0M | −21.93% |
| lua/format | 0.469G | 0.465G | −0.68% | 24.9M | 22.9M | −8.07% |
| lua/gc | 2.185G | 2.188G | +0.13% | 125.3M | 115.7M | −7.73% |
| lua/math | 15.275G | 14.928G | −2.28% | 1198.2M | 1075.6M | −10.23% |
| lua/objects | 3.165G | 3.162G | −0.12% | 183.1M | 162.4M | −11.32% |
| lua/strings | 0.626G | 0.625G | −0.17% | 35.0M | 34.0M | −3.04% |
| lua/tables | 39.331G | 39.387G | +0.14% | 1651.0M | 1611.1M | −2.41% |
| sqlite | 4.134G | 4.134G | +0.00% | 255.7M | 255.7M | +0.00% |
| qjs | 5.964G | 5.957G | −0.12% | 298.3M | 285.5M | −4.28% |
| awk | 2.494G | 2.494G | +0.00% | 155.0M | 155.0M | +0.00% |
| zlib | 5.240G | 5.240G | +0.00% | 291.5M | 291.5M | +0.00% |
| doom | 28.592G | 28.592G | +0.00% | 1707.5M | 1707.5M | +0.00% |

Lua's per-script deltas include address-dependent behaviour (string hashing seeded by
addresses), as in M32 to M35. `Ir` counts the program's own code only; taken branches are
conditional branches taken plus unconditional and indirect jumps.

Taken branches against M35 on every measured workload: `lua/benchmarks` −19.2%, `lua/closures` −20.4%, `lua/coroutines` −21.9%, `lua/format` −8.1%, `lua/gc` −7.7%, `lua/math` −10.2%, `lua/objects` −11.3%, `lua/strings` −3.0%, `lua/tables` −2.4%, `sqlite` +0.0%, `qjs` −4.3%, `awk` +0.0%, `zlib` +0.0%, `doom` +0.0%. No workload takes more than 3% more branches.
M35's `lua/strings` increase (+3.5% against M34, from one register move on a common edge of `match`) is
undone: `lua/strings` −3.0%.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M35 | spread | M36 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.165 | 1.6% | 1.153 | 2.3% | −1.0% |
| lua/closures | 0.152 | 2.0% | 0.148 | 5.4% | −3.2% |
| lua/coroutines | 0.118 | 3.1% | 0.116 | 4.3% | −1.5% |
| lua/format | 0.120 | 1.9% | 0.119 | 1.5% | −0.5% |
| lua/gc | 0.272 | 1.6% | 0.266 | 3.0% | −2.3% |
| lua/math | 1.168 | 3.2% | 1.152 | 2.1% | −1.4% |
| lua/objects | 0.255 | 7.5% | 0.244 | 4.4% | −4.2% |
| lua/strings | 0.066 | 4.5% | 0.066 | 4.5% | −0.1% |
| lua/tables | 2.189 | 5.0% | 2.172 | 2.8% | −0.8% |
| sqlite | 0.350 | 3.3% | 0.349 | 2.6% | −0.4% |
| qjs | 0.791 | 0.5% | 0.791 | 0.8% | +0.0% |
| awk | 0.446 | 2.5% | 0.446 | 3.0% | −0.0% |
| zlib | 1.099 | 2.1% | 1.099 | 2.3% | −0.0% |
| doom | 2.204 | 1.3% | 2.203 | 1.0% | −0.0% |

Geomean −1.09%. No change is beyond both builds' layout spread: every change is within it.

### Compile time

`ctime.py`, own `-O1`, M35 and M36 interleaved, 5 rounds (stalls: none): DOOM 3.160 s → 3.106 s (−1.7%),
SQLite amalgamation 5.818 s → 5.705 s (−1.9%). Reading the weights and one more term per branch add no measurable work.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M36 build against M35's, run one after the other in one session (M36 first):

| Workload | M35 own -O1 (s) | M36 own -O1 (s) | Change (median) | Change (fastest of 5) | M36 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.203 | 1.164 | −3.2% | −3.4% | 1.22× |
| lua/closures.lua | 0.158 | 0.185 | +17.0% | +2.7% | 1.12× |
| lua/coroutines.lua | 0.120 | 0.115 | −4.4% | −5.3% | 1.32× |
| lua/format.lua | 0.122 | 0.118 | −3.1% | −1.6% | 1.11× |
| lua/gc.lua | 0.281 | 0.269 | −4.3% | −3.8% | 1.05× |
| lua/math.lua | 1.201 | 1.159 | −3.5% | −2.5% | 1.25× |
| lua/objects.lua | 0.255 | 0.238 | −6.4% | −4.7% | 1.18× |
| lua/strings.lua | 0.067 | 0.065 | −2.8% | −2.2% | 1.10× |
| lua/tables.lua | 2.327 | 2.173 | −6.6% | −6.0% | 1.31× |
| sqlite/own_big_bench_sqlite.sql | 0.353 | 0.355 | +0.6% | +0.7% | 1.30× |
| doom/freedoom2/demo1 | 2.275 | 2.268 | −0.3% | +0.4% | 1.15× |

Geomean of own `-O1` time M36/M35: −1.7% by medians, −2.4% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.20× (M35) → 1.19× (M36) by medians. This is a single layout; the
layout-randomised run above is the speed result. Single-layout rows can move far more than the code does: `lua/closures` reads +17.0% by medians but +2.7% by the fastest samples and −3.2% across the seven layouts (`Ir` −0.76%). The seven-layout geomean of −1.09% is made of changes that each lie inside their layout spread, so it shows no loss and a probable small gain, not a proven speed-up; the measured effect is the drop in taken branches. `.text` grows by 0.30% in Lua and 0.05% in QuickJS (the two programs whose code the hints change) and is unchanged in the other four.

### Gates

All 16 gates pass on the build of `2d3a17c` (`backend-notes/m36/gates-final/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M35 (`31cfe31`: 719 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M37 results (after)

M37 chooses phi registers by edge frequency. After linear scan, coalescing now tries a phi's copy pairs
hottest first, using the block layout's branch estimate (static heuristics, M36's `branch_weights`),
never moves a value a copy pair has joined except together with its whole group, and moves a group
whole into a partner's register when nothing clashes. The most frequent incoming edge of a phi therefore
gets no register move when the values allow it; Lua's `match` edge `p == ms->p_end` is a plain `je`
again. The Ball and Larus guard heuristic, dropped in M36, is added to the branch estimate (see below).
Method, candidates and references are in [docs/BACKEND_PROFILE_M37.md](BACKEND_PROFILE_M37.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M37 as built. `-O0` assembly is byte-identical to M36
(`221975d`, gate "O0 identity"). Compiler: the build of `451d645`, the last commit that changes `src/`.
Base: the build of `221975d`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs, 14 December 2026 (Europe/London).

### Code size (bytes)

| Program | M36 `.text` | M37 `.text` | Change |
|---|---:|---:|---:|
| lua | 258,146 | 257,570 | −0.22% |
| sqlite | 1,734,190 | 1,730,382 | −0.22% |
| doom | 309,038 | 308,942 | −0.03% |
| qjs | 1,402,382 | 1,399,566 | −0.20% |
| zlib | 74,206 | 73,948 | −0.35% |
| awk | 112,764 | 112,348 | −0.37% |

The cold parts (`.text.unlikely`) change by at most 44 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M36 | `Ir` M37 | Change | Taken M36 | Taken M37 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.396G | 17.214G | −1.05% | 1163.6M | 1161.9M | −0.14% |
| lua/closures | 1.158G | 1.148G | −0.80% | 60.0M | 60.0M | −0.00% |
| lua/coroutines | 0.895G | 0.880G | −1.62% | 36.0M | 35.6M | −1.11% |
| lua/format | 0.465G | 0.461G | −1.04% | 22.9M | 22.3M | −2.66% |
| lua/gc | 2.188G | 2.152G | −1.66% | 115.7M | 113.6M | −1.75% |
| lua/math | 14.928G | 14.718G | −1.40% | 1075.6M | 1071.8M | −0.35% |
| lua/objects | 3.162G | 3.109G | −1.66% | 162.4M | 162.0M | −0.22% |
| lua/strings | 0.625G | 0.617G | −1.26% | 34.0M | 31.6M | −6.84% |
| lua/tables | 39.387G | 39.294G | −0.23% | 1611.1M | 1611.5M | +0.02% |
| sqlite | 4.134G | 4.084G | −1.21% | 255.7M | 251.3M | −1.71% |
| qjs | 5.957G | 5.950G | −0.12% | 285.5M | 278.2M | −2.57% |
| awk | 2.494G | 2.490G | −0.16% | 155.0M | 154.6M | −0.27% |
| zlib | 5.240G | 5.228G | −0.24% | 291.5M | 290.0M | −0.50% |
| doom | 28.592G | 28.592G | −0.00% | 1707.5M | 1705.8M | −0.10% |

Lua's per-script deltas include address-dependent behaviour (string hashing seeded by
addresses), as in M32 to M36. `Ir` counts the program's own code only; taken branches are
conditional branches taken plus unconditional and indirect jumps.

Taken branches against M36 on every measured workload: `lua/benchmarks` −0.1%, `lua/closures` −0.0%, `lua/coroutines` −1.1%, `lua/format` −2.7%, `lua/gc` −1.7%, `lua/math` −0.4%, `lua/objects` −0.2%, `lua/strings` −6.8%, `lua/tables` +0.0%, `sqlite` −1.7%, `qjs` −2.6%, `awk` −0.3%, `zlib` −0.5%, `doom` −0.1%. No workload takes more than 3% more branches.
Lua per script: `lua/benchmarks` −0.1%, `lua/closures` −0.0%, `lua/coroutines` −1.1%, `lua/format` −2.7%, `lua/gc` −1.7%, `lua/math` −0.4%, `lua/objects` −0.2%, `lua/strings` −6.8%, `lua/tables` +0.0%.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M36 | spread | M37 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.165 | 1.3% | 1.164 | 1.4% | −0.1% |
| lua/closures | 0.165 | 4.9% | 0.167 | 5.0% | +1.3% |
| lua/coroutines | 0.116 | 4.9% | 0.116 | 3.2% | +0.4% |
| lua/format | 0.120 | 1.9% | 0.119 | 1.7% | −1.4% |
| lua/gc | 0.276 | 3.0% | 0.273 | 3.6% | −1.1% |
| lua/math | 1.154 | 3.0% | 1.143 | 1.0% | −0.9% |
| lua/objects | 0.244 | 5.9% | 0.246 | 2.4% | +0.7% |
| lua/strings | 0.067 | 3.9% | 0.065 | 6.6% | −3.1% |
| lua/tables | 2.175 | 2.1% | 2.167 | 5.3% | −0.4% |
| sqlite | 0.351 | 2.5% | 0.350 | 1.3% | −0.5% |
| qjs | 0.794 | 1.0% | 0.797 | 0.7% | +0.3% |
| awk | 0.453 | 2.5% | 0.449 | 2.8% | −0.9% |
| zlib | 1.104 | 1.8% | 1.107 | 1.4% | +0.3% |
| doom | 2.215 | 1.4% | 2.224 | 3.9% | +0.4% |

Geomean −0.32%. No change is beyond both builds' layout spread: every change is within it.

**Guard heuristic.** The guard heuristic (kept) lowers wall time by 0.33% (geomean, 7 layouts, median of 9) against the same build without it. That gain is within layout spread: no workload moved by more than its layout spread, so it is a small expected gain, not a measured win beyond noise. It costs no `Ir` and none on SQLite (details in [docs/BACKEND_PROFILE_M37.md](BACKEND_PROFILE_M37.md)).

### Compile time

`ctime.py`, own `-O1`, M36 and M37 interleaved, 5 rounds (stalls: none): DOOM 3.022 s → 3.072 s (+1.7%),
SQLite amalgamation 5.898 s → 5.794 s (−1.8%). The medians of 5 rounds differ by less than the round-to-round spread (about 3%), so they show no measurable change; the instruction count of the compiler itself is the sharper measure. It rises a little: coalescing weighs every copy pair and the register allocator builds the function's branch estimate (shared with the block layout, which needs it anyway). A first version (f8223ef) built it twice, scanned every value to find a group's members, and compiled sqlite3.c in 33.79 G instructions against M36's 32.70 G (callgrind, +3.3%); `451d645` shares the estimate and its frequencies, keeps group members per root and needs 33.00 G (+0.9%). Both give byte-identical assembly.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M37 build against M36's, run one after the other in one session (M37 first):

| Workload | M36 own -O1 (s) | M37 own -O1 (s) | Change (median) | Change (fastest of 5) | M37 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.211 | 1.212 | +0.1% | −2.2% | 1.26× |
| lua/closures.lua | 0.201 | 0.172 | −14.3% | −12.2% | 1.04× |
| lua/coroutines.lua | 0.115 | 0.119 | +2.9% | +2.2% | 1.38× |
| lua/format.lua | 0.118 | 0.118 | −0.5% | +0.1% | 1.11× |
| lua/gc.lua | 0.269 | 0.270 | +0.4% | −0.5% | 1.13× |
| lua/math.lua | 1.164 | 1.147 | −1.5% | −1.5% | 1.22× |
| lua/objects.lua | 0.243 | 0.238 | −2.2% | −0.3% | 1.14× |
| lua/strings.lua | 0.066 | 0.067 | +1.5% | −1.6% | 1.12× |
| lua/tables.lua | 2.154 | 2.168 | +0.7% | −1.1% | 1.28× |
| sqlite/own_big_bench_sqlite.sql | 0.367 | 0.349 | −4.9% | −3.2% | 1.27× |
| doom/freedoom2/demo1 | 2.289 | 2.254 | −1.5% | −1.6% | 1.14× |

Geomean of own `-O1` time M37/M36: −1.9% by medians, −2.1% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.20× (M36) → 1.19× (M37) by medians. This is a single layout; the
layout-randomised run above is the speed result. The M36 run's lua/closures time (0.201 s, 14% above the M37 build's) is noise: the layout-randomised run has it within spread.

### Figures carried over from f8223ef

The instruction, taken-branch, code-size, wall-time and own_big_bench figures above were measured on the build of `f8223ef`, the commit before the compile-time fix `451d645` (shared estimate, group members per root). The fix changes no generated code: own `-O1` assembly from the two builds is byte-identical for all 146 translation units of the six benchmark programs (the QuickJS `repl.s` differs only in its `.file` line, which holds the build directory), for sqlite3.c as one unit, and for 1,752 test programs (`tests/*.c`, `tests/backend`, the GCC torture suite; 362 more are rejected by both). Each figure therefore stands for `451d645`; only compile time and the gates were measured again on it. (own_big_bench ran while one 30-second build was running on the machine, which adds noise to that single-layout figure.)

### Gates

All 16 gates pass on the build of `451d645` (`backend-notes/m37/gates-final/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M36 (`221975d`: 720 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons).

## M38 results (after)

M38 chooses each phi's register over all of its incoming edges together. Coalescing takes each phi
as one unit with all its incoming values and their edge frequencies (the block layout's branch
estimate), scores every candidate register by the frequency of the copies it would remove, and moves
the phi's group and its incoming groups whole into the best one, which may be a register none of them
had. M28's pass that empties callee-saved registers now moves values a copy joined only together.
Method, candidates and references are in [docs/BACKEND_PROFILE_M38.md](BACKEND_PROFILE_M38.md); design in
[docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M38 as built. `-O0` assembly is byte-identical to M37
(`c6fcc57`, gate "O0 identity"). Compiler: the build of `218a1bb`, the last commit that changes `src/`.
Base: the build of M37's last `src/` commit `451d645` (the source of `c6fcc57`). Clang 19.1.7, GNU Binutils 2.44, 8 CPUs, 14 December 2026 (Europe/London).

### Code size (bytes)

| Program | M37 `.text` | M38 `.text` | Change |
|---|---:|---:|---:|
| lua | 257,570 | 257,282 | −0.11% |
| sqlite | 1,730,382 | 1,729,838 | −0.03% |
| doom | 308,942 | 309,166 | +0.07% |
| qjs | 1,399,566 | 1,399,806 | +0.02% |
| zlib | 73,948 | 73,628 | −0.43% |
| awk | 112,348 | 112,396 | +0.04% |

The cold parts (`.text.unlikely`) change by at most 40 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M37 | `Ir` M38 | Change | Taken M37 | Taken M38 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.214G | 17.156G | −0.34% | 1161.9M | 1160.3M | −0.14% |
| lua/closures | 1.148G | 1.147G | −0.13% | 60.0M | 60.0M | −0.00% |
| lua/coroutines | 0.880G | 0.887G | +0.77% | 35.6M | 35.2M | −1.12% |
| lua/format | 0.461G | 0.459G | −0.29% | 22.3M | 22.3M | +0.00% |
| lua/gc | 2.152G | 2.169G | +0.80% | 113.6M | 113.6M | −0.07% |
| lua/math | 14.718G | 14.764G | +0.31% | 1071.8M | 1072.1M | +0.03% |
| lua/objects | 3.109G | 3.120G | +0.35% | 162.0M | 160.5M | −0.93% |
| lua/strings | 0.617G | 0.618G | +0.24% | 31.6M | 31.6M | −0.01% |
| lua/tables | 39.294G | 38.663G | −1.61% | 1611.5M | 1613.0M | +0.10% |
| sqlite | 4.084G | 4.041G | −1.04% | 251.3M | 248.6M | −1.06% |
| qjs | 5.950G | 5.949G | −0.00% | 278.2M | 278.1M | −0.01% |
| awk | 2.490G | 2.493G | +0.12% | 154.6M | 154.6M | +0.00% |
| zlib | 5.228G | 5.223G | −0.08% | 290.0M | 291.5M | +0.51% |
| doom | 28.592G | 28.585G | −0.03% | 1705.8M | 1705.8M | −0.00% |

Lua's per-script deltas include address-dependent behaviour (string hashing seeded by
addresses), as in M32 to M37. `Ir` counts the program's own code only; taken branches are
conditional branches taken plus unconditional and indirect jumps.

Taken branches against M37 on every measured workload: `lua/benchmarks` −0.1%, `lua/closures` −0.0%, `lua/coroutines` −1.1%, `lua/format` +0.0%, `lua/gc` −0.1%, `lua/math` +0.0%, `lua/objects` −0.9%, `lua/strings` −0.0%, `lua/tables` +0.1%, `sqlite` −1.1%, `qjs` −0.0%, `awk` +0.0%, `zlib` +0.5%, `doom` −0.0%. No workload takes more than 3% more branches.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M37 | spread | M38 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.172 | 1.7% | 1.169 | 2.1% | −0.3% |
| lua/closures | 0.183 | 11.3% | 0.171 | 9.6% | −7.0% |
| lua/coroutines | 0.118 | 3.9% | 0.119 | 4.4% | +1.0% |
| lua/format | 0.126 | 4.5% | 0.123 | 2.3% | −2.1% |
| lua/gc | 0.280 | 7.9% | 0.277 | 1.7% | −1.3% |
| lua/math | 1.151 | 2.7% | 1.153 | 2.0% | +0.2% |
| lua/objects | 0.247 | 3.2% | 0.244 | 2.9% | −1.5% |
| lua/strings | 0.064 | 7.7% | 0.065 | 6.0% | +1.4% |
| lua/tables | 2.175 | 5.4% | 2.147 | 9.3% | −1.3% |
| sqlite | 0.355 | 3.5% | 0.340 | 2.7% | −4.2% |
| qjs | 0.799 | 0.9% | 0.801 | 0.7% | +0.3% |
| awk | 0.451 | 1.9% | 0.449 | 3.7% | −0.3% |
| zlib | 1.107 | 1.5% | 1.105 | 1.1% | −0.2% |
| doom | 2.231 | 3.0% | 2.230 | 0.9% | −0.1% |

Geomean −1.08%. Changes beyond both builds' layout spread: sqlite −4.2%; every other change is within its layout spread.

### Compile time

`ctime.py`, own `-O1`, M37 and M38 interleaved, 5 rounds (stalls: none): DOOM 3.216 s → 3.216 s (+0.0%),
SQLite amalgamation 6.365 s → 6.130 s (−3.7%). Medians of 5 rounds this close are within the round-to-round spread (about 3%); the instruction count of the compiler itself is the sharper measure: compiling sqlite3.c (own `-O1`, `-S`) takes 33.004 G → 33.155 G (+0.46%) under callgrind. The extra work is scoring a phi's candidate registers.

**Review follow-up (`cef4602`).** The last review comment asked for the list of accepted group roots in phi scoring to become a set, so membership is not a linear scan. `cef4602` keeps them in a `FastSet`, which is only tested for membership and inserted into, never iterated, so the order of the work is unchanged. The own `-O0` and `-O1` assembly of `cef4602` is byte-identical to `218a1bb` on 721 files (all test programs and harness programs, Lua, SQLite and DOOM, by `ident20.py`) and on the 29 files of QuickJS, zlib and awk, so every runtime, size and taken-branch figure above, measured on `218a1bb`, stands. Only compile time was measured again: compiling sqlite3.c (own `-O1`, `-S`) takes 33.188 G instructions under callgrind, against 33.151 G for `218a1bb` and 33.004 G for M37 (+0.56% against M37, +0.11% against `218a1bb`; the count varies by about 0.01% between runs of one binary). Timed medians of 5 interleaved rounds against `218a1bb`: DOOM 3.168 s → 3.202 s (+1.1%), SQLite 5.973 s → 5.992 s (+0.3%), within the round-to-round spread. All 16 gates pass on `cef4602`.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

The M38 build against M37's, run one after the other in one session (M38 first), with no other work on the machine:

| Workload | M37 own -O1 (s) | M38 own -O1 (s) | Change (median) | Change (fastest of 5) | M38 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.192 | 1.235 | +3.7% | +0.3% | 1.29× |
| lua/closures.lua | 0.198 | 0.201 | +1.5% | −2.7% | 1.07× |
| lua/coroutines.lua | 0.117 | 0.114 | −3.0% | −2.4% | 1.35× |
| lua/format.lua | 0.118 | 0.122 | +3.0% | +2.8% | 1.15× |
| lua/gc.lua | 0.265 | 0.282 | +6.5% | +6.0% | 1.16× |
| lua/math.lua | 1.150 | 1.169 | +1.7% | +1.4% | 1.26× |
| lua/objects.lua | 0.261 | 0.245 | −6.3% | +2.9% | 1.11× |
| lua/strings.lua | 0.065 | 0.066 | +2.6% | +3.1% | 1.10× |
| lua/tables.lua | 2.148 | 2.134 | −0.7% | −0.6% | 1.27× |
| sqlite/own_big_bench_sqlite.sql | 0.372 | 0.344 | −7.6% | −4.9% | 1.26× |
| doom/freedoom2/demo1 | 2.254 | 2.317 | +2.8% | +2.0% | 1.17× |

Geomean of own `-O1` time M38/M37: +0.3% by medians, +0.7% by the fastest samples;
own `-O1` / llvm `-O2` geomean 1.18× (M37) → 1.19× (M38) by medians. This is a single layout; the
layout-randomised run above is the speed result.

### Gates

All 16 gates pass on the build of `218a1bb` (`backend-notes/m38/gates-cr/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness own O0 / LLVM / own O1, torture O0/O1, Csmith CI O0/O1, abi_fuzz (1000), constfold_fuzz, Lua, SQLite, DOOM at own O1, `-O0` identity with M37 (`c6fcc57`: 721 files identical, 0 differ, 43 rejected by both), and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, 909 agree, 0 candidate failures; 91 seeds crash the reference compiler and are not comparisons). The gates ran on the final commit.

## M39 results (after)

M39 selects three-operand multiplies, splits small non-escaping aggregates into scalars before `mem2reg`, and reuses loads and stored values that no store, call or fence can have changed. Method, candidates, the two wall-time investigations and references are in [docs/BACKEND_PROFILE_M39.md](BACKEND_PROFILE_M39.md); design in [docs/BACKEND_DESIGN.md](BACKEND_DESIGN.md), M39 as built. `-O0` assembly is byte-identical to M38 (`d875340`, gate "O0 identity", 722 files). Compiler: the build of `09bd005`, the last commit that changes `src/`. Base: the build of `d875340`. Clang 19.1.7, GNU Binutils 2.44, 8 CPUs, 15 December 2026 (Europe/London).

### Code size (bytes)

| Program | M38 `.text` | M39 `.text` | Change |
|---|---:|---:|---:|
| lua | 257,282 | 255,033 | −0.87% |
| sqlite | 1,729,838 | 1,698,862 | −1.79% |
| doom | 309,166 | 298,030 | −3.60% |
| qjs | 1,399,806 | 1,332,430 | −4.81% |
| zlib | 73,628 | 71,452 | −2.96% |
| awk | 112,396 | 109,612 | −2.48% |

The cold parts (`.text.unlikely`) change by at most 174 bytes.

### Instructions and taken branches (callgrind, program code only)

| Workload | `Ir` M38 | `Ir` M39 | Change | Taken M38 | Taken M39 | Change |
|---|---:|---:|---:|---:|---:|---:|
| lua/benchmarks | 17.133G | 17.001G | -0.77% | 1160.9M | 1160.3M | -0.05% |
| lua/closures | 1.147G | 1.153G | +0.57% | 60.0M | 61.0M | +1.70% |
| lua/coroutines | 0.880G | 0.875G | -0.55% | 35.1M | 34.4M | -2.00% |
| lua/format | 0.459G | 0.457G | -0.53% | 22.5M | 22.1M | -1.65% |
| lua/gc | 2.146G | 2.115G | -1.46% | 113.6M | 113.7M | +0.04% |
| lua/math | 14.674G | 14.641G | -0.23% | 1070.6M | 1066.9M | -0.35% |
| lua/objects | 3.106G | 3.081G | -0.78% | 159.9M | 160.7M | +0.50% |
| lua/strings | 0.618G | 0.617G | -0.12% | 31.6M | 31.6M | +0.01% |
| lua/tables | 38.671G | 37.867G | -2.08% | 1611.9M | 1610.8M | -0.06% |
| sqlite | 4.041G | 4.020G | -0.52% | 248.6M | 249.0M | +0.15% |
| qjs | 5.949G | 5.735G | -3.61% | 278.1M | 276.0M | -0.75% |
| awk | 2.493G | 2.450G | -1.72% | 154.6M | 154.5M | -0.04% |
| zlib | 5.223G | 5.392G | +3.24% | 291.5M | 289.8M | -0.60% |
| doom | 28.585G | 27.076G | -5.28% | 1705.8M | 1707.3M | +0.09% |

`Ir` counts the program's own code only; taken branches are conditional branches taken plus unconditional and indirect jumps. Per function against M38: awk `lookup` −11.41%, DOOM `cmap_to_fb` −8.15%, Lua `luaD_precall` −5.82%, SQLite `moveToRoot` +0.00%, QuickJS `JS_ValueToAtom` +0.61%, zlib `longest_match` +5.05%, SQLite `sqlite3VdbeExec` +1.84%.

### Wall time (layout-randomised: 7 layouts per build, median of 9 interleaved runs each, pinned CPU 7, stall guard)

Median of the seven layout medians; spread is (slowest − fastest layout) / median.

| Workload | M38 | spread | M39 | spread | Change |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks | 1.163 | 1.7% | 1.169 | 2.4% | +0.5% |
| lua/closures | 0.160 | 3.6% | 0.165 | 10.9% | +3.0% |
| lua/coroutines | 0.117 | 1.4% | 0.108 | 5.1% | −7.7% |
| lua/format | 0.120 | 1.9% | 0.120 | 5.3% | +0.1% |
| lua/gc | 0.273 | 2.0% | 0.273 | 3.2% | −0.1% |
| lua/math | 1.153 | 3.7% | 1.148 | 2.7% | −0.4% |
| lua/objects | 0.245 | 5.6% | 0.248 | 6.7% | +1.4% |
| lua/strings | 0.065 | 7.7% | 0.064 | 3.7% | −1.4% |
| lua/tables | 2.156 | 8.7% | 2.158 | 8.0% | +0.1% |
| sqlite | 0.341 | 1.4% | 0.338 | 3.8% | −1.0% |
| qjs | 0.800 | 1.6% | 0.481 | 2.4% | −39.8% |
| awk | 0.454 | 1.4% | 0.452 | 5.4% | −0.4% |
| zlib | 1.103 | 1.2% | 1.106 | 2.4% | +0.3% |
| doom | 2.269 | 3.8% | 2.152 | 7.6% | −5.1% |


Geomean −4.35%. Changes beyond both builds' layout spread: QuickJS −39.8% (a store-forwarding stall, not skipped work: identical output, see the profile document); DOOM −5.1% (six layouts faster than every M38 layout, one overlapping). The first final build (`4a55546`) had QuickJS −27.8% and SQLite +5.4%; SQLite's was a store-forwarding stall that load elimination exposed, fixed by `09bd005`.

### Compile time

compiling sqlite3.c (own `-O1`, `-S`) takes 32.962 G instructions under callgrind (final build, `09bd005`) against M38's 33.188 G (−0.68%), inside the +1% budget (callgrind instruction count is the authoritative figure). Timed compile medians are noisy on this machine. `ctime.py`, own `-O1`, M38 and M39 interleaved: first build (`4a55546`-era, 5 rounds) DOOM 3.140 s → 3.149 s (+0.3%), SQLite 6.016 s → 6.073 s (+0.9%); final build, 5 rounds: DOOM 3.569 s → 3.379 s (−5.3%), SQLite 6.723 s → 6.953 s (+3.4%); a second 5-round run: DOOM 3.193 s → 3.288 s (+3.0%), SQLite 6.267 s → 6.528 s (+4.2%); 11 rounds, no stalls: DOOM 3.180 s → 3.243 s (+2.0%), SQLite 6.184 s → 6.261 s (+1.2%). The medians scatter by about ±3% from run to run, so their sign is not reliable; the instruction count above is the sharp measure and shows the compiler doing less work. Honest summary: compile time is flat to slightly slower by wall clock (up to about +2% over 11 rounds), −0.68% by instructions; the budget is met by instruction count and not demonstrated by the timed medians.

### `own_big_bench` (one layout, median and fastest of 5 interleaved runs)

| Workload | M38 own -O1 (s) | M39 own -O1 (s) | Change (median) | Change (fastest of 5) | M39 vs llvm -O2 |
|---|---:|---:|---:|---:|---:|
| lua/benchmarks.lua | 1.215 | 1.189 | −2.2% | +2.3% | 1.15× |
| lua/closures.lua | 0.207 | 0.203 | −2.1% | +0.4% | 0.96× |
| lua/coroutines.lua | 0.119 | 0.109 | −8.6% | −5.4% | 1.29× |
| lua/format.lua | 0.125 | 0.118 | −5.7% | −2.5% | 1.10× |
| lua/gc.lua | 0.285 | 0.277 | −2.7% | −1.2% | 1.14× |
| lua/math.lua | 1.217 | 1.209 | −0.6% | −0.1% | 1.25× |
| lua/objects.lua | 0.249 | 0.250 | +0.3% | −1.8% | 1.21× |
| lua/strings.lua | 0.066 | 0.064 | −2.7% | −2.0% | 1.07× |
| lua/tables.lua | 2.144 | 2.046 | −4.6% | −4.6% | 1.18× |
| sqlite/own_big_bench_sqlite.sql | 0.351 | 0.348 | −0.9% | −0.4% | 1.24× |
| doom/freedoom2/demo1 | 2.293 | 2.144 | −6.5% | −6.4% | 1.06× |

Geomean of own `-O1` time M39/M38: −3.3% by medians, −2.0% by the fastest samples; own `-O1` / llvm `-O2` geomean 1.21× (M38) → 1.15× (M39) by medians (QuickJS is not part of this benchmark). This is a single layout; the layout-randomised run above is the speed result.

### Gates

All 16 gates pass on the build of `09bd005` (`backend-notes/m39/gates/SUMMARY.txt`: 16 OK, 0 FAIL): CI form (`cargo fmt --check`, `clippy -D warnings`, debug `cargo test --lib`, `tools/check_docs.py`), cargo release tests with the scaling guard, harness at own `-O0`, LLVM and own `-O1`, GCC torture at `-O0` and `-O1`, Csmith CI at `-O0` and `-O1`, ABI fuzz (1000 seeds), constant-folding fuzz, Lua, SQLite and DOOM, `-O0` identity with M38 (722 files, 0 diffs) and the 1000-seed Csmith campaign at own `-O1` (909 valid comparisons, all agree; 0 candidate failures; 91 reference-compiler crashes).
