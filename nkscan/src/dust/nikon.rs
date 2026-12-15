//! Nikon prescan calibration, reconstruction, grain, and integer RGB output.

use rayon::prelude::*;
use std::{ops::Range, sync::LazyLock};

use super::{
    BAND, Calibration, KERNEL_TOTAL, Model, NEGATIVE_LEAKAGE, Options, PADDED, PADDED_ZEROS,
    POSITIVE_LEAKAGE, Padded, Params, Prescan, QUANTITIES, Quality, REACH, Rebuilt, Row, RowView,
    SLOPE_LIMIT, SPAN, SUMMED, SampleDepth, TAU, band_range, ring_window,
};
use crate::scan::profile::Film;

pub(super) const INITIAL_SEED: u32 = 12_357;
const DEFAULT_RED_REF: f32 = f32::from_bits(0x4736_1ac9);
const DEFAULT_IR_REF: f32 = f32::from_bits(0x475b_afa8);

fn calibration_defaults(depth: SampleDepth) -> (f32, (f32, f32)) {
    match depth {
        SampleDepth::Bits16 => (TAU, (DEFAULT_RED_REF, DEFAULT_IR_REF)),
        SampleDepth::Bits14 => (
            0.135,
            (f32::from_bits(0x462b_22c9), f32::from_bits(0x4656_7e5b)),
        ),
    }
}

#[derive(Debug, Clone)]
pub(super) struct RowCalibration {
    pub(super) dye: Calibration,
    pub(super) clamp: bool,
    pub(super) bypass: bool,
}

struct CalibrationTile {
    clear: bool,
    ir_total: f64,
    red: [f64; 4],
    ir: [f64; 4],
}

impl Default for CalibrationTile {
    fn default() -> Self {
        Self {
            clear: true,
            ir_total: 0.0,
            red: [0.0; 4],
            ir: [0.0; 4],
        }
    }
}

