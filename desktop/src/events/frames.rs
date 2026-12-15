use super::*;

impl Desktop {
    pub(super) fn load_filmstrip(
        &mut self,
        ctx: &egui::Context,
        image: Option<egui::ColorImage>,
        frames: Vec<scanner::FrameInfo>,
    ) {
        let texture = |name: String, image| ctx.load_texture(name, image, TextureOptions::LINEAR);
        self.review = None;
        if !self.watch_adapter {
            self.next_discovery = None;
        }
        self.mount_loaded = Some(true);
        self.finding_frames = false;
        self.clear_filmstrip();
        self.strip_image = image.map(|image| texture("Whole strip".into(), image));
        let isolated = frames.iter().position(|frame| frame.isolated);
        self.active = isolated.unwrap_or(0);
        self.frames = frames
            .into_iter()
            .enumerate()
            .map(|(i, info)| FilmFrame {
                streaks: None,
                image: None,
                image_bounds: None,
                preview_stale: false,
                capture: None,
                strip_reference: info.thumbnail.clone(),
                preview_gain: None,
                thumbnail: info
                    .thumbnail
                    .map(|image| texture(format!("Thumbnail {}", i + 1), image)),
                bounds: info.bounds,
                feed_start: info.feed_start,
                offset: info
                    .offsets
                    .filter(|offsets| !offsets.is_empty())
                    .map(|positions| FrameOffset {
                        positions,
                        normal_steps: 16_u32.div_ceil(info.offset_step as u32) as i32,
                        applied: 0,
                        requested: 0,
                        feedback: None,
                    }),
                settings: self.roll_settings.clone(),
                crop: preview::FULL,
                focus: None,
                lens: None,
                detail: None,
                queued: isolated.is_none_or(|index| index == i),
                master: None,
                saved: None,
                problem: None,
                previous_save: None,
            })
            .collect();
        self.remember_strip();
    }

    pub(super) fn refresh_shifted_frame(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        previous: i32,
        offset: i32,
        thumbnail: Option<egui::ColorImage>,
        bounds: Option<Rect>,
    ) {
        let frame = &mut self.frames[index];
        self.roll_view.thumbnail(index, thumbnail.as_ref());
        frame.strip_reference = thumbnail.clone();
        frame.thumbnail = thumbnail.map(|image| {
            ctx.load_texture(
                format!("Thumbnail {}", index + 1),
                image,
                TextureOptions::LINEAR,
            )
        });
        frame.bounds = bounds;
        frame.preview_stale = true;
        frame.lens = None;
        frame.detail = None;
        frame.problem = None;
        if frame.move_saved_frame(previous, offset)
            && frame
                .offset
                .as_ref()
                .is_some_and(|setting| setting.requested == offset)
            && self.active == index
            && self.review.is_none()
        {
            let capture = frame.master.clone().or_else(|| frame.saved.clone());
            let view = (self.zoom, self.pan, self.actual_pixels);
            self.view_master(capture);
            (self.zoom, self.pan, self.actual_pixels) = view;
        }
    }

