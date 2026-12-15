//! Running IR dust removal over a finished pass

use crate::{
    dust,
    error::Error,
    protocol::{decode::Samples, model::Model},
    scan::{
        analog_gain::{scale, scale_rgb},
        ls5000::{from_raster, to_raster},
        pass::{Pass, rgb_indices, rgb_mut},
        profile::Film,
    },
};
use tracing::*;

/// About how many pixels calibration wants to measure over
const PRESCAN_PIXELS: usize = 2_500_000;

/// The LS-5000's optical resolution divided by Nikon Scan's prescan divisor.
pub(crate) const LS5000_ICE_DPI: u32 = 4000 / 14;

/// Every `step`th pixel of a plane, which is all calibration needs
fn decimate(plane: &[u16], cols: usize, step: usize) -> Vec<u16> {
    let rows = plane.len() / cols;
    let mut out = Vec::with_capacity((rows / step) * (cols / step));
    for y in (0..rows - rows % step).step_by(step) {
        for x in (0..cols - cols % step).step_by(step) {
            out.push(plane[y * cols + x]);
        }
    }
    out
}

/// Coordinates used by Nikon Scan's host-side prescan resizer.
pub(crate) fn prescan_axis(source: usize, target: usize) -> Vec<usize> {
    let scale = source as f64 / target as f64;
    (0..target)
        .map(|index| {
            let index = index as f64;
            let coordinate = index * scale;
            let low = coordinate as usize;
            // Nikon truncates the x87 product of the stored double ratio. A
            // product just below an integer can round up in f64 before the cast.
            if coordinate == low as f64 && index.mul_add(scale, -coordinate) < 0.0 {
                low - 1
            } else {
                low
            }
        })
        .collect()
}

/// Match the IR reference to the exposure of the pixels being cleaned.
pub(crate) fn ls5000_calibration_from_scan(
    scan: &dust::Prescan,
    dpi: u32,
    film: Film,
    red_gain: f64,
    saved: Option<&dust::Calibration>,
) -> Option<dust::Calibration> {
    if dpi <= LS5000_ICE_DPI {
        return if red_gain == 1.0 {
            dust::calibrate_with_fallback(scan, film, dust::SampleDepth::Bits16, saved)
        } else {
            let red: Vec<_> = scan
                .red
                .iter()
                .map(|&sample| scale(sample, red_gain))
                .collect();
            dust::calibrate_with_fallback(
                &dust::Prescan { red: &red, ..*scan },
                film,
                dust::SampleDepth::Bits16,
                saved,
            )
        };
    }

    let len = scan.rows.checked_mul(scan.cols)?;
    if len == 0 || scan.red.len() != len || scan.ir.len() != len {
        return None;
    }
    let scaled = |size: usize| {
        size.checked_mul(LS5000_ICE_DPI as usize)
            .map(|size| (size / dpi as usize).max(1))
    };
    let (rows, cols) = (scaled(scan.rows)?, scaled(scan.cols)?);
    resize_ls5000_calibration(scan, (rows, cols), film, red_gain, saved)
}

fn resize_ls5000_calibration(
    scan: &dust::Prescan,
    (rows, cols): (usize, usize),
    film: Film,
    red_gain: f64,
    saved: Option<&dust::Calibration>,
) -> Option<dust::Calibration> {
    let xs = prescan_axis(scan.cols, cols);
    let ys = prescan_axis(scan.rows, rows);
    let (mut red, mut ir) = (
        Vec::with_capacity(rows * cols),
        Vec::with_capacity(rows * cols),
    );
    for y in ys {
        for &x in &xs {
            let index = y * scan.cols + x;
            red.push(scale(scan.red[index], red_gain));
            ir.push(scan.ir[index]);
        }
    }
    debug!(
        rows,
        cols, "estimating ICE calibration from the main scan at 285 dpi"
    );
    dust::calibrate_with_fallback(
        &dust::Prescan {
            red: &red,
            ir: &ir,
            rows,
            cols,
        },
        film,
        dust::SampleDepth::Bits16,
        saved,
    )
}

fn calibration_from_scan(scan: &dust::Prescan, film: Film) -> Option<dust::Calibration> {
    let step = ((scan.rows * scan.cols) / PRESCAN_PIXELS).isqrt().max(1);
    let red = decimate(scan.red, scan.cols, step);
    let ir = decimate(scan.ir, scan.cols, step);
    dust::calibrate(
        &dust::Prescan {
            red: &red,
            ir: &ir,
            rows: scan.rows / step,
            cols: scan.cols / step,
        },
        film,
    )
    .or_else(|| {
        // A frame with little clear film can have none left after decimation.
        warn!("no clear film in the decimated prescan, calibrating off the whole frame");
        dust::calibrate(scan, film)
    })
}

