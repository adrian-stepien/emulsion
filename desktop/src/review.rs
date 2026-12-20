use super::*;

impl Desktop {
    pub(super) fn choose_scans(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("Scans", &["dng", "tif", "tiff"]);
        if let Some(folder) = self
            .review
            .as_ref()
            .and_then(|review| review.path().parent())
            .or(self.folder.as_deref())
        {
            dialog = dialog.set_directory(folder);
        }
        if let Some(paths) = dialog.pick_files() {
            self.review_scans(paths);
        }
    }

    pub(super) fn review_scans(&mut self, mut paths: Vec<PathBuf>) {
        if paths.is_empty() || self.busy {
            return;
        }
        if let [folder] = paths.as_slice()
            && folder.is_dir()
        {
            if self.open_roll_library(folder) {
                return;
            }
            match roll::frames(folder) {
                Ok(files) if files.is_empty() => {
                    // An offline project may have no scans yet.
                    match project::Project::read(folder) {
                        Ok(None) => {
                            self.error = true;
                            self.status =
                                format!("No DNG or TIFF scans found in {}", folder.display());
                        }
                        Ok(Some(_)) | Err(_) => self.begin_roll_setup(Some(folder.clone())),
                    }
                    return;
                }
                Ok(files) => {
                    self.studio.recent(folder);
                    paths = files;
                }
                Err(error) => {
                    self.error = true;
                    self.status = format!("{error:#}");
                    return;
                }
            }
        }
        let scanner_view = match self.review.take() {
            Some(review) => review.scanner_view,
            None => ScannerView {
                zoom: self.zoom,
                pan: self.pan,
                actual_pixels: self.actual_pixels,
                show_ir: self.show_ir,
            },
        };
        self.review_streaks = streaks::History::default();
        self.review = Some(ScanReview {
            paths,
            index: 0,
            scanner_view,
            opened: None,
            previous_geometry: None,
            comparison_pan: None,
            before_ice: true,
            ice_update_stopped: false,
            ice_views: HashMap::new(),
            last_ice: None,
            nkscan_paths: Vec::new(),
            batch_ice: Mode::Normal,
            hdri_paths: Vec::new(),
            tiff_inputs: HashMap::new(),
            unreadable_hdri: Default::default(),
            hdri_settings: HashMap::new(),
            export_gamma: TiffGamma::default(),
        });
        self.show_ir = false;
        self.reset_view();
        self.open_review_scan(0, true);
    }

    pub(super) fn open_review_scan(&mut self, index: usize, new_selection: bool) {
        if self.busy {
            return;
        }
        if let Some(review) = &mut self.review
            && let Some(path) = review.paths.get(index).cloned()
        {
            review.remember_ice_view();
            review.index = index;
            review.previous_geometry = review.opened.take().map(|opened| opened.geometry);
            self.crop_drag = None;
            self.navigator_grab = None;
            let selection = if new_selection && review.paths.len() > 1 {
                review.paths.clone()
            } else {
                Vec::new()
            };
            self.send(Command::OpenScan { path, selection }, "Opening scan…");
        }
    }

    pub(super) fn close_review(&mut self) {
        let Some(review) = self.review.take() else {
            return;
        };
        self.exposure_view.close();
        self.error = false;
        self.status = if self.connected.is_some() {
            "Scanner ready"
        } else {
            "Scanner disconnected"
        }
        .into();
        self.reset_view();
        self.zoom = review.scanner_view.zoom;
        self.pan = review.scanner_view.pan;
        self.actual_pixels = review.scanner_view.actual_pixels;
        self.show_ir = review.scanner_view.show_ir;
    }

    pub(super) fn view_master(&mut self, path: Option<PathBuf>) {
        if path == self.viewed_master {
            return;
        }
        self.master_bounds = self
            .frames
            .get(self.active)
            .filter(|frame| path.is_some() && frame.master == path)
            .and_then(|frame| frame.bounds);
        self.viewed_master = path;
        self.master_images = None;
        self.master_ice = None;
        self.master_tiff = None;
        self.master_ice_pending = false;
        self.master_ice_error = None;
        self.master_error = None;
        self.focus_window = false;
        self.reset_view();
        if let Some(path) = &self.viewed_master
            && self
                .master_reader
                .requests
                .send(MasterRequest::Open(path.clone()))
                .is_err()
        {
            self.master_error = Some("The image reader stopped.".into());
        }
    }

