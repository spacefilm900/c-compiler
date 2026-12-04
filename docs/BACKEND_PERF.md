# Own back end, performance against LLVM (M9)

Milestone 9 of [BACKEND_DESIGN.md](BACKEND_DESIGN.md) asks for a true
comparison of the own back end with hcc's LLVM path, after Lua, SQLite
and DOOM have passed at `-O0` and `-O1`. This note records that
comparison. The correctness results are in [STATUS.md](../STATUS.md).

The figures are from one quiet-box run on 4 December 2026 (Europe/London,
08:07–08:28). Reproduce them with:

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
On this run they agreed to a few milliseconds, so the box was
compute-bound and quiet.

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

The compiler binary was `build/hcc` from `14265f9` (the M8 merge into
`own-backend`; `hcc --version` reports that commit). Later commits on
`backend-m9` only add the DOOM `--backend own` hook and this bench;
they do not change code generation. Clang was Debian 19.1.7. The machine
had 8 CPUs; the 1-minute load was 0.53 at the start and 1.55 at the end
(the campaign itself occupies one core, on top of the host process that
usually takes about 40% of a core). Nothing else heavy was running.

## Compile time and `.text` size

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

The own back end compiles quickly: SQLite takes about 3 seconds at
`-O0` or `-O1`, against about 23 seconds for Clang `-O2` (and for
Clang compiling hcc's IR at `-O2`). `.text` at own `-O1` is still
1.60× (Lua), 1.80× (SQLite) and 1.88× (DOOM) the llvm `-O0` size, and
2.33–2.63× the llvm `-O2` size.

## Run time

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

CPU seconds (median). They match the wall times, as expected on a quiet
box for these CPU-bound programs.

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

## Reading the numbers

own `-O1` is 1.45–2.44 times slower than the same hcc IR compiled by
Clang at `-O0`, and 2.0–5.2 times slower than that IR at `-O2`. The
heavier programs sit at the slow end of both ranges: `tables.lua` 2.12×
and 5.22×, the SQLite script 2.44× and 5.01×, the DOOM demo 2.23× and
3.95×, `benchmarks.lua` 1.88× and 5.05×. Shorter, less call-heavy Lua
workloads (`format`, `closures`, `strings`) are closer to llvm `-O0`
(about 1.5×).

Two other comparisons put that in context.

- Against its own spill-everything build, `-O1` is 4.4–8.6 times faster
  across all timed workloads (`format.lua` 4.35× at the low end, `math`
  8.6× at the high end). On the heavier programs the range is 4.6–8.6×
  (7.5× on `benchmarks`, 7.4× on `tables`, 8.6× on `math`, 6.6× on the
  DOOM demo, 4.6× on the SQLite script). own `-O0` is 6.3–16 times
  slower than llvm `-O0` across all workloads (`format.lua` 6.33× at the
  low end, `tables` 15.8× at the high end); the heavier programs are
  11–16× (15.8× on `tables`, 14.8× on DOOM, 14.1× on `benchmarks`,
  11.3× on SQLite). That matches spill-everything: every value goes to
  memory.
- Clang `-O2` on the C sources is essentially the same speed as Clang
  `-O2` on hcc's IR (sometimes a few percent slower). That says hcc's
  IR, once LLVM's optimiser at `-O2` has had a go, is not obviously
  weaker than Clang's. It does not isolate the own back end: own `-O1`
  also runs constfold, dce, mem2reg and register allocation, while
  llvm `-O0` is Clang `-O0` on the same IR.

Where the remaining time goes is only partly obvious. The larger gap
against llvm `-O0` is on table-heavy, database and game code, not on
`math.lua` (1.57×), so floating-point lowering is not the worst case.
A plausible contributor, already noted in M8, is the limited allocator:
only the five callee-saved registers are used, so a value live across
many calls competes for them, and there is no live-range splitting or
move coalescing. That is a hypothesis, not something this comparison
measures separately. llvm `-O2` then adds the rest of LLVM's optimiser
(inlining and so on), which this back end does not attempt. `.text`
being 1.6–1.9 times the llvm `-O0` size is consistent with that
allocator still spilling more than LLVM does, but it is not a proof.
