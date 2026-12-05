# tools/prof: profiling own -O1 against LLVM -O0/-O2

Helper scripts used for the M14 profile (no compiler code). They need valgrind (callgrind); the box has no hardware PMU, so perf cannot count cycles. valgrind was unpacked from the Debian .deb into /workspace/tools-prof (set VALGRIND_LIB accordingly in run_cg.py).

    python3 tools/prof/build_prog.py lua|sqlite|doom|qjs|zlib|awk OUTDIR   # own-O1, llvm-O0, llvm-O2, -no-pie, keeps .s
    python3 tools/prof/run_cg.py PROGRAM BUILD_DIR OUT_DIR                 # callgrind per workload and variant
    python3 tools/prof/cgmix.py annot CG EXE FUNC...                       # instructions executed per line
    python3 tools/prof/report.py PROGRAM; python3 tools/prof/summary.py    # tables
    python3 tools/prof/costmodel.py                                        # fits ns per instruction class, predicts gains

Workloads: zbench.c (zlib), qjs_work.js (QuickJS), awk_work.awk (one-true-awk); Lua, SQLite and DOOM reuse the repo's harness inputs.
