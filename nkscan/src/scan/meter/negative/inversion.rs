use super::interpolate;
use std::sync::{Arc, OnceLock};

/// Linear RGB lookup tables fitted to a color negative at its metered exposure.
#[derive(Clone)]
pub struct NegativeInversion {
    tables: [Arc<[u16]>; 3],
}

impl NegativeInversion {
    /// Convert one full-range 16-bit RGB sample taken at the fitted exposure.
    pub fn convert(&self, rgb: [u16; 3]) -> [u16; 3] {
        std::array::from_fn(|c| self.tables[c][usize::from(rgb[c])])
    }

    /// The three 65,536-entry tables in RGB order.
    pub fn tables(&self) -> [&[u16]; 3] {
        self.tables.each_ref().map(Arc::as_ref)
    }

    /// Nikon Scan's fallback curve for a frame without a fitted inversion.
    pub fn scanner_default() -> &'static Self {
        // Nikon's fallback is a reciprocal curve in 16-bit scanner codes.
        // Below the point where the denominator equals the scale, white clips.
        const INPUT_OFFSET: u32 = 3027;
        const WHITE_SPAN: u32 = 787;
        static DEFAULT: OnceLock<NegativeInversion> = OnceLock::new();
        DEFAULT.get_or_init(|| {
            let table: Arc<[u16]> = (0..=u32::from(u16::MAX))
                .map(|code| {
                    if code < INPUT_OFFSET + WHITE_SPAN {
                        u16::MAX
                    } else {
                        (u32::from(u16::MAX) * WHITE_SPAN / (code - INPUT_OFFSET)) as u16
                    }
                })
                .collect();
            NegativeInversion {
                tables: std::array::from_fn(|_| Arc::clone(&table)),
            }
        })
    }

    pub(crate) fn apply(&self, colors: [&mut [u16]; 3]) {
        for (plane, table) in colors.into_iter().zip(&self.tables) {
            for sample in plane {
                *sample = table[usize::from(*sample)];
            }
        }
    }
}

pub(crate) struct InversionFit {
    pub exposures: [u32; 3],
    pub density: [[f64; 32]; 3],
    pub log_exposure: [[f64; 32]; 3],
    pub highlight_density: [f64; 3],
    pub highlights: [f64; 3],
    pub weights: [f64; 3],
    pub highlight: f64,
    pub shadow: f64,
    pub reach: f64,
}

impl InversionFit {
    /// Fit each channel to the metered exposure, then apply the shared contrast curve.
    pub(crate) fn inversion(&self) -> NegativeInversion {
        const WHITE: f64 = u16::MAX as f64;
        let contrast = contrast_table();
        let tables = std::array::from_fn(|c| {
            let density = &self.density[c];
            let exposure = &self.log_exposure[c];
            let highlight_density = self.highlight_density[c];
            let shadow_density = interpolate(exposure, density, self.shadow);
            let white_point = (WHITE * 10f64.powf(highlight_density - shadow_density)) as u16;
            let highlight =
                (1.0 - self.weights[c]) * self.highlight + self.weights[c] * self.highlights[c];
            let slope = ((self.shadow - highlight) / self.reach).clamp(0.01, 4.0);
            (0..=u16::MAX)
                .map(|sample| {
                    if sample <= white_point {
                        return u16::MAX;
                    }
                    let sample_density = (WHITE / f64::from(sample)).log10() + highlight_density;
                    let log_exposure = interpolate(density, exposure, sample_density);
                    let linear = WHITE * 10f64.powf((log_exposure - self.shadow) / slope);
                    contrast[usize::from(linear as u16)]
                })
                .collect()
        });
        NegativeInversion { tables }
    }
}

