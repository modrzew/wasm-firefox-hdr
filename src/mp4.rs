//! Writes the smallest MP4 that holds one AV1 frame as a video track.
//!
//! Layout: `ftyp`, `moov` (one track, one sample, one chunk), `mdat`. The sample entry is `av01`
//! with `av1C` (codec configuration, including the sequence header) and `colr` (colour
//! signalling as `nclx`), and optionally `clli` (content light level). Box definitions are from
//! ISO/IEC 14496-12 and "AV1 Codec ISO Media File Format Binding" v1.2.

use crate::obu::{Av1Sample, SequenceHeader};

/// Colour signalling for the `colr` box: code points from ITU-T H.273.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nclx {
    pub color_primaries: u16,
    pub transfer_characteristics: u16,
    pub matrix_coefficients: u16,
    pub full_range: bool,
}

/// Content light level, in cd/m² (`clli` box, same payload as CTA-861.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentLightLevel {
    pub max_content_light_level: u16,
    pub max_pic_average_light_level: u16,
}

pub struct VideoTrack<'a> {
    /// Displayed size in pixels.
    pub width: u32,
    pub height: u32,
    pub av1: &'a Av1Sample,
    pub colour: Option<Nclx>,
    pub light_level: Option<ContentLightLevel>,
    /// How long the single frame lasts, in milliseconds.
    pub duration_ms: u32,
}

const TIMESCALE: u32 = 1000;

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, value: u8) {
        self.out.push(value);
    }
    fn u16(&mut self, value: u16) {
        self.out.extend_from_slice(&value.to_be_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_be_bytes());
    }
    fn bytes(&mut self, value: &[u8]) {
        self.out.extend_from_slice(value);
    }
    fn zeros(&mut self, count: usize) {
        self.out.resize(self.out.len() + count, 0);
    }
    /// Writes a box: the size is filled in once the body is known.
    fn boxed(&mut self, name: &[u8; 4], body: impl FnOnce(&mut Writer)) {
        let start = self.out.len();
        self.u32(0);
        self.bytes(name);
        body(self);
        let size = (self.out.len() - start) as u32;
        self.out[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    /// A "full box": version and flags first.
    fn full_box(
        &mut self,
        name: &[u8; 4],
        version: u8,
        flags: u32,
        body: impl FnOnce(&mut Writer),
    ) {
        self.boxed(name, |w| {
            w.u32(u32::from(version) << 24 | flags);
            body(w);
        });
    }
}

const IDENTITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

/// The `av1C` body: AV1CodecConfigurationRecord followed by the sequence header OBU.
pub fn av1_codec_configuration(header: &SequenceHeader, sequence_header_obu: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + sequence_header_obu.len());
    out.push(0x81); // marker = 1, version = 1
    out.push(header.seq_profile << 5 | (header.seq_level_idx & 0x1f));
    out.push(
        header.seq_tier << 7
            | u8::from(header.bit_depth > 8) << 6
            | u8::from(header.bit_depth == 12) << 5
            | u8::from(header.monochrome) << 4
            | u8::from(header.subsampling_x) << 3
            | u8::from(header.subsampling_y) << 2
            | (header.chroma_sample_position & 0x03),
    );
    out.push(0); // no initial_presentation_delay
    out.extend_from_slice(sequence_header_obu);
    out
}

