//! Gain-map metadata: finding the gain map image in a JPEG file and reading its parameters from
//! ISO 21496-1 binary metadata or from Adobe/Ultra HDR `hdrgm` XMP.
//!
//! Both forms are normalised to the ISO 21496-1 model: a base image, an alternate image, and per
//! channel `alternate = (base + base_offset) * 2^(G * weight) - alternate_offset`, where
//! `G = gain_map_min + (gain_map_max - gain_map_min) * encoded^(1/gamma)`.

use crate::error::{Error, Result, err};
use crate::jpeg::{JpegImage, next_image_start, read_image, scan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataSource {
    Iso21496,
    Xmp,
}

impl MetadataSource {
    pub fn name(self) -> &'static str {
        match self {
            MetadataSource::Iso21496 => "iso21496-1",
            MetadataSource::Xmp => "xmp-hdrgm",
        }
    }
}

/// Gain-map parameters. Gains and headrooms are log2 (stops); offsets and gamma are linear.
#[derive(Debug, Clone, PartialEq)]
pub struct GainMapMetadata {
    pub gain_map_min: [f64; 3],
    pub gain_map_max: [f64; 3],
    pub gamma: [f64; 3],
    pub base_offset: [f64; 3],
    pub alternate_offset: [f64; 3],
    /// How far above SDR white the base image goes, in stops. Zero for an SDR base.
    pub base_hdr_headroom: f64,
    /// How far above SDR white the alternate (HDR) image goes, in stops.
    pub alternate_hdr_headroom: f64,
    /// True: the gain is applied in the base image's colour space. False: in the alternate
    /// image's colour space, given by the gain map image's ICC profile.
    pub use_base_colour_space: bool,
}

impl GainMapMetadata {
    /// The weight the gain map is applied at for a display with `target_headroom` stops of
    /// headroom (ISO 21496-1, 6.2): 0 shows the base image, 1 the full alternate image.
    pub fn weight(&self, target_headroom: f64) -> f64 {
        let span = self.alternate_hdr_headroom - self.base_hdr_headroom;
        if span <= 0.0 {
            return 1.0;
        }
        ((target_headroom - self.base_hdr_headroom) / span).clamp(0.0, 1.0)
    }

    fn validate(self) -> Result<Self> {
        let all_finite = self
            .gain_map_min
            .iter()
            .chain(&self.gain_map_max)
            .chain(&self.gamma)
            .chain(&self.base_offset)
            .chain(&self.alternate_offset)
            .chain([&self.base_hdr_headroom, &self.alternate_hdr_headroom])
            .all(|v| v.is_finite());
        if !all_finite {
            return Err(err!(
                InvalidMetadata,
                "the gain-map metadata contains a value that is not a number"
            ));
        }
        for c in 0..3 {
            if self.gamma[c] <= 0.0 {
                return Err(err!(
                    InvalidMetadata,
                    "the gain-map gamma must be positive, found {}",
                    self.gamma[c]
                ));
            }
            if self.gain_map_max[c] < self.gain_map_min[c] {
                return Err(err!(
                    InvalidMetadata,
                    "the gain-map maximum ({}) is below its minimum ({})",
                    self.gain_map_max[c],
                    self.gain_map_min[c]
                ));
            }
        }
        if self.base_hdr_headroom < 0.0 || self.alternate_hdr_headroom < 0.0 {
            return Err(err!(
                InvalidMetadata,
                "the gain-map headroom values must not be negative"
            ));
        }
        if self.alternate_hdr_headroom < self.base_hdr_headroom {
            return Err(err!(
                Unsupported,
                "the base image is the HDR rendition and the gain map leads to SDR; only SDR base images are supported"
            ));
        }
        Ok(self)
    }
}

