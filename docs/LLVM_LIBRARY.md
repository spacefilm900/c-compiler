# Programs through the LLVM library (step 21)

PLAN.md step 21 lets hcc write object files and finished programs itself
by calling LLVM as a library, so Clang is not needed to finish a build.
It covers x86-64 Linux (`x86_64-linux-gnu`) and AArch64 Linux
(`aarch64-linux-gnu`). The macOS and Windows targets still link through
Clang.

## Using it

```sh
hcc --link -O2 main.c util.c -lm -o prog   # a program
hcc -c -O2 util.c -o util.o                # an object file
hcc -S -O1 util.c -o util.s                # assembly
hcc --link main.c util.o -o prog
```

On x86-64 and AArch64 Linux, `--link` for the host's own architecture uses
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
  and the C library. `-pthread` adds `-lpthread`. The linker's emulation
  is `elf_x86_64` or `aarch64linux`, and the program interpreter is
  `/lib64/ld-linux-x86-64.so.2` or `/lib/ld-linux-aarch64.so.1`.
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

## Later stages

macOS on Apple Silicon and Intel, and Windows x64 follow. Each
needs its target's code generation settings and its platform's linker
command line.
