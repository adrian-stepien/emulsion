//! Measure the optical density that remains after Normal along a thin scratch.
//! Fit the light loss along the scratch, keeping each pixel's own RGB texture.

// Average samples 4 and 5 pixels from the centre on either side.
// Their midpoints are 9 pixels apart.
const INNER: usize = 4;
const OUTER: usize = INNER + 1;
const SHOULDER_SPAN: f32 = (INNER + OUTER) as f32;
const REPAIR_RADIUS: usize = 2;
const REPAIR_WIDTH: usize = 2 * REPAIR_RADIUS + 1;

/// Compare each sample to two strips either side of the presumed scratch.
#[inline]
fn shoulders(plane: &[u16], i: usize, step: usize) -> (f32, f32) {
    let side = |j: usize, k: usize| (plane[j] as f32 + plane[k] as f32) * 0.5;
    (
        side(i - INNER * step, i - OUTER * step),
        side(i + INNER * step, i + OUTER * step),
    )
}

const HALF_LENGTH: isize = 8;
const PATH_LEN: usize = (2 * HALF_LENGTH + 1) as usize;
const BORDER: usize = HALF_LENGTH as usize + OUTER;

// Search only at IR troughs. Count support along both halves of a straight
// segment so that an isolated speck cannot qualify even if it is opaque.
fn trace(ir: &[u16], i: usize, along: usize, across: usize) -> Option<[usize; PATH_LEN]> {
    const MIN_DIP: f32 = 0.030;
    const MAX_IMBALANCE: f32 = 0.06;
    const MAX_VOTE: f32 = 0.10;
    // The centre sample belongs to the first half.
    const MIN_FIRST: usize = 5;
    const MIN_SECOND: usize = 4;
    const MIN_TOTAL: usize = 12;
    let mut best = 0.0;
    let mut path = None;
    for slope in -HALF_LENGTH..=HALF_LENGTH {
        let mut support = [0; 2];
        let mut score = 0.;
        let points = std::array::from_fn(|k| {
            let distance = k as isize - HALF_LENGTH;
            let drift = (slope * distance) as f32 / HALF_LENGTH as f32;
            let pixel = i
                .checked_add_signed(
                    distance * along as isize + drift.round() as isize * across as isize,
                )
                .unwrap();
            let (left, right) = shoulders(ir, pixel, across);
            let depth = 1.0 - ir[pixel] as f32 / (0.5 * (left + right)).max(1.);
            if depth > MIN_DIP && (left - right).abs() < MAX_IMBALANCE * (left + right) {
                support[usize::from(distance > 0)] += 1;
                score += depth.min(MAX_VOTE);
            }
            pixel
        });
        if score > best
            && support[0] >= MIN_FIRST
            && support[1] >= MIN_SECOND
            && support.iter().sum::<usize>() >= MIN_TOTAL
        {
            best = score;
            path = Some(points);
        }
    }
    path
}

// Limit the influence of stray bright or dark grain and edges.
fn trimmed(mut samples: [f32; PATH_LEN]) -> f32 {
    const TRIM: usize = 3;
    samples.sort_unstable_by(f32::total_cmp);
    samples[TRIM..PATH_LEN - TRIM].iter().sum::<f32>() / (PATH_LEN - 2 * TRIM) as f32
}

fn fit(
    path: &[usize; PATH_LEN],
    across: usize,
    raw: &[Vec<u16>; 3],
    rgb: &[Vec<u16>; 3],
) -> Option<[[f32; 3]; REPAIR_WIDTH]> {
    // Contrast and slope are fractions of local brightness. The light
    // loss applied to each channel is in natural-log density units.
    const DIP_RANGE: std::ops::Range<f32> = 0.06..0.39;
    const MAX_SLOPE: f32 = 0.095;
    const MIN_BRIGHTNESS: f32 = 700.;
    const MAX_DEVIATION: f32 = 0.05;
    const MAX_RECOVERABLE_FRACTION: f32 = 0.8;
    const MAX_DENSITY: f32 = 0.15;
    let mut loss = [[0.0; 3]; REPAIR_WIDTH];
    for channel in 0..3 {
        let mut contrast = [0.0; PATH_LEN];
        let mut slopes = [0.0; PATH_LEN];
        let mut base = [0.0; PATH_LEN];
        for (k, &pixel) in path.iter().enumerate() {
            let (left, right) = shoulders(&raw[channel], pixel, across);
            let average = ((left + right) * 0.5).max(1.);
            slopes[k] = (left - right).abs() / average;
            contrast[k] = 1. - raw[channel][pixel] as f32 / average;
            base[k] = average;
        }
        // Reject scene edges, heavy dust already handled by Normal and lines
        // that do not show a matching dip in all three visible channels.
        let dip = trimmed(contrast);
        if !DIP_RANGE.contains(&dip) || trimmed(slopes) > MAX_SLOPE {
            return None;
        }
        let mut deviation = [0.; PATH_LEN];
        let mean = trimmed(base);
        for k in 0..PATH_LEN {
            deviation[k] = (base[k] - mean).abs();
        }
        if mean < MIN_BRIGHTNESS || trimmed(deviation) > MAX_DEVIATION * mean {
            return None;
        }
        for (k, channel_loss) in loss.iter_mut().enumerate() {
            let mut remaining = [0.; PATH_LEN];
            let mut original = [0.; PATH_LEN];
            for (sample, &pixel) in path.iter().enumerate() {
                let target = pixel + k * across - REPAIR_RADIUS * across;
                let (left, right) = shoulders(&rgb[channel], pixel, across);
                let reference = (left + right) * 0.5
                    + (right - left) * ((k as f32 - REPAIR_RADIUS as f32) / SHOULDER_SPAN);
                remaining[sample] =
                    (reference.max(1.) / (rgb[channel][target] as f32).max(1.)).ln();
                original[sample] = (base[sample] / (raw[channel][target] as f32).max(1.)).ln();
            }
            channel_loss[channel] = trimmed(remaining).clamp(
                0.,
                (trimmed(original) * MAX_RECOVERABLE_FRACTION).clamp(0., MAX_DENSITY),
            );
        }
    }
    Some(loss)
}

