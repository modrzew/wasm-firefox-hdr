# AGENTS.md

Rust library compiled to WebAssembly (`wasm32-unknown-unknown`) with wasm-bindgen, built with wasm-pack for the browser (`--target web`, an ES module plus `.wasm`). It will become an image-processing library with a bytes-in, bytes-out API. Right now it only has a placeholder export, `passthrough`.

## Commands

If `cargo` is not found, run `export PATH="$HOME/.cargo/bin:$PATH"` first.

```sh
cargo install wasm-pack --version 0.15.1 --locked   # one-time setup
wasm-pack build --target web                        # build into pkg/
cargo test                                          # Rust tests (native host target)
node scripts/smoke.mjs                              # load pkg/ in Node and call the export (bun works too)
cargo fmt --check && cargo clippy --all-targets     # formatting and lints
```

The Rust toolchain (1.100.1, the wasm target, rustfmt and clippy) comes from `rust-toolchain.toml`; rustup installs it on first use.

## Layout

```
Cargo.toml           crate manifest: cdylib (the .wasm) + rlib (for native tests); wasm-bindgen pinned exactly
Cargo.lock           committed; pins the full dependency tree
rust-toolchain.toml  pinned Rust version, components and wasm target
src/lib.rs           #[wasm_bindgen] exports and unit tests
scripts/smoke.mjs    loads the built pkg/ from JavaScript and checks the export works
pkg/                 wasm-pack output (gitignored)
target/              cargo output (gitignored)
```

## Conventions

- Exports take `&[u8]` and return `Vec<u8>`; JavaScript sees `Uint8Array` in and out.
- Keep processing logic in plain Rust and put `#[wasm_bindgen]` only on the exported boundary, so `cargo test` can run it natively.
- To upgrade wasm-bindgen, change the exact `=` version in `Cargo.toml`; wasm-pack fetches the matching CLI itself.
- If you rename or add exports, update `scripts/smoke.mjs` and the README example.