    pub(super) fn review_ice_settings(&mut self, ui: &mut Ui, inline: bool) {
        let Some(review) = &mut self.review else {
            return;
        };
        if !review.current_is_hdri() {
            return;
        }
        let previous = review.ice_preview();
        if inline {
            ui.separator();
        }
        ui.add_enabled_ui(!self.busy, |ui| hdri_settings(ui, review));
        let current = review.ice_preview();
        if previous != current
            && let Some(opened) = &mut review.opened
        {
            review.ice_update_stopped = false;
            review.last_ice = None;
            self.error = false;
            if current.is_none() {
                review.before_ice = true;
            }
            if review.before_ice && opened.images.preview_ice.is_some() {
                opened.images.clear_ice();
                self.status = if current.is_some() {
                    "Select After ICE to refresh."
                } else {
                    "Showing the original scan."
                }
                .into();
            }
        }
        let ready = !self.busy
            && !self.show_ir
            && !review.before_ice
            && current.is_some()
            && review.last_ice == current
            && review
                .opened
                .as_ref()
                .is_some_and(|o| o.images.changes.is_some());
        repairs_button(ui, &mut self.studio.repairs, ready);
    }

    pub(super) fn saved_ice_controls(&mut self, ui: &mut Ui) {
        let (source, version, selected, saved, before, pending) = if let Some(review) = &self.review
        {
            let Some(opened) = &review.opened else { return };
            let (Some(mode), Some(version), Some(saved)) =
                (opened.nkscan_ice, opened.scan_version, opened.saved_tiff)
            else {
                return;
            };
            (
                review.path(),
                version,
                mode,
                saved,
                review.before_ice,
                self.busy,
            )
        } else {
            let (Some(path), Some(ice), Some(saved)) =
                (&self.viewed_master, self.master_ice, self.master_tiff)
            else {
                return;
            };
            (
                path.as_path(),
                ice.version,
                ice.quality,
                saved,
                self.show_before_ice,
                self.master_ice_pending,
            )
        };
        let shown = self.current_images().and_then(|i| i.preview_ice);
        let ready = !self.show_ir && !before && shown == Some(selected) && !pending;
        let waiting = self
            .frames
            .iter()
            .any(|f| f.master.as_deref() == Some(source) && f.awaiting_tiff());
        let has_map = self.current_images().is_some_and(|i| i.changes.is_some());
        let mut choice = None;
        let mut write = None;
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(28.0);
            ui.label("Preview ICE")
                .on_hover_text("This frame only. Capture settings stay unchanged.");
            for mode in [Mode::Normal, Mode::Fine, Mode::Hybrid] {
                if mode == Mode::Hybrid && !saved.hybrid {
                    continue;
                }
                let button = ui.add_enabled(
                    !pending,
                    egui::Button::selectable(mode == selected, mode.name()),
                );
                if button.clicked() {
                    choice = Some(mode);
                }
                button.on_hover_text(mode.help());
            }
            repairs_button(ui, &mut self.studio.repairs, ready && has_map);
            ui.separator();
            if waiting {
                ui.label(RichText::new("TIFF pending").color(MUTED));
            } else if let Some(target) = saved.target {
                let existing = target.version.is_some();
                let status = if existing {
                    format!("TIFF · {}", target.mode.map_or("Off", Mode::name))
                } else {
                    "No TIFF".to_owned()
                };
                ui.label(RichText::new(status).color(MUTED)).on_hover_text(
                    "Older TIFFs without an ICE label use the original DNG setting.",
                );
                if !existing || target.mode != Some(selected) {
                    let label = if existing {
                        "Update TIFF…"
                    } else {
                        "Save TIFF…"
                    };
                    if ui
                        .add_enabled(ready && !self.busy, egui::Button::new(label))
                        .on_disabled_hover_text(if self.busy {
                            "Available after processing finishes."
                        } else {
                            "View After ICE first."
                        })
                        .on_hover_text("Apply the previewed ICE to the saved crop.")
                        .clicked()
                    {
                        write = Some((source.to_owned(), target));
                    }
                }
            } else {
                ui.label(RichText::new("TIFF unavailable").color(MUTED))
                    .on_hover_text(
                        "TIFF unreadable or crop mismatch. Export a copy in Open Scans.",
                    );
            }
        });
        if let Some((source, target)) = write {
            match roll::matching_tiff(&source) {
                Ok(path) => {
                    self.pending_tiff = Some(ice::Update {
                        source,
                        version,
                        path,
                        target,
                        mode: selected,
                    })
                }
                Err(error) => {
                    self.status = error.to_string();
                    self.error = true;
                }
            }
        }
        if let Some(mode) = choice {
            self.show_ir = false;
            if let Some(review) = &mut self.review {
                self.error = false;
                review.before_ice = false;
                review.ice_update_stopped = false;
                if let Some(opened) = &mut review.opened {
                    opened.nkscan_ice = Some(mode);
                }
            } else if let Some(saved) = &mut self.master_ice {
                saved.quality = mode;
                self.master_ice_error = None;
                self.show_before_ice = false;
                self.prefer_after_ice = true;
            }
        }
    }

    pub(super) fn confirm_tiff(&mut self, ctx: &egui::Context) {
        let Some(update) = &self.pending_tiff else {
            return;
        };
        let existing = update.target.version.is_some();
        let label = if existing { "Update TIFF" } else { "Save TIFF" };
        let modal = egui::Modal::new(egui::Id::unique("update-tiff"));
        let dialog = modal.show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(format!("{label} · ICE {}", update.mode.name()));
            ui.add(egui::Label::new(update.path.display().to_string()).wrap());
            if existing {
                ui.label("This replaces the existing TIFF, including any edits.");
            }
            ui.label("Keeps crop, gamma and film polarity. The DNG stays unchanged.");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let accepted = ui.add_enabled(!self.busy, action_button(label)).clicked();
                (accepted, ui.button("Cancel").clicked())
            })
            .inner
        });
        if dialog.inner.0 && !self.busy {
            if let Some(update) = self.pending_tiff.take() {
                self.send(Command::UpdateTiff(update), "Processing TIFF…");
            }
        } else if dialog.inner.1 || dialog.should_close() {
            self.pending_tiff = None;
        }
    }

    pub(super) fn export_review_tiff(&mut self, ui: &mut Ui) {
        let Some(review) = &mut self.review else {
            return;
        };
        let source = review.path().to_owned();
        let native = review.opened.as_ref().and_then(|opened| {
            let saved = opened.saved_tiff?;
            let mode = if review.before_ice {
                None
            } else {
                opened.images.preview_ice
            };
            Some((saved, opened.scan_version?, mode, opened.can_export_tiff))
        });
        let batch =
            review.nkscan_paths.len() > 1 || (native.is_none() && !review.nkscan_paths.is_empty());
        if batch || native.is_some() {
            let mut command = None;
            let label = if batch {
                "Export TIFFs…"
            } else {
                "Export TIFF…"
            };
            ui.add_enabled_ui(!self.busy, |ui| {
                settings_menu(ui, label, |ui| {
                    ui.set_min_width(if batch { 280.0 } else { 240.0 });
                    ui.spacing_mut().button_padding = vec2(7.0, 4.0);
                    if let Some((saved, version, mode, missing)) = native {
                        if self.show_ir {
                            ui.label("Select an RGB view to export this frame.");
                        } else {
                            ui.label(format!(
                                "This frame · ICE {} · Gamma {:.1}",
                                mode.map_or("Off", Mode::name),
                                saved.gamma.value()
                            ));
                            // After ICE already has a Save/Update action with a version check.
                            // Only offer the original export here for an uncorrected frame.
                            if missing && mode.is_none() && saved.ice.is_none()
                                && ui.button("Save TIFF without ICE")
                                    .on_hover_text(roll::tiff_path(&source).display().to_string())
                                    .clicked()
                            {
                                command = Some(Command::ExportTiff(source.clone()));
                                ui.close();
                                return;
                            }
                            if ui.button("Save a copy…")
                                .on_hover_text("Choose a folder. Keeps the saved crop, gamma and film polarity.")
                                .clicked()
                            {
                                ui.close();
                                let mut dialog = rfd::FileDialog::new();
                                if let Some(directory) = source.parent() {
                                    dialog = dialog.set_directory(roll::root(directory));
                                }
                                if let Some(folder) = dialog.pick_folder() {
                                    command = Some(Command::ExportTiffCopy {
                                        source: source.clone(),
                                        version,
                                        folder,
                                        ice: scanner::TiffIce::for_view(saved.ice, mode),
                                    });
                                }
                                return;
                            }
                        }
                    }
                    if batch {
                        if native.is_some() {
                            ui.separator();
                        }
                        if let Some(export) = batch_ice_export(ui, review) {
                            command = Some(export);
                        } else if ui.button("Export missing TIFFs · saved settings")
                            .on_hover_text("Use each DNG’s original settings. Skip existing TIFFs.")
                            .clicked()
                        {
                            command = Some(Command::ExportMissingTiffs(review.dng_paths().cloned().collect()));
                            ui.close();
                        }
                    }
                });
            });
            if let Some(command) = command {
                let status = if matches!(
                    &command,
                    Command::ExportMissingTiffs(_) | Command::ExportBatchIce { .. }
                ) {
                    "Exporting TIFFs…"
                } else {
                    "Exporting TIFF…"
                };
                self.send(command, status);
                return;
            }
        }
        if !review.hdri_paths.is_empty() {
            match export_hdri_menu(ui, review, !self.busy) {
                Some(HdriMenuAction::Export(command)) => self.send(*command, "Exporting TIFF…"),
                Some(HdriMenuAction::Open(index)) => self.open_review_scan(index, false),
                None => {}
            }
        }
    }
}

