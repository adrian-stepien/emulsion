use super::*;

impl Desktop {
    pub(super) fn autofocus_available(&self) -> bool {
        self.connected
            .as_ref()
            .is_none_or(|info| info.can_autofocus)
    }

    pub(super) fn request_focus(&mut self, job: Job) {
        if job.settings.focus_mode == FocusMode::Auto && !self.autofocus_available() {
            self.status = "Select Hold or Manual to check focus on this scanner.".into();
            return;
        }
        if self.checking_focus.is_some() || self.pending_focus.is_some() {
            self.pending_focus = Some(job);
        } else {
            self.send(Command::CheckFocus(job), "Checking focus…");
        }
    }

    pub(super) fn start_pending_focus(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        if let Some(job) = self.pending_focus.take()
            && !self.closing
            && !ctx.input(|input| input.viewport().close_requested())
            && self.focus_window
            && self.tool == Tool::Focus
            && self.review.is_none()
            && job.index == self.active
            && self.frames.get(job.index).is_some_and(|frame| {
                frame.focus == job.focus
                    && frame.settings.focus_mode == job.settings.focus_mode
                    && !frame.awaiting_tiff()
            })
        {
            self.request_focus(job);
        }
    }

    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        let label_width = 88.0;
        let gap = 8.0;
        let field_width = (ui.available_width() - label_width - gap).floor();
        ui.spacing_mut().combo_width = field_width;
        let row_spacing = vec2(gap, ui.spacing().item_spacing.y);
        let previous_settings = self.roll_settings.clone();
        let has_frame = self.frames.get(self.active).is_some() && self.review.is_none();
        ui.horizontal(|ui| {
            ui.heading("Capture");
            if self.connected.is_some() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("New roll…").small())
                        .clicked()
                    {
                        self.begin_roll_setup(None);
                    }
                    if self.project.is_some()
                        && ui
                            .add_enabled(!self.busy, egui::Button::new("Roll settings…").small())
                            .clicked()
                    {
                        self.begin_roll_setup(self.folder.clone());
                    }
                });
            }
        });
        let film = ui
            .add_enabled_ui(!self.busy, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Film");
                    film_choices(ui, Some(self.film), ui.available_width())
                })
                .inner
            })
            .inner;
        if let Some(film) = film
            && film != self.film
        {
            self.request_strip_action(StripAction::ChangeFilm(film));
        }
        let lock_changed = ui
            .add_enabled(
                !self.busy,
                egui::Checkbox::new(&mut self.lock_exposure, "Lock exposure across roll"),
            )
            .on_hover_text("Keep the first exposure across strips. New roll resets it.")
            .changed();
        if lock_changed && !self.lock_exposure && self.connected.is_some() {
            self.send(Command::ClearRollExposure, "Unlocking exposure…");
        }
        ui.separator();
        if has_frame {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.edit_frame, false, "Roll defaults")
                    .on_hover_text("Applies to new strips and frames without overrides.");
                ui.selectable_value(
                    &mut self.edit_frame,
                    true,
                    format!("Frame {}", self.active + 1),
                );
            });
        }

        let editing_frame = self.edit_frame && has_frame;
        let autofocus = self.autofocus_available();
        let previous_slide_exposure = self.slide_multi_exposure;
        let (settings, archived, lens_position) =
            match self.frames.get_mut(self.active).filter(|_| editing_frame) {
                Some(frame) => {
                    let archived = frame.awaiting_tiff();
                    (
                        &mut frame.settings,
                        archived,
                        frame.lens.and_then(|lens| lens.1),
                    )
                }
                None => (&mut self.roll_settings, false, None),
            };
        if archived {
            ui.label(RichText::new("TIFF pending. Uses the saved capture settings.").color(MUTED));
        }
        ui.add_enabled_ui(!self.busy && !archived, |ui| {
            egui::Grid::new("capture-settings")
                .num_columns(2)
                .min_col_width(label_width)
                .spacing(row_spacing)
                .show(ui, |ui| {
                    resolution_control(ui, &mut settings.dpi, &self.resolutions);
                    capture_channels(
                        ui,
                        self.film,
                        self.output,
                        &mut settings.rgb_only,
                        &mut settings.ice,
                        settings.dpi,
                        true,
                    );
                    if self.can_multisample {
                        sampling_controls(ui, &mut settings.samples);
                    }
                    ui.label("Focus mode");
                    ui.vertical(|ui| {
                        focus_controls(
                            ui,
                            &mut settings.focus_mode,
                            self.focus_range,
                            lens_position,
                            autofocus,
                        );
                    });
                    ui.end_row();
                });
            if self.can_multi_expose {
                let available = settings.supports_multi_exposure(self.film);
                if !editing_frame {
                    settings.multi_exposure = self.slide_multi_exposure;
                }
                settings.multi_exposure &= available;
                if !self.film.is_negative() {
                    independent_rgb_control(ui, &mut settings.independent_rgb);
                }
                if dual_exposure_control(
                    ui,
                    &mut settings.multi_exposure,
                    &mut settings.adaptive_exposure,
                    available,
                ) && !editing_frame
                {
                    self.slide_multi_exposure = settings.multi_exposure;
                }
            }
            if self.can_scan_two_lines {
                two_line_control(ui, &mut settings.two_line, settings.dpi, settings.samples);
            }
            ui.checkbox(&mut settings.reuse_exposure, "Reuse last scan exposure")
                .on_hover_text("Reuse this frame’s exposure. Missing channels trigger metering.");
            ui.checkbox(
                &mut settings.use_scan_dpi_for_preview,
                "Higher-resolution preview",
            )
            .on_hover_text("Use scan DPI for uncropped frames within the preview size limit.");
        });
        self.apply_roll_changes(&previous_settings);
        if self.slide_multi_exposure != previous_slide_exposure
            || self.roll_settings.independent_rgb != previous_settings.independent_rgb
            || self.roll_settings.adaptive_exposure != previous_settings.adaptive_exposure
            || self.roll_settings.rgb_only != previous_settings.rgb_only
        {
            self.remember_save_preferences();
        } else if lock_changed || previous_settings != self.roll_settings {
            self.sync_project();
        }

        let settings = self
            .frames
            .get(self.active)
            .filter(|_| self.edit_frame && self.review.is_none())
            .map_or(&self.roll_settings, |frame| &frame.settings)
            .clone();
        if !archived
            && self.frames.iter().any(|frame| {
                frame.queued
                    && !frame.awaiting_tiff()
                    && frame.settings != frame.queued_settings(&settings)
            })
            && ui
                .add_enabled(!self.busy, egui::Button::new("Apply settings to queue"))
                .on_hover_text("Each frame keeps its own focus, crop and strip position.")
                .clicked()
        {
            for frame in self
                .frames
                .iter_mut()
                .filter(|frame| frame.queued && !frame.awaiting_tiff())
            {
                frame.settings = frame.queued_settings(&settings);
            }
        }
    }

    pub(super) fn restore_slide_exposure(&mut self) {
        self.roll_settings.multi_exposure = self.slide_multi_exposure
            && self.can_multi_expose
            && self.roll_settings.supports_multi_exposure(self.film);
    }

    pub(super) fn apply_roll_changes(&mut self, previous: &Settings) {
        if &self.roll_settings != previous {
            for frame in self
                .frames
                .iter_mut()
                .filter(|frame| !frame.awaiting_tiff())
            {
                frame
                    .settings
                    .inherit_changes(previous, &self.roll_settings);
            }
        }
    }

    pub(super) fn has_strip_work(&self) -> bool {
        let batch_in_progress = self.frames.iter().any(|frame| frame.saved.is_some())
            && self.frames.iter().any(|frame| frame.queued);
        batch_in_progress
            || self.frames.iter().any(|frame| {
                frame.awaiting_tiff()
                    || (frame.saved.is_none()
                        && (!frame.queued
                            || frame.crop != preview::FULL
                            || frame.focus.is_some()
                            || frame
                                .offset
                                .as_ref()
                                .is_some_and(|offset| offset.requested != 0)
                            || frame.settings != self.roll_settings))
            })
    }
}