/// Estimate the clear film one input row at a time when no prescan was installed.
pub(super) fn calibrate_rows(
    red: &[u16],
    ir: &[u16],
    cols: usize,
    film: Film,
    quality: Quality,
    depth: SampleDepth,
) -> Vec<RowCalibration> {
    const MIN_SLOPE: f64 = -0.125;
    const MAX_SLOPE: f32 = 0.425;
    const FULL_WEIGHT_LIMIT: f32 = 0.30;
    let negative = matches!(film, Film::Negative | Film::MonochromeNegative);
    let mut leakage = if negative { 0.15_f32 } else { 0.10_f32 };
    let mut tiles: Vec<_> = (0..cols.saturating_sub(2) / 8)
        .map(|_| CalibrationTile::default())
        .collect();
    let (mut red_sum, mut ir_sum, mut weight_sum) = (0.0, 0.0, 0.0);
    let (mut fit_num, mut fit_den) = (0.0_f32, 0.0_f32);
    let (clear_cutoff, (mut red_ref, mut ir_raw)) = calibration_defaults(depth);
    let mut rows = Vec::with_capacity(ir.len() / cols);
    let density = depth.table();
    for (y, (red, ir)) in red
        .chunks_exact(cols)
        .zip(ir.chunks_exact(cols))
        .enumerate()
    {
        let (mut row_red, mut row_ir, mut row_weight) = (0.0, 0.0, 0.0);
        for ((tile, red), ir) in tiles
            .iter_mut()
            .zip(red.as_chunks::<8>().0)
            .zip(ir.as_chunks::<8>().0)
        {
            if !tile.clear {
                continue;
            }
            for (x, (&red, &ir)) in red.iter().zip(ir).enumerate() {
                let raw_ir = f64::from(ir);
                if raw_ir <= f64::from(clear_cutoff) {
                    tile.clear = false;
                    break;
                }
                let red = f64::from(density[usize::from(red)]);
                let ir = f64::from(density[usize::from(ir)]);
                let weight = raw_ir * raw_ir;
                row_red += red * weight;
                row_ir += ir * weight;
                row_weight += weight;
                let quadrant = (y % 8 / 4) * 2 + x / 4;
                tile.red[quadrant] += red;
                tile.ir[quadrant] += ir;
                tile.ir_total += raw_ir;
            }
        }
        red_sum += row_red;
        ir_sum += row_ir;
        weight_sum += row_weight;
        if weight_sum > 0.0 {
            let inverse = 1.0 / weight_sum;
            red_ref = (red_sum * inverse) as f32;
            ir_raw = (ir_sum * inverse) as f32;
        }

        if y % 8 == 7 {
            let (mut numerator, mut denominator) = (0.0, 0.0);
            for tile in tiles.iter().filter(|tile| tile.clear) {
                let red = quarter_deviations(tile.red);
                let ir = quarter_deviations(tile.ir);
                let contributions = std::array::from_fn::<_, 4, _>(|i| {
                    let slope = ir[i] / red[i];
                    if !(MIN_SLOPE..=f64::from(MAX_SLOPE)).contains(&slope) {
                        return (0.0, 0.0);
                    }
                    let delta = if slope < 0.0 || slope > f64::from(FULL_WEIGHT_LIMIT) {
                        red[i] * f64::from(std::f32::consts::FRAC_1_SQRT_2)
                    } else {
                        red[i]
                    };
                    let weight = delta * delta * tile.ir_total * tile.ir_total;
                    (weight, slope * weight)
                });
                for [left, right] in contributions.as_chunks::<2>().0 {
                    denominator = denominator + left.0 + right.0;
                    numerator += right.1 + left.1;
                }
            }
            // The block contributes two floats to the running fit. The DLL
            // stores the updated fit as floats but divides before those stores round.
            numerator = f64::from(numerator as f32) + f64::from(fit_num);
            denominator = f64::from(denominator as f32) + f64::from(fit_den);
            if denominator != 0.0 {
                leakage = (numerator / denominator) as f32;
            }
            fit_num = numerator as f32;
            fit_den = denominator as f32;
            tiles
                .iter_mut()
                .for_each(|tile| *tile = CalibrationTile::default());
        }
        let c = leakage.abs();
        let leak = f64::from(c);
        rows.push(RowCalibration {
            dye: Calibration {
                c,
                ir_ref: ((f64::from(ir_raw) - leak * f64::from(red_ref)) / (1.0 - leak)) as f32,
            },
            clamp: quality == Quality::Normal || red_ref == 0.0 || leak > 0.075,
            bypass: quality == Quality::Fine && c > MAX_SLOPE,
        });
    }
    rows
}

/// Apply the medium- or low-resolution settings over the optical-resolution profile.
pub(super) fn set_resolution(params: &mut Params, opts: &Options) {
    let kind_9 = opts.model == Model::Ls50;
    let low_dpi = if kind_9 { 850 } else { 1200 };
    let (gamma, mut thresholds, normal_gain, grain_amplitude) = match opts.dpi {
        dpi if dpi <= low_dpi => (
            1.0,
            [
                [(1.96, 1.92), (2.13, 2.07), (2.14, 1.07)],
                [(1.98, 1.95), (2.19, 2.15), (2.22, 2.13)],
                [(1.93, 1.91), (2.13, 2.08), (2.16, 2.09)],
            ],
            [1.0, 1.05, 1.05],
            [0.007, 0.007, 0.012],
        ),
        ..=2500 => (
            1.05,
            [
                [(2.00, 1.95), (2.16, 2.10), (2.16, 2.07)],
                [(2.00, 1.97), (2.16, 2.11), (2.10, 2.00)],
                [(1.96, 1.93), (2.10, 2.06), (2.10, 2.01)],
            ],
            [1.0, 1.25, 1.25],
            [0.011, 0.021, 0.013],
        ),
        _ => {
            if kind_9 {
                params.ramp_s = match params.depth {
                    SampleDepth::Bits16 => 1.0 / -960.523_44,
                    // At optical resolution, a native 14-bit buffer leaves
                    // Nikon's ramp divisor at zero and uses this fallback.
                    SampleDepth::Bits14 => -f32::from(params.depth.max()),
                };
            }
            return;
        }
    };
    if opts.dpi <= low_dpi {
        params.dust_probe_offset = 1;
        if kind_9 {
            thresholds[0][2].1 = 2.07;
        }
    } else if kind_9 {
        thresholds[0][0] = (2.10, 2.05);
    }
    params.gamma = [gamma; 3];
    params.a = thresholds;
    params.grain_amplitude = grain_amplitude;
    if opts.quality == Quality::Normal {
        params.detail_gain = normal_gain;
    }
}

