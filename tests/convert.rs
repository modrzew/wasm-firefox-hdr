//! End-to-end tests on the synthetic gain-map JPEGs in tests/fixtures (made by
//! scripts/make-fixtures.mjs). Each fixture is a grid of flat colour patches, so the value at
//! the centre of a patch can be worked out by hand from the formulas in ISO 21496-1 and
//! compared with what the library produced.
//!
//! The expected values are computed here from scratch, in f64 and with matrices copied from the
//! literature, sharing only the transfer functions with the library (those have their own tests
//! against published values).

use wasm_firefox_hdr::color::{pq_inverse_eotf, srgb_eotf, srgb_oetf};
use wasm_firefox_hdr::convert::{Options, convert_jpeg, prepare};
use wasm_firefox_hdr::encode::Planes;
use wasm_firefox_hdr::error::ErrorKind;
use wasm_firefox_hdr::gainmap;
use wasm_firefox_hdr::jpeg;
use wasm_firefox_hdr::mp4::{find_box, find_path};
use wasm_firefox_hdr::obu::{parse_sequence_header, split_obus};
use wasm_firefox_hdr::render::BaseTransfer;

const XMP_FIXTURE: &[u8] = include_bytes!("fixtures/patches-xmp.jpg");
const ISO_FIXTURE: &[u8] = include_bytes!("fixtures/patches-iso.jpg");

/// ITU-R BT.2087: linear BT.709/sRGB to linear BT.2020.
const SRGB_TO_BT2020: [[f64; 3]; 3] = [
    [0.6274, 0.3293, 0.0433],
    [0.0691, 0.9195, 0.0114],
    [0.0164, 0.0880, 0.8956],
];
/// Linear Display P3 to linear BT.2020.
const P3_TO_BT2020: [[f64; 3]; 3] = [
    [0.7538, 0.1986, 0.0476],
    [0.0457, 0.9418, 0.0125],
    [-0.0012, 0.0176, 0.9836],
];

struct Channel {
    min: f64,
    max: f64,
    gamma: f64,
    base_offset: f64,
    alternate_offset: f64,
}

struct Expectation<'a> {
    channels: [Channel; 3],
    to_bt2020: &'a [[f64; 3]; 3],
    weight: f64,
    sdr_white_nits: f64,
    gamma22: bool,
}

impl Expectation<'_> {
    /// Y', Cb, Cr as unrounded 10-bit limited-range code values for one base pixel and one
    /// gain-map pixel.
    fn yuv(&self, base: [u8; 3], gain: [u8; 3]) -> [f64; 3] {
        let mut hdr = [0.0; 3];
        for c in 0..3 {
            let ch = &self.channels[c];
            let mut linear = srgb_eotf(f64::from(base[c]) / 255.0);
            if self.gamma22 {
                linear = srgb_oetf(linear).powf(2.2);
            }
            let log_recovery = (f64::from(gain[c]) / 255.0).powf(1.0 / ch.gamma);
            let log_boost = ch.min * (1.0 - log_recovery) + ch.max * log_recovery;
            hdr[c] = if self.weight == 0.0 {
                linear
            } else {
                ((linear + ch.base_offset) * (log_boost * self.weight).exp2() - ch.alternate_offset)
                    .max(0.0)
            };
        }
        let m = self.to_bt2020;
        let pq: Vec<f64> = (0..3)
            .map(|r| {
                let linear = (m[r][0] * hdr[0] + m[r][1] * hdr[1] + m[r][2] * hdr[2]).max(0.0);
                pq_inverse_eotf(linear * self.sdr_white_nits / 10_000.0)
            })
            .collect();
        let y = 0.2627 * pq[0] + 0.6780 * pq[1] + 0.0593 * pq[2];
        let cb = (pq[2] - y) / 1.8814;
        let cr = (pq[0] - y) / 1.4746;
        [64.0 + 876.0 * y, 512.0 + 896.0 * cb, 512.0 + 896.0 * cr]
    }
}

/// The frame's Y', Cb, Cr at a luma position.
fn sample(planes: &Planes, x: usize, y: usize) -> [f64; 3] {
    let chroma = (y / 2) * (planes.width / 2) + x / 2;
    [
        f64::from(planes.y[y * planes.width + x]),
        f64::from(planes.u[chroma]),
        f64::from(planes.v[chroma]),
    ]
}

