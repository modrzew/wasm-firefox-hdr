# wasm-firefox-hdr

An HDR photo goes in, a one-frame HDR video comes out, entirely in the browser.

Firefox does not render HDR images, but it does render HDR video. This library turns a JPEG with an HDR gain map into an MP4 holding a single 10-bit AV1 frame tagged BT.2020 PQ, which a page can show in a `<video>` element where it would have shown the photo. It is a Rust library compiled to WebAssembly: bytes in, bytes out, callable from a Web Worker, with no server and no cross-origin isolation needed.

- **Input:** a JPEG with a gain map: ISO 21496-1 metadata, or the Ultra HDR / Adobe form with `hdrgm` XMP. Lightroom, Camera Raw, Pixel phones and recent iPhone exports write these. Also an AVIF that is already HDR (PQ or HLG), which is re-wrapped without re-encoding.
- **Output:** an MP4 with one AV1 frame: 10-bit 4:2:0, BT.2020 primaries, PQ transfer, BT.2020 non-constant-luminance matrix, limited range, even dimensions, upright pixels.

## Status

The conversion works and its numbers are checked: against Google's libultrahdr, against values worked out by hand, and by decoding the result with an independent AV1 decoder. The file plays in a `<video>` in Firefox and Chromium.

Two things have not been checked, because the machine this was built on has no HDR display and no release build of Firefox:

