// Loads the browser build in pkg/ (wasm-pack --target web) from Node and exercises the exports.
// Run after building:  node scripts/smoke.mjs [photo.jpg [out.mp4]]   (bun works too)
// Without arguments it converts the test fixture; with a file it converts that and can save the MP4.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import init, { convert, detect, version } from "../pkg/wasm_firefox_hdr.js";

const wasm = await readFile(new URL("../pkg/wasm_firefox_hdr_bg.wasm", import.meta.url));
// Everything the module imports is wasm-bindgen's glue. A C library function that libaom needs and
// c/libc lacks would show up here as an import from elsewhere.
const foreign = WebAssembly.Module.imports(new WebAssembly.Module(wasm)).filter((i) => i.module !== "./wasm_firefox_hdr_bg.js");
assert.deepEqual(foreign, [], "the module imports something that is not wasm-bindgen glue");
await init({ module_or_path: wasm });
console.log(`wasm-firefox-hdr ${version()}, ${wasm.length} bytes of wasm`);

// Errors carry a code.
assert.equal(detect(new Uint8Array([1, 2, 3])), "unknown");
assert.throws(() => convert(new Uint8Array([1, 2, 3])), (error) => error instanceof Error && error.code === "unknown-format");
assert.throws(() => convert(new Uint8Array([0xff, 0xd8, 0xff, 0xd9]), { nonsense: 1 }), (error) => error.code === "invalid-option");

const fixture = new URL("../tests/fixtures/patches-xmp.jpg", import.meta.url);
const [input = existsSync(fixture) ? fixture : undefined, output] = process.argv.slice(2);
if (!input) {
	console.log("ok (no input file given and no fixture found: conversion not exercised)");
	process.exit(0);
}
const photo = new Uint8Array(await readFile(input));
assert.equal(detect(photo), "gain-map-jpeg");
const started = performance.now();
const result = convert(photo, {});
const elapsed = performance.now() - started;
const mp4 = result.mp4;
const info = JSON.parse(result.info);
result.free();

assert.ok(mp4 instanceof Uint8Array, "expected a Uint8Array");
assert.equal(String.fromCharCode(...mp4.subarray(4, 8)), "ftyp");
assert.ok(info.width > 0 && info.width % 2 === 0 && info.height % 2 === 0);
if (output) await writeFile(output, mp4);
console.log(`ok: ${info.width}x${info.height} video, ${mp4.length} bytes, in ${elapsed.toFixed(0)} ms`);
console.log(info);
