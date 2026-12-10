//! Colour maths: 3x3 matrices between RGB colour spaces, the PQ transfer function, and
//! BT.2020 Y'CbCr.

pub type Mat3 = [[f64; 3]; 3];

pub const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn mat_mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

pub fn mat_vec(m: &Mat3, v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// Inverse of a 3x3 matrix, or `None` if it is singular.
pub fn mat_inverse(m: &Mat3) -> Option<Mat3> {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det = m[0][0] * cofactor(0, 0) + m[0][1] * cofactor(0, 1) + m[0][2] * cofactor(0, 2);
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = cofactor(c, r) / det; // transpose of the cofactor matrix
        }
    }
    Some(out)
}

/// Scales each row so that it sums to one, so that equal RGB in gives equal RGB out. Matrices
/// derived from rounded profile data are off by a few parts in ten thousand; this keeps neutral
/// colours exactly neutral.
pub fn normalise_rows(m: &Mat3) -> Mat3 {
    let mut out = *m;
    for row in &mut out {
        let sum: f64 = row.iter().sum();
        if sum.abs() > 1e-9 {
            row.iter_mut().for_each(|v| *v /= sum);
        }
    }
    out
}

/// CIE xy chromaticities of red, green, blue and white.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Primaries {
    pub red: [f64; 2],
    pub green: [f64; 2],
    pub blue: [f64; 2],
    pub white: [f64; 2],
}

pub const D65: [f64; 2] = [0.3127, 0.3290];
/// The ICC profile connection space white (D50), as XYZ.
pub const D50_XYZ: [f64; 3] = [0.9642, 1.0, 0.8249];

pub const SRGB: Primaries = Primaries {
    red: [0.64, 0.33],
    green: [0.30, 0.60],
    blue: [0.15, 0.06],
    white: D65,
};
pub const DISPLAY_P3: Primaries = Primaries {
    red: [0.680, 0.320],
    green: [0.265, 0.690],
    blue: [0.150, 0.060],
    white: D65,
};
pub const BT2020: Primaries = Primaries {
    red: [0.708, 0.292],
    green: [0.170, 0.797],
    blue: [0.131, 0.046],
    white: D65,
};
pub const ADOBE_RGB: Primaries = Primaries {
    red: [0.64, 0.33],
    green: [0.21, 0.71],
    blue: [0.15, 0.06],
    white: D65,
};

fn xy_to_xyz(xy: [f64; 2]) -> [f64; 3] {
    [xy[0] / xy[1], 1.0, (1.0 - xy[0] - xy[1]) / xy[1]]
}

/// The matrix from linear RGB with these primaries to CIE XYZ (relative to the space's own white).
pub fn rgb_to_xyz(p: &Primaries) -> Mat3 {
    let (r, g, b) = (xy_to_xyz(p.red), xy_to_xyz(p.green), xy_to_xyz(p.blue));
    let columns: Mat3 = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    let scale = mat_vec(
        &mat_inverse(&columns).expect("primaries are not collinear"),
        xy_to_xyz(p.white),
    );
    let mut out = columns;
    for row in &mut out {
        for (cell, s) in row.iter_mut().zip(scale) {
            *cell *= s;
        }
    }
    out
}

/// Bradford chromatic adaptation from one white point to another (both as XYZ).
pub fn bradford(from_white: [f64; 3], to_white: [f64; 3]) -> Mat3 {
    const CONE: Mat3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let from = mat_vec(&CONE, from_white);
    let to = mat_vec(&CONE, to_white);
    let scale: Mat3 = [
        [to[0] / from[0], 0.0, 0.0],
        [0.0, to[1] / from[1], 0.0],
        [0.0, 0.0, to[2] / from[2]],
    ];
    mat_mul(
        &mat_inverse(&CONE).expect("Bradford matrix is invertible"),
        &mat_mul(&scale, &CONE),
    )
}

/// The matrix from linear RGB in one set of primaries to linear RGB in another (same white).
pub fn rgb_to_rgb(from: &Primaries, to: &Primaries) -> Mat3 {
    let to_xyz = rgb_to_xyz(from);
    let from_xyz = mat_inverse(&rgb_to_xyz(to)).expect("primaries are not collinear");
    normalise_rows(&mat_mul(&from_xyz, &to_xyz))
}

