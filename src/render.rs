//! The pixel pipeline: SDR base image plus gain map in, 10-bit BT.2020 PQ Y'CbCr 4:2:0 out.
//!
//! Per output pixel:
//! 1. linearise the base image with its own tone curve (or a pure 2.2 power, see `BaseTransfer`),
//!    averaging source pixels in linear light if the picture is being scaled down;
//! 2. sample the gain map (bilinear, in the log domain) and apply it per ISO 21496-1:
//!    `hdr = (base + base_offset) * 2^(G * weight) - alternate_offset`;
//! 3. convert to BT.2020 primaries; scale so that SDR white (1.0) lands on `sdr_white_nits`;
//! 4. encode with PQ, convert to Y'CbCr (BT.2020 non-constant luminance), quantise to 10-bit
//!    limited range, and average chroma over 2x2 blocks.

use crate::color::{
    Mat3, PqTable, mat_inverse, mat_mul, quantise_chroma, quantise_luma, rgb_to_ycbcr, srgb_oetf,
};
use crate::encode::Planes;
use crate::error::{Result, err};
use crate::gainmap::GainMapMetadata;
use crate::icc::ColourSpace;
use crate::jpeg::Pixels;

/// How the 8-bit base image is turned into linear light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseTransfer {
    /// With the tone curve of its ICC profile (the sRGB curve if it has none). Colorimetrically
    /// correct.
    Profile,
    /// As a display with a pure 2.2 power response would show sRGB-encoded values. Shadows come
    /// out darker than with `Profile`. Use this when the video has to match how the platform
    /// shows the same picture as an ordinary SDR image.
    Gamma22,
}

/// Frame size after cropping to even dimensions and, if asked for, scaling down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub width: usize,
    pub height: usize,
    pub resized: bool,
}

/// Firefox does not treat video with a dimension of 8192 or more as HDR.
pub const MAX_DIMENSION: usize = 8190;
const MIN_DIMENSION: usize = 16;

/// Decides the output size. `max_long_edge` and `max_pixels` scale the picture down if it
/// exceeds them (0 disables a limit); it is never scaled up. Width and height are made even,
/// which 4:2:0 needs: by dropping the last row or column if the size is otherwise kept.
pub fn plan_size(
    width: usize,
    height: usize,
    max_long_edge: u32,
    max_pixels: u32,
) -> Result<Geometry> {
    let mut scale = 1.0f64;
    if max_long_edge > 0 {
        scale = scale.min(f64::from(max_long_edge) / width.max(height) as f64);
    }
    if max_pixels > 0 {
        scale = scale.min((f64::from(max_pixels) / (width as f64 * height as f64)).sqrt());
    }
    let resized = scale < 1.0;
    let (out_width, out_height) = if resized {
        (
            ((width as f64 * scale) as usize) & !1,
            ((height as f64 * scale) as usize) & !1,
        )
    } else {
        (width & !1, height & !1)
    };
    if out_width < MIN_DIMENSION || out_height < MIN_DIMENSION {
        return Err(err!(
            Unsupported,
            "the picture would be {out_width}x{out_height}; the smallest supported size is {MIN_DIMENSION}x{MIN_DIMENSION}"
        ));
    }
    if out_width > MAX_DIMENSION || out_height > MAX_DIMENSION {
        return Err(err!(
            TooLarge,
            "the picture is {out_width}x{out_height}; Firefox only plays HDR video below 8192 pixels a side. Set maxLongEdge to scale it down"
        ));
    }
    Ok(Geometry {
        width: out_width,
        height: out_height,
        resized,
    })
}

pub struct RenderInput<'a> {
    /// Base image, upright, 1 or 3 channels.
    pub base: &'a Pixels,
    /// Gain map, upright, 1 or 3 channels, any size.
    pub gain_map: &'a Pixels,
    pub metadata: &'a GainMapMetadata,
    pub base_space: &'a ColourSpace,
    /// Linear RGB of the space the gain is applied in to linear BT.2020, when that space is not
    /// the base image's (metadata says `use_base_colour_space = false`).
    pub alternate_to_bt2020: Option<Mat3>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    pub geometry: Geometry,
    /// Luminance of SDR white (base image value 1.0), in cd/m².
    pub sdr_white_nits: f32,
    /// Gain-map weight, 0 (base image) to 1 (full HDR rendition).
    pub weight: f32,
    pub base_transfer: BaseTransfer,
}

