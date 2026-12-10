// Checks the built library in real browsers, headless:
//
//   1. converts each photo natively (cargo example) to get a reference MP4 and the frame as it
//      was before encoding;
//   2. converts it again in Firefox and in Chromium through js/hdr-video.js (worker + wasm) and
//      checks the MP4 is byte-for-byte the native one;
//   3. puts the MP4 in a <video> and waits for `loadeddata`;
//   4. in Chromium, decodes the AV1 frame with WebCodecs (an independent decoder), checks the
//      colour tags it reports, and compares the decoded planes with the frame from step 1.
//
//   node scripts/browser-check.mjs [photo.jpg ...]
//
// Without arguments it uses the fixtures, plus samples/*.jpg if scripts/fetch-samples.sh has
// been run. Needs `npm install`, `wasm-pack build --target web`, and Playwright's browsers
// (`npx playwright install firefox chromium`). Set CHROMIUM_PATH to use a specific Chromium.
//
// Large photos are scaled to 1280 pixels on the long side to keep the run short: this is a
// correctness check, not a benchmark. The times it prints are for orientation only, and the
// Firefox ones are not representative: Playwright's Firefox build (141, build 1490) has no
// optimising WebAssembly compiler, only the baseline one, and runs this module about nine times
// slower than Chromium on the same machine. Use the demo page in a release Firefox for timings.
//
// This says the file is well formed and decodes to the right numbers. It cannot say how the
// video looks on an HDR display.
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, firefox } from "playwright";
import { createServer } from "./serve.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const MIN_LUMA_PSNR = 40; // dB, decoded frame against the frame before encoding
const MAX_LONG_EDGE = 1280;

let photos = process.argv.slice(2);
if (photos.length === 0) {
	photos = ["tests/fixtures/patches-xmp.jpg", "tests/fixtures/patches-iso.jpg"].map((p) => path.join(root, p));
	const samples = path.join(root, "samples");
	if (existsSync(samples)) photos.push(...readdirSync(samples).filter((f) => /\.jpe?g$/i.test(f)).map((f) => path.join(samples, f)));
}

// --- 1. native reference ---------------------------------------------------------------------

const scratch = mkdtempSync(path.join(os.tmpdir(), "hdr-check-"));
const cargo = existsSync(`${os.homedir()}/.cargo/bin/cargo`) ? `${os.homedir()}/.cargo/bin/cargo` : "cargo";
console.log("building the native converter…");
execFileSync(cargo, ["build", "--release", "--quiet", "--example", "convert"], { cwd: root, stdio: "inherit" });
const references = photos.map((photo, index) => {
	const mp4 = path.join(scratch, `${index}.mp4`);
	const yuv = path.join(scratch, `${index}.yuv`);
	const out = execFileSync(path.join(root, "target/release/examples/convert"), [photo, mp4, "--dump-yuv", yuv, "--max-long-edge", String(MAX_LONG_EDGE)], { stdio: ["ignore", "pipe", "ignore"] });
	return { photo, name: path.basename(photo), mp4: readFileSync(mp4), yuv: readFileSync(yuv), info: JSON.parse(out) };
});

// --- 2 to 4. in the browsers -----------------------------------------------------------------

const server = createServer();
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const base = `http://127.0.0.1:${server.address().port}/`;

async function launchChromium() {
	if (process.env.CHROMIUM_PATH) return chromium.launch({ executablePath: process.env.CHROMIUM_PATH });
	try {
		return await chromium.launch();
	} catch {
		// Playwright's own Chromium is not installed: use the newest one in its cache, if any.
		const cache = path.join(os.homedir(), ".cache/ms-playwright");
		const builds = readdirSync(cache).filter((d) => /^chromium-\d+$/.test(d)).sort((a, b) => Number(b.split("-")[1]) - Number(a.split("-")[1]));
		for (const build of builds) {
			const executablePath = path.join(cache, build, "chrome-linux64/chrome");
			if (existsSync(executablePath)) return chromium.launch({ executablePath });
		}
		throw new Error("no Chromium found: run `npx playwright install chromium` or set CHROMIUM_PATH");
	}
}

