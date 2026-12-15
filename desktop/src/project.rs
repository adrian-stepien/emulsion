//! A roll lives in its folder. Its settings contain no absolute paths, device
//! identifiers, temporary exposure readings or frame-specific adjustments.
use super::*;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
};

const FILE: &str = ".emulsion.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    version: u8,
    #[serde(with = "save_preferences::FilmType")]
    film: Film,
    pub output: Output,
    #[serde(default)]
    pub rgb_only: bool,
    pub layout: roll::Layout,
    pub prefix: String,
    number_from: String,
    linear_tiff: bool,
    pub lock_exposure: bool,
    #[serde(with = "studio::quality", rename = "ice_fine")]
    ice: Option<Mode>,
    dpi: u16,
    samples: u8,
    multi_exposure: bool,
    #[serde(default)]
    adaptive_exposure: bool,
    #[serde(default)]
    independent_rgb: bool,
    two_line: bool,
    higher_preview: bool,
}

pub(super) struct Active {
    pub folder: PathBuf,
    saved: Project,
}

impl Project {
    fn current(app: &Desktop) -> Self {
        let settings = &app.roll_settings;
        Self {
            version: 1,
            film: app.film,
            output: app.output,
            rgb_only: settings.rgb_only,
            layout: app.layout,
            prefix: app.prefix.trim().to_owned(),
            number_from: app.number_from.trim().to_owned(),
            linear_tiff: app.gamma == TiffGamma::Linear,
            lock_exposure: app.lock_exposure,
            ice: settings
                .ice
                .filter(|_| app.film.ls5000_ice_warning().is_none()),
            dpi: settings.dpi,
            samples: settings.samples,
            multi_exposure: app.slide_multi_exposure,
            adaptive_exposure: settings.adaptive_exposure,
            independent_rgb: settings.independent_rgb,
            two_line: settings.two_line,
            higher_preview: settings.use_scan_dpi_for_preview,
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported roll settings version.");
        ensure!(
            scan_prefix(&self.prefix).is_some() && !self.prefix.contains(['/', '\\']),
            "Enter a file prefix without folder separators."
        );
        ensure!(
            scan_number_from(&self.number_from).is_ok(),
            "Use a positive number or leave Number from blank."
        );
        ensure!(
            self.dpi > 0 && matches!(self.samples, 1 | 2 | 4 | 8 | 16),
            "Invalid capture settings."
        );
        Ok(())
    }

    pub fn read(folder: &Path) -> Result<Option<Self>> {
        let path = folder.join(FILE);
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(meta) => ensure!(
                meta.is_file() && meta.len() <= 64 * 1024,
                "Invalid roll settings file."
            ),
        }
        let settings: Self = serde_json::from_slice(&fs::read(&path)?)
            .context("Cannot read .emulsion.json. Check this roll or choose another folder.")?;
        settings.validate()?;
        Ok(Some(settings))
    }

    fn write(&self, folder: &Path, previous: Option<&Self>) -> Result<()> {
        self.validate()?;
        ensure!(folder.is_dir(), "Choose an available roll folder.");
        ensure!(
            Self::read(folder)?.as_ref() == previous,
            "Roll settings changed on disk. Reopen Roll setup."
        );
        if previous == Some(self) {
            return Ok(());
        }
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.write_all(b"\n")?;
        temp.as_file().sync_all()?;
        let path = folder.join(FILE);
        if previous.is_some() {
            temp.persist(path)?;
        } else {
            temp.persist_noclobber(path)?;
        }
        Ok(())
    }