/// The matrix from linear RGB, whose primaries are given as XYZ colorants relative to D50 (the
/// form ICC profiles store them in), to linear BT.2020 RGB.
pub fn icc_colorants_to_bt2020(colorants_d50: &Mat3) -> Option<Mat3> {
    let d65 = xy_to_xyz(D65);
    let adapt = bradford(D50_XYZ, d65);
    let xyz_to_2020 = mat_inverse(&rgb_to_xyz(&BT2020))?;
    let m = mat_mul(&xyz_to_2020, &mat_mul(&adapt, colorants_d50));
    m.iter()
        .flatten()
        .all(|v| v.is_finite())
        .then(|| normalise_rows(&m))
}

/// The xy chromaticities of colorants given relative to D50, after adapting them to D65.
pub fn colorant_chromaticities_d65(colorants_d50: &Mat3) -> [[f64; 2]; 3] {
    let adapted = mat_mul(&bradford(D50_XYZ, xy_to_xyz(D65)), colorants_d50);
    let mut out = [[0.0; 2]; 3];
    for (c, xy) in out.iter_mut().enumerate() {
        let (x, y, z) = (adapted[0][c], adapted[1][c], adapted[2][c]);
        let sum = x + y + z;
        *xy = [x / sum, y / sum];
    }
    out
}

