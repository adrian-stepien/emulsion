use super::*;

impl Desktop {
    pub(super) fn discover_scanner(&mut self, ctx: &egui::Context) {
        let Some(when) = self.next_discovery else {
            return;
        };
        if self.busy
            || self.studio.show_preferences
            || self.review.is_some()
            || self.roll_view.open
            || self.roll_view.pending.is_some()
            || self.closing
            || self.calibration.open
            || self.new_roll.is_some()
            || self.confirm_strip_action.is_some()
        {
            return;
        }
        if when > Instant::now() {
            ctx.request_repaint_after(when.saturating_duration_since(Instant::now()));
            return;
        }
        self.next_discovery = None;
        if self.connected.is_some() {
            let poll = if self.auto_find_strip() {
                Command::PollFilm
            } else {
                Command::CheckAdapter
            };
            if self.watch_adapter && self.worker.commands.send(poll).is_err() {
                self.error = true;
                self.status = "The scanner worker stopped.".into();
            }
            return;
        }
        if self.waiting_for_adapter
            && let Some(device) = self.devices.get(self.device_index)
        {
            self.send(
                Command::Connect(device.clone()),
                "Insert a scanner adapter.",
            );
            return;
        }
        match self.devices.as_slice() {
            [] => {
                if self.worker.commands.send(Command::Probe).is_err() {
                    self.error = true;
                    self.status = "The scanner worker stopped.".into();
                }
            }
            [device] if device.opened => {
                self.send(Command::Connect(device.clone()), "Connecting…");
            }
            _ => {}
        }
    }

    pub(super) fn send(&mut self, command: Command, status: &str) {
        if self.busy {
            return;
        }
        self.studio.start(&command, self.film, &self.frames);
        self.worker.cancel.store(false, Ordering::Relaxed);
        self.status = status.into();
        self.error = false;
        self.progress = None;
        self.finishing_file = false;
        self.stopping = false;
        self.finding_frames = matches!(&command, Command::Discover { .. });
        self.calibrating = matches!(&command, Command::Calibrate);
        self.batch = match &command {
            Command::Scan { jobs, .. } => Some(ScanBatch::new(jobs.len())),
            Command::ResumeTiffs(jobs) => Some(ScanBatch::new(jobs.len())),
            _ => None,
        };
        self.tiff_destination = match &command {
            Command::ResumeTiffs(jobs) => jobs.first().map(|(_, path)| roll::tiff_path(path)),
            _ => None,
        };
        self.checking_focus = match &command {
            Command::CheckFocus(job) => Some(job.index),
            _ => None,
        };
        self.pending_focus = None;
        if self.batch.is_some() {
            self.follow_scan = true;
        }
        self.busy = self.worker.commands.send(command).is_ok();
        if !self.busy {
            self.finding_frames = false;
            self.calibrating = false;
            self.batch = None;
            self.tiff_destination = None;
            self.checking_focus = None;
            self.status = "The scanner worker stopped.".into();
            self.error = true;
        }
    }

    pub(super) fn clear_filmstrip(&mut self) {
        self.roll_view.detach(&self.frames);
        self.frames.clear();
        self.strip_image = None;
        self.active = 0;
        self.edit_frame = false;
        // An adapter update arriving as Open Scans starts must leave the
        // separate file viewer alone.
        if self.review.is_some() {
            self.pending_focus = None;
            self.focus_window = false;
            return;
        }
        self.view_master(None);
        self.ice_cache = ice::Cache::default();
        self.tool = Tool::View;
        self.focus_window = false;
        self.pending_focus = None;
        self.live_capture = None;
        self.scan_frame = None;
        self.show_ir = false;
        self.reset_view();
    }

    pub(super) fn open_calibration(&mut self) {
        self.calibration.open = true;
        self.read_shading();
    }

    pub(super) fn read_shading(&mut self) {
        self.calibration.current = None;
        self.send(Command::ReadShading, "Reading shading tables…");
    }

    pub(super) fn request_strip_action(&mut self, action: StripAction) {
        if matches!(action, StripAction::Calibrate) || self.has_strip_work() {
            self.confirm_strip_action = Some(action);
        } else {
            self.apply_strip_action(action);
        }
    }

    pub(super) fn find_frames(&mut self, on_insert: bool) {
        if self.manual_mount {
            self.send(Command::CheckFrame(self.film), "Checking frame…");
        } else {
            self.send(
                Command::Discover {
                    film: self.film,
                    format: self.frame_size,
                    on_insert,
                },
                "Finding frames…",
            );
        }
    }

    pub(super) fn apply_strip_action(&mut self, action: StripAction) {
        match action {
            StripAction::FindFrames => self.find_frames(false),
            StripAction::Disconnect => self.send(Command::Disconnect, "Disconnecting…"),
            StripAction::Calibrate => self.send(Command::Calibrate, "Calibrating scanner…"),
            StripAction::Eject(media) => self.send(Command::Eject, &format!("Ejecting {media}…")),
            StripAction::ChangeFilm(film) => {
                self.film = film;
                self.restore_slide_exposure();
                self.clear_filmstrip();
                self.status = if self.manual_mount {
                    self.mount_loaded = None;
                    "Checking frame…".into()
                } else if self.connected.is_some() {
                    "Film type changed. Find the frames again.".into()
                } else {
                    format!("{} selected.", film_name(self.film))
                };
                self.remember_save_preferences();
            }
        }
    }

    pub(super) fn strip_confirmation(&mut self, ctx: &egui::Context) {
        let Some(action) = self.confirm_strip_action else {
            return;
        };
        let (title, label) = match action {
            StripAction::FindFrames if self.manual_mount => {
                ("Reset current frame".into(), "Check frame".into())
            }
            StripAction::FindFrames => ("Find frames again?".into(), "Find frames".into()),
            StripAction::Disconnect => ("Disconnect scanner?".into(), "Disconnect".into()),
            StripAction::Calibrate => ("Shading calibration".into(), "Calibrate".into()),
            StripAction::ChangeFilm(_) => ("Change film type?".into(), "Change film type".into()),
            StripAction::Eject(media) => (format!("Eject {media}?"), format!("Eject {media}")),
        };
        let modal = egui::Modal::new(egui::Id::unique("strip-confirmation"));
        let opening = ctx.memory(|memory| memory.top_modal_layer() != Some(modal.area.layer()));
        let dialog = modal.show(ctx, |ui| {
            ui.set_width(330.0);
            ui.heading(title);
            if matches!(action,StripAction::Calibrate) {
                ui.label("Remove all film first. Calibration replaces the scanner’s shading tables and may move the adapter.");
            } else if self.manual_mount {
                ui.label("The current frame will leave the scanner view.");
            } else {
                ui.label("The current strip will leave the scanner view.");
            }
            if self.frames.iter().any(FilmFrame::awaiting_tiff) {
                ui.label("You can export any pending TIFF from its saved DNG.");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let accepted = ui.add(action_button(label)).clicked();
                let cancel = ui.button("Cancel");
                if opening {
                    cancel.request_focus();
                }
                (accepted, cancel.clicked())
            })
            .inner
        });
        if dialog.inner.0 || dialog.inner.1 || dialog.should_close() {
            self.confirm_strip_action = None;
        }
        if dialog.inner.0 && !self.busy {
            self.apply_strip_action(action);
        }
    }
}
