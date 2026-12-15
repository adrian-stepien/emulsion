//! Plan the frame before moving the scanner. Keep full-scale RGB and IR
//! together until the optional second exposure has been registered.
use super::*;
use nkscan::protocol::caps::set_window::ColorInterleaving;

const RGB: [Channel; 3] = [Channel::Red, Channel::Green, Channel::Blue];

// The unlocked slide meter aims each peak at full scale. Leave 5% headroom
// and limit the colour shift to one stop relative to the scanner's neutral
// ratios. A scene with no blue detail must not send blue to maximum exposure.
pub(super) fn limit_rgb_exposure(
    measured: &mut Exposures,
    neutral: [u32; 3],
    minimum: u32,
    maximum: u32,
) -> Result<()> {
    let maximum = maximum.min(nkscan::scan::meter::MAX_EXPOSURE);
    let minimum = minimum.max(1);
    let times = RGB.map(|c| measured.get(c).unwrap_or_default());
    ensure!(
        minimum <= maximum && !neutral.contains(&0) && !times.contains(&0),
        "Invalid RGB metering data."
    );
    let shared = times
        .iter()
        .zip(neutral)
        .map(|(&time, reference)| f64::from(time) / f64::from(reference))
        .fold(f64::INFINITY, f64::min);
    for ((channel, time), reference) in RGB.into_iter().zip(times).zip(neutral) {
        let ceiling = 2. * shared * f64::from(reference);
        let target = (0.95 * f64::from(time).min(ceiling)).round() as u32;
        measured.set(channel, target.clamp(minimum, maximum));
    }
    Ok(())
}

pub(super) struct CapturePlan {
    model: Model,
    full: Rect,
    film: Film,
    metering: Metering,
    recipe: Recipe,
    ice: Option<Mode>,
    two_line: bool,
    configurable: bool,
}

impl CapturePlan {
    pub(super) fn readout_lines(&self, caps: &Capabilities) -> u8 {
        active_lines(self.recipe.interleaving, caps.address.lines)
    }
}

// Some scanners send each CCD row separately even in simultaneous mode.
// The number of rows packed into a USB transfer can therefore be smaller.
fn active_lines(mode: ColorInterleaving, ccd_lines: u8) -> u8 {
    if mode.contains(ColorInterleaving::MULTILINE_SIMULTANEOUS) {
        ccd_lines.max(1)
    } else {
        1
    }
}

struct Capture {
    scanned: frame::Scanned,
    samples: Samples,
    calibration: Option<nkscan::dust::Calibration>,
    preview_gain: Option<hdri::PreviewGain>,
    comparison: Option<hdri::ExposurePreview>,
    base_only: Option<anyhow::Error>,
}

struct SavedCapture {
    master: Option<MasterScan>,
    base_only: Option<anyhow::Error>,
}

impl SavedCapture {
    fn finish(
        self,
        index: usize,
        pending: &mut Option<PathBuf>,
        report: &Reporter,
    ) -> Result<FrameResult> {
        let saved = match self.master {
            Some(master) => finish_frame_tiff(index, pending, Some(master), report),
            None => Ok(FrameResult::Saved),
        }?;
        match (self.base_only, saved) {
            (Some(error), FrameResult::Saved) => Ok(FrameResult::BaseOnly(error)),
            (Some(error), FrameResult::TiffPending(tiff)) => Err(error.context(format!(
                "Base DNG saved. TIFF pending ({tiff:#}). Second exposure failed"
            ))),
            (_, saved) => Ok(saved),
        }
    }
}

impl Connection {
    pub(super) async fn scan_frame(
        &mut self,
        job: Job,
        naming: &ScanNaming,
        lock_exposure: bool,
        output: Output,
        gamma: hdri::TiffGamma,
        report: &Reporter,
    ) -> Result<FrameResult> {
        self.check_strip(report).await?;
        report.emit(Event::ScanStarted(job.index));
        let strip = self.strip.as_mut().expect("checked strip");
        if strip.pending_masters[job.index].is_some() {
            return finish_frame_tiff(
                job.index,
                &mut strip.pending_masters[job.index],
                None,
                report,
            );
        }

        crate::space::check(
            naming.basename.parent().context("Missing roll folder")?,
            crate::space::estimate(
                &job.settings,
                output,
                self.session.capabilities().identity.is_mf_scanner(),
            ),
        )?;
        let path = next_master(naming)?;
        let plan = self.plan_capture(&job, output)?;
        let mut capture = self.capture_base(&job, &plan, report).await?;
        if job.settings.multi_exposure {
            self.add_exposure(&job, &plan, &mut capture, report).await?;
        }
        let result = self.save_capture(&job, &plan, capture, path, (output, gamma), report)?;
        if lock_exposure {
            self.lock_last_exposure(job.index, plan.film);
        }
        let pending = &mut self.strip.as_mut().expect("checked strip").pending_masters[job.index];
        result.finish(job.index, pending, report)
    }

