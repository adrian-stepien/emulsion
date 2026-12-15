use super::*;

mod files;
mod frames;

impl Desktop {
    pub(super) fn handle_events(&mut self, ctx: &egui::Context) {
        self.sync_roll_view();
        while let Ok(event) = self.worker.events.try_recv() {
            self.studio.record(&event);
            self.worker_event(ctx, event);
        }
        // A save or frame change above can make a pending read obsolete.
        while let Ok(result) = self.master_reader.results.try_recv() {
            self.master_result(ctx, result);
        }
        self.roll_view.sync(&self.frames);
        self.apply_requested_offset();
        self.finish_insertion();
        self.restore_active_preview(ctx);
    }

    fn worker_event(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::AutoEjectOff(_) | Event::PlannedReadout(..) | Event::ScanReadout(..) => {}
            Event::Shading(view, tables) => self.calibration.received(view, tables),
            Event::Blank(slot, blank) => self.calibration.blanks[slot] = Some(blank),

            Event::Devices(devices) => self.devices_found(devices),
            Event::AdapterChecked(loaded) => self.adapter_checked(loaded),
            Event::Connected {
                mount,
                watch_adapter,
                info,
                resolutions,
                focus_range,
                can_calibrate,
                can_multisample,
                can_multi_expose,
                can_scan_two_lines,
                eject_media,
            } => {
                self.connect_adapter(mount, watch_adapter, *info, resolutions);
                self.focus_range = focus_range;
                self.can_calibrate = can_calibrate;
                self.can_multisample = can_multisample;
                self.can_multi_expose = can_multi_expose;
                if !can_multisample {
                    self.roll_settings.samples = 1;
                }
                self.restore_slide_exposure();
                self.can_scan_two_lines = can_scan_two_lines;
                self.eject_media = eject_media;
                self.clear_filmstrip();
            }

            Event::Disconnected => self.disconnect_adapter(false),
            Event::NoAdapter => self.disconnect_adapter(true),
            Event::StripCleared => {
                self.mount_loaded = None;
                self.clear_filmstrip();
            }

            Event::Filmstrip { image, frames } => self.load_filmstrip(ctx, image, frames),
            Event::FrameShifted {
                index,
                requested,
                offset,
                changed,
                thumbnail,
                bounds,
            } => {
                if let Some(setting) = self
                    .frames
                    .get_mut(index)
                    .and_then(|frame| frame.offset.as_mut())
                {
                    let previous = setting.applied;
                    setting.applied = offset;
                    if setting.requested == requested {
                        setting.requested = offset;
                    }
                    if changed {
                        self.refresh_shifted_frame(ctx, index, previous, offset, thumbnail, bounds);
                    }
                }
            }
            Event::Preview(index, preview, focused, position) => {
                self.preview_ready(ctx, index, preview, focused, position)
            }
            Event::FocusChecked { index, detail } => self.focus_checked(ctx, index, detail),
            Event::Opened(path, scan) => self.review_opened(ctx, path, scan),
            Event::ReviewedIce(path, image, mode) => self.review_ice_ready(ctx, path, image, mode),
            Event::ArchiveSelection(paths) => {
                if let Some(review) = &mut self.review {
                    review.nkscan_paths = paths;
                }
            }
            Event::HdriSelection(paths, inputs) => {
                if let Some(review) = &mut self.review {
                    review.hdri_paths = paths;
                    review.tiff_inputs = inputs;
                }
            }

            Event::UpdatedTiff(update, target) => self.tiff_updated(update, target),
            Event::ExportedTiff(path) => self.tiff_exported(path),
            Event::ScanRows(index, report) => {
                if let Some(frame) = self.frames.get_mut(index) {
                    self.session_streaks
                        .replace(frame.streaks.as_ref(), &report);
                    frame.streaks = Some(report);
                }
            }

            Event::ScanStarted(index) => self.scan_started(index),
            Event::CaptureFocus(index, focused, position, mode) => {
                if let Some(frame) = self.frames.get_mut(index) {
                    frame.lens = Some((focused, position, mode));
                }
            }
            Event::Capturing { source, patch, dpi } => {
                LiveCapture::update(&mut self.live_capture, ctx, source, patch, dpi);
            }

            Event::Archived(index, path) => self.frame_archived(index, path),
            Event::TiffDestination(path) => self.tiff_destination = Some(path),
            Event::Saved(index, path) => self.frame_saved(index, path),
            Event::FrameProblem(index, problem) => {
                if let Some(frame) = self.frames.get_mut(index) {
                    frame.problem = Some(problem);
                }
            }
            Event::Activity(message) => self.scanner_activity = message,
            Event::Progress(label, progress) => {
                if !self.stopping {
                    self.finishing_file = false;
                    self.status = label;
                    self.progress = Some(progress);
                }
            }
            Event::FinishingFile(label) => {
                self.finishing_file = true;
                self.progress = None;
                if !self.stopping {
                    self.status = label;
                }
            }

            Event::Done(message) => self.finish_operation(message, false),
            Event::Failed(message) => self.finish_operation(message, true),
        }
    }

    fn devices_found(&mut self, devices: Vec<Device>) {
        self.devices = devices;
        self.device_index = 0;
        let now = Instant::now();
        self.next_discovery = match self.devices.as_slice() {
            [] => Some(now + Duration::from_secs(3)),
            [device] if device.opened => Some(now),
            _ => None,
        };
        if !self.busy && self.review.is_none() && !self.error {
            self.status = match self.devices.as_slice() {
                [] => "Waiting for a scanner…".into(),
                [device] if !device.opened => {
                    format!("{} · Choose Refresh when available.", device.name())
                }
                [_] => "Connecting…".into(),
                _ => "Choose a scanner and click Connect.".into(),
            };
        }
    }

    fn adapter_checked(&mut self, loaded: Option<bool>) {
        if self.connected.is_some() {
            self.next_discovery = Some(Instant::now() + Duration::from_secs(2));
        }
        let Some(loaded) = loaded else { return };
        if self.connected.is_none()
            || (!self.manual_mount && !self.auto_find_strip())
            || self.busy
            || self.review.is_some()
            || self.roll_view.open
            || self.roll_view.pending.is_some()
            || self.new_roll.is_some()
            || self.confirm_strip_action.is_some()
            || self.calibration.open
            || self.studio.show_preferences
            || self.closing
            || self.mount_loaded == Some(loaded)
        {
            return;
        }
        let previous = self.mount_loaded.replace(loaded);
        if !loaded {
            self.studio.insertion_pending = false;
            if self.manual_mount {
                self.status = scanner::NO_MOUNT_MEDIA.into();
                self.error = false;
            }
            return;
        }
        // A first poll after enabling the setting may see the current strip.
        if !self.frames.is_empty() && previous != Some(false) {
            return;
        }
        if self.has_strip_work() {
            self.request_strip_action(StripAction::FindFrames);
            return;
        }
        self.find_frames(true);
        self.studio.insertion_pending = self.busy;
    }

    fn connect_adapter(
        &mut self,
        mount: bool,
        watch_adapter: bool,
        info: ScannerInfo,
        resolutions: Vec<u16>,
    ) {
        self.next_discovery = watch_adapter.then(Instant::now);
        self.watch_adapter = watch_adapter;
        self.frame_size = None;
        self.studio.insertion_pending = false;
        self.waiting_for_adapter = false;
        self.manual_mount = mount;
        self.mount_loaded = None;
        self.confirm_strip_action = None;
        if self.connected.is_some() {
            self.status = if mount {
                "Checking the MA-21…"
            } else {
                "Adapter changed. Select Find frames."
            }
            .into();
            self.error = false;
        }
        self.session_streaks = streaks::History::default();
        self.calibration = Default::default();
        let dpi = info.optical_dpi[0];
        self.connected = Some(info);
        if self.roll_settings.dpi == self.optical_dpi
            || !resolutions.contains(&self.roll_settings.dpi)
        {
            self.roll_settings.dpi = dpi;
            self.roll_settings.check_ice_resolution();
        }
        self.optical_dpi = dpi;
        self.resolutions = resolutions;
    }

    fn disconnect_adapter(&mut self, waiting_for_adapter: bool) {
        self.calibration = Default::default();
        self.waiting_for_adapter = waiting_for_adapter;
        self.watch_adapter = false;
        self.frame_size = None;
        self.studio.insertion_pending = false;
        self.studio.show_preferences = false;
        self.manual_mount = false;
        self.mount_loaded = None;
        self.confirm_strip_action = None;
        self.next_discovery = self
            .waiting_for_adapter
            .then(|| Instant::now() + Duration::from_secs(2));
        if self.waiting_for_adapter {
            self.status = "Insert a scanner adapter.".into();
            self.error = false;
        }
        self.connected = None;
        self.studio.show_scanner_info = false;
        self.focus_range = None;
        self.can_calibrate = false;
        self.can_multisample = true;
        self.can_multi_expose = false;
        self.can_scan_two_lines = false;
        self.eject_media = None;
        self.clear_filmstrip();
    }

    fn finish_operation(&mut self, mut message: String, failed: bool) {
        self.scanner_activity = None;
        if failed || self.stopping {
            self.studio.insertion_pending = false;
            self.pending_focus = None;
            if failed
                && !self.stopping
                && let Some(review) = &mut self.review
                && review.opened.is_none()
                && review.hdri_paths.contains(&review.paths[review.index])
            {
                review
                    .unreadable_hdri
                    .insert(review.paths[review.index].clone());
            }
            if let Some(review) = &mut self.review {
                if review.pending_ice_update().is_some() {
                    review.ice_update_stopped = true;
                    if self.stopping && !failed && !self.closing {
                        message = "ICE preview stopped. Select After ICE to retry.".into();
                    }
                }
                if review
                    .opened
                    .as_ref()
                    .is_some_and(|image| image.images.preview_ice.is_none())
                {
                    review.before_ice = true;
                }
            }
        }
        if let Some(index) = self.adjusting.take()
            && (failed || self.stopping)
            && let Some(offset) = self
                .frames
                .get_mut(index)
                .and_then(|frame| frame.offset.as_mut())
        {
            offset.requested = offset.applied;
        }
        self.live_capture = None;
        self.scan_frame = None;
        self.checking_focus = None;
        if let Some(batch) = self.batch.take() {
            if message == "Stopped" {
                message = format!(
                    "Stopped · {} of {} saved in {}",
                    batch.saved,
                    batch.total,
                    batch.elapsed()
                );
            } else if !failed {
                message.push_str(&format!(" in {}", batch.elapsed()));
            }
        }
        self.error = failed;
        self.status = message;
        self.busy = false;
        self.finding_frames = false;
        self.calibrating = false;
        self.tiff_destination = None;
        self.stopping = false;
        self.progress = None;
        self.finishing_file = false;
    }
}