fn repairs_button(ui: &mut Ui, show: &mut bool, ready: bool) {
    if ui
        .add_enabled(ready, egui::Button::selectable(ready && *show, "Repairs"))
        .on_hover_text("Show repairs. Mint marks changes unique to Hybrid.")
        .on_disabled_hover_text("Select After ICE to see changed pixels.")
        .clicked()
    {
        *show = !*show;
    }
}

fn hdri_settings(ui: &mut Ui, review: &mut ScanReview) {
    let current = review.current_hdri_settings();
    if let Some(input) = review.tiff_inputs.get_mut(&review.paths[review.index]) {
        ui.label("Scan resolution")
            .on_hover_text("ICE needs the original scan resolution and linear RGB with infrared.");
        let mut dpi = input.dpi.unwrap_or(0);
        let response = ui
            .add(
                egui::DragValue::new(&mut dpi)
                    .range(0..=65535)
                    .update_while_editing(false)
                    .custom_formatter(|value, _| {
                        if value == 0.0 {
                            "Set dpi".into()
                        } else {
                            format!("{value:.0} dpi")
                        }
                    }),
            )
            .on_hover_text(
                "Enter the original scan resolution. Some TIFFs store a print resolution instead.",
            );
        if response.changed() {
            input.dpi = (dpi > 0).then_some(dpi);
            if let Some(opened) = &mut review.opened {
                opened.images.dpi = input.dpi;
            }
        }
        ui.separator();
    }
    ui.label("Film").on_hover_text("Applies to this scan.");
    let film = film_choices(ui, current.map(|settings| settings.film), 250.);
    ui.separator();
    ui.label("Digital ICE");
    let mut ice = current.map_or(film.map(|_| Mode::Normal), |settings| settings.ice);
    if let Some(reason) = film.and_then(Film::ls5000_ice_warning) {
        ui.colored_label(MUTED, "Off").on_hover_text(reason);
    } else {
        ui.add_enabled_ui(film.is_some(), |ui| {
            ui.selectable_value(&mut ice, None, "Off");
            for mode in [Mode::Normal, Mode::Fine, Mode::Hybrid] {
                if mode == Mode::Hybrid && !review.silverfast_hybrid() {
                    // A roll can contain several resolutions with copied settings.
                    if ice == Some(mode) {
                        ui.colored_label(WARNING, "Hybrid needs 4000 dpi");
                    }
                    continue;
                }
                ui.selectable_value(&mut ice, Some(mode), mode.name())
                    .on_hover_text(mode.help());
            }
        });
    }
    if let Some(film) = film {
        review
            .hdri_settings
            .insert(review.path().to_owned(), HdriSettings { film, ice });
    }
}