pub struct Rendered {
    pub planes: Planes,
    /// Brightest channel value in the frame, in cd/m² (MaxCLL).
    pub max_nits: f32,
    /// Mean over the frame of each pixel's brightest channel, in cd/m² (MaxFALL).
    pub mean_nits: f32,
}

/// Linear-light rows of the base image at output resolution.
struct BaseRows<'a> {
    base: &'a Pixels,
    tables: [Vec<f32>; 3],
    geometry: Geometry,
    scale_x: f64,
    scale_y: f64,
    /// Scratch: one source row scaled to output width, and which source row it holds.
    scaled: Vec<f32>,
    scaled_row: usize,
}

impl<'a> BaseRows<'a> {
    fn new(
        base: &'a Pixels,
        space: &ColourSpace,
        transfer: BaseTransfer,
        geometry: Geometry,
    ) -> Self {
        let tables = std::array::from_fn(|c| {
            (0..256)
                .map(|v| {
                    let linear = space.curves[c].eval(f64::from(v) / 255.0);
                    match transfer {
                        BaseTransfer::Profile => linear as f32,
                        BaseTransfer::Gamma22 => srgb_oetf(linear).powf(2.2) as f32,
                    }
                })
                .collect()
        });
        BaseRows {
            base,
            tables,
            geometry,
            scale_x: base.width as f64 / geometry.width as f64,
            scale_y: base.height as f64 / geometry.height as f64,
            scaled: vec![0.0; geometry.width * 3],
            scaled_row: usize::MAX,
        }
    }

    #[inline]
    fn pixel(&self, x: usize, y: usize) -> [f32; 3] {
        let c = self.base.channels;
        let at = (y * self.base.width + x) * c;
        let data = &self.base.data;
        if c == 1 {
            let v = self.tables[0][usize::from(data[at])];
            [v, v, v]
        } else {
            [
                self.tables[0][usize::from(data[at])],
                self.tables[1][usize::from(data[at + 1])],
                self.tables[2][usize::from(data[at + 2])],
            ]
        }
    }

    /// Area-averages source row `y` down to output width, into `self.scaled`.
    fn scale_row(&mut self, y: usize) {
        if self.scaled_row == y {
            return;
        }
        let inverse = (1.0 / self.scale_x) as f32;
        for x in 0..self.geometry.width {
            let start = x as f64 * self.scale_x;
            let end = ((x + 1) as f64 * self.scale_x).min(self.base.width as f64);
            let mut sum = [0.0f32; 3];
            let mut i = start as usize;
            while (i as f64) < end {
                let weight = ((i + 1) as f64).min(end) - (i as f64).max(start);
                let p = self.pixel(i, y);
                for c in 0..3 {
                    sum[c] += p[c] * weight as f32;
                }
                i += 1;
            }
            for c in 0..3 {
                self.scaled[x * 3 + c] = sum[c] * inverse;
            }
        }
        self.scaled_row = y;
    }

    /// Writes output row `y` as linear RGB triples.
    fn fill(&mut self, y: usize, out: &mut [f32]) {
        if !self.geometry.resized {
            for x in 0..self.geometry.width {
                out[x * 3..x * 3 + 3].copy_from_slice(&self.pixel(x, y));
            }
            return;
        }
        let start = y as f64 * self.scale_y;
        let end = ((y + 1) as f64 * self.scale_y).min(self.base.height as f64);
        out.fill(0.0);
        let mut row = start as usize;
        while (row as f64) < end {
            let weight = (((row + 1) as f64).min(end) - (row as f64).max(start)) as f32;
            self.scale_row(row);
            for (o, s) in out.iter_mut().zip(&self.scaled) {
                *o += s * weight;
            }
            row += 1;
        }
        let inverse = (1.0 / self.scale_y) as f32;
        out.iter_mut().for_each(|v| *v *= inverse);
    }
}

