#!/usr/bin/env bash
# Chooses how much of step21-macos.yml or step21-windows.yml to run.
#
#   ci-library-mode.sh EVENT BASE
#
# Prints "skip" for a documentation-only change, "full" after a merge into
# own-backend, for a manual start and for a pull request that changes the
# LLVM library path, its tests, its harnesses or these workflows, and
# "quick" for any other pull request.
set -euo pipefail

event=$1
base=${2:-}

if [ "$event" = workflow_dispatch ] || [ -z "$base" ] || [ "$base" = 0000000000000000000000000000000000000000 ]; then
    echo full
    exit 0
fi

changed=$(git diff --no-renames --name-only "$base" HEAD)
mode=skip
while IFS= read -r file; do
    case "$file" in
        '' | LICENSE | docs/* | *.md) continue ;;
    esac
    if [ "$event" = push ]; then
        echo full
        exit 0
    fi
    mode=quick
    case "$file" in
        src/llvm_lib.rs | src/link*.rs | tests/llvm_library*.rs | \
        harness/llvm_library.py | harness/windows_library.py | harness/run_tests.py | harness/run_cross.py | \
        harness/run_lua.py | harness/run_sqlite.py | harness/run_quickjs.py | harness/run_doom.py | \
        harness/run_zlib.py | harness/run_onetrueawk.py | \
        harness/doom/* | harness/lua/* | harness/sqlite/* | harness/msvc_layout/* | \
        harness/onetrueawk_windows/* | harness/macos/* | harness/macos_x86_64/* | \
        harness/macos*known_failures.txt | harness/cross_known_failures.txt | \
        scripts/ci-windows-library.sh | scripts/ci-library-mode.sh | \
        scripts/bundle_llvm.py | scripts/llvm_bundle.json | \
        .github/workflows/step21-*.yml)
            echo full
            exit 0
            ;;
    esac
done <<< "$changed"
echo "$mode"