fn pixel(image: &jpeg::Pixels, x: usize, y: usize) -> [u8; 3] {
    let at = (y * image.width + x) * image.channels;
    if image.channels == 1 {
        [image.data[at]; 3]
    } else {
        [image.data[at], image.data[at + 1], image.data[at + 2]]
    }
}

/// The two images of a fixture, decoded and upright.
fn decoded(file: &[u8]) -> (jpeg::Pixels, jpeg::Pixels) {
    let located = gainmap::locate(file).unwrap();
    let orientation = located.primary.orientation.unwrap_or(1);
    (
        jpeg::decode(located.primary.bytes(file), "base")
            .unwrap()
            .oriented(orientation),
        jpeg::decode(located.gain_map.bytes(file), "gain map")
            .unwrap()
            .oriented(orientation),
    )
}

fn assert_close(actual: [f64; 3], expected: [f64; 3], what: &str) {
    // The frame holds rounded values, so allow half a code value plus a little for f32 maths.
    for (name, (a, e)) in ["Y", "Cb", "Cr"].iter().zip(actual.iter().zip(expected)) {
        assert!(
            (a - e).abs() <= 0.75,
            "{what}: {name} is {a}, expected {e:.2}"
        );
    }
}

fn xmp_fixture_channels() -> [Channel; 3] {
    // GainMapMin 0, GainMapMax 3, Gamma 1, both offsets 1/64.
    std::array::from_fn(|_| Channel {
        min: 0.0,
        max: 3.0,
        gamma: 1.0,
        base_offset: 1.0 / 64.0,
        alternate_offset: 1.0 / 64.0,
    })
}

/// Checks every patch of the XMP fixture (3 x 2 patches of 32 pixels; the gain map is half
/// size) against the expectation, in a frame scaled by `scale`.
fn check_xmp_fixture(options: &Options, expectation: &Expectation<'_>, scale: f64, what: &str) {
    let prepared = prepare(XMP_FIXTURE, options).unwrap();
    let (base, gain) = decoded(XMP_FIXTURE);
    for row in 0..2 {
        for column in 0..3 {
            let (x, y) = (column * 32 + 16, row * 32 + 16);
            let expected = expectation.yuv(pixel(&base, x, y), pixel(&gain, x / 2, y / 2));
            let (fx, fy) = (
                (x as f64 * scale) as usize & !1,
                (y as f64 * scale) as usize & !1,
            );
            let actual = sample(&prepared.planes, fx, fy);
            assert_close(actual, expected, &format!("{what}, patch {column},{row}"));
        }
    }
}

#[test]
fn xmp_fixture_is_read_as_designed() {
    let located = gainmap::locate(XMP_FIXTURE).unwrap();
    assert_eq!(located.source, gainmap::MetadataSource::Xmp);
    assert_eq!((located.primary.width, located.primary.height), (96, 64));
    assert_eq!(
        (
            located.gain_map.width,
            located.gain_map.height,
            located.gain_map.components
        ),
        (48, 32, 1)
    );
    assert_eq!(located.metadata.gain_map_max, [3.0; 3]);
    assert_eq!(located.metadata.alternate_hdr_headroom, 3.0);

    // The patches hold the colours the generator wrote (JPEG at quality 100 is within a level or two).
    let (base, gain) = decoded(XMP_FIXTURE);
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2);
    assert!(near(pixel(&base, 16, 16), [255, 255, 255]));
    assert!(near(pixel(&base, 48, 48), [40, 180, 60]));
    assert!(near(pixel(&base, 80, 48), [30, 60, 220]));
    assert!(near(pixel(&gain, 8, 8), [255; 3]));
    assert!(near(pixel(&gain, 24, 8), [128; 3]));
    assert!(near(pixel(&gain, 40, 8), [0; 3]));
}

