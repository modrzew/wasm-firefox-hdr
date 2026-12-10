//! Gain-map JPEG in, one-frame HDR MP4 out: ties the parser, decoder, pixel pipeline, encoder
//! and MP4 writer together.

use crate::color::Mat3;
use crate::encode::{EncodeOptions, MAX_CQ_LEVEL, MAX_SPEED, Planes, encode_av1};
use crate::error::{Result, err};
use crate::gainmap::{self, GainMapMetadata};
use crate::icc::{self, ColourSpace};
use crate::jpeg;
use crate::mp4::{ContentLightLevel, Nclx, VideoTrack, write_mp4};
use crate::obu::prepare_sample;
use crate::render::{BaseTransfer, RenderInput, RenderOptions, plan_size, render};

/// The picture-size limit of AV1 levels 5.0 to 5.3 (4K-class decoders).
pub const DEFAULT_MAX_PIXELS: u32 = 8_912_896;

/// Chosen to match the quality of the earlier encoder's default (see the README).
pub const DEFAULT_CQ_LEVEL: u8 = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Luminance that SDR white is placed at, in cd/m². 203 is the HDR reference white of
    /// ITU-R BT.2408. See the README for why 100 may suit Firefox on macOS.
    pub sdr_white_nits: f32,
    /// Cap on the HDR headroom of the rendition, in stops above SDR white. `None` renders the
    /// full HDR image the gain map describes. A value below the gain map's own headroom applies
    /// the map partially, as a gain-map-aware viewer does on a display with that much headroom.
    pub max_headroom: Option<f32>,
    pub base_transfer: BaseTransfer,
    /// Scale the picture down so that its longer side is at most this many pixels. 0: no limit.
    pub max_long_edge: u32,
    /// Scale the picture down so that it has at most this many pixels. 0: no limit.
    pub max_pixels: u32,
    /// libaom's constant-quality level, 0 (best, largest) to 63.
    pub cq_level: u8,
    /// libaom's speed (`cpu-used`), 0 (slowest, smallest file) to 9 (fastest).
    pub speed: u8,
    /// Mark the AV1 stream as a still picture, as AVIF encoders do.
    pub still_picture: bool,
    /// Write a `clli` box with the measured content light level.
    pub content_light_level: bool,
    /// How long the frame lasts, in milliseconds.
    pub duration_ms: u32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            sdr_white_nits: 203.0,
            max_headroom: None,
            base_transfer: BaseTransfer::Profile,
            max_long_edge: 3840,
            max_pixels: DEFAULT_MAX_PIXELS,
            cq_level: DEFAULT_CQ_LEVEL,
            speed: MAX_SPEED,
            still_picture: false,
            content_light_level: false,
            duration_ms: 1000,
        }
    }
}

impl Options {
    pub fn validate(&self) -> Result<()> {
        if !(self.sdr_white_nits.is_finite() && (10.0..=1000.0).contains(&self.sdr_white_nits)) {
            return Err(err!(
                InvalidOption,
                "sdrWhiteNits must be between 10 and 1000, got {}",
                self.sdr_white_nits
            ));
        }
        if let Some(headroom) = self.max_headroom
            && !(headroom.is_finite() && headroom >= 0.0)
        {
            return Err(err!(
                InvalidOption,
                "maxHeadroom must be zero or more stops, got {headroom}"
            ));
        }
        if self.cq_level > MAX_CQ_LEVEL {
            return Err(err!(
                InvalidOption,
                "cqLevel must be between 0 and {MAX_CQ_LEVEL}, got {}",
                self.cq_level
            ));
        }
        if self.speed > MAX_SPEED {
            return Err(err!(
                InvalidOption,
                "speed must be between 0 and {MAX_SPEED}, got {}",
                self.speed
            ));
        }
        if self.duration_ms == 0 {
            return Err(err!(InvalidOption, "durationMs must be at least 1"));
        }
        Ok(())
    }
}