/// Reads ISO 21496-1 gain-map metadata as stored in a JPEG APP2 segment (after the URN).
///
/// Layout: minimum_version u16, writer_version u16, flags u8 (bit 7: three channels, bit 6: use
/// base colour space, bit 3: common denominator), then the headrooms and per-channel values as
/// fractions. This follows the standard and libultrahdr's reader.
pub fn parse_iso_21496(payload: &[u8]) -> Result<GainMapMetadata> {
    struct Reader<'a> {
        data: &'a [u8],
        pos: usize,
    }
    impl Reader<'_> {
        fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
            let bytes = self.data.get(self.pos..self.pos + N).ok_or_else(|| {
                err!(
                    InvalidMetadata,
                    "the ISO 21496-1 gain-map metadata is cut short"
                )
            })?;
            self.pos += N;
            Ok(bytes.try_into().unwrap())
        }
        fn u32(&mut self) -> Result<u32> {
            Ok(u32::from_be_bytes(self.take()?))
        }
        fn i32(&mut self) -> Result<i32> {
            Ok(i32::from_be_bytes(self.take()?))
        }
    }
    fn fraction(numerator: f64, denominator: u32) -> Result<f64> {
        if denominator == 0 {
            return Err(err!(
                InvalidMetadata,
                "the ISO 21496-1 gain-map metadata has a zero denominator"
            ));
        }
        Ok(numerator / f64::from(denominator))
    }

    let mut r = Reader {
        data: payload,
        pos: 0,
    };
    let minimum_version = u16::from_be_bytes(r.take()?);
    if minimum_version != 0 {
        return Err(err!(
            Unsupported,
            "the gain-map metadata needs a reader for ISO 21496-1 version {minimum_version}; only version 0 is supported"
        ));
    }
    let _writer_version = u16::from_be_bytes(r.take()?);
    let flags = r.take::<1>()?[0];
    let channels = if flags & 0x80 != 0 { 3 } else { 1 };
    let use_base_colour_space = flags & 0x40 != 0;
    let common_denominator = if flags & 0x08 != 0 {
        Some(r.u32()?)
    } else {
        None
    };

    let unsigned = |r: &mut Reader| -> Result<f64> {
        let n = f64::from(r.u32()?);
        fraction(
            n,
            match common_denominator {
                Some(d) => d,
                None => r.u32()?,
            },
        )
    };
    let base_hdr_headroom = unsigned(&mut r)?;
    let alternate_hdr_headroom = unsigned(&mut r)?;
    let signed = |r: &mut Reader| -> Result<f64> {
        let n = f64::from(r.i32()?);
        fraction(
            n,
            match common_denominator {
                Some(d) => d,
                None => r.u32()?,
            },
        )
    };

    let mut m = GainMapMetadata {
        gain_map_min: [0.0; 3],
        gain_map_max: [0.0; 3],
        gamma: [1.0; 3],
        base_offset: [0.0; 3],
        alternate_offset: [0.0; 3],
        base_hdr_headroom,
        alternate_hdr_headroom,
        use_base_colour_space,
    };
    for c in 0..channels {
        m.gain_map_min[c] = signed(&mut r)?;
        m.gain_map_max[c] = signed(&mut r)?;
        m.gamma[c] = unsigned(&mut r)?;
        m.base_offset[c] = signed(&mut r)?;
        m.alternate_offset[c] = signed(&mut r)?;
    }
    if channels == 1 {
        for c in 1..3 {
            m.gain_map_min[c] = m.gain_map_min[0];
            m.gain_map_max[c] = m.gain_map_max[0];
            m.gamma[c] = m.gamma[0];
            m.base_offset[c] = m.base_offset[0];
            m.alternate_offset[c] = m.alternate_offset[0];
        }
    }
    m.validate()
}

const HDRGM_NAMESPACE: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";

/// True if the XMP packet declares the `hdrgm` namespace with a version, which is how the
/// primary image of an Ultra HDR / Adobe gain-map JPEG announces itself.
pub fn xmp_declares_gain_map(xmp: &[u8]) -> bool {
    let text = String::from_utf8_lossy(xmp);
    hdrgm_prefix(&text).is_some_and(|prefix| xmp_values(&text, &prefix, "Version").is_some())
}

/// True if the XMP packet holds the gain-map parameters themselves.
pub fn xmp_has_gain_map_parameters(xmp: &[u8]) -> bool {
    let text = String::from_utf8_lossy(xmp);
    hdrgm_prefix(&text).is_some_and(|prefix| xmp_values(&text, &prefix, "GainMapMax").is_some())
}

/// The prefix bound to the hdrgm namespace in this packet (normally "hdrgm").
fn hdrgm_prefix(xmp: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("={quote}{HDRGM_NAMESPACE}{quote}");
        if let Some(at) = xmp.find(&needle) {
            let before = &xmp[..at];
            let start = before.rfind("xmlns:")? + "xmlns:".len();
            let prefix = &before[start..];
            if !prefix.is_empty()
                && prefix
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
            {
                return Some(prefix.to_string());
            }
        }
    }
    None
}