#[test]
fn full_rendition_matches_hand_computed_values() {
    let options = Options::default();
    let expectation = Expectation {
        channels: xmp_fixture_channels(),
        to_bt2020: &SRGB_TO_BT2020,
        weight: 1.0,
        sdr_white_nits: 203.0,
        gamma22: false,
    };
    check_xmp_fixture(&options, &expectation, 1.0, "defaults");

    // White with the full 3 stops of gain is 8 x 203 = 1624 cd/m², neutral.
    let prepared = prepare(XMP_FIXTURE, &options).unwrap();
    let white = sample(&prepared.planes, 16, 16);
    let expected_luma = 64.0
        + 876.0 * pq_inverse_eotf((1.0 + 1.0 / 64.0) * 8.0 * 203.0 / 10_000.0 - 203.0 / 640_000.0);
    assert!(
        (white[0] - expected_luma).abs() <= 0.75,
        "{white:?} vs {expected_luma}"
    );
    assert_eq!((white[1], white[2]), (512.0, 512.0));
    assert!(
        (prepared.info.max_nits - 1646.0).abs() < 5.0,
        "{}",
        prepared.info.max_nits
    );
    assert_eq!(prepared.info.weight, 1.0);
    assert_eq!(prepared.info.headroom, 3.0);
    assert_eq!(prepared.info.base_colour_space, "sRGB");
    assert!(
        prepared
            .info
            .warnings
            .iter()
            .any(|w| w.contains("no ICC profile"))
    );
}

#[test]
fn sdr_white_headroom_cap_and_gamma_options_change_the_rendition_as_documented() {
    // SDR white at 100 cd/m².
    let options = Options {
        sdr_white_nits: 100.0,
        ..Options::default()
    };
    let expectation = Expectation {
        channels: xmp_fixture_channels(),
        to_bt2020: &SRGB_TO_BT2020,
        weight: 1.0,
        sdr_white_nits: 100.0,
        gamma22: false,
    };
    check_xmp_fixture(&options, &expectation, 1.0, "sdr white 100");

    // Capping the headroom at 1.5 of the gain map's 3 stops applies the map at weight 0.5.
    let options = Options {
        max_headroom: Some(1.5),
        ..Options::default()
    };
    let expectation = Expectation {
        weight: 0.5,
        sdr_white_nits: 203.0,
        ..expectation
    };
    check_xmp_fixture(&options, &expectation, 1.0, "headroom 1.5");
    let info = prepare(XMP_FIXTURE, &options).unwrap().info;
    assert_eq!(
        (info.weight, info.headroom, info.gain_map_headroom),
        (0.5, 1.5, 3.0)
    );

    // A cap of zero gives the SDR base image, placed at SDR white.
    let options = Options {
        max_headroom: Some(0.0),
        ..Options::default()
    };
    let expectation = Expectation {
        weight: 0.0,
        ..expectation
    };
    check_xmp_fixture(&options, &expectation, 1.0, "headroom 0");
    let prepared = prepare(XMP_FIXTURE, &options).unwrap();
    let white = sample(&prepared.planes, 16, 16);
    let expected = 64.0 + 876.0 * pq_inverse_eotf(203.0 / 10_000.0);
    assert!((white[0] - expected).abs() <= 0.75);
    assert!((prepared.info.max_nits - 203.0).abs() < 1.0);

    // Pure 2.2 power for the base image.
    let options = Options {
        base_transfer: BaseTransfer::Gamma22,
        ..Options::default()
    };
    let expectation = Expectation {
        weight: 1.0,
        gamma22: true,
        ..expectation
    };
    check_xmp_fixture(&options, &expectation, 1.0, "gamma 2.2");

    // The gain map's 3 stops still fit under PQ's 10 000 cd/m² with SDR white at 1000.
    let options = Options {
        sdr_white_nits: 1000.0,
        ..Options::default()
    };
    assert_eq!(prepare(XMP_FIXTURE, &options).unwrap().info.weight, 1.0);
}

#[test]
fn scaling_down_keeps_patch_values() {
    let options = Options {
        max_long_edge: 48,
        ..Options::default()
    };
    let prepared = prepare(XMP_FIXTURE, &options).unwrap();
    assert_eq!((prepared.planes.width, prepared.planes.height), (48, 32));
    assert_eq!((prepared.info.width, prepared.info.height), (48, 32));
    let expectation = Expectation {
        channels: xmp_fixture_channels(),
        to_bt2020: &SRGB_TO_BT2020,
        weight: 1.0,
        sdr_white_nits: 203.0,
        gamma22: false,
    };
    check_xmp_fixture(&options, &expectation, 0.5, "half size");

    // A pixel budget works the same way: 96x64 is 6144 pixels, a quarter of that halves each side.
    let options = Options {
        max_long_edge: 0,
        max_pixels: 1536,
        ..Options::default()
    };
    let prepared = prepare(XMP_FIXTURE, &options).unwrap();
    assert_eq!((prepared.planes.width, prepared.planes.height), (48, 32));

    // A non-integer factor.
    let options = Options {
        max_long_edge: 70,
        ..Options::default()
    };
    let prepared = prepare(XMP_FIXTURE, &options).unwrap();
    assert_eq!((prepared.planes.width, prepared.planes.height), (70, 46));
    check_xmp_fixture(&options, &expectation, 70.0 / 96.0, "70 wide");
}

