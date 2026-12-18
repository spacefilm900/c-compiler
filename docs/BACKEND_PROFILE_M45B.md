# M45b: `-O0` block-local register tracker and address-mode folding (base `90393af`)

## Question

After M45 ([BACKEND_PROFILE_M45.md](BACKEND_PROFILE_M45.md)), hcc's own
native back-end at `-O0` took 1.69 times as long as Clang `-O0` on Lua
(nine workloads together), 2.15x on SQLite, 1.81x on DOOM, 2.18x on
QuickJS and 1.82x on 20 random programs (32-workload geometric mean
1.78x), and ran 1.73 to 2.29 times as many instructions. The remaining
gap was dominated by temporary values stored to frame slots and reloaded
later in the same block, and by address calculations (`lea`, and copying
a pointer into `%rcx` before `(%rcx)`) that x86-64 memory operands could
express directly. The owner, Keith Haviland, approved this M45b scope on
2026-12-18: a block-local register tracker extending M43's `Carry`, and
address-mode folding in the same tracker, while keeping `-O1` output
100% byte-identical.

## Summary

- **Change.** All changes are in `src/backend/` and affect only `-O0`
  (every new path is gated on `!info.regalloc`):
  1. **Block-local register tracker** (new `o0_track.rs`, `isel.rs`):
     M43's single-instruction `Carry` becomes `O0Tracker`, a table that,
     within one basic block, maps SSA temporary slots and fixed `alloca`
     user variables to the caller-saved registers `%rax`, `%rcx`,
     `%rdx`, `%rsi`, `%rdi`, `%r8` and `%r9`. A use of a value still
     held in a register reads or copies that register instead of
     reloading the slot, including across intervening instructions that
     leave the register alone.
  2. **Write-through with lazy store dropping:** every temporary with at
     least one use is still stored to its slot when it is defined, so
     forgetting a register is always safe; the store is removed later
     only if every use of a temporary whose uses are all in its defining
     block was served from a register and nothing asked for its slot.
     Temporaries with no uses get no store. Fixed `alloca` variables are
     always stored through; a later load in the same block reuses the
     cached register.
  3. **Aliasing:** a fixed `alloca` whose address is used other than as
     the pointer of a plain load or store (address taken, passed to a
     call, stored, used by a phi, and so on) is marked aliased, and a
     store through a pointer forgets every aliased `alloca`. A store to
     an overlapping `%rbp`-relative location forgets the cached
     `alloca`s it overlaps, by the write's width.
  4. **Central clobber check:** every emitted instruction passes through
     `O0Tracker::on_ins` from `Gen::ins`, which forgets any tracked
     register the instruction writes, including implicit writes
     (`idiv`/`div`, `cqto`/`cltd`, one-operand `mul`/`imul`). Calls,
     `rep` string operations, `lock`/atomic instructions, `xchg`,
     branches, stack-pointer updates (dynamic `alloca` and stack
     restore), `#APP` inline assembly, directives and labels
     (`Gen::line`), and any mnemonic not on the allow-list clear the
     whole tracker. The tracker never crosses a block boundary, and phi
     edge copies in `edges()` run inside the predecessor's terminator,
     where the same check applies.
  5. **Address-mode folding** (`o0_track.rs`, reusing `addr::Mem`): a
     single-use `PtrOff` or `PtrIndex` in the same block whose only use
     is the pointer of a plain scalar load or store (or the base of
     another such chain) is not materialised with `lea`; its memory
     operand (`disp(%base)`, `(%base,%index,scale)` with scale 1, 2, 4
     or 8, `N(%rbp)`, or `sym+disp(%rip)` for a local non-TLS symbol) is
     kept as a pending operand and written into the load or store. A
     pointer already held in a tracked register is used directly as the
     base, without copying it to `%rcx`; loads and stores of local
     non-TLS symbols use `sym(%rip)` directly. Registers named by a
     pending operand are pinned so later instructions in the block do
     not reuse them. Excluded: TLS, external symbols reached through the
     GOT, displacements outside 32 bits (with a 16-byte margin), `x86_fp80`,
     `i128`/`i256`, atomic accesses and odd-width accesses.
- **Output.** Against `90393af` on the identity corpus (771 files: 728
  accepted, 43 rejected by both): hcc's own native back-end at `-O1` is
  **100% byte-identical** (728/728 identical, 0 differ, 0 accept-mismatch);
  `-O0` differs in 704 files (24 identical, 0 accept-mismatch).
