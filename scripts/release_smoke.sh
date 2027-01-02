#!/usr/bin/env bash
# Smoke test of an unpacked hcc release archive (release.yml).
#
#   release_smoke.sh PREFIX VERSION THREADS_TEST
#
# Builds programs through the LLVM library bundled in PREFIX/lib/llvm,
# with no LLVM, Clang or Rust on PATH and no HCC_* or library search
# variables. The workflow also removes the runner's own LLVM first.
set -euo pipefail

prefix=$(cd "$1" && pwd -P)
version=$2
threads_test=$3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

unset HCC_LLVM HCC_CLANG HCC_LD HCC_AS HCC_CC LD_LIBRARY_PATH LD_PRELOAD \
    DYLD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH DYLD_INSERT_LIBRARIES

exe=
case "$(uname -s)" in
    Linux) system=linux; tools="ld as" ;;
    Darwin) system=macos; tools="ld as xcrun xcode-select" ;;
    *) system=windows; exe=.exe ;;
esac
hcc="$prefix/bin/hcc$exe"
bundle="$prefix/lib/llvm"

fail() { echo "release smoke test: $*" >&2; exit 1; }

test -s "$prefix/man/hcc.1" || fail "no man/hcc.1"
test -s "$bundle/NOTICE.txt" || fail "no lib/llvm/NOTICE.txt"
test -s "$bundle/licenses/llvm/COPYRIGHT.regex" || fail "no LLVM notices"
test -s "$bundle/licenses/compiler-rt/CREDITS.TXT" || fail "no compiler-rt credits"
find "$bundle/licenses" -name LICENSE.TXT | grep . > /dev/null || fail "no LLVM licence"
find "$bundle/lib/clang" -type f | grep clang_rt > /dev/null || fail "no bundled compiler-rt"

"$hcc" --version
"$hcc" --version | grep "hcc $version" > /dev/null

# A PATH with the platform's own tools only.
if [ "$system" = windows ]; then
    # Git Bash's tools, System32 and the Visual Studio and SDK directories.
    kept=/usr/bin:/bin
    IFS=: read -r -a dirs <<< "$PATH"
    for dir in "${dirs[@]}"; do
        case "$dir" in
            *LLVM* | *llvm* | *Llvm*) ;;
            */System32 | */system32 | *"Microsoft Visual Studio"* | *"Windows Kits"*) kept="$kept:$dir" ;;
        esac
    done
    PATH=$kept
    mkdir "$work/program-files"
    ProgramFiles=$(cygpath -w "$work/program-files")
    export ProgramFiles
    library="$bundle/bin/LLVM-C.dll"
else
    mkdir "$work/bin"
    for tool in $tools; do
        ln -s "$(command -v "$tool")" "$work/bin/$tool"
    done
    library=$(find "$bundle/lib" -maxdepth 1 -name 'libLLVM*')
fi
test -f "$library" || fail "no bundled LLVM library"

# hcc, run with that PATH.
run_hcc() {
    if [ "$system" = windows ]; then
        if command -v clang > /dev/null; then fail "clang is on PATH"; fi
        "$hcc" -std=c11 "$@"
    else
        PATH="$work/bin" "$hcc" -std=c11 "$@"
    fi
}

printf '#include <stdio.h>\nint main(void) { printf("hello from hcc\\n"); return 0; }\n' > "$work/hello.c"
run_hcc --dump-ir "$work/hello.c" -o "$work/hello.ll"
grep -q 'define i32 @main' "$work/hello.ll"

# The library hcc loads is the bundled one.
case "$system" in
    linux)
        LD_DEBUG=libs run_hcc -c "$work/hello.c" -o "$work/hello.o" 2> "$work/trace"
        grep 'calling init' "$work/trace" > "$work/loaded" || true ;;
    macos)
        DYLD_PRINT_LIBRARIES=1 run_hcc -c "$work/hello.c" -o "$work/hello.o" 2> "$work/trace"
        # Keep the loaded paths outside the operating system's own.
        grep ' /' "$work/trace" | grep -Ev ' (/usr/lib|/System)/' > "$work/loaded" || true ;;
    windows)
        run_hcc -c "$work/hello.c" -o "$work/hello.o" ;;
esac
if [ "$system" != windows ]; then
    cat "$work/loaded"
    grep -F "$bundle/lib/" "$work/loaded" | grep libLLVM > /dev/null || fail "the bundled libLLVM was not loaded"
    if grep -E 'libLLVM|libxml2|libzstd|/opt/homebrew|/usr/local' "$work/loaded" | grep -vF "$bundle/lib/"; then
        fail "a library was loaded from outside the bundle"
    fi
fi

# A damaged bundled library is an error, not a reason to look elsewhere.
mv "$library" "$work/saved"
echo damaged > "$library"
if run_hcc -c "$work/hello.c" -o "$work/bad.o" 2> "$work/bad.log"; then
    fail "hcc compiled without the bundled library"
