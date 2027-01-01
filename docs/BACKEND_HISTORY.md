# Back-end history

These notes record each round of work on hcc's own native back-end before version 2.0.0: what changed, and how much faster or smaller the code became, measured against Clang. They were moved here unchanged from the changelog, so they use the project's internal milestone names (M40 to M59) and technical terms. For a plain summary of what changed, see the [changelog](../CHANGELOG.md).

### Changed

- Step 25, seventh pull request: a new test builds real, significant open source projects unchanged with hcc, using their own build systems (a plain Makefile, configure, CMake or Meson). It checks that each project's own tests give the same results as when it is built with Clang. The projects are One True AWK, Lua, QuickJS, libjpeg, zlib, cJSON, Expat and lz4. A short set runs on every pull request, and the full set runs every week on Linux and macOS, with the three CMake projects also on Windows. These builds found gaps in hcc that are now fixed. hcc accepts `-fsigned-char` and `-funsigned-char`, and on macOS `-arch`, `-dynamiclib`, `-install_name`, `-compatibility_version` and `-current_version`. The GNU `__sync` and `__atomic` built-in functions now also work with `-std=c11`, and stack protection now works in shared libraries on Arm Linux.
- Step 25, sixth pull request: hcc can write dependency files for `make` with `-MD` and `-MMD`, and supports `-M`, `-MM`, `-MF`, `-MT`, `-MQ` and `-MP`, with either back-end.
- Step 25, fifth pull request: hcc accepts common `-f` options found in build scripts, such as `-fPIC`, `-fwrapv` and `-fno-strict-aliasing`, and refuses `-fno-PIC` and `-no-pie`. `-fvisibility=` and the `visibility` attribute work with either back-end. `-fstack-protector` options work with LLVM and are refused with `--backend=hcc`. The QuickJS tests build their native modules with hcc's own native back-end.
- Step 25, fourth pull request: `-std=gnu11` is now the default. hcc now accepts common GCC warning options, `-g` (with no effect yet) and other `-std=` settings. It can read source from standard input and options from a file, and it answers the questions build tools ask about the compiler. `-c` also works on assembly files.
- Step 25, third pull request: hcc now works like `cc` by default. `hcc a.c` builds `a.out` (`a.exe` on Windows), and `--dump-ir` writes LLVM IR. `-c` and `-S` choose their own output names and accept several files. `--link` still works. `--help`, `--version` and the documentation describe the new commands.
- Step 25, second pull request: `--backend=own` is renamed `--backend=hcc`.
  The old name still works but isn't shown to users. The test scripts
  pass the new name to hcc, and text for users no longer calls the
  back-end experimental. The README and the user guide now describe
  hcc's own native back-end, and outdated statements in the developer
  documents are corrected. Generated code and default behaviour are
  unchanged.
- Step 25, first pull request: internal callers (harness, tools, scripts,
  workflows, and integration tests) now pass `--dump-ir` when requesting
  LLVM IR and `-std=c11` where they rely on strict C11, with no change to
  `hcc`'s default behaviour. Unmodified adversarial kits are driven through
  `tools/hcc_ir_wrapper.sh`.

### Added

- Step 21 is complete. The install instructions in the user guides give
  commands for each platform, for the release archives and for builds
  from source, and [docs/LLVM_LIBRARY.md](LLVM_LIBRARY.md) summarises
  the test results across platforms.
- Release archives bundle LLVM 22.1.8 and its compiler runtime in
  `lib/llvm`, with their licences, so `hcc --link`, `-c` and `-S` need no
  separate LLVM or Clang installation. `HCC_LLVM` still overrides the
  bundled library. See [docs/RELEASING.md](RELEASING.md).

- Step 21, fourth milestone: on Windows x64, `hcc --link`, `hcc -c` and
  `hcc -S` build programs, COFF objects and assembly through the LLVM
  library (`LLVM-C.dll`) without Clang, for MinGW-w64 and MSVC. Windows
  headers accept redefined macros and Microsoft anonymous members, and
  MinGW-w64's `<windows.h>` compiles in `-std=gnu11`.