- **Correctness.** All 18/18 gates pass. Csmith seeds 1 to 1,000 pass with
  0 candidate failures at both hcc's own native back-end `-O0` (909
  agreement, 91 reference timeouts) and `-O1` (909 agreement, 91 not
  comparable). YARPGen seeds 1 to 1,000 pass with 1,000/1,000 agreement at
  both native levels. Lua, SQLite, DOOM and QuickJS all pass at both
  `-O0` and `-O1` and give the same results as Clang.
- **Instructions.** Executed instructions (program and C library) of
  hcc's own native back-end at `-O0` fall by **28.3% to 37.6%** across all
  five program sets: Lua 230.88 to 159.54 billion (-30.9%), SQLite 12.69
  to 8.53 (-32.8%), DOOM 102.54 to 64.02 (-37.6%), QuickJS 18.44 to 13.22
  (-28.3%), and 20 random programs 67.55 to 46.00 (-31.9%). Against Clang
  `-O0`, the instruction ratio falls from 1.73–2.29x to **1.20–1.54x**.
- **Speed.** hcc's own native back-end at `-O0` is **1.36 to 1.72 times
  as fast** as after M45 on every program set: against Clang `-O0` it now
  takes **1.15x** on Lua (M45 in the same run: 1.70x, 1.48x faster),
  **1.39x** on SQLite (2.12x, 1.53x faster), **1.04x** on DOOM (1.79x,
  1.72x faster), **1.56x** on QuickJS (2.11x, 1.36x faster), and **1.27x**
  on the 20 random programs (1.83x, 1.45x faster). The 32-workload
  geometric mean falls from 1.75x to **1.19x** Clang `-O0` (LLVM path
  1.02x).

## The change