/// The value(s) of property `prefix:name`, written as an attribute, as an element with text, or
/// as an element holding an `rdf:Seq` of `rdf:li` items (one per channel).
fn xmp_values(xmp: &str, prefix: &str, name: &str) -> Option<Vec<String>> {
    let qualified = format!("{prefix}:{name}");

    // Attribute form: hdrgm:GainMapMax="3.5"
    let mut from = 0;
    while let Some(found) = xmp[from..].find(&qualified) {
        let at = from + found;
        let after = &xmp[at + qualified.len()..];
        let preceded_by_space = xmp[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        let rest = after.trim_start();
        if preceded_by_space && let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start();
            if let Some(quote) = rest.chars().next().filter(|&c| c == '"' || c == '\'') {
                let value = &rest[1..];
                let end = value.find(quote)?;
                return Some(vec![value[..end].trim().to_string()]);
            }
        }
        from = at + qualified.len();
    }

    // Element form: <hdrgm:GainMapMax>3.5</hdrgm:GainMapMax>, possibly with an rdf:Seq inside.
    let open = format!("<{qualified}");
    let close = format!("</{qualified}>");
    let mut from = 0;
    while let Some(found) = xmp[from..].find(&open) {
        let at = from + found + open.len();
        from = at;
        let after = &xmp[at..];
        // Make sure the name ended here (not hdrgm:GainMapMaxFoo).
        if !after.starts_with('>') && !after.starts_with(char::is_whitespace) {
            continue;
        }
        let body_start = after.find('>')? + 1;
        let body_end = after.find(&close)?;
        if body_end < body_start {
            continue;
        }
        let body = &after[body_start..body_end];
        if body.contains("<rdf:li") {
            let mut items = Vec::new();
            let mut rest = body;
            while let Some(li) = rest.find("<rdf:li") {
                let item = &rest[li..];
                let start = item.find('>')? + 1;
                let end = item.find("</rdf:li>")?;
                items.push(item[start..end].trim().to_string());
                rest = &item[end + "</rdf:li>".len()..];
            }
            return Some(items);
        }
        return Some(vec![body.trim().to_string()]);
    }
    None
}

/// Reads `hdrgm` gain-map parameters from an XMP packet (Adobe Gain Map specification 1.0, also
/// used by Android's Ultra HDR format v1).
pub fn parse_hdrgm_xmp(xmp: &[u8]) -> Result<GainMapMetadata> {
    let text = String::from_utf8_lossy(xmp);
    let prefix = hdrgm_prefix(&text).ok_or_else(|| {
        err!(
            InvalidMetadata,
            "the XMP does not declare the hdrgm namespace"
        )
    })?;

    // One value applies to all channels; three values are per channel.
    let numbers = |name: &str, default: Option<f64>| -> Result<[f64; 3]> {
        let Some(values) = xmp_values(&text, &prefix, name) else {
            return default
                .map(|d| [d; 3])
                .ok_or_else(|| err!(InvalidMetadata, "the gain-map XMP is missing hdrgm:{name}"));
        };
        let parsed: Vec<f64> = values
            .iter()
            .map(|v| {
                v.parse::<f64>()
                    .map_err(|_| err!(InvalidMetadata, "hdrgm:{name} is not a number: \"{v}\""))
            })
            .collect::<Result<_>>()?;
        match parsed.as_slice() {
            [one] => Ok([*one; 3]),
            [r, g, b] => Ok([*r, *g, *b]),
            other => Err(err!(
                InvalidMetadata,
                "hdrgm:{name} has {} values; expected 1 or 3",
                other.len()
            )),
        }
    };
    let single =
        |name: &str, default: Option<f64>| -> Result<f64> { Ok(numbers(name, default)?[0]) };

    let base_is_hdr = xmp_values(&text, &prefix, "BaseRenditionIsHDR")
        .and_then(|v| v.first().map(|s| s.eq_ignore_ascii_case("true")))
        .unwrap_or(false);
    if base_is_hdr {
        return Err(err!(
            Unsupported,
            "the base image is the HDR rendition (hdrgm:BaseRenditionIsHDR); only SDR base images are supported"
        ));
    }

    GainMapMetadata {
        gain_map_min: numbers("GainMapMin", Some(0.0))?,
        gain_map_max: numbers("GainMapMax", None)?,
        gamma: numbers("Gamma", Some(1.0))?,
        base_offset: numbers("OffsetSDR", Some(1.0 / 64.0))?,
        alternate_offset: numbers("OffsetHDR", Some(1.0 / 64.0))?,
        base_hdr_headroom: single("HDRCapacityMin", Some(0.0))?,
        alternate_hdr_headroom: single("HDRCapacityMax", None)?,
        use_base_colour_space: true,
    }
    .validate()
}

