use super::*;

impl Desktop {
    pub(super) fn request_frame_offset(&mut self, ctx: &egui::Context, index: usize, offset: i32) {
        if !frame_offset_limits(&self.frames, index).contains(&offset) {
            self.status = "That position would cross a neighbouring frame.".into();
            return;
        }
        let frame = &mut self.frames[index];
        if frame.awaiting_tiff() {
            return;
        }
        let Some(position) = &mut frame.offset else {
            return;
        };
        let direction = (position.requested - offset).signum();
        if direction == 0 {
            return;
        }
        position.feedback = Some((direction, ctx.input(|input| input.time)));
        position.requested = offset;
        if self.active != index || self.master_bounds.is_none() {
            let view = (self.zoom, self.pan, self.actual_pixels);
            self.view_master(None);
            (self.zoom, self.pan, self.actual_pixels) = view;
        }
        self.tool = Tool::View;
        self.focus_window = false;
        self.apply_requested_offset();
        ctx.request_repaint();
    }

    pub(super) fn apply_requested_offset(&mut self) {
        if self.busy {
            return;
        }
        if let Some((index, offset)) = self.frames.iter().enumerate().find_map(|(index, frame)| {
            let offset = frame.offset.as_ref()?;
            (offset.requested != offset.applied).then_some((index, offset.requested))
        }) {
            self.send(
                Command::SetStripOffset { index, offset },
                "Adjusting frame position…",
            );
            self.adjusting = self.busy.then_some(index);
        }
    }

