# M44: front-end tidy, integer constants folded and zero-offset member `getelementptr`s left out (base `d5233ca`)

## Question

After M43 ([BACKEND_PROFILE_M43.md](BACKEND_PROFILE_M43.md)), code from
hcc's own native back-end at `-O0` took 2.1 times as long as Clang `-O0`
(geometric mean over 32 workloads). Much of the IR that both back ends
receive still computed constants at run time: integer conversions of
literals, the arithmetic of constant expressions such as `1 << 4`, and the
negations of constant indices. It also took the address of a union member,
or of the first member of a struct, with a `getelementptr` whose indices are
all zero. M44 is the front-end tidy in PLAN.md: fold arithmetic on
constants and leave out `getelementptr` instructions whose indices are all
zero. The owner, Keith Haviland, approved this scope on 2026-12-17,
including that the LLVM path sees the tidier IR too, and that output of
hcc's own native back-end at `-O1` need not stay byte-identical.

## Summary

- **Change.** In the front end (`src/irgen/`):
  1. an integer instruction whose operands are all literals is replaced,
     as it is emitted, by its result: `add`, `sub`, `mul`, `and`, `or`,
     `xor`, `shl`, `lshr`, `ashr`, `sdiv`, `udiv`, `srem`, `urem`, unary
     `-` and `~`, `icmp`, `sext`, `zext` and `trunc`, and the `icmp ne` /
     `zext` pairs that convert to `_Bool` or turn a condition into an `int`;
  2. a member at byte offset 0 (any union member, the first member of a
     struct or of a nested first member) uses the record's own address
     instead of an all-zero `getelementptr`.
  Nothing under `src/backend/` changed.
- **Output.** Against `d5233ca`, the identity corpus (769 files):
  hcc's own native back-end differs in 634 files at `-O0` (92 identical, 43
  rejected by both) and in 122 files at `-O1` (604 identical, 43 rejected by
  both), with 0 files accepted by one compiler and rejected by the other at
  either level. The four golden IR files `harness/dumps/*.ll` changed (166
  lines removed, 141 added).
- **Correctness.** All 18 gates pass; Csmith seeds 1 to 1,000 at hcc's own
  native back-end `-O0` and `-O1` and on the LLVM path (`-O0` and `-O2`),
  and YARPGen seeds 1 to 1,000 at both native levels, found no miscompile.
  The LLVM-path builds of Lua, SQLite, DOOM and QuickJS give the same
  results as Clang.
- **Speed.** At `-O0`, hcc's own native back-end is 1.10 to 1.37 times as
  fast as after M43. Against Clang `-O0` it now takes 1.9 times as long on
  Lua (nine workloads together; M43 2.6), 2.6 on SQLite (2.9), 2.1 on DOOM
  (2.3), 2.6 on QuickJS (2.9) and 1.8 on the 20 random programs (2.1). The
  geometric mean over all 32 workloads falls from 2.1 to 1.7 times Clang
  `-O0`.
- **Instructions** of hcc's own native back-end at `-O0` fall by 5% to 27%:
  Lua 386.48 to 282.77 billion, SQLite 16.50 to 14.84, DOOM 133.88 to
  126.79, QuickJS 26.62 to 23.74, random 99.93 to 81.03. It now runs 2.12
  to 2.68 times as many instructions as Clang `-O0` (M43: 2.65 to 3.11).
- **LLVM path.** The LLVM path at `-O0` runs 3% to 24% fewer instructions
  and is faster by 2% (QuickJS) to 15% (Lua) per program set; over all
  workloads its geometric mean against Clang `-O0` falls from 1.14 to 1.02.


## The change

**1. Integer constant folding at emission** (`src/irgen/fold.rs`, new, used
from `expr.rs`, `access.rs` and `inline_builtins.rs`). Expression lowering
hands each operand on as a string: an SSA name such as `%t4`, or a literal
such as `7` or `true`. The places that emit an integer instruction now call
`Gen::int_binary`, `Gen::int_icmp` or `Gen::int_cast`. When every operand is
a literal and the result is defined, the helper returns the result as a
literal and emits nothing; otherwise it emits the instruction as before.
Because folding happens as each instruction would be emitted, a folded
result is a literal for the next instruction, so chains such as
`(7 + 8) * 2` fold to one literal, and so do the conversions around them
(`sext i32 1 to i64` before `x + 1L`).