- Step 21, third milestone: on macOS (Apple Silicon and Intel), `hcc --link`,
  `hcc -c` and `hcc -S` build programs, Mach-O object files and assembly
  through the LLVM library (`libLLVM.dylib`, usually from Homebrew) and the
  system linker `ld`, without Clang. The SDK comes from `-isysroot`,
  `$SDKROOT` or `xcrun`, as before. `--llvm-driver=clang` or `HCC_CLANG`
  keeps the Clang driver, which is also the fallback when libLLVM or the
  SDK is missing. Added `#pragma pack` (`pack(n)`, `pack()`, `pack(0)`,
  `push`/`pop` with optional identifiers, including integer-constant spellings such as `0x1` and `1U`, and packed bit-fields laid out as Clang lays them out) so macOS SDK headers such as
  `<mach/message.h>` lay out packed structs as expected, and mapped `-Os`
  and `-Oz` onto `default<O2>` with `optsize` / `minsize` function
  attributes for LLVM 21+ compatibility. See [docs/LLVM_LIBRARY.md](LLVM_LIBRARY.md).

- Step 21, second milestone: on AArch64 Linux, `hcc --link`, `hcc -c` and
  `hcc -S` build programs, object files and assembly through the LLVM
  library and the system linker, without Clang, as on x86-64 Linux.
  Between x86-64 and AArch64 Linux, `-c` and `-S` can write code for the
  other architecture, and `--llvm-driver=library` cross-links with the
  cross linker and libraries. A plain cross `--link` still uses Clang.
  See [docs/LLVM_LIBRARY.md](LLVM_LIBRARY.md).

- Step 21, first milestone: on x86-64 Linux, `hcc --link` builds programs
  through the LLVM library (`libLLVM` 18 or newer, loaded at run time) and
  the system linker `ld`, without Clang. `hcc -c` writes an object file and
  `hcc -S` writes assembly the same way. `--llvm-driver=clang` or `HCC_CLANG`
  keeps the Clang driver, which remains the fallback and the path on other
  targets. `harness/run_tests.py --backend llvm-library` tests it. See
  [docs/LLVM_LIBRARY.md](LLVM_LIBRARY.md).

- Pull-request CI for hcc's own native back end at `-O2`: a new job,
  "own back end -O2 (step 18)", in `.github/workflows/ci.yml` runs on every
  pull request into `own-backend`, in parallel with the required
  "own back end (step 18)" job. It runs the differential harness, the GCC
  torture execute tests, the 40 fixed Csmith seeds and YARPGen seeds 1 to
  50 at own `-O2`, then builds Lua, SQLite, DOOM, QuickJS (with test262),
  zlib and One True AWK with hcc's own native back end at `-O2` and checks
  that each gives the same results as Clang `-O2`. The `-O0` and `-O1`
  checks are unchanged. The harnesses now accept own `-O2`
  (`--own-opt O2`, or `--backend own --opt O2`); `harness/run_zlib.py` and
  `harness/run_onetrueawk.py` gained `--backend own`. No compiler source
  changed. See [docs/BACKEND_TESTING.md](BACKEND_TESTING.md).
- Profile of the own back end at `-O0` (M41), measurement only, in
  [docs/BACKEND_PROFILE_M41.md](BACKEND_PROFILE_M41.md): timing of Lua,
  SQLite, DOOM, QuickJS and 20 random programs at own `-O0`, hcc via LLVM
  `-O0` and Clang `-O0`; an estimate of the split between extra instructions
  and store-forwarding stalls; the cost of each code pattern and whether it
  starts in the front end's IR or in the own back end; and a ranked list of
  problems. New measurement tools in `tools/prof/`: `o0_patterns.py`,
  `ir_dyn.py`, `o0_profile.py`, `sfwd_bench.c` and `o0_fe_bench.c`;
  `build_prog.py` can also build `own-O0` and `clang-O0`. No compiler
  source changed.
- Testing for the own back end (M40), described in
  [docs/BACKEND_TESTING.md](BACKEND_TESTING.md):
  `scripts/backend_gates.py` runs the 18 gates a back-end milestone must
  pass; a nightly workflow, `own-backend-nightly`, checks Lua, SQLite,
  DOOM and QuickJS against Clang at own `-O0` and `-O1` and runs fresh
  Csmith and YARPGen programs every night; YARPGen, a second random-program
  generator fetched by `scripts/fetch_yarpgen.sh`, also runs fixed seeds on
  every pull request into `own-backend`. `tools/yarpgen_campaign.py` and
  `harness/run_quickjs.py` accept `--backend own`.
- [CODING_STANDARDS.md](../CODING_STANDARDS.md), linked from the README and
  [CONTRIBUTING.md](../CONTRIBUTING.md): the rules already enforced in CI
  and review, and soft guidelines for file and function size (not CI
  gates).

### Changed

