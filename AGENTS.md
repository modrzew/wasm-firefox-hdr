# AGENTS.md

Rust library compiled to WebAssembly (`wasm32-unknown-unknown`) with wasm-bindgen, built with wasm-pack for the browser (`--target web`, an ES module plus `.wasm`). It converts an HDR photo (a JPEG with a gain map, or an HDR AVIF) into an MP4 holding one 10-bit AV1 frame tagged BT.2020 PQ, so that browsers which play HDR video but do not render HDR images (Firefox) can show it in a `<video>`. The encoder is libaom (C, a git submodule), compiled by `build.rs` into the same module as the Rust code. README.md explains the pipeline, the options and the measurements behind the design.

## Commands

If `cargo` is not found, run `export PATH="$HOME/.cargo/bin:$PATH"` first. Building needs clang with the WebAssembly target and llvm-ar (Debian/Ubuntu `clang` and `llvm`; on a Mac, Homebrew's `llvm`): `build.rs` compiles libaom with clang for every target. Set `CC` to choose a clang; llvm-ar is looked for next to it.

```sh
git submodule update --init                         # one-time setup: libaom's source in third_party/aom
cargo install wasm-pack --version 0.15.1 --locked   # one-time setup
wasm-pack build --target web                        # build into pkg/
cargo test                                          # Rust tests (native host target)
cargo fmt --check && cargo clippy --all-targets     # formatting and lints
node scripts/smoke.mjs                              # load pkg/ in Node and convert the fixture (bun works too)
node scripts/pack.mjs                               # npm pack into target/npm/ and check the tarball (needs pkg/ built)
npm install                                         # one-time: Playwright and sharp for the scripts below
node scripts/browser-check.mjs                      # headless Firefox + Chromium: convert, play, decode back
node scripts/bench.mjs photo.jpg                    # stage times and peak memory in Node
node scripts/serve.mjs                              # serve the demo page at :8000/demo/
cargo run --release --example convert -- in.jpg out.mp4   # native converter (same code as the wasm)
scripts/aom-config.sh                               # regenerate c/aom after moving the submodule (needs cmake, perl)
```

The Rust toolchain (1.100.1, the wasm target, rustfmt and clippy) comes from `rust-toolchain.toml`; rustup installs it on first use. `.cargo/config.toml` turns on wasm SIMD.

## Layout

```
Cargo.toml             crate manifest: cdylib (the .wasm) + rlib (native tests, examples); wasm-bindgen pinned exactly
Cargo.lock             committed; pins the full dependency tree
build.rs               compiles libaom, c/encode.c and c/libc with clang (cc crate) into static libraries
package.json           the npm package (name, version, exports, files: js and pkg) that `npm pack` packs, and the devDependencies of scripts/
src/lib.rs             the only file that touches wasm-bindgen: convert, detect, version; option parsing; JS errors
src/convert.rs         options, the report (Info), and the stages tied together: prepare -> encode -> wrap
src/jpeg.rs            JPEG marker walk (EXIF orientation, ICC, XMP, ISO 21496-1, MPF), decoding via zune-jpeg, orientation
src/gainmap.rs         gain-map metadata: ISO 21496-1 binary and hdrgm XMP; locating the gain map image
src/icc.rs             minimal ICC reader: primaries and tone curves of matrix profiles
src/color.rs           matrices between RGB spaces, PQ, BT.2020 Y'CbCr, quantisation
src/render.rs          the pixel pipeline: linearise, scale, apply gain, to BT.2020 PQ 4:2:0; output size planning
src/encode.rs          libaom wrapper: calls c/encode.c, options, one encoder at a time
src/libc.rs            memory allocation and maths (libm crate) for the C code, handed over as function pointers
src/obu.rs             AV1 OBU splitting, sequence header parsing, MP4 sample preparation
src/mp4.rs             MP4 writer (ftyp/moov/mdat, av01 + av1C + colr [+ clli]) and a small box reader
src/avif.rs            HDR AVIF -> MP4 without re-encoding
src/error.rs           one error type; every kind has a stable code exposed to JS as error.code
examples/convert.rs    native command-line converter; --dump-yuv writes the frame before encoding
tests/convert.rs       end-to-end tests on tests/fixtures/*.jpg against hand-computed values
tests/fixtures/        synthetic gain-map JPEGs made by scripts/make-fixtures.mjs (no third-party content)
c/encode.c             one 10-bit frame in, one AV1 temporal unit out (libaom's API, all-intra mode)
c/libc/                minimal C library the C code is built against on every target: include/ and libc.c
c/aom/                 libaom's build configuration: config/ headers and sources.txt, made by scripts/aom-config.sh
third_party/aom/       git submodule: libaom v3.15.3, unmodified
js/hdr-video.js        the JavaScript API: createConverter (worker-backed), canShowHdrVideo, suggestedOptions
js/worker.js           module worker that loads pkg/ and runs conversions
js/hdr-video.d.ts      hand-written types for the JavaScript API
demo/                  plain demo page: pick a file, convert, <video> beside <img>, timings
scripts/               smoke.mjs, pack.mjs, browser-check.mjs, bench.mjs, serve.mjs, make-fixtures.mjs, fetch-samples.sh, aom-config.sh
experiments/libvpx/    not part of the build: recipe and measurements for VP9 with libvpx (Emscripten), compared with libaom
.github/workflows/     ci.yml: fmt, clippy (native and wasm32), cargo test, wasm build + smoke test + pack check on every push to main;
                       release.yml: run by hand: bump patch/minor/major, tag vX.Y.Z, GitHub release with wasm-firefox-hdr-X.Y.Z.tgz and the bare wasm
pkg/, target/, node_modules/, samples/, experiments/*/work/    generated or downloaded (gitignored)
```

## Conventions

- Bytes in, bytes out: exports take `&[u8]`; JavaScript sees `Uint8Array`. Nothing in the library knows about any particular website.
- Keep processing logic in plain Rust and put `#[wasm_bindgen]` only in `src/lib.rs`, so `cargo test` runs it natively. The only C is libaom, unmodified, and the glue in `c/`. The wasm build and the native build must stay byte-for-byte identical in output; `scripts/browser-check.mjs` checks that.
- The C code is compiled against `c/libc` on every target (`-nostdlibinc`), never the platform's C library, and with `-ffp-contract=off`: that is what keeps native and wasm output identical. Its transcendental maths comes from the `libm` crate through `src/libc.rs`. Rust functions are handed to C as function pointers, not `#[no_mangle]` symbols, which would become exports of the `.wasm`.
- libaom reports internal errors with `longjmp`; there is none in wasm32-unknown-unknown, so `c/libc` aborts instead (a trap in wasm, `internal` to JavaScript). Errors a caller can cause are checked in Rust before calling libaom.
- To upgrade libaom: move `third_party/aom` to the new tag, run `scripts/aom-config.sh`, and build. If libaom now uses a C library function `c/libc` lacks, the compile fails: add it to the header and `c/libc/libc.c` (exact functions), or through `src/libc.rs` (maths). Then check that the default output still matches (`node scripts/browser-check.mjs`), and update the version in README.md and the test in `src/encode.rs`.
- Single-threaded: no rayon, no threads, no SharedArrayBuffer; libaom is built without threads. wasm SIMD is fine.
- Every failure a caller can cause is an `Error` with an `ErrorKind`; a new kind needs its code added to `src/error.rs`, `js/hdr-video.d.ts` and the README table.
- A new or renamed option goes in `convert::Options`, `read_options` in `src/lib.rs`, `js/hdr-video.d.ts`, the README table and the demo page.
- Nobody working here can see HDR. Do not describe how output looks on an HDR display; say what was measured and what needs the owner's eyes.
- The release asset is an npm package, `wasm-firefox-hdr-X.Y.Z.tgz` (no `v`), made by `scripts/pack.mjs` (`npm pack` from the root `package.json`, with `js/` and `pkg/` side by side) and installed straight from its release URL, e.g. `bun add https://github.com/modrzew/wasm-firefox-hdr/releases/download/vX.Y.Z/wasm-firefox-hdr-X.Y.Z.tgz`. It is **not on the npm registry**: `"private": true` stays in `package.json` so nothing is published by accident. Its import paths are `wasm-firefox-hdr` (the API, typed), `/worker`, `/wasm` and `/pkg` (the wasm-bindgen module, typed). The README's "Use from a page" describes them.
- The version is the same in `Cargo.toml`, `Cargo.lock`, `package.json` and `package-lock.json` (twice). `release.yml` bumps all of them in one commit; do not edit them by hand, and `scripts/pack.mjs` fails if they differ.
- A renamed or added file in `js/` or `pkg/` that the package must expose goes in `package.json` `exports`; `scripts/pack.mjs` fails if an export points at a file the tarball lacks. Do not add `"sideEffects": false`: `js/worker.js` is imported only for its side effects, and a bundler would drop it. The licence field is the owner's decision: do not add one.
- Sample photos are other people's: download them with `scripts/fetch-samples.sh` into `samples/`, never commit them. Tests use only the generated fixtures.
- To upgrade wasm-pack, change its version in AGENTS.md, README.md and both workflows, along with the tarball checksum there.
- To upgrade wasm-bindgen, change the exact `=` versions of `wasm-bindgen` and `js-sys` in `Cargo.toml` together; wasm-pack fetches the matching CLI itself.
- Timing numbers from Playwright's Firefox are not representative (it has only the baseline wasm compiler); measure in Node, Chromium or a release Firefox.
- The CI and release workflows check out the submodule and install clang and llvm from apt.
