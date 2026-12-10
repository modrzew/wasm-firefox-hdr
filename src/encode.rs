//! Encodes one 10-bit 4:2:0 frame to AV1 with libaom, single-threaded.
//!
//! libaom is C: `build.rs` compiles it from `third_party/aom`, with `c/encode.c` as the entry
//! point and `c/libc` as its C library (see `src/libc.rs`). Everything here is the same on every
//! target, so native and wasm builds produce the same bytes.

use crate::error::{Result, err};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Mutex;

/// A 10-bit 4:2:0 picture: BT.2020 non-constant-luminance Y'CbCr, PQ, limited range.
/// Width and height are even; the chroma planes are half size in both directions.
#[derive(Debug, Clone, PartialEq)]
pub struct Planes {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u16>,
    pub u: Vec<u16>,
    pub v: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncodeOptions {
    /// libaom's `cpu-used` in all-intra mode: 0 (slowest, smallest file) to 9 (fastest).
    pub speed: u8,
    /// libaom's `cq-level`: 0 (best, largest) to 63. The AV1 quantizer index is about four times
    /// this.
    pub cq_level: u8,
    /// Mark the stream as a still picture (`still_picture` and `reduced_still_picture_header`
    /// in the sequence header), as AVIF encoders do. Off by default: an ordinary one-frame
    /// video stream is what video decoders are built for.
    pub still_picture: bool,
}

pub const MAX_SPEED: u8 = 9;
pub const MAX_CQ_LEVEL: u8 = 63;

unsafe extern "C" {
    fn hdr_aom_encode(
        y: *const u16,
        u: *const u16,
        v: *const u16,
        width: c_int,
        height: c_int,
        cpu_used: c_int,
        cq_level: c_int,
        still_picture: c_int,
        out: *mut *mut u8,
        out_len: *mut usize,
        message: *mut c_char,
        message_size: usize,
    ) -> c_int;
    fn hdr_aom_version() -> *const c_char;
}

/// libaom's lazily built tables are not guarded for use from several threads at once (it is
/// built without threads), so native callers such as parallel tests take turns.
static ENCODER: Mutex<()> = Mutex::new(());

/// The libaom version, such as "3.15.3".
pub fn libaom_version() -> String {
    crate::libc::install();
    // SAFETY: libaom returns a static NUL-terminated string.
    let version = unsafe { CStr::from_ptr(hdr_aom_version()) };
    version.to_string_lossy().trim_start_matches('v').to_owned()
}

/// Encodes the picture as a single key frame and returns the temporal unit (a sequence of OBUs).
/// The AV1 level is the lowest whose picture-size limits fit the frame (libaom's choice).
pub fn encode_av1(planes: &Planes, options: &EncodeOptions) -> Result<Vec<u8>> {
    let (width, height) = (planes.width, planes.height);
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(err!(
            Encode,
            "frame size {width}x{height} must be even and not empty"
        ));
    }
    if width > 65_536 || height > 65_536 {
        return Err(err!(Encode, "frame size {width}x{height} is too large"));
    }
    let (chroma_width, chroma_height) = (width / 2, height / 2);
    if planes.y.len() != width * height
        || planes.u.len() != chroma_width * chroma_height
        || planes.v.len() != chroma_width * chroma_height
    {
        return Err(err!(
            Encode,
            "plane sizes do not match a {width}x{height} 4:2:0 frame"
        ));
    }
    if options.speed > MAX_SPEED || options.cq_level > MAX_CQ_LEVEL {
        return Err(err!(
            Encode,
            "speed {} or cq level {} out of range",
            options.speed,
            options.cq_level
        ));
    }

