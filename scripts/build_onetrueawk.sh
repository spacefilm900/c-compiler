#!/bin/sh
# Build One True AWK twice from the pinned tree.
#
# bison produces awkgram.tab.c the way the upstream makefile does
# (YACC = bison -d). maketab is a host program: it is compiled with the
# system cc, not with this compiler, and it writes proctab.c.
#
# Both awk binaries are compiled at -O0. Clang is also given -std=c11.
# -D_DEFAULT_SOURCE exposes POSIX declarations such as srandom, which
# glibc hides when __STRICT_ANSI__ is set. This compiler always defines
# that macro. Clang -std=c11 defines it too, so both builds pass the
# same -D.
#
# Usage: scripts/build_onetrueawk.sh clang|ccomp|clang-O1|clang-O2|own-O0|own-O1|own-O2|library-O0|library-O1|library-O2 DEST
#
# clang-O1 and clang-O2 build the Clang reference at -O1 and -O2. own-O0, own-O1 and own-O2
# compile each awk source with hcc's own native back end
# (`--backend=own -c`) at that level and link the objects with Clang.
# library-O0, library-O1 and library-O2 compile each awk source with hcc
# through the LLVM library (`hcc -c`) at that level and link the objects
# with `hcc --llvm-driver=library --link`.
# DEST is the directory that receives the awk binary.
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: $0 clang|ccomp|clang-O1|clang-O2|own-O0|own-O1|own-O2|library-O0|library-O1|library-O2 DEST" >&2
    exit 2
fi

MODE=$1
DEST=$2
case "$MODE" in
    clang | ccomp | clang-O1 | clang-O2 | own-O0 | own-O1 | own-O2 | library-O0 | library-O1 | library-O2) ;;
    *)
        echo "mode must be clang, ccomp, clang-O1, clang-O2, own-O0, own-O1, own-O2, library-O0, library-O1 or library-O2, not $MODE" >&2
        exit 2
        ;;
esac

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
SRC="$ROOT/tests/external/onetrueawk"
COMPILER=${CC_UNDER_TEST:-$ROOT/build/hcc}
CLANG=${CLANG:-clang}

if [ ! -f "$SRC/awkgram.y" ]; then
    echo "missing $SRC. Run scripts/fetch_onetrueawk.sh first." >&2
    exit 1
fi

if [ ! -f "$SRC/awkgram.tab.c" ] || [ ! -f "$SRC/awkgram.tab.h" ]; then
    (cd "$SRC" && bison -d awkgram.y)
fi
if [ ! -f "$SRC/proctab.c" ]; then
    (cd "$SRC" && cc -g -Wall -pedantic -Wcast-qual maketab.c -o maketab)
    (cd "$SRC" && ./maketab awkgram.tab.h > proctab.c)
fi

mkdir -p "$DEST"
rm -f "$DEST"/*.o "$DEST"/*.ll "$DEST"/awk

sources="awkgram.tab.c b.c main.c parse.c proctab.c tran.c lib.c run.c lex.c"
failed=0
for src in $sources; do
    base=${src%.c}
    case "$MODE" in
    own-O0 | own-O1 | own-O2)
        if ! "$COMPILER" -std=c11 -D_DEFAULT_SOURCE -I "$SRC" --backend=own "-${MODE#own-}" -c             "$SRC/$src" -o "$DEST/$base.o"; then
            echo "compiler failed to compile $src with its own native back end" >&2
            failed=1
        fi
        ;;
    library-O0 | library-O1 | library-O2)
        if ! "$COMPILER" -std=c11 -D_DEFAULT_SOURCE -I "$SRC" "-${MODE#library-}" -c \
            "$SRC/$src" -o "$DEST/$base.o"; then
            echo "compiler failed to compile $src through the LLVM library" >&2
            failed=1
        fi
        ;;
    clang | clang-O1 | clang-O2)
        refopt=-O0
        [ "$MODE" = "clang-O1" ] && refopt=-O1
        [ "$MODE" = "clang-O2" ] && refopt=-O2
        if ! "$CLANG" -std=c11 "$refopt" -D_DEFAULT_SOURCE -I "$SRC" -w -c \
            "$SRC/$src" -o "$DEST/$base.o"; then
            echo "clang failed to compile $src" >&2
            failed=1
        fi
        ;;
    *)
        if ! "$COMPILER" -std=c11 --dump-ir -D_DEFAULT_SOURCE -I "$SRC" "$SRC/$src" -o "$DEST/$base.ll"; then
            echo "compiler failed to compile $src" >&2
            failed=1
            continue
        fi
        if ! "$CLANG" -O0 -w -c "$DEST/$base.ll" -o "$DEST/$base.o"; then
            echo "clang rejected IR for $src" >&2
            failed=1
        fi
        ;;
    esac
done

if [ "$failed" -ne 0 ]; then
    exit 1
fi

objects=""
for src in $sources; do
    base=${src%.c}
    objects="$objects $DEST/$base.o"
done
# shellcheck disable=SC2086
linkopt=-O0
[ "$MODE" = "clang-O1" ] && linkopt=-O1
[ "$MODE" = "clang-O2" ] && linkopt=-O2
case "$MODE" in
library-*)
    # shellcheck disable=SC2086
    "$COMPILER" -std=c11 --llvm-driver=library --link -o "$DEST/awk" $objects -lm
    ;;
*)
    # shellcheck disable=SC2086
    "$CLANG" "$linkopt" -o "$DEST/awk" $objects -lm
    ;;
esac
echo "built $MODE awk at $DEST/awk"
