use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Summary {
    folder: Option<PathBuf>,
    files: usize,
    gaps: Vec<String>,
    missing: Vec<PathBuf>,
    error: Option<String>,
}

// Group gaps by prefix, without expanding a range of arbitrary user-supplied numbers.
fn gaps(paths: &[PathBuf]) -> Vec<String> {
    let mut groups: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
    for path in paths {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
        if let Ok(n) = stem[prefix.len()..].parse() {
            groups.entry(prefix).or_default().insert(n);
        }
    }
    let mut result = vec![];
    for (p, ns) in groups {
        for (&a, &b) in ns.iter().zip(ns.iter().skip(1)) {
            if b - a == 2 {
                result.push(format!("{p}{}", a + 1));
            } else if b - a > 2 {
                result.push(format!("{p}{}–{}", a + 1, b - 1));
            }
        }
    }
    result
}

impl Desktop {
    pub(super) fn roll_summary(&self) -> Summary {
        let mut summary = Summary::default();
        let folder = self
            .review
            .as_ref()
            .and_then(|r| r.path().parent().map(roll::root))
            .or_else(|| {
                self.studio
                    .restore_hint
                    .then(|| {
                        self.studio
                            .journal
                            .data
                            .last
                            .as_ref()
                            .map(|q| q.folder.as_path())
                    })
                    .flatten()
            })
            .or(self.folder.as_deref())
            .or_else(|| {
                self.studio
                    .journal
                    .data
                    .last
                    .as_ref()
                    .map(|q| q.folder.as_path())
            });
        let Some(folder) = folder else { return summary };
        summary.folder = Some(folder.to_owned());
        match roll::frames(folder) {
            Ok(paths) => {
                summary.files = paths.len();
                summary.gaps = gaps(&paths);
                summary.missing = paths
                    .into_iter()
                    .filter(|p| {
                        p.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("dng"))
                            && roll::matching_tiff(p).is_ok_and(|path| !path.exists())
                    })
                    .collect();
            }
            Err(e) => summary.error = Some(e.to_string()),
        }
        summary
    }

    fn can_restore(&self, q: &session::Queue) -> Result<(), &'static str> {
        if self.busy || self.review.is_some() || self.manual_mount || self.frames.is_empty() {
            return Err("Find frames on the original strip to restore its queue.");
        }
        if q.film != self.film || self.frames.len() != q.frames {
            return Err("Check the strip and film type.");
        }
        let live = &self.studio.journal.signature;
        if live.len() != 48
            || q.signature.len() != 48
            || live
                .iter()
                .zip(&q.signature)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                .sum::<u32>()
                > 48 * 12
        {
            return Err("The strip preview does not match.");
        }
        if !q.folder.is_dir() {
            return Err("The output folder is unavailable.");
        }
        if self
            .frames
            .iter()
            .any(|f| f.saved_output().is_some() || f.awaiting_tiff())
        {
            return Err("Use the current queue while saved frames are open.");
        }
        for e in q.entries.iter().filter(|e| e.remaining()) {
            let s = &e.job.settings;
            if e.job.index >= self.frames.len()
                || !self.resolutions.contains(&s.dpi)
                || ((s.multi_exposure || s.independent_rgb) && !self.can_multi_expose)
                || (s.two_line && !self.can_scan_two_lines)
                || (s.samples > 1 && !self.can_multisample)
                || matches!(s.focus_mode,FocusMode::Manual(v) if self.focus_range.is_none_or(|[lo,hi]|v<lo || v>hi))
            {
                return Err("The scanner cannot restore these capture settings.");
            }
        }
        Ok(())
    }
    fn restore_queue(&mut self) {
        let Some(q) = &self.studio.journal.data.last else {
            return;
        };
        if self.can_restore(q).is_err() {
            return;
        }
        for frame in &mut self.frames {
            frame.queued = false;
        }
        for e in q.entries.iter().filter(|e| e.remaining()) {
            let frame = &mut self.frames[e.job.index];
            frame.queued = true;
            frame.settings = e.job.settings.clone();
            frame.settings.reuse_exposure = false;
            frame.set_focus_point(e.job.focus);
            frame.crop = e.job.crop;
        }
        self.output = q.output;
        self.layout = q.layout;
        self.gamma = if q.linear {
            TiffGamma::Linear
        } else {
            TiffGamma::Gamma22
        };
        if self.folder.as_ref() != Some(&q.folder) {
            // Never write restored queue settings into another roll.
            self.project = None;
        }
        self.folder = Some(q.folder.clone());
        self.prefix = q.prefix.clone();
        self.number_from = q.number.map(|v| v.to_string()).unwrap_or_default();
        self.lock_exposure = q.locked;
        self.studio.restore_hint = false;
        self.status =
            "Queue restored. Check framing before scanning. Exposure will be metered again.".into();
        self.error = false;
    }

    pub(super) fn summary_window(&mut self, ctx: &egui::Context) {
        let Some(summary) = self.studio.summary.take() else {
            return;
        };
        let (mut open, mut refresh, mut restore, mut export) = (true, false, false, false);
        let caution = "Confirm the same strip is in place. This replaces the queue and keeps the current framing.";
        let window = egui::Window::new("Roll summary")
            .open(&mut open)
            .default_width(410.)
            .collapsible(false);
        window.show(ctx, |ui| {
            if let Some(folder) = &summary.folder {
                ui.strong(file_name(folder))
                    .on_hover_text(folder.display().to_string());
                if let Some(err) = &summary.error {
                    ui.label(RichText::new(err).color(MUTED));
                } else {
                    ui.label(format!(
                        "{} saved  ·  {} DNGs without TIFFs",
                        summary.files,
                        summary.missing.len()
                    ));
                    if !summary.gaps.is_empty() {
                        ui.colored_label(
                            WARNING,
                            format!(
                                "Numbering gaps   {}",
                                summary
                                    .gaps
                                    .iter()
                                    .take(8)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        );
                    }
                    if !summary.missing.is_empty() {
                        export = ui
                            .add_enabled(!self.busy, egui::Button::new("Export missing TIFFs…"))
                            .on_hover_text(
                                "Use the settings in each supported DNG. Existing TIFFs are kept.",
                            )
                            .clicked();
                    }
                }
            } else {
                ui.label("Open a roll or choose a scan destination.");
            }
            if let Some(q) = &self.studio.journal.data.last
                && summary.folder.as_ref() == Some(&q.folder)
            {
                ui.separator();
                ui.strong(if self.batch.is_some() {
                    "Current queue"
                } else {
                    "Last queue"
                });
                let mut pending = 0;
                egui::Grid::new("last-queue")
                    .spacing(vec2(20., 6.))
                    .show(ui, |ui| {
                        for e in &q.entries {
                            ui.label(format!("Frame {}", e.job.index + 1));
                            let (state, color) = match (&e.saved, &e.master, e.failed) {
                                (Some(_), _, true) => ("Base only", WARNING),
                                (Some(_), _, _) => ("Saved", ACCENT),
                                (_, Some(_), _) => ("Check TIFF", WARNING),
                                (_, _, true) => ("Failed", WARNING),
                                _ => ("Pending", MUTED),
                            };
                            ui.colored_label(color, state);
                            if e.remaining() {
                                pending += 1;
                            }
                            ui.label(e.saved.as_ref().or(e.master.as_ref()).map_or_else(
                                || format!("{} dpi", e.job.settings.dpi),
                                |p| file_name(p),
                            ));
                            ui.end_row();
                        }
                    });
                if pending > 0 && !self.busy {
                    match self.can_restore(q) {
                        Ok(()) => {
                            ui.label(caution);
                            if q.entries.iter().any(|e| e.remaining() && e.offset != 0) {
                                ui.colored_label(WARNING, "Recheck manual frame positions.");
                            }
                            restore = ui
                                .add(action_button(format!("Restore {pending} remaining")))
                                .clicked();
                        }
                        Err(reason) => {
                            ui.colored_label(MUTED, reason);
                        }
                    }
                }
            }
            ui.separator();
            refresh = ui.button("Refresh").clicked();
        });
        if restore {
            self.restore_queue();
        } else if export {
            self.send(
                Command::ExportMissingTiffs(summary.missing),
                "Exporting missing TIFFs…",
            );
        } else if open {
            self.studio.summary = Some(if refresh {
                self.roll_summary()
            } else {
                summary
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_checks_the_overview_and_only_queues_unsaved_frames() {
        let ctx = egui::Context::default();
        let mut app = Desktop::new(&ctx, Vec::new());
        app.can_scan_two_lines = true;
        let (tx, rx) = std::sync::mpsc::channel();
        let (worker, commands) = std::sync::mpsc::channel();
        app.worker.events = rx;
        app.worker.commands = worker;
        let tmp = tempfile::tempdir().unwrap();
        let strip = |shade| Event::Filmstrip {
            image: Some(egui::ColorImage::filled(
                [96, 12],
                Color32::from_gray(shade),
            )),
            frames: (0..3)
                .map(|_| scanner::FrameInfo {
                    thumbnail: None,
                    bounds: None,
                    feed_start: None,
                    offsets: None,
                    offset_step: 1,
                    isolated: false,
                })
                .collect(),
        };
        tx.send(strip(60)).unwrap();
        app.handle_events(&ctx);
        app.frames[2].settings.reuse_exposure = true;
        app.frames[2].settings.ice = Some(Mode::Fine);
        app.frames[2].focus = Some([0.4, 0.2]);
        app.frames[2].crop = [[0.01, 0.02], [0.98, 0.99]];
        let scan = Command::Scan {
            layout: roll::Layout::Flat,
            jobs: app
                .frames
                .iter()
                .enumerate()
                .map(|(i, f)| f.job(i))
                .collect(),
            folder: tmp.path().into(),
            prefix: "Roll".into(),
            number_from: NonZeroUsize::new(5),
            lock_exposure: true,
            output: Output::MasterAndTiff,
            gamma: TiffGamma::Linear,
        };
        app.studio.start(&scan, app.film, &app.frames);
        app.studio
            .record(&Event::Saved(0, tmp.path().join("Roll_5.tiff")));
        app.studio
            .record(&Event::Archived(1, tmp.path().join("Roll_6.dng")));
        app.studio.record(&Event::Failed("timed out".into()));
        tx.send(strip(170)).unwrap();
        app.handle_events(&ctx);
        app.restore_queue();
        assert!(app.frames.iter().all(|f| f.queued));
        tx.send(strip(61)).unwrap();
        app.handle_events(&ctx);
        app.film = Film::Positive;
        app.restore_queue();
        assert!(app.frames.iter().all(|f| f.queued));
        app.film = Film::Negative;
        app.restore_queue();
        assert_eq!(
            app.frames.iter().map(|f| f.queued).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(app.frames[2].focus, Some([0.4, 0.2]));
        assert_eq!(app.frames[2].crop, [[0.01, 0.02], [0.98, 0.99]]);
        assert_eq!(app.frames[2].settings.ice, Some(Mode::Fine));
        assert!(!app.frames[2].settings.reuse_exposure);
        assert!(app.lock_exposure && app.gamma == TiffGamma::Linear);
        assert_eq!(app.number_from, "5");
        assert_eq!(app.layout, roll::Layout::Flat);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn numbers_are_per_prefix_and_gaps_are_bounded() {
        let files = [
            "Frame_3.dng",
            "Frame_5.dng",
            "Frame_6.tif",
            "Slide_1.tiff",
            "Slide_1234567.dng",
        ]
        .map(std::path::PathBuf::from);
        assert_eq!(super::gaps(&files), ["Frame_4", "Slide_2–1234566"]);
    }
}
