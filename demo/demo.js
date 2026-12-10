import { canShowHdrVideo, createConverter, suggestedOptions } from "../js/hdr-video.js";

const $ = (id) => document.getElementById(id);
const converter = createConverter();
let photo = null; // { name, bytes: Uint8Array }
let videoUrl = null;
let imageUrl = null;

// --- environment -----------------------------------------------------------------------------

const yesNo = (value) => `<span class="${value ? "yes" : "no"}">${value ? "yes" : "no"}</span>`;
function showEnvironment() {
	const probe = document.createElement("video");
	const rows = [
		["HDR video, <code>(video-dynamic-range: high)</code>", yesNo(canShowHdrVideo())],
		["HDR in general, <code>(dynamic-range: high)</code>", `${yesNo(matchMedia("(dynamic-range: high)").matches)} <span class="hint">(always no in Firefox)</span>`],
		["Can play 10-bit AV1 PQ in MP4", probe.canPlayType('video/mp4; codecs="av01.0.12M.10.0.110.09.16.09.0"') || "no"],
		["Screen", `${screen.width}×${screen.height} at ${devicePixelRatio}x, colour depth ${screen.colorDepth}`],
		["Suggested options", `<code>${JSON.stringify(suggestedOptions())}</code>`],
		["User agent", navigator.userAgent],
	];
	$("environment").innerHTML = rows.map(([name, value]) => `<tr><th>${name}</th><td>${value}</td></tr>`).join("");
}
showEnvironment();
matchMedia("(video-dynamic-range: high)").addEventListener("change", showEnvironment);

// --- choosing a photo ------------------------------------------------------------------------

async function choose(name, bytes) {
	photo = { name, bytes };
	if (imageUrl) URL.revokeObjectURL(imageUrl);
	imageUrl = URL.createObjectURL(new Blob([bytes], { type: /\.avif$/i.test(name) ? "image/avif" : "image/jpeg" }));
	$("image").src = imageUrl;
	$("convert").disabled = false;
	clearResult();
	let kind = "?";
	try {
		kind = await converter.detect(bytes.subarray(0, 65536));
	} catch (error) {
		kind = `detect failed: ${error.message}`;
	}
	setStatus(`${name}: ${(bytes.length / 1e6).toFixed(2)} MB, detected as ${kind}`);
}

async function chooseUrl(url) {
	setStatus(`fetching ${url}…`);
	const response = await fetch(url);
	if (!response.ok) return setStatus(`could not fetch ${url}: ${response.status}`, true);
	await choose(url.split("/").pop(), new Uint8Array(await response.arrayBuffer()));
	await convert();
}

$("file").addEventListener("change", async () => {
	const file = $("file").files[0];
	if (file) {
		await choose(file.name, new Uint8Array(await file.arrayBuffer()));
		await convert();
	}
});
addEventListener("dragover", (event) => event.preventDefault());
addEventListener("drop", async (event) => {
	event.preventDefault();
	const file = event.dataTransfer.files[0];
	if (file) {
		await choose(file.name, new Uint8Array(await file.arrayBuffer()));
		await convert();
	}
});
$("fixture-xmp").addEventListener("click", () => chooseUrl("../tests/fixtures/patches-xmp.jpg"));
$("fixture-iso").addEventListener("click", () => chooseUrl("../tests/fixtures/patches-iso.jpg"));

// Photos fetched by scripts/fetch-samples.sh, if they are there.
for (const name of ["benz.jpg", "gain-map.jpg"]) {
	fetch(`../samples/${name}`, { method: "HEAD" }).then((response) => {
		if (!response.ok) return;
		const button = document.createElement("button");
		button.type = "button";
		button.textContent = `Sample: ${name}`;
		button.addEventListener("click", () => chooseUrl(`../samples/${name}`));
		$("samples").append(button);
	}).catch(() => {});
}

// --- options ---------------------------------------------------------------------------------

function readOptions() {
	const number = (id) => ($(id).value === "" ? undefined : Number($(id).value));
	return {
		sdrWhiteNits: number("sdrWhiteNits"),
		baseTransfer: $("baseTransfer").value,
		maxHeadroom: number("maxHeadroom") ?? null,
		maxLongEdge: number("maxLongEdge"),
		quantizer: number("quantizer"),
		speed: number("speed"),
		stillPicture: $("stillPicture").checked,
		contentLightLevel: $("contentLightLevel").checked,
		durationMs: number("durationMs"),
	};
}

function applyPreset({ sdrWhiteNits, baseTransfer }) {
	$("sdrWhiteNits").value = sdrWhiteNits;
	$("baseTransfer").value = baseTransfer;
	if (photo) convert();
}
$("preset-default").addEventListener("click", () => applyPreset({ sdrWhiteNits: 203, baseTransfer: "profile" }));
$("preset-mac").addEventListener("click", () => applyPreset({ sdrWhiteNits: 100, baseTransfer: "gamma2.2" }));
$("preset-suggested").addEventListener("click", () => applyPreset(suggestedOptions()));

// --- converting and showing ------------------------------------------------------------------

function setStatus(text, isError = false) {
	$("status").textContent = text;
	$("status").classList.toggle("error", isError);
}

// Removes the previous conversion, so that a failure never leaves an old video beside a new image.
function clearResult() {
	$("video-holder").replaceChildren();
	$("result").replaceChildren();
	$("info").textContent = "";
	$("events").textContent = "";
	$("download").hidden = true;
	$("flip").disabled = true;
}

