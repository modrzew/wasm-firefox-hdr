#!/usr/bin/env bash
# Build libaom (encoder only, single thread) + shim.c to wasm with Emscripten.
#
#   build.sh <variant>
#
# Variants (see the case statement): o3-nosimd, o3-simd, o2-simd, os-simd,
# o3-simd-wasmsjlj, o3-simd-lto, o3-simd-noqm, os-simd-wasmsjlj ...
# Output: $ROOT/dist/<variant>/aomenc.mjs + aomenc.wasm, logs in $ROOT/logs/.
# The final emcc link is done by link.sh (which can also be run on its own to
# relink an existing libaom.a with different link options).
set -euo pipefail

SCRIPTS=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=${ROOT:-$SCRIPTS/work}
EMSDK_DIR=${EMSDK_DIR:?set EMSDK_DIR to an emsdk checkout with a toolchain installed and activated}
AOM=${AOM:-$ROOT/src/aom}
VARIANT=${1:?usage: build.sh <variant>}

OPT=-O3
SIMD=""
SJLJ=emscripten   # emscripten (JS invoke_ wrappers, the default) | wasm (wasm EH)
LTO=""
EXTRA_CMAKE=()
EXTRA_LINK=()
case "$VARIANT" in
  o3-nosimd)        ;;
  o3-simd)          SIMD=-msimd128 ;;
  o2-simd)          OPT=-O2; SIMD=-msimd128 ;;
  o2-nosimd)        OPT=-O2 ;;
  os-simd)          OPT=-Os; SIMD=-msimd128 ;;
  os-nosimd)        OPT=-Os ;;
  oz-simd)          OPT=-Oz; SIMD=-msimd128 ;;
  o3-simd-wasmsjlj) SIMD=-msimd128; SJLJ=wasm ;;
  o3-nosimd-wasmsjlj) SJLJ=wasm ;;
  os-simd-wasmsjlj) OPT=-Os; SIMD=-msimd128; SJLJ=wasm ;;
  o3-simd-lto)      SIMD=-msimd128; LTO=-flto ;;
  o3-simd-wasmsjlj-lto) SIMD=-msimd128; SJLJ=wasm; LTO=-flto ;;
  o3-simd-noqm)     SIMD=-msimd128; EXTRA_CMAKE+=(-DCONFIG_QUANT_MATRIX=0) ;;
  o3-simd-stackcheck) SIMD=-msimd128; EXTRA_LINK+=(-sSTACK_OVERFLOW_CHECK=2 -sASSERTIONS=1) ;;
  *) echo "unknown variant $VARIANT" >&2; exit 2 ;;
esac

BUILD=$ROOT/build/$VARIANT
DIST=$ROOT/dist/$VARIANT
LOG=$ROOT/logs/build-$VARIANT.log
mkdir -p "$BUILD" "$DIST" "$ROOT/logs"

# cmake and ninja may live in a Python venv under the work directory (pip install cmake ninja).
export PATH="$ROOT/venv/bin:$PATH"
# shellcheck disable=SC1091
source "$EMSDK_DIR/emsdk_env.sh" >/dev/null 2>&1

SJLJ_FLAG="-sSUPPORT_LONGJMP=$SJLJ"
CFLAGS_COMMON="$SIMD $SJLJ_FLAG $LTO"

{
echo "== variant $VARIANT: OPT=$OPT SIMD=$SIMD SJLJ=$SJLJ LTO=$LTO extra_cmake=${EXTRA_CMAKE[*]:-} extra_link=${EXTRA_LINK[*]:-}"
emcc --version | head -1
cmake --version | head -1
git -C "$AOM" describe --tags; git -C "$AOM" rev-parse HEAD

set -x
emcmake cmake -S "$AOM" -B "$BUILD" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_C_FLAGS="$CFLAGS_COMMON" \
  -DCMAKE_CXX_FLAGS="$CFLAGS_COMMON" \
  -DCMAKE_C_FLAGS_RELEASE="$OPT -DNDEBUG" \
  -DCMAKE_CXX_FLAGS_RELEASE="$OPT -DNDEBUG" \
  -DCMAKE_EXPORT_COMPILE_COMMANDS=1 \
  -DBUILD_SHARED_LIBS=0 \
  -DAOM_TARGET_CPU=generic \
  -DCONFIG_AV1_DECODER=0 \
  -DCONFIG_AV1_ENCODER=1 \
  -DCONFIG_AV1_HIGHBITDEPTH=1 \
  -DCONFIG_MULTITHREAD=0 \
  -DCONFIG_RUNTIME_CPU_DETECT=0 \
  -DCONFIG_WEBM_IO=0 \
  -DCONFIG_LIBYUV=0 \
  -DCONFIG_PIC=0 \
  -DCONFIG_INSPECTION=0 \
  -DCONFIG_INTERNAL_STATS=0 \
  -DCONFIG_ACCOUNTING=0 \
  -DCONFIG_TUNE_VMAF=0 \
  -DCONFIG_TUNE_BUTTERAUGLI=0 \
  -DCONFIG_DENOISE=0 \
  -DCONFIG_AV1_TEMPORAL_DENOISING=0 \
  -DENABLE_APPS=0 \
  -DENABLE_DOCS=0 \
  -DENABLE_EXAMPLES=0 \
  -DENABLE_TESTS=0 \
  -DENABLE_TOOLS=0 \
  -DENABLE_CCACHE=0 \
  "${EXTRA_CMAKE[@]}"

cmake --build "$BUILD" --target aom -j "$(nproc)"

set +x
STACK_SIZE=${STACK_SIZE:-1MB} "$SCRIPTS/link.sh" "$VARIANT" "$VARIANT" "$OPT" "$SIMD" "$SJLJ" $LTO "${EXTRA_LINK[@]}"
} 2>&1 | tee "$LOG" | tail -n 25
