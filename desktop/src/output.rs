use super::*;

impl Desktop {
    pub(super) fn load_save_preferences(&mut self, path: Option<PathBuf>) {
        if let Some(path) = &path {
            match SavePreferences::read(path) {
                Ok(preferences) => {
                    self.film = preferences.film;
                    self.slide_multi_exposure = preferences.slide_multi_exposure;
                    self.roll_settings.independent_rgb = preferences.independent_rgb;
                    self.roll_settings.adaptive_exposure = preferences.adaptive_exposure;
                    self.restore_slide_exposure();
                    self.layout = preferences.layout;
                    self.output = preferences.output;
                    self.roll_settings.rgb_only = preferences.rgb_only;
                    if preferences.rgb_only {
                        self.roll_settings.ice = None;
                    }
                    self.gamma = if preferences.linear_tiff {
                        TiffGamma::Linear
                    } else {
                        TiffGamma::Gamma22
                    };
                    self.folder = preferences
                        .folder
                        .map(PathBuf::from)
                        .filter(|folder| folder.is_absolute())
                        .map(|folder| roll::root(&folder).to_owned());
                }
                Err(error) => eprintln!("Could not read save settings: {error}"),
            }
        }
        self.save_preferences_path = path;
        self.load_project();
        self.sync_roll_view();
    }

    pub(super) fn remember_save_preferences(&mut self) {
        self.sync_project();
        let Some(path) = &self.save_preferences_path else {
            return;
        };
        let preferences = SavePreferences {
            layout: self.layout,
            film: self.film,
            slide_multi_exposure: self.slide_multi_exposure,
            independent_rgb: self.roll_settings.independent_rgb,
            adaptive_exposure: self.roll_settings.adaptive_exposure,
            output: self.output,
            rgb_only: self.roll_settings.rgb_only,
            linear_tiff: self.gamma == TiffGamma::Linear,
            folder: self
                .folder
                .as_deref()
                .map(|folder| folder.as_os_str().to_owned()),
        };
        if let Err(error) = preferences.write(path) {
            self.error = true;
            self.status = format!("Could not remember save settings: {error}");
        }
    }

    fn save_heading(&mut self, ui: &mut Ui, show_naming: bool) {
        ui.horizontal(|ui| {
            ui.heading("Save");
            if !show_naming {
                return;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = match (self.output, self.gamma, self.show_save_details) {
                    (Output::MasterOnly, _, _) => "File naming",
                    (_, TiffGamma::Linear, false) => "Naming · linear TIFF",
                    _ => "Naming and gamma",
                };
                let arrow = if self.show_save_details {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                if ui
                    .add_enabled(
                        !self.busy,
                        egui::Button::selectable(self.show_save_details, (arrow.atom(), label))
                            .small(),
                    )
                    .clicked()
                {
                    self.show_save_details = !self.show_save_details;
                }
            });
        });
    }