function showVideo(mp4) {
	if (videoUrl) URL.revokeObjectURL(videoUrl);
	videoUrl = URL.createObjectURL(new Blob([mp4], { type: "video/mp4" }));
	const video = document.createElement("video");
	video.muted = true;
	video.playsInline = true;
	video.disablePictureInPicture = true;
	video.setAttribute("role", "img");
	if ($("autoplay").checked) {
		video.autoplay = true;
		video.loop = true;
	} else {
		video.preload = "auto";
	}
	const started = performance.now();
	const log = [];
	const note = (text) => {
		log.push(`${(performance.now() - started).toFixed(0).padStart(5)} ms  ${text}`);
		$("events").textContent = log.join("\n");
	};
	for (const name of ["loadedmetadata", "loadeddata", "canplay", "playing", "pause", "ended", "stalled", "error"]) {
		video.addEventListener(name, () => {
			const detail = name === "error" ? `: code ${video.error?.code} ${video.error?.message ?? ""}`
				: name === "loadedmetadata" ? `: ${video.videoWidth}×${video.videoHeight}, ${video.duration}s` : "";
			if (name !== "playing" || !log.some((line) => line.endsWith("playing"))) note(name + detail);
		});
	}
	video.src = videoUrl;
	$("video-holder").replaceChildren(video);
	$("download").href = videoUrl;
	$("download").download = `${photo.name.replace(/\.[^.]+$/, "")}.mp4`;
	$("download").hidden = false;
}

async function convert() {
	if (!photo) return;
	const options = readOptions();
	setStatus("converting…");
	$("convert").disabled = true;
	const started = performance.now();
	try {
		const { mp4, info } = await converter.convert(photo.bytes, options);
		const total = performance.now() - started;
		showVideo(mp4);
		const { timings, warnings, ...rest } = info;
		const inWasm = timings.decodeMs + timings.renderMs + timings.encodeMs + timings.muxMs;
		const megapixels = (info.width * info.height) / 1e6;
		const megabytes = (bytes) => `${(bytes / 1e6).toFixed(2)} MB`;
		const rows = [
			["Total, as the page saw it", `${total.toFixed(0)} ms`],
			["Read metadata and decode both JPEGs", `${timings.decodeMs.toFixed(0)} ms`],
			["Apply the gain map, convert colour", `${timings.renderMs.toFixed(0)} ms`],
			["Encode AV1", `${timings.encodeMs.toFixed(0)} ms`],
			["Write MP4", `${timings.muxMs.toFixed(0)} ms`],
			["Worker start, wasm load, copying", `${Math.max(0, total - inWasm).toFixed(0)} ms`],
			["Frame", `${info.width}×${info.height} (${megapixels.toFixed(2)} MP), ${(total / megapixels / 1000).toFixed(2)} s per megapixel`],
			["Sizes", `original ${megabytes(photo.bytes.length)} → MP4 ${megabytes(mp4.length)}`],
			info.input === "hdr-avif"
				? ["Picture", `re-wrapped without re-encoding: ${info.bitDepth}-bit ${info.chroma} ${info.transfer.toUpperCase()}, ${info.fullRange ? "full" : "limited"} range`]
				: ["Rendition", `SDR white ${info.sdrWhiteNits} cd/m², headroom ${info.headroom} of ${info.gainMapHeadroom} stops (weight ${info.weight}), peak ${info.maxNits.toFixed(0)} cd/m², frame average ${info.meanNits.toFixed(0)} cd/m²`],
		];
		$("result").innerHTML = rows.map(([name, value]) => `<tr><th>${name}</th><td>${value}</td></tr>`).join("");
		$("info").textContent = `${JSON.stringify(rest)}${warnings.length ? `\nwarnings:\n  ${warnings.join("\n  ")}` : ""}`;
		setStatus(`done in ${total.toFixed(0)} ms`);
		$("flip").disabled = false;
	} catch (error) {
		clearResult();
		setStatus(`failed [${error.code ?? "?"}]: ${error.message}`, true);
	} finally {
		$("convert").disabled = false;
	}
}
$("convert").addEventListener("click", convert);
$("autoplay").addEventListener("change", () => photo && convert());

// --- presentation ----------------------------------------------------------------------------

let showingVideo = true;
function flip() {
	showingVideo = !showingVideo;
	// display, not opacity or visibility tricks: effects on a video take it off the HDR path.
	$("video-slot").classList.toggle("shown", showingVideo);
	$("image-slot").classList.toggle("shown", !showingVideo);
}
$("stacked").addEventListener("change", () => {
	$("stage").classList.toggle("stacked", $("stacked").checked);
	showingVideo = false;
	flip();
});
$("flip").addEventListener("click", flip);
addEventListener("keydown", (event) => {
	// Not while typing a number into an option; a focused checkbox or button is fine.
	const typing = event.target.tagName === "SELECT" || (event.target.tagName === "INPUT" && event.target.type !== "checkbox");
	if (event.key.toLowerCase() === "f" && !typing && !event.ctrlKey && !event.metaKey && $("stacked").checked) flip();
});
$("backdrop").addEventListener("change", () => {
	document.body.className = $("backdrop").value;
});

// Used by scripts/browser-check.mjs.
window.demo = { choose, convert, converter };
