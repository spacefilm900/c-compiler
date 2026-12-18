# M45: `-O0` direct compare-and-branch, immediates, inline small copies, `alwaysinline`, and fall-through jumps (base `a02795d`)

## Question

After M44 ([BACKEND_PROFILE_M44.md](BACKEND_PROFILE_M44.md)), hcc's own
native back-end at `-O0` took 1.7 times as long as Clang `-O0` (geometric
mean over 32 workloads; 1.9x on Lua, 2.6x on SQLite, 2.1x on DOOM, 2.6x on
QuickJS, and 1.8x on 20 random programs) and ran 2.12 to 2.68 times as many
instructions. Five low-risk back-end items remained from M41's ranked list:
fusing an `icmp` feeding its block's conditional branch, encoding small
integer constants as immediate operands instead of loading them into `%rcx`,
inlining small fixed-size memory copies/fills (`memcpy`, `memmove`,
`memset`, `byval`, and aggregate zero stores), honouring `alwaysinline` at
`-O0`, and omitting redundant fall-through `jmp` instructions. The owner,
Keith Haviland, approved this five-item M45 scope on 2026-12-18 while
keeping `-O1` output 100% byte-identical.

## Summary

- **Change.** All changes are in `src/backend/` and affect only `-O0`:
  1. **Branch directly on comparisons** (`addr.rs`, `isel.rs`): reuse
     `icmp_feeds_condbr` at `-O0` (using `o0_uses`), omitting `setcc`,
     slot store, and `testb $1`, while preserving `Carry` interaction with
     `edges()` and keeping `i128`/`i256` excluded.
  2. **Immediate operands** (`isel.rs`, `direct.rs`): encode signed
     32-bit-fitting constants directly in `add`, `sub`, `and`, `or`,
     `xor`, `imul`, shifts (`0 <= count < width`), `cmp`/`test`, and
     non-atomic integer/pointer stores (`mov $imm, mem`), guarding odd-width
     types, signed `i1` comparisons, and `sub` operand order.
  3. **Inline small constant-size copies and fills** (`call.rs`,
     `memops.rs`): enable `inline_mem` (`memcpy`/`memset` <= 64 B,
     overlap-safe `memmove` <= 56 B with all loads before any store),
     `inline_byval` (<= 128 B), and `inline_zero` (<= 128 B) at `-O0`,
     keeping volatile operations on `rep movsb`/`rep stosb`.
  4. **Honour `alwaysinline` at `-O0`** (`opt/inline.rs`, `opt/mod.rs`):
     add `inline::run_always_inline` and call it for `Passes::NONE`,
     hoisting entry `alloca`s into the caller's entry block, guarding
     recursion/SCCs and `setjmp` callers, and dropping unreferenced
     `internal`/`private`/`available_externally` `alwaysinline` helpers
     while keeping bodies that still have an uninlined site.
  5. **Fall-through `jmp` elimination** (`emit.rs`): set
     `fall_through = true` at `-O0` as well as `-O1`.
- **Output.** Against `a02795d` on the identity corpus (770 files: 727
  accepted, 43 rejected by both): hcc's own native back-end at `-O1` is
  **100% byte-identical** (727/727 identical, 0 differ, 0 accept-mismatch);
  `-O0` differs in 684 files (43 identical, 0 accept-mismatch).
- **Correctness.** All 18/18 gates pass. Csmith seeds 1 to 1,000 pass with
  0 candidate failures at both hcc's own native back-end `-O0` (909
  agreement, 91 reference timeouts) and `-O1` (909 agreement, 91 not
  comparable). YARPGen seeds 1 to 1,000 pass with 1,000/1,000 agreement at
  both native levels. Lua, SQLite, DOOM, and QuickJS all pass at both `-O0`
  and `-O1` and give the same results as Clang.