The operands of an instruction have already been emitted by the time it is
folded, so no side effect is lost: in `(s(1), 3) + 4` the call is emitted
and only the addition becomes `7`; `sizeof(s(2))` never evaluated its
operand before and still does not; the right operand of `&&` and `||` and
the arms of `?:` stay in their own blocks, and a constant condition becomes
`br i1 false` or `br i1 true`.

The results are those of the LLVM instructions (reference 1):
two's-complement arithmetic modulo 2^N, shifts as defined for counts below
the width, signed division and remainder rounding toward zero, and
comparisons giving `true` or `false`. A case that LLVM leaves undefined or
poison is not folded and stays an instruction, so the program runs exactly
as before: a shift count of the width or more (or negative), division or
remainder by zero, and signed division or remainder of the minimum value
by -1. Only widths 1 to 128 are folded; the `i256` overflow checks of the
builtins keep their instructions. Floating point is not folded (fewer than
60 static cases in the corpus, and rounding and NaN need care). Literals are
written as signed decimal, which LLVM accepts for every integer width, and
an `i1` result as `true` or `false`. Static initialisers are written by the
constant evaluator in semantic analysis, which already folds them, and are
not changed.

**2. Members at offset 0** (`src/irgen/expr.rs`, `Gen::gen_addr`,
`Expr::Member`). `u.i`, `s.first` and `o.in.a` used to take their address
with `getelementptr inbounds i8, ptr %p, i64 0` or
`getelementptr inbounds %struct.s, ptr %p, i32 0, i32 0`. When the member's
byte offset is 0, the member's address is the record's address, so the
base pointer is used directly. Two things are kept as they were:
- if the member is less aligned than its type (a packed record, or a
  member that a packed record places at an odd offset), the separate
  pointer stays, because the `unaligned` set marks that pointer and only
  accesses through it use `align 1`;
- a base pointer that is itself unaligned is still in the `unaligned` set,
  and using it directly keeps that marking.
`inbounds` plays no part once the instruction is gone. Volatile and atomic
members are accessed through the same pointer with the same instruction
(`load volatile`, `atomicrmw`). Constant-expression `getelementptr`s in
global initialisers are written elsewhere and are unchanged
(`&gs.b` is still `getelementptr (i8, ptr @gs, i64 8)`).

**3. The identity check.** `tools/own_identity.py` required `-O1` to be
identical when `-O0` changes by design (`--expect-o0-change`). M44 changes
the front end, so both levels change, as the owner approved. A new option,
`--expect-front-end-change` (passed by `scripts/backend_gates.py
--identity-expect-front-end-change`), counts differences at `-O0` and at
`-O1` without failing, and still fails on a file that one compiler accepts
and the other rejects, or on missing program sources. The existing modes
are unchanged: without a flag, `-O0` must be identical; with
`--expect-o0-change`, `-O1` must be identical. Giving both flags is an
error. `tools/test_backend_gates.py` checks which flag each option passes.


## Tests

- **Unit tests** (`src/irgen/fold.rs`): literal parsing and printing
  (including `i1` and 128-bit limits); wrap-around at every width (`i1`,
  `i8`, `i16`, `i32`, `i64`, `i128`, unsigned operands written as large
  positive literals); shifts in and out of range (`1 << 31`, `1 << 32`,
  `1 << -1`); division and remainder left to run time (by zero, `INT_MIN /
  -1` and `INT_MIN % -1` at `i8`, `i32`, `i64` and `i128`, truncation
  toward zero, the sign of the remainder); every comparison predicate,
  signed and unsigned; `sext`, `zext` and `trunc` including `i1` and 128-bit.
  IR tests of whole functions: chains fold to one literal; 128-bit and
  `_Bool` results; each undefined case stays an instruction; side effects
  beside constant operands are kept (comma, `sizeof`, `&&`, `||`); constant
  conditions branch on literals; a constant bit-field store folds; members
  at offset 0 use the record's address, a packed first member keeps its
  pointer with `align 1`, and atomic and volatile first members keep their
  instructions; global initialisers are unchanged.
