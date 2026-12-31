# hcc user guide

hcc, the Haviland C Compiler, was developed as a test of fully agentic
development using a strong specification, readily available test suites and
test data, and embedded software engineering practices such as configuration
management, CI, agentic code review, structured testing including
adversarial testing using an independent AI platform. It is written in Rust
and was developed by a Grok Bot, that created the code, its own test suites
and the majority of documentation without human involvement. There was human
review at process level.

hcc, the Haviland C Compiler, compiles C11 into programs. By default it uses LLVM to generate the machine code, and on x86-64 Linux it can use its own native back-end instead. This guide covers installing hcc,
compiling and linking programs, the options, the language dialects, the
targets, the known limitations, and what to do when something goes wrong.
It describes version 1.0.1, except that the install instructions and the
LLVM library path apply from the next release after 1.0.1;
`hcc --version` prints the version you have.

- [1. Install](#1-install)
- [2. First program](#2-first-program)
- [3. Compiling and linking](#3-compiling-and-linking)
- [4. Options](#4-options)
- [5. Dialects: -std=c11 and -std=gnu11](#5-dialects--stdc11-and--stdgnu11)
- [6. Targets](#6-targets)
- [7. Threads](#7-threads)
- [8. Diagnostics and exit status](#8-diagnostics-and-exit-status)
- [9. Known limitations](#9-known-limitations)
- [10. Troubleshooting](#10-troubleshooting)

**A few terms used in this guide:**

- **LLVM IR**: LLVM's intermediate representation, a portable,
  human-readable text form of a program (`.ll` files) that LLVM turns into
  machine code.
- **Translation unit**: one `.c` file together with everything it
  `#include`s; hcc compiles one at a time.
- **Target triple**: the name of the machine and system to compile for,
  such as `x86_64-linux-gnu` or `arm64-apple-macos`.
- **Data layout**: the sizes and alignments of types on a target, written
  at the top of each IR file so LLVM lays out memory the same way.
- **ABI** (application binary interface): a platform's rules for how
  functions pass arguments and return values and how data is laid out, so
  code from different compilers can call each other.

## 1. Install

**These instructions apply from the next release after 1.0.1.** In the
commands below, replace `VERSION` with the number of that release.

hcc turns its IR into programs through the LLVM library and links them
with the platform's own linker ([LLVM_LIBRARY.md](LLVM_LIBRARY.md)). A
release archive brings the library with it. A build from source needs one
installed. Either way you need the platform's developer tools for the
linker, the C library and its headers. Emitting IR alone needs nothing
else. Clang 18 or newer is optional: hcc uses it to build programs when the library path cannot be used, and the examples that link `.ll` files by hand use it.

On x86-64 Linux, hcc's own native back-end (`--backend=hcc`) doesn't need LLVM. To build object files and programs it needs the system's `cc` command, usually GCC, which assembles and links them. Writing assembly with `-S` needs nothing else.

### From a release archive

Each release has one archive per platform and a `SHA256SUMS` list of
their checksums. The archives hold a ready-built hcc, its headers and
LLVM 22.1.8, so you need neither Rust nor a separate LLVM or Clang.

| Archive | Runs on | You also need |
| --- | --- | --- |
| `hcc-VERSION-linux-x86_64.tar.gz` | 64-bit Intel/AMD Linux with glibc 2.35 or later (Ubuntu 22.04, Debian 12, RHEL 10 or later) | a linker and the C library's development files |
| `hcc-VERSION-linux-arm64.tar.gz` | 64-bit Arm Linux, with the same requirements | the same |
| `hcc-VERSION-macos-arm64.tar.gz` | Macs with Apple Silicon (M1 or later), macOS 11 or later | the Xcode Command Line Tools |
| `hcc-VERSION-windows-x86_64.zip` | 64-bit Windows 10 or later | the Visual Studio C++ build tools, or MinGW-w64 |

There is no archive for Intel Macs; build from source there.

Download the archive and `SHA256SUMS` into one directory and run the
commands for your platform there. On Linux and macOS the commands stop if
the archive's checksum is missing or wrong. The `PATH` setting lasts for
the current session.

**Linux.** The Linux binaries need glibc 2.35 or later and `libstdc++`
from GCC 12 or later. They do not run on musl distributions such as
Alpine. On Debian and Ubuntu:

```sh
sudo apt install binutils libc6-dev libstdc++6
V=VERSION
A=x86_64        # on 64-bit Arm: A=arm64
grep "  hcc-$V-linux-$A.tar.gz$" SHA256SUMS | sha256sum -c - && \
tar -xzf hcc-$V-linux-$A.tar.gz && \
export PATH="$PWD/hcc-$V-linux-$A/bin:$PATH" && \
hcc --version
```

**macOS on Apple Silicon.**

```sh
xcode-select --install
V=VERSION
grep "  hcc-$V-macos-arm64.tar.gz$" SHA256SUMS | shasum -a 256 -c - && \
tar -xzf hcc-$V-macos-arm64.tar.gz && \
export PATH="$PWD/hcc-$V-macos-arm64/bin:$PATH" && \
hcc --version
```

A browser download is quarantined. If macOS refuses to open `hcc`, clear
the flag once, from the directory you unpacked it in:
`xattr -dr com.apple.quarantine hcc-$V-macos-arm64`.

**Windows**, in PowerShell. Compare the hash that `Get-FileHash` prints
with the archive's line in `SHA256SUMS`.

```powershell
$V = "VERSION"
Get-FileHash -Algorithm SHA256 hcc-$V-windows-x86_64.zip
Select-String -Path SHA256SUMS -Pattern windows-x86_64
Expand-Archive hcc-$V-windows-x86_64.zip -DestinationPath .
$env:Path = "$PWD\hcc-$V-windows-x86_64\bin;$env:Path"
hcc --version
```

Then install one of the two toolchains:

- **MSVC**, the default. Install the Visual Studio build tools with the
  "Desktop development with C++" workload, which includes the Windows SDK:

  ```powershell
  winget install --id Microsoft.VisualStudio.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
  hcc hello.c -o hello.exe
  ```

  hcc finds Visual Studio from an ordinary prompt.
- **MinGW-w64.** Install MSYS2 in its default place, `C:\msys64`, add its
  GCC, and name the MinGW-w64 target in each command:

  ```powershell
  winget install --id MSYS2.MSYS2
  C:\msys64\usr\bin\pacman.exe -S --needed mingw-w64-x86_64-gcc
  hcc -target x86_64-w64-windows-gnu hello.c -o hello.exe
  ```

**On every platform**, keep the directory layout: hcc finds its own
headers in `include/`, the threads runtime in `lib/` and the bundled LLVM
library in `lib/llvm/` next to its `bin/` directory. The bundled
components keep their own licences, listed in `lib/llvm/NOTICE.txt`. To
check that the library path works, and to see why if it does not, run
`hcc --llvm-driver=library hello.c -o hello` (`hello.exe` on
Windows).

The 1.0.1 archives carry no LLVM library and need Clang 18 or newer. Their
Linux binaries are static and run on any distribution.

### From source

hcc is Rust with no dependencies beyond the standard library. Install
Rust 1.85 or newer (<https://rustup.rs>) and Git, then the tools for your
platform.

**Linux** (Debian 13, Ubuntu 24.04 or later). `build-essential` brings
`make`, the linker, the C library's development files and GCC's runtime:

```sh
sudo apt install build-essential libllvm18
```

On Debian 12 use `libllvm19`. Ubuntu 22.04 packages no LLVM 18 or newer;
use a release archive there, or set `HCC_LLVM` to the path of a libLLVM 18
or newer that you installed yourself.

**macOS on Apple Silicon:**

```sh
xcode-select --install
brew install llvm       # Homebrew, https://brew.sh
```

**macOS on Intel.** Homebrew no longer provides a prebuilt LLVM for Intel
Macs. Take one from conda-forge and name it in `HCC_LLVM`:

```sh
xcode-select --install
mkdir -p "$HOME/hcc-tools"
curl -Ls https://micro.mamba.pm/api/micromamba/osx-64/latest | tar -xj -C "$HOME/hcc-tools" bin/micromamba
"$HOME/hcc-tools/bin/micromamba" create -y -p "$HOME/hcc-llvm" -c conda-forge libllvm20
export HCC_LLVM="$HOME/hcc-llvm/lib/libLLVM-20.dylib"
```

Add the `export` line to your shell's start-up file to keep it. While
`HCC_LLVM` is set, hcc uses that library for Mac targets or reports an
error, unless `HCC_CLANG` is also set, which sends linking to Clang.
`unset HCC_LLVM` lets hcc search for another library.

**Windows.** Install one of the toolchains above, then LLVM. The official
installer puts `LLVM-C.dll` where hcc looks for it:

```powershell
winget install --id LLVM.LLVM --version 22.1.8
```

With MinGW-w64, MSYS2's own package is an alternative:
`C:\msys64\usr\bin\pacman.exe -S --needed mingw-w64-x86_64-llvm-libs`.

**Build** on Linux or macOS:

```sh
git clone https://github.com/spacefilm900/c-compiler.git
cd c-compiler
make            # or: cargo build --release, then copy target/release/hcc
build/hcc --version
```

`make` writes `build/hcc`. Run it from there, or copy `build/hcc` together
with `include/` and `lib/` (as `bin/hcc`, `include/`, `lib/`) to install it.

On Windows, where `make` is usually absent, build with Cargo and run
`target\release\hcc.exe` from the checkout:

```powershell
git clone https://github.com/spacefilm900/c-compiler.git
cd c-compiler
cargo build --release
.\target\release\hcc.exe --version
```

Rust's default Windows toolchain needs the Visual Studio build tools to
build hcc, even if you then use hcc with MinGW-w64.

## 2. First program

```c
/* hello.c */
#include <stdio.h>

int main(void) {
    printf("hello, world\n");
    return 0;
}
```

```sh
hcc hello.c -o hello             # compile and link in one step
./hello
```

or in two steps, keeping the IR:

```sh
hcc --dump-ir hello.c -o hello.ll  # C to LLVM IR
clang -w hello.ll -o hello         # IR to a program
```

On Windows the program is `hello.exe`.

## 3. Compiling and linking

**Building a program.** By default, hcc compiles your C files and links them into one program. The program is called `a.out` (`a.exe` on Windows) unless you name it with `-o`:

```sh
hcc -O2 main.c util.c -lm -o prog
```

Every `.c` input, and every `.i` file written by `hcc -E`, is
compiled by hcc. (Output from another preprocessor starts with line
markers such as `# 1 "main.c"`, which hcc does not accept.) Every other input (`.ll`, `.o`, `.a`, `.so`, `.obj`, `.lib`) is passed on unchanged, so a program can mix hcc's code with objects from another compiler. Sources in
other languages that Clang would compile itself (C++ such as `.cpp`,
Objective-C, headers) are refused. hcc checks and compiles only the C
sources; IR, objects and libraries go to the back end unchecked. If you name the program with `-o` ending in `.ll` or `.bc`, hcc stops and suggests `--dump-ir` instead.

**Writing LLVM IR.** `hcc --dump-ir FILE.c -o FILE.ll` turns one C file into LLVM IR for the target, which `clang`, `llc` and `opt` accept. Without `-o`, or with `-o -`, `--dump-ir` and `-E` print to standard output.

On x86-64 and AArch64 Linux, and on macOS (Apple Silicon and Intel), hcc
compiles the IR with the LLVM library (`libLLVM` 18 or newer) and links with
the system linker `ld`, without Clang
([LLVM_LIBRARY.md](LLVM_LIBRARY.md)). There, `hcc -c FILE.c` writes an object file (`FILE.o`) and `hcc -S FILE.c` writes assembly (`FILE.s`); both require libLLVM. Windows x64 has the same path, with MinGW-w64's `ld` or
Microsoft's `link.exe`. The library path also builds for a supported
target other than the host's. For a target it does not support, when
libLLVM is missing, or with
`--llvm-driver=clang`, hcc runs
`$HCC_CLANG` if it is set, else `clang` from `PATH`, with the target's LLVM
triple. Clang never sees the C sources.

These details apply when hcc uses LLVM; for `--backend=hcc`, see [hcc's own native back-end](#hccs-own-native-back-end).

**Optimisation.** hcc's IR is unoptimised; LLVM optimises it. Pass `-O2`
(or `-O1`, `-O3`, `-Os`, `-Oz`) to hcc, or to `clang` when you link the
`.ll` yourself.

**Preprocessing only.** `hcc -E FILE.c` writes the preprocessed text to
standard output (or `-o FILE.i`).

### hcc's own native back-end

By default, hcc uses LLVM to generate machine code. On x86-64 Linux, `--backend=hcc` uses hcc's own native back-end instead, which generates and optimises the code itself.

```sh
hcc --backend=hcc -O2 hello.c -o hello
hcc --backend=hcc -c hello.c
```

- It takes the same commands as the LLVM route, including `-c`, `-S`, `-shared` and several input files.
- `-O0`, the default, does little optimisation. `-O1` and `-O2` do more. `-O3`, `-Os` and `-Oz` work like `-O2`.
- It accepts C source, assembly, object files and libraries, but not `.ll` files.
- The system's `cc` command assembles and links its output. Set `HCC_CC` to use a different one.
- It can't be combined with `--llvm-driver`.
- It doesn't support stack protection (`-fstack-protector`).

## 4. Options

`hcc --help` lists them all.

**Output and back-end**

| Option | Meaning |
| --- | --- |
| `-o FILE`, `-oFILE` | Name the output file. Without it, hcc writes `a.out` (`a.exe` on Windows) |
| `--link` | Build a program. This is the default, so the option is only kept for older commands |
| `-c`, `-S` | Write an object file or assembly. Without `-o`, `a.c` gives `a.o` or `a.s`. `-c` also turns `.s` and `.S` assembly files into object files |
| `--dump-ir` | Write LLVM IR |
| `--backend=hcc` (or `--backend hcc`) | Use hcc's own native back-end instead of LLVM (x86-64 Linux only; section 3) |
| `--llvm-driver=library`, `--llvm-driver=clang` (or with a space instead of `=`) | Choose whether the LLVM library or Clang builds the program (section 3). `library` stops with an error if the LLVM library can't be used. Can't be combined with `--backend=hcc` |
| `-E`, `--dump-pp` | Preprocess only. Add `-dM` to list the defined macros instead. `-P` is accepted but changes nothing |
| `--dump-tokens`, `--dump-ast`, `--dump-sema` | Stop after that stage and print it (see [DEBUGGING.md](DEBUGGING.md)) |

**Preprocessor and input**

| Option | Meaning |
| --- | --- |
| `-I DIR`, `-IDIR` | Add a folder to search for headers, before the system folders. The `CPATH` and `C_INCLUDE_PATH` environment variables can add more folders |
| `-D NAME`, `-D NAME=text`, `-D 'F(x)=text'` | Define a macro (`NAME` alone is `1`) |
| `-U NAME` | Undefine a macro; `-D` and `-U` apply in order |
| `-Wp,ARGS` | Pass options such as `-D`, `-U` and `-I`, separated by commas, to the preprocessor |
| `-x LANG` | Say what kind of input follows: `c`, `cpp-output`, `assembler` or `assembler-with-cpp`. `none` goes back to judging by file name |
| `-` | Read the source from standard input. Use it with `-E` or `-x` |
| `@FILE` | Read more options and file names from `FILE` |
| `-MD`, `-MMD` | While compiling, also write a dependency file. It lists the headers each source file uses, in a form `make` reads, so `make` knows what to rebuild when a header changes. `-MMD` leaves out system headers such as `stdio.h`. The file is named after the output, for example `build/x.d` for `-o build/x.o` |
| `-M`, `-MM` | Print the dependency list instead of compiling. `-MM` leaves out system headers |
| `-MF FILE` | Write the dependency list to `FILE` |
| `-MT TARGET`, `-MQ TARGET` | Change the name at the start of the list, which is normally the object file. `-MQ` also protects characters that mean something special to `make`, such as spaces and `$` |
| `-MP` | Also list each header on a line of its own, so `make` doesn't stop with an error when a header is deleted or renamed |

For example, if `d.c` includes `inc/a.h`, which includes `inc/b.h`, then `hcc -MM -Iinc d.c` prints `d.o: d.c inc/a.h inc/b.h`.

**Language, warnings and debug**

| Option | Meaning |
| --- | --- |
| `-std=gnu11` | C11 with the GNU extensions hcc supports. This is the default (section 5). Other GNU settings, such as `gnu99` and `gnu17`, are treated as `gnu11` |
| `-std=c11` | Strict ISO C11. Other settings, such as `c89`, `c99` and `c17`, are treated as `c11` |
| `-trigraphs` | Replace trigraphs under `-std=gnu11` too (`-std=c11` always does) |
| `-fgnu89-inline` | GNU89 `inline` semantics |
| `-fPIC`, `-fpic`, `-fPIE`, `-fpie`, `-pie` | Accepted. hcc always builds code that can be loaded at any memory address, which is what these options ask for. `-fno-PIC`, `-fno-pic`, `-fno-PIE`, `-fno-pie` and `-no-pie` are refused. |
| `-fvisibility=MODE` | Set whether functions and variables can be seen from outside the shared library they are built into. MODE is `default`, `hidden`, `internal` or `protected`. A `visibility` attribute on a function or variable overrides it. No effect on Windows. |
| `-fstack-protector`, `-fstack-protector-strong`, `-fstack-protector-all` | Add checks that stop the program if a function writes past the end of its local arrays. Only works with LLVM, so these are refused with `--backend=hcc`. `-fno-stack-protector` turns the checks off. |
| `-fsigned-char`, `-funsigned-char` | make plain char signed (it can hold negative numbers) or unsigned (it can't). By default it is unsigned on Arm Linux and signed everywhere else. |
| `-dynamiclib` | on macOS, the same as `-shared` |
| `-install_name NAME`, `-compatibility_version VER`, `-current_version VER` | on macOS, set the name and version numbers stored in a shared library |
| `-fwrapv`, `-fno-wrapv`, `-fno-strict-aliasing`, `-fstrict-aliasing`, `-fno-strict-overflow`, `-fdiagnostics-color`, `-fno-rtti`, `-fno-exceptions` | Accepted so that existing build scripts work. Each one either asks for what hcc already does or makes no difference. |
| `-w` | Hide hcc's warnings |
| `-Werror` | Treat hcc's warnings as errors. `-Wno-error` undoes this |
| `-Wall`, `-W...` | Common GCC warning options and any `-Wno-...` option are accepted, but don't change which warnings hcc gives |
| `-g` | Accepted, but adds no debugging information yet. Forms such as `-g3` and `-ggdb` are accepted too |
| `-fno-caret-diagnostics` | Print messages without the source line and caret |

**Target and information**

| Option | Meaning |
| --- | --- |
| `-target TRIPLE`, `--target=TRIPLE` | Compile for another target (section 6) |
| `-arch ARCH` | on macOS, the processor to build for, which must be arm64 (Apple Silicon) or x86_64 (Intel). It must name the processor hcc is already building for, which is your Mac's own unless you choose another with `-target`. |
| `-isysroot DIR`, `-isysroot=DIR` | Take the C library headers from `DIR/usr/include` (`DIR/include` for Windows). On macOS this is the SDK, which hcc also uses for linking |
| `-Wa,ARGS` | Pass options, separated by commas, to the assembler. Only works with `-c` on `.s` and `.S` files. On Windows, you also need to set `HCC_AS` to an assembler |
| `-v` | Show hcc's version and settings |
| `-dumpmachine`, `-dumpversion` | Print the target or hcc's version |
| `-print-...` | Print where hcc looks for tools and libraries, for example `-print-search-dirs` |
| `-Wl,--version` | Print the linker's version |
| `--time-phases` | Print the front end's phase times as JSON on standard error (not when linking). With `--backend=hcc`, it also shows the back-end's phases. |
| `--version` | Version, commit, default target and supported targets |
| `-h`, `--help` | Help |

`-O0`, `-O1`, `-O2`, `-O3`, `-Os` and `-Oz` set how much hcc optimises. They work when building a program and with `-c` and `-S`.

These options are for linking:

- `-l NAME` or `-lNAME` adds a library. `-L DIR` or `-LDIR` adds a folder to search for libraries.
- `-Wl,ARGS` passes options straight to the linker.
- `-pthread` links the threads library. It also defines `_REENTRANT` when compiling.
- `-static` puts the libraries inside the program (not available on macOS).
- `-shared` builds a shared library instead of a program.
- `-rdynamic` lets libraries the program loads see its symbols.

`-c` and `-S` ignore linking options such as `-l`, `-L` and `-Wl,`. Files and options reach the linker in the order you give them.

hcc defines the usual predefined macros for the target: `__STDC__`,
`__STDC_VERSION__` (`201112L`), `__STDC_HOSTED__`, and the target's own,
such as `__linux__`, `__APPLE__`, `_WIN32`, `__x86_64__` and `__aarch64__`.
The C11 feature macros are described in section 9.

## 5. Dialects: -std=c11 and -std=gnu11

**`-std=gnu11`** is the default. It's C11 plus the GNU extensions listed below. **`-std=c11`** is strict ISO C11 (N1570), where code that breaks a C11 rule is an error. Even in strict mode, GNU extensions in system headers are allowed. [C11_CONFORMANCE.md](C11_CONFORMANCE.md) is a
clause-by-clause audit of clauses 5 to 7 and lists the one known gap.

A **multi-character character constant** such as `'ab'` is accepted with a
warning. Its value is implementation-defined (6.4.4.4p10); hcc gives the
value GCC and Clang give: each byte is shifted in from the right and the
last four are kept, so `'ab'` is `0x6162`. `L'ab'`, `u'ab'` and `U'ab'`
are errors, as in Clang.

C11 makes some features optional. hcc supports all of them except complex
numbers: variable-length arrays, `_Atomic` with `<stdatomic.h>`, and
`<threads.h>` all work, so `__STDC_NO_VLA__`, `__STDC_NO_ATOMICS__` and
`__STDC_NO_THREADS__` are not defined.

**Identifiers** may contain universal character names (`\u00e9`,
`\U0001F600`) and, as in GCC and Clang, the same characters written
directly in UTF-8: `caf\u00e9` and `café` are one identifier, macro and
symbol. The characters allowed are those of C11 Annex D, and a combining
mark (Annex D.2) cannot start an identifier. A UCN for a basic character
(`\u0041`), a control character, a surrogate (`\uD800`) or a value above
U+10FFFF is an error (6.4.3). The symbol in the object file is the UTF-8
name, as Clang and GCC write it, so such functions and variables link with
code from those compilers. `hcc -E` writes extended identifiers in UTF-8,
whichever way they were spelt.

**`-std=gnu11`** adds the GNU extensions that real programs (DOOM, Lua,
SQLite, QuickJS, zlib, the Linux and macOS system headers) use, as GCC and
Clang accept them in their GNU modes. Among them:

- `typeof` / `__typeof__`, statement expressions `({ ... })`, `?:` with no
  middle operand, case ranges `case 1 ... 5:`, range designators
  `[0 ... 3] = x`, zero-length arrays, labels as values (`&&label`,
  `goto *p`), `__int128`, enum values outside `int`, forward-declared
  enums, and casting a struct to its own type;
- `__attribute__((...))`: `aligned`, `packed`, `noreturn`, `noinline`,
  `always_inline`, `section`, `weak`, `deprecated`, `constructor`,
  `destructor` and `mode` have their GCC meaning; hints such as `format`
  and `nonnull` are accepted and ignored; an unknown attribute is a
  warning;
- builtins such as `__builtin_expect`, `__builtin_unreachable`,
  `__builtin_clz` and friends, `__builtin_add_overflow` and friends,
  `__builtin_constant_p`, `__builtin_offsetof`, `__builtin_va_*`;
- a few C11 constraint violations become warnings, as in GCC and Clang
  (comparing `void *` with a function pointer, pointer conversions that
  differ only in signedness or drop a qualifier).

The full list, with the exact rules, is in
[LANGUAGE.md](LANGUAGE.md#gnu-extensions).

**Trigraphs** (`??=` for `#`, `??/` for `\`, and the other seven, C11
5.2.1.1) are replaced under `-std=c11`. Under `-std=gnu11` they are left
as written, as GCC does, unless you also pass `-trigraphs`.

**`__DATE__` and `__TIME__`** give the time of compilation in UTC. For
reproducible builds, set `SOURCE_DATE_EPOCH` to a number of seconds since
1970-01-01 00:00:00 UTC; hcc then uses that time instead. A value that is
not a plain decimal number (at most 253402300799) is an error.

## 6. Targets

By default, hcc builds for the kind of computer it's running on. `-target` chooses another. Building a program for that target needs its C library. hcc's own native back-end supports only x86-64 Linux.

| Target | `-target` | Notes |
| --- | --- | --- |
| Linux x86-64 | `x86_64-linux-gnu` | System V AMD64 ABI, glibc headers |
| Linux arm64 | `aarch64-linux-gnu` | AAPCS64, glibc headers; from x86-64, the Debian/Ubuntu cross headers |
| macOS arm64 | `arm64-apple-macos` (or `arm64-apple-macos14`) | Apple's arm64 ABI; minimum macOS 11 unless a version is given; headers from the SDK (`xcrun`, `$SDKROOT` or `-isysroot`) |
| macOS x86-64 | `x86_64-apple-macos` (or `x86_64-apple-macos13`) | minimum macOS 10.15 |
| Windows x64, MinGW-w64 | `x86_64-w64-windows-gnu` | Win64 ABI, MinGW-w64 headers (`/usr/x86_64-w64-mingw32` or `-isysroot`) |
| Windows x64, MSVC | `x86_64-pc-windows-msvc` | Win64 ABI, MSVC and Windows SDK headers from `INCLUDE` (a Visual Studio developer prompt) or `-isysroot` |

Type sizes in bytes, as hcc lays them out for each target (`char` is 1 and
`long long`, pointers and `size_t` are 8 everywhere):

| Target | `long` | `long double` | `wchar_t` | plain `char` |
| --- | --- | --- | --- | --- |
| `x86_64-linux-gnu` | 8 | 16 (x87 80-bit) | 4 | signed |
| `aarch64-linux-gnu` | 8 | 16 (128-bit IEEE) | 4 | unsigned |
| `arm64-apple-macos` | 8 | 8 (same as `double`) | 4 | signed |
| `x86_64-apple-macos` | 8 | 16 (x87 80-bit) | 4 | signed |
| `x86_64-w64-windows-gnu` | 4 | 16 (x87 80-bit) | 2 | signed |
| `x86_64-pc-windows-msvc` | 4 | 8 (same as `double`) | 2 | signed |

So `long` is 4 bytes on the Windows targets and 8 elsewhere; use
`long long` or `<stdint.h>` types for a 64-bit integer everywhere.

Other spellings of the same triples are accepted (`x86_64-pc-linux-gnu`,
`aarch64-apple-darwin`, `x86_64-w64-mingw32`, ...). On Windows, run hcc
from a "x64 Native Tools Command Prompt for VS" (or after `vcvars64.bat`)
so the MSVC headers and linker are found. A Mac-specific walkthrough is in
[USER_GUIDE_MACOS.md](USER_GUIDE_MACOS.md).

## 7. Threads

C11 `<threads.h>` (`thrd_create`, `mtx_lock`, `cnd_wait`, `tss_get`,
`call_once`, ...) works on every target:

- On Linux with glibc 2.28 or later, the C library provides it. Link with
  `-pthread`.
- On macOS, on Windows, and on a Linux whose C library has no
  `<threads.h>`, hcc's own header declares it and `lib/threads.c` (a small
  runtime over POSIX threads or the Win32 thread API) implements it. Compile
  `lib/threads.c` with hcc and link it with the program.

hcc does this automatically when it compiles and links the program in one command. If you compile files separately, add `-pthread` when linking on Linux and macOS. Where `lib/threads.c` is needed, compile and link it too:

```sh
hcc -c prog.c
hcc -c /path/to/hcc/lib/threads.c -o threads.o   # only where needed
hcc prog.o threads.o -pthread -o prog            # leave out -pthread on Windows
```

`<stdatomic.h>` and `_Atomic` need nothing extra.

## 8. Diagnostics and exit status

hcc reports the first error and stops, in the usual form, with the line
and a caret:

```text
prog.c:4:12: error: use of undeclared identifier 'cuont'
    return cuont;
           ^
```

A message in an included header names that header. Warnings do not stop
compilation. Most come from GNU extensions; strict C11 warns only for a
multi-character constant and for a file-scope `int a[];` that is never
given a size (it becomes one element, 6.9.2). On an error the output
file is not created.

| Exit status | Meaning |
| --- | --- |
| 0 | Success |
| 1 | An error in the program (or a file could not be read or written, or the link failed) |
| 2 | A command-line error |
| 3 | An internal compiler error: a bug in hcc, please report it |

## 9. Known limitations

- **Complex numbers.** `_Complex` and `<complex.h>` are not supported
  (C11 makes them optional; hcc defines `__STDC_NO_COMPLEX__`).
- **No debug information.** hcc accepts `-g` but doesn't add debugging information yet.
- **Limited `cc` compatibility.** hcc accepts the common GCC options but not all of them. It accepts warning options such as `-Wall`, though it produces only a few warnings of its own. Older `-std=` settings, such as `c99`, are treated as C11.
- **Inline assembly.** Only `asm` statements with no operands are accepted
  (in GNU mode); `__asm__("name")` sets a symbol's linker name.
- **GNU attributes that change behaviour** are errors rather than ignored:
  `vector_size`, `cleanup`, `alias`, `ifunc`, `naked`, `weakref`. Nested
  functions are not supported.
- **Source files are UTF-8.** Outside comments, literals and identifiers
  (section 5), a non-ASCII character is an error; Clang's treatment of
  Unicode spaces such as U+00A0 as white space is not copied.
- **Label addresses.** `&&a - &&b` is not supported.
- **Inline definitions.** An inline definition of an external function
  that defines a modifiable `static` object, or uses an identifier with
  internal linkage, is not diagnosed (C11 6.7.4p3 requires a diagnostic).
- **Platforms.** The targets in section 6 only. A pointer is 64 bits on all
  of them.
- **hcc's own native back-end** works only on x86-64 Linux and doesn't accept `.ll` files. Use LLVM for other systems.
- **A GNU forward-declared enum completed inside a function body** counts as
  complete for that whole function (a use before the definition in the
  same function is not diagnosed).

## 10. Troubleshooting

| Problem | What to do |
| --- | --- |
| `'stdio.h' file not found` | hcc uses the target's C library headers. Linux: install `libc6-dev` (`build-essential`). macOS: `xcode-select --install`, or pass `-isysroot "$(xcrun --show-sdk-path)"`. Windows: install the Visual Studio C++ tools (MSVC) or MinGW-w64. Cross targets: install that target's headers or pass `-isysroot`. |
| `cannot find libLLVM 18 or newer` (Windows: `cannot find the LLVM library 18 or newer`) | Install the LLVM library for your platform as in [section 1](#from-source), or set `HCC_LLVM` to its path. With a release archive, keep `bin/` and `lib/` side by side. |
| `cannot use the bundled libLLVM` | The archive's library could not be loaded. Unpack the archive again, and on Linux check that the system meets the requirements in section 1. |
| `cannot run 'clang' to link` | Install Clang 18 or newer, or set `HCC_CLANG` to its full path. |
| `cannot run 'cc' to assemble` or `to link` | Install GCC (`sudo apt install build-essential` on Debian or Ubuntu), or set `HCC_CC` to the path of another C compiler. |
| `--backend=hcc supports only the x86_64-linux-gnu target` | Leave out `--backend=hcc` to build with LLVM. |
| `--backend=hcc takes C sources (.c, .i), assembly (.s), objects and libraries` | hcc's own native back-end doesn't accept `.ll` files. Give it the C source, or leave out `--backend=hcc`. |
| Clang rejects the `.ll` file (`ptr` or data layout errors) | Clang is older than 18. Check `clang --version`. |
| `lib/threads.c was not found next to hcc` | Keep the archive's layout (`bin/`, `include/`, `lib/` side by side), or build from a full checkout. |
| A GNU extension is rejected in strict mode | Remove `-std=c11` or another strict setting such as `-std=c99`. |
| Linking fails with missing `thrd_` or `mtx_` functions | Build the program in one command, such as `hcc prog.c`. If you compile files separately, see section 7. |
| `internal compiler error` (exit status 3) | A bug in hcc. Please report it (see [CONTRIBUTING.md](../CONTRIBUTING.md)) with the source, the command line and `hcc --version`. `tools/reduce/reduce.py` in the source tree can shrink the source first. |
| A program behaves differently from a Clang build | Build it with `clang -std=c11` (or `-std=gnu11`) too and compare; if hcc is wrong, that is a bug worth reporting with the smallest program that shows it. |

---

*This user guide was created by the Grok Bot with limited human review.*