- **Instructions.** Executed instructions (program and C library) of hcc's
  own native back-end at `-O0` fall by **14.5% to 22.3%** across all five
  program sets: Lua 282.77 to 230.88 billion (-18.3%), SQLite 14.84 to
  12.69 (-14.5%), DOOM 126.79 to 102.54 (-19.1%), QuickJS 23.74 to 18.44
  (-22.3%), and 20 random programs 81.03 to 67.55 (-16.6%). Against Clang
  `-O0`, the instruction ratio falls from 2.12–2.68x to **1.73–2.29x**.
- **Speed.** On all four real programs and Csmith, hcc's own native back-end
  at `-O0` is **1.13 to 1.25 times as fast** as after M44: against Clang
  `-O0` it now takes **1.69x** on Lua (M44: 1.93x, 1.14x faster),
  **2.15x** on SQLite (2.68x, 1.25x faster), **1.81x** on DOOM (2.12x,
  1.17x faster), **2.18x** on QuickJS (2.67x, 1.23x faster), and **2.10x**
  on Csmith `20802273` (2.37x, 1.13x faster). On the 19 YARPGen random
  programs, total wall-clock time is slightly slower (0.99x across the 20
  random programs together, geometric mean 1.70x to 1.81x vs Clang `-O0`)
  despite 16.6% fewer executed instructions; isolating `driver.o` vs
  `func.o` on `yarpgen-40` shows the slowdown is entirely in `checksum()`
  (a 4-nested loop calling `hash@PLT` bound by store-forwarding and code
  layout on this Xeon VM). Because the 19 YARPGen programs make up 19 of
  the 32 workloads, the unweighted 32-workload geometric mean stays at
  1.78x Clang `-O0` even as the four real programs improve from 1.93–2.68x
  to 1.69–2.18x.

## The change

**1. Direct compare-and-branch (`addr.rs`, `isel.rs`).**
`Gen::icmp_feeds_condbr` no longer returns `false` when `!self.info.regalloc`;
at `-O0` it checks `self.o0_uses` instead of `self.uses`. `i128` and `i256`
remain excluded. In `Gen::term`, the `-O1` `direct_cmp_plan` shortcut is
explicitly guarded on `self.info.regalloc`, and the fused `emit_icmp_cmp`
is wrapped in `begin_carry_drop` / `end_carry_drop` at `-O0`. If `edges()`
emits phi copies, `self.out.len() != c.end` invalidates any prior `Carry`;
if a compared value is also read on a phi edge, `o0_uses >= 2` keeps its
slot store intact.

**2. Immediate operands (`isel.rs`, `direct.rs`).**
All new immediate paths are gated on `!self.info.regalloc` so `-O1`
fallback paths stay byte-identical. `Gen::o0_imm` accepts plain 1-, 2-, 4-,
and 8-byte integer or pointer constants (`Val::Int`, `Null`, `Zero`,
`Undef`, `Poison`) whose sign-extended value fits in `i32`, masking `i1`
to 0 or 1 and excluding odd widths (`odd_bits(ty).is_some()`) and pairs.
- `Gen::o0_bin_imm` handles commutative `add`/`and`/`or`/`xor` (either
  operand constant), non-commutative `sub` (RHS constant only), commutative
  `imul` (non-`i1`, widened to `max(bytes, 2)`), and shifts (`shl`/`lshr`/`ashr`
  for non-`i1` when `0 <= count < 8 * bytes`; count 0 omits the shift).
- `Gen::emit_icmp_cmp` handles either operand constant (swapping the
  condition via `direct::swap_cc` when the LHS is constant, and emitting
  `test` for comparison with 0), excluding signed `i1` comparisons so
  `negb` normalisation is preserved.
- `Op::Store` (non-atomic, non-`f80`, `mem_bytes == bytes`) emits
  `mov{b,w,l,q} $imm, addr` directly into a fixed `alloca` (`folded_addr`)
  or `(%rcx)`.