/// The sRGB electro-optical transfer function (IEC 61966-2-1): encoded value to linear light.
pub fn srgb_eotf(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Inverse of [`srgb_eotf`].
pub fn srgb_oetf(l: f64) -> f64 {
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;

/// SMPTE ST 2084 (PQ) inverse EOTF: luminance as a fraction of 10 000 cd/m² to signal, 0 to 1.
pub fn pq_inverse_eotf(luminance: f64) -> f64 {
    let y = luminance.clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

/// SMPTE ST 2084 (PQ) EOTF: signal, 0 to 1, to luminance as a fraction of 10 000 cd/m².
pub fn pq_eotf(signal: f64) -> f64 {
    let p = signal.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1)
}

/// A table for the PQ inverse EOTF. Two `powf` calls per sample are too slow for millions of
/// pixels; this indexes a table by the fourth root of the luminance (two square roots), which
/// spreads the entries evenly enough that linear interpolation is accurate to well under a
/// thousandth of a 10-bit code value (see the test).
pub struct PqTable {
    table: Vec<f32>,
}

impl PqTable {
    const SIZE: usize = 4096;

    pub fn new() -> Self {
        let table = (0..=Self::SIZE)
            .map(|i| {
                let t = i as f64 / Self::SIZE as f64;
                pq_inverse_eotf(t * t * t * t) as f32
            })
            .collect();
        PqTable { table }
    }

    /// `luminance` is a fraction of 10 000 cd/m²; values outside 0 to 1 are clamped.
    #[inline]
    #[allow(clippy::manual_clamp)]
    pub fn encode(&self, luminance: f32) -> f32 {
        // max/min rather than clamp: they turn a NaN into a number.
        let t = luminance.max(0.0).min(1.0).sqrt().sqrt() * Self::SIZE as f32;
        let index = (t as usize).min(Self::SIZE - 1);
        let fraction = t - index as f32;
        let (a, b) = (self.table[index], self.table[index + 1]);
        a + (b - a) * fraction
    }
}

impl Default for PqTable {
    fn default() -> Self {
        Self::new()
    }
}

/// BT.2020 non-constant-luminance luma coefficients.
pub const KR: f32 = 0.2627;
pub const KG: f32 = 0.6780;
pub const KB: f32 = 0.0593;

/// Non-linear R'G'B' (0 to 1) to Y'CbCr, BT.2020 non-constant luminance. Y' is 0 to 1, Cb and
/// Cr are -0.5 to 0.5.
#[inline]
pub fn rgb_to_ycbcr(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let y = KR * r + KG * g + KB * b;
    (
        y,
        (b - y) / (2.0 * (1.0 - KB)),
        (r - y) / (2.0 * (1.0 - KR)),
    )
}

/// Inverse of [`rgb_to_ycbcr`].
pub fn ycbcr_to_rgb(y: f32, cb: f32, cr: f32) -> (f32, f32, f32) {
    let r = y + 2.0 * (1.0 - KR) * cr;
    let b = y + 2.0 * (1.0 - KB) * cb;
    (r, (y - KR * r - KB * b) / KG, b)
}

/// 10-bit limited ("video") range quantisation: Y' 0..1 to 64..940.
#[inline]
pub fn quantise_luma(y: f32) -> u16 {
    (64.0 + 876.0 * y + 0.5).clamp(64.0, 940.0) as u16
}

/// 10-bit limited range quantisation for Cb and Cr: -0.5..0.5 to 64..960.
#[inline]
pub fn quantise_chroma(c: f32) -> u16 {
    (512.0 + 896.0 * c + 0.5).clamp(64.0, 960.0) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_matrix_close(actual: &Mat3, expected: &Mat3, tolerance: f64) {
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (actual[r][c] - expected[r][c]).abs() < tolerance,
                    "[{r}][{c}]: {} vs {}",
                    actual[r][c],
                    expected[r][c]
                );
            }
        }
    }

    #[test]
    fn inverse_times_matrix_is_identity() {
        let m = rgb_to_xyz(&DISPLAY_P3);
        assert_matrix_close(&mat_mul(&mat_inverse(&m).unwrap(), &m), &IDENTITY, 1e-12);
        assert!(mat_inverse(&[[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 1.0, 0.0]]).is_none());
    }

    #[test]
    fn srgb_to_xyz_matches_the_published_matrix() {
        // IEC 61966-2-1
        let expected = [
            [0.4124, 0.3576, 0.1805],
            [0.2126, 0.7152, 0.0722],
            [0.0193, 0.1192, 0.9505],
        ];
        assert_matrix_close(&rgb_to_xyz(&SRGB), &expected, 5e-4);
    }

    #[test]
    fn conversions_to_bt2020_match_published_matrices() {
        // ITU-R BT.2087, BT.709 to BT.2020
        let from_709 = [
            [0.6274, 0.3293, 0.0433],
            [0.0691, 0.9195, 0.0114],
            [0.0164, 0.0880, 0.8956],
        ];
        assert_matrix_close(&rgb_to_rgb(&SRGB, &BT2020), &from_709, 1e-4);
        // Display P3 to BT.2020 (as commonly tabulated, e.g. in colour-science)
        let from_p3 = [
            [0.7538, 0.1986, 0.0476],
            [0.0457, 0.9418, 0.0125],
            [-0.0012, 0.0176, 0.9836],
        ];
        assert_matrix_close(&rgb_to_rgb(&DISPLAY_P3, &BT2020), &from_p3, 1e-4);
        assert_matrix_close(&rgb_to_rgb(&BT2020, &BT2020), &IDENTITY, 1e-12);
    }

    #[test]
    fn white_stays_white() {
        for from in [SRGB, DISPLAY_P3, ADOBE_RGB] {
            let white = mat_vec(&rgb_to_rgb(&from, &BT2020), [1.0, 1.0, 1.0]);
            assert!(white.iter().all(|v| (v - 1.0).abs() < 1e-12), "{white:?}");
        }
    }

    #[test]
    fn icc_style_srgb_colorants_give_the_bt709_to_bt2020_matrix() {
        // The D50-adapted colorants found in sRGB ICC profiles (sRGB IEC61966-2.1).
        let colorants = [
            [0.4361, 0.3851, 0.1431],
            [0.2225, 0.7169, 0.0606],
            [0.0139, 0.0971, 0.7141],
        ];
        let expected = [
            [0.6274, 0.3293, 0.0433],
            [0.0691, 0.9195, 0.0114],
            [0.0164, 0.0880, 0.8956],
        ];
        assert_matrix_close(
            &icc_colorants_to_bt2020(&colorants).unwrap(),
            &expected,
            1e-3,
        );
        let xy = colorant_chromaticities_d65(&colorants);
        for (found, wanted) in xy.iter().zip([SRGB.red, SRGB.green, SRGB.blue]) {
            assert!(
                (found[0] - wanted[0]).abs() < 2e-3 && (found[1] - wanted[1]).abs() < 2e-3,
                "{found:?}"
            );
        }
    }

    #[test]
    fn srgb_transfer_round_trips_and_hits_known_points() {
        assert!((srgb_eotf(0.5) - 0.214_041).abs() < 1e-6);
        assert_eq!(srgb_eotf(0.0), 0.0);
        assert!((srgb_eotf(1.0) - 1.0).abs() < 1e-12);
        for i in 0..=255 {
            let v = i as f64 / 255.0;
            assert!((srgb_oetf(srgb_eotf(v)) - v).abs() < 1e-9);
        }
    }

    #[test]
    fn pq_matches_reference_points() {
        // Well-known anchors: 100 cd/m² is about 0.508, 203 about 0.58, 1000 about 0.7518.
        assert!((pq_inverse_eotf(100.0 / 10000.0) - 0.508_078).abs() < 1e-5);
        assert!((pq_inverse_eotf(203.0 / 10000.0) - 0.580_689).abs() < 1e-5);
        assert!((pq_inverse_eotf(1000.0 / 10000.0) - 0.751_827).abs() < 1e-5);
        assert!((pq_inverse_eotf(1.0) - 1.0).abs() < 1e-12);
        assert!(pq_inverse_eotf(0.0) < 1e-6);
        for nits in [0.01, 1.0, 100.0, 203.0, 1000.0, 4000.0, 10000.0] {
            let l = nits / 10000.0;
            assert!((pq_eotf(pq_inverse_eotf(l)) - l).abs() < 1e-9 * (1.0 + l));
        }
    }

    #[test]
    fn pq_table_is_accurate_to_a_small_fraction_of_a_code_value() {
        let table = PqTable::new();
        let mut worst: f64 = 0.0;
        // Dense sweep, evenly spaced in log luminance from 0.00001 to 10 000 cd/m², plus the ends.
        for i in 0..=200_000 {
            let nits = 10f64.powf(-5.0 + 9.0 * i as f64 / 200_000.0);
            let l = nits / 10000.0;
            let error =
                (f64::from(table.encode(l as f32)) - pq_inverse_eotf(f64::from(l as f32))).abs();
            worst = worst.max(error);
        }
        // In 10-bit limited range one code value is 1/876 of the signal range.
        assert!(
            worst * 876.0 < 0.01,
            "worst error {} code values",
            worst * 876.0
        );
        assert!(table.encode(0.0) < 1e-5);
        assert!((table.encode(1.0) - 1.0).abs() < 1e-6);
        assert!((table.encode(7.0) - 1.0).abs() < 1e-6);
        assert!(table.encode(-1.0) < 1e-5);
        assert!(table.encode(f32::NAN).is_finite());
    }

    #[test]
    fn ycbcr_round_trips_and_maps_the_corners() {
        let (y, cb, cr) = rgb_to_ycbcr(1.0, 1.0, 1.0);
        assert!((y - 1.0).abs() < 1e-6 && cb.abs() < 1e-6 && cr.abs() < 1e-6);
        assert_eq!(quantise_luma(y), 940);
        let (y, cb, cr) = rgb_to_ycbcr(0.0, 0.0, 1.0);
        assert!((y - KB).abs() < 1e-7 && (cb - 0.5).abs() < 1e-6 && cr < 0.0);
        let (_, _, cr) = rgb_to_ycbcr(1.0, 0.0, 0.0);
        assert!((cr - 0.5).abs() < 1e-6);
        for rgb in [(0.2, 0.5, 0.9), (1.0, 0.0, 0.3), (0.0, 0.0, 0.0)] {
            let (y, cb, cr) = rgb_to_ycbcr(rgb.0, rgb.1, rgb.2);
            let back = ycbcr_to_rgb(y, cb, cr);
            assert!(
                (back.0 - rgb.0).abs() < 1e-5
                    && (back.1 - rgb.1).abs() < 1e-5
                    && (back.2 - rgb.2).abs() < 1e-5
            );
        }
    }

    #[test]
    fn quantisation_uses_limited_range() {
        assert_eq!(quantise_luma(0.0), 64);
        assert_eq!(quantise_luma(1.0), 940);
        assert_eq!(quantise_luma(0.5), 502);
        assert_eq!(quantise_luma(2.0), 940);
        assert_eq!(quantise_luma(-1.0), 64);
        assert_eq!(quantise_chroma(0.0), 512);
        assert_eq!(quantise_chroma(0.5), 960);
        assert_eq!(quantise_chroma(-0.5), 64);
    }
}
