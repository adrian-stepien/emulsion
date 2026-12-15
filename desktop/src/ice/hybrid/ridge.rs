//! Find narrow scratches shared by infrared and visible light. Correct only
//! the part of each line still visible in Normal ICE.
use super::Rgb;
use std::collections::HashMap;

// All distances are pixels in the 4000 dpi scan. Measure contrast at
// the shoulders on either side of each proposed scratch.
const REACH: usize = 12;
const PATH_LEN: usize = 2 * REACH + 1;
const EXTENSION: usize = 8;
const SHOULDER: usize = 4;
const SLOPE_STEPS: isize = 8;

// Votes are thousandths of local contrast. Test every other sample to
// choose a direction, then require support across the full 25-pixel path.
const MIN_CENTRE_VOTE: i8 = 65;
const MIN_COARSE_SCORE: i32 = 490;
const MIN_PATH_SCORE: i32 = 1200;
const SUPPORT_VOTE: i8 = 24;
const MIN_SUPPORT: i32 = 16;
const EXTENSION_VOTE: i8 = 34;
const MIN_EXTENSION_SUPPORT: i32 = 11;

// Sums over the path, before any extra correction. Requiring both an IR
// dip and some lift from Normal ICE helps reject edges in the photograph.
const MAX_EDGE_CONTRAST: f32 = 0.95;
const MIN_NORMAL_LIFT: f32 = 0.64;
const MIN_IR_LOSS: f32 = 0.52;
const MIN_VISIBLE_DIP: f32 = 0.008;
const MIN_VISIBLE_SAMPLES: i32 = 10;

fn contrast(plane: &[u16], index: usize, offset: usize) -> f32 {
    let left = plane[index - offset] as f32;
    let right = plane[index + offset] as f32;
    (left + right - 2.0 * plane[index] as f32 - 0.3 * (left - right).abs()) / (left + right + 512.0)
}

// Sample a short line along the proposed tangent. A single opaque speck
// gets just one vote, regardless of how dark it is.
fn paths(along: usize, across: usize) -> Vec<[isize; PATH_LEN]> {
    (-SLOPE_STEPS..=SLOPE_STEPS)
        .map(|slope| {
            std::array::from_fn(|i| {
                let distance = i as isize - REACH as isize;
                let drift = (distance * slope) as f32 / SLOPE_STEPS as f32;
                distance * along as isize + drift.round() as isize * across as isize
            })
        })
        .collect()
}

fn best_path<'a>(
    paths: &'a [[isize; PATH_LEN]],
    votes: &[i8],
    centre: usize,
    across: usize,
) -> Option<(&'a [isize; PATH_LEN], i32)> {
    let mut best_score = 0;
    let mut path = &paths[0];
    for candidate in paths {
        let mut score = 0;
        for &offset in candidate.iter().step_by(2) {
            score += votes[centre.wrapping_add_signed(offset)] as i32;
        }
        if score > best_score {
            best_score = score;
            path = candidate;
        }
    }
    if best_score < MIN_COARSE_SCORE {
        return None;
    }
    let mut support = 0;
    let mut score = 0;
    for &offset in path {
        let vote = votes[centre.wrapping_add_signed(offset)];
        support += i32::from(vote > SUPPORT_VOTE);
        score += vote as i32;
    }
    if score < MIN_PATH_SCORE || support < MIN_SUPPORT {
        return None;
    }
    // A clump of dust can look like a ridge locally. Check that
    // it continues beyond the samples used to pick the slope.
    let mut extension_support = 0;
    for k in 1..=EXTENSION {
        for offset in [
            path[0] + path[REACH - k],
            path[PATH_LEN - 1] + path[REACH + k],
        ] {
            let pixel = centre.wrapping_add_signed(offset);
            if votes[pixel]
                .max(votes[pixel - across])
                .max(votes[pixel + across])
                > EXTENSION_VOTE
            {
                extension_support += 1;
            }
        }
    }
    if extension_support < MIN_EXTENSION_SUPPORT {
        return None;
    }
    Some((path, score))
}

fn needs_repair(
    path: &[isize; PATH_LEN],
    centre: usize,
    shoulder_offset: usize,
    raw: &Rgb,
    ir: &[u16],
    rgb: &Rgb,
) -> bool {
    // Reject scene edges. Require an initial correction from
    // Normal ICE plus a remaining dip in both green and blue.
    let mut lift = 0.0;
    let mut visible_samples = 0;
    let mut edge = 0.0;
    let mut ir_loss = 0.0;
    for &offset in path {
        let pixel = centre.wrapping_add_signed(offset);
        let green = &rgb[1];
        let left = green[pixel - shoulder_offset] as f32;
        let right = green[pixel + shoulder_offset] as f32;
        edge += (left - right).abs() / (left + right + 200.);
        lift += (green[pixel] as f32 - raw[1][pixel] as f32) / (green[pixel] as f32 + 256.);
        ir_loss += contrast(ir, pixel, shoulder_offset).min(0.12);
        visible_samples += i32::from(
            contrast(&rgb[2], pixel, shoulder_offset) > MIN_VISIBLE_DIP
                && contrast(&rgb[1], pixel, shoulder_offset) > MIN_VISIBLE_DIP,
        );
    }
    edge <= MAX_EDGE_CONTRAST
        && lift >= MIN_NORMAL_LIFT
        && ir_loss >= MIN_IR_LOSS
        && visible_samples >= MIN_VISIBLE_SAMPLES
}