pub(super) fn film_name(film: Film) -> &'static str {
    match film {
        Film::Positive => "Colour positive",
        Film::Negative => "Colour negative",
        Film::Kodachrome => "Kodachrome",
        Film::MonochromeNegative => "Black and white negative",
    }
}

pub(super) fn ice_name(mode: Option<Mode>) -> &'static str {
    mode.map_or("Off", Mode::name)
}

pub(super) const TIFF_GAMMA_HELP: &str = "2.2 lifts midtones. 1.0 is linear. DNG is always linear.";

const BW_ICE_HELP: &str = "ICE can mistake silver for dust. For C-41 B&W film such as Ilford XP2 Super, leave Silver B&W unchecked.";

// Imported scans have no film selection until the user chooses one.
pub(super) fn film_choices(ui: &mut Ui, film: Option<Film>, width: f32) -> Option<Film> {
    let mut negative = film.map(Film::is_negative);
    ui.allocate_ui_with_layout(
        vec2(width, ui.spacing().interact_size.y + 6.),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.scope(|ui| {
                ui.spacing_mut().button_padding.y = ui.spacing().button_padding.y.min(2.);
                // Reserve the checkbox width even before an imported scan has a film type.
                let button_width = width - 106.;
                ui.set_width(button_width);
                ui.spacing_mut().combo_width = button_width;
                capture_choices(
                    ui,
                    &mut negative,
                    [
                        (Some(true), "Negative", "Colour or black and white negative"),
                        (
                            Some(false),
                            "Slide",
                            "Positive film, including E-6 and Kodachrome",
                        ),
                    ],
                );
            });
            let (standard, variant, label, hint) = if negative? {
                (
                    Film::Negative,
                    Film::MonochromeNegative,
                    "Silver B&W",
                    BW_ICE_HELP,
                )
            } else {
                (
                    Film::Positive,
                    Film::Kodachrome,
                    "Kodachrome",
                    "Kodachrome needs different metering. ICE stays off to protect fine detail.",
                )
            };
            let mut checked = film == Some(variant);
            ui.checkbox(&mut checked, label).on_hover_text(hint);
            Some(if checked { variant } else { standard })
        },
    )
    .inner
}