/// A gain-map JPEG taken apart: the two images and the parameters that relate them.
#[derive(Debug, Clone)]
pub struct GainMapJpeg<'a> {
    pub primary: JpegImage<'a>,
    pub gain_map: JpegImage<'a>,
    pub metadata: GainMapMetadata,
    pub source: MetadataSource,
}

/// Metadata carried by one image, if any. ISO 21496-1 wins over XMP when both are present, as
/// in libultrahdr: it is the standard, and it is exact where XMP holds rounded decimals.
fn metadata_of(image: &JpegImage<'_>) -> Option<Result<(GainMapMetadata, MetadataSource)>> {
    // In the primary image the ISO segment holds only a version; the full form is longer.
    if let Some(payload) = image.iso_21496.filter(|p| p.len() > 4) {
        return Some(parse_iso_21496(payload).map(|m| (m, MetadataSource::Iso21496)));
    }
    image
        .xmp
        .iter()
        .find(|xmp| xmp_has_gain_map_parameters(xmp))
        .map(|xmp| parse_hdrgm_xmp(xmp).map(|m| (m, MetadataSource::Xmp)))
}

/// Finds the gain map image and its metadata in a JPEG file.
pub fn locate(file: &[u8]) -> Result<GainMapJpeg<'_>> {
    let primary = read_image(file, 0)?;

    // Candidate positions of further images: first what the MPF directory lists, then whatever
    // starts after the end of the primary image (some writers omit MPF).
    let mut candidates: Vec<usize> = primary
        .mpf_images
        .iter()
        .map(|&(offset, _)| offset)
        .collect();
    let mut scan_from = primary.end;
    let mut scanned = 0;
    while let Some(start) = next_image_start(file, scan_from) {
        if !candidates.contains(&start) {
            candidates.push(start);
        }
        scanned += 1;
        match read_image(file, start) {
            Ok(image) if image.complete && scanned < 16 => scan_from = image.end,
            _ => break,
        }
    }

    let mut first_error: Option<Error> = None;
    let mut first_other_image = None;
    for start in candidates {
        let Ok(image) = read_image(file, start) else {
            continue;
        };
        match metadata_of(&image) {
            Some(Ok((metadata, source))) => {
                return Ok(GainMapJpeg {
                    primary,
                    gain_map: image,
                    metadata,
                    source,
                });
            }
            Some(Err(error)) => {
                first_error.get_or_insert(error);
            }
            None => {
                first_other_image.get_or_insert(image);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }

    // Some writers put the parameters in the primary image's XMP instead of the gain map's.
    if let Some(gain_map) = first_other_image
        && let Some(result) = primary
            .xmp
            .iter()
            .find(|xmp| xmp_has_gain_map_parameters(xmp))
            .map(|xmp| parse_hdrgm_xmp(xmp))
    {
        return Ok(GainMapJpeg {
            primary,
            gain_map,
            metadata: result?,
            source: MetadataSource::Xmp,
        });
    }

    let declared =
        primary.iso_21496.is_some() || primary.xmp.iter().any(|xmp| xmp_declares_gain_map(xmp));
    if declared {
        Err(err!(
            NotGainMap,
            "the JPEG declares a gain map, but the gain map image is not in the file (was the file cut short or re-saved?)"
        ))
    } else {
        Err(err!(
            NotGainMap,
            "not a gain-map JPEG: no ISO 21496-1 or hdrgm metadata found"
        ))
    }
}

/// A cheap check for callers that only have the start of a file: does this JPEG announce a gain
/// map in its primary image's metadata? `locate` is the authority; this never reads pixels.
pub fn declares_gain_map(file: &[u8]) -> bool {
    scan(file, 0)
        .map(|primary| {
            primary.iso_21496.is_some() || primary.xmp.iter().any(|xmp| xmp_declares_gain_map(xmp))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::jpeg::test_support::*;

    /// The ISO 21496-1 payload of the gain map image in Greg Benz's sample (an Adobe export).
    const BENZ_ISO: &str = "0000000040000000000000000100833d7500400000fffffffe0000000100ff2483\
                            0040000000000001000000010000004d2de544770000004d2de54477";

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-5
    }

    const BENZ_XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 5.1.2">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description
      xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/"
      hdrgm:Version="1.0"
      hdrgm:GainMapMin="-2"
      hdrgm:GainMapMax="3.9866"
      hdrgm:Gamma="1"
      hdrgm:OffsetSDR="1e-07"
      hdrgm:OffsetHDR="1e-07"
      hdrgm:HDRCapacityMin="0"
      hdrgm:HDRCapacityMax="2.05063"
      hdrgm:BaseRenditionIsHDR="False"/>
  </rdf:RDF>
</x:xmpmeta>"#;

    #[test]
    fn iso_metadata_from_a_real_file_matches_its_xmp() {
        let iso = parse_iso_21496(&hex(BENZ_ISO)).unwrap();
        let xmp = parse_hdrgm_xmp(BENZ_XMP.as_bytes()).unwrap();
        assert!(iso.use_base_colour_space);
        for c in 0..3 {
            assert!(close(iso.gain_map_min[c], -2.0));
            assert!(close(iso.gain_map_max[c], 3.9866));
            assert!(close(iso.gamma[c], 1.0));
            assert!(close(iso.base_offset[c], 1e-7));
            assert!(close(iso.alternate_offset[c], 1e-7));
            assert!(close(iso.gain_map_max[c], xmp.gain_map_max[c]));
            assert!(close(iso.gain_map_min[c], xmp.gain_map_min[c]));
        }
        assert!(close(iso.base_hdr_headroom, 0.0));
        assert!(close(iso.alternate_hdr_headroom, 2.05063));
        assert!(close(xmp.alternate_hdr_headroom, 2.05063));
    }

    #[test]
    fn iso_three_channel_and_common_denominator_forms() {
        // Three channels, separate denominators.
        let mut payload = vec![0, 0, 0, 0, 0x80];
        let frac = |n: i32, d: u32| [n.to_be_bytes(), d.to_be_bytes()].concat();
        payload.extend(frac(0, 1)); // base headroom
        payload.extend(frac(3, 1)); // alternate headroom
        for c in 0..3i32 {
            payload.extend(frac(-(c + 1), 2)); // min
            payload.extend(frac(c + 5, 2)); // max
            payload.extend(frac(c + 2, 2)); // gamma
            payload.extend(frac(1, 64)); // base offset
            payload.extend(frac(1, 32)); // alternate offset
        }
        let m = parse_iso_21496(&payload).unwrap();
        assert!(!m.use_base_colour_space);
        assert_eq!(m.gain_map_min, [-0.5, -1.0, -1.5]);
        assert_eq!(m.gain_map_max, [2.5, 3.0, 3.5]);
        assert_eq!(m.gamma, [1.0, 1.5, 2.0]);
        assert_eq!(m.base_offset, [1.0 / 64.0; 3]);
        assert_eq!(m.alternate_offset, [1.0 / 32.0; 3]);
        assert_eq!(m.alternate_hdr_headroom, 3.0);

        // One channel, common denominator of 100.
        let mut payload = vec![0, 0, 0, 0, 0x48];
        payload.extend(100u32.to_be_bytes());
        for n in [0i32, 250, -50, 300, 100, 1, 2] {
            payload.extend(n.to_be_bytes());
        }
        let m = parse_iso_21496(&payload).unwrap();
        assert!(m.use_base_colour_space);
        assert_eq!(m.alternate_hdr_headroom, 2.5);
        assert_eq!(m.gain_map_min, [-0.5; 3]);
        assert_eq!(m.gain_map_max, [3.0; 3]);
        assert_eq!(m.gamma, [1.0; 3]);
        assert_eq!(m.base_offset, [0.01; 3]);
        assert_eq!(m.alternate_offset, [0.02; 3]);
    }

    #[test]
    fn iso_metadata_errors() {
        let good = hex(BENZ_ISO);
        assert_eq!(
            parse_iso_21496(&good[..20]).unwrap_err().kind,
            ErrorKind::InvalidMetadata
        );
        let mut newer = good.clone();
        newer[1] = 1; // minimum_version 1
        assert_eq!(
            parse_iso_21496(&newer).unwrap_err().kind,
            ErrorKind::Unsupported
        );
        let mut zero_denominator = good.clone();
        zero_denominator[9..13].fill(0); // base headroom denominator
        assert_eq!(
            parse_iso_21496(&zero_denominator).unwrap_err().kind,
            ErrorKind::InvalidMetadata
        );
    }

    #[test]
    fn xmp_defaults_and_element_form_with_per_channel_values() {
        let xmp = r#"<rdf:Description xmlns:hdrgm='http://ns.adobe.com/hdr-gain-map/1.0/'>
            <hdrgm:Version>1.0</hdrgm:Version>
            <hdrgm:GainMapMax><rdf:Seq><rdf:li>1.5</rdf:li><rdf:li>2</rdf:li><rdf:li> 2.5 </rdf:li></rdf:Seq></hdrgm:GainMapMax>
            <hdrgm:HDRCapacityMax>2.5</hdrgm:HDRCapacityMax>
        </rdf:Description>"#;
        let m = parse_hdrgm_xmp(xmp.as_bytes()).unwrap();
        assert_eq!(m.gain_map_max, [1.5, 2.0, 2.5]);
        assert_eq!(m.gain_map_min, [0.0; 3]);
        assert_eq!(m.gamma, [1.0; 3]);
        assert_eq!(m.base_offset, [1.0 / 64.0; 3]);
        assert_eq!(m.alternate_offset, [1.0 / 64.0; 3]);
        assert_eq!((m.base_hdr_headroom, m.alternate_hdr_headroom), (0.0, 2.5));
        assert!(m.use_base_colour_space);
    }

    #[test]
    fn xmp_with_another_prefix_for_the_namespace() {
        let xmp = r#"<rdf:Description xmlns:gm="http://ns.adobe.com/hdr-gain-map/1.0/" gm:Version="1.0"
            gm:GainMapMax="2" gm:HDRCapacityMax="2"/>"#;
        assert!(xmp_declares_gain_map(xmp.as_bytes()));
        assert_eq!(
            parse_hdrgm_xmp(xmp.as_bytes()).unwrap().gain_map_max,
            [2.0; 3]
        );
    }

    #[test]
    fn xmp_errors() {
        let missing = r#"<rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0"/>"#;
        assert_eq!(
            parse_hdrgm_xmp(missing.as_bytes()).unwrap_err().kind,
            ErrorKind::InvalidMetadata
        );
        assert!(xmp_declares_gain_map(missing.as_bytes()));
        assert!(!xmp_has_gain_map_parameters(missing.as_bytes()));

        let hdr_base = BENZ_XMP.replace(
            "BaseRenditionIsHDR=\"False\"",
            "BaseRenditionIsHDR=\"True\"",
        );
        assert_eq!(
            parse_hdrgm_xmp(hdr_base.as_bytes()).unwrap_err().kind,
            ErrorKind::Unsupported
        );

        let not_a_number = BENZ_XMP.replace("3.9866", "lots");
        assert_eq!(
            parse_hdrgm_xmp(not_a_number.as_bytes()).unwrap_err().kind,
            ErrorKind::InvalidMetadata
        );

        let negative_gamma = BENZ_XMP.replace("Gamma=\"1\"", "Gamma=\"-1\"");
        assert_eq!(
            parse_hdrgm_xmp(negative_gamma.as_bytes()).unwrap_err().kind,
            ErrorKind::InvalidMetadata
        );

        assert!(!xmp_declares_gain_map(b"<x:xmpmeta/>"));
    }

    #[test]
    fn weight_follows_the_target_headroom() {
        let m = parse_hdrgm_xmp(BENZ_XMP.as_bytes()).unwrap();
        assert_eq!(m.weight(0.0), 0.0);
        assert_eq!(m.weight(10.0), 1.0);
        assert!(close(m.weight(2.05063 / 2.0), 0.5));
        let mut lifted = m.clone();
        lifted.base_hdr_headroom = 1.0;
        lifted.alternate_hdr_headroom = 3.0;
        assert_eq!(lifted.weight(0.5), 0.0);
        assert!(close(lifted.weight(2.0), 0.5));
    }

    fn xmp_segment(xmp: &str) -> Vec<u8> {
        let mut body = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        body.extend_from_slice(xmp.as_bytes());
        segment(0xe1, &body)
    }

    fn iso_segment(payload: &[u8]) -> Vec<u8> {
        let mut body = b"urn:iso:std:iso:ts:21496:-1\0".to_vec();
        body.extend_from_slice(payload);
        segment(0xe2, &body)
    }

    const PRIMARY_XMP: &str = r#"<rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0"/>"#;

    #[test]
    fn locates_the_gain_map_through_mpf_and_prefers_iso_metadata() {
        let gain_map = fake_jpeg(
            4,
            4,
            1,
            &[xmp_segment(BENZ_XMP), iso_segment(&hex(BENZ_ISO))],
        );
        // Build the primary twice: once to learn its length, then with the real MPF offset.
        let build = |offset: u32| {
            fake_jpeg(
                8,
                8,
                3,
                &[
                    xmp_segment(PRIMARY_XMP),
                    iso_segment(&[0; 4]),
                    mpf_segment(offset, gain_map.len() as u32),
                ],
            )
        };
        let primary_len = build(0).len();
        let mpf_tiff_start = 2 + xmp_segment(PRIMARY_XMP).len() + iso_segment(&[0; 4]).len() + 8;
        let mut file = build((primary_len - mpf_tiff_start) as u32);
        file.extend_from_slice(&gain_map);

        assert!(declares_gain_map(&file));
        let found = locate(&file).unwrap();
        assert_eq!(found.source, MetadataSource::Iso21496);
        assert_eq!(found.gain_map.start, primary_len);
        assert_eq!((found.gain_map.width, found.gain_map.components), (4, 1));
        assert_eq!((found.primary.width, found.primary.components), (8, 3));
        assert!(close(found.metadata.gain_map_max[0], 3.9866));
    }

    #[test]
    fn locates_the_gain_map_without_mpf_and_reads_xmp_metadata() {
        let mut file = fake_jpeg(8, 8, 3, &[xmp_segment(PRIMARY_XMP)]);
        let primary_len = file.len();
        file.extend_from_slice(&fake_jpeg(4, 4, 1, &[xmp_segment(BENZ_XMP)]));
        let found = locate(&file).unwrap();
        assert_eq!(found.source, MetadataSource::Xmp);
        assert_eq!(found.gain_map.start, primary_len);
    }

    #[test]
    fn accepts_parameters_stored_in_the_primary_xmp() {
        let mut file = fake_jpeg(8, 8, 3, &[xmp_segment(BENZ_XMP)]);
        file.extend_from_slice(&fake_jpeg(4, 4, 1, &[]));
        let found = locate(&file).unwrap();
        assert_eq!(found.source, MetadataSource::Xmp);
        assert_eq!(found.gain_map.width, 4);
    }

    #[test]
    fn plain_and_truncated_files_are_not_gain_map_jpegs() {
        let plain = fake_jpeg(8, 8, 3, &[]);
        let error = locate(&plain).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotGainMap);
        assert!(error.message.contains("not a gain-map JPEG"));
        assert!(!declares_gain_map(&plain));

        // Declares a gain map, but the second image is missing.
        let cut = fake_jpeg(8, 8, 3, &[xmp_segment(PRIMARY_XMP)]);
        let error = locate(&cut).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotGainMap);
        assert!(error.message.contains("declares a gain map"));
        assert!(declares_gain_map(&cut));
        // The start of the file is enough, even if it ends before the frame header.
        let xmp_end = 2 + xmp_segment(PRIMARY_XMP).len();
        assert!(declares_gain_map(&cut[..xmp_end + 3]));
        assert!(!declares_gain_map(&cut[..xmp_end - 10]));

        // A second image that is not a gain map (say, a preview).
        let mut with_preview = fake_jpeg(8, 8, 3, &[]);
        with_preview.extend_from_slice(&fake_jpeg(4, 4, 3, &[]));
        assert_eq!(
            locate(&with_preview).unwrap_err().kind,
            ErrorKind::NotGainMap
        );
    }

    #[test]
    fn bad_metadata_in_the_gain_map_is_reported_as_such() {
        let mut file = fake_jpeg(8, 8, 3, &[xmp_segment(PRIMARY_XMP)]);
        file.extend_from_slice(&fake_jpeg(4, 4, 1, &[iso_segment(&hex(BENZ_ISO)[..20])]));
        assert_eq!(locate(&file).unwrap_err().kind, ErrorKind::InvalidMetadata);
    }
}
