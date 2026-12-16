# M43: own back end, `-O0` temporaries kept in registers, direct `alloca` addressing and one-store `long double` temporaries (base `373a13e`)

## Question

After M42 ([BACKEND_PROFILE_M42.md](BACKEND_PROFILE_M42.md)) own `-O0` code
had no failed store forwards left in the measured programs, but still ran
about 4 to 4.75 times as many instructions as Clang `-O0`: every IR
temporary was stored to its frame slot and loaded straight back by the next
instruction, and the address of every local variable was kept in a slot of
its own and loaded before each access. M42's scan also found one kind of
failed forward it had left: an x87 `long double` temporary written as two
8-byte stores and read back with one 10-byte `fldt`. The owner, Keith
Haviland, approved this milestone on 2026-12-16 (PLAN.md, M43): at `-O0`,
(1) keep a temporary in its register from its definition to its next use
when nothing intervenes, (2) address fixed-size `alloca`s directly as
`offset(%rbp)`, and (3) write a `long double` temporary with one 10-byte
`fstpt`, keeping `-O1` output byte-identical to `373a13e`.

## Summary

- **Change.** At `-O0` only, in `src/backend/` (`isel.rs`, `frame.rs`,
  `addr.rs`, `call.rs`, `edges.rs`, `fp.rs`):
  1. a temporary whose use is the next instruction is read from the
     register that stored it, and its slot store is dropped when that is its
     only use and the instruction reads it once;
  2. a fixed-size entry `alloca` has no slot for its address; accesses
     through it use `N(%rbp)` directly, as at `-O1`;
  3. an x87 `long double` temporary is written with one 10-byte `fstpt`
     (loads, stores, phi and edge copies, stack arguments and parameters,
     and `fneg`), so its `fldt` reload can forward.
  On the way, a pre-existing `-O0` bug was fixed: a function that calls
  `setjmp` could read a clobbered address of a local after `longjmp` (see
  "The change").
- **`-O1` output** is byte-identical to `373a13e` on all 724 files of the
  identity corpus. **`-O0` output** changes by design in 704 of those files
  and is the new frozen `-O0` baseline once merged.
- **Correctness.** All 18 gates pass; Csmith seeds 1 to 1,000 at own `-O0`
  and own `-O1` and YARPGen seeds 1 to 1,000 at both levels found no
  miscompile.
- **Speed.** Own `-O0` is 1.5 to 2.5 times as fast as after M42: against
  Clang `-O0` it now takes 2.6 times as long on Lua (nine workloads
  together; M42 5.6), 2.8 on SQLite (6.9), 2.2 on DOOM (3.7), 2.9 on
  QuickJS (6.0) and 2.1 on the 20 random programs (3.3). The geometric
  mean over all 32 workloads falls from 3.6 to 2.1 times Clang `-O0`.
- **Instructions** fall by 28% to 39%: Lua 632.22 to 386.48 billion, SQLite
  25.60 to 16.50, DOOM 202.17 to 133.88, QuickJS 42.07 to 26.62, random
  139.23 to 99.93. Own `-O0` now runs 2.65 to 3.11 times as many
  instructions as Clang `-O0` (M42: 4.00 to 4.75).


## The change

All three parts are at `-O0` only; each is guarded so that `-O1` takes the
paths it took before.

**1. A temporary carried in its register** (`src/backend/isel.rs`,
`Carry`, `Gen::take_carry`, `Gen::begin_carry_drop` and
`Gen::end_carry_drop`). When the text just emitted is the store of a value
from a register to its slot (`store_def` and `store_def_any`, values of at
most 8 bytes), the back end remembers the value, the register and where the
store's text starts and ends. `Gen::load` of that value then moves it from
the register (or does nothing if it is already the wanted register) instead
of reloading the slot, but only while the output still ends exactly at the
end of that store and the use is in the same block. Any text emitted after
the store (another instruction, a label, a call, inline asm, a branch, a
spill) ends the carry, so the register cannot have changed in between; this
is checked by position, not assumed per instruction kind.

The store itself is also dropped when all of these hold: the value has
exactly one use in the function (IR operands, terminators and phi inputs
counted); that use is the next instruction, in the same block; the
instruction is one whose `-O0` pattern reads each operand once through
`Gen::load` (integer and pointer arithmetic and comparisons up to 64 bits,
integer casts, non-atomic loads and stores, and pointer offsets,
`carry_drop_op`); the instruction took the value from the register exactly
once; and it never asked for the value's slot. The last two are checked
while the instruction is emitted: the store is removed only after the
instruction's text is complete. Terminators, phi copies, calls, inline asm,
atomics, `va_arg` and every other instruction keep the store.