**3. Inline small fixed-size memory operations (`call.rs`, `memops.rs`).**
`call.rs` now calls `memops::inline_mem` at `-O0` as well as `-O1` when
`memops::inline_len` accepts the intrinsic (`memcpy` and `memset` <= 64 B,
`memmove` <= 56 B with all chunks loaded into `%xmm0`/`%xmm1`/`%rax`/`%rcx`/`%rdx`
before any store). `zero_inline` and `byval_inline` in `memops.rs` likewise
drop the `self.info.regalloc` guard (<= 128 B). Volatile intrinsics and
volatile aggregate zero stores remain on `rep movsb` / `rep stosb`.

**4. `alwaysinline` at `-O0` (`opt/inline.rs`, `opt/mod.rs`).**
`inline::run_always_inline` fast-paths out when a module has no
`alwaysinline` definition. Otherwise it runs the existing bottom-up Tarjan
SCC inliner in `always_only` mode, accepting only `alwaysinline` callees
within `ALWAYS_MAX`, hoisting entry-block fixed `alloca`s into the caller's
entry block so loops do not grow the stack, refusing recursion/SCC edges
and non-small-leaf inlining into `setjmp` callers, and removing only
unreferenced `alwaysinline` helpers (`internal`, `private`, or
`available_externally`) so ordinary unused `static` functions are left
alone and any `available_externally` callee with an uninlined site keeps
its local copy in `emit.rs`. `opt::run` invokes `run_always_inline` for
`Passes::NONE` and verifies every defined function when anything changed.

**5. Fall-through `jmp` elimination (`emit.rs`).**
`emit::module` sets `fall_through = true` unconditionally instead of
`passes.dce`.

## Tests

- **Unit tests** (`src/backend/codegen_tests.rs`, `src/backend/opt/tests.rs`):
  added `m45_o0_immediates_and_edge_cases` (32-bit vs >32-bit immediates,
  `sub` operand order, shifts, immediate stores to `alloca` and pointer),
  `m45_o0_fused_icmp_odd_width_signed_i1_and_phi_edges` (signed `i1` `negb`
  guard, `i24` normalisation, fused `icmp` keeping slot store for phi edge),
  `m45_o0_inline_memmove_and_volatile_rep` (56 B overlap-safe `memmove`
  with all loads before first store, 57 B library call, volatile
  `memcpy`/`memset` staying `rep`), and `m45_alwaysinline_runs_at_o0_with_guards`
  (`alwaysinline` inlined at `Passes::NONE`, ordinary `static` untouched,
  entry `alloca` hoisted before loop, recursion/SCC and `setjmp` guards,
  `available_externally` cleanup vs retention). Updated 10 existing `-O0`
  assembly assertions that checked pre-M45 output.
- **Program test** (`tests/backend/m45_o0.c`): end-to-end test covering
  overlapping forward/backward inline `memmove` (4 to 56 B, through
  `__builtin_memmove` with a constant length) and library `memmove`
  (57 B and run-time lengths), 32-bit and >32-bit
  immediates, `sub` order, shifts, fused compare with phi edge, and
  `always_inline` in loops, recursion, and `setjmp` callers; gives the
  same output as Clang at both `-O0` and `-O1`.
- **Gates** (`scripts/backend_gates.py --identity-expect-o0-change
  --program-opt O0 --program-opt O1 --yarpgen-count 1000 --jobs 6`,
  2026-12-18 00:26 to 01:35 Europe/London): **18/18 OK**, including
  `ci-form` (678/678 unit tests, `fmt`, `clippy`), `cargo-release`,
  `harness-own-o0` / `harness-llvm` / `harness-own-o1` (231/231 each),
  `torture-own-o0` / `torture-own-o1` (0 unexpected), `csmith-ci-own-o0` /
  `o1` (0 unexpected), `abi-fuzz` (1,000/1,000), `constfold` (1,266
  agreement, 734 invalid), `lua`, `sqlite`, `doom`, `quickjs` (all PASS
  at both `-O0` and `-O1`), `o0-identity` (727/727 `-O1` byte-identical,
  684 `-O0` differ, 0 accept-mismatch), `csmith-campaign` at `own-O1`
  (909 agreement, 0 candidate failures, 91 not comparable), and `yarpgen`
  (1,000/1,000 agreement at both `-O0` and `-O1`, 0 candidate failures).