- A plain `--link` for a supported cross target (between x86-64 and
  AArch64 Linux, from Linux to Windows x64, and between the two Mac
  architectures) uses the LLVM library when the cross tools are found.
- The Linux release binaries are glibc builds instead of static musl
  builds, so that they can load the LLVM library. They need glibc 2.35
  and the libstdc++ of GCC 12 (Ubuntu 22.04, Debian 12) or later.
- CI builds the large programs on Linux through the LLVM library, and runs
  the full macOS and Windows library suites only after merges and for
  relevant changes.

- `-O2` repeating-pattern array fills, conditional moves for simple choices,
  and direct `%rip`-relative access to external globals (M59,
  [docs/BACKEND_PROFILE_M59.md](BACKEND_PROFILE_M59.md)): hcc's own native
  back-end gains `periodic_fill_o2` (counted loops that store a repeating
  constant pattern, periodic in the induction variable modulo 2, 4 or 8, become
  a 64-byte-per-iteration SSE2 fill), `cmov_o2` (early multi-step boolean
  simplification, and late if-conversion of side-effect-free, trap-free
  diamonds and triangles to `select`/`cmov`, only when the arms compute nothing
  and the merge does not choose between two constants) and `rip_global_o2`
  (non-weak, non-TLS external data globals addressed directly as `sym(%rip)`
  instead of through the GOT when `--backend=own --link` builds an executable;
  separately compiled `-O2` objects keep GOT access so they still link into a
  shared library). All three are strictly `-O2`-only (`-O0` and
  `-O1` stay 100% byte-identical across all 747 corpus files and 146 objects at
  each of `-O0` and `-O1`, and 453 direct `--link` executables at each level).
  A general `-O2` rule keeps a global address held in a register inside loops.
  On the `-c` benchmark builds, which keep GOT access for external data, fresh
  Callgrind (32 workloads) falls by 495.1 M instructions (−0.48%): total ratio
  1.096x → 1.091x Clang, geometric mean 1.326x → 1.244x; the random 20 programs
  fall 8.54%. Quiet CPU 7 wall-clock (10 pooled rounds) improved from 9.532 s
  (1.023x) to 9.349 s (1.004x, geometric mean 1.052x → 1.034x), and DOOM is not
  slower than the baseline. `.text` of the linked programs shrank by 23,331
  bytes (−0.41%) across 7 targets. Verified 34/34 workloads give the same
  results as Clang `-O2`, YARPGen 1,000/1,000, and Csmith 1,000 seeds (909
  agreement, 0 candidate failures).
- `-O2` register-allocation read/write sub-slots and frequency-guarded
  speculative LICM (M58,
  [docs/BACKEND_PROFILE_M58.md](BACKEND_PROFILE_M58.md)): hcc's own native
  back-end gains `use_def_slots_o2` (exact `2*p`/`2*p+1` read/write liveness
  sub-slots in `regalloc_o2`, coalescing, second-chance promotion, and
  `free_callee_saved`, plus `PtrOff` and integer cast partner hints so dying
  operands can reuse their destination register) and `spec_licm_o2`
  (frequency-guarded speculative hoisting of trap-free loop-invariant integer
  multiplies, non-SIB-scale `PtrIndex` address computations, and feeding
  `ZExt`/`SExt` casts out of non-must-execute loop blocks with
  `bf * 2 >= header_freq`). Both passes are strictly `-O2`-only (`-O0` and
  `-O1` stay 100% byte-identical across all 746 corpus files and 146 `-O1`
  objects). Review fixes keep copy exclusions and
  region conflict checks in the same read/write sub-slot coordinates, and
  loops collected from a hash table are now ordered by header so `-O2`
  output is reproducible. Fresh Callgrind (32 workloads): −712.7 M instructions (−0.68%),
  total ratio 1.104x → 1.097x Clang (geomean 1.368x → 1.327x), with
  regressions on `lua:math` (+0.48%) and `lua:objects` (+0.38%); `.text` shrank by 64,334 bytes (−1.03%) across all 7 targets;
  quiet CPU 7 wall-clock (15 pooled rounds) improved from 9.729 s (1.037x) to
  9.479 s (1.011x, geomean 1.022x → 1.002x). Verified 34/34 real programs give
  the same results as Clang `-O2`, YARPGen 1,000/1,000, and Csmith 1,000 seeds
  (909 agreement, 0 candidate failures).