    pub(super) fn save_details(&mut self, ui: &mut Ui) {
        let previous_gamma = self.gamma;
        let previous_layout = self.layout;
        let mut edited = false;
        ui.add_enabled_ui(!self.busy, |ui| {
            egui::Grid::new("save-details-fields")
                .num_columns(2)
                .min_col_width(74.0)
                .show(ui, |ui| {
                    ui.label("File prefix");
                    edited |= ui
                        .add(egui::TextEdit::singleline(&mut self.prefix).desired_width(154.0))
                        .lost_focus();
                    ui.end_row();
                    let number_label = ui.label("Number from");
                    edited |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.number_from)
                                .hint_text("Auto")
                                .desired_width(76.0),
                        )
                        .labelled_by(number_label.id)
                        .on_hover_text("Blank continues numbering. Existing files are skipped.")
                        .lost_focus();
                    ui.end_row();
                    ui.label("Location");
                    ui.spacing_mut().combo_width = 164.;
                    project::layout_choices(ui, &mut self.layout);
                    ui.end_row();
                    if self.output != Output::MasterOnly {
                        ui.label("TIFF gamma").on_hover_text(TIFF_GAMMA_HELP);
                        ui.horizontal(|ui| gamma_options(ui, &mut self.gamma));
                        ui.end_row();
                    }
                });
        });
        if self.gamma != previous_gamma || self.layout != previous_layout {
            self.remember_save_preferences();
        } else if edited
            && scan_prefix(&self.prefix).is_some()
            && scan_number_from(&self.number_from).is_ok()
        {
            self.sync_project();
        }
    }

    fn save_destination(&mut self, ui: &mut Ui) {
        let previous_output = self.output;
        let mut picked = self.folder.clone();
        let folder_changed = ui
            .horizontal(|ui| {
                let width = ui.available_width() - ui.spacing().item_spacing.x;
                let format_width = width * 0.52;
                let format = ui
                    .add_enabled_ui(!self.busy, |ui| {
                        egui::ComboBox::from_id_salt("output-format")
                            .selected_text(self.output.label())
                            .width(format_width)
                            .show_ui(ui, |ui| {
                                for output in
                                    [Output::MasterAndTiff, Output::MasterOnly, Output::TiffOnly]
                                {
                                    ui.selectable_value(&mut self.output, output, output.label());
                                }
                            })
                            .response
                            .on_hover_text("DNG keeps the full frame. TIFF uses the crop.")
                    })
                    .inner;
                format.widget_info(|| {
                    let mut info = egui::WidgetInfo::labeled(
                        egui::Role::ComboBox,
                        format.enabled(),
                        "Output format",
                    );
                    info.current_text_value = Some(self.output.label().into());
                    info
                });
                Self::output_folder(ui, &mut picked, width - format_width, !self.busy)
            })
            .inner;
        if folder_changed && let Some(folder) = picked {
            self.begin_roll_setup(Some(folder));
        }
        if self.output != previous_output {
            self.remember_save_preferences();
        }
    }

    pub(super) fn output_folder(
        ui: &mut Ui,
        folder: &mut Option<PathBuf>,
        width: f32,
        enabled: bool,
    ) -> bool {
        let label = folder.as_deref().map_or_else(
            || "Choose folder…".into(),
            |path| {
                let full = path.display().to_string();
                let fits = |text: &str| {
                    ui.painter()
                        .layout_no_wrap(
                            text.into(),
                            egui::TextStyle::Button.resolve(ui.style()),
                            TEXT,
                        )
                        .size()
                        .x
                        <= width - ui.spacing().button_padding.x * 2.0 - 22.0
                };
                if fits(&full) {
                    return full;
                }
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                if let Some(parent) = path.parent().and_then(Path::file_name) {
                    let shortened = format!("…/{}/{name}", parent.to_string_lossy());
                    if fits(&shortened) {
                        return shortened;
                    }
                }
                name.into_owned()
            },
        );
        let mut button = ui
            .horizontal(|ui| {
                ui.set_max_width(width);
                ui.add_enabled(
                    enabled,
                    egui::Button::new((Icon::Folder.atom(), label.as_str()))
                        .min_size(vec2(width, 0.0))
                        .wrap_mode(egui::TextWrapMode::Truncate),
                )
            })
            .inner;
        if let Some(folder) = folder.as_deref() {
            button = button.on_hover_text(folder.display().to_string());
        }
        button.widget_info(|| {
            let label = folder.as_deref().map_or_else(
                || "Choose output folder".into(),
                |folder| format!("Output folder · {}", folder.display()),
            );
            egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), label)
        });
        if button.clicked() {
            let mut dialog = rfd::FileDialog::new().set_title("Choose a roll folder");
            if let Some(folder) = folder.as_deref() {
                dialog = dialog.set_directory(folder);
            }
            if let Some(selected) = dialog.pick_folder()
                && folder.as_deref() != Some(roll::root(&selected))
            {
                *folder = Some(roll::root(&selected).to_owned());
                return true;
            }
        }
        false
    }

    fn only_pending_exports(&self) -> bool {
        let mut queued = self.frames.iter().filter(|frame| frame.queued).peekable();
        queued.peek().is_some() && queued.all(FilmFrame::awaiting_tiff)
    }

    pub(super) fn save_controls(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.spacing_mut().button_padding.y = 4.0;
        ui.spacing_mut().interact_size.y = 24.0;
        let resume_only = self.only_pending_exports();
        let show_naming = !resume_only && self.tiff_destination.is_none();
        self.save_heading(ui, show_naming);
        ui.scope(|ui| {
            ui.set_min_height(25.0);
            if let Some(path) = &self.tiff_destination {
                let folder = path
                    .parent()
                    .filter(|folder| !folder.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let name = folder
                    .file_name()
                    .unwrap_or(folder.as_os_str())
                    .to_string_lossy();
                ui.add(
                    egui::Label::new(RichText::new(format!("TIFF folder · {name}")).color(MUTED))
                        .truncate(),
                )
                .on_hover_text(folder.display().to_string());
            } else if resume_only {
                ui.label(RichText::new("TIFFs stay in their original roll").color(MUTED));
            } else {
                self.save_destination(ui);
            }
        });
        if show_naming && self.show_save_details {
            self.save_details(ui);
        }
    }

    pub(super) fn queue_controls(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.spacing_mut().button_padding.y = 4.0;
        ui.spacing_mut().interact_size.y = 24.0;
        let resume_only = self.only_pending_exports();
        let prefix = scan_prefix(&self.prefix);
        let number_from = scan_number_from(&self.number_from);
        let new_captures = !resume_only && self.batch.is_none();
        let naming = if new_captures {
            self.folder.as_ref().zip(prefix).zip(number_from.ok()).map(
                |((folder, prefix), number_from)| ScanNaming {
                    layout: self.layout,
                    basename: folder.join(prefix),
                    number_from,
                },
            )
        } else {
            None
        };
        let estimate: u64 = self
            .frames
            .iter()
            .filter(|f| f.queued && !f.awaiting_tiff())
            .map(|f| {
                space::estimate(
                    &f.settings,
                    self.output,
                    self.connected
                        .as_ref()
                        .is_some_and(|info| info.medium_format),
                )
            })
            .sum();
        let next = self
            .next_output
            .read(naming, ui.input(|input| input.focused));
        let (destination, color) = if let Some(path) = &self.tiff_destination {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            (format!("TIFF · {name}"), MUTED)
        } else if !new_captures {
            (String::new(), MUTED)
        } else if self.folder.is_none() {
            ("Choose a save folder to enable Scan".into(), MUTED)
        } else if prefix.is_none() {
            ("Enter a valid file prefix".into(), WARNING)
        } else if let Err(error) = number_from {
            (error.into(), WARNING)
        } else {
            match next {
                Some(Ok(master)) => {
                    let file = match self.output {
                        Output::TiffOnly => roll::tiff_path(master),
                        _ => master.clone(),
                    };
                    let suffix = if self.output == Output::MasterAndTiff {
                        " + TIFF"
                    } else {
                        ""
                    };
                    let name = file
                        .file_name()
                        .unwrap_or(file.as_os_str())
                        .to_string_lossy();
                    (format!("Next · {name}{suffix}"), MUTED)
                }
                Some(Err(error)) => (error.to_string(), WARNING),
                None => ("Checking output folder…".into(), MUTED),
            }
        };
        ui.scope(|ui| {
            ui.set_min_height(15.0);
            if estimate > 0 && destination.starts_with("Next ·") {
                let rect = ui.available_rect_before_wrap();
                let text = ui.painter().text(
                    rect.right_top(),
                    Align2::RIGHT_TOP,
                    format!("~{}", space::size(estimate)),
                    FontId::proportional(12.),
                    MUTED,
                );
                ui.interact(text, ui.scope_id().with("queue-space"), Sense::hover())
                    .on_hover_text("Estimated space for the queue, including full-size TIFFs.");
                ui.set_max_width((rect.width() - text.width() - 8.).max(0.));
            }
            if !destination.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&destination).size(12.0).color(color))
                        .truncate(),
                )
                .on_hover_ui(|ui| {
                    if let Some(tiff) = &self.tiff_destination {
                        ui.label(tiff.display().to_string());
                    } else if let Some(Ok(master)) = next {
                        if self.output != Output::TiffOnly {
                            ui.label(master.display().to_string());
                        }
                        if self.output != Output::MasterOnly {
                            ui.label(roll::tiff_path(master).display().to_string());
                        }
                    } else {
                        ui.label(&destination);
                    }
                });
            }
        });
        if self.batch.is_some() {
            if ui
                .add_enabled(
                    !self.stopping,
                    egui::Button::new(self.stop_label()).min_size(vec2(ui.available_width(), 32.0)),
                )
                .clicked()
            {
                self.stop_operation();
            }
            return;
        }
        let count = self.frames.iter().filter(|frame| frame.queued).count();
        let pending = self
            .frames
            .iter()
            .filter(|frame| frame.queued && frame.awaiting_tiff())
            .count();
        if resume_only {
            if ui
                .add_enabled(
                    !self.busy,
                    action_button("Resume TIFF export").min_size(vec2(ui.available_width(), 32.0)),
                )
                .on_hover_text("Uses the settings and folder of each saved DNG.")
                .clicked()
            {
                self.scan_queue();
            }
            return;
        }
        let mut captures = self
            .frames
            .iter()
            .filter(|frame| frame.queued && !frame.awaiting_tiff());
        let first = captures.next();
        let details = if let Some(first) = first {
            let mut same_dpi = true;
            let mut same_ice = true;
            let infrared = first.settings.captures_infrared(self.film, self.output);
            let mut same_channels = true;
            let mut same_exposure = true;
            for frame in captures {
                same_dpi &= first.settings.dpi == frame.settings.dpi;
                same_channels &=
                    infrared == frame.settings.captures_infrared(self.film, self.output);
                same_ice &= first.settings.ice == frame.settings.ice;
                same_exposure &= first.settings.exposure_label() == frame.settings.exposure_label();
            }
            let dpi = if same_dpi {
                format!("{} dpi", first.settings.dpi)
            } else {
                "Mixed dpi".into()
            };
            let channels = if !same_channels && self.output != Output::TiffOnly {
                "Mixed channels".into()
            } else if !infrared {
                "RGB only".into()
            } else if self.output == Output::MasterOnly {
                "RGB + IR".into()
            } else if self.film.ls5000_ice_warning().is_some() {
                "ICE Off".into()
            } else if same_ice {
                format!("ICE {}", ice_name(first.settings.ice))
            } else {
                "Mixed ICE".into()
            };
            if !same_exposure {
                format!("Mixed EV · {channels}")
            } else if let Some(label) = first.settings.exposure_label() {
                format!("{label} · {channels}")
            } else {
                format!("{dpi} · {channels}")
            }
        } else {
            String::new()
        };
        let title = match (count - pending, pending) {
            (0, 0) if self.manual_mount => "Scan frame".into(),
            (0, _) => "Scan queue".into(),
            (n, pending) if pending > 0 => format!("Scan {n} · resume {pending} · {details}"),
            (1, _) => format!("Scan 1 frame · {details}"),
            (n, _) => format!("Scan {n} frames · {details}"),
        };
        let can_scan = !self.busy
            && count > 0
            && self.folder.is_some()
            && prefix.is_some()
            && number_from.is_ok();
        let mut scan = ui.add_enabled(
            can_scan,
            action_button(title).min_size(vec2(ui.available_width(), 32.0)),
        );
        if count == 0 {
            scan = scan.on_disabled_hover_text("No frames queued.");
        } else if self.folder.is_none() {
            scan = scan.on_disabled_hover_text("Choose an output folder first.");
        }
        if scan.clicked() {
            self.scan_queue();
        }
    }

    pub(super) fn scan_queue(&mut self) {
        if self.review.is_some() || self.busy {
            return;
        }
        let mut queued = self
            .frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.queued)
            .peekable();
        if queued.peek().is_none() {
            return;
        }
        if queued.clone().all(|(_, frame)| frame.awaiting_tiff()) {
            let jobs = queued
                .filter_map(|(index, frame)| frame.master.clone().map(|path| (index, path)))
                .collect();
            self.send(Command::ResumeTiffs(jobs), "Resuming TIFF exports…");
            return;
        }
        let Some(prefix) = scan_prefix(&self.prefix) else {
            self.status = "Enter a file prefix without folder separators.".into();
            self.error = true;
            return;
        };
        let number_from = match scan_number_from(&self.number_from) {
            Ok(number) => number,
            Err(error) => {
                self.status = error.into();
                self.error = true;
                return;
            }
        };
        let Some(folder) = self.folder.clone() else {
            return;
        };
        if !folder.is_dir() {
            self.error = true;
            self.status = format!(
                "Output folder is unavailable. Choose a folder to continue.\n{}",
                folder.display()
            );
            return;
        }
        // Keep the roll's preference when another adapter is connected.
        // Only request two lines in the queue for a scanner that supports it.
        let jobs = queued
            .map(|(i, frame)| {
                let mut job = frame.job(i);
                if job.settings.focus_mode == FocusMode::Auto && !self.autofocus_available() {
                    job.settings.focus_mode = FocusMode::Hold;
                }
                job.settings.two_line &= self.can_scan_two_lines;
                job.settings.independent_rgb &= self.can_multi_expose && !self.film.is_negative();
                job
            })
            .collect();
        let prefix = prefix.to_owned();
        if !self.sync_project() {
            return;
        }
        self.send(
            Command::Scan {
                layout: self.layout,
                jobs,
                folder,
                prefix,
                number_from,
                lock_exposure: self.lock_exposure,
                output: self.output,
                gamma: self.gamma,
            },
            "Starting scan queue…",
        );
    }

    pub(super) fn retry_frame_tiff(&mut self, index: usize) {
        if let Some(frame) = self.frames.get(index).filter(|frame| frame.saved.is_none())
            && let Some(path) = frame.master.clone()
        {
            self.send(
                Command::ResumeTiffs(vec![(index, path)]),
                &format!("Retrying TIFF for frame {}…", index + 1),
            );
        }
    }
}

pub(super) fn scan_prefix(prefix: &str) -> Option<&str> {
    let prefix = prefix.trim();
    let mut components = Path::new(prefix).components();
    (matches!(components.next(), Some(Component::Normal(name)) if name == prefix)
        && components.next().is_none())
    .then_some(prefix)
}

pub(super) fn scan_number_from(number: &str) -> Result<Option<NonZeroUsize>, &'static str> {
    let number = number.trim();
    if number.is_empty() {
        return Ok(None);
    }
    number
        .parse()
        .map(Some)
        .map_err(|_| "Enter a whole number of 1 or more, or leave Number from blank.")
}
