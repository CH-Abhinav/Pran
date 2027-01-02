#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${1:-$ROOT/dist/lib}"
RT_C="$ROOT/runtime/pran_rt.c"
CC="${CC:-gcc}"
AR="${AR:-ar}"

mkdir -p "$OUT_DIR"

OS="$(uname -s)"
case "$OS" in
  Darwin)
    SHARED_EXT="dylib"
    SHARED_FLAGS=(-dynamiclib -install_name "@rpath/libpran_rt_gc.dylib")
    SHARED_FLAGS_NOGC=(-dynamiclib -install_name "@rpath/libpran_rt_nogc.dylib")
    LIBS=(-lm -lpthread)
    ;;
  *)
    SHARED_EXT="so"
    SHARED_FLAGS=(-shared -fPIC)
    SHARED_FLAGS_NOGC=(-shared -fPIC)
    LIBS=(-lm -lpthread)
    ;;
esac

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Building Pran runtime libraries into $OUT_DIR ($OS)..."

# 1. Static AOT libraries (zero GC symbols in libpran_rt_nogc.a!)
"$CC" -std=c11 -O3 -fPIC -Wall -Wextra -c "$RT_C" -o "$TMP_DIR/rt_gc.o"
"$AR" rcs "$OUT_DIR/libpran_rt_gc.a" "$TMP_DIR/rt_gc.o"

"$CC" -std=c11 -O3 -fPIC -Wall -Wextra -DPRAN_NO_GC -c "$RT_C" -o "$TMP_DIR/rt_nogc.o"
"$AR" rcs "$OUT_DIR/libpran_rt_nogc.a" "$TMP_DIR/rt_nogc.o"

# 2. Shared JIT libraries (PRAN_JIT_RT exposes no-op GC stubs in nogc mode)
"$CC" -std=c11 -O3 "${SHARED_FLAGS[@]}" -Wall -Wextra -DPRAN_BUILD_SHARED \
  "$RT_C" -o "$OUT_DIR/libpran_rt_gc.$SHARED_EXT" "${LIBS[@]}"

"$CC" -std=c11 -O3 "${SHARED_FLAGS_NOGC[@]}" -Wall -Wextra -DPRAN_NO_GC -DPRAN_JIT_RT -DPRAN_BUILD_SHARED \
  "$RT_C" -o "$OUT_DIR/libpran_rt_nogc.$SHARED_EXT" "${LIBS[@]}"

# Copy public C header alongside libraries
cp "$ROOT/runtime/pran_rt.h" "$OUT_DIR/pran_rt.h"

ls -lh "$OUT_DIR"