- `-O2` extended inlining, loop-carried scalar promotion, and hoisted-pattern
  64-byte SSE2 `memfill64` loops (M57,
  [docs/BACKEND_PROFILE_M57.md](BACKEND_PROFILE_M57.md)): hcc's own native
  back-end gains `inline_o2_ext` (raises single-site internal callee inlining
  to cost 4,000 with 0 net module growth, up to cost 600 into `big` callers,
  and exempts small non-leaf fast-path helpers from the strict caller-growth
  cap while keeping `setjmp` callers leaf-only), `scalar_prom_o2` (loop-carried
  scalar register promotion for writable globals and non-escaping entry
  `alloca`s under strict C11 data-race-free must-store soundness), and
  `memfill64_loop_o2` (hoists `%xmm0` pattern splat out of large constant
  `memfill64` fills into a 64-byte SSE2 `movdqu` loop with exact 16/8-byte
  tails). Strictly `-O2`-only (`-O0` and `-O1` 100% byte-identical: 745/745
  corpus files, 146/146 `-O1` objects). Fresh Callgrind saves 1,398.6 M
  instructions (−1.32%) across 32 workloads (1.119x to 1.104x Clang, geomean
  1.474x to 1.368x; 31 workloads excl. `csmith-20802273`: −764.3 M, 1.110x to
  1.101x, geomean 1.449x to 1.364x), and shrinks `.text` by 143,383 B (−2.25%)
  across all 7 targets. All 34 real programs give the same results as Clang
  `-O2`, with YARPGen 1,000/1,000 and Csmith 1,000 seeds (909 agreement, 0
  candidate failures) at `--backend=own -O2`.
- `-O2` multi-use `lea` folding and hoisted-address register pinning (M56,
  [docs/BACKEND_PROFILE_M56.md](BACKEND_PROFILE_M56.md)): hcc's own native
  back-end gains `lea_fold_multi_o2` (folds `leaq A, %d` into multiple later
  `disp(%d)` memory uses across labels and conditional jumps using 3-bit
  forward CFG dataflow and dominance, with full ABI, partial-width, implicit,
  inline-asm, volatile, and address-taken label guards) and `hoist_addr_pin_o2`
  (general post-allocation pass after `free_callee_saved` that pins unassigned
  hoisted loop-invariant `RematKind::Sym` addresses into unused callee-saved
  registers without evicting any existing assignment). Cuts executed
  instructions by ~936–964 M reliably (~−0.9%, 1.120x → ~1.110x Clang `-O2`;
  `lea_fold_multi_o2` −572.5 M, `hoist_addr_pin_o2` −391.5 M in DOOM with 11
  functions changed across DOOM/SQLite/QuickJS and 0 regressions across all 34
  programs; corrected Callgrind total 105.439 B → 104.393 B, 1.109x, geomean
  1.445x, after replacing two stale `lua:tables` profiles; no hardware PMU
  counters on this box), shrinks
  `.text` on every target (−0.08% to −0.38%), and keeps `-O0` and `-O1` 100%
  byte-identical (743/743 files, 146/146 `-O1` objects).
- `-O2` peephole cleanups (M55,
  [docs/BACKEND_PROFILE_M55.md](BACKEND_PROFILE_M55.md)): hcc's own native
  back-end gains `lea_fold_labels_o2` (`fold_leas` liveness looks through
  block labels and treats non-return caller-saved registers as dead at `ret`),
  `ret_copy_sink_o2` (sinks `movq %rX, %rax` backwards into the defining
  chain of `%rX`, rewriting every instruction in the chain to target `%rax`),
  and `commute_copy_o2` (folds commutative 64-bit `OP %s, %d; movq %d, %s`
  into `OP %d, %s` when `%d` is dead afterwards). Cuts executed instructions
  across the 32 benchmark workloads by 691.3 M (−0.65%, 106.127 B → 105.436 B,
  1.128x → 1.121x Clang `-O2`, geometric mean 1.456x → 1.455x; no hardware PMU
  counters on this box), shrinks `.text` size on every target (−0.03% to
  −0.59%), and reduces quiet CPU 7 wall-clock pooled 15-sample total from
  9.352 s (1.041x Clang) to 9.172 s (1.020x Clang, −1.93%; geometric mean
  1.105x → 1.076x), while keeping `-O0` and `-O1` 100% byte-identical
  (742/742 files, 146/146 `-O1` objects).