- **Csmith at hcc's own native back-end `-O0`** (seeds 1 to 1,000,
  `tools/csmith_campaign.py --backend own`, two shards): **909 agreement**,
  91 reference timeouts, **0 candidate failures**.

## Method

Same host, tools, and 32 workloads as M41 to M44. Host: Intel Xeon
(8 vCPUs, virtual machine, no hardware performance counters — any stall
discussion below is an estimate from callgrind and isolated timings, not
PMU counters). Quiet timing ran on 2026-12-18 01:35 to 01:44 (Europe/London)
with all other jobs finished, pinned to CPU 7, five interleaved runs per
build per workload in rotating order, median CPU time (`wait4`). Four
builds per workload: M44 `own-O0-base`, M45 `own-O0`, M44 `llvm-O0`
(unchanged), and `clang-O0` (Debian clang 19.1.7). Three individual
samples out of 640 were >1.5x their median (`yarpgen-26` clang,
`yarpgen-30` base and clang); all medians were clean and all runs ended
with the same status and output.

## Timing

**Sums per program set** (sums of per-workload medians; ratios of sums):

| Program set | own native -O0 M44 (s) | own native -O0 M45 (s) | LLVM -O0 (s) | Clang -O0 (s) | own / Clang M44 | own / Clang M45 | speed-up |
|---|---:|---:|---:|---:|---:|---:|---:|
| Lua (9) | 18.59 | 16.33 | 9.29 | 9.64 | 1.93x | 1.69x | 1.14x |
| SQLite | 1.39 | 1.11 | 0.56 | 0.52 | 2.68x | 2.15x | 1.25x |
| DOOM | 8.08 | 6.92 | 3.73 | 3.82 | 2.12x | 1.81x | 1.17x |
| QuickJS | 2.14 | 1.75 | 1.06 | 0.80 | 2.67x | 2.18x | 1.23x |
| Random (20) | 5.59 | 5.66 | 3.22 | 3.10 | 1.80x | 1.82x | 0.99x |

- **Real programs + Csmith:** Lua `benchmarks` 1.24x faster (1.73x -> 1.39x
  Clang), Lua `math` 1.16x (1.58x -> 1.36x), Lua `tables` 1.12x (2.22x ->
  1.98x), SQLite 1.25x (2.68x -> 2.15x), DOOM 1.17x (2.12x -> 1.81x),
  QuickJS 1.23x (2.67x -> 2.18x), Csmith `20802273` 1.13x (2.37x -> 2.10x).
- **Geometric means vs Clang `-O0`:** Lua (9 workloads) 1.77x -> 1.65x;
  Random (20 workloads) 1.70x -> 1.81x; all 32 workloads 1.78x -> 1.78x
  (LLVM path 1.02x).
- **YARPGen anomaly.** Despite 16.6% fewer executed instructions on the 20
  random programs, 18 of the 19 YARPGen programs ran 2% to 13% slower.
  Swapping object files and functions on `yarpgen-40` isolates the entire
  difference to `checksum()` in `driver.o` (0.487 s -> 0.527 s; `init`
  and `hash` are unchanged). `checksum()` is a sequence of 4-nested loops
  calling `hash@PLT` whose critical path is store-to-load forwarding in
  `hash()` and index arithmetic; shrinking the loop body changes code
  alignment in `driver.o` (partial recovery with `-malign-branch-boundary=32`
  from 0.585 s to 0.557 s). Because this VM has no PMU counters, exact
  front-end stall attribution is not directly measurable.