    pub(super) fn filmstrip(&mut self, ui: &mut Ui, image_height: f32) {
        // Keep the previous selection until measurement succeeds, but never
        // overlay its frame boundaries or controls on incoming film.
        if self.finding_frames {
            let live = self
                .live_capture
                .as_ref()
                .filter(|c| c.source == LiveSource::Strip);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Filmstrip").strong());
                let message = match live {
                    None => "Preparing strip…".into(),
                    Some(c) if c.columns == c.total => "Locating frames…".into(),
                    Some(c) => format!("Reading strip · {}%", c.columns * 100 / c.total),
                };
                ui.label(RichText::new(message).color(MUTED));
            });
            let size = vec2(ui.available_width(), image_height);
            if let Some(live) = live {
                let rect = paint_strip(ui, &live.image, size);
                live.paint_front(ui.painter(), rect);
            } else {
                let (area, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(area, 3, CANVAS);
            }
            return;
        }
        let mut return_to_scan = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Filmstrip").strong());
            if self.batch.is_none() {
                self.roll_button(ui);
                if ui.available_width() > 610.
                    && let Some(message) = self.roll_view.notice.as_ref()
                {
                    ui.colored_label(MUTED, message);
                }
            }
            if let Some(batch) = &self.batch {
                ui.label(
                    RichText::new(format!(
                        "{} of {} saved · {}{}",
                        batch.saved,
                        batch.total,
                        batch.elapsed(),
                        self.studio.eta()
                    ))
                    .color(MUTED),
                );
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                if !self.follow_scan
                    && let Some(i) = self.scan_frame
                {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button("Follow live scan")
                            .on_hover_text(format!(
                                "Return to frame {} and follow the remaining frames.",
                                i + 1
                            ))
                            .clicked()
                        {
                            return_to_scan = Some(i);
                        }
                    });
                }
                return;
            }
            if !self.frames.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!self.busy, |ui| {
                        if ui.small_button("Queue all").clicked() {
                            for frame in self
                                .frames
                                .iter_mut()
                                .filter(|frame| frame.saved_output().is_none())
                            {
                                frame.queued = true;
                            }
                        }
                        if ui.small_button("Clear queue").clicked() {
                            for frame in &mut self.frames {
                                frame.queued = false;
                            }
                        }
                        let index = self.active;
                        if let Some(frame) = self.frames.get(index) {
                            let tooltip = if frame.awaiting_tiff() {
                                "Retry this TIFF from its DNG."
                            } else if frame.saved_output().is_some() {
                                "Rescan this frame to a new file."
                            } else {
                                "Clear the queue and select this frame."
                            };
                            if ui
                                .small_button(format!("Queue only frame {}", index + 1))
                                .on_hover_text(tooltip)
                                .clicked()
                            {
                                for (i, frame) in self.frames.iter_mut().enumerate() {
                                    frame.queued = i == index;
                                }
                            }
                        }
                    });
                });
            }
        });
        if self.frames.is_empty() && self.strip_image.is_none() {
            ui.label(RichText::new("Use Find frames to load the strip.").color(MUTED));
            return;
        }
        let mut adjustment = None;
        let label = ui.painter().layout_no_wrap(
            format!("Frame {}", self.frames.len()),
            egui::TextStyle::Button.resolve(ui.style()),
            TEXT,
        );
        let spacing = ui.spacing();
        let cell_width = (label.size().x
            + spacing.icon_width
            + spacing.icon_spacing
            + spacing.button_padding.x * 2.0)
            .max(48.0)
            + spacing.item_spacing.x;
        let strip = self.strip_image.clone().filter(|strip| {
            let size = strip.resolution_vec2();
            let width = image_height * size.x / size.y;
            let width = if self.frames.len() <= 6 {
                width.min(ui.available_width())
            } else {
                width
            };
            width >= cell_width * self.frames.len() as f32
                && self.frames.iter().all(|frame| {
                    frame
                        .bounds
                        .is_some_and(|bounds| bounds.width() * width >= cell_width)
                })
        });
        let mut selection = if let Some(strip) = strip {
            egui::ScrollArea::horizontal()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    self.continuous_strip(ui, &strip, image_height, cell_width, &mut adjustment)
                })
                .inner
        } else {
            self.thumbnail_strip(ui, image_height, &mut adjustment)
        };
        if let Some((index, offset)) = adjustment {
            self.request_frame_offset(ui.ctx(), index, offset);
            if self.active != index || self.review.is_some() {
                selection = Some(index);
            }
        }
        if let Some(index) = return_to_scan.or(selection) {
            if index != self.active {
                self.pending_focus = None;
            }
            if self.batch.is_some() {
                self.follow_scan = self.scan_frame == Some(index);
            }
            self.active = index;
            self.review = None;
            let frame = &self.frames[index];
            if !adjustment.is_some_and(|(adjusted, _)| adjusted == index) {
                let path = if self.scan_frame == Some(index) {
                    self.batch
                        .as_ref()
                        .and_then(|batch| batch.current_file.clone())
                } else {
                    frame.master.clone().or_else(|| frame.saved.clone())
                };
                self.view_master(path);
            }
            self.reset_view();
        }
    }

    fn continuous_strip(
        &mut self,
        ui: &mut Ui,
        strip: &TextureHandle,
        height: f32,
        cell_width: f32,
        adjustment: &mut Option<(usize, i32)>,
    ) -> Option<usize> {
        let size = strip.resolution_vec2();
        let width = if self.frames.len() <= 6 {
            ui.available_width()
        } else {
            ui.available_width()
                .max(height * size.x / size.y)
                .max(144.0 * self.frames.len() as f32)
        };
        let visible = paint_strip(ui, strip, vec2(width, height));
        if self.frames.is_empty() {
            return None;
        }
        let (queue, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
        let mut selection = None;
        let mut retry = None;
        let limits: Vec<_> = (0..self.frames.len())
            .map(|index| frame_offset_limits(&self.frames, index))
            .collect();
        // Paint captures first. A neighbouring preview must not hide a
        // moved outline or its position marker.
        let mut tiles = Vec::with_capacity(self.frames.len());
        for (i, frame) in self.frames.iter().enumerate() {
            let bounds = frame.bounds.expect("continuous strip has bounds");
            let adjusted = frame.adjusted_bounds();
            let displayed = adjusted.unwrap_or(bounds);
            let tile = Rect::from_min_max(
                position(visible, [displayed.min.x, displayed.min.y]),
                position(visible, [displayed.max.x, displayed.max.y]),
            );
            tiles.push(tile);
            let preview = frame.preview_at_bounds(false, false, false);
            let saved = frame.capture_at_bounds();
            let master = if i == self.active {
                self.master_images
                    .as_ref()
                    .map(|images| &images.rgb)
                    .zip(self.master_bounds)
            } else {
                None
            };
            let preferred =
                if adjusted.is_some() || i == self.active && self.viewed_master.is_none() {
                    master.or(preview).or(saved)
                } else {
                    master.or(saved).or(preview)
                };
            let capture = self
                .live_capture
                .as_ref()
                .filter(|capture| capture.source.index() == Some(i))
                .map(|capture| (&capture.image, bounds))
                .or(preferred);
            if let Some((image, captured)) = capture {
                paint_frame_overlap(ui.painter(), tile, displayed, image, captured);
            }
        }
        let controls_width = if tiles.len() > 6 { 144.0 } else { 128.0 };
        let centres = strip_control_centres(&tiles, queue, controls_width, self.active);
        for (i, frame) in self.frames.iter_mut().enumerate() {
            let tile = tiles[i];
            let title = format!("Frame {}", i + 1);
            // Split any overlap at the nearest frame centre, so the last
            // painted frame doesn't take clicks intended for its neighbour.
            let mut hit = tile;
            if i > 0 {
                hit.min.x = hit
                    .min
                    .x
                    .max(tile.center().x.midpoint(tiles[i - 1].center().x));
            }
            if let Some(next) = tiles.get(i + 1) {
                hit.max.x = hit.max.x.min(tile.center().x.midpoint(next.center().x));
            }
            let response = ui.interact(hit, ui.scope_id().with(("strip-frame", i)), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &title));
            if response.clicked() {
                selection = Some(i);
            }
            let active = i == self.active && self.review.is_none();
            let stroke = if active {
                Stroke::new(2.0, ACCENT)
            } else if self.scan_frame == Some(i) {
                Stroke::new(2.0, WARNING)
            } else if response.hovered() {
                Stroke::new(1.5, Color32::WHITE)
            } else {
                Stroke::new(1.0, MUTED)
            };
            ui.painter().add(
                egui::epaint::RectShape::stroke(tile, 0, stroke, StrokeKind::Inside)
                    .with_round_to_pixels(false),
            );
            if let Some((direction, started)) =
                frame.offset.as_ref().and_then(|offset| offset.feedback)
            {
                let progress = ((ui.input(|input| input.time) - started) / 0.24) as f32;
                if progress < 1.0 {
                    let gap = egui::lerp(11.0..=3.0, progress);
                    let x = if direction < 0 {
                        tile.left() + gap
                    } else {
                        tile.right() - gap
                    };
                    let marker = pos2(x, tile.center().y);
                    ui.painter().line_segment(
                        [marker - vec2(0.0, 7.0), marker + vec2(0.0, 7.0)],
                        Stroke::new(2.0, ACCENT.gamma_multiply(1.0 - progress)),
                    );
                    ui.ctx().request_repaint();
                }
            }
            if frame_position_menu(&response, frame, self.busy) {
                *adjustment = Some((i, 0));
            }
            response.on_hover_text(title);
            let control_x = centres[i];
            let status = if hit.width() >= cell_width {
                hit
            } else {
                Rect::from_center_size(
                    pos2(control_x, tile.center().y),
                    vec2(cell_width, tile.height()),
                )
            };
            if frame_status(ui, status, frame, i, self.busy) {
                retry = Some(i);
            }
            let cell = Rect::from_center_size(
                pos2(control_x, queue.center().y),
                vec2(controls_width, queue.height()),
            );
            if let Some(offset) = frame_controls(
                ui,
                cell,
                frame,
                i,
                self.busy,
                self.adjusting.is_some(),
                &limits[i],
            ) {
                *adjustment = Some((i, offset));
            }
        }
        if let Some(index) = retry {
            self.retry_frame_tiff(index);
            return None;
        }
        selection
    }

    fn thumbnail_strip(
        &mut self,
        ui: &mut Ui,
        height: f32,
        adjustment: &mut Option<(usize, i32)>,
    ) -> Option<usize> {
        let mut selection = None;
        let mut retry = None;
        let columns = self.frames.len().clamp(1, 6) as f32;
        let gaps = (columns - 1.0) * ui.spacing().item_spacing.x;
        let min_width = if self.frames.len() > 6 { 140.0 } else { 128.0 };
        let width = ((ui.available_width() - gaps) / columns).clamp(min_width, 188.0);
        let limits: Vec<_> = (0..self.frames.len())
            .map(|index| frame_offset_limits(&self.frames, index))
            .collect();
        egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (i, frame) in self.frames.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.vertical(|ui| {
                            let (rect, response) =
                                ui.allocate_exact_size(vec2(width, height), Sense::click());
                            if response.clicked() {
                                selection = Some(i);
                            }
                            if frame_position_menu(&response, frame, self.busy) {
                                *adjustment = Some((i, 0));
                            }
                            ui.painter().rect_filled(rect, 4, CANVAS);
                            paint_frame_thumbnail(
                                ui,
                                rect.shrink(2.0),
                                frame,
                                self.strip_image.as_ref(),
                                capture_tile(&self.live_capture, frame, i),
                            );
                            let color = if i == self.active && self.review.is_none() {
                                ACCENT
                            } else if self.scan_frame == Some(i) {
                                WARNING
                            } else {
                                BORDER
                            };
                            ui.painter().rect_stroke(
                                rect,
                                4,
                                Stroke::new(1.0, color),
                                StrokeKind::Inside,
                            );
                            if frame_status(ui, rect, frame, i, self.busy) {
                                retry = Some(i);
                            }
                            let (cell, _) =
                                ui.allocate_exact_size(vec2(rect.width(), 28.0), Sense::hover());
                            if let Some(offset) = frame_controls(
                                ui,
                                cell,
                                frame,
                                i,
                                self.busy,
                                self.adjusting.is_some(),
                                &limits[i],
                            ) {
                                *adjustment = Some((i, offset));
                            }
                        });
                    });
                }
            });
        });
        if let Some(index) = retry {
            self.retry_frame_tiff(index);
            return None;
        }
        selection
    }

    pub(super) fn preview_selected(&mut self, infrared: bool) {
        self.start_preview(infrared, None);
    }
}

