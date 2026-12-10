# Experiment: libvpx (VP9) as the encoder

Not part of the library or its build. It answers "would VP9 with libvpx be much faster?" with measurements. It was made when the library still used rav1e, to choose between libvpx and libaom. The libaom figures here are from an Emscripten build of libaom made the same way; that experiment, `experiments/libaom`, is in the git history from before libaom became the library's encoder.

In short: libvpx's realtime mode encodes this library's frame in wasm about as fast as libaom does (0.24 s against 0.33 s for 4.4 megapixels). Its output is about 30% larger at equal PSNR, and it needs 2.4 times libaom's memory. The often-quoted ~50 ms is libvpx natively, at 8-bit 1080p with AVX2. That was reproduced here: 50 ms.

## What is here

| File | What it does |
|---|---|
| `shim.c` | One 10-bit 4:2:0 frame in, one VP9 Profile 2 frame out. Constant quality (`cq`), BT.2020 matrix, limited range, no AQ, no alt-ref, single thread. |
| `build.sh` | Builds libvpx (VP9 encoder only, high bit depth, generic C target, no threads) with Emscripten and links the shim into `vpxenc.mjs` + `vpxenc.wasm`. |
| `bench.mjs` | Encodes a raw `yuv420p10le` frame in Node and prints times, output size and memory as JSON. |
| `mp4.mjs` | The library's one-sample MP4 layout with a `vp09` sample entry (`vpcC` + `colr`), for playback tests. |

## Reproducing

```sh
# Emscripten (7.0.4 was used); libvpx's own configure, so no CMake. No nasm/yasm for the generic target.
git clone https://github.com/emscripten-core/emsdk && (cd emsdk && ./emsdk install latest && ./emsdk activate latest)
mkdir -p experiments/libvpx/work/src
git clone --branch v1.17.0 --depth 1 https://chromium.googlesource.com/webm/libvpx experiments/libvpx/work/src/libvpx
EMSDK_DIR=$PWD/emsdk experiments/libvpx/build.sh o3-simd     # or os-simd, o3-nosimd, os-simd-rtonly

cargo run --release --example convert -- photo.jpg /tmp/out.mp4 --dump-yuv /tmp/frame.yuv
node experiments/libvpx/bench.mjs --dist experiments/libvpx/work/dist/o3-simd \
  --input /tmp/frame.yuv --w WIDTH --h HEIGHT --cpu 9 --cq 32 --deadline rt --out /tmp/frame.vp9
```

`--deadline rt` selects libvpx's realtime mode, where `--cpu` (`cpu-used`) 5 to 9 is meaningful. `good` is the default quality mode. The `make` step prints `strip: ... file format not recognized` for every object. It runs the host's `strip` on wasm objects; this is harmless, and the unstripped archive is linked.

## Measurements

Node 22 (V8), Intel i5-12400, one thread, December 2026. The frame is a detailed 2312×1888 photo (4.37 megapixels: wood grain, sawdust, small text) rendered by this library to 10-bit PQ. PSNR is of Chromium 156's WebCodecs decode against that frame. "First call" is the first encode in a fresh module; "warm" is the median of the following runs.

| Encoder, setting | Warm | First call | Output | Luma PSNR | Peak wasm memory |
|---|---:|---:|---:|---:|---:|
| rav1e, this library's speed 10, quantizer 50 (the default) | 1.62 s | 1.66 s | 249 KB | 49.8 dB | 104 MiB, whole library |
| libaom 3.15.3 `cpu-used` 9, `cq` 8 | 0.38 s | 0.45 s | 318 KB | 50.8 dB | 159 MiB, encoder only |
| libaom 3.15.3 `cpu-used` 9, `cq` 12 | 0.33 s | 0.40 s | 203 KB | 48.3 dB | 159 MiB |
| libvpx 1.17.0 realtime speed 9, `cq` 24 | 0.27 s | 0.35 s | 436 KB | 51.5 dB | 382 MiB, encoder only |
| libvpx realtime speed 9, `cq` 30 | 0.24 s | 0.34 s | 315 KB | 49.4 dB | 382 MiB |
| libvpx realtime speed 9, `cq` 32 | 0.24 s | 0.34 s | 279 KB | 48.6 dB | 382 MiB |
| libvpx realtime speed 7, `cq` 32 | 0.49 s | 0.60 s | 283 KB | 48.8 dB | |
| libvpx good quality speed 8, `cq` 32 | 2.73 s | 2.87 s | 224 KB | 48.9 dB | |
| libvpx good quality speed 5, `cq` 20 | 3.22 s | 3.35 s | 437 KB | 52.8 dB | |

