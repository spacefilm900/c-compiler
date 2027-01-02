# hcc user guide

hcc, the Haviland C Compiler, was developed as a test of fully agentic software development. The approach combined a strong specification, readily available test suites and test data, and established software engineering practices: configuration management, automatic checks on every change, code review by AI, and structured testing, including adversarial testing by an independent AI platform. hcc is written in Rust. A Grok Bot wrote the code, its test suites and most of the documentation without human involvement, with human review at process level.

This guide explains how to use hcc. hcc turns C source code into programs. It accepts C11, the 2011 version of the C language. By default it uses LLVM to generate the machine code, and on x86-64 Linux it can use its own native back-end instead. The guide covers installing hcc, building programs, the options, the versions of C it accepts, the platforms it builds for, its known limitations, and what to do when something goes wrong. It describes version 2.0.0. To see which version you have, run `hcc --version`.

- [Terms used in this guide](#terms-used-in-this-guide)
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

## Terms used in this guide

- **Back-end**: the part of a compiler that turns the program into machine code. hcc uses LLVM by default, or its own native back-end.
- **LLVM IR**: a text form of a program that LLVM turns into machine code. hcc writes it to a `.ll` file when you use `--dump-ir`.
- **Translation unit**: one `.c` file together with all the files it pulls in with `#include`. hcc compiles one at a time.
- **Target triple**: the name of the kind of computer and operating system to build for, such as `x86_64-linux-gnu` (x86-64 Linux) or `arm64-apple-macos` (an Apple Silicon Mac).
- **Data layout**: the size of each type, such as `int` or `long`, and how it is placed in memory on a given platform. hcc writes it at the top of each LLVM IR file, so that LLVM uses the same layout.
- **ABI** (application binary interface): a platform's rules for how functions pass values to each other and how data is laid out in memory. Following them lets code built by different compilers work together.
- **LLVM**: a widely used set of open source tools that turn programs into machine code. The Clang compiler is built on it. By default, hcc uses the LLVM library for this step.
- **Header file**: a file of declarations, ending in `.h`, that a C file pulls in with `#include`, such as `stdio.h`.
- **Object file**: one compiled piece of a program, in machine code.
- **Linker**: the program that joins object files and libraries into a finished program.
- **C library**: the standard functions every C program can use, such as `printf`. On most Linux systems it is glibc; a few use musl instead.
- **libstdc++**: a library that comes with GCC. hcc's Linux downloads need it when they use the LLVM library, which depends on it. hcc's own native back-end doesn't use LLVM, so it doesn't need libstdc++.
- **SDK** (software development kit): the header files and libraries for building programs for a system. On a Mac, it comes with Apple's command line tools.
- **Cross-compiling**: building a program on one kind of computer to run on another.
- **Build system**: a tool such as a Makefile, configure, CMake or Meson that runs the compiler on every file of a project.
- **Checksum**: a short code worked out from a file's contents. If your download's checksum matches the one in `SHA256SUMS`, the file arrived intact.
- **Standard error**: where a program writes its messages, kept separate from its normal output. It usually appears in the terminal.
- **UTF-8**: the usual way of storing text, including accented letters and other alphabets.
- **CI** (continuous integration): automatic checks that run on every proposed change.
- **Adversarial testing**: testing designed to find ways to break hcc, using deliberately tricky programs.

## 1. Install

In the commands below, replace `VERSION` with the version you are installing, such as `2.0.0`.

By default, hcc builds programs using the LLVM library, then links them (joins the pieces into one program) with the platform's own linker ([how hcc uses LLVM](LLVM_LIBRARY.md)). A downloaded release includes the LLVM library. If you build hcc from source, you need to install the library yourself. Either way, you need the platform's developer tools, which provide the linker, the C library and its header files. Writing LLVM IR alone (`--dump-ir`) needs nothing else.

Clang 18 or newer is optional. hcc uses it to build programs if the LLVM library can't be used, and some examples in this guide use it to build `.ll` files by hand.

On x86-64 Linux, hcc's own native back-end (`--backend=hcc`) doesn't need LLVM. To build object files and programs, it needs the system's `cc` command, usually GCC, which assembles and links them. Writing assembly code with `-S` needs nothing else.

### From a release archive

Each release has one download (an archive) for each platform except Intel Macs, and a file called `SHA256SUMS`. That file holds a checksum for each archive, a code that lets you check the download arrived complete and unchanged. Each archive holds a ready-built hcc, its header files, its manual page and LLVM 22.1.8, so you don't need Rust, LLVM or Clang.

| Archive | Runs on | You also need |
| --- | --- | --- |
| `hcc-VERSION-linux-x86_64.tar.gz` | 64-bit Intel/AMD Linux with glibc 2.35 or later (Ubuntu 22.04, Debian 12, RHEL 10 or later) | a linker and the C library's development files |
| `hcc-VERSION-linux-arm64.tar.gz` | 64-bit Arm Linux, with the same requirements | the same |
| `hcc-VERSION-macos-arm64.tar.gz` | Macs with Apple Silicon (M1 or later), macOS 11 or later | the Xcode Command Line Tools |
| `hcc-VERSION-windows-x86_64.zip` | 64-bit Windows 10 or later | the Visual Studio C++ build tools, or MinGW-w64 |

There is no archive for Intel Macs; build from source there.

Download the archive and `SHA256SUMS` into one folder, and run the commands for your platform there. On Linux and macOS, the commands stop if the archive's checksum is missing or wrong. The `PATH` setting, which lets you run hcc just by typing `hcc`, lasts only until you close the terminal window.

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

macOS marks files downloaded with a web browser as "quarantined", and may refuse to run them. If it refuses to run `hcc`, remove the mark once, by running this command in the folder where you unpacked the archive: `xattr -dr com.apple.quarantine hcc-$V-macos-arm64`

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

**On every platform**, keep the folders inside the archive as they are. hcc looks for its own header files in `include/`, its threads library in `lib/` and the LLVM library in `lib/llvm/`, all next to its `bin/` folder. The included LLVM files keep their own licences, which are listed in `lib/llvm/NOTICE.txt`. To check that hcc can use the LLVM library, and to see why not if it can't, run `hcc --llvm-driver=library hello.c -o hello` (`hello.exe` on Windows).

Releases up to 1.0.1 don't include the LLVM library, and need Clang 18 or newer instead. Their Linux versions run on any Linux system.

### From source

hcc is written in Rust and uses nothing beyond Rust's own standard library. Install Rust 1.85 or newer (<https://rustup.rs>) and Git, then the tools for your platform below.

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

To keep this setting, add the `export` line to your shell's start-up file (usually `~/.zshrc` on a Mac). While `HCC_LLVM` is set, hcc uses only that LLVM library when building for a Mac, and reports an error if it can't. The exception is when `HCC_CLANG` is also set: then hcc uses Clang to build the program instead. To let hcc look for another LLVM library, run `unset HCC_LLVM`.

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

`make` puts hcc at `build/hcc`, and you can run it from there. To install it somewhere else, make a folder containing `bin/hcc` (a copy of `build/hcc`), with copies of the `include/` and `lib/` folders next to `bin/`.

On Windows, where `make` is usually absent, build with Cargo and run
`target\release\hcc.exe` from the checkout:

```powershell
git clone https://github.com/spacefilm900/c-compiler.git
cd c-compiler
cargo build --release
.\target\release\hcc.exe --version
```

To build hcc on Windows, Rust needs the Visual Studio build tools, even if you then use hcc with MinGW-w64.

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

Or build it in two steps, keeping the LLVM IR file in between:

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

hcc treats each file you give it according to its kind:

- **C files** (`.c`): hcc compiles them.
- **Preprocessed C files** (`.i`) written by `hcc -E`: hcc compiles them too. It can't read `.i` files written by other compilers.
- **Assembly files** (`.s`, and `.S`, which is preprocessed first): hcc has them assembled and adds them to the program.
- **Already-built code**: object files (`.o`, or `.obj` on Windows), libraries (`.a` and `.so`, or `.lib` on Windows) and LLVM IR files (`.ll`). hcc passes these on unchanged and adds them to the program, so you can mix code built by hcc with code built by another compiler.
- **Files in other languages**, such as C++ (`.cpp`) and Objective-C (`.m`), and header files (`.h`): hcc refuses them.

If you give `-o` a name ending in `.ll` or `.bc`, hcc stops and suggests using `--dump-ir` instead.

**Writing LLVM IR.** `hcc --dump-ir FILE.c -o FILE.ll` turns one C file into LLVM IR, which LLVM's own tools (`clang`, `llc` and `opt`) accept. Without `-o`, or with `-o -`, `--dump-ir` and `-E` print to the screen (standard output) instead.

**How hcc builds a program with LLVM.** hcc uses the LLVM library (version 18 or newer) to turn its LLVM IR into machine code, then runs the system's linker to make the program: `ld` on Linux and macOS, and MinGW-w64's `ld` or Microsoft's `link.exe` on Windows ([how hcc uses LLVM](LLVM_LIBRARY.md)). Clang isn't needed. `hcc -c FILE.c` writes an object file (`FILE.o`) and `hcc -S FILE.c` writes assembly code (`FILE.s`); both need the LLVM library. This also works when building for a different platform from the one you're on.

hcc uses Clang instead when the LLVM library is missing, when the library can't build for the platform you chose, or when you use `--llvm-driver=clang`. It runs the Clang named in `HCC_CLANG` if that is set, and otherwise the `clang` command. Clang is only given hcc's LLVM IR, never your C code.

These details apply when hcc uses LLVM; for `--backend=hcc`, see [hcc's own native back-end](#hccs-own-native-back-end).

**Optimisation.** Optimisation makes a program faster or smaller. With LLVM, hcc leaves the optimising to LLVM. Use `-O1`, `-O2` or `-O3` for increasingly fast code, or `-Os` or `-Oz` for smaller code. The default, `-O0`, does no optimisation. If you build an `.ll` file yourself with Clang, give the option to Clang instead. hcc's own native back-end does its own optimising, as [its section](#hccs-own-native-back-end) below explains.

**Preprocessing only.** `hcc -E FILE.c` runs only the preprocessor, which handles lines such as `#include` and `#define`, and prints the result, or writes it to a file with `-o FILE.i`.

### hcc's own native back-end

By default, hcc uses LLVM to generate machine code. On x86-64 Linux, `--backend=hcc` makes hcc generate and optimise the machine code itself, without LLVM or Clang. Lua, QuickJS and One True AWK built this way give the same results as when built with Clang; [how the back-end is tested](BACKEND_TESTING.md) has the details. Support for Apple Silicon Macs is planned next.

```sh
hcc --backend=hcc -O2 hello.c -o hello
hcc --backend=hcc -c hello.c
```

- It takes the same commands as with LLVM, including `-c`, `-S`, `-shared` (build a shared library) and several input files at once.
- `-O0`, the default, does little optimisation. `-O1` and `-O2` do more. `-O3`, `-Os` and `-Oz` currently work like `-O2`.
- It accepts C files, assembly files, object files and libraries, but not LLVM IR (`.ll`) files.
- It uses the system's `cc` command to assemble and link its output. To use a different command, set `HCC_CC`, for example `HCC_CC=gcc`.
- It can't be combined with `--llvm-driver`.
- It doesn't support stack protection (`-fstack-protector`).

## 4. Options

`hcc --help` lists them all, and so does the manual page (read it with `man ./man/hcc.1` from the top folder of the unpacked download or the source code).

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
| `--dump-tokens`, `--dump-ast`, `--dump-sema` | Stop after that stage of compiling and print what hcc has so far, to help track down bugs in hcc (see [Debugging the compiler](DEBUGGING.md)). |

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
| `-trigraphs` | Replace trigraphs, old three-character codes such as `??=` for `#`, under `-std=gnu11` too (`-std=c11` always replaces them). |
| `-fgnu89-inline` | Treat `inline` functions the way older versions of GCC did (the GNU89 rules), which some older code expects. |
| `-fPIC`, `-fpic`, `-fPIE`, `-fpie`, `-pie` | Accepted. hcc always builds code that can be loaded at any memory address, which is what these options ask for. `-fno-PIC`, `-fno-pic`, `-fno-PIE`, `-fno-pie` and `-no-pie` are refused. |
| `-fvisibility=MODE` | Set whether functions and variables can be seen from outside the shared library they are built into. MODE is `default`, `hidden`, `internal` or `protected`. A `visibility` attribute on a function or variable overrides it. No effect on Windows. |
| `-fstack-protector`, `-fstack-protector-strong`, `-fstack-protector-all` | Add checks that stop the program if a function writes past the end of its local arrays. Only works with LLVM, so these are refused with `--backend=hcc`. `-fno-stack-protector` turns the checks off. |
| `-fsigned-char`, `-funsigned-char` | Make plain char signed (it can hold negative numbers) or unsigned (it can't). By default it is unsigned on Arm Linux and signed everywhere else. |
| `-fwrapv`, `-fno-wrapv`, `-fno-strict-aliasing`, `-fstrict-aliasing`, `-fno-strict-overflow`, `-fdiagnostics-color`, `-fno-rtti`, `-fno-exceptions` | Accepted so that existing build scripts work. Each one either asks for what hcc already does or makes no difference. |
| `-w` | Hide hcc's warnings |
| `-Werror` | Treat hcc's warnings as errors. `-Wno-error` undoes this |
| `-Wall`, `-W...` | Common GCC and Clang warning options and any `-Wno-...` option are accepted, but don't change which warnings hcc gives |
| `-g` | Accepted, but adds no debugging information yet. Forms such as `-g3` and `-ggdb` are accepted too |
| `-fno-caret-diagnostics` | Print error and warning messages without the copy of the source line and the `^` mark under the problem. |

**Target and information**

| Option | Meaning |
| --- | --- |
| `-target TRIPLE`, `--target=TRIPLE` | Compile for another target (section 6) |
| `-arch ARCH` | On macOS, the processor to build for, which must be arm64 (Apple Silicon) or x86_64 (Intel). It must name the processor hcc is already building for, which is your Mac's own unless you choose another with `-target`. |
| `-isysroot DIR`, `-isysroot=DIR` | Take the C library headers from `DIR/usr/include` (`DIR/include` for Windows). On macOS this is the SDK, which hcc also uses for linking |
| `-Wa,ARGS` | Pass options, separated by commas, to the assembler. Only works with `-c` on `.s` and `.S` files. On Windows, you also need to set `HCC_AS` to an assembler |
| `-v` | Show hcc's version and settings |
| `-dumpmachine`, `-dumpversion` | Print the target or hcc's version |
| `-print-...` | Print where hcc looks for tools and libraries, for example `-print-search-dirs` |
| `-Wl,--version` | Print the linker's version |
| `--time-phases` | Print how long each stage of compiling took, as JSON (a structured text format), on standard error. Not when linking. With `--backend=hcc`, it also shows the back-end's stages. |
| `--version` | Version, commit, default target and supported targets |
| `-h`, `--help` | Help |

`-O0`, `-O1`, `-O2`, `-O3`, `-Os` and `-Oz` set how much hcc optimises. They work when building a program and with `-c` and `-S`.

These options are for linking:

- `-l NAME` or `-lNAME` adds a library. `-L DIR` or `-LDIR` adds a folder to search for libraries.
- `-Wl,ARGS` passes options straight to the linker.
- `-pthread` links the threads library. It also defines `_REENTRANT` when compiling.
- `-static` puts the libraries inside the program (not available on macOS).
- `-shared` builds a shared library instead of a program.
- `-dynamiclib`, on macOS, is the same as `-shared`.
- `-install_name NAME`, `-compatibility_version VER` and `-current_version VER`, on macOS, set the name and version numbers stored in a shared library.
- `-rdynamic` lets libraries that the program loads while it runs use the program's own functions and variables.

`-c` and `-S` ignore linking options such as `-l`, `-L` and `-Wl,`. Files and options reach the linker in the order you give them.

hcc predefines the usual macros that tell code which version of C and which platform it is being built for: `__STDC__`, `__STDC_VERSION__` (`201112L`), `__STDC_HOSTED__`, and the platform's own, such as `__linux__`, `__APPLE__`, `_WIN32`, `__x86_64__` and `__aarch64__`. The macros that say which optional C11 features are missing are described in section 5.

## 5. Dialects: -std=c11 and -std=gnu11

**`-std=gnu11`** is the default. It's C11 plus the GNU extensions listed below. **`-std=c11`** is strict C11: code that breaks a C11 rule is an error. Even in strict mode, GNU extensions inside system header files are allowed, because those files rely on them. The [C11 test report](C11_CONFORMANCE.md) checks hcc against the C11 standard rule by rule and describes the one known gap.

A **multi-character constant** such as `'ab'` is accepted with a warning. The C standard lets each compiler choose its value. hcc gives the same value as GCC and Clang, so `'ab'` is `0x6162`: each character's byte is added on the right, and only the last four are kept. `L'ab'`, `u'ab'` and `U'ab'` are errors, as in Clang.

C11 makes some features optional. hcc supports all of them except complex numbers: variable-length arrays, atomic variables (`_Atomic` with `<stdatomic.h>`) and threads (`<threads.h>`) all work. So the macros that would say they are missing (`__STDC_NO_VLA__`, `__STDC_NO_ATOMICS__` and `__STDC_NO_THREADS__`) are not defined.

**Names** (identifiers) can contain letters from other alphabets, such as `café`. You can type them directly in UTF-8, as in GCC and Clang, or write them as universal character names, such as `caf\u00e9`; both spellings give the same name. The letters allowed are those listed in the C11 standard (Annex D), and a name can't start with a combining mark, such as an accent on its own. It is an error to write a universal character name for a character from the basic set, such as `\u0041` for `A`, for a control character, or for a code that isn't a real character, such as `\uD800` or anything above `\U0010FFFF`. Object files store these names in UTF-8, as GCC and Clang do, so such functions and variables work with code from those compilers. `hcc -E` always writes these names in UTF-8.

**`-std=gnu11`** adds the GNU extensions that real programs use, such as DOOM, Lua, SQLite, QuickJS, zlib and the Linux and macOS system header files. They work as they do in GCC and Clang, and include:

- extra language features: `typeof` (the type of an expression), statement expressions `({ ... })`, `a ?: b` (use `a` unless it is zero), ranges in `case 1 ... 5:` and in array initialisers `[0 ... 3] = x`, zero-length arrays, labels as values (`&&label` and `goto *p`, used for jump tables), 128-bit integers (`__int128`), enum values too big for `int`, enums used before they are defined, and casting a struct to its own type;
- attributes, written `__attribute__((...))`: `aligned`, `packed`, `noreturn`, `noinline`, `always_inline`, `section`, `weak`, `deprecated`, `constructor`, `destructor` and `mode` work as in GCC; hints such as `format` and `nonnull` are accepted but have no effect; an unknown attribute gives a warning;
- built-in functions such as `__builtin_expect`, `__builtin_unreachable`, `__builtin_clz` and similar, `__builtin_add_overflow` and similar, `__builtin_constant_p`, `__builtin_offsetof` and `__builtin_va_*`;
- a few breaches of C11's rules give only a warning, as in GCC and Clang: comparing a `void *` pointer with a function pointer, and pointer conversions that differ only in whether a type is signed, or that drop a qualifier such as `const`.

The full list, with the exact rules, is in the [language reference](LANGUAGE.md#gnu-extensions).

**Trigraphs** are old three-character codes for characters that some keyboards once lacked, such as `??=` for `#` and `??/` for `\`. There are nine in all. hcc replaces them under `-std=c11`. Under `-std=gnu11` it leaves them as written, as GCC does, unless you also use `-trigraphs`.

**`__DATE__` and `__TIME__`** give the date and time when the code was compiled, in UTC. To make builds repeatable, so that building the same code twice gives identical files, set `SOURCE_DATE_EPOCH` to a time given as a number of seconds since the start of 1970 (UTC). hcc then uses that time instead. The value must be a whole number no larger than 253402300799, the last second of the year 9999.

## 6. Targets

By default, hcc builds for the kind of computer it is running on. To build for another, use `-target` with one of the names below. hcc follows each platform's ABI, so its code works with code from that platform's usual compiler. Building a whole program for another platform also needs that platform's C library and header files. hcc's own native back-end currently supports only x86-64 Linux.

| Platform | `-target` | Notes |
| --- | --- | --- |
| Linux x86-64 | `x86_64-linux-gnu` | uses the glibc header files |
| Linux Arm | `aarch64-linux-gnu` | uses the glibc header files; on an x86-64 computer, install the Debian or Ubuntu cross-compiling headers |
| Mac, Apple Silicon | `arm64-apple-macos` (or, for example, `arm64-apple-macos14`) | programs run on macOS 11 or later unless you add a version; header files come from Apple's SDK, found with `xcrun`, `$SDKROOT` or `-isysroot` |
| Mac, Intel | `x86_64-apple-macos` (or, for example, `x86_64-apple-macos13`) | programs run on macOS 10.15 or later unless you add a version |
| Windows, MinGW-w64 | `x86_64-w64-windows-gnu` | uses the MinGW-w64 header files, in `/usr/x86_64-w64-mingw32` or set with `-isysroot` |
| Windows, MSVC | `x86_64-pc-windows-msvc` | uses the Microsoft Visual C++ and Windows SDK header files. On Windows, hcc finds them itself. You can also name them with the `INCLUDE` setting, which a Visual Studio developer prompt sets, or with `-isysroot`. |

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

hcc also accepts other common spellings of these target names, such as `x86_64-pc-linux-gnu`, `aarch64-apple-darwin` and `x86_64-w64-mingw32`. There is a separate [guide for Macs](USER_GUIDE_MACOS.md).

## 7. Threads

C11's threads library, `<threads.h>`, with functions such as `thrd_create`, `mtx_lock` and `cnd_wait`, works on every platform:

- On Linux with glibc 2.28 or later, the C library provides it.
- On macOS and Windows, and on Linux systems whose C library lacks it, hcc provides it itself: its own header file, plus `lib/threads.c`, a small library built on each system's own threads.

hcc sets all this up automatically when it compiles and links a program in one command. If you compile files separately, add `-pthread` when linking on Linux and macOS. Where `lib/threads.c` is needed, compile it and link it in too:

```sh
hcc -c prog.c
hcc -c /path/to/hcc/lib/threads.c -o threads.o   # only where needed
hcc prog.o threads.o -pthread -o prog            # leave out -pthread on Windows
```

Atomic variables (`<stdatomic.h>` and `_Atomic`) need nothing extra.

## 8. Diagnostics and exit status

When hcc finds an error, it reports the first one and stops. The message gives the file, line and column, and shows the line with a `^` under the problem:

```text
prog.c:4:12: error: use of undeclared identifier 'cuont'
    return cuont;
           ^
```

If the problem is in a header file, the message names that file. Warnings don't stop compiling. Most come from GNU extensions. Under `-std=c11`, hcc warns about a few things that are valid C but may be mistakes. Examples are multi-character constants such as `'ab'`, calls to functions marked as deprecated, and an array declared outside any function as `int a[];` that is never given a size (hcc then gives it one element). With `-Werror`, these warnings become errors and stop the build. When there is an error, hcc doesn't create the output file.

hcc's exit status, the number it returns when it finishes, tells scripts what happened:

| Exit status | Meaning |
| --- | --- |
| 0 | Success |
| 1 | An error in the C code, a file that couldn't be read or written, or a failed link |
| 2 | A mistake in the command, such as an unknown option |
| 3 | An internal error, which is a bug in hcc. Please report it on the [issues page](https://github.com/spacefilm900/c-compiler/issues). |

## 9. Known limitations

- **Complex numbers.** `_Complex` and `<complex.h>` aren't supported. C11 makes them optional, and hcc says so by defining `__STDC_NO_COMPLEX__`.
- **No debug information.** hcc accepts `-g` but doesn't add debugging information yet.
- **Limited `cc` compatibility.** hcc accepts the common GCC options but not all of them. It accepts warning options such as `-Wall`, though it produces only a few warnings of its own. Older `-std=` settings, such as `c99`, are treated as C11.
- **Inline assembly.** hcc accepts only `asm` statements with no operands, meaning assembly code that doesn't use C variables, and only under `-std=gnu11`. `__asm__("name")` after a declaration sets the name the linker sees. Full inline assembly is planned.
- **Some GNU attributes aren't supported.** Attributes that would change how a program behaves are errors rather than being ignored: `vector_size`, `cleanup`, `alias`, `ifunc`, `naked` and `weakref`. Nested functions (functions defined inside other functions) aren't supported either.
- **Source files must be UTF-8.** Outside comments, strings, character constants and names (section 5), a non-ASCII character is an error. Unlike Clang, hcc doesn't treat Unicode spaces, such as the non-breaking space U+00A0, as white space.
- **Label addresses.** Subtracting one label address from another (`&&a - &&b`) isn't supported.
- **Inline functions.** hcc doesn't report two mistakes that C11 says a compiler must report: an `inline` function visible to other files that defines a changeable `static` variable, or that uses a name visible only in its own file. This is the known gap mentioned in section 5.
- **Platforms.** Only the platforms in section 6 are supported. All of them use 64-bit pointers.
- **hcc's own native back-end** works only on x86-64 Linux, and doesn't accept `.ll` files. Use LLVM for other platforms.
- **Enums used before they are defined.** With this GNU extension, if the enum's definition is inside a function, hcc treats the enum as defined for the whole function, so it doesn't report a use that comes before the definition.

## 10. Troubleshooting

| Problem | What to do |
| --- | --- |
| `'stdio.h' file not found` | hcc needs the C library's header files for the platform you are building for. Linux: install `libc6-dev` (part of `build-essential`). macOS: run `xcode-select --install`, or add `-isysroot "$(xcrun --show-sdk-path)"`. Windows: install the Visual Studio C++ tools (MSVC) or MinGW-w64. Building for another platform: install that platform's header files, or name them with `-isysroot`. |
| `cannot find libLLVM 18 or newer` (Windows: `cannot find the LLVM library 18 or newer`) | Install the LLVM library for your platform as in [section 1](#from-source), or set `HCC_LLVM` to its path. With a release archive, keep `bin/` and `lib/` side by side. |
| `cannot use the bundled libLLVM` | The archive's library could not be loaded. Unpack the archive again, and on Linux check that the system meets the requirements in section 1. |
| `cannot run 'clang' to link` | Install Clang 18 or newer, or set `HCC_CLANG` to its full path. |
| `cannot run 'cc' to assemble` or `to link` | Install GCC (`sudo apt install build-essential` on Debian or Ubuntu), or set `HCC_CC` to the path of another C compiler. |
| `--backend=hcc supports only the x86_64-linux-gnu target` | Leave out `--backend=hcc` to build with LLVM. |
| `--backend=hcc takes C sources (.c, .i), assembly (.s), objects and libraries` | hcc's own native back-end doesn't accept `.ll` files. Give it the C source, or leave out `--backend=hcc`. |
| Clang rejects the `.ll` file (`ptr` or data layout errors) | Your Clang is older than version 18, which hcc needs. Check with `clang --version`. |
| `lib/threads.c was not found next to hcc` | Keep the archive's layout (`bin/`, `include/`, `lib/` side by side), or build from a full checkout. |
| A GNU extension is rejected in strict mode | Remove `-std=c11` or another strict setting such as `-std=c99`. |
| Linking fails with missing `thrd_` or `mtx_` functions | Build the program in one command, such as `hcc prog.c`. If you compile files separately, see section 7. |
| `internal compiler error` (exit status 3) | This is a bug in hcc. Please report it on the [issues page](https://github.com/spacefilm900/c-compiler/issues) with the source code, the command you ran and the output of `hcc --version`. To make the example smaller first, you can use `tools/reduce/reduce.py` from hcc's source code. |
| A program behaves differently from a Clang build | Build it with Clang too (`clang -std=gnu11`, or `-std=c11`) and compare. If hcc is wrong, that's a bug worth reporting, with the smallest program that shows it. |

---

*This user guide was written by the Grok Bot. Keith Haviland reviewed and approved its wording.*