/// What was found in the file and what was done with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// "gain-map-jpeg" or "hdr-avif".
    pub input: &'static str,
    /// Size of the video frame.
    pub width: u32,
    pub height: u32,
    /// Size of the base image as stored.
    pub source_width: u32,
    pub source_height: u32,
    /// EXIF orientation that was applied to the pixels (1 if none).
    pub orientation: u8,
    pub gain_map_width: u32,
    pub gain_map_height: u32,
    pub gain_map_channels: u8,
    /// "iso21496-1" or "xmp-hdrgm".
    pub metadata_source: &'static str,
    /// Headroom of the HDR rendition described by the gain map, in stops.
    pub gain_map_headroom: f32,
    /// Headroom of the rendition that was produced, in stops.
    pub headroom: f32,
    /// Weight the gain map was applied at, 0 to 1.
    pub weight: f32,
    pub sdr_white_nits: f32,
    /// Name of the base image's colour space.
    pub base_colour_space: String,
    /// Brightest channel value in the frame and frame-average of the brightest channel, cd/m².
    pub max_nits: f32,
    pub mean_nits: f32,
    pub warnings: Vec<String>,
}

/// A frame ready for the encoder.
pub struct Prepared {
    pub planes: Planes,
    pub info: Info,
    /// Milliseconds spent reading metadata and decoding the two JPEGs, and applying the gain
    /// map and converting colour.
    pub decode_ms: f64,
    pub render_ms: f64,
}

pub struct Output {
    pub mp4: Vec<u8>,
    pub info: Info,
    pub timings: Timings,
}

/// Milliseconds per stage.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Timings {
    pub decode_ms: f64,
    pub render_ms: f64,
    pub encode_ms: f64,
    pub mux_ms: f64,
}

/// Wall-clock milliseconds. `std::time` does not work on wasm32-unknown-unknown.
pub fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::OnceLock;
        use std::time::Instant;
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
    }
}

fn colour_space_of(
    image: &jpeg::JpegImage<'_>,
    what: &str,
    warnings: &mut Vec<String>,
) -> Result<Option<ColourSpace>> {
    let Some(profile) = &image.icc else {
        return Ok(None);
    };
    if icc::declares_hdr_transfer(profile) {
        return Err(err!(
            Unsupported,
            "the {what} is PQ or HLG encoded; only SDR base images are supported"
        ));
    }
    match icc::parse(profile) {
        Ok(space) => Ok(Some(space)),
        Err(reason) => {
            warnings.push(format!(
                "the ICC profile of the {what} was ignored: {reason}"
            ));
            Ok(None)
        }
    }
}

/// Decides the rendition: its headroom in stops and the weight the gain map is applied at.
///
/// A gain map describes a range of renditions between the base image and the full HDR image,
/// and a viewer picks one to suit the display. A video is a single rendition, so it is chosen
/// here: the full HDR image, unless `max_headroom` asks for less, and never more than PQ can
/// carry above the chosen SDR white (10 000 cd/m²).
pub fn rendition(metadata: &GainMapMetadata, options: &Options) -> (f64, f64) {
    let pq_ceiling = f64::from(10_000.0 / options.sdr_white_nits).log2();
    let mut headroom = metadata.alternate_hdr_headroom.min(pq_ceiling);
    if let Some(cap) = options.max_headroom {
        headroom = headroom.min(f64::from(cap));
    }
    let headroom = headroom.max(metadata.base_hdr_headroom);
    (headroom, metadata.weight(headroom))
}

