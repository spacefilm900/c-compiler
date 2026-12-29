# Programs through the LLVM library (step 21)

PLAN.md step 21 lets hcc write object files and finished programs itself
by calling LLVM as a library, so Clang is not needed to finish a build.
It covers x86-64 Linux (`x86_64-linux-gnu`), AArch64 Linux
(`aarch64-linux-gnu`), macOS on Apple Silicon (`arm64-apple-darwin`) and
Intel (`x86_64-apple-darwin`), and Windows x64 with MinGW-w64 and MSVC.

## Using it

```sh
hcc --link -O2 main.c util.c -lm -o prog   # a program
hcc -c -O2 util.c -o util.o                # an object file
hcc -S -O1 util.c -o util.s                # assembly
hcc --link main.c util.o -o prog
hcc --link -shared plugin.c -o libplugin.so # a shared library
hcc --link -rdynamic host.c -ldl -o host   # exports host's symbols
```

On x86-64 and AArch64 Linux, macOS and Windows, `--link` uses
the LLVM library whenever libLLVM 18 or newer, a linker and the C runtime
files are installed, including for a supported target other than the
host's own architecture. Otherwise it falls
back to Clang, as before. `--llvm-driver=library` requires the library
path and reports why it cannot be used; `--llvm-driver=clang`, or setting
`HCC_CLANG`, selects Clang. Setting `HCC_LLVM` also requires the library
path.

`hcc FILE.c -o FILE.ll` still writes LLVM IR and never loads LLVM.
`--backend=own` is unchanged: hcc's own native back-end still assembles and
links with `$HCC_CC` or `cc`.

### Cross-compilation

On an x86-64 or AArch64 Linux host, `-c` and `-S` also write code for the
other Linux architecture when `-target` names it. A cross `--link` uses the LLVM library by default
too, with the cross tools, when the library, the cross linker and the
cross runtime are found (and the cross assembler, for `.s` and `.S`
inputs), and otherwise uses Clang.
`--llvm-driver=library` requires the library path:

```sh
hcc -target aarch64-linux-gnu --llvm-driver=library --link main.c -o prog
qemu-aarch64 -L /usr/aarch64-linux-gnu ./prog
```

A cross link runs `TRIPLE-ld` and `TRIPLE-as` (for example
`aarch64-linux-gnu-ld`) and links the cross C library in
`/usr/TRIPLE/lib` with the cross runtime in `/usr/lib/gcc-cross/TRIPLE`.
On Debian and Ubuntu these are the packages `binutils-aarch64-linux-gnu`,
`libc6-dev-arm64-cross` and `libgcc-N-dev-arm64-cross`.

## What it needs

| Need | Used for | Override |
| --- | --- | --- |
| libLLVM 18 or newer (for example Debian/Ubuntu `libllvm18`) | optimisation and code generation | `HCC_LLVM` |
| An ELF linker, `ld` (GNU ld or LLD) | linking | `HCC_LD` |
| The C library's development files (`Scrt1.o`, `crt1.o`, `crti.o`, `crtn.o`, `libc`) and headers | start-up code and `#include <...>` | none |
| A compiler runtime: GCC's `libgcc` with `crtbegin*`/`crtend*`, else compiler-rt installed with the same LLVM | runtime helpers such as 128-bit division | none |
| An assembler, `as` | only for `.s` and `.S` inputs | `HCC_AS` |

### The library in release archives

Every release archive built after 1.0.1 carries a pinned LLVM library in
`lib/llvm`, with compiler-rt's builtins and the libraries it depends on.
After `HCC_LLVM`, hcc uses that library, found from the `bin` directory
it runs from, before any installed one. If the bundled library cannot be
loaded, hcc reports that instead of falling back to Clang. The components keep their own licences, listed
in `lib/llvm/NOTICE.txt`; hcc remains under the MIT licence.
`docs/RELEASING.md` in the repository describes the packaging. The Linux
archives need glibc 2.35 and the libstdc++ of GCC 12 or later, and the
macOS archive macOS 11. On Windows the one archive serves both MSVC and
MinGW-w64. CI runs the core harness through this pinned library on every
platform that ships it.