1. **How the video looks on an HDR display.** Nobody has seen it. In particular, which luminance SDR white should sit at, and how shadows should be linearised, differ by platform; see [Matching the platform](#matching-the-platform). The demo page is made for checking this.
2. **How long a conversion takes in release Firefox.** The times below are from V8 (Node and Chromium). The only Firefox available was Playwright's build, which lacks the optimising WebAssembly compiler and is about nine times slower, so it says nothing about the real thing. The demo page shows the time for every conversion.

## Try it

```sh
cargo install wasm-pack --version 0.15.1 --locked   # once
wasm-pack build --target web                        # builds pkg/
node scripts/serve.mjs                              # http://<this machine>:8000/demo/
```

Open the address it prints in Firefox on a machine with an HDR display, pick a gain-map JPEG, and compare the video with the image beside it. The page lists what to look for. `sh scripts/fetch-samples.sh` downloads two real gain-map JPEGs into `samples/`, which then appear as buttons on the page.

## Use from a page

The library is **not on the npm registry**. Each [GitHub release](https://github.com/modrzew/wasm-firefox-hdr/releases) has a package, `wasm-firefox-hdr-X.Y.Z.tgz` (no `v` in the file name), which a package manager installs straight from its URL:

```sh
bun add https://github.com/modrzew/wasm-firefox-hdr/releases/download/vX.Y.Z/wasm-firefox-hdr-X.Y.Z.tgz
# npm install, pnpm add and yarn add take the same URL
```

Put the version from the releases page in place of `X.Y.Z`. The lock file records the tarball's checksum, and a new version is a new URL. The package has four import paths:

| Import | What it is |
|---|---|
| `wasm-firefox-hdr` | The API below (`createConverter`, `canShowHdrVideo`, `suggestedOptions`), with types. |
| `wasm-firefox-hdr/worker` | `js/worker.js`, the module worker that `createConverter` starts. |
| `wasm-firefox-hdr/wasm` | The `.wasm` file. |
| `wasm-firefox-hdr/pkg` | The wasm-bindgen module itself, to call without the worker (see below), with types. |

`createConverter()` starts the worker from `new URL("./worker.js", import.meta.url)`, and the wasm-bindgen module fetches the `.wasm` the same way, so where the files are served as they are in the package, nothing needs configuring. A build tool that does not follow such URLs needs the worker and the `.wasm` reachable by URL: resolve them with the second and third import paths (or copy them out of `node_modules`) and pass them as `createConverter({ workerUrl, wasmUrl })`. `worker.js` imports `../pkg/wasm_firefox_hdr.js`, so keep `js/` and `pkg/` side by side, or bundle the worker.

Without a package manager, download the `.tgz` from the release, unpack it (`tar -xzf`; the files are under `package/`) and copy `js/` and `pkg/` to your site, keeping them side by side. Building from a checkout gives the same two folders.

```js
import { canShowHdrVideo, createConverter, suggestedOptions } from "wasm-firefox-hdr";   // or "./js/hdr-video.js" from a copy

if (canShowHdrVideo()) {                         // (video-dynamic-range: high)
	const converter = createConverter();         // nothing is loaded yet
	const jpeg = await (await fetch(photoUrl)).arrayBuffer();
	try {
		const { mp4, info } = await converter.convert(jpeg, suggestedOptions());
		const video = document.createElement("video");
		video.muted = true;
		video.playsInline = true;
		video.autoplay = true;
		video.loop = true;
		video.disablePictureInPicture = true;
		video.setAttribute("role", "img");
		video.src = URL.createObjectURL(new Blob([mp4], { type: "video/mp4" }));
		img.replaceWith(video);
	} catch (error) {
		// error.code says why: "not-gain-map", "invalid-jpeg", "unsupported", ...
	}
}
```

The worker starts, and the wasm module (340 KB with brotli, 433 KB with gzip) is fetched, on the first call. To load nothing at all until it is needed, import `hdr-video.js` itself dynamically. Conversions are queued one at a time in one worker; for several photos at once, create several converters.

`converter.detect(bytes)` says what a file is from its first 64 KB or so, without converting: `"gain-map-jpeg"`, `"jpeg"`, `"hdr-avif"`, `"avif"` or `"unknown"`.

Without the worker, the wasm-bindgen module can be called directly; it blocks the thread it runs on:

```js
import init, { convert } from "wasm-firefox-hdr/pkg";   // or "./pkg/wasm_firefox_hdr.js" from a copy
await init();
const result = convert(new Uint8Array(jpeg), { sdrWhiteNits: 203 });
const mp4 = result.mp4;                // Uint8Array
const info = JSON.parse(result.info);
result.free();
```

On the page, the video needs care that is outside this library: Firefox takes a video off its HDR path if the element has effects on it (opacity, filters, transforms, rounded corners, blending), and shows only about four HDR videos at once. See Mozilla's [retrospective on HDR video for Windows](https://mozillagfx.wordpress.com/2026/07/14/hdr-video-in-firefox-for-windows-tech-retrospective/) and Bugzilla 2064952 and 1998096.

### Options

| Option | Default | Meaning |
|---|---|---|
| `sdrWhiteNits` | `203` | Luminance that SDR white is placed at, in cd/m². |
| `baseTransfer` | `"profile"` | How the SDR base image becomes linear light: `"profile"` uses its ICC tone curve (sRGB if it has none); `"gamma2.2"` treats it as a pure 2.2 power display would. |
| `maxHeadroom` | none | Cap on the rendition's HDR headroom, in stops above SDR white. Without it the full HDR image is rendered. |
| `maxLongEdge` | `3840` | Scale down so the longer side is at most this many pixels. `0`: no limit. |
| `maxPixels` | `8912896` | Scale down to at most this many pixels (the limit of AV1 level 5.x). `0`: no limit. |
| `quantizer` | `50` | AV1 quantizer index, 1 (best, largest file) to 255. |
| `speed` | `10` | 0 (slowest) to 10 (fastest). 10 is several times faster than 9; see [Encoder](#encoder). |
| `stillPicture` | `false` | Flag the AV1 stream as a still picture, as AVIF encoders do. |
| `contentLightLevel` | `false` | Write a `clli` box with the measured peak and average light level. |
| `durationMs` | `1000` | How long the frame lasts. |

An unknown option name is an error, so a misspelling does not pass silently. For an HDR AVIF only `durationMs` applies.

### Result

`info` reports what was found and done. For a gain-map JPEG: `width`, `height` (of the video), `sourceWidth`, `sourceHeight`, `orientation`, `gainMapWidth`, `gainMapHeight`, `gainMapChannels`, `metadataSource` (`"iso21496-1"` or `"xmp-hdrgm"`), `gainMapHeadroom`, `headroom`, `weight`, `sdrWhiteNits`, `baseColourSpace`, `maxNits`, `meanNits`, `warnings` and `timings` (`decodeMs`, `renderMs`, `encodeMs`, `muxMs`). `js/hdr-video.d.ts` has the types, including the AVIF form.

### Errors

Every error is an `Error` with a `code`:

| Code | Meaning |
|---|---|
| `unknown-format` | Neither a JPEG nor an AVIF. |
| `not-gain-map` | A JPEG without a gain map, or one that announces a gain map that is not in the file. |
| `invalid-jpeg` | Damaged or incomplete JPEG data, including a gain map that is cut short. |
| `invalid-metadata` | Gain-map metadata that cannot be used. |
| `unsupported` | A valid file that uses something not handled: an HDR base image, CMYK, a rotated or cropped AVIF, a picture under 16 pixels. |
| `invalid-avif`, `not-hdr-avif` | A damaged AVIF; an AVIF that is not PQ or HLG, or is a grid of tiles. |
| `too-large` | A side of 8192 pixels or more with the size limits switched off. |
| `invalid-option` | A bad or unknown option. |
| `encode-failed` | The AV1 encoder refused the frame. |
| `internal`, `load-failed`, `terminated` | From the worker wrapper: a crash inside the module (the worker is replaced on the next call), the worker or wasm failing to load, `terminate()` called while busy. |

## How it works

1. **Find the two images.** The file is walked marker by marker. The gain map is located through the Multi-Picture Format directory, or failing that by looking after the end of the primary image. ISO 21496-1 metadata is preferred over XMP when both are present.
2. **Decode both JPEGs in wasm, with no colour management.** A browser's own decoder cannot be used: Firefox's canvas is sRGB, which would clip a Display P3 photo. The EXIF orientation is applied to the pixels of both.
3. **Linearise the base image** with the tone curve from its ICC profile, and take its primaries from the profile too (sRGB, Display P3, BT.2020, Adobe RGB or anything else given as a matrix profile).
4. **Apply the gain map** per ISO 21496-1: `hdr = (base + base_offset) × 2^(G × weight) − alternate_offset`, per channel, with `G` between the map's minimum and maximum according to the map value and gamma. The map is sampled bilinearly, in the log domain, with pixel centres aligned to the base image (as Chrome does; libultrahdr aligns top-left instead).
5. **Convert to BT.2020**, scale so that SDR white lands on `sdrWhiteNits`, encode with PQ, convert to Y'CbCr, quantise to 10-bit limited range, and average chroma over 2×2 blocks.
6. **Encode one AV1 key frame** with rav1e and **write the MP4**: `ftyp`, `moov` (one track, one sample), `mdat`, with `av1C` and an `nclx` `colr` box that repeats what the AV1 sequence header says.

If the picture has to be scaled down, source pixels are area-averaged in linear light before the gain is applied. Otherwise an odd width or height loses its last column or row, since 4:2:0 needs even sizes.

### Which rendition

A gain map describes a range of renditions between the SDR base and the full HDR image, and a viewer picks one for its display. A video is a single rendition, so one is chosen here: the full HDR image (weight 1), and never more than PQ can carry above the chosen SDR white. To get what a gain-map-aware browser would show on a display with less headroom, set `maxHeadroom`: for example 2.3 stops for a display peaking at 1000 cd/m² with SDR white at 203. With the default, anything beyond the display's reach is left to the display's or the system's own tone mapping, as for any HDR10 video.

### Matching the platform

`sdrWhiteNits` and `baseTransfer` exist because the right values appear to depend on the platform, and the evidence is second-hand.

[Bowerbird](https://bowerbird.photos/features.html) shows HDR photos in Firefox by this same video trick, from files made in advance, and serves Firefox on macOS a different file from everyone else. Decoding both and comparing them pixel by pixel in linear light shows exactly two differences, and nothing else (chromaticity is unchanged):

- the macOS file is darker by a factor of 0.4926 = 100/203: **SDR white sits at 100 cd/m² instead of 203**;
- its shadows are darker still, by exactly the ratio between a pure 2.2 power and the piecewise sRGB curve applied to the SDR rendition's values (measured 0.061, 0.130, 0.305, 0.502 against the model's 0.058, 0.134, 0.310, 0.501 at sRGB values 0.02, 0.04, 0.10, 0.50): **the base is linearised with gamma 2.2**.

So `{ sdrWhiteNits: 100, baseTransfer: "gamma2.2" }` reproduces what they do for macOS, and the defaults reproduce their other file. `suggestedOptions()` returns the first on a Mac and the second elsewhere. This is inferred from someone else's output, not seen on a display: the thing to check is that the parts of the photo that are not highlights look the same in the video as in the plain image.

### Still picture or video

Firefox 141 plays the frame either way: as an ordinary one-frame video stream (the default here) or flagged as a still picture with the reduced sequence header, which is what AVIF encoders write and what the AVIF re-wrapping path passes through unchanged. Both were tested with rav1e's and libaom's output.

## Measurements

Node 22 (V8), Intel i5-12400, one thread, a detailed photo with a half-size gain map; `node scripts/bench.mjs`.

| Frame | Total | Decode JPEGs | Gain map and colour | Encode | Peak wasm memory | MP4 |
|---|---:|---:|---:|---:|---:|---:|
| 2000×1332 (2.7 MP) | 1.28 s | 0.02 s | 0.19 s | 1.07 s | 72 MiB | 249 KB |
| 2560×1706 (4.4 MP) | 2.09 s | 0.03 s | 0.29 s | 1.76 s | 111 MiB | 336 KB |
| 3662×2432 (8.9 MP, scaled from 4288×2848) | 3.88 s | 0.09 s | 0.81 s | 2.98 s | 201 MiB | 407 KB |

Chromium 156 on the same machine, in a worker, is a little faster: 1.75 s and 1.15 s for the first two rows. The wasm module is 1109 KB, 433 KB with gzip -9, 340 KB with brotli.

### Encoder

Three encoders were considered, single-threaded because threads in wasm need cross-origin isolation. (libavif, the fourth name that comes up, is a container library around one of these, and this library writes its own MP4.)

| | 4.4 MP encode | Module, brotli | Notes |
|---|---:|---:|---|
| **rav1e 0.8.1**, as used here | 1.76 s | 340 KB (whole library) | Pure Rust, builds with the rest of the crate. |
| rav1e at its own fastest preset | 3.8 s | same | Before the changes below. |
| libaom 3.15.3, built for this | 0.31 s | about 720 KB more | C, needs Emscripten; about 15% smaller output at equal quality. See `experiments/libaom`. |
| SVT-AV1 | not built | | Its encoding pipeline is built on threads; not attempted. |

rav1e has no SIMD code for wasm, and at its fastest preset most of the time went to things that buy nothing at this quality: its default "psychovisual" tuning measures distortion on reconstructed pixels, so every candidate costs an inverse transform (about 30% of the run), and its CDEF filter cost another quarter. Speed 10 in this library turns both off, along with fine directional prediction, and uses 16×16 blocks rather than 32×32. At the same quantizer that is 2.6 times faster and 17% smaller at the same PSNR (`src/encode.rs` has the table). Speeds 0 to 9 are rav1e's presets unchanged.

libaom is about six times faster again. It was left as an experiment because it brings a second toolchain, a second module three times the size of this whole library, and C into the build, to save about 1.5 seconds on a 4.4-megapixel photo that the consumer converts once and caches. If first-view time matters more than that, `experiments/libaom` has a working build and the Rust side has the seam for it.

Firefox's own encoder cannot be used: its WebCodecs `VideoEncoder` takes 8-bit frames only.

## How it was checked

- **`cargo test`** (70 tests): the parsers, the colour maths against published matrices and PQ reference points, end-to-end conversions of two synthetic gain-map JPEGs whose patch values are compared with values worked out from the ISO formulas in the test itself, for every option, and some 1400 truncated or corrupted files, which must be refused or converted but never crash.
- **Against libultrahdr 2.0.2** (Google's reference): the frame before encoding, compared with libultrahdr's linear decode of the same file taken through the same PQ conversion. On an Adobe-made file (Display P3, ISO metadata, full-size colour gain map) luma differs by 0.4 of a 10-bit code value on average and chroma by 0.03. On a file with a quarter-size gain map the averages are 1.0 and 0.4; switching to libultrahdr's top-left gain-map alignment brings luma to 0.6, the rest being its different interpolation and JPEG chroma upsampling.
- **`node scripts/browser-check.mjs`**: converts in headless Firefox and Chromium through the worker, checks the MP4 is byte-for-byte what the native build produces, that `<video>` reaches `loadeddata`, and, in Chromium, that WebCodecs decodes the frame as 10-bit BT.2020 PQ limited range and close to the frame before encoding (52 dB luma PSNR or better on the fixtures and samples at default settings; 48.7 dB on a detailed 4.4-megapixel photo).
- **The AVIF path** was run on HDR AVIFs made by libavif: the re-wrapped files play in Firefox 141 and decode to the identical frame.

## Limitations

- The base image must be SDR. A gain map that goes from an HDR base down to SDR is refused.
- ICC profiles must be matrix profiles with tone curves, which is what cameras and editors embed. Anything else falls back to sRGB with a warning in `info.warnings`.
- Apple's older, proprietary gain-map format (as in iPhone HEIC photos) is not ISO 21496-1 and is not read.
- An AVIF is passed through as it is, so one that is 12-bit, 4:4:4, full range, rotated by a property or tiled either gets a warning or is refused: fixing those would mean re-encoding.
- A crash inside the wasm module (out of memory, say) is reported as `internal` and the worker is replaced; that path has not been provoked in a test.

## Development

```sh
cargo test                                          # Rust tests, native
cargo fmt --check && cargo clippy --all-targets
wasm-pack build --target web                        # builds pkg/
node scripts/smoke.mjs                              # loads pkg/ in Node and converts the fixture
node scripts/pack.mjs                               # npm pack into target/npm/ and check the tarball (what a release attaches)
npm install                                         # Playwright and sharp, for the two below
node scripts/browser-check.mjs                      # headless Firefox and Chromium
node scripts/make-fixtures.mjs                      # regenerates tests/fixtures (only to change them)
node scripts/bench.mjs photo.jpg                    # times and memory in Node
cargo run --release --example convert -- photo.jpg out.mp4   # native converter
```

The Rust toolchain (1.100.1, with the wasm target) is pinned in `rust-toolchain.toml`.

## Licences of what is built in

This repository has no licence file yet. What it links into the wasm module:

- **rav1e** 0.8.1 and its companions **v_frame** and **av1-grain**: BSD 2-Clause, with the Alliance for Open Media Patent License 1.0.
- **zune-jpeg** 0.4.21 and **zune-core**: MIT, Apache-2.0 or Zlib, at your choice.
- **wasm-bindgen** and **js-sys**: MIT or Apache-2.0.
- The remaining 55 crates that rav1e pulls in (arrayvec, itertools, num-traits and so on): MIT, or MIT or Apache-2.0; one is Unlicense or MIT.

Nothing is copyleft. The BSD and MIT licences ask for their notices to be kept with binary distributions. Development tools (Playwright, sharp) and the libaom experiment are not part of what ships. The fixtures in `tests/fixtures` are generated by `scripts/make-fixtures.mjs` and contain no third-party content.
