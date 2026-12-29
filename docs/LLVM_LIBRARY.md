# Programs through the LLVM library (step 21)

PLAN.md step 21 lets hcc write object files and finished programs itself
by calling LLVM as a library, so Clang is not needed to finish a build.
It covers x86-64 Linux (`x86_64-linux-gnu`), AArch64 Linux
(`aarch64-linux-gnu`) and macOS on Apple Silicon (`arm64-apple-darwin`) and
Intel (`x86_64-apple-darwin`). The Windows targets still link through Clang.

## Using it

```sh
hcc --link -O2 main.c util.c -lm -o prog   # a program
hcc -c -O2 util.c -o util.o                # an object file
hcc -S -O1 util.c -o util.s                # assembly
hcc --link main.c util.o -o prog
hcc --link -shared plugin.c -o libplugin.so # a shared library
hcc --link -rdynamic host.c -ldl -o host   # exports host's symbols
```

On x86-64 and AArch64 Linux and on macOS, `--link` for the host's own architecture uses
the LLVM library whenever libLLVM 18 or newer, a linker and the C runtime
files are installed. Otherwise it falls
back to Clang, as before. `--llvm-driver=library` requires the library
path and reports why it cannot be used; `--llvm-driver=clang`, or setting
`HCC_CLANG`, selects Clang. Setting `HCC_LLVM` also requires the library
path.

`hcc FILE.c -o FILE.ll` still writes LLVM IR and never loads LLVM.
`--backend=own` is unchanged: hcc's own native back-end still assembles and
links with `$HCC_CC` or `cc`.

### Cross-compilation

On an x86-64 or AArch64 Linux host, `-c` and `-S` also write code for the
other Linux architecture when `-target` names it. A cross `--link` still uses Clang by default. With
`--llvm-driver=library` it uses the cross tools instead:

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

hcc looks for libLLVM in `LD_LIBRARY_PATH`, the usual library directories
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
used. Set `HCC_LLVM` to choose a release.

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
emulator. These
runs are not part of CI, whose large-program jobs still have Clang
compile hcc's IR.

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

On a Mac, `--link` for a macOS target of the host's own architecture uses
the LLVM library when `libLLVM.dylib` 18 or newer, the system linker `ld`
and the macOS SDK are found, and otherwise falls back to Clang, as on
Linux. `--llvm-driver=library`, `--llvm-driver=clang`, `$HCC_LLVM` and
`$HCC_CLANG` work as on Linux. `-c` writes a Mach-O object and `-S`
assembly. Building for the other Mac architecture keeps Clang for a plain
`--link`; `--llvm-driver=library` links it with `ld -arch`.

Apple's Xcode and Command Line Tools do not ship a public `libLLVM.dylib`,
so hcc looks for one from Homebrew: `$HCC_LLVM`, then `DYLD_LIBRARY_PATH`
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
Silicon and Intel macOS runners. On both, it runs `tests/llvm_library.rs`
with no Clang on PATH, and the core harness and Lua, SQLite, QuickJS,
DOOM, zlib and One True AWK through `--backend llvm-library` at `-O0`,
`-O1` and `-O2`. The core harness allows only the platform's listed known
failures; the six programs are compared with Clang at the same level.

## Later stages

Windows x64 follows. Each
needs its target's code generation settings and its platform's linker
command line.
