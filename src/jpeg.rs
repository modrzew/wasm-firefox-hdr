//! Reads the structure of a JPEG file: the metadata segments this library needs, where the image
//! ends, and where further images (the gain map) are stored after it.
//!
//! Pixel decoding is done by `zune-jpeg`; this module only walks marker segments.

use crate::error::{Result, err};

const SOI: u8 = 0xd8;
const EOI: u8 = 0xd9;
const SOS: u8 = 0xda;
const APP1: u8 = 0xe1;
const APP2: u8 = 0xe2;
const APP14: u8 = 0xee;

const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const EXIF_HEADER: &[u8] = b"Exif\0\0";
const ICC_HEADER: &[u8] = b"ICC_PROFILE\0";
const MPF_HEADER: &[u8] = b"MPF\0";
const ISO_21496_HEADER: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";

/// What one JPEG image inside a file declares about itself.
#[derive(Debug, Clone, Default)]
pub struct JpegImage<'a> {
    /// Offset of the SOI marker in the file.
    pub start: usize,
    /// Offset just past the EOI marker, or the end of the data if the image is cut short.
    pub end: usize,
    /// False if the data ended before an EOI marker was found.
    pub complete: bool,
    pub width: u32,
    pub height: u32,
    pub components: u8,
    /// EXIF orientation (1 to 8), if declared.
    pub orientation: Option<u8>,
    /// ICC profile, reassembled from its chunks.
    pub icc: Option<Vec<u8>>,
    /// XMP packets (the standard ones; extended XMP is ignored).
    pub xmp: Vec<&'a [u8]>,
    /// Payload of the ISO 21496-1 segment. In the primary image this is only a version marker;
    /// in the gain map image it is the full metadata.
    pub iso_21496: Option<&'a [u8]>,
    /// Other images in the file, as listed by the Multi-Picture Format segment: (offset, size).
    pub mpf_images: Vec<(usize, usize)>,
    /// Colour transform from the Adobe APP14 segment (0 = none/RGB or CMYK, 1 = YCbCr, 2 = YCCK).
    pub adobe_transform: Option<u8>,
}

impl<'a> JpegImage<'a> {
    /// The bytes of this image within the file it was read from.
    pub fn bytes(&self, file: &'a [u8]) -> &'a [u8] {
        &file[self.start..self.end]
    }
}

pub fn is_jpeg(data: &[u8]) -> bool {
    data.len() >= 3 && data[0] == 0xff && data[1] == SOI && data[2] == 0xff
}

/// Reads the image that starts at `start`, which must point at an SOI marker.
pub fn read_image(file: &[u8], start: usize) -> Result<JpegImage<'_>> {
    let image = scan(file, start)?;
    if image.width == 0 || image.height == 0 {
        return Err(err!(
            InvalidJpeg,
            "the JPEG has no frame header: the file is damaged or cut short"
        ));
    }
    Ok(image)
}

