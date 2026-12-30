#!/bin/sh
# Wrapper for unmodified callers (such as tests/adversarial/) that expect
# plain `hcc SRC -o OUT.ll` to emit LLVM IR.
HCC=${HCC_BIN:-$(dirname "$0")/../build/hcc}
for arg in "$@"; do
  case "$arg" in
    --help|-h|--version|--dump-ir|-E|--link|-c|-S|--backend|--backend=*) exec "$HCC" "$@" ;;
  esac
done
exec "$HCC" --dump-ir -std=c11 "$@"
