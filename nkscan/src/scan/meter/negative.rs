//! Fit Nikon Scan's film response curves to a prescan to meter negatives.

mod inversion;

use super::{DEFAULT_BASE_DENSITY, MAX_EXPOSURE, Metering, boost_dim};
use crate::{protocol::decode::Image, scan::analog_gain::exposure_word};
pub(crate) use inversion::InversionFit;
pub use inversion::NegativeInversion;

/// A film's characteristic curve: 32 log exposures and the density of each channel at them
pub(crate) struct Curve {
    log_exposure: [f64; 32],
    density: [[f64; 32]; 3],
}

/// Nikon Scan response for color negative film.
pub(crate) const COLOR_NEGATIVE: Curve = Curve {
    log_exposure: [
        -3.5, -3.4142, -3.2142, -3.0, -2.9435, -2.9173, -2.7692, -2.6892, -2.6142, -2.4142,
        -2.2142, -2.0, -1.7, -1.4, -1.1, -0.8, -0.5, -0.2, 0.1, 0.4, 0.7, 1.0, 1.3, 1.6, 1.9, 2.2,
        2.5, 2.8, 3.1, 3.4, 3.7, 4.0,
    ],
    density: [
        [
            0.316, 0.316, 0.316, 0.316, 0.316, 0.316, 0.3893, 0.4289, 0.466, 0.565, 0.664, 0.77,
            0.9185, 1.067, 1.2155, 1.364, 1.5125, 1.661, 1.8095, 1.958, 2.1065, 2.255, 2.4035,
            2.552, 2.7005, 2.849, 2.9975, 3.146, 3.2945, 3.443, 3.5915, 3.74,
        ],
        [
            0.737, 0.737, 0.737, 0.737, 0.737, 0.7525, 0.8398, 0.887, 0.9313, 1.0493, 1.1673,
            1.2936, 1.4706, 1.6476, 1.8246, 2.0016, 2.1786, 2.3556, 2.5326, 2.7096, 2.8866, 3.0636,
            3.2406, 3.4176, 3.5946, 3.7716, 3.9486, 4.1256, 4.3026, 4.4796, 4.6566, 4.8336,
        ],
        [
            0.886, 0.886, 0.886, 0.886, 0.9227, 0.9398, 1.036, 1.088, 1.1368, 1.2668, 1.3968,
            1.536, 1.731, 1.926, 2.121, 2.316, 2.511, 2.706, 2.901, 3.096, 3.291, 3.486, 3.681,
            3.876, 4.071, 4.266, 4.461, 4.656, 4.851, 5.046, 5.241, 5.436,
        ],
    ],
};

/// Nikon Scan response for black and white negatives (mode 21h).
pub(crate) const MONOCHROME_NEGATIVE: Curve = Curve {
    log_exposure: [
        -1.5, -1.4, -1.3, -1.2, -1.1, -1.0, -0.9, -0.8, -0.7, -0.6, -0.5, -0.4, -0.3, -0.2, -0.1,
        0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6,
    ],
    density: [
        [
            0.295, 0.37, 0.42, 0.46, 0.505, 0.56, 0.61, 0.65, 0.705, 0.75, 0.81, 0.86, 0.91, 0.96,
            1.01, 1.07, 1.13, 1.19, 1.25, 1.31, 1.38, 1.46, 1.54, 1.62, 1.71, 1.81, 1.9, 2.03,
            2.16, 2.32, 2.52, 2.78,
        ],
        [
            0.313, 0.388, 0.438, 0.478, 0.523, 0.578, 0.628, 0.668, 0.723, 0.768, 0.828, 0.878,
            0.928, 0.978, 1.028, 1.088, 1.148, 1.208, 1.268, 1.328, 1.398, 1.478, 1.558, 1.638,
            1.728, 1.828, 1.918, 2.048, 2.178, 2.338, 2.538, 2.798,
        ],
        [
            0.247, 0.34, 0.39, 0.43, 0.475, 0.53, 0.58, 0.62, 0.675, 0.72, 0.78, 0.83, 0.88, 0.93,
            0.98, 1.04, 1.1, 1.16, 1.22, 1.28, 1.35, 1.43, 1.51, 1.59, 1.68, 1.78, 1.87, 2.0, 2.13,
            2.29, 2.49, 2.75,
        ],
    ],
};

/// The measured rectangle of a prescan, inclusive: `x` along the sensor, `y` along the feed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Crop {
    pub x: (usize, usize),
    pub y: (usize, usize),
}