/// Like [`read_image`], but accepts data that ends before the frame header, such as the first
/// few kilobytes of a file: whatever metadata segments are present are returned.
pub fn scan(file: &[u8], start: usize) -> Result<JpegImage<'_>> {
    if file.len() < start + 4 || file[start] != 0xff || file[start + 1] != SOI {
        return Err(err!(InvalidJpeg, "no JPEG image starts at byte {start}"));
    }
    let mut image = JpegImage {
        start,
        end: file.len(),
        ..Default::default()
    };
    let mut icc_chunks: Vec<(u8, &[u8])> = Vec::new();
    let mut pos = start + 2;

    loop {
        // Find the next marker. Fill bytes (0xff) may precede it.
        if pos + 1 >= file.len() {
            break;
        }
        if file[pos] != 0xff {
            return Err(err!(
                InvalidJpeg,
                "JPEG structure is damaged at byte {pos}: expected a marker"
            ));
        }
        let marker = file[pos + 1];
        match marker {
            0xff => {
                pos += 1;
                continue;
            }
            EOI => {
                image.end = pos + 2;
                image.complete = true;
                break;
            }
            // Markers without a length: TEM, RSTn, and a stray SOI.
            0x01 | 0xd0..=0xd7 | SOI => {
                pos += 2;
                continue;
            }
            _ => {}
        }
        if pos + 4 > file.len() {
            break;
        }
        let length = usize::from(u16::from_be_bytes([file[pos + 2], file[pos + 3]]));
        if length < 2 {
            return Err(err!(
                InvalidJpeg,
                "JPEG structure is damaged at byte {pos}: bad segment length"
            ));
        }
        let body_start = pos + 4;
        let body_end = pos + 2 + length;
        if body_end > file.len() {
            break; // truncated file
        }
        let body = &file[body_start..body_end];

        match marker {
            // SOF0..SOF15 except DHT (c4), JPG (c8) and DAC (cc): frame header.
            0xc0..=0xcf if marker != 0xc4 && marker != 0xc8 && marker != 0xcc => {
                if body.len() >= 6 {
                    image.height = u32::from(u16::from_be_bytes([body[1], body[2]]));
                    image.width = u32::from(u16::from_be_bytes([body[3], body[4]]));
                    image.components = body[5];
                }
            }
            APP1 => {
                if let Some(exif) = body.strip_prefix(EXIF_HEADER) {
                    if image.orientation.is_none() {
                        image.orientation = exif_orientation(exif);
                    }
                } else if let Some(xmp) = body.strip_prefix(XMP_HEADER) {
                    image.xmp.push(xmp);
                }
            }
            APP2 => {
                if let Some(chunk) = body.strip_prefix(ICC_HEADER) {
                    if chunk.len() > 2 {
                        icc_chunks.push((chunk[0], &chunk[2..]));
                    }
                } else if body.starts_with(MPF_HEADER) {
                    // Offsets in the MP entries count from the TIFF header, right after "MPF\0".
                    let tiff_start = body_start + MPF_HEADER.len();
                    image.mpf_images = mpf_images(&body[MPF_HEADER.len()..])
                        .into_iter()
                        .filter(|&(offset, _)| offset != 0)
                        .map(|(offset, size)| (tiff_start + offset, size))
                        .collect();
                } else if let Some(payload) = body.strip_prefix(ISO_21496_HEADER) {
                    image.iso_21496 = Some(payload);
                }
            }
            APP14 if body.starts_with(b"Adobe") && body.len() >= 12 => {
                image.adobe_transform = Some(body[11]);
            }
            _ => {}
        }

        pos = body_end;
        if marker == SOS {
            // Entropy-coded data follows: skip to the next real marker. Inside the data, 0xff is
            // always followed by 0x00 (a stuffed byte) or a restart marker.
            loop {
                match file[pos..].iter().position(|&b| b == 0xff) {
                    None => {
                        pos = file.len();
                        break;
                    }
                    Some(offset) => {
                        pos += offset;
                        match file.get(pos + 1) {
                            Some(0x00) | Some(0xd0..=0xd7) => pos += 2,
                            Some(0xff) => pos += 1,
                            _ => break,
                        }
                    }
                }
            }
        }
    }

    if !icc_chunks.is_empty() {
        icc_chunks.sort_by_key(|&(sequence, _)| sequence);
        image.icc = Some(
            icc_chunks
                .iter()
                .flat_map(|&(_, data)| data.iter().copied())
                .collect(),
        );
    }
    Ok(image)
}

/// Offset of the next image (an SOI marker followed by another marker) at or after `from`.
pub fn next_image_start(file: &[u8], from: usize) -> Option<usize> {
    file.get(from..)?
        .windows(3)
        .position(|w| w[0] == 0xff && w[1] == SOI && w[2] == 0xff)
        .map(|offset| from + offset)
}

struct Tiff<'a> {
    data: &'a [u8],
    little_endian: bool,
}

