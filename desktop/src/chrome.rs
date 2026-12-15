use super::*;

impl Desktop {
    fn header(&mut self, ui: &mut Ui) {
        if let Some(review) = &self.review {
            let index = review.index;
            let count = review.paths.len();
            ui.horizontal_wrapped(|ui| {
                self.app_menu(ui);
                let back = if self.roll_view.open {
                    "Back to roll"
                } else if self.connected.is_some() {
                    "Back to scanner"
                } else {
                    "Close review"
                };
                if ui
                    .add_enabled(!self.busy, egui::Button::new((Icon::Strip.atom(), back)))
                    .clicked()
                {
                    self.close_review();
                }
                self.open_scan_button(ui);
                if count > 1 {
                    ui.separator();
                    let previous_enabled = !self.busy && index > 0;
                    let previous = ui
                        .add_enabled(
                            previous_enabled,
                            egui::Button::new(Icon::ChevronLeft.atom()),
                        )
                        .on_hover_text("Previous file · Left Arrow");
                    previous.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            previous_enabled,
                            "Previous file",
                        )
                    });
                    if previous.clicked() {
                        self.open_review_scan(index - 1, false);
                    }
                    ui.label(format!("{} of {count}", index + 1));
                    let next_enabled = !self.busy && index + 1 < count;
                    let next = ui
                        .add_enabled(next_enabled, egui::Button::new(Icon::ChevronRight.atom()))
                        .on_hover_text("Next file · Right Arrow");
                    next.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, next_enabled, "Next file")
                    });
                    if next.clicked() {
                        self.open_review_scan(index + 1, false);
                    }
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            self.app_menu(ui);
            if let Some(scanner) = &self.connected {
                ui.label(RichText::new(scanner.label()).size(16.0).strong());
            } else {
                let label = match self.devices.as_slice() {
                    [device] => device.name(),
                    [] => "Scanner disconnected".into(),
                    _ => "Scanner".into(),
                };
                ui.label(RichText::new(label).size(16.0).color(MUTED));
            }
            if let Some(info) = &self.connected {
                let choose_size = !info.frame_sizes.is_empty();
                if choose_size {
                    ui.add_enabled_ui(!self.busy, |ui| {
                        egui::ComboBox::from_id_salt("holder-size")
                            .selected_text(self.frame_size.map_or_else(|| "Frame size…".into(), frame_size_name))
                            .show_ui(ui, |ui| {
                                for &size in &info.frame_sizes {
                                    if ui.selectable_value(&mut self.frame_size, Some(size), frame_size_name(size)).changed()
                                        && !self.frames.is_empty()
                                    {
                                        self.status = "Choose Find frames to apply the new size.".into();
                                    }
                                }
                            });
                    });
                }
                let action = if self.manual_mount { "Check frame" } else { "Find frames" };
                let find = if self.frames.is_empty() {
                    egui::Button::new((
                        Icon::Strip.atom(),
                        RichText::new(action).strong().color(CANVAS),
                    ))
                    .fill(ACCENT)
                } else {
                    egui::Button::new((Icon::Strip.atom(), action))
                };
                let needs_size = choose_size && self.frame_size.is_none();
                let find = ui.add_enabled(!self.busy && !needs_size, find);
                if needs_size {
                    find.clone().on_disabled_hover_text("Choose the frame size for this holder.");
                }
                if self.manual_mount {
                    find.clone().on_hover_text("Check the slide or holder and reset the preview.");
                } else {
                    find.clone().on_hover_text("Locate frames on the strip. Use Preview for more detail.");
                }
                if find.clicked() {
                    self.request_strip_action(StripAction::FindFrames);
                }
                if let Some(media) = self.eject_media
                    && ui
                        .add_enabled(
                            !self.busy,
                            egui::Button::new((Icon::Eject.atom(), format!("Eject {media}"))),
                        )
                        .on_disabled_hover_text("Wait for the scanner to finish before ejecting.")
                        .clicked()
                {
                    self.request_strip_action(StripAction::Eject(media));
                }
                ui.menu_button("Scanner", |ui| {
                    if ui.add_enabled(!self.busy, egui::Button::new("Scanner settings…")).clicked() {
                        self.studio.show_preferences = true;
                        ui.close();
                    }
                    if ui.button("Scanner Info…").clicked() {
                        self.studio.show_scanner_info = true;
                        ui.close();
                    }
                    ui.separator();
                    ui.add_enabled_ui(!self.busy, |ui| {
                        if self.can_calibrate
                            && ui
                                .button("Calibration…")
                                .on_hover_text("Inspect shading tables and blank scans. Leaves the film in place.")
                                .clicked()
                        {
                            ui.close();
                            self.open_calibration();
                        }
                        if ui.button("Disconnect").clicked() {
                            ui.close();
                            self.request_strip_action(StripAction::Disconnect);
                        }
                    });
                });
            } else {
                if let Some(device) = self.devices.get(self.device_index).cloned()
                    && ui
                        .add_enabled(!self.busy, action_button("Connect"))
                        .clicked()
                {
                    self.next_discovery = None;
                    self.send(Command::Connect(device), "Connecting…");
                }
                if self.devices.len() > 1 {
                    egui::ComboBox::from_id_salt("scanners")
                        .selected_text(self.devices[self.device_index].name())
                        .show_ui(ui, |ui| {
                            for (index, scanner) in self.devices.iter().enumerate() {
                                ui.selectable_value(&mut self.device_index, index, scanner.name());
                            }
                        });
                }
                let find = if self.devices.is_empty() {
                    action_button("Find scanner")
                } else {
                    egui::Button::new("Refresh")
                };
                if ui.add_enabled(!self.busy, find).clicked() {
                    self.devices.clear();
                    self.error = false;
                    self.status = "Looking for scanners…".into();
                    self.next_discovery = Some(Instant::now());
                    ui.ctx().request_repaint();
                }
            }
            if self.manual_mount && self.frames.is_empty() && self.roll_view.has_frames() {self.roll_button(ui);}
            if self.connected.is_some() || !self.frames.is_empty(){self.open_scan_button(ui);}
        });
    }

    fn open_scan_button(&mut self, ui: &mut Ui) {
        if ui
            .add_enabled(
                !self.busy,
                egui::Button::new((Icon::Folder.atom(), "Open Scans…")),
            )
            .on_hover_text("Open DNG or TIFF files")
            .clicked()
        {
            self.choose_scans();
        }
        if ui
            .add_enabled(!self.busy, egui::Button::new("Open roll…"))
            .on_hover_text("Review a roll without changing the save folder.")
            .clicked()
        {
            self.studio_action(ui.ctx(), "folder");
        }
    }

    pub(super) fn stop_label(&self) -> &'static str {
        if self.stopping {
            "Stopping…"
        } else if self.finishing_file {
            "Stop after this file"
        } else {
            "Stop"
        }
    }

    pub(super) fn stop_operation(&mut self) {
        self.pending_focus = None;
        if self.busy {
            self.worker.cancel.store(true, Ordering::Relaxed);
            self.status = if self.finishing_file {
                "Finishing this file before stopping…"
            } else {
                "Stopping…"
            }
            .into();
            self.stopping = true;
        } else {
            self.status = "Focus check stopped".into();
        }
    }

    fn streak_warning(&mut self, ui: &mut Ui) {
        self.streak_target = None;
        let (history, displayed) = if let Some(review) = &self.review {
            let Some(report) = review
                .opened
                .as_ref()
                .and_then(|image| image.streaks.as_deref())
            else {
                return;
            };
            (&self.review_streaks, Some(report))
        } else {
            let displayed = self
                .frames
                .get(self.active)
                .filter(|frame| {
                    self.viewed_master.is_some()
                        && self.viewed_master == frame.master
                        && self.master_images.is_some()
                        && frame.adjusted_bounds().is_none()
                        && !self
                            .live_capture
                            .as_ref()
                            .is_some_and(|capture| capture.source.index() == Some(self.active))
                })
                .and_then(|frame| frame.streaks.as_deref());
            (&self.session_streaks, displayed)
        };
        let Some(warning) = history.warning() else {
            return;
        };
        let hint = format!(
            "Dark line at the same position in {} of six frames.",
            warning.hits
        );
        if let Some(y) = displayed.and_then(|report| warning.position(report)) {
            if ui
                .button(RichText::new("Inspect streak").color(WARNING))
                .on_hover_text(format!("{hint} Click to see it at 100%."))
                .clicked()
            {
                self.streak_target = Some(y);
            }
        } else {
            ui.label(RichText::new("Recurring streak").color(WARNING))
                .on_hover_text(hint);
        }
    }

    fn footer(&mut self, ui: &mut Ui) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.busy || self.pending_focus.is_some() {
                if self.batch.is_none()
                    && !self.calibrating
                    && ui
                        .add_enabled(!self.stopping, egui::Button::new(self.stop_label()))
                        .clicked()
                {
                    self.stop_operation();
                }
                if let Some(progress) = self.progress {
                    ui.add(
                        egui::ProgressBar::new(progress.clamp(0.0, 1.0))
                            .desired_width(138.0)
                            .show_percentage(),
                    );
                } else {
                    ui.spinner();
                }
            }
            self.status_tools(ui);
            self.streak_warning(ui);
            if self.error {
                settings_menu(ui, "Details…", |ui| {
                    ui.set_width(420.0);
                    if ui.small_button("Copy error details").clicked() {
                        ui.ctx().copy_text(self.status.clone());
                    }
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(&self.status).wrap().selectable(true));
                        });
                });
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let status = match self.scanner_activity {
                    Some(activity) if self.busy && !self.stopping => {
                        format!("{} · {activity}", self.status)
                    }
                    _ => self.status.clone(),
                };
                let summary = status.lines().next().unwrap_or_default();
                ui.add(
                    egui::Label::new(RichText::new(summary).color(if self.error {
                        WARNING
                    } else {
                        MUTED
                    }))
                    .truncate(),
                )
                .on_hover_text(if self.error { summary } else { &status });
            });
        });
    }
}

