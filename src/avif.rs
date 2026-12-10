//! Re-wraps an HDR AVIF still as a one-frame MP4 video without re-encoding it.
//!
//! An AVIF holds its picture as an AV1 frame in an `mdat` box, described by an item in the
//! `meta` box (ISO/IEC 23008-12, HEIF). This module finds the primary item, takes its AV1 data
//! and codec properties, and hands them to the MP4 writer. Pixels are not touched, so whatever
//! the AVIF's encoder chose (bit depth, chroma format, range, still-picture flags) is kept, and
//! anything Firefox's HDR video path dislikes about it is reported as a warning.

use crate::error::{Result, err};
use crate::mp4::{BoxRef, ContentLightLevel, Nclx, VideoTrack, boxes, find_box, write_mp4};
use crate::obu::{Av1Sample, prepare_sample};
use crate::render::MAX_DIMENSION;

/// What was found in the AVIF.
#[derive(Debug, Clone, PartialEq)]
pub struct RemuxInfo {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    /// "pq" or "hlg".
    pub transfer: &'static str,
    pub color_primaries: u16,
    pub matrix_coefficients: u16,
    pub full_range: bool,
    /// "4:2:0", "4:2:2", "4:4:4" or "4:0:0".
    pub chroma: &'static str,
    pub still_picture: bool,
    pub warnings: Vec<String>,
}

impl RemuxInfo {
    /// The report as a JSON object, for the JavaScript side.
    pub fn to_json(&self, mux_ms: f64) -> String {
        use crate::convert::{json_number, json_string};
        format!(
            "{{\"input\":\"hdr-avif\",\"width\":{},\"height\":{},\"bitDepth\":{},\"transfer\":{},\"colourPrimaries\":{},\"matrixCoefficients\":{},\"fullRange\":{},\"chroma\":{},\"stillPicture\":{},\"warnings\":[{}],\"timings\":{{\"decodeMs\":0,\"renderMs\":0,\"encodeMs\":0,\"muxMs\":{}}}}}",
            self.width,
            self.height,
            self.bit_depth,
            json_string(self.transfer),
            self.color_primaries,
            self.matrix_coefficients,
            self.full_range,
            json_string(self.chroma),
            self.still_picture,
            self.warnings
                .iter()
                .map(|w| json_string(w))
                .collect::<Vec<_>>()
                .join(","),
            json_number(mux_ms)
        )
    }
}

pub struct Remuxed {
    pub mp4: Vec<u8>,
    pub info: RemuxInfo,
}

/// True if the file starts with an `ftyp` box that names an AVIF brand.
pub fn is_avif(file: &[u8]) -> bool {
    let Some(ftyp) = boxes(file).next().filter(|b| &b.name == b"ftyp") else {
        return false;
    };
    // Major brand, minor version (skipped), then compatible brands.
    ftyp.body
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .any(|(i, brand)| i != 1 && (brand == b"avif" || brand == b"avis"))
}

fn be(data: &[u8], at: usize, size: usize) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(size)?)?;
    Some(
        bytes
            .iter()
            .fold(0u64, |value, &b| value << 8 | u64::from(b)),
    )
}

/// Version and body (after version and flags) of a full box.
fn full_box<'a>(b: &BoxRef<'a>) -> Option<(u8, u32, &'a [u8])> {
    let flags = be(b.body, 1, 3)? as u32;
    Some((*b.body.first()?, flags, b.body.get(4..)?))
}

struct Item<'a> {
    /// The item's bytes: extents joined.
    data: Vec<u8>,
    properties: Vec<BoxRef<'a>>,
}