Why this is safe across the cases the brief lists:
- *Calls and clobbers.* A call, an inline asm statement or any instruction
  emits text, which ends the carry; the next use reloads the slot.
- *Blocks and phis.* A block starts with a label, which ends the carry; a
  value used in another block or by a phi has more than one use site or is
  used by an edge copy, which keeps the store. Phi copies write the separate
  incoming slots, never a carried value's slot.
- *setjmp / returns_twice.* After the second return the code after the call
  runs again from the same point, with the same instructions, so a carry
  from the call's result store is as valid as after the first return. (See
  also the fix below.)
- *Variadics.* `va_start`, `va_arg` and `va_copy` are not in the drop list;
  their operands are carried only between adjacent instructions like any
  other value.
- *Volatile.* A volatile load or store still happens exactly once and in
  order; only the temporary holding its address or value is carried.
- *Width.* The register holds at least the value's width; the bits above it
  are unspecified in this back end (module comment, as in M42), and every
  extension is explicit in the IR.

**2. Fixed-size `alloca`s addressed directly** (`src/backend/frame.rs`,
`src/backend/addr.rs`). An `alloca` in the entry block with no count and an
alignment of at most 16 bytes already had a fixed place in the frame; at
`-O1` (M12 and M18) it had no slot for its address. Now that holds at `-O0`
too: the address is `leaq N(%rbp)` where it is used as a value, and a load
or store through it uses `N(%rbp)` directly (`Gen::folded_addr` at `-O0`
returns only this case). Dynamic and over-aligned `alloca`s are unchanged.

**3. `long double` temporaries in one 10-byte store** (`Gen::load_f80`,
`Gen::store_f80`, `Gen::f80_slot`). At `-O0` an `x86_fp80` loaded from
memory was moved through `%rax` and `%rdx` and written to its 16-byte slot
with two 8-byte stores; the `fldt` of its use reads 10 bytes spanning both
stores and cannot take its data from either (a failed store forward). It is
now `fldt` from memory then `fstpt` to the slot. The same one-store form is
used for a `long double` store to memory, phi and edge copies, stack
arguments and incoming stack parameters, and `fneg` of a non-constant
(`fldt`, `fchs`, `fstpt`). `FLD` of an 80-bit operand pushes it without
conversion and raises no invalid-operand or denormal exception, and `FSTP`
to an 80-bit destination stores it unchanged; `FCHS` only complements the
sign bit (references 1 to 3). This was checked on this host, not assumed:
every one of the 65,536 sign-and-exponent values with 13 mantissas each
(zero, integer bit set and clear, signalling and quiet NaN patterns,
unnormals, pseudo-denormals, pseudo-infinities, pseudo-NaNs) and 20 million
random 80-bit patterns came back from `fldt`/`fstpt` bit for bit, and from
`fldt`/`fchs`/`fstpt` with only the sign bit changed, with the x87 status
word still zero.

**A pre-existing `-O0` bug fixed on the way.** `-O0` puts values that are
read only in their own block into one frame region shared by all blocks
(M5). In a function that calls `setjmp` this is not safe: the code after
`setjmp` runs again after a `longjmp`, by which time another block may have
reused the region. Before M43 the addresses of local variables lived there,
and the new program test (`rejoin` in `tests/backend/m43_carry.c`, valid
C: `setjmp` as an expression statement, reference 4) crashes with a
segmentation fault when built by `373a13e` at own `-O0`. Fixed `alloca`s
no longer have such slots, and as a guard a function that calls `setjmp`
(or `vfork`, `getcontext`, `savectx`; the existing `calls_setjmp` test)
now shares no slots at `-O0`. `-O1` has the same sharing for such
functions and was not changed here, to keep `-O1` byte-identical; see
Limitations.

## Tests

