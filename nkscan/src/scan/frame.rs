//! Scanning one frame: focus, meter, take the pass, and optionally clean it

use crate::{
    dust::Quality,
    error::Error,
    protocol::{
        caps::set_window::ColorInterleaving,
        data::Rect,
        decode::{Image, Samples},
        model::Model,
        window::deepest_depth,
    },
    scan::{
        analog_gain::{AnalogGain, scale_rgb},
        autoexpose::Exposures,
        clean::{
            LS5000_ICE_DPI, Ls5000Calibration, archive_calibration, clean_frame_with,
            clean_ls5000_raster,
        },
        focus::{Focus, Focused},
        framing,
        ls5000::{self, FramePreview, IceScanSettings, NegativeInversion, SlidePreview},
        meter::Metering,
        pass::{PartialPass, Pass, Progress, rgb_indices, rgb_mut},
        profile::Film,
        window::Recipe,
    },
    session::Session,
};
use std::{ops::ControlFlow, time::Duration};
use tracing::*;

/// Long enough for a full-resolution pass over the largest frame
const SCAN_TIMEOUT: Duration = Duration::from_secs(1800);

/// Which pass `scan_frame_with`'s progress belongs to
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Prescan for metering or calibration, counting from one
    Meter(usize),
    /// The scan pass itself
    Scan,
}

/// What to do beyond taking the pass
#[derive(Debug, Clone, Copy, Default)]
pub struct Options<'a> {
    /// Reuse an exposure already decided; `None` meters this frame fresh
    pub exposures: Option<&'a Exposures>,
    /// How to meter the frame; used only if `exposures` is `None`
    pub metering: Metering,
    /// Run dust removal over the result in place
    pub clean: bool,
    /// How to focus before the pass
    pub focus: Focus,
}

/// Image-processing settings for a scan.
#[derive(Default)]
pub struct Processing<'a> {
    /// Digital ICE quality when dust removal is enabled in `Options`.
    pub ice_quality: Quality,
    /// Nikon's LS-5000 Analog Gain controls for RGB scans.
    pub analog_gain: AnalogGain,
    /// Reuse an existing LS-5000 frame preview.
    pub preview: Option<&'a FramePreview>,
    /// Apply Nikon's colour-negative tables after ICE on a 16-bit LS-5000.
    /// Locked exposures use the frame or strip fit, or the built-in curve.
    pub render_negative: bool,
}

/// What one frame's scan produced
pub struct Scanned {
    /// The pass over the rectangle that was asked for, which is that rectangle
    /// at both ends
    pub pass: Pass,
    /// What the frame was exposed at
    pub exposures: Exposures,
    /// Pixels dust removal rebuilt, where asked for
    pub cleaned: Option<usize>,
    /// The focus result
    pub focused: Focused,
    /// The lens position during the pass. `None` if the unit does not report it
    pub focus_position: Option<u16>,
}

/// Settings for a fresh LS-5000 preview taken at the requested raster size.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreviewOptions {
    pub metering: Metering,
    pub focus: Focus,
    pub ice: Option<Quality>,
    pub analog_gain: AnalogGain,
}

/// Focus, meter, and take the pass over `frame`
pub async fn scan_frame(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
) -> Result<Scanned, Error> {
    scan_frame_with(session, recipe, frame, options, samples, |_, _| {
        ControlFlow::Continue(())
    })
    .await
}

/// The same as [`scan_frame`], with `on` told which [`Phase`] is running and able to cancel it by returning `Break`
pub async fn scan_frame_with(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    on: impl FnMut(Phase, Progress) -> ControlFlow<()>,
) -> Result<Scanned, Error> {
    scan_frame_with_processing(
        session,
        recipe,
        frame,
        options,
        samples,
        Processing::default(),
        on,
    )
    .await
}