Interpolated to rav1e's 49.8 dB, the sizes are: rav1e 249 KB, libaom about 265 KB, libvpx realtime about 335 KB. At 48.6 dB they are libaom about 214 KB and libvpx 279 KB. On another detailed photo, libaom came out about 15% smaller than rav1e; on this one they are about level, so that gap depends on the photo.

libvpx realtime speed 9, `cq` 32, other sizes (wasm, `o3-simd`):

| Frame | Warm | First call | Peak wasm memory | Native, x86 SIMD |
|---|---:|---:|---:|---:|
| 1920×1080 (smooth render) | 0.10 s | 0.17 s | 179 MiB | |
| 2560×1440 (smooth render) | | 0.28 s (`cq` 20) | 318 MiB | 88 ms |
| 2312×1888 (detailed) | 0.24 s | 0.34 s | 382 MiB | 120 ms |
| 2724×2224 (detailed) | | 0.50 s (`cq` 20) | 518 MiB | |
| 3840×2160 (smooth render) | | 0.56 s (`cq` 20) | 691 MiB | 175 ms |
| 1920×1080, **8-bit**, profile 0 (detailed) | | | | **50 ms** |

The native column is `vpxenc` 1.17.0 built for x86-64 with nasm (SSE2 to AVX2), one thread. Its output is byte-identical to the wasm build's.

Module size by build variant:

| Variant | `.wasm` raw | gzip -9 | brotli 11 | Warm encode, 4.37 MP |
|---|---:|---:|---:|---:|
| `o3-simd` (`-O3 -msimd128`) | 1547 KiB | 407 KiB | 301 KiB | 0.24 s |
| `o3-nosimd` | 1149 KiB | | | 0.26 s |
| `os-simd` | 723 KiB | 287 KiB | 232 KiB | 0.29 s |
| `os-simd-rtonly` (`--enable-realtime-only`) | 610 KiB | 232 KiB | 186 KiB | 0.28 s |

The realtime-only build gives byte-identical output in realtime mode.

Other findings:

- **Memory is libvpx's own, not Emscripten's growth policy.** Native `vpxenc` peaks at the same 379 MiB RSS on the 4.37 MP frame. It scales at about 80 bytes per pixel. About 36 of those bytes (wasm32) are one buffer, `cpi->tile_tok`, sized for the worst case of about 3 coefficient tokens per pixel at 12 bytes each (16 natively, with high bit depth). At the library's default cap of 8.9 MP that is about 700 MiB, and a wasm memory never shrinks.
- wasm SIMD gains about 7%. libvpx has no wasm-specific code; its x86 and Arm SIMD is what makes the native build twice as fast.
- **The VP9 bitstream carries the matrix and range but not the primaries or transfer function.** Those must come from the container. Firefox's MP4 parser (mp4parse-rust, commit e9ee67b) takes colour information from an `nclx` `colr` box only, not from `vpcC`. So a VP9 MP4 must carry `colr`, as `mp4.mjs` writes it.
- `vp09` MP4s, with and without `colr`, reach `loadeddata` in Playwright's Firefox 141 and in Chromium 156. **Not checked:** whether Firefox's HDR video path is taken for VP9 Profile 2 on macOS and Windows. That needs an HDR display.
- Output is deterministic from run to run.

## Licence

libvpx is under the BSD 3-Clause licence with the WebM Project's additional patent grant (`LICENSE` and `PATENTS` in its tree).