Without a bundled library, hcc looks for libLLVM in `LD_LIBRARY_PATH`, the usual library directories
(`/usr/lib/x86_64-linux-gnu` or `/usr/lib/aarch64-linux-gnu` among them)
and `/usr/lib/llvm-N/lib`, and takes the newest version it finds. A
libLLVM built without the target's architecture cannot be used for it.

## How it works

- `src/llvm_lib.rs` opens libLLVM with `dlopen` at run time and calls its
  documented C API. hcc is not linked against LLVM and has no new
  dependencies. The `unsafe` code is confined to that module, because
  calling a C library from Rust needs it.
- Each module is parsed, verified, optimised with the pipeline
  `default<O#>` for the last `-O` level (`-O0` by default), and compiled
  as position-independent code for the baseline CPU: `x86-64`, or
  `generic` (Armv8-A) on AArch64. Loop unrolling and vectorisation are on
  from `-O2`, as Clang's driver sets them.
- `src/link_llvm.rs` builds the linker's command line: a
  position-independent executable (or a static one with `-static`), the
  start-up files, the user's `-L` directories before the system's, the
  inputs and `-l`/`-Wl,` options in command-line order, then the runtime
  and the C library. `-pthread` adds `-lpthread`. `-shared` links a
  shared library instead: `-shared` replaces `-pie`, and the program
  interpreter and `Scrt1.o` are left out. `-rdynamic` passes
  `--export-dynamic`, so a library the program loads can call back into
  it. `-shared` with `-static` is an error on this path. The linker's
  emulation is `elf_x86_64` or `aarch64linux`, and the program interpreter
  is `/lib64/ld-linux-x86-64.so.2` or `/lib/ld-linux-aarch64.so.1`.
- `.ll` and `.bc` inputs are compiled by the LLVM library. `.s` inputs go
  to the assembler, and `.S` inputs are preprocessed by hcc first, keeping
  `#` comment lines and unmatched quotes as text. Other inputs go to the
  linker unchanged.

## Differences from the Clang driver

- Code generation through the LLVM C API does not simplify library calls
  at the code-generation stage, so a call to `sqrt` stays a call where
  Clang would use the `sqrtsd` instruction. Results are the same.
- `-Oz` uses LLVM's standard `default<Oz>` pipeline, which does not run
  the SLP vectoriser.
- Objects carry no `.llvm_addrsig` section, and `-S` output has no
  comments.
- On AArch64, atomic operations are inline load-exclusive and
  store-exclusive loops, where Clang's driver calls the runtime's
  `__aarch64_*` helpers. Both work on every Armv8-A processor.

LLVM releases also differ among themselves. When an `__int128` argument
does not fit in the last free register and goes on the stack, LLVM 18 and
19 put the next integer argument on the stack too, while LLVM 20 and later
put it in that register, as GCC does. Code built with one release can
disagree with code built with another in that case, whichever driver is
used. Set `HCC_LLVM` to choose a release. The bundled LLVM 22 follows the
ABI and GCC, so the difference shows only when its objects are mixed with
objects from LLVM 18 or 19.

On AArch64 Linux, `long double` is compared in software. LLVM turns an
ordering comparison into a call of `__gttf2`, `__getf2`, `__lttf2` or
`__letf2`, and in libgcc these raise `FE_INVALID` for a quiet NaN, which
the C11 comparison macros `isgreater`, `isless` and their relatives must
not do. hcc therefore tests for a NaN with a quiet comparison and takes
the order from the bit patterns, whichever driver, optimisation level or
runtime is used. Clang's `__builtin_isgreater` and its relatives still
raise the flag with libgcc. Newer glibc releases (2.43 on Ubuntu 26.04)
avoid that for Clang only, by expanding the `<math.h>` macros to a guarded
comparison when `__clang__` is defined. With older releases Clang's build
of `tests/hosted/04_fp_compare_macros.c` exits 1, so on AArch64 Linux the
harnesses require the C11 result from hcc in that case.

