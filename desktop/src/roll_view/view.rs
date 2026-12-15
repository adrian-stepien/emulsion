use super::*;

pub(super) struct Detail {
    tool: Tool,
    drag: Option<crop::Drag>,
    zoom: f32,
    pan: Vec2,
    positive: bool,
    ir: bool,
    before: bool,
    infrared_capture: Option<bool>,
}

impl Default for Detail {
    fn default() -> Self {
        Self {
            tool: Tool::View,
            drag: None,
            zoom: 1.,
            pan: Vec2::ZERO,
            positive: false,
            ir: false,
            before: false,
            infrared_capture: None,
        }
    }
}

impl RollView {
    pub(crate) fn has_frames(&self) -> bool {
        !self.library.strips.is_empty() || self.library.error.is_some()
    }

    fn active(&self) -> &Library {
        self.other.as_ref().unwrap_or(&self.library)
    }

    fn adjacent(&self, forward: bool) -> Option<(usize, usize)> {
        let (i, j) = self.selected?;
        let strips = &self.active().strips;
        if forward {
            if j + 1 < strips[i].frames.len() {
                Some((i, j + 1))
            } else if i + 1 < strips.len() {
                Some((i + 1, 0))
            } else {
                None
            }
        } else if j > 0 {
            Some((i, j - 1))
        } else {
            i.checked_sub(1).map(|k| (k, strips[k].frames.len() - 1))
        }
    }

    fn back(&mut self) {
        self.detail.drag = None;
        self.library.large = None;
        if let Some(lib) = &mut self.other {
            lib.large = None;
        }
        if self.selected.take().is_none() {
            self.open = false;
            self.other = None;
        }
    }

    fn select(&mut self, key: (usize, usize)) {
        self.selected = Some(key);
        self.detail.drag = None;
        self.detail.pan = Vec2::ZERO;
        self.detail.zoom = 1.;
    }
}

impl Desktop {
    pub(crate) fn roll_button(&mut self, ui: &mut Ui) {
        let label = if let Some(i) = self.roll_view.live {
            format!("Roll view  ·  Strip {:02}", i + 1)
        } else {
            "Roll view".into()
        };
        let button = egui::Button::new((Icon::Strip.atom(), label));
        let button = if self.connected.is_none() && self.frames.is_empty() {
            button.min_size(vec2(130., 34.))
        } else {
            button.small()
        };
        let response = ui
            .add_enabled(!self.busy, button)
            .on_hover_text("Browse previews and edit frames across strips");
        if response.clicked() {
            self.roll_view.open = true;
            self.roll_view.other = None;
            self.roll_view.selected = None;
            self.roll_view.detail.positive = self.positive_preview;
        }
        if let Some(error) = &self.roll_view.library.error {
            ui.colored_label(WARNING, "Roll not saved")
                .on_hover_text(error);
        }
    }

    pub(crate) fn open_roll_library(&mut self, folder: &Path) -> bool {
        let root = roll::root(folder);
        if root != folder {
            return false;
        }
        let dir = root.join(DIRECTORY);
        if !dir.join("index.json").is_file() {
            return false;
        }
        self.close_review();
        self.studio.recent(root);
        let view = &mut self.roll_view;
        view.other = (dir != view.library.dir).then(|| Library::load(dir));
        view.open = true;
        view.selected = None;
        view.detail = Default::default();
        view.detail.positive = self.positive_preview;
        true
    }

    pub(crate) fn roll_keys(&mut self, ctx: &egui::Context) {
        if !self.file_actions_allowed()
            || egui::Popup::is_any_open(ctx)
            || ctx.egui_wants_keyboard_input()
        {
            return;
        }
        let view = &mut self.roll_view;
        ctx.input_mut(|input| {
            let mut key = |k| input.consume_key(egui::Modifiers::NONE, k);
            if key(egui::Key::Escape) {
                view.back();
            } else if key(egui::Key::ArrowLeft)
                && let Some(k) = view.adjacent(false)
            {
                view.select(k);
            } else if key(egui::Key::ArrowRight)
                && let Some(k) = view.adjacent(true)
            {
                view.select(k);
            }
        });
    }