pub fn write_mp4(track: &VideoTrack<'_>) -> Vec<u8> {
    let duration = track.duration_ms.max(1);
    let sample = &track.av1.sample;
    let mut w = Writer {
        out: Vec::with_capacity(sample.len() + 1024),
    };

    w.boxed(b"ftyp", |w| {
        w.bytes(b"isom"); // major brand
        w.u32(0x200); // minor version
        for brand in [b"isom", b"iso2", b"av01", b"mp41"] {
            w.bytes(brand);
        }
    });

    // The sample's offset in the file is only known once `moov` is written, so remember where
    // the `stco` entry is and patch it afterwards.
    let mut chunk_offset_position = 0;

    w.boxed(b"moov", |w| {
        w.full_box(b"mvhd", 0, 0, |w| {
            w.u32(0); // creation time
            w.u32(0); // modification time
            w.u32(TIMESCALE);
            w.u32(duration);
            w.u32(0x0001_0000); // rate 1.0
            w.u16(0x0100); // volume 1.0
            w.zeros(10);
            IDENTITY_MATRIX.iter().for_each(|&v| w.u32(v));
            w.zeros(24);
            w.u32(2); // next track id
        });
        w.boxed(b"trak", |w| {
            w.full_box(b"tkhd", 0, 0x3, |w| {
                // flags: track enabled, in movie
                w.u32(0);
                w.u32(0);
                w.u32(1); // track id
                w.u32(0);
                w.u32(duration);
                w.zeros(8);
                w.u16(0); // layer
                w.u16(0); // alternate group
                w.u16(0); // volume (video)
                w.u16(0);
                IDENTITY_MATRIX.iter().for_each(|&v| w.u32(v));
                w.u32(track.width << 16);
                w.u32(track.height << 16);
            });
            w.boxed(b"mdia", |w| {
                w.full_box(b"mdhd", 0, 0, |w| {
                    w.u32(0);
                    w.u32(0);
                    w.u32(TIMESCALE);
                    w.u32(duration);
                    w.u16(0x55c4); // language: "und"
                    w.u16(0);
                });
                w.full_box(b"hdlr", 0, 0, |w| {
                    w.u32(0);
                    w.bytes(b"vide");
                    w.zeros(12);
                    w.bytes(b"VideoHandler\0");
                });
                w.boxed(b"minf", |w| {
                    w.full_box(b"vmhd", 0, 1, |w| w.zeros(8));
                    w.boxed(b"dinf", |w| {
                        w.full_box(b"dref", 0, 0, |w| {
                            w.u32(1);
                            w.full_box(b"url ", 0, 1, |_| {}); // media is in this file
                        });
                    });
                    w.boxed(b"stbl", |w| {
                        w.full_box(b"stsd", 0, 0, |w| {
                            w.u32(1);
                            w.boxed(b"av01", |w| {
                                w.zeros(6);
                                w.u16(1); // data reference index
                                w.zeros(16);
                                w.u16(track.width as u16);
                                w.u16(track.height as u16);
                                w.u32(0x0048_0000); // 72 dpi
                                w.u32(0x0048_0000);
                                w.u32(0);
                                w.u16(1); // frames per sample
                                w.zeros(32); // compressor name
                                w.u16(0x0018); // depth
                                w.u16(0xffff);
                                w.boxed(b"av1C", |w| {
                                    w.bytes(&av1_codec_configuration(
                                        &track.av1.sequence_header,
                                        &track.av1.sequence_header_obu,
                                    ));
                                });
                                if let Some(colour) = track.colour {
                                    w.boxed(b"colr", |w| {
                                        w.bytes(b"nclx");
                                        w.u16(colour.color_primaries);
                                        w.u16(colour.transfer_characteristics);
                                        w.u16(colour.matrix_coefficients);
                                        w.u8(u8::from(colour.full_range) << 7);
                                    });
                                }
                                if let Some(light) = track.light_level {
                                    w.boxed(b"clli", |w| {
                                        w.u16(light.max_content_light_level);
                                        w.u16(light.max_pic_average_light_level);
                                    });
                                }
                            });
                        });
                        w.full_box(b"stts", 0, 0, |w| {
                            w.u32(1);
                            w.u32(1); // one sample...
                            w.u32(duration); // ...lasting the whole track
                        });
                        w.full_box(b"stsc", 0, 0, |w| {
                            w.u32(1);
                            w.u32(1); // first chunk
                            w.u32(1); // samples per chunk
                            w.u32(1); // sample description index
                        });
                        w.full_box(b"stsz", 0, 0, |w| {
                            w.u32(0); // sizes are listed per sample
                            w.u32(1);
                            w.u32(sample.len() as u32);
                        });
                        w.full_box(b"stco", 0, 0, |w| {
                            w.u32(1);
                            chunk_offset_position = w.out.len();
                            w.u32(0);
                        });
                    });
                });
            });
        });
    });

    let sample_offset = (w.out.len() + 8) as u32;
    w.out[chunk_offset_position..chunk_offset_position + 4]
        .copy_from_slice(&sample_offset.to_be_bytes());
    w.boxed(b"mdat", |w| w.bytes(sample));
    w.out
}

/// A parsed box, for tests and for the AVIF reader.
#[derive(Debug, Clone, Copy)]
pub struct BoxRef<'a> {
    pub name: [u8; 4],
    pub body: &'a [u8],
    /// Offset of the body from the start of the buffer the box was read from.
    pub body_offset: usize,
}

/// Iterates over the boxes in `data`. Stops at the first box that does not fit.
pub fn boxes(data: &[u8]) -> impl Iterator<Item = BoxRef<'_>> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        let header = data.get(pos..pos + 8)?;
        let mut size = u32::from_be_bytes(header[0..4].try_into().unwrap()) as u64;
        let name: [u8; 4] = header[4..8].try_into().unwrap();
        let mut header_len = 8;
        if size == 1 {
            size = u64::from_be_bytes(data.get(pos + 8..pos + 16)?.try_into().unwrap());
            header_len = 16;
        } else if size == 0 {
            size = (data.len() - pos) as u64;
        }
        let end = pos.checked_add(usize::try_from(size).ok()?)?;
        if size < header_len as u64 || end > data.len() {
            return None;
        }
        let body_offset = pos + header_len;
        pos = end;
        Some(BoxRef {
            name,
            body: &data[body_offset..end],
            body_offset,
        })
    })
}

pub fn find_box<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<BoxRef<'a>> {
    boxes(data).find(|b| &b.name == name)
}

