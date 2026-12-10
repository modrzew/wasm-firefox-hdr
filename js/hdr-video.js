// wasm-firefox-hdr: turn an HDR photo (a JPEG with a gain map, or an HDR AVIF) into a one-frame
// HDR video.
//
//   import { createConverter } from "./js/hdr-video.js";
//   const converter = createConverter();
//   const { mp4, info } = await converter.convert(jpegBytes, { sdrWhiteNits: 203 });
//   video.src = URL.createObjectURL(new Blob([mp4], { type: "video/mp4" }));
//
// The conversion runs in a Web Worker, which is started (and the wasm module fetched) on the
// first call. Nothing here needs cross-origin isolation.

/**
 * Starts nothing yet; returns an object whose methods start the worker when first used.
 *
 * @param {object} [settings]
 * @param {string | URL} [settings.workerUrl] Where worker.js is. Defaults to next to this file.
 * @param {string | URL} [settings.wasmUrl] Where the .wasm file is. Defaults to next to the
 *   wasm-bindgen glue in pkg/.
 */
export function createConverter({ workerUrl = new URL("./worker.js", import.meta.url), wasmUrl } = {}) {
	let worker = null;
	let nextId = 1;
	const pending = new Map();

	const failAll = (error) => {
		for (const { reject } of pending.values()) reject(error);
		pending.clear();
	};

	const start = () => {
		worker = new Worker(workerUrl, { type: "module" });
		worker.onmessage = ({ data }) => {
			const request = pending.get(data.id);
			if (!request) return;
			pending.delete(data.id);
			if (data.ok) {
				request.resolve(data);
			} else {
				request.reject(Object.assign(new Error(data.error.message), { code: data.error.code }));
			}
			if (data.fatal) {
				// The worker has shut itself down; anything still queued in it is lost.
				worker = null;
				failAll(Object.assign(new Error("the converter stopped after an internal error"), { code: "internal" }));
			}
		};
		worker.onerror = (event) => {
			worker?.terminate();
			worker = null;
			failAll(Object.assign(new Error(event.message || "the converter worker failed to load"), { code: "load-failed" }));
		};
	};

	const request = async (type, input, options) => {
		// The worker gets its own copy of the bytes, so the caller's data stays usable. A Blob is
		// read here; a view is copied tightly (posting a view would clone its whole buffer, and a
		// view that is not of bytes would arrive as the wrong numbers); a buffer is cloned.
		let buffer;
		let transfer = [];
		if (input instanceof Blob) {
			buffer = await input.arrayBuffer();
			transfer = [buffer];
		} else if (ArrayBuffer.isView(input)) {
			buffer = new Uint8Array(input.buffer, input.byteOffset, input.byteLength).slice().buffer;
			transfer = [buffer];
		} else if (input instanceof ArrayBuffer) {
			buffer = input;
		} else {
			throw Object.assign(new TypeError("input must be an ArrayBuffer, a typed array or a Blob"), { code: "invalid-option" });
		}
		if (!worker) start();
		const id = nextId++;
		return new Promise((resolve, reject) => {
			pending.set(id, { resolve, reject });
			worker.postMessage({ id, type, input: buffer, options, wasmUrl: wasmUrl ? String(wasmUrl) : undefined }, transfer);
		});
	};

	return {
		/**
		 * Converts a gain-map JPEG to an MP4 holding one HDR frame. An AVIF that is already HDR
		 * (PQ or HLG) is re-wrapped without re-encoding.
		 * Rejects with an Error whose `code` says why, e.g. "not-gain-map" for an ordinary JPEG.
		 * @returns {Promise<{ mp4: Uint8Array, info: object }>}
		 */
		async convert(input, options = {}) {
			const reply = await request("convert", input, options);
			return { mp4: new Uint8Array(reply.mp4), info: reply.info };
		},

		/**
		 * Says what a file is without converting it: "gain-map-jpeg", "jpeg", "hdr-avif", "avif"
		 * or "unknown".
		 * The first 64 KB or so of the file is normally enough.
		 * @returns {Promise<string>}
		 */
		async detect(input) {
			return (await request("detect", input)).kind;
		},

		/** Stops the worker and frees its memory. The converter can still be used afterwards. */
		terminate() {
			worker?.terminate();
			worker = null;
			failAll(Object.assign(new Error("the converter was terminated"), { code: "terminated" }));
		},
	};
}

/**
 * True if the browser says it can show HDR video on the current screen. This is the test to use
 * in Firefox, where `(dynamic-range: high)` never matches.
 */
export function canShowHdrVideo() {
	return typeof matchMedia === "function" && matchMedia("(video-dynamic-range: high)").matches;
}

/**
 * Conversion options to start from on this platform.
 *
 * On macOS, HDR video appears to be shown with its reference white at 100 cd/m² and with
 * shadows as a pure 2.2 power display shows them, so a video made with the defaults (203 cd/m²,
 * profile tone curve) does not match the same photo shown as an ordinary image. These values
 * come from measuring files that another site serves to Firefox on macOS (see the README), not
 * from looking at an HDR display: check them on yours.
 */
export function suggestedOptions(userAgent = globalThis.navigator?.userAgent ?? "") {
	return userAgent.includes("Macintosh")
		? { sdrWhiteNits: 100, baseTransfer: "gamma2.2" }
		: { sdrWhiteNits: 203, baseTransfer: "profile" };
}