/// Store confidence, gate and RGB density for each of the three filtered levels.
pub(super) fn normalized_sums(
    ring: &[Padded],
    out: &mut [Row],
    rows: &Range<usize>,
    y: usize,
    repeat_last: bool,
) {
    let mut mass = [[0.0f64; SPAN]; SUMMED];
    let mut columns = [PADDED_ZEROS; REACH];
    let mut tent = [0.0f64; PADDED];
    let [three, five, seven, nine] = &mut columns;
    for quantity in 0..QUANTITIES {
        let input = ring_window(ring, rows, y, quantity, repeat_last);
        for x in 0..PADDED {
            // Nikon stores the vertical box sums as f32 before adding across
            // columns. For the tent it keeps the RGB sums in higher precision.
            let v = input.map(|row| f64::from(row[x]));
            let sum3 = (v[3] + v[4]) + v[5];
            let sum5 = (sum3 + v[2]) + v[6];
            let sum7 = (sum5 + v[1]) + v[7];
            let sum9 = (sum7 + v[0]) + v[8];
            three[x] = sum3 as f32;
            five[x] = sum5 as f32;
            seven[x] = sum7 as f32;
            nine[x] = sum9 as f32;
            let weighted = (v[5] + v[4]) + (v[3] + v[4]);
            tent[x] = if quantity < 2 {
                f64::from(weighted as f32)
            } else {
                weighted
            };
        }

        let mut averages = [[0.0; SPAN]; SUMMED];
        for x in 0..SPAN {
            let center = x + REACH;
            let sum9 = f64::from(five[center - 4])
                + f64::from(seven[center - 3])
                + nine[center - 2..=center + 2]
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
                + f64::from(seven[center + 3])
                + f64::from(five[center + 4]);
            let sum5 = f64::from(three[center - 2])
                + five[center - 1..=center + 1]
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum::<f64>()
                + f64::from(three[center + 2]);
            let sum3 = (tent[center] + tent[center - 1]) + (tent[center + 1] + tent[center]);
            for ((row, sum), total) in averages
                .iter_mut()
                .zip([sum9, sum5, sum3])
                .zip(KERNEL_TOTAL)
            {
                row[x] = sum * f64::from(1.0 / total);
            }
        }

        // Keep the horizontal filter independent of normalization so the
        // compiler can vectorize the column sums. The gate uses unrounded
        // confidence, RGB uses the reciprocal after the f32 store.
        for level in 0..SUMMED {
            let output = &mut out[level * QUANTITIES + quantity];
            let weight = &mut mass[level];
            let avg = &averages[level];
            match quantity {
                0 => {
                    *weight = *avg;
                    for x in 0..SPAN {
                        output[x] = avg[x] as f32;
                    }
                }
                1 => {
                    for x in 0..SPAN {
                        let w = weight[x];
                        output[x] = (if w > 0.0 { avg[x] / w } else { avg[x] }) as f32;
                        weight[x] = if w > 0.0 {
                            1.0 / f64::from(w as f32)
                        } else {
                            1.0
                        };
                    }
                }
                _ => {
                    for x in 0..SPAN {
                        output[x] = (avg[x] * weight[x]) as f32;
                    }
                }
            }
        }
    }
}

