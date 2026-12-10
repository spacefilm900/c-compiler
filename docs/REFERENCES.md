# External references

This is the register of every external source hcc relies on: standards, ABI documents, manuals, papers, tutorials, test suites, tools and the compilers used as oracles. It exists so that anyone can see where each design decision, test input and measurement method came from, and so that the clean-room claim in [README.md](../README.md#clean-room-provenance) can be checked against a list instead of a memory.

On 2026-12-10 Keith Haviland made it a standing objective to track the project's external references as accurately and completely as possible. The rule that keeps this file current is in [CONTRIBUTING.md](../CONTRIBUTING.md#external-references), [AGENTS.md](../AGENTS.md#external-references) and [CODING_STANDARDS.md](../CODING_STANDARDS.md).

**Last full audit: 2026-12-10**, against `main` at `263648b` and `own-backend` at `f3694d1` (M29 merged). The audit read every Markdown file, every code comment, all 122 pull requests (title and description) and the commit messages on both branches. Milestone M30 (branch `backend-m30`, not merged) is noted where it adds a source.

## How to read this register

- **Entry ID.** `S` language and related standards, `A` platform ABIs and object formats, `L` LLVM, `M` manuals, `P` published papers, `T` tutorials and working practices, `D` test suites and programs, `U` tools, `O` black-box oracles, `X` conventions. IDs are stable; do not renumber.
- **Cited in.** The files (or sections) that name the source. Source files under `src/` are given by path; a clause number inside a code comment counts as a citation.
- **Introduced.** The pull request and date that first brought the source into the repository. "PR #n" is a pull request into `main` unless the entry says `own-backend`.
- **Branch.** `main` means the source is cited on `main`. `own-backend` means it is cited only on the experimental x86-64 back end (PLAN.md step 18), which is not merged into `main`. This register lives on `main` and lists both, so that the record is complete.
- **Status.** `verified` means the citation details were checked on 2026-12-10 against the source's own public page or a bibliographic record (the DOI record for papers; the document itself for the System V psABI and N1570). `unverified` says what could not be checked. A **GAP** names something the repository itself leaves vague or gets wrong.
- **Clean-room use.** Standards, ABI documents, manuals and papers may inform compiler code. Test suites, programs and tools are inputs or black boxes: nothing from them is copied into the compiler. Oracles (Clang, GCC, LLVM tools) are run, and their source is never read.

Entries per group: language and related standards 5; platform ABIs and object formats 11; LLVM 2; manuals 5; published papers 23; tutorials and working practices 2; test suites and programs 16; tools 13; black-box oracles 3; conventions 2.

## Where the design comes from

hcc's pipeline is the conventional compiler structure: **lexer → preprocessor → parser → AST → semantic analysis → IR generation**, written in Rust.

- **Order of the stages: N1570 5.1.1.2 (translation phases).** The standard's eight translation phases fix the order: splice lines, split into tokens, run the preprocessor, then analyse the program. `DESIGN.md` says the built-in preprocessor "runs translation phases 1–4 before the parser", and `src/pp/mod.rs`, `src/pp/scan.rs` and `src/pp/clock.rs` cite the phases by number. See [S1](#s1--n1570-the-c11-standard).
- **Shape of the parser: N1570 clause 6.** The parser is hand-written recursive descent. `src/parser/mod.rs` records that "expression precedence follows the C standard", and every parser file cites the clause it implements (for example `C11 6.4.5` for string literals). N1570 gives the grammar in clause 6 and summarises it in Annex A. The repository cites clause 6 per construct; it does not cite Annex A anywhere, so nothing in the repository records Annex A as the working grammar (see the gaps list).
- **Final stage: LLVM IR as text, written from the LLVM Language Reference.** [L1](#l1--llvm-language-reference) defines the output. The LLVM Kaleidoscope tutorial ([T1](#t1--llvm-kaleidoscope-tutorial)) builds a lexer, then a parser and syntax tree, then code that writes LLVM IR. `PLAN.md` lists "Kaleidoscope-style tutorials" as an allowed reference for that staging. **No file in the repository records that the tutorial was actually consulted**, so it is listed as allowed, not as a confirmed source.
- **The overall split into tokens, syntax tree, type checking and code generation** is the textbook compiler structure used by compiler courses for decades. It is not owned by any one compiler, and no source says otherwise.
- **How it entered the repository.** The initial subset compiler (3,503 lines of Rust in `src/`: `lexer.rs`, `parser.rs`, `ast.rs`, `sema.rs`, `irgen.rs`, `driver.rs` and a few smaller files) was imported in [PR #1](https://github.com/spacefilm900/c-compiler/pull/1), commit `3b9d33e`, on 2026-11-09. Its `lib.rs` header says: "The frontend is original Rust written from the C standard, the LLVM Language Reference, and the System V ABI. It is not derived from Clang or GCC." Everything since has grown from those files under the same rules.
- **The own back end (PLAN.md step 18)** has its own design note, `docs/BACKEND_DESIGN.md`, which lists its allowed sources in section 18. Its design choices are tied to papers in group P and to the profile documents `docs/BACKEND_PROFILE_M*.md` on `own-backend`.

## Language and related standards

### S1 · N1570, the C11 standard
- **Citation:** ISO/IEC JTC 1/SC 22/WG 14, document N1570, "Programming languages — C", Committee Draft, 12 April 2011 (the final public draft of ISO/IEC 9899:2011; the repository treats it as having the same technical content).
- **URL:** https://www.open-std.org/jtc1/sc22/wg14/www/docs/n1570.pdf
- **Used for:** the meaning of every C construct: preprocessor, types, conversions, declarations, expressions, statements, and the translation phases.
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `AGENTS.md`, `CODING_STANDARDS.md`, `PLAN.md`, `docs/C11_CONFORMANCE.md` (maps clauses 5 to 7 to code and tests), `docs/LANGUAGE.md`, `docs/REBUILD_SPEC.md`, `docs/BACKEND_DESIGN.md`, and clause numbers in comments throughout `src/` (the lexer, preprocessor, parser, semantic analysis and IR generation).
- **Introduced:** PR #1 (2026-11-09) as "the C standard"; named as N1570 from PR #20 (2026-11-11).
- **Branch:** main, own-backend.
- **Status:** verified (title page of the document: "N1570, April 12, 2011"). Formal ISO/IEC 9899:2011 is not used; `docs/C11_CONFORMANCE.md` says no validated conformance suite has been run.

### S2 · IEEE 754, floating-point arithmetic
- **Citation:** IEEE Std 754, "IEEE Standard for Floating-Point Arithmetic". Revision (2008 or 2019): not recorded.
- **URL:** https://standards.ieee.org/ieee/754/6210/ (the 2019 revision's page)
- **Used for:** binary32/64/80/128 formats, rounding, NaN handling in constant folding and target `long double` handling.
- **Cited in:** `src/fp128.rs`, `src/fp80.rs`, `src/float.rs`, `src/backend/opt/constfold.rs` (own-backend), `src/target_tests.rs`, `docs/REBUILD_SPEC.md`.
- **Introduced:** PR #15 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** unverified: the revision the code was checked against is not recorded.

### S3 · The Unicode Standard and ISO/IEC 10646
- **Citation:** The Unicode Standard, Unicode Consortium (version not recorded); ISO/IEC 10646 (named in one comment).
- **URL:** https://www.unicode.org/versions/latest/
- **Used for:** the display width of East Asian characters in diagnostic carets (`src/driver.rs`) and the code-point limit for universal character names (`src/ucn.rs`). The identifier character ranges themselves come from N1570 Annex D (S1), not from Unicode.
- **Cited in:** `src/driver.rs`, `src/ucn.rs`, `docs/REBUILD_SPEC.md`.
- **Introduced:** PR #70 (2026-11-25) for the East Asian width table; PR #76 (2026-11-25) for universal character names.
- **Branch:** main, own-backend.
- **Status:** unverified: version not recorded.

### S4 · POSIX
- **Citation:** The Open Group, POSIX.1 (IEEE Std 1003.1). Edition not recorded.
- **URL:** https://pubs.opengroup.org/onlinepubs/9799919799/ (the 2024 edition's page; whether it matches what was consulted is unrecorded)
- **Used for:** `<threads.h>` implemented over POSIX threads (`src/link.rs`, `src/driver.rs`), the POSIX declarations that system headers hide in strict mode (`src/pp/mod.rs`), and the POSIX header tests under `tests/posix/`. It is also the name of the "Independent POSIX AWK Challenge" suite (D6).
- **Cited in:** `docs/REBUILD_SPEC.md` (section 4, as an allowed public specification), `src/link.rs`, `src/driver.rs`, `src/pp/mod.rs`, `scripts/build_onetrueawk.sh`, `README.md`, `docs/USER_GUIDE.md`. It is named, not cited by section.
- **Introduced:** PR #17 (2026-11-10); `<threads.h>` in PR #57.
- **Branch:** main, own-backend.
- **Status:** unverified: edition not recorded and no section is cited.

### S5 · ISO/IEC TS 18661-3
- **Citation:** ISO/IEC TS 18661-3, "Floating-point extensions for C — Interchange and extended types". Year not recorded.
- **URL:** none stable (a paid ISO document).
- **Used for:** one comment noting that `_Float16` is a reserved identifier in C11 (the compiler does not implement the TS).
- **Cited in:** `src/parser/record.rs`.
- **Introduced:** PR #37 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** unverified: citation exists only in a comment; year not recorded.

## Platform ABIs and object formats

### A1 · System V AMD64 psABI
- **Citation:** H.J. Lu, Michael Matz, Milind Girkar, Jan Hubička, Andreas Jaeger and Mark Mitchell (eds.), "System V Application Binary Interface, AMD64 Architecture Processor Supplement (With LP64 and ILP32 Programming Models)", Version 1.0, 12 March 2025.
- **URL:** https://gitlab.com/x86-psABIs/x86-64-ABI
- **Used for:** the sections the code cites: data representation (3.1.2), registers (3.2.1), the stack frame (3.2.2), parameter passing and aggregate classification (3.2.3), variable argument lists and the register save area (3.5.7, Figure 3.33), relocations (4.4, 4.4.1) and the general-dynamic TLS sequence (10.3, Table 10.1; in this version the TLS section sits in chapter 10). The frontend uses it to lower aggregates for LLVM IR (`src/abi.rs`); the own back end uses it to generate calls, frames and TLS accesses.
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `PLAN.md`, `docs/BACKEND_DESIGN.md` (which pins the version), `docs/REBUILD_SPEC.md`, `reports/platforms/macos-x86_64/README.md`, `src/abi.rs`, `src/target.rs`, and on `own-backend` the call, frame, TLS and floating-point back-end files.
- **Introduced:** PR #1 (2026-11-09) as "the System V ABI"; as "psABI" from PR #13 (2026-11-10); pinned to version 1.0 of 12 March 2025 in PR #85 (2026-11-29).
- **Branch:** main, own-backend.
- **Status:** verified against the document's title page (version and date) and its editor list.

### A2 · System V gABI and the ELF format
- **Citation:** "System V Application Binary Interface", Edition 4.1 (1997), generic part; the maintained ELF chapters 4 (Object Files) and 5 (Program Loading and Dynamic Linking).
- **URL:** https://www.sco.com/developers/gabi/
- **Used for:** ELF object layout, sections, symbols and relocation, for the own back end's assembly output and TLS sections.
- **Cited in:** `docs/BACKEND_DESIGN.md` (section 18), `AGENTS.md`, `PLAN.md` (step 18).
- **Introduced:** PR #85 (2026-11-29).
- **Branch:** own-backend (named on `main` in the step 18 design note).
- **Status:** verified that the document and URL exist and that Edition 4.1 is the 1997 generic ABI. **GAP:** the repository says "System V gABI (ELF format)" and "the ELF specification" without naming which edition or chapters it used.

### A3 · Drepper, "ELF Handling For Thread-Local Storage"
- **Citation:** Ulrich Drepper, "ELF Handling For Thread-Local Storage", Version 0.21, 22 August 2013.
- **URL:** https://www.akkadia.org/drepper/tls.pdf
- **Used for:** thread-local storage models, `.tdata`/`.tbss`, and the relocations the own back end emits for `_Thread_local`.
- **Cited in:** `docs/BACKEND_DESIGN.md` (section 18), `AGENTS.md`, `PLAN.md` (step 18).
- **Introduced:** PR #85 (2026-11-29).
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified (title page: version 0.21, 22 August 2013). The repository does not record which version it used; 0.21 is the latest.

### A4 · AAPCS64, the Arm 64-bit procedure call standard
- **Citation:** Arm, "Procedure Call Standard for the Arm 64-bit Architecture (AArch64)", document IHI 0055. Release used: not recorded.
- **URL:** https://github.com/ARM-software/abi-aa/blob/main/aapcs64/aapcs64.rst
- **Used for:** argument and result passing for arm64 Linux and macOS (HFAs, composites, `va_list`, register use).
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `PLAN.md`, `docs/REBUILD_SPEC.md`, `docs/USER_GUIDE.md`, `reports/platforms/linux-arm64/README.md`, `src/aapcs64.rs`, `src/irgen/vaarg.rs`.
- **Introduced:** PR #26 (2026-11-12) as an allowed reference; PR #36 (2026-11-14) for the code.
- **Branch:** main, own-backend.
- **Status:** verified that the document exists; at the audit the latest release was 2026Q3 (3 November 2026). **GAP:** the release the code was written from is not recorded.

### A5 · Apple, "Writing ARM64 code for Apple platforms"
- **Citation:** Apple Inc., "Writing ARM64 code for Apple platforms", Apple Developer Documentation. Date or revision: not recorded.
- **URL:** https://developer.apple.com/documentation/xcode/writing-arm64-code-for-apple-platforms
- **Used for:** the ways Apple's arm64 ABI differs from AAPCS64: caller-side extension of small arguments, argument slots, `long double`, reserved registers.
- **Cited in:** `src/aapcs64.rs`, `README.md`, `DESIGN.md`, `CONTRIBUTING.md` (as "Apple's arm64 rules").
- **Introduced:** PR #36 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** verified that the page exists and covers these points; revision not recorded (Apple pages are undated).

### A6 · Microsoft x64 calling convention
- **Citation:** Microsoft, "x64 calling convention", Microsoft Learn (C++ build documentation). Revision date: not recorded.
- **URL:** https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention
- **Used for:** Windows x64 argument passing, shadow space, aggregate and `__int128` handling.
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `src/win64.rs`, `reports/platforms/windows-x64/README.md`.
- **Introduced:** PR #52 (2026-11-19).
- **Branch:** main, own-backend.
- **Status:** verified that the page exists; revision date not recorded.

### A7 · Microsoft x64 software conventions
- **Citation:** Microsoft, "x64 software conventions" (also titled "x64 ABI conventions"), Microsoft Learn. Revision date: not recorded.
- **URL:** https://learn.microsoft.com/en-us/cpp/build/x64-software-conventions
- **Used for:** the Windows x64 type model and data conventions behind `src/win64.rs`.
- **Cited in:** `src/win64.rs`, `reports/platforms/windows-x64/README.md`.
- **Introduced:** PR #52 (2026-11-19).
- **Branch:** main, own-backend.
- **Status:** verified that the page exists; revision date not recorded. The repo says "x64 software conventions", Microsoft's page title is "x64 ABI conventions".

### A8 · Microsoft C language documentation and MSVC predefined macros
- **Citation:** Microsoft's "public ... C language documentation" is named in `reports/platforms/windows-x64/README.md` without a title, URL or date.
- **URL:** none recorded.
- **Used for:** the MSVC keyword and macro set (`__int64`, `__cdecl`, `__declspec`, `_MSC_VER` 1933 and others).
- **Cited in:** `reports/platforms/windows-x64/README.md`.
- **Introduced:** PR #52 (2026-11-19).
- **Branch:** main, own-backend.
- **Status:** unverified. **GAP:** no title or URL; candidates are Microsoft Learn's "Predefined macros" and "C language reference", but the repository does not say which pages were used.

### A9 · "SysV/ELF AArch64 ABI" (Arm)
- **Citation:** named as "the SysV/ELF AArch64 ABI" in `reports/platforms/linux-arm64/README.md`, with no document title.
- **URL:** none recorded. The likely documents are Arm's "ELF for the Arm 64-bit Architecture (AArch64)" and "System V ABI for the Arm 64-bit Architecture" (https://github.com/ARM-software/abi-aa), but the repository does not say.
- **Used for:** the arm64 Linux `va_list` layout and data model.
- **Cited in:** `reports/platforms/linux-arm64/README.md`.
- **Introduced:** PR #49 (2026-11-18).
- **Branch:** main, own-backend.
- **Status:** unverified. **GAP:** document not identified.

### A10 · Apple's x86-64 and Mach-O conventions
- **Citation:** named as "Apple's published x86-64 and Mach-O conventions" in `reports/platforms/macos-x86_64/README.md`, with no title.
- **URL:** none recorded.
- **Used for:** the macOS Intel target (triple, data layout, Mach-O layout, Darwin macros).
- **Cited in:** `reports/platforms/macos-x86_64/README.md`.
- **Introduced:** PR #50 (2026-11-18).
- **Branch:** main, own-backend.
- **Status:** unverified. **GAP:** document not identified.

### A11 · Mach-O, COFF/PE and DWARF (named, not yet cited for a specific use)
- **Citation:** the object and debug formats "ELF, Mach-O, COFF, DWARF" are listed as allowed public specifications in `docs/REBUILD_SPEC.md` section 4, and DWARF is the subject of PLAN.md step 22 (debug information, not started). No edition is named anywhere.
- **URL:** none recorded. DWARF: https://dwarfstd.org/.
- **Used for:** future work (step 22) and the rebuild specification.
- **Cited in:** `docs/REBUILD_SPEC.md`, `PLAN.md` (step 22), `docs/BACKEND_DESIGN.md` (non-goal).
- **Introduced:** PR #79 (rebuild specification) and PR #115 (step 22).
- **Branch:** main, own-backend.
- **Status:** unverified; planned. Add edition-level entries when step 22 starts.

## LLVM

### L1 · LLVM Language Reference
- **Citation:** LLVM Project, "LLVM Language Reference Manual". Version consulted: not recorded.
- **URL:** https://llvm.org/docs/LangRef.html
- **Used for:** the textual IR hcc writes (types, instructions, attributes, intrinsics, calling-convention attributes), and the IR subset the own back end reads (`src/backend/reader*.rs`).
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `AGENTS.md`, `PLAN.md`, `docs/BACKEND_DESIGN.md`, `docs/REBUILD_SPEC.md`, and comments in `src/irgen/` and `src/backend/`.
- **Introduced:** PR #1 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** verified that the page exists. **GAP:** version unrecorded. `DESIGN.md` records only that the output needs opaque pointers (LLVM 15+) and the 128-bit argument rule (LLVM 18+).

### L2 · LLVM libraries through their documented API (planned)
- **Citation:** PLAN.md step 21 allows LLVM "as a library through its documented API". No release is named, and no code uses this yet.
- **URL:** https://llvm.org/docs/ (API documentation to be named when step 21 starts).
- **Used for:** step 21, finished programs without a Clang install. Not started.
- **Cited in:** `PLAN.md` (step 21).
- **Introduced:** PR #115 (2026-12-07).
- **Branch:** own-backend (plan text); the rule applies to any branch.
- **Status:** planned. LLVM's source is never read, only its documented API.

## Manuals

### M1 · The GCC manual (GNU extensions)
- **Citation:** Free Software Foundation, "Using the GNU Compiler Collection (GCC)", and the online manual's sections on C extensions, built-ins, attributes, predefined macros and options. Manual edition: not recorded. `docs/LANGUAGE.md` records that GCC 14 was used as a black box beside it.
- **URL:** https://gcc.gnu.org/onlinedocs/
- **Used for:** what the GNU extensions mean in `-std=gnu11`: `typeof`, statement expressions, labels as values, attributes, built-ins, `-mms-bitfields`, predefined macros.
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `PLAN.md`, `docs/LANGUAGE.md`, `reports/platforms/*/README.md`, and comments in `src/` that name sections ("Labels as Values", "Other Built-in Functions Provided by GCC", "Common Predefined Macros" and others).
- **Introduced:** PR #23 (2026-11-11) as a citation; allowed as a clean-room source by the PLAN.md change in PR #26 (2026-11-12).
- **Branch:** main, own-backend.
- **Status:** verified that the manual exists at that URL. **GAP:** no edition recorded; cite the section and GCC version when a change relies on it.

### M2 · GNU assembler (`as`) manual
- **Citation:** Free Software Foundation, "Using as", the GNU assembler manual (binutils). Version: not recorded.
- **URL:** https://sourceware.org/binutils/docs/as/
- **Used for:** AT&T syntax and directives the own back end emits, `.p2align`/`.balign`, and the x86 option `-mbranches-within-32B-boundaries` (M29).
- **Cited in:** `docs/BACKEND_DESIGN.md` (section 18), `docs/BACKEND_PROFILE_M29.md`, `AGENTS.md`, `PLAN.md`.
- **Introduced:** PR #85 (2026-11-29); M29 use in PR #123 (2026-12-10).
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified that the manual exists; binutils version unrecorded.

### M3 · Intel 64 and IA-32 Architectures Software Developer's Manual
- **Citation:** Intel Corporation, "Intel 64 and IA-32 Architectures Software Developer's Manual", combined volumes 1, 2A–2D, 3A–3D and 4. Edition used: not recorded. At the audit the current download was version 093.
- **URL:** https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html
- **Used for:** instruction encodings and semantics (volume 2), addressing modes and the zero-extension rule (volume 1, 3.4.1.1; 3.7.5), memory ordering (volume 3A), and CPU identification (volume 3, CPUID).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PROFILE_M29.md`, and comments throughout `src/backend/` (instruction forms, addressing, zero-extension, memory ordering).
- **Introduced:** PR #85 (2026-11-29).
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified that the manual exists and that 093 was current at the audit; the edition the code was written from is unrecorded. **Not allowed:** Intel's *Optimization Reference Manual* is on the same page and is not an allowed source; the single citation of it was removed in commit `e9c8794` (2026-12-06).

### M4 · AMD64 Architecture Programmer's Manual
- **Citation:** Advanced Micro Devices, "AMD64 Architecture Programmer's Manual", Volume 1: Application Programming, publication 24592 (Volume 1 is the volume cited; "vol. 1, 1.4.2" is named in `src/backend/addr.rs`). Revision used: not recorded; revision 3.25 (28 May 2026) was current at the audit.
- **URL:** https://docs.amd.com/v/u/en-US/24592_3.25_APM_Vol1_PUB
- **Used for:** addressing modes in the own back end.
- **Cited in:** `docs/BACKEND_DESIGN.md` (section 18), `src/backend/addr.rs`.
- **Introduced:** PR #85 (2026-11-29).
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified that volume 1 exists at revision 3.25; edition used unrecorded.

### M5 · The Rust documentation
- **Citation:** the Rust Project's documentation (std, the Reference and the Book); allowed as a source for `hcc2` by `docs/REBUILD_SPEC.md` section 4. The toolchain is pinned in `rust-toolchain.toml` (Rust 1.85.1, edition 2021).
- **URL:** https://doc.rust-lang.org/
- **Used for:** the implementation language's own behaviour; not a design source for compiler semantics.
- **Cited in:** `docs/REBUILD_SPEC.md`, `rust-toolchain.toml`.
- **Introduced:** PR #1 (2026-11-09) for the language choice; PR #79 for the citation.
- **Branch:** main, own-backend.
- **Status:** verified that the site exists.

## Published papers

All papers below are used by the own back end (PLAN.md step 18) except Zeller and Hildebrandt, which is used on `main`. Bibliographic details were checked against the Crossref record of each paper's DOI on 2026-12-10; the Cooper–Harvey–Kennedy report was checked against the Rice University repository.

### P1 · Poletto and Sarkar, "Linear Scan Register Allocation"
- **Citation:** Massimiliano Poletto and Vivek Sarkar, "Linear Scan Register Allocation", ACM Transactions on Programming Languages and Systems 21(5), September 1999, pp. 895–913. DOI 10.1145/330249.330250.
- **URL:** https://doi.org/10.1145/330249.330250
- **Used for:** the register allocator (`src/backend/regalloc/linear.rs`), spill choice, and the interval-graph colouring that shares spill slots in `src/backend/slot_order.rs`.
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md` (sections 6, 11, 18), `docs/BACKEND_PROFILE_M17.md`, `src/backend/regalloc/{linear,liveness,cost,split,mod,tests}.rs`, `src/backend/slot_order.rs`.
- **Introduced:** PR #85 (2026-11-29); code in M8, PR #98 (2026-12-03).
- **Branch:** own-backend (named on `main` in `PLAN.md` and the design note).
- **Status:** verified.

### P2 · Traub, Holloway and Smith, "Quality and Speed in Linear-scan Register Allocation"
- **Citation:** Omri Traub, Glenn Holloway and Michael D. Smith, "Quality and Speed in Linear-scan Register Allocation", Proceedings of the ACM SIGPLAN 1998 Conference on Programming Language Design and Implementation (PLDI '98), 1998, pp. 142–151. DOI 10.1145/277650.277714.
- **URL:** https://doi.org/10.1145/277650.277714
- **Used for:** second-chance binpacking and interval splitting (M10), and splitting around loops (M27).
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PROFILE_M27.md`, `src/backend/regalloc/{split,region}.rs`.
- **Introduced:** M10, PR #100 (2026-12-04).
- **Branch:** own-backend.
- **Status:** verified.

### P3 · Wimmer and Mössenböck, "Optimized Interval Splitting in a Linear Scan Register Allocator"
- **Citation:** Christian Wimmer and Hanspeter Mössenböck, "Optimized Interval Splitting in a Linear Scan Register Allocator", Proceedings of the 1st ACM/USENIX International Conference on Virtual Execution Environments (VEE '05), 2005, pp. 132–141. DOI 10.1145/1064979.1064998.
- **URL:** https://doi.org/10.1145/1064979.1064998
- **Used for:** moving spill and reload code to the lowest-frequency edge into a loop (M27); block numbering for liveness.
- **Cited in:** `docs/BACKEND_PROFILE_M27.md`, `src/backend/regalloc/{region,liveness}.rs`.
- **Introduced:** M27, PR #121 (2026-12-09).
- **Branch:** own-backend.
- **Status:** verified. This is a different paper from P4; the design note's allowed list names P4 only (see the gaps).

### P4 · Wimmer and Franz, "Linear Scan Register Allocation on SSA Form"
- **Citation:** Christian Wimmer and Michael Franz, "Linear Scan Register Allocation on SSA Form", Proceedings of the 8th Annual IEEE/ACM International Symposium on Code Generation and Optimization (CGO '10), 2010, pp. 170–179. DOI 10.1145/1772954.1772979.
- **URL:** https://doi.org/10.1145/1772954.1772979
- **Used for:** register hints for phi, argument and return copies (`coalesce.rs`).
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md` (sections 11, 18), `src/backend/regalloc/coalesce.rs`.
- **Introduced:** M10, PR #100 (2026-12-04).
- **Branch:** own-backend.
- **Status:** verified.

### P5 · Cytron, Ferrante, Rosen, Wegman and Zadeck, SSA construction
- **Citation:** Ron Cytron, Jeanne Ferrante, Barry K. Rosen, Mark N. Wegman and F. Kenneth Zadeck, "Efficiently Computing Static Single Assignment Form and the Control Dependence Graph", ACM Transactions on Programming Languages and Systems 13(4), October 1991, pp. 451–490. DOI 10.1145/115372.115320.
- **URL:** https://doi.org/10.1145/115372.115320
- **Used for:** promoting memory slots to SSA values with phi placement at dominance frontiers (`mem2reg.rs`); mark-and-sweep removal of dead phi webs (`dce.rs`, section 7.1); one join-point case in `branch.rs`.
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/opt/{mem2reg,dce,branch}.rs`.
- **Introduced:** PR #85 (2026-11-29); code in M8, PR #98.
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified. The repository sometimes writes "Cytron et al., 1991" and sometimes "TOPLAS 1991"; both are this paper.

### P6 · Cooper, Harvey and Kennedy, "A Simple, Fast Dominance Algorithm"
- **Citation:** Keith D. Cooper, Timothy J. Harvey and Ken Kennedy, "A Simple, Fast Dominance Algorithm", Rice University, Department of Computer Science, Technical Report TR-06-33870, 2006 (the Rice repository holds it as file `TR06-38870.pdf`; the number printed on the paper is TR-06-33870).
- **URL:** https://hdl.handle.net/1911/96345
- **Used for:** dominators and dominance frontiers for the verifier, `mem2reg`, GVN, LICM and spill costs.
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/verify.rs`, `src/backend/opt/{mem2reg,gvn,licm}.rs`, `src/backend/regalloc/cost.rs`.
- **Introduced:** PR #85 (2026-11-29); code in M0, PR #86.
- **Branch:** own-backend (named on `main` in the design note).
- **Status:** verified against the Rice repository record. **GAP (a correction):** `docs/BACKEND_DESIGN.md`, `PLAN.md` and `AGENTS.md` date it "2001"; the report is dated 2006. The "2001" form is a known mis-citation that also appears in other projects.

### P7 · Davidson and Fraser, "The Design and Application of a Retargetable Peephole Optimizer"
- **Citation:** Jack W. Davidson and Christopher W. Fraser, "The Design and Application of a Retargetable Peephole Optimizer", ACM Transactions on Programming Languages and Systems 2(2), April 1980, pp. 191–202. DOI 10.1145/357094.357098. (A corrigendum was published in TOPLAS 3(1), 1981, p. 110.)
- **URL:** https://doi.org/10.1145/357094.357098
- **Used for:** the peephole pass over emitted assembly (`peephole.rs`): copy, constant and jump clean-up.
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/peephole.rs`.
- **Introduced:** M11 plan text in PR #101 (2026-12-04); code in M12, PR #102.
- **Branch:** own-backend.
- **Status:** verified.

### P8 · Alpern, Wegman and Zadeck, "Detecting Equality of Variables in Programs"
- **Citation:** Bowen Alpern, Mark N. Wegman and F. Kenneth Zadeck, "Detecting Equality of Variables in Programs", Proceedings of the 15th ACM SIGPLAN-SIGACT Symposium on Principles of Programming Languages (POPL '88), 1988, pp. 1–11. DOI 10.1145/73560.73561.
- **URL:** https://doi.org/10.1145/73560.73561
- **Used for:** value numbering (`gvn.rs`).
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/opt/{gvn,mod}.rs`.
- **Introduced:** M13 plan text in PR #101; code in M13, PR #103 (2026-12-04).
- **Branch:** own-backend.
- **Status:** verified.

### P9 · Click, "Global Code Motion / Global Value Numbering"
- **Citation:** Cliff Click, "Global Code Motion / Global Value Numbering", Proceedings of the ACM SIGPLAN 1995 Conference on Programming Language Design and Implementation (PLDI '95), 1995, pp. 246–257. DOI 10.1145/207110.207154.
- **URL:** https://doi.org/10.1145/207110.207154
- **Used for:** GVN and loop-invariant code motion (`gvn.rs`, `licm.rs`).
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/opt/{gvn,licm,mod}.rs`.
- **Introduced:** M13 plan text in PR #101; code in M13, PR #103 (2026-12-04).
- **Branch:** own-backend.
- **Status:** verified.

### P10 · Ayers, Schooler and Gottlieb, "Aggressive Inlining"
- **Citation:** Andrew Ayers, Richard Schooler and Robert Gottlieb, "Aggressive Inlining", Proceedings of the ACM SIGPLAN 1997 Conference on Programming Language Design and Implementation (PLDI '97), 1997, pp. 134–145. DOI 10.1145/258915.258928.
- **URL:** https://doi.org/10.1145/258915.258928
- **Used for:** inlining of small and, from M22, medium-sized functions (`inline.rs`).
- **Cited in:** `PLAN.md`, `docs/BACKEND_DESIGN.md`, `src/backend/opt/{inline,mod}.rs`.
- **Introduced:** M13 plan text in PR #101; code in M13, PR #103 (2026-12-04).
- **Branch:** own-backend.
- **Status:** verified. **GAP (a correction):** the repository writes "Ayers, Gottlieb and Schooler"; the DOI record lists the authors as Ayers, Schooler, Gottlieb.

### P11 · Chow, "Minimizing Register Usage Penalty at Procedure Calls"
- **Citation:** Frederick C. Chow, "Minimizing Register Usage Penalty at Procedure Calls", Proceedings of the ACM SIGPLAN 1988 Conference on Programming Language Design and Implementation (PLDI '88), 1988, pp. 85–94. DOI 10.1145/53990.53999.
- **URL:** https://doi.org/10.1145/53990.53999
- **Used for:** shrink-wrapping: placing callee-saved register saves and restores only where they are needed (M16, kept in M28).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PROFILE_M28.md`, `src/backend/regalloc/wrap.rs`.
- **Introduced:** M16, PR #106 (2026-12-06).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list of `docs/BACKEND_DESIGN.md` section 18.

### P12 · Budimlić, Cooper, Harvey, Kennedy, Oberg and Reeves, "Fast Copy Coalescing and Live-Range Identification"
- **Citation:** Zoran Budimlić, Keith D. Cooper, Timothy J. Harvey, Ken Kennedy, Timothy S. Oberg and Steven W. Reeves, "Fast Copy Coalescing and Live-Range Identification", Proceedings of the ACM SIGPLAN 2002 Conference on Programming Language Design and Implementation (PLDI '02), 2002, pp. 25–32. DOI 10.1145/512529.512534.
- **URL:** https://doi.org/10.1145/512529.512534
- **Used for:** the interference test that lets a phi and its incoming values share one spill slot (M16).
- **Cited in:** `docs/BACKEND_DESIGN.md` (M16), `src/backend/regalloc/slots.rs`.
- **Introduced:** M16, PR #106 (2026-12-06).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list.

### P13 · Chaitin, "Register Allocation & Spilling via Graph Coloring"
- **Citation:** Gregory J. Chaitin, "Register Allocation & Spilling via Graph Coloring", Proceedings of the 1982 SIGPLAN Symposium on Compiler Construction (SIGPLAN '82), 1982, pp. 98–101. DOI 10.1145/800230.806984. (Reprinted in ACM SIGPLAN Notices 39(4), 2004.)
- **URL:** https://doi.org/10.1145/800230.806984
- **Used for:** estimating a value's spill cost as the sum of the frequencies of its definition and uses (M21), and the interference test in `coalesce.rs`.
- **Cited in:** `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PERF.md`, `src/backend/regalloc/{cost,coalesce}.rs`.
- **Introduced:** M21, PR #114 (2026-12-07).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list.

### P14 · Wu and Larus, "Static Branch Frequency and Program Profile Analysis"
- **Citation:** Youfeng Wu and James R. Larus, "Static Branch Frequency and Program Profile Analysis", Proceedings of the 27th Annual International Symposium on Microarchitecture (MICRO 27), 1994, pp. 1–11. DOI 10.1145/192724.192725.
- **URL:** https://doi.org/10.1145/192724.192725
- **Used for:** the static block-frequency estimate that weights spill costs (M21); also the basis of M30's branch model (on `backend-m30`, unmerged).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PERF.md`, `src/backend/regalloc/cost.rs`.
- **Introduced:** M21, PR #114 (2026-12-07).
- **Branch:** own-backend (and `backend-m30`, unmerged).
- **Status:** verified. **GAP:** not in the allowed-source list.

### P15 · Granlund and Montgomery, "Division by Invariant Integers using Multiplication"
- **Citation:** Torbjörn Granlund and Peter L. Montgomery, "Division by Invariant Integers using Multiplication", Proceedings of the ACM SIGPLAN 1994 Conference on Programming Language Design and Implementation (PLDI '94), 1994, pp. 61–72. DOI 10.1145/178243.178249.
- **URL:** https://doi.org/10.1145/178243.178249
- **Used for:** the bias sequence for signed division and remainder by a power of two (M23, section 4).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `src/backend/opt/simplify.rs`.
- **Introduced:** M23, PR #117 (2026-12-08).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list.

### P16 · Tarjan, "Depth-First Search and Linear Graph Algorithms"
- **Citation:** Robert Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM Journal on Computing 1(2), 1972, pp. 146–160. DOI 10.1137/0201010.
- **URL:** https://doi.org/10.1137/0201010
- **Used for:** strongly connected components of the call graph, so a callee is inlined in its finished form (M22).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `src/backend/opt/inline.rs`.
- **Introduced:** M22, PR #116 (2026-12-07).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list.

### P17 · Chow and Hennessy, "The Priority-Based Coloring Approach to Register Allocation"
- **Citation:** Frederick Chow and John Hennessy, "The Priority-Based Coloring Approach to Register Allocation", ACM Transactions on Programming Languages and Systems 12(4), October 1990, pp. 501–536. DOI 10.1145/88616.88621.
- **URL:** https://doi.org/10.1145/88616.88621
- **Used for:** the greedy priority colouring that gives a second chance to values linear scan spilled (M21).
- **Cited in:** `docs/BACKEND_DESIGN.md`, `src/backend/regalloc/coalesce.rs`.
- **Introduced:** M21, PR #114 (2026-12-07).
- **Branch:** own-backend.
- **Status:** verified. **GAP:** not in the allowed-source list.

### P18 · Mueller and Whalley, "Avoiding Conditional Branches by Code Replication"
- **Citation:** Frank Mueller and David B. Whalley, "Avoiding Conditional Branches by Code Replication", Proceedings of the ACM SIGPLAN 1995 Conference on Programming Language Design and Implementation (PLDI '95), 1995, pp. 56–66. DOI 10.1145/207110.207116.
- **URL:** https://doi.org/10.1145/207110.207116
- **Used for:** jump threading of branch chains (M20); the code calls it "jump threading in the sense of Mueller and Whalley".
- **Cited in:** `src/backend/opt/branch.rs` only.
- **Introduced:** M20, PR #113 (2026-12-06).
- **Branch:** own-backend.
- **Status:** verified (the code cites only "PLDI 1995"; this is the only Mueller–Whalley paper at PLDI 1995). **GAP:** not in the allowed-source list, and cited only in a code comment, not in the docs.

### P19 · Ball and Larus, "Branch Prediction for Free"
- **Citation:** Thomas Ball and James R. Larus, "Branch Prediction for Free", Proceedings of the ACM SIGPLAN 1993 Conference on Programming Language Design and Implementation (PLDI '93), 1993, pp. 300–313. DOI 10.1145/155090.155119.
- **URL:** https://doi.org/10.1145/155090.155119
- **Used for:** a tried and dropped branch-odds experiment (X1 in the M27 profile). M30 (unmerged) also uses its heuristics.
- **Cited in:** `docs/BACKEND_PROFILE_M27.md`.
- **Introduced:** M27, PR #121 (2026-12-09).
- **Branch:** own-backend (and `backend-m30`, unmerged).
- **Status:** verified. **GAP:** not in the allowed-source list.

### P20 · Mytkowicz, Diwan, Hauswirth and Sweeney, "Producing Wrong Data Without Doing Anything Obviously Wrong!"
- **Citation:** Todd Mytkowicz, Amer Diwan, Matthias Hauswirth and Peter F. Sweeney, "Producing Wrong Data Without Doing Anything Obviously Wrong!", presented at the 14th International Conference on Architectural Support for Programming Languages and Operating Systems (ASPLOS XIV), 2009; ACM SIGPLAN Notices 44(3), March 2009, pp. 265–276. DOI 10.1145/1508284.1508275.
- **URL:** https://doi.org/10.1145/1508284.1508275
- **Used for:** the measurement method: judge speed changes over several code layouts, not one.
- **Cited in:** `docs/BACKEND_PROFILE_M29.md` (and M30's profile on `backend-m30`).
- **Introduced:** M29, PR #123 (2026-12-10).
- **Branch:** own-backend.
- **Status:** verified (Crossref record of the DOI above; the repository cites it as "ASPLOS 2009").

### P21 · Curtsinger and Berger, "STABILIZER"
- **Citation:** Charlie Curtsinger and Emery D. Berger, "STABILIZER: Statistically Sound Performance Evaluation", Proceedings of the 18th International Conference on Architectural Support for Programming Languages and Operating Systems (ASPLOS '13), 2013, pp. 219–228. DOI 10.1145/2451116.2451141.
- **URL:** https://doi.org/10.1145/2451116.2451141
- **Used for:** randomised code layout as a way to measure layout variance (M29).
- **Cited in:** `docs/BACKEND_PROFILE_M29.md`.
- **Introduced:** M29, PR #123 (2026-12-10).
- **Branch:** own-backend.
- **Status:** verified.

### P22 · Zeller and Hildebrandt, "Simplifying and Isolating Failure-Inducing Input"
- **Citation:** Andreas Zeller and Ralf Hildebrandt, "Simplifying and Isolating Failure-Inducing Input", IEEE Transactions on Software Engineering 28(2), February 2002, pp. 183–200. DOI 10.1109/32.988498.
- **URL:** https://doi.org/10.1109/32.988498
- **Used for:** the in-tree test-case reducer `tools/reduce/reduce.py` (delta debugging, the `ddmin` algorithm).
- **Cited in:** `tools/reduce/reduce.py`, `tools/reduce/README.md`, `reports/quality/phase-d/README.md`, `STATUS.md`.
- **Introduced:** PR #48 (2026-11-18).
- **Branch:** main, own-backend.
- **Status:** verified.

### P23 · Pettis and Hansen, "Profile Guided Code Positioning"
- **Citation:** Karl Pettis and Robert C. Hansen, "Profile Guided Code Positioning", Proceedings of the ACM SIGPLAN 1990 Conference on Programming Language Design and Implementation (PLDI '90), 1990, pp. 16–27. DOI 10.1145/93542.93550.
- **URL:** https://doi.org/10.1145/93542.93550
- **Used for:** basic-block layout by how often code runs (M30, in progress).
- **Cited in:** `docs/BACKEND_PROFILE_M30.md` on branch `backend-m30` only.
- **Introduced:** not merged. First cited on `backend-m30` (unmerged at the audit).
- **Branch:** `backend-m30` (unmerged).
- **Status:** verified. Listed here so the register is complete when M30 merges. Re-check the entry's "Cited in" and "Introduced" lines then.

## Tutorials and working practices

### T1 · LLVM Kaleidoscope tutorial
- **Citation:** LLVM Project, "My First Language Frontend with LLVM Tutorial" (the Kaleidoscope tutorial). Version not recorded.
- **URL:** https://llvm.org/docs/tutorial/MyFirstLanguageFrontend/index.html
- **Used for:** allowed as a model for the lexer, parser, syntax tree and IR-generation stages; see "Where the design comes from".
- **Cited in:** `PLAN.md` ("Kaleidoscope-style tutorials" in the allowed references), `DESIGN.md` (Clean-room).
- **Introduced:** PR #1 (2026-11-09), in `PLAN.md` at the initial commit `3b9d33e`.
- **Branch:** main, own-backend.
- **Status:** verified that the tutorial exists. **GAP:** the repository records it as an allowed reference, not as one that was consulted.

### T2 · Superpowers (working practices)
- **Citation:** Jesse Vincent, "Superpowers" (agentic skills framework and software development methodology), MIT licence, Copyright 2025 Jesse Vincent. The skills are not vendored. Version: not recorded.
- **URL:** https://github.com/obra/superpowers
- **Used for:** three working practices adapted for hcc: systematic debugging, test-first fixes and verification before claiming completion.
- **Cited in:** `AGENTS.md`, `docs/AGENT_WORKFLOW.md`.
- **Introduced:** PR #96 (2026-12-02).
- **Branch:** main, own-backend.
- **Status:** verified (licence read from the project's `LICENSE`). Not a source of compiler code.

## Test suites and programs

Every item here is a test input or test tooling. None is patched or copied into the compiler. Most are fetched by script at a pinned version into a gitignored directory. Two are kept in the tree: the Gutenberg text (D7, a pinned compressed copy in `tests/data/gutenberg/`) and the adversarial kits (D15, kept byte-for-byte in `tests/adversarial/`). Licences are those of the original sources.

### D1 · Writing a C Compiler tests (Nora Sandler)
- **Citation:** Nora Sandler, `writing-a-c-compiler-tests`, the test suite for the book *Writing a C Compiler: Build a Real Programming Language from Scratch* (No Starch Press, July 2024, ISBN-13 9781718500426).
- **URL:** https://github.com/nlsandler/writing-a-c-compiler-tests ; book: https://nostarch.com/writing-c-compiler
- **Pin:** commit `ae12014d2dec14488f3f80d14df4b6d8e4634d7d` (2026-02-17, "Return a unique value for the last test (#150)").
- **Licence:** MIT, Copyright (c) 2023 Nora Sandler (the notice is in `tests/external/README.md`).
- **Used for:** the first external test suite (chapter by chapter, `harness/run_wacc.py`). The repository cites the book only for its tests; whether the book's text informed any design is not recorded.
- **Cited in:** `tests/external/README.md`, `STATUS.md`, `scripts/fetch_wacc_tests.sh`.
- **Introduced:** PR #9 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** verified (commit, date, title and licence checked against GitHub).

### D2 · GCC torture tests (`gcc.c-torture/execute`)
- **Citation:** the GCC project's `gcc.c-torture/execute` test programs at GCC 15.2.0.
- **URL:** https://github.com/gcc-mirror/gcc
- **Pin:** commit `5115c7e447fc07457443df874bf57840e8316d5f` (tag `releases/gcc-15.2.0`, 2025-08-08).
- **Licence:** GPL-2.0 for the repository as a whole; the fetched testsuite keeps its own licence and is not relicensed.
- **Used for:** a differential test corpus with a known-failures list. A non-cone sparse checkout fetches only that directory; compiler sources are not checked out or read.
- **Cited in:** `tests/external/README.md`, `PLAN.md`, `scripts/fetch_gcc_torture.sh`, `harness/gcc_torture_known_failures.txt`.
- **Introduced:** PR #17 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** verified (commit and tag checked against GitHub).

### D3 · Csmith
- **Citation:** Csmith, the random C program generator (`csmith-project/csmith`; the fetched `COPYING` names the University of Utah). The repository does not cite the Csmith paper (see the gaps list).
- **URL:** https://github.com/csmith-project/csmith
- **Pin:** commit `30dccd73b78652c4719f36572994778a5b233a4e` (tag `csmith-2.3.0`, 2017-06-21).
- **Licence:** the fetched `COPYING` (University of Utah; redistribution permitted).
- **Used for:** random differential testing against Clang; run as a black box (`harness/run_csmith.py`, `tools/csmith_campaign.py`).
- **Cited in:** `tests/external/README.md`, `PLAN.md`, `README.md`, `scripts/fetch_csmith.sh`, `reports/csmith-coverage/README.md`.
- **Introduced:** PR #16 and PR #17 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** verified (the commit is the tag `csmith-2.3.0`). GitHub detects the licence as "other", so the `COPYING` text governs.

### D4 · YARPGen 2
- **Citation:** YARPGen (`intel/yarpgen`), the random C/C++ program generator; the repository calls it "YARPGen 2". The repository does not cite the YARPGen paper (see the gaps list).
- **URL:** https://github.com/intel/yarpgen
- **Pin:** **none in the repository.** `docs/FUZZING.md` clones it without a pin. The commit `a65fa1d79f9860546a858f14733a1621c9c01c84` used for the hcc campaigns is recorded only in `docs/REBUILD_SPEC.md` (the tools table, as "the one hcc's campaigns used").
- **Licence:** not recorded in the repository (GitHub reports "other").
- **Used for:** random differential testing (`tools/yarpgen_campaign.py`), run as a black box.
- **Cited in:** `docs/FUZZING.md`, `tools/yarpgen_campaign.py`, `README.md`, `reports/release-1.0/README.md`, `docs/REBUILD_SPEC.md`.
- **Introduced:** PR #63 (2026-11-23).
- **Branch:** main, own-backend.
- **Status:** verified that the recorded commit exists (GitHub, 2026-11-23). **GAP:** unpinned in the code and docs; licence not recorded.

### D5 · One True AWK
- **Citation:** the One True AWK (`onetrueawk/awk`), the flagship real program.
- **URL:** https://github.com/onetrueawk/awk
- **Pin:** commit `5739fd79bcfc75ba7526773d0cf634521f8aca3c` (tag `20260426`).
- **Licence:** the Lucent notice at the top of `makefile` in the fetched tree.
- **Used for:** a real-program test: built with hcc and with Clang, then compared by its own tests and the AWK suites (`harness/run_onetrueawk.py`). `bison -d` builds its parser.
- **Cited in:** `tests/external/README.md`, `PLAN.md`, `scripts/fetch_onetrueawk.sh`, `scripts/build_onetrueawk.sh`.
- **Introduced:** PR #17 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** verified (the tag points at the pinned commit).

### D6 · AWK Builder suites (owner's repositories)
- **Citation:** Keith Haviland's private repositories `spacefilm900/awk-posix-challenge` (the Independent POSIX AWK Challenge, annotated tag `v0.6`) and `spacefilm900/awk-volume-tests` (the Shakespeare volume test).
- **URL:** https://github.com/spacefilm900/awk-posix-challenge ; https://github.com/spacefilm900/awk-volume-tests (private; read through the `AWK_SUITE_READ_TOKEN` secret).
- **Pin:** `awk-posix-challenge` commit `b46ea063c6d25372b6a2010ac537ca19a8fd1b1e` (the commit tag `v0.6` points at; the tag object is `69b1f5895022956c5ebfc0d6d58fd45636b6dfaa`); `awk-volume-tests` commit `46701e477fe48a7e0592b8022c77ac29c4114582`.
- **Licence:** the owner's; not stated in this repository.
- **Used for:** extra AWK behaviour checks in `harness/run_awk_extra.py`.
- **Cited in:** `tests/external/README.md`, `scripts/fetch_awk_posix_challenge.sh`, `scripts/fetch_awk_volume.sh`.
- **Introduced:** PR #17 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** pins as recorded in the repository; the repositories are private, so this audit did not check them.

### D7 · Project Gutenberg ebook #100
- **Citation:** *The Complete Works of William Shakespeare*, Project Gutenberg ebook #100, downloaded 2026-11-07.
- **URL:** https://www.gutenberg.org/cache/epub/100/pg100.txt
- **Pin:** SHA-256 of the uncompressed file `eb61e33cab23dbe712ad57091ded6c7292ba91ac3bb2764f51a3223ec0068fe5`.
- **Licence:** public domain in the United States; the Project Gutenberg header and footer are kept unchanged.
- **Used for:** the input text for the AWK volume tests; a gzip copy is committed so CI does not depend on gutenberg.org.
- **Cited in:** `tests/data/gutenberg/README.md`, `scripts/fetch_awk_volume.sh`.
- **Introduced:** PR #43 (2026-11-17).
- **Branch:** main, own-backend.
- **Status:** as recorded in the repository (not re-downloaded in this audit).

### D8 · doomgeneric
- **Citation:** `ozkl/doomgeneric`, a portable DOOM source port.
- **URL:** https://github.com/ozkl/doomgeneric
- **Pin:** commit `e257a09527062bfb986b6e5e0780839b6cbd5b71` (2026-10-11).
- **Licence:** GPL-2.0, in the fetched tree.
- **Used for:** the first big program; built unpatched with a headless backend that is this repository's own code (`harness/doom/`).
- **Cited in:** `tests/external/README.md`, `STATUS.md`, `scripts/fetch_doomgeneric.sh`, `reports/doom/`.
- **Introduced:** PR #26 (plan) and PR #32 (2026-11-13).
- **Branch:** main, own-backend.
- **Status:** verified (commit, date and licence checked against GitHub).

### D9 · Freedoom 0.13.0
- **Citation:** the Freedoom project, release 0.13.0 (`freedoom1.wad`, `freedoom2.wad`).
- **URL:** https://github.com/freedoom/freedoom/releases/download/v0.13.0/freedoom-0.13.0.zip
- **Pin:** zip SHA-256 `3f9b264f3e3ce503b4fb7f6bdcb1f419d93c7b546f4df3e874dd878db9688f59`; `freedoom1.wad` `7323bcc168c5a45ff10749b339960e98314740a734c30d4b9f3337001f9e703d`; `freedoom2.wad` `a8772e088847032510d97ba2312406a6998f21cbab44d4ff10696faa9c0ecd4b`.
- **Licence:** BSD-style (`COPYING.txt` kept beside the WADs).
- **Used for:** the DOOM demos `DEMO1` to `DEMO4` played to their end (`harness/run_doom.py`).
- **Cited in:** `tests/external/README.md`, `scripts/fetch_freedoom.sh`.
- **Introduced:** PR #32 (2026-11-13).
- **Branch:** main, own-backend.
- **Status:** as recorded in the repository (hashes are checked by the fetch script).

### D10 · Lua 5.4.7 and its test suite
- **Citation:** Lua 5.4.7 source and `lua-5.4.7-tests`, Lua.org, PUC-Rio.
- **URL:** https://www.lua.org/ftp/lua-5.4.7.tar.gz ; https://www.lua.org/tests/lua-5.4.7-tests.tar.gz
- **Pin:** source SHA-256 `9fbf5e28ef86c69858f6d3d34eccc32e911c1a28b4120ff3e84aaa70cfbf1e30`; tests `8a4898ffe4c7613c8009327a0722db7a41ef861d526c77c5b46114e59ebf811e`.
- **Licence:** MIT, Copyright (C) 1994-2024 Lua.org, PUC-Rio.
- **Used for:** the second big program (`harness/run_lua.py`); the primary benchmark for the own back end.
- **Cited in:** `tests/external/README.md`, `scripts/fetch_lua.sh`, `reports/lua/`.
- **Introduced:** PR #33 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** as recorded (hashes checked by the fetch script).

### D11 · SQLite 3.54.1 amalgamation
- **Citation:** SQLite 3.54.1 amalgamation (16 October 2026, as recorded in `tests/external/README.md`), from sqlite.org.
- **URL:** https://sqlite.org/2026/sqlite-amalgamation-3540100.zip ; https://sqlite.org/download.html
- **Pin:** SHA-256 `0a9c8e34352dad46006aa82836d5383bff9dc6bc9ce5a60553c05aa30e6ad1f9`; SHA3-256 `92281c86e2957f9b9305890f9ac04204caa7b677cc868dc326d942689df28e30` (published on the download page).
- **Licence:** public domain (the blessing at the top of `sqlite3.h`).
- **Used for:** the third big program (`harness/run_sqlite.py`) and the compile-time benchmark.
- **Cited in:** `tests/external/README.md`, `scripts/fetch_sqlite.sh`, `reports/sqlite/`.
- **Introduced:** PR #34 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** as recorded (both hashes checked by the fetch script).

### D12 · QuickJS 2026-06-04
- **Citation:** QuickJS, release 2026-06-04 (bellard.org) (`quickjs-2026-06-04.tar.xz`).
- **URL:** https://bellard.org/quickjs/
- **Pin:** SHA-256 `b376e839b322978313d929fd20663b11ba58b75df5a46c126dd19ea2fa70ad2a`.
- **Licence:** MIT (verified on the project page; the repository does not record it).
- **Used for:** the hardening phase's fourth big program (`harness/run_quickjs.py`).
- **Cited in:** `scripts/fetch_quickjs.sh`, `reports/hardening/quickjs.md`.
- **Introduced:** PR #65 (2026-11-24).
- **Branch:** main, own-backend.
- **Status:** verified that release 2026-06-04 and the MIT licence are on the project page. **GAP:** the project page does not name its authors in the part this audit read, and the repository does not either; add the attribution from the project's own README when it is next touched.

### D13 · test262
- **Citation:** the ECMAScript Conformance Test Suite (Ecma TC39), used through QuickJS's `run-test262`.
- **URL:** https://github.com/tc39/test262
- **Pin:** commit `5c8206929d81b2d3d727ca6aac56c18358c8d790` (SHA-256 of the archive `d2bb9b620c0697ea1052ffb67cc77ad6a3bdb9ff0c9cfba95ac7f4f64b98014a`).
- **Licence:** not recorded in the repository (GitHub reports "other").
- **Used for:** QuickJS's conformance run (`harness/run_quickjs.py --test262`).
- **Cited in:** `scripts/fetch_quickjs.sh`, `reports/hardening/quickjs.md`.
- **Introduced:** PR #65 (2026-11-24).
- **Branch:** main, own-backend.
- **Status:** as recorded. **GAP:** licence not recorded.

### D14 · zlib 1.3.1
- **Citation:** zlib 1.3.1, Jean-loup Gailly and Mark Adler.
- **URL:** https://zlib.net/ ; https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz
- **Pin:** SHA-256 `9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23`.
- **Licence:** the zlib licence (verified at https://zlib.net/zlib_license.html; the repository does not record it).
- **Used for:** the fifth big program (`harness/run_zlib.py`); the `longest_match` loop drives several back-end milestones.
- **Cited in:** `scripts/fetch_zlib.sh`, `reports/hardening/zlib.md`.
- **Introduced:** PR #66 (2026-11-24).
- **Branch:** main, own-backend.
- **Status:** verified (licence text; the 1.3.1 hash is as recorded).

### D15 · Adversarial challenge kits v0.7, v0.8 and v0.9
- **Citation:** test kits written by an outside reviewer (ChatGPT) for this project and relayed by the owner: `hcc-challenge-v0.7` (65 cases), `v0.8` (80) and `v0.9` (100).
- **URL:** none (kept in the repository as received).
- **Pin:** each kit's own `SHA256SUMS.txt`; two folders (`reference-results/`, `probes/`) were left out.
- **Licence:** not stated.
- **Used for:** adversarial tests of layout, ABI, atomics, threads and diagnostics. No compiler code comes from them.
- **Cited in:** `tests/adversarial/README.md`, `docs/WEEKLY_PLATFORMS.md`, `PLAN.md`.
- **Introduced:** PR #61 (2026-11-22) for the kits in the tree; the earlier rounds up to v0.6 are summarised in `docs/adversarial/v0.6/`.
- **Branch:** main, own-backend.
- **Status:** as recorded. **GAP:** licence and exact author/model version not stated.

### D16 · System headers and C libraries that hcc compiles (inputs)
- **Citation:** the host's own headers and libraries are compiled against, not written from: glibc, the macOS SDK, MinGW-w64, and the MSVC and Windows SDK headers. Versions are recorded only in individual run reports.
- **URL:** none; per platform.
- **Licence:** each vendor's.
- **Used for:** realistic compile inputs (`#include <stdio.h>` and so on) and the link step. Where an hcc fix was found through a system header the fix is written from N1570 and the GCC manual, never from the header's own implementation.
- **Cited in:** `README.md`, `docs/USER_GUIDE.md`, `docs/USER_GUIDE_MACOS.md`, `reports/platforms/*/README.md`, `STATUS.md`.
- **Introduced:** PR #11 (2026-11-09) onwards.
- **Branch:** main, own-backend.
- **Status:** unverified as a list; versions are not tracked. **GAP:** no single place records which glibc, SDK and MinGW-w64 versions each result was measured against.

## Tools

Tools are run as black boxes. Their source is never read or adapted.

### U1 · C-Vise (and C-Reduce)
- **Citation:** C-Vise (`marxin/cvise`), a Python port of C-Reduce; "C-Reduce" is named in `CONTRIBUTING.md` and `docs/REBUILD_SPEC.md`, but C-Vise is the tool actually invoked (`tools/auto_reduce.py`, installed with `apt install cvise`). Version not recorded.
- **URL:** https://github.com/marxin/cvise
- **Licence:** not recorded (GitHub reports "other").
- **Used for:** optional automatic test-case reduction after a fuzzing or Csmith failure; the in-tree reducer is the fallback.
- **Cited in:** `docs/FUZZING.md`, `tools/auto_reduce.py`, `AGENTS.md`, `CONTRIBUTING.md`.
- **Introduced:** PR #62 and PR #63 (2026-11-23), tool wiring in PR #97 (2026-12-02).
- **Branch:** main, own-backend.
- **Status:** verified that the project exists. **GAP:** version and licence unrecorded.

### U2 · cargo-fuzz and libFuzzer
- **Citation:** `cargo-fuzz` (Rust Fuzzing Authority), installed with `cargo +nightly install cargo-fuzz --locked`; it drives LLVM's libFuzzer. Version not recorded.
- **URL:** https://github.com/rust-fuzz/cargo-fuzz ; https://llvm.org/docs/LibFuzzer.html
- **Licence:** Apache-2.0 (checked on GitHub).
- **Used for:** fuzzing the lexer, preprocessor, parser and the frontend with IR verification (`fuzz/`).
- **Cited in:** `.github/workflows/fuzz.yml`, `docs/FUZZING.md`, `CONTRIBUTING.md`.
- **Introduced:** PR #63 (2026-11-23).
- **Branch:** main, own-backend.
- **Status:** verified.

### U3 · cargo-mutants
- **Citation:** `cargo-mutants` (`sourcefrog/cargo-mutants`). Version not recorded.
- **URL:** https://mutants.rs ; https://github.com/sourcefrog/cargo-mutants
- **Licence:** MIT (checked on GitHub).
- **Used for:** mutation testing of the frontend (`reports/hardening/mutation.md`).
- **Cited in:** `reports/hardening/mutation.md`, `CONTRIBUTING.md`, `docs/REBUILD_SPEC.md`.
- **Introduced:** PR #41 (2026-11-15, plan) and PR #67.
- **Branch:** main, own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U4 · cargo-llvm-cov
- **Citation:** `cargo-llvm-cov` (`taiki-e/cargo-llvm-cov`), LLVM source-based coverage for Rust. Version not recorded.
- **URL:** https://github.com/taiki-e/cargo-llvm-cov
- **Licence:** Apache-2.0 (checked on GitHub).
- **Used for:** coverage measurement and the weekly coverage job (`reports/hardening/coverage.md`).
- **Cited in:** `docs/REBUILD_SPEC.md`, `reports/hardening/coverage.md`, workflows.
- **Introduced:** PR #42 (2026-11-16) and PR #64.
- **Branch:** main, own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U5 · gitleaks
- **Citation:** `gitleaks` (`gitleaks/gitleaks`), secret scanning. Version not recorded. The repository names it only as a setting in `.coderabbit.yaml` (CodeRabbit's secret-scanning tool) and as an example of a black-box tool in `docs/REBUILD_SPEC.md`; it does not run it itself.
- **URL:** https://github.com/gitleaks/gitleaks
- **Licence:** MIT (checked on GitHub).
- **Used for:** secret scanning of pull requests, through CodeRabbit's configuration.
- **Cited in:** `.coderabbit.yaml`, `docs/REBUILD_SPEC.md`.
- **Introduced:** PR #1 (2026-11-09), in `.coderabbit.yaml`.
- **Branch:** main, own-backend.
- **Status:** verified that the project exists.

### U6 · Valgrind (callgrind)
- **Citation:** Valgrind and its `callgrind` tool, installed from the distribution. Version not recorded.
- **URL:** https://valgrind.org/
- **Licence:** not recorded in the repository.
- **Used for:** deterministic instruction counts for `tools/perf_guard.py` (PR #93) and for the own back end's profile documents (`tools/prof/`, `docs/BACKEND_PROFILE_M*.md`).
- **Cited in:** `tools/perf_guard.py`, `tools/prof/README.md`, `docs/BACKEND_PROFILE_M17.md` onwards, `.github/workflows/ci.yml`.
- **Introduced:** PR #93 (2026-12-01).
- **Branch:** main, own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U7 · GNU binutils (`as`, `ld`, `objdump`)
- **Citation:** the host GNU assembler, linker and `objdump`, used as programs. The `as` manual is entry M2. Version not recorded.
- **URL:** https://www.gnu.org/software/binutils/
- **Licence:** not recorded in the repository.
- **Used for:** assembling and linking the own back end's output and inspecting it. Never read.
- **Cited in:** `docs/BACKEND_DESIGN.md`, `docs/BACKEND_PROFILE_M*.md`, `harness/run_cross.py`.
- **Introduced:** PR #85 (2026-11-29, the design note names `as` and `ld`).
- **Branch:** own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U8 · QEMU user-mode
- **Citation:** QEMU user-mode emulation (`qemu-aarch64`), used to run arm64 Linux binaries on x86-64. Version not recorded.
- **URL:** https://www.qemu.org/
- **Licence:** not recorded in the repository.
- **Used for:** the arm64 harness and cross-target checks.
- **Cited in:** `.github/workflows/ci.yml`, `docs/WEEKLY_PLATFORMS.md`, `harness/run_cross.py`.
- **Introduced:** PR #36 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U9 · Wine and MinGW-w64
- **Citation:** Wine and the MinGW-w64 toolchain (`x86_64-w64-mingw32`), used to build and run Windows x64 test programs on Linux. Versions not recorded.
- **URL:** https://www.winehq.org/ ; https://www.mingw-w64.org/
- **Licence:** not recorded in the repository.
- **Used for:** the Windows x64 stand-in job and the weekly Windows tests.
- **Cited in:** `.github/workflows/ci.yml`, `.github/workflows/windows.yml`, `reports/platforms/windows-x64/README.md`, `tools/abi_fuzz.py`.
- **Introduced:** PR #52 (2026-11-19).
- **Branch:** main, own-backend.
- **Status:** verified that the projects exist (the Wine site refused the automated fetch with a 403, so its page was not read); versions unrecorded.

### U10 · SDL2 and Homebrew (DOOM on a Mac)
- **Citation:** SDL2 (Simple DirectMedia Layer) and Homebrew, used only by the optional macOS DOOM guide and `tools/mac/play_doom.sh`. Versions not recorded.
- **URL:** https://www.libsdl.org/ ; https://brew.sh/
- **Licence:** not recorded in the repository.
- **Used for:** a playable DOOM window on macOS.
- **Cited in:** `docs/DOOM_ON_MAC.md`, `tools/mac/play_doom.sh`, `docs/USER_GUIDE_MACOS.md`.
- **Introduced:** PR #38 (2026-11-14).
- **Branch:** main, own-backend.
- **Status:** verified that the projects exist; versions unrecorded.

### U11 · GNU Bison
- **Citation:** GNU Bison, used to build One True AWK's parser (`bison -d`). Version not recorded.
- **URL:** https://www.gnu.org/software/bison/
- **Licence:** not recorded in the repository.
- **Used for:** building D5.
- **Cited in:** `tests/external/README.md`, `scripts/build_onetrueawk.sh`, `.github/workflows/ci.yml`.
- **Introduced:** PR #17 (2026-11-10).
- **Branch:** main, own-backend.
- **Status:** verified that the project exists; version unrecorded.

### U12 · Rust toolchain, `rustup`, rustfmt and Clippy
- **Citation:** Rust 1.85.1 with `rustfmt` and `clippy`, pinned in `rust-toolchain.toml`; installed with `rustup` (https://rustup.rs); `dtolnay/rust-toolchain` is the GitHub Action that installs it in CI (pinned by commit hash).
- **URL:** https://www.rust-lang.org/ ; https://github.com/dtolnay/rust-toolchain
- **Licence:** not recorded in the repository.
- **Used for:** building and linting the compiler. Standard library only: no crates.io dependencies.
- **Cited in:** `rust-toolchain.toml`, `CONTRIBUTING.md`, `CODING_STANDARDS.md`, `docs/USER_GUIDE.md`, workflows.
- **Introduced:** PR #1 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** verified that the projects exist.

### U13 · GitHub Actions and CodeRabbit
- **Citation:** GitHub Actions workflows use `actions/checkout`, `actions/cache`, `actions/upload-artifact` and `actions/download-artifact`, each pinned by commit hash and kept current by Dependabot (`.github/dependabot.yml`). CodeRabbit (https://coderabbit.ai/) reviews pull requests; the configuration is `.coderabbit.yaml`, which cites its JSON schema at https://coderabbit.ai/integrations/schema.v2.json.
- **URL:** https://docs.github.com/actions ; https://coderabbit.ai/
- **Licence:** not applicable to the services; the Actions' licences are not recorded in the repository.
- **Used for:** CI and automatic review. Not a source for compiler code.
- **Cited in:** `.github/workflows/*.yml`, `.coderabbit.yaml`, `CONTRIBUTING.md`, `CODING_STANDARDS.md`.
- **Introduced:** PR #1 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** verified that the services exist.

## Black-box oracles

These are run to compare output and are never read. They are not sources for compiler code.

### O1 · Clang (and the LLVM tools)
- **Citation:** Clang, with `opt`, `llc` and the other LLVM tools, as the differential oracle and as the default back end that turns hcc's IR into programs. Versions recorded: Clang 19.1.7 (Debian; the back-end profile documents and the adversarial reports), Clang 18.1.3 (Ubuntu; the agent machine in early `STATUS.md` entries), and Apple Clang (version strings in `STATUS.md`). CI installs Clang from the runner's package repository; that version is not recorded here. The oracle version for a given result is in that result's report.
- **URL:** https://clang.llvm.org/ ; https://releases.llvm.org/
- **Used for:** `harness/run_tests.py`, Csmith and YARPGen comparisons, ABI pair checks, IR signature checks and the speed baseline (LLVM `-O0`/`-O2` columns).
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `AGENTS.md`, `PLAN.md`, `docs/BACKEND_PROFILE_M*.md`, `STATUS.md`.
- **Introduced:** PR #1 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** versions as recorded in reports. **Rule:** its source, and LLVM's source, is never read; LLVM's documented API only (step 21).

### O2 · GCC
- **Citation:** GCC as the second differential oracle (GNU mode behaviour, torture runs, Csmith's GNU defaults). Version recorded: GCC 14.2.0 (Debian) in the adversarial and quality reports; GCC 14 in `docs/LANGUAGE.md`.
- **URL:** https://gcc.gnu.org/
- **Used for:** checking what GNU mode accepts and prints.
- **Cited in:** `README.md`, `DESIGN.md`, `CONTRIBUTING.md`, `docs/LANGUAGE.md`, `reports/quality/phase-c-followup/README.md`.
- **Introduced:** PR #1 (2026-11-09).
- **Branch:** main, own-backend.
- **Status:** versions as recorded. **Rule:** its source is never read; the GCC manual (M1) is the permitted reference.

### O3 · Platform toolchains used as compile targets
- **Citation:** MSVC and the Windows SDK, Apple's toolchain and macOS SDK, and MinGW-w64 GCC, run on real platforms by the weekly and manual workflows to compare results. Versions are recorded per run in `reports/platforms/`.
- **URL:** none stable.
- **Used for:** checking hcc's output on its real target platforms.
- **Cited in:** `docs/WEEKLY_PLATFORMS.md`, `reports/platforms/*/README.md`, `.github/workflows/{macos,windows,weekly-platforms}.yml`.
- **Introduced:** PR #36 and PR #52 (2026-11-14 to 2026-11-19).
- **Branch:** main, own-backend.
- **Status:** versions as recorded in reports.

## Conventions

### X1 · Keep a Changelog 1.1.0
- **Citation:** Olivier Lacan, "Keep a Changelog", version 1.1.0.
- **URL:** https://keepachangelog.com/en/1.1.0/
- **Used for:** the format of `CHANGELOG.md`.
- **Cited in:** `CHANGELOG.md`.
- **Introduced:** PR #70 (2026-11-25), with `CHANGELOG.md`.
- **Branch:** main, own-backend.
- **Status:** verified (the page names Olivier Lacan as maintainer; the repository does not record the author).

### X2 · Semantic Versioning 2.0.0
- **Citation:** Tom Preston-Werner, "Semantic Versioning", version 2.0.0.
- **URL:** https://semver.org/spec/v2.0.0.html
- **Used for:** the version numbering of releases (1.0.0, 1.0.1).
- **Cited in:** `CHANGELOG.md`.
- **Introduced:** PR #70 (2026-11-25), with `CHANGELOG.md`.
- **Branch:** main, own-backend.
- **Status:** verified (the specification page names Tom Preston-Werner).

## Sources that are not allowed

For completeness, these are the things the clean-room rule excludes. They are not entries above because nothing may be taken from them.

- The source code of Clang, GCC, LLVM (including its back ends), any other C compiler (including Claude's C Compiler and nqcc), any assembler or linker, and any C library. Clang, GCC, `as` and `ld` are run as black boxes only.
- Compiler code written by ChatGPT or another AI assistant. Such assistants may write tests and reviews (see D15), not compiler code.
- Intel's *Optimization Reference Manual*: not an allowed source for step 18 (one citation was removed in commit `e9c8794`).

## Gaps and corrections to make

Each item names the file to fix. Items 1 to 5 change a claim; the rest add detail.

1. **The step 18 allowed-source list is out of date.** `docs/BACKEND_DESIGN.md` section 18 and `PLAN.md` step 18 list the allowed papers up to M13 (P1, P2, P4–P10); `AGENTS.md` names only papers on linear scan, SSA construction and dominators. Code and profile documents from M16 on also cite P3, P11–P19 (algorithms) and P20–P21 (measurement method), and `backend-m30` adds P23. The owner should approve extending the list, or the citations should be removed. This register records the facts; it does not decide it. On `main`, `docs/BACKEND_DESIGN.md` is the older version, whose list has only P1, P5 and P6.
2. **P6 is dated 2001 in three files.** `docs/BACKEND_DESIGN.md`, `PLAN.md` and `AGENTS.md` say Cooper, Harvey and Kennedy (2001). The Rice report is dated 2006.
3. **P10's authors are in the wrong order** in the same files: Ayers, Schooler, Gottlieb.
4. **Two documents cite "the named papers" without naming them.** `AGENTS.md` says "the named papers on linear-scan register allocation, SSA construction and dominators"; `docs/BACKEND_DESIGN.md` section 15 says "the named published algorithm papers". `CONTRIBUTING.md` lists no back-end sources at all. Point each of them to this register.
5. **`README.md`'s clean-room section lists only the frontend sources.** It does not mention the own back end's extra sources. This pull request adds a link to this register; the extra sources are listed here.
6. **Editions and versions are not recorded** for L1 (LangRef), M1 (GCC manual), M2 (`as` manual), M3 (Intel SDM), M4 (AMD APM), A4 (AAPCS64), A5, A6 and A7 (undated web pages), S2 (IEEE 754), S3 (Unicode), S4 (POSIX), and every tool in group U. When a change relies on one of these, record the edition.
7. **Documents named but not identified:** A8 (Microsoft C language documentation), A9 (Arm "SysV/ELF AArch64 ABI") and A10 (Apple's x86-64 and Mach-O conventions).
8. **D4 (YARPGen) is not pinned** in `docs/FUZZING.md`; the recorded commit is only in `docs/REBUILD_SPEC.md`. Add a `scripts/fetch_yarpgen.sh` with a pin.
9. **T1 (Kaleidoscope) use is not recorded.** `PLAN.md` lists it as allowed; no file says it was consulted. Annex A of N1570 is not cited anywhere (see "Where the design comes from").
10. **Licences not recorded:** D6 (the owner's private repositories), D13 (test262), D15 (adversarial kits), D4 (YARPGen), U1 (C-Vise), and the tool licences marked "as published". D12 (QuickJS) and D14 (zlib) were verified in this audit but are not in `tests/external/README.md`.
11. **Test-tool publications are not cited.** The repository uses Csmith and YARPGen but cites neither paper: Xuejun Yang, Yang Chen, Eric Eide and John Regehr, "Finding and Understanding Bugs in C Compilers", PLDI 2011, pp. 283–294 (DOI 10.1145/1993498.1993532); Vsevolod Livinskii, Dmitry Babokin and John Regehr, "Random Testing for C and C++ Compilers with YARPGen", Proceedings of the ACM on Programming Languages 4 (OOPSLA), 2020, pp. 1–25 (DOI 10.1145/3428264). Both were checked against Crossref. They are not entries above because the repository does not cite them; add them to D3 and D4 if the owner wants the tools' own publications recorded.
12. **D12 (QuickJS) has no named author** in the repository; add the attribution from the project's own README.
13. **System headers (D16)** have no recorded versions.
14. **M30 is not merged.** P23 (and the Mytkowicz and Curtsinger reuse) appear only on `backend-m30`; re-check this register when M30 merges.

## Keeping this register current

- A change that relies on a new external source adds or updates its entry here **in the same pull request**. This covers a standard, ABI document, manual, paper, tutorial, specification, test suite, benchmark program, tool or oracle, whether the source is cited in a document, a code comment, a commit message or a pull-request description.
- Give each entry a full citation (authors, title, venue or publisher, year, and edition, version or date), a stable URL where one exists, what it was used for, where it is cited, the pull request that introduced it, and the branch it applies to. Verify the details against the source's own page or a bibliographic record; write `unverified` rather than guess.
- A paper or document that the clean-room rule restricts (for example the allowed list for step 18) is added to that list only with the owner's approval. This register records what is cited; it does not grant permission.
- Test suites and programs are pinned (a commit, tag, version or hash) and fetched by script. The exceptions kept in the tree are D7 and D15, and a new exception needs a README that says why. None of them is copied into compiler code.
- `tools/check_docs.py` checks that this file exists, that every entry has the fields `Citation`, `Used for`, `Cited in`, `Introduced`, `Branch` and `Status`, and that `README.md`, `AGENTS.md`, `CONTRIBUTING.md` and `CODING_STANDARDS.md` still point to it. It runs in CI on every pull request, including documentation-only ones. It cannot check that an entry is right, or that a new source has been recorded; reviewers do that.
- Re-audit before each release: re-read the Markdown files, code comments, pull-request descriptions and commit messages for new sources, and update the "Last full audit" line.