#[test]
fn iso_fixture_uses_iso_metadata_p3_primaries_orientation_and_per_channel_gain() {
    let located = gainmap::locate(ISO_FIXTURE).unwrap();
    assert_eq!(located.source, gainmap::MetadataSource::Iso21496);
    assert_eq!(located.primary.orientation, Some(6));
    assert_eq!((located.primary.width, located.primary.height), (97, 65));
    assert_eq!(located.metadata.gain_map_min, [-0.5, 0.0, 0.25]);
    assert_eq!(located.metadata.gain_map_max, [2.0, 2.5, 3.0]);
    assert!((located.metadata.gamma[2] - 0.8).abs() < 1e-4);

    let prepared = prepare(ISO_FIXTURE, &Options::default()).unwrap();
    // Stored 97x65 and rotated: upright it is 65x97, cropped to even.
    assert_eq!((prepared.planes.width, prepared.planes.height), (64, 96));
    assert_eq!(prepared.info.orientation, 6);
    assert_eq!(prepared.info.base_colour_space, "Display P3");
    assert_eq!(prepared.info.metadata_source, "iso21496-1");
    assert!(
        prepared.info.warnings.is_empty(),
        "{:?}",
        prepared.info.warnings
    );

    let (base, gain) = decoded(ISO_FIXTURE);
    assert_eq!((base.width, base.height), (65, 97));
    // Upright, the top row of patches is white then red, as the generator laid them out.
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3);
    assert!(
        near(pixel(&base, 16, 16), [255, 255, 255]),
        "{:?}",
        pixel(&base, 16, 16)
    );
    assert!(
        near(pixel(&base, 48, 16), [255, 0, 0]),
        "{:?}",
        pixel(&base, 48, 16)
    );
    assert!(near(pixel(&base, 16, 48), [0, 255, 0]));
    assert!(near(pixel(&base, 48, 80), [20, 20, 20]));
    assert!(
        near(pixel(&gain, 48, 16), [200, 100, 50]),
        "{:?}",
        pixel(&gain, 48, 16)
    );

    let expectation = Expectation {
        channels: [
            Channel {
                min: -0.5,
                max: 2.0,
                gamma: 1.0,
                base_offset: 1.0 / 64.0,
                alternate_offset: 1.0 / 64.0,
            },
            Channel {
                min: 0.0,
                max: 2.5,
                gamma: 1.5,
                base_offset: 1.0 / 64.0,
                alternate_offset: 1.0 / 32.0,
            },
            Channel {
                min: 0.25,
                max: 3.0,
                gamma: 0.8,
                base_offset: 1.0 / 64.0,
                alternate_offset: 1.0 / 64.0,
            },
        ],
        to_bt2020: &P3_TO_BT2020,
        weight: 1.0,
        sdr_white_nits: 203.0,
        gamma22: false,
    };
    for row in 0..3 {
        for column in 0..2 {
            let (x, y) = (column * 32 + 16, row * 32 + 16);
            let expected = expectation.yuv(pixel(&base, x, y), pixel(&gain, x, y));
            assert_close(
                sample(&prepared.planes, x, y),
                expected,
                &format!("iso fixture, patch {column},{row}"),
            );
        }
    }
}