/// Reconstruct before grain, keeping the accumulator at the DLL's double-precision stores.
#[inline(always)]
fn rebuild_pixel<const CROSS: bool>(p: &Params, ir_ref: f32, view: &RowView, x: usize) -> [f64; 3] {
    let center = view.levels::<true>(x);
    let (lo, hi) = band_range::<CROSS>(center.p, view, x);
    let confidence = [
        f64::from((2.0 * center.c[1]).min(1.0)),
        f64::from(center.c[2]),
        f64::from(center.c[3]).powi(2),
    ];
    std::array::from_fn(|ch| {
        let densities = center.l[ch].map(f64::from);
        let mut value =
            densities[0] + f64::from(p.gamma[ch]) * (f64::from(ir_ref) - f64::from(center.p[0]));
        for level in 1..=3 {
            let detail =
                (densities[level] - densities[level - 1]) * f64::from(p.detail_gain[level - 1]);
            let (a_hi, a_lo) = p.a[ch][level - 1];
            let (a_lo, a_hi) = if hi[level] < 0.0 {
                (a_hi, a_lo)
            } else {
                (a_lo, a_hi)
            };
            let lo_t = f64::from(a_lo) * f64::from(lo[level]);
            let hi_t = f64::from(a_hi) * f64::from(hi[level]);
            let residual = (detail - lo_t).min(0.0) + (detail - hi_t).max(0.0);
            value += residual * confidence[level - 1];
        }
        value
    })
}

pub(super) fn rebuild_row(
    p: &Params,
    ir_ref: f32,
    view: &RowView,
    pixels: &[u32],
    row: u32,
    band_start: u32,
    out: &mut Rebuilt,
) {
    let rebuild = if p.cross_beta {
        rebuild_pixel::<true>
    } else {
        rebuild_pixel::<false>
    };
    for &i in pixels {
        let density = rebuild(p, ir_ref, view, (i - row) as usize);
        if density.iter().all(|&value| value > 0.0) {
            out.at.push(i - band_start);
            out.density.push(density);
        }
    }
}

// The two bytes of a rounded density index two fixed-point exponential tables.
static INVERSE_16: LazyLock<[[u64; 256]; 2]> =
    LazyLock::new(|| inverse_tables(SampleDepth::Bits16));
static INVERSE_14: LazyLock<[[u64; 256]; 2]> =
    LazyLock::new(|| inverse_tables(SampleDepth::Bits14));

fn inverse_tables(depth: SampleDepth) -> [[u64; 256]; 2] {
    let density_scale = depth.density_scale();
    let coarse =
        std::array::from_fn(|i| (16.0 * (256.0 * i as f64 / density_scale).exp2()).round() as u64);
    let fine =
        std::array::from_fn(|i| (65_536.0 * (i as f64 / density_scale).exp2()).round() as u64);
    [coarse, fine]
}

/// Convert a density to the integer sample written by the Nikon engine.
fn encode_at_depth(density: f32, depth: SampleDepth) -> u16 {
    let index = (f64::from(density) + 0.5).clamp(0.0, f64::from(depth.max())) as usize;
    let [coarse, fine] = match depth {
        SampleDepth::Bits16 => &*INVERSE_16,
        SampleDepth::Bits14 => &*INVERSE_14,
    };
    let product = coarse[index >> 8] * fine[index & 255];
    ((product >> 20) - 1) as u16
}

// Even unmodified samples pass through Nikon's density and inverse tables.
// This round trip isn't the identity, particularly near the white point.
pub(super) fn round_trip(depth: SampleDepth) -> &'static [u16; 1 << 16] {
    fn build(depth: SampleDepth) -> Box<[u16]> {
        depth
            .table()
            .iter()
            .map(|&d| encode_at_depth(d, depth))
            .collect()
    }
    static RGB16: LazyLock<Box<[u16]>> = LazyLock::new(|| build(SampleDepth::Bits16));
    static RGB14: LazyLock<Box<[u16]>> = LazyLock::new(|| build(SampleDepth::Bits14));
    let table = match depth {
        SampleDepth::Bits16 => &RGB16,
        SampleDepth::Bits14 => &RGB14,
    };
    table[..].try_into().expect("one output per u16")
}

#[derive(Clone, Copy)]
struct Grain {
    state: u32,
    low: f64,
    high: f64,
    envelope_scale: f64,
    amplitude: [f32; 3],
}