    pub(crate) fn confirm_roll_match(&mut self, ctx: &egui::Context) {
        let view = &mut self.roll_view;
        let Some((_, matches)) = &view.pending else {
            return;
        };
        if self.busy {
            return;
        }
        let mut choice = None;
        let mut create = false;
        egui::Modal::new(egui::Id::unique("strip-match")).show(ctx, |ui| {
            ui.set_width(630.);
            ui.heading("Match strip");
            ui.colored_label(
                MUTED,
                "Similar previews found. Check the order before restoring edits.",
            );
            ui.add_space(8.);
            ui.strong("In scanner");
            mini_strip(ui, self.frames.iter().map(|f| f.thumbnail.clone()));
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .max_height(260.)
                .show(ui, |ui| {
                    for &i in matches {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.strong(format!("Strip {:02}", i + 1));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(format!("Restore strip {:02}", i + 1)).clicked() {
                                    choice = Some(i)
                                }
                            });
                        });
                        let strip = view.library.strips[i].clone();
                        mini_strip(
                            ui,
                            strip.frames.iter().map(|f| {
                                f.thumbnail
                                    .as_ref()
                                    .and_then(|n| view.library.texture(ctx, n, false))
                            }),
                        );
                    }
                });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                create = ui.add(action_button("Add as new strip")).clicked();
            });
        });
        if let Some(i) = choice {
            view.pending = None;
            self.restore_strip(i);
        } else if create && let Some((incoming, _)) = view.pending.take() {
            view.append(incoming, &self.frames);
        }
    }

    pub(crate) fn show_roll_view(&mut self, ui: &mut Ui) {
        let mut view = std::mem::take(&mut self.roll_view);
        let previous = view.adjacent(false);
        let next = view.adjacent(true);
        let mut review = None;
        let mut scanner = None;
        let mut resume = None;
        let mut close = false;
        let mut select = None;
        let is_current = view.other.is_none();
        let live = view.live.filter(|_| is_current);
        let lib = view.other.as_mut().unwrap_or(&mut view.library);
        let output_mode = if is_current {
            self.output
        } else {
            lib.output_mode.unwrap_or(self.output)
        };
        let root = lib.dir.parent();
        let title = root
            .and_then(|p| p.file_name())
            .filter(|_| !is_current || self.folder.is_some())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Current roll".into());
        let panel = Frame::new()
            .fill(SURFACE)
            .inner_margin(egui::Margin::symmetric(18, 12));
        egui::Panel::top("roll-header")
            .resizable(false)
            .frame(panel)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let label = if view.selected.is_some() {
                        "All frames"
                    } else if self.connected.is_some() {
                        "Scanner"
                    } else {
                        "Close roll"
                    };
                    close = ui.button((Icon::ChevronLeft.atom(), label)).clicked();
                    ui.separator();
                    let max_width = (ui.available_width() - 375.).clamp(110., 520.);
                    ui.scope(|ui| {
                        ui.set_max_width(max_width);
                        ui.add(egui::Label::new(RichText::new(&title).heading()).truncate())
                            .on_hover_text(&title);
                    });
                    if let Some((i, j)) = view.selected {
                        ui.colored_label(
                            MUTED,
                            format!("Strip {:02}    /    Frame {:02}", i + 1, j + 1),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if view.selected.is_some() {
                            if ui
                                .add_enabled(
                                    next.is_some(),
                                    egui::Button::new(Icon::ChevronRight.atom()),
                                )
                                .on_hover_text("Next frame  →")
                                .clicked()
                            {
                                select = next
                            }
                            if ui
                                .add_enabled(
                                    previous.is_some(),
                                    egui::Button::new(Icon::ChevronLeft.atom()),
                                )
                                .on_hover_text("Previous frame  ←")
                                .clicked()
                            {
                                select = previous
                            }
                        } else {
                            if let Some(folder) = root
                                && (self.folder.is_some() || !is_current)
                                && ui
                                    .add_enabled(
                                        !self.busy,
                                        egui::Button::new((Icon::Folder.atom(), "Review scans")),
                                    )
                                    .clicked()
                            {
                                match roll::frames(folder) {
                                    Ok(scans) if !scans.is_empty() => review = Some(scans),
                                    Ok(_) => {
                                        view.notice = Some("No saved scans in this folder".into())
                                    }
                                    Err(e) => view.notice = Some(e.to_string()),
                                }
                            }
                        }
                        if !is_current
                            && view.selected.is_none()
                            && self.frames.is_empty()
                            && let Some(folder) = root
                            && ui.button("Roll setup…").clicked()
                        {
                            resume = Some(folder.to_owned());
                        }
                    });
                });
                if let Some(error) = &lib.error {
                    ui.colored_label(WARNING, error);
                } else if let Some(note) = &view.notice
                    && view.selected.is_none()
                    && is_current
                {
                    ui.colored_label(MUTED, note);
                }
            });
        if let Some((i, j)) = view.selected {
            let current = live == Some(i);
            let mut record = lib.strips[i].frames[j].clone();
            let film = lib.strips[i].film;
            let output = lib.output(&record);
            let locked =
                self.busy || lib.error.is_some() || (current && self.frames[j].awaiting_tiff());

            egui::Panel::right("roll-inspector")
                .resizable(false)
                .exact_size(316.)
                .frame(panel)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("roll-edit")
                        .show(ui, |ui| {
                            if let Some(path) = output {
                                ui.heading("Saved scan");
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(path.file_name().unwrap().to_string_lossy())
                                            .color(MUTED),
                                    )
                                    .truncate(),
                                );
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        action_button("Review scan")
                                            .min_size(vec2(ui.available_width(), 30.)),
                                    )
                                    .clicked()
                                {
                                    review = Some(vec![path]);
                                }
                                ui.add_space(8.);
                                ui.separator();
                            } else if record.saved.is_some() || record.master.is_some() {
                                ui.colored_label(WARNING, "Saved scan unavailable");
                            }
                            ui.heading(if record.master.is_some() || record.saved.is_some() {
                                "Next capture"
                            } else {
                                "Capture"
                            });
                            ui.colored_label(
                                if current { ACCENT } else { MUTED },
                                if current {
                                    "In scanner".to_owned()
                                } else {
                                    format!("Insert strip {:02} to scan", i + 1)
                                },
                            );
                            ui.add_space(10.);
                            ui.add_enabled_ui(!locked, |ui| {
                                editor(ui, &mut record, film, self, output_mode);
                            });
                            if current {
                                ui.add_space(10.);
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        egui::Button::new("Show in scanner")
                                            .min_size(vec2(ui.available_width(), 30.)),
                                    )
                                    .clicked()
                                {
                                    scanner = Some(j);
                                }
                            }
                        });
                });
            egui::CentralPanel::default()
                .frame(panel.fill(CANVAS))
                .show(ui, |ui| {
                    view.detail.show(ui, lib, &mut record, locked);
                });
            let original = &lib.strips[i].frames[j];
            let changed = record.job.settings != original.job.settings
                || record.job.focus != original.job.focus
                || record.job.crop != original.job.crop
                || record.queued != original.queued;
            if changed && !locked {
                if current {
                    let frame = &mut self.frames[j];
                    if frame.settings != record.job.settings {
                        frame.detail = None;
                        frame.lens = None;
                    }
                    frame.settings = record.job.settings.clone();
                    frame.set_focus_point(record.job.focus);
                    frame.crop = record.job.crop;
                    frame.queued = record.queued;
                }
                lib.strips[i].frames[j] = record;
                lib.dirty = true;
            }
        } else {
            egui::CentralPanel::default()
                .frame(panel.fill(CANVAS))
                .show(ui, |ui| {
                    select = grid(ui, lib, live);
                });
        }
        lib.flush();
        if close {
            view.back();
        } else if let Some(key) = select {
            view.select(key);
        }
        if let Some(index) = scanner {
            view.selected = None;
            view.back();
            self.pending_focus = None;
            self.active = index;
            let frame = &self.frames[index];
            self.view_master(frame.master.clone().or_else(|| frame.saved.clone()));
            self.reset_view();
        }
        self.roll_view = view;
        if let Some(folder) = resume {
            self.begin_roll_setup(Some(folder));
        }
        if let Some(scans) = review {
            self.review_scans(scans);
        }
    }
}

