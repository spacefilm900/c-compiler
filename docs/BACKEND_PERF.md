# Own back end, performance against LLVM (M9 and M10)

Milestone 9 of [BACKEND_DESIGN.md](BACKEND_DESIGN.md) asks for a true
comparison of the own back end with hcc's LLVM path, after Lua, SQLite
and DOOM have passed at `-O0` and `-O1`. Milestone 10 keeps that
comparison and asks whether fuller register allocation at `-O1` narrows
the gap. The correctness results are in [STATUS.md](../STATUS.md).

Two quiet-box runs are recorded here, both on 4 December 2026
(Europe/London), with the same method, the same Clang (Debian 19.1.7),
and the same 8-CPU machine:

- **M9** (before): 08:07–08:28, compiler `14265f9` (the M8 merge; later
  `backend-m9` commits did not change code generation). 1-minute load
  0.53 at the start and 1.55 at the end.
- **M10** (after): 10:46–11:09, compiler `705d9a3`. 1-minute load 0.89
  at the start and 1.42 at the end. The 5- and 15-minute averages at
  the start were still 2.17 and 2.54 from the gates that had just
  finished, so absolute times on this run are a little higher even for
  llvm and Clang. The ratios (own `-O1` over llvm `-O0` and llvm `-O2`)
  are the fair comparison.

Reproduce the M10 figures with:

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
| own-O1 | `hcc --backend=own -O1 -c` (constfold, dce, mem2reg, linear-scan regalloc) |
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
On both runs they agreed to a few milliseconds, so the box was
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

## M10 results (after)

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

## Before and after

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