impl Grain {
    fn new(band: [f32; 2], amplitude: [f32; 3], state: u32) -> Self {
        let [low, high] = band.map(f64::from);
        Self {
            state,
            low,
            high,
            envelope_scale: 4.0 / (high - low).powi(2),
            amplitude,
        }
    }

    // Compose powers of the affine step x -> 125*x + 1, modulo 2^24.
    // Wrapping at 32 bits preserves the low 24 bits throughout.
    fn advance(&mut self, mut draws: usize) {
        let (mut mul, mut add) = (125u32, 1u32);
        while draws != 0 {
            if draws & 1 != 0 {
                self.state = self.state.wrapping_mul(mul).wrapping_add(add);
            }
            add = add.wrapping_mul(mul.wrapping_add(1));
            mul = mul.wrapping_mul(mul);
            draws >>= 1;
        }
        self.state &= 0x00ff_ffff;
    }

    fn noise(&mut self, density: f32, channel: usize) -> f64 {
        let value = f64::from(density);
        if value <= self.low || value >= self.high {
            return 0.0;
        }
        self.state = (125 * self.state + 1) & 0x00ff_ffff;
        let random = f64::from(self.state + 1) * f64::from(f32::from_bits(0x337f_ffff)) - 0.5;
        let amplitude = f64::from(self.amplitude[channel] * density);
        let envelope = (self.high - value) * (value - self.low) * self.envelope_scale;
        let noise = envelope * (random * amplitude);
        if self.low < value + noise && value + noise < self.high {
            noise
        } else {
            0.0
        }
    }

    /// The selected densities, before conversion to RGB16.
    fn finish(
        &mut self,
        input: [u16; 3],
        repair: [f64; 3],
        clamp: bool,
        density: &[f32],
    ) -> [f32; 3] {
        let scanned = input.map(|v| density[usize::from(v)]);
        std::array::from_fn(|ch| {
            let value = repair[ch];
            // The grain helper takes a float, while the caller adds its
            // return value back to the original double accumulator.
            let density = value as f32;
            let candidate = value + self.noise(density, ch);
            if !clamp {
                candidate as f32
            } else if f64::from(scanned[ch]) < candidate {
                (value + self.noise(density, ch)) as f32
            } else {
                scanned[ch]
            }
        })
    }
}

/// Measure the LS-5000 calibration from a post-LUT prescan.
pub fn calibrate_ls5000(prescan: &Prescan, film: Film) -> Option<Calibration> {
    calibrate_nikon(prescan, film, SampleDepth::Bits16)
}

/// Measure calibration for the kind-8 and kind-9 engines at the buffer's sample depth.
pub fn calibrate_nikon(prescan: &Prescan, film: Film, depth: SampleDepth) -> Option<Calibration> {
    calibrate_with_fallback(prescan, film, depth, None)
}