## Instructions

Executed instructions (billions, program and C library, Callgrind):

| Program set | own native -O0 M44 (B) | own native -O0 M45 (B) | change | Clang -O0 (B) | own / Clang M44 | own / Clang M45 |
|---|---:|---:|---:|---:|---:|---:|
| Lua (9) | 282.77 | 230.88 | -18.3% | 133.10 | 2.12x | 1.73x |
| SQLite | 14.84 | 12.69 | -14.5% | 5.54 | 2.68x | 2.29x |
| DOOM | 126.79 | 102.54 | -19.1% | 50.55 | 2.51x | 2.03x |
| QuickJS | 23.74 | 18.44 | -22.3% | 9.05 | 2.62x | 2.04x |
| Random (20) | 81.03 | 67.55 | -16.6% | 32.14 | 2.52x | 2.10x |

Pattern reductions inside the program binaries (`o0_patterns.py`):
- `imm_via_reg`: -88.1% (DOOM) to -100.0% (Lua, 17.25 B -> 0.00 B).
- `setcc_bool`: -72.8% (Lua) to -98.0% (DOOM, 6.47 B -> 0.13 B).
- `jmp`: -57.7% (Random) to -69.4% (SQLite).
- `frame_call`: -5.1% (SQLite), -12.8% (Lua), -13.4% (DOOM), -19.2%
  (QuickJS, combining `alwaysinline` and inline small `memcpy`/`memset`).

## What remains

The remaining gap between hcc's own native back-end at `-O0` (1.69–2.18x
Clang `-O0` on real programs; 1.73–2.29x instructions) and Clang `-O0` is
dominated by per-block temporary spills/reloads (`temp_store_local` +
`reload_fwd` + `slot_load`) and unmerged addressing modes, which were held
back as an optional M45b so the owner can decide between M45b and moving
straight to M46 (`-O1` speed).

## References

1. Intel Corporation. *Intel 64 and IA-32 Architectures Software Developer's
   Manual*, Volume 2: Instruction Set Reference, A-Z (sections `ADD`,
   `AND`, `CMP`, `IMUL`, `Jcc`, `MOV`, `MOVDQU`, `OR`, `PXOR`,
   `SAL/SAR/SHL/SHR`, `SUB`, `TEST`, `XOR`).
   *Used for:* immediate sign-extension rules for 64-bit ALU and `MOV`
   instructions, `TEST` flag equivalence to `CMP $0`, shift-count width
   rules, and SSE2 `MOVDQU`/`PXOR`.
2. LLVM Project. *LLVM Language Reference Manual*: `alwaysinline` function
   attribute, `available_externally` linkage, `llvm.memcpy`/`llvm.memmove`/
   `llvm.memset` intrinsics, and `icmp`.
   https://llvm.org/docs/LangRef.html.
   *Used for:* `alwaysinline` and `available_externally` semantics and
   volatile/overlap rules for memory intrinsics.
3. Robert Tarjan. "Depth-First Search and Linear Graph Algorithms". *SIAM
   Journal on Computing*, 1(2), 1972, pages 146-160.
   doi:10.1137/0201010.
   *Used for:* bottom-up strongly connected components for recursion-safe
   inlining (reused from `opt/inline.rs`).
4. Josef Weidendorfer and the Valgrind Developers. *Valgrind User Manual*,
   release 3.24.0, chapter 6, "Callgrind".
   https://valgrind.org/docs/manual/cl-manual.html.
   *Used for:* executed instruction counts. (As in M41 to M44.)
5. Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney.
   "Producing Wrong Data Without Doing Anything Obviously Wrong!". ASPLOS
   XIV, 2009, pages 265-276. doi:10.1145/1508244.1508275.
   *Used for:* interleaved, rotated timing runs and medians. (As in M41 to
   M44.)
