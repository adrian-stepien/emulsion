use super::*;
use std::sync::Arc;

mod batch_log;
#[cfg(target_os = "macos")]
mod mac;
mod preferences;
mod session;
mod summary;
pub(crate) use session::quality;

pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/Emulsion.png"))
        .expect("Emulsion icon")
}
fn version() -> &'static str {
    concat!(env!("CARGO_PKG_VERSION"), " · ", env!("EMULSION_BUILD"))
}
fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Default)]
pub struct Studio {
    #[cfg(target_os = "macos")]
    native: Option<mac::Native>,
    logo: Option<TextureHandle>,
    pub about: bool,
    licences: bool,
    pub processing_ice: bool,
    summary: Option<summary::Summary>,
    pub info: bool,
    pub show_scanner_info: bool,
    pub show_preferences: bool,
    pub insertion_pending: bool,
    pub repairs: bool,
    all_changes: bool,
    overlay: Option<(Arc<ice::Changes>, bool, TextureHandle)>,
    journal: session::Journal,
    log: Option<batch_log::BatchLog>,
    log_error: Option<String>,
    eject: Option<bool>,
    sample: Option<tempfile::TempDir>,
    sample_dir: Option<PathBuf>,
    pub restore_hint: bool,
}

impl Studio {
    pub fn init(&mut self, _ctx: &egui::Context, path: Option<&Path>) {
        if let Some(path) = path {
            self.journal.load(path.with_file_name("session.json"));
            self.sample_dir = Some(path.with_file_name("Samples"));
        }
        self.restore_hint = self.journal.data.last.as_ref().is_some_and(|q| q.pending());
        #[cfg(target_os = "macos")]
        {
            self.native = mac::Native::new(_ctx)
                .map_err(|e| eprintln!("Menu unavailable: {e}"))
                .ok();
        }
    }
    fn logo(&mut self, ui: &mut Ui, size: f32) {
        let texture = self.logo.get_or_insert_with(|| {
            let icon = icon();
            ui.ctx().load_texture(
                "Emulsion",
                egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                ),
                TextureOptions::LINEAR,
            )
        });
        ui.image((texture.id(), Vec2::splat(size)));
    }
    pub fn recent(&mut self, path: &Path) {
        if self
            .sample
            .as_ref()
            .is_none_or(|d| !path.starts_with(d.path()))
        {
            self.journal.recent(path);
        }
    }
    pub fn start(&mut self, command: &Command, film: Film, frames: &[FilmFrame]) {
        if matches!(command, Command::Scan { .. }) {
            self.restore_hint = false;
            self.log_error = None;
            self.log = None;
            if self.journal.data.preferences.batch_log {
                match batch_log::BatchLog::start(command, film) {
                    Ok(log) => self.log = Some(log),
                    Err(err) => self.log_error = Some(err.to_string()),
                }
            }
        }
        self.processing_ice = matches!(command, Command::ReviewIce(..));
        self.journal.start(command, film, frames);
    }
    pub fn record(&mut self, event: &Event) {
        if let Some(log) = &mut self.log
            && let Err(err) = log.record(event)
        {
            self.log_error = Some(err.to_string());
            self.log = None;
        }
        self.journal.record(event);
        if matches!(event, Event::Done(_) | Event::Failed(_)) {
            self.log = None;
            self.processing_ice = false;
        }
        match event {
            Event::AutoEjectOff(off) => self.eject = Some(*off),
            Event::ExportedTiff(_) | Event::Saved(..) if self.restore_hint => {
                self.restore_hint = self.journal.data.last.as_ref().is_some_and(|q| q.pending());
            }
            Event::Disconnected | Event::NoAdapter | Event::StripCleared => {
                self.eject = None;
                self.restore_hint = self.journal.data.last.as_ref().is_some_and(|q| q.pending());
            }
            Event::Connected { .. } | Event::Filmstrip { .. } => self.eject = None,
            _ => {}
        }
    }
    pub fn eta(&self) -> String {
        self.journal.eta()
    }
    pub fn paint_repairs(
        &mut self,
        ui: &mut Ui,
        painter: &egui::Painter,
        rect: Rect,
        uv: Rect,
        size: [usize; 2],
        changes: Option<Arc<ice::Changes>>,
    ) {
        let Some(map) = changes.filter(|m| self.repairs && m.len == size[0] * size[1]) else {
            self.overlay = None;
            return;
        };
        if self
            .overlay
            .as_ref()
            .is_none_or(|(old, all, _)| !Arc::ptr_eq(old, &map) || *all != self.all_changes)
        {
            let texture = ui.ctx().load_texture(
                "ICE changes",
                map.overlay(size, self.all_changes),
                TextureOptions::NEAREST,
            );
            self.overlay = Some((map.clone(), self.all_changes, texture));
        }
        painter.image(
            self.overlay.as_ref().unwrap().2.id(),
            rect,
            uv,
            Color32::WHITE,
        );
        let count = if self.all_changes {
            map.count
        } else {
            map.strong
        };
        let area = painter.clip_rect().shrink(8.);
        let stacked = map.hybrid > 0 && area.width() < 392.;
        let width: f32 = if map.hybrid > 0 && !stacked {
            392.
        } else {
            232.
        };
        let height = if stacked { 46. } else { 28. };
        let badge = Rect::from_min_size(area.min, vec2(width.min(area.width()), height));
        painter.rect_filled(badge, 5, CANVAS);
        let mut controls = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("ice-repairs")
                .max_rect(badge.shrink2(vec2(8., 3.))),
        );
        controls.set_clip_rect(badge);
        controls.horizontal_centered(|ui| {
            let total = RichText::new(format!("ICE  ·  {count} px"))
                .color(Color32::from_rgb(255, 113, 138))
                .size(12.);
            let hybrid = |label| {
                RichText::new(format!("{label}  ·  {} px", map.hybrid))
                    .color(ACCENT)
                    .size(12.)
            };
            if stacked {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    ui.label(total);
                    ui.label(hybrid("Hybrid"));
                });
            } else {
                ui.label(total);
                if map.hybrid > 0 {
                    ui.label(hybrid("Hybrid only"));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.checkbox(&mut self.all_changes, "All changes")
                    .on_hover_text("Include changes below 16/255. Hybrid differences always show.");
            });
        });
    }
    pub(crate) fn open_sample(&mut self) -> anyhow::Result<PathBuf> {
        let dir = if let Some(dir) = &self.sample_dir {
            std::fs::create_dir_all(dir)?;
            dir.as_path()
        } else {
            if self.sample.is_none() {
                self.sample = Some(tempfile::tempdir()?);
            }
            self.sample.as_ref().unwrap().path()
        };
        let path = dir.join("Emulsion Sample.dng");
        if !path.exists() {
            use std::io::Write;
            let mut pending = tempfile::NamedTempFile::new_in(dir)?;
            pending.write_all(include_bytes!("../../docs/Emulsion-Sample.dng"))?;
            pending.persist_noclobber(&path)?;
        }
        Ok(path)
    }
}

