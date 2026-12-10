// Worker side of hdr-video.js: loads the wasm module on the first message and runs conversions.
// It is a module worker; hdr-video.js starts it with { type: "module" }.
import init, { convert, detect } from "../pkg/wasm_firefox_hdr.js";

let ready;

self.onmessage = async ({ data }) => {
	const { id, type } = data;
	try {
		// wasmUrl is optional: by default the .wasm file is fetched from next to the generated glue.
		ready ??= init(data.wasmUrl ? { module_or_path: data.wasmUrl } : undefined);
		await ready;
		if (type === "convert") {
			const result = convert(new Uint8Array(data.input), data.options ?? {});
			const mp4 = result.mp4;
			const info = JSON.parse(result.info);
			result.free();
			self.postMessage({ id, ok: true, mp4: mp4.buffer, info }, [mp4.buffer]);
		} else if (type === "detect") {
			self.postMessage({ id, ok: true, kind: detect(new Uint8Array(data.input)) });
		} else {
			throw new Error(`unknown request "${type}"`);
		}
	} catch (error) {
		// A wasm trap (a bug, or out of memory) leaves the module in an unknown state: report it
		// and shut down, and hdr-video.js starts a fresh worker for the next request.
		const trapped = error instanceof WebAssembly.RuntimeError || error instanceof RangeError;
		const code = error?.code ?? (trapped ? "internal" : "load-failed");
		self.postMessage({ id, ok: false, fatal: trapped, error: { code, message: String(error?.message ?? error) } });
		if (trapped) self.close();
	}
};
