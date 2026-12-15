use super::*;

impl Desktop {
    pub(super) fn frame_footer(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        display: &PreviewDisplay,
        tool: Tool,
        focus_requested: &mut Option<Job>,
    ) -> Option<Vec<PathBuf>> {
        let mut review_outputs = None;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let frame = &self.frames[self.active];
            if source.histogram.is_some() {
                self.histogram.button(ui);
            }
            if let Some(path) = frame.saved.as_ref().or(frame.master.as_ref())
                && ui
                    .add_enabled(!self.busy, egui::Button::new("Review saved frame"))
                    .on_hover_text("Inspect this frame’s saved files.")
                    .clicked()
            {
                let mut paths = vec![path.clone()];
                paths.extend(
                    frame
                        .master
                        .iter()
                        .filter(|master| *master != path)
                        .cloned(),
                );
                review_outputs = Some(paths);
            }

            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.frame_caption(ui, source, display, tool, focus_requested);
            });
        });
        review_outputs
    }

    fn frame_caption(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        display: &PreviewDisplay,
        tool: Tool,
        focus_requested: &mut Option<Job>,
    ) {
        let frame = &self.frames[self.active];
        if let Some(capture) = &source.live {
            live_caption(ui, capture, display);
            return;
        }
        if source.showing_scan {
            ui.label(RichText::new("Waiting for live RGB capture…").color(MUTED));
            return;
        }
        if source.pending_image {
            if let Some(error) = &self.master_error {
                ui.label(RichText::new(error).color(WARNING));
            } else if let Some(capture) = &frame.capture {
                ui.label(
                    RichText::new(format!(
                        "Capture preview · {} dpi · Opening saved file…",
                        capture.dpi
                    ))
                    .color(MUTED),
                );
            } else {
                ui.label(RichText::new("Opening saved capture…").color(MUTED));
            }
            return;
        }
        if source.framing.is_some() {
            let position = frame
                .offset
                .as_ref()
                .and_then(FrameOffset::requested_window);
            let label = match position {
                Some(w) if w.inset > 0 => format!(
                    "Offset {:+} px · {SA21_FINE_LENGTH} px at 4000 dpi · Refresh with Preview",
                    w.offset
                ),
                _ => "Framing changed · Refresh with Preview".into(),
            };
            ui.label(RichText::new(label).color(MUTED));
            return;
        }

        if let Some(path) = &self.viewed_master {
            self.saved_caption(ui, frame, path, display);
            return;
        }
        if source.has_preview && self.tool == Tool::Focus {
            let frame = &mut self.frames[self.active];
            let label = match (frame.settings.focus_mode, frame.focus) {
                (FocusMode::Auto, None) => "Autofocus at centre · click to move the point",
                (FocusMode::Auto, Some(_)) => "Autofocus at selected point",
                (FocusMode::Hold, _) => "Focus held at the current lens position",
                (FocusMode::Manual(_), _) => "Manual lens position",
            };
            ui.label(RichText::new(label).color(MUTED));
            if tool == Tool::Focus
                && frame.settings.focus_mode == FocusMode::Auto
                && frame.focus.is_some()
                && ui.small_button("Use centre").clicked()
            {
                frame.set_focus_point(None);
                *focus_requested = Some(frame.job(self.active));
            }
            return;
        }

        self.preview_caption(ui, display, tool);
    }

    fn preview_caption(&mut self, ui: &mut Ui, display: &PreviewDisplay, tool: Tool) {
        let frame = &mut self.frames[self.active];
        if frame.preview_stale {
            ui.label(RichText::new("Framing changed · Refresh with Preview").color(MUTED));
        } else if display.using_strip_preview {
            if let Some(capture) = &frame.capture {
                ui.label(
                    RichText::new(format!("Capture preview · {} dpi", capture.dpi)).color(MUTED),
                );
            } else {
                let label = if self.busy {
                    "Strip overview"
                } else {
                    "Strip overview · select Preview for detail"
                };
                ui.label(RichText::new(label).color(MUTED));
            }
        } else if tool == Tool::Crop {
            let label = match display.source_dpi {
                Some(dpi) => format!("TIFF crop · {dpi} dpi preview"),
                None => "Crop applies to this frame’s TIFF".into(),
            };
            ui.label(RichText::new(label).color(MUTED));
        } else {
            let channel = view_channel(display.infrared, display.before_ice, display.preview_ice);
            let polarity = if display.positive { " · Positive" } else { "" };
            let refresh = if display.can_compare
                && !display.infrared
                && display.preview_ice.map(Mode::base_quality)
                    != frame.settings.ice.map(Mode::base_quality)
            {
                " · Refresh for current ICE"
            } else {
                ""
            };
            image_caption(
                ui,
                format!("Preview · {channel}{polarity}{refresh}"),
                display.source_dpi,
                display.source_size,
            );
        }
        if tool == Tool::Crop
            && ui
                .add_enabled(
                    frame.crop != preview::FULL,
                    egui::Button::new("Reset crop").small(),
                )
                .clicked()
        {
            frame.crop = preview::FULL;
        }
    }

    fn saved_caption(&self, ui: &mut Ui, frame: &FilmFrame, path: &Path, display: &PreviewDisplay) {
        if frame.master.as_deref() != Some(path) && frame.saved.as_deref() != Some(path) {
            ui.label(RichText::new("Previous capture · frame position changed").color(MUTED));
            return;
        }
        if let Some(error) = &self.master_ice_error {
            ui.label(RichText::new(error).color(WARNING));
            return;
        }
        let format = if frame.master.as_deref() == Some(path) {
            "Saved DNG"
        } else {
            "Saved TIFF"
        };
        let channel = view_channel(display.infrared, display.before_ice, display.preview_ice);
        let polarity = if display.positive { " · Positive" } else { "" };
        let processing =
            if self.master_ice_pending && !display.requested_before_ice && !display.infrared {
                " · Preparing After ICE…"
            } else {
                ""
            };
        image_caption(
            ui,
            format!("{format} · {channel}{polarity}{processing}"),
            display.source_dpi,
            display.source_size,
        );
    }

    pub(super) fn review_caption(
        &mut self,
        ui: &mut Ui,
        display: &PreviewDisplay,
        has_histogram: bool,
    ) {
        if let Some(opened) = self
            .review
            .as_ref()
            .and_then(|review| review.opened.as_ref())
        {
            let channel = view_channel(display.infrared, display.before_ice, display.preview_ice);
            let polarity = if display.positive {
                " · Positive preview"
            } else {
                ""
            };
            let exposure = opened
                .saved_tiff
                .and_then(|s| s.multi_exposure)
                .map(|step| format!(" · {} merge", step.label()))
                .unwrap_or_default();
            let details = format!(
                "{}{exposure} · {channel}{polarity} · {}-bit",
                opened.format.label(),
                opened.bits
            );
            ui.horizontal(|ui| {
                if has_histogram {
                    self.histogram.button(ui);
                }
                image_caption(ui, details, display.source_dpi, display.source_size);
            });
        }
    }
}