## Testing

```sh
HCC_REQUIRE_LLVM=1 cargo test --release --test llvm_library
python3 harness/run_tests.py --backend llvm-library --opt O2
```

Both run on x86-64 and on AArch64 Linux. `tests/llvm_library.rs` runs hcc
with a `PATH` that holds only `ld` and `as`, so no Clang can be reached.
Its cross-compilation test runs when the cross tools and qemu are
installed; `HCC_REQUIRE_CROSS` makes their absence a failure. The harness compares programs built this
way with Clang's, using the libLLVM of that Clang's release unless
`HCC_LLVM` is set. Above `-O0`, a result that differs from the
unoptimised oracle is accepted only when Clang compiling the same IR at
the same level gives that result and the `-O0` library build agrees with
the oracle.

### Large programs

`harness/run_lua.py`, `run_sqlite.py`, `run_quickjs.py`, `run_doom.py`,
`run_zlib.py` and `run_onetrueawk.py` take `--backend llvm-library`.
hcc then writes each object with `hcc -c` and links its programs with
`hcc --llvm-driver=library --link`, with a `PATH` that holds only the
linker and the assembler. Clang builds only the reference programs, at
the same level. `run_onetrueawk.py` takes the level from `--opt`
(default `O0`). Unless `HCC_LLVM` is set, hcc uses the libLLVM of
Clang's release. For a cross build, `CLANG` names a wrapper that adds
the target, and hcc is given the same target; the programs then need an
emulator. The
large-program jobs of `ci.yml` and the Lua, SQLite, DOOM and AWK suites
of `linux-arm64.yml` build this way, and the extra AWK suites use
`scripts/build_onetrueawk.sh library-O0`. The default `run_tests.py` run,
Csmith, GCC torture, the Writing a C Compiler suite, the cross and
stand-in jobs and the performance job keep Clang.

```sh
python3 harness/run_zlib.py --backend llvm-library --opt O0 --opt O2
python3 harness/run_onetrueawk.py --backend llvm-library --opt O2
```

On 2026-12-28 all six programs were built this way at `-O0` and `-O2`
with libLLVM 19, natively on x86-64 Linux and cross-built for AArch64
Linux and run under qemu-aarch64. Every build used only hcc's objects,
and every build gives the same results as Clang at the same level:

| Program | Files | Checked at each level and on each architecture |
| --- | --- | --- |
| Lua 5.4.7 | 34 + 34 | the three test-suite modes, 9 workloads, 42/42 `luac` outputs |
| SQLite 3.54.1 | 2 | 10 shell workloads, with identical output and database files |
| QuickJS 2026-06-04 | 12 | 15/15 `qjsc` outputs, 11 tests with its two shared modules, test262 |
| DOOM (doomgeneric) | 82 | 8 Freedoom demos, 39,209 frame hashes |
| zlib 1.3.1 | 17 | `example`, `minigzip`, 60/60 round trips |
| One True AWK | 9 | `testdir`, 31 `bugs-fixed` programs, 528 POSIX challenge cases, the volume test |

QuickJS needed `-shared` and `-rdynamic`, which were added for it.
In test262, hcc's and Clang's builds fail the same tests: 58 at `-O2`
and 60 at `-O0`, on both architectures. The POSIX challenge and volume
tests come from `harness/run_awk_extra.py` on binaries built by
`scripts/build_onetrueawk.sh library-O0` and `library-O2`. Under
qemu-aarch64 at `-O0`, the volume test's default three runs exceeded its
180-second limit for both builds, so that one case used a single run
(`RUNS=1`).

## macOS on Apple Silicon and Intel

On a Mac, `--link` for a macOS target uses
the LLVM library when `libLLVM.dylib` 18 or newer, the system linker `ld`
and the macOS SDK are found, and otherwise falls back to Clang, as on
Linux. `--llvm-driver=library`, `--llvm-driver=clang`, `$HCC_LLVM` and
`$HCC_CLANG` work as on Linux. `-c` writes a Mach-O object and `-S`
assembly. Building for the other Mac architecture uses the LLVM library for a plain
`--link` too, when the library, the linker and the SDK are found, and links
it with `ld -arch`; otherwise it uses Clang.

