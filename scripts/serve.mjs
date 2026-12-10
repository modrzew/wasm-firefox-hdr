// A static file server for the demo page, with no dependencies.
//   node scripts/serve.mjs [port]        (default 8000; bun works too)
// It serves the repository root on every network interface, so the demo can be opened from
// another machine on the same network: http://<this-machine>:8000/demo/
import { createReadStream, existsSync, statSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const types = {
	".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".mjs": "text/javascript; charset=utf-8",
	".css": "text/css; charset=utf-8", ".json": "application/json", ".wasm": "application/wasm",
	".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".png": "image/png", ".avif": "image/avif", ".mp4": "video/mp4",
};

export function createServer() {
	return http.createServer((request, response) => {
		let file = path.join(root, decodeURIComponent(new URL(request.url, "http://localhost").pathname));
		if (!file.startsWith(root)) {
			response.writeHead(403).end("forbidden");
			return;
		}
		if (existsSync(file) && statSync(file).isDirectory()) {
			if (!request.url.split("?")[0].endsWith("/")) {
				// Relative links on the page need the trailing slash.
				response.writeHead(301, { location: `${request.url.split("?")[0]}/` }).end();
				return;
			}
			file = path.join(file, "index.html");
		}
		if (!existsSync(file)) {
			response.writeHead(404).end("not found");
			return;
		}
		response.writeHead(200, {
			"content-type": types[path.extname(file).toLowerCase()] ?? "application/octet-stream",
			"content-length": statSync(file).size,
			// The demo is a development tool: never serve a stale build.
			"cache-control": "no-store",
		});
		createReadStream(file).pipe(response);
	});
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
	const port = Number(process.argv[2] ?? 8000);
	createServer().listen(port, "0.0.0.0", () => {
		console.log(`Serving ${root}`);
		console.log(`  http://localhost:${port}/demo/`);
		for (const addresses of Object.values(os.networkInterfaces())) {
			for (const address of addresses ?? []) {
				if (address.family === "IPv4" && !address.internal) console.log(`  http://${address.address}:${port}/demo/`);
			}
		}
		if (!existsSync(path.join(root, "pkg", "wasm_firefox_hdr_bg.wasm"))) {
			console.log("pkg/ is missing: run `wasm-pack build --target web` first.");
		}
	});
}
