# M41 profile: the own back end at `-O0` against Clang `-O0` (measurement only; base M40, `065f846`)

## Question

The owner, Keith Haviland, asked on 2026-12-16 how much slower programs are
when the own back end does not optimise, and why, and then approved this
milestone: a profile of the own back end at `-O0`. It measures and reports
only. Nothing under `src/` changed, and the own `-O0` output is byte-identical
to M40's.

Earlier figures were thin. On three Lua workloads own `-O0` took 13.5 to 17
times as long as Clang `-O0`, with Clang timed while the box was busy
(`STATUS.md`, M8). One Csmith program (nightly seed 20802273) took 27 s
against 0.7 s, ran about 5 times as many instructions, and had 1,255 places
where a narrow store is followed by a wide reload of the same frame slot.
SQLite, DOOM and QuickJS had not been timed at `-O0` against Clang, the gap
had not been split between extra instructions and stalls, and no one had
traced each cost to the front end's IR or to the back end's translation.

Three builds of every program are compared:

- **own `-O0`**: `hcc --backend=own -O0`;
- **hcc via LLVM `-O0`**: hcc's LLVM IR compiled by `clang -O0` (hcc's LLVM path);
- **Clang `-O0`**: Clang 19.1.7 compiles the C sources at `-O0`.

All executables are linked by Clang with `-no-pie`. "Same results" was checked
for every workload: all three builds printed the same output (and DOOM ended
with the same status, 255, after its timedemo).

## Summary

- **Time.** On this host own `-O0` takes 23.6 to 36.3 times as long as Clang
  `-O0` on Lua (all nine workloads together), SQLite, DOOM and QuickJS, and
  16.8 times on the 20 random programs (geometric mean over the 32 workloads
  15.3). hcc via LLVM `-O0` takes 1.02 to 1.34 times as long as Clang `-O0`.
  So almost the whole gap is in the own back end's `-O0` translation, not in
  the front end's IR as the LLVM back end sees it.
- **Instructions.** Own `-O0` executes 4.0 to 4.75 times as many instructions
  as Clang `-O0` on the four big programs and 4.3 times on the random
  programs. It also takes about 0.45 to 0.58 ns per instruction, against
  0.073 to 0.102 ns for Clang `-O0`.
- **Stalls.** The box has no hardware performance counters (it is a virtual
  machine), so stalls are estimated: the executed narrow-store/wide-reload
  loads, counted with callgrind, times the cost of one failed store forward,
  measured with a small benchmark (4.7 to 5.9 ns). On this estimate the
  failed forwards account for 66% to 109% of the time gap on each
  program set (75% to 94% over all programs together), and the extra
  instructions for about 11% to 21%. The estimate
  agrees with the measured times: the penalty implied by each program's
  measured gap, after subtracting the extra instructions, is 4.8 to 5.9 ns
  for the big programs, inside the benchmark's range.