fn contrast_table() -> &'static [u16] {
    // Nikon's spline uses 8-bit coordinates. The shadow correction tapers
    // to zero at the end of the toe. Keep the original 16-bit coefficients.
    const CODES_PER_STEP: usize = u16::MAX as usize / u8::MAX as usize;
    const BLACK_CLIP: usize = 825;
    const TOE_END: usize = 7296;
    const TOE_OFFSET: f64 = 642.0;
    const TOE_SLOPE: f64 = 0.09921186833565136;
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let knots = contrast_knots();
        (0..=usize::from(u16::MAX))
            .map(|code| {
                let (left, remainder) = (code / CODES_PER_STEP, code % CODES_PER_STEP);
                let value = knots[left]
                    + (knots[left + 1] - knots[left]) * remainder as f64 / CODES_PER_STEP as f64;
                let output = (value * CODES_PER_STEP as f64) as u16;
                if code <= BLACK_CLIP {
                    0
                } else if code <= TOE_END {
                    (f64::from(output) - TOE_OFFSET + (code - BLACK_CLIP) as f64 * TOE_SLOPE) as u16
                } else {
                    output
                }
            })
            .collect()
    })
}

/// Clamped cubic spline from Nikon's ten fixed contrast points. Each boundary
/// slope is the derivative of the cubic through the nearest four points.
fn contrast_knots() -> [f64; 257] {
    const INPUT: [f64; 10] = [0.0, 6.0, 18.0, 35.0, 53.0, 80.0, 111.0, 153.0, 196.0, 255.0];
    const OUTPUT: [f64; 10] = [
        0.0, 5.0, 19.0, 46.0, 75.0, 119.0, 161.0, 206.0, 235.0, 255.0,
    ];

    let slope_at = |endpoint: usize, points: std::ops::Range<usize>| {
        points
            .clone()
            .filter(|&j| j != endpoint)
            .map(|j| {
                let product = points
                    .clone()
                    .filter(|&k| k != j && k != endpoint)
                    .map(|k| (INPUT[endpoint] - INPUT[k]) / (INPUT[j] - INPUT[k]))
                    .product::<f64>();
                (OUTPUT[j] - OUTPUT[endpoint]) * product / (INPUT[j] - INPUT[endpoint])
            })
            .sum::<f64>()
    };
    let widths: [f64; 9] = std::array::from_fn(|i| INPUT[i + 1] - INPUT[i]);
    let slopes: [f64; 9] = std::array::from_fn(|i| (OUTPUT[i + 1] - OUTPUT[i]) / widths[i]);

    // Solve for the second derivatives at the knots. The lower and upper
    // diagonals are the interval widths.
    let mut diagonal = [0.0; 10];
    let mut second_derivatives = [0.0; 10];
    diagonal[0] = 2.0 * widths[0];
    second_derivatives[0] = 6.0 * (slopes[0] - slope_at(0, 0..4));
    for i in 1..9 {
        diagonal[i] = 2.0 * (widths[i - 1] + widths[i]);
        second_derivatives[i] = 6.0 * (slopes[i] - slopes[i - 1]);
    }
    diagonal[9] = 2.0 * widths[8];
    second_derivatives[9] = 6.0 * (slope_at(9, 6..10) - slopes[8]);
    for i in 1..10 {
        let factor = widths[i - 1] / diagonal[i - 1];
        diagonal[i] -= factor * widths[i - 1];
        second_derivatives[i] -= factor * second_derivatives[i - 1];
    }
    second_derivatives[9] /= diagonal[9];
    for i in (0..9).rev() {
        second_derivatives[i] =
            (second_derivatives[i] - widths[i] * second_derivatives[i + 1]) / diagonal[i];
    }

    let mut knots = [255.0; 257];
    for i in 0..9 {
        let linear =
            slopes[i] - widths[i] * (2.0 * second_derivatives[i] + second_derivatives[i + 1]) / 6.0;
        let quadratic = second_derivatives[i] / 2.0;
        let cubic = (second_derivatives[i + 1] - second_derivatives[i]) / (6.0 * widths[i]);
        let start = INPUT[i] as usize;
        let end = INPUT[i + 1] as usize;
        for (offset, value) in knots[start..end].iter_mut().enumerate() {
            let offset = offset as f64;
            *value = (((offset * cubic + quadratic) * offset + linear) * offset + OUTPUT[i])
                .clamp(0.0, 255.0);
        }
    }
    knots
}