impl Crop {
    /// All of `image`
    pub fn whole(image: &Image) -> Self {
        Self {
            x: (0, image.rows - 1),
            y: (0, image.cols - 1),
        }
    }

    fn indices(self, image: &Image) -> impl Iterator<Item = usize> {
        let rows = image.rows;
        let stride = image.stride;
        (self.y.0..=self.y.1)
            .flat_map(move |y| (self.x.0..=self.x.1).map(move |x| (rows - 1 - x) * stride + y))
    }
}

/// Result of the Windows LS-5000's 16-bit negative stage (0x601B).
pub(crate) enum Decision {
    Retry([u32; 3]),
    Ready {
        exposures: [u32; 4],
        inversion: Box<InversionFit>,
    },
}

pub(crate) struct Ls5000Meter {
    base: [u32; 3],
    metering: Metering,
    ir_scale: Option<f64>,
}

impl Ls5000Meter {
    // The LS-5000 allows up to three measurements before capture.
    pub(crate) const PASSES: usize = 3;

    pub(crate) fn new(base: [u32; 3], metering: Metering) -> Self {
        Self {
            base,
            metering,
            ir_scale: None,
        }
    }

    pub(crate) fn measure(
        &mut self,
        image: &Image,
        crop: Crop,
        effective: [u32; 4],
        pass: usize,
    ) -> Option<Decision> {
        // Keep the scale from the first pass and apply it to the final IR exposure.
        let ir_scale = *self.ir_scale.get_or_insert_with(|| {
            let peak = image.ir.iter().copied().max().unwrap_or_default();
            55704.75 / f64::from(peak)
        });
        let [r, g, b, ir] = effective;
        let current = [r, g, b];
        if pass < Self::PASSES {
            let mut peaks = [0; 3];
            for i in crop.indices(image) {
                for (peak, plane) in peaks.iter_mut().zip(&image.colors) {
                    *peak = (*peak).max(plane[i]);
                }
            }
            let mut retry = false;
            let rgb = std::array::from_fn(|c| match peaks[c] {
                0..=32767 if current[c] != MAX_EXPOSURE => {
                    retry = true;
                    boost_dim(current[c], peaks[c])
                }
                65535 => {
                    retry = true;
                    exposure_word(self.base[c], self.metering.clipped(c, pass))
                }
                // Nikon can send its last chunk's row count if a dim channel
                // is already capped and a different channel requests a retry.
                // Keep the capped channel's exposure independently of batching.
                _ => current[c],
            });
            if retry {
                return Some(Decision::Retry(rgb));
            }
        }

        let inputs = Inputs {
            base: self.base,
            prescan: current,
            base_density: self.metering.base_density.unwrap_or(DEFAULT_BASE_DENSITY),
            curve: &COLOR_NEGATIVE,
            percentile: 1.0,
        };
        let inversion = fit(image, crop, &inputs)?;
        let [red, green, blue] = inversion.exposures;
        Some(Decision::Ready {
            exposures: [red, green, blue, exposure_word(ir, ir_scale)],
            inversion: Box::new(inversion),
        })
    }
}

/// What `Process` reads besides the prescan
pub(crate) struct Inputs<'a> {
    /// The unit's start-up exposures, which the densities are relative to
    pub base: [u32; 3],
    /// What the prescan was exposed at
    pub prescan: [u32; 3],
    /// The film base's density per channel, from the thumbnail
    pub base_density: [f64; 3],
    pub curve: &'a Curve,
    /// The percentile that is a channel's highlight end; 1.0 is Nikon's
    pub percentile: f32,
}

/// The shadow end and the highlight end of each channel, as samples
type Ends = [(f64, f64); 3];

/// `CNegaAlgorithm::Process`: the scan exposures, or `None` if the prescan gives no data
pub(crate) fn exposures(image: &Image, crop: Crop, i: &Inputs) -> Option<[u32; 3]> {
    Some(fit(image, crop, i)?.exposures)
}

