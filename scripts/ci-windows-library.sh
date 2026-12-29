#!/usr/bin/env bash
# Setup for .github/workflows/step21-windows.yml.
#
#   ci-windows-library.sh prepare [quick|full]
#                                    on Linux: write build/step21-inputs
#   ci-windows-library.sh setup      on Windows: install those inputs and the
#                                    toolchain for TARGET; export the settings
#   ci-windows-library.sh layout     on Windows: compare hcc's layout of unions
#                                    with unsized arrays, in test shapes and
#                                    in real SDK types, with Microsoft's cl
#   ci-windows-library.sh levels NAME CMD...
#                                    run CMD --opt LEVEL for each of $LEVELS,
#                                    failing at the end if any level failed
set -euo pipefail

INPUTS=build/step21-inputs

prepare() {
    mkdir -p "$INPUTS" build/llvm-dist
    # The LLVM-C.dll and compiler-rt that release archives bundle, and LLD
    # from the same pinned download.
    python3 - <<'PY'
import sys
from pathlib import Path
sys.path.insert(0, "scripts")
import bundle_llvm
c = bundle_llvm.load_manifest()["platforms"]["windows-x86_64"]["components"][0]
root = Path("build/llvm-dist")
wanted = {src: root / dst for src, dst in c["files"].items()}
wanted["bin/lld.exe"] = root / "bin" / "lld.exe"
archive = bundle_llvm.fetch(c["url"], c["sha256"], Path("build/llvm-cache"))
bundle_llvm.extract_zst(archive, wanted, prefix=c["prefix"], xz=c["kind"] == "tar.xz")
print(f"LLVM {c['version']} from {c['url']}")
PY
    tar -czf "$INPUTS/llvm.tgz" -C build/llvm-dist .

    if [ "${1:-full}" = quick ]; then
        return 0
    fi
    # The AWK parser needs bison and a host C compiler.
    scripts/fetch_onetrueawk.sh
    (cd tests/external/onetrueawk && bison -d awkgram.y && cc maketab.c -o maketab &&
        ./maketab awkgram.tab.h > proctab.c)
    tar -czf "$INPUTS/awk-generated.tgz" -C tests/external/onetrueawk awkgram.tab.c awkgram.tab.h proctab.c
}

export_env() { echo "$1=$2" >> "$GITHUB_ENV"; }

setup() {
    local dist="$(cygpath -u "$RUNNER_TEMP")/llvm" linker
    mkdir -p "$dist" build/step21
    tar -xzf "$INPUTS/llvm.tgz" -C "$dist"
    cp "$dist/bin/lld.exe" "$dist/bin/lld-link.exe"
    cp "$dist/bin/lld.exe" "$dist/bin/ld.lld.exe"
    export_env HCC_LLVM "$(cygpath -w "$dist/bin/LLVM-C.dll")"
    export_env LLD_DIR "$(cygpath -w "$dist/bin")"
    export_env CLANG "$(cygpath -w "$(command -v clang)")"
    export_env CC_UNDER_TEST "$(cygpath -w "$PWD/build/hcc.exe")"
    export_env JOBS "$NUMBER_OF_PROCESSORS"
    clang --version
    if [ "$HCC_WINDOWS_TARGET" = x86_64-pc-windows-msvc ]; then
        linker="$(cygpath -u "$VCToolsInstallDir")/bin/Hostx64/x64/link.exe"
    else
        /c/msys64/usr/bin/pacman -S --noconfirm --needed mingw-w64-x86_64-gcc
        export_env MINGW_GCC 'C:\msys64\mingw64\bin\gcc.exe'
        export_env MINGW_SYSROOT 'C:\msys64\mingw64'
        /c/msys64/mingw64/bin/gcc --version
        linker=/c/msys64/mingw64/bin/ld.exe
    fi
    test -f "$linker"
    export_env HCC_WINDOWS_LD "$(cygpath -w "$linker")"
}

# Git for Windows has no unzip. This covers what the fetch scripts use.
unzip() {
    python - "$@" <<'PY'
import os, sys, zipfile
args = sys.argv[1:]
flat = "-j" in args
dest = args[args.index("-d") + 1]
del args[args.index("-d"):args.index("-d") + 2]
args = [a for a in args if not a.startswith("-")]
with zipfile.ZipFile(args[0]) as z:
    for name in args[1:] or z.namelist():
        if flat:
            with open(os.path.join(dest, os.path.basename(name)), "wb") as out:
                out.write(z.read(name))
        else:
            z.extract(name, dest)
PY
}

fetch() {
    # shellcheck source=/dev/null
    (source "scripts/fetch_$1.sh")
}

compare_layout() {
    local work=$1 name=$2
    "$work/hcc.exe" > "$work/hcc.raw"
    "$work/cl.exe" > "$work/cl.raw"
    tr -d '\r' < "$work/hcc.raw" > "$work/$name.hcc.txt"
    tr -d '\r' < "$work/cl.raw" > "$work/$name.cl.txt"
    cat "$work/$name.cl.txt"
    diff -u "$work/$name.cl.txt" "$work/$name.hcc.txt"
}

layout() {
    local work=build/step21/layout src name
    mkdir -p "$work/root/include"
    cp harness/msvc_layout/unions.h "$work/root/include/"
    cp harness/msvc_layout/layout.c "$work/"
    # The header must count as a system header, so it goes in a sysroot.
    build/hcc.exe -target "$HCC_WINDOWS_TARGET" -std=gnu11 -isysroot "$work/root" -c "$work/layout.c" \
        -o "$work/layout.obj"
    "$CLANG" "$work/layout.obj" -o "$work/hcc.exe"
    (cd "$work" && MSYS2_ARG_CONV_EXCL='*' cl /nologo /std:c11 /w /I root/include /Fe:cl.exe layout.c)
    compare_layout "$work" layout
    # The real types, read from the installed Windows SDK.
    for src in harness/msvc_layout/sdk_*.c; do
        name=$(basename "$src" .c)
        cp "$src" "$work/"
        build/hcc.exe -target "$HCC_WINDOWS_TARGET" -std=gnu11 -c "$work/$name.c" -o "$work/$name.obj"
        "$CLANG" "$work/$name.obj" -o "$work/hcc.exe"
        (cd "$work" && MSYS2_ARG_CONV_EXCL='*' cl /nologo /std:c11 /w /Fe:cl.exe "$name.c")
        compare_layout "$work" "$name"
    done
    rm -f "$work"/*.obj "$work"/*.exe "$work"/*.raw
}

levels() {
    local name=$1 level rc=0
    shift
    for level in ${LEVELS:-O0 O1 O2}; do
        echo "::group::$name -$level"
        local start=$SECONDS status=0
        "$@" --opt "$level" > "build/step21/$name-$level.log" 2>&1 || status=$?
        if [ "$status" = 0 ]; then
            grep -Ev '^(PASS|KNOWN) ' "build/step21/$name-$level.log" || true
        else
            grep -Ev '^PASS ' "build/step21/$name-$level.log" || true
            rc=1
        fi
        echo "::endgroup::"
        echo "$name -$level: exit $status after $((SECONDS - start))s" | tee -a build/step21/summary.txt
    done
    return "$rc"
}

"$@"