fn mini_strip(ui: &mut Ui, textures: impl Iterator<Item = Option<TextureHandle>>) {
    ui.horizontal(|ui| {
        for tex in textures.take(6) {
            let (rect, _) = ui.allocate_exact_size(vec2(95., 64.), Sense::hover());
            paint_picture(ui, rect, tex.as_ref());
        }
    });
}

fn paint_picture(ui: &Ui, area: Rect, texture: Option<&TextureHandle>) {
    let painter = ui.painter();
    painter.rect_filled(area, 3, Color32::BLACK);
    if let Some(texture) = texture {
        painter.image(
            texture.id(),
            fit(area, texture, 1., Vec2::ZERO),
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
    } else {
        painter.text(
            area.center(),
            Align2::CENTER_CENTER,
            "No preview",
            FontId::proportional(12.),
            MUTED,
        );
    }
}

fn grid(ui: &mut Ui, lib: &mut Library, live: Option<usize>) -> Option<(usize, usize)> {
    let frames = lib.strips.iter().flat_map(|s| &s.frames);
    let total = frames.clone().count();
    let saved = frames.clone().filter(|f| f.saved.is_some()).count();
    let queued = frames.filter(|f| f.queued).count();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Roll view").size(22.).strong());
        ui.add_space(6.);
        ui.colored_label(
            MUTED,
            format!("{total} frames    ·    {queued} queued    ·    {saved} saved"),
        );
        if lib
            .strips
            .iter()
            .flat_map(|s| &s.frames)
            .any(|f| f.preview.is_some())
        {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.colored_label(MUTED, "Preview available");
                let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3., ACCENT);
            });
        }
    });
    ui.add_space(8.);
    if total == 0 && lib.error.is_none() {
        ui.centered_and_justified(|ui| {
            ui.colored_label(MUTED, "Find frames to add the first strip.")
        });
    }
    let mut clicked = None;
    egui::ScrollArea::vertical()
        .id_salt(("roll-rows", &lib.dir))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = ((ui.available_width() - 5. * 10.) / 6.).floor().min(264.);
            for i in 0..lib.strips.len() {
                let strip = &lib.strips[i];
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Strip {:02}", i + 1))
                            .size(15.)
                            .strong(),
                    );
                    if Some(i) == live {
                        ui.colored_label(ACCENT, "In scanner");
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(MUTED, film_name(strip.film));
                    });
                });
                ui.add_space(3.);
                let count = strip.frames.len();
                for start in (0..count).step_by(6) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        for j in start..(start + 6).min(count) {
                            let (area, res) = ui.allocate_exact_size(
                                vec2(width, width * 0.67 + 30.),
                                Sense::click(),
                            );
                            if !ui.is_rect_visible(area) {
                                continue;
                            }
                            let frame = lib.strips[i].frames[j].clone();
                            let pic = Rect::from_min_max(area.min, area.max - vec2(0., 30.));
                            let tex = frame
                                .thumbnail
                                .as_ref()
                                .and_then(|n| lib.texture(ui.ctx(), n, false));
                            let p = ui.painter();
                            p.rect_filled(area, 5, SURFACE);
                            paint_picture(ui, pic, tex.as_ref());
                            if res.hovered() || res.has_focus() {
                                p.rect_stroke(
                                    area,
                                    4,
                                    Stroke::new(1.5, ACCENT),
                                    StrokeKind::Inside,
                                );
                            }
                            let line = area.bottom() - 15.;
                            let (status, color) = if frame.master.is_some() && frame.saved.is_none()
                            {
                                ("TIFF pending", WARNING)
                            } else if frame.queued {
                                ("Queued", ACCENT)
                            } else if frame.saved.is_some() {
                                ("Saved", TEXT)
                            } else if frame.preview.is_some() {
                                ("Preview", MUTED)
                            } else {
                                ("Unqueued", MUTED)
                            };
                            p.text(
                                pos2(area.left() + 9., line),
                                Align2::LEFT_CENTER,
                                format!("{:02}", j + 1),
                                FontId::monospace(13.),
                                TEXT,
                            );
                            p.text(
                                pos2(area.right() - 9., line),
                                Align2::RIGHT_CENTER,
                                status,
                                FontId::proportional(12.),
                                color,
                            );
                            if frame.preview.is_some() {
                                p.circle_filled(pic.left_top() + vec2(11., 11.), 4.5, CANVAS);
                                p.circle_filled(pic.left_top() + vec2(11., 11.), 3., ACCENT);
                            }
                            let hint = if let Some(preview) = frame.preview {
                                format!("Preview · {} dpi", preview.dpi)
                            } else {
                                "Find frames".into()
                            };
                            if res
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("Frame {} · {hint}", j + 1))
                                .clicked()
                            {
                                clicked = Some((i, j))
                            }
                        }
                    });
                }
                ui.add_space(10.);
                if i + 1 < lib.strips.len() {
                    ui.separator();
                    ui.add_space(6.);
                }
            }
        });
    clicked
}