/// Reads a gain-map JPEG and renders the HDR frame.
pub fn prepare(file: &[u8], options: &Options) -> Result<Prepared> {
    options.validate()?;
    let start = now_ms();
    if !jpeg::is_jpeg(file) {
        return Err(err!(UnknownFormat, "the input is not a JPEG"));
    }
    let located = gainmap::locate(file)?;
    let metadata: &GainMapMetadata = &located.metadata;
    let mut warnings = Vec::new();

    if matches!(located.primary.adobe_transform, Some(2)) || located.primary.components == 4 {
        return Err(err!(
            Unsupported,
            "the base image is a CMYK JPEG, which is not supported"
        ));
    }
    let base_space = match colour_space_of(&located.primary, "base image", &mut warnings)? {
        Some(space) => space,
        None => {
            if located.primary.icc.is_none() {
                warnings.push("the base image has no ICC profile; assumed sRGB".into());
            }
            ColourSpace::srgb()
        }
    };
    // The space the gain is applied in, when it is not the base image's.
    let mut alternate_to_bt2020: Option<Mat3> = None;
    if !metadata.use_base_colour_space {
        match colour_space_of(&located.gain_map, "gain map", &mut warnings)? {
            Some(space) => alternate_to_bt2020 = Some(space.to_bt2020),
            None => warnings.push(
                "the metadata asks for the gain to be applied in the alternate image's colour space, but the gain map has no usable ICC profile; applied in the base image's colour space".into(),
            ),
        }
    }

    // Many JPEG decoders, including the one used here, quietly fill in missing data. A file that
    // stops in the middle of the gain map would give a plausible but wrong picture, so refuse it.
    if !located.gain_map.complete {
        return Err(err!(
            InvalidJpeg,
            "the gain map image is cut short: the file is incomplete"
        ));
    }

    let orientation = located.primary.orientation.unwrap_or(1);
    let base = jpeg::decode(located.primary.bytes(file), "base image")?.oriented(orientation);
    let gain_map = jpeg::decode(located.gain_map.bytes(file), "gain map")?.oriented(orientation);
    let decoded = now_ms();

    let geometry = plan_size(
        base.width,
        base.height,
        options.max_long_edge,
        options.max_pixels,
    )?;

    let (headroom, weight) = rendition(metadata, options);

    let rendered = render(
        &RenderInput {
            base: &base,
            gain_map: &gain_map,
            metadata,
            base_space: &base_space,
            alternate_to_bt2020,
        },
        &RenderOptions {
            geometry,
            sdr_white_nits: options.sdr_white_nits,
            weight: weight as f32,
            base_transfer: options.base_transfer,
        },
    )?;
    let rendered_at = now_ms();

    let info = Info {
        input: "gain-map-jpeg",
        width: geometry.width as u32,
        height: geometry.height as u32,
        source_width: located.primary.width,
        source_height: located.primary.height,
        orientation,
        gain_map_width: located.gain_map.width,
        gain_map_height: located.gain_map.height,
        gain_map_channels: located.gain_map.components,
        metadata_source: located.source.name(),
        gain_map_headroom: metadata.alternate_hdr_headroom as f32,
        headroom: headroom as f32,
        weight: weight as f32,
        sdr_white_nits: options.sdr_white_nits,
        base_colour_space: base_space.name.clone(),
        max_nits: rendered.max_nits,
        mean_nits: rendered.mean_nits,
        warnings,
    };
    Ok(Prepared {
        planes: rendered.planes,
        info,
        decode_ms: decoded - start,
        render_ms: rendered_at - decoded,
    })
}

/// The colour signalling every frame from [`prepare`] has: BT.2020 primaries, PQ, BT.2020
/// non-constant-luminance matrix, limited range.
pub const BT2020_PQ: Nclx = Nclx {
    color_primaries: 9,
    transfer_characteristics: 16,
    matrix_coefficients: 9,
    full_range: false,
};

