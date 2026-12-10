//! AV1 bitstream helpers: split a temporal unit into OBUs and read the sequence header.
//!
//! Only what the MP4 writer needs: which OBUs to keep, and the handful of sequence header fields
//! that go into the `av1C` box. Section numbers refer to the AV1 bitstream specification.

use crate::error::{Result, err};

pub const OBU_SEQUENCE_HEADER: u8 = 1;
pub const OBU_TEMPORAL_DELIMITER: u8 = 2;
pub const OBU_FRAME_HEADER: u8 = 3;
pub const OBU_TILE_GROUP: u8 = 4;
pub const OBU_METADATA: u8 = 5;
pub const OBU_FRAME: u8 = 6;
pub const OBU_REDUNDANT_FRAME_HEADER: u8 = 7;
pub const OBU_TILE_LIST: u8 = 8;
pub const OBU_PADDING: u8 = 15;

/// One OBU inside a larger buffer.
#[derive(Debug, Clone, Copy)]
pub struct Obu<'a> {
    pub obu_type: u8,
    /// Header, optional extension byte, size field and payload: the OBU exactly as stored.
    pub bytes: &'a [u8],
    /// Just the payload.
    pub payload: &'a [u8],
    pub has_size_field: bool,
}

/// Splits a buffer of OBUs in the low-overhead format (section 5.2), where every OBU carries
/// its size, except possibly the last one, which then runs to the end of the buffer.
pub fn split_obus(data: &[u8]) -> Result<Vec<Obu<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let header = data[pos];
        if header & 0x80 != 0 {
            return Err(err!(
                Encode,
                "AV1 data is damaged: forbidden bit set in an OBU header at byte {pos}"
            ));
        }
        let obu_type = (header >> 3) & 0x0f;
        let has_extension = header & 0x04 != 0;
        let has_size_field = header & 0x02 != 0;
        let mut cursor = pos + 1 + usize::from(has_extension);
        let size = if has_size_field {
            let (value, next) = read_leb128(data, cursor).ok_or_else(|| {
                err!(Encode, "AV1 data is damaged: bad OBU size at byte {cursor}")
            })?;
            cursor = next;
            value
        } else {
            data.len().saturating_sub(cursor)
        };
        let end = cursor
            .checked_add(size)
            .filter(|&end| end <= data.len())
            .ok_or_else(|| {
                err!(
                    Encode,
                    "AV1 data is damaged: an OBU at byte {pos} runs past the end"
                )
            })?;
        out.push(Obu {
            obu_type,
            bytes: &data[pos..end],
            payload: &data[cursor..end],
            has_size_field,
        });
        pos = end;
    }
    Ok(out)
}

fn read_leb128(data: &[u8], mut pos: usize) -> Option<(usize, usize)> {
    let mut value: u64 = 0;
    for i in 0..8 {
        let byte = *data.get(pos)?;
        pos += 1;
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return usize::try_from(value).ok().map(|v| (v, pos));
        }
    }
    None
}

pub fn write_leb128(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Re-serialises an OBU so that it carries a size field, which MP4 samples and `av1C` require.
pub fn with_size_field(obu: &Obu<'_>, out: &mut Vec<u8>) {
    if obu.has_size_field {
        out.extend_from_slice(obu.bytes);
        return;
    }
    let header_len = obu.bytes.len() - obu.payload.len();
    out.push(obu.bytes[0] | 0x02);
    out.extend_from_slice(&obu.bytes[1..header_len]);
    write_leb128(obu.payload.len(), out);
    out.extend_from_slice(obu.payload);
}

/// The sequence header fields this library uses (section 5.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceHeader {
    pub seq_profile: u8,
    pub still_picture: bool,
    pub reduced_still_picture_header: bool,
    /// Level and tier of operating point 0.
    pub seq_level_idx: u8,
    pub seq_tier: u8,
    pub max_frame_width: u32,
    pub max_frame_height: u32,
    pub bit_depth: u8,
    pub monochrome: bool,
    pub color_description_present: bool,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub full_range: bool,
    pub subsampling_x: bool,
    pub subsampling_y: bool,
    pub chroma_sample_position: u8,
    pub film_grain_params_present: bool,
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn bits(&mut self, count: u32) -> Result<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            let byte = *self
                .data
                .get(self.pos >> 3)
                .ok_or_else(|| err!(Encode, "AV1 sequence header is truncated"))?;
            value = (value << 1) | u32::from((byte >> (7 - (self.pos & 7))) & 1);
            self.pos += 1;
        }
        Ok(value)
    }

    fn flag(&mut self) -> Result<bool> {
        Ok(self.bits(1)? == 1)
    }

    /// Variable-length unsigned value (section 4.10.3).
    fn uvlc(&mut self) -> Result<u32> {
        let mut leading_zeros = 0;
        while !self.flag()? {
            leading_zeros += 1;
            if leading_zeros > 32 {
                return Err(err!(Encode, "AV1 sequence header is damaged"));
            }
        }
        if leading_zeros >= 32 {
            return Ok(u32::MAX);
        }
        Ok(self.bits(leading_zeros)? + ((1u32 << leading_zeros) - 1))
    }
}

