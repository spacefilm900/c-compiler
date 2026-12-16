# M42: own back end, `-O0` temporaries reloaded at their stored width (base `d501777`)

## Question

The M41 profile ([BACKEND_PROFILE_M41.md](BACKEND_PROFILE_M41.md)) found that
own `-O0` code ran 15 to 36 times as long as Clang `-O0`, and that about
84% of that gap (an estimate; the box has no hardware counters) was failed
store forwards: the own back end's `-O0` translation stored a 1-, 2- or
4-byte temporary into its 8-byte frame slot with `movb`, `movw` or `movl`
and reloaded it with `movq`. A load that reads bytes the preceding store did
not write cannot take its data from that store and waits for the store to
reach the cache. The owner, Keith Haviland, approved this milestone on
2026-12-16: reload each temporary frame slot at the width it was stored with,
at `-O0` only, keeping `-O1` output byte-identical to `631db72`.

## Summary

- **Change.** One function in `src/backend/isel.rs`, `Gen::load`: a
  temporary of 1, 2 or 4 bytes is reloaded with `movzbl`, `movzwl` or
  `movl` at `-O0` as well. `-O1` has done this since M39; the change only
  removes the `-O1`-only guard. No other source file changed.
- **`-O1` output** is byte-identical to `631db72` (`d501777` has the same
  `src/`) on all 723 files of the identity corpus. **`-O0` output** changes
  by design in 699 of those files (24 have no narrow temporaries); it is the
  new frozen `-O0` baseline (see "The new `-O0` baseline").
- **Correctness.** All 18 gates pass; own `-O0` campaigns of 1,000 Csmith
  and 1,000 YARPGen seeds found no miscompile, nor did 1,000 seeds of each at
  own `-O1`. A "poison" build that writes junk into the unused upper bytes
  of every narrow slot passes the `-O0` gates, so no code depended on those
  bytes.
