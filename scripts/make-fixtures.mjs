// Generates the synthetic gain-map JPEGs in tests/fixtures/. They are flat colour patches, made
// here from scratch, so they carry no third-party content. Run: node scripts/make-fixtures.mjs
// (needs `npm install` for sharp, which is only used as a JPEG encoder). The fixtures are
// committed; re-run only to change them, then update the layouts in tests/convert.rs to match.
import { writeFile } from "node:fs/promises";
import sharp from "sharp";

const latin1 = (text) => Buffer.from(text, "latin1");
const u16 = (v) => Buffer.from([(v >> 8) & 255, v & 255]);
const u32 = (v) => Buffer.from([(v >>> 24) & 255, (v >>> 16) & 255, (v >>> 8) & 255, v & 255]);
const i32 = (v) => u32(v >>> 0);
const segment = (marker, body) => Buffer.concat([Buffer.from([0xff, marker]), u16(body.length + 2), body]);

const xmpSegment = (xml) => segment(0xe1, Buffer.concat([latin1("http://ns.adobe.com/xap/1.0/\0"), Buffer.from(xml)]));
const isoSegment = (payload) => segment(0xe2, Buffer.concat([latin1("urn:iso:std:iso:ts:21496:-1\0"), payload]));
const iccSegment = (profile) => segment(0xe2, Buffer.concat([latin1("ICC_PROFILE\0"), Buffer.from([1, 1]), profile]));

// EXIF with just an orientation tag (little-endian TIFF).
const exifSegment = (orientation) => segment(0xe1, Buffer.concat([
	latin1("Exif\0\0II"), Buffer.from([42, 0, 8, 0, 0, 0]), Buffer.from([1, 0]),
	Buffer.from([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]), Buffer.from([0, 0, 0, 0]),
]));

// Multi-Picture Format segment listing two images. Offsets count from the TIFF header.
const MPF_SIZE = 4 + 4 + 8 + 2 + 3 * 12 + 4 + 32; // marker+length, "MPF\0", TIFF header, IFD, next-IFD offset, two entries
function mpfSegment(firstSize, secondOffset, secondSize) {
	const entry = (attributes, size, offset) => Buffer.concat([u32(attributes), u32(size), u32(offset), u32(0)]);
	return segment(0xe2, Buffer.concat([
		latin1("MPF\0MM"), u16(42), u32(8), u16(3),
		Buffer.concat([u16(0xb000), u16(7), u32(4), latin1("0100")]),
		Buffer.concat([u16(0xb001), u16(4), u32(1), u32(2)]),
		Buffer.concat([u16(0xb002), u16(7), u32(32), u32(50)]),
		u32(0),
		entry(0x030000, firstSize, 0), entry(0, secondSize, secondOffset),
	]));
}

// A minimal Display P3 matrix/TRC profile (ICC v2 layout) with the sRGB tone curve as a
// parametric curve, as Apple's profile has it.
function displayP3Profile() {
	const fixed = (v) => i32(Math.round(v * 65536));
	const xyz = (x, y, z) => Buffer.concat([latin1("XYZ \0\0\0\0"), fixed(x), fixed(y), fixed(z)]);
	const text = "Display P3 (test)";
	const pad = (b) => Buffer.concat([b, Buffer.alloc((4 - (b.length % 4)) % 4)]);
	const curve = Buffer.concat([latin1("para\0\0\0\0"), u16(3), u16(0), ...[2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045].map(fixed)]);
	const tags = [
		["desc", pad(Buffer.concat([latin1("desc\0\0\0\0"), u32(text.length + 1), latin1(text + "\0"), Buffer.alloc(78)]))],
		["wtpt", xyz(0.9642, 1.0, 0.8249)],
		["rXYZ", xyz(0.51512, 0.2412, -0.00105)],
		["gXYZ", xyz(0.29198, 0.69225, 0.04189)],
		["bXYZ", xyz(0.1571, 0.06657, 0.78407)],
		["rTRC", curve], ["gTRC", curve], ["bTRC", curve],
		["cprt", pad(Buffer.concat([latin1("text\0\0\0\0"), latin1("No copyright, test data\0")]))],
	];
	const header = Buffer.alloc(128);
	header.write("\x02\x40\x00\x00", 8, "latin1"); // version 2.4
	header.write("mntrRGB XYZ ", 12, "latin1");
	header.write("acsp", 36, "latin1");
	fixed(0.9642).copy(header, 68); fixed(1.0).copy(header, 72); fixed(0.8249).copy(header, 76);
	let offset = 128 + 4 + tags.length * 12;
	const table = [u32(tags.length)], bodies = [];
	for (const [name, body] of tags) {
		table.push(latin1(name), u32(offset), u32(body.length));
		bodies.push(body);
		offset += body.length;
	}
	const profile = Buffer.concat([header, ...table, ...bodies]);
	u32(profile.length).copy(profile, 0);
	return profile;
}

// ISO 21496-1 metadata: version 0, flags, then fractions with explicit denominators.
function isoMetadata({ multichannel, useBaseColourSpace, baseHeadroom, alternateHeadroom, channels }) {
	const D = 1 << 16;
	const unsigned = (v) => Buffer.concat([u32(Math.round(v * D)), u32(D)]);
	const signed = (v) => Buffer.concat([i32(Math.round(v * D)), u32(D)]);
	const parts = [u16(0), u16(0), Buffer.from([(multichannel ? 0x80 : 0) | (useBaseColourSpace ? 0x40 : 0)]), unsigned(baseHeadroom), unsigned(alternateHeadroom)];
	for (const c of channels) parts.push(signed(c.min), signed(c.max), unsigned(c.gamma), signed(c.baseOffset), signed(c.alternateOffset));
	return Buffer.concat(parts);
}