// Keep the active controls under the moving window. Push neighbours apart
// only as far as necessary to give each checkbox and arrow pair its own space.
fn strip_control_centres(tiles: &[Rect], row: Rect, width: f32, active: usize) -> Vec<f32> {
    let mut centres: Vec<_> = tiles
        .iter()
        .enumerate()
        .map(|(i, tile)| {
            let left = row.left() + (i as f32 + 0.5) * width;
            let right = row.right() - ((tiles.len() - i) as f32 - 0.5) * width;
            tile.center().x.clamp(left, right.max(left))
        })
        .collect();
    for i in (0..active).rev() {
        centres[i] = centres[i].min(centres[i + 1] - width);
    }
    for i in active + 1..centres.len() {
        centres[i] = centres[i].max(centres[i - 1] + width);
    }
    centres
}

fn frame_controls(
    ui: &mut Ui,
    cell: Rect,
    frame: &mut FilmFrame,
    index: usize,
    busy: bool,
    adjusting: bool,
    limits: &RangeInclusive<i32>,
) -> Option<i32> {
    // Keep the queue target centred on its image, with an arrow on either side.
    let width = (cell.width() - 4.0).min(if index >= 9 { 140.0 } else { 132.0 });
    let button = if frame.offset.is_none() {
        0.0
    } else if width < 128.0 {
        26.0
    } else {
        28.0
    };
    let group = Rect::from_center_size(cell.center(), vec2(width, cell.height()));
    if frame.offset.is_some() {
        ui.painter().rect_filled(group, 6, CANVAS);
    }
    let queue = group.shrink2(vec2(button, 0.0));
    frame_queue(ui, queue, frame, index, busy);
    let offset = frame.offset.as_ref()?;
    let editable = (!busy || adjusting) && !frame.awaiting_tiff();
    let mut chosen = None;
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("frame-arrows", index))
            .max_rect(group)
            .layout(Layout::left_to_right(Align::Center)),
    );
    ui.spacing_mut().item_spacing.x = queue.width();
    // A short click and the Option key release can arrive in the same UI pass.
    let fine_on_press = ui.input(|input| {
        input
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                    ..
                } => Some(modifiers.alt),
                _ => None,
            })
            .unwrap_or(input.modifiers.alt)
    });
    for (step, direction) in [(-1, "left"), (1, "right")] {
        // The picture moves opposite to the scan window along the feed axis.
        let hold_key = ui.scope_id().with(step).with("hold");
        let fine = ui
            .data(|data| data.get_temp::<(f64, bool, i32)>(hold_key))
            .map_or(fine_on_press, |(_, fine, _)| fine);
        let target = offset.after_steps(-step, fine, limits);
        let enabled = editable && target != offset.requested;
        let label = format!("Shift frame {} {direction}", index + 1);
        let response = ui.add_enabled(
            enabled,
            egui::Button::new("")
                .small()
                .min_size(vec2(button, cell.height()))
                .sense(Sense::click_and_drag()),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
        let center = response.rect.center();
        let direction = step as f32;
        let color = ui.style().interact(&response).fg_stroke.color;
        let stroke = Stroke::new(1.5, color);
        let tip = center + vec2(5.0 * direction, 0.0);
        ui.painter()
            .line_segment([center - vec2(5.0 * direction, 0.0), tip], stroke);
        ui.painter().line(
            vec![
                tip + vec2(-4.0 * direction, -4.0),
                tip,
                tip + vec2(-4.0 * direction, 4.0),
            ],
            stroke,
        );
        let modifier = if cfg!(target_os = "macos") {
            "Option"
        } else {
            "Alt"
        };
        let tooltip = if editable
            && target == offset.requested
            && offset.after_steps(-step, false, limits) == offset.requested
        {
            "Frame position limit reached.".into()
        } else if offset.after_steps(-step, true, limits) != offset.requested {
            let tip = format!("{modifier}-click for 1 px. Hold to move faster.");
            if offset.positions.iter().any(|p| p.window.inset > 0) {
                format!(
                    "{tip}\nFine steps use {SA21_FINE_LENGTH} px at 4000 dpi. Reset for full width."
                )
            } else {
                tip
            }
        } else if fine {
            format!("Fine limit reached. Release {modifier} for a regular step.")
        } else {
            "Hold to move faster.".into()
        };
        let help = format!("{label}\n{tooltip}");
        let response = response.on_hover_text(&help).on_disabled_hover_text(&help);
        if let Some(steps) = arrow_steps(&ui, &response, hold_key, fine, offset.normal_steps) {
            chosen = Some(offset.after_steps(-step * steps, fine, limits));
        }
    }
    chosen
}

