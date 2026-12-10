//! A minimal ICC profile reader: just enough to learn an RGB image's primaries and tone curve.
//!
//! Only matrix/TRC profiles are understood (three colorant tags and three tone curves), which is
//! what cameras, phones and photo editors embed in JPEGs. Anything else is reported as an error
//! and the caller falls back to sRGB.

use crate::color::{
    ADOBE_RGB, BT2020, DISPLAY_P3, Mat3, Primaries, SRGB, colorant_chromaticities_d65,
    icc_colorants_to_bt2020, rgb_to_rgb, srgb_eotf,
};

/// A tone reproduction curve: encoded value (0 to 1) to linear light (0 to 1).
#[derive(Debug, Clone, PartialEq)]
pub enum Curve {
    /// `y = x^gamma`
    Gamma(f64),
    /// ICC parametricCurveType: function type 0 to 4 and its parameters g, a, b, c, d, e, f.
    Parametric { kind: u16, params: [f64; 7] },
    /// Sampled curve, evenly spaced over 0 to 1, values 0 to 65535.
    Table(Vec<u16>),
    /// The sRGB curve (used when a file has no profile).
    Srgb,
}

impl Curve {
    pub fn eval(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        let y = match self {
            Curve::Gamma(gamma) => x.powf(*gamma),
            Curve::Srgb => srgb_eotf(x),
            Curve::Parametric {
                kind,
                params: [g, a, b, c, d, e, f],
            } => match kind {
                0 => x.powf(*g),
                1 => {
                    if x >= -b / a {
                        (a * x + b).powf(*g)
                    } else {
                        0.0
                    }
                }
                2 => {
                    if x >= -b / a {
                        (a * x + b).powf(*g) + c
                    } else {
                        *c
                    }
                }
                3 => {
                    if x >= *d {
                        (a * x + b).powf(*g)
                    } else {
                        c * x
                    }
                }
                _ => {
                    if x >= *d {
                        (a * x + b).powf(*g) + e
                    } else {
                        c * x + f
                    }
                }
            },
            Curve::Table(table) => {
                let position = x * (table.len() - 1) as f64;
                let index = (position as usize).min(table.len() - 2);
                let fraction = position - index as f64;
                (f64::from(table[index]) * (1.0 - fraction)
                    + f64::from(table[index + 1]) * fraction)
                    / 65535.0
            }
        };
        if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// What an image's colour space means for this library.
#[derive(Debug, Clone, PartialEq)]
pub struct ColourSpace {
    /// A short name for reports: "sRGB", "Display P3", "BT.2020", "Adobe RGB", or "custom".
    pub name: String,
    /// The profile's own description, if it has one.
    pub description: Option<String>,
    /// Encoded value to linear light, per channel.
    pub curves: [Curve; 3],
    /// Linear RGB in this space to linear BT.2020 RGB.
    pub to_bt2020: Mat3,
}

impl ColourSpace {
    pub fn srgb() -> Self {
        ColourSpace {
            name: "sRGB".into(),
            description: None,
            curves: [Curve::Srgb, Curve::Srgb, Curve::Srgb],
            to_bt2020: rgb_to_rgb(&SRGB, &BT2020),
        }
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn s15_fixed16(data: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?)) / 65536.0)
}

fn tag<'a>(profile: &'a [u8], signature: &[u8; 4]) -> Option<&'a [u8]> {
    let count = u32_at(profile, 128)? as usize;
    for i in 0..count.min(200) {
        let entry = 132 + i * 12;
        if profile.get(entry..entry + 4)? == signature {
            let offset = u32_at(profile, entry + 4)? as usize;
            let size = u32_at(profile, entry + 8)? as usize;
            return profile.get(offset..offset.checked_add(size)?);
        }
    }
    None
}

fn xyz_tag(profile: &[u8], signature: &[u8; 4]) -> Option<[f64; 3]> {
    let data = tag(profile, signature)?;
    if data.get(0..4)? != b"XYZ " {
        return None;
    }
    Some([
        s15_fixed16(data, 8)?,
        s15_fixed16(data, 12)?,
        s15_fixed16(data, 16)?,
    ])
}

fn curve_tag(profile: &[u8], signature: &[u8; 4]) -> Option<Curve> {
    let data = tag(profile, signature)?;
    match data.get(0..4)? {
        b"curv" => {
            let count = u32_at(data, 8)? as usize;
            match count {
                0 => Some(Curve::Gamma(1.0)),
                1 => Some(Curve::Gamma(f64::from(u16_at(data, 12)?) / 256.0)),
                _ => {
                    let values: Option<Vec<u16>> =
                        (0..count).map(|i| u16_at(data, 12 + i * 2)).collect();
                    Some(Curve::Table(values?))
                }
            }
        }
        b"para" => {
            let kind = u16_at(data, 8)?;
            let count = match kind {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => return None,
            };
            let mut params = [0.0; 7];
            for (i, value) in params.iter_mut().take(count).enumerate() {
                *value = s15_fixed16(data, 12 + i * 4)?;
            }
            Some(Curve::Parametric { kind, params })
        }
        _ => None,
    }
}

