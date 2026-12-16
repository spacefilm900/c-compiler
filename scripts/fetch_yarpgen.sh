#!/bin/sh
# Fetch and build YARPGen (Intel's random C/C++ program generator,
# Apache License 2.0) at a pinned commit. The tree is not vendored: it is
# fetched into tests/external/yarpgen, built with CMake, and used only as a
# black-box program generator (tools/yarpgen_campaign.py).
#
# Needs git, CMake 3.13 or newer (for -S and -B) and a C++17 compiler. CXX selects the
# compiler; when it is unset, c++, g++ and clang++ are tried in that order.
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
PIN=95bbeab657f1dbcbc37d3b55c6f06455aed02b54
URL=https://github.com/intel/yarpgen.git
DEST="$ROOT/tests/external/yarpgen"

case "$DEST" in
    */tests/external/yarpgen) ;;
    *)
        echo "refusing to use unexpected destination: $DEST" >&2
        exit 1
        ;;
esac

if [ -f "$DEST/.pin" ] \
    && [ "$(cat "$DEST/.pin")" = "$PIN" ] \
    && [ -x "$DEST/bin/yarpgen" ]; then
    echo "yarpgen already at $PIN"
    exit 0
fi

if [ -z "${CXX:-}" ]; then
    for c in c++ g++ clang++; do
        if command -v "$c" >/dev/null 2>&1; then
            CXX=$c
            break
        fi
    done
fi
if [ -z "${CXX:-}" ]; then
    echo "no C++ compiler found; set CXX" >&2
    exit 1
fi
export CXX

rm -rf "$DEST"
mkdir -p "$DEST/src"
git -C "$DEST/src" init -q
git -C "$DEST/src" remote add origin "$URL"
GIT_TERMINAL_PROMPT=0 git -C "$DEST/src" fetch -q --depth 1 origin "$PIN"
git -C "$DEST/src" checkout -q --detach FETCH_HEAD

jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)
cmake -S "$DEST/src" -B "$DEST/cmake-build" -DCMAKE_BUILD_TYPE=Release
cmake --build "$DEST/cmake-build" -j "$jobs"
mkdir -p "$DEST/bin"
cp "$DEST/cmake-build/yarpgen" "$DEST/bin/yarpgen"

printf '%s\n' "$PIN" > "$DEST/.pin"
echo "fetched and built yarpgen $PIN"
