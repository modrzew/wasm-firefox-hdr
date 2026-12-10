//! HDR photo in, one-frame HDR video out.
//!
//! The input is a JPEG with an HDR gain map (ISO 21496-1, or the Ultra HDR / Adobe `hdrgm` XMP
//! form). The output is an MP4 with a single 10-bit AV1 frame tagged BT.2020 PQ, which browsers
//! that play HDR video but do not render HDR images (Firefox) can show in a `<video>` element.
//!
//! The processing lives in plain Rust modules so `cargo test` runs it natively; only this file
//! touches wasm-bindgen.

pub mod avif;
pub mod color;
pub mod convert;
pub mod encode;
pub mod error;
pub mod gainmap;
pub mod icc;
pub mod jpeg;
mod libc;
pub mod mp4;
pub mod obu;
pub mod render;

use wasm_bindgen::prelude::*;

/// The result of a conversion.
#[wasm_bindgen]
pub struct Conversion {
    mp4: Vec<u8>,
    info: String,
}

#[wasm_bindgen]
impl Conversion {
    /// The MP4 file. Each call copies it into a new `Uint8Array`.
    #[wasm_bindgen(getter)]
    pub fn mp4(&self) -> Vec<u8> {
        self.mp4.clone()
    }

    /// A JSON report: frame size, what was found in the file, the rendition that was made,
    /// warnings, and time spent per stage. See the README for the fields.
    #[wasm_bindgen(getter)]
    pub fn info(&self) -> String {
        self.info.clone()
    }
}

/// A JavaScript `Error` with a `code` property.
fn js_error(error: &error::Error) -> JsValue {
    let js = js_sys::Error::new(&error.message);
    let _ = js_sys::Reflect::set(
        &js,
        &JsValue::from_str("code"),
        &JsValue::from_str(error.kind.code()),
    );
    js.into()
}

/// Reads conversion options from a plain JavaScript object. Missing properties keep their
/// defaults; unknown ones are an error, so that a misspelt option does not pass silently.
fn read_options(value: &JsValue) -> error::Result<convert::Options> {
    use error::err;
    let mut options = convert::Options::default();
    if value.is_undefined() || value.is_null() {
        return Ok(options);
    }
    if !value.is_object() {
        return Err(err!(InvalidOption, "options must be an object"));
    }
    let object: &js_sys::Object = value.unchecked_ref();
    for key in js_sys::Object::keys(object).iter() {
        let name = key.as_string().unwrap_or_default();
        let entry = js_sys::Reflect::get(value, &key).unwrap_or(JsValue::UNDEFINED);
        if entry.is_undefined() {
            continue;
        }
        let number = || {
            entry
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| err!(InvalidOption, "{name} must be a number"))
        };
        let whole = |max: f64| {
            number().and_then(|n| {
                if n >= 0.0 && n <= max && n.fract() == 0.0 {
                    Ok(n)
                } else {
                    Err(err!(
                        InvalidOption,
                        "{name} must be a whole number from 0 to {max}"
                    ))
                }
            })
        };
        let flag = || {
            entry
                .as_bool()
                .ok_or_else(|| err!(InvalidOption, "{name} must be true or false"))
        };
        match name.as_str() {
            "sdrWhiteNits" => options.sdr_white_nits = number()? as f32,
            // null means "no cap", like leaving it out.
            "maxHeadroom" => {
                options.max_headroom = if entry.is_null() {
                    None
                } else {
                    Some(number()? as f32)
                }
            }
            "baseTransfer" => {
                options.base_transfer = match entry.as_string().as_deref() {
                    Some("profile") => render::BaseTransfer::Profile,
                    Some("gamma2.2") => render::BaseTransfer::Gamma22,
                    _ => {
                        return Err(err!(
                            InvalidOption,
                            "baseTransfer must be \"profile\" or \"gamma2.2\""
                        ));
                    }
                }
            }
            "maxLongEdge" => options.max_long_edge = whole(65_535.0)? as u32,
            "maxPixels" => options.max_pixels = whole(f64::from(u32::MAX))? as u32,
            "cqLevel" => options.cq_level = whole(f64::from(encode::MAX_CQ_LEVEL))? as u8,
            "speed" => options.speed = whole(f64::from(encode::MAX_SPEED))? as u8,
            "stillPicture" => options.still_picture = flag()?,
            "contentLightLevel" => options.content_light_level = flag()?,
            "durationMs" => options.duration_ms = whole(86_400_000.0)? as u32,
            other => return Err(err!(InvalidOption, "unknown option \"{other}\"")),
        }
    }
    options.validate()?;
    Ok(options)
}

/// Converts an HDR photo to a one-frame HDR video.
///
/// `input` is the whole file: a JPEG with a gain map, or an AVIF that is already HDR (PQ or
/// HLG), which is re-wrapped without re-encoding. `options` is an object (or `undefined`); see
/// the README. Throws an `Error` whose `code` property says what went wrong, for example
/// `"not-gain-map"` for an ordinary JPEG.
#[wasm_bindgen]
pub fn convert(input: &[u8], options: JsValue) -> Result<Conversion, JsValue> {
    let run = || -> error::Result<Conversion> {
        let options = read_options(&options)?;
        let output = convert::convert(input, &options)?;
        Ok(Conversion {
            info: output.info_json,
            mp4: output.mp4,
        })
    };
    run().map_err(|e| js_error(&e))
}

/// Says what kind of file this is without converting it: `"gain-map-jpeg"` (a JPEG that
/// announces a gain map), `"jpeg"` (any other JPEG), `"hdr-avif"` (an AVIF tagged PQ or HLG),
/// `"avif"` (any other AVIF, or one whose colour cannot be told from the bytes given) or
/// `"unknown"`.
///
/// Only the metadata at the start of the file is read, so the first 64 KB or so is normally
/// enough. A `"gain-map-jpeg"` answer is a promise by the file, not a guarantee: `convert`
/// still fails if the gain map itself is missing or unusable.
#[wasm_bindgen]
pub fn detect(input: &[u8]) -> String {
    if jpeg::is_jpeg(input) {
        if gainmap::declares_gain_map(input) {
            "gain-map-jpeg"
        } else {
            "jpeg"
        }
    } else if avif::is_avif(input) {
        if avif::is_hdr(input) == Some(true) {
            "hdr-avif"
        } else {
            "avif"
        }
    } else {
        "unknown"
    }
    .into()
}

/// The library version.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").into()
}