- `-O2` load-ALU folding, unrolled IV displacements, multi-use address chains,
  and short-range `TEMP` hints (M54,
  [docs/BACKEND_PROFILE_M54.md](BACKEND_PROFILE_M54.md)): hcc's own native
  back-end gains `mem_alu_o2` (single-use non-volatile 32/64-bit load folding
  into same-block `BinOp` and power-of-two `PtrIndex`, plus `and $0xff/$0xffff`
  to `movzbl`/`movzwl`), `unroll_iv_o2` (unrolled `PtrIndex` displacement
  folding reusing `iter == 0` and direct `iv + (iter+1)*step`),
  `addr_chain_o2` (multi-use same-block `PtrOff` chain folding), and
  `short_temp_hint_o2` (explicit `TEMP` physical hints for short single-block
  live ranges with no clobber). Cuts executed instructions across the 32
  benchmark workloads by 1.677 B (−1.56%, 107.830 B → 106.153 B, 1.145x →
  1.127x Clang `-O2`, geometric mean 1.467x → 1.457x; no hardware PMU counters
  on this box) and shrinks `.text` size on every target (−0.10% to −1.17%), while
  keeping `-O0` and `-O1` 100% byte-identical (742/742 files, 146/146 `-O1`
  objects). Quiet wall-clock time is roughly neutral, with a small lean in
  M54's favour. Two review fixes to `addr_chain_o2` keep folded address chains
  correct when a chain child falls back to its own `lea`.
- `-O2` small-leaf inlining, loop base hoisting, and leaf frames (M53,
  [docs/BACKEND_PROFILE_M53.md](BACKEND_PROFILE_M53.md)): hcc's own native
  back-end gains `inline_leaf_o2` (small non-escaping same-module leaf inlining
  at loop sites regardless of external linkage, with caller-scaled budget capped
  at 12,288), `base_hoist_o2` (invariant constant/non-clobbered global-load
  hoisting, local `PtrIndex` table-base hoisting with entry-block fallback for
  computed-`goto` loops, and dispatch-table register priority in `regalloc_o2`),
  and `leaf_frame_o2` (trimmed `leaf_saved` slots and frameless FPO leaves),
  all strictly `-O2`-only while keeping `-O0`/`-O1` assembly and objects
  byte-identical. Across the 32 workloads at `-O2`, Callgrind executed
  instructions drop 3.19% (1.183x to 1.145x Clang `-O2`; geometric mean 1.833x
  to 1.467x) and quiet CPU 7 wall-clock time drops 2.92% (1.078x to 1.046x Clang
  `-O2`; geometric mean 1.177x to 1.095x; medians of 15 samples across three
  5-round runs).
- `-O2` branch-alignment policy and nested/conditional fill idiom (M52,
  [docs/BACKEND_PROFILE_M52.md](BACKEND_PROFILE_M52.md)): hcc's own native
  back-end gains `align_o2` (disables `-mbranches-within-32B-boundaries` at
  `-O2` only while keeping `-O0`/`-O1` assembly and objects byte-identical)
  and `fill_nest_o2` (invariant-branch fill unswitching, multi-dimensional
  contiguous fill/copy collapsing, and baseline SSE2 16-byte `movdqu` wide
  fills). Across the 32 workloads at `-O2`, Callgrind executed instructions
  drop 2.01% (1.205x to 1.181x Clang `-O2`; geometric mean 2.032x to 1.832x)
  and quiet CPU 7 wall-clock time drops 1.95% (1.083x to 1.062x Clang `-O2`;
  geometric mean 1.231x to 1.152x; medians of three 5-round runs).
- `-O2` scalar IR depth (M51,
  [docs/BACKEND_PROFILE_M51.md](BACKEND_PROFILE_M51.md)): hcc's own native
  back-end gains known-bits and value-range simplification (`known_bits_o2`),
  multi-field scalar replacement for overlapping by-value chunks (`sroa_o2`),
  and extended GVN (`gvn_o2`), all `-O2`-only. Bounded jump threading
  (`jump_thread_o2`) is implemented and selectable with `--own-passes`, but
  stays disabled at `-O2` because it added 7.8 M instructions (+0.01%).
  `-O0` and `-O1` assembly remain 100% byte-identical to `36fdecb`
  (735/735 corpus files at each level, including the two new tests). On 32
  workloads, executed instructions drop by 3.960 B (−3.37%, 1.249x → 1.207x
  Clang `-O2`; geo mean 2.096x → 2.033x), with Lua −5.10%, QuickJS −3.79%,
  Random 20 −2.89%, SQLite −0.88%, and DOOM +1.45%. Quiet wall-clock total
  improves −1.48%. Review fix: a load folded into a compare that feeds a
  `condbr` is no longer read from memory after a thread-local lookup at the
  terminator has clobbered `%rdi`; this also affected the earlier `-O2`
  load-compare folds in shared objects. The jump-threading growth budget now
  counts the phis it inserts.