- **Updated tests.** Three unit tests asserted IR text that M44 removes by
  design: `operators_lower_and_sizeof_is_not_emitted` checked for `shl`,
  `ashr` and `xor` of constants (its shifts now take a variable, and the
  expected result is unchanged), `union_enum_and_function_pointer_ir`
  checked for a union member's `getelementptr` (it now checks the load
  through the union's address), and `atomic_types_and_lock_free_sizes`
  checked `_Alignof` converted to `int` (`ret i32 8`). The four golden IR
  files were regenerated with `harness/run_dump_tests.py --update` and the
  diff reviewed.
- **Program test** `tests/backend/m44_fold.c`, run by
  `tests/backend_programs.rs` on the LLVM path and at both native levels
  against the system C compiler: results at every integer width (unsigned
  wrap, implementation-defined conversions of out-of-range values,
  `__int128`, `_Bool`), comparisons with mixed signedness, the cases that
  must stay run-time operations (reached only when a volatile flag that is
  always 0 says so), side effects beside constant operands (counted calls),
  constant conditions in `if`, loops, `switch` and `?:`, constant bit-field
  stores, members at offset 0 in unions, nested structs, packed, volatile
  and atomic records, and pointer arithmetic with constant indices. It is
  free of undefined behaviour: `clang -std=c11 -fsanitize=undefined
  -fno-sanitize-recover=all` runs it cleanly and prints the same output as
  `cc` and as hcc on all three paths.
- **Gates** (`scripts/backend_gates.py --identity-expect-front-end-change
  --program-opt O0 --program-opt O1 --yarpgen-count 1000 --jobs 6`, on
  `d258b21`, 2026-12-17 13:44 to 14:55 Europe/London): **18/18 OK**,
  including `o0-identity` (the counts above), the harness on the LLVM path
  (231/231) and at both native levels (231/231 each), the GCC torture tests
  (0 unexpected), `constfold` on hcc's own native back-end (1,266 agreement,
  734 invalid), Lua, SQLite, DOOM and QuickJS at both native levels, Csmith
  seeds 1 to 1,000 at hcc's own native back-end `-O1` (909 agreement, 91 not
  comparable, 0 candidate failures) and YARPGen seeds 1 to 1,000 at both
  native levels (1,000 agreement each).
- **Csmith at hcc's own native back-end `-O0`**, seeds 1 to 1,000
  (`tools/csmith_campaign.py --backend own`, two shards): 909 agreement, 91
  reference timeouts, 0 candidate failures.
- **LLVM path**, whose IR this milestone changes: Csmith seeds 1 to 1,000
  (`--backend llvm`): `-O0` 909 agreement, 91 reference timeouts; `-O2` 910
  agreement, 90 reference timeouts; 0 candidate failures at either level.
  `tools/constfold_fuzz.py --backend llvm`, 2,000 programs: 1,266 agreement,
  734 invalid, no failure. The Lua, SQLite, DOOM and QuickJS harnesses on the
  LLVM path pass (15:13 to 15:20 Europe/London); every test suite, workload and demo gives the same results
  as Clang.

## The new baseline

Once this branch merges, its output is what the `o0-identity` gate compares
the next milestone with, at both levels, because the gate builds its
baseline compiler from `origin/own-backend`. The `-O0` output of hcc's own
native back-end becomes the new frozen `-O0` baseline, as after M42 and M43;
its `-O1` output becomes the new `-O1` reference.

## Method

As M41 to M43 (same host, same tools, same workloads; details there).
Host: Intel Xeon (family 6, model 207), 8 vCPUs, a virtual machine.
Timing ran on 2026-12-17 14:56 to 15:08 (Europe/London), every run pinned to
CPU 7, five runs per build per workload, interleaved with the build order
rotated each round, median CPU time (user plus system, from `wait4`). A
Lua and SQLite harness run was started by mistake at 14:56:46 and stopped
within about 20 seconds; no sample was an outlier above 1.5 times its
median.