fn arrow_steps(
    ui: &Ui,
    button: &egui::Response,
    key: egui::Id,
    fine: bool,
    normal_steps: i32,
) -> Option<i32> {
    use std::time::Duration;

    let (now, press_start) = ui.input(|input| {
        (
            input.time,
            input
                .pointer
                .press_start_time()
                .filter(|_| input.pointer.primary_down()),
        )
    });
    if let Some(start) = press_start {
        if !button.enabled() || !button.is_pointer_button_down_on() {
            return None;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(30));
        return ui.data_mut(|data| {
            let (start, fine, sent) = data
                .get_temp::<(f64, bool, i32)>(key)
                .unwrap_or((start, fine, 0));
            let total = held_arrow_steps(now - start, fine, normal_steps);
            data.insert_temp(key, (start, fine, total));
            (total > sent).then_some(total - sent)
        });
    }
    let hold = ui.data_mut(|data| data.remove_temp::<(f64, bool, i32)>(key));
    if let Some((start, fine, sent)) = hold {
        let released = button.clicked() || button.drag_stopped_by(egui::PointerButton::Primary);
        let total = held_arrow_steps(now - start, fine, normal_steps);
        return (button.enabled() && released && total > sent).then_some(total - sent);
    }
    button
        .clicked()
        .then(|| held_arrow_steps(0.0, fine, normal_steps))
}