Apple's Xcode and Command Line Tools do not ship a public `libLLVM.dylib`,
so hcc looks for one: `$HCC_LLVM`, then the one bundled in a release
archive, then `DYLD_LIBRARY_PATH`
and `DYLD_FALLBACK_LIBRARY_PATH`, then `/opt/homebrew/opt/llvm/lib` and
`/opt/homebrew/opt/llvm@N/lib` (Apple Silicon), `/usr/local/opt/llvm/lib`
and `/usr/local/opt/llvm@N/lib` (Intel), and `/opt/homebrew/lib` and
`/usr/local/lib`. Last, it tries `libLLVM.dylib` through the dynamic
linker's own search. `brew install llvm` provides a prebuilt bottle on
Apple Silicon; on Intel Macs where Homebrew no longer ships an `llvm`
bottle, a prebuilt `libLLVM.dylib` (for example `libllvm20` from
conda-forge) can be named with `$HCC_LLVM`.

The linker command line is:

```text
ld -arch arm64|x86_64 -syslibroot SDK -platform_version macos MIN SDKVER
   [-dylib -undefined dynamic_lookup -install_name @rpath/NAME]
   [-export_dynamic] -o OUTPUT [-L...] INPUTS [libclang_rt.osx.a] -lSystem
```

The SDK is `-isysroot`, else `$SDKROOT`, else what
`xcrun --sdk macosx --show-sdk-path` prints, as for the headers. `MIN` is
the minimum macOS version of the target (11.0 on Apple Silicon and 10.15
on Intel by default; `-target` can change it), and `SDKVER` comes from the
SDK's `SDKSettings.json`. `-shared` makes a dynamic library (`-dylib`)
that, as on Linux, may call back into the program that loads it.
`-rdynamic` passes `-export_dynamic`. `-pthread` needs nothing on macOS,
where libSystem provides threads. `-static` is an error, because macOS has
no static system libraries. The compiler runtime `libclang_rt.osx.a` is
taken from the LLVM that provides libLLVM when it has one, else from Xcode
or the Command Line Tools (`xcode-select -p`), and is left out when none
is found; it supplies helpers such as 128-bit division.

`.s` and `.S` inputs go to `$HCC_AS`, else `as`, with `-arch`. On recent
Xcode releases `/usr/bin/as` is a driver that runs Clang's assembler, so
assembling those inputs still uses a part of Clang; C sources, IR, objects
and libraries do not.

The workflow `.github/workflows/step21-macos.yml` runs on real Apple
Silicon and Intel macOS runners, with the bundled library on Apple Silicon. On both, it runs `tests/llvm_library.rs`
with no Clang on PATH, and the core harness and Lua, SQLite, QuickJS,
DOOM, zlib and One True AWK through `--backend llvm-library` at `-O0`,
`-O1` and `-O2`. The core harness allows only the platform's listed known
failures; the six programs are compared with Clang at the same level.
A further check links for the other Mac architecture with a plain `--link`.

That full suite runs after each code merge into `own-backend` and on pull
requests that change the library and linking code, its tests, its
harnesses or the step 21 workflows (`scripts/ci-library-mode.sh`). Other
code pull requests get a quick check on Apple Silicon: the step 21 tests,
the default driver and the core harness at `-O0`. Documentation-only
changes skip the workflow.

## Windows x64 (MinGW-w64 and MSVC)

hcc covers both Windows x64 targets: MinGW-w64 (`x86_64-w64-windows-gnu`)
and MSVC (`x86_64-pc-windows-msvc`). On Windows, a plain `--link` for
either target uses the LLVM library when the library, a linker and the C
runtime are found, and otherwise falls back to Clang. From a Linux host
`-c` and `-S` work for both, and a plain `--link` cross-links through
the LLVM library by default when the cross tools are found. Name the output with an `.exe` or `.dll` suffix.