- **Unit tests** (`src/backend/codegen_tests.rs`), small IR compiled at
  `-O0`: a single-use temporary feeds the next instruction from `%rax` with
  no store or reload; a temporary used twice keeps its store and both reads
  come from the register; a call, or a use in another block, reloads from
  the slot; a branch reads its condition from `%al` and keeps the store; a
  fixed `alloca` is stored to and loaded from `N(%rbp)` with no `leaq`; a
  `long double` load, `fadd`, `fneg` and store use `fldt`/`fstpt`/`fchs`
  and never `%rdx` at `-O0`, and `-O1` output is unchanged; a function that
  calls `setjmp` shares no slots between blocks. Four M1 to M5 tests whose
  expected `-O0` text changed by design (frame sizes, a dropped store) were
  updated; one that checked a 2 GiB frame limit now uses an `alloca` one
  byte larger, since the address slot that pushed the old one over the limit
  is gone.
- **Program test** `tests/backend/m43_carry.c`, run by
  `tests/backend_programs.rs` at both levels against the oracle and the LLVM
  path: chains of single-use temporaries, values live across calls (to a
  function whose inline asm clobbers `%rax`, `%rcx`, `%rdx`, `%r10` and
  `%r11`), loops, phis, `?:` and `switch`, inline asm between a definition
  and its use, `setjmp`/`longjmp` (including code after `setjmp` run three
  times, with fixed locals and with a variable-length array), variadic
  `long` and `long double` arguments, volatile loads and stores, arrays and
  structs on the stack, and `long double` values copied, passed on the
  stack, returned, merged at phis and copied bit for bit (quiet and
  signalling NaNs, a pseudo-NaN, a pseudo-infinity, an unnormal, a
  pseudo-denormal). `373a13e`'s own `-O0` build of it crashes (the `setjmp`
  bug above). A second test checks its `-O0` assembly: no `fldt` of a slot
  written by two `movq` stores, and more than 40 `fstpt`/`fldt` pairs.
- **x87 check** `tools/prof/x87_copy_check.c` (new): the bit-pattern check
  described under "The change" (20,851,968 patterns per instruction
  sequence, none changed, status word `0000`).
- **Gates** (`scripts/backend_gates.py --identity-expect-o0-change
  --program-opt O0 --program-opt O1 --yarpgen-count 1000 --jobs 6`, on
  `8d2d91e`, 2026-12-16 14:42 to 15:56 Europe/London): **18/18 OK**,
  including `o0-identity` (`-O1` identical on all 724 files, `-O0` 704
  differ by design), Lua, SQLite, DOOM and QuickJS at both levels, Csmith
  seeds 1 to 1,000 at own `-O1` (909 agreement, 91 not comparable, 0
  candidate failures) and YARPGen seeds 1 to 1,000 at own `-O0` and own
  `-O1` (1,000 agreement each).
- **Csmith at own `-O0`**, seeds 1 to 1,000 (`tools/csmith_campaign.py
  --backend own`, two shards, the `8d2d91e` compiler): 909 agreement, 91
  reference timeouts, 0 candidate failures (the same totals as M42).
- **Width scan.** M42's scan for a load from a frame slot wider than the
  last store to it (text order within a function) over the identity
  corpus at `-O0` finds 160 pairs at `373a13e` and 124 after. The
  `long double` temporaries written as two `movq` stores and read by `fldt`
  fall from 121 to 8; the 8 left are `fneg` of a constant, built in
  `%rax`/`%rdx`. The rest are not temporaries but memory objects that
  are now visible to the scan because they are addressed as `N(%rbp)`
  instead of through `%rcx`: 58 `fldt` reads of a `long double` local
  written by a 10-byte constant store (`movq` plus `movw`; 36 of them were
  visible before), 55 reads of a whole small struct or union after a
  narrower field store, and M42's 3 scanner false positives (`fistpll`).
  These were there before through a pointer, so they are not new; the same
  kinds make up the 222 pairs M42 found at `-O1`.

## The new `-O0` baseline

As for M42: `tools/own_identity.py --expect-o0-change` (passed by
`backend_gates.py --identity-expect-o0-change`) counts `-O0` differences
without failing and requires `-O1` to be identical on every file. The
`o0-identity` gate builds its baseline compiler from `origin/own-backend`,
so once this branch merges, its `-O0` output is the frozen baseline that
the next milestone is compared with.

## Method

As M41 and M42 (same host, same tools, same workloads; details there).
Host: Intel Xeon (family 6, model 207), 8 vCPUs, a virtual machine.
Timing ran on 2026-12-16 16:10 to 16:25 (Europe/London), every run pinned to CPU 7, five runs per build per
workload, interleaved with the build order rotated each round, median CPU
time (user plus system, from `wait4`). Nothing else of this project ran.

