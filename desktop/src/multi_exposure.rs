//! A second, longer RGB exposure for dense slides. Keep the first pass's
//! coordinate system, highlights, exposure lock, infrared and ICE calibration.
mod registration;
mod resample;

use anyhow::{Context, Result, ensure};
use nkscan::{
    protocol::{data::Rect, decode::Samples, window::Channel},
    scan::{
        autoexpose::Exposures,
        focus::Focus,
        frame::{self, Options, Processing, Scanned},
        hdri::{ExposurePreview, ExposureStep},
        meter::{MAX_EXPOSURE, Metering},
        pass::{PartialPass, Progress},
        window::Recipe,
    },
    session::Session,
};
use std::ops::ControlFlow;

const RGB: [Channel; 3] = [Channel::Red, Channel::Green, Channel::Blue];
// Peak 16-bit channel values at the long exposure. Fade back to the
// base before any channel clips to avoid changing the colour of highlights.
const FADE_START: f32 = 40_000.;
const FADE_END: f32 = 58_000.;

fn longer(base: &Exposures, limit: u32, step: ExposureStep) -> Result<Exposures> {
    let limit = limit.min(MAX_EXPOSURE);
    let mut extra = Exposures::default();
    for channel in RGB {
        let value = base
            .get(channel)
            .and_then(|v| v.checked_mul(step.factor()))
            .filter(|&v| v > 0 && v <= limit)
            .context(
                "The requested exposure exceeds the scanner limit. Turn off dual exposure for this frame.",
            )?;
        extra.set(channel, value);
    }
    Ok(extra)
}

fn check_pass(scan: &Scanned) -> Result<()> {
    let pass = &scan.pass;
    ensure!(
        pass.complete
            && pass.layout.sample_bits() == 16
            && pass.layout.dpi == 4000
            && pass.layout.readings() == 1
            && pass.layout.colors().map(Channel::from).eq(RGB),
        "Dual exposure requires two complete 4000 dpi, 16-bit RGB scans at 1×."
    );
    Ok(())
}

