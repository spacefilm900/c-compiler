# Using hcc on a Mac (Apple Silicon and Intel)

This guide covers using hcc on a Mac, with Apple Silicon or Intel. On a Mac, hcc uses LLVM to generate the machine code, and builds programs for the kind of Mac it's running on. hcc's own native back-end isn't available on the Mac yet; support for Apple Silicon is planned next. The general [user guide](USER_GUIDE.md) covers everything that isn't specific to the Mac.

In the commands below, replace `VERSION` with the version you are installing, such as `2.0.0`. Releases up to 1.0.1 don't include the LLVM library, and build programs with Clang instead.

Technical terms are explained in the [user guide's list of terms](USER_GUIDE.md#terms-used-in-this-guide).

## 1. Install the tools

1. **Xcode Command Line Tools.** These are Apple's free developer tools: a linker, a compiler and the macOS SDK, which holds the C library's header files. Everyone needs them. In Terminal, run:

   ```sh
   xcode-select --install
   ```

   To check they're installed, run `xcrun --sdk macosx --show-sdk-path`. It should print a folder path ending in `MacOSX.sdk`.

2. **On Apple Silicon, the release download** is the quickest way to start. It holds a ready-built hcc and the LLVM library, so you don't need Rust or Homebrew. In the folder holding the download and `SHA256SUMS`, run:

   ```sh
   V=VERSION
   grep "  hcc-$V-macos-arm64.tar.gz$" SHA256SUMS | shasum -a 256 -c - && \
   tar -xzf hcc-$V-macos-arm64.tar.gz && \
   cd hcc-$V-macos-arm64 && \
   bin/hcc --version
   ```

   macOS marks files downloaded with a web browser as "quarantined", and may refuse to run them. If it refuses to run `hcc`, run `xattr -dr com.apple.quarantine .` in that folder. Then skip to section 3, "Hello, world".

3. **To build from source, Rust.** Install it from <https://rustup.rs>. Then open a new Terminal window and check it works by running `cargo --version`.

4. **To build from source, the LLVM library.** Apple's tools don't include one that hcc can use.

   On Apple Silicon, install it with Homebrew (<https://brew.sh>):

   ```sh
   brew install llvm
   ```

   On an Intel Mac, get it from conda-forge instead, and tell hcc where it is:

   ```sh
   mkdir -p "$HOME/hcc-tools"
   curl -Ls https://micro.mamba.pm/api/micromamba/osx-64/latest | tar -xj -C "$HOME/hcc-tools" bin/micromamba
   "$HOME/hcc-tools/bin/micromamba" create -y -p "$HOME/hcc-llvm" -c conda-forge libllvm20
   export HCC_LLVM="$HOME/hcc-llvm/lib/libLLVM-20.dylib"
   ```

   To keep the Intel setting for future Terminal windows, add the last line (starting `export`) to the file `~/.zshrc`. The [user guide](USER_GUIDE.md#from-source) explains the other settings that control which LLVM library hcc uses.

## 2. Build hcc

Skip this step if you use the release archive.

```sh
git clone https://github.com/spacefilm900/c-compiler.git
cd c-compiler
make            # or: cargo build --release && mkdir -p build && cp target/release/hcc build/
```

The result is `build/hcc`.

## 3. Hello, world

Save this as `hello.c`:

```c
#include <stdio.h>

int main(void) {
    printf("Hello from the clean-room compiler on %s\n", "macOS");
    return 0;
}
```

Then build and run it. If you're using the release download, type `bin/hcc` instead of `build/hcc`:

```sh
build/hcc hello.c -o hello            # compile and link in one step
./hello
```

Or build it in two steps, keeping the LLVM IR file in between:

```sh
build/hcc --dump-ir hello.c -o hello.ll  # C to LLVM IR (target: arm64-apple-macos)
clang hello.ll -o hello               # IR to a Mac program
./hello
```

Either way, `./hello` prints `Hello from the clean-room compiler on macOS`.

In the two-step version, Apple's Clang may print a warning starting "overriding the module target triple". It's harmless. It means the `.ll` file is set for an older version of macOS than the one Clang is building for. To make them match, add a `-target` option to the first command that names your kind of Mac and your macOS version: `-target arm64-apple-macos26` on an Apple Silicon Mac, or `-target x86_64-apple-macos26` on an Intel Mac, changing 26 to your version of macOS.

hcc finds the macOS SDK itself, using `xcrun`. To choose it yourself, add `-isysroot "$(xcrun --sdk macosx --show-sdk-path)"`, or set `SDKROOT`. To build a program that needs a newer macOS than version 11, use `-target`, for example `-target arm64-apple-macos14`.

When you build `.ll` files by hand, run Clang as plain `clang` or `xcrun clang`. Running it by its full path can fail with `ld: library 'System' not found`, because it then can't find the SDK.

By default, hcc accepts commonly used GNU extensions (see the [language reference](LANGUAGE.md#gnu-extensions)).

## 4. What works and what does not

hcc can use the header files in Apple's macOS SDK. The automatic checks on a real Mac test 26 C11 header files and 8 common POSIX ones, such as `unistd.h` and `pthread.h`, one at a time, under both `-std=c11` and `-std=gnu11`. All of them work except `<tgmath.h>` and `<uchar.h>`, explained below. hcc provides its own `<stdatomic.h>` and `<threads.h>`. macOS has no threads library of its own, so when a program uses `<threads.h>`, hcc adds its own (`lib/threads.c`) automatically. To link it by hand, see [user guide section 7](USER_GUIDE.md#7-threads).

- **`<tgmath.h>` and `<complex.h>`** don't work, because hcc doesn't support complex numbers and Apple's `<tgmath.h>` includes `<complex.h>`.
- **`<uchar.h>`** isn't in the macOS SDK, so programs that include it don't build with Apple's Clang either.
- **`_Float16`**, a half-size floating-point type, appears in the SDK's `<math.h>`. hcc accepts it in declarations, but using a `_Float16` value is an error.
- **`long double`** is the same as `double` on Apple Silicon, so the `long double` maths functions are the `double` ones under other names. This is how macOS works, not a bug.
- **Section names.** Linux-style section names, such as `__attribute__((section(".mydata")))`, are errors. On a Mac, a section name needs a segment too, for example `"__DATA,__mydata"`.
- **A linker error saying a name starting with `_` can't be found.** On a Mac, C names get an extra `_` at the start in compiled code, so a function called `area` shows up as `_area`. This error usually means the function isn't defined in any of your files, or a library it comes from wasn't named on the command line. Check both first. If neither explains it, please report it as a bug, with the name.

## 5. Running the tests

```sh
make
cargo test --lib
KNOWN_FAILURES=harness/macos_known_failures.txt python3 harness/run_tests.py
KNOWN_FAILURES=harness/macos_known_failures.txt python3 harness/run_tests.py --backend llvm-library
```

On an Intel Mac, use `harness/macos_x86_64_known_failures.txt` instead. The last command builds the programs with the LLVM library.

`run_tests.py` builds each test program with hcc and with Apple's Clang, runs both, and compares their output. Every test passes on a real Mac except a few listed in `harness/macos_known_failures.txt`, which depend on Linux, for example on a 10-byte `long double` or a Linux-style section name. `cargo test` skips the unit tests that build and run x86-64 Linux programs.

## 6. DOOM

**To play DOOM in a window, follow [DOOM_ON_MAC.md](https://github.com/spacefilm900/c-compiler/blob/main/docs/DOOM_ON_MAC.md)**: one
command, `./tools/mac/play_doom.sh`, checks the tools, builds DOOM with hcc
and SDL2, and starts it with the free Freedoom game data (or your
own WAD).

The headless frame-hash check also runs natively on the Mac:

```sh
sh scripts/fetch_doomgeneric.sh && sh scripts/fetch_freedoom.sh
python3 harness/run_doom.py --opt O0 --opt O2
```

It builds DOOM with hcc and with Apple's Clang, plays every
Freedoom demo to its end with both, and compares a hash of every frame.

## How hcc is tested on the Mac

Changes to hcc's code get a short check on a real Apple Silicon Mac before they are accepted. After each change is accepted, fuller checks run on real Macs, both Apple Silicon and Intel, and again every week. The fuller checks build Lua, SQLite, QuickJS, DOOM, zlib and One True AWK with hcc and with Apple's Clang, and check that they give the same results. The [automatic checks page](CI.md) lists each check.

This guide is checked by these automatic tests on GitHub's Macs, but hasn't yet been followed by hand on a person's own Mac. If a step fails, please report the exact command and message.