fn held_arrow_steps(seconds: f64, fine: bool, normal_steps: i32) -> i32 {
    const DELAY: f64 = 0.4;
    const INTERVAL: f64 = 0.14;
    const ACCELERATE: f64 = 0.9;

    let repeats = |elapsed: f64| {
        if elapsed < DELAY {
            0
        } else {
            1 + ((elapsed - DELAY) / INTERVAL) as i32
        }
    };
    let count = repeats(seconds);
    if fine {
        return 1 + count;
    }
    let slow = count.min(repeats(ACCELERATE));
    let fast = count - slow;
    normal_steps * (1 + slow + 2 * fast)
}

fn frame_position_menu(response: &egui::Response, frame: &FilmFrame, busy: bool) -> bool {
    let mut reset = false;
    if let Some(offset) = &frame.offset {
        response.context_menu(|ui| {
            if ui
                .add_enabled(
                    !busy && !frame.awaiting_tiff() && offset.applied != 0,
                    egui::Button::new("Reset position"),
                )
                .clicked()
            {
                reset = true;
                ui.close();
            }
        });
    }
    reset
}

fn frame_queue(ui: &mut Ui, cell: Rect, frame: &mut FilmFrame, index: usize, busy: bool) {
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("strip-include", index))
            .max_rect(cell)
            .layout(Layout::top_down(Align::Center)),
    );
    ui.spacing_mut().interact_size.y = cell.height();
    ui.spacing_mut().button_padding.x = 1.0;
    ui.spacing_mut().icon_width = 16.0;
    let label = format!("Frame {}", index + 1);
    if frame.saved_output().is_some() && !frame.queued {
        ui.add_sized(cell.size(), egui::Label::new(label).selectable(false));
    } else {
        ui.add_enabled(!busy, egui::Checkbox::new(&mut frame.queued, label));
    }
}