Four builds of every program:
- **own `-O0` before**: M42's own `-O0` builds, made by the M42 compiler,
  whose `src/` is the same as `373a13e`'s;
- **own `-O0` after**: the same sources built by this branch's compiler
  (`8d2d91e`);
- **hcc via LLVM `-O0`** and **Clang `-O0`** (Clang 19.1.7), as in M41 and
  M42.

Workloads: the nine Lua 5.4.7 workloads, the SQLite benchmark, DOOM's
`-timedemo demo1` with Freedoom 2, QuickJS's mixed workload, and M41's 20
random programs (Csmith 20802273 and 19 YARPGen programs). Every build
printed the same output as Clang's.

Instruction counts are callgrind profiles classified by
`tools/prof/o0_patterns.py` (M42's profiles of the "before" builds, M41's
of the Clang builds, new ones for "after"). `tools/prof/o0_compare.py`
prints the tables from the timing JSON and the profiles. The static
instruction counts of the identity corpus come from the assembly kept by
`tools/own_identity.py --keep`.


## Timing

Median CPU seconds of five interleaved runs per build and workload.
| Workload | own -O0 before | own -O0 after | hcc via LLVM -O0 | Clang -O0 | own / Clang before | own / Clang after | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|
| doom/freedoom2-demo1 | 14.401 | 8.456 | 3.850 | 3.784 | 3.81x | 2.23x | 1.70x |
| lua/benchmarks | 15.996 | 6.423 | 2.690 | 2.282 | 7.01x | 2.82x | 2.49x |
| lua/closures | 0.749 | 0.439 | 0.244 | 0.239 | 3.13x | 1.84x | 1.71x |
| lua/coroutines | 1.110 | 0.354 | 0.159 | 0.151 | 7.35x | 2.34x | 3.14x |
| lua/format | 0.585 | 0.283 | 0.156 | 0.148 | 3.96x | 1.91x | 2.07x |
| lua/gc | 2.071 | 0.908 | 0.429 | 0.387 | 5.36x | 2.35x | 2.28x |
| lua/math | 9.236 | 5.047 | 2.485 | 1.951 | 4.73x | 2.59x | 1.83x |
| lua/objects | 3.305 | 1.295 | 0.464 | 0.424 | 7.80x | 3.06x | 2.55x |
| lua/strings | 0.405 | 0.179 | 0.097 | 0.095 | 4.25x | 1.88x | 2.26x |
| lua/tables | 21.362 | 10.577 | 4.129 | 4.015 | 5.32x | 2.63x | 2.02x |
| qjs/mixed | 4.944 | 2.346 | 1.064 | 0.810 | 6.11x | 2.90x | 2.11x |
| random/csmith-20802273 | 3.478 | 1.790 | 0.817 | 0.601 | 5.78x | 2.98x | 1.94x |
| random/yarpgen-101 | 2.280 | 1.582 | 0.947 | 0.854 | 2.67x | 1.85x | 1.44x |
| random/yarpgen-103 | 0.386 | 0.270 | 0.159 | 0.139 | 2.79x | 1.95x | 1.43x |
| random/yarpgen-107 | 0.398 | 0.298 | 0.164 | 0.141 | 2.83x | 2.12x | 1.34x |
| random/yarpgen-139 | 0.160 | 0.122 | 0.068 | 0.061 | 2.62x | 2.00x | 1.31x |
| random/yarpgen-163 | 0.098 | 0.074 | 0.047 | 0.043 | 2.26x | 1.71x | 1.32x |
| random/yarpgen-167 | 0.266 | 0.203 | 0.112 | 0.098 | 2.71x | 2.07x | 1.31x |
| random/yarpgen-170 | 0.183 | 0.132 | 0.077 | 0.064 | 2.86x | 2.06x | 1.39x |
| random/yarpgen-174 | 0.168 | 0.111 | 0.066 | 0.054 | 3.12x | 2.06x | 1.51x |
| random/yarpgen-178 | 0.460 | 0.327 | 0.180 | 0.152 | 3.03x | 2.15x | 1.41x |
| random/yarpgen-191 | 0.246 | 0.182 | 0.108 | 0.091 | 2.70x | 2.00x | 1.35x |
| random/yarpgen-204 | 0.215 | 0.156 | 0.092 | 0.084 | 2.55x | 1.85x | 1.38x |
| random/yarpgen-22 | 0.156 | 0.100 | 0.056 | 0.053 | 2.92x | 1.88x | 1.56x |
| random/yarpgen-224 | 0.375 | 0.280 | 0.157 | 0.132 | 2.84x | 2.12x | 1.34x |
| random/yarpgen-26 | 0.206 | 0.147 | 0.087 | 0.075 | 2.74x | 1.95x | 1.40x |
| random/yarpgen-30 | 0.142 | 0.106 | 0.058 | 0.059 | 2.42x | 1.80x | 1.34x |
| random/yarpgen-40 | 0.819 | 0.604 | 0.360 | 0.312 | 2.63x | 1.94x | 1.36x |
| random/yarpgen-54 | 0.184 | 0.133 | 0.076 | 0.066 | 2.81x | 2.03x | 1.38x |
| random/yarpgen-91 | 0.250 | 0.189 | 0.116 | 0.097 | 2.57x | 1.94x | 1.33x |
| random/yarpgen-93 | 0.194 | 0.138 | 0.079 | 0.071 | 2.74x | 1.96x | 1.40x |
| sqlite/bench | 3.574 | 1.461 | 0.568 | 0.530 | 6.74x | 2.76x | 2.45x |