/// Clean full-range RGB and infrared from a saved LS-5000 scan in file row order.
/// Measure calibration on regularly spaced samples from the same scan.
pub fn clean_saved_ls5000(
    colors: [&mut [u16]; 3],
    ir: &[u16],
    (rows, cols): (usize, usize),
    film: Film,
    dpi: u32,
    quality: dust::Quality,
) -> Option<usize> {
    let pixels = rows.checked_mul(cols)?;
    if pixels == 0 || ir.len() != pixels || colors.iter().any(|plane| plane.len() != pixels) {
        return None;
    }
    let step = (pixels / PRESCAN_PIXELS).isqrt().max(1);
    let red = &*colors[0];
    let reduced_red = decimate(red, cols, step);
    let reduced_ir = decimate(ir, cols, step);
    let calibration = dust::calibrate_ls5000(
        &dust::Prescan {
            red: &reduced_red,
            ir: &reduced_ir,
            rows: rows / step,
            cols: cols / step,
        },
        film,
    )
    .or_else(|| {
        dust::calibrate_ls5000(
            &dust::Prescan {
                red,
                ir,
                rows,
                cols,
            },
            film,
        )
    })?;
    let options = dust::Options {
        model: dust::Model::Ls5000,
        quality,
        dpi,
    };
    Some(dust::clean(colors, ir, &calibration, rows, cols, &options))
}

/// Run dust removal in place, returning how many pixels it rebuilt.
/// Pass full-range RGBI samples. The layout describes the original acquisition.
pub fn clean_frame(
    samples: &mut Samples,
    pass: &Pass,
    model: Option<Model>,
    film: Film,
) -> Result<usize, Error> {
    clean_frame_at_quality(samples, pass, model, film, dust::Quality::Normal)
}

/// Run the requested ICE strength on full-range samples after the caller
/// has retained its uncorrected preview and raw histogram.
pub fn clean_frame_at_quality(
    samples: &mut Samples,
    pass: &Pass,
    model: Option<Model>,
    film: Film,
    quality: dust::Quality,
) -> Result<usize, Error> {
    clean_frame_with(
        &mut dust::Cleaner::default(),
        samples,
        pass,
        model,
        film,
        quality,
        [1.0; 3],
    )
}

pub(crate) fn clean_frame_with(
    cleaner: &mut dust::Cleaner,
    samples: &mut Samples,
    pass: &Pass,
    model: Option<Model>,
    film: Film,
    quality: dust::Quality,
    gains: [f64; 3],
) -> Result<usize, Error> {
    let indices = rgb_indices(&pass.layout, "clean")?;

    let dust_model = model.map(dust::Model::from).unwrap_or_else(|| {
        warn!("unrecognized scanner, cleaning with a default profile");
        dust::Model::Ls9000
    });
    let dust_model = match (model, pass.layout.bits_per_sample) {
        (Some(Model::Ls5000), 14) => dust::Model::Ls50,
        _ => dust_model,
    };
    let opts = dust::Options {
        model: dust_model,
        quality,
        dpi: pass.layout.dpi,
    };

    let Some(ir) = samples.ir.as_deref() else {
        return Err(Error::Unsupported {
            op: "clean",
            reason: "needs the infrared pass".into(),
        });
    };

    clean_planes(
        cleaner,
        rgb_mut(&mut samples.colors, indices),
        ir,
        (pass.rows, pass.cols),
        (model, film),
        &opts,
        gains,
    )
}

/// Both a completed pass and a reopened master hold full-scale samples in
/// image order. Use the same calibration and repair path for both.
pub(crate) fn clean_planes(
    cleaner: &mut dust::Cleaner,
    [r, g, b]: [&mut [u16]; 3],
    ir: &[u16],
    (rows, cols): (usize, usize),
    (model, film): (Option<Model>, Film),
    opts: &dust::Options,
    gains: [f64; 3],
) -> Result<usize, Error> {
    let scan = dust::Prescan {
        red: r,
        ir,
        rows,
        cols,
    };
    let cal = match model {
        Some(Model::Ls5000 | Model::Ls50) => {
            ls5000_calibration_from_scan(&scan, opts.dpi, film, gains[0], None)
        }
        _ => calibration_from_scan(&scan, film),
    }
    .ok_or_else(|| Error::Unsupported {
        op: "clean",
        reason: "no clear film in this frame to calibrate against".into(),
    })?;
    debug!(?cal, "ICE calibration");

    scale_rgb([&mut *r, &mut *g, &mut *b], gains);
    let color = [r, g, b];
    if matches!(model, Some(Model::Ls4000 | Model::Ls40)) {
        return Ok(dust::clean_legacy(color, ir, &cal, rows, cols, opts));
    }
    Ok(cleaner.clean(color, ir, &cal, rows, cols, opts))
}