fn editor(ui: &mut Ui, record: &mut FrameRecord, film: Film, app: &Desktop, output: Output) {
    let settings = &mut record.job.settings;
    ui.spacing_mut().combo_width = ui.available_width() - 98.;
    let offline = app.connected.is_none();
    egui::Grid::new("roll-frame-settings")
        .num_columns(2)
        .min_col_width(88.)
        .spacing(vec2(8., 7.))
        .show(ui, |ui| {
            resolution_control(ui, &mut settings.dpi, &app.resolutions);
            capture_channels(
                ui,
                film,
                output,
                &mut settings.rgb_only,
                &mut settings.ice,
                settings.dpi,
                true,
            );
            if offline || app.can_multisample {
                sampling_controls(ui, &mut settings.samples);
            }
            ui.label("Focus mode");
            ui.vertical(|ui| {
                focus_controls(
                    ui,
                    &mut settings.focus_mode,
                    app.focus_range,
                    None,
                    offline || app.autofocus_available(),
                )
            });
            ui.end_row();
        });
    ui.add_space(6.);
    if !film.is_negative() && (offline || app.can_multi_expose) {
        let available = settings.supports_multi_exposure(film);
        settings.multi_exposure &= available;
        independent_rgb_control(ui, &mut settings.independent_rgb);
        dual_exposure_control(
            ui,
            &mut settings.multi_exposure,
            &mut settings.adaptive_exposure,
            available,
        );
    }
    if offline || app.can_scan_two_lines {
        two_line_control(ui, &mut settings.two_line, settings.dpi, settings.samples);
    }
    ui.checkbox(&mut settings.reuse_exposure, "Reuse last scan exposure")
        .on_hover_text("Meter again if no matching exposure is available.");
    ui.checkbox(
        &mut settings.use_scan_dpi_for_preview,
        "Higher-resolution preview",
    );
    ui.add_space(8.);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("TIFF crop");
        if record.job.crop == preview::FULL {
            ui.colored_label(MUTED, "Full frame");
        } else if ui.small_button("Reset crop").clicked() {
            record.job.crop = preview::FULL
        }
    });
    ui.horizontal(|ui| {
        ui.label("Focus point");
        if record.job.focus.is_none() {
            ui.colored_label(MUTED, "Automatic");
        } else if ui.small_button("Reset focus").clicked() {
            record.job.focus = None;
        }
    });
    if record.offset != 0 {
        ui.colored_label(MUTED, format!("Frame offset   {:+} px", record.offset));
    }
    ui.add_space(8.);
    ui.separator();
    ui.checkbox(
        &mut record.queued,
        if record.saved.is_some() {
            "Queue for rescan"
        } else {
            "Queue for scanning"
        },
    );
}

