// Loads the browser build in pkg/ (wasm-pack --target web) and calls the placeholder export.
// Run after building: node scripts/smoke.mjs  (or: bun scripts/smoke.mjs)
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import init, { passthrough } from "../pkg/wasm_firefox_hdr.js";

const wasm = await readFile(new URL("../pkg/wasm_firefox_hdr_bg.wasm", import.meta.url));
await init({ module_or_path: wasm });

const input = new Uint8Array([0, 1, 254, 255]);
const output = passthrough(input);
assert.ok(output instanceof Uint8Array, "expected a Uint8Array");
assert.deepEqual([...output], [...input]);
console.log(`ok: passthrough returned ${output.length} bytes`);