    fn apply(&self, app: &mut Desktop) {
        let previous = app.roll_settings.clone();
        app.layout = self.layout;
        app.output = self.output;
        app.gamma = if self.linear_tiff {
            TiffGamma::Linear
        } else {
            TiffGamma::Gamma22
        };
        app.prefix = self.prefix.clone();
        app.number_from = self.number_from.clone();
        app.lock_exposure = self.lock_exposure;
        app.film = self.film;
        let settings = &mut app.roll_settings;
        settings.rgb_only = self.rgb_only;
        settings.ice = self
            .ice
            .filter(|_| self.film.ls5000_ice_warning().is_none());
        settings.dpi = if app.connected.is_none() || app.resolutions.contains(&self.dpi) {
            self.dpi
        } else {
            app.optical_dpi
        };
        settings.check_ice_resolution();
        settings.samples = if app.can_multisample { self.samples } else { 1 };
        settings.two_line = self.two_line;
        settings.adaptive_exposure = self.adaptive_exposure;
        settings.independent_rgb = self.independent_rgb;
        settings.use_scan_dpi_for_preview = self.higher_preview;
        app.slide_multi_exposure = self.multi_exposure;
        app.restore_slide_exposure();
        app.apply_roll_changes(&previous);
    }
}

pub(super) struct NewRoll {
    pub folder: Option<PathBuf>,
    pub settings: Project,
    existing: Option<Project>,
    error: Option<String>,
    preview: Option<output_path::NextOutput>,
    clear_strip: bool,
    new_roll: bool,
}

impl NewRoll {
    fn select(&mut self, folder: PathBuf) {
        let was_existing = self.existing.take().is_some();
        self.error = None;
        self.clear_strip = false;
        match Project::read(&folder) {
            Ok(Some(project)) => {
                self.settings = project.clone();
                self.existing = Some(project);
            }
            Ok(None) => {
                self.settings.number_from.clear();
                if was_existing {
                    self.settings.two_line = Settings::default().two_line;
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.folder = Some(folder);
    }

    fn preview(&mut self, ui: &mut Ui) {
        let project = &self.settings;
        let folder = self.folder.as_deref();
        let naming = folder.and_then(|root| {
            Some(ScanNaming {
                basename: root.join(scan_prefix(&project.prefix)?),
                number_from: scan_number_from(&project.number_from).ok()?,
                layout: project.layout,
            })
        });
        let result = self
            .preview
            .get_or_insert_with(|| output_path::NextOutput::start(ui.ctx().clone()))
            .read(naming, ui.input(|i| i.focused));
        let sample = project.layout.master(
            Path::new(""),
            &format!(
                "{}_{}.dng",
                project.prefix,
                scan_number_from(&project.number_from)
                    .ok()
                    .flatten()
                    .map_or(1, NonZeroUsize::get)
            ),
        );
        let (title, master) = match result {
            Some(Ok(path)) => (
                "Next",
                path.strip_prefix(folder.unwrap_or(Path::new("")))
                    .unwrap_or(path),
            ),
            _ => ("Example", sample.as_path()),
        };
        Frame::new()
            .fill(CANVAS)
            .inner_margin(10)
            .corner_radius(6)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height(36.);
                ui.horizontal(|ui| {
                    ui.colored_label(MUTED, title);
                    ui.add_space(10.);
                    ui.vertical(|ui| {
                        for (show, path) in [
                            (project.output != Output::TiffOnly, master.to_owned()),
                            (
                                project.output != Output::MasterOnly,
                                roll::tiff_path(master),
                            ),
                        ] {
                            if show {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(path.display().to_string())
                                            .monospace()
                                            .color(ACCENT),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(
                                    folder
                                        .unwrap_or(Path::new(""))
                                        .join(&path)
                                        .display()
                                        .to_string(),
                                );
                            }
                        }
                    });
                });
            });
    }
}

impl Desktop {
    pub(super) fn load_project(&mut self) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        match Project::read(&folder) {
            Ok(Some(saved)) => {
                saved.apply(self);
                self.project = Some(Active { folder, saved });
            }
            Ok(None) => self.project = None,
            Err(e) => {
                self.folder = None;
                self.error = true;
                self.status = format!("Could not open roll. {e}");
            }
        }
    }

    pub(super) fn sync_project(&mut self) -> bool {
        let Some(active) = &self.project else {
            return true;
        };
        if self.folder.as_ref() != Some(&active.folder) {
            return true;
        }
        let next = Project::current(self);
        if next == active.saved {
            return true;
        }
        if let Err(e) = next.write(&active.folder, Some(&active.saved)) {
            self.status = format!("Could not save roll settings. {e}");
            self.error = true;
            return false;
        }
        self.project.as_mut().unwrap().saved = next;
        true
    }