#[test]
fn the_mp4_holds_one_tagged_av1_frame() {
    let output = convert_jpeg(
        ISO_FIXTURE,
        &Options {
            content_light_level: true,
            ..Options::default()
        },
    )
    .unwrap();
    let file = &output.mp4;
    assert_eq!(&file[4..8], b"ftyp");

    let stbl = find_path(file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]).unwrap();
    let stsd = find_box(stbl.body, b"stsd").unwrap();
    let entry = find_box(&stsd.body[8..], b"av01").unwrap();
    assert_eq!(u16::from_be_bytes([entry.body[24], entry.body[25]]), 64);
    assert_eq!(u16::from_be_bytes([entry.body[26], entry.body[27]]), 96);
    let children = &entry.body[78..];
    // BT.2020 primaries (9), PQ (16), BT.2020 non-constant luminance (9), limited range.
    assert_eq!(
        find_box(children, b"colr").unwrap().body,
        b"nclx\x00\x09\x00\x10\x00\x09\x00"
    );
    let clli = find_box(children, b"clli").unwrap().body;
    let max_cll = u16::from_be_bytes([clli[0], clli[1]]);
    assert_eq!(f32::from(max_cll), output.info.max_nits.round());

    // The sample is a sequence header and a frame, and the sequence header says the same as colr.
    let mdat = find_box(file, b"mdat").unwrap();
    let obus = split_obus(mdat.body).unwrap();
    assert_eq!(
        obus.iter().map(|o| o.obu_type).collect::<Vec<_>>(),
        vec![1, 6]
    );
    let header = parse_sequence_header(obus[0].payload).unwrap();
    assert_eq!((header.max_frame_width, header.max_frame_height), (64, 96));
    assert_eq!(header.bit_depth, 10);
    assert_eq!(
        (
            header.color_primaries,
            header.transfer_characteristics,
            header.matrix_coefficients
        ),
        (9, 16, 9)
    );
    assert!(!header.full_range && !header.still_picture && !header.monochrome);
    // av1C repeats the sequence header.
    let av1c = find_box(children, b"av1C").unwrap().body;
    assert_eq!(&av1c[4..], obus[0].bytes);
    assert_eq!(av1c[2] & 0x40, 0x40, "high bit depth flag");

    // The still-picture option changes only the stream flags.
    let still = convert_jpeg(
        ISO_FIXTURE,
        &Options {
            still_picture: true,
            ..Options::default()
        },
    )
    .unwrap();
    let mdat = find_box(&still.mp4, b"mdat").unwrap();
    let header = parse_sequence_header(split_obus(mdat.body).unwrap()[0].payload).unwrap();
    assert!(header.still_picture && header.reduced_still_picture_header);
}

#[test]
fn files_without_a_usable_gain_map_are_refused_with_a_reason() {
    let located = gainmap::locate(XMP_FIXTURE).unwrap();
    // Only the primary image: the gain map was cut off.
    let cut = &XMP_FIXTURE[..located.primary.end];
    let error = prepare(cut, &Options::default()).err().unwrap();
    assert_eq!(error.kind, ErrorKind::NotGainMap);
    assert!(
        error.message.contains("declares a gain map"),
        "{}",
        error.message
    );

    // Cut in the middle of the gain map's image data: found, but incomplete.
    let damaged = &XMP_FIXTURE[..XMP_FIXTURE.len() - 20];
    let error = prepare(damaged, &Options::default()).err().unwrap();
    assert_eq!(error.kind, ErrorKind::InvalidJpeg);
    assert!(error.message.contains("cut short"), "{}", error.message);

    // Limits that cannot be met.
    let tiny = Options {
        max_long_edge: 8,
        ..Options::default()
    };
    assert_eq!(
        prepare(XMP_FIXTURE, &tiny).err().unwrap().kind,
        ErrorKind::Unsupported
    );
}

/// Damaged input must come back as an error, never a panic: in the wasm build a panic is a
/// trap that takes the worker down. Each fixture is cut short at many places and has bytes
/// overwritten at pseudo-random positions (a fixed sequence, so failures can be reproduced).
#[test]
fn damaged_files_never_panic() {
    let options = Options::default();
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut converted = 0;
    let mut refused = 0;
    for fixture in [XMP_FIXTURE, ISO_FIXTURE] {
        for cut in (0..fixture.len()).step_by(7) {
            match wasm_firefox_hdr::convert::convert(&fixture[..cut], &options) {
                Ok(_) => converted += 1,
                Err(_) => refused += 1,
            }
        }
        for _ in 0..400 {
            let mut file = fixture.to_vec();
            for _ in 0..1 + next() % 4 {
                let at = (next() % file.len() as u64) as usize;
                file[at] = next() as u8;
            }
            match wasm_firefox_hdr::convert::convert(&file, &options) {
                Ok(output) => {
                    assert_eq!(&output.mp4[4..8], b"ftyp");
                    converted += 1;
                }
                Err(_) => refused += 1,
            }
        }
    }
    // Most single-byte changes land in pixel data and still convert; every truncation fails.
    assert!(
        converted > 100 && refused > 100,
        "{converted} converted, {refused} refused"
    );
}