pub fn apply(width: usize, height: usize, raw: &Rgb, ir: &[u16], rgb: &mut Rgb) {
    // Allow for eight extra samples at either end and one pixel of curvature.
    let pad = REACH + SHOULDER + EXTENSION + 1;
    if width <= 2 * pad || height <= 2 * pad {
        return;
    }
    // Reject weak infrared and red signals before scoring the line.
    const MIN_IR: u16 = 8000;
    const MIN_RED: u16 = 500;
    const MIN_VOTE: i8 = -40;
    const MAX_VOTE: i8 = 120;
    const IR_WEIGHT: f32 = 2.25;
    let mut votes = vec![0i8; width * height];
    let mut fixes = HashMap::<usize, ([f64; 3], f64)>::new();
    for (along, across) in [(1, width), (width, 1)] {
        let shoulder_offset = SHOULDER * across;
        let paths = paths(along, across);
        for y in SHOULDER..height - SHOULDER {
            for i in y * width + SHOULDER..(y + 1) * width - SHOULDER {
                // Vote in thousandths of local transmission. A scratch can
                // attenuate IR less than the green and blue exposures.
                let ir_dip = contrast(ir, i, shoulder_offset);
                let green_dip = contrast(&raw[1], i, shoulder_offset);
                let blue_dip = contrast(&raw[2], i, shoulder_offset);
                let dip = green_dip.min(blue_dip).min(IR_WEIGHT * ir_dip);
                votes[i] = if ir[i] < MIN_IR || raw[0][i] < MIN_RED {
                    MIN_VOTE
                } else {
                    (dip * 1000.0).clamp(MIN_VOTE as f32, MAX_VOTE as f32) as i8
                };
            }
        }
        for y in pad..height - pad {
            for i in y * width + pad..(y + 1) * width - pad {
                if votes[i] < MIN_CENTRE_VOTE
                    || votes[i] < votes[i - across]
                    || votes[i] < votes[i + across]
                {
                    continue;
                }
                let Some((path, score)) = best_path(&paths, &votes, i, across) else {
                    continue;
                };
                if !needs_repair(path, i, shoulder_offset, raw, ir, rgb) {
                    continue;
                }

                // Measure the remaining RGB dip along the line. We only
                // replace the low frequencies so local grain survives.
                // Estimate the loss over the inner 17 samples and apply it
                // to the middle nine. Neighbouring paths overlap there.
                const FIT_TRIM: usize = 4;
                const REPAIR_TRIM: usize = 8;
                const MIN_RESIDUAL: f32 = 0.012;
                const MAX_RESIDUAL: f32 = 0.18;
                for shift in -2..=2 {
                    let centre = i.wrapping_add_signed(shift * across as isize);
                    let mut delta = [0.0f32; 3];
                    for (c, plane) in rgb.iter().enumerate() {
                        let mut deficit = 0.0;
                        let mut level = 0.0;
                        for &offset in &path[FIT_TRIM..PATH_LEN - FIT_TRIM] {
                            let j = i.wrapping_add_signed(offset);
                            let left = plane[j - shoulder_offset] as f32;
                            let right = plane[j + shoulder_offset] as f32;
                            let mean = (left + right) * 0.5
                                + (right - left) * shift as f32 / (2 * SHOULDER) as f32;
                            deficit += mean - plane[centre.wrapping_add_signed(offset)] as f32;
                            level += mean;
                        }
                        delta[c] = deficit / (level + 4096.);
                    }
                    let residual = (delta[1] + delta[2]) * 0.5;
                    if residual > MAX_RESIDUAL
                        || residual <= MIN_RESIDUAL
                        || delta[1].min(delta[2]) < 0.0
                    {
                        continue;
                    }
                    // Confidence ramps to full strength over 500 votes
                    // and 1.6 percentage points of residual loss.
                    let path_confidence = ((score as f32 - 900.) / 500.).min(1.);
                    let loss_confidence = ((residual - MIN_RESIDUAL) / 0.016).min(1.);
                    let confidence = path_confidence * loss_confidence;
                    'sample: for &offset in &path[REPAIR_TRIM..PATH_LEN - REPAIR_TRIM] {
                        let j = centre.wrapping_add_signed(offset);
                        let mut value = [0u16; 3];
                        for (c, plane) in rgb.iter().enumerate() {
                            let sample = plane[j] as f32;
                            let gain = delta[c].clamp(0., MAX_RESIDUAL);
                            let target = sample / (1. - gain);
                            let corrected = (sample + confidence * (target - sample)).round();
                            if corrected >= f32::from(u16::MAX) {
                                continue 'sample;
                            }
                            value[c] = corrected as u16;
                        }
                        let weight = f64::from(score as f32 * confidence);
                        let (sum, total) = fixes.entry(j).or_default();
                        for c in 0..3 {
                            sum[c] += weight * f64::from(value[c]);
                        }
                        *total += weight;
                    }
                }
            }
        }
    }
    // Never use corrected pixels to estimate a neighbouring correction.
    for (i, (sum, total)) in fixes {
        for c in 0..3 {
            rgb[c][i] = (sum[c] / total).round() as u16;
        }
    }
}