fn fit(image: &Image, crop: Crop, i: &Inputs) -> Option<InversionFit> {
    let scale: [f64; 3] = std::array::from_fn(|c| f64::from(i.base[c]) / f64::from(i.prescan[c]));
    let (all, neutral) = end_points(image, crop, i, scale)?;

    // Densities relative to the start-up exposure; `log10` through `log2`, as the x87 does
    let density = |v: f64| (65535.0 / v).log2() * std::f64::consts::LOG10_2;
    let all: Ends = std::array::from_fn(|c| {
        let (lo, hi) = all[c];
        ((lo * scale[c]).max(1.0), (hi * scale[c]).max(1.0))
    });
    let neutral_shadow: [f64; 3] = std::array::from_fn(|c| density(neutral[c].0 * scale[c]));
    let neutral_highlight: [f64; 3] = std::array::from_fn(|c| density(neutral[c].1 * scale[c]));

    // The base density is not more than the lowest density on the frame
    let base: [f64; 3] = std::array::from_fn(|c| i.base_density[c].min(neutral_highlight[c]));
    // Move each channel's curve to start at its base
    let curve: [[f64; 32]; 3] = std::array::from_fn(|c| {
        let d = i.curve.density[c];
        let shift = base[c] - d[0];
        d.map(|v| v + shift)
    });
    // A flat curve has nowhere to place anything
    if curve.iter().any(|d| d[0] == d[31]) {
        return None;
    }
    let t = &i.curve.log_exposure;
    let fog: [f64; 3] = std::array::from_fn(|c| base[c] + 0.15);

    // The neutral ends as log exposures over the fog, for AutoFilmMode
    let at = |c: usize, x: f64| interpolate(&curve[c], t, x);
    let shadow_e: [f64; 3] = std::array::from_fn(|c| at(c, neutral_shadow[c]));
    let highlight_e: [f64; 3] = std::array::from_fn(|c| at(c, neutral_highlight[c]));
    let fog_e: [f64; 3] = std::array::from_fn(|c| at(c, fog[c]));
    let range: [(f64, f64); 3] =
        std::array::from_fn(|c| (shadow_e[c] - fog_e[c], highlight_e[c] - fog_e[c]));
    let (shift_r, shift_b) = auto_film_mode(range, shadow_e, highlight_e);

    // Align the red and blue curves on the log-exposure axis.
    let shifted: [[f64; 32]; 3] = [t.map(|v| v - shift_r), *t, t.map(|v| v + shift_b)];
    let at = |c: usize, x: f64| interpolate(&curve[c], &shifted[c], x);

    let shadow_d: [f64; 3] = std::array::from_fn(|c| density(all[c].0));
    let highlight_d: [f64; 3] = std::array::from_fn(|c| density(all[c].1));
    let fog_e: [f64; 3] = std::array::from_fn(|c| at(c, fog[c]));
    let shadow_over: f64 = (0..3)
        .map(|c| at(c, shadow_d[c]) - fog_e[c])
        .fold(f64::MIN, f64::max);
    let highlight_over: f64 = (0..3)
        .map(|c| at(c, highlight_d[c]) - fog_e[c])
        .fold(f64::MAX, f64::min);

    let mut shadow = (0..3)
        .map(|c| at(c, shadow_d[c].min(curve[c][31])))
        .fold(f64::MIN, f64::max);
    let highlights: [f64; 3] = std::array::from_fn(|c| at(c, highlight_d[c].max(curve[c][0])));
    let mut highlight = highlights.into_iter().fold(f64::MAX, f64::min);

    // The distance of the highlights from clipping
    let weights = range.map(|(_, hi)| 10f64.powf(-(hi + 0.23) * 4.0).min(1.0));
    let weight = weights.into_iter().fold(f64::MIN, f64::max);
    let reach = expand_exposure(
        weight,
        highlight_over,
        shadow_over,
        &mut shadow,
        &mut highlight,
    );

    let highlight_density = std::array::from_fn(|c| interpolate(&shifted[c], &curve[c], highlight));
    let exposures =
        std::array::from_fn(|c| (f64::from(i.base[c]) * 10f64.powf(highlight_density[c])) as u32);
    Some(InversionFit {
        exposures,
        density: curve,
        log_exposure: shifted,
        highlight_density,
        highlights,
        weights,
        highlight,
        shadow,
        reach,
    })
}