    pub(super) fn plan_capture(&self, job: &Job, output: Output) -> Result<CapturePlan> {
        let strip = self.strip.as_ref().context("Find frames first.")?;
        ensure!(
            job.index < strip.frames.len(),
            "The selected frame is no longer present."
        );
        let full = strip.frames[job.index];
        let film = strip.film;
        let metering = Metering {
            base_density: strip.discovery.base_density,
            ..Metering::new(film)
        };
        let settings = &job.settings;
        let caps = self.session.capabilities();
        let model = supported_model(caps)?;
        let infrared = settings.captures_infrared(film, output);
        let ice = output.tiff_ice(film, settings.ice).filter(|_| infrared);
        ensure!(
            settings.ice != Some(Mode::Hybrid) || settings.dpi == 4000,
            "Hybrid requires 4000 dpi."
        );
        // Keep both passes on the same CCD grid, including fine positions.
        let aligned = self
            .session
            .frames_type2()
            .and_then(|table| table.frames.get(job.index))
            .is_some_and(|anchor| paired_window(anchor.top, full));
        if settings.independent_rgb {
            ensure!(
                can_multi_expose(caps) && !film.is_negative(),
                "Independent RGB metering requires a slide on the LS-5000."
            );
        }
        if settings.multi_exposure {
            ensure!(
                can_multi_expose(caps) && settings.supports_multi_exposure(film),
                "Dual exposure requires a slide at 4000 dpi and 1× on the LS-5000."
            );
        }
        let configurable = can_scan_two_lines(caps);
        let two_line = settings.two_line
            && supports_two_line(settings.dpi, settings.samples)
            && configurable
            && aligned;
        let single_line = !two_line
            && (settings.multi_exposure
                || is_ls5000_strip(caps)
                || strip.discovery.strip_optical_steps(caps, job.index) > 0);
        let recipe = Recipe::new(
            caps,
            Some(settings.dpi),
            settings.samples,
            single_line,
            infrared,
        );
        recipe.supported(caps)?;

        Ok(CapturePlan {
            model,
            full,
            film,
            metering,
            recipe,
            ice,
            two_line,
            configurable,
        })
    }

    async fn capture_exposures(
        &mut self,
        job: &Job,
        plan: &CapturePlan,
        report: &Reporter,
    ) -> Result<Option<Exposures>> {
        let strip = self.strip.as_ref().expect("checked strip");
        let settings = &job.settings;
        let infrared = plan.recipe.infrared;
        let CapturePlan {
            recipe,
            full,
            metering,
            ..
        } = *plan;
        let mut exposures = self.roll_exposure.as_ref().map(|(_, value)| value.clone());
        let mut last = Instant::now();
        if infrared
            && let Some(locked) = &mut exposures
            && infrared_exposure(locked).is_none()
        {
            // A roll can start with RGB-only frames. Meter IR when first needed
            // and keep the RGB exposures that are already locked.
            let metered = frame::meter_frame_with(
                &mut self.session,
                &recipe,
                full,
                &metering,
                |_, progress| {
                    report.progress(
                        format!("Metering infrared for frame {}", job.index + 1),
                        progress,
                        &mut last,
                    )
                },
            )
            .await?;
            locked.set(
                Channel::Infrared,
                infrared_exposure(&metered).context("The scanner returned no infrared exposure")?,
            );
        }
        let exposures = exposures
            .as_ref()
            .or_else(|| {
                strip.scan_exposures[job.index].as_ref().filter(|value| {
                    settings.reuse_exposure && (!infrared || infrared_exposure(value).is_some())
                })
            })
            .or_else(|| {
                if settings.independent_rgb || infrared || strip.previews[job.index].is_some() {
                    None
                } else {
                    strip.preview_exposures[job.index].as_ref()
                }
            });

        // Explicit locks and reused exposures always win. Never re-meter a lock.
        if exposures.is_some() || !settings.independent_rgb {
            return Ok(exposures.cloned());
        }
        let mut neutral = [0; 3];
        for (value, channel) in neutral.iter_mut().zip(RGB) {
            *value = self.session.white_balance(channel).await?;
        }
        let mut measured = frame::meter_frame_with(
            &mut self.session,
            &recipe,
            full,
            &Metering {
                lock_white_balance: false,
                ..metering
            },
            |_, progress| {
                report.progress(
                    format!("Metering RGB for frame {}", job.index + 1),
                    progress,
                    &mut last,
                )
            },
        )
        .await?;
        report.check()?;
        ensure!(
            strip.generation == self.session.medium_changes(),
            "Film changed during metering."
        );
        let limits = &self.session.capabilities().set_window.exposure;
        limit_rgb_exposure(&mut measured, neutral, limits.start, limits.last)?;
        Ok(Some(measured))
    }