Five builds of every program:
- **hcc's own native back-end `-O0`, before**: M43's own `-O0` builds. The
  `-O1` `setjmp` fix merged after M43 (#140) changes only `-O1`, and the base
  compiler built from `d5233ca` writes the same Lua assembly at `-O0` as
  those builds (apart from the `.file` path);
- **hcc's own native back-end `-O0`, after**, and **hcc via LLVM `-O0`,
  after**: built by this branch's compiler (`d258b21`);
- **hcc via LLVM `-O0`, before**: M43's LLVM-path builds, from the front
  end before this change;
- **Clang `-O0`** (Clang 19.1.7), as before.

Workloads: the nine Lua 5.4.7 workloads, the SQLite benchmark, DOOM's
`-timedemo demo1` with Freedoom 2, QuickJS's mixed workload, and M41's 20
random programs (Csmith 20802273 and 19 YARPGen programs). Every build
ended with the same status and printed the same output as Clang's.

Instruction counts are callgrind profiles classified by
`tools/prof/o0_patterns.py` (M43's profiles of the "before" native builds,
M41's of the Clang builds, new ones for the "after" builds and for both
LLVM-path builds). `tools/prof/o0_compare.py` prints the native tables from
the timing JSON and the profiles. The static counts come from the IR and
assembly kept by the profiling builds and by `tools/own_identity.py --keep`.


## Timing

Median CPU seconds of five interleaved runs per build and workload.

| Workload | own native -O0 before | own native -O0 after | LLVM path before | LLVM path after | Clang -O0 | own / Clang before | own / Clang after | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| doom/freedoom2-demo1 | 8.963 | 8.126 | 3.863 | 3.799 | 3.905 | 2.30x | 2.08x | 1.10x |
| lua/benchmarks | 6.247 | 3.919 | 2.680 | 2.170 | 2.273 | 2.75x | 1.72x | 1.59x |
| lua/closures | 0.481 | 0.380 | 0.320 | 0.266 | 0.303 | 1.59x | 1.25x | 1.27x |
| lua/coroutines | 0.353 | 0.273 | 0.161 | 0.147 | 0.152 | 2.31x | 1.79x | 1.29x |
| lua/format | 0.281 | 0.232 | 0.152 | 0.147 | 0.145 | 1.93x | 1.60x | 1.21x |
| lua/gc | 0.910 | 0.700 | 0.422 | 0.400 | 0.382 | 2.38x | 1.83x | 1.30x |
| lua/math | 5.130 | 3.179 | 2.542 | 1.892 | 1.975 | 2.60x | 1.61x | 1.61x |
| lua/objects | 1.302 | 0.949 | 0.455 | 0.414 | 0.403 | 3.23x | 2.36x | 1.37x |
| lua/strings | 0.173 | 0.146 | 0.099 | 0.093 | 0.094 | 1.84x | 1.55x | 1.19x |
| lua/tables | 10.766 | 8.878 | 4.139 | 3.806 | 4.055 | 2.66x | 2.19x | 1.21x |
| qjs/mixed | 2.377 | 2.112 | 1.093 | 1.071 | 0.816 | 2.91x | 2.59x | 1.13x |
| random/csmith-20802273 | 1.808 | 1.411 | 0.813 | 0.693 | 0.606 | 2.98x | 2.33x | 1.28x |
| random/yarpgen-101 | 1.658 | 1.449 | 1.022 | 0.900 | 0.906 | 1.83x | 1.60x | 1.14x |
| random/yarpgen-103 | 0.273 | 0.226 | 0.164 | 0.144 | 0.141 | 1.93x | 1.60x | 1.21x |
| random/yarpgen-107 | 0.301 | 0.242 | 0.165 | 0.146 | 0.144 | 2.10x | 1.68x | 1.24x |
| random/yarpgen-139 | 0.122 | 0.102 | 0.069 | 0.061 | 0.061 | 2.01x | 1.68x | 1.20x |
| random/yarpgen-163 | 0.077 | 0.066 | 0.048 | 0.045 | 0.044 | 1.75x | 1.50x | 1.16x |
| random/yarpgen-167 | 0.200 | 0.173 | 0.121 | 0.107 | 0.101 | 1.98x | 1.71x | 1.16x |
| random/yarpgen-170 | 0.131 | 0.107 | 0.076 | 0.068 | 0.065 | 2.02x | 1.65x | 1.23x |
| random/yarpgen-174 | 0.110 | 0.094 | 0.067 | 0.057 | 0.054 | 2.04x | 1.74x | 1.17x |
| random/yarpgen-178 | 0.321 | 0.269 | 0.186 | 0.156 | 0.154 | 2.09x | 1.75x | 1.19x |
| random/yarpgen-191 | 0.188 | 0.156 | 0.110 | 0.096 | 0.094 | 2.00x | 1.66x | 1.20x |
| random/yarpgen-204 | 0.159 | 0.137 | 0.093 | 0.086 | 0.089 | 1.79x | 1.54x | 1.16x |
| random/yarpgen-22 | 0.106 | 0.087 | 0.059 | 0.060 | 0.057 | 1.84x | 1.52x | 1.21x |
| random/yarpgen-224 | 0.282 | 0.226 | 0.160 | 0.138 | 0.132 | 2.14x | 1.72x | 1.24x |
| random/yarpgen-26 | 0.152 | 0.126 | 0.093 | 0.084 | 0.078 | 1.94x | 1.60x | 1.21x |
| random/yarpgen-30 | 0.108 | 0.094 | 0.062 | 0.059 | 0.060 | 1.82x | 1.58x | 1.16x |
| random/yarpgen-40 | 0.613 | 0.533 | 0.385 | 0.326 | 0.330 | 1.86x | 1.62x | 1.15x |
| random/yarpgen-54 | 0.134 | 0.111 | 0.077 | 0.068 | 0.066 | 2.03x | 1.68x | 1.21x |
| random/yarpgen-91 | 0.195 | 0.159 | 0.117 | 0.101 | 0.099 | 1.97x | 1.60x | 1.23x |
| random/yarpgen-93 | 0.142 | 0.120 | 0.081 | 0.072 | 0.071 | 1.99x | 1.69x | 1.18x |
| sqlite/bench | 1.547 | 1.390 | 0.593 | 0.575 | 0.533 | 2.90x | 2.61x | 1.11x |

**Sums per program set** (sums of the medians; geometric means of the
per-workload ratios).

| Program set | own native -O0 before (s) | own native -O0 after (s) | LLVM path before (s) | LLVM path after (s) | Clang -O0 (s) | own / Clang before | own / Clang after | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lua | 25.64 | 18.66 | 10.97 | 9.33 | 9.78 | 2.6x | 1.9x | 1.37x |
| SQLite | 1.55 | 1.39 | 0.59 | 0.58 | 0.53 | 2.9x | 2.6x | 1.11x |
| DOOM | 8.96 | 8.13 | 3.86 | 3.80 | 3.91 | 2.3x | 2.1x | 1.10x |
| QuickJS | 2.38 | 2.11 | 1.09 | 1.07 | 0.82 | 2.9x | 2.6x | 1.13x |
| Random (20) | 7.08 | 5.89 | 3.97 | 3.47 | 3.35 | 2.1x | 1.8x | 1.20x |

Geometric mean of own native back-end `-O0` / Clang `-O0` over workloads: Lua
workloads 2.3x before, 1.7x after; random programs 2.0x before, 1.7x after;
all 32 workloads 2.1x before, 1.7x after. For the LLVM path, the geometric
mean against Clang `-O0` over all workloads falls from 1.14 before to 1.02
after (Lua workloads 1.10 to 0.97, random programs 1.16 to 1.03).

"own / Clang" in the per-set table is the ratio of the sums.

All runs ended with the same status (0, or 255 for DOOM's timedemo) and
printed the same output. No sample was an outlier above 1.5 times its
median. On single workloads, hcc's own native back-end at `-O0` is 1.10 to
1.61 times as fast as after M43; the largest gains are Lua `math` (1.61),
Lua `benchmarks` (1.59) and Lua `objects` (1.37), where constant
conversions and shifts are common. Per program set it is 1.37 times
as fast on Lua, 1.20 on the random programs, 1.13 on QuickJS, 1.11 on
SQLite and 1.10 on DOOM.


## Instructions

Executed instructions (billions, program and C library), summed over each
program set's workloads.

| Program set | own native -O0 before | own native -O0 after | change | Clang -O0 | own / Clang before | own / Clang after | LLVM path before | LLVM path after | LLVM path change |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Lua | 386.48 | 282.77 | -26.8% | 133.10 | 2.90x | 2.12x | 169.99 | 132.09 | -22.3% |
| SQLite | 16.50 | 14.84 | -10.0% | 5.54 | 2.98x | 2.68x | 5.93 | 5.43 | -8.4% |
| DOOM | 133.88 | 126.79 | -5.3% | 50.55 | 2.65x | 2.51x | 54.09 | 52.40 | -3.1% |
| QuickJS | 26.62 | 23.74 | -10.8% | 9.05 | 2.94x | 2.62x | 9.44 | 8.68 | -8.0% |
| Random (20) | 99.93 | 81.03 | -18.9% | 32.14 | 3.11x | 2.52x | 43.33 | 32.81 | -24.3% |

Hcc's own native back-end at `-O0` runs 5% to 27% fewer instructions than
after M43 (Lua -26.8%, the random programs -18.9%, QuickJS -10.8%, SQLite
-10.0%, DOOM -5.3%), and 2.12 to 2.68 times Clang's `-O0` count (M43: 2.65
to 3.11). The LLVM path at `-O0` runs 22.3% fewer on Lua, 24.3% on the
random programs, 8.4% on SQLite, 8.0% on QuickJS and 3.1% on DOOM.

Statically, the IR of the four big programs has fewer instructions:
Lua 77,883 to 66,546 (-14.6%), SQLite 450,710 to 420,215 (-6.8%), DOOM
81,059 to 76,148 (-6.1%), QuickJS 273,776 to 254,884 (-6.9%). The assembly of
the identity corpus from hcc's own native back-end has 1,553,383
instructions at `-O0` before and 1,397,109 after (-10.1%); at `-O1` it has
610,614 before and 612,937 after (+0.4%), because the optimiser makes
slightly different choices on the tidier IR.


## Limitations

- No hardware counters on this host; time is measured, and the instruction
  counts are exact.
- Timings are from one host on one day.
- Floating-point constant expressions are not folded.
- Operations whose result LLVM leaves undefined stay as instructions and
  run at run time, as before.
- A member at offset 0 in a packed record keeps its zero-offset
  `getelementptr`, so that only its accesses use `align 1`.
- Constant conditions now branch on `true` or `false`. The code that is not
  reached is still emitted, as before; removing it is not part of M44.
- Folding happens only when both operands are literals in the emitted IR.
  Algebraic simplifications such as `x + 0` or `x * 1` are not made.


## References

1. LLVM Language Reference Manual, "Binary Operations" (`add`, `sub`,
   `mul`, `udiv`, `sdiv`, `urem`, `srem`: wrap modulo 2^N; division by zero
   and `sdiv`/`srem` of the smallest signed value by -1 yield poison),
   "Bitwise Binary Operations" (`shl`, `lshr`, `ashr`: a shift amount equal
   to or greater than the bit width is poison; `and`, `or`, `xor`),
   "Conversion Operations" (`trunc`, `zext`, `sext`) and "'icmp'
   Instruction". https://llvm.org/docs/LangRef.html.
   *Used for:* the results of folded instructions and the cases left to run
   time.
2. Same manual, "'getelementptr' Instruction": the first index steps by the
   size of the pointer's type, later indices select fields.
   *Used for:* an all-zero index list gives the pointer unchanged.
3. ISO/IEC 9899:201x, committee draft N1570, 6.5 paragraph 5 (an exceptional
   condition during evaluation, a result not mathematically defined or not
   representable, is undefined) and 6.5.7 paragraph 3 (a shift count
   negative or not less than the width of the promoted left operand), 6.6
   paragraph 2 (a constant expression can be evaluated during translation
   rather than at run time) and 6.7.2.1 (members of a structure follow in
   order and the first has offset 0; all members of a union start at offset
   0).
   *Used for:* which constant operations may not be evaluated at run time,
   and that a member at offset 0 has the record's address.
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M41 to M43.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M41 to
   M43.)

Verification (2026-12-17): the wording of references 1 and 2 was
checked on the cited LangRef page (the sections named, including "Division
by zero is undefined behavior", "Overflow also leads to undefined
behavior; ... -2147483648 by -1", "If op2 is ... equal to or larger than the
number of bits in op1, this instruction returns a poison value" and "The
first index always indexes the pointer value given as the second
argument"); reference 3 was checked in the N1570 text (6.5 paragraph 5,
6.5.7 paragraph 3, 6.6 paragraph 2, 6.7.2.1 paragraphs 15 and 16);
references 4 and 5 as verified for M41 to M43. No compiler or C library
source code was read; Clang was used only as a black-box reference for
program results and undefined-behaviour checks.
