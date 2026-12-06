# hcc step 18 design note: an experimental back end of our own

Status: approved by the owner on 2026-11-29 (all seven decisions in section 15).
Written against `main` at `eea9de6` (29 November 2026).

## Summary

Today hcc does the "understanding C" half of compiling and hands the "making machine code" half to LLVM, a large, well-tested toolkit (Clang uses it too). Step 18 adds a second, experimental way to do that second half, written by us, for one platform: 64-bit Intel/AMD Linux. LLVM stays the default and is not touched.

The approach, in five lines:

1. **Start from what hcc already writes.** hcc has no private in-between form today: it turns the checked C program straight into LLVM's text format. Our back end will read that same text (only the parts hcc itself writes) and turn it into machine instructions. Then all the hard C rules already in hcc are reused, not written a second time, and the LLVM path is not changed in any way.
2. **Correct first, fast later.** The first version keeps every value in memory and is deliberately simple. The three planned speed-ups (working out constant sums at compile time, deleting work whose result is never used, and keeping values in the processor's registers) come only once that simple version passes the tests.
3. **The system's own tools finish the job.** hcc writes assembly text; the standard GNU assembler and the system C compiler's linker turn it into a program. You choose the new back end with a flag, `--backend=own`.
4. **Every test runs twice.** Each test program is built with the LLVM path and with our back end, and the two programs must behave identically. The same checks we already trust (our 231 test programs, about 1,400 GCC torture tests, Csmith random programs, then Lua, SQLite and DOOM) are the measuring stick.
5. **Ten milestones, each with a visible pass mark**, from "the back end can read everything hcc writes" and "a function that returns 42" to "Lua's own test suite passes". It is built on a separate branch, and whether it ever becomes a default is the owner's decision.

Plain words used below: an *instruction* is one basic step the processor does (add, compare, jump). A *register* is one of the processor's 16 fast built-in storage slots; memory is far slower. *Assembly* is the human-readable text form of instructions. The *ABI* is the published rulebook that says how functions on Linux pass values to each other, so our code can call the C library and code built by other compilers. A *milestone gate* is the measurable result that says a milestone is done. Other technical terms are explained in the glossary at the end.

**Decisions.** Section 15 records the seven decisions the owner approved on 2026-11-29. Sections 3 (where the back end starts), 14 (milestones) and 16 (risks) are the other parts worth reading; the rest is detail for reviewers.

## 1. Goal and non-goals

**Goal.** An original back end, written in Rust inside hcc, that turns one translation unit into x86-64 assembly for Linux (System V ABI) in AT&T syntax for the GNU assembler. It has simple optimisations (constant folding, dead-code removal, keeping values in registers). Every test program it builds behaves the same as the LLVM-path build of the same program. This is PLAN.md step 18, the final phase of the forward plan.

**Non-goals** (for this step):

- Replacing LLVM. LLVM remains the default and the only supported path for releases (PLAN.md section 3).
- Other targets: arm64 Linux, macOS, Windows. The design keeps the target-specific parts in their own files, so a later port is possible, but none is planned.
- Matching LLVM's `-O2` code quality. The goal is correct code with a few simple speed-ups. It is an experiment, not a competitor.
- Debug information (DWARF, `-g`), so no source-level debugging of programs it builds.
- Compiling hcc's own LLVM-path features that the back end does not reach by the end of the step. Anything not supported is a clear "not supported by the own back end" error, never wrong code.
- Changing what hcc accepts as C. The front end (preprocessor, parser, semantic analysis) is shared and unchanged.

## 2. What hcc looks like today (the evidence)

This section is detail for reviewers: it records what the current code does, because the choice in section 3 depends on it. Facts below were checked against the source at `eea9de6`.

**The pipeline.** `compile_impl` in `src/lib.rs` runs four phases in order: `pp::preprocess_tokens` (tokens), `parser::parse_with` (the syntax tree, `TranslationUnit`), `sema::analyze_dialect` (types, conversions, layouts and folded constants written into the same tree) and `irgen::render`, which returns the whole LLVM IR module as one `String`. `--dump-tokens`, `--dump-ast`, `--dump-sema` and `--dump-ir` stop after each phase (`Stage` in `src/lib.rs`). The driver (`src/driver.rs`) writes that string to the `.ll` file. `--link` (`src/link.rs`) writes one `.ll` per C source and runs Clang (`$HCC_CLANG`, else `clang`) to turn the IR into machine code and link it.

**There is no internal intermediate form between the checked tree and LLVM text.** `irgen` (`src/irgen/`, 11 production files, 7,360 lines without the test files) walks the checked tree and appends LLVM text lines to a `Vec<String>` (`Gen::lines`, written by `Gen::emit` in `src/irgen/mod.rs`). Names of values are strings (`fresh()` returns `%t1`, `%t2`, ...; `label()` returns `L1`, `L2`, ...). Some LLVM spellings already reach the checked tree: a resolved variable's `VarRes::slot` is a string such as `@name` (`src/ast/tree.rs`, `src/sema/expr.rs`).

**Much of the C meaning is decided inside `irgen`, not in the tree.** Semantic analysis does not insert a node for every implicit conversion. `irgen` works out the integer promotions and usual arithmetic conversions again (`promote()` and `usual()` in `src/irgen/expr.rs`) and also lowers bit-fields, struct copies, `switch`, computed `goto`, VLAs (`src/irgen/vla.rs`, 605 lines), `_Atomic` (`src/irgen/atomic.rs`, 854 lines), `va_arg` (`src/irgen/vaarg.rs`, 635 lines) and GNU builtins (`src/irgen/inline_builtins.rs`).

**The calling-convention work is already done before the IR is written.** `src/abi.rs` classifies structs and unions by the psABI rules (section 3.2.3): `classify_for(ty, AggUse)` returns an `AggAbi` (`Direct` register pieces, `Memory`, or `X87`), and `function_sig` and `assign_regs` decide, for each C parameter, whether it travels as register-sized pieces or in memory (`byval`), including the rule that a struct needing two registers goes wholly in memory when only one is left. A memory return becomes a hidden `sret` pointer. Small signed and unsigned integer parameters carry `signext` / `zeroext`. So in the IR every parameter is already a simple scalar (integers up to 64 bits, including odd widths such as `i24` for struct pieces, `i128`, `ptr`, `float`, `double`, `x86_fp80`, `<2 x float>`), a `byval` pointer, or an `sret` pointer.

**`va_arg` is already lowered.** `src/irgen/vaarg.rs` reads the System V register save area and overflow area itself. The IR only calls `llvm.va_start`, `llvm.va_end` and `llvm.va_copy`; it never uses LLVM's `va_arg` instruction.

**Static initializers are already bytes and relocations.** Semantic analysis reduces every file-scope initializer to a `ConstInit` (`src/ast/tree.rs`): integers, floating-point bit patterns, addresses plus offsets (`PtrConst`), aggregates, raw bytes, and `RelocBytes` for unions and bit-field records that hold addresses (built by `ByteImage` in `src/sema/image.rs`).

**What the IR actually contains.** The SQLite amalgamation (`sqlite3.c`, `shell.c`), the 34 Lua 5.4.7 source files and the harness programs were compiled to IR (243 files) and their instructions counted (about 550,000 lines of instructions in total). The most common are `load` (162k), `br` (75k), `getelementptr` (72k), `store` (57k), `icmp` (30k), `alloca` (29k) and `call` (28k). Every local variable (VLAs aside) is an `alloca` in the entry block, read and written with `load` and `store`; `phi` (7.8k) appears only for `&&`, `||`, `?:`, the `va_arg` register-or-stack choice and atomic retry loops. Less common: `switch` (330), `select` (91), `indirectbr` (96, computed `goto`), `atomicrmw` (14), `cmpxchg` (3) and `fence` (2). The intrinsics the source can emit are `llvm.memcpy`, `llvm.memmove`, `llvm.memset`, `llvm.va_start` / `va_end` / `va_copy`, `llvm.stacksave` / `stackrestore`, `llvm.ctlz` / `cttz` / `ctpop`, `llvm.bswap`, `llvm.fabs`, `llvm.trap`, `llvm.debugtrap`, `llvm.frameaddress` and `llvm.returnaddress`, plus the `llvm.global_ctors` / `global_dtors` / `llvm.used` tables. GNU basic `asm` statements become `call void asm sideeffect` with clobbers and no operands (`src/irgen/stmt.rs`).

**Small example.** For `int add(int a, int b) { return a + b; }` hcc writes:

```llvm
define i32 @add(i32 %p0, i32 %p1) {
entry:
  %v1 = alloca i32, align 4
  %v2 = alloca i32, align 4
  store i32 %p0, ptr %v1, align 4
  store i32 %p1, ptr %v2, align 4
  %t1 = load i32, ptr %v1, align 4
  %t2 = load i32, ptr %v2, align 4
  %t3 = add i32 %t1, %t2
  ret i32 %t3
}
```

**Tests and tools that already exist.** `harness/run_tests.py` builds each program under `tests/` with hcc and with Clang and compares exit status, standard output and standard error; at `eea9de6` it reports **231/231 passed** (run locally on 29 November). `harness/run_gcc_torture.py` reports **1,412 passed, 334 known failures, 0 unexpected, 1,746 executed** (same run). `harness/run_csmith.py` runs the 40 seeds in `harness/csmith_seeds.txt` in CI; `tools/csmith_campaign.py` runs larger local campaigns. `tools/abi_fuzz.py` generates random two-file calling-convention tests and links hcc's half with Clang's half in both directions. `tests/xabi/` holds fixed pairs of that kind. `harness/run_lua.py`, `run_sqlite.py` and `run_doom.py` build those programs both ways and compare test results or, for DOOM, a hash of every frame of the recorded demos. `tools/reduce/` shrinks a failing program. `tools/constfold_fuzz.py` and `tools/layout_fuzz.py` test constant folding and struct layout against Clang.

**CI.** `.github/workflows/ci.yml` runs on every pull request, whatever its base branch, and on pushes to `main`. Jobs include `check` (format, Clippy, unit tests, harness), `csmith`, `gcc-torture`, `perf`, `doom`, `lua`, `quickjs`, `sqlite` and `zlib`. `.coderabbit.yaml` turns on automatic review but lists no extra base branches, so at `eea9de6` CodeRabbit's automatic review covered pull requests into the default branch (`main`) only; section 15, decision 2, adds `own-backend`.

## 3. Where the back end plugs in

In plain terms: the back end needs a description of the program to start from. It can read the LLVM text hcc already produces (A), get its own description from the C program a second time (B), or we can rebuild part of hcc so both back ends share a new description (C).

There are three possible starting points.

**Option A (chosen): read the LLVM text hcc already writes.** The back end takes the `String` that `irgen::render` returns, parses it into a small in-memory form of our own (section 4), and generates assembly from that.

- The LLVM path is not changed at all: the IR text is identical with or without the back end, so "the LLVM path stays the default and is not changed" (PLAN.md step 18) is true by construction.
- None of the C rules in `irgen` (7,360 lines) is written a second time, so the two paths cannot disagree about what a C program means. A difference between the two builds of a test is a back end bug, which makes failures quick to place.
- The calling-convention decisions from `src/abi.rs` arrive already applied (section 2), so the back end only has to put scalar parameters into registers or stack slots.
- The input is narrow and known: only what `irgen` writes, not all of LLVM. The reader rejects anything else with a clear error. It is written from the LLVM Language Reference, which the clean-room rule already allows.
- Costs: a reader for that text (types, constants, the instruction forms in section 2, named struct types and their layout from the module's `target datalayout`; in test builds the layout is cross-checked against hcc's own record layout in `src/ast/record.rs`). When `irgen` on `main` starts writing something new, the reader must learn it. A CI test that reads every IR file the harness produces catches that immediately.

**Option B: a second lowering from the checked tree.** A new module walks the checked `TranslationUnit` and builds the back end's form directly. It is the most "independent" design, but it repeats most of what `irgen` decides (conversions, bit-fields, VLAs, atomics, `va_arg`, struct copies, `switch`, computed `goto`, builtins), about 7,000 lines of subtle rules. Every one of those rules would exist twice and could disagree, and a difference between the two builds could then be either half's fault.

**Option C: change `irgen` to build an in-memory form, then print LLVM text from it.** This is the cleanest long-term structure, and the IR could be kept byte-identical (step 17 already compared IR byte for byte on 297 files). But it rewrites the default path, which step 18 says must not change, and it puts the release compiler at risk for an experiment.

**Chosen: Option A** (section 15, decision 1). The back end's own form (section 4) is defined independently of LLVM's text, so if the owner later chooses Option C (for example, if the back end ever becomes a default), only the reader is replaced. Everything after it stays.

## 4. The back end's own form ("BIR")

BIR (back-end IR) is a small typed form that lives in `src/backend/` and is designed for code generation, not for printing LLVM.

- **Functions, basic blocks, instructions.** A function is a list of basic blocks. A *basic block* is a straight run of instructions that ends in exactly one jump, branch, switch or return. Blocks keep the order the reader saw, and the entry block comes first.
- **SSA virtual registers.** Each instruction that produces a value defines one *virtual register* (an unlimited supply of named temporaries, numbered `v0`, `v1`, ...) exactly once. That is *SSA form* (static single assignment). hcc's IR is already in SSA form, `phi` included, so the reader just renumbers the values. Later, register allocation maps virtual registers to the 16 real general registers, the 16 XMM registers, or stack slots.
- **Types.** `i1`, `i8`, `i16`, `i32`, `i64`, `i128`, `ptr`, `f32`, `f64`, `f80`, `v2f32` (two floats in one XMM register, LLVM's `<2 x float>`), and a byte size and alignment for memory-only values (arrays and structs). Odd integer widths that hcc writes for struct pieces (`i24`, `i40`, `i48`, `i56`) are kept as their width and loaded or stored in parts.
- **Operations.** Integer and floating arithmetic, comparisons, conversions, `load` / `store` (with `volatile` and atomic orderings), address arithmetic (a base plus a constant offset plus an index times a scale, which is what `getelementptr` reduces to once struct layouts are known), stack slots (from `alloca`, including the dynamic ones VLAs use), calls (direct, indirect, variadic), `phi`, `select`, `switch`, `indirectbr`, atomic read-modify-write and compare-exchange, fences, the intrinsics listed in section 2, and an opaque inline `asm` text.
- **Module level.** Globals with linkage (`internal`, external, `weak`, `extern_weak`), alignment, section, thread-local flag, and an initializer that is bytes plus relocations (symbol plus offset). Aliases and the constructor / destructor tables are kept as they are.
- **A verifier** checks each function after reading and after every optimisation: every value defined once; every use dominated by its definition, except that a `phi` operand is checked at the end of the predecessor block it comes from (so a loop `phi` may use a value defined on the back edge); each `phi` lists exactly its block's predecessors; each block ends in exactly one terminator; and types match. Tests run it on every function.

## 5. Instruction selection

*Instruction selection* chooses the x86-64 instructions for each BIR operation. The plan is the simplest method that produces correct code: walk each block in order and expand each operation into a short fixed pattern, using a few scratch registers.

- Integer operations map one-to-one onto `add`, `sub`, `imul`, `and`, `or`, `xor`, `shl`, `sar`, `shr`, and `neg`/`not`, with the operand size suffix (`b`, `w`, `l`, `q`). Shift counts go in `%cl`.
- Division uses `cqto` / `cltd` plus `idiv`, or zeroing `%rdx` plus `div`, with the quotient in `%rax` and the remainder in `%rdx` (8-bit and 16-bit division are widened first).
- Comparisons use `cmp` and `setcc`; a comparison that only feeds a branch becomes `cmp` plus a conditional jump.
- Widening and narrowing use `movsx` / `movzx` (`movslq`, `movzbl` and so on in AT&T spelling); truncation is a register rename.
- Address arithmetic folds into x86 addressing modes (`disp(base, index, scale)` with scale 1, 2, 4 or 8) where it fits, otherwise `lea` plus `add`.
- `switch` becomes a chain of compare-and-jump in the first version; a jump table (in `.rodata`, with relative entries so it works in position-independent code) can come later.
- `indirectbr` (computed `goto`) becomes `jmp *%reg`; label addresses are `leaq .Lblock(%rip), %reg`.
- `select` becomes a conditional move (`cmov`) or a short branch.
- `i128` values use register pairs: `add`/`adc`, `sub`/`sbb`, and `mul` for the 64-by-64 to 128 product. 128-bit division and remainder, and conversions between `i128` and floating point, call the C toolchain's runtime library routines that the system linker already supplies (`__divti3`, `__udivti3`, `__modti3`, `__umodti3`, `__floattidf` and similar); this is the same library LLVM-built programs link today.
- `llvm.memcpy` / `memmove` / `memset` become short inline moves when the size is a small constant, and calls to the C library otherwise. `llvm.ctlz` and `llvm.cttz` use `bsr` / `bsf` (with a zero input handled separately); `llvm.ctpop` uses a short bit-counting sequence (not the `popcnt` instruction: section 15, decision 5, keeps to baseline x86-64); `llvm.bswap` is `bswap`; `llvm.fabs` clears the sign bit with an `andpd` mask; `llvm.trap` is `ud2` and `llvm.debugtrap` is `int3`; `llvm.frameaddress(0)` and `llvm.returnaddress(0)` read `%rbp` and `8(%rbp)`, which the fixed frame pointer (section 7) makes simple.

Floating point is in section 8. Each pattern is unit-tested on its own, and the assembler is the final check that each line is valid.

## 6. Register allocation

*Register allocation* decides which virtual registers live in real registers and which live on the stack. Two stages:

1. **Spill everything (baseline).** Every virtual register gets its own stack slot. Each instruction loads its inputs into fixed scratch registers (`%rax`, `%rcx`, `%rdx`, `%r11`; `%xmm0`, `%xmm1` for floating point), computes, and stores the result back. It is slow but very hard to get wrong, and it makes the first milestones about the ABI and instruction patterns, not about the allocator. It stays available afterwards (at `-O0`) as a reference: if a test passes with spill-everything and fails with the real allocator, the allocator is at fault.
2. **Linear-scan allocation.** Number the instructions in block order, compute each virtual register's live range (from definition to last use, stretched over loops), then walk the ranges in order of start, giving each a free register and spilling the range that ends last when none is free (Poletto and Sarkar, "Linear Scan Register Allocation", 1999, a published paper describing the algorithm). Values that live across a call go in the callee-saved registers `%rbx`, `%r12`–`%r15` (psABI Figure 3.4), which the prologue saves; other values use the caller-saved ones. `phi` is removed before allocation by inserting copies at the end of each predecessor block (splitting a block edge where needed).

Linear scan is chosen over graph colouring because it is much smaller to write and test and its quality is acceptable for an experimental back end.

## 7. Stack frame and the System V calling convention

All rules below are from the System V AMD64 psABI (version 1.0, 12 March 2025; sections 3.2.1 to 3.2.3 and 3.5.7).

**Frame.** Every function keeps a frame pointer: `pushq %rbp; movq %rsp, %rbp` on entry, then `subq $N, %rsp`. Locals, spill slots and saved callee-saved registers are at negative offsets from `%rbp`. A fixed frame pointer keeps VLAs (which move `%rsp` at run time) simple and makes crashes easier to debug; leaving it out is a later optimisation. The stack must be 16-byte aligned immediately before every `call` (psABI 3.2.2), so `N` is rounded so that `%rsp` is a multiple of 16 after the prologue, and the outgoing argument area is sized for the largest call in the function. The 128-byte red zone below `%rsp` is not used at first.

**Registers.** Integer and pointer arguments go in `%rdi`, `%rsi`, `%rdx`, `%rcx`, `%r8`, `%r9`; floating arguments in `%xmm0`–`%xmm7`; the rest on the stack in eightbyte slots, the first at `16(%rbp)` in the callee. Results come back in `%rax` (and `%rdx` for a second integer piece), `%xmm0` (and `%xmm1`), or `%st0` for `long double`. `%rbx`, `%rbp`, `%r12`–`%r15` must be preserved; everything else may be clobbered by a call. The direction flag is clear on entry and return (the back end never sets it).

**Structs and unions by value.** As section 2 explains, `src/abi.rs` has already turned each struct argument into register pieces, a `byval` pointer, or (for a return) an `sret` pointer. The back end:

- passes each piece in the next free register of its class, exactly like a scalar;
- for `byval`, copies the object into the outgoing stack argument area (rounded up to eightbytes, aligned to 16 when its alignment is 16) and passes nothing in registers;
- for `sret`, passes the caller's buffer address in `%rdi` as a hidden first argument, and in the callee returns that same address in `%rax` (psABI "Returning of Values", step 2);
- returns a two-piece struct (an LLVM `{ i64, double }` or similar) in `%rax`/`%rdx`, `%xmm0`/`%xmm1`, or `%rax`/`%xmm0` by class, in order.

**Small integers.** The psABI says the bits above a `char`, `short` or `_Bool` in a register are unspecified. hcc's IR marks such parameters and results `signext` / `zeroext`, so the LLVM path extends them to 32 bits. For compatibility with LLVM-path objects the back end does the same when it passes or returns them, and to be safe it never relies on that extension when it receives them (it extends again).

**`__int128`.** Passed in two consecutive integer registers, or on the stack as a whole (16-byte aligned) when two are not free; `src/abi.rs` already records this budget rule.

**Varargs, calling side.** For a call to a variadic or unprototyped function, `%al` holds an upper bound (0 to 8) on the number of XMM registers used for arguments (psABI 3.2.3). hcc's IR writes both kinds of call with a `(...)` function type (for example `call i32 (...) @g(double ..., i32 2)` for `int g();`), so the back end can see them; it sets the exact count.

**Varargs, receiving side.** A function that calls `llvm.va_start` gets a 176-byte register save area in its frame: `%rdi`..`%r9` at offsets 0 to 40, `%xmm0`..`%xmm7` at 48 to 160 (psABI Figure 3.33), the XMM stores skipped when `%al` is zero. `va_start` fills the four fields of the `va_list` (`gp_offset`, `fp_offset`, `overflow_arg_area`, `reg_save_area`; Figure 3.34) from the number of named arguments and the frame. `va_copy` copies the 24-byte structure; `va_end` does nothing. The existing `va_arg` code in `src/irgen/vaarg.rs` then works unchanged.

**Alignment.** `alloca` alignments from the IR are honoured (16 for `long double`, `__int128` and over-aligned `_Alignas` objects). Alignments up to 16 follow from the 16-byte stack alignment at the call. A slot aligned more than 16 cannot be a fixed offset from `%rbp`, because `%rbp` is only 16-byte aligned. A frame with such a slot therefore aligns `%rsp` down with `and $-ALIGN, %rsp` after the prologue and addresses all its locals from that aligned base: from `%rsp`, or, in a function that also has a dynamic `alloca`, from `%rbx`, which the prologue saves and sets to the aligned `%rsp`. `%rbp` stays the base for incoming stack arguments.

## 8. Floating point

- **`float` and `double`** use SSE2 scalar instructions (`movss`/`movsd`, `addss`/`addsd`, `subs*`, `muls*`, `divs*`, `sqrts*` if needed), comparisons with `ucomiss`/`ucomisd` (checking the parity flag so that NaN compares unordered, as C requires), conversions with `cvtsi2sd`, `cvttsd2si`, `cvtss2sd`, `cvtsd2ss`. Unsigned 64-bit conversions need a short fix-up sequence. Floating constants live in `.rodata` and are loaded RIP-relative. Negation flips the sign bit with `xorps`/`xorpd` and a constant mask. SSE2 is part of every x86-64 processor, so no feature flag is needed.
- **`<2 x float>`** (two floats sharing one XMM register in a struct piece) is moved as one 64-bit quantity (`movq`/`movsd`).
- **`long double`** (`x86_fp80`) uses the x87 unit. To keep this simple, an `f80` value never lives in a register: it always has a 16-byte stack slot, and each operation is `fldt` the inputs, one x87 instruction (`faddp`, `fsubrp`, `fmulp`, `fdivrp`, `fchs`, `fucomip`, `fild`/`fistp` for integer conversion), and `fstpt` the result. A `long double` return value comes back in `%st0` (psABI 3.2.3); arguments go in memory. Conversion to an integer must truncate, so it temporarily sets the x87 rounding mode with `fnstcw`/`fldcw`, not `fisttp`, which needs SSE3 (section 15, decision 5).
- The control bits of MXCSR and the x87 control word are callee-saved (psABI 3.2.1); the back end only ever changes the x87 rounding mode briefly and restores it.

## 9. Globals, data sections, relocations, and position-independent code

- **Sections.** Writable initialized data in `.data`, zero-initialized in `.bss`, read-only (`constant` globals and string literals) in `.rodata`, thread-locals in `.tdata` / `.tbss`, and a user `__attribute__((section("...")))` in that section. Initializers are emitted with `.byte`, `.short`, `.long`, `.quad`, `.zero`, and `.quad sym+offset` for addresses; `.p2align` sets alignment; `.type` and `.size` describe each symbol. A `.section .note.GNU-stack,"",@progbits` line marks the stack non-executable.
- **Linkage.** External symbols get `.globl`; `weak` gets `.weak`; internal (`static`) symbols stay local; aliases use `.set`. The constructor and destructor tables become pointers in `.init_array` / `.fini_array`.
- **Position-independent code.** On current Linux distributions the system C compiler links position-independent executables (PIE) by default; Clang 19 on the development machine does. The back end therefore always writes position-independent code, which also works in non-PIE programs and shared libraries:
  - a symbol defined in the same file with internal linkage is reached RIP-relative (`leaq sym(%rip)`; relocation `R_X86_64_PC32`);
  - any symbol that might be defined elsewhere (external linkage) is reached through the global offset table (`movq sym@GOTPCREL(%rip), %reg`; `R_X86_64_REX_GOTPCRELX`), and called as `call sym@PLT` (`R_X86_64_PLT32`). hcc's IR does not mark symbols `dso_local`, so this is the safe default; when the symbol turns out to be defined in the program itself, the linker can turn the table lookup into a direct address (the reason for the `GOTPCRELX` relocations, psABI section 4.4.1 and appendix B.2);
  - addresses inside initialized data are absolute `.quad` entries (`R_X86_64_64`), which the dynamic loader adjusts in a PIE.
- **Thread-local storage** (`_Thread_local`, used by `<threads.h>` programs) uses the general-dynamic access sequence (`.byte 0x66; leaq x@tlsgd(%rip), %rdi; .word 0x6666; rex64; call __tls_get_addr@PLT`, psABI section 10.3, Table 10.1; checked with the GNU assembler on the development machine, where it produces the `R_X86_64_TLSGD` and `R_X86_64_PLT32` relocations), which is correct in every kind of program. The faster initial-exec and local-exec sequences can come later.

## 10. `_Atomic`, VLAs, `setjmp`, threads and inline `asm`

- **`_Atomic`.** x86-64 memory ordering is strong (Intel SDM volume 3A, "Memory Ordering"), so atomic loads of up to 8 aligned bytes are ordinary `mov`s, release stores are ordinary `mov`s, and a sequentially consistent store is `xchg`. Read-modify-write uses `lock xadd`, `lock add/and/or/xor`, or a `lock cmpxchg` retry loop (which hcc's IR already writes out as a loop in some cases); compare-exchange is `lock cmpxchg`; a sequentially consistent fence is `mfence`. 16-byte atomics use `lock cmpxchg16b`. CMPXCHG16B is not in baseline x86-64, so the back end follows the LLVM path exactly: hcc's IR marks a function that contains a 16-byte atomic with `"target-features"="+cx16"` (`needs_cx16`, set in `src/irgen/atomic.rs`), and only in such a function may the back end use `cmpxchg16b`. A program with 16-byte atomics then needs a processor with CX16, the same requirement its LLVM-path build has. A 16-byte atomic in a function without the mark is an ordinary error naming the construct (exit status 1); there is no run-time check and no lock-based fallback.
- **VLAs.** A dynamic `alloca` rounds the size up to 16 and subtracts it from `%rsp`; when the IR asks for an alignment above 16 (a VLA declared `_Alignas(32)`, for example), it then aligns `%rsp` down to that alignment with `and $-ALIGN, %rsp`, and the object starts at the aligned `%rsp`, still inside the region just reserved. Such a function is an over-aligned frame (section 7) and addresses its locals from `%rbx`; `llvm.stacksave` / `stackrestore` read and set `%rsp`. Because locals are addressed from `%rbp` (or from `%rbx` in an over-aligned frame, section 7), nothing else moves. In a function with a dynamic `alloca`, stack arguments for a call are not kept in a fixed area at the bottom of the frame; each call reserves them just below the current `%rsp` (keeping 16-byte alignment) and releases them afterwards.
- **`setjmp`.** hcc's IR calls `setjmp` like any other function (it does not mark it `returns_twice`). With spill-everything this is safe. Once values stay in registers, a function that calls `setjmp`, `_setjmp`, `sigsetjmp` or `__sigsetjmp` is compiled without register promotion, so every local stays in memory, the simplest safe choice (C11 7.13.2.1 makes only unmodified non-`volatile` locals reliable anyway). The check looks only at a direct call of those names (and of `vfork`, `getcontext` and `savectx`). An indirect call is not treated as possibly returning twice, so a function that reaches `setjmp` only through a pointer can still promote locals. A fully conservative rule would leave every function with an unresolved indirect call in memory, including much of Lua and SQLite; a more precise test is left for later.
- **Threads.** Nothing special beyond thread-local storage and atomics; `<threads.h>` and POSIX threads are library calls. The link step adds `-pthread` exactly as `src/link.rs` does now.
- **Inline `asm`.** hcc supports basic `asm` statements with clobbers and no operands. Their text is copied into the output between `#APP` / `#NO_APP` comments, with the `$$` escape the parser adds for LLVM (`src/parser/stmt.rs`) turned back into `$`. Clobbered callee-saved registers are saved by the prologue.

## 11. The three optimisations

They work on BIR, each as its own pass with its own tests, and each can be switched off. At `-O0` none runs. At `-O1` and above, every optimisation implemented so far runs: constant folding and dead-code removal from M7, and register promotion with linear scan as well from M8. Each milestone's `-O1` gate covers the optimisations it has.

1. **Constant folding.** When an operation's inputs are constants, compute the result at compile time with the exact C/IR semantics (wrapping integer arithmetic, sign- and zero-extension, IEEE rounding for `float` and `double`). Also simplify a branch on a constant into a jump. Division by zero, oversized shifts and anything involving `long double` are left alone. The existing `tools/constfold_fuzz.py` approach (random expressions compared with Clang) is reused to test it.
2. **Dead-code removal.** Delete instructions whose result is unused and which have no side effect (no store, call, `volatile` or atomic access, division that might trap), and delete blocks that no path reaches. It runs after constant folding, which creates most of the dead code.
3. **Keeping values in registers.** Promote each `alloca` whose address is only ever loaded from and stored to (never passed to a call, stored, or used in arithmetic) and which is not `volatile` into SSA values, inserting `phi`s where control flow joins (the standard dominance-frontier method of Cytron et al., 1991, a published paper). Together with linear-scan allocation this turns the `add` example from about sixteen instructions, most of them memory accesses, into:

```asm
add:
    pushq %rbp
    movq %rsp, %rbp
    movl %edi, %eax
    addl %esi, %eax
    popq %rbp
    ret
```

The baseline output for the same function stores both arguments to the stack, reloads them, adds, stores and reloads the result: sixteen instructions. Both versions were written by hand as illustrations and checked with the GNU assembler and a test program (`add(40, 2)` prints 42).

**M8 as built.** The code is `src/backend/opt/mem2reg.rs`, `src/backend/regalloc/` (liveness and linear scan) and `src/backend/edges.rs` (phi moves). Where it differs from the sketch above:
- Promotion follows Cytron et al. in pruned form: `phi`s go only where the variable is live on entry, using Cooper, Harvey and Kennedy's dominators and frontiers. A load that no store reaches reads `undef`.
- Allocation is Poletto and Sarkar's linear scan over `%rbx` and `%r12`-`%r15` only, one interval per value. Because no instruction pattern uses those registers and every callee preserves them, a call needs no saves. `%rax`, `%rcx`, `%rdx` and the argument registers stay scratch, so a spilled value or an unpromoted one works as at `-O0`. A `float` or `double` lives in a general register and moves to `%xmm` with `movd`/`movq` when used.
- A `phi` with a register is written on the edge, after the branch, as one parallel move (`%rax` breaks cycles). Writing it at the end of the predecessor loses a value the other successor still needs (the lost-copy problem, gcc torture `ieee/20001122-1.c`).
- A variable that would need a `phi` in a block an `indirectbr` can reach stays in memory. Without this rule, Lua's computed-goto interpreter loop was six times slower at `-O1` than at `-O0`.
- Not done in M8: spilling around calls with caller-saved registers, live-range splitting, coalescing, and register-to-register moves that skip identity copies. Allocating more registers (the caller-saved ones) is the obvious next step if speed matters.

**M10 (approved 2026-12-04, merged the same day as PR #100).** Fuller allocation at `-O1` only; `-O0` stays the spill-everything baseline and its assembly must stay byte-identical. The allocator may use every usable general register, including the caller-saved ones (`%rax`, `%rcx`, `%rdx`, `%rsi`, `%rdi`, `%r8`–`%r11`): either for intervals that do not cross a call, or with a save and restore around each call that would clobber them. Callee-saved registers stay preferred for values that are live across a call. Fixed-register constraints are respected (argument and return registers, `div`/`shift`/`rep`, varargs `%al`). Copy coalescing covers phi and edge copies and argument and return moves. Live-range splitting is used instead of a whole-interval spill where it is cheap (for example around calls or at loop boundaries). Algorithms: Poletto and Sarkar (1999) remains the scan; Traub, Holloway and Smith (1998, second-chance binpacking) and Wimmer and Franz (2010, SSA linear scan) may be used for splitting and for working with SSA intervals. Floats in `%xmm` were out of scope in M10.

**M11 (approved 2026-12-04).** At `-O1` only (`-O0` stays byte-identical), `float` and `double` values (and `<2 x float>`, which already moves as one 64-bit quantity) may live in `%xmm0`–`%xmm15`. The first implementation keeps `%xmm0` and `%xmm1` as instruction-selection scratches (the same role as `%r10` and `%r11`), so allocated homes are `%xmm2`–`%xmm15`. The System V AMD64 psABI (3.2.1) makes every XMM data register caller-saved, so a value live across a call is saved and restored around each ABI call that would clobber it, the same way M10 treats a caller-saved general register, and also around a runtime helper (`__floattidf`, `fmod`, i128 division, `__tls_get_addr`, and the like). `%xmm0`–`%xmm7` are also the argument and return registers and those constraints are respected. `x86_fp80` stays in its 16-byte slot, as section 8 already requires. Linear scan (Poletto and Sarkar 1999) still assigns the homes, with a separate allowed set from the general registers.

**M12 (approved 2026-12-04).** Instruction selection at `-O1` only: fold a base-plus-offset or scaled-index address into a memory operand instead of a separate `lea` or add; use `lea` when the result is an address rather than a load; fuse a compare or test with the branch that reads its flags; and a small peephole pass over the emitted assembly (Davidson and Fraser, "The Design and Application of a Retargetable Peephole Optimizer", ACM TOPLAS 1980). The addressing modes themselves come from the Intel and AMD manuals already in section 18. `-O0` stays byte-identical.

**M13 (approved 2026-12-04).** More BIR passes at `-O1` only: common-subexpression elimination and global value numbering (Alpern, Wegman and Zadeck, "Detecting Equality of Variables in Programs", POPL 1988; Click, "Global Code Motion / Global Value Numbering", PLDI 1995); loop-invariant code motion of computations that do not change in a natural loop (Click 1995, using the dominators of Cooper, Harvey and Kennedy 2001 already in the tree); and inlining of small functions (Ayers, Gottlieb and Schooler, "Aggressive Inlining", PLDI 1997). `-O0` stays byte-identical. The three earlier optimisations keep running.

**M14 (approved 2026-12-05, after the profile in which register shuffling was 27–43% of every big program's executed instructions).** Register-aware instruction selection at `-O1` only (`-O0` stays byte-identical). The common integer operations (add, subtract, logic, multiply, shifts, compares, extensions, `select`, address arithmetic, loads and stores) run on the allocated locations: the result is computed in its own home register (or in `%r11` and stored once, for a value with a frame slot), and the other operand is read where it lives — a register, a frame slot or an immediate that fits the instruction's 32-bit field. Such a pattern writes only the result's register, `%r10` and `%r11`, so the `%rax`/`%rcx`/`%rdx` homes are not saved and reloaded around it; a general pattern is also kept without that eviction when its text never names those registers or uses them implicitly. Two-address operations hint the allocator to give the result the first operand's register (never trading away a callee-saved home), a load used only by the next extension becomes one `movz`/`movs`, an address used only by the next load or store folds into it, a branch whose true edge is the next block branches on false, and the peephole pass (Davidson and Fraser 1980) adds store-to-load forwarding from a register, removal of a zero-extension after a 32-bit write (Intel SDM vol. 1, 3.4.1.1) and inversion of a conditional jump over an unconditional one. The code is `src/backend/direct.rs` with small hooks in `isel.rs`, `edges.rs`, `peephole.rs` and `regalloc/coalesce.rs`.

**M15 and M16 (approved 2026-12-05).** M15: inline small fixed-size `memcpy`/`memmove`/`memset` and lower dense `switch` statements to jump tables. M16 (optional): spill and phi slot quality (a spilled phi and its inputs share a slot; fewer slot-to-slot copies; callee-saved saves only where needed). Each is its own pull request into `own-backend`, `-O1` only, with `-O0` byte-identical.

**M15 as built.** `src/backend/memops.rs`: at `-O1` a non-volatile `llvm.memcpy` or `llvm.memset` of at most 64 bytes, or `llvm.memmove` of at most 56, with a constant length, is copied with 16-byte `movdqu` chunks (SSE2) and 8/4/2/1-byte moves; a tail is one more chunk that ends at the last byte and overlaps its neighbour. A `memmove` loads every chunk (into `%xmm0`, `%xmm1`, `%rax`, `%rcx`, `%rdx`) before it stores any, so overlapping operands in either direction are copied as the LLVM Language Reference requires; that is what bounds it at 56 bytes. These operations are not ABI calls for the allocator (`liveness::is_abi_call`), so nothing is saved around them; a volatile one keeps the `rep movsb` form. `src/backend/switch.rs`: a `switch` on an `i8`–`i64` value with at least four cases whose span is at most three entries per case (and at most 4,096) jumps through a table after one unsigned range check; a sparse one with at least six cases searches a balanced tree of unsigned compares; shorter ones keep the chain. The table follows the indirect jump in the function's own section and holds `.long target - table` (GNU `as` manual, "Expressions"), so it needs no relocation, stays position-independent and works for functions in COMDAT or named sections.

**M16 as built.** Two passes at the end of the `-O1` allocator, `src/backend/regalloc/slots.rs` and `src/backend/regalloc/wrap.rs`; `-O0` does not run either. *Slot sharing.* A spilled 8-byte phi (an integer up to 64 bits, a pointer, `float` or `double`) is written *directly* when it is not live at the end of any predecessor and its block is not an `indirectbr` target: each predecessor stores its incoming value into the phi's own slot, and the phi has neither the incoming slot nor the copy at the top of its block that every spilled phi had before. Not being live at a predecessor's end is the "lost copy" condition; a phi that a sibling phi on the same edge still reads keeps the old two-step scheme (17 phis in all of `sqlite3.c`). Then a direct phi and its spilled incoming values, and the two sides of an identity cast, are joined into one slot class with union–find when no two members are live at the same position with different values: the interference test of Budimlić et al., "Fast Copy Coalescing and Live-Range Identification" (PLDI 2002), on the point liveness the register coalescer uses. A copy between members of one class is not emitted. Three things are added to that liveness: a direct phi's write at the end of each predecessor; the operands of an `icmp` that selection fuses into the conditional branch, which are read after the edge copies; and three kinds of meeting point that do not count as interference — a phi and its incoming value at the end of that predecessor, the two sides of an identity cast, and the result of an integer `Bin`, `PtrOff` or `PtrIndex` and an operand whose last use it is (selection reads every operand of these before it stores the result: the register-aware patterns compute in `%r11` and store last, the general ones load `%rax`/`%rcx` first). So `x = x + y` in a loop, with `x` in memory, now updates one slot instead of computing into a new slot and copying it back on the edge. `src/backend/frame.rs` gives each class one 8-byte slot outside the region that block-local values share. *Shrink-wrapping* (Chow, "Minimizing Register Usage Penalty at Procedure Calls", PLDI 1988), per callee-saved register: the save goes at the nearest common dominator S of the blocks that use the register, and only the returns S dominates restore it. A register keeps its prologue save when it holds a parameter, the entry block uses it, S is the entry block, S is on a cycle, or some return reachable from S is not dominated by S. A function's early-exit path then runs no saves or restores (`sqlite3.c`: 9,112 prologue saves become 8,183).

**M17–M22 (approved 2026-12-06, after M16 was merged).** A fresh callgrind profile of the programs at M16 (M17), then a Lua compile-time check at `-O1` (M18), then four further `-O1` speed steps whose order M17 may change: loop rotation, branch inversion and jump threading (M19); inlining of medium-sized functions (M20); better register allocation for hot loops (M21); and leftover copy and constant-materialisation clean-ups (M22). Each is its own pull request into `own-backend`, with `-O0` byte-identical, the usual gates, `own_big_bench` against the previous milestone, and compile time recorded. The estimates on M19–M22 predate M14–M16. M18 comes before those new passes because more inlining will add compile time.

## 12. Assembler syntax, linking and the driver flag

- **Syntax.** AT&T syntax for the GNU assembler (`as`, from GNU Binutils): `op source, destination`, registers prefixed `%`, immediates `$`, size suffixes on instructions. Local labels use the `.L` prefix so they do not become symbols. Each function is introduced by `.text`, `.globl` (unless internal), `.p2align 4`, `.type f, @function`, and closed by `.size f, .-f`.
- **Assembling and linking.** The system C compiler driver (`cc`, normally GCC on Linux; `$HCC_CC` overrides it) assembles the `.s` files and links them with the C library, start-up files and `-lm` / `-pthread` as needed, used purely as a black-box tool, as Clang is used for linking today. Clang is not needed on the own-back-end path.
- **Driver flag.** `--backend=own` (the default stays `--backend=llvm`):
  - `hcc --backend=own -S FILE.c -o FILE.s` writes assembly;
  - `hcc --backend=own -c FILE.c -o FILE.o` writes an object (via `cc -c`);
  - `hcc --backend=own --link FILE.c ... -o PROGRAM` builds a program, accepting `.c`, `.s`, `.o` and `.a` inputs and the same `-l`, `-L`, `-Wl,` options as today;
  - `-O0` uses the spill-everything baseline; `-O1` and above turn on the three optimisations;
  - any target other than `x86_64-linux-gnu` with `--backend=own` is a command-line error (exit status 2);
  - an IR construct the back end does not support yet is an ordinary error naming the construct (exit status 1), never a crash or a silent miscompile.
- **Code layout.** A new `src/backend/` directory: `mod.rs` (entry point), `reader.rs` (LLVM text to BIR), `bir.rs`, `verify.rs`, `layout.rs` (struct layout from the data layout string), `opt/` (one file per optimisation), `isel.rs`, `call.rs` (calling convention), `frame.rs`, `regalloc/` (spill-everything and linear scan), `data.rs` (globals) and `emit.rs` (assembly text). It follows CODING_STANDARDS.md: no `unsafe`, files under about 1,200 lines, a `//!` introduction on each module, and a failing test before each fix.

## 13. Testing strategy

The guiding rule from PLAN.md: every test program is checked against the LLVM-path build of the same program. The existing runners each gain a way to select the own back end; these are small changes to test tools, not to the compiler.

1. **Reader round trip (before any code generation).** The reader gets a printer that writes BIR back out as LLVM text. Every IR file from the harness, the torture tests, Lua and SQLite is read, printed, and built with Clang; the programs must behave exactly as before. This proves the reader understands everything hcc writes before a single instruction is generated.
2. **Unit tests** for each instruction pattern, each calling-convention case, each optimisation (before and after BIR), and the verifier.
3. **Differential harness.** `harness/run_tests.py --backend own` builds each program under `tests/` with `hcc --backend=own` and compares it with the LLVM-path build (and, as now, with Clang). A separate known-failures file lists what the own back end does not handle yet; it shrinks to empty by milestone 6.
4. **Calling-convention fuzzing.** `tools/abi_fuzz.py` and the `tests/xabi/` pairs link our object files with Clang-built ones in both directions, which is the strongest check that we follow the ABI and not just agree with ourselves.
5. **GCC torture tests and Csmith.** The same runners with the new flag, measured against what the LLVM path passes (1,412 torture tests today, all CI Csmith seeds).
6. **Big programs (stretch).** Lua's own test suite, SQLite, and DOOM's per-frame hashes, built both ways.
7. **Each optimisation level.** Every suite is run at `-O0` (baseline) and `-O1` (optimised), so an optimisation bug shows up as an `-O1`-only failure.
8. **CI.** One new job, `own-backend`, on the step 18 branch only: build, unit tests, reader round trip, harness, then torture and Csmith once milestone 6 is reached. It is marked allowed-to-fail (`continue-on-error`) until the owner decides otherwise, so it never blocks other work. When something fails, `tools/reduce/` shrinks the program.

## 14. Milestones and gates

Each milestone is one or two pull requests into the step 18 branch, with CI and CodeRabbit as usual. "Pass" always means: same exit status and output as the LLVM-path build.

| # | Milestone | Gate (how we know it is done) |
|---|---|---|
| M0 | Scaffolding and reader | `--backend=own` flag; the reader and verifier accept every IR file from the harness, torture, Lua and SQLite; the round trip through Clang passes the whole harness (231/231) and the torture tests the LLVM path passes. |
| M1 | Integer functions returning constants | `tests/01_return_const.c`, `02_add.c` and a few hand-written programs pass with spill-everything. |
| M2 | Integers, pointers, control flow, simple calls | Locals, globals, strings, loops, `switch`, calls with up to six integer arguments and `printf`: at least 60 of the `tests/*.c` programs pass, including hello world. |
| M3 | Full calling convention | Stack arguments, structs by value (`Direct`, `Memory`, `sret`), varargs on both sides, `signext`/`zeroext`: the `tests/xabi/` pairs that use no floating point or `__int128` pass both ways, and 1,000 integer-only `abi_fuzz.py` seeds pass (this needs a small new option in that tool, which today always mixes in floating types). |
| M4 | Floating point and `__int128` | `float`, `double`, `long double` (x87), `__int128`: all `tests/xabi/` pairs pass both ways; 1,000 `abi_fuzz.py` seeds with all types (including `--int128`) pass; the floating harness programs pass. |
| M5 | Everything else hcc writes | Computed `goto`, VLAs, atomics, thread-locals, inline `asm`, constructors, `weak`, aliases, sections, the intrinsics: **the whole harness passes** (231/231 at today's count) with the own back end at `-O0`. |
| M6 | Torture and Csmith | At least 95% of the torture tests the LLVM path passes, then 100% (or a short known-failures list, each with a reason, that the owner approves); all CI Csmith seeds agree; a local Csmith campaign of 1,000 seeds with no disagreement. The `own-backend` CI job runs these. |
| M7 | Constant folding and dead-code removal | All gates of M5 and M6 still pass at `-O1`; the constant-folding fuzz test passes; generated code is measurably smaller on the harness. |
| M8 | Keeping values in registers | Register promotion plus linear scan: all earlier gates pass at `-O1`; on a fixed benchmark set chosen at M7 (the longest-running harness and torture programs plus a few Csmith programs), programs run at least twice as fast as the spill-everything build. Speed against LLVM `-O0` and `-O2` is reported, not gated. |
| M9 | Big programs (stretch) | Lua's test suite passes; SQLite's tests in `run_sqlite.py` pass; DOOM's demos give the same frame hashes. Then a STATUS.md summary and the owner's decision on what happens next. |
| M10 | Fuller register allocation | At `-O1` only (`-O0` output stays byte-identical to M9): allocate across all usable general registers, including the caller-saved ones (`%rax`, `%rcx`, `%rdx`, `%rsi`, `%rdi`, `%r8`–`%r11`), with correct save/restore around calls; prefer callee-saved registers for values live across a call; respect fixed-register constraints (argument and return registers, `div`/`shift`/`rep`, varargs `%al`); copy coalescing; live-range splitting where it is cheap. Floats in `%xmm` stay later. All earlier gates still pass at `-O0` and `-O1` (harness, torture, Csmith CI and a 1,000-seed campaign at own `-O1`, `abi_fuzz` at `-O1`, `constfold_fuzz`, Lua, SQLite and DOOM at own `-O1`). Speed against LLVM `-O0` and `-O2` is reported again (`tools/own_big_bench.py`). The owner approved this milestone on 2026-12-04, after M9. It was merged the same day as PR #100. |
| M11 | Floats in `%xmm` registers | At `-O1` only (`-O0` stays byte-identical): allocate `float` and `double` (and `<2 x float>`) in `%xmm0`–`%xmm15`, with save and restore around ABI calls, since every XMM data register is caller-saved (psABI 3.2.1); respect `%xmm0`–`%xmm7` as argument and return registers. `x86_fp80` stays in memory. All earlier gates still pass at `-O0` and `-O1`, and speed against LLVM `-O0` and `-O2` is reported again. The owner approved this milestone on 2026-12-04, after M10, as the first of three further PRs. |
| M12 | Instruction selection | At `-O1` only (`-O0` stays byte-identical): addressing-mode folding, `lea` when the result is an address, compare-and-branch fusion, and a small peephole pass (Davidson and Fraser, 1980). All earlier gates still pass at `-O0` and `-O1`, and speed is reported again. The owner approved this milestone on 2026-12-04, as the second of the three PRs. |
| M13 | CSE, GVN, LICM and inlining | At `-O1` only (`-O0` stays byte-identical): common-subexpression elimination and global value numbering (Alpern, Wegman and Zadeck, 1988; Click, 1995); loop-invariant code motion (Click, 1995); and inlining of small functions (Ayers, Gottlieb and Schooler, 1997). All earlier gates still pass at `-O0` and `-O1`, and speed is reported again. The owner approved this milestone on 2026-12-04, as the third of the three PRs. |
| M14 | Register-aware instruction selection | At `-O1` only (`-O0` stays byte-identical): operations run directly on the allocated homes, frame slots and immediates instead of routing every operand through `%rax`/`%rcx`; no eviction around patterns that leave those registers alone; copy, constant and jump cleanup in the peephole pass (Davidson and Fraser, 1980). All earlier gates still pass, and speed is reported against M13. The owner approved this milestone on 2026-12-05, after the profile. |
| M15 | Small `memcpy`/`memset` inline, `switch` jump tables | At `-O1` only. The owner approved this milestone on 2026-12-05, after M14. |
| M16 | Spill and phi slot quality (optional) | At `-O1` only (`-O0` stays byte-identical): a spilled phi and its incoming values share one slot where their live ranges allow, fewer slot-to-slot copies, callee-saved saves and restores only on the paths that need them. All earlier gates still pass, and speed is reported against M15. The owner approved this milestone on 2026-12-05, as optional, and started it on 2026-12-06. |
| M17 | Fresh profile of the programs at M16 | Callgrind profile of Lua, SQLite, DOOM, QuickJS, zlib and awk at own `-O1`, using the same method as the profile that led to M14–M16 (`tools/prof` on the `profile-m14` branch). The awk workload is that branch's `awk_work.awk` over 60,000 generated lines; M17 reuses the M14 input file when it is present so the counts stay comparable, or else generates 60,000 lines of the same shape (a line index, an integer, a three-decimal float, and three to nine tokens from the twenty word stems the script looks for) and records how it was made. The report re-ranks M19–M22 with current numbers (the estimates below predate M14–M16). No compiler code change is required. The owner approved this milestone on 2026-12-06, after M16. |
| M18 | Lua compile-time check at `-O1` | Time each `-O1` pass, find the hot spot (likely an M13 pass: GVN, LICM, inlining or live intervals), and fix it without changing output. Target: Lua own `-O1` compile wall time at or below llvm `-O2` (at M16: 1.335 s against llvm `-O2` 1.016 s in the compile-time table of [docs/BACKEND_PERF.md](BACKEND_PERF.md); it was 0.659 s at M12 and 1.108 s at M13; SQLite went from 6.420 s to 9.077 s). `-O0` stays byte-identical. All earlier gates still pass, and compile time is recorded. This comes before M19–M22 because more inlining will add compile time. The owner approved this milestone on 2026-12-06, after M16. |
| M19 | Loop rotation, branch inversion and jump threading | At `-O1` only (`-O0` stays byte-identical): loop rotation, branch inversion, and jump threading or boolean-chain cleanup. The pre-M14 profile estimated 1.06–1.13×, with zlib and DOOM gaining most; M17 may revise this. All earlier gates still pass, speed is reported against the previous milestone, and compile time is recorded. The owner approved this milestone on 2026-12-06, after M16. |
| M20 | Inlining of medium-sized functions | At `-O1` only (`-O0` stays byte-identical): inline medium-sized functions (the compiled programs currently make 2.5–10 times more calls than LLVM `-O2`; QuickJS, SQLite and Lua would gain most), kept inside a compile-time and code-size budget. All earlier gates still pass, speed is reported against the previous milestone, and compile time is recorded. The owner approved this milestone on 2026-12-06, after M16. M17 may re-rank this relative to M19, M21 and M22. |
| M21 | Better register allocation for hot loops | At `-O1` only (`-O0` stays byte-identical): keep more loop variables in registers rather than on the stack (zlib and SQLite would gain most). This is the largest of M19–M22. All earlier gates still pass, speed is reported against the previous milestone, and compile time is recorded. The owner approved this milestone on 2026-12-06, after M16. M17 may re-rank this relative to M19, M20 and M22. |
| M22 | Leftover copy and constant-materialisation clean-ups | At `-O1` only (`-O0` stays byte-identical): remaining extra copies and constants loaded into registers before use. All earlier gates still pass, speed is reported against the previous milestone, and compile time is recorded. The owner approved this milestone on 2026-12-06, after M16. M17 may re-rank this relative to M19–M21. |

Order matters: the baseline (M1 to M6) is finished before the speed-ups (M7, M8, M10–M22), so each speed-up is measured against a back end that is already correct. M9 measured the big programs after M8; M10 improved the general-register allocator; M11–M13 then put floats in `%xmm`, tighten instruction selection, and add value numbering, loop-invariant motion and inlining; M14–M16 follow a profile of the big programs (register-aware selection, then small copies and jump tables, then spill quality). After M16, M17 profiles again and M18 checks Lua compile time, then M19–M22 are further `-O1` speed steps whose order M17 may change.

## 15. Decisions (approved by the owner on 2026-11-29)

The owner approved all seven recommendations on 2026-11-29.

1. **Starting point (section 3): Option A.** The back end reads the LLVM text hcc already writes and converts it into BIR as its first step. It reuses every C rule hcc already has and leaves the default path untouched. (PLAN.md speaks of "this compiler's own intermediate form"; today the only one hcc has after the checked tree is the LLVM text it writes, and BIR is the back end's own form.) Not chosen: a second lowering from the checked tree (B) or reworking `irgen` (C).
2. **Branch and reviews.** A long-lived branch `own-backend`; each milestone is a pull request into it, and `main` is merged into it regularly. `.coderabbit.yaml` on `main` lists `"^own-backend$"` under `reviews.auto_review.base_branches` (CodeRabbit adds those branches to the default branch), so CodeRabbit reviews those pull requests automatically. CI already runs on pull requests into any branch.
3. **References.** Step 18 code is written from exactly the list in section 18: the ABI and instruction-set manuals, plus the LLVM Language Reference, the GNU assembler manual, the ELF and TLS specifications, and the named published algorithm papers. None of these is compiler source.
4. **Linker driver: the system `cc`** (normally GCC), overridable with `$HCC_CC`, used as a black-box assembler and linker driver, so the own-back-end path needs no LLVM.
5. **Processors: baseline x86-64 only** (SSE2). No `popcnt`, `lzcnt`, SSE3 or SSE4 instructions. hcc's IR names no processor model, so the LLVM path also targets baseline x86-64.
6. **CI.** The `own-backend` job is allowed to fail until M6 is reached, then becomes required on the step 18 branch only. It does not run on `main` unless the back end is later merged there.
7. **Where it ends.** After M9 the results were reported and, on 2026-12-04, the owner approved a further milestone (M10, fuller register allocation) rather than merging, parking or archiving the back end then. After M10 was merged, on the same day, the owner approved three further milestones in three pull requests (M11, floats in `%xmm`; M12, instruction selection; M13, CSE/GVN, loop-invariant code motion and inlining) rather than merging the back end into `main` then. After M13 the results were reported again. After M16 was merged, on 2026-12-06, the owner approved six further milestones (M17, a fresh profile; M18, a Lua compile-time check; M19–M22, further `-O1` speed steps) rather than merging the back end into `main` then. After those milestones the results are reported again and the owner decides whether the back end is merged into `main` as an experimental, off-by-default option, stays on its branch, or is archived. It does not become a default without a separate decision, as PLAN.md says.

## 16. Risks

- **The long tail.** The last few percent (rare torture tests, x87 corner cases, unusual struct shapes) take a disproportionate amount of time. *Mitigation:* the milestone gates are percentages first, and anything unsupported fails cleanly.
- **ABI mistakes that agree with themselves.** If both halves of a call are built by our back end, a mistake can cancel out. *Mitigation:* `abi_fuzz.py` and `tests/xabi/` always mix our objects with Clang-built ones, and every program calls the system C library.
- **`main` moves under the branch.** A change to `irgen` on `main` may write IR the reader does not know. *Mitigation:* the reader rejects unknown constructs with a clear error, and the round-trip test runs on every merge from `main`.
- **x87 `long double`.** The x87 unit is stack-based and awkward. *Mitigation:* `long double` values always live in memory and use short fixed sequences.
- **Wrong code that passes the tests.** *Mitigation:* the verifier after every pass, the spill-everything reference build, both optimisation levels, and two independent reference builds of every test (the LLVM-path build and Clang's own build).
- **Clean-room.** Code generation is an area where it is tempting to look at how other compilers do it. *Mitigation:* the source list in section 18, CodeRabbit's path instructions extended to `src/backend/` (they already forbid adapting other compilers), and no compiler, assembler or C library source is fetched or opened for this work.
- **Cost and time.** This is the largest step since the C11 work. *Mitigation:* milestones are independent pull requests; the work can stop after any of them with something useful kept.
- **Expectations.** The generated code will be slower than LLVM's `-O2`, possibly by several times. That is expected for an experiment and is reported, not hidden.

## 17. Effort estimate

Rough sizes of new Rust code, including unit tests: reader and BIR about 3,000 lines; instruction selection, calls and frames about 4,000; register allocation about 1,500; optimisations about 1,500; data, driver and harness changes about 1,000. In total roughly **10,000 to 14,000 lines**, comparable to hcc's existing IR generator and its tests (10,650 lines in `src/irgen/`), in about **15 to 25 pull requests**. At the pace of steps 12 to 17 that is roughly **4 to 8 weeks** of agent work plus the owner's review time, with M0 to M5 about half of it. The uncertainty is high, mostly in M6 (torture) and M9 (big programs).

## 18. Clean-room sources

Allowed for step 18 (approved by the owner on 2026-11-29, section 15, decision 3):

- System V Application Binary Interface, AMD64 Architecture Processor Supplement (psABI), version 1.0, 12 March 2025.
- Intel 64 and IA-32 Architectures Software Developer's Manual (instruction set reference and volume 3, memory ordering), and the AMD64 Architecture Programmer's Manual.
- System V gABI (ELF format) and Ulrich Drepper, "ELF Handling For Thread-Local Storage".
- The GNU assembler (`as`) manual, for AT&T syntax and directives.
- The LLVM Language Reference (to read hcc's IR) and C11 (N1570).
- Published algorithm papers: Poletto and Sarkar (1999), linear scan register allocation; Traub, Holloway and Smith (1998), second-chance binpacking; Wimmer and Franz (2010), linear scan on SSA; Cytron, Ferrante, Rosen, Wegman and Zadeck (1991), SSA construction; Cooper, Harvey and Kennedy (2001), dominators; Davidson and Fraser (1980), peephole optimisation; Alpern, Wegman and Zadeck (1988), value numbering; Click (1995), global code motion and global value numbering; Ayers, Gottlieb and Schooler (1997), inlining.

Not allowed: the source of LLVM (including its back ends), Clang, GCC, any other compiler or assembler, or C library; compiler code generated by ChatGPT or another AI assistant. Clang, GCC, `as` and `ld` are used only as black-box tools and oracles.

## 19. How this fits PLAN.md and STATUS.md

Step 17 (performance tuning) is closed (STATUS.md, "Further performance tuning (step 17)"). Step 18 is the final phase of the forward plan; step 19 (C23, WebAssembly, RISC-V) does not start before it. docs/REBUILD_SPEC.md places the optional fresh rebuild after step 18 and leaves an own back end out of that specification. When step 18 starts, STATUS.md gets a "step 18" section that records each milestone's gate results, and PLAN.md step 18 links to this note.

## Glossary

- **`alloca`**: the LLVM instruction that reserves a stack slot for a local variable.
- **AT&T syntax**: the way the GNU assembler writes x86 instructions: `addl %esi, %eax` means "add `%esi` into `%eax`".
- **Basic block**: a straight run of instructions with one way in and one jump, branch or return at the end.
- **`byval` / `sret`**: LLVM markers for a struct passed by copying it onto the stack (`byval`), and for a struct result written into memory the caller provides (`sret`).
- **Constant folding**: doing arithmetic on known constants while compiling, so the program does not repeat it every run.
- **Dead-code removal**: deleting instructions whose results are never used and code that can never run.
- **ELF**: the file format for programs and object files on Linux.
- **GOT / PLT**: the global offset table and procedure linkage table, two small tables the linker builds so code can reach variables and functions whose final address is only known when the program starts.
- **Instruction selection**: choosing the actual x86-64 instructions for each step of the program.
- **Intrinsic**: a built-in LLVM operation with a name like `llvm.memcpy`, used for things C has no operator for.
- **Linear scan**: a simple, fast way to decide which values get registers, by walking through the function once.
- **PIC / PIE**: position-independent code and executables: code that works wherever the system loads it in memory, which modern Linux uses by default for security.
- **`phi`**: an SSA instruction that picks a value according to which block control came from (for example the result of `a && b`).
- **psABI**: the System V AMD64 processor supplement, the rulebook for calls, stack layout, data layout and object files on 64-bit Intel/AMD Linux.
- **Relocation**: a note in an object file asking the linker to fill in an address once it is known.
- **Register allocation**: deciding which values live in the processor's registers and which go to memory ("spilling").
- **Spill**: storing a value in memory because no register is free for it.
- **SSA (static single assignment)**: a way of writing a program in which every temporary value is set exactly once, which makes analysis simpler.
- **SSE / XMM registers**: the floating-point instructions and registers every 64-bit Intel/AMD processor has; `float` and `double` use them.
- **TLS (thread-local storage)**: variables that have a separate copy in each thread (`_Thread_local` in C).
- **Translation unit**: one `.c` file after its `#include`s are expanded; hcc compiles one at a time.
- **x87**: the older floating-point unit of x86 processors; on Linux it is still used for `long double`.