```sh
hcc --link -O2 main.c -o main.exe
hcc -target x86_64-w64-windows-gnu --link main.c -o main.exe
```

On Windows, hcc loads the library with `LoadLibraryExW`. It takes
`$HCC_LLVM`, else the `LLVM-C.dll` bundled in a release archive, else looks in hcc's own directory, the absolute directories on
`PATH`, `%ProgramFiles%\LLVM\bin` and MSYS2's `bin` directories, for
`LLVM-C.dll` (the official LLVM build), `libLLVM-N.dll` (MSYS2),
`LLVM.dll` or `libLLVM.dll`.

`src/link_coff.rs` finds the linker and writes its command line. `$HCC_LD`
overrides the linker.

**MinGW-w64.** The toolchain comes from `-isysroot`, else from the
installation of `$HCC_LD` or of `gcc`/`ld` on `PATH`, else from
`C:\msys64\{mingw64,ucrt64,clang64}` or `C:\mingw64` on Windows and
`/usr/x86_64-w64-mingw32` on Linux. The same search finds the headers. The
linker is that installation's `ld`, else `ld.lld`. GCC's static `libgcc`
supplies the compiler runtime; without it (llvm-mingw), compiler-rt does.

```text
ld -m i386pep -Bdynamic|-Bstatic
   [--shared -e DllMainCRTStartup --enable-auto-image-base]
   [--export-all-symbols] -o OUTPUT crt2.o|dllcrt2.o crtbegin.o -L...
   INPUTS [-lpthread] --start-group -lmingw32 -lgcc [-lgcc_eh] -lmoldname
   -lmingwex -lmsvcrt -lkernel32 -ladvapi32 -lshell32 -luser32 --end-group
   crtend.o
```

**MSVC.** The libraries come from `-isysroot DIR` (`DIR\lib`), else from
`$LIB` as a Visual Studio developer prompt sets it. Outside such a prompt
hcc locates the newest Visual Studio C++ tools with `vswhere.exe` and the
newest Windows SDK, for both headers and libraries. The linker is
Microsoft's `link.exe`, else `lld-link`.

```text
link /NOLOGO /MACHINE:X64 /OUT:OUTPUT /INCREMENTAL:NO /DEFAULTLIB:libcmt
     /DEFAULTLIB:oldnames /DEFAULTLIB:legacy_stdio_definitions
     /DEFAULTLIB:kernel32 [/DLL] /LIBPATH:... INPUTS [compiler-rt]
```

Programs use the static C runtime. `-lNAME` becomes `NAME.lib` and `-lm`
is dropped. `-Wl,` options are passed in `link.exe` syntax. compiler-rt's
`clang_rt.builtins` is added when an LLVM installation has it. `-rdynamic`
is an error: export symbols of an MSVC DLL with `-Wl,/EXPORT:NAME`.

For both targets, the LLVM library's own assembler handles `.s` and `.S`
inputs unless `$HCC_AS` names an assembler. The C11 threads runtime needs
no extra library. Output that a linker writes to standard output, as
`link.exe` does for errors, is passed on to standard error.

### Support for the Windows headers

Real programs on Windows include `<windows.h>`. For the Windows targets
only:

- `setjmp` and its Windows variants are declared `returns_twice`, so
  optimised code keeps `volatile` locals across `longjmp`.
- MSVC: a one-argument call of `_setjmp` also passes the caller's frame
  address, which the x64 runtime expects. `__STDC__` is left undefined, as
  Microsoft's compiler and Clang leave it, so the UCRT declares its POSIX
  names such as `read`. `_MSC_EXTENSIONS` is defined, so the SDK declares
  its anonymous members. The integer suffixes `i8`, `i16`, `i32` and
  `i64` and their `ui` forms are accepted, as is `$` in identifiers, which
  those headers contain (Microsoft documents this under "Identifiers").
  In `.S` sources `$` still starts an immediate operand.
  `inline` and `static` functions
  of system headers that the program does not reach are left out of the
  object file.
