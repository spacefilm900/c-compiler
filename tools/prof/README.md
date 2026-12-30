# tools/prof: profiling own -O1 against LLVM -O0/-O2, and timing the compile passes of hcc's own native back-end

Helper scripts for the callgrind profiles of hcc's own native back-end (M14, M17); no compiler code. They need valgrind (callgrind); the box has no hardware PMU, so perf cannot count cycles. valgrind was unpacked from the Debian .deb into /workspace/tools-prof (set VALGRIND_LIB accordingly in run_cg.py).

Run from a checkout that has `tests/external` (Lua, SQLite, DOOM, QuickJS, zlib, one-true-awk sources and the freedoom WAD) and `build/hcc`; `CC_UNDER_TEST` names the compiler to profile. `PROF_DIR` (default `/workspace/backend-notes/profile`) is where run_cg.py and the report scripts read and write `build/`, `cg/`, `awk_input.txt` and the timing files.

    python3 tools/prof/build_prog.py lua|sqlite|doom|qjs|zlib|awk OUTDIR   # own-O1, llvm-O0, llvm-O2, -no-pie, keeps .s (PROF_VARIANTS chooses; own-O0 and clang-O0 also available)
    python3 tools/prof/run_cg.py PROGRAM BUILD_DIR OUT_DIR                 # callgrind per workload and variant
    python3 tools/prof/remix.py PROGRAM                                    # recompute the JSON from existing callgrind files
    python3 tools/prof/cgmix.py annot CG EXE FUNC...                       # instructions executed per line (absolute paths)
    python3 tools/prof/report.py PROGRAM; python3 tools/prof/summary.py    # tables
    python3 tools/prof/loss_table.py NEW_DIR [OLD_DIR]                     # loss categories A-H, M, new against old
    python3 tools/prof/loss_table.py --candidates DIR                      # % of instructions the later speed steps could remove (script labels still use the pre-re-rank names: that M19 is now M20, M20 is M22, M21 is unchanged, M22 is M23)
    python3 tools/prof/costmodel.py                                        # fits ns per instruction class, predicts gains
    python3 tools/prof/time_small.py [repeat]                              # wall time of zlib / qjs / awk
    python3 tools/prof/compile_phases.py lua|sqlite [--runs N]             # pass-by-pass compile time of own -O1 (M17)
    python3 tools/prof/gen_awk_input.py OUT                                # the awk workload's input, if awk_input.txt is missing
    python3 -m unittest tools/prof/test_prof_tools.py                      # tests for the scripts above (also run in CI)

## The -O0 profile (M41)

Measurement only, for docs/BACKEND_PROFILE_M41.md: own -O0 against hcc's LLVM path at -O0 and Clang -O0. With P one of lua, sqlite, doom, qjs and W=/path/to/work:

    PROF_VARIANTS="own-O0 llvm-O0 clang-O0" python3 tools/prof/build_prog.py P W/build/P
    python3 tools/prof/ir_dyn.py build W/build/P EXE --libs="-lm -ldl"        # llvm-O0-dbg, clang-O0-dbg (IR lines via opt -passes=debugify)
    python3 tools/prof/run_cg.py P W/build/P W/cg/P --variants own-O0 llvm-O0 clang-O0 llvm-O0-dbg clang-O0-dbg
    python3 tools/prof/o0_profile.py random W/random --csmith-start 20802000 --csmith-count 1 --yarpgen-count 19 --min-cpu 0.05 --max-cpu 5
    python3 tools/prof/o0_profile.py cg-random W/random                        # callgrind + categories for the random programs
    python3 tools/prof/o0_profile.py time W/times.json --build W/build --random W/random --repeat 5 --cpu 7
    clang -O1 -o W/sfwd_bench tools/prof/sfwd_bench.c && taskset -c 7 W/sfwd_bench 5 > W/sfwd.json
    python3 tools/prof/o0_profile.py report --build W/build --cg W/cg --random W/random --times W/times.json --sfwd W/sfwd.json --json W/report.json
    python3 tools/prof/o0_patterns.py CG EXE                                   # categories of one profile (JSON)
    python3 tools/prof/ir_dyn.py count CG EXE DBG_LL_DIR                       # executed IR instructions by class (JSON)

M42 compares own -O0 before and after a change to the -O0 translation. In
a fresh working directory W, copy the "before" builds (and their
.patterns.json) to own-O0-base beside the new own-O0 builds. The profiling
commands skip results that already exist, so in a reused directory first
move the old own-O0 results aside, keeping the own-O0-base copies: the
random profiles (own-O0.cg, own-O0.patterns.json), the old timing JSON
(W/times-m42.json, or W/times.json from an M41 run), and the big-program
profiles in W/cg/P unless BEFORE_CG is a separate directory. Then time
into the new file, and profile the random programs:

    python3 tools/prof/o0_profile.py time W/times-m42.json --build W/build --random W/random --variants own-O0-base,own-O0,llvm-O0,clang-O0 --cpu 7
    python3 tools/prof/o0_profile.py cg-random W/random --variants own-O0-base,own-O0,llvm-O0,clang-O0

For each big program P
(lua, sqlite, doom, qjs) profile the new own-O0 builds and classify each
profile:

    python3 tools/prof/run_cg.py P W/build/P W/cg/P --variants own-O0
    python3 tools/prof/o0_patterns.py W/cg/P/WORKLOAD.own-O0.cg W/build/P/own-O0/EXE > W/cg/P/WORKLOAD.own-O0.patterns.json

(EXE is lua, sqlite3, doom or qjs; one call per workload profile).
BEFORE_CG is the profile directory of the "before" measurement (for M42,
M41's W/cg), kept outside W/cg so that the new profiles do not replace
it: it holds BEFORE_CG/P/WORKLOAD.own-O0.patterns.json and
BEFORE_CG/P/WORKLOAD.clang-O0.patterns.json for each big program, written
by "o0_profile.py report" or by o0_patterns.py as above. Its own-O0
profiles must come from the build copied to own-O0-base, and its clang-O0
profiles from the Clang build and workloads being timed; if either
differs, profile it again (run_cg.py and o0_patterns.py as above) into
BEFORE_CG. Then:

    python3 tools/prof/o0_compare.py --times W/times-m42.json --base-cg BEFORE_CG --new-cg W/cg --clang-cg BEFORE_CG --random W/random

which prints the before/after timing and instruction tables of
docs/BACKEND_PROFILE_M42.md.

o0_fe_bench.c times two front-end habits (unfolded constant arithmetic, zero-index GEPs) in whatever compiler builds it; its header has the commands. DOOM exits with status 255 after a timedemo, so run_cg.py reports it as failed; its callgrind files are complete and the tools above read them directly.

Workloads: zbench.c (zlib), qjs_work.js (QuickJS), awk_work.awk (one-true-awk over `awk_input.txt`); Lua, SQLite and DOOM reuse the repo's harness inputs.

`compile_phases.py` reads `hcc --backend=hcc -O1 -c --time-phases`, which prints a second line, `time-phases-backend: {...}`, with the back end's regions (`opt/*`, `regalloc/*`, `codegen/*`, `emit`, `assemble`) and the functions that cost most to compile (`src/backend/phase.rs`). Timing never changes the generated code.
