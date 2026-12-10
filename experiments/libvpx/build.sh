#!/usr/bin/env bash
# Build libvpx (VP9 encoder only, high bit depth, single thread) + shim.c to wasm with Emscripten.
#
#   build.sh <variant>
#
# Variants: o3-simd, o3-nosimd, os-simd, os-simd-rtonly (--enable-realtime-only: drops
# the good/best-quality code paths). Output: $ROOT/dist/<variant>/vpxenc.mjs + vpxenc.wasm.
set -euo pipefail

SCRIPTS=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=${ROOT:-$SCRIPTS/work}
EMSDK_DIR=${EMSDK_DIR:?set EMSDK_DIR to an emsdk checkout with a toolchain installed and activated}
VPX=${VPX:-$ROOT/src/libvpx}
VARIANT=${1:?usage: build.sh <variant>}

OPT=-O3
SIMD=""
EXTRA_CONFIGURE=()
case "$VARIANT" in
  o3-simd)        SIMD=-msimd128 ;;
  o3-nosimd)      ;;
  os-simd)        OPT=-Os; SIMD=-msimd128 ;;
  os-simd-rtonly) OPT=-Os; SIMD=-msimd128; EXTRA_CONFIGURE+=(--enable-realtime-only) ;;
  o3-simd-rtonly) SIMD=-msimd128; EXTRA_CONFIGURE+=(--enable-realtime-only) ;;
  *) echo "unknown variant $VARIANT" >&2; exit 2 ;;
esac

BUILD=$ROOT/build/$VARIANT
DIST=$ROOT/dist/$VARIANT
mkdir -p "$BUILD" "$DIST" "$ROOT/logs"
# shellcheck disable=SC1091
source "$EMSDK_DIR/emsdk_env.sh" >/dev/null 2>&1

{
echo "== variant $VARIANT: OPT=$OPT SIMD=$SIMD extra=${EXTRA_CONFIGURE[*]:-}"
emcc --version | head -1
git -C "$VPX" describe --tags; git -C "$VPX" rev-parse HEAD
set -x
cd "$BUILD"
# --disable-optimizations only stops configure adding its own -O3; the level comes from OPT.
emconfigure "$VPX/configure" \
  --target=generic-gnu \
  --disable-optimizations \
  --extra-cflags="$OPT $SIMD -DNDEBUG" \
  --extra-cxxflags="$OPT $SIMD -DNDEBUG" \
  --disable-vp8 \
  --enable-vp9-encoder --disable-vp9-decoder \
  --enable-vp9-highbitdepth \
  --disable-multithread \
  --disable-runtime-cpu-detect \
  --enable-static --disable-shared \
  --disable-examples --disable-tools --disable-docs --disable-unit-tests \
  --disable-webm-io --disable-libyuv \
  --disable-install-bins --disable-install-docs \
  --disable-debug --disable-gprof --disable-gcov \
  --disable-dependency-tracking \
  "${EXTRA_CONFIGURE[@]}"
emmake make -j "$(nproc)" libvpx.a
set +x
emcc $OPT $SIMD -DNDEBUG \
  -I"$VPX" -I"$BUILD" \
  "$SCRIPTS/shim.c" "$BUILD/libvpx.a" \
  -o "$DIST/vpxenc.mjs" \
  -sMODULARIZE=1 -sEXPORT_ES6=1 \
  -sENVIRONMENT=web,worker,node \
  -sFILESYSTEM=0 \
  -sALLOW_MEMORY_GROWTH=1 \
  -sSTACK_SIZE=1MB \
  -sEXPORTED_FUNCTIONS=_malloc,_free,_hdr_vpx_encode,_hdr_vpx_output,_hdr_vpx_output_len,_hdr_vpx_free_output,_hdr_vpx_error,_hdr_vpx_version,_hdr_vpx_set_ctrl,_hdr_vpx_clear_ctrls,_emscripten_stack_get_base,_emscripten_stack_get_end,_emscripten_stack_get_current \
  -sEXPORTED_RUNTIME_METHODS=HEAPU8,HEAPU16,UTF8ToString,wasmMemory \
  --no-entry
ls -l "$DIST"
} 2>&1 | tee "$ROOT/logs/build-$VARIANT.log" | tail -n 15