pub(crate) enum Ls5000Calibration<'a> {
    Prescan(&'a dust::Calibration),
    Combined(Film),
    Resized {
        film: Film,
        rows: usize,
        cols: usize,
    },
}

/// Resolve the ICE calibration without changing the capture planes.
pub(crate) fn archive_calibration(
    samples: &Samples,
    pass: &Pass,
    source: Ls5000Calibration<'_>,
) -> Result<dust::Calibration, Error> {
    if let Ls5000Calibration::Prescan(calibration) = source {
        return Ok(calibration.clone());
    }
    let indices = rgb_indices(&pass.layout, "archive ICE")?;
    let (sensor, feed) = (pass.rows, pass.cols);
    let red = &samples.colors[indices[0]];
    let ir = samples.ir.as_deref().unwrap_or_default();
    if sensor == 0
        || feed == 0
        || sensor.checked_mul(feed) != Some(ir.len())
        || red.len() != ir.len()
    {
        return Err(Error::Unsupported {
            op: "archive ICE",
            reason: "needs complete LS-5000 RGBI planes".into(),
        });
    }
    let red = to_raster(red, sensor, feed);
    let ir = to_raster(ir, sensor, feed);
    let scan = dust::Prescan {
        red: &red,
        ir: &ir,
        rows: feed,
        cols: sensor,
    };
    match source {
        Ls5000Calibration::Combined(film) => {
            ls5000_calibration_from_scan(&scan, pass.layout.dpi, film, 1.0, None)
        }
        Ls5000Calibration::Resized { film, rows, cols } => {
            resize_ls5000_calibration(&scan, (rows, cols), film, 1.0, None)
        }
        Ls5000Calibration::Prescan(_) => unreachable!(),
    }
    .ok_or_else(|| Error::Unsupported {
        op: "archive ICE",
        reason: "the LS-5000 raster could not be calibrated".into(),
    })
}

/// Clean in the LS-5000's feed and sensor order.
pub(crate) fn clean_ls5000_raster(
    cleaner: &mut dust::Cleaner,
    samples: &mut Samples,
    pass: &Pass,
    calibration: Ls5000Calibration<'_>,
    quality: dust::Quality,
    gains: [f64; 3],
    capture_film: Option<Film>,
) -> Result<usize, Error> {
    let indices = rgb_indices(&pass.layout, "clean")?;
    let Some(ir) = samples.ir.as_deref() else {
        return Err(Error::Unsupported {
            op: "clean",
            reason: "needs the infrared pass".into(),
        });
    };

    let (sensor, feed) = (pass.rows, pass.cols);
    if sensor == 0
        || feed == 0
        || sensor.checked_mul(feed) != Some(ir.len())
        || indices
            .iter()
            .any(|&index| samples.colors.get(index).map(Vec::len) != Some(ir.len()))
    {
        return Err(Error::Unsupported {
            op: "clean",
            reason: "needs complete LS-5000 RGBI planes".into(),
        });
    }
    let ir = to_raster(ir, sensor, feed);
    for index in indices {
        let plane = &mut samples.colors[index];
        *plane = to_raster(plane, sensor, feed);
    }
    let measured = match calibration {
        Ls5000Calibration::Prescan(calibration) => Some(calibration.clone()),
        Ls5000Calibration::Resized { film, rows, cols } => resize_ls5000_calibration(
            &dust::Prescan {
                red: &samples.colors[indices[0]],
                ir: &ir,
                rows: feed,
                cols: sensor,
            },
            (rows, cols),
            film,
            gains[0],
            None,
        ),
        Ls5000Calibration::Combined(_) => None,
    };
    scale_rgb(rgb_mut(&mut samples.colors, indices), gains);
    let calibration = match calibration {
        Ls5000Calibration::Combined(film) => dust::calibrate_ls5000(
            &dust::Prescan {
                red: &samples.colors[indices[0]],
                ir: &ir,
                rows: feed,
                cols: sensor,
            },
            film,
        ),
        _ => measured,
    };
    let options = dust::Options {
        model: dust::Model::Ls5000,
        quality,
        dpi: pass.layout.dpi,
    };
    let cleaned = calibration.map(|calibration| {
        cleaner.clean_capture(
            rgb_mut(&mut samples.colors, indices),
            &ir,
            &calibration,
            (feed, sensor),
            capture_film,
            &options,
        )
    });
    drop(ir);
    for index in indices {
        let plane = &mut samples.colors[index];
        let mut host = vec![0; plane.len()];
        from_raster(plane, &mut host, sensor, feed);
        *plane = host;
    }
    cleaned.ok_or_else(|| Error::Unsupported {
        op: "clean",
        reason: "the LS-5000 raster could not be calibrated".into(),
    })
}

#[cfg(test)]
mod tests;