impl Tiff<'_> {
    fn new(data: &[u8]) -> Option<Tiff<'_>> {
        let little_endian = match data.get(0..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff = Tiff {
            data,
            little_endian,
        };
        (tiff.u16(2)? == 42).then_some(tiff)
    }
    fn u16(&self, at: usize) -> Option<u16> {
        let b: [u8; 2] = self.data.get(at..at + 2)?.try_into().ok()?;
        Some(if self.little_endian {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }
    fn u32(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.data.get(at..at + 4)?.try_into().ok()?;
        Some(if self.little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
    /// Offsets of the 12-byte entries of the first image file directory.
    fn first_ifd(&self) -> Option<impl Iterator<Item = usize>> {
        let ifd = self.u32(4)? as usize;
        let count = usize::from(self.u16(ifd)?);
        Some((0..count).map(move |i| ifd + 2 + i * 12))
    }
}

/// Reads tag 0x0112 from the first IFD of an EXIF block.
fn exif_orientation(exif: &[u8]) -> Option<u8> {
    let tiff = Tiff::new(exif)?;
    for entry in tiff.first_ifd()? {
        if tiff.u16(entry)? == 0x0112 {
            let value = tiff.u16(entry + 8)?;
            return (1..=8).contains(&value).then_some(value as u8);
        }
    }
    None
}

/// Reads the MP Entry table (CIPA DC-007): one (offset, size) per image, the offset counted
/// from the start of this TIFF block and zero for the first image.
fn mpf_images(mpf: &[u8]) -> Vec<(usize, usize)> {
    let read = || -> Option<Vec<(usize, usize)>> {
        let tiff = Tiff::new(mpf)?;
        for entry in tiff.first_ifd()? {
            if tiff.u16(entry)? == 0xb002 {
                let count = tiff.u32(entry + 4)? as usize / 16;
                let table = tiff.u32(entry + 8)? as usize;
                return (0..count)
                    .map(|i| {
                        let at = table + i * 16;
                        Some((tiff.u32(at + 8)? as usize, tiff.u32(at + 4)? as usize))
                    })
                    .collect();
            }
        }
        None
    };
    read().unwrap_or_default()
}

/// Pixels of a decoded JPEG, 8 bits per channel, with no colour management applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Pixels {
    pub width: usize,
    pub height: usize,
    /// 1 (grey) or 3 (RGB).
    pub channels: usize,
    pub data: Vec<u8>,
}

/// Decodes a JPEG to 8-bit grey or RGB. The numbers are what is stored in the file: the YCbCr to
/// RGB conversion is applied, the ICC profile is not.
pub fn decode(bytes: &[u8], what: &str) -> Result<Pixels> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let unsupported = |detail: &str| {
        err!(
            Unsupported,
            "the {what} is a {detail} JPEG, which is not supported"
        )
    };

    let mut decoder = JpegDecoder::new(bytes);
    decoder
        .decode_headers()
        .map_err(|e| err!(InvalidJpeg, "cannot read the {what}: {e:?}"))?;
    let channels = match decoder.get_input_colorspace() {
        Some(ColorSpace::Luma) => 1,
        Some(ColorSpace::YCbCr | ColorSpace::RGB) => 3,
        Some(ColorSpace::CMYK | ColorSpace::YCCK) => return Err(unsupported("CMYK")),
        other => return Err(unsupported(&format!("{other:?}"))),
    };
    let output = if channels == 1 {
        ColorSpace::Luma
    } else {
        ColorSpace::RGB
    };
    decoder.set_options(DecoderOptions::default().jpeg_set_out_colorspace(output));
    let data = decoder
        .decode()
        .map_err(|e| err!(InvalidJpeg, "cannot decode the {what}: {e:?}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| err!(InvalidJpeg, "cannot read the {what}"))?;
    let (width, height) = (usize::from(info.width), usize::from(info.height));
    if data.len() != width * height * channels {
        return Err(err!(
            InvalidJpeg,
            "the {what} decoded to an unexpected size"
        ));
    }
    Ok(Pixels {
        width,
        height,
        channels,
        data,
    })
}

impl Pixels {
    /// Applies an EXIF orientation (1 to 8) to the pixels, so that the result is upright.
    pub fn oriented(self, orientation: u8) -> Pixels {
        if !(2..=8).contains(&orientation) {
            return self;
        }
        let (w, h, c) = (self.width, self.height, self.channels);
        let transposed = orientation >= 5;
        let (out_w, out_h) = if transposed { (h, w) } else { (w, h) };
        let mut data = vec![0u8; self.data.len()];
        for y in 0..out_h {
            for x in 0..out_w {
                // Where in the stored image does upright pixel (x, y) come from?
                let (sx, sy) = match orientation {
                    2 => (w - 1 - x, y),         // mirrored horizontally
                    3 => (w - 1 - x, h - 1 - y), // rotated 180
                    4 => (x, h - 1 - y),         // mirrored vertically
                    5 => (y, x),                 // transposed
                    6 => (y, h - 1 - x),         // needs 90 clockwise to be upright
                    7 => (w - 1 - y, h - 1 - x), // transversed
                    _ => (w - 1 - y, x),         // 8: needs 90 counter-clockwise
                };
                let from = (sy * w + sx) * c;
                let to = (y * out_w + x) * c;
                data[to..to + c].copy_from_slice(&self.data[from..from + c]);
            }
        }
        Pixels {
            width: out_w,
            height: out_h,
            channels: c,
            data,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    /// Builds a marker segment: marker, length, body.
    pub fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, marker];
        out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    /// A structurally valid JPEG with the given extra segments. It has a frame header and fake
    /// scan data (including a stuffed 0xff and a restart marker) but cannot be decoded.
    pub fn fake_jpeg(width: u16, height: u16, components: u8, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        for s in extra {
            out.extend_from_slice(s);
        }
        let mut sof = vec![8];
        sof.extend_from_slice(&height.to_be_bytes());
        sof.extend_from_slice(&width.to_be_bytes());
        sof.push(components);
        for i in 0..components {
            sof.extend_from_slice(&[i + 1, 0x11, 0]);
        }
        out.extend_from_slice(&segment(0xc0, &sof));
        out.extend_from_slice(&segment(0xda, &[1, 1, 0, 0, 63, 0]));
        out.extend_from_slice(&[0x12, 0xff, 0x00, 0x34, 0xff, 0xd0, 0x56, 0xff, 0x00]);
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    pub fn exif_segment(orientation: u16, little_endian: bool) -> Vec<u8> {
        let mut body = b"Exif\0\0".to_vec();
        let u16b = |v: u16| {
            if little_endian {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little_endian {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        body.extend_from_slice(if little_endian { b"II" } else { b"MM" });
        body.extend_from_slice(&u16b(42));
        body.extend_from_slice(&u32b(8));
        body.extend_from_slice(&u16b(1)); // one entry
        body.extend_from_slice(&u16b(0x0112));
        body.extend_from_slice(&u16b(3)); // SHORT
        body.extend_from_slice(&u32b(1));
        body.extend_from_slice(&u16b(orientation));
        body.extend_from_slice(&u16b(0));
        body.extend_from_slice(&u32b(0));
        segment(0xe1, &body)
    }

    /// An MPF segment listing two images; the second at `offset` (from the TIFF header), `size` long.
    pub fn mpf_segment(offset: u32, size: u32) -> Vec<u8> {
        let mut body = b"MPF\0MM\0\x2a\0\0\0\x08".to_vec();
        body.extend_from_slice(&3u16.to_be_bytes());
        body.extend_from_slice(&[0xb0, 0x00, 0, 7, 0, 0, 0, 4, b'0', b'1', b'0', b'0']);
        body.extend_from_slice(&[0xb0, 0x01, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
        body.extend_from_slice(&[0xb0, 0x02, 0, 7, 0, 0, 0, 32, 0, 0, 0, 50]);
        body.extend_from_slice(&0u32.to_be_bytes()); // next IFD
        body.extend_from_slice(&[0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // first image
        body.extend_from_slice(&[0, 0, 0, 0]);
        body.extend_from_slice(&size.to_be_bytes());
        body.extend_from_slice(&offset.to_be_bytes());
        body.extend_from_slice(&[0, 0, 0, 0]);
        segment(0xe2, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn reads_size_and_finds_the_end_past_stuffed_bytes_and_restart_markers() {
        let mut file = fake_jpeg(640, 480, 3, &[]);
        let length = file.len();
        file.extend_from_slice(b"trailing");
        let image = read_image(&file, 0).unwrap();
        assert_eq!((image.width, image.height, image.components), (640, 480, 3));
        assert_eq!(image.end, length);
        assert!(image.complete);
    }

    #[test]
    fn reads_orientation_in_both_byte_orders() {
        for little_endian in [true, false] {
            let file = fake_jpeg(8, 8, 3, &[exif_segment(6, little_endian)]);
            assert_eq!(read_image(&file, 0).unwrap().orientation, Some(6));
        }
        let file = fake_jpeg(8, 8, 3, &[exif_segment(9, true)]);
        assert_eq!(read_image(&file, 0).unwrap().orientation, None);
    }

    #[test]
    fn reassembles_an_icc_profile_from_out_of_order_chunks() {
        let chunk = |index: u8, data: &[u8]| {
            let mut body = b"ICC_PROFILE\0".to_vec();
            body.extend_from_slice(&[index, 2]);
            body.extend_from_slice(data);
            segment(0xe2, &body)
        };
        let file = fake_jpeg(8, 8, 3, &[chunk(2, b"world"), chunk(1, b"hello ")]);
        assert_eq!(
            read_image(&file, 0).unwrap().icc.as_deref(),
            Some(&b"hello world"[..])
        );
    }

    #[test]
    fn collects_xmp_iso_and_mpf_segments() {
        let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        xmp.extend_from_slice(b"<x:xmpmeta/>");
        let mut iso = b"urn:iso:std:iso:ts:21496:-1\0".to_vec();
        iso.extend_from_slice(&[0, 0, 0, 0]);
        let segments = [
            segment(0xe1, &xmp),
            segment(0xe2, &iso),
            mpf_segment(1000, 222),
        ];
        let file = fake_jpeg(8, 8, 3, &segments);
        let image = read_image(&file, 0).unwrap();
        assert_eq!(image.xmp, vec![&b"<x:xmpmeta/>"[..]]);
        assert_eq!(image.iso_21496, Some(&[0u8, 0, 0, 0][..]));
        // The MPF TIFF header sits after SOI (2), the XMP and ISO segments, the marker and
        // length (4) and "MPF\0" (4).
        let tiff_start = 2 + segments[0].len() + segments[1].len() + 8;
        assert_eq!(image.mpf_images, vec![(tiff_start + 1000, 222)]);
    }

    #[test]
    fn a_truncated_image_is_reported_as_incomplete() {
        let file = fake_jpeg(8, 8, 3, &[]);
        let image = read_image(&file[..file.len() - 4], 0).unwrap();
        assert!(!image.complete);
        assert_eq!(image.end, file.len() - 4);
    }

    #[test]
    fn data_that_is_not_a_jpeg_is_rejected() {
        assert!(!is_jpeg(b"\x89PNG\r\n"));
        assert!(read_image(b"\x89PNG\r\n\x1a\n", 0).is_err());
        // SOI but no frame header before the data ends
        assert!(read_image(&[0xff, 0xd8, 0xff, 0xd9], 0).is_err());
    }

    #[test]
    fn finds_the_next_image_after_the_first() {
        let first = fake_jpeg(8, 8, 3, &[]);
        let mut file = first.clone();
        file.extend_from_slice(&[0, 0, 0]);
        file.extend_from_slice(&fake_jpeg(4, 4, 1, &[]));
        let image = read_image(&file, 0).unwrap();
        let next = next_image_start(&file, image.end).unwrap();
        assert_eq!(next, first.len() + 3);
        let second = read_image(&file, next).unwrap();
        assert_eq!((second.width, second.height, second.components), (4, 4, 1));
        assert_eq!(next_image_start(&file, second.end), None);
    }

    #[test]
    fn orientation_moves_pixels_to_upright() {
        // A 3x2 image with distinct values:
        //   1 2 3
        //   4 5 6
        let pixels = || Pixels {
            width: 3,
            height: 2,
            channels: 1,
            data: vec![1, 2, 3, 4, 5, 6],
        };
        let expect = |orientation: u8, width: usize, data: &[u8]| {
            let out = pixels().oriented(orientation);
            assert_eq!(
                (out.width, out.data.as_slice()),
                (width, data),
                "orientation {orientation}"
            );
        };
        expect(1, 3, &[1, 2, 3, 4, 5, 6]);
        expect(2, 3, &[3, 2, 1, 6, 5, 4]);
        expect(3, 3, &[6, 5, 4, 3, 2, 1]);
        expect(4, 3, &[4, 5, 6, 1, 2, 3]);
        expect(5, 2, &[1, 4, 2, 5, 3, 6]);
        // 6: the stored image must be turned 90 degrees clockwise: the left column becomes the top row.
        expect(6, 2, &[4, 1, 5, 2, 6, 3]);
        expect(7, 2, &[6, 3, 5, 2, 4, 1]);
        // 8: turned 90 degrees counter-clockwise: the right column becomes the top row.
        expect(8, 2, &[3, 6, 2, 5, 1, 4]);
    }

    #[test]
    fn orientation_keeps_rgb_triples_together() {
        let pixels = Pixels {
            width: 2,
            height: 1,
            channels: 3,
            data: vec![1, 2, 3, 4, 5, 6],
        };
        assert_eq!(pixels.oriented(2).data, vec![4, 5, 6, 1, 2, 3]);
    }
}