- `-O2` loop optimisations (M50,
  [docs/BACKEND_PROFILE_M50.md](BACKEND_PROFILE_M50.md)): hcc's own native
  back-end gains four `-O2`-only passes (`alias_o2`, `loop_idiom`,
  `loop_unroll`, and `dse`) covering stronger alias analysis and loop
  hoisting, loop-idiom lowering (zero/splat fills to `MemZero`/`llvm.memset`,
  constant fills to 64-bit wide stores, contiguous copies to
  `llvm.memcpy`/`llvm.memmove`), bounded full and 4× partial loop unrolling,
  and intra-block plus local-alloca dead-store elimination. `-O0` and `-O1`
  assembly remain 100% byte-identical (733/733 corpus files at each level). On
  32 workloads, executed instructions drop by 1.763 B (−1.48%, 1.266x → 1.247x
  Clang `-O2`; geo mean 2.200x → 2.095x, −4.77%), with Random 20 −6.67% Ir /
  −4.28% quiet wall-clock, DOOM −4.22% Ir, QuickJS −1.30% Ir, and wall-clock
  geo mean 1.320x → 1.293x Clang `-O2`.
- General `-O2` register allocator (M49,
  [docs/BACKEND_PROFILE_M49.md](BACKEND_PROFILE_M49.md)): hcc's own native
  back-end gains a dedicated `-O2` register allocator
  (`src/backend/regalloc/o2/`, gated on `Passes::regalloc_o2`) with
  hole-aware exact liveness, SSA rematerialisation, priority-guided allocation
  with eviction and exact-cost live-range splitting, frequency-weighted
  coalescing hints, and hole-aware XMM allocation. `-O0` and `-O1` assembly
  remain 100% byte-identical (732/732 corpus files at each level). On 32
  workloads, executed instructions drop by 1.465 B (−1.17%, 1.316x → 1.300x
  Clang `-O2`; geo mean 2.345x → 2.303x) and quiet wall-clock improves on
  QuickJS (−6.96%), Lua (−1.42%), and SQLite (−1.07%).
- Native `-O2` tier foundation (M48,
  [docs/BACKEND_PROFILE_M48.md](BACKEND_PROFILE_M48.md)): hcc's own native
  back-end gains a `-O2` level (also selected by `-O3`, `-Os` and `-Oz`)
  with broader inlining, direct and indirect sibling tail calls, and
  addressing-mode and read-modify-write code generation. `-O0` and `-O1`
  output stay 100% byte-identical against `7260b6e` (731/731 files each).
  Executed instructions across all 32 workloads drop 2.85% (128.380 B to
  124.721 B, 1.354x to 1.315x Clang `-O2`), and quiet wall-clock time drops
  1.2% (9.396 s to 9.281 s, 1.106x to 1.093x Clang `-O2`; Lua 1.025x, SQLite
  1.207x, DOOM 0.985x, QuickJS 1.471x, 20 random programs 1.457x;
  32-workload geometric mean 1.311x to 1.301x Clang `-O2`).
- Native `-O1` register allocation (M47,
  [docs/BACKEND_PROFILE_M47.md](BACKEND_PROFILE_M47.md)): in
  `src/backend/` at `-O1` only (`-O0` output stays 100% byte-identical
  against `1cd5eac`, 730/730 files), hcc's own native back-end adds
  explicit call-boundary live-range splitting, removes 16-byte
  struct-copy and slot round trips, extends loop-boundary splitting to
  loops with several preheaders and jumps straight through `indirectbr`
  tables, and drops redundant width-conversion copies in a peephole.
  Hole-based live-range splitting stays disabled, with its defects
  recorded. Executed instructions across all 32 workloads drop 0.32%
  (128.97 B to 128.56 B, 32-workload geometric mean 1.818x to 1.812x
  Clang `-O1`), and quiet wall-clock time drops 0.4% (9.349 s to 9.310 s,
  1.077x Clang `-O1`; Lua 1.070x, SQLite 1.192x, DOOM 0.957x, QuickJS
  1.396x, 20 random programs 1.205x; 32-workload geometric mean 1.197x to
  1.195x Clang `-O1`).