/// Follows a path of nested plain boxes, e.g. `["moov", "trak", "mdia"]`.
pub fn find_path<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<BoxRef<'a>> {
    let (first, rest) = path.split_first()?;
    let found = find_box(data, first)?;
    if rest.is_empty() {
        return Some(found);
    }
    let inner = find_path(found.body, rest)?;
    Some(BoxRef {
        body_offset: found.body_offset + inner.body_offset,
        ..inner
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obu::prepare_sample;

    fn sample() -> Av1Sample {
        // rav1e sequence header for 640x480 10-bit 4:2:0 BT.2020 PQ, then a fake frame OBU.
        let mut unit = vec![0x12, 0x00, 0x0a, 0x0a];
        unit.extend_from_slice(&[0x1f, 0xe6, 0x27, 0xfe, 0xf9, 0x54, 0x24, 0x40, 0x24, 0x50]);
        unit.extend_from_slice(&[0x32, 0x04, 1, 2, 3, 4]);
        prepare_sample(&unit).unwrap()
    }

    fn mp4() -> Vec<u8> {
        write_mp4(&VideoTrack {
            width: 640,
            height: 480,
            av1: &sample(),
            colour: Some(Nclx {
                color_primaries: 9,
                transfer_characteristics: 16,
                matrix_coefficients: 9,
                full_range: false,
            }),
            light_level: Some(ContentLightLevel {
                max_content_light_level: 1000,
                max_pic_average_light_level: 180,
            }),
            duration_ms: 1000,
        })
    }

    #[test]
    fn top_level_boxes_are_ftyp_moov_mdat_and_fill_the_file() {
        let file = mp4();
        let top: Vec<_> = boxes(&file).collect();
        assert_eq!(
            top.iter().map(|b| &b.name).collect::<Vec<_>>(),
            [b"ftyp", b"moov", b"mdat"]
        );
        let last = top.last().unwrap();
        assert_eq!(last.body_offset + last.body.len(), file.len());
        assert_eq!(&top[0].body[0..4], b"isom");
        assert!(top[0].body[8..].chunks(4).any(|brand| brand == b"av01"));
    }

    #[test]
    fn chunk_offset_points_at_the_sample() {
        let file = mp4();
        let av1 = sample();
        let stbl: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
        let stbl = find_path(&file, &stbl).unwrap();
        let stco = find_box(stbl.body, b"stco").unwrap();
        let offset = u32::from_be_bytes(stco.body[8..12].try_into().unwrap()) as usize;
        let stsz = find_box(stbl.body, b"stsz").unwrap();
        let size = u32::from_be_bytes(stsz.body[12..16].try_into().unwrap()) as usize;
        assert_eq!(size, av1.sample.len());
        assert_eq!(&file[offset..offset + size], &av1.sample[..]);
        let mdat = find_box(&file, b"mdat").unwrap();
        assert_eq!(mdat.body_offset, offset);
    }

    #[test]
    fn sample_entry_carries_av1c_colr_and_clli() {
        let file = mp4();
        let stbl: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
        let stsd = find_box(find_path(&file, &stbl).unwrap().body, b"stsd").unwrap();
        let entry = find_box(&stsd.body[8..], b"av01").unwrap();
        assert_eq!(
            u16::from_be_bytes(entry.body[24..26].try_into().unwrap()),
            640
        );
        assert_eq!(
            u16::from_be_bytes(entry.body[26..28].try_into().unwrap()),
            480
        );
        let children = &entry.body[78..];

        let av1c = find_box(children, b"av1C").unwrap();
        // marker+version, profile 0 level 31, 10-bit 4:2:0, no presentation delay
        assert_eq!(&av1c.body[..4], &[0x81, 0x1f, 0x4c, 0x00]);
        assert_eq!(&av1c.body[4..], &sample().sequence_header_obu[..]);

        let colr = find_box(children, b"colr").unwrap();
        assert_eq!(colr.body, b"nclx\x00\x09\x00\x10\x00\x09\x00");

        let clli = find_box(children, b"clli").unwrap();
        assert_eq!(clli.body, &[0x03, 0xe8, 0x00, 0xb4]);
    }

    #[test]
    fn durations_agree_everywhere() {
        let file = mp4();
        let mvhd = find_path(&file, &[b"moov", b"mvhd"]).unwrap();
        assert_eq!(
            u32::from_be_bytes(mvhd.body[12..16].try_into().unwrap()),
            1000
        ); // timescale
        assert_eq!(
            u32::from_be_bytes(mvhd.body[16..20].try_into().unwrap()),
            1000
        ); // duration
        let tkhd = find_path(&file, &[b"moov", b"trak", b"tkhd"]).unwrap();
        assert_eq!(
            u32::from_be_bytes(tkhd.body[20..24].try_into().unwrap()),
            1000
        );
        assert_eq!(
            u32::from_be_bytes(tkhd.body[76..80].try_into().unwrap()),
            640 << 16
        );
        assert_eq!(
            u32::from_be_bytes(tkhd.body[80..84].try_into().unwrap()),
            480 << 16
        );
        let stbl: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
        let stts = find_box(find_path(&file, &stbl).unwrap().body, b"stts").unwrap();
        assert_eq!(&stts.body[4..], &[0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0x03, 0xe8]);
    }
}
