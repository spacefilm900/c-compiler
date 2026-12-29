#!/usr/bin/env bash
# Runs the core harness through the LLVM library that release archives
# bundle (scripts/llvm_bundle.json), on Linux.
#
#   ci-bundled-llvm.sh PLATFORM [LEVEL...]     (default O0 O1 O2)
#
# The oracle is the Clang of the same major release, because LLVM releases
# differ in one __int128 calling detail (docs/LLVM_LIBRARY.md).
set -euo pipefail

platform=$1
shift
levels=("$@")
if [ ${#levels[@]} -eq 0 ]; then levels=(O0 O1 O2); fi

version=$(python3 -c 'import json; print(json.load(open("scripts/llvm_bundle.json"))["llvm_version"])')
major=${version%%.*}
command -v "clang-$major" > /dev/null || scripts/ci-apt-install.sh "clang-$major"
# Both sides link the same compiler runtime. hcc prefers libgcc, while
# some Clang packages default to compiler-rt, and the two differ in whether
# a software binary128 comparison with a NaN raises FE_INVALID.
mkdir -p build
CLANG=$PWD/build/bundled-oracle
printf '#!/bin/sh\nexec clang-%s --rtlib=libgcc -Wno-unused-command-line-argument "$@"\n' "$major" > "$CLANG"
chmod +x "$CLANG"
export CLANG
"$CLANG" --version

stage=$PWD/build/bundled
rm -rf "$stage"
python3 scripts/bundle_llvm.py "$platform" "$stage"
HCC_LLVM=$(find "$stage/lib/llvm/lib" -maxdepth 1 -name 'libLLVM*')
export HCC_LLVM
test -f "$HCC_LLVM"
echo "LLVM library: $HCC_LLVM ($version)"

rc=0
for level in "${levels[@]}"; do
    log=build/bundled-$level.log
    status=0
    python3 harness/run_tests.py --backend llvm-library --opt "$level" > "$log" 2>&1 || status=$?
    grep -Ev '^PASS ' "$log" || true
    echo "bundled LLVM $version -$level: exit $status"
    if [ "$status" != 0 ]; then rc=1; fi
done
exit "$rc"