pub(crate) fn calibrate_with_fallback(
    prescan: &Prescan,
    film: Film,
    depth: SampleDepth,
    fallback: Option<&Calibration>,
) -> Option<Calibration> {
    const POSITIVE_SLOPE_LIMIT: f32 = 0.14;

    let Prescan {
        red,
        ir,
        rows,
        cols,
    } = *prescan;
    let len = rows.checked_mul(cols)?;
    if rows == 0 || cols == 0 || red.len() != len || ir.len() != len {
        return None;
    }

    let negative = matches!(film, Film::Negative | Film::MonochromeNegative);
    let (default_leakage, slope_limit) = if negative {
        (NEGATIVE_LEAKAGE, f64::from(SLOPE_LIMIT))
    } else {
        (POSITIVE_LEAKAGE, f64::from(POSITIVE_SLOPE_LIMIT))
    };
    let density = depth.table();
    let (clear_cutoff, default_refs) = calibration_defaults(depth);
    let (mut red_sum, mut ir_sum, mut ir_squared_sum) = (0.0f64, 0.0f64, 0.0f64);
    let (mut slope_sum, mut slope_weight) = (0.0f32, 0.0f32);

    // The prescan's horizontal loop leaves two columns beyond the tiles.
    // After the first eight rows, it also measures a bottom tile by repeating
    // the last row, even if the image height ends on a tile boundary.
    let tile_columns = cols.saturating_sub(2) / 8;
    let tile_rows = if rows >= 8 { rows / 8 + 1 } else { 0 };
    for tile_y in 0..tile_rows {
        for tile_x in 0..tile_columns {
            let (y, x) = (tile_y * 8, tile_x * 8);
            let (mut red_quarters, mut ir_quarters) = ([0.0f64; 4], [0.0f64; 4]);
            let mut clear_samples = 0;
            let mut tile_ir = 0.0f64;
            for dy in 0..8 {
                let start = (y + dy).min(rows - 1) * cols + x;
                for dx in 0..8 {
                    let i = start + dx;
                    let raw_ir = f64::from(ir[i]);
                    if raw_ir <= f64::from(clear_cutoff) {
                        continue;
                    }
                    let red_density = f64::from(density[usize::from(red[i])]);
                    let ir_density = f64::from(density[usize::from(ir[i])]);
                    let ir_squared = raw_ir * raw_ir;
                    red_sum += ir_squared * red_density;
                    ir_sum += ir_squared * ir_density;
                    ir_squared_sum += ir_squared;
                    let quarter = (dy / 4) * 2 + dx / 4;
                    red_quarters[quarter] += red_density;
                    ir_quarters[quarter] += ir_density;
                    tile_ir += raw_ir;
                    clear_samples += 1;
                }
            }
            if clear_samples != 64 {
                continue;
            }

            let red_delta = quarter_deviations(red_quarters);
            let ir_delta = quarter_deviations(ir_quarters);
            let (mut numerator, mut denominator) = (f64::from(slope_sum), f64::from(slope_weight));
            for (red, ir) in red_delta.into_iter().zip(ir_delta) {
                if red == 0.0 {
                    continue;
                }
                let slope = ir / red;
                if slope.abs() <= slope_limit {
                    let weight = red * red * tile_ir * tile_ir;
                    numerator += slope * weight;
                    denominator += weight;
                }
            }
            slope_sum = numerator as f32;
            slope_weight = denominator as f32;
        }
    }

    // An archived prescan is a better fallback than the engine constants.
    // If only the slope is missing, still use this scan's measured IR level.
    if ir_squared_sum == 0.0
        && let Some(saved) = fallback
    {
        return Some(saved.clone());
    }
    let c = if slope_weight > 0.0 {
        // The DLL keeps the signed fit in the prescan record and flips negative slopes on install.
        (slope_sum / slope_weight).abs()
    } else {
        fallback.map_or(default_leakage, |saved| saved.c)
    };
    let (red_ref, ir_raw) = if ir_squared_sum > 0.0 {
        let inv_weight = 1.0 / ir_squared_sum;
        ((red_sum * inv_weight) as f32, (ir_sum * inv_weight) as f32)
    } else {
        default_refs
    };
    let leakage = f64::from(c);
    let ir_ref = ((f64::from(ir_raw) - leakage * f64::from(red_ref)) / (1.0 - leakage)) as f32;
    Some(Calibration { c, ir_ref })
}

fn quarter_deviations(sums: [f64; 4]) -> [f64; 4] {
    let means = sums.map(|sum| (sum / 16.0) as f32);
    let tile_mean = (means.into_iter().map(f64::from).sum::<f64>() / 4.0) as f32;
    means.map(|mean| f64::from(mean - tile_mean))
}