impl eframe::App for Desktop {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);
        self.studio_keys(ctx);
        if self.calibration.open && !self.studio.about {
            if !self.busy
                && self.confirm_strip_action.is_none()
                && ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.calibration.open = false;
            }
        } else if self.roll_view.open && self.review.is_none() {
            self.roll_keys(ctx);
        } else if self.file_actions_allowed() && !egui::Popup::is_any_open(ctx) {
            let dropped = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .map(|file| file.path())
                    .filter(|path| {
                        (input.raw.dropped_files.len() == 1 && path.is_dir())
                            || path.extension().is_some_and(|extension| {
                                ["dng", "tif", "tiff"]
                                    .iter()
                                    .any(|suffix| extension.eq_ignore_ascii_case(suffix))
                            })
                    })
                    .map(Path::to_owned)
                    .collect::<Vec<_>>()
            });
            if !dropped.is_empty() {
                self.review_scans(dropped);
            } else if ctx
                .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::O))
            {
                self.choose_scans();
            } else if self.exposure_view.active()
                && ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.exposure_view.close();
            } else if let Some(review) = &self.review {
                let index = review.index;
                if ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    self.close_review();
                } else if !ctx
                    .memory(|memory| memory.has_focus(egui::Id::unique(PREVIEW_NAVIGATOR)))
                {
                    if ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                    }) {
                        if let Some(previous) = index.checked_sub(1) {
                            self.open_review_scan(previous, false);
                        }
                    } else if ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                    }) {
                        self.open_review_scan(index + 1, false);
                    }
                }
            } else if self.tool != Tool::View
                && ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                if let Some(drag) = self.crop_drag.take()
                    && let Some(frame) = self.frames.get_mut(self.active)
                {
                    frame.crop = drag.original;
                } else {
                    self.tool = Tool::View;
                    self.focus_window = false;
                }
            }
        }
        if !ctx.input(|input| input.viewport().close_requested()) {
            self.discover_scanner(ctx);
        }
        if self.closing && !self.busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if !self.busy
            && self.new_roll.is_none()
            && scan_prefix(&self.prefix).is_some()
            && scan_number_from(&self.number_from).is_ok()
        {
            self.sync_project();
        }
        if self.pending_tiff.take().is_some()
            || self.confirm_strip_action.take().is_some()
            || self.new_roll.take().is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if self.busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
            if self.calibrating {
                self.status = "Waiting for calibration before closing…".into();
            } else {
                self.worker.cancel.store(true, Ordering::Relaxed);
                self.stopping = true;
                self.status = "Stopping before closing…".into();
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.studio_windows(ui.ctx());
        self.confirm_roll_match(ui.ctx());
        if self.roll_view.open
            && self.review.is_none()
            && self.new_roll.is_none()
            && !self.calibration.open
        {
            self.show_roll_view(ui);
            return;
        }
        if self.new_roll.is_some() {
            self.new_roll_dialog(ui.ctx());
        }
        let window = ui.ctx().content_rect();
        let vertical = |low, high| egui::remap_clamp(window.height(), 620.0..=780.0, low..=high);
        let compact_margin = egui::Margin::symmetric(14, vertical(8.0, 14.0).round() as i8);
        let panel_frame = Frame::new().fill(SURFACE).inner_margin(14);
        if self.calibration.open {
            egui::Panel::bottom("status")
                .exact_size(46.)
                .resizable(false)
                .frame(panel_frame.inner_margin(compact_margin))
                .show(ui, |ui| self.footer(ui));
            let action = egui::CentralPanel::default()
                .frame(panel_frame)
                .show(ui, |ui| {
                    self.calibration.show(
                        ui,
                        self.busy,
                        self.can_calibrate && self.frames.is_empty(),
                    )
                })
                .inner;
            match action {
                Some(calibration::Action::Read) => self.read_shading(),
                Some(calibration::Action::Calibrate) => {
                    self.request_strip_action(StripAction::Calibrate)
                }
                Some(calibration::Action::Load(i)) => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Blank DNG", &["dng"])
                        .pick_file()
                    {
                        self.calibration.blanks[i] = None;
                        self.send(Command::LoadBlank(i, path), "Reading blank scan…");
                    }
                }
                None => {}
            }
            self.strip_confirmation(ui.ctx());
            return;
        }
        if self.exposure_view.active()
            && self
                .current_images()
                .is_some_and(|images| images.comparison.is_some())
        {
            if self.busy {
                egui::Panel::bottom("status")
                    .exact_size(46.)
                    .resizable(false)
                    .frame(panel_frame.inner_margin(compact_margin))
                    .show(ui, |ui| self.footer(ui));
            }
            egui::CentralPanel::default()
                .frame(panel_frame)
                .show(ui, |ui| self.canvas(ui));
            return;
        }
        egui::Panel::top("header")
            .resizable(false)
            .frame(panel_frame.inner_margin(compact_margin))
            .show(ui, |ui| self.header(ui));
        egui::Panel::bottom("status")
            .exact_size(vertical(34.0, 46.0))
            .resizable(false)
            .frame(panel_frame.inner_margin(egui::Margin::symmetric(
                14,
                // Leave room for Stop so the strip stays put when it disappears.
                vertical(3.0, 8.0).floor() as i8,
            )))
            .show(ui, |ui| self.footer(ui));
        if self.review.is_some() {
            egui::CentralPanel::default()
                .frame(panel_frame)
                .show(ui, |ui| self.canvas(ui));
            return;
        }
        if self.connected.is_none()
            && self.frames.is_empty()
            && !self.busy
            && !self.waiting_for_adapter
        {
            egui::CentralPanel::default()
                .frame(panel_frame.fill(CANVAS))
                .show(ui, |ui| self.welcome(ui));
            return;
        }
        let empty_strip =
            !self.finding_frames && self.frames.is_empty() && self.strip_image.is_none();
        if self.manual_mount {
            if !self.frames.is_empty() {
                let mut retry = false;
                egui::Panel::bottom("manual-frame")
                    .resizable(false)
                    .frame(panel_frame.inner_margin(compact_margin))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong("Single frame");
                            self.roll_button(ui);
                            let frame = &mut self.frames[0];
                            if frame.awaiting_tiff() {
                                if ui
                                    .add_enabled(!self.busy, egui::Button::new("Retry TIFF"))
                                    .clicked()
                                {
                                    retry = true;
                                }
                            } else if frame.saved_output().is_some() {
                                ui.label(RichText::new("Saved").color(ACCENT));
                                ui.add_enabled(
                                    !self.busy,
                                    egui::Checkbox::new(&mut frame.queued, "Rescan"),
                                );
                            } else {
                                ui.label(
                                    RichText::new(
                                        "After moving the film by hand, select Check frame.",
                                    )
                                    .color(MUTED),
                                );
                            }
                        });
                    });
                if retry {
                    self.retry_frame_tiff(0);
                }
            }
        } else if !self.waiting_for_adapter {
            egui::Panel::bottom("filmstrip")
                .exact_size(if empty_strip {
                    76.0
                } else {
                    vertical(154.0, 196.0)
                })
                .resizable(false)
                .frame(panel_frame.inner_margin(compact_margin))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = vertical(4.0, 8.0);
                    self.filmstrip(ui, vertical(84.0, 98.0));
                });
        }
        egui::Panel::right("inspector")
            .exact_size(egui::remap_clamp(
                window.width(),
                850.0..=1060.0,
                300.0..=324.0,
            ))
            .resizable(false)
            .frame(panel_frame.inner_margin(compact_margin))
            .show(ui, |ui| {
                egui::Panel::bottom("queue-controls")
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(egui::Margin {
                        top: 4,
                        ..egui::Margin::ZERO
                    }))
                    .show(ui, |ui| self.queue_controls(ui));
                egui::Panel::bottom("save-controls")
                    .resizable(false)
                    .frame(Frame::new().inner_margin(egui::Margin {
                        top: vertical(4.0, 10.0).round() as i8,
                        ..egui::Margin::ZERO
                    }))
                    .show(ui, |ui| self.save_controls(ui));
                let available_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .id_salt(if self.focus_window {
                        "focus"
                    } else {
                        "settings"
                    })
                    .show(ui, |ui| {
                        if self.focus_window {
                            self.focus_detail(ui, available_height);
                        } else {
                            let extra =
                                egui::remap_clamp(window.height(), 840.0..=1080.0, 0.0..=1.0);
                            let row = |min, max| {
                                egui::remap_clamp(window.height(), 620.0..=840.0, min..=max)
                            };
                            let spacing = ui.spacing_mut();
                            spacing.item_spacing.y = row(1.0, 4.0) + 4.0 * extra;
                            spacing.button_padding.y = row(1.0, 3.0) + 3.0 * extra;
                            spacing.interact_size.y = row(16.0, 20.0) + 6.0 * extra;
                            self.inspector(ui);
                        }
                    });
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(SURFACE).inner_margin(14))
            .show(ui, |ui| self.canvas(ui));
        if self.confirm_strip_action.is_some() {
            self.strip_confirmation(ui.ctx());
        } else if self.new_roll.is_none() {
            self.start_pending_focus(ui.ctx());
        }
    }
}

pub(super) fn action_button(label: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.into()).strong().color(CANVAS)).fill(ACCENT)
}

pub(super) fn settings_menu(ui: &mut Ui, label: &str, settings: impl FnOnce(&mut Ui)) {
    egui::containers::menu::MenuButton::new(label)
        .config(
            egui::containers::menu::MenuConfig::new()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
        )
        .ui(ui, settings);
}

fn frame_size_name(size: nkscan::protocol::caps::film::FilmFormat) -> String {
    use nkscan::protocol::caps::film::FilmFormat::*;
    match size {
        F645 => "6 × 4.5 cm",
        F66 => "6 × 6 cm",
        F67 => "6 × 7 cm",
        F68 => "6 × 8 cm",
        F69 => "6 × 9 cm",
        F135 => "35 mm",
        F135Half => "Half frame",
        F16 => "16 mm",
        IX240 => "APS",
        Custom(mm) => return format!("{mm} mm"),
    }
    .into()
}