/// Wraps an encoded AV1 temporal unit (from any encoder) for a prepared frame as MP4.
pub fn wrap(temporal_unit: &[u8], info: &Info, options: &Options) -> Result<Vec<u8>> {
    let av1 = prepare_sample(temporal_unit)?;
    let header = &av1.sequence_header;
    if (header.max_frame_width, header.max_frame_height) != (info.width, info.height) {
        return Err(err!(
            Encode,
            "the AV1 frame is {}x{} but {}x{} was expected",
            header.max_frame_width,
            header.max_frame_height,
            info.width,
            info.height
        ));
    }
    let light_level = options.content_light_level.then(|| ContentLightLevel {
        max_content_light_level: info.max_nits.round().clamp(1.0, 10_000.0) as u16,
        max_pic_average_light_level: info.mean_nits.round().clamp(1.0, 10_000.0) as u16,
    });
    Ok(write_mp4(&VideoTrack {
        width: info.width,
        height: info.height,
        av1: &av1,
        colour: Some(BT2020_PQ),
        light_level,
        duration_ms: options.duration_ms,
    }))
}

/// Converts a gain-map JPEG to a one-frame HDR MP4.
pub fn convert_jpeg(file: &[u8], options: &Options) -> Result<Output> {
    let prepared = prepare(file, options)?;
    let encode_start = now_ms();
    let unit = encode_av1(
        &prepared.planes,
        &EncodeOptions {
            speed: options.speed,
            cq_level: options.cq_level,
            still_picture: options.still_picture,
        },
    )?;
    let mux_start = now_ms();
    let mp4 = wrap(&unit, &prepared.info, options)?;
    let end = now_ms();
    Ok(Output {
        mp4,
        info: prepared.info,
        timings: Timings {
            decode_ms: prepared.decode_ms,
            render_ms: prepared.render_ms,
            encode_ms: mux_start - encode_start,
            mux_ms: end - mux_start,
        },
    })
}

/// An MP4 and the JSON report that goes with it.
pub struct Converted {
    pub mp4: Vec<u8>,
    pub info_json: String,
}

/// Converts whatever kind of HDR photo this is: a gain-map JPEG is rendered and encoded, an
/// HDR AVIF is re-wrapped as it is.
pub fn convert(file: &[u8], options: &Options) -> Result<Converted> {
    options.validate()?;
    if jpeg::is_jpeg(file) {
        let output = convert_jpeg(file, options)?;
        Ok(Converted {
            info_json: output.info.to_json(Some(&output.timings)),
            mp4: output.mp4,
        })
    } else if crate::avif::is_avif(file) {
        let start = now_ms();
        let output = crate::avif::remux(file, options.duration_ms)?;
        Ok(Converted {
            info_json: output.info.to_json(now_ms() - start),
            mp4: output.mp4,
        })
    } else {
        Err(err!(
            UnknownFormat,
            "the input is neither a JPEG nor an AVIF"
        ))
    }
}

pub(crate) fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn json_number(value: f64) -> String {
    if value.is_finite() {
        format!("{}", (value * 1000.0).round() / 1000.0)
    } else {
        "null".into()
    }
}