fn batch_ice_export(ui: &mut Ui, review: &mut ScanReview) -> Option<Command> {
    let count = review.nkscan_paths.len();
    ui.label(if count == 1 {
        "1 selected Emulsion DNG".to_owned()
    } else {
        format!("{count} selected Emulsion DNGs")
    });
    ui.colored_label(MUTED, "ICE skips RGB-only, silver B&W and Kodachrome.");
    ui.horizontal(|ui| {
        ui.label("Batch ICE");
        for mode in [Mode::Normal, Mode::Fine, Mode::Hybrid] {
            ui.selectable_value(&mut review.batch_ice, mode, mode.name())
                .on_hover_text(mode.help());
        }
    });
    if review.batch_ice == Mode::Hybrid {
        ui.colored_label(MUTED, "Hybrid exports 4000 dpi scans only.");
    }
    if !ui
        .button("Export TIFF copies to folder…")
        .on_hover_text("Use the batch ICE setting and each frame’s saved crop and gamma.")
        .clicked()
    {
        return None;
    }
    ui.close();
    let mut dialog = rfd::FileDialog::new().set_title("Choose a folder for TIFF copies");
    if let Some(directory) = review.nkscan_paths.first()?.parent() {
        dialog = dialog.set_directory(roll::root(directory));
    }
    Some(Command::ExportBatchIce {
        folder: dialog.pick_folder()?,
        sources: review.nkscan_paths.clone(),
        mode: review.batch_ice,
    })
}