pub(super) fn resolution_control(ui: &mut Ui, dpi: &mut u16, choices: &[u16]) {
    ui.label("Resolution");
    egui::ComboBox::from_id_salt("dpi")
        .selected_text(format!("{dpi} dpi"))
        .height(280.0)
        .show_ui(ui, |ui| {
            for &value in choices {
                ui.selectable_value(dpi, value, format!("{value} dpi"));
            }
        });
    ui.end_row();
}

pub(super) fn sampling_controls(ui: &mut Ui, samples: &mut u8) {
    ui.label("Multisampling")
        .on_hover_text("More readings reduce scanner noise but take longer. Previews use 1×.");
    capture_choices(
        ui,
        samples,
        [
            (1, "1×", "One reading per line. Fastest."),
            (2, "2×", "Average two readings per line."),
            (4, "4×", "Average four readings per line."),
            (8, "8×", "Average eight readings per line."),
            (16, "16×", "Average sixteen readings per line. Slowest."),
        ],
    );
    ui.end_row();
}

pub(super) fn two_line_control(ui: &mut Ui, preference: &mut bool, dpi: u16, samples: u8) {
    let available = scanner::supports_two_line(dpi, samples);
    let mut enabled = available && *preference;
    if ui
        .add_enabled(available, egui::Checkbox::new(&mut enabled, "Two-line readout"))
        .on_hover_text("Faster scans on the LS-5000 with SA-21. Keep the same readout for repeat scans to preserve framing.")
        .on_disabled_hover_text("Requires 4000 dpi and 1× sampling.")
        .changed()
    {
        *preference = enabled;
    }
}