/// The gain map as natural-log gains (already multiplied by the weight), sampled bilinearly at
/// output resolution.
struct GainRows {
    plane: Vec<f32>,
    width: usize,
    height: usize,
    channels: usize,
    /// For each output column: left gain-map column and the fraction towards the next one.
    columns: Vec<(u32, f32)>,
    scale_y: f64,
    /// The gain-map row for the current output row, interpolated vertically.
    row: Vec<f32>,
}

impl GainRows {
    fn new(
        gain_map: &Pixels,
        metadata: &GainMapMetadata,
        weight: f32,
        base: &Pixels,
        geometry: Geometry,
    ) -> Self {
        let per_channel_metadata = (1..3).any(|c| {
            metadata.gain_map_min[c] != metadata.gain_map_min[0]
                || metadata.gain_map_max[c] != metadata.gain_map_max[0]
                || metadata.gamma[c] != metadata.gamma[0]
        });
        // A three-channel gain map whose channels are equal is a grey map stored as colour
        // (Adobe does this): treat it as one channel, which is three times less work per pixel.
        let grey_pixels = gain_map.channels == 1
            || gain_map
                .data
                .as_chunks::<3>()
                .0
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2]);
        let channels = if grey_pixels && !per_channel_metadata {
            1
        } else {
            3
        };

        // Encoded value to natural-log gain, per channel.
        let tables: Vec<Vec<f32>> = (0..channels)
            .map(|c| {
                (0..256)
                    .map(|v| {
                        let recovery = (f64::from(v) / 255.0).powf(1.0 / metadata.gamma[c]);
                        let log2_gain = metadata.gain_map_min[c]
                            + (metadata.gain_map_max[c] - metadata.gain_map_min[c]) * recovery;
                        (log2_gain * f64::from(weight) * std::f64::consts::LN_2) as f32
                    })
                    .collect()
            })
            .collect();
        let stride = gain_map.channels;
        let mut plane = Vec::with_capacity(gain_map.width * gain_map.height * channels);
        for pixel in gain_map.data.chunks_exact(stride) {
            for (c, table) in tables.iter().enumerate() {
                plane.push(table[usize::from(pixel[c.min(stride - 1)])]);
            }
        }

        // The gain map covers the whole base image. Output pixel centres map to gain-map
        // coordinates through the base image, so cropping a row or column does not shift it.
        let (base_per_out_x, base_per_out_y) = if geometry.resized {
            (
                base.width as f64 / geometry.width as f64,
                base.height as f64 / geometry.height as f64,
            )
        } else {
            (1.0, 1.0)
        };
        let scale_x = base_per_out_x * gain_map.width as f64 / base.width as f64;
        let scale_y = base_per_out_y * gain_map.height as f64 / base.height as f64;
        let columns = (0..geometry.width)
            .map(|x| Self::position(x, scale_x, gain_map.width))
            .collect();

        GainRows {
            plane,
            width: gain_map.width,
            height: gain_map.height,
            channels,
            columns,
            scale_y,
            row: vec![0.0; gain_map.width * channels],
        }
    }

    /// Where output pixel `index` falls among `count` gain-map samples: left sample and fraction.
    fn position(index: usize, scale: f64, count: usize) -> (u32, f32) {
        let position = ((index as f64 + 0.5) * scale - 0.5).clamp(0.0, (count - 1) as f64);
        let left = (position as usize).min(count.saturating_sub(2));
        (left as u32, (position - left as f64) as f32)
    }

    fn prepare_row(&mut self, y: usize) {
        let (top, fraction) = Self::position(y, self.scale_y, self.height);
        let stride = self.width * self.channels;
        let top = top as usize * stride;
        let bottom = if self.height > 1 { top + stride } else { top };
        let (a, b) = (
            &self.plane[top..top + stride],
            &self.plane[bottom..bottom + stride],
        );
        for ((out, a), b) in self.row.iter_mut().zip(a).zip(b) {
            *out = a + (b - a) * fraction;
        }
    }

    #[inline]
    fn sample(&self, x: usize, channel: usize) -> f32 {
        let (left, fraction) = self.columns[x];
        let at = left as usize * self.channels + channel;
        let a = self.row[at];
        let b = if self.width > 1 {
            self.row[at + self.channels]
        } else {
            a
        };
        a + (b - a) * fraction
    }
}