/// Measure channel limits across the crop and across its neutral pixels.
///
/// A pixel is neutral if it is within a factor of 3 of gray against one other channel. After 90%
/// of the pixels are not neutral, all pixels count.
fn end_points(image: &Image, crop: Crop, i: &Inputs, scale: [f64; 3]) -> Option<(Ends, Ends)> {
    let d = i.base_density;
    let mask = [
        10f64.powf(d[1] - d[0]),
        10f64.powf(d[2] - d[0]),
        10f64.powf(d[2] - d[1]),
    ];
    let neutral = |q: f64| !(q <= 1.0 / 3.0 || 3.0 <= q);
    let widen = |v: u16| usize::from(super::widen(v, image.bits));

    let mut all = vec![[0u32; 3]; 1 << 16];
    let mut gray = vec![[0u32; 3]; 1 << 16];
    let mut gray_n = [0u32; 3];
    let mut off = [0u32; 3];
    let pixels = (crop.x.1 - crop.x.0 + 1) * (crop.y.1 - crop.y.0 + 1);
    for at in crop.indices(image) {
        let v = [0, 1, 2].map(|c| widen(image.colors[c][at]));
        let [r, g, b] = std::array::from_fn(|c| v[c] as f64 * scale[c]);
        let rg = neutral(r / (mask[0] * g));
        let rb = neutral(r / (mask[1] * b));
        let gb = neutral(g / (mask[2] * b));
        for (c, near) in [rg || rb, rg || gb, rb || gb].into_iter().enumerate() {
            all[v[c]][c] += 1;
            if near || f64::from(off[c]) / pixels as f64 >= 0.9 {
                gray[v[c]][c] += 1;
                gray_n[c] += 1;
            } else {
                off[c] += 1;
            }
        }
    }
    let ends = |h: &[[u32; 3]], c: usize, n: u32| -> Option<(f64, f64)> {
        let tail = (f64::from(n) * 0.0042) as u32;
        let mut seen = 0;
        let lo = h.iter().position(|b| {
            seen += b[c];
            seen >= tail
        })?;
        let top = ((1.0 - f64::from(i.percentile.clamp(0.0, 1.0))) * f64::from(n)) as u32;
        let mut seen = 0;
        let hi = h.iter().rposition(|b| {
            seen += b[c];
            seen > top
        })?;
        Some((lo as f64, hi as f64))
    };
    let n = pixels as u32;
    let all: Option<Vec<_>> = (0..3).map(|c| ends(&all, c, n)).collect();
    let gray: Option<Vec<_>> = (0..3).map(|c| ends(&gray, c, gray_n[c])).collect();
    Some((all?.try_into().ok()?, gray?.try_into().ok()?))
}

/// Align red and blue with green at the neutral point.
fn auto_film_mode(range: [(f64, f64); 3], shadow: [f64; 3], highlight: [f64; 3]) -> (f64, f64) {
    let [(lr, hr), (lg, hg), (lb, hb)] = range;
    let g = lg - hg;
    let near_r = 10f64.powf(-(hr - hg).abs());
    let near_b = 10f64.powf(-(hb - hg).abs());
    let span_r = 3f64.powf(-(lr - hr - g).abs());
    let span_b = 3f64.powf(-(g - (lb - hb)).abs());
    let dense = 10f64.powf(-(0.8 - lr.max(lg).max(lb))).min(1.0);
    let wr = (1.0 - near_r + span_r * near_r) * dense;
    let wb = (1.0 - near_b + span_b * near_b) * dense;
    (
        (shadow[0] - shadow[1]) * wr + (highlight[0] - highlight[1]) * (1.0 - wr) * near_r,
        (shadow[1] - shadow[2]) * wb + (highlight[1] - highlight[2]) * (1.0 - wb) * near_b,
    )
}

/// Widen a narrow exposure range without pushing highlights into the shoulder.
fn expand_exposure(
    weight: f64,
    highlight_over: f64,
    shadow_over: f64,
    shadow: &mut f64,
    highlight: &mut f64,
) -> f64 {
    let was = *shadow;
    if *shadow - *highlight < 0.6 {
        *highlight -= (1.0 - weight) * (0.6 - (*shadow - *highlight));
        *shadow = (*highlight + 0.6).max(was + 0.05);
    } else {
        *shadow += 0.05;
    }
    let span = *shadow - *highlight;
    let reach = if span < 1.9 {
        (0.4f64.powf(highlight_over + 0.23) * 1.9)
            .min(1.9)
            .max(span)
    } else {
        1.9
    };
    if shadow_over < 1.2 {
        *shadow += (1.2 - shadow_over) * (span / reach);
    }
    reach
}

/// Interpolate between neighboring points on the film curve.
fn interpolate(xs: &[f64; 32], ys: &[f64; 32], x: f64) -> f64 {
    let Some(i) = (1..32).find(|&i| x < xs[i]) else {
        return ys[31];
    };
    if xs[i] == xs[i - 1] {
        return ys[i - 1];
    }
    (x - xs[i - 1]) * (ys[i] - ys[i - 1]) / (xs[i] - xs[i - 1]) + ys[i - 1]
}