- MSVC: direct calls of two of Microsoft's documented compiler
  intrinsics, which the SDK uses for `InterlockedIncrement` and
  `MemoryBarrier`, are compiled inline. `_InterlockedIncrement` adds one
  atomically and returns the new value; `__faststorefence` is a full
  memory barrier. Other Microsoft intrinsics are not provided, and
  neither is taking the address of these two.
- Inside a system header on MSVC, a union may have unsized array members,
  even as its only members, and that union may sit inside a struct.
  Microsoft's public Win32 declarations use this form
  (`STORAGE_DEPENDENCY_INFO`), and its warning C4200 calls a zero-sized
  array in a struct or union a nonstandard extension. For layout, each
  such array counts as a single element of its type, so a union of only
  `char a[]` has size 1 and one of only `double a[]` has size 8.
  `#pragma pack` and alignment attributes apply as they would to that
  element. The member's type is still an unsized array. Outside MSVC
  system headers an unsized array in a union remains an error.

  *Decision on this layout rule.* Microsoft's documentation does not give
  the sizes. hcc follows the rule measured from Microsoft's compiler
  (`cl` 14.52, which behaves the same with `/std:c11`, `/std:c17` and
  `/TC`). Clang lays these unions out differently. On 2026-12-29 the
  owner, Keith Haviland, approved following the measured rule so that Lua
  and SQLite can be built for MSVC. The approval covers this one rule,
  in MSVC system headers only, and waives the requirement for public
  documentation for it alone. Every other feature still needs that
  documentation.

  The MSVC job in CI compares hcc's sizes, alignments and offsets with
  `cl` for 30 test shapes (`harness/msvc_layout/`), including mixed
  unions, large elements, packing and alignment attributes, and for four
  types of the installed Windows SDK: `STORAGE_DEPENDENCY_INFO`,
  `STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE`, `WNODE_ALL_DATA` and
  `WNODE_EVENT_REFERENCE`. A scan of the SDK 10.0.26100 headers found one
  more, `CLUSPROP_SECURITY_DESCRIPTOR`. It is not compared, because hcc
  stops earlier in `<clusapi.h>` at an unrelated struct whose only member
  is an unsized array.
- One translation unit may expand 5,000,000 macros rather than 100,000,
  because the Windows SDK's `<windows.h>` needs more.
- A macro redefined inside a system header replaces the earlier definition.
- Inside a system header, an array parameter whose element is a struct or
  union that is not yet defined is accepted as the pointer it becomes.