// A seed can contribute seven pixels along its path and two more across.
pub(super) const REACH: usize = HALF_LENGTH as usize - 1 + REPAIR_RADIUS;
pub(crate) fn apply_where(
    width: usize,
    height: usize,
    raw: &super::Rgb,
    ir: &[u16],
    rgb: &mut super::Rgb,
    active: impl Fn(usize, usize) -> bool,
) {
    // Check brightness on the 16-bit IR plane before fitting a profile.
    const MIN_IR: u16 = 2000;
    const MAX_RELATIVE_TO_MEAN: f32 = 0.95;
    const MAX_RELATIVE_TO_DARKER_SIDE: f32 = 0.99;
    const SUMMED_RGB_DIP: std::ops::Range<f32> = 0.24..1.17;
    const MIN_VOTES: usize = 4;
    const MIN_SUMMED_LOSS: f32 = 0.015;
    let Some(pixel_count) = width.checked_mul(height) else {
        return;
    };
    if width <= 2 * BORDER
        || height <= 2 * BORDER
        || ir.len() != pixel_count
        || raw.iter().chain(rgb.iter()).any(|p| p.len() != pixel_count)
    {
        return;
    }
    // Defer edits so all fits see the same Normal result.
    let mut edits = std::collections::BTreeMap::new();
    for y in BORDER..height - BORDER {
        for x in BORDER..width - BORDER {
            if !active(x, y) {
                continue;
            }
            let i = y * width + x;
            let center = ir[i];
            if center < MIN_IR {
                continue;
            }
            for (along, across) in [(1, width), (width, 1)] {
                if center > ir[i - across] || center >= ir[i + across] {
                    continue;
                }
                let (left, right) = shoulders(ir, i, across);
                if center as f32 > MAX_RELATIVE_TO_MEAN * (left + right) * 0.5
                    || center as f32 > MAX_RELATIVE_TO_DARKER_SIDE * left.min(right)
                {
                    continue;
                }
                // Cheap visible-light veto before the directional search.
                let mut dip = 0.;
                for plane in raw {
                    let (left, right) = shoulders(plane, i, across);
                    dip += 1. - plane[i] as f32 / ((left + right) * 0.5).max(1.);
                }
                if !SUMMED_RGB_DIP.contains(&dip) {
                    continue;
                }
                let Some(path) = trace(ir, i, along, across) else {
                    continue;
                };
                let Some(profile) = fit(&path, across, raw, rgb) else {
                    continue;
                };

                // Average overlapping estimates so grain at the IR minimum
                // cannot leave a row of gaps along a curved scratch.
                for (sample, &pixel) in path.iter().enumerate() {
                    let distance = sample.abs_diff(HALF_LENGTH as usize);
                    if distance >= HALF_LENGTH as usize {
                        continue;
                    }
                    let weight = (HALF_LENGTH as usize - distance) as f32;
                    for (k, loss) in profile.iter().enumerate() {
                        let target = pixel + k * across - REPAIR_RADIUS * across;
                        let (sum, total_weight, votes) =
                            edits.entry(target).or_insert(([0.0; 3], 0., 0));
                        for c in 0..3 {
                            sum[c] += weight * loss[c];
                        }
                        *total_weight += weight;
                        *votes += 1;
                    }
                }
            }
        }
    }
    for (target, (sum, total_weight, votes)) in edits {
        if votes < MIN_VOTES || sum.iter().sum::<f32>() < total_weight * MIN_SUMMED_LOSS {
            continue;
        }
        let corrected: [f32; 3] = std::array::from_fn(|c| {
            (rgb[c][target] as f32 * (sum[c] / total_weight).exp()).round()
        });
        if corrected.iter().all(|&v| v < f32::from(u16::MAX)) {
            for c in 0..3 {
                rgb[c][target] = corrected[c] as u16;
            }
        }
    }
}