fi
cat "$work/bad.log"
grep -q 'bundled libLLVM' "$work/bad.log" || fail "hcc did not choose the bundled library"
# HCC_LLVM overrides the bundle.
if HCC_LLVM="$work/no-such-llvm" run_hcc -c "$work/hello.c" -o "$work/bad.o" 2> "$work/bad.log"; then
    fail "a missing HCC_LLVM was accepted"
fi
grep -q 'no-such-llvm' "$work/bad.log" || fail "HCC_LLVM was ignored"
mv -f "$work/saved" "$library"

run_hcc -c -O2 "$work/hello.c" -o "$work/hello.o"
run_hcc -S "$work/hello.c" -o "$work/hello.s"
test -s "$work/hello.s"
for how in library default; do
    driver=()
    if [ "$how" = library ]; then driver=(--llvm-driver=library); fi
    run_hcc ${driver[@]+"${driver[@]}"} --link "$work/hello.c" -O2 -o "$work/hello$exe"
    "$work/hello$exe" | tee "$work/out.txt"
    grep -q 'hello from hcc' "$work/out.txt"
done
run_hcc --llvm-driver=library --link "$work/hello.o" -o "$work/hello2$exe"
run_hcc --llvm-driver=library --link "$work/hello.s" -o "$work/hello2$exe"
"$work/hello2$exe" > "$work/out2.txt"
grep -q 'hello from hcc' "$work/out2.txt"

# Arithmetic that can need the compiler runtime, and thread locals.
if [ "$system" = windows ]; then
    quotient='return big * 1000 / 1000;'
else
    quotient='unsigned __int128 n = (unsigned __int128)big * big * big; return (unsigned long long)(n / ((unsigned __int128)big * big));'
fi
cat > "$work/runtime.c" <<SRC
static _Thread_local int tls = 5;
volatile unsigned long long big = 1000000007ULL;
volatile long double third = 3.0L;
static unsigned long long quotient(void) { $quotient }
int main(void) {
  unsigned long long q = quotient();
  long double x = (long double)q / third;
  return q == big && x > 333333335.0L && x < 333333336.0L && tls == 5 ? 0 : 1;
}
SRC
run_hcc --llvm-driver=library --link "$work/runtime.c" -o "$work/runtime$exe"
"$work/runtime$exe"

# The linker is given the bundled compiler-rt (Linux prefers libgcc).
if [ "$system" = macos ]; then
    printf '#!/bin/sh\necho "$@" > "%s/ld.args"\nexec /usr/bin/ld "$@"\n' "$work" > "$work/ld-log"
    chmod +x "$work/ld-log"
    HCC_LD="$work/ld-log" run_hcc --llvm-driver=library --link "$work/runtime.c" -o "$work/runtime2"
    grep -F "$bundle/lib/clang/" "$work/ld.args" > /dev/null || fail "the bundled compiler-rt was not linked"
fi

# The same Windows archive serves MinGW-w64 users, here with MSYS2's GCC
# in its default place and no Visual Studio environment.
if [ "$system" = windows ]; then
    if grep -aqi 'vcruntime140' "$hcc"; then fail "hcc.exe needs the Visual C++ redistributable"; fi
    test -f /c/msys64/mingw64/bin/gcc.exe || fail "no MSYS2 GCC in C:\msys64\mingw64"
    cat > "$work/mingw.c" <<'SRC'
#include <stdio.h>
static _Thread_local int tls = 5;
volatile unsigned long long big = 1000000007ULL;
int main(void) {
  unsigned __int128 n = (unsigned __int128)big * big * big;
  long double x = (long double)(unsigned long long)(n / ((unsigned __int128)big * big)) / 3.0L;
  if (sizeof(long double) != 16 || tls != 5) return 1;
  return x > 333333335.0L && x < 333333336.0L ? puts("mingw ok") < 0 : 1;
}
SRC
    for how in library default; do
        driver=()
        if [ "$how" = library ]; then driver=(--llvm-driver=library); fi
        rm -f "$work/mingw.exe"
        env -u INCLUDE -u LIB -u LIBPATH -u VCToolsInstallDir -u WindowsSdkDir -u UCRTVersion \
            PATH=/usr/bin:/bin:/c/Windows/System32 "$hcc" -std=c11 -target x86_64-w64-windows-gnu \
            ${driver[@]+"${driver[@]}"} --link -O2 "$work/mingw.c" -o "$work/mingw.exe"
        "$work/mingw.exe" | tee "$work/mingw.txt"
        grep -q 'mingw ok' "$work/mingw.txt"
    done
fi

# <threads.h>: the C library's on Linux, lib/threads.c from the
# archive on macOS and Windows.
cp "$threads_test" "$work/threads.c"
run_hcc --llvm-driver=library --link "$work/threads.c" -o "$work/threads$exe"
"$work/threads$exe"
echo "release smoke test passed"
