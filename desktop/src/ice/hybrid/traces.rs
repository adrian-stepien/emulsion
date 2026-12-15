//! Follow narrow IR valleys through the original scan. Repair only the part
//! of each trace still visible in the Normal result.
use super::Rgb;
use std::collections::{HashMap, HashSet};

const RADIUS: isize = 6;
const LENGTH: usize = 2 * RADIUS as usize + 1;
const SHOULDER: usize = 4;
const MARGIN: usize = RADIUS as usize + SHOULDER + 1;
const STEP: isize = 3;

// A new scratch needs stronger support than a continuation of an
// existing trace. Each score sums the fractional loss over 13 pixels.
#[derive(Clone, Copy)]
struct Thresholds {
    ir_score: f32,
    ir_samples: usize,
    green_score: f32,
    green_samples: usize,
}

const SEED: Thresholds = Thresholds {
    ir_score: 0.625,
    ir_samples: 9,
    green_score: 1.12,
    green_samples: 9,
};
const CONTINUATION: Thresholds = Thresholds {
    ir_score: 0.22,
    ir_samples: 5,
    green_score: 0.62,
    green_samples: 6,
};

#[derive(Clone, Copy)]
struct Trace {
    x: usize,
    y: usize,
    slope: isize,
}

struct Scan<'a> {
    width: usize,
    height: usize,
    along: usize,
    across: usize,
    ir: &'a [u16],
    raw: &'a Rgb,
    normal: &'a Rgb,
}

fn drift(slope: isize, step: isize) -> isize {
    let rise = slope * step;
    (rise + rise.signum() * (RADIUS / 2)) / RADIUS
}