pub(super) fn independent_rgb_control(ui: &mut Ui, enabled: &mut bool) {
    ui.checkbox(enabled, "Independent RGB")
        .on_hover_text("Experimental · Meter slide colours separately. Can shift colour balance. Locked or reused exposures take priority.");
}

pub(super) fn dual_exposure_control(
    ui: &mut Ui,
    preference: &mut bool,
    adaptive: &mut bool,
    available: bool,
) -> bool {
    let mut active = available && *preference;
    let changed = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        let toggle = ui.add_enabled(available, egui::Checkbox::new(&mut active, "Dual exposure"))
            .on_hover_text("Merge two scans for cleaner slide shadows. Infrared comes from the first pass.")
            .on_disabled_hover_text("Requires a slide or Kodachrome at 4000 dpi and 1×.")
            .changed();
        let mut selected = false;
        for (auto, name, text) in [
            (false, "+2 EV", "Always request a second pass at four times the exposure."),
            (true, "Adaptive", "Experimental · Choose +1 EV, +2 EV or a single pass from the slide’s shadows."),
        ] {
            if ui.add_enabled(available, egui::Button::selectable(active && *adaptive == auto, name))
                .on_hover_text(text)
                .on_disabled_hover_text("Requires a slide or Kodachrome at 4000 dpi and 1×.")
                .clicked() {
                active = true;
                *adaptive = auto;
                selected = true;
            }
        }
        toggle || selected
    }).inner;
    if changed {
        *preference = active;
    }
    changed
}

pub(super) fn capture_channels(
    ui: &mut Ui,
    film: Film,
    output: Output,
    rgb_only: &mut bool,
    ice: &mut Option<Mode>,
    dpi: u16,
    compact: bool,
) {
    if output != Output::TiffOnly {
        ui.label("DNG channels");
        let previous = *rgb_only;
        capture_choices(
            ui,
            rgb_only,
            [
                (
                    true,
                    "RGB only",
                    "Skip infrared. Later ICE requires a rescan.",
                ),
                (
                    false,
                    "RGB + IR",
                    "Keep infrared for dust removal, even with ICE off.",
                ),
            ],
        );
        if *rgb_only && !previous {
            *ice = None;
        }
        ui.end_row();
    }
    ui.label("Digital ICE")
        .on_hover_text("Removes dust in previews and TIFFs. DNG samples stay unchanged.");
    if let Some(reason) = film.ls5000_ice_warning() {
        let short = if film == Film::Kodachrome {
            "Can blur fine detail"
        } else {
            "Silver B&W"
        };
        ui.horizontal(|ui| {
            ui.set_min_height(ui.spacing().interact_size.y + 6.);
            ui.colored_label(
                MUTED,
                format!("Off · {}", if compact { short } else { reason }),
            )
            .on_hover_text(if film == Film::MonochromeNegative {
                BW_ICE_HELP
            } else {
                reason
            });
        });
    } else {
        let off = if output == Output::TiffOnly || *rgb_only {
            "Scan RGB only and skip infrared."
        } else {
            "Keep infrared in the DNG and skip dust removal."
        };
        let hybrid = dpi == 4000;
        *ice = ice.map(|mode| mode.at_resolution(dpi));
        let previous = *ice;
        capture_segments(
            ui,
            ice,
            [
                (None, "Off", off, true),
                (
                    Some(Mode::Normal),
                    "Normal",
                    "Enable infrared and remove dust and scratches.",
                    true,
                ),
                (
                    Some(Mode::Fine),
                    "Fine",
                    "Enable infrared and remove dust with less detail boost.",
                    true,
                ),
                (
                    Some(Mode::Hybrid),
                    "Hybrid",
                    if hybrid {
                        "Experimental thin scratch repair at 4000 dpi. Scanner previews use Normal."
                    } else {
                        "Hybrid requires 4000 dpi."
                    },
                    hybrid,
                ),
            ],
        );
        if *ice != previous && ice.is_some() {
            *rgb_only = false;
        }
    }
    ui.end_row();
}