#[cfg(test)]
mod ls5000_tests {
    use super::*;
    use crate::scan::profile::Film;

    fn fingerprints(inversion: &InversionFit) -> [u64; 3] {
        inversion.inversion().tables().map(|table| {
            table
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
                })
        })
    }

    #[test]
    fn windows_color_negative_prescan_fits_and_retries() {
        // Reference exposures from Nikon Scan 4.0.3 on the LS-5000.
        // Reproduced with analysis/check_negative_meter.py against the original code.
        let metering = Metering::new(Film::Negative);
        let base = [21000, 29000, 34500];
        let acquired = [34851, 115451, 185276, 39600];
        let crop = Crop {
            x: (1, 46),
            y: (1, 34),
        };
        let mut planes = [const { Vec::new() }; 4];
        for x in (0..48).rev() {
            for y in 0..36 {
                planes[0].push(34000 + (701 * x + 117 * y) % 26000);
                planes[1].push(37500 + (650 * x + 209 * y) % 24000);
                planes[2].push(37100 + (717 * x + 318 * y) % 24000);
                planes[3].push(44500 + (777 * x + 392 * y) % 19000);
            }
        }
        let image = Image {
            colors: planes[..3].iter().map(Vec::as_slice).collect(),
            ir: &planes[3],
            rows: 48,
            cols: 36,
            stride: 36,
            bits: 16,
        };
        let mut meter = Ls5000Meter::new(base, metering);
        let Some(Decision::Ready {
            exposures: rgb_ir,
            inversion,
        }) = meter.measure(&image, crop, acquired, 1)
        else {
            panic!("Nikon fits these samples without another exposure");
        };
        assert_eq!(rgb_ir, [38102, 123063, 198792, 34844]);
        assert_eq!(
            fingerprints(&inversion),
            [
                0xb8e5_031c_7a6f_2855,
                0x1104_e765_5bc5_a139,
                0x33d0_f7a1_a555_a957
            ]
        );

        let dense = std::array::from_fn::<_, 3, _>(|c| {
            planes[c]
                .iter()
                .map(|value| value / [2, 3, 2][c])
                .collect::<Vec<_>>()
        });
        let dense = Image {
            colors: dense.iter().map(Vec::as_slice).collect(),
            ..image
        };
        let Some(Decision::Ready { inversion, .. }) = meter.measure(&dense, crop, acquired, 3)
        else {
            panic!("The final prescan could not meter the dense frame");
        };
        assert_eq!(inversion.exposures, [68364, 278717, 295198]);
        assert_eq!(
            fingerprints(&inversion),
            [
                0x6873_d6a4_0122_a2af,
                0xbb45_6559_a196_ff8d,
                0xdef7_02de_da80_84b5
            ]
        );

        let mut meter = Ls5000Meter::new(base, metering);
        for (i, green) in [82535, 41365].into_iter().enumerate() {
            let retry = Image {
                colors: vec![&[20000, 65535], &[65535, 65535], &[60000, 65535]],
                ir: &[17000, 55000 + (i as u16) * 5000],
                rows: 2,
                cols: 1,
                stride: 1,
                bits: 16,
            };
            let only_second_pixel = Crop {
                x: (1, 1),
                y: (0, 0),
            };
            let Some(Decision::Retry(rgb)) =
                meter.measure(&retry, only_second_pixel, acquired, i + 1)
            else {
                panic!("Nikon retries this exposure");
            };
            assert_eq!(rgb, [102778, green, acquired[2]]);
        }

        let clip = (47 - 6) * 36 + 8;
        for plane in &mut planes {
            plane[clip] = 65535;
        }
        let clipped = Image {
            colors: planes[..3].iter().map(Vec::as_slice).collect(),
            ir: &planes[3],
            rows: 48,
            cols: 36,
            stride: 36,
            bits: 16,
        };
        let Some(Decision::Ready {
            exposures: rgb_ir, ..
        }) = meter.measure(&clipped, crop, acquired, 3)
        else {
            panic!("Nikon does not ask for a fourth pass");
        };
        // The fitted curve reduces to the measured exposure when RGB clips.
        // Truncating at this boundary can differ from x87 by one count.
        for (actual, native) in rgb_ir[..3].iter().zip([34851, 115451, 185275]) {
            assert!(actual.abs_diff(native) <= 1, "{rgb_ir:?}");
        }
        assert_eq!(rgb_ir[3], 40107);
    }
}