fn live_caption(ui: &mut Ui, capture: &LiveCapture, display: &PreviewDisplay) {
    let channel = if display.infrared {
        "infrared"
    } else if display.positive {
        "positive"
    } else {
        "RGB"
    };
    let percent = (capture.columns * 100 + capture.total / 2) / capture.total;
    let dpi = capture.dpi;
    let label = match capture.source {
        LiveSource::Base(_) => {
            format!("Pass 1 of 2 · Base · {channel} · {dpi} dpi · {percent}%")
        }
        LiveSource::Long(_, step) => {
            format!(
                "Pass 2 of 2 · {} · RGB · {dpi} dpi · {percent}%",
                step.label()
            )
        }
        LiveSource::Merged(_) if display.infrared => format!("Base · infrared · {dpi} dpi"),
        LiveSource::Merged(_) => format!("Merged · {channel} · {dpi} dpi"),
        LiveSource::Preview { pass, .. } => {
            format!("Live {channel} · {dpi} dpi preview · pass {pass} · {percent}%")
        }
        _ => format!("Live {channel} · {dpi} dpi capture · {percent}%"),
    };
    ui.label(RichText::new(label).color(MUTED))
        .on_hover_text(format!(
            "{} of {} columns decoded",
            capture.columns, capture.total
        ));
}

fn view_channel(infrared: bool, before_ice: bool, ice: Option<Mode>) -> &'static str {
    if infrared {
        "Infrared"
    } else if before_ice {
        "Before ICE"
    } else {
        match ice {
            Some(Mode::Normal) => "After ICE Normal",
            Some(Mode::Fine) => "After ICE Fine",
            Some(Mode::Hybrid) => "After ICE Hybrid",
            None => "RGB",
        }
    }
}

fn image_caption(ui: &mut Ui, mut label: String, dpi: Option<u32>, size: Option<[usize; 2]>) {
    if let Some(dpi) = dpi {
        label.push_str(&format!(" · {dpi} dpi"));
    }
    if let Some([width, height]) = size {
        label.push_str(&format!(" · {width} × {height}"));
    }
    ui.add(egui::Label::new(RichText::new(&label).color(MUTED)).truncate())
        .on_hover_text(label);
}