/// Finds the primary item of the `meta` box: its type must be `av01`, stored in this file.
fn primary_item(file: &[u8]) -> Result<Item<'_>> {
    let damaged = || err!(InvalidAvif, "the AVIF structure is damaged");
    let meta =
        find_box(file, b"meta").ok_or_else(|| err!(InvalidAvif, "the AVIF has no meta box"))?;
    let (_, _, meta_body) = full_box(&meta).ok_or_else(damaged)?;

    let id = match find_box(meta_body, b"pitm").as_ref().and_then(full_box) {
        Some((0, _, body)) => be(body, 0, 2),
        Some((_, _, body)) => be(body, 0, 4),
        None => Some(1),
    }
    .ok_or_else(damaged)?;

    // Item type.
    if let Some((version, _, body)) = find_box(meta_body, b"iinf").as_ref().and_then(full_box) {
        let entries = body
            .get(if version == 0 { 2 } else { 4 }..)
            .ok_or_else(damaged)?;
        for infe in boxes(entries).filter(|b| &b.name == b"infe") {
            let Some((version, _, body)) = full_box(&infe) else {
                continue;
            };
            let (item_id, type_at) = match version {
                2 => (be(body, 0, 2), 4),
                3 => (be(body, 0, 4), 6),
                _ => continue,
            };
            if item_id == Some(id) {
                let item_type = body.get(type_at..type_at + 4).ok_or_else(damaged)?;
                if item_type == b"grid" {
                    return Err(err!(
                        NotHdrAvif,
                        "the AVIF is a grid of tiles; only a single AV1 frame can be re-wrapped"
                    ));
                }
                if item_type != b"av01" {
                    return Err(err!(
                        NotHdrAvif,
                        "the AVIF's primary item is '{}', not an AV1 frame",
                        String::from_utf8_lossy(item_type)
                    ));
                }
            }
        }
    }

    // Item location.
    let (version, _, body) = find_box(meta_body, b"iloc")
        .as_ref()
        .and_then(full_box)
        .ok_or_else(|| err!(InvalidAvif, "the AVIF has no item locations (iloc)"))?;
    let sizes = be(body, 0, 2).ok_or_else(damaged)?;
    let (offset_size, length_size) = ((sizes >> 12) as usize & 15, (sizes >> 8) as usize & 15);
    let (base_offset_size, index_size) = (
        (sizes >> 4) as usize & 15,
        if version > 0 { sizes as usize & 15 } else { 0 },
    );
    let id_size = if version < 2 { 2 } else { 4 };
    let count = be(body, 2, id_size).ok_or_else(damaged)?;
    let mut at = 2 + id_size;
    let mut data = None;
    for _ in 0..count {
        let item_id = be(body, at, id_size).ok_or_else(damaged)?;
        at += id_size;
        let mut construction_method = 0;
        if version > 0 {
            construction_method = be(body, at, 2).ok_or_else(damaged)? & 15;
            at += 2;
        }
        at += 2; // data reference index
        let base_offset = be(body, at, base_offset_size).ok_or_else(damaged)?;
        at += base_offset_size;
        let extents = be(body, at, 2).ok_or_else(damaged)?;
        at += 2;
        let mut bytes = Vec::new();
        for _ in 0..extents {
            at += index_size;
            let offset = be(body, at, offset_size).ok_or_else(damaged)?;
            at += offset_size;
            let length = be(body, at, length_size).ok_or_else(damaged)?;
            at += length_size;
            if item_id == id {
                if construction_method != 0 {
                    return Err(err!(
                        NotHdrAvif,
                        "the AVIF's frame is not stored as plain file data (construction method {construction_method})"
                    ));
                }
                let start = usize::try_from(base_offset + offset).map_err(|_| damaged())?;
                // A zero length means "to the end of the file".
                let end = if length == 0 {
                    file.len()
                } else {
                    start.saturating_add(length as usize)
                };
                bytes.extend_from_slice(file.get(start..end).ok_or_else(|| {
                    err!(
                        InvalidAvif,
                        "the AVIF's frame data runs past the end of the file"
                    )
                })?);
            }
        }
        if item_id == id {
            data = Some(bytes);
        }
    }
    let data = data.ok_or_else(|| {
        err!(
            InvalidAvif,
            "the AVIF does not say where its primary item is stored"
        )
    })?;

    // Properties associated with the item.
    let mut properties = Vec::new();
    if let Some(iprp) = find_box(meta_body, b"iprp") {
        let all: Vec<BoxRef<'_>> = find_box(iprp.body, b"ipco")
            .map(|b| boxes(b.body).collect())
            .unwrap_or_default();
        if let Some((version, flags, body)) =
            find_box(iprp.body, b"ipma").as_ref().and_then(full_box)
        {
            let entries = be(body, 0, 4).ok_or_else(damaged)?;
            let id_size = if version < 1 { 2 } else { 4 };
            let index_size = if flags & 1 == 1 { 2 } else { 1 };
            let mut at = 4;
            for _ in 0..entries {
                let item_id = be(body, at, id_size).ok_or_else(damaged)?;
                at += id_size;
                let associations = be(body, at, 1).ok_or_else(damaged)?;
                at += 1;
                for _ in 0..associations {
                    let value = be(body, at, index_size).ok_or_else(damaged)?;
                    at += index_size;
                    // The top bit says "essential"; the rest is a 1-based index into ipco.
                    let index = (value & if index_size == 2 { 0x7fff } else { 0x7f }) as usize;
                    if item_id == id && index >= 1 {
                        properties.extend(all.get(index - 1).copied());
                    }
                }
            }
        }
    }
    Ok(Item { data, properties })
}

