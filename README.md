# wasm-firefox-hdr

Rust image-processing library compiled to WebAssembly and called from JavaScript in the browser: bytes in, bytes out. This is scaffolding only; the one export, `passthrough`, returns its input unchanged.

## Requirements

- [rustup](https://rustup.rs). The toolchain (Rust 1.100.1 with the `wasm32-unknown-unknown` target) is pinned in `rust-toolchain.toml` and installed automatically on the first `cargo` command.
- wasm-pack 0.15.1: `cargo install wasm-pack --version 0.15.1 --locked`
- Node 22 or Bun, for the smoke check only.

On first build wasm-pack downloads the matching `wasm-bindgen` CLI (0.2.130) and `wasm-opt` into its cache, so it needs network access once.

## Commands

```sh
wasm-pack build --target web   # build the browser module into pkg/
cargo test                     # run the Rust tests (native)
node scripts/smoke.mjs         # load pkg/ from JavaScript and call the export (after building)
```

## Use from a browser

```js
import init, { passthrough } from "./pkg/wasm_firefox_hdr.js";

await init();
const output = passthrough(new Uint8Array([1, 2, 3])); // Uint8Array
```