pub(super) fn write(
    color: [&mut [u16]; 3],
    p: &Params,
    rebuilt: &[Rebuilt],
    cols: usize,
    tiles: usize,
    first_row: usize,
    seed: &mut u32,
) -> usize {
    // The first band includes six warm-up rows. They consume grain without
    // producing output and read the first real row before it is modified.
    let [r, g, b] = color.map(|plane| {
        let (first, rest) = plane.split_at_mut(plane.len().min((BAND - first_row) * cols));
        std::iter::once(first).chain(rest.chunks_mut(BAND * cols))
    });
    let bands = r
        .zip(g)
        .zip(b)
        .zip(rebuilt.chunks(tiles))
        .enumerate()
        .map(|(i, (((r, g), b), repairs))| ([r, g, b], repairs, i * BAND));
    let mut grain = Grain::new(p.eta, p.grain_amplitude, *seed);
    let count = if p.clamp_l3 || !p.lines.is_empty() || rebuilt.len() == tiles {
        // A clamped repair may draw twice depending on its first random value.
        // Convert untouched samples in parallel after grain has consumed
        // the original first row during warm-up.
        let mut bands: Vec<_> = bands.collect();
        let count: usize = bands
            .iter_mut()
            .map(|(rgb, tiles, y)| {
                write_band::<true>(
                    rgb.each_mut().map(|c| &mut **c),
                    p,
                    tiles,
                    cols,
                    *y,
                    first_row,
                    &mut grain,
                )
            })
            .sum();
        let lut = round_trip(p.depth);
        bands.into_par_iter().for_each(|(color, tiles, y)| {
            let warmup = first_row.saturating_sub(y) * cols;
            let mut marked = vec![false; color[0].len()];
            for tile in tiles {
                for &at in &tile.at {
                    if let Some(i) = (at as usize).checked_sub(warmup) {
                        marked[i] = true;
                    }
                }
            }
            for plane in color {
                for (sample, &repaired) in plane.iter_mut().zip(&marked) {
                    if !repaired {
                        *sample = lut[*sample as usize];
                    }
                }
            }
        });
        count
    } else {
        // Without clamping, exactly one draw per in-range density. Find
        // the starting state of each band in scanner order before dispatch.
        let [low, high] = p.eta;
        let draws: Vec<_> = rebuilt
            .par_chunks(tiles)
            .map(|band| {
                band.iter()
                    .flat_map(|tile| tile.density.iter().flatten())
                    .filter(|&&d| low < d as f32 && (d as f32) < high)
                    .count()
            })
            .collect();
        let jobs: Vec<_> = bands
            .zip(draws)
            .map(|(band, draws)| {
                let start = grain;
                grain.advance(draws);
                (band, start)
            })
            .collect();
        jobs.into_par_iter()
            .map(|((color, tiles, y), mut start)| {
                write_band::<false>(color, p, tiles, cols, y, first_row, &mut start)
            })
            .sum()
    };
    *seed = grain.state;
    count
}

fn write_band<const DEFER_GAPS: bool>(
    [red, green, blue]: [&mut [u16]; 3],
    p: &Params,
    tiles: &[Rebuilt],
    cols: usize,
    y: usize,
    first_row: usize,
    grain: &mut Grain,
) -> usize {
    let density = p.depth.table();
    let rgb = round_trip(p.depth);
    let warmup = first_row.saturating_sub(y);
    let mut repairs: Vec<_> = tiles
        .iter()
        .map(|b| b.at.iter().zip(&b.density).peekable())
        .collect();
    let mut count = 0;
    let mut next = 0;
    for row in 0..red.len() / cols + warmup {
        let clamp = p.line(y + row).map_or(p.clamp_l3, |line| line.clamp);
        // Each tile covers consecutive columns, so the repairs up to this
        // row's end are already in scanner order across the tiles.
        let end = ((row + 1) * cols) as u32;
        for pending in &mut repairs {
            while let Some((&at, &repair)) = pending.next_if(|&(i, _)| *i < end) {
                let i = at as usize - row.min(warmup) * cols;
                let result = grain.finish([red[i], green[i], blue[i]], repair, clamp, density);
                if row >= warmup {
                    if !DEFER_GAPS {
                        for j in next..i {
                            red[j] = rgb[red[j] as usize];
                            green[j] = rgb[green[j] as usize];
                            blue[j] = rgb[blue[j] as usize];
                        }
                    }
                    [red[i], green[i], blue[i]] = result.map(|d| encode_at_depth(d, p.depth));
                    next = i + 1;
                    count += 1;
                }
            }
        }
    }
    if DEFER_GAPS {
        return count;
    }
    for plane in [red, green, blue] {
        for sample in &mut plane[next..] {
            *sample = rgb[*sample as usize];
        }
    }
    count
}

#[cfg(test)]
mod tests;
