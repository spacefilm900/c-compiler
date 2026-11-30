#!/bin/sh
# CC_UNDER_TEST wrapper for the own back end's milestone M0 gate
# (docs/BACKEND_DESIGN.md, section 13): build/hcc with --roundtrip-ir, so
# every program's IR goes through the reader, verifier and printer before
# Clang builds it. HCC_BIN overrides the compiler.
HCC=${HCC_BIN:-$(dirname "$0")/../build/hcc}
case "$1" in
  --version|-h|--help) exec "$HCC" "$@" ;;
esac
exec "$HCC" --roundtrip-ir "$@"