**1. Block-local register tracker (`o0_track.rs`, `isel.rs`).**
`Gen::load` asks the tracker whether the value is held in a register at
the width the value was stored with; on a hit it copies that register
(at the consumer's width rules) instead of reloading, and on a miss it
reloads the slot at its own width (M42) and records the destination
register as holding the value. `Gen::store_def` and `Gen::store_def_any`
record the register that wrote a temporary, with the text span of its
slot store. Register-aware patterns for loads, stores, integer binary
operations (including M45's immediate forms), comparisons, casts,
`PtrOff` and `PtrIndex` choose destination registers from the free
tracked registers, prefer to compute in place when the source's register
can be overwritten without losing another live value, and keep operands
in distinct registers when two operands would otherwise collide. Narrow
values and `i1` keep their own widths; copies use 32-bit moves for
values of 4 bytes or fewer.

Store removal happens at the end of each instruction
(`Gen::end_o0_inst`): spans are removed from the end of the output
backwards so earlier spans stay valid, and remaining spans are shifted.
`Gen::slot` records any request for a temporary's slot, which cancels a
pending removal, so a pattern that reads a slot directly never loses the
store that wrote it. Values read as phi inputs, and values used in
another block, are never candidates for removal.

**2. Fixed `alloca` caching.** A plain non-volatile load of a scalar of
at most 8 bytes from a fixed `alloca` records the loaded register; a
later load of the same width in the block copies it. A plain store
records the stored register. `i1`, `volatile`, atomic, pair and
odd-width accesses are not cached.

**3. Clobber analysis.** `on_ins` parses one AT&T instruction: it
recognises the tracked registers in every width spelling, treats
instructions that only read operands or write flags (`cmp`, `test`,
`push`, ...) as leaving the tracker alone, handles implicit writers, and
clears everything for control flow, calls, string and atomic operations
and anything unrecognised. Unit tests in `o0_track.rs` cover the
hazards.

**4. Address-mode folding.** `o0_ptr_off` and `o0_ptr_index` first try
`o0_try_fold_ptr`, which checks the base (fixed `alloca`, local symbol,
tracked pointer, or a chained pending operand) and index, the
displacement limits, and `o0_can_fold_ptr`: exactly one use, in the same
block, as the pointer of a plain scalar non-atomic load or store (or of
another single-use `PtrOff`), and, when the operand names registers,
only intervening instructions that go through the register-aware `-O0`
patterns and cannot clobber pinned registers. Only after these checks
does it load an untracked base or index into a register. If the folded
pointer is ever needed as a value, `o0_load_val` materialises it with
one `lea`.

## Tests

- **Unit tests** (`src/backend/o0_track.rs`, `src/backend/codegen_tests.rs`):
  tracker tests for clearing only the written register, full clears on
  calls, `rep movsb`/`rep stosb`, `lock cmpxchg`, `xchg`, string moves
  and `%rsp` updates, implicit `%rax`/`%rdx` writes, pointer stores
  forgetting only aliased `alloca`s, overlapping `%rbp` stores, and
  store-span shifting with slot-read cancellation. New codegen tests
  `m45b_o0_alloca_aliasing_and_hazards` (aliased vs non-aliased
  `alloca`, inline assembly between definition and use, dead temporary)
  and `m45b_o0_address_folding_and_exclusions` (`disp(%base)`,
  `(%base,%index,4)`, local `sym(%rip)`, and the exclusions for GOT,
  TLS, >32-bit offsets, atomics and `i24`). Existing `-O0` assembly
  assertions were updated where M45b changed the register or removed a
  store or reload; the M42 narrow-reload test now places a call between
  definitions and uses so the reloads still happen.
- **Program test** (`tests/backend/m45b_o0_tracker.c`, header-free):
  `alloca` aliasing through pointers, calls, division and remainder,
  variable shifts, inline assembly, `memcpy`/`memset`, struct member and
  array indexing (address folding), local globals, and loops with phi
  values; gives the same output as Clang at both `-O0` and `-O1`.
- **Gates** (`scripts/backend_gates.py --identity-expect-o0-change
  --program-opt O0 --program-opt O1 --yarpgen-count 1000 --jobs 6`,
  2026-12-18 08:59 to 10:04 Europe/London): **18/18 OK**, including
  `ci-form` (686/686 unit tests, `fmt`, `clippy`), `cargo-release`,
  `harness-own-o0` / `harness-llvm` / `harness-own-o1` (231/231 each),
  `torture-own-o0` / `torture-own-o1` (0 unexpected), `csmith-ci-own-o0` /
  `o1` (0 unexpected), `abi-fuzz` (1,000/1,000), `constfold`,
  `lua`, `sqlite`, `doom`, `quickjs` (all PASS), `o0-identity`
  (728/728 `-O1` byte-identical, 704 `-O0` differ, 0 accept-mismatch),
  `csmith-campaign` at `own-O1` (909 agreement, 0 candidate failures, 91
  not comparable), and `yarpgen` (1,000/1,000 agreement at both `-O0`
  and `-O1`, 0 candidate failures).
- **Csmith at hcc's own native back-end `-O0`** (seeds 1 to 1,000,
  `tools/csmith_campaign.py --backend own`, two shards): **909 agreement**,
  91 reference timeouts, **0 candidate failures**.

## Method

Same host, tools and 32 workloads as M41 to M45. Host: Intel Xeon
(8 vCPUs, virtual machine, no hardware performance counters — any stall
discussion is an estimate from callgrind, not PMU counters). Quiet timing
ran on 2026-12-18 10:36 to 10:44 (Europe/London) with no other jobs
running, pinned to CPU 7, five interleaved runs per build per workload in
rotating order, median CPU time (`wait4`). Four builds per workload: M45
`own-O0-base`, M45b `own-O0`, `llvm-O0` (unchanged) and `clang-O0`
(Debian clang 19.1.7). No sample was more than 1.5 times its median, and
every run of every build produced the same output with the same exit
status (DOOM's timedemo exits 255 for every build, as before).

## Timing

**Sums per program set** (sums of per-workload medians; ratios of sums):

| Program set | own native -O0 M45 (s) | own native -O0 M45b (s) | LLVM -O0 (s) | Clang -O0 (s) | own / Clang M45 | own / Clang M45b | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lua (9) | 16.23 | 10.99 | 9.21 | 9.56 | 1.70x | 1.15x | 1.48x |
| SQLite | 1.10 | 0.72 | 0.56 | 0.52 | 2.12x | 1.39x | 1.53x |
| DOOM | 6.85 | 3.99 | 3.74 | 3.83 | 1.79x | 1.04x | 1.72x |
| QuickJS | 1.72 | 1.26 | 1.06 | 0.81 | 2.11x | 1.56x | 1.36x |
| Random (20) | 5.98 | 4.14 | 3.41 | 3.27 | 1.83x | 1.27x | 1.45x |

- **Real programs + Csmith:** Lua `benchmarks` 1.35x faster (1.42x ->
  1.05x Clang), Lua `tables` 1.61x (1.99x -> 1.23x), Lua `objects`
  1.69x (2.11x -> 1.25x), SQLite 1.53x (2.12x -> 1.39x), DOOM 1.72x
  (1.79x -> 1.04x), QuickJS 1.36x (2.11x -> 1.56x), Csmith `20802273`
  1.32x (2.16x -> 1.64x).
- **Geometric means vs Clang `-O0`:** Lua (9 workloads) 1.63x -> 1.12x;
  Random (20 workloads) 1.78x -> 1.20x; all 32 workloads 1.75x -> 1.19x
  (LLVM path 1.02x).
- **YARPGen:** unlike M45, every one of the 19 YARPGen programs is faster
  than M45 (1.27x to 1.63x), so the M45 `checksum` layout effect is not
  visible here.

## Instructions

Executed instructions (billions, program and C library, Callgrind):

| Program set | own native -O0 M45 (B) | own native -O0 M45b (B) | change | Clang -O0 (B) | own / Clang M45 | own / Clang M45b |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9) | 230.88 | 159.54 | -30.9% | 133.10 | 1.73x | 1.20x |
| SQLite | 12.69 | 8.53 | -32.8% | 5.54 | 2.29x | 1.54x |
| DOOM | 102.54 | 64.02 | -37.6% | 50.55 | 2.03x | 1.27x |
| QuickJS | 18.44 | 13.22 | -28.3% | 9.05 | 2.04x | 1.46x |
| Random (20) | 67.55 | 46.00 | -31.9% | 32.14 | 2.10x | 1.43x |

Pattern changes inside the program binaries (`o0_patterns.py`), billions
of executed instructions, M45 -> M45b:
- `reload_fwd`: Lua 37.18 -> 8.60, SQLite 1.58 -> 0.29, DOOM 19.23 ->
  2.99, QuickJS 2.66 -> 0.90, Random 11.91 -> 2.63.
- `temp_store_local`: Lua 28.89 -> 8.09, SQLite 1.04 -> 0.27, DOOM 19.27
  -> 3.01, QuickJS 2.05 -> 0.81, Random 10.84 -> 2.56.
- `lea`: Lua 15.67 -> 4.48, SQLite 0.85 -> 0.20, DOOM 6.70 -> 2.08,
  QuickJS 1.55 -> 0.67, Random 3.78 -> 1.29.
- `mov_rr`: Lua 21.77 -> 17.68, SQLite 1.37 -> 0.76, QuickJS 1.51 ->
  1.28; Random rises slightly, 4.46 -> 4.78 (register copies that replace
  reloads).
- `slot_store` and `slot_load` (user variables and spills) fall on most
  sets; DOOM `slot_store` rises 7.40 -> 8.33.

## What remains

hcc's own native back-end at `-O0` is now 1.04x to 1.56x Clang `-O0` on
the real programs (DOOM 1.04x, Lua 1.15x, SQLite 1.39x, QuickJS 1.56x).
The tracker works within one block only; values reloaded across block
boundaries still go through their slots, and QuickJS and SQLite remain the
furthest from Clang. The next planned step is M46 (`-O1` speed work);
whether to spend more on cross-block `-O0` allocation is for the owner to
decide.

## References

1. Intel Corporation. *Intel 64 and IA-32 Architectures Software
   Developer's Manual*, Volume 1, section 3.7.5, "Specifying an Offset";
   Volume 2: Instruction Set Reference (`LEA`, `MOV`, `MOVZX`,
   `MOVSX`, `IDIV`, `DIV`, `CWD/CDQ/CQO`).
   *Used for:* memory-operand forms and displacement limits, and the
   implicit register writes of division and sign extension.
2. Advanced Micro Devices. *AMD64 Architecture Programmer's Manual*,
   Volume 1, section 1.4.2, addressing modes.
   *Used for:* memory-operand forms.
3. System V Application Binary Interface, *AMD64 Architecture Processor
   Supplement*: section 3.2.1 (the direction flag is clear on function
   entry) and section 3.2.3 (caller-saved registers).
   *Used for:* which registers a call may overwrite, and `rep` string
   operations.
4. LLVM Project. *LLVM Language Reference Manual*: `getelementptr`,
   `load`, `store`, `phi`. https://llvm.org/docs/LangRef.html.
   *Used for:* the semantics of address arithmetic, volatile accesses and
   phi edge copies.
5. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M41 to M45.)
6. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M41
   to M45.)