/// Re-wraps an HDR AVIF still as a one-frame MP4.
pub fn remux(file: &[u8], duration_ms: u32) -> Result<Remuxed> {
    if !is_avif(file) {
        return Err(err!(UnknownFormat, "the input is not an AVIF"));
    }
    let item = primary_item(file)?;
    let av1: Av1Sample = prepare_sample(&item.data).map_err(|e| {
        err!(
            InvalidAvif,
            "the AVIF's AV1 data cannot be read: {}",
            e.message
        )
    })?;
    let header = &av1.sequence_header;
    let property = |name: &[u8; 4]| item.properties.iter().find(|p| &p.name == name);
    let mut warnings = Vec::new();

    // Colour: the nclx colr property wins over the bitstream, as HEIF says. (A file may also
    // carry an ICC profile in a second colr box; that one is skipped.)
    let from_stream = Nclx {
        color_primaries: u16::from(header.color_primaries),
        transfer_characteristics: u16::from(header.transfer_characteristics),
        matrix_coefficients: u16::from(header.matrix_coefficients),
        full_range: header.full_range,
    };
    let from_colr = item
        .properties
        .iter()
        .filter(|p| &p.name == b"colr")
        .find_map(|colr| {
            (colr.body.get(0..4) == Some(b"nclx")).then_some(())?;
            Some(Nclx {
                color_primaries: be(colr.body, 4, 2)? as u16,
                transfer_characteristics: be(colr.body, 6, 2)? as u16,
                matrix_coefficients: be(colr.body, 8, 2)? as u16,
                full_range: colr.body.get(10)? & 0x80 != 0,
            })
        });
    let colour = from_colr.unwrap_or(from_stream);
    if from_colr.is_some() && header.color_description_present && from_colr != Some(from_stream) {
        warnings.push(format!(
            "the AVIF's colr box ({}/{}/{}) and its AV1 sequence header ({}/{}/{}) disagree; the MP4 repeats the colr box, but a player may believe the stream",
            colour.color_primaries, colour.transfer_characteristics, colour.matrix_coefficients,
            from_stream.color_primaries, from_stream.transfer_characteristics, from_stream.matrix_coefficients
        ));
    }
    let transfer = match colour.transfer_characteristics {
        16 => "pq",
        18 => "hlg",
        other => {
            return Err(err!(
                NotHdrAvif,
                "the AVIF is not HDR: its transfer function is code {other}, not PQ (16) or HLG (18)"
            ));
        }
    };

    // Orientation and cropping are properties in an AVIF. A video would need them baked in.
    for (name, what) in [
        (b"irot", "rotated"),
        (b"imir", "mirrored"),
        (b"clap", "cropped"),
    ] {
        if property(name).is_some() {
            return Err(err!(
                Unsupported,
                "the AVIF is {what} by a property ('{}'); showing it as video would need the pixels re-encoded",
                String::from_utf8_lossy(name)
            ));
        }
    }

    let (width, height) = property(b"ispe")
        .and_then(|ispe| Some((be(ispe.body, 4, 4)? as u32, be(ispe.body, 8, 4)? as u32)))
        .unwrap_or((header.max_frame_width, header.max_frame_height));
    if width == 0 || height == 0 || width > 65_535 || height > 65_535 {
        return Err(err!(
            InvalidAvif,
            "the AVIF declares an impossible size, {width}x{height}"
        ));
    }

    // Things Firefox's HDR video path is known to dislike, which only re-encoding could change.
    let chroma = match (
        header.monochrome,
        header.subsampling_x,
        header.subsampling_y,
    ) {
        (true, ..) => "4:0:0",
        (false, true, true) => "4:2:0",
        (false, true, false) => "4:2:2",
        _ => "4:4:4",
    };
    if header.bit_depth != 10 {
        warnings.push(format!(
            "the picture is {}-bit; 10-bit is what plays as HDR everywhere",
            header.bit_depth
        ));
    }
    if chroma != "4:2:0" {
        warnings.push(format!(
            "the picture is {chroma}; Firefox on Windows only shows 4:2:0 as HDR"
        ));
    }
    if colour.full_range {
        warnings.push(
            "the picture is full range; Firefox on Windows only shows limited range as HDR".into(),
        );
    }
    if transfer == "hlg" {
        warnings.push("the picture is HLG, which has more open Firefox bugs than PQ".into());
    }
    if colour.matrix_coefficients != 9 {
        warnings.push(format!(
            "the matrix coefficients are code {}, not BT.2020 non-constant luminance (9), which Firefox on Windows wants for HDR",
            colour.matrix_coefficients
        ));
    }
    if width % 2 != 0 || height % 2 != 0 {
        warnings.push(format!(
            "the size {width}x{height} is odd; Firefox on Windows only shows even sizes as HDR"
        ));
    }
    if width as usize > MAX_DIMENSION || height as usize > MAX_DIMENSION {
        warnings.push(format!("the size {width}x{height} reaches 8192 pixels a side, beyond which Firefox does not show HDR"));
    }

    let light_level = property(b"clli").and_then(|clli| {
        Some(ContentLightLevel {
            max_content_light_level: be(clli.body, 0, 2)? as u16,
            max_pic_average_light_level: be(clli.body, 2, 2)? as u16,
        })
    });
    let mp4 = write_mp4(&VideoTrack {
        width,
        height,
        av1: &av1,
        colour: Some(colour),
        light_level,
        duration_ms,
    });
    Ok(Remuxed {
        mp4,
        info: RemuxInfo {
            width,
            height,
            bit_depth: header.bit_depth,
            transfer,
            color_primaries: colour.color_primaries,
            matrix_coefficients: colour.matrix_coefficients,
            full_range: colour.full_range,
            chroma,
            still_picture: header.still_picture,
            warnings,
        },
    })
}