    pub(super) fn preview_ready(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        preview: preview::Frame,
        focused: Focused,
        position: Option<u16>,
    ) {
        let preview::Frame {
            planes: mut images,
            before_ice,
            dpi,
        } = preview;
        self.live_capture = None;
        let preview_ice = before_ice.as_ref().map(|(_, quality)| *quality);
        let mut before_ice = before_ice.map(|(rgb, _)| rgb);
        let mut refresh = false;
        if let Some(frame) = self.frames.get_mut(index) {
            refresh =
                frame.preview_stale || (frame.image.is_some() && self.viewed_master.is_none());
            let reference = frame
                .strip_reference
                .as_ref()
                .filter(|_| self.film == Film::Negative);
            let original = before_ice.as_ref().map_or(&images.rgb, |rgb| &rgb.image);
            frame.preview_gain = reference.and_then(|reference| {
                preview::match_negative_preview(original, reference, original.resolution()[0])
            });
            if let Some(gain) = frame.preview_gain {
                preview::apply_display_gain(&mut images.rgb, gain);
                if let Some(original) = &mut before_ice {
                    preview::apply_display_gain(&mut original.image, gain);
                }
            }
            self.roll_view
                .preview(index, frame, &images, before_ice.as_ref(), preview_ice, dpi);
            let mut displayed =
                Images::new(ctx, &format!("Preview {}", index + 1), images, Some(dpi));
            if let Some(before_ice) = before_ice {
                let original =
                    RgbTextures::new(ctx, &format!("Before ICE {}", index + 1), before_ice);
                displayed.before_ice = Some(original.image);
                displayed.positive_before_ice = original.positive;
            }
            displayed.preview_ice = preview_ice.map(Into::into);
            frame.image = Some(displayed);
            frame.image_bounds = frame.bounds;
            frame.preview_stale = false;
            let mode = match (focused, frame.settings.focus_mode) {
                (Focused::Skipped, _) => FocusMode::Hold,
                (_, mode @ FocusMode::Manual(_)) => mode,
                _ => FocusMode::Auto,
            };
            frame.lens = Some((focused, position, mode));
            frame.detail = None;
        }
        if self.active == index && self.review.is_none() {
            let view = (self.zoom, self.pan, self.actual_pixels);
            self.view_master(None);
            self.focus_window = self.tool == Tool::Focus;
            if refresh {
                (self.zoom, self.pan, self.actual_pixels) = view;
            } else {
                self.show_before_ice = false;
                self.reset_view();
            }
        }
    }
    pub(super) fn focus_checked(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        mut detail: scanner::FocusDetail,
    ) {
        if self.pending_focus.as_ref().is_some_and(|job| {
            job.index == index
                && job.focus == detail.target
                && job.settings.focus_mode == detail.mode
        }) {
            self.pending_focus = None;
        }
        if let Some(frame) = self.frames.get_mut(index)
            && frame.focus == detail.target
            && frame.settings.focus_mode == detail.mode
        {
            if let Some(gain) = frame.preview_gain {
                preview::apply_display_gain(&mut detail.image, gain);
            }
            frame.lens = Some((detail.focused, detail.position, frame.settings.focus_mode));
            frame.detail = Some(CheckedFocus {
                texture: ctx.load_texture(
                    format!("Focus check {}", index + 1),
                    detail.image,
                    TextureOptions::NEAREST,
                ),
                dpi: detail.dpi,
                target: detail.target,
                mode: detail.mode,
                point: detail.point,
            });
        }
    }

    pub(super) fn scan_started(&mut self, index: usize) {
        if let Some(frame) = self.frames.get_mut(index) {
            frame.problem = None;
        }
        self.finishing_file = false;
        self.tiff_destination = None;
        self.scan_frame = Some(index);
        if let Some(batch) = &mut self.batch {
            batch.current_file = self
                .frames
                .get(index)
                .filter(|frame| frame.awaiting_tiff())
                .and_then(|frame| frame.master.clone());
        }
        self.live_capture = None;
        if !self.stopping {
            self.status = format!("Preparing frame {}…", index + 1);
            self.progress = None;
        }
        if self.follow_scan {
            self.active = index;
            self.review = None;
            self.view_master(
                self.batch
                    .as_ref()
                    .and_then(|batch| batch.current_file.clone()),
            );
            self.reset_view();
        }
    }

    pub(super) fn frame_archived(&mut self, index: usize, path: PathBuf) {
        if let Some(batch) = &mut self.batch {
            batch.current_file = Some(path.clone());
        }
        if let Some(frame) = self.frames.get_mut(index) {
            frame.problem = None;
            frame.previous_save = None;
            if frame.master.as_ref() != Some(&path) {
                frame.saved = None;
            }
            frame.master = Some(path.clone());
            frame.keep_final_capture(&mut self.live_capture, index);
            if self.batch.is_some() && self.follow_scan {
                self.active = index;
                self.review = None;
                self.view_master(Some(path));
            }
        }
    }

    pub(super) fn frame_saved(&mut self, index: usize, path: PathBuf) {
        if let Some(frame) = self.frames.get_mut(index) {
            frame.problem = None;
            frame.previous_save = None;
            let from_master = frame
                .master
                .as_deref()
                .is_some_and(|master| master == path || roll::paired(master, &path));
            if let Some(batch) = &mut self.batch {
                batch.saved += 1;
                if self.scan_frame == Some(index) && !from_master {
                    batch.current_file = Some(path.clone());
                }
            }
            if from_master
                && let Some(master) = &frame.master
                && master != &path
                && self.viewed_master.as_ref() == Some(master)
                && let Some(saved) = &mut self.master_tiff
            {
                saved.target = ice::Target::read(master, saved.crop, saved.ice).ok();
            }
            frame.saved = Some(path.clone());
            frame.queued = false;
            if !from_master {
                frame.master = None;
                frame.keep_final_capture(&mut self.live_capture, index);
                if self.batch.is_some() && self.follow_scan {
                    self.active = index;
                    self.review = None;
                    self.view_master(Some(path));
                }
            }
        }
    }
}