    async fn capture_base(
        &mut self,
        job: &Job,
        plan: &CapturePlan,
        report: &Reporter,
    ) -> Result<Capture> {
        let exposures = self.capture_exposures(job, plan, report).await?;
        let exposures = exposures.as_ref();
        let strip = self.strip.as_ref().expect("checked strip");
        let settings = &job.settings;
        let CapturePlan {
            model,
            full,
            recipe,
            film,
            metering,
            two_line,
            configurable,
            ..
        } = *plan;
        let infrared = recipe.infrared;
        let mut last = Instant::now();
        let measured = exposures
            .is_none()
            .then_some(strip.previews[job.index].as_ref())
            .flatten();
        let reference = (film == Film::Negative)
            .then(|| strip.frame_thumbnail(job.index))
            .flatten();
        let mut live = LiveFeed::default();
        let mut samples = Samples::default();
        let source = if settings.multi_exposure && !settings.adaptive_exposure {
            LiveSource::Base(job.index)
        } else {
            LiveSource::Scan(job.index)
        };
        let on_progress = |phase, progress: Progress, partial: Option<PartialPass<'_>>| {
            let stage = match phase {
                Phase::Scan if settings.multi_exposure && settings.adaptive_exposure => {
                    "Capturing base for"
                }
                Phase::Scan if settings.multi_exposure && two_line => {
                    "Pass 1 of 2 · Two-line scan of"
                }
                Phase::Scan if settings.multi_exposure && configurable && settings.two_line => {
                    "Pass 1 of 2 · Single-line scan of"
                }
                Phase::Scan if settings.multi_exposure => "Pass 1 of 2 · Capturing",
                Phase::Scan if two_line => "Two-line scan of",
                Phase::Scan if configurable && settings.two_line => "Single-line scan of",
                Phase::Scan => "Capturing",
                Phase::Meter(_) if exposures.is_some() => "Reading dust reference for",
                Phase::Meter(_) => "Metering",
            };
            let flow = report.progress(
                format!("{stage} frame {}", job.index + 1),
                progress,
                &mut last,
            );
            if flow.is_continue()
                && let Some(partial) = partial
            {
                live.update(report, source, partial, film, reference.as_ref());
            }
            flow
        };
        let options = Options {
            exposures,
            metering,
            focus: preview::focus(job.focus, preview::FULL, settings.focus_mode),
            clean: false,
        };
        let (scanned, calibration) = if infrared && model == Model::Ls5000 {
            let (scanned, calibration) = frame::capture_ls5000_master_streaming(
                &mut self.session,
                &recipe,
                full,
                options,
                &mut samples,
                measured,
                on_progress,
            )
            .await?;
            (scanned, Some(calibration))
        } else {
            let scanned = frame::scan_frame_streaming(
                &mut self.session,
                &recipe,
                full,
                options,
                &mut samples,
                Processing::default(),
                on_progress,
            )
            .await?;
            ensure!(
                strip.generation == self.session.medium_changes(),
                "The film changed during capture"
            );
            (scanned, None)
        };
        if two_line || settings.independent_rgb {
            let windows = self.session.windows().await?;
            if two_line {
                verify_two_line(&scanned.pass, &windows, full, infrared)?;
            }
            if settings.independent_rgb {
                let actual = Exposures::read(&windows);
                ensure!(
                    RGB.into_iter()
                        .all(|c| actual.get(c).is_some()
                            && actual.get(c) == scanned.exposures.get(c)),
                    "The scanner did not confirm the RGB exposures."
                );
            }
        }