impl Info {
    /// The report as a JSON object, for the JavaScript side.
    pub fn to_json(&self, timings: Option<&Timings>) -> String {
        let mut fields = vec![
            format!("\"input\":{}", json_string(self.input)),
            format!("\"width\":{}", self.width),
            format!("\"height\":{}", self.height),
            format!("\"sourceWidth\":{}", self.source_width),
            format!("\"sourceHeight\":{}", self.source_height),
            format!("\"orientation\":{}", self.orientation),
            format!("\"gainMapWidth\":{}", self.gain_map_width),
            format!("\"gainMapHeight\":{}", self.gain_map_height),
            format!("\"gainMapChannels\":{}", self.gain_map_channels),
            format!("\"metadataSource\":{}", json_string(self.metadata_source)),
            format!(
                "\"gainMapHeadroom\":{}",
                json_number(f64::from(self.gain_map_headroom))
            ),
            format!("\"headroom\":{}", json_number(f64::from(self.headroom))),
            format!("\"weight\":{}", json_number(f64::from(self.weight))),
            format!(
                "\"sdrWhiteNits\":{}",
                json_number(f64::from(self.sdr_white_nits))
            ),
            format!(
                "\"baseColourSpace\":{}",
                json_string(&self.base_colour_space)
            ),
            format!("\"maxNits\":{}", json_number(f64::from(self.max_nits))),
            format!("\"meanNits\":{}", json_number(f64::from(self.mean_nits))),
            format!(
                "\"warnings\":[{}]",
                self.warnings
                    .iter()
                    .map(|w| json_string(w))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ];
        if let Some(t) = timings {
            fields.push(format!(
                "\"timings\":{{\"decodeMs\":{},\"renderMs\":{},\"encodeMs\":{},\"muxMs\":{}}}",
                json_number(t.decode_ms),
                json_number(t.render_ms),
                json_number(t.encode_ms),
                json_number(t.mux_ms)
            ));
        }
        format!("{{{}}}", fields.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    #[test]
    fn option_validation() {
        assert!(Options::default().validate().is_ok());
        let bad = |change: fn(&mut Options)| {
            let mut options = Options::default();
            change(&mut options);
            options.validate().unwrap_err().kind
        };
        assert_eq!(bad(|o| o.sdr_white_nits = 0.0), ErrorKind::InvalidOption);
        assert_eq!(
            bad(|o| o.sdr_white_nits = f32::NAN),
            ErrorKind::InvalidOption
        );
        assert_eq!(
            bad(|o| o.max_headroom = Some(-1.0)),
            ErrorKind::InvalidOption
        );
        assert_eq!(bad(|o| o.cq_level = 64), ErrorKind::InvalidOption);
        assert_eq!(bad(|o| o.speed = 10), ErrorKind::InvalidOption);
        assert_eq!(bad(|o| o.duration_ms = 0), ErrorKind::InvalidOption);
    }

    #[test]
    fn rendition_is_the_full_hdr_image_unless_capped() {
        let metadata = |headroom: f64| GainMapMetadata {
            gain_map_min: [0.0; 3],
            gain_map_max: [headroom; 3],
            gamma: [1.0; 3],
            base_offset: [0.0; 3],
            alternate_offset: [0.0; 3],
            base_hdr_headroom: 0.0,
            alternate_hdr_headroom: headroom,
            use_base_colour_space: true,
        };
        let options = Options::default();
        assert_eq!(rendition(&metadata(2.5), &options), (2.5, 1.0));

        // A cap below the gain map's headroom applies the map partially.
        let capped = Options {
            max_headroom: Some(1.0),
            ..Options::default()
        };
        assert_eq!(rendition(&metadata(2.5), &capped), (1.0, 0.4));
        // A cap above it changes nothing.
        let loose = Options {
            max_headroom: Some(4.0),
            ..Options::default()
        };
        assert_eq!(rendition(&metadata(2.5), &loose), (2.5, 1.0));

        // 100x gain with SDR white at 203 would be 20 300 cd/m²: held to PQ's 10 000.
        let (headroom, weight) = rendition(&metadata(100f64.log2()), &options);
        assert!((headroom - (10_000.0f64 / 203.0).log2()).abs() < 1e-6);
        assert!((weight - headroom / 100f64.log2()).abs() < 1e-9);
        assert!((203.0 * headroom.exp2() - 10_000.0).abs() < 0.01);
        // With SDR white at 100 it fits exactly.
        let white_100 = Options {
            sdr_white_nits: 100.0,
            ..Options::default()
        };
        assert!((rendition(&metadata(100f64.log2()), &white_100).1 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn input_that_is_not_a_jpeg_is_reported() {
        let error = prepare(b"GIF89a....", &Options::default()).err().unwrap();
        assert_eq!(error.kind, ErrorKind::UnknownFormat);
    }

    #[test]
    fn json_escapes_text() {
        assert_eq!(json_string("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\u0001\"");
        assert_eq!(json_number(1.23456), "1.235");
        assert_eq!(json_number(f64::NAN), "null");
    }
}
