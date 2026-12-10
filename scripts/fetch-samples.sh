#!/bin/sh
# Downloads real gain-map JPEGs for manual testing into samples/ (which git ignores).
# They are other people's pictures and are not part of this repository:
#   benz.jpg      Greg Benz's HDR test chart: reads "SDR" or "HDR" depending on how it is shown.
#                 Adobe-made: ISO 21496-1 and hdrgm XMP metadata, Display P3, colour gain map.
#   gain-map.jpg  From sharp's test fixtures: 3840x2160, hdrgm XMP only, sRGB, a grey gain map
#                 at a quarter of the size.
set -eu
cd "$(dirname "$0")/.."
mkdir -p samples
fetch() {
	if [ -s "samples/$1" ]; then
		echo "samples/$1 already there"
	else
		curl -fL --retry 2 -o "samples/$1" "$2"
		echo "samples/$1 downloaded"
	fi
}
fetch benz.jpg https://github.com/user-attachments/assets/f1de7d1e-a512-4dd1-a4a3-25f79d28f8ed
fetch gain-map.jpg https://raw.githubusercontent.com/lovell/sharp/main/test/fixtures/gain-map.jpg