- **The host matters.** The same own `-O0` code (Lua's `.text` is 1,213,448
  bytes, as at M9, and `lvm.s` is identical to the M19 compiler's) ran Lua
  `benchmarks` in 33.1 s at M9 and in 104.6 s now. See "The same `-O0` code,
  three times slower than at M9".
- **Front end.** hcc's IR is close to Clang's `-O0` IR in loads, stores and
  calls, but it keeps arithmetic on constants that Clang folds (Lua: 27.2
  billion executed, 22.4 billion of them with a result narrower than 64 bits)
  and adds `getelementptr` instructions with all-zero indices (Lua 10.6
  billion, DOOM 2.1 billion). It marks `always_inline` functions, which the
  LLVM path and Clang inline even at `-O0` and the own back end does not, and
  it copies small structs and unions with `llvm.memmove`, which the own back
  end turns into a call to the C library's `memmove`. These cost little
  through LLVM, which tidies them at `-O0`, but the own back end translates
  them literally.

## Method

Host: Intel Xeon (family 6, model 207), 8 vCPUs, a virtual machine. Timing
ran from 2026-12-16 07:17 to 08:10 (Europe/London), with every run pinned to
CPU 7 (`taskset -c 7`). The one-minute load average during the run was 1.3 to
2.7, mostly from system services; nothing else of this project ran.

**Timing.** `tools/prof/o0_profile.py time` runs each workload five times per
build, interleaved, rotating the build order every round, and reports the
median CPU time of the process (user plus system time, from `wait4`). Seven
of the 480 samples were outliers more than 1.5 times their median (one Clang
`tables` run took 51.2 s); the median ignores them.

**Workloads.**
- Lua 5.4.7: the nine workloads in `harness/lua`.
- SQLite: `tools/own_big_bench_sqlite.sql`, as in `tools/own_big_bench.py`.
- DOOM (doomgeneric with Freedoom): `-timedemo demo1` of `freedoom2.wad`.
- QuickJS: `tools/prof/qjs_work.js`, the mixed workload of the earlier profiles.
- Random programs: `o0_profile.py random` keeps programs whose Clang `-O0`
  build runs for 0.05 to 5 s of CPU time and whose three builds print the
  same. The Csmith options the campaigns use make programs that run for about
  1 ms, so the Csmith seeds start at the nightly range, 20802000: of seeds
  20802000 to 20802999 only 20802273 qualified. The other 19 are the first
  qualifying YARPGen seeds from 1 (`--max-array-dims=4`): 22, 26, 30, 40, 54,
  91, 93, 101, 103, 107, 139, 163, 167, 170, 174, 178, 191, 204 and 224.

**Instruction counts.** Callgrind (`tools/prof/run_cg.py`, with
`--dump-instr=yes`) counts every executed instruction, including the C
library's. `tools/prof/o0_patterns.py` puts every executed instruction of the
program's own code in exactly one category (its header lists them). The
categories separate the shapes of `-O0` code: the address of each local kept
in a frame slot and reloaded before each use; a temporary stored to a frame
slot and reloaded a few instructions later; such a reload that reads bytes
the store did not write (a narrow store reloaded wide); constants moved into
a register before use; booleans and jumps. A reload counts as "just stored"
only within 12 instructions and with no branch target in between, so these
counts are lower bounds. One defect was found and fixed while doing this:
`cgmix.disasm` keeps one body per function name, so the copies of a static
function defined in several files (QuickJS's header inline functions) were
lost, 14% of QuickJS's own `-O0` instructions. `o0_patterns.py` now keeps
every copy.

**Front end.** To count how often each LLVM IR instruction runs,
`tools/prof/ir_dyn.py` gives every IR instruction its own line number with
`opt -passes=debugify`, compiles the result with `clang -O0`, and reads the
DWARF line table of that executable together with a callgrind profile. Each
IR basic block's count is the largest count of any machine instruction
attributed to it. `const_arith` is an arithmetic, cast or compare instruction
whose operands are all constants or results of such instructions, work a
front end could fold; `const_arith_narrow` is the part whose result is
narrower than 64 bits. Debug information adds about 3% machine instructions
to these builds; they are used only for IR counts.

**Stalls.** `/sys/bus/event_source/devices` on this box lists only
breakpoint, kprobe, msr, power, software, tracepoint and uprobe, and no
`cpu` device; `perf` is not installed. **No hardware counters were
available**, so cycles, stalled cycles and store-forwarding events could not
be counted. Instead `tools/prof/sfwd_bench.c` measures the cost of one failed
store forward on this host: a loop stores 8 bytes and reloads 8 bytes, or
stores 4 bytes and reloads 8 bytes, either with the reload feeding the next
store ("chain") or with independent iterations. Result (median of 5, CPU 7):

| Loop | 8-byte store, 8-byte reload (ns) | 4-byte store, 8-byte reload (ns) | Penalty (ns) |
|---|---:|---:|---:|
| chain | 0.358 | 6.210 | 5.852 |
| independent | 0.318 | 5.022 | 4.705 |

The estimated stall time of a program is its executed failed-forward loads
times 4.705 to 5.852 ns. The estimated extra-work time is its extra
instructions (own `-O0` minus Clang `-O0`) times Clang `-O0`'s time per
instruction. Both are estimates, labelled as such below.

**Front-end habits in time.** `tools/prof/o0_fe_bench.c` times two loops that
differ only in one front-end habit: `(x >> 15)` against
`(x >> (POS + SIZE)) & ~(~0u << SIZE)`, which hcc's IR computes with four
32-bit constant operations; and a load through a `long *` against the same
load through a union member, which hcc's IR reaches through a zero-index
`getelementptr`.

## Timing

Median CPU seconds of five interleaved runs, 2026-12-16 07:17 to 08:10
(Europe/London), 8 vCPUs, pinned to CPU 7.

| Workload | own `-O0` | hcc via LLVM `-O0` | Clang `-O0` | own / Clang | LLVM path / Clang |
|---|---:|---:|---:|---:|---:|
| Lua `benchmarks` | 104.570 | 2.725 | 2.279 | 45.88x | 1.20x |
| Lua `closures` | 5.478 | 0.245 | 0.244 | 22.44x | 1.00x |
| Lua `coroutines` | 3.753 | 0.160 | 0.156 | 24.02x | 1.02x |
| Lua `format` | 1.803 | 0.156 | 0.145 | 12.45x | 1.07x |
| Lua `gc` | 7.584 | 0.424 | 0.402 | 18.88x | 1.06x |
| Lua `math` | 96.183 | 2.470 | 1.929 | 49.86x | 1.28x |
| Lua `objects` | 12.362 | 0.458 | 0.395 | 31.28x | 1.16x |
| Lua `strings` | 1.704 | 0.098 | 0.095 | 17.94x | 1.03x |
| Lua `tables` | 119.985 | 4.129 | 4.086 | 29.37x | 1.01x |
| SQLite benchmark | 13.704 | 0.562 | 0.521 | 26.28x | 1.08x |
| DOOM Freedoom 2 demo 1 | 112.651 | 3.888 | 3.811 | 29.56x | 1.02x |
| QuickJS mixed | 19.105 | 1.085 | 0.811 | 23.57x | 1.34x |
| Csmith 20802273 | 26.239 | 0.810 | 0.598 | 43.89x | 1.36x |
| YARPGen 22 | 0.844 | 0.056 | 0.060 | 14.12x | 0.93x |
| YARPGen 26 | 0.909 | 0.087 | 0.075 | 12.06x | 1.16x |
| YARPGen 30 | 0.351 | 0.058 | 0.058 | 6.07x | 1.00x |
| YARPGen 40 | 2.353 | 0.368 | 0.329 | 7.16x | 1.12x |
| YARPGen 54 | 0.801 | 0.075 | 0.066 | 12.07x | 1.14x |
| YARPGen 91 | 0.768 | 0.115 | 0.095 | 8.09x | 1.21x |
| YARPGen 93 | 0.747 | 0.080 | 0.068 | 10.96x | 1.17x |
| YARPGen 101 | 10.177 | 0.971 | 0.866 | 11.75x | 1.12x |
| YARPGen 103 | 1.591 | 0.163 | 0.140 | 11.38x | 1.17x |
| YARPGen 107 | 1.379 | 0.164 | 0.141 | 9.75x | 1.16x |
| YARPGen 139 | 0.430 | 0.069 | 0.060 | 7.12x | 1.15x |
| YARPGen 163 | 0.296 | 0.047 | 0.044 | 6.79x | 1.07x |
| YARPGen 167 | 1.441 | 0.114 | 0.098 | 14.72x | 1.17x |
| YARPGen 170 | 0.766 | 0.077 | 0.063 | 12.15x | 1.22x |
| YARPGen 174 | 1.013 | 0.070 | 0.053 | 19.01x | 1.32x |
| YARPGen 178 | 1.316 | 0.178 | 0.152 | 8.67x | 1.17x |
| YARPGen 191 | 1.100 | 0.110 | 0.093 | 11.88x | 1.19x |
| YARPGen 204 | 0.836 | 0.090 | 0.084 | 9.92x | 1.07x |
| YARPGen 224 | 1.486 | 0.158 | 0.130 | 11.47x | 1.22x |

Geometric means of own `-O0` / Clang `-O0`: Lua 25.6, random programs 11.1,
all 32 workloads 15.3. Geometric means of hcc via LLVM `-O0` / Clang `-O0`:
Lua 1.09, random 1.15, all 1.13.

The earlier "13 to 17 times" came from M8-era runs on a host where the same
own `-O0` code ran about three times faster than it does now (next section
but one). The comparison is still between the same two builds on the same
host at the same time.

## Instructions and the split between extra work and stalls

Executed instructions (billions, program and C library), summed over each
program set's workloads, and the time gap split by the estimates above.

| Program set | own `-O0` | LLVM path | Clang `-O0` | own / Clang | LLVM path / Clang | failed-forward loads (G) |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9 workloads) | 632.25 | 170.12 | 133.10 | 4.75x | 1.28x | 53.51 |
| SQLite | 25.60 | 5.93 | 5.54 | 4.62x | 1.07x | 1.91 |
| DOOM | 202.17 | 54.09 | 50.55 | 4.00x | 1.07x | 20.31 |
| QuickJS | 42.07 | 9.44 | 9.05 | 4.65x | 1.04x | 2.74 |
| Random (20) | 139.23 | 43.33 | 32.14 | 4.33x | 1.35x | 7.24 |

| Program set | gap own - Clang (s) | LLVM path - Clang (s) | extra work, estimate (s) | failed-forward stalls, estimate (s) | rest (s) | stalls, share of gap | extra work, share of gap | Clang ns / instruction | own ns / instruction |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Lua | 343.69 | 1.13 | 36.49 | 251.8-313.1 | 24.7 | 73-91% | 11% | 0.073 | 0.559 |
| SQLite | 13.18 | 0.04 | 1.89 | 9.0-11.2 | 1.2 | 68-85% | 14% | 0.094 | 0.535 |
| DOOM | 108.84 | 0.08 | 11.43 | 95.6-118.9 | -9.8 | 88-109% | 11% | 0.075 | 0.557 |
| QuickJS | 18.29 | 0.27 | 2.96 | 12.9-16.0 | 0.9 | 70-88% | 16% | 0.090 | 0.454 |
| Random | 51.57 | 0.59 | 10.91 | 34.0-42.3 | 2.5 | 66-82% | 21% | 0.102 | 0.394 |
| All | 535.58 | 2.11 | 63.67 | 403.3-501.6 | about 20 | 75-94% | 12% | | |

"Rest" is the gap minus the extra-work estimate and the middle of the stall
estimate. It is small, except for DOOM, where the stall estimate alone is
near or above the gap: either DOOM's failed forwards overlap more than the
benchmark's, or some of them are not on the critical path. The penalty
implied by each measured gap after removing the extra-work estimate is Lua
5.7 ns, SQLite 5.9 ns, DOOM 4.8 ns, QuickJS 5.6 ns, and 3.0 to 5.2 ns for each
YARPGen program and 7.1 ns for Csmith 20802273. The benchmark measured 4.7 to
5.9 ns, so the model fits the big programs and is a little high for most
YARPGen programs.

Every failed-forward load found is a store of 1, 2 or 4 bytes reloaded with
an 8-byte load of the same slot:

| Program set | store 4, load 8 | store 1, load 8 | store 2, load 8 |
|---|---:|---:|---:|
| Lua | 72.0% | 27.8% | 0.3% |
| SQLite | 54.8% | 38.4% | 6.8% |
| DOOM | 79.9% | 19.8% | 0.3% |
| QuickJS | 61.4% | 34.7% | 4.0% |
| Random | 43.9% | 39.9% | 16.2% |

The own back end keeps each IR temporary in an 8-byte frame slot. It stores
an `i32` result with `movl` and an `i1` or `i8` result with `movb`, then
reloads the slot with `movq` at its next use. Clang's `-O0` code reloads
with the width of the store (Lua: 0.00 billion failed forwards; the LLVM
path, 0.03 billion in QuickJS and none elsewhere).

## The same `-O0` code, three times slower than at M9

At M9 (`docs/BACKEND_PERF.md`, "M9 results", median CPU seconds of five
runs) Lua `benchmarks` took 33.09 s at own `-O0`, `math` 28.30 s and
`tables` 56.75 s. Now the same workloads take 104.57 s, 96.18 s and
119.99 s. The code is the same: `-O0` output has been kept byte-identical
since then, Lua's own `-O0` `.text` is 1,213,448 bytes now as at M9, and
`lvm.s` from the M19 compiler is identical to today's. The builds that do not
use the own `-O0` translation slowed much less: hcc via LLVM `-O0` on
`benchmarks` went from 2.344 s to 2.725 s (1.16 times).

If the extra instructions cost about the same, the change is in the cost of
each failed forward. For `benchmarks`, 16.31 billion failed forwards and
about 8.7 s of extra work now leave about 95.9 s, about 5.9 ns per
failed forward. Scaling
the non-stall part by the LLVM path's 1.16 gives about 33.09 - 8.7 / 1.16,
about 25.6 s, for 16.31 billion failed forwards at M9, about 1.6 ns each.
This is a back-calculation, not a measurement, and the M9 host was not
recorded in the same way (the CPU model, 207, is recorded from M29 on). It
does show that own `-O0` speed is fragile: the same code can run three times
slower on a different host or virtual machine because the penalty for a
failed store forward differs. Ratios against Clang `-O0` from different dates
should not be compared without re-timing both.

## Where the extra instructions go

Share of the extra executed instructions (own `-O0` minus Clang `-O0`) in
each category. These are shares of instructions, not of time: the failed
forwards are few instructions but most of the time.

| Category | Lua | SQLite | DOOM | QuickJS | Random | All |
|---|---:|---:|---:|---:|---:|---:|
| Temporaries stored to frame slots and reloaded soon after, and other slot stores and loads | 39.6% | 34.7% | 31.3% | 28.2% | 44.3% | 38.1% |
| Narrow stores reloaded wide (the loads themselves) | 10.7% | 9.5% | 13.4% | 8.3% | 6.8% | 10.6% |
| Locals addressed through a pointer kept in a frame slot | 15.9% | 15.9% | 17.2% | 25.7% | 15.4% | 16.5% |
| Memory, arithmetic and address arithmetic | 21.1% | 23.5% | 22.8% | 21.8% | 22.7% | 21.7% |
| Booleans and branches (`setcc`, `test $1`, `jmp`, `jcc`) | 3.6% | 10.8% | 6.4% | 5.7% | 5.5% | 4.7% |
| Constants loaded into a register before use | 5.6% | 2.2% | 3.8% | 2.7% | 1.4% | 4.5% |
| Calls, frames and C library code | 2.1% | 0.1% | 4.1% | 5.1% | -0.1% | 2.2% |
| Register-to-register moves | 1.4% | 3.3% | 1.0% | 2.5% | 4.0% | 1.7% |

How own `-O0` translates one IR value explains most rows. For
`long g(long *p) { return *p; }` the own back end writes, after the frame
set-up:

    leaq -16(%rbp), %rax        # address of the alloca's pointer slot
    movq %rax, -24(%rbp)        # kept in another frame slot
    movq -8(%rbp), %rax
    movq -24(%rbp), %rcx
    movq %rax, (%rcx)           # store the parameter
    movq -24(%rbp), %rcx        # reload the address of the local
    movq (%rcx), %rax           # load p
    movq %rax, -32(%rbp)        # keep it in a temporary slot
    movq -32(%rbp), %rcx        # reload it
    movq (%rcx), %rax           # load *p
    movq %rax, -40(%rbp)        # keep the result in a temporary slot
    movq -40(%rbp), %rax        # reload it for the return
    leave

Clang `-O0` stores the parameter in its slot and uses the slot directly:

    movq %rdi, -8(%rbp)
    movq -8(%rbp), %rax
    movq (%rax), %rax
    popq %rbp
    retq

Hot functions, by extra executed instructions:

| Program | Function | own `-O0` (M) | Clang `-O0` (M) | own / Clang | share of the program's extra instructions |
|---|---|---:|---:|---:|---:|
| Lua | `luaV_execute` | 271,071 | 51,388 | 5.3x | 44.0% |
| Lua | `lua_seti` | 95,984 | 18,346 | 5.2x | 15.6% |
| Lua | `lua_geti` | 91,014 | 17,713 | 5.1x | 14.7% |
| Lua | `index2value` | 61,575 | 14,720 | 4.2x | 9.4% |
| SQLite | `sqlite3VdbeExec` | 7,914 | 1,499 | 5.3x | 32.0% |
| DOOM | `cmap_to_fb` | 99,700 | 24,579 | 4.1x | 49.5% |
| DOOM | `DG_DrawFrame` | 35,291 | 9,688 | 3.6x | 16.9% |
| QuickJS | `lre_exec_backtrack` | 10,518 | 2,374 | 4.4x | 24.7% |
| QuickJS | `JS_CallInternal` | 8,902 | 1,733 | 5.1x | 21.7% |
| QuickJS | `JS_NewInt32` | 797 | 0 | not inlined | 2.4% |

## Front end or back end

Executed LLVM IR instructions (millions), hcc's IR against Clang's `-O0` IR:

| IR class | Lua hcc | Lua Clang | SQLite hcc | SQLite Clang | DOOM hcc | DOOM Clang | QuickJS hcc | QuickJS Clang |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| alloca | 13,359 | 14,221 | 407 | 442 | 1,588 | 1,593 | 2,307 | 2,529 |
| load | 48,022 | 48,852 | 2,287 | 2,316 | 20,377 | 20,378 | 2,638 | 2,703 |
| store | 17,456 | 18,339 | 796 | 833 | 8,849 | 8,853 | 1,340 | 1,405 |
| getelementptr, all indices zero | 16,349 | 5,002 | 116 | 139 | 2,099 | 24 | 362 | 393 |
| getelementptr, other | 17,664 | 17,648 | 919 | 842 | 4,626 | 2,891 | 1,072 | 1,010 |
| call | 2,639 | 2,639 | 102 | 95 | 1,094 | 1,091 | 354 | 303 |
| unconditional branch | 5,827 | 5,254 | 354 | 326 | 4,930 | 4,862 | 458 | 399 |
| phi | 2,194 | 1,527 | 38 | 10 | 83 | 40 | 28 | 28 |
| compare | 8,640 | 7,823 | 370 | 369 | 3,211 | 3,209 | 520 | 523 |
| cast | 10,297 | 9,662 | 623 | 614 | 1,722 | 1,723 | 799 | 832 |
| constant arithmetic, 64-bit result | 4,799 | 0 | 242 | 0 | 826 | 0 | 418 | 0 |
| constant arithmetic, narrower result | 22,380 | 0 | 87 | 0 | 20 | 0 | 138 | 0 |
| other arithmetic | 11,406 | 10,627 | 430 | 419 | 7,633 | 7,623 | 656 | 636 |
| all | 190,554 | 150,874 | 7,281 | 6,897 | 61,059 | 56,273 | 11,933 | 11,522 |

hcc executes 26% more IR instructions than Clang in Lua, 6% more in SQLite,
9% more in DOOM and 4% more in QuickJS, almost all of it constant arithmetic
and zero-index `getelementptr`. Loads, stores and calls are within a few
percent. Through LLVM this costs 1% to 34% of time (LLVM path / Clang `-O0`
in the timing table), because LLVM's `-O0` code generation folds constant
expressions and drops zero-index GEPs. The own back end at `-O0` does
neither.

**Unfolded constant arithmetic.** For
`unsigned h(unsigned i) { return i >> (7 + 8); }` hcc's IR has
`%t2 = add i32 7, 8` and `lshr i32 %t1, %t2`; the own back end translates it
as

    movq $7, %rax
    movq $8, %rcx
    addl %ecx, %eax
    movl %eax, -40(%rbp)
    movq -32(%rbp), %rax
    movq -40(%rbp), %rcx
    shrl %cl, %eax

The 32-bit result is stored with `movl` and reloaded with `movq`, a failed
forward. In Lua these come from macros: `luaV_execute` has 712 zero-index
GEPs and many expressions such as `add i32 0, 7`, `xor i32 0, -1` and
`shl i32 %t58, 7` that compute instruction-field masks and shifts.

The microbenchmark, median of 7 on CPU 7:

| Build | folded loop (ns / iteration) | unfolded loop | difference | plain pointer load | union member load | difference |
|---|---:|---:|---:|---:|---:|---:|
| own `-O0` | 40.16 | 52.47 | +12.30 | 15.35 | 15.42 | +0.07 |
| hcc via LLVM `-O0` | 1.59 | 1.26 | -0.33 | 2.11 | 2.15 | +0.04 |
| Clang `-O0` | 2.57 | 2.47 | -0.10 | 2.43 | 2.39 | -0.04 |

In own `-O0`, the four constant operations add 16 instructions and 3 failed
forwards per iteration (67 to 83 instructions, 7 to 10 failed forwards), and
12.3 ns. If the 22.4 billion narrow constant operations executed in Lua each
caused one failed forward, they would cause about 42% of Lua's 53.5 billion
failed forwards, about a third of Lua's time gap. That is an upper estimate:
it assumes one failed reload per operation, which was not checked one by one.

**Zero-index `getelementptr`.** hcc emits one for every access to a union
member and for the decay of an array. The own back end translates it into
instructions and a temporary slot: the microbenchmark's union loop executes 2
more instructions per iteration, but takes only 0.07 ns more, because the
extra reload forwards normally. So zero GEPs add instructions (about 23
billion in Lua and 4 billion in DOOM if each extra one costs 2) but
little time.

**`always_inline` not honoured at own `-O0`.** hcc marks functions declared
`inline __attribute__((always_inline))` with `alwaysinline`. LLVM's `-O0`
pipeline and Clang inline them anyway; the own back end at `-O0` compiles
them as calls. In QuickJS, 1.82 billion instructions (4.3% of the program's
own `-O0` instructions) run in the bodies of such functions, `JS_NewInt32`
(797 million), `find_own_property` (659 million), `JS_NewInt64`,
`JS_NewFloat64` and `JS_NewBool` among them; in SQLite, 1.13 billion (4.4%),
mostly `sqlite3Get8byte`, `allocateSpace` and `sqlite3BSwap64`. Clang `-O0`
and the LLVM path execute none there. Each call also pays for argument
passing and for the callee's own `-O0` frame code.

**Small copies lowered to a C library call.** hcc copies structs and unions
with `llvm.memmove` (Clang's IR uses `llvm.memcpy`). LLVM's `-O0` turns a
small constant-size copy into loads and stores; the own back end calls
`memmove@PLT`, even for 4 or 8 bytes. Examples: DOOM's `cmap_to_fb` copies a
4-byte `struct color` 346 million times; Lua's `luaV_execute` copies 8-byte
`TValue`s 130 million times in `benchmarks`; QuickJS copies `JSValue`s.
Extra C library instructions at own `-O0` against Clang `-O0`: DOOM 4.86
billion (3.2% of DOOM's extra instructions), QuickJS 1.31 billion (4.0%), Lua
9.26 billion (1.9%), SQLite 0.02 billion. Static calls to `memcpy` or
`memmove` in the assembly: QuickJS 5,995 at own `-O0`, 80 through LLVM, 79
with Clang; SQLite 535, 461, 360; Lua 126, 31, 21; DOOM 52, 37, 28.

## Ranked problems

Shares are of the time gap between own `-O0` and Clang `-O0`, summed over
all program sets (535.6 s), unless a program is named. Stall shares use the
middle penalty, 5.28 ns. All of these change `-O0` output, so each needs the
owner's approval and a new frozen `-O0` baseline.

| Rank | Problem | Share of the time gap | Origin | Fix idea | Kind |
|---|---|---:|---|---|---|
| 1 | Narrow stores (`movl`, `movb`, `movw`) to 8-byte temporary slots, reloaded with `movq`: failed store forwards | about 84% overall (66-109% by program set, estimated) | Back end: it stores each temporary at its own width and reloads every slot with `movq`. Part is fed by the front end: unfolded narrow constant arithmetic, up to about a third of Lua's gap | Reload each temporary slot with the width it was stored with (`movl`/`movslq`, `movzbl`, `movzwl`), or keep the value in a register until its next use | Cheap better translation, suitable for `-O0` |
| 2 | Every IR temporary stored to a frame slot and reloaded soon after; other frame-slot traffic | most of the 12% extra-work share; 38% of extra instructions | Back end: literal translation with no register for temporaries | Keep a temporary in a register from its definition to its next use when nothing intervenes (a small cache of just-computed values), which also removes the stores behind rank 1 | Cheap better translation, suitable for `-O0`; full promotion of locals to registers is real optimisation, keep at `-O1` |
| 3 | Locals reached through the address of their `alloca`, kept in a frame slot and reloaded before each use | part of the extra-work share; 16.5% of extra instructions | Back end: every `alloca` gets a pointer slot, even for ordinary locals whose address is a fixed frame offset | Use `offset(%rbp)` directly for fixed allocas; keep the pointer slot only for variable-length arrays | Cheap better translation, suitable for `-O0` |
| 4 | Unfolded constant arithmetic in hcc's IR | up to about a third of Lua's gap (about 22% overall) through rank 1; little elsewhere | Front end: it emits operations on constants; the own back end does not fold them, LLVM's `-O0` does | Fold constant operands when the front end writes IR (N1570 6.6p2 allows it), or fold them in the own back end at `-O0` | Cheap better translation; in the front end it changes the IR that the LLVM path compiles too |
| 5 | `always_inline` functions called, not inlined, at own `-O0` | QuickJS about 4% and SQLite about 4% of own `-O0` instructions are in such bodies, plus call overhead; under 1% overall | Both: the front end marks them; the back end ignores the mark at `-O0` | Inline `alwaysinline` callees at `-O0` in the own back end | Cheap better translation, suitable for `-O0` |
| 6 | Small struct and union copies turned into `memmove` calls | 1.9-4.0% of extra instructions in Lua, DOOM and QuickJS; a few percent of their time at most | Both: the front end emits `llvm.memmove` for small copies; the back end calls the C library | Expand constant-size copies up to 16 or 32 bytes inline | Cheap better translation, suitable for `-O0` |
| 7 | Zero-index `getelementptr` in hcc's IR | instructions only (about 23 billion in Lua, 4 billion in DOOM, if each extra one costs 2); about 0.07 ns per occurrence measured | Front end: union member access and array decay; the back end translates it literally | Leave it out when all indices are zero, in the front end or the back end | Cheap better translation; little speed to gain |
| 8 | Constants moved into a register before use, `setcc` booleans stored and tested, extra jumps | about 9% of extra instructions; a few percent of time | Back end | Use immediate operands; branch on the comparison directly | Mostly cheap better translation; not a priority while rank 1 dominates |

Ranks 4 to 7 together explain part of ranks 1 and 2: the front end's extra IR
becomes extra temporaries, and narrow constant results become failed
forwards. Fixing rank 1 removes most of the time whatever its source.

## Recommendation

If the owner wants faster `-O0` code, the first change should be rank 1:
reload temporary slots at the width they were stored with. It is a small
change to the `-O0` translation, it removes most of the stalls, and it also
removes the host sensitivity described above. Ranks 2 and 3 would then remove
much of the extra work. Each changes `-O0` output, so each needs the owner's
approval and a new frozen baseline. The speed work planned before this
milestone is now M46 (renumbered when M42, this list's rank 1, was approved).

## Limitations

- No hardware counters: stall times are estimates from counted failed
  forwards and a microbenchmark, not measurements of stalled cycles. Other
  stalls (cache misses, branch mispredictions) are not separated; the small
  "rest" suggests they are not a large part of the gap.
- The failed-forward count is a lower bound (12-instruction window, no branch
  targets in between), but the implied penalties match the benchmark, so few
  are missed.
- The share of failed forwards caused by unfolded constant arithmetic is an
  upper estimate (one per narrow constant operation).
- The random sample is 19 YARPGen programs and one long Csmith program,
  because the Csmith campaign options make very short programs.
- Timings are from one host on one day. As the M9 comparison shows, own
  `-O0` ratios depend strongly on the host.
- One layout of each executable; code layout can change timings by a few
  percent.

## Tools

In `tools/prof/` (usage in `tools/prof/README.md`): `build_prog.py` (now
also builds `own-O0` and `clang-O0`, with Clang's `-O0` IR),
`o0_patterns.py`, `ir_dyn.py`, `o0_profile.py` (random sample, callgrind,
timing, report), `sfwd_bench.c`, `o0_fe_bench.c`, and tests in
`test_prof_tools.py`, now run in CI.

## References

1. ISO/IEC 9899:201x, committee draft N1570, 6.6 paragraph 2: "A constant
   expression can be evaluated during translation rather than runtime"
   (printed page 106).
   *Used for:* folding constant arithmetic in the front end is allowed.
2. LLVM Language Reference Manual, "`alloca` Instruction", "`llvm.memmove`
   Intrinsic", and "Function Attributes", `alwaysinline`: "This attribute
   indicates that the inliner should attempt to inline this function into
   callers whenever possible". https://llvm.org/docs/LangRef.html.
   *Used for:* the meaning of the `alloca`, `llvm.memmove` and
   `alwaysinline` found in hcc's IR.
3. GNU Compiler Collection manual, "Common Attributes", "Common Function
   Attributes", `always_inline`: "Generally, functions are not inlined unless
   optimization is specified. For functions declared inline, this attribute
   inlines the function independent of any restrictions that otherwise apply
   to inlining." https://gcc.gnu.org/onlinedocs/gcc/Common-Function-Attributes.html.
   *Used for:* `always_inline` asks for inlining even without optimisation.
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind". https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M31 to M39.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M31 to
   M39.)

Verification (2026-12-16): N1570 6.6p2 was checked in the N1570 PDF; the
LangRef and GCC manual wording was checked on the cited pages; the DOI,
title, authors, venue and pages of reference 5 were checked against Crossref.
No compiler source code was read; Clang's IR and assembly were read only as
compiler output.
