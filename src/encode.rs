//! Encodes one 10-bit 4:2:0 frame to AV1 with rav1e, single-threaded.

use crate::error::{Result, err};
use rav1e::prelude::*;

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
    /// 0 (slowest) to 10 (fastest). 10 is this library's own fast profile; 0 to 9 are rav1e's
    /// presets unchanged. See [`apply_fast_profile`].
    pub speed: u8,
    /// AV1 quantizer index, 1 (best) to 255 (worst).
    pub quantizer: u8,
    /// Mark the stream as a still picture (`still_picture` and `reduced_still_picture_header`
    /// in the sequence header), as AVIF encoders do. Off by default: an ordinary one-frame
    /// video stream is what video decoders are built for.
    pub still_picture: bool,
}

/// What speed 10 means here: rav1e's fastest preset, with four further changes that were
/// measured on a detailed 2560x1706 photo (single thread, no SIMD assembly, as in wasm):
///
/// | change                                   | encode time | size  | luma PSNR |
/// |------------------------------------------|-------------|-------|-----------|
/// | rav1e preset 10 as is                    | 3.0 s       | 328 K | 47.5 dB   |
/// | + tune for PSNR, not "psychovisual"      | 2.1 s       | 299 K | 47.0 dB   |
/// | + no CDEF filter                         | 1.35 s      | 299 K | 47.0 dB   |
/// | + no fine directional intra prediction   | 1.1 s       | 301 K | 47.0 dB   |
/// | + 16x16 blocks instead of 32x32          | 1.1 s       | 271 K | 47.5 dB   |
///
/// (all at quantizer 60). The psychovisual tuning makes rav1e measure distortion on
/// reconstructed pixels, so every candidate costs an inverse transform; at the quality used
/// here, where the result is within half a decibel either way, that is time badly spent. CDEF
/// removes ringing that hardly exists at this quality.
fn apply_fast_profile(config: &mut EncoderConfig) {
    config.tune = Tune::Psnr;
    config.speed_settings.cdef = false;
    config.speed_settings.prediction.fine_directional_intra = false;
    config.speed_settings.partition.partition_range =
        PartitionRange::new(BlockSize::BLOCK_16X16, BlockSize::BLOCK_16X16);
}

/// The lowest AV1 level whose picture-size limits fit the frame (AV1 specification, annex A.3).
/// The bitrate limits of a level are not checked: one frame has no meaningful bitrate.
pub fn level_for(width: usize, height: usize) -> u8 {
    // (seq_level_idx, MaxPicSize, MaxHSize, MaxVSize)
    const LEVELS: [(u8, usize, usize, usize); 7] = [
        (0, 147_456, 2048, 1152),      // 2.0
        (1, 278_784, 2816, 1584),      // 2.1
        (4, 665_856, 4352, 2448),      // 3.0
        (5, 1_065_024, 5504, 3096),    // 3.1
        (8, 2_359_296, 6144, 3456),    // 4.0
        (12, 8_912_896, 8192, 4352),   // 5.0
        (16, 35_651_584, 16384, 8704), // 6.0
    ];
    LEVELS
        .iter()
        .find(|&&(_, pixels, w, h)| width * height <= pixels && width <= w && height <= h)
        .map_or(31, |&(level, ..)| level)
}