pub fn parse_sequence_header(payload: &[u8]) -> Result<SequenceHeader> {
    let mut r = BitReader {
        data: payload,
        pos: 0,
    };
    let seq_profile = r.bits(3)? as u8;
    let still_picture = r.flag()?;
    let reduced_still_picture_header = r.flag()?;
    let mut seq_level_idx = 0;
    let mut seq_tier = 0;
    if reduced_still_picture_header {
        seq_level_idx = r.bits(5)? as u8;
    } else {
        let mut decoder_model_info_present = false;
        let mut buffer_delay_length = 0;
        if r.flag()? {
            // timing_info
            r.bits(32)?;
            r.bits(32)?;
            if r.flag()? {
                r.uvlc()?;
            }
            decoder_model_info_present = r.flag()?;
            if decoder_model_info_present {
                buffer_delay_length = r.bits(5)? + 1;
                r.bits(32)?;
                r.bits(5)?;
                r.bits(5)?;
            }
        }
        let initial_display_delay_present = r.flag()?;
        let operating_points = r.bits(5)? + 1;
        for point in 0..operating_points {
            r.bits(12)?;
            let level = r.bits(5)? as u8;
            let tier = if level > 7 { r.bits(1)? as u8 } else { 0 };
            if point == 0 {
                seq_level_idx = level;
                seq_tier = tier;
            }
            if decoder_model_info_present && r.flag()? {
                r.bits(buffer_delay_length)?;
                r.bits(buffer_delay_length)?;
                r.bits(1)?;
            }
            if initial_display_delay_present && r.flag()? {
                r.bits(4)?;
            }
        }
    }
    let width_bits = r.bits(4)? + 1;
    let height_bits = r.bits(4)? + 1;
    let max_frame_width = r.bits(width_bits)? + 1;
    let max_frame_height = r.bits(height_bits)? + 1;
    if !reduced_still_picture_header && r.flag()? {
        // frame_id_numbers_present
        r.bits(4)?;
        r.bits(3)?;
    }
    r.bits(3)?; // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter
    if !reduced_still_picture_header {
        r.bits(4)?; // interintra, masked compound, warped motion, dual filter
        let enable_order_hint = r.flag()?;
        if enable_order_hint {
            r.bits(2)?; // jnt_comp, ref_frame_mvs
        }
        let seq_force_screen_content_tools = if r.flag()? { 2 } else { r.bits(1)? };
        if seq_force_screen_content_tools > 0 && !r.flag()? {
            r.bits(1)?; // seq_force_integer_mv
        }
        if enable_order_hint {
            r.bits(3)?;
        }
    }
    r.bits(3)?; // superres, cdef, restoration

    // color_config (section 5.5.2)
    let high_bitdepth = r.flag()?;
    let bit_depth = if seq_profile == 2 && high_bitdepth {
        if r.flag()? { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    let monochrome = if seq_profile == 1 { false } else { r.flag()? };
    let color_description_present = r.flag()?;
    let (color_primaries, transfer_characteristics, matrix_coefficients) =
        if color_description_present {
            (r.bits(8)? as u8, r.bits(8)? as u8, r.bits(8)? as u8)
        } else {
            (2, 2, 2)
        };
    let full_range;
    let mut subsampling_x = true;
    let mut subsampling_y = true;
    let mut chroma_sample_position = 0;
    if monochrome {
        full_range = r.flag()?;
    } else if (
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
    ) == (1, 13, 0)
    {
        full_range = true;
        subsampling_x = false;
        subsampling_y = false;
    } else {
        full_range = r.flag()?;
        match seq_profile {
            0 => {}
            1 => {
                subsampling_x = false;
                subsampling_y = false;
            }
            _ => {
                if bit_depth == 12 {
                    subsampling_x = r.flag()?;
                    subsampling_y = if subsampling_x { r.flag()? } else { false };
                } else {
                    subsampling_y = false;
                }
            }
        }
        if subsampling_x && subsampling_y {
            chroma_sample_position = r.bits(2)? as u8;
        }
    }
    if !monochrome {
        r.bits(1)?; // separate_uv_delta_q
    }
    let film_grain_params_present = r.flag()?;

    Ok(SequenceHeader {
        seq_profile,
        still_picture,
        reduced_still_picture_header,
        seq_level_idx,
        seq_tier,
        max_frame_width,
        max_frame_height,
        bit_depth,
        monochrome,
        color_description_present,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        full_range,
        subsampling_x,
        subsampling_y,
        chroma_sample_position,
        film_grain_params_present,
    })
}

/// What goes into an MP4 for one AV1 frame.
pub struct Av1Sample {
    pub sequence_header: SequenceHeader,
    /// The sequence header OBU, with a size field, for the `av1C` box.
    pub sequence_header_obu: Vec<u8>,
    /// The sample: the temporal unit without temporal delimiters or padding, every OBU sized.
    pub sample: Vec<u8>,
}

/// Turns the OBUs an encoder (or an AVIF item) gives into an MP4 sample, following
/// "AV1 Codec ISO Media File Format Binding" section 2.4: no temporal delimiters, no padding or
/// tile lists, and every OBU with a size field.
pub fn prepare_sample(temporal_unit: &[u8]) -> Result<Av1Sample> {
    let obus = split_obus(temporal_unit)?;
    let mut sequence_header = None;
    let mut sequence_header_obu = Vec::new();
    let mut sample = Vec::with_capacity(temporal_unit.len() + 8);
    let mut has_frame = false;
    for obu in &obus {
        match obu.obu_type {
            OBU_TEMPORAL_DELIMITER | OBU_PADDING | OBU_TILE_LIST | OBU_REDUNDANT_FRAME_HEADER => {
                continue;
            }
            OBU_SEQUENCE_HEADER => {
                if sequence_header.is_none() {
                    sequence_header = Some(parse_sequence_header(obu.payload)?);
                    with_size_field(obu, &mut sequence_header_obu);
                }
            }
            OBU_FRAME | OBU_FRAME_HEADER => has_frame = true,
            _ => {}
        }
        with_size_field(obu, &mut sample);
    }
    let sequence_header =
        sequence_header.ok_or_else(|| err!(Encode, "the AV1 data has no sequence header"))?;
    if !has_frame {
        return Err(err!(Encode, "the AV1 data has no frame"));
    }
    Ok(Av1Sample {
        sequence_header,
        sequence_header_obu,
        sample,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sequence header written by rav1e 0.8.1 for a 640x480 10-bit 4:2:0 still, BT.2020 PQ, limited range.
    const RAV1E_STILL: [u8; 10] = [0x1f, 0xe6, 0x27, 0xfe, 0xf9, 0x54, 0x24, 0x40, 0x24, 0x50];

    #[test]
    fn parses_a_reduced_still_picture_sequence_header() {
        let header = parse_sequence_header(&RAV1E_STILL).unwrap();
        assert_eq!(header.seq_profile, 0);
        assert!(header.still_picture);
        assert!(header.reduced_still_picture_header);
        assert_eq!(header.seq_level_idx, 31);
        assert_eq!(
            (header.max_frame_width, header.max_frame_height),
            (640, 480)
        );
        assert_eq!(header.bit_depth, 10);
        assert!(!header.monochrome);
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
    }

    #[test]
    fn truncated_sequence_header_is_an_error() {
        assert!(parse_sequence_header(&RAV1E_STILL[..4]).is_err());
    }

    #[test]
    fn splits_obus_and_drops_temporal_delimiters() {
        // temporal delimiter, sequence header, a fake 3-byte frame OBU
        let mut unit = vec![0x12, 0x00, 0x0a, RAV1E_STILL.len() as u8];
        unit.extend_from_slice(&RAV1E_STILL);
        unit.extend_from_slice(&[0x32, 0x03, 0xaa, 0xbb, 0xcc]);
        let obus = split_obus(&unit).unwrap();
        assert_eq!(
            obus.iter().map(|o| o.obu_type).collect::<Vec<_>>(),
            vec![2, 1, 6]
        );

        let sample = prepare_sample(&unit).unwrap();
        assert_eq!(sample.sample, &unit[2..]);
        assert_eq!(
            sample.sequence_header_obu,
            &unit[2..2 + 2 + RAV1E_STILL.len()]
        );
    }

    #[test]
    fn adds_a_size_field_to_a_last_obu_without_one() {
        let mut unit = vec![0x0a, RAV1E_STILL.len() as u8];
        unit.extend_from_slice(&RAV1E_STILL);
        unit.extend_from_slice(&[0x30, 0xaa, 0xbb, 0xcc]); // frame OBU, no size field
        let sample = prepare_sample(&unit).unwrap();
        assert_eq!(
            &sample.sample[sample.sample.len() - 5..],
            &[0x32, 0x03, 0xaa, 0xbb, 0xcc]
        );
    }

    #[test]
    fn leb128_round_trips() {
        for value in [0usize, 1, 127, 128, 300, 16_383, 16_384, 5_000_000] {
            let mut bytes = Vec::new();
            write_leb128(value, &mut bytes);
            assert_eq!(read_leb128(&bytes, 0), Some((value, bytes.len())));
        }
    }

    #[test]
    fn an_obu_running_past_the_end_is_an_error() {
        assert!(split_obus(&[0x32, 0x09, 0x00]).is_err());
    }
}