    let _turn = ENCODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    crate::libc::install();
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len = 0usize;
    let mut message = [0 as c_char; 256];
    // SAFETY: the planes were checked against the frame size above, the output pointers are
    // valid, and the message buffer's size is passed with it.
    let status = unsafe {
        hdr_aom_encode(
            planes.y.as_ptr(),
            planes.u.as_ptr(),
            planes.v.as_ptr(),
            width as c_int,
            height as c_int,
            c_int::from(options.speed),
            c_int::from(options.cq_level),
            c_int::from(options.still_picture),
            &mut out,
            &mut out_len,
            message.as_mut_ptr(),
            message.len(),
        )
    };
    if status != 0 {
        // SAFETY: the C side always NUL-terminates the message on failure.
        let message = unsafe { CStr::from_ptr(message.as_ptr()) }.to_string_lossy();
        return Err(err!(Encode, "the AV1 encoder failed: {message}"));
    }
    // SAFETY: on success `out` holds `out_len` bytes allocated by the C library, which are
    // copied and then given back to it.
    let unit = unsafe {
        let unit = std::slice::from_raw_parts(out, out_len).to_vec();
        crate::libc::c_free(out.cast::<c_void>());
        unit
    };
    Ok(unit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obu::{
        OBU_FRAME, OBU_SEQUENCE_HEADER, SequenceHeader, parse_sequence_header, split_obus,
    };

    fn grey_frame(width: usize, height: usize) -> Planes {
        Planes {
            width,
            height,
            y: (0..width * height)
                .map(|i| 300 + (i % width % 700) as u16)
                .collect(),
            u: vec![512; width * height / 4],
            v: vec![512; width * height / 4],
        }
    }

    const FAST: EncodeOptions = EncodeOptions {
        speed: 9,
        cq_level: 20,
        still_picture: false,
    };

    fn header(data: &[u8]) -> SequenceHeader {
        let obus = split_obus(data).unwrap();
        let header = obus
            .iter()
            .find(|o| o.obu_type == OBU_SEQUENCE_HEADER)
            .expect("sequence header");
        parse_sequence_header(header.payload).unwrap()
    }

    #[test]
    fn encodes_an_ordinary_video_key_frame_tagged_bt2020_pq() {
        let data = encode_av1(&grey_frame(64, 48), &FAST).unwrap();
        let header = header(&data);
        assert!(!header.still_picture);
        assert!(!header.reduced_still_picture_header);
        assert_eq!(header.seq_profile, 0);
        assert_eq!(header.bit_depth, 10);
        assert_eq!((header.max_frame_width, header.max_frame_height), (64, 48));
        assert_eq!(
            (
                header.color_primaries,
                header.transfer_characteristics,
                header.matrix_coefficients
            ),
            (9, 16, 9)
        );
        assert!(!header.full_range);
        assert!(header.subsampling_x && header.subsampling_y);
        assert_eq!((header.seq_level_idx, header.seq_tier), (0, 0));
        assert!(
            split_obus(&data)
                .unwrap()
                .iter()
                .any(|o| o.obu_type == OBU_FRAME)
        );
    }

    #[test]
    fn the_level_is_the_lowest_whose_picture_size_fits() {
        // Level 2.0 allows 147 456 pixels (512x288), 2.1 allows 278 784.
        let level = |w, h| header(&encode_av1(&grey_frame(w, h), &FAST).unwrap()).seq_level_idx;
        assert_eq!(level(512, 288), 0);
        assert_eq!(level(514, 288), 1);
        // Within the pixel count of 2.0 but wider than its 2048-pixel limit.
        assert_eq!(level(2050, 16), 1);
    }

    #[test]
    fn still_picture_option_sets_the_still_flags() {
        let options = EncodeOptions {
            still_picture: true,
            ..FAST
        };
        let header = header(&encode_av1(&grey_frame(64, 48), &options).unwrap());
        assert!(header.still_picture && header.reduced_still_picture_header);
    }

    #[test]
    fn same_input_same_bytes() {
        let planes = grey_frame(96, 64);
        assert_eq!(
            encode_av1(&planes, &FAST).unwrap(),
            encode_av1(&planes, &FAST).unwrap()
        );
    }

    #[test]
    fn odd_sizes_wrong_plane_lengths_and_bad_settings_are_rejected() {
        let mut planes = grey_frame(64, 48);
        planes.width = 63;
        assert!(encode_av1(&planes, &FAST).is_err());
        let mut planes = grey_frame(64, 48);
        planes.u.pop();
        assert!(encode_av1(&planes, &FAST).is_err());
        // libaom refuses samples that do not fit in 10 bits.
        let mut planes = grey_frame(64, 48);
        planes.y[0] = 1024;
        assert!(encode_av1(&planes, &FAST).is_err());
        let planes = grey_frame(64, 48);
        let slow = EncodeOptions { speed: 10, ..FAST };
        assert!(encode_av1(&planes, &slow).is_err());
        let coarse = EncodeOptions {
            cq_level: 64,
            ..FAST
        };
        assert!(encode_av1(&planes, &coarse).is_err());
    }

    #[test]
    fn reports_the_libaom_version() {
        assert_eq!(libaom_version(), "3.15.3");
    }
}