    pub(super) fn begin_roll_setup(&mut self, folder: Option<PathBuf>) {
        let mut draft = NewRoll {
            settings: Project::current(self),
            folder: None,
            existing: None,
            error: None,
            preview: None,
            clear_strip: false,
            new_roll: folder.is_none(),
        };
        // A previous roll may have been scanned with a different readout.
        // Selecting an existing folder will restore its own choice below.
        if draft.new_roll || self.project.is_some() {
            draft.settings.two_line = Settings::default().two_line;
        }
        if let Some(path) = folder {
            draft.select(path);
            if draft.folder == self.folder && draft.existing.is_none() {
                draft.settings.number_from = self.number_from.clone();
            }
        } else {
            draft.settings.number_from.clear();
        }
        self.new_roll = Some(draft);
    }

    fn commit_roll(&mut self, draft: &NewRoll, editing: bool) -> Result<()> {
        let folder = draft.folder.as_ref().context("Choose a roll folder.")?;
        let mut settings = draft.settings.clone();
        if settings.film.ls5000_ice_warning().is_some() {
            settings.ice = None;
        }
        settings.prefix = settings.prefix.trim().to_owned();
        settings.number_from = settings.number_from.trim().to_owned();
        let change_film = self.film != settings.film;
        ensure!(
            !change_film || self.frames.is_empty() || draft.clear_strip,
            "Confirm the film type change."
        );
        settings.write(folder, draft.existing.as_ref())?;
        self.close_review();
        if self.connected.is_some() {
            if !editing || change_film {
                self.send(Command::StartNewRoll, "Starting roll…");
            } else if self.lock_exposure && !settings.lock_exposure {
                self.send(Command::ClearRollExposure, "Unlocking exposure…");
            }
        }
        if change_film {
            self.clear_filmstrip();
            self.mount_loaded = None;
        }
        self.roll_view.sync(&self.frames);
        self.folder = Some(folder.clone());
        settings.apply(self);
        self.project = Some(Active {
            folder: folder.clone(),
            saved: settings,
        });
        self.studio.recent(folder);
        if !self.busy {
            self.status = "Roll settings saved".to_owned();
            self.error = false;
        }
        self.remember_save_preferences();
        self.sync_roll_view();
        Ok(())
    }
}

pub(super) fn layout_choices(ui: &mut Ui, layout: &mut roll::Layout) {
    capture_choices(
        ui,
        layout,
        [
            (
                roll::Layout::Split,
                "Subfolders",
                "Use DNG/ and TIFF/. Only folders needed for this output are created.",
            ),
            (
                roll::Layout::Flat,
                "Roll folder",
                "Save files directly in the roll folder.",
            ),
        ],
    );
}

