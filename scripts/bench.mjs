// Times the wasm build on a photo, in Node (V8). Run after `wasm-pack build --target web`:
//
//   node scripts/bench.mjs photo.jpg [options as JSON] [runs]
//   node scripts/bench.mjs samples/gain-map.jpg '{"maxLongEdge":2560}' 5
//
// Each run uses a fresh wasm instance, so "peak memory" is what one conversion needs: wasm
// memory only grows, and its final size is the high-water mark. Times are single-threaded, as
// in a Web Worker. For a browser's own numbers use the demo page, which shows the same stages.
import { readFile } from "node:fs/promises";
import zlib from "node:zlib";

const [input, optionsJson = "{}", runsArgument = "5"] = process.argv.slice(2);
if (!input) {
	console.error("usage: node scripts/bench.mjs photo.jpg [options as JSON] [runs]");
	process.exit(2);
}
const options = JSON.parse(optionsJson);
const runs = Number(runsArgument);
const wasm = await readFile(new URL("../pkg/wasm_firefox_hdr_bg.wasm", import.meta.url));
const photo = new Uint8Array(await readFile(input));
const module = await WebAssembly.compile(wasm);

const kb = (bytes) => `${(bytes / 1024).toFixed(0)} KiB`;
const brotli = zlib.brotliCompressSync(wasm, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11 } }).length;
console.log(`wasm module: ${kb(wasm.length)} raw, ${kb(zlib.gzipSync(wasm, { level: 9 }).length)} gzip -9, ${kb(brotli)} brotli -11`);

const results = [];
for (let run = 0; run < runs; run++) {
	// A fresh copy of the glue and a fresh instance for every run.
	const glue = await import(`../pkg/wasm_firefox_hdr.js?run=${run}`);
	const instance = await glue.default({ module_or_path: module });
	const started = performance.now();
	const conversion = glue.convert(photo, options);
	const total = performance.now() - started;
	const info = JSON.parse(conversion.info);
	const bytes = conversion.mp4.length;
	conversion.free();
	results.push({ total, ...info.timings, memory: instance.memory.buffer.byteLength, bytes, info });
}

const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
const { info } = results[0];
const megapixels = (info.width * info.height) / 1e6;
console.log(`${input}: ${info.width}x${info.height} (${megapixels.toFixed(2)} MP), MP4 ${kb(results[0].bytes)}, options ${JSON.stringify(options)}`);
for (const [label, key] of [["total", "total"], ["  decode JPEGs", "decodeMs"], ["  gain map and colour", "renderMs"], ["  encode AV1", "encodeMs"], ["  write MP4", "muxMs"]]) {
	const values = results.map((r) => r[key]);
	console.log(`${label.padEnd(22)} median ${median(values).toFixed(0).padStart(5)} ms   (first run ${values[0].toFixed(0)}, fastest ${Math.min(...values).toFixed(0)}, of ${runs})`);
}
console.log(`peak wasm memory       ${(Math.max(...results.map((r) => r.memory)) / 1048576).toFixed(0)} MiB`);