pub(super) fn capture_choices<T: PartialEq, const N: usize>(
    ui: &mut Ui,
    selected: &mut T,
    choices: [(T, &str, &str); N],
) {
    capture_segments(
        ui,
        selected,
        choices.map(|(value, label, hint)| (value, label, hint, true)),
    );
}

fn capture_segments<T: PartialEq, const N: usize>(
    ui: &mut Ui,
    selected: &mut T,
    choices: [(T, &str, &str, bool); N],
) {
    let gap = 2.0;
    let margin = 2;
    let width = ui.spacing().combo_width - 2.0 * margin as f32;
    // Share spare space evenly. Off and Fine need less room than Normal and Hybrid.
    let font = egui::TextStyle::Button.resolve(ui.style());
    let labels = choices.each_ref().map(|(_, text, _, _)| {
        ui.painter()
            .layout_no_wrap((*text).into(), font.clone(), TEXT)
            .size()
            .x
            .ceil()
    });
    let extra = ((width - gap * (N - 1) as f32 - labels.iter().sum::<f32>()) / N as f32).floor();
    Frame::new()
        .fill(CANVAS)
        .corner_radius(7)
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.spacing_mut().button_padding.x = 3.0;
                for ((value, label, hint, enabled), label_width) in choices.into_iter().zip(labels)
                {
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::selectable(*selected == value, label)
                                .min_size(vec2(
                                    label_width + extra,
                                    ui.spacing().interact_size.y + 2.0,
                                ))
                                .corner_radius(5),
                        )
                        .on_hover_text(hint)
                        .on_disabled_hover_text(hint)
                        .clicked()
                    {
                        *selected = value;
                    }
                }
            });
        });
}

pub(super) fn ice_options(ui: &mut Ui, selected: &mut Option<Quality>) {
    for quality in [None, Some(Quality::Normal), Some(Quality::Fine)] {
        ui.selectable_value(selected, quality, ice_name(quality.map(Mode::from)));
    }
}

pub(super) fn gamma_options(ui: &mut Ui, selected: &mut TiffGamma) {
    ui.selectable_value(selected, TiffGamma::Gamma22, "2.2");
    ui.selectable_value(selected, TiffGamma::Linear, "1.0 · Linear");
}

pub(super) fn focus_controls(
    ui: &mut Ui,
    mode: &mut FocusMode,
    range: Option<[u16; 2]>,
    last_position: Option<u16>,
    autofocus: bool,
) {
    let label = match mode {
        FocusMode::Auto if !autofocus => "Hold",
        FocusMode::Auto => "Autofocus",
        FocusMode::Hold => "Hold",
        FocusMode::Manual(_) => "Manual",
    };
    egui::ComboBox::from_id_salt("focus-mode")
        .selected_text(label)
        .show_ui(ui, |ui| {
            ui.add_enabled_ui(autofocus, |ui| {
                ui.selectable_value(mode, FocusMode::Auto, "Autofocus");
            })
            .response
            .on_disabled_hover_text("Scanner autofocus unavailable. The lens stays in place.");
            ui.selectable_value(mode, FocusMode::Hold, "Hold");
            if let Some([start, end]) = range {
                let current = match *mode {
                    FocusMode::Manual(position) => position,
                    _ => last_position
                        .unwrap_or(start.midpoint(end))
                        .clamp(start, end),
                };
                ui.selectable_value(mode, FocusMode::Manual(current), "Manual");
            }
        });
    if let (FocusMode::Manual(position), Some([start, end])) = (mode, range) {
        ui.add(egui::Slider::new(position, start..=end))
            .on_hover_text("Lens position");
    }
}