enum HdriMenuAction {
    Export(Box<Command>),
    Open(usize),
}

fn export_hdri_menu(ui: &mut Ui, review: &mut ScanReview, enabled: bool) -> Option<HdriMenuAction> {
    let current_is_hdri = review.current_is_hdri();
    let has_tiffs = !review.tiff_inputs.is_empty();
    let current = review.current_hdri_settings().filter(|_| {
        current_is_hdri
            && review
                .tiff_inputs
                .get(review.path())
                .is_none_or(|input| input.dpi.is_some())
    });
    let count = review.hdri_paths.len();
    let scoped = count > 1 || !current_is_hdri;
    let mut sources = None;
    let mut jump_to = None;
    ui.add_enabled_ui(enabled, |ui| {
        let title = if has_tiffs {
            "Export TIFF copies…"
        } else {
            "Export HDRi to TIFF…"
        };
        settings_menu(ui, title, |ui| {
            let roll_folders = scanner::hdri_roll_folders(
                Path::new(""),
                review.hdri_paths.iter().map(PathBuf::as_path),
            );
            ui.set_min_width(270.0);
            ui.horizontal(|ui| {
                ui.label("TIFF gamma").on_hover_text(TIFF_GAMMA_HELP);
                gamma_options(ui, &mut review.export_gamma);
            });
            ui.label(RichText::new("16-bit RGB · full frame · original polarity").color(MUTED));
            if has_tiffs {
                ui.colored_label(MUTED, "Existing files are skipped.");
            }
            if scoped && review.hdri_settings.values().any(|s| s.ice() == Some(Mode::Hybrid)) {
                ui.colored_label(MUTED, "Hybrid exports 4000 dpi scans only.");
            }
            if current_is_hdri {
                let label = if scoped {
                    "Export this scan…"
                } else {
                    "Choose folder and export…"
                };
                if ui
                    .add_enabled(current.is_some(), action_button(label))
                    .on_disabled_hover_text(if has_tiffs {
                        "Choose a film type and set the scan dpi."
                    } else {
                        "Choose a film type."
                    })
                    .on_hover_text({
                        let path = review.path();
                        let roll = path.parent().and_then(|parent| roll_folders.get(parent));
                        let relative = roll
                            .map(PathBuf::as_path)
                            .unwrap_or_else(|| Path::new(""))
                            .join(
                                current
                                    .and_then(|settings| settings.output_name(path).ok())
                                    .unwrap_or_default(),
                            );
                        format!("Save as {} in the chosen folder.", relative.display())
                    })
                    .clicked()
                    && let Some(settings) = current
                {
                    sources = Some(vec![(review.path().to_owned(), settings)]);
                }
            }
            if scoped {
                if current_is_hdri {
                    ui.separator();
                }
                if !roll_folders.is_empty() {
                    ui.label(
                        RichText::new("Matching filenames will go into separate roll folders.")
                            .color(MUTED),
                    );
                }
                let readable = review
                    .hdri_paths
                    .iter()
                    .filter(|path| !review.unreadable_hdri.contains(*path))
                    .collect::<Vec<_>>();
                if readable.len() < count {
                    let unavailable = review
                        .unreadable_hdri
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.label(format!("Couldn’t open {} scan(s)", count - readable.len()))
                        .on_hover_text(unavailable);
                }
                let unassigned = readable
                    .iter()
                    .copied()
                    .filter(|path| {
                        !review.hdri_settings.contains_key(*path)
                            || review
                                .tiff_inputs
                                .get(*path)
                                .is_some_and(|input| input.dpi.is_none())
                    })
                    .collect::<Vec<_>>();
                if let Some(first) = unassigned.first() {
                    let done = readable.len() - unassigned.len();
                    let total = readable.len();
                    ui.label(if has_tiffs {
                        format!("{done} of {total} scans ready")
                    } else {
                        format!("Film type set for {done} of {total} HDRi scans")
                    });
                    if first.as_path() != review.path()
                        && let Some(index) = review.paths.iter().position(|path| path == *first)
                        && ui
                            .button(if has_tiffs { format!("Set up scan {}…", index + 1) } else { format!("Set film type for scan {}…", index + 1) })
                            .on_hover_text(first.display().to_string())
                            .clicked()
                    {
                        jump_to = Some(index);
                        ui.close();
                        return;
                    }
                    let roll = review.path().parent();
                    let dpi = review
                        .tiff_inputs
                        .get(review.path())
                        .and_then(|input| input.dpi);
                    let targets: Vec<_> = unassigned
                        .iter()
                        .copied()
                        .filter(|path| {
                            path.parent() == roll
                                && review.tiff_inputs.contains_key(*path) == dpi.is_some()
                        })
                        .collect();
                    if let Some(settings) = current
                        && !targets.is_empty()
                        && ui
                            .button(if dpi.is_some() {
                                "Apply to remaining TIFFs in this folder"
                            } else {
                                "Copy film type and ICE within this roll folder"
                            })
                            .on_hover_text("Fill in missing film type, ICE and scan resolution. Keep existing settings.")
                            .clicked()
                    {
                        for path in targets {
                            review.hdri_settings.entry(path.clone()).or_insert(settings);
                            if let Some(input) = review.tiff_inputs.get_mut(path) {
                                input.dpi = input.dpi.or(dpi);
                            }
                        }
                    }
                }
                let label = match (has_tiffs, readable.len()) {
                    (true, 1) => "Export 1 TIFF copy…".to_owned(),
                    (true, n) => format!("Export {n} TIFF copies…"),
                    (false, 1) => "Export the HDRi scan…".to_owned(),
                    (false, n) => format!("Export {n} HDRi scans…"),
                };
                if ui
                    .add_enabled(
                        !readable.is_empty() && unassigned.is_empty(),
                        egui::Button::new(label),
                    )
                    .on_disabled_hover_text("Finish setting up each scan first.")
                    .clicked()
                {
                    sources = Some(
                        readable
                            .into_iter()
                            .map(|path| (path.clone(), review.hdri_settings[path]))
                            .collect(),
                    );
                }
            }
            if sources.is_some() {
                ui.close();
            }
        });
    });
    if let Some(index) = jump_to {
        return Some(HdriMenuAction::Open(index));
    }
    let sources = sources?;
    let mut dialog = rfd::FileDialog::new().set_title("Choose a folder for TIFF copies");
    if let Some(directory) = review.path().parent() {
        dialog = dialog.set_directory(directory);
    }
    Some(HdriMenuAction::Export(Box::new(Command::ExportHdri {
        tiff_inputs: review.tiff_inputs.clone(),
        sources,
        selection: review.hdri_paths.clone(),
        folder: dialog.pick_folder()?,
        gamma: review.export_gamma,
    })))
}