/// Encodes the picture as a single key frame and returns the temporal unit (a sequence of OBUs).
pub fn encode_av1(planes: &Planes, options: &EncodeOptions) -> Result<Vec<u8>> {
    let (width, height) = (planes.width, planes.height);
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(err!(
            Encode,
            "frame size {width}x{height} must be even and not empty"
        ));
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

    let speed = options.speed.min(10);
    let mut config = EncoderConfig::with_speed_preset(speed);
    if speed == 10 {
        apply_fast_profile(&mut config);
    }
    config.width = width;
    config.height = height;
    config.bit_depth = 10;
    config.chroma_sampling = ChromaSampling::Cs420;
    config.chroma_sample_position = ChromaSamplePosition::Unknown;
    config.pixel_range = PixelRange::Limited;
    config.color_description = Some(ColorDescription {
        color_primaries: ColorPrimaries::BT2020,
        transfer_characteristics: TransferCharacteristics::SMPTE2084,
        matrix_coefficients: MatrixCoefficients::BT2020NCL,
    });
    config.level_idx = Some(level_for(width, height));
    config.still_picture = options.still_picture;
    config.quantizer = usize::from(options.quantizer.max(1));
    config.min_quantizer = 0;
    config.bitrate = 0;
    // One key frame, nothing to look ahead to.
    config.low_latency = true;
    config.min_key_frame_interval = 1;
    config.max_key_frame_interval = 1;
    config.speed_settings.rdo_lookahead_frames = 1;
    config.speed_settings.scene_detection_mode = SceneDetectionSpeed::None;

    let mut context: Context<u16> = Config::new()
        .with_encoder_config(config)
        .with_threads(1)
        .new_context()
        .map_err(|e| err!(Encode, "the AV1 encoder rejected its configuration: {e}"))?;

    let mut frame = context.new_frame();
    for (plane, (source, plane_width)) in frame.planes.iter_mut().zip([
        (&planes.y, width),
        (&planes.u, chroma_width),
        (&planes.v, chroma_width),
    ]) {
        for (row, source_row) in plane.rows_iter_mut().zip(source.chunks_exact(plane_width)) {
            row[..plane_width].copy_from_slice(source_row);
        }
    }

    context
        .send_frame(frame)
        .map_err(|e| err!(Encode, "the AV1 encoder refused the frame: {e}"))?;
    context.flush();

    let mut output = Vec::new();
    loop {
        match context.receive_packet() {
            Ok(packet) => output.extend_from_slice(&packet.data),
            Err(EncoderStatus::Encoded) => {}
            Err(EncoderStatus::LimitReached) => break,
            Err(e) => return Err(err!(Encode, "the AV1 encoder failed: {e}")),
        }
    }
    if output.is_empty() {
        return Err(err!(Encode, "the AV1 encoder produced no data"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obu::{OBU_FRAME, OBU_SEQUENCE_HEADER, parse_sequence_header, split_obus};

    fn grey_frame(width: usize, height: usize) -> Planes {
        Planes {
            width,
            height,
            y: (0..width * height)
                .map(|i| 300 + (i % width) as u16)
                .collect(),
            u: vec![512; width * height / 4],
            v: vec![512; width * height / 4],
        }
    }

    #[test]
    fn levels_follow_picture_size() {
        assert_eq!(level_for(640, 480), 4); // 3.0: too many pixels for 2.1
        assert_eq!(level_for(800, 1200), 5); // 3.1
        assert_eq!(level_for(1920, 1080), 8); // 4.0
        assert_eq!(level_for(2560, 1706), 12); // 5.0
        assert_eq!(level_for(3840, 2160), 12);
        assert_eq!(level_for(8190, 4352), 16); // 6.0: too many pixels for 5.0
        assert_eq!(level_for(256, 144), 0); // 2.0
    }

    #[test]
    fn encodes_an_ordinary_video_key_frame_tagged_bt2020_pq() {
        let planes = grey_frame(64, 48);
        let data = encode_av1(
            &planes,
            &EncodeOptions {
                speed: 10,
                quantizer: 80,
                still_picture: false,
            },
        )
        .unwrap();
        let obus = split_obus(&data).unwrap();
        let header = obus
            .iter()
            .find(|o| o.obu_type == OBU_SEQUENCE_HEADER)
            .expect("sequence header");
        let header = parse_sequence_header(header.payload).unwrap();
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
        assert_eq!(header.seq_level_idx, 0);
        assert!(obus.iter().any(|o| o.obu_type == OBU_FRAME));
    }

    #[test]
    fn still_picture_option_sets_the_still_flags() {
        let planes = grey_frame(64, 48);
        let data = encode_av1(
            &planes,
            &EncodeOptions {
                speed: 10,
                quantizer: 80,
                still_picture: true,
            },
        )
        .unwrap();
        let obus = split_obus(&data).unwrap();
        let header = obus
            .iter()
            .find(|o| o.obu_type == OBU_SEQUENCE_HEADER)
            .unwrap();
        let header = parse_sequence_header(header.payload).unwrap();
        assert!(header.still_picture && header.reduced_still_picture_header);
    }

    #[test]
    fn odd_sizes_and_wrong_plane_lengths_are_rejected() {
        let mut planes = grey_frame(64, 48);
        planes.width = 63;
        assert!(
            encode_av1(
                &planes,
                &EncodeOptions {
                    speed: 10,
                    quantizer: 80,
                    still_picture: false
                }
            )
            .is_err()
        );
        let mut planes = grey_frame(64, 48);
        planes.u.pop();
        assert!(
            encode_av1(
                &planes,
                &EncodeOptions {
                    speed: 10,
                    quantizer: 80,
                    still_picture: false
                }
            )
            .is_err()
        );
    }
}
