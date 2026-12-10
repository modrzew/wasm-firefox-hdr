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
	/** AV1 quantizer index, 1 (best, largest) to 255. Default 50. */
	quantizer?: number;
	/** Encoder speed, 0 (slowest) to 10 (fastest, and several times faster than 9). Default 10. */
	speed?: number;
	/** Flag the AV1 stream as a still picture, as AVIF encoders do. Default false. */
	stillPicture?: boolean;
	/** Write a `clli` box with the measured content light level. Default false. */
	contentLightLevel?: boolean;
	/** How long the single frame lasts, in milliseconds. Default 1000. */
	durationMs?: number;
}

export interface ConversionInfo {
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
	timings: { decodeMs: number; renderMs: number; encodeMs: number; muxMs: number };
}

export type ErrorCode =
	| "unknown-format" | "not-gain-map" | "invalid-jpeg" | "invalid-metadata" | "unsupported"
	| "too-large" | "invalid-option" | "encode-failed" | "internal" | "load-failed" | "terminated";

export interface Converter {
	/** Rejects with an Error that has a `code: ErrorCode` property. */
	convert(input: ArrayBuffer | ArrayBufferView | Blob, options?: ConvertOptions): Promise<{ mp4: Uint8Array; info: ConversionInfo }>;
	detect(input: ArrayBuffer | ArrayBufferView | Blob): Promise<"gain-map-jpeg" | "jpeg" | "unknown">;
	terminate(): void;
}

export function createConverter(settings?: { workerUrl?: string | URL; wasmUrl?: string | URL }): Converter;
export function canShowHdrVideo(): boolean;
export function suggestedOptions(userAgent?: string): Pick<ConvertOptions, "sdrWhiteNits" | "baseTransfer">;
