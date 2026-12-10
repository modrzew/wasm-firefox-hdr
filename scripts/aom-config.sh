#!/bin/sh
# Regenerates c/aom/ from the libaom source in third_party/aom: the configuration headers
# that libaom's CMake build would generate, and the list of C files it would compile, for the
# configuration this library uses (AV1 encoder only, high bit depth, no threads, plain C with no
# CPU-specific code). build.rs compiles that list with those headers, so a normal build needs
# neither CMake nor Perl. Run this after moving the submodule to another libaom version.
# Needs cmake, perl, node and a C compiler.
set -eu
cd "$(dirname "$0")/.."
test -f third_party/aom/CMakeLists.txt || { echo "third_party/aom is empty: git submodule update --init" >&2; exit 1; }
build=$(mktemp -d)
trap 'rm -rf "$build"' EXIT

cmake -S third_party/aom -B "$build" \
	-DCMAKE_BUILD_TYPE=Release \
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
	-DCONFIG_QUANT_MATRIX=0 \
	-DENABLE_APPS=0 -DENABLE_DOCS=0 -DENABLE_EXAMPLES=0 -DENABLE_TESTS=0 -DENABLE_TOOLS=0 \
	-DENABLE_CCACHE=0 >"$build/log" 2>&1 || { cat "$build/log" >&2; exit 1; }
# aom_version.h is made by a build step, not by configuring.
cmake --build "$build" --target aom_version >"$build/log" 2>&1 || { cat "$build/log" >&2; exit 1; }

# libaom includes these as "config/<name>", so they go in c/aom/config/.
out=c/aom
mkdir -p "$out/config"
for name in aom_config.h aom_config.c aom_dsp_rtcd.h aom_scale_rtcd.h av1_rtcd.h aom_version.h; do
	cp "$build/config/$name" "$out/config/$name"
done
# What CMake detects on this machine is not what the code gets: the C library in c/libc has no
# operating system behind it (no timers, threads, floating-point environment or unistd.h).
sed -i.bak -E 's/^#define (CONFIG_OS_SUPPORT|HAVE_FEXCEPT|HAVE_PTHREAD_H|HAVE_PTHREAD_SETNAME_NP|HAVE_UNISTD_H) 1$/#define \1 0/' \
	"$out"/config/aom_config.h
rm "$out"/config/aom_config.h.bak
# The configuration string starts with the path to the source from the build directory.
sed -i.bak -E 's#"cmake [^ ]+ #"cmake third_party/aom #' "$out"/config/aom_config.c
rm "$out"/config/aom_config.c.bak

# The C files of libaom's library targets, relative to third_party/aom. Left out: C++ (the
# real-time rate control library), CMake's empty placeholder files, and aom_config.c (copied above).
node -e '
const [build, out] = process.argv.slice(1);
const root = require("path").resolve("third_party/aom") + "/";
const files = JSON.parse(require("fs").readFileSync(build + "/compile_commands.json", "utf8"))
	.map((entry) => entry.file)
	.filter((file) => file.endsWith(".c") && file.startsWith(root))
	.map((file) => file.slice(root.length));
require("fs").writeFileSync(out + "/sources.txt", [...new Set(files)].sort().join("\n") + "\n");
console.log(`${files.length} C files`);
' "$build" "$out"
echo "wrote $out from libaom $(git -C third_party/aom describe --tags --always)"