        ensure!(
            scanned.pass.complete && samples.ir.is_some() == infrared,
            "Scanner returned an incomplete capture or unexpected infrared data."
        );
        let layout = &scanned.pass.layout;
        report.emit(Event::ScanReadout(
            job.index,
            active_lines(layout.interleaving, layout.ccd_lines),
        ));
        let mut preview_gain = live.gain;
        if preview_gain.is_none()
            && let Some(reference) = &reference
        {
            preview_gain = preview::live_gain(&scanned.pass.image(&samples)?, reference);
        }

        Ok(Capture {
            scanned,
            samples,
            calibration,
            preview_gain,
            comparison: None,
            base_only: None,
        })
    }

    async fn add_exposure(
        &mut self,
        job: &Job,
        plan: &CapturePlan,
        capture: &mut Capture,
        report: &Reporter,
    ) -> Result<()> {
        let CapturePlan {
            full,
            metering,
            two_line,
            ..
        } = *plan;
        let strip = self.strip.as_ref().expect("checked strip");
        let Capture {
            scanned,
            samples,
            base_only,
            comparison,
            ..
        } = capture;
        let mut last = Instant::now();
        let mut live = LiveFeed::default();
        report.check()?;
        ensure!(
            scanned.pass.complete && strip.generation == self.session.medium_changes(),
            "Incomplete base pass or film changed"
        );
        let number = job.index + 1;
        let step = if job.settings.adaptive_exposure {
            let limit = self.session.capabilities().set_window.exposure.last;
            let Some(step) = multi_exposure::adaptive_step(
                samples,
                scanned.pass.cols,
                scanned.pass.rows,
                &scanned.exposures,
                limit,
            ) else {
                report.emit(Event::Progress(
                    format!("Frame {number} · Adaptive · Base only"),
                    1.0,
                ));
                return Ok(());
            };
            step
        } else {
            hdri::ExposureStep::Two
        };
        let readout = if two_line { "Two-line " } else { "" };
        let label = format!("Pass 2 of 2 · {readout}{} for frame {number}", step.label());
        report.emit(Event::Progress(label.clone(), 0.0));
        let long = multi_exposure::second_pass(
            &mut self.session,
            full,
            metering,
            scanned,
            step,
            |progress, partial| {
                let flow = report.progress(label.clone(), progress, &mut last);
                if flow.is_continue()
                    && let Some(partial) = partial
                {
                    live.update(
                        report,
                        LiveSource::Long(job.index, step),
                        partial,
                        plan.film,
                        None,
                    );
                }
                flow
            },
        )
        .await
        .with_context(|| format!("Capturing the {} pass", step.label()));
        report.check()?;
        ensure!(
            strip.generation == self.session.medium_changes(),
            "The film changed during dual exposure."
        );
        let result = match long {
            Ok(long) => {
                ensure!(
                    self.session.media_loaded().await?
                        && strip.generation == self.session.medium_changes(),
                    "The film changed during dual exposure."
                );
                report.emit(Event::Progress(
                    format!("Merging exposures for frame {number}"),
                    1.0,
                ));
                multi_exposure::merge(samples, &long, scanned.pass.cols, scanned.pass.rows, step)
            }
            Err(error) => Err(error),
        };
        report.check()?;
        match result {
            Ok(view) => {
                // The filmstrip keeps the last live image while the saved file
                // opens. Replace the long exposure with merged RGB and base IR.
                if let Ok(image) = Image::new(&scanned.pass.layout, samples)
                    && let Some(patch) = preview::live_patch(&image, 0, None)
                {
                    report.emit(Event::Capturing {
                        source: LiveSource::Merged(job.index),
                        patch,
                        dpi: scanned.pass.layout.dpi,
                    });
                }
                *comparison = Some(view);
            }
            Err(error) if matches!(error.downcast_ref::<Error>(), Some(Error::Cancelled)) => {
                return Err(error);
            }
            Err(error) => {
                // merge validates registration and all three curves before writing a pixel.
                *base_only = Some(error);
            }
        }

        Ok(())
    }

    fn save_capture(
        &mut self,
        job: &Job,
        plan: &CapturePlan,
        capture: Capture,
        path: PathBuf,
        (output, gamma): (Output, hdri::TiffGamma),
        report: &Reporter,
    ) -> Result<SavedCapture> {
        let strip = self.strip.as_mut().expect("checked strip");
        let CapturePlan {
            model, film, ice, ..
        } = *plan;
        let infrared = plan.recipe.infrared;
        let settings = &job.settings;
        let Capture {
            scanned,
            samples,
            calibration,
            comparison,
            base_only,
            preview_gain,
        } = capture;
        report.emit(Event::CaptureFocus(
            job.index,
            scanned.focused,
            scanned.focus_position,
            settings.focus_mode,
        ));
        let metadata = hdri::Metadata {
            model,
            film,
            ice: ice.map(Mode::base_quality),
            calibration,
            gamma,
            crop: preview::pixel_crop(job.crop, scanned.pass.cols as u32, scanned.pass.rows as u32),
        };
        let streaks = if scanned.pass.complete
            && let Ok(image) = scanned.pass.image(&samples)
        {
            streaks::analyse(&image, scanned.pass.layout.dpi, film)
        } else {
            None
        };
        let preview_gain = capture_preview_gain(gamma, preview_gain);
        let master = match output {
            Output::TiffOnly => {
                let capture = hdri::Scan::from_capture(&scanned.pass, samples, metadata)?;
                let tiff = roll::tiff_path(&path);
                report.check()?;
                report.emit(Event::FinishingFile(export_status(job.index)));
                if ice == Some(Mode::Hybrid) {
                    export_hybrid(
                        capture,
                        &tiff,
                        film,
                        preview_gain,
                        comparison.as_ref(),
                        report,
                    )?;
                } else {
                    capture
                        .export_tiff_with_comparison(
                            &tiff,
                            film,
                            ice.map(Mode::base_quality),
                            hdri::TiffPreview {
                                gamma,
                                gain: preview_gain,
                            },
                            comparison.as_ref(),
                        )
                        .with_context(|| format!("exporting {}", tiff.display()))?;
                }
                report.emit(Event::Saved(job.index, tiff));
                None
            }
            Output::MasterAndTiff | Output::MasterOnly => {
                report.check()?;
                report.emit(Event::FinishingFile(format!(
                    "Saving DNG for frame {}",
                    job.index + 1
                )));
                let info = hdri::CaptureInfo {
                    hybrid: infrared
                        && settings.ice == Some(Mode::Hybrid)
                        && film.ls5000_ice_warning().is_none(),
                    preview_gain,
                    multi_exposure: comparison.as_ref().map(|view| view.step),
                    focus_position: scanned.focus_position,
                    readout: Some(hdri::Readout {
                        exposure: [
                            Channel::Red,
                            Channel::Green,
                            Channel::Blue,
                            Channel::Infrared,
                        ]
                        .map(|c| {
                            if c == Channel::Infrared && !infrared {
                                0
                            } else {
                                scanned.exposures.get(c).unwrap_or_default()
                            }
                        }),
                        samples: scanned.pass.layout.readings_per_line,
                        lines: scanned.pass.layout.packed_rows,
                    }),
                };
                let master = hdri::write_capture_with_comparison(
                    &path,
                    &scanned.pass,
                    &samples,
                    &metadata,
                    info,
                    comparison.as_ref(),
                )
                .with_context(|| format!("saving {}", path.display()))?;
                report.emit(Event::Archived(job.index, path.clone()));
                if output == Output::MasterOnly {
                    report.emit(Event::Saved(job.index, path));
                    None
                } else {
                    strip.pending_masters[job.index] = Some(path);
                    Some(MasterScan { scan: master, info })
                }
            }
        };
        if let Some(streaks) = streaks {
            report.emit(Event::ScanRows(job.index, streaks));
        }
        strip.scan_exposures[job.index] = Some(scanned.exposures);

        Ok(SavedCapture { master, base_only })
    }

    fn lock_last_exposure(&mut self, index: usize, film: Film) {
        let strip = self.strip.as_ref().expect("checked strip");
        let exposures = strip.scan_exposures[index].as_ref().expect("saved frame");
        let ir = infrared_exposure(exposures);
        let (_, locked) = self
            .roll_exposure
            .get_or_insert_with(|| (film, exposures.clone()));
        if let Some(ir) = ir {
            locked.set(Channel::Infrared, ir);
        }
    }
}