impl Desktop {
    pub(super) fn file_actions_allowed(&self) -> bool {
        !self.busy
            && !self.closing
            && !self.calibration.open
            && self.new_roll.is_none()
            && self.pending_tiff.is_none()
            && self.confirm_strip_action.is_none()
            && self.roll_view.pending.is_none()
            && !self.studio.show_preferences
            && !self.studio.about
    }

    pub fn studio_keys(&mut self, ctx: &egui::Context) {
        let allowed = self.file_actions_allowed();
        #[cfg(target_os = "macos")]
        if let Some(native) = &mut self.studio.native
            && let Some(command) = native.next(
                &self.studio.journal.data.recent,
                allowed,
                self.review.is_some(),
            )
        {
            self.studio_action(ctx, &command);
            return;
        }
        if self.studio.about
            || self.studio.info
            || self.studio.show_scanner_info
            || self.studio.summary.is_some()
        {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.studio.about = false;
                self.studio.info = false;
                self.studio.show_scanner_info = false;
                self.studio.summary = None;
            }
            return;
        }
        if allowed && !egui::Popup::is_any_open(ctx) {
            use egui::{Key, Modifiers as M};
            for (key, mods, command) in [
                (Key::O, M::COMMAND | M::SHIFT, "folder"),
                (Key::I, M::COMMAND, "info"),
                (Key::R, M::COMMAND | M::SHIFT, "summary"),
                (Key::D, M::COMMAND | M::SHIFT, "repairs"),
            ] {
                if ctx.input_mut(|i| i.consume_key(mods, key)) {
                    self.studio_action(ctx, command);
                    break;
                }
            }
        }
    }
    pub fn studio_action(&mut self, ctx: &egui::Context, command: &str) {
        if command == "quit" {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.pending_tiff.is_some()
            || self.confirm_strip_action.is_some()
            || self.new_roll.is_some()
            || self.studio.about
        {
            return;
        }
        match command {
            "about" => {
                self.studio.licences = false;
                self.studio.about = true;
            }
            "info" => self.studio.info = !self.studio.info,
            "summary" => self.studio.summary = Some(self.roll_summary()),
            "repairs" => {
                if self.current_images().is_some_and(|im| im.changes.is_some()) {
                    self.show_ir = false;
                    self.show_before_ice = false;
                    self.prefer_after_ice = true;
                    if let Some(review) = &mut self.review {
                        review.before_ice = false;
                    }
                    self.studio.repairs = !self.studio.repairs;
                } else if !self.busy && !self.error {
                    self.status = "Select After ICE on a saved DNG to see repairs.".into();
                }
            }
            "diagnostics" if !self.busy => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("Emulsion diagnostics.txt")
                    .add_filter("Text", &["txt"])
                    .save_file()
                {
                    match std::fs::write(path, self.studio.journal.diagnostics()) {
                        Ok(()) => {
                            self.status = "Diagnostics saved".into();
                            self.error = false;
                        }
                        Err(e) => {
                            self.status = format!("Could not save diagnostics. {e}");
                            self.error = true;
                        }
                    }
                }
            }
            _ if !self.file_actions_allowed() => {}
            "setup" => {
                let folder = self
                    .review
                    .as_ref()
                    .and_then(|r| r.path().parent())
                    .map(|p| roll::root(p).to_owned())
                    .or_else(|| self.folder.clone());
                self.begin_roll_setup(folder);
            }
            "open" => self.choose_scans(),
            "folder" => {
                let mut dialog = rfd::FileDialog::new().set_title("Open roll for review");
                if let Some(folder) = &self.folder {
                    dialog = dialog.set_directory(folder);
                }
                if let Some(folder) = dialog.pick_folder() {
                    self.review_scans(vec![folder]);
                }
            }
            "sample" => match self.studio.open_sample() {
                Ok(path) => self.review_scans(vec![path]),
                Err(e) => {
                    self.status = format!("Could not open sample. {e}");
                    self.error = true;
                }
            },
            "close" if self.review.is_some() => self.close_review(),
            _ => {
                if let Some(index) = command
                    .strip_prefix("recent")
                    .and_then(|s| s.parse::<usize>().ok())
                    && let Some(path) = self.studio.journal.data.recent.get(index).cloned()
                {
                    self.review_scans(vec![path]);
                }
            }
        }
    }

    pub fn app_menu(&mut self, ui: &mut Ui) {
        let mut action = None;
        let label = (
            RichText::new("Emulsion").strong().color(ACCENT),
            Icon::ChevronDown.atom(),
        );
        let diagnostics = "Device model, settings, timings and error categories. Excludes images, paths and serial numbers.";
        ui.menu_button(label, |ui| {
            ui.set_min_width(206.);
            ui.add_enabled_ui(self.file_actions_allowed(), |ui| {
                for (id, title) in [
                    ("setup", "Roll setup…"),
                    ("open", "Open scans…"),
                    ("folder", "Open roll…"),
                    ("sample", "Open sample scan"),
                ] {
                    if ui.button(title).clicked() {
                        action = Some(id.to_owned());
                        ui.close();
                    }
                }
                if !self.studio.journal.data.recent.is_empty() {
                    ui.menu_button("Recent rolls", |ui| {
                        for (i, p) in self.studio.journal.data.recent.iter().enumerate() {
                            if ui
                                .button(file_name(p))
                                .on_hover_text(p.display().to_string())
                                .clicked()
                            {
                                action = Some(format!("recent{i}"));
                                ui.close();
                            }
                        }
                    });
                }
            });
            ui.separator();
            for (id, title) in [
                ("summary", "Roll summary…"),
                ("info", "Scan information…"),
                ("repairs", "Show ICE repairs"),
            ] {
                let enabled =
                    id != "repairs" || self.current_images().is_some_and(|i| i.changes.is_some());
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::selectable(id == "repairs" && self.studio.repairs, title),
                    )
                    .clicked()
                {
                    action = Some(id.into());
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .add_enabled(!self.busy, egui::Button::new("Export diagnostics…"))
                .on_hover_text(diagnostics)
                .clicked()
            {
                action = Some("diagnostics".into());
                ui.close();
            }
            if ui.button("About Emulsion").clicked() {
                action = Some("about".into());
                ui.close();
            }
        });
        if let Some(id) = action {
            self.studio_action(ui.ctx(), &id);
        }
    }

    pub fn status_tools(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.studio.log_error {
            ui.colored_label(WARNING, "Scan log incomplete")
                .on_hover_text(error);
        }
        if self.studio.journal.problem {
            ui.colored_label(WARNING, "Session not saved");
        }
        if self.studio.restore_hint
            && !self.busy
            && self.review.is_none()
            && ui.small_button("Interrupted queue…").clicked()
        {
            self.studio_action(ui.ctx(), "summary");
        }
        if self.review.is_none() && self.connected.is_some() && !self.frames.is_empty() {
            let (message, color) = if self.manual_mount {
                ("Holder loaded", ACCENT)
            } else {
                match self.studio.eject {
                    Some(true) => ("Strip loaded · Auto-eject off", ACCENT),
                    Some(false) => ("Strip · Auto-eject unconfirmed", WARNING),
                    None => ("Strip detected", MUTED),
                }
            };
            ui.label(RichText::new(message).size(12.).color(color))
                .on_hover_text("Last scanner check");
        }
    }

    pub fn welcome(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let rect = Rect::from_center_size(
            area.center(),
            vec2(
                500.,
                if self.studio.journal.data.recent.is_empty() {
                    302.
                } else {
                    364.
                },
            ),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.vertical_centered(|ui| {
                self.studio.logo(ui, 94.);
                ui.add_space(4.);
                ui.label(RichText::new("Emulsion").size(29.).strong());
                ui.label(
                    RichText::new("Connect a scanner or drop a roll here.")
                        .size(16.)
                        .color(MUTED),
                );
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    let has_roll = self.roll_view.has_frames();
                    ui.add_space((ui.available_width() - if has_roll { 406. } else { 269. }) * 0.5);
                    if has_roll {
                        self.roll_button(ui);
                    }
                    for (id, label) in [("open", "Open scans…"), ("folder", "Open roll…")] {
                        let mut button = egui::Button::new(label).min_size(vec2(130., 34.));
                        if id == "open" {
                            button = action_button(label).min_size(vec2(130., 34.));
                        }
                        if ui.add_enabled(!self.busy, button).clicked() {
                            self.studio_action(ui.ctx(), id);
                        }
                    }
                });
                ui.label(
                    RichText::new("DNG  /  TIFF     ·     Review, compare ICE and export offline")
                        .size(12.)
                        .color(MUTED),
                );
                if ui
                    .add_enabled(
                        !self.busy,
                        egui::Button::new(RichText::new("Open sample scan").color(ACCENT))
                            .frame(false),
                    )
                    .on_hover_text(
                        "Synthetic slide with infrared dust, scratches and two exposures",
                    )
                    .clicked()
                {
                    self.studio_action(ui.ctx(), "sample");
                }
                if let Some(p) = self.studio.journal.data.recent.first().cloned() {
                    ui.add_space(8.);
                    ui.separator();
                    if ui
                        .add_enabled(
                            !self.busy,
                            egui::Button::new((
                                Icon::Folder.atom(),
                                format!("Recent  ·  {}", file_name(&p)),
                            ))
                            .frame(false),
                        )
                        .on_hover_text(p.display().to_string())
                        .clicked()
                    {
                        self.review_scans(vec![p]);
                    }
                }
            });
        });
    }

    pub fn studio_windows(&mut self, ctx: &egui::Context) {
        self.scanner_preferences_window(ctx);
        if self.studio.about && self.studio.licences {
            let modal = egui::Modal::new(egui::Id::unique("emulsion-licences")).show(ctx, |ui| {
                let size = ctx.content_rect().size();
                ui.set_width((size.x - 64.).clamp(240., 680.));
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        self.studio.licences = false;
                    }
                    ui.heading("Third-party licences");
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height((size.y - 132.).clamp(120., 540.))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(include_str!("../THIRD-PARTY-NOTICES.txt"))
                                .wrap()
                                .selectable(true),
                        );
                    });
            });
            if modal.should_close() {
                self.studio.about = false;
            }
        } else if self.studio.about {
            let modal = egui::Modal::new(egui::Id::unique("about-emulsion")).show(ctx, |ui| {
                ui.set_width(376.);
                ui.vertical_centered(|ui| {
                    ui.add_space(10.);
                    self.studio.logo(ui, 92.);
                    ui.label(RichText::new("Emulsion").size(26.).strong());
                    ui.label(
                        RichText::new(format!("Version {}", version()))
                            .size(12.)
                            .color(MUTED),
                    );
                    ui.add_space(5.);
                    ui.label("Film scanning for Nikon Coolscan scanners");
                    ui.label("Developed by Adrian Stepien");
                    ui.add_space(6.);
                    ui.separator();
                    ui.add_space(6.);
                    ui.hyperlink_to(
                        "Forked from nkscan 0.21.1 (084fd96)",
                        "https://github.com/activexray/nkscan/commit/084fd9687219a6884344f35778ab72095a77b95e",
                    );
                    ui.label("Original software by Kira Shila and contributors");
                    ui.label(RichText::new("MIT or Apache 2.0").color(MUTED));
                    if ui.link("Third-party licences").clicked() {
                        self.studio.licences = true;
                    }
                    ui.label(
                        RichText::new("Independent project. Unaffiliated with Nikon Corporation.")
                            .size(12.)
                            .color(MUTED),
                    );
                    ui.add_space(8.);
                    if ui
                        .add(action_button("Done").min_size(vec2(95., 28.)))
                        .clicked()
                    {
                        self.studio.about = false;
                    }
                    ui.add_space(7.);
                });
            });
            if modal.should_close() {
                self.studio.about = false;
            }
        }
        if self.studio.show_scanner_info
            && let Some(info) = &self.connected
        {
            let media = if self.manual_mount {
                self.mount_loaded
                    .map(|present| if present { "Detected" } else { "Not detected" }.to_string())
            } else {
                match self.frames.len() {
                    0 => None,
                    1 => Some("1 frame detected".into()),
                    count => Some(format!("{count} frames detected")),
                }
            };
            info.window(
                ctx,
                &mut self.studio.show_scanner_info,
                media,
                self.studio.eject,
            );
        }
        if self.studio.info {
            let mut open = true;
            egui::Window::new("Scan information")
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| self.scan_information(ui));
            self.studio.info = open;
        }
        self.summary_window(ctx);
    }

    fn scan_information(&self, ui: &mut Ui) {
        ui.set_min_width(312.);
        let Some(images) = self.current_images() else {
            ui.label("Select a preview or a saved scan.");
            return;
        };
        let opened = self.review.as_ref().and_then(|r| r.opened.as_ref());
        let saved = if self.review.is_some() {
            opened.and_then(|o| o.saved_tiff)
        } else {
            self.master_tiff
        };
        let [w, h] = images.rgb.resolution();
        let frame = self
            .frames
            .get(self.active)
            .filter(|_| self.review.is_none());
        if let Some(r) = &self.review {
            ui.strong(r.title());
        } else if let Some(p) = &self.viewed_master {
            ui.strong(file_name(p));
        }
        egui::Grid::new("scan-info")
            .spacing(vec2(18., 9.))
            .show(ui, |ui| {
                let mut row = |key: &str, value: String| {
                    ui.colored_label(MUTED, key);
                    ui.label(value);
                    ui.end_row();
                };
                row("Size", format!("{w} × {h} px"));
                if let Some(dpi) = images.dpi {
                    row("Resolution", format!("{dpi} dpi"));
                }
                if let Some(o) = opened {
                    row("Source", format!("{} · {} bit", o.format.label(), o.bits));
                }
                row(
                    "Channels",
                    if images.ir.is_some() {
                        "RGB + IR"
                    } else {
                        "RGB"
                    }
                    .into(),
                );
                if let Some(s) = saved {
                    row("Film", film_name(s.film).into());
                    row(
                        "Passes",
                        s.multi_exposure
                            .map_or("Single", |step| step.label())
                            .into(),
                    );
                    row("Capture ICE", ice_name(s.ice).into());
                    if let Some(r) = s.readout {
                        row(
                            "Sampling",
                            format!(
                                "{}× · {} CCD line{}",
                                r.samples,
                                r.lines,
                                if r.lines == 1 { "" } else { "s" }
                            ),
                        );
                        for (name, value) in ["Red", "Green", "Blue", "Infrared"]
                            .into_iter()
                            .zip(r.exposure)
                        {
                            if value > 0 {
                                row(name, format!("{:.3} ms", value as f64 / 100_000.));
                            }
                        }
                    } else {
                        row("Readout", "Not recorded".into());
                    }
                }
                if let Some(position) = saved.and_then(|s| s.focus_position) {
                    row("Lens position", position.to_string());
                } else if let Some((_, position, mode)) = frame
                    .and_then(|f| f.lens)
                    .filter(|_| self.viewed_master.is_none())
                {
                    row(
                        "Focus",
                        format!(
                            "{mode:?} · {}",
                            position.map_or("—".into(), |n| n.to_string())
                        ),
                    );
                } else {
                    row("Focus", "Not recorded".into());
                }
                if let Some(q) = images.preview_ice {
                    row("Preview ICE", q.name().into());
                }
                if let Some(c) = &images.changes {
                    row(
                        "Changed",
                        format!(
                            "{} px · {:.3}%",
                            c.count + c.hybrid,
                            100. * (c.count + c.hybrid) as f64 / c.len as f64
                        ),
                    );
                    if images.preview_ice == Some(Mode::Hybrid) {
                        row("vs Normal", format!("{} px", c.hybrid));
                    }
                }
            });
    }
}