**Sums per program set** (sums of the medians; geometric means of the
per-workload ratios).

| Program set | own -O0 before (s) | own -O0 after (s) | LLVM path (s) | Clang -O0 (s) | own / Clang before | own / Clang after | speed-up | geomean own / Clang after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lua | 54.82 | 25.51 | 10.85 | 9.69 | 5.7x | 2.6x | 2.15x | 2.34x |
| SQLite | 3.57 | 1.46 | 0.57 | 0.53 | 6.7x | 2.8x | 2.45x | 2.76x |
| DOOM | 14.40 | 8.46 | 3.85 | 3.78 | 3.8x | 2.2x | 1.70x | 2.23x |
| QuickJS | 4.94 | 2.35 | 1.06 | 0.81 | 6.1x | 2.9x | 2.11x | 2.90x |
| Random (20) | 10.67 | 6.95 | 3.83 | 3.25 | 3.3x | 2.1x | 1.54x | 2.01x |

Geometric mean of own / Clang over workloads: Lua workloads 5.2x before, 2.3x after (LLVM path 1.09x); random programs 2.8x before, 2.0x after (LLVM path 1.15x); all workloads 3.6x before, 2.1x after (LLVM path 1.13x).

"own / Clang" in the per-set table is the ratio of the sums; the last
column is the geometric mean of the per-workload ratios. All runs ended
with the same status (0, or 255 for DOOM's timedemo) and printed the same
output. One of the 640 samples was an outlier above 1.5 times its median
(the "before" own `-O0` build of YARPGen 93, 0.301 s against a median of
0.194 s); the median ignores it.

Own `-O0` is 1.3 to 3.1 times as fast as after M42 on single workloads, and
1.54 to 2.45 times per program set. Against Clang `-O0` it now takes 2.6
times as long on Lua (nine workloads together; M42 5.6), 2.8 on SQLite
(6.9), 2.2 on DOOM (3.7), 2.9 on QuickJS (6.0) and 2.1 on the 20 random
programs (3.3). The geometric mean over all 32 workloads falls from 3.6 to
2.1 times Clang `-O0`. The largest gains are where temporaries are used
next and locals are accessed most: Lua `coroutines` (3.1 times), Lua
`objects` (2.6), Lua `benchmarks` (2.5) and SQLite (2.45); the YARPGen
programs gain 1.3 to 1.6 times.


## Instructions

Executed instructions (billions, program and C library), summed over each
program set's workloads.

| Program set | instructions before | instructions after | Clang -O0 | own / Clang before | own / Clang after | failed forwards before | failed forwards after |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lua | 632.22 | 386.48 | 133.10 | 4.75x | 2.90x | 0.000 | 0.000 |
| SQLite | 25.60 | 16.50 | 5.54 | 4.62x | 2.98x | 0.000 | 0.000 |
| DOOM | 202.17 | 133.88 | 50.55 | 4.00x | 2.65x | 0.000 | 0.000 |
| QuickJS | 42.07 | 26.62 | 9.05 | 4.65x | 2.94x | 0.000 | 0.000 |
| Random (20) | 139.23 | 99.93 | 32.14 | 4.33x | 3.11x | 0.000 | 0.000 |

Own `-O0` runs 28% to 39% fewer instructions than after M42, and 2.65 to
3.11 times Clang's `-O0` count (before, 4.00 to 4.75). The instruction
count now falls together with the time, as expected when the removed work
is stores, reloads and address loads rather than stalls. By category
(callgrind, classified by `o0_patterns.py`), the largest falls are the
reloads of a temporary right after its store, the loads of a local's
address from its slot and the `leaq` that stored it, the stores of
temporaries, and memory accesses through a loaded pointer; register moves
(`movq %rax, %rcx` for a carried second operand) and the `lea` of fixed
locals grow a little.

Statically, the own `-O0` assembly of the identity corpus has 2,350,451
instructions at `373a13e` and 1,550,736 after (-34%); stores to frame slots
fall from 575,883 to 333,774 and reloads from them from 744,866 to 350,234.
The executables shrink too: Lua 1,319,976 to 812,072 bytes, SQLite
7,656,816 to 4,560,240, DOOM 1,531,600 to 1,044,176, QuickJS 5,062,304 to
3,468,960 (Clang `-O0`: 385,584, 1,960,560, 581,128 and 1,293,176).


## Limitations

- No hardware counters on this host; time is measured, and the instruction
  counts are exact.
- Timings are from one host on one day.
- A carried value is used only by the very next instruction; a temporary
  used later, or in another block, is still stored and reloaded. Keeping a
  value in a register across several instructions is register allocation,
  which `-O0` does not do.
- The store of a carried value is dropped only for its single use by a
  whitelisted next instruction; other next uses (a branch condition, a call
  argument, a phi input, a `select`) keep the store and only skip the reload.
- Eight static cases remain of a `long double` temporary written as two
  `movq` stores and read by `fldt`: `fneg` of a constant `long double`,
  which is built in `%rax` and `%rdx`.
- `long double` copies now go through the x87 stack (`fldt`/`fstpt`). The
  80-bit load and the 80-bit store pass every bit pattern unchanged
  (references 1 and 2, and the bit-pattern check).
- `-O1` functions that call `setjmp` still share block-local slots between
  blocks (and M26 lets disjoint spilled values share slots); the `-O0` fix
  was not extended there to keep `-O1` byte-identical. No test has shown a
  failure at `-O1`; this is left as a follow-up to check.


## References

1. Intel 64 and IA-32 Architectures Software Developer's Manual, Volume 2A,
   instruction reference "FLD—Load Floating-Point Value": the source may be
   double extended-precision; only single and double precision are
   converted; "#IA Source operand is an SNaN. Does not occur if the source
   operand is in double extended-precision floating-point format (FLD m80fp
   or FLD ST(i))", and #D likewise. Read in the HTML rendering of the SDM
   at https://www.felixcloutier.com/x86/fld.
   *Used for:* `fldt` loads every 80-bit pattern unchanged and silently.
2. Same manual, "FST/FSTP—Store Floating-Point Value": "The FSTP
   instruction can also store values in memory in double extended-precision
   floating-point format"; #IA "except when the destination format is in
   double extended-precision floating-point format".
   https://www.felixcloutier.com/x86/fst:fstp.
   *Used for:* `fstpt` stores the value unchanged.
3. Same manual, "FCHS—Change Sign": "Complements the sign bit of ST(0)".
   https://www.felixcloutier.com/x86/fchs.
   *Used for:* `fneg` of a `long double` through `fchs`.
4. ISO/IEC 9899:201x, committee draft N1570, 7.13.1.1 (the contexts in which
   `setjmp` may appear, including an expression statement) and 7.13.2.1
   paragraph 3 (after `longjmp`, non-volatile automatic objects changed
   since `setjmp` are indeterminate; others keep their values).
   *Used for:* the `setjmp` tests are valid C and what they may check.
5. LLVM Language Reference Manual, "`alloca` Instruction".
   https://llvm.org/docs/LangRef.html.
   *Used for:* an entry-block `alloca` with a constant size has a fixed
   place for the whole call.
6. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M41 and M42.)
7. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M41 and
   M42.)

Verification (2026-12-16): the wording of references 1 to 3 was checked on
the cited pages; N1570 and the LangRef as cited for M41 and M42; references
6 and 7 as verified for M41. No compiler or C library source code was read;
Clang's output was used only as a reference for program results, and
Clang (as an assembler for inline asm in a test program) to run the x87
bit-pattern check.