- **Speed.** Own `-O0` is 3.8 to 7.8 times as fast as before: against Clang `-O0` it
  now takes 5.6 times as long on Lua (all nine workloads together; before
  36.3), 6.9 on SQLite (26.4), 3.7 on DOOM (29.2), 6.0 on QuickJS (23.7)
  and 3.3 on the 20 random programs (16.8). The geometric mean over all 32
  workloads falls from 15.4 to 3.6 times Clang `-O0`, below the 4 to 6
  expected before the milestone. What remains is mostly the extra
  instructions (4.0 to 4.75 times Clang's).
- **Failed store forwards** counted by callgrind fall from 85.7 billion to
  none in the measured programs; executed instructions are unchanged (Lua
  632.25 billion before and 632.22 after).

## The change

The own back end keeps every IR temporary at `-O0` in an 8-byte frame slot.
It already stored each value with its own width: `movb` for `i1` and `i8`,
`movw` for `i16`, `movl` for `i32`, `movq` for `i64` and pointers,
`movss` and `movsd` for `float` and `double`. The reload of an integer
temporary was always `movq` at `-O0`. `Gen::load` now chooses the reload
from the value's size, at both levels:

| Value | Store | Reload before | Reload now |
|---|---|---|---|
| `i1`, `i8` | `movb` | `movq` | `movzbl` |
| `i16` | `movw` | `movq` | `movzwl` |
| `i32` | `movl` | `movq` | `movl` |
| `i64`, pointer | `movq` | `movq` | `movq` (unchanged) |
| `float` | `movss` | `movss` | unchanged |
| `double` | `movsd` | `movsd` | unchanged |

**Why this is correct.** In LLVM IR, widening is always explicit: an `i8`
becomes an `i32` or `i64` only through `zext` or `sext`, and a value
narrows only through `trunc` (LangRef, reference 1). The back end's module
comment already states the rule its patterns follow: the bits of a register
above the value's width are unspecified, and every operation that needs them
(extension, a 64-bit address computation, a `signext` or `zeroext`
argument or return, a variadic promotion) first extends the value explicitly.
So the bits a `movq` reload brought in above a narrow value were never read
as part of the value; the narrower reload gives zeros there instead of
whatever the slot held. Writing a 32-bit register on x86-64 clears bits 32 to
63 (Intel SDM, reference 2), so `movl`, `movzbl` and `movzwl` define the
whole register. The x86-64 psABI (reference 3) requires a `_Bool` argument
or return to have bits 1 to 7 zero and leaves the rest of the register
unspecified, which the existing `zeroext` handling already provides; a
narrow argument or result is extended by the caller or callee as the IR's
`signext`/`zeroext` attributes ask, which does not depend on the reload.

**Checked, not assumed.**
- *Poison build.* A separate build (not committed) wrote `0xA5...` junk into
  the unused upper bytes of every narrow slot after each narrow store and
  kept the old `movq` reloads, so any use of those bytes would see junk. It
  passed `harness-own-o0` (231/231), `torture-own-o0` (1,413 passed, 0
  unexpected), `csmith-ci-own-o0`, Lua, SQLite, DOOM and QuickJS at own
  `-O0`, and YARPGen seeds 1 to 300 at both levels (300 agreement each).
- *Other reload paths.* A static scan of the own `-O0` assembly of the
  identity corpus for a load from a frame slot wider than the last store to it
  found 210,725 such pairs before and 136 after. 133 of the 136 are `fldt`
  (10 bytes) reads of an x87 `long double` that was written as two 8-byte
  stores: a load spanning two stores, which also cannot forward. It is
  limited to code using `long double` and is left for a later milestone
  (noted in `PLAN.md` under M43). The other 3 are scanner false positives
  (an `fistpll` store it does not model). The scan of the identity corpus at
  `-O1` finds 222 such pairs (the same count on both compilers): field
  stores in local aggregates and their `alloca` slots, later read by a wide
  copy of the whole object, or wider x87 reads, not reloads of temporaries.
  Temporaries are reloaded at their width at `-O1` since M39.

## Tests

- **Unit tests** (`src/backend/codegen_tests.rs`), compiling small IR at
  `-O0` and checking the assembly: `i8`, `i16` and `i32` temporaries with
  `sext`, `zext` and `trunc`; `i1` from comparisons used by branches,
  `select` and `zext`; `float`, `double` and pointers; `signext` and
  `zeroext` parameters and call results. Each asserts the narrow reloads and
  that no load is wider than its slot's store.
- **Program test** `tests/backend/m42_widths.c`, run by
  `tests/backend_programs.rs` at both levels against the LLVM path: every
  place a narrow value meets a wider one (extension to 16, 32 and 64 bits,
  negative narrow array indices, narrow arguments and results, variadic
  promotion, booleans in branches, selects and arithmetic, shifts, division,
  phis in loops and `?:`, `switch` on a `char`, bit-fields, unions,
  `float`, `double`, `long double` and pointers). A second test scans its
  own `-O0` assembly for loads wider than the preceding store.
- **Gates** (`scripts/backend_gates.py --identity-expect-o0-change
  --program-opt O0 --program-opt O1 --yarpgen-count 1000 --jobs 6`,
  2026-12-16 09:13 to 10:30 Europe/London): **18/18 OK**, including
  `o0-identity` (`-O1` identical on 723 files, `-O0` 699 differ by design),
  Lua, SQLite, DOOM and QuickJS at both levels, Csmith seeds 1 to 1,000 at own
  `-O1` (909 agreement, 91 not comparable because the reference timed out
  or the generator failed, 0 candidate failures) and YARPGen seeds 1 to 1,000
  at own `-O0` and own `-O1` (1,000 agreement each).
- **Csmith at own `-O0`**, seeds 1 to 1,000 (`tools/csmith_campaign.py
  --backend own`, four shards): 909 agreement, 91 reference timeouts, 0
  candidate failures. The same 91 seeds time out in the reference at M40.
- **Gates re-run** on `0137404` (2026-12-16 12:44 to 13:55
  Europe/London, same options): **18/18 OK** again. `0137404` has the same
  `src/` and `tests/` as the final head `ea91467`; only
  `tools/prof/README.md` changed after it.

## The new `-O0` baseline

`tools/own_identity.py` compares the assembly of two compilers on a fixed
corpus (the harness, torture and Csmith CI programs, Lua, SQLite and DOOM).
Its rule is that `-O0` output never changes unless the owner approves a
milestone that changes it. For such a milestone it now takes
`--expect-o0-change` (passed by `backend_gates.py
--identity-expect-o0-change`): `-O0` differences are counted and do not
fail, and `-O1` must be identical on every file instead. The
`o0-identity` gate builds its baseline compiler from `origin/own-backend`,
so once this branch merges, its `-O0` output is the frozen baseline that the
next milestone is compared with, with no file to update.
[BACKEND_TESTING.md](BACKEND_TESTING.md) describes the flag; M43 to M45 will
use it too.

## Method

As M41 (same host, same tools, same workloads; details there). Host: Intel
Xeon (family 6, model 207), 8 vCPUs, a virtual machine. Timing ran on
2026-12-16 10:31 to 11:27 (Europe/London), every run pinned to CPU 7, five runs per build per
workload, interleaved with the build order rotated each round, median CPU
time (user plus system, from `wait4`). Nothing else of this project ran.

Four builds of every program:
- **own `-O0` before**: M41's own `-O0` builds, made by the compiler at
  `065f846`, whose `-O0` output equals `631db72`'s;
- **own `-O0` after**: the same sources built by this branch's compiler;
- **hcc via LLVM `-O0`** and **Clang `-O0`** (Clang 19.1.7), as in M41.

Workloads: the nine Lua 5.4.7 workloads, the SQLite benchmark, DOOM's
`-timedemo demo1` with Freedoom 2, QuickJS's mixed workload, and M41's 20
random programs (Csmith 20802273 and 19 YARPGen programs). Every build
printed the same output as Clang's.

Instruction and failed-forward counts are callgrind profiles classified by
`tools/prof/o0_patterns.py` (M41's profiles for the "before" and Clang
builds, new ones for "after"). `tools/prof/o0_compare.py` (new) prints the
tables below from the timing JSON and the profiles; `o0_profile.py time` and
`cg-random` take `--variants` so that the before and after builds are timed
together.

## Timing

Median CPU seconds of five interleaved runs per build and workload.

| Workload | own -O0 before | own -O0 after | hcc via LLVM -O0 | Clang -O0 | own / Clang before | own / Clang after | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|
| doom/freedoom2-demo1 | 111.975 | 14.290 | 3.860 | 3.840 | 29.16x | 3.72x | 7.84x |
| lua/benchmarks | 103.533 | 15.666 | 2.701 | 2.295 | 45.12x | 6.83x | 6.61x |
| lua/closures | 5.452 | 0.749 | 0.251 | 0.238 | 22.87x | 3.14x | 7.28x |
| lua/coroutines | 3.685 | 1.099 | 0.159 | 0.151 | 24.49x | 7.30x | 3.35x |
| lua/format | 1.806 | 0.578 | 0.153 | 0.152 | 11.87x | 3.79x | 3.13x |
| lua/gc | 7.636 | 2.092 | 0.442 | 0.391 | 19.52x | 5.35x | 3.65x |
| lua/math | 96.192 | 8.991 | 2.488 | 1.953 | 49.25x | 4.60x | 10.70x |
| lua/objects | 12.466 | 3.281 | 0.465 | 0.406 | 30.69x | 8.08x | 3.80x |
| lua/strings | 1.709 | 0.422 | 0.097 | 0.094 | 18.27x | 4.51x | 4.05x |
| lua/tables | 120.392 | 21.219 | 4.193 | 4.051 | 29.72x | 5.24x | 5.67x |
| qjs/mixed | 19.221 | 4.892 | 1.065 | 0.810 | 23.72x | 6.04x | 3.93x |
| random/csmith-20802273 | 26.129 | 3.442 | 0.812 | 0.602 | 43.40x | 5.72x | 7.59x |
| random/yarpgen-101 | 10.285 | 2.298 | 0.940 | 0.868 | 11.85x | 2.65x | 4.48x |
| random/yarpgen-103 | 1.599 | 0.382 | 0.163 | 0.139 | 11.47x | 2.74x | 4.18x |
| random/yarpgen-107 | 1.375 | 0.404 | 0.164 | 0.140 | 9.81x | 2.88x | 3.41x |
| random/yarpgen-139 | 0.427 | 0.164 | 0.068 | 0.059 | 7.19x | 2.75x | 2.61x |
| random/yarpgen-163 | 0.295 | 0.100 | 0.048 | 0.043 | 6.86x | 2.32x | 2.96x |
| random/yarpgen-167 | 1.440 | 0.272 | 0.118 | 0.099 | 14.51x | 2.74x | 5.29x |
| random/yarpgen-170 | 0.762 | 0.184 | 0.076 | 0.063 | 12.12x | 2.93x | 4.14x |
| random/yarpgen-174 | 1.006 | 0.165 | 0.065 | 0.053 | 18.93x | 3.10x | 6.11x |
| random/yarpgen-178 | 1.342 | 0.450 | 0.185 | 0.155 | 8.64x | 2.90x | 2.99x |
| random/yarpgen-191 | 1.120 | 0.255 | 0.110 | 0.092 | 12.13x | 2.76x | 4.40x |
| random/yarpgen-204 | 0.838 | 0.217 | 0.092 | 0.084 | 9.96x | 2.58x | 3.86x |
| random/yarpgen-22 | 0.843 | 0.152 | 0.059 | 0.054 | 15.75x | 2.83x | 5.56x |
| random/yarpgen-224 | 1.485 | 0.376 | 0.156 | 0.130 | 11.42x | 2.89x | 3.95x |
| random/yarpgen-26 | 0.915 | 0.204 | 0.088 | 0.076 | 12.02x | 2.68x | 4.49x |
| random/yarpgen-30 | 0.352 | 0.141 | 0.058 | 0.058 | 6.06x | 2.44x | 2.49x |
| random/yarpgen-40 | 2.364 | 0.814 | 0.373 | 0.315 | 7.50x | 2.58x | 2.90x |
| random/yarpgen-54 | 0.801 | 0.184 | 0.075 | 0.065 | 12.41x | 2.85x | 4.36x |
| random/yarpgen-91 | 0.769 | 0.247 | 0.116 | 0.097 | 7.92x | 2.54x | 3.12x |
| random/yarpgen-93 | 0.770 | 0.195 | 0.080 | 0.069 | 11.12x | 2.81x | 3.95x |
| sqlite/bench | 13.675 | 3.559 | 0.557 | 0.518 | 26.41x | 6.87x | 3.84x |

**Sums per program set** (sums of the medians; geometric means of the
per-workload ratios).


| Program set | own -O0 before (s) | own -O0 after (s) | LLVM path (s) | Clang -O0 (s) | own / Clang before | own / Clang after | speed-up | geomean own / Clang after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Lua | 352.87 | 54.10 | 10.95 | 9.73 | 36.3x | 5.6x | 6.52x | 5.20x |
| SQLite | 13.68 | 3.56 | 0.56 | 0.52 | 26.4x | 6.9x | 3.84x | 6.87x |
| DOOM | 111.98 | 14.29 | 3.86 | 3.84 | 29.2x | 3.7x | 7.84x | 3.72x |
| QuickJS | 19.22 | 4.89 | 1.07 | 0.81 | 23.7x | 6.0x | 3.93x | 6.04x |
| Random (20) | 54.92 | 10.64 | 3.85 | 3.26 | 16.8x | 3.3x | 5.16x | 2.83x |

Geometric mean of own / Clang over workloads: Lua workloads 25.6x before, 5.2x after (LLVM path 1.10x); random programs 11.3x before, 2.8x after (LLVM path 1.16x); all workloads 15.4x before, 3.6x after (LLVM path 1.14x).

"own / Clang" in the per-set table is the ratio of the sums; the last
column is the geometric mean of the per-workload ratios. All runs ended
with the same status (0, or 255 for DOOM's timedemo) and printed the same
output. Two of the 640 samples were outliers above 1.5 times their median
(hcc via LLVM `-O0` on Lua `objects`, 0.74 s, and Clang `-O0` on YARPGen
170, 0.095 s); the median ignores them.

The largest gains are where narrow temporaries are reloaded most often:
Lua `math` (10.7 times as fast), DOOM (7.8), Csmith 20802273 (7.6) and Lua
`closures` (7.3). The YARPGen programs gain 2.5 to 6.1 times. After the
change, own `-O0` is 3.7 to 6.9 times Clang `-O0` on the big programs and
2.3 to 8.1 times on single workloads; hcc via LLVM `-O0` is 1.0 to 1.3
times Clang `-O0`, as in M41. The expectation before the milestone, 4 to 6
times Clang, is met by Lua (5.6) and the geometric mean (3.6) is below it;
SQLite (6.9) and QuickJS (6.0) are at or a little above the top of that
range, where the remaining extra instructions weigh most.

## Instructions and failed store forwards

Executed instructions (billions, program and C library) and failed-forward
loads (a store of 1, 2 or 4 bytes followed by a wider load of the same slot,
billions), summed over each program set's workloads.

| Program set | instructions before | instructions after | Clang -O0 | own / Clang before | own / Clang after | failed forwards before | failed forwards after |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lua | 632.25 | 632.22 | 133.10 | 4.75x | 4.75x | 53.512 | 0.000 |
| SQLite | 25.60 | 25.60 | 5.54 | 4.62x | 4.62x | 1.905 | 0.000 |
| DOOM | 202.17 | 202.17 | 50.55 | 4.00x | 4.00x | 20.311 | 0.000 |
| QuickJS | 42.07 | 42.07 | 9.05 | 4.65x | 4.65x | 2.739 | 0.000 |
| Random (20) | 139.23 | 139.23 | 32.14 | 4.33x | 4.33x | 7.235 | 0.000 |

The reload instruction changes but the number of instructions does not.
Every failed forward the classifier finds at own `-O0` before the change is
gone after it, and the time falls by 74% to 87% per program set. This is
direct evidence for M41's estimate that failed forwards caused about 84%
of the gap: removing them closes 87% of the total time gap (552.7 s before
and 87.5 s after, against 18.2 s for Clang, so a gap of 534.5 s becomes
69.3 s). What remains is the extra-instruction cost and other stalls.

The host sensitivity M41 described came from the same stalls: the same own
`-O0` code ran about three times slower on this host than at M9. The new
`-O0` code has no failed forwards of this kind, so its speed should depend
much less on the host; that was not measured here.

## Limitations

- No hardware counters: the stall share in M41 was an estimate. Here the
  before and after builds differ only in the reload instructions, run the
  same number of instructions, and were timed together, so the speed-up is a
  direct measurement of what the failed forwards cost.
- Timings are from one host on one day; M41 showed own `-O0` speed depends
  strongly on the host because of the stalls this milestone removes.
- The failed-forward count is a lower bound (a 12-instruction window).
- The x87 `long double` reload that spans two stores remains (see above).

## References

1. LLVM Language Reference Manual, "`zext` .. to Instruction",
   "`sext` .. to Instruction", "`trunc` .. to Instruction" and "Parameter
   Attributes" (`zeroext`, `signext`). https://llvm.org/docs/LangRef.html.
   *Used for:* widening and narrowing are explicit in the IR, so a narrow
   value's upper bits carry nothing; what `zeroext` and `signext` require.
2. Intel 64 and IA-32 Architectures Software Developer's Manual, Volume 1:
   Basic Architecture, order number 253665-072US, May 2020, section 3.4.1.1,
   "General-Purpose Registers in 64-Bit Mode", page 3-13: 32-bit operands
   give a 32-bit result zero-extended to 64 bits; 8-bit and 16-bit operands
   leave the upper bits of the register unchanged.
   *Used for:* `movl`, `movzbl` and `movzwl` define the whole 64-bit
   register.
3. H. J. Lu, Michael Matz, Milind Girkar, Jan Hubička, Andreas Jaeger and
   Mark Mitchell (editors). *System V Application Binary Interface, AMD64
   Architecture Processor Supplement*, version 1.0, 2020-10-07, section 3.2.3,
   "Parameter Passing", page 25 and footnote 17: a `_Bool` passed or returned
   in a register has bit 0 as its value and bits 1 to 7 zero; the other bits
   are unspecified.
   *Used for:* the register contents the ABI requires of narrow arguments and
   results.
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M41.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M41.)

Verification (2026-12-16): the SDM section, page and wording were checked in
the PDF of order number 253665-072US; the psABI section, page and footnote in
the 2020-10-07 PDF; the LangRef sections on the cited page. References 4 and
5 are as verified for M41. No compiler source code was read; Clang's output
was used only as a reference for program results.