/// Scan a slide using the exposures and ICE calibration from an LS-5000
/// preview. Supply the same frame or a crop inside the previewed frame.
pub async fn scan_frame_with_ls5000_preview(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    preview: &SlidePreview,
    on: impl FnMut(Phase, Progress) -> ControlFlow<()>,
) -> Result<Scanned, Error> {
    scan_frame_with_processing(
        session,
        recipe,
        frame,
        options,
        samples,
        Processing {
            preview: Some(preview),
            ..Processing::default()
        },
        on,
    )
    .await
}

/// Scan a frame with explicit image-processing settings and progress reporting.
pub async fn scan_frame_with_processing(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    processing: Processing<'_>,
    mut on: impl FnMut(Phase, Progress) -> ControlFlow<()>,
) -> Result<Scanned, Error> {
    scan_frame_streaming(
        session,
        recipe,
        frame,
        options,
        samples,
        processing,
        |phase, progress, _| on(phase, progress),
    )
    .await
}

/// Scan a frame and expose decoded samples as they arrive during the final pass.
/// Metering updates carry no image. Image borrows are valid for one callback.
pub async fn scan_frame_streaming(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    processing: Processing<'_>,
    on: impl FnMut(Phase, Progress, Option<PartialPass<'_>>) -> ControlFlow<()>,
) -> Result<Scanned, Error> {
    scan_frame_inner(
        session,
        recipe,
        frame,
        options,
        samples,
        ScanProcessing::Apply(processing),
        on,
    )
    .await
    .map(|(scan, _)| scan)
}

/// Capture untouched 16-bit RGB and infrared with the LS-5000's ICE calibration.
pub async fn capture_ls5000_master(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    preview: Option<&FramePreview>,
    mut on: impl FnMut(Phase, Progress) -> ControlFlow<()>,
) -> Result<(Scanned, crate::dust::Calibration), Error> {
    capture_ls5000_master_streaming(
        session,
        recipe,
        frame,
        options,
        samples,
        preview,
        |phase, progress, _| on(phase, progress),
    )
    .await
}

/// Capture a master and expose decoded samples during the final pass.
/// Metering updates carry no image. Image borrows are valid for one callback.
pub async fn capture_ls5000_master_streaming(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    mut options: Options<'_>,
    samples: &mut Samples,
    preview: Option<&FramePreview>,
    on: impl FnMut(Phase, Progress, Option<PartialPass<'_>>) -> ControlFlow<()>,
) -> Result<(Scanned, crate::dust::Calibration), Error> {
    if session.capabilities().identity.model() != Some(Model::Ls5000)
        || !recipe.infrared
        || deepest_depth(session.capabilities().set_window.depth) != Some(16)
    {
        return Err(Error::Unsupported {
            op: "capture master",
            reason: "requires a 16-bit RGB and infrared scan from an LS-5000".into(),
        });
    }
    options.clean = true;
    let (scan, calibration) = scan_frame_inner(
        session,
        recipe,
        frame,
        options,
        samples,
        ScanProcessing::Archive(preview),
        on,
    )
    .await?;
    let calibration = calibration.expect("archive capture resolves ICE calibration");
    Ok((scan, calibration))
}

enum ScanProcessing<'a> {
    Apply(Processing<'a>),
    Archive(Option<&'a FramePreview>),
}

async fn scan_frame_inner(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    options: Options<'_>,
    samples: &mut Samples,
    processing: ScanProcessing<'_>,
    mut on: impl FnMut(Phase, Progress, Option<PartialPass<'_>>) -> ControlFlow<()>,
) -> Result<(Scanned, Option<crate::dust::Calibration>), Error> {
    let (processing, archive) = match processing {
        ScanProcessing::Apply(processing) => (processing, false),
        ScanProcessing::Archive(preview) => (
            Processing {
                preview,
                ..Processing::default()
            },
            true,
        ),
    };
    let Processing {
        preview,
        ice_quality,
        analog_gain,
        render_negative,
    } = processing;
    let model = session.capabilities().identity.model();
    let optical_dpi = session.capabilities().address.x_axis.optical_dpi;
    let film = options.metering.film;
    if render_negative
        && (model != Some(Model::Ls5000)
            || film != Film::Negative
            || deepest_depth(session.capabilities().set_window.depth) != Some(16)
            || options.exposures.is_none()
                && (options.metering.percentile != 1.0 || options.metering.lock_white_balance))
    {
        return Err(Error::Unsupported {
            op: "negative conversion",
            reason: "requires standard colour-negative metering on a 16-bit LS-5000".into(),
        });
    }
    let has_gain = !analog_gain.is_neutral();
    if has_gain
        && (model != Some(Model::Ls5000)
            || film == Film::MonochromeNegative
            || !matches!(
                deepest_depth(session.capabilities().set_window.depth),
                Some(14 | 16)
            ))
    {
        return Err(Error::Unsupported {
            op: "Analog Gain",
            reason: "requires an LS-5000 RGB scan at 14 or 16 bits".into(),
        });
    }
    let gains = analog_gain.multipliers(film);
    if let Some(preview) = preview
        && (model != Some(Model::Ls5000) || !preview.covers(frame, film))
    {
        return Err(Error::Unsupported {
            op: "LS-5000 preview",
            reason: "the preview must cover this scan and use the same film type".into(),
        });
    }
    let generation = session.medium_changes();
    // A locked negative calibration must use the locked scanner windows.
    let preview = preview.filter(|_| !render_negative || options.exposures.is_none());
    let ice_frame = options
        .clean
        .then(|| ls5000::ice_frame(session, recipe, frame, &options.metering))
        .flatten();
    if model == Some(Model::Ls5000)
        && options.exposures.is_none()
        && preview.is_none()
        && let Some(full) =
            ice_frame.or_else(|| ls5000::containing_frame(session, frame, &options.metering))
    {
        session.ice_calibrations.forget(full);
    }
    let ice_settings = |exposures| IceScanSettings::new(film, exposures, recipe.samples, gains);
    let cached = if let (Some(full), Some(exposures)) =
        (ice_frame.filter(|_| preview.is_none()), options.exposures)
    {
        if let Some(settings) = ice_settings(exposures) {
            session.ice_calibrations.reuse(full, &settings)
        } else {
            session.ice_calibrations.forget(full);
            None
        }
    } else {
        None
    };
    let from_cache = cached.is_some();
    let prescan_frame = if from_cache {
        None
    } else if preview.is_none() && render_negative && options.exposures.is_none() {
        Some(ls5000::containing_frame(session, frame, &options.metering).unwrap_or(frame))
    } else if options.clean && preview.is_none() {
        ls5000::separate_prescan(session, recipe, frame, &options.metering, options.exposures)
    } else {
        None
    };
    let (focused, acquired, locked_calibration) = if let Some(full_frame) = prescan_frame {
        let focused = focus_frame(session, frame, options.focus).await?;
        let (acquired, calibration) = at_frame(session, full_frame, async |session| {
            if let Some(locked) = options.exposures {
                let calibration = ls5000::locked_calibration_with(
                    session,
                    full_frame,
                    film,
                    locked,
                    recipe.samples,
                    gains[0],
                    |p| on(Phase::Meter(1), p, None),
                )
                .await?;
                Ok((None, Some(calibration)))
            } else {
                let acquired =
                    ls5000::metered_preview_with(session, full_frame, options.metering, |n, p| {
                        on(Phase::Meter(n), p, None)
                    })
                    .await?;
                Ok((Some(acquired), None))
            }
        })
        .await?;
        (Some(focused), acquired, calibration)
    } else {
        (None, None, None)
    };
    let preview = preview.or(acquired.as_ref());
    let paired_locked = locked_calibration.is_some() || from_cache;
    let calibration = if options.clean
        && let Some(preview) = preview
    {
        Some(
            preview
                .ice_calibration_with_gain(gains[0])
                .ok_or_else(|| Error::Unsupported {
                    op: "clean",
                    reason: "the LS-5000 prescan could not be calibrated".into(),
                })?,
        )
    } else {
        locked_calibration.or(cached)
    };
    let resize_for_ice = calibration.is_none()
        && ice_frame == Some(frame)
        && recipe.samples == 1
        && ls5000::fits_preview(optical_dpi, recipe.dpi, frame);
    let fitted = preview
        .filter(|_| options.exposures.is_none())
        .and_then(FramePreview::negative_inversion);
    if render_negative && options.exposures.is_none() && fitted.is_none() {
        return Err(Error::Unsupported {
            op: "negative conversion",
            reason: "the prescan did not produce colour-negative tables".into(),
        });
    }
    let (pass, extent, exposures, focused, focus_position) =
        at_frame(session, frame, async |session| {
            let (focused, focus_position) = if let Some(focused) = focused {
                focused
            } else {
                focus_on(session, frame, options.focus).await?
            };

            let exposures = match (options.exposures, preview) {
                (Some(locked), _) => locked.clone(),
                (None, Some(preview)) => preview.scan_exposures(session, recipe.infrared).await?,
                (None, None) => {
                    session
                        .autoexpose_frame_with(frame, recipe, &options.metering, |pass, p| {
                            on(Phase::Meter(pass), p, None)
                        })
                        .await?
                }
            };

            let mut windows = recipe.windows(session.capabilities(), frame)?;
            let extent = windows[0].size;
            if render_negative
                || paired_locked
                || resize_for_ice
                || preview.is_some() && film.is_negative()
            {
                ls5000::set_film_polarity(&mut windows, film);
            }
            exposures.apply(&mut windows);

            let display_fit = fitted.clone().or_else(|| {
                if film != Film::Negative || generation != session.medium_changes() {
                    return None;
                }
                let key = preview
                    .map(FramePreview::frame)
                    .or_else(|| ls5000::containing_frame(session, frame, &options.metering))
                    .unwrap_or(frame);
                session.negative_fits.get(key, &exposures).cloned()
            });
            let pass = session
                .scan_pass_streaming(&windows, SCAN_TIMEOUT, samples, |p, image| {
                    on(
                        Phase::Scan,
                        p,
                        Some(PartialPass {
                            inversion: display_fit.as_ref(),
                            ..image
                        }),
                    )
                })
                .await?;
            Ok((pass, extent, exposures, focused, focus_position))
        })
        .await?;

    if has_gain && pass.layout.sample_bits() == 14 {
        // The LS-5000 Windows module's 0x600C stage repeats the top two
        // bits when filling a 16-bit buffer from a right-aligned 14-bit pass.
        for plane in samples.colors.iter_mut().chain(samples.ir.as_mut()) {
            for value in plane {
                *value = (*value << 2) | (*value >> 12);
            }
        }
    } else {
        samples.to_full_scale(pass.layout.sample_bits());
    }

    if from_cache && generation != session.medium_changes() {
        return Err(Error::Unsupported {
            op: "ICE calibration",
            reason: "the film changed during the scan".into(),
        });
    }
    let mut archived_calibration = None;
    let cleaned = if options.clean {
        let scanner_calibration = if model != Some(Model::Ls5000)
            || !pass.complete
            || pass.layout.bits_per_sample != 16
        {
            None
        } else if let Some(calibration) = calibration.as_ref() {
            Some(Ls5000Calibration::Prescan(calibration))
        } else if pass.layout.dpi <= LS5000_ICE_DPI {
            Some(Ls5000Calibration::Combined(film))
        } else if resize_for_ice {
            let reduced = |size| {
                (u64::from(size) * u64::from(LS5000_ICE_DPI) / u64::from(optical_dpi)).max(1)
                    as usize
            };
            Some(Ls5000Calibration::Resized {
                film,
                rows: reduced(extent.1),
                cols: reduced(extent.0),
            })
        } else {
            None
        };
        if archive {
            if !pass.complete || generation != session.medium_changes() {
                return Err(Error::Unsupported {
                    op: "capture master",
                    reason: "the frame was incomplete or the film changed during capture".into(),
                });
            }
            archived_calibration = Some(archive_calibration(
                samples,
                &pass,
                scanner_calibration.unwrap_or(Ls5000Calibration::Combined(film)),
            )?);
            None
        } else {
            Some(if let Some(calibration) = scanner_calibration {
                clean_ls5000_raster(
                    &mut session.cleaner,
                    samples,
                    &pass,
                    calibration,
                    ice_quality,
                    gains,
                    None,
                )?
            } else {
                clean_frame_with(
                    &mut session.cleaner,
                    samples,
                    &pass,
                    model,
                    film,
                    ice_quality,
                    gains,
                )?
            })
        }
    } else {
        if has_gain {
            let indices = rgb_indices(&pass.layout, "Analog Gain")?;
            scale_rgb(rgb_mut(&mut samples.colors, indices), gains);
        }
        None
    };
    if !from_cache
        && generation == session.medium_changes()
        && (cleaned.is_some() || archived_calibration.is_some())
        && (options.exposures.is_none() || preview.is_none())
        && let Some(full) = ice_frame.or(prescan_frame)
        && let Some(calibration) = calibration
        && let Some(settings) = ice_settings(&exposures)
    {
        session.ice_calibrations.save(full, settings, calibration);
    }
    if fitted.is_some() || render_negative {
        let same_film = generation == session.medium_changes();
        let frame_key = preview
            .map(FramePreview::frame)
            .or_else(|| ls5000::containing_frame(session, frame, &options.metering))
            .unwrap_or(frame);
        if pass.complete
            && same_film
            && let Some(fitted) = &fitted
        {
            session
                .negative_fits
                .save(frame_key, &exposures, fitted.clone());
        }
        if render_negative {
            if !same_film {
                return Err(Error::Unsupported {
                    op: "negative conversion",
                    reason: "the film changed during the scan".into(),
                });
            }
            let inversion = fitted
                .as_ref()
                .or_else(|| session.negative_fits.get(frame_key, &exposures))
                .unwrap_or_else(|| NegativeInversion::scanner_default());
            let indices = rgb_indices(&pass.layout, "negative conversion")?;
            inversion.apply(rgb_mut(&mut samples.colors, indices));
        }
    }

    Ok((
        Scanned {
            pass,
            exposures,
            cleaned,
            focused,
            focus_position,
        },
        archived_calibration,
    ))
}

/// Meter `frame` without taking its pass
///
/// The exposures are the ones [`scan_frame_with`] meters for itself, so handing
/// them to a later scan through [`Options::exposures`] exposes that frame the
/// way this one would have been. `on` is told which metering pass is running,
/// counting from one, and can cancel it by returning `Break`
pub async fn meter_frame_with(
    session: &mut Session,
    recipe: &Recipe,
    frame: Rect,
    metering: &Metering,
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<Exposures, Error> {
    at_frame(session, frame, async |session| {
        session
            .autoexpose_frame_with(frame, recipe, metering, on)
            .await
    })
    .await
}

/// Meter a full 16-bit RGBI frame and process the accepted capture as the preview.
/// For colour negatives, the returned RGB uses Nikon's fitted inversion.
/// The returned scan records the effective capture exposures. The frame meter
/// keeps the separately fitted exposure terms for later captures.
pub async fn preview_ls5000_with(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    mut on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    preview_ls5000_inner::<true>(
        session,
        recipe,
        full_frame,
        options,
        samples,
        |_, _| {},
        |pass, progress, _| on(pass, progress),
    )
    .await
}

/// Meter and preview an LS-5000 frame while keeping its original film polarity.
pub async fn preview_ls5000_uninverted_with(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    preview_ls5000_uninverted_comparison_with(
        session,
        recipe,
        full_frame,
        options,
        samples,
        |_| {},
        on,
    )
    .await
}

/// Preview a frame with ICE, observing the accepted image just before cleanup.
/// Both views use the same capture and retain the film's polarity.
pub async fn preview_ls5000_uninverted_comparison_with(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    before_ice: impl FnOnce(&Image<'_>),
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    preview_ls5000_uninverted_comparison_with_fit(
        session,
        recipe,
        full_frame,
        options,
        samples,
        |image, _| before_ice(image),
        on,
    )
    .await
}

/// Preview a frame while giving the caller the original raster and its
/// metering results together, so both sides of the ICE comparison can use
/// the inversion fitted to this capture.
pub async fn preview_ls5000_uninverted_comparison_with_fit(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    before_ice: impl FnOnce(&Image<'_>, &FramePreview),
    mut on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    preview_ls5000_uninverted_streaming(
        session,
        recipe,
        full_frame,
        options,
        samples,
        before_ice,
        |pass, progress, _| on(pass, progress),
    )
    .await
}

/// Report decoded columns during each metering pass. A new pass starts
/// at column zero. Only the accepted pass supplies the final ICE comparison.
pub async fn preview_ls5000_uninverted_streaming(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    before_ice: impl FnOnce(&Image<'_>, &FramePreview),
    on: impl FnMut(usize, Progress, PartialPass<'_>) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    preview_ls5000_inner::<false>(
        session, recipe, full_frame, options, samples, before_ice, on,
    )
    .await
}

async fn preview_ls5000_inner<const INVERT: bool>(
    session: &mut Session,
    recipe: &Recipe,
    full_frame: Rect,
    options: PreviewOptions,
    samples: &mut Samples,
    before_ice: impl FnOnce(&Image<'_>, &FramePreview),
    on: impl FnMut(usize, Progress, PartialPass<'_>) -> ControlFlow<()>,
) -> Result<(Scanned, FramePreview), Error> {
    let caps = session.capabilities();
    let film = options.metering.film;
    if !ls5000::supports_metered_preview(caps, film)
        || !recipe.infrared
        || recipe.samples != 1
        || recipe.interleaving != ColorInterleaving::LINE_WITHOUT_DISTANCE
        || !ls5000::fits_preview(caps.address.x_axis.optical_dpi, recipe.dpi, full_frame)
    {
        return Err(Error::Unsupported {
            op: "LS-5000 preview",
            reason: "needs a full-frame 16-bit RGBI preview with one reading per line".into(),
        });
    }
    let generation = session.medium_changes();
    session.ice_calibrations.forget(full_frame);
    let (capture, focused, focus_position) = at_frame(session, full_frame, async |session| {
        let (focused, position) = focus_on(session, full_frame, options.focus).await?;
        let capture = ls5000::metered_capture_with(
            session,
            full_frame,
            recipe,
            options.metering,
            samples,
            on,
        )
        .await?;
        Ok((capture, focused, position))
    })
    .await?;
    if generation != session.medium_changes() {
        return Err(Error::Unsupported {
            op: "LS-5000 preview",
            reason: "the film changed during the preview".into(),
        });
    }
    let ls5000::MeteredCapture {
        preview,
        pass,
        effective,
    } = capture;
    let indices = rgb_indices(&pass.layout, "LS-5000 preview")?;
    let gains = options.analog_gain.multipliers(film);
    let cleaned = if let Some(quality) = options.ice {
        before_ice(&pass.image(samples)?, &preview);
        let calibration;
        let input = if pass.layout.dpi <= LS5000_ICE_DPI {
            Ls5000Calibration::Combined(film)
        } else {
            calibration =
                preview
                    .ice_calibration_with_gain(gains[0])
                    .ok_or_else(|| Error::Unsupported {
                        op: "clean",
                        reason: "the LS-5000 preview could not be calibrated".into(),
                    })?;
            Ls5000Calibration::Prescan(&calibration)
        };
        Some(clean_ls5000_raster(
            &mut session.cleaner,
            samples,
            &pass,
            input,
            quality,
            gains,
            (!INVERT).then_some(film),
        )?)
    } else {
        scale_rgb(rgb_mut(&mut samples.colors, indices), gains);
        None
    };
    if INVERT && let Some(inversion) = preview.negative_inversion() {
        inversion.apply(rgb_mut(&mut samples.colors, indices));
    }

    Ok((
        Scanned {
            pass,
            exposures: effective,
            cleaned,
            focused,
            focus_position,
        },
        preview,
    ))
}

/// Capture the LS-5000's low-resolution RGBI prescan over a full slide frame.
pub async fn preview_ls5000_slide_with(
    session: &mut Session,
    full_frame: Rect,
    film: Film,
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<SlidePreview, Error> {
    at_frame(session, full_frame, async |session| {
        ls5000::slide_preview_with(session, full_frame, film, on).await
    })
    .await
}

/// Meter a full LS-5000 colour-negative frame. The result can be reused for
/// acquisition and ICE and can build Nikon's inversion tables independently.
pub async fn preview_ls5000_negative_with(
    session: &mut Session,
    full_frame: Rect,
    base_density: Option<[f64; 3]>,
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<FramePreview, Error> {
    let metering = Metering {
        base_density,
        ..Metering::new(Film::Negative)
    };
    let generation = session.medium_changes();
    let preview = at_frame(session, full_frame, async |session| {
        ls5000::metered_preview_with(session, full_frame, metering, on).await
    })
    .await?;
    if generation == session.medium_changes()
        && let Some(inversion) = preview.negative_inversion()
    {
        session
            .negative_fits
            .save(full_frame, &preview.exposures, inversion);
    }
    Ok(preview)
}

/// Focus on `frame` without metering or scanning it
///
/// Returns the focus result and the lens position. The position is `None` if
/// the unit does not report it. To scan at this focus, give the scan
/// [`Focus::Hold`]
pub async fn focus_frame(
    session: &mut Session,
    frame: Rect,
    focus: Focus,
) -> Result<(Focused, Option<u16>), Error> {
    at_frame(session, frame, async |session| {
        focus_on(session, frame, focus).await
    })
    .await
}

/// Focus on `frame`, then read the lens position. The frame must already be
/// in the unit's frame table
async fn focus_on(
    session: &mut Session,
    frame: Rect,
    focus: Focus,
) -> Result<(Focused, Option<u16>), Error> {
    let focused = session.focus_frame(frame, focus).await?;
    let position = session.focus_position().await.ok();
    if let Some(position) = position {
        info!(position, "focused at");
    }
    Ok((focused, position))
}

/// Run `f` with `frame` reachable, and leave the unit's frame table as measured
async fn at_frame<T>(
    session: &mut Session,
    frame: Rect,
    f: impl AsyncFnOnce(&mut Session) -> Result<T, Error>,
) -> Result<T, Error> {
    // Where the unit positions the film by its own frame table, the window's Y
    // selects a table entry and is an offset into that frame, not an address.
    // The rectangle must be in the table before the window can reach it
    let registered = framing::register(session, frame).await?;

    let taken = f(session).await;

    // Put the measured table back, whether or not `f` got that far, so the
    // next rectangle of this session starts from it. Written and not
    // registered: `register` starts from the measured table, finds the entry it
    // wants already there, and leaves this pass's table in the unit
    if registered
        && let Some(measured) = session.frames_type2().cloned()
        && let Err(e) = session.set_boundaries_type2_for_pass(&measured).await
    {
        warn!(
            %e,
            "could not put the measured frame table back, so a later rectangle can position against this one"
        );
    }

    taken
}
