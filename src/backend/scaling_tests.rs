//! Compile time of one large function with the own back end at `-O1`
//! (M18): it must grow about in proportion to the function's size.
//!
//! Before M18, instruction selection rescanned the whole function for every
//! address computation and compare, and coalescing, slot sharing and the
//! interval queries each compared every value with every other, so a
//! function four times as large took 25 times as long (a 500-case
//! interpreter loop took 6.2 s; `luaV_execute` and `sqlite3VdbeExec` were
//! most of the compile time of Lua and SQLite). The function generated here
//! is the shape that exposed it: a `switch` in a loop whose cases each load
//! through pointers, compare and store.
//!
//! The test compiles the function's IR with 100 cases and with 400, takes
//! the best of three runs of each (noise only adds time) and fails when the
//! large one takes more than `MAX_RATIO` times as long as the small one.
//! Linear growth gives 4 (5 measured at 125 and 500 cases); the old code
//! gave 25. `tools/perf_guard.py` makes the same check in machine
//! instructions, which do not depend on the runner's load.

use std::time::Instant;

use super::opt::Passes;

const SMALL: usize = 100;
const LARGE: usize = 400;
const RUNS: usize = 3;
const MAX_RATIO: f64 = 12.0;

/// C source of a function with `cases` switch cases in an endless loop;
/// each case reads a struct member and an array element, compares, and
/// stores through one of two pointers. `tools/perf_guard.py` builds the
/// same function.
fn source(cases: usize) -> String {
    let mut c = String::from("struct S { long a[64]; int f[64]; struct S *next; };\n");
    c.push_str("long run(struct S *s, long *k, int op) {\n  long acc = 0;\n  for (;;) {\n    switch (op) {\n");
    for i in 0..cases {
        let j = i % 60;
        c.push_str(&format!(
            "    case {i}: {{ long x = s->a[{j}] + k[{}]; if (x > {i}) {{ s->f[{}] = (int)x; acc += x; }} else {{ s->next->a[{}] = acc ^ x; }} op = (int)(x & 1023); break; }}\n",
            (i * 7) % 64,
            (j + 3) % 64,
            (j + 1) % 64
        ));
    }
    c.push_str("    default: return acc;\n    }\n  }\n}\n");
    c
}

/// The best time in seconds to compile `cases` cases from IR to assembly.
fn best_seconds(cases: usize) -> f64 {
    let ir = crate::compile_to_ir(&source(cases), "scaling.c")
        .unwrap_or_else(|e| panic!("the front end rejected the source: {e:?}"));
    let mut best = f64::MAX;
    for _ in 0..RUNS {
        let start = Instant::now();
        let asm = super::compile_with(&ir, Passes::ALL).unwrap_or_else(|e| panic!("{e}"));
        best = best.min(start.elapsed().as_secs_f64());
        assert!(asm.contains("run:"), "the function was compiled");
    }
    best
}

#[test]
fn compile_time_of_a_large_function_is_not_quadratic() {
    let small = best_seconds(SMALL);
    let large = best_seconds(LARGE);
    let ratio = large / small;
    eprintln!("{SMALL} cases: {small:.3} s, {LARGE} cases: {large:.3} s, ratio {ratio:.1}");
    assert!(
        ratio < MAX_RATIO,
        "{LARGE} cases took {ratio:.1} times as long as {SMALL} ({large:.3} s against \
         {small:.3} s); linear growth gives about 4, the pre-M18 code gave 25"
    );
}