pub async fn second_pass(
    session: &mut Session,
    full: Rect,
    metering: Metering,
    base: &Scanned,
    step: ExposureStep,
    mut progress: impl FnMut(Progress, Option<PartialPass<'_>>) -> ControlFlow<()>,
) -> Result<Samples> {
    check_pass(base)?;
    let generation = session.medium_changes();
    let focus = base
        .focus_position
        .context("Cannot verify the focus for dual exposure.")?;
    let actual = Exposures::read(&session.windows().await?);
    ensure!(
        RGB.iter().all(|&c| actual.get(c) == base.exposures.get(c)),
        "The scanner changed the base exposure."
    );
    let caps = session.capabilities();
    let extra = longer(&actual, caps.set_window.exposure.last, step)?;
    // Both passes must use the same CCD rows and frame edges. Only the
    // first pass supplies infrared, even when dust removal is enabled.
    let recipe = Recipe {
        dpi: 4000,
        samples: 1,
        interleaving: base.pass.layout.interleaving,
        infrared: false,
    };
    recipe.supported(caps)?;
    ensure!(
        session.media_loaded().await? && session.medium_changes() == generation,
        "Film changed before the second pass."
    );
    let mut long = Samples::default();
    let scan = frame::scan_frame_streaming(
        session,
        &recipe,
        full,
        Options {
            exposures: Some(&extra),
            metering,
            focus: Focus::Hold,
            clean: false,
        },
        &mut long,
        Processing::default(),
        |_, p, partial| progress(p, partial),
    )
    .await?;
    check_pass(&scan)?;
    ensure!(
        scan.focus_position == Some(focus)
            && (base.pass.cols, base.pass.rows) == (scan.pass.cols, scan.pass.rows)
            && scan.pass.layout.readouts() == 3
            && scan.pass.layout.interleaving == base.pass.layout.interleaving
            && scan.pass.layout.packed_rows == base.pass.layout.packed_rows
            && scan.pass.layout.truncated_lines_frame == base.pass.layout.truncated_lines_frame,
        "Focus or frame geometry changed during dual exposure."
    );
    let windows = session.windows().await?;
    if base.pass.layout.packed_rows == 2 {
        crate::scanner::verify_two_line(&scan.pass, &windows, full, false)?;
    }
    let reported = Exposures::read(&windows);
    ensure!(
        session.medium_changes() == generation
            && extra.iter().all(|(c, v)| reported.get(c) == Some(v)),
        "The scanner did not confirm the second exposure."
    );
    Ok(long)
}

// Exclude the holder and film edges from both fits, in 4000 dpi pixels.
const X_MARGIN: usize = 16;
const Y_MARGIN: usize = 160;
const BLOCK_SIDE: usize = 8;

const SAMPLE_STRIDE: usize = 11;
const MIN_BASE_SIGNAL: f32 = 260.;
const MAX_PREDICTED_LONG: f32 = 47_000.;
const MIN_SAMPLES: usize = 1001;

/// Prefer the longest pass that can replace a useful area of the image.
/// Exclude the film border, black pixels and any channel in the blend range.
/// The registration and response checks still run on the actual second scan.
pub fn adaptive_step(
    samples: &Samples,
    width: usize,
    height: usize,
    base: &Exposures,
    limit: u32,
) -> Option<ExposureStep> {
    const MIN_SHARE_PERCENT: usize = 10;
    if samples.colors.len() != 3
        || width <= X_MARGIN * 2
        || height <= Y_MARGIN * 2
        || samples
            .colors
            .iter()
            .any(|c| Some(c.len()) != width.checked_mul(height))
    {
        return None;
    }
    let margin_x = (width / 20).max(X_MARGIN);
    let margin_y = (height / 20).max(Y_MARGIN);
    [ExposureStep::Two, ExposureStep::One]
        .into_iter()
        .find(|&step| {
            if longer(base, limit, step).is_err() {
                return false;
            }
            let factor = step.factor() as f32;
            let (mut total, mut usable) = (0usize, 0usize);
            let mut bins = [[0usize; BIN_COUNT]; 3];
            for y in (margin_y..height - margin_y).step_by(SAMPLE_STRIDE) {
                for x in (margin_x..width - margin_x).step_by(SAMPLE_STRIDE) {
                    let i = y * width + x;
                    total += 1;
                    let peak = peak_channel(&samples.colors, i) * factor;
                    if peak <= FADE_START && f32::from(samples.colors[1][i]) > MIN_BASE_SIGNAL {
                        usable += 1;
                    }
                    // A uniform patch cannot support the per-channel response fit.
                    for (bin, plane) in bins.iter_mut().zip(&samples.colors) {
                        let value = f32::from(plane[i]);
                        if value > MIN_LEVEL && value * factor < FADE_END {
                            bin[response_bin(value)] += 1;
                        }
                    }
                }
            }
            usable >= MIN_SAMPLES
                && usable * 100 >= total * MIN_SHARE_PERCENT
                && bins.iter().all(|bins| {
                    bins.iter().filter(|&&n| n >= MIN_BLOCKS).count() >= MIN_FITTED_BINS
                })
        })
}

// Search on green, avoiding the holder and pixels saturated in the long pass.
// Keep this whole-pixel match if a finer fit cannot be established.
fn register(
    base_green: &[u16],
    long_green: &[u16],
    width: usize,
    height: usize,
    factor: f32,
) -> Result<(isize, isize)> {
    // A minimum on the outer ring could mean the actual offset lies beyond it.
    const SEARCH_X: isize = 5;
    const SEARCH_Y: isize = 2;
    const MAX_MEAN_ERROR: f32 = 0.10;

    let mut points = Vec::new();
    for y in (Y_MARGIN..height - Y_MARGIN).step_by(SAMPLE_STRIDE) {
        for x in (X_MARGIN..width - X_MARGIN).step_by(SAMPLE_STRIDE) {
            let i = y * width + x;
            let base = base_green[i] as f32;
            if base > MIN_BASE_SIGNAL && base * factor < MAX_PREDICTED_LONG {
                points.push((i, base));
            }
        }
    }
    ensure!(
        points.len() >= MIN_SAMPLES,
        "Too few usable shadows to align the two passes. Scan this frame with dual exposure off."
    );
    let mut best = (f32::INFINITY, 0isize, 0isize);
    for dy in -SEARCH_Y..=SEARCH_Y {
        for dx in -SEARCH_X..=SEARCH_X {
            let offset = dy * width as isize + dx;
            let mut cost = 0.;
            for &(i, base) in &points {
                let long = long_green[i.wrapping_add_signed(offset)] as f32 / factor;
                // Limit the influence of near-black samples and isolated outliers.
                const NOISE_FLOOR: f32 = 400.;
                const ERROR_CAP: f32 = 0.22;
                cost += ((long - base).abs() / (base + NOISE_FLOOR)).min(ERROR_CAP);
            }
            if cost < best.0 {
                best = (cost, dx, dy);
            }
        }
    }
    let (error, dx, dy) = best;
    ensure!(
        dx.abs() < SEARCH_X && dy.abs() < SEARCH_Y && error < points.len() as f32 * MAX_MEAN_ERROR,
        "The two exposures did not line up reliably. Retry or turn off dual exposure."
    );
    Ok((dx, dy))
}

const FIRST_STOP: u32 = 6;
const MIN_LEVEL: f32 = (1 << FIRST_STOP) as f32;
const MIN_BLOCKS: usize = 40;
const MIN_FITTED_BINS: usize = 4;
const BIN_COUNT: usize = 19;

fn response_bin(level: f32) -> usize {
    ((level.log2() - FIRST_STOP as f32) * 2.).round() as usize
}

// Estimate the offset between the two scanner responses in half-stop bins.
// Only the fit uses block averages. Each output pixel uses its own sample.
fn response(
    base: &[u16],
    long: &[u16],
    width: usize,
    height: usize,
    offset: isize,
    factor: f32,
) -> Result<Vec<f32>> {
    const BLOCK_STRIDE: usize = 12;
    const BLOCK_PIXELS: f32 = (BLOCK_SIDE * BLOCK_SIDE) as f32;
    // The first bin is centred on 2^6 counts. Half-stop spacing covers
    // 64 to 32,768, the range of a 16-bit long pass divided by two.

    let mut bins: [Vec<(f32, f32)>; BIN_COUNT] = std::array::from_fn(|_| Vec::new());
    for y in (Y_MARGIN..height - Y_MARGIN).step_by(BLOCK_STRIDE) {
        for x in (X_MARGIN..width - X_MARGIN - BLOCK_SIDE).step_by(BLOCK_STRIDE) {
            let (mut base_sum, mut long_sum, mut peak) = (0u32, 0u32, 0u16);
            for row in y..y + BLOCK_SIDE {
                let start = row * width + x;
                for i in start..start + BLOCK_SIDE {
                    let sample = long[i.wrapping_add_signed(offset)];
                    long_sum += u32::from(sample);
                    base_sum += u32::from(base[i]);
                    peak = peak.max(sample);
                }
            }
            let level = long_sum as f32 / (BLOCK_PIXELS * factor);
            let delta = base_sum as f32 / BLOCK_PIXELS - level;
            // Reject clipped blocks and mismatches beyond 12% plus 80 counts.
            if (peak as f32) < FADE_END && level > MIN_LEVEL && delta.abs() < 0.12 * level + 80. {
                let bin = response_bin(level);
                bins[bin].push((level, delta));
            }
        }
    }
    let mut curve = vec![(0., 0.)];
    for mut bin in bins {
        if bin.len() < MIN_BLOCKS {
            continue;
        }
        let mid = bin.len() / 2;
        let (_, &mut (_, delta), _) = bin.select_nth_unstable_by(mid, |a, b| a.1.total_cmp(&b.1));
        let (_, &mut (level, _), _) = bin.select_nth_unstable_by(mid, |a, b| a.0.total_cmp(&b.0));
        curve.push((level, delta));
    }
    ensure!(
        curve.len() > MIN_FITTED_BINS, // The first entry anchors zero.
        "Too little overlap to match the exposures. Turn off dual exposure for this frame."
    );
    curve[0].1 = curve[1].1;
    curve.push((f32::from(u16::MAX) + 1., curve.last().unwrap().1));
    let mut upper = 1;
    Ok((0..=u16::MAX)
        .map(|sample| {
            let level = f32::from(sample) / factor;
            while level > curve[upper].0 {
                upper += 1
            }
            let (low_level, low_delta) = curve[upper - 1];
            let (high_level, high_delta) = curve[upper];
            level
                + low_delta
                + (high_delta - low_delta) * (level - low_level) / (high_level - low_level)
        })
        .collect())
}

fn peak_channel(rgb: &[Vec<u16>], pixel: usize) -> f32 {
    f32::from(rgb[0][pixel].max(rgb[1][pixel]).max(rgb[2][pixel]))
}

pub fn merge(
    base: &mut Samples,
    long: &Samples,
    width: usize,
    height: usize,
    step: ExposureStep,
) -> Result<ExposurePreview> {
    let factor = step.factor() as f32;
    const MIN_WIDTH: usize = 65;
    ensure!(
        width >= MIN_WIDTH
            && height > 2 * (Y_MARGIN + BLOCK_SIDE)
            && [base, long].iter().all(|s| s.colors.len() == 3
                && s.colors
                    .iter()
                    .all(|channel| Some(channel.len()) == width.checked_mul(height))),
        "The exposures have different image sizes."
    );
    let base_rgb = &mut base.colors;
    let long_rgb = &long.colors;
    let (dx, dy) = register(&base_rgb[1], &long_rgb[1], width, height, factor)?;
    let offset = dy * width as isize + dx;
    let refined = registration::refine(&base_rgb[1], &long_rgb[1], width, height, offset, factor)
        .map(|field| resample::align(long_rgb, width, height, (dx, dy), field));
    let long_rgb = refined
        .as_ref()
        .map(|planes| planes.as_slice())
        .unwrap_or(long_rgb);
    let curves = (0..3)
        .map(|channel| {
            response(
                &base_rgb[channel],
                &long_rgb[channel],
                width,
                height,
                offset,
                factor,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    // Zero also covers the unmodified margins and saturated highlights.
    // Each pixel stores the RGB difference, long-pass weight and long RGB.
    const WEIGHT: usize = 3;
    const LONG_RGB: usize = 4;
    let mut comparison = vec![[0; 7]; width * height];
    let gamma = crate::preview::display_gamma();
    // Keep the real long pass even where it clipped and was excluded.
    // Outside the registered overlap leave the long view black.
    for y in dy.min(0).unsigned_abs()..height - dy.max(0) as usize {
        for x in dx.min(0).unsigned_abs()..width - dx.max(0) as usize {
            let pixel = y * width + x;
            let aligned = pixel.wrapping_add_signed(offset);
            for channel in 0..3 {
                comparison[pixel][LONG_RGB + channel] =
                    gamma[usize::from(long_rgb[channel][aligned])];
            }
        }
    }
    // Use the brightest channel to choose one weight for all three.
    // Stay inside the overlap for every accepted translation.
    const BLEND_BORDER_X: usize = 6;
    const BLEND_BORDER_Y: usize = 2;
    for y in BLEND_BORDER_Y..height - BLEND_BORDER_Y {
        for x in BLEND_BORDER_X..width - BLEND_BORDER_X {
            let pixel = y * width + x;
            let aligned = pixel.wrapping_add_signed(offset);
            let peak = peak_channel(long_rgb, aligned).max(peak_channel(base_rgb, pixel) * factor);
            if peak >= FADE_END {
                continue;
            }
            let fade = ((FADE_END - peak) / (FADE_END - FADE_START)).min(1.);
            let weight = fade * fade * (3. - 2. * fade);
            comparison[pixel][WEIGHT] = if peak <= FADE_START {
                255
            } else {
                (weight * 255.).round().clamp(1., 254.) as u8
            };
            for channel in 0..3 {
                let before = gamma[usize::from(base_rgb[channel][pixel])];
                let original = f32::from(base_rgb[channel][pixel]);
                let alternative = curves[channel][usize::from(long_rgb[channel][aligned])];
                base_rgb[channel][pixel] =
                    (original + weight * (alternative - original) + 0.5) as u16;
                comparison[pixel][channel] =
                    before.wrapping_sub(gamma[usize::from(base_rgb[channel][pixel])]);
            }
        }
    }
    Ok(ExposurePreview {
        pixels: comparison,
        step,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_exposure_scales_only_rgb_and_checks_the_scanner_limit() {
        let mut base = Exposures::default();
        for (c, x) in RGB.into_iter().zip([80, 150, 100]) {
            base.set(c, x);
        }
        base.set(Channel::Infrared, 300);
        let extra = longer(&base, 600, ExposureStep::Two).unwrap();
        assert_eq!(RGB.map(|c| extra.get(c).unwrap()), [320, 600, 400]);
        assert_eq!(extra.get(Channel::Infrared), None);
        assert!(longer(&base, 599, ExposureStep::Two).is_err());
        base.set(Channel::Green, MAX_EXPOSURE / 4);
        assert!(longer(&base, u32::MAX, ExposureStep::Two).is_ok());
        base.set(Channel::Green, MAX_EXPOSURE / 4 + 1);
        assert!(longer(&base, u32::MAX, ExposureStep::Two).is_err());
        base.set(Channel::Green, u32::MAX);
        assert!(longer(&base, u32::MAX, ExposureStep::Two).is_err());
    }

    #[test]
    fn adaptive_uses_shadows_and_respects_the_weakest_channel_limit() {
        let (w, h) = (1024, 768);
        let mut times = Exposures::default();
        for channel in RGB {
            times.set(channel, 100);
        }
        times.set(Channel::Blue, 150);
        times.set(Channel::Infrared, 9999);
        let decide = |levels: &[u16], limit| {
            let plane = (0..w * h)
                .map(|i| {
                    // Dark borders must not cause a second pass on a bright slide.
                    if i % w < w / 20 || i % w >= w - w / 20 {
                        1000
                    } else {
                        levels[i % levels.len()]
                    }
                })
                .collect::<Vec<_>>();
            adaptive_step(
                &Samples {
                    colors: vec![plane; 3],
                    ir: None,
                },
                w,
                h,
                &times,
                limit,
            )
        };
        let dark = [600, 1800, 4300, 8900, 51000];
        assert_eq!(decide(&dark, 600), Some(ExposureStep::Two));
        assert_eq!(decide(&dark, 599), Some(ExposureStep::One));
        assert_eq!(decide(&dark, 299), None);
        assert_eq!(
            decide(&[8400, 12200, 17000, 24500, 41000], 600),
            Some(ExposureStep::One)
        );
        assert_eq!(decide(&[22000, 32000, 41000, 51000], 600), None);
        assert_eq!(decide(&[2000], 600), None);
    }

    #[test]
    fn one_stop_merge_covers_the_upper_bins_and_preserves_the_base_ir() {
        let (w, h) = (1024, 768);
        let plane = (0..w * h)
            .map(|i| {
                let value = [700, 1700, 5300, 12300, 18300, 27800, 44500][i % w / 150];
                value + ((i * 31 + i / w * 7) % 131) as u16
            })
            .collect::<Vec<_>>();
        let mut second: Vec<_> = plane.iter().map(|v| v.saturating_mul(2)).collect();
        second.rotate_right(1);
        let mut base = Samples {
            colors: vec![plane.clone(); 3],
            ir: Some(plane.clone()),
        };
        let long = Samples {
            colors: vec![second; 3],
            ir: None,
        };
        let comparison = merge(&mut base, &long, w, h, ExposureStep::One).unwrap();
        assert_eq!(comparison.step, ExposureStep::One);
        assert_eq!(comparison.pixels[w * 380 + 632][3], 255);
        assert_eq!(comparison.pixels[w * 380 + 964][3], 0);
        assert_eq!(base.ir.as_deref(), Some(plane.as_slice()));
        assert!(base.colors.iter().all(|c| c == &plane));
    }

    #[test]
    fn failed_alignment_keeps_the_base_rgb_and_infrared() {
        let n = 512 * 384;
        let mut base = Samples {
            colors: vec![vec![4321; n]; 3],
            ir: Some(vec![51900; n]),
        };
        let long = Samples {
            colors: vec![vec![17284; n]; 3],
            ir: None,
        };
        let original = base.colors.clone();
        assert!(merge(&mut base, &long, 512, 384, ExposureStep::Two).is_err());
        assert_eq!(base.colors, original);
        assert_eq!(base.ir, Some(vec![51900; n]));
    }

    #[test]
    fn merge_aligns_shadows_and_preserves_ir_and_saturated_colours() {
        let (w, h) = (1024, 768);
        let a: Vec<u16> = (0..w * h)
            .map(|i| {
                let level = 360 << ((i % w) / 180);
                level + ((i * 31 + i / w * 7) % 131) as u16
            })
            .collect();
        let mut b: Vec<u16> = a.iter().map(|v| v * 4).collect();
        b.rotate_right(2);
        let mut base = Samples {
            colors: vec![a.clone(); 3],
            ir: Some(a.clone()),
        };
        let mut long = Samples {
            colors: vec![b; 3],
            ir: None,
        };
        let i = w * 400 + 75;
        long.colors[0][i + 2] += 400;
        long.colors[0][i + 3] = u16::MAX;
        long.colors[1][i + 3] += 400;
        let comparison = merge(&mut base, &long, w, h, ExposureStep::Two).unwrap();
        assert_eq!(comparison.pixels[0][..4], [0; 4]);
        assert_eq!(comparison.pixels[i][3], 255);
        assert_eq!(comparison.pixels[i + 1][..4], [0; 4]);
        assert_eq!(comparison.pixels[i + 1][4], 255);
        assert_eq!(comparison.pixels[w - 1][4..], [0; 3]);
        assert!((1..255).contains(&comparison.pixels[w * 400 + 910][3]));
        let gamma = crate::preview::display_gamma();
        for (index, delta) in comparison.pixels.iter().enumerate() {
            assert_eq!(
                gamma[base.colors[0][index] as usize].wrapping_add(delta[0]),
                gamma[a[index] as usize]
            );
        }
        assert_eq!(base.colors[0][i], a[i] + 100);
        assert_eq!(base.colors[1][i + 1], a[i + 1]);
        assert_eq!(base.colors[0][i + 1], a[i + 1]);
        assert!(base.ir.unwrap() == a);
        long.colors[1].fill(0);
        assert!(
            merge(
                &mut Samples {
                    colors: vec![a; 3],
                    ir: None
                },
                &long,
                w,
                h,
                ExposureStep::Two,
            )
            .is_err()
        );
    }
}