- A member with no name whose type is any struct or union is an anonymous
  member (Microsoft's "Anonymous Structures"), in `-std=gnu11`, on MSVC,
  and in system headers.
- MinGW-w64, `-std=gnu11`: GNU's `__sync_*` builtins and the `_n` and
  arithmetic forms of `__atomic_*` work on integer and pointer objects, as
  sequentially consistent operations. As GNU specifies, arithmetic and
  bitwise operations treat a pointer as a `uintptr_t`, so offsets count
  bytes. `nand`, `__atomic_test_and_set`, `__atomic_clear`
  and the generic `__atomic_load` forms are not provided. The x86 fence
  and `pause` builtins are available on MinGW-w64. When a system header
  includes a missing x86 intrinsic header, hcc supplies a small stand-in
  without SIMD.
- An inline function in a system header whose body uses `asm` operands is
  kept as a declaration only. A program that refers to it, or reaches it
  through other functions or initialisers in those headers, gets a
  compile-time error (`src/parser/skipped.rs`).

### Testing on Windows

`tests/llvm_library_windows.rs` runs hcc with an empty `PATH`. On Windows,
`run_cross.py --target T --backend llvm-library --opt LEVEL` and the
large-program harnesses with `HCC_WINDOWS_TARGET=T` do the same, naming the
linker in `HCC_LD`; `harness/windows_library.py` routes their commands. On
Linux the same tests cross-build for MinGW-w64 and use Wine.

The workflow `.github/workflows/step21-windows.yml` runs these with the
bundled library on a real Windows runner at `-O0`, `-O1` and `-O2`, on the same schedule as the
macOS workflow; its quick check covers both toolchains. The Wine job of
`ci.yml` checks that a plain `--link` from Linux to MinGW-w64 uses the
library.

### What the large programs cover on Windows

Both builds of each program get the same flags and shims, and both are
built at the same level. The programs use their upstream Windows
configurations. On MSVC every executable is linked with an 8 MiB stack,
the usual Linux default, since Lua's tests overflow 1 MiB at `-O0`.

- **Core harness.** The 227 tests that `run_cross.py` has always run for
  Windows. Compared with `run_tests.py` on Linux it leaves out the two
  `tests/posix` thread tests, which are written for glibc, and the two
  front-end checks `lex/ucn_constraints` and `pp/source_date_epoch`.
  The known failures, mostly tests that assume a 64-bit `long`, are listed
  with their reasons in `harness/cross_known_failures.txt`. Two were
  added with this stage, and hcc writes the same IR for both as before it.
  `39_unsigned.c` shifts a 32-bit `unsigned long` by 40 bits, which is
  undefined, so optimised builds may give any result; it is excused only
  above `-O0` under Wine. `160_constant_forms.c` declares `printf` by
  hand and prints a `long double` with `%Lg`. On native MinGW-w64 the
  runtime then reads a pointer as a `double`, so that one value varies
  from run to run. It already failed this way on `main`.
- **Lua.** All three suite modes, 9 workloads and 42 `luac` outputs.
  `files.lua` skips its file I/O block, which expects a C library error
  message when a write-only stream is read, through the skip that file
  itself provides. Temporary files go in the run's own directory.
- **SQLite.** All 10 workloads. The MSVC build uses
  `-DSQLITE_OMIT_SEH -DSQLITE_DISABLE_INTRINSIC`, SQLite's own switches
  for its portable code in place of structured exception handling and
  compiler intrinsics. Peak compile memory is not measured on Windows.
- **QuickJS.** MinGW-w64 only: upstream QuickJS supports Windows through
  MinGW alone and needs `<sys/time.h>`, `<unistd.h>` and `<pthread.h>`,
  which MSVC lacks. The 7 tests are those of upstream's `CONFIG_WIN32`
  `make test`; `test_std`, `test_rw_handler` and the two native-module
  tests are left out there. The Windows build is linked statically.
  The workflow leaves out `--test262`, as on macOS. In a separate run
  on 2026-12-29 ([run 52541043209](https://github.com/spacefilm900/c-compiler/actions/runs/52541043209)),
  on a `windows-2025` runner with the compiler code of commit `1ec25eb`,
  hcc's and Clang's MinGW-w64 builds failed the same tests out of 83,558:
  64 at `-O0`, and 62 at `-O1` and at `-O2`.
- **DOOM.** All 8 demos. Allocator calls are renamed to
  `harness/doom/dg_alloc.c`'s functions, and `-DLINUX` is dropped so that
  doomgeneric takes its Windows paths.
- **zlib.** The full test.
- **One True AWK.** `harness/onetrueawk_windows/` supplies `random`,
  `srandom`, `<sys/wait.h>` and, on MSVC, `<strings.h>`; close-on-exec is
  ignored. The `t.*`, `p.*`, `tt.*` and `bugs-fixed` programs run. The
  `T.*` Unix shell scripts do not. CI generates the parser on Linux.
  On MSVC the shim also turns off Bison's use of `alloca`.
- **Extra AWK suites.** `run_awk_extra.py` is not run on Windows. Its
  runners expect a Unix host and compare output byte for byte, and a
  Windows build writes CR LF line endings. MinGW-w64 builds at `-O2`
  run under Wine without any adjustment pass 5 of the 528 POSIX cases,
  and the volume script does not recognise them as working. With CR
  removed from standard output, both builds pass the volume test and 482
  of the 528 cases, and agree on all 528. Many of the remaining failures
  are in files the programs write and in standard error, which that
  adjustment does not touch.