fn description(profile: &[u8]) -> Option<String> {
    let data = tag(profile, b"desc")?;
    let text = match data.get(0..4)? {
        // ICC v2 textDescriptionType: an ASCII string with its length (including the terminator).
        b"desc" => {
            let length = u32_at(data, 8)? as usize;
            String::from_utf8_lossy(data.get(12..12 + length)?)
                .trim_end_matches('\0')
                .to_string()
        }
        // ICC v4 multiLocalizedUnicodeType: take the first record (UTF-16BE).
        b"mluc" => {
            if u32_at(data, 8)? == 0 {
                return None;
            }
            let length = u32_at(data, 20)? as usize;
            let offset = u32_at(data, 24)? as usize;
            let units: Vec<u16> = data
                .get(offset..offset + length)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn name_for(colorants_d50: &Mat3) -> &'static str {
    let found = colorant_chromaticities_d65(colorants_d50);
    let matches = |p: &Primaries| {
        [p.red, p.green, p.blue]
            .iter()
            .zip(found)
            .all(|(want, have)| {
                (want[0] - have[0]).abs() < 0.006 && (want[1] - have[1]).abs() < 0.006
            })
    };
    if matches(&SRGB) {
        "sRGB"
    } else if matches(&DISPLAY_P3) {
        "Display P3"
    } else if matches(&BT2020) {
        "BT.2020"
    } else if matches(&ADOBE_RGB) {
        "Adobe RGB"
    } else {
        "custom"
    }
}

/// True if the profile declares a PQ or HLG transfer function through a `cicp` tag (ICC 4.4):
/// such an image is already HDR and cannot be the SDR base of a gain map.
pub fn declares_hdr_transfer(profile: &[u8]) -> bool {
    tag(profile, b"cicp")
        .is_some_and(|cicp| cicp.get(0..4) == Some(b"cicp") && matches!(cicp.get(9), Some(16 | 18)))
}

/// Reads an ICC profile. The error is a short reason, for a warning to the caller.
pub fn parse(profile: &[u8]) -> Result<ColourSpace, String> {
    if profile.len() < 132 || profile.get(36..40) != Some(b"acsp") {
        return Err("it is not an ICC profile".into());
    }
    let description = description(profile);
    match profile.get(16..20) {
        Some(b"RGB ") => {
            let (Some(r), Some(g), Some(b)) = (
                xyz_tag(profile, b"rXYZ"),
                xyz_tag(profile, b"gXYZ"),
                xyz_tag(profile, b"bXYZ"),
            ) else {
                return Err("it has no colorant tags (not a matrix profile)".into());
            };
            let (Some(rc), Some(gc), Some(bc)) = (
                curve_tag(profile, b"rTRC"),
                curve_tag(profile, b"gTRC"),
                curve_tag(profile, b"bTRC"),
            ) else {
                return Err("it has no usable tone curves".into());
            };
            let colorants: Mat3 = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
            let to_bt2020 =
                icc_colorants_to_bt2020(&colorants).ok_or("its colorants are degenerate")?;
            Ok(ColourSpace {
                name: name_for(&colorants).into(),
                description,
                curves: [rc, gc, bc],
                to_bt2020,
            })
        }
        Some(b"GRAY") => {
            let curve = curve_tag(profile, b"kTRC").ok_or("it has no usable tone curve")?;
            Ok(ColourSpace {
                name: "grey".into(),
                description,
                curves: [curve.clone(), curve.clone(), curve],
                to_bt2020: rgb_to_rgb(&SRGB, &BT2020),
            })
        }
        _ => Err("it is not an RGB or grey profile".into()),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    /// Builds a matrix/TRC RGB profile from colorants (D50-relative XYZ) and one curve tag body
    /// shared by the three channels.
    pub fn build_profile(colorants: [[f64; 3]; 3], curve: &[u8], description: &str) -> Vec<u8> {
        let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
        let xyz = |v: [f64; 3]| {
            let mut out = b"XYZ \0\0\0\0".to_vec();
            v.iter().for_each(|&c| out.extend_from_slice(&fixed(c)));
            out
        };
        let mut desc = b"desc\0\0\0\0".to_vec();
        desc.extend_from_slice(&(description.len() as u32 + 1).to_be_bytes());
        desc.extend_from_slice(description.as_bytes());
        desc.push(0);
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"desc", desc),
            (b"rXYZ", xyz(colorants[0])),
            (b"gXYZ", xyz(colorants[1])),
            (b"bXYZ", xyz(colorants[2])),
            (b"rTRC", curve.to_vec()),
            (b"gTRC", curve.to_vec()),
            (b"bTRC", curve.to_vec()),
        ];
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(b"RGB ");
        profile[20..24].copy_from_slice(b"XYZ ");
        profile[36..40].copy_from_slice(b"acsp");
        profile.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        let mut offset = 132 + tags.len() * 12;
        let mut bodies = Vec::new();
        for (signature, body) in &tags {
            profile.extend_from_slice(*signature);
            profile.extend_from_slice(&(offset as u32).to_be_bytes());
            profile.extend_from_slice(&(body.len() as u32).to_be_bytes());
            offset += body.len();
            bodies.extend_from_slice(body);
        }
        profile.extend_from_slice(&bodies);
        let size = profile.len() as u32;
        profile[0..4].copy_from_slice(&size.to_be_bytes());
        profile
    }

    /// parametricCurveType 3 with the sRGB constants, as in Apple's Display P3 profile.
    pub fn srgb_parametric_curve() -> Vec<u8> {
        let mut out = b"para\0\0\0\0\0\x03\0\0".to_vec();
        for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
            out.extend_from_slice(&((v * 65536.0_f64).round() as i32).to_be_bytes());
        }
        out
    }

    /// curveType with a single gamma value.
    pub fn gamma_curve(gamma: f64) -> Vec<u8> {
        let mut out = b"curv\0\0\0\0\0\0\0\x01".to_vec();
        out.extend_from_slice(&((gamma * 256.0).round() as u16).to_be_bytes());
        out
    }

    /// Colorants (as rows r, g, b of D50-relative XYZ) found in Display P3 profiles.
    pub const P3_COLORANTS: [[f64; 3]; 3] = [
        [0.5151, 0.2412, -0.0011],
        [0.2920, 0.6922, 0.0419],
        [0.1571, 0.0666, 0.7841],
    ];
    /// Colorants found in sRGB profiles.
    pub const SRGB_COLORANTS: [[f64; 3]; 3] = [
        [0.4361, 0.2225, 0.0139],
        [0.3851, 0.7169, 0.0971],
        [0.1431, 0.0606, 0.7141],
    ];
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn reads_a_display_p3_profile() {
        let profile = build_profile(P3_COLORANTS, &srgb_parametric_curve(), "Display P3");
        let space = parse(&profile).unwrap();
        assert_eq!(space.name, "Display P3");
        assert_eq!(space.description.as_deref(), Some("Display P3"));
        // The curve is the sRGB one.
        for i in 0..=255 {
            let v = i as f64 / 255.0;
            assert!(
                (space.curves[0].eval(v) - srgb_eotf(v)).abs() < 2e-4,
                "at {v}"
            );
        }
        // Pure P3 red lands inside BT.2020, with the published coefficients.
        let expected = [
            [0.7538, 0.1986, 0.0476],
            [0.0457, 0.9418, 0.0125],
            [-0.0012, 0.0176, 0.9836],
        ];
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (space.to_bt2020[r][c] - expected[r][c]).abs() < 2e-3,
                    "[{r}][{c}]"
                );
            }
            assert!((space.to_bt2020[r].iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn reads_an_srgb_profile_with_a_gamma_curve() {
        let profile = build_profile(SRGB_COLORANTS, &gamma_curve(2.2), "sRGB-ish");
        let space = parse(&profile).unwrap();
        assert_eq!(space.name, "sRGB");
        assert!((space.curves[1].eval(0.5) - 0.5f64.powf(2.19921875)).abs() < 1e-9);
    }

    #[test]
    fn sampled_curves_interpolate() {
        let curve = Curve::Table(vec![0, 16384, 65535]);
        assert!((curve.eval(0.25) - 0.125).abs() < 1e-4);
        assert!((curve.eval(0.75) - 0.625).abs() < 1e-4);
        assert_eq!(curve.eval(1.0), 1.0);
        assert_eq!(curve.eval(2.0), 1.0);
    }

    #[test]
    fn parametric_curve_types() {
        let p = |kind, params| Curve::Parametric { kind, params };
        assert!((p(0, [2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).eval(0.5) - 0.25).abs() < 1e-12);
        // type 1: (a x + b)^g above -b/a, else 0
        let one = p(1, [2.0, 2.0, -0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(one.eval(0.2), 0.0);
        assert!((one.eval(0.75) - 1.0).abs() < 1e-12);
        // type 4: (a x + b)^g + e above d, else c x + f
        let four = p(4, [1.0, 0.5, 0.0, 0.25, 0.5, 0.1, 0.05]);
        assert!((four.eval(0.4) - 0.15).abs() < 1e-12);
        assert!((four.eval(0.8) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn rejects_what_it_cannot_use() {
        assert!(parse(b"not a profile").is_err());
        let mut cmyk = build_profile(SRGB_COLORANTS, &gamma_curve(2.2), "x");
        cmyk[16..20].copy_from_slice(b"CMYK");
        assert!(parse(&cmyk).is_err());
        // No tone curves.
        let mut no_curves = build_profile(SRGB_COLORANTS, &gamma_curve(2.2), "x");
        for i in 0..7 {
            let entry = 132 + i * 12;
            if &no_curves[entry + 1..entry + 4] == b"TRC" {
                no_curves[entry..entry + 4].copy_from_slice(b"none");
            }
        }
        assert!(parse(&no_curves).unwrap_err().contains("tone curves"));
    }

    #[test]
    fn srgb_default_matches_the_standard() {
        let space = ColourSpace::srgb();
        assert!((space.curves[0].eval(0.5) - 0.214_041).abs() < 1e-6);
        assert!((space.to_bt2020[0][0] - 0.6274).abs() < 1e-4);
    }
}