const hdrgmXmp = (attributes) => `<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" ${Object.entries(attributes).map(([k, v]) => `hdrgm:${k}="${v}"`).join(" ")}/></rdf:RDF></x:xmpmeta>`;

// An image of flat patches: `patches` is rows of colours, each patch `size` pixels square; the
// last row and column of patches are extended to fill `width` x `height`.
function patchImage(patches, size, width, height, channels) {
	const data = Buffer.alloc(width * height * channels);
	for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
		const row = patches[Math.min(Math.floor(y / size), patches.length - 1)];
		const colour = row[Math.min(Math.floor(x / size), row.length - 1)];
		for (let c = 0; c < channels; c++) data[(y * width + x) * channels + c] = Array.isArray(colour) ? colour[c] : colour;
	}
	return { data, width, height, channels };
}

// Rotates 90 degrees counter-clockwise: what a camera stores when EXIF orientation 6 is needed
// to show the picture upright.
function rotateCcw({ data, width, height, channels }) {
	const out = Buffer.alloc(data.length);
	for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
		const to = ((width - 1 - x) * height + y) * channels;
		data.copy(out, to, (y * width + x) * channels, (y * width + x + 1) * channels);
	}
	return { data: out, width: height, height: width, channels };
}

// One channel in gives a greyscale JPEG (one component), three give YCbCr without subsampling.
const encode = ({ data, width, height, channels }) =>
	sharp(data, { raw: { width, height, channels } })
		.toColourspace(channels === 1 ? "b-w" : "srgb")
		.jpeg({ quality: 100, chromaSubsampling: "4:4:4" })
		.toBuffer();

// Puts segments right after SOI.
const withSegments = (jpeg, segments) => Buffer.concat([jpeg.subarray(0, 2), ...segments, jpeg.subarray(2)]);

// Joins primary and gain map, with an MPF segment in the primary that points at the gain map.
function join(primaryJpeg, primarySegments, gainMapJpeg, gainMapSegments) {
	const gainMap = withSegments(gainMapJpeg, gainMapSegments);
	const before = primarySegments.reduce((n, s) => n + s.length, 2);
	const primarySize = primaryJpeg.length + before - 2 + MPF_SIZE;
	const mpfTiffStart = before + 8;
	const mpf = mpfSegment(primarySize, primarySize - mpfTiffStart, gainMap.length);
	if (mpf.length !== MPF_SIZE) throw new Error(`MPF segment is ${mpf.length} bytes, expected ${MPF_SIZE}`);
	const primary = withSegments(primaryJpeg, [...primarySegments, mpf]);
	return Buffer.concat([primary, gainMap]);
}

const primaryXmp = hdrgmXmp({ Version: "1.0" });

// Fixture 1: sRGB without a profile, XMP metadata, grey gain map at half resolution.
{
	const base = patchImage([[[255, 255, 255], [128, 128, 128], [32, 32, 32]], [[200, 40, 40], [40, 180, 60], [30, 60, 220]]], 32, 96, 64, 3);
	const gain = patchImage([[255, 128, 0], [64, 192, 255]], 16, 48, 32, 1);
	const xmp = hdrgmXmp({ Version: "1.0", GainMapMin: "0", GainMapMax: "3", Gamma: "1", OffsetSDR: "0.015625", OffsetHDR: "0.015625", HDRCapacityMin: "0", HDRCapacityMax: "3", BaseRenditionIsHDR: "False" });
	const file = join(await encode(base), [xmpSegment(primaryXmp)], await encode(gain), [xmpSegment(xmp)]);
	await writeFile(new URL("../tests/fixtures/patches-xmp.jpg", import.meta.url), file);
	console.log(`patches-xmp.jpg: ${file.length} bytes`);
}

// Fixture 2: Display P3, ISO 21496-1 metadata with per-channel values (and XMP that disagrees,
// to show which one is used), colour gain map at full resolution, stored rotated (orientation 6),
// odd size (65x97 upright).
{
	const base = rotateCcw(patchImage([[[255, 255, 255], [255, 0, 0]], [[0, 255, 0], [0, 0, 255]], [[128, 128, 128], [20, 20, 20]]], 32, 65, 97, 3));
	const gain = rotateCcw(patchImage([[[255, 255, 255], [200, 100, 50]], [[0, 0, 0], [128, 128, 128]], [[255, 0, 128], [64, 64, 64]]], 32, 65, 97, 3));
	const iso = isoMetadata({
		multichannel: true, useBaseColourSpace: true, baseHeadroom: 0, alternateHeadroom: 3,
		channels: [
			{ min: -0.5, max: 2.0, gamma: 1.0, baseOffset: 1 / 64, alternateOffset: 1 / 64 },
			{ min: 0, max: 2.5, gamma: 1.5, baseOffset: 1 / 64, alternateOffset: 1 / 32 },
			{ min: 0.25, max: 3.0, gamma: 0.8, baseOffset: 1 / 64, alternateOffset: 1 / 64 },
		],
	});
	const xmp = hdrgmXmp({ Version: "1.0", GainMapMin: "0", GainMapMax: "1", HDRCapacityMin: "0", HDRCapacityMax: "1" });
	const file = join(
		await encode(base), [exifSegment(6), xmpSegment(primaryXmp), isoSegment(Buffer.alloc(4)), iccSegment(displayP3Profile())],
		await encode(gain), [xmpSegment(xmp), isoSegment(iso)],
	);
	await writeFile(new URL("../tests/fixtures/patches-iso.jpg", import.meta.url), file);
	console.log(`patches-iso.jpg: ${file.length} bytes`);
}
