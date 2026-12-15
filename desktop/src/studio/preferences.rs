use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    find_frames: bool,
    autofocus: bool,
    preview: bool,
    channels: Channels,
    focus: PreviewFocus,
    samples: Option<u8>,
    pub batch_log: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum PreviewFocus {
    #[default]
    Capture,
    Auto,
    Hold,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Channels {
    #[default]
    Capture,
    Rgb,
    Infrared,
    Normal,
    Fine,
}

impl Channels {
    fn label(self) -> &'static str {
        match self {
            Self::Capture => "Match capture",
            Self::Rgb => "RGB only",
            Self::Infrared => "RGB + IR",
            Self::Normal => "RGB + IR · Normal ICE",
            Self::Fine => "RGB + IR · Fine ICE",
        }
    }
}

impl Desktop {
    pub(crate) fn auto_find_strip(&self) -> bool {
        self.studio.journal.data.preferences.find_frames
            && !self.manual_mount
            && self
                .connected
                .as_ref()
                .is_some_and(|info| info.strip_feeder)
    }

    // Run after discovery and any restored positioning commands. A poll
    // never starts a final scan, and no action survives a cancellation.
    pub(crate) fn finish_insertion(&mut self) {
        if self.busy || !std::mem::take(&mut self.studio.insertion_pending) {
            return;
        }
        if self.frames.is_empty()
            || self.error
            || self.closing
            || self.roll_view.pending.is_some()
            || self.review.is_some()
            || self.roll_view.open
            || self.calibration.open
            || self.new_roll.is_some()
            || self.confirm_strip_action.is_some()
            || self.frames[self.active].awaiting_tiff()
        {
            return;
        }
        let prefs = self.studio.journal.data.preferences;
        let focus = prefs.autofocus
            && self
                .connected
                .as_ref()
                .is_some_and(|info| info.can_autofocus)
            && self.frames[self.active].settings.focus_mode == FocusMode::Auto;
        if prefs.preview {
            self.start_preview(false, Some(focus));
        } else if focus {
            let job = self.frames[self.active].job(self.active);
            self.send(Command::Autofocus(job), "Focusing…");
        }
    }

    pub(crate) fn start_preview(&mut self, mut infrared: bool, focus_on_insert: Option<bool>) {
        let prefs = self.studio.journal.data.preferences;
        let mut job = self.frames[self.active].job(self.active);
        let settings = &mut job.settings;
        settings.samples = prefs
            .samples
            .filter(|n| self.can_multisample && matches!(n, 2 | 4 | 8 | 16))
            .unwrap_or(1);
        if prefs.channels != Channels::Capture {
            settings.ice = match prefs.channels {
                Channels::Normal => Some(Mode::Normal),
                Channels::Fine => Some(Mode::Fine),
                _ => None,
            }
            .filter(|_| self.film.ls5000_ice_warning().is_none());
            settings.rgb_only = prefs.channels == Channels::Rgb;
            infrared |= !settings.rgb_only;
        }
        if !matches!(settings.focus_mode, FocusMode::Manual(_)) {
            settings.focus_mode = match (focus_on_insert, prefs.focus) {
                _ if !self.autofocus_available() => FocusMode::Hold,
                (Some(true), _) | (None, PreviewFocus::Auto) => FocusMode::Auto,
                (Some(false), _) | (None, PreviewFocus::Hold) => FocusMode::Hold,
                (None, PreviewFocus::Capture) => settings.focus_mode,
            };
        }
        self.send(
            Command::Preview {
                job,
                output: self.output,
                infrared,
            },
            "Starting preview…",
        );
    }

    pub(super) fn scanner_preferences_window(&mut self, ctx: &egui::Context) {
        if !self.studio.show_preferences {
            return;
        }
        let journal = &mut self.studio.journal;
        let prefs = &mut journal.data.preferences;
        let previous = *prefs;
        let manual = self.manual_mount;
        let feeder = self
            .connected
            .as_ref()
            .is_some_and(|info| info.strip_feeder)
            && !manual;
        let focus = self
            .connected
            .as_ref()
            .is_some_and(|info| info.can_autofocus);
        let modal = egui::Modal::new(egui::Id::unique("scanner-preferences")).show(ctx, |ui| {
            ui.set_width(374.);
            ui.heading("Scanner settings");
            ui.add_space(8.);
            ui.strong("On insertion");
            if feeder {
                ui.checkbox(&mut prefs.find_frames, "Find frames automatically");
            }
            ui.add_enabled_ui(manual || (feeder && prefs.find_frames), |ui| {
                ui.add_enabled(
                    focus,
                    egui::Checkbox::new(&mut prefs.autofocus, "Autofocus on insertion"),
                )
                .on_hover_text("Uses the selected point. Manual and held focus stay unchanged.")
                .on_disabled_hover_text(
                    "Requires scanner autofocus and automatic frame detection.",
                );
                ui.checkbox(&mut prefs.preview, "Preview on insertion");
            });
            ui.weak(if manual {
                "Applies to the inserted slide or holder."
            } else if feeder {
                "Applies to the first selected frame. Scanning stays manual."
            } else {
                "Automatic insertion requires a strip feeder or manual mount."
            });
            ui.add_space(6.);
            ui.separator();
            ui.strong("Preview");
            egui::Grid::new("preview-settings")
                .min_col_width(105.)
                .spacing([12., 6.])
                .show(ui, |ui| {
                    ui.label("Channels");
                    egui::ComboBox::from_id_salt("channels")
                        .width(220.)
                        .selected_text(prefs.channels.label())
                        .show_ui(ui, |ui| {
                            for choice in [
                                Channels::Capture,
                                Channels::Rgb,
                                Channels::Infrared,
                                Channels::Normal,
                                Channels::Fine,
                            ] {
                                ui.selectable_value(&mut prefs.channels, choice, choice.label());
                            }
                        });
                    ui.end_row();
                    ui.label("Focus");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut prefs.focus, PreviewFocus::Capture, "Match");
                        ui.add_enabled_ui(focus, |ui| {
                            ui.selectable_value(&mut prefs.focus, PreviewFocus::Auto, "Auto");
                        });
                        ui.selectable_value(&mut prefs.focus, PreviewFocus::Hold, "Hold");
                    });
                    ui.end_row();
                    ui.label("Samples");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut prefs.samples, None, "1×");
                        ui.add_enabled_ui(self.can_multisample, |ui| {
                            for n in [2, 4, 8, 16] {
                                ui.selectable_value(&mut prefs.samples, Some(n), format!("{n}×"));
                            }
                        });
                    });
                    ui.end_row();
                });
            if self.film.ls5000_ice_warning().is_some() {
                ui.weak("ICE is off for this film type.");
            }
            ui.add_space(6.);
            ui.separator();
            ui.checkbox(&mut prefs.batch_log, "Save a scan log in the roll folder");
            ui.add_space(6.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(action_button("Done")).clicked() {
                    ui.close();
                }
            });
        });
        if previous != *prefs {
            journal.save();
        }
        if modal.should_close() {
            self.studio.show_preferences = false;
        }
    }
}

#[cfg(test)]
mod tests;
