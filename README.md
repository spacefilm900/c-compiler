# hcc: the Haviland C Compiler

**hcc** is a C compiler written in Rust. It turns C source code into programs for Linux, macOS and Windows, using LLVM by default to generate the machine code. It also has its own native back-end, which generates the machine code itself, currently on x86-64 Linux. Programs such as DOOM, Lua, SQLite, QuickJS and zlib built with hcc give the same results as when built with Clang. hcc is a "clean-room" compiler: it was written only from public documents, without looking at any other compiler's source code (see [Clean-room provenance](#clean-room-provenance)).

It was developed agentically by a Grok Bot as an experiment in building
software of scale using agents, without human intervention at code level.
The work embedded software engineering practices throughout: configuration
management, CI, automated code review, and structured test approaches
including adversarial testing by another AI model, with regular human
input at process level.

> hcc is the result of an experiment in agentic software engineering. It
> is not intended to replace established, supported compilers such as GCC
> or Clang, and it is provided strictly "as is" under the MIT licence.

**Version 1.0.1.** [User guide](docs/USER_GUIDE.md) ·
[Language reference](docs/LANGUAGE.md) · [Changelog](CHANGELOG.md) ·
[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) ·
[Design](DESIGN.md) · [Coding standards](CODING_STANDARDS.md) ·
[Licence: MIT](LICENSE)