fn frame_status(ui: &mut Ui, tile: Rect, frame: &mut FilmFrame, index: usize, busy: bool) -> bool {
    if matches!(frame.lens, Some((Focused::NotReached, _, FocusMode::Auto))) {
        let mut warning = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("focus-warning", index))
                .max_rect(tile.shrink(4.0))
                .layout(Layout::left_to_right(Align::Min)),
        );
        warning.set_clip_rect(ui.clip_rect().intersect(tile));
        warning
            .add(
                egui::Label::new(
                    RichText::new("Check focus")
                        .size(12.0)
                        .color(WARNING)
                        .background_color(CANVAS),
                )
                .truncate()
                .selectable(false),
            )
            .on_hover_text("Focus uncertain. Check this frame at 100%.");
    }
    let saved = frame.saved_output();
    if frame.master.is_none() && saved.is_none() && frame.problem.is_none() {
        return false;
    }
    let mut badge = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("frame-status", index))
            .max_rect(tile.shrink(4.0))
            .layout(Layout::right_to_left(Align::Max)),
    );
    badge.set_clip_rect(ui.clip_rect().intersect(tile));
    if let Some(master) = frame.master.as_ref().filter(|_| frame.saved.is_none()) {
        let label = if busy { "TIFF pending" } else { "Retry TIFF" };
        let control = egui::Button::new(RichText::new(label).size(12.0).color(WARNING))
            .small()
            .fill(CANVAS)
            .stroke(Stroke::new(1.0, WARNING));
        let response = badge.add_enabled(!busy, control);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                !busy,
                format!("Retry TIFF for frame {}", index + 1),
            )
        });
        let tooltip = match &frame.problem {
            Some(FrameProblem::Failed(error)) => {
                format!("{error}\n\nResume from {}", master.display())
            }
            _ => format!("Resume from {}", master.display()),
        };
        return response
            .on_hover_text(&tooltip)
            .on_disabled_hover_text(tooltip)
            .clicked();
    }
    let (text, color, tooltip) = match &frame.problem {
        Some(FrameProblem::BaseOnly(reason)) => ("Base only", WARNING, reason.clone()),
        Some(FrameProblem::Failed(error)) => ("Scan failed", WARNING, error.clone()),
        Some(FrameProblem::Stopped) => (
            "Stopped",
            MUTED,
            "This frame is ready to scan again.".into(),
        ),
        None => match saved {
            Some(path) if frame.saved.is_some() => ("Saved", ACCENT, path.display().to_string()),
            Some(path) => (
                "Adjusted",
                WARNING,
                format!("Saved at the previous position\n{}", path.display()),
            ),
            None => return false,
        },
    };
    if saved.is_some() && !frame.queued {
        let button = egui::Button::new((
            RichText::new(text).size(12.0).color(color),
            Icon::ChevronDown.atom(),
        ))
        .small()
        .fill(CANVAS);
        badge.add_enabled_ui(!busy, |ui| {
            let (response, _) =
                egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
                    if ui.button("Queue rescan").clicked() {
                        frame.queued = true;
                        ui.close();
                    }
                });
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    !busy,
                    format!("Frame {} · {text}", index + 1),
                )
            });
            response.on_hover_text(format!("{tooltip}\n\nRescanning saves a new file."));
        });
        return false;
    }
    Frame::new()
        .fill(CANVAS)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(5, 2))
        .show(&mut badge, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color))
        })
        .inner
        .on_hover_text(tooltip);
    false
}