impl Desktop {
    pub(super) fn new_roll_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.new_roll.take() else {
            return;
        };
        let queued = self.frames.iter().any(|f| f.queued && !f.awaiting_tiff());
        let pending = self.frames.iter().any(FilmFrame::awaiting_tiff);
        // Keep the resolution popup above the modal, including on a second opening.
        let id = egui::Id::unique("new-roll");
        let modal =
            egui::Modal::new(id).area(egui::Modal::default_area(id).order(egui::Order::Middle));
        let opening = ctx.memory(|memory| memory.top_modal_layer() != Some(modal.area.layer()));
        let mut editing = false;
        let dialog = modal.show(ctx, |ui| {
            ui.set_width(454.);
            let compact = ctx.content_rect().height() < 700.;
            let gap = if compact { 4. } else { 6. };
            ui.spacing_mut().item_spacing.y = gap;
            ui.spacing_mut().button_padding.y = if compact { 3. } else { 4. };
            ui.spacing_mut().combo_width = 334.;
            editing = !draft.new_roll
                && draft.existing.is_some()
                && draft.folder == self.folder
                && self
                    .project
                    .as_ref()
                    .is_some_and(|p| Some(&p.folder) == draft.folder.as_ref());
            let (title, submit) = if editing {
                ("Roll settings", "Save changes")
            } else if draft.existing.is_some() {
                ("Resume roll", "Resume roll")
            } else {
                ("New roll", "Start roll")
            };
            ui.heading(title);
            let mut picked = draft.folder.clone();
            if Self::output_folder(ui, &mut picked, ui.available_width(), true)
                && let Some(folder) = picked
            {
                draft.select(folder);
            }
            ui.separator();
            let settings = &mut draft.settings;
            egui::Grid::new("roll-setup-settings")
                .num_columns(2)
                .min_col_width(110.)
                .spacing(vec2(8., gap))
                .show(ui, |ui| {
                    ui.label("Film");
                    if let Some(film) =
                        film_choices(ui, Some(settings.film), ui.spacing().combo_width)
                    {
                        settings.film = film;
                    }
                    ui.end_row();
                    resolution_control(ui, &mut settings.dpi, &self.resolutions);
                    if self.can_multisample {
                        sampling_controls(ui, &mut settings.samples);
                    }
                    capture_channels(
                        ui,
                        settings.film,
                        settings.output,
                        &mut settings.rgb_only,
                        &mut settings.ice,
                        settings.dpi,
                        false,
                    );
                    if self.can_scan_two_lines || self.connected.is_none() {
                        ui.label("Readout");
                        two_line_control(
                            ui,
                            &mut settings.two_line,
                            settings.dpi,
                            settings.samples,
                        );
                        ui.end_row();
                    }
                    ui.label("Exposure");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 24.;
                        ui.checkbox(&mut settings.lock_exposure, "Lock across roll")
                            .on_hover_text("Use the first frame’s exposure for the entire roll.");
                        if !settings.film.is_negative()
                            && (self.can_multi_expose || self.connected.is_none())
                        {
                            independent_rgb_control(ui, &mut settings.independent_rgb);
                        }
                    });
                    ui.end_row();
                    if self.can_multi_expose || self.connected.is_none() {
                        ui.label("Passes");
                        let available = scanner::supports_multi_exposure(
                            settings.film,
                            settings.dpi,
                            settings.samples,
                        );
                        dual_exposure_control(
                            ui,
                            &mut settings.multi_exposure,
                            &mut settings.adaptive_exposure,
                            available,
                        );
                        ui.end_row();
                    }
                });
            ui.separator();
            egui::Grid::new("roll-setup-output")
                .num_columns(2)
                .min_col_width(110.)
                .spacing(vec2(8., gap))
                .show(ui, |ui| {
                    ui.label("Save");
                    capture_choices(
                        ui,
                        &mut settings.output,
                        [
                            (
                                Output::MasterAndTiff,
                                "DNG + TIFF",
                                "Keep the full DNG and a processed TIFF.",
                            ),
                            (
                                Output::MasterOnly,
                                "DNG only",
                                "Save the full frame. Export TIFFs later.",
                            ),
                            (
                                Output::TiffOnly,
                                "TIFF only",
                                "Save a 16-bit TIFF without a DNG master.",
                            ),
                        ],
                    );
                    ui.end_row();
                    ui.label("Location");
                    layout_choices(ui, &mut settings.layout);
                    ui.end_row();
                    ui.label("TIFF gamma").on_hover_text(TIFF_GAMMA_HELP);
                    capture_choices(
                        ui,
                        &mut settings.linear_tiff,
                        [
                            (false, "2.2", "Gamma 2.2, original film polarity."),
                            (true, "1.0 · Linear", "Linear RGB, original film polarity."),
                        ],
                    );
                    ui.end_row();
                    ui.label("File prefix");
                    let prefix = ui.add(
                        egui::TextEdit::singleline(&mut settings.prefix)
                            .desired_width(ui.spacing().combo_width - 10.),
                    );
                    if opening {
                        prefix.request_focus();
                    }
                    ui.end_row();
                    ui.label("Number from");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut settings.number_from)
                                .hint_text("Auto")
                                .desired_width(77.),
                        );
                        ui.label(
                            RichText::new("Skip existing numbers")
                                .color(MUTED)
                                .size(12.),
                        );
                    });
                    ui.end_row();
                });
            ui.add_space(2.);
            let invalid = settings.validate().err();
            let change_film = self.film != settings.film && !self.frames.is_empty();
            let note = match settings.output {
                Output::TiffOnly
                    if settings.ice.is_none() || settings.film.ls5000_ice_warning().is_some() =>
                {
                    "16-bit RGB only · No infrared scan."
                }
                Output::TiffOnly => "16-bit TIFF with ICE · No DNG master.",
                _ if settings.rgb_only => "Linear 16-bit DNG · No infrared or later ICE.",
                Output::MasterOnly => "Linear 16-bit DNG with infrared · Export TIFFs later.",
                Output::MasterAndTiff => {
                    "Linear 16-bit DNG with infrared and a separate 16-bit TIFF."
                }
            };
            ui.label(
                RichText::new(note)
                    .size(13.)
                    .color(if settings.output == Output::TiffOnly {
                        WARNING
                    } else {
                        MUTED
                    }),
            );
            draft.preview(ui);
            let mut valid = invalid.is_none() && draft.folder.is_some() && draft.error.is_none();
            if let Some(error) = &draft.error {
                ui.colored_label(WARNING, error);
            } else if let Some(error) = invalid {
                ui.colored_label(WARNING, error.to_string());
            } else if change_film {
                if pending {
                    ui.colored_label(WARNING, "Finish pending TIFFs before changing film type.");
                    valid = false;
                } else {
                    ui.checkbox(
                        &mut draft.clear_strip,
                        "Clear previews and queue to change film type",
                    );
                    valid &= draft.clear_strip;
                }
            } else if queued && !editing {
                ui.label("Queued frames move to this roll. Exposure resets.");
            } else if editing {
                ui.colored_label(MUTED, "Changes apply to future scans only.");
            }
            if pending && !change_film {
                ui.label("Pending TIFFs stay in their original roll.");
            }
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let accept = ui
                    .add_enabled(valid && !self.busy, action_button(submit))
                    .on_hover_text("Save settings in this roll’s .emulsion.json.")
                    .on_disabled_hover_text("Choose a writable folder and check the settings.")
                    .clicked();
                let cancel = ui.button("Cancel").clicked();
                (accept, cancel)
            })
            .inner
        });
        if dialog.inner.0 {
            match self.commit_roll(&draft, editing) {
                Ok(()) => return,
                Err(error) => draft.error = Some(error.to_string()),
            }
        } else if dialog.inner.1 || dialog.should_close() {
            return;
        }
        self.new_roll = Some(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_settings_travel_with_the_folder_and_cancel_is_read_only() {
        let ctx = egui::Context::default();
        let mut app = Desktop::new(&ctx, Vec::new());
        let tmp = tempfile::tempdir().unwrap();
        let prefs = tmp.path().join("prefs/save.json");
        let folder = tmp.path().join("A");
        fs::create_dir(&folder).unwrap();
        app.load_save_preferences(Some(prefs.clone()));
        app.begin_roll_setup(Some(folder.clone()));
        let mut draft = app.new_roll.take().unwrap();
        assert!(!folder.join(FILE).exists());
        draft.settings.prefix = "Slide".into();
        draft.settings.number_from = "23".into();
        draft.settings.samples = 4;
        draft.settings.dpi = 2000;
        draft.settings.ice = Some(Mode::Fine);
        draft.settings.layout = roll::Layout::Flat;
        draft.settings.output = Output::TiffOnly;
        draft.settings.linear_tiff = true;
        draft.settings.lock_exposure = true;
        draft.settings.film = Film::Positive;
        app.commit_roll(&draft, false).unwrap();
        assert!(!app.busy);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let mut restarted = Desktop::new(&ctx, vec![]);
        restarted.load_save_preferences(Some(prefs));
        assert!(Project::current(&restarted) == draft.settings);
        restarted.output = Output::MasterOnly;
        restarted.roll_settings.ice = None;
        restarted.roll_settings.rgb_only = true;
        restarted.prefix = "Frame".into();
        restarted.remember_save_preferences();
        let saved = fs::read(folder.join(FILE)).unwrap();
        let moved = tmp.path().join("Moved");
        fs::rename(&folder, &moved).unwrap();
        let mut other = Desktop::new(&ctx, vec![]);
        other.review_scans(vec![moved.clone()]);
        assert!(other.new_roll.as_ref().unwrap().existing.is_some());
        assert!(!other.busy);
        other.new_roll = None;
        assert!(other.folder.is_none() && other.film == Film::Negative);
        assert_eq!(fs::read(moved.join(FILE)).unwrap(), saved);
        other.begin_roll_setup(Some(moved.clone()));
        let draft = other.new_roll.take().unwrap();
        other.commit_roll(&draft, false).unwrap();
        assert_eq!(other.folder, Some(moved));
        assert_eq!(other.prefix, "Frame");
        assert!(other.output == Output::MasterOnly && other.lock_exposure);
        assert!(other.roll_settings.rgb_only && other.roll_settings.ice.is_none());
        assert_eq!(other.roll_settings.samples, 4);
    }

    #[test]
    fn roll_ice_round_trips_hybrid_and_the_original_boolean_settings() {
        let ctx = egui::Context::default();
        let mut app = Desktop::new(&ctx, vec![]);
        for (mode, value) in [
            (None, serde_json::Value::Null),
            (Some(Mode::Normal), false.into()),
            (Some(Mode::Fine), true.into()),
            (Some(Mode::Hybrid), "Hybrid".into()),
        ] {
            app.roll_settings.ice = mode;
            let json = serde_json::to_value(Project::current(&app)).unwrap();
            assert_eq!(json["ice_fine"], value);
            let saved: Project = serde_json::from_value(json).unwrap();
            assert_eq!(saved.ice, mode);
        }
    }

    #[test]
    fn new_roll_defaults_to_two_lines_without_overriding_saved_rolls() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let prefs = dir.path().join("save.json");
        let old = dir.path().join("Existing");
        let new = dir.path().join("Next");
        fs::create_dir(&old).unwrap();
        let mut app = Desktop::new(&ctx, vec![]);
        app.load_save_preferences(Some(prefs.clone()));
        app.begin_roll_setup(Some(old.clone()));
        let mut draft = app.new_roll.take().unwrap();
        assert!(draft.settings.two_line);
        draft.settings.two_line = false;
        app.commit_roll(&draft, false).unwrap();

        let mut reopened = Desktop::new(&ctx, vec![]);
        reopened.load_save_preferences(Some(prefs));
        assert!(!reopened.roll_settings.two_line);
        reopened.begin_roll_setup(None);
        let mut draft = reopened.new_roll.take().unwrap();
        assert!(draft.settings.two_line);
        draft.select(old.clone());
        assert!(!draft.settings.two_line);
        draft.select(new);
        assert!(draft.settings.two_line);
        assert!(!Project::read(&old).unwrap().unwrap().two_line);
    }

    #[test]
    fn unknown_settings_and_existing_settings_cannot_be_overwritten_by_stale_drafts() {
        let ctx = egui::Context::default();
        let mut app = Desktop::new(&ctx, Vec::new());
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE);
        app.begin_roll_setup(Some(tmp.path().to_owned()));
        let draft = app.new_roll.take().unwrap();
        let mut saved = draft.settings.clone();
        saved.prefix = "A".into();
        saved.write(tmp.path(), None).unwrap();
        assert!(app.commit_roll(&draft, false).is_err());
        assert!(app.folder.is_none());
        assert!(Project::read(tmp.path()).unwrap() == Some(saved));
        fs::write(&path, b"{\"version\":999}").unwrap();
        assert!(Project::read(tmp.path()).is_err());
        assert!(app.commit_roll(&draft, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{\"version\":999}");
    }

    #[test]
    fn preparing_a_roll_creates_only_requested_directories() {
        for layout in [roll::Layout::Split, roll::Layout::Flat] {
            for output in [Output::MasterOnly, Output::TiffOnly, Output::MasterAndTiff] {
                let dir = tempfile::tempdir().unwrap();
                roll::prepare(dir.path(), output, layout).unwrap();
                assert_eq!(
                    dir.path().join("DNG").exists(),
                    layout == roll::Layout::Split && output != Output::TiffOnly
                );
                assert_eq!(
                    dir.path().join("TIFF").exists(),
                    layout == roll::Layout::Split && output != Output::MasterOnly
                );
                if layout == roll::Layout::Flat {
                    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
                }
            }
        }
    }
}