- Native `-O1` speed work (M46,
  [docs/BACKEND_PROFILE_M46.md](BACKEND_PROFILE_M46.md)): in
  `src/backend/` at `-O1` only (`-O0` output stays 100% byte-identical
  against `a8a464f`, 729/729 files), hcc's own native back-end adds
  hot-loop/single-site/small-aggregate inliner tuning (`opt/inline.rs`),
  memory-operand `cmp`/`test`/`indirectbr` and peephole `fold_leas`,
  LICM safe invariant loads and wide 64-bit constants plus dataflow-exact
  `drop_redundant_zext32`, a new `opt/ivsr` induction-variable
  strength-reduction pass, and mixed-type `{i64,i64}` SRA with
  post-inline SRA/`mem2reg` and block-local `forward_slots`. Executed
  instructions across all 32 workloads drop 9.0% (140.64 B to 128.02 B,
  32-workload geometric mean 2.160x to 1.592x Clang `-O1`), and quiet
  wall-clock time drops 8.8% (10.251 s to 9.350 s, 1.075x Clang `-O1`;
  Lua 1.068x, SQLite 1.201x, DOOM 0.986x, QuickJS 1.456x, 20 random
  programs 1.139x; 32-workload geometric mean 1.344x to 1.157x Clang
  `-O1`).
- Native `-O0` block-local register tracker and address-mode folding (M45b,
  [docs/BACKEND_PROFILE_M45B.md](BACKEND_PROFILE_M45B.md)): in
  `src/backend/` at `-O0` only, hcc's own native back-end keeps temporaries
  and fixed `alloca` variables in caller-saved registers within a basic
  block, serves later uses from those registers, drops the slot stores of
  single-block temporaries once all their uses were served from registers,
  and folds single-use address calculations into `disp(%base)`,
  `(%base,%index,scale)` and local `sym(%rip)` memory operands. `-O1`
  output is 100% byte-identical (728/728 files). Executed instructions at
  `-O0` drop 28.3% to 37.6% across all five program sets (1.20–1.54x Clang
  `-O0`), and every program set is 1.36–1.72x faster than after M45
  (against Clang `-O0`: Lua 1.15x, SQLite 1.39x, DOOM 1.04x, QuickJS 1.56x,
  20 random programs 1.27x; 32-workload geometric mean 1.75x to 1.19x).
- Native `-O0` direct compare-and-branch, immediate operands, inline small
  copies, `alwaysinline`, and fall-through jump elimination (M45,
  [docs/BACKEND_PROFILE_M45.md](BACKEND_PROFILE_M45.md)): in
  `src/backend/` at `-O0` only, hcc's own native back-end branches directly
  on `icmp` feeding `condbr`, encodes 32-bit-fitting constants as immediate
  operands in ALU/shifts/`imul`/`cmp`/stores, expands small fixed-size
  `memcpy`/`memmove`/`memset`/`byval`/zero stores inline (keeping volatile
  as `rep` and `memmove` <= 56 B overlap-safe), honours `alwaysinline` with
  entry `alloca` hoisting and recursion/`setjmp` guards, and omits
  fall-through jumps. `-O1` output is 100% byte-identical (727/727 files).
  Executed instructions at `-O0` drop 14.5% to 22.3% across all five program
  sets (1.73–2.29x Clang `-O0`), and real programs speed up 1.14–1.25x over
  M44 (against Clang `-O0`: Lua 1.69x, SQLite 2.15x, DOOM 1.81x, QuickJS
  2.18x; 20 random programs 1.82x, 32-workload geometric mean 1.78x).
- Front-end tidy (M44,
  [docs/BACKEND_PROFILE_M44.md](BACKEND_PROFILE_M44.md)): the front end
  folds integer operations on literals as it writes the IR, and a member at
  byte offset 0 uses the record's address without a `getelementptr`. Both
  back ends see the tidier IR. At `-O0`, hcc's own native back-end is 1.10
  to 1.37 times as fast as after M43 and runs 5% to 27% fewer instructions:
  against Clang `-O0` it now takes 1.9 times as long on Lua (nine workloads
  together; M43 2.6), 2.6 on SQLite (2.9), 2.1 on DOOM (2.3), 2.6 on QuickJS
  (2.9) and 1.8 on 20 random programs (2.1); the geometric mean over all 32
  workloads falls from 2.1 to 1.7 times Clang `-O0`. The LLVM path at `-O0`
  runs 3% to 24% fewer instructions. Output changes at both levels of hcc's
  own native back-end (`-O0` in 634 of 769 files, `-O1` in 122, as the owner
  approved); `tools/own_identity.py --expect-front-end-change` and
  `scripts/backend_gates.py --identity-expect-front-end-change` count those
  differences without failing while still failing on a file accepted by one
  compiler and rejected by the other.