fn to_f32(m: &Mat3) -> [[f32; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] as f32))
}

#[inline]
fn apply(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub fn render(input: &RenderInput<'_>, options: &RenderOptions) -> Result<Rendered> {
    let geometry = options.geometry;
    let (width, height) = (geometry.width, geometry.height);
    if width % 2 != 0 || height % 2 != 0 || width > input.base.width || height > input.base.height {
        return Err(err!(
            InvalidOption,
            "output size {width}x{height} does not suit the base image"
        ));
    }
    let metadata = input.metadata;
    let weight = options.weight.clamp(0.0, 1.0);

    // Matrices: optionally into the space the gain is applied in, then from there to BT.2020.
    let (before_gain, to_bt2020) = match input.alternate_to_bt2020 {
        Some(alternate) => {
            let from_bt2020 = mat_inverse(&alternate).ok_or_else(|| {
                err!(InvalidMetadata, "the gain map's colour space is degenerate")
            })?;
            (
                Some(to_f32(&mat_mul(&from_bt2020, &input.base_space.to_bt2020))),
                to_f32(&alternate),
            )
        }
        None => (None, to_f32(&input.base_space.to_bt2020)),
    };

    let mut base_rows = BaseRows::new(
        input.base,
        input.base_space,
        options.base_transfer,
        geometry,
    );
    let mut gain_rows = GainRows::new(input.gain_map, metadata, weight, input.base, geometry);
    let gain_channels = gain_rows.channels;
    let base_offset: [f32; 3] = std::array::from_fn(|c| metadata.base_offset[c] as f32);
    let alternate_offset: [f32; 3] = std::array::from_fn(|c| metadata.alternate_offset[c] as f32);
    let apply_gain = weight > 0.0;

    let pq = PqTable::new();
    let luminance_scale = options.sdr_white_nits / 10_000.0;
    let (chroma_width, chroma_height) = (width / 2, height / 2);
    let mut planes = Planes {
        width,
        height,
        y: vec![0; width * height],
        u: vec![0; chroma_width * chroma_height],
        v: vec![0; chroma_width * chroma_height],
    };
    let mut linear = vec![0.0f32; width * 3];
    let mut cb_sum = vec![0.0f32; chroma_width];
    let mut cr_sum = vec![0.0f32; chroma_width];
    let mut max_value = 0.0f32;
    let mut sum_of_max = 0.0f64;

    for y in 0..height {
        base_rows.fill(y, &mut linear);
        if apply_gain {
            gain_rows.prepare_row(y);
        }
        let luma_row = &mut planes.y[y * width..(y + 1) * width];
        let mut row_sum_of_max = 0.0f32;
        for x in 0..width {
            let mut rgb = [linear[x * 3], linear[x * 3 + 1], linear[x * 3 + 2]];
            if let Some(matrix) = &before_gain {
                rgb = apply(matrix, rgb);
            }
            if apply_gain {
                if gain_channels == 1 {
                    let gain = gain_rows.sample(x, 0).exp();
                    for c in 0..3 {
                        rgb[c] = ((rgb[c] + base_offset[c]) * gain - alternate_offset[c]).max(0.0);
                    }
                } else {
                    for c in 0..3 {
                        let gain = gain_rows.sample(x, c).exp();
                        rgb[c] = ((rgb[c] + base_offset[c]) * gain - alternate_offset[c]).max(0.0);
                    }
                }
            }
            let rgb = apply(&to_bt2020, rgb);
            // Relative to SDR white, capped at what PQ can carry.
            let r = (rgb[0].max(0.0) * luminance_scale).min(1.0);
            let g = (rgb[1].max(0.0) * luminance_scale).min(1.0);
            let b = (rgb[2].max(0.0) * luminance_scale).min(1.0);
            let brightest = r.max(g).max(b);
            max_value = max_value.max(brightest);
            row_sum_of_max += brightest;

            let (luma, cb, cr) = rgb_to_ycbcr(pq.encode(r), pq.encode(g), pq.encode(b));
            luma_row[x] = quantise_luma(luma);
            cb_sum[x / 2] += cb;
            cr_sum[x / 2] += cr;
        }
        sum_of_max += f64::from(row_sum_of_max);
        if y % 2 == 1 {
            let at = (y / 2) * chroma_width;
            for i in 0..chroma_width {
                planes.u[at + i] = quantise_chroma(cb_sum[i] * 0.25);
                planes.v[at + i] = quantise_chroma(cr_sum[i] * 0.25);
            }
            cb_sum.fill(0.0);
            cr_sum.fill(0.0);
        }
    }

    Ok(Rendered {
        planes,
        max_nits: max_value * 10_000.0,
        mean_nits: (sum_of_max / (width * height) as f64 * 10_000.0) as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{BT2020, SRGB, mat_vec, pq_inverse_eotf, rgb_to_rgb};

    fn metadata(max: [f64; 3]) -> GainMapMetadata {
        GainMapMetadata {
            gain_map_min: [0.0; 3],
            gain_map_max: max,
            gamma: [1.0; 3],
            base_offset: [0.0; 3],
            alternate_offset: [0.0; 3],
            base_hdr_headroom: 0.0,
            alternate_hdr_headroom: 2.0,
            use_base_colour_space: true,
        }
    }

    fn flat(width: usize, height: usize, colour: &[u8]) -> Pixels {
        Pixels {
            width,
            height,
            channels: colour.len(),
            data: colour.repeat(width * height),
        }
    }

    fn options(width: usize, height: usize, resized: bool) -> RenderOptions {
        RenderOptions {
            geometry: Geometry {
                width,
                height,
                resized,
            },
            sdr_white_nits: 203.0,
            weight: 1.0,
            base_transfer: BaseTransfer::Profile,
        }
    }

    /// Expected Y', Cb, Cr code values for linear BT.2020 RGB relative to SDR white at 203.
    fn expected(rgb: [f64; 3]) -> [f64; 3] {
        let pq: Vec<f64> = rgb
            .iter()
            .map(|v| pq_inverse_eotf(v.max(0.0) * 203.0 / 10_000.0))
            .collect();
        let y = 0.2627 * pq[0] + 0.6780 * pq[1] + 0.0593 * pq[2];
        [
            64.0 + 876.0 * y,
            512.0 + 896.0 * (pq[2] - y) / 1.8814,
            512.0 + 896.0 * (pq[0] - y) / 1.4746,
        ]
    }

    fn assert_frame_is(rendered: &Rendered, want: [f64; 3]) {
        let planes = &rendered.planes;
        for (name, plane, value) in [
            ("Y", &planes.y, want[0]),
            ("Cb", &planes.u, want[1]),
            ("Cr", &planes.v, want[2]),
        ] {
            assert!(
                plane.iter().all(|&v| (f64::from(v) - value).abs() <= 0.75),
                "{name}: {} vs {value:.2}",
                plane[0]
            );
        }
    }

    #[test]
    fn gain_is_applied_in_the_alternate_colour_space_when_asked() {
        // An sRGB red with a per-channel gain: which space the gain is applied in matters,
        // because red in sRGB has green and blue components in BT.2020.
        let base = flat(16, 16, &[200, 30, 30]);
        let gain_map = flat(16, 16, &[255, 0, 128]);
        let meta = metadata([2.0, 2.0, 2.0]);
        let space = ColourSpace::srgb();
        let to_2020 = rgb_to_rgb(&SRGB, &BT2020);
        let linear = [200.0f64, 30.0, 30.0].map(|v| crate::color::srgb_eotf(v / 255.0));
        let gains = [4.0, 1.0, (2.0f64 * 128.0 / 255.0).exp2()];

        // In the base space: gain first, then to BT.2020.
        let in_base = render(
            &RenderInput {
                base: &base,
                gain_map: &gain_map,
                metadata: &meta,
                base_space: &space,
                alternate_to_bt2020: None,
            },
            &options(16, 16, false),
        )
        .unwrap();
        let boosted = [
            linear[0] * gains[0],
            linear[1] * gains[1],
            linear[2] * gains[2],
        ];
        assert_frame_is(&in_base, expected(mat_vec(&to_2020, boosted)));

        // In an alternate space that is BT.2020 itself: to BT.2020 first, then gain.
        let identity = crate::color::IDENTITY;
        let in_alternate = render(
            &RenderInput {
                base: &base,
                gain_map: &gain_map,
                metadata: &meta,
                base_space: &space,
                alternate_to_bt2020: Some(identity),
            },
            &options(16, 16, false),
        )
        .unwrap();
        let converted = mat_vec(&to_2020, linear);
        let boosted = [
            converted[0] * gains[0],
            converted[1] * gains[1],
            converted[2] * gains[2],
        ];
        assert_frame_is(&in_alternate, expected(boosted));
        assert_ne!(in_base.planes.y[0], in_alternate.planes.y[0]);
    }

    #[test]
    fn a_one_pixel_gain_map_and_a_grey_base_work() {
        let base = flat(20, 18, &[128]);
        let gain_map = flat(1, 1, &[255]);
        let meta = metadata([1.0; 3]);
        let space = ColourSpace::srgb();
        let rendered = render(
            &RenderInput {
                base: &base,
                gain_map: &gain_map,
                metadata: &meta,
                base_space: &space,
                alternate_to_bt2020: None,
            },
            &options(20, 18, false),
        )
        .unwrap();
        let value = crate::color::srgb_eotf(128.0 / 255.0) * 2.0;
        assert_frame_is(&rendered, expected([value; 3]));
        assert!((f64::from(rendered.max_nits) - value * 203.0).abs() < 0.5);
        assert!((f64::from(rendered.mean_nits) - value * 203.0).abs() < 0.5);
    }

    #[test]
    fn output_size_planning() {
        let plan = |w, h, edge, pixels| {
            plan_size(w, h, edge, pixels).map(|g| (g.width, g.height, g.resized))
        };
        assert_eq!(plan(2560, 1706, 3840, 0).unwrap(), (2560, 1706, false));
        // Odd sizes lose a row or column.
        assert_eq!(plan(2561, 1707, 3840, 0).unwrap(), (2560, 1706, false));
        // Scaled to the long edge, portrait or landscape, to even sizes.
        assert_eq!(plan(6000, 4000, 2560, 0).unwrap(), (2560, 1706, true));
        assert_eq!(plan(4000, 6000, 2560, 0).unwrap(), (1706, 2560, true));
        // The pixel budget is the tighter limit here.
        let (w, h, resized) = plan(8160, 6144, 3840, 8_912_896).unwrap();
        assert!(resized && w * h <= 8_912_896 && w % 2 == 0 && h % 2 == 0 && w <= 3840);
        assert_eq!((w, h), (3440, 2590));
        // Never scaled up.
        assert_eq!(plan(800, 600, 3840, 8_912_896).unwrap(), (800, 600, false));
        // Too large with the limits off, too small with them tight.
        assert_eq!(
            plan(9000, 100, 0, 0).unwrap_err().kind,
            crate::error::ErrorKind::TooLarge
        );
        assert_eq!(plan(8190, 100, 0, 0).unwrap(), (8190, 100, false));
        assert_eq!(
            plan(100, 100, 10, 0).unwrap_err().kind,
            crate::error::ErrorKind::Unsupported
        );
    }
}