// Runs inside the page.
async function inPage({ photoUrl, decodeBack, options }) {
	const { createConverter } = await import("/js/hdr-video.js");
	const bytes = new Uint8Array(await (await fetch(photoUrl)).arrayBuffer());
	const converter = createConverter();
	const kind = await converter.detect(bytes.subarray(0, 65536));
	const started = performance.now();
	const { mp4, info } = await converter.convert(bytes, options);
	const elapsedMs = performance.now() - started;
	// An ordinary JPEG must be refused with a code, through the worker.
	const refusal = await converter.convert(new Uint8Array([0xff, 0xd8, 0xff, 0xd9]), options).then(() => "accepted", (error) => error.code);
	converter.terminate();

	const video = document.createElement("video");
	video.muted = true;
	video.playsInline = true;
	document.body.append(video);
	const outcome = await new Promise((resolve) => {
		video.addEventListener("loadeddata", () => resolve("loadeddata"), { once: true });
		video.addEventListener("error", () => resolve(`error ${video.error?.code}: ${video.error?.message}`), { once: true });
		setTimeout(() => resolve("timeout"), 20000);
		video.src = URL.createObjectURL(new Blob([mp4], { type: "video/mp4" }));
	});
	const shown = { outcome, width: video.videoWidth, height: video.videoHeight, duration: video.duration };

	const toBase64 = (data) => {
		let binary = "";
		for (let i = 0; i < data.length; i += 0x8000) binary += String.fromCharCode.apply(null, data.subarray(i, i + 0x8000));
		return btoa(binary);
	};

	let decoded = null;
	if (decodeBack) {
		// Take the sample out of the MP4: the body of the top-level mdat box.
		const view = new DataView(mp4.buffer, mp4.byteOffset, mp4.byteLength);
		let sample = null;
		for (let at = 0; at + 8 <= mp4.length; ) {
			const size = view.getUint32(at);
			if (String.fromCharCode(...mp4.subarray(at + 4, at + 8)) === "mdat") sample = mp4.subarray(at + 8, at + size);
			at += size;
		}
		// The level is in the second byte of av1C, which sits in moov near the start of the file.
		let levelIndex = 0;
		for (let i = 0; i < Math.min(mp4.length, 4096) - 8; i++) {
			if (mp4[i] === 0x61 && mp4[i + 1] === 0x76 && mp4[i + 2] === 0x31 && mp4[i + 3] === 0x43) levelIndex = mp4[i + 5] & 0x1f;
		}
		const frames = [];
		let failure = null;
		const decoder = new VideoDecoder({ output: (frame) => frames.push(frame), error: (error) => (failure = String(error)) });
		decoder.configure({ codec: `av01.0.${String(levelIndex).padStart(2, "0")}M.10`, hardwareAcceleration: "prefer-software" });
		decoder.decode(new EncodedVideoChunk({ type: "key", timestamp: 0, data: sample }));
		await decoder.flush().catch((error) => (failure = String(error)));
		if (failure || frames.length !== 1) {
			decoded = { failure: failure ?? `${frames.length} frames` };
		} else {
			const frame = frames[0];
			const buffer = new Uint8Array(frame.allocationSize());
			const layout = await frame.copyTo(buffer);
			decoded = { format: frame.format, width: frame.codedWidth, height: frame.codedHeight, colorSpace: frame.colorSpace.toJSON(), layout, planes: toBase64(buffer) };
			frame.close();
		}
	}
	return { elapsedMs, kind, refusal, info, shown, decoded, mp4: toBase64(mp4) };
}

function psnr(a, b) {
	let squares = 0;
	let worst = 0;
	for (let i = 0; i < a.length; i++) {
		const d = a[i] - b[i];
		squares += d * d;
		if (Math.abs(d) > worst) worst = Math.abs(d);
	}
	return { db: squares === 0 ? Infinity : 10 * Math.log10((1023 * 1023 * a.length) / squares), worst };
}

let failures = 0;
const check = (ok, text) => {
	console.log(`    ${ok ? "ok  " : "FAIL"} ${text}`);
	if (!ok) failures++;
};