- At own `-O0`, a temporary whose use is the next instruction is read from
  the register that stored it (and its store is dropped when that is its
  only use), fixed-size locals are addressed as `N(%rbp)` instead of
  through a pointer kept in a frame slot, and `long double` temporaries are
  written with one 10-byte `fstpt` (M43,
  [docs/BACKEND_PROFILE_M43.md](BACKEND_PROFILE_M43.md)). Own `-O0`
  is 1.5 to 2.5 times as fast as after M42 and runs 28% to 39% fewer
  instructions: against Clang `-O0` it now takes 2.6 times as long on Lua
  (nine workloads together; M42 5.6), 2.8 on SQLite (6.9), 2.2 on DOOM
  (3.7), 2.9 on QuickJS (6.0) and 2.1 on 20 random programs (3.3); the
  geometric mean over all 32 workloads falls from 3.6 to 2.1 times Clang
  `-O0`. Own `-O0` output changes by design and is the new frozen baseline;
  own `-O1` output is byte-identical to M42's.

- At own `-O0`, a temporary of 4 bytes or fewer is reloaded from its frame
  slot with a load of its own width (`movzbl`, `movzwl` or `movl`) instead
  of `movq` (M42, [docs/BACKEND_PROFILE_M42.md](BACKEND_PROFILE_M42.md)).
  Own `-O0` is 3.8 to 7.8 times as fast as before: against Clang `-O0` it
  now takes 5.6 times as long on Lua (nine workloads together; before 36.3),
  6.9 on SQLite (26.4), 3.7 on DOOM (29.2), 6.0 on QuickJS (23.7) and 3.3 on
  20 random programs (16.8); the geometric mean over all 32 workloads falls
  from 15.4 to 3.6 times Clang `-O0`. Own `-O0` output changes by design
  and is the new frozen
  baseline; own `-O1` output is byte-identical to M41's.
  `tools/own_identity.py --expect-o0-change` and
  `scripts/backend_gates.py --identity-expect-o0-change` let a milestone
  that changes `-O0` by design pass the identity gate while requiring `-O1`
  to be identical.

- The compiler front end is 20% to 26% faster on `sqlite3.c`, SQLite's
  shell, Lua and DOOM (a whole `-O0` compile is 10% to 19% faster), with
  identical output: the `_Atomic` type check is skipped in files that
  contain no `_Atomic`, punctuators are matched directly, and tokens share
  one empty macro-hiding set. See the "Further performance tuning" section
  of [STATUS.md](../STATUS.md).
- The front end is a further 12% to 23% faster on the same programs and
  uses 9% to 28% less peak memory, with identical output: tokens share
  their spellings instead of copying a string each time a macro is
  expanded.
- Printing the source line and caret under a diagnostic no longer reads
  the whole file again for each diagnostic (and a header is read once),
  so files with many warnings compile faster (`sqlite3.c`: 9% fewer
  instructions). The output is unchanged.
- The release archives are built with a new `dist` Cargo profile (the
  release profile plus whole-program LTO and one codegen unit): a
  smaller binary that runs about 5% fewer instructions. `make` and
  `cargo build --release` are unchanged.

### Fixed

- On AArch64 Linux, `isgreater`, `isgreaterequal`, `isless`,
  `islessequal` and their `__builtin_` forms no longer raise
  `FE_INVALID` when a `long double` operand is a quiet NaN.
- hcc writes the same IR on every run for programs with several
  variable-length arrays.
- At own `-O1` and `-O2`, a function that calls `setjmp` no longer keeps
  block-local values in a frame region shared between blocks, where another
  block could overwrite a local's address (such as a variable-length
  array's) before the code after `setjmp` ran again after `longjmp`. M43
  fixed this at own `-O0`; the crash is shown by
  `tests/backend/setjmp_o1_vla.c`. Own `-O0` output is unchanged.
- At own `-O0`, a function that calls `setjmp` no longer keeps block-local
  values in a frame region shared between blocks, where another block could
  overwrite a local's address before the code after `setjmp` ran again after
  `longjmp` (M43; the crash is shown by `tests/backend/m43_carry.c`).
- The Csmith runners reported a test program that ran out of CPU time as
  a crash; it is now a timeout.

