use super::*;

impl Desktop {
    pub(crate) fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.actual_pixels = false;
        self.pan = Vec2::ZERO;
        self.crop_drag = None;
        self.navigator_grab = None;
        if let Some(review) = &mut self.review {
            review.comparison_pan = None;
        }
    }

    pub(super) fn change_zoom(&mut self, factor: f32) {
        self.actual_pixels = false;
        if let Some(review) = &mut self.review {
            review.comparison_pan = None;
        }
        let next = (self.zoom * factor).clamp(0.02, 16.0);
        self.pan *= next / self.zoom;
        self.zoom = next;
    }

    pub(super) fn frame_keys(&mut self, ui: &Ui, canvas_id: egui::Id, has_frame: bool) {
        if has_frame
            && !self.exposure_view.active()
            && self.tool == Tool::View
            && self.pending_tiff.is_none()
            && self.confirm_strip_action.is_none()
            && (!self.busy || self.adjusting.is_some())
            && !self.frames[self.active].awaiting_tiff()
            && let Some(offset) = &self.frames[self.active].offset
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|input| input.focused)
            && ui.memory(|memory| memory.has_focus(canvas_id))
        {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    canvas_id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        ..Default::default()
                    },
                );
            });
            let (steps, fine) = ui.input_mut(|input| {
                let modifiers = input.modifiers;
                if modifiers.command || modifiers.ctrl || modifiers.shift {
                    return (0, false);
                }
                let left = input.count_and_consume_key(modifiers, egui::Key::ArrowLeft);
                let right = input.count_and_consume_key(modifiers, egui::Key::ArrowRight);
                let step = if modifiers.alt {
                    1
                } else {
                    offset.normal_steps
                };
                ((left as i32 - right as i32) * step, modifiers.alt)
            });
            if steps != 0 {
                let limits = frame_offset_limits(&self.frames, self.active);
                let target = offset.after_steps(steps, fine, &limits);
                if target == offset.requested && !self.busy {
                    self.status = if fine
                        && offset.after_steps(steps.signum(), false, &limits) != offset.requested
                    {
                        "Fine limit reached. Use a regular arrow step."
                    } else {
                        "Frame position limit reached."
                    }
                    .into();
                } else {
                    self.request_frame_offset(ui.ctx(), self.active, target);
                }
            }
        }
    }

    pub(super) fn canvas_tool(&self, source: &CanvasSource) -> Tool {
        let measured = source.has_preview;
        let edit = source.can_edit && measured;
        let move_focus = measured
            && self.tool == Tool::Focus
            && self.checking_focus.is_some()
            && !self.stopping
            && !self.closing
            && !self.frames[self.active].awaiting_tiff();

        if edit || move_focus {
            self.tool
        } else {
            Tool::View
        }
    }

    pub(super) fn canvas_input(
        &mut self,
        ui: &Ui,
        area: Rect,
        source: &CanvasSource,
        tool: Tool,
        comparing: bool,
    ) -> egui::Response {
        let sense = if tool == Tool::Crop {
            Sense::drag()
        } else {
            Sense::click_and_drag()
        };
        let mut response = ui.interact(area, source.id, sense);
        if source.has_frame
            && self.tool == Tool::View
            && response.clicked_by(egui::PointerButton::Primary)
            && !response.has_focus()
        {
            response.request_focus();
        }
        if !comparing
            && source.has_frame
            && self.tool == Tool::View
            && self.frames[self.active].offset.is_some()
        {
            if ui.memory(|memory| memory.has_focus(source.id)) {
                ui.painter()
                    .rect_stroke(area, 8, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
            } else {
                response = response.on_hover_text(
                    "Click the preview, then press Left or Right to move the frame.",
                );
            }
        }
        if tool == Tool::Focus {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Optical focus point")
            });
            response = response.on_hover_text(
                "Click to check focus, or move the point with the arrow keys and press Return.",
            );
            if response.has_focus() {
                ui.memory_mut(|memory| {
                    memory.set_focus_lock_filter(
                        source.id,
                        egui::EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            ..Default::default()
                        },
                    );
                });
                ui.painter()
                    .rect_stroke(area, 8, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
            }
        }
        if tool == Tool::View && self.zoom > 1.0 && response.dragged() {
            self.pan += response.drag_delta();
            if let Some(review) = &mut self.review {
                review.comparison_pan = None;
            }
        }

        response
    }

    pub(super) fn place_image(
        &mut self,
        ui: &Ui,
        area: Rect,
        image_size: Vec2,
        zoom: Option<Zoom>,
    ) -> Placement {
        let viewport = area.shrink(10.0);
        let image_rect = |zoom, pan| fit_size(viewport, image_size, zoom, pan, f32::INFINITY);
        if let Some(zoom) = zoom {
            self.reset_view();
            self.actual_pixels = matches!(zoom, Zoom::Actual);
        }
        if let Some(y) = self.streak_target.take() {
            if let Some(review) = &mut self.review {
                review.comparison_pan = None;
            }
            self.actual_pixels = true;
            self.pan = vec2(0., 0.5 - y) * image_size / ui.pixels_per_point();
        }
        if self.actual_pixels {
            let fitted = image_rect(1.0, Vec2::ZERO);
            self.zoom = image_size.x / (ui.pixels_per_point() * fitted.width());
        }
        let mut rect = image_rect(self.zoom, self.pan);
        let overview = (rect.width() > viewport.width() + 0.5
            || rect.height() > viewport.height() + 0.5)
            .then(|| {
                let corner = viewport.right_bottom() - vec2(14.0, 14.0);
                let size = vec2(148.0, 108.0).min(viewport.size() * vec2(0.27, 0.34));
                let bounds = Rect::from_min_max(corner - size, corner);
                let thumbnail = fit_size(bounds, image_size, 1.0, Vec2::ZERO, f32::INFINITY);
                let thumbnail = thumbnail.translate(corner - thumbnail.right_bottom());
                let panel = Rect::from_min_max(
                    thumbnail.min - vec2(5.0, 24.0),
                    thumbnail.max + vec2(5.0, 5.0),
                );
                (panel, thumbnail)
            });
        let mut navigator_focused = false;
        if let Some((panel, thumbnail)) = overview {
            navigator_focused = self.navigate(ui, viewport, rect, panel, thumbnail);
            rect = image_rect(self.zoom, self.pan);
        }
        self.pan = rect.center() - viewport.center();
        Placement {
            painter: ui.painter().with_clip_rect(viewport),
            viewport,
            rect,
            overview,
            navigator_focused,
        }
    }

    fn navigate(
        &mut self,
        ui: &Ui,
        viewport: Rect,
        rect: Rect,
        panel: Rect,
        thumbnail: Rect,
    ) -> bool {
        let navigator = ui.interact(
            panel,
            egui::Id::unique(PREVIEW_NAVIGATOR),
            Sense::click_and_drag(),
        );
        navigator.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, "Preview navigator")
        });
        let visible = visible_on_thumbnail(thumbnail, rect, viewport);
        let pointer = navigator_target(&navigator, visible, &mut self.navigator_grab);
        let mut keyboard_pan = None;
        let navigator_focused = navigator.has_focus() && !egui::Popup::is_any_open(ui.ctx());
        if navigator_focused {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    navigator.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            let movement = ui.input_mut(arrow_movement);
            if navigator.clicked() && !navigator.clicked_by(egui::PointerButton::Primary) {
                keyboard_pan = Some(Vec2::ZERO);
            } else if movement != Vec2::ZERO {
                keyboard_pan = Some(self.pan - movement * viewport.size() * 0.1);
            }
            if navigator.gained_focus() {
                ui.ctx().request_repaint();
            }
        }
        let pointer_pan = pointer.map(|center| {
            let [x, y] = normalized(thumbnail, center);
            vec2(0.5 - x, 0.5 - y) * rect.size()
        });
        if let Some(pan) = keyboard_pan.or(pointer_pan) {
            self.pan = pan;
            if let Some(review) = &mut self.review {
                review.comparison_pan = None;
            }
        }
        navigator
            .on_hover_text("Drag or use the arrow keys to pan. Press Return to recenter.")
            .on_hover_and_drag_cursor(if self.navigator_grab.is_some() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });

        navigator_focused
    }

    pub(super) fn edit_frame_on_canvas(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        placement: &Placement,
        tool: Tool,
        measured: bool,
    ) -> Option<Job> {
        let rect = placement.rect;
        let painter = &placement.painter;
        let mut focus_requested = None;
        if tool == Tool::Focus {
            focus_requested = self.move_focus_point(ui, response, rect);
        }
        if tool == Tool::Crop {
            self.edit_crop(ui, response, placement);
        } else {
            self.crop_drag = None;
        }
        let frame = &self.frames[self.active];
        if measured && (frame.crop != preview::FULL || tool == Tool::Crop) {
            crop::paint(painter, rect, frame.crop, tool == Tool::Crop);
        }
        if measured && (self.tool == Tool::Focus || frame.focus.is_some()) {
            let point = position(rect, frame.focus.unwrap_or([0.5; 2]));
            for (width, color) in [(3.5, Color32::BLACK), (1.5, ACCENT)] {
                let stroke = Stroke::new(width, color);
                painter.circle_stroke(point, 7.0, stroke);
                for axis in [vec2(11.0, 0.0), vec2(0.0, 11.0)] {
                    painter.line_segment([point - axis, point + axis], stroke);
                }
            }
        }

        focus_requested
    }

    fn move_focus_point(&mut self, ui: &Ui, response: &egui::Response, rect: Rect) -> Option<Job> {
        let frame = &mut self.frames[self.active];
        let mut focus_requested = None;
        if response.clicked_by(egui::PointerButton::Primary)
            && let Some(point) = response.interact_pointer_pos()
            && rect.contains(point)
        {
            response.request_focus();
            frame.set_focus_point(Some(normalized(rect, point)));
            focus_requested = Some(frame.job(self.active));
        }
        if response.has_focus() && !egui::Popup::is_any_open(ui.ctx()) {
            let movement = ui.input_mut(arrow_movement);
            if movement != Vec2::ZERO {
                let [x, y] = frame.focus.unwrap_or([0.5; 2]);
                frame.set_focus_point(Some([
                    (x + movement.x * 0.01).clamp(0.0, 1.0),
                    (y + movement.y * 0.01).clamp(0.0, 1.0),
                ]));
            }
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                focus_requested = Some(frame.job(self.active));
            }
        }

        focus_requested
    }

    fn edit_crop(&mut self, ui: &Ui, response: &egui::Response, placement: &Placement) {
        let frame = &mut self.frames[self.active];
        let rect = placement.rect;
        let on_image = |point| {
            placement.viewport.contains(point)
                && placement
                    .overview
                    .is_none_or(|(panel, _)| !panel.contains(point))
        };
        let primary = egui::PointerButton::Primary;
        if response.drag_started_by(primary)
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            && on_image(origin)
        {
            self.crop_drag = crop::Drag::begin(rect, frame.crop, origin);
        }
        if let Some(drag) = self.crop_drag {
            if (response.dragged_by(primary) || response.drag_stopped_by(primary))
                && let Some(point) = response.interact_pointer_pos()
            {
                frame.crop = drag.bounds(rect, point);
            }
            ui.ctx().set_cursor_icon(drag.cursor());
        } else if let Some(point) = response.hover_pos().filter(|point| on_image(*point))
            && let Some(cursor) = crop::cursor(rect, frame.crop, point)
        {
            ui.ctx().set_cursor_icon(cursor);
        }
        if !ui.input(|input| input.pointer.primary_down()) {
            self.crop_drag = None;
        }
    }
}

impl Placement {
    pub(super) fn paint_navigator(&self, image: &PreviewImage, display: &PreviewDisplay) {
        if let Some((panel, thumbnail)) = self.overview {
            let painter = &self.painter;
            painter.rect_filled(panel, 5, SURFACE);
            let border = if self.navigator_focused {
                Stroke::new(2.0, ACCENT)
            } else {
                Stroke::new(1.0, BORDER)
            };
            painter.rect_stroke(panel, 5, border, StrokeKind::Inside);
            painter.text(
                pos2(panel.center().x, panel.top() + 12.0),
                Align2::CENTER_CENTER,
                "Navigator",
                FontId::proportional(11.5),
                TEXT,
            );
            image.paint(painter, thumbnail, display);
            let visible = visible_on_thumbnail(thumbnail, self.rect, self.viewport);
            for (width, color) in [(3.5, Color32::BLACK), (1.6, VIEWPORT_RED)] {
                painter.rect_stroke(visible, 0, Stroke::new(width, color), StrokeKind::Inside);
            }
        }
    }
}
