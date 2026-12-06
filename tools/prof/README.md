# tools/prof: profiling own -O1 against LLVM -O0/-O2, and timing the own back end's compile passes

Helper scripts for the callgrind profiles of the own back end (M14, M17); no compiler code. They need valgrind (callgrind); the box has no hardware PMU, so perf cannot count cycles. valgrind was unpacked from the Debian .deb into /workspace/tools-prof (set VALGRIND_LIB accordingly in run_cg.py).

Run from a checkout that has `tests/external` (Lua, SQLite, DOOM, QuickJS, zlib, one-true-awk sources and the freedoom WAD) and `build/hcc`; `CC_UNDER_TEST` names the compiler to profile. `PROF_DIR` (default `/workspace/backend-notes/profile`) is where run_cg.py and the report scripts read and write `build/`, `cg/`, `awk_input.txt` and the timing files.

    python3 tools/prof/build_prog.py lua|sqlite|doom|qjs|zlib|awk OUTDIR   # own-O1, llvm-O0, llvm-O2, -no-pie, keeps .s (PROF_VARIANTS limits the variants)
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
    python3 tools/prof/test_prof_tools.py                                  # tests for the scripts above

Workloads: zbench.c (zlib), qjs_work.js (QuickJS), awk_work.awk (one-true-awk over `awk_input.txt`); Lua, SQLite and DOOM reuse the repo's harness inputs.

`compile_phases.py` reads `hcc --backend=own -O1 -c --time-phases`, which prints a second line, `time-phases-backend: {...}`, with the back end's regions (`opt/*`, `regalloc/*`, `codegen/*`, `emit`, `assemble`) and the functions that cost most to compile (`src/backend/phase.rs`). Timing never changes the generated code.
