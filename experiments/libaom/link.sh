#!/usr/bin/env bash
# Link shim.c + an already built libaom.a into dist/<name>/aomenc.{mjs,wasm}.
#
#   link.sh <name> <libaom build variant> <opt> <simd flag or ""> <sjlj: emscripten|wasm> [extra emcc args...]
#
# STACK_SIZE env var overrides the wasm stack size (default 1MB).
# DIST_ROOT env var overrides the output root (default $ROOT/dist).
set -euo pipefail
SCRIPTS=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=${ROOT:-$SCRIPTS/work}
EMSDK_DIR=${EMSDK_DIR:?set EMSDK_DIR to an emsdk checkout with a toolchain installed and activated}
AOM=${AOM:-$ROOT/src/aom}
NAME=$1; LIBVARIANT=$2; OPT=$3; SIMD=$4; SJLJ=$5; shift 5
STACK_SIZE=${STACK_SIZE:-1MB}
BUILD=$ROOT/build/$LIBVARIANT
DIST=${DIST_ROOT:-$ROOT/dist}/$NAME
mkdir -p "$DIST"
# cmake and ninja may live in a Python venv under the work directory (pip install cmake ninja).
export PATH="$ROOT/venv/bin:$PATH"
# shellcheck disable=SC1091
source "$EMSDK_DIR/emsdk_env.sh" >/dev/null 2>&1
set -x
# shellcheck disable=SC2086
emcc $OPT $SIMD -sSUPPORT_LONGJMP=$SJLJ -DNDEBUG \
  -I"$AOM" -I"$BUILD" \
  "$SCRIPTS/shim.c" "$BUILD/libaom.a" \
  -o "$DIST/aomenc.mjs" \
  -sMODULARIZE=1 -sEXPORT_ES6=1 \
  -sENVIRONMENT=web,worker,node \
  -sFILESYSTEM=0 \
  -sALLOW_MEMORY_GROWTH=1 \
  -sSTACK_SIZE="$STACK_SIZE" \
  -sEXPORTED_FUNCTIONS=_malloc,_free,_hdr_aom_encode,_hdr_aom_output,_hdr_aom_output_len,_hdr_aom_free_output,_hdr_aom_error,_hdr_aom_version,_hdr_aom_set_option,_hdr_aom_clear_options,_emscripten_stack_get_base,_emscripten_stack_get_end,_emscripten_stack_get_current \
  -sEXPORTED_RUNTIME_METHODS=HEAPU8,HEAPU16,UTF8ToString,wasmMemory \
  --no-entry \
  "$@"
set +x
ls -l "$DIST"