fn capture_tile<'a>(
    live: &'a Option<LiveCapture>,
    frame: &'a FilmFrame,
    index: usize,
) -> Option<&'a TextureHandle> {
    live.as_ref()
        .filter(|capture| capture.source.index() == Some(index))
        .map(|capture| &capture.image)
        .or_else(|| frame.capture.as_ref().map(|capture| &capture.image))
}

fn paint_frame_thumbnail(
    ui: &Ui,
    area: Rect,
    frame: &FilmFrame,
    strip: Option<&TextureHandle>,
    capture: Option<&TextureHandle>,
) {
    if let Some(image) = capture {
        let rect = fit_native(ui, area, image, 1.0, Vec2::ZERO);
        if let Some(thumbnail) = &frame.thumbnail {
            paint_image(ui, thumbnail, rect);
        }
        paint_image(ui, image, rect);
    } else if let (Some(strip), Some(bounds)) = (strip, frame.adjusted_bounds().or(frame.bounds)) {
        let size = strip.resolution_vec2() * bounds.size();
        let rect = fit_size(area, size, 1.0, Vec2::ZERO, 1.0 / ui.pixels_per_point());
        ui.painter().image(strip.id(), rect, bounds, Color32::WHITE);
    } else if let Some(image) = &frame.thumbnail {
        paint_image(ui, image, fit_native(ui, area, image, 1.0, Vec2::ZERO));
    }
}

fn paint_strip(ui: &mut Ui, strip: &TextureHandle, size: Vec2) -> Rect {
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let visible = fit(area, strip, 1.0, Vec2::ZERO);
    ui.painter().rect_filled(area, 3, CANVAS);
    paint_image(ui, strip, visible);
    visible
}

pub(super) fn paint_frame_overlap(
    painter: &egui::Painter,
    target: Rect,
    displayed: Rect,
    image: &TextureHandle,
    captured: Rect,
) {
    let overlap = captured.intersect(displayed);
    if !overlap.is_positive() {
        return;
    }
    let [left, top] = normalized(captured, overlap.min);
    let [right, bottom] = normalized(captured, overlap.max);
    let source = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
    let visible = Rect::from_min_max(
        position(target, normalized(displayed, overlap.min)),
        position(target, normalized(displayed, overlap.max)),
    );
    painter.image(image.id(), visible, source, Color32::WHITE);
}