for (const [engine, launch] of [["firefox", () => firefox.launch()], ["chromium", launchChromium]]) {
	const browser = await launch();
	console.log(`\n${engine} ${browser.version()}`);
	const page = await browser.newPage();
	page.on("pageerror", (error) => console.log(`    page error: ${error.message}`));
	// Photos may be anywhere on disk: serve them to the page under a made-up address.
	await page.route("**/__photo__/*", (route) => {
		const index = Number(route.request().url().split("/").pop());
		return route.fulfill({ body: readFileSync(references[index].photo), contentType: "image/jpeg" });
	});
	await page.goto(`${base}demo/`);
	for (const [index, reference] of references.entries()) {
		const megapixels = (reference.info.width * reference.info.height) / 1e6;
		console.log(`  ${reference.name}: ${reference.info.width}x${reference.info.height} (${megapixels.toFixed(2)} MP)`);
		let result;
		try {
			result = await page.evaluate(inPage, { photoUrl: `${base}__photo__/${index}`, decodeBack: engine === "chromium", options: { maxLongEdge: MAX_LONG_EDGE } });
		} catch (error) {
			check(false, `conversion in the page failed: ${error.message.split("\n")[0]}`);
			continue;
		}
		const mp4 = Buffer.from(result.mp4, "base64");
		const t = result.info.timings;
		console.log(`    converted in ${result.elapsedMs.toFixed(0)} ms including worker start (decode ${t.decodeMs}, gain map and colour ${t.renderMs}, encode ${t.encodeMs}, mux ${t.muxMs}); MP4 ${mp4.length} bytes`);
		check(result.kind === "gain-map-jpeg" && result.refusal === "invalid-jpeg", `detect() says "${result.kind}"; a JPEG with no picture is refused with code "${result.refusal}"`);
		check(mp4.equals(reference.mp4), "MP4 from wasm is identical to the native reference");
		check(result.shown.outcome === "loadeddata" && result.shown.width === reference.info.width && result.shown.height === reference.info.height,
			`<video> reached ${result.shown.outcome} at ${result.shown.width}x${result.shown.height}, duration ${result.shown.duration}s`);
		if (result.decoded) {
			const d = result.decoded;
			if (d.failure) {
				check(false, `WebCodecs could not decode the frame: ${d.failure}`);
				continue;
			}
			const cs = d.colorSpace;
			check(d.format === "I420P10" && cs.primaries === "bt2020" && cs.transfer === "pq" && cs.matrix === "bt2020-ncl" && cs.fullRange === false,
				`decoder reports ${d.format}, ${cs.primaries} / ${cs.transfer} / ${cs.matrix}, ${cs.fullRange ? "full" : "limited"} range`);
			// Compare plane by plane, honouring the strides the decoder used.
			const raw = Buffer.from(d.planes, "base64");
			const { width, height } = reference.info;
			const expected = new Uint16Array(reference.yuv.buffer, reference.yuv.byteOffset, reference.yuv.length / 2);
			const sizes = [[width, height], [width / 2, height / 2], [width / 2, height / 2]];
			let offset = 0;
			const report = [];
			let lumaDb = 0;
			sizes.forEach(([w, h], plane) => {
				const got = new Uint16Array(w * h);
				for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) got[y * w + x] = raw.readUInt16LE(d.layout[plane].offset + y * d.layout[plane].stride + x * 2);
				const result = psnr(got, expected.subarray(offset, offset + w * h));
				if (plane === 0) lumaDb = result.db;
				report.push(`${"YUV"[plane]} ${result.db.toFixed(1)} dB (worst ${result.worst})`);
				offset += w * h;
			});
			check(lumaDb >= MIN_LUMA_PSNR, `decoded frame against the frame before encoding: ${report.join(", ")}`);
		}
	}
	await browser.close();
}

server.close();
rmSync(scratch, { recursive: true, force: true });
console.log(failures === 0 ? "\nall checks passed" : `\n${failures} check(s) failed`);
process.exit(failures === 0 ? 0 : 1);