/// What kind of AVIF this is, for `detect`: `Some(true)` if its primary item is tagged PQ or
/// HLG, `Some(false)` if not, `None` if that cannot be told from the bytes given.
pub fn is_hdr(file: &[u8]) -> Option<bool> {
    let meta = find_box(file, b"meta")?;
    let (_, _, body) = full_box(&meta)?;
    let ipco = find_box(find_box(body, b"iprp")?.body, b"ipco")?;
    let transfer = boxes(ipco.body)
        .filter(|b| &b.name == b"colr" && b.body.get(0..4) == Some(b"nclx"))
        .find_map(|b| be(b.body, 6, 2))?;
    Some(matches!(transfer, 16 | 18))
}

#[cfg(test)]
pub(crate) mod test_support {
    /// Builds a minimal AVIF around AV1 data: one `av01` item with ispe, av1C and (optionally)
    /// colr properties, plus any extra property boxes.
    pub fn build_avif(
        av1: &[u8],
        width: u32,
        height: u32,
        nclx: Option<[u16; 3]>,
        extra: &[(&[u8; 4], Vec<u8>)],
    ) -> Vec<u8> {
        fn boxed(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
            let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(name);
            out.extend_from_slice(body);
            out
        }
        let full = |name: &[u8; 4], version: u8, body: &[u8]| {
            boxed(name, &[&[version, 0, 0, 0], body].concat())
        };

        let mut properties = vec![
            boxed(
                b"ispe",
                &[&[0u8; 4][..], &width.to_be_bytes(), &height.to_be_bytes()].concat(),
            ),
            boxed(b"av1C", &[0x81, 0x0c, 0x4c, 0x00]),
        ];
        if let Some([primaries, transfer, matrix]) = nclx {
            let mut colr = b"nclx".to_vec();
            for value in [primaries, transfer, matrix] {
                colr.extend_from_slice(&value.to_be_bytes());
            }
            colr.push(0);
            properties.push(boxed(b"colr", &colr));
        }
        for (name, body) in extra {
            properties.push(boxed(name, body));
        }
        let mut ipma = vec![0, 0, 0, 1, 0, 1, properties.len() as u8];
        ipma.extend((1..=properties.len() as u8).map(|i| i | 0x80));
        let iprp = boxed(
            b"iprp",
            &[
                boxed(b"ipco", &properties.concat()),
                full(b"ipma", 0, &ipma),
            ]
            .concat(),
        );

        let infe = full(b"infe", 2, &[&[0, 1, 0, 0][..], b"av01", b"\0"].concat());
        let iinf = full(b"iinf", 0, &[&[0, 1][..], &infe].concat());
        let pitm = full(b"pitm", 0, &[0, 1]);
        let hdlr = full(b"hdlr", 0, &[&[0u8; 4][..], b"pict", &[0u8; 13]].concat());
        let ftyp = boxed(b"ftyp", b"avif\0\0\0\0avifmif1miaf");

        // iloc needs the frame's offset in the file, which depends on the size of meta: build
        // it with a placeholder first.
        let build_meta = |offset: u32| {
            let mut iloc = vec![0x44, 0x00, 0, 1, 0, 1, 0, 0, 0, 1];
            iloc.extend_from_slice(&offset.to_be_bytes());
            iloc.extend_from_slice(&(av1.len() as u32).to_be_bytes());
            full(
                b"meta",
                0,
                &[
                    hdlr.clone(),
                    pitm.clone(),
                    full(b"iloc", 0, &iloc),
                    iinf.clone(),
                    iprp.clone(),
                ]
                .concat(),
            )
        };
        let offset = (ftyp.len() + build_meta(0).len() + 8) as u32;
        [ftyp, build_meta(offset), boxed(b"mdat", av1)].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::build_avif;
    use super::*;
    use crate::encode::{EncodeOptions, Planes, encode_av1};
    use crate::error::ErrorKind;
    use crate::mp4::find_path;

    fn frame() -> Vec<u8> {
        let planes = Planes {
            width: 64,
            height: 48,
            y: (0..64 * 48).map(|i| 200 + (i % 64) as u16 * 4).collect(),
            u: vec![512; 32 * 24],
            v: vec![512; 32 * 24],
        };
        // An AVIF encoder would set the still-picture flags.
        encode_av1(
            &planes,
            &EncodeOptions {
                speed: 10,
                quantizer: 80,
                still_picture: true,
            },
        )
        .unwrap()
    }

    #[test]
    fn rewraps_a_pq_avif_without_touching_the_frame() {
        let av1 = frame();
        let avif = build_avif(
            &av1,
            64,
            48,
            Some([9, 16, 9]),
            &[(b"clli", vec![0x03, 0xe8, 0x00, 0xc8])],
        );
        assert!(is_avif(&avif));
        assert_eq!(is_hdr(&avif), Some(true));

        let out = remux(&avif, 1000).unwrap();
        assert_eq!((out.info.width, out.info.height), (64, 48));
        assert_eq!(
            (out.info.bit_depth, out.info.transfer, out.info.chroma),
            (10, "pq", "4:2:0")
        );
        assert!(out.info.still_picture);
        assert!(out.info.warnings.is_empty(), "{:?}", out.info.warnings);

        // The sample is the AVIF's data without its temporal delimiter (the first two bytes).
        let mdat = find_box(&out.mp4, b"mdat").unwrap();
        assert_eq!(&av1[..2], &[0x12, 0x00]);
        assert_eq!(mdat.body, &av1[2..]);

        let stbl = find_path(&out.mp4, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]).unwrap();
        let stsd = find_box(stbl.body, b"stsd").unwrap();
        let entry = find_box(&stsd.body[8..], b"av01").unwrap();
        let children = &entry.body[78..];
        assert_eq!(
            find_box(children, b"colr").unwrap().body,
            b"nclx\x00\x09\x00\x10\x00\x09\x00"
        );
        assert_eq!(
            find_box(children, b"clli").unwrap().body,
            &[0x03, 0xe8, 0x00, 0xc8]
        );
        // av1C is rebuilt from the stream: 10-bit 4:2:0, with the sequence header attached.
        let av1c = find_box(children, b"av1C").unwrap().body;
        assert_eq!(av1c[0], 0x81);
        assert_eq!(av1c[2] & 0x4c, 0x4c);
        assert!(av1c.len() > 4);
    }