impl Detail {
    fn show(&mut self, ui: &mut Ui, lib: &mut Library, f: &mut FrameRecord, locked: bool) {
        let mut preview = f.preview.as_ref();
        if let (Some(latest), Some(previous)) = (preview, &f.alternate) {
            let mut infrared = self.infrared_capture.unwrap_or(latest.ir.is_some());
            ui.horizontal(|ui| {
                ui.selectable_value(&mut infrared, false, "RGB preview");
                ui.selectable_value(&mut infrared, true, "IR preview");
            });
            self.infrared_capture = Some(infrared);
            if latest.ir.is_some() != infrared {
                preview = Some(previous);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tool, Tool::View, "Pan");
            ui.add_enabled_ui(!locked, |ui| {
                ui.selectable_value(&mut self.tool, Tool::Crop, "Crop TIFF");
                ui.selectable_value(&mut self.tool, Tool::Focus, "Focus");
            });
            ui.separator();
            if ui.button("−").clicked() {
                self.zoom = (self.zoom / 1.5).max(1.);
            }
            if ui.button("+").clicked() {
                self.zoom = (self.zoom * 1.5).min(12.);
            }
            if ui.button("Fit").clicked() {
                self.zoom = 1.;
                self.pan = Vec2::ZERO;
            }
        });
        let mut name = f.thumbnail.as_deref();
        let mut line = "Find frames".to_owned();
        if let Some(p) = preview {
            let clean = p.before.is_some();
            if clean || p.ir.is_some() || p.positive.is_some() {
                ui.horizontal_wrapped(|ui| {
                    let infrared = self.ir && p.ir.is_some();
                    if ui
                        .selectable_label(
                            !infrared && (self.before || !clean),
                            if clean { "Before ICE" } else { "RGB" },
                        )
                        .clicked()
                    {
                        self.ir = false;
                        self.before = true;
                    }
                    if clean
                        && ui
                            .selectable_label(!infrared && !self.before, "After ICE")
                            .clicked()
                    {
                        self.ir = false;
                        self.before = false;
                    }
                    if p.ir.is_some() && ui.selectable_label(infrared, "Infrared").clicked() {
                        self.ir = true;
                    }
                    if p.positive.is_some()
                        && ui
                            .add_enabled(
                                !infrared,
                                egui::Button::selectable(self.positive, "Positive preview"),
                            )
                            .clicked()
                    {
                        self.positive = !self.positive;
                    }
                });
            }
            name = Some(
                if self.ir
                    && let Some(ir) = p.ir.as_deref()
                {
                    ir
                } else if self.before
                    && let Some(before) = p.before.as_deref()
                {
                    p.positive_before
                        .as_deref()
                        .filter(|_| self.positive)
                        .unwrap_or(before)
                } else {
                    p.positive
                        .as_deref()
                        .filter(|_| self.positive)
                        .unwrap_or(&p.rgb)
                },
            );
            line = format!("Preview  ·  {} dpi", p.dpi);
            if p.ice.is_some() {
                line.push_str(&format!("  ·  ICE {}", ice_name(p.ice)));
            }
            if p.offset != f.offset {
                line.push_str("  ·  Earlier framing");
            }
        }
        ui.add_space(6.);
        let (area, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), (ui.available_height() - 32.).max(60.)),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 6, Color32::from_rgb(5, 7, 10));
        let texture = name.and_then(|n| lib.texture(ui.ctx(), n, preview.is_some()));
        if let Some(tex) = texture {
            if self.tool == Tool::View && response.dragged() {
                self.pan += response.drag_delta();
            }
            let picture = fit(area.shrink(8.), &tex, self.zoom, self.pan);
            self.pan = picture.center() - area.center();
            painter.image(
                tex.id(),
                picture,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            painter.rect_stroke(picture, 0, Stroke::new(1., MUTED), StrokeKind::Outside);
            if !locked {
                if self.tool == Tool::Focus
                    && response.clicked()
                    && let Some(point) = response
                        .interact_pointer_pos()
                        .filter(|&p| picture.contains(p))
                {
                    f.job.focus = Some(normalized(picture, point));
                    f.job.settings.focus_mode = FocusMode::Auto;
                }
                if self.tool == Tool::Crop {
                    if response.drag_started()
                        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
                    {
                        self.drag = crop::Drag::begin(picture, f.job.crop, origin);
                    }
                    if let Some(drag) = self.drag
                        && let Some(p) = response.interact_pointer_pos()
                    {
                        f.job.crop = drag.bounds(picture, p);
                    }
                    if response.drag_stopped() {
                        self.drag = None
                    }
                    if let Some(cursor) = response
                        .hover_pos()
                        .and_then(|p| crop::cursor(picture, f.job.crop, p))
                    {
                        ui.ctx().set_cursor_icon(cursor);
                    }
                } else if response.hovered() {
                    ui.ctx().set_cursor_icon(if self.tool == Tool::Focus {
                        egui::CursorIcon::Crosshair
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
            }
            if self.tool == Tool::Crop || f.job.crop != preview::FULL {
                crop::paint(&painter, picture, f.job.crop, self.tool == Tool::Crop);
            }
            if let Some(point) = f.job.focus {
                let center = position(picture, point);
                painter.circle_stroke(center, 10., Stroke::new(4., CANVAS));
                painter.circle_stroke(center, 10., Stroke::new(2., ACCENT));
                painter.circle_filled(center, 2., ACCENT);
            }
        } else {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "Preview unavailable",
                FontId::proportional(15.),
                MUTED,
            );
        }
        ui.colored_label(MUTED, line);
    }
}