impl Scan<'_> {
    fn index(&self, x: usize, y: usize) -> usize {
        x * self.along + y * self.across
    }

    fn strip(&self, trace: Trace) -> [usize; LENGTH] {
        std::array::from_fn(|k| {
            let dx = k as isize - RADIUS;
            self.index(
                trace.x.wrapping_add_signed(dx),
                trace.y.wrapping_add_signed(drift(trace.slope, dx)),
            )
        })
    }

    fn seed(&self, i: usize) -> bool {
        const MIN_SHOULDER_SUM: u32 = 26_000;
        let ir = |pixel: usize| u32::from(self.ir[pixel]);
        let offset = SHOULDER * self.across;
        let middle = ir(i) * 2
            + ir(i - self.along)
            + ir(i + self.along)
            + ir(i - self.across)
            + ir(i + self.across);
        let edges = ir(i - offset) + ir(i + offset);
        // Six weighted centre samples against two shoulders. This tests
        // for a dip greater than 1 - 287/300 without dividing per pixel.
        edges > MIN_SHOULDER_SUM && middle * 100 < 287 * edges
    }

    // Cap each contribution so one opaque speck cannot pass for a line.
    fn score(&self, trace: Trace, limits: Thresholds) -> f32 {
        const MIN_SHOULDER_IR: f32 = 12_000.;
        const MAX_SHOULDER_IMBALANCE: f32 = 0.12;
        const MIN_IR_DIP: f32 = 0.014;
        const MIN_GREEN_DIP: f32 = 0.04;
        const GREEN_WEIGHT: f32 = 0.55;

        let offset = SHOULDER * self.across;
        let strip = self.strip(trace);
        let mut ir_score = 0.0;
        let mut ir_samples = 0;
        for &i in &strip {
            let left = self.ir[i - offset] as f32;
            let right = self.ir[i + offset] as f32;
            if left.min(right) < MIN_SHOULDER_IR
                || (left - right).abs() > MAX_SHOULDER_IMBALANCE * (left + right)
            {
                return 0.0;
            }
            let dip = 1.0 - 2.0 * self.ir[i] as f32 / (left + right);
            ir_score += dip.clamp(-0.08, 0.15);
            ir_samples += usize::from(dip > MIN_IR_DIP);
        }
        if ir_score < limits.ir_score || ir_samples < limits.ir_samples {
            return 0.0;
        }
        let green = &self.raw[1];
        let mut green_score = 0.0;
        let mut green_samples = 0;
        for &i in &strip {
            let sides = green[i - offset] as f32 + green[i + offset] as f32;
            let dip = 1.0 - 2.0 * green[i] as f32 / sides.max(512.0);
            green_score += dip.clamp(-0.15, 0.25);
            green_samples += usize::from(dip > MIN_GREEN_DIP);
        }
        if green_score < limits.green_score || green_samples < limits.green_samples {
            return 0.0;
        }
        ir_score + green_score * GREEN_WEIGHT
    }

    fn next(&self, trace: Trace, step: isize, limits: Thresholds) -> Option<Trace> {
        let next_x = trace.x.wrapping_add_signed(step);
        if !(MARGIN..self.width - MARGIN).contains(&next_x) {
            return None;
        }
        let mut next = None;
        let mut best_score = 0.0;
        for shift in -1..=1 {
            let next_y = trace
                .y
                .wrapping_add_signed(drift(trace.slope, step) + shift);
            if !(MARGIN..self.height - MARGIN).contains(&next_y) {
                continue;
            }
            for slope in (trace.slope - 1).max(-RADIUS)..=(trace.slope + 1).min(RADIUS) {
                let candidate = Trace {
                    x: next_x,
                    y: next_y,
                    slope,
                };
                let score = self.score(candidate, limits);
                if score > best_score {
                    best_score = score;
                    next = Some(candidate);
                }
            }
        }
        next
    }

    fn follow(&self, fixes: &mut HashMap<usize, Fix>) {
        let mut seen = HashSet::new();
        let mut stack = Vec::new();
        for x in (MARGIN..self.width - MARGIN).step_by(STEP as usize) {
            for y in MARGIN..self.height - MARGIN {
                let i = self.index(x, y);
                if !self.seed(i) || seen.contains(&i) {
                    continue;
                }
                let mut best = 0.0;
                let mut trace = Trace { x, y, slope: 0 };
                for slope in -RADIUS..=RADIUS {
                    let score = self.score(Trace { x, y, slope }, SEED);
                    if score > best {
                        best = score;
                        trace.slope = slope;
                    }
                }
                // Three adjacent 13-pixel runs reject grain and small dust.
                if best == 0.0
                    || ![-(LENGTH as isize), LENGTH as isize]
                        .iter()
                        .all(|&distance| self.next(trace, distance, SEED).is_some())
                {
                    continue;
                }
                stack.push(trace);
                while let Some(trace) = stack.pop() {
                    if !seen.insert(self.index(trace.x, trace.y)) {
                        continue;
                    }
                    self.repair(trace, fixes);
                    for step in [-STEP, STEP] {
                        if let Some(candidate) = self.next(trace, step, CONTINUATION) {
                            stack.push(candidate);
                        }
                    }
                }
            }
        }
    }

    fn repair(&self, trace: Trace, fixes: &mut HashMap<usize, Fix>) {
        let strip = self.strip(trace);
        const MIN_RAW_DIP: f32 = 0.026;
        const MIN_RESIDUAL: f32 = 0.012;
        // Fit only well-exposed shoulders with little texture or contrast.
        const SHOULDER_RANGE: std::ops::RangeInclusive<f32> = 1200.0..=63_000.0;
        const MAX_EDGE: f32 = 0.13;
        const MAX_SPREAD: f32 = 0.067;
        const TRIM: usize = 3;
        let offset = self.across;
        let shoulder_offset = SHOULDER * offset;
        let strip_mean = |data: &[u16], shift: isize| {
            strip
                .iter()
                .map(|i| data[i.wrapping_add_signed(shift * offset as isize)] as f32)
                .sum::<f32>()
                / LENGTH as f32
        };
        // Check both shoulders. Leave high-contrast scene edges and
        // textured areas alone when there is no reliable local estimate.
        let mut left = [0.0; 3];
        let mut right = [0.0; 3];
        for c in 0..3 {
            let data = &self.normal[c];
            left[c] = strip_mean(data, -(SHOULDER as isize));
            right[c] = strip_mean(data, SHOULDER as isize);
            let mean = (left[c] + right[c]) * 0.5;
            if !SHOULDER_RANGE.contains(&mean) || (left[c] - right[c]).abs() > mean * MAX_EDGE {
                return;
            }
            let mut spread = 0.0;
            for &i in &strip {
                spread += (data[i - shoulder_offset] as f32 - left[c]).abs()
                    + (data[i + shoulder_offset] as f32 - right[c]).abs();
            }
            if spread > (2 * LENGTH) as f32 * MAX_SPREAD * mean {
                return;
            }
        }
        let raw_base = 0.5
            * (strip_mean(&self.raw[1], -(SHOULDER as isize))
                + strip_mean(&self.raw[1], SHOULDER as isize));
        for shift in -2..=2 {
            let raw_deficit = 1.0 - strip_mean(&self.raw[1], shift) / raw_base.max(1.0);
            if raw_deficit < MIN_RAW_DIP {
                continue;
            }
            let fraction = (shift + SHOULDER as isize) as f32 / (2 * SHOULDER) as f32;
            let mut delta = [0.0; 3];
            let mut residual = 0.0;
            for c in 0..3 {
                let mean = left[c] * (1.0 - fraction) + right[c] * fraction;
                delta[c] = mean - strip_mean(&self.normal[c], shift);
                residual += delta[c] / mean;
            }
            residual /= 3.0;
            if residual < MIN_RESIDUAL {
                continue;
            }
            // Require agreement from the original green channel, the
            // remaining loss along the strip and the individual pixel.
            let strip_weight = ((residual - MIN_RESIDUAL) / 0.018).min(1.0);
            let raw_weight = (raw_deficit / 0.06).min(1.0);
            for &i in &strip[TRIM..LENGTH - TRIM] {
                let pixel = i.wrapping_add_signed(shift * offset as isize);
                // Rounding a curved path to pixel centres can pull clean
                // edge pixels into a low row average.
                let pixel_loss = 1.0 - self.raw[1][pixel] as f32 / raw_base.max(1.0);
                if pixel_loss <= MIN_RESIDUAL {
                    continue;
                }
                let pixel_confidence = ((pixel_loss - MIN_RESIDUAL) / 0.034).min(1.0);
                let confidence = strip_weight * raw_weight * pixel_confidence;
                let mut value = [0.0; 3];
                for c in 0..3 {
                    let data = &self.normal[c];
                    let left_pixel = data[i - shoulder_offset] as f32;
                    let right_pixel = data[i + shoulder_offset] as f32;
                    let target = left_pixel * (1.0 - fraction) + right_pixel * fraction;
                    let current = data[pixel] as f32;
                    // Retain variation along the trace. Mix in local grain
                    // from the shoulders using identical weights in RGB.
                    let mean = left[c] * (1.0 - fraction) + right[c] * fraction;
                    let grain = target - mean;
                    const PIXEL_WEIGHT: f32 = 0.36;
                    const TRACE_WEIGHT: f32 = 0.64;
                    const GRAIN_WEIGHT: f32 = 0.84;
                    let correction = PIXEL_WEIGHT * (mean - current)
                        + TRACE_WEIGHT * delta[c]
                        + GRAIN_WEIGHT * grain;
                    let limit =
                        (current.max(left_pixel).max(right_pixel) + mean * 0.06).min(65534.0);
                    value[c] = (current + confidence * correction)
                        .clamp(current.min(left_pixel).min(right_pixel).min(limit), limit);
                }
                let fix = fixes.entry(pixel).or_default();
                for c in 0..3 {
                    fix.sum[c] += value[c];
                }
                fix.count += 1;
            }
        }
    }
}

#[derive(Default)]
struct Fix {
    sum: [f32; 3],
    count: u32,
}

pub fn apply(
    width: usize,
    height: usize,
    raw: &[Vec<u16>; 3],
    ir: &[u16],
    rgb: &mut [Vec<u16>; 3],
) {
    if width <= MARGIN * 2 || height <= MARGIN * 2 {
        return;
    }
    let mut fixes = HashMap::new();
    for (along_len, across_len, along, across) in
        [(width, height, 1, width), (height, width, width, 1)]
    {
        Scan {
            width: along_len,
            height: across_len,
            along,
            across,
            ir,
            raw,
            normal: rgb,
        }
        .follow(&mut fixes);
    }
    for (i, fix) in fixes {
        for c in 0..3 {
            rgb[c][i] = (fix.sum[c] / fix.count as f32).round().clamp(1.0, 65534.0) as u16;
        }
    }
}