    #[test]
    fn colour_falls_back_to_the_sequence_header() {
        let avif = build_avif(&frame(), 64, 48, None, &[]);
        let out = remux(&avif, 1000).unwrap();
        assert_eq!(
            (
                out.info.transfer,
                out.info.color_primaries,
                out.info.matrix_coefficients
            ),
            ("pq", 9, 9)
        );
        assert_eq!(is_hdr(&avif), None);
    }

    #[test]
    fn refuses_what_cannot_be_shown_as_hdr_video() {
        let av1 = frame();
        // SDR: tagged BT.709 with the sRGB transfer function.
        let sdr = build_avif(&av1, 64, 48, Some([1, 13, 1]), &[]);
        assert_eq!(remux(&sdr, 1000).err().unwrap().kind, ErrorKind::NotHdrAvif);
        assert_eq!(is_hdr(&sdr), Some(false));
        // Rotated by a property.
        let rotated = build_avif(&av1, 64, 48, Some([9, 16, 9]), &[(b"irot", vec![1])]);
        let error = remux(&rotated, 1000).err().unwrap();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.message.contains("rotated"));
        // Not an AVIF at all, and a damaged one.
        assert_eq!(
            remux(b"\xff\xd8\xff\xe0", 1000).err().unwrap().kind,
            ErrorKind::UnknownFormat
        );
        let good = build_avif(&av1, 64, 48, Some([9, 16, 9]), &[]);
        assert_eq!(
            remux(&good[..good.len() - 10], 1000).err().unwrap().kind,
            ErrorKind::InvalidAvif
        );
        assert!(!is_avif(b"\0\0\0\x14ftypisom\0\0\0\0mp41"));
    }

    #[test]
    fn warns_about_colour_that_disagrees_and_about_hlg() {
        // colr says HLG; the stream says PQ.
        let avif = build_avif(&frame(), 64, 48, Some([9, 18, 9]), &[]);
        let out = remux(&avif, 1000).unwrap();
        assert_eq!(out.info.transfer, "hlg");
        assert!(out.info.warnings.iter().any(|w| w.contains("disagree")));
        assert!(out.info.warnings.iter().any(|w| w.contains("HLG")));
    }
}