The technical terms used here are explained in the [user guide's list of terms](docs/USER_GUIDE.md#terms-used-in-this-guide).

## Quick start

hcc accepts the same style of commands as GCC and Clang, the compilers that the standard `cc` command usually runs, so many projects can be built with it just by running `make CC=hcc`. It doesn't yet support every option or GNU extension that GCC has, and `-g` doesn't yet add debugging information. The [user guide](docs/USER_GUIDE.md) has the details.

```sh
make                                     # builds hcc itself (needs Rust 1.85 or newer)
build/hcc hello.c -o hello               # compiles hello.c into a program (needs the LLVM library, version 18 or newer)
./hello                                  # runs it

build/hcc --dump-ir hello.c -o hello.ll  # stops instead at LLVM IR, LLVM's text form of the program
clang -w -O2 hello.ll -o hello           # then finishes the build with Clang
```

Ready-built downloads (release archives) are available for Linux x86-64, Linux Arm, Apple Silicon Macs and 64-bit Windows. From 2.0.0, each one holds hcc, the header files it needs and the LLVM library, so you don't need to install LLVM yourself. The table below lists what else you need to install, either to use a download or to build hcc from source.

| Platform | With a release archive | To build from source (plus Rust and Git) |
| --- | --- | --- |
| Linux x86-64 and arm64 (Debian/Ubuntu) | `sudo apt install binutils libc6-dev libstdc++6` | `sudo apt install build-essential libllvm18` (Debian 13, Ubuntu 24.04 or later) |
| macOS, Apple Silicon | `xcode-select --install` | `xcode-select --install` and `brew install llvm` |
| macOS, Intel | no archive; build from source | `xcode-select --install` and conda-forge's `libllvm20`, named in `HCC_LLVM` |
| Windows x64, MSVC | Visual Studio build tools with the C++ workload | the same, and `winget install --id LLVM.LLVM --version 22.1.8` |
| Windows x64, MinGW-w64 | MSYS2 with `pacman -S --needed mingw-w64-x86_64-gcc` | the same, and `pacman -S --needed mingw-w64-x86_64-llvm-libs` |

The Linux downloads need glibc 2.35 or later. glibc is the standard C library on most Linux systems, including Ubuntu 22.04 and Debian 12 or later. hcc doesn't work on Linux systems that use a different C library, such as Alpine Linux. The full commands, including how to unpack the downloads, are in the [user guide](docs/USER_GUIDE.md#1-install).

## What it does

- **C11**, the 2011 version of the C language. hcc supports all of it except the optional complex number types (`_Complex`), and it doesn't yet report two rare mistakes in `inline` functions. The supported parts include the harder ones, such as variable-length arrays, atomic variables and threads.

  hcc passes 286 of 288 rule-by-rule tests of the C11 standard, compared with Clang. The two it fails come from one known gap in checking `inline` functions, explained in the [C11 test report](docs/C11_CONFORMANCE.md). This is not a formal certification.

  By default hcc also accepts commonly used GNU extensions. Use `-std=c11` to turn them off and accept only standard C11. Other limits are listed under [known limitations](docs/USER_GUIDE.md#9-known-limitations).
- **GNU extensions**, on by default. These are extra features from the GCC compiler that a lot of real C code uses, such as `typeof`, attributes, 128-bit integers (`__int128`) and ranges of values in `switch` cases. hcc also supports the built-in functions that real programs and system headers rely on.
- **Platforms.** hcc builds programs for Linux (x86-64 and Arm), macOS (Apple Silicon and Intel) and 64-bit Windows. On Windows it works with either Microsoft's Visual C++ tools (MSVC) or MinGW-w64, a free set of GNU tools for Windows. Code built by hcc can be mixed with code built by each platform's usual compiler. To build for a different platform from the one you are on, use `-target`, for example `-target aarch64-linux-gnu` for Arm Linux.
- **hcc's own native back-end.** A back-end is the part of a compiler that turns the program into machine code. By default hcc uses LLVM for this. On x86-64 Linux, `--backend=hcc` makes hcc generate and optimise the machine code itself, without LLVM. It can build programs, object files (`-c`) and assembly code (`-S`). Lua, QuickJS and One True AWK built this way give the same results as when built with Clang. Support for Apple Silicon Macs is planned next.
- **Tested against Clang.** hcc's code was written from scratch. Clang, a widely used C compiler, is used only as a reference: the same programs are built with both compilers, and their output and test results must match. The tests include hand-written tests, published test suites, randomly generated programs, test kits written by another AI model to try to break hcc, and large real programs. [Test evidence](#test-evidence) gives the numbers and says what each one counts.

**Play DOOM on a Mac:** [docs/DOOM_ON_MAC.md](docs/DOOM_ON_MAC.md) is a
step-by-step guide for an Apple Silicon Mac. One command,
`./tools/mac/play_doom.sh`, builds DOOM with hcc and opens it in a window.

## Why Rust

Rust is a deliberate break from the usual practice of writing C compilers in C or C++. It prevents many memory errors, such as using memory after it has been freed, without the slowdown that other memory-safe languages usually bring. hcc uses only Rust's own standard library and no outside packages, so it builds without downloading anything. The use of Rust also supported the project's experimental goal of demonstrating that software agents can generate substantive code bases to a high level of quality.

## Design

The decisions behind this compiler are in [DESIGN.md](DESIGN.md). That
design document was created wholly by the Grok Bot.

## Clean-room provenance

hcc's compiler code was written only from public documents:

- the C11 standard (its final public draft, known as N1570),
- the LLVM Language Reference, which describes the code LLVM accepts,
- each platform's ABI document, which sets out how compiled code passes values between functions and lays out data in memory: the System V AMD64 ABI for x86-64 Linux and Intel Macs, Arm's AAPCS64 with Apple's changes for Arm Linux and Apple Silicon, and Microsoft's x64 calling convention for Windows,
- the public GCC manual, for what GNU extensions and attributes mean.

Clang and GCC were used only from the outside, to see what a program compiles to and what it prints. No compiler's or C library's source code was read, copied or adapted while hcc was written, and none is in this repository.

By default, hcc turns C into an in-between form called LLVM IR, and the LLVM library then turns that into a program. hcc uses LLVM only through its published interface ([how hcc uses LLVM](docs/LLVM_LIBRARY.md)). If the LLVM library isn't available, hcc automatically uses Clang for this last step instead, and `--llvm-driver=clang` makes it use Clang every time. With hcc's own native back-end (`--backend=hcc`, on x86-64 Linux), hcc generates the machine code itself, without LLVM or Clang, and uses the system's `cc` command only to assemble and link the program. hcc never uses Clang or GCC to read C code. hcc's own native back-end was also written only from public documents, listed in [PLAN.md](PLAN.md). The test programs and test suites are used only as inputs for testing, and nothing from them is in the compiler.

This records how the work was done. It is not a legal opinion or a certification. The code was written by an AI agent, and the AI model behind it was trained on public data that may include compiler source code. The rules above control what was looked at during development, but they cannot show what the model learnt in training. The rules are in [PLAN.md](PLAN.md) and [CONTRIBUTING.md](CONTRIBUTING.md), and [DESIGN.md](DESIGN.md#clean-room) gives the history. Where the standard and the ABI documents leave a choice open, DESIGN.md's [tie-break rule](DESIGN.md#tie-break) says how it was made.

## Platforms

hcc supports six platforms when it uses LLVM. Its own native back-end currently supports one of them, x86-64 Linux. Every proposed change is tested automatically before it is accepted. Those tests run on real x86-64 and Arm Linux computers, and on emulators there, which imitate Macs and Windows computers. Changes to hcc's code are also tested on real Macs and Windows computers: a short check before they are accepted (except on Intel Macs), fuller checks afterwards, and again every week ([weekly platform tests](docs/WEEKLY_PLATFORMS.md)). The table shows which tests run where.

| Platform | Before a change is accepted – current approach | Also |
| --- | --- | --- |
| Linux x86-64 | real computer: all tests | |
| Linux Arm | real computer: a short set; emulator: the main tests | real computer: all tests, every night and every week |
| Mac, Apple Silicon | emulator, and a short check on a real Mac | real Mac: full checks after each change is accepted, and every week |
| Mac, Intel | emulator | real Mac: full checks after each change is accepted, and every week |
| Windows, MinGW-w64 | emulator, and a short check on a real Windows computer | real Windows computer: full checks after each change is accepted, and every week |
| Windows, MSVC | emulator, and a short check on a real Windows computer | real Windows computer: full checks after each change is accepted, and every week |

## Build and use

`make` builds hcc and puts it at `build/hcc`. It does this by running `cargo build --release`, Rust's standard build command, which leaves hcc at `target/release/hcc`, and then copying it. If you run Cargo yourself, use `target/release/hcc` in the commands below. The project uses Rust 1.85.1, which is set in `rust-toolchain.toml`.

By default, hcc builds a program using the LLVM library, or Clang if the library isn't available. `-c` writes an object file (one compiled piece of a program) and `-S` writes assembly code (the machine instructions as text); both need the LLVM library. The LLVM library and Clang must be version 18 or newer. `--dump-ir` writes LLVM IR and needs neither. On x86-64 Linux, `--backend=hcc` uses hcc's own native back-end, which needs neither LLVM nor Clang. It needs only the system's `cc` command, to build object files and programs.

```sh
build/hcc [options] FILE... [-o PROGRAM]
build/hcc -c [options] FILE.c... [-o FILE.o]
build/hcc -S [options] FILE.c... [-o FILE.s]
build/hcc -E [options] FILE.c [-o FILE.i]
build/hcc --dump-ir [options] FILE.c [-o FILE.ll]
build/hcc --dump-STAGE [options] FILE.c [-o FILE]
build/hcc --version
```

`hcc --help` lists every option, and the [user guide](docs/USER_GUIDE.md) explains them. That includes the options that choose the C version (`-std`) and the platform (`-target`), and the numbers hcc returns when it finishes, which tell scripts whether it succeeded.

hcc also has a manual page, the usual short reference for a command on Linux and macOS. It's the file `man/hcc.1`, and you can read it with `man ./man/hcc.1` from the top folder of the unpacked download or the source code. Each release download includes it.

Two other guides cover more specialised needs:

- **Fixing a bug in hcc itself**: [Debugging the compiler](docs/DEBUGGING.md) explains how to track a problem down, including the `--dump` options, which print hcc's work at each stage.
- **Exactly which parts of C hcc supports**: the [language reference](docs/LANGUAGE.md) lists every supported feature and GNU extension, and the code hcc refuses to build.

## Test

```sh
make test          # unit tests, then the comparison test
```

`make test` runs two sets of tests:

1. **Unit tests**, which check small parts of hcc's own code one at a time.
2. **The comparison test.** Each C program in the `tests/` folder is built twice, once with hcc and once with Clang. Both versions are run, and they must give the same output and finish with the same exit code, the number a program returns to say whether it succeeded.

Larger test suites from outside the project, such as the GCC torture tests, random programs from Csmith, One True AWK, DOOM, Lua and SQLite, are downloaded at fixed versions and run with their own commands, for example `make torture` or `make lua`. The full list is in the [external tests guide](tests/external/README.md). The same tests can also be run for Arm Linux and Windows using emulators.

### Test evidence

These results are for hcc using LLVM. How hcc's own native back-end is tested, and its results, are in the [back-end testing guide](docs/BACKEND_TESTING.md).

Most of these figures were measured for the 1.0 release ([release 1.0 report](reports/release-1.0/README.md)). The mutation testing and coverage figures come from earlier quality work ([quality reports](reports/hardening/README.md)). Each row says what it counts.

| Check | What it covers | Result |
| --- | --- | --- |
| C11 standard tests | 288 tests of the C11 rules on x86-64 Linux: 54 correct programs, and 234 with mistakes hcc must report. 20 more cases, where the standard doesn't say what must happen, are counted separately | 286 of 288 pass, with 2 known gaps; all 20 others reported |
| Comparison test | the programs in `tests/`, on x86-64 Linux | 230 of 230 pass |
| Writing a C Compiler suite | test programs from the book of that name, chapters 1 to 18 (chapters 19 and 20 check the book's own machine code, so don't apply) | 1,384 of 1,384 pass, 233 skipped |
| GCC torture tests | 1,746 small programs from GCC's own tests that stress unusual corners of C | 1,412 pass, 334 are listed known failures, none unexpected |
| Csmith | 3,000 randomly generated programs; a program counts once GCC and Clang agree on its result | 2,775 compared at `-O0` and 2,774 at `-O2`, no differences |
| YARPGen 2 | 2,000 randomly generated programs of about 8,000 lines each; a program counts once Clang's run of it finishes | 1,651 compared, no differences (2 that ran out of time on a busy machine matched when rerun) |
| Adversarial kits | 969 tests written by another AI model to try to break hcc, in four sets | all 969 pass at both `-O0` and `-O2` |
| Mutation testing | small deliberate bugs put into 7 of hcc's source files, to check the tests notice them | 92.9% of 1,429 caught: 96 missed, 5 ran out of time |
| Coverage | how much of hcc's Rust code the tests exercise | 92.7% of lines and 83.4% of decision points |

`-O0` means building without optimisation, and `-O2` with a high level of optimisation.

### Big programs

Each is built twice, with hcc and with Clang, at `-O0` and `-O2`, and the
two builds must behave identically:

- **DOOM**, the 1993 game (the doomgeneric version, with the free Freedoom game files): all eight recorded demo games, 39,209 frames, match frame for frame, on Linux and also on macOS. ([reports/doom/](reports/doom/))
- **Lua 5.4.7**, a scripting language: its official tests in three modes, nine sample workloads, and the compiled files Lua's own compiler writes all match. ([reports/lua/](reports/lua/))
- **SQLite 3.54.1**, a database: ten sets of database commands give byte-for-byte identical results, including the database files. ([reports/sqlite/](reports/sqlite/))
- **QuickJS 2026-06-04**, a JavaScript engine: its own tests, the output of its compiler, and test262, the official JavaScript test suite (83,558 runs), all match. ([reports/hardening/quickjs.md](reports/hardening/quickjs.md))
- **zlib 1.3.1**, a compression library: its example programs and 60 compress-and-decompress tests match, and both builds write identical compressed files. ([reports/hardening/zlib.md](reports/hardening/zlib.md))

hcc is also tested on eight open source projects, including Lua, QuickJS and zlib, built unchanged with their own build scripts; [STATUS](STATUS.md) lists them.

## Automatic checks

Every proposed change is checked automatically before it is accepted. The checks cover code formatting and style, the unit tests, the comparison test, the larger test suites and programs listed above, and the emulated Mac and Windows tests. Longer tests run on real Arm Linux computers every night. Changes to hcc's code get a short check on real Apple Silicon Macs and Windows computers before they are accepted, fuller checks afterwards on those and on Intel Macs, and more checks every week. The release downloads are built automatically when a new version is released. The [automatic checks page](docs/CI.md) lists each one.

CodeRabbit, an AI code review service, reviews every proposed change. Dependabot, a GitHub service, suggests updates each week to the outside tools the checks use.

## Key files

- `src/`: hcc's own code. The main parts are the preprocessor (`pp`, which handles lines like `#include` and `#define`), the lexer and parser (which read the C code), `sema` (which checks the code follows C's rules), `irgen` (which writes LLVM IR), the rules for each platform (`abi`, `target`, `aapcs64`, `win64`), hcc's own native back-end (`backend`), linking (`link`), and the command-line handling (`driver`).
- `include/`: header files hcc supplies itself, such as `stddef.h` and `stdatomic.h`. `lib/threads.c` is hcc's own version of the C11 threads library, for platforms whose C library lacks one.
- `tests/`: the programs for the comparison test. `harness/`: the scripts that run the tests.
- `reports/`: detailed test results.
- `docs/`: the user guide, the language reference and the other guides.
- `PLAN.md`: the plan, step by step. `STATUS.md`: where the project stands, with test results. `DESIGN.md`: the design decisions.
- `CHANGELOG.md` and `docs/release-notes/`: what changed in each release.

## Reporting bugs

Please report bugs at [https://github.com/spacefilm900/c-compiler/issues](https://github.com/spacefilm900/c-compiler/issues). Include the command you ran, hcc's full output, the output of `hcc --version` and, if you can, the smallest C file that shows the problem.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the
[coding standards](CODING_STANDARDS.md). Outside contributions are welcome,
but are reviewed slowly.

## Licence

hcc is released under the MIT licence (see [LICENSE](LICENSE)). The programs it is tested on belong to other people and keep their own licences. They are downloaded at fixed versions when the tests run and are not stored in this repository. They are used only to test hcc, and none of their code is in it. The [external tests guide](tests/external/README.md) lists each one with its licence.

---

*This README was written by the Grok Bot. Keith Haviland reviewed and approved its wording.*
