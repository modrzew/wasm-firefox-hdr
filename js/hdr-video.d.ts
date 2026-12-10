/** Only `durationMs` applies to an HDR AVIF: it is not re-encoded. */
export interface ConvertOptions {
	/** Luminance SDR white is placed at, in cd/m². Default 203 (ITU-R BT.2408). */
	sdrWhiteNits?: number;
	/**
	 * Cap on the rendition's HDR headroom, in stops above SDR white. Default (or null): the full
	 * HDR image the gain map describes. Lower values apply the gain map partially.
	 */
	maxHeadroom?: number | null;
	/** How the SDR base image is linearised. Default "profile" (its ICC tone curve). */
	baseTransfer?: "profile" | "gamma2.2";
	/** Scale down so the longer side is at most this many pixels. 0: no limit. Default 3840. */
	maxLongEdge?: number;
	/** Scale down to at most this many pixels. 0: no limit. Default 8912896 (AV1 level 5.x). */
	maxPixels?: number;
	/**
	 * Quality: libaom's constant-quality level, 0 (best, largest) to 63. The AV1 quantizer index is
	 * about four times this. Default 10.
	 */
	cqLevel?: number;
	/** Encoder speed: libaom's `cpu-used`, 0 (slowest, smallest file) to 9 (fastest). Default 9. */
	speed?: number;
	/** Flag the AV1 stream as a still picture, as AVIF encoders do. Default false. */
	stillPicture?: boolean;
	/** Write a `clli` box with the measured content light level. Default false. */
	contentLightLevel?: boolean;
	/** How long the single frame lasts, in milliseconds. Default 1000. */
	durationMs?: number;
}

export interface Timings {
	decodeMs: number;
	renderMs: number;
	encodeMs: number;
	muxMs: number;
}

/** The report for a gain-map JPEG. */
export interface GainMapJpegInfo {
	input: "gain-map-jpeg";
	/** Size of the video frame. */
	width: number;
	height: number;
	sourceWidth: number;
	sourceHeight: number;
	/** EXIF orientation that was applied to the pixels (1 if none). */
	orientation: number;
	gainMapWidth: number;
	gainMapHeight: number;
	gainMapChannels: number;
	metadataSource: "iso21496-1" | "xmp-hdrgm";
	/** Headroom of the HDR rendition the gain map describes, in stops. */
	gainMapHeadroom: number;
	/** Headroom of the rendition that was made, in stops, and the gain-map weight used (0 to 1). */
	headroom: number;
	weight: number;
	sdrWhiteNits: number;
	baseColourSpace: string;
	/** Brightest channel value, and frame average of each pixel's brightest channel, in cd/m². */
	maxNits: number;
	meanNits: number;
	warnings: string[];
	timings: Timings;
}

/** The report for an HDR AVIF, which is re-wrapped as it is. */
export interface HdrAvifInfo {
	input: "hdr-avif";
	width: number;
	height: number;
	bitDepth: number;
	transfer: "pq" | "hlg";
	/** Code points from ITU-T H.273. */
	colourPrimaries: number;
	matrixCoefficients: number;
	fullRange: boolean;
	chroma: "4:2:0" | "4:2:2" | "4:4:4" | "4:0:0";
	/** True if the AV1 stream carries still-picture flags. */
	stillPicture: boolean;
	/** Properties of the picture that Firefox's HDR video path is known to dislike. */
	warnings: string[];
	timings: Timings;
}

export type ConversionInfo = GainMapJpegInfo | HdrAvifInfo;

export type ErrorCode =
	| "unknown-format" | "not-gain-map" | "invalid-jpeg" | "invalid-metadata" | "unsupported"
	| "invalid-avif" | "not-hdr-avif" | "too-large" | "invalid-option" | "encode-failed"
	| "internal" | "load-failed" | "terminated";

export interface Converter {
	/** Rejects with an Error that has a `code: ErrorCode` property. */
	convert(input: ArrayBuffer | ArrayBufferView | Blob, options?: ConvertOptions): Promise<{ mp4: Uint8Array; info: ConversionInfo }>;
	detect(input: ArrayBuffer | ArrayBufferView | Blob): Promise<"gain-map-jpeg" | "jpeg" | "hdr-avif" | "avif" | "unknown">;
	terminate(): void;
}

export function createConverter(settings?: { workerUrl?: string | URL; wasmUrl?: string | URL }): Converter;
export function canShowHdrVideo(): boolean;
export function suggestedOptions(userAgent?: string): Pick<ConvertOptions, "sdrWhiteNits" | "baseTransfer">;
