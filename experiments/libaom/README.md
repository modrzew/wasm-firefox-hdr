# Experiment: libaom as the encoder

Not part of the library or its build. This is the recipe and the measurements behind the encoder comparison in the main README, kept so the numbers can be reproduced and so the work is not lost if libaom is ever wanted.

libaom is the AOMedia reference AV1 encoder, written in C. Built with Emscripten as an encoder-only, single-threaded WebAssembly module, it encodes the frame this library produces about six times faster than rav1e does, and a little more compactly. It costs a second toolchain, a second and larger wasm module, and C code in the product.

## What is here

| File | What it does |
|---|---|
| `shim.c` | A small C wrapper: one 10-bit 4:2:0 frame in (three planes), one AV1 temporal unit out. All-intra mode, constant quality, tagged BT.2020 / PQ / BT.2020 NCL, limited range. |
| `build.sh` | Configures and builds libaom for wasm (generic C target, no decoder, no threads) in one of several variants, then calls `link.sh`. |
| `link.sh` | Links `shim.c` and `libaom.a` into `aomenc.mjs` and `aomenc.wasm`. |
| `bench.mjs` | Encodes a raw `yuv420p10le` frame in Node and prints times, output size and memory as JSON. |

## Reproducing

```sh
# Emscripten (7.0.4 was used), plus cmake and ninja (for example: pip install cmake ninja)
git clone https://github.com/emscripten-core/emsdk && (cd emsdk && ./emsdk install latest && ./emsdk activate latest)
export EMSDK_DIR=$PWD/emsdk

# libaom v3.15.3 (commit b141d9c4) into the work directory the scripts expect
mkdir -p experiments/libaom/work/src
git clone --branch v3.15.3 --depth 1 https://aomedia.googlesource.com/aom experiments/libaom/work/src/aom

experiments/libaom/build.sh os-simd        # or o3-simd, o3-nosimd, ...: see the script

# A frame to encode: the library's own frame before encoding
cargo run --release --example convert -- photo.jpg /tmp/out.mp4 --dump-yuv /tmp/frame.yuv
node experiments/libaom/bench.mjs --dist experiments/libaom/work/dist/os-simd \
  --input /tmp/frame.yuv --w WIDTH --h HEIGHT --cpu 9 --cq 12 --flags 2 --out /tmp/frame.obu
```

`--flags 2` forces an ordinary video sequence header; without it libaom marks a one-frame stream as a still picture with the reduced header (`--flags 1`: still picture, full header). `--cpu` is libaom's `cpu-used`; 9 is the fastest that all-intra mode accepts (10 is rejected). `--cq` is the quality level, 0 (lossless) to 63.

## Measurements

Node 22 (V8), Intel i5-12400, one thread. The frame is a detailed 2560×1706 photo (4.37 megapixels) rendered by this library to 10-bit PQ; PSNR is of Chromium's decode of the result against that frame.

| Encoder, setting | Encode time | Output | Luma PSNR |
|---|---:|---:|---:|
| libaom `cpu-used` 9, `cq` 8 | 0.35 s | 400 KB | 50.6 dB |
| libaom `cpu-used` 9, `cq` 12 | 0.31 s | 250 KB | 47.5 dB |
| libaom `cpu-used` 9, `cq` 16 | 0.29 s | 174 KB | 45.6 dB |
| libaom `cpu-used` 9, `cq` 20 | 0.27 s | 135 KB | 44.4 dB |
| rav1e, this library's speed 10, quantizer 40 | 1.88 s | 418 KB | 50.1 dB |
| rav1e, this library's speed 10, quantizer 50 (the default) | 1.75 s | 336 KB | 48.7 dB |
| rav1e, this library's speed 10, quantizer 56 | 1.72 s | 292 KB | 47.9 dB |

Slower libaom settings on a different detailed frame of the same size: `cpu-used` 8 about 0.8 to 0.95 s, 7 about 1.6 to 2.0 s, 6 about 2.3 to 2.8 s, each a few percent smaller at the same quality level than the one before.

Module size and memory, by build variant:

| Variant | `.wasm` raw | gzip -9 | brotli 11 | Encode, `cpu-used` 9 |
|---|---:|---:|---:|---:|
| `os-simd` (`-Os -msimd128`) | 2.31 MB | 883 KB | 723 KB | 0.31 to 0.32 s |
| `os-nosimd` | 2.18 MB | 870 KB | 715 KB | 0.34 to 0.36 s |
| `o2-simd` | 3.47 MB | 1063 KB | 836 KB | 0.28 s |
| `o3-simd` | 5.69 MB | 1247 KB | 902 KB | 0.27 to 0.29 s |
| `o3-simd-lto` | 6.00 MB | 1376 KB | 938 KB | 0.25 to 0.26 s |

The JavaScript glue is about 12 KB (3.5 KB compressed). Peak wasm memory is 158 MiB for the 4.37-megapixel frame and 100 MiB for 2000×1332 (136 and 86 MiB if Emscripten is told to grow memory exactly rather than geometrically). That is for the encoder module alone; this library's own module, which would still decode and render the frame, needs about 40 MiB more at that size.

Other findings:

- wasm SIMD gains about 10%: libaom has no wasm-specific code, so this is only what the compiler vectorises by itself.
- libaom reports errors with `setjmp`/`longjmp`. Both of Emscripten's implementations work (`-sSUPPORT_LONGJMP=emscripten`, the default, and `=wasm`); an out-of-memory failure was provoked and came back as an error code with either. Speed and size are the same within noise.
- The deepest stack use seen was 41 KB.
- Output is deterministic from run to run.

## What using it would involve

The Rust side already has the seam: `convert::prepare` returns the frame as three planes, and `convert::wrap` turns any encoder's temporal unit into the MP4 (this was tried with libaom output, in both still-picture and video form: the files play in Firefox 141 and decode back to the PSNR above). What is missing is exporting those two functions through wasm-bindgen, and JavaScript in the worker to carry the planes from one module's memory to the other's.

## Licence

libaom is under the BSD 2-Clause licence with the Alliance for Open Media Patent License 1.0 (`LICENSE` and `PATENTS` in its tree): the same terms as rav1e.
