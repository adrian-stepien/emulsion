use super::*;
use std::sync::Arc;

mod caption;
mod interaction;
mod toolbar;

// Snapshot the available images before toolbar actions can change the selection.
struct CanvasSource {
    id: egui::Id,
    has_frame: bool,
    can_edit: bool,
    has_preview: bool,
    live: Option<LiveCapture>,
    showing_scan: bool,
    pending_image: bool,
    framing: Option<(TextureHandle, Rect)>,
    fallback: Option<TextureHandle>,
    exposure: Option<Arc<exposure_view::Views>>,
    histogram: Option<Arc<histogram::Histogram>>,
    has_image: bool,
}

struct Channels {
    has_infrared: bool,
    before_ice_selected: bool,
    preview_ice: Option<Mode>,
    ice_warning: Option<&'static str>,
    review_supports_ice: bool,
    review_ice: Option<IceReview>,
    has_saved_ice: bool,
    can_compare: bool,
    show_positive_toggle: bool,
    needs_negative_film: bool,
    can_invert: bool,
    can_preview_positive: bool,
}

#[derive(Default)]
struct ToolbarActions {
    request_preview: bool,
    zoom: Option<Zoom>,
}

enum Zoom {
    Fit,
    Actual,
}

struct PreviewDisplay {
    infrared: bool,
    positive: bool,
    before_ice: bool,
    requested_before_ice: bool,
    preview_ice: Option<Mode>,
    can_compare: bool,
    using_strip_preview: bool,
    waiting_for_infrared: bool,
    positive_unavailable: bool,
    source_dpi: Option<u32>,
    source_size: Option<[usize; 2]>,
}

struct PreviewImage {
    texture: TextureHandle,
    uv: Rect,
    background: Option<TextureHandle>,
    detail: Option<(TextureHandle, Rect)>,
}

struct Placement {
    painter: egui::Painter,
    viewport: Rect,
    rect: Rect,
    overview: Option<(Rect, Rect)>,
    navigator_focused: bool,
}

impl Desktop {
    pub(super) fn canvas(&mut self, ui: &mut Ui) {
        self.confirm_tiff(ui.ctx());
        let has_frame = self.review.is_none() && self.frames.get(self.active).is_some();
        let canvas_id = ui.scope_id().with("preview-canvas");

        self.frame_keys(ui, canvas_id, has_frame);
        let source = self.canvas_source(canvas_id, has_frame);
        let channels = self.available_channels(&source);
        let Some(actions) = self.canvas_toolbar(ui, &source, &channels) else {
            return;
        };
        let comparison = source
            .exposure
            .as_deref()
            .filter(|_| self.exposure_view.active() && !self.exposure_view.overview());
        self.update_preview(&channels, comparison.is_some(), actions.request_preview);

        let area = self.canvas_area(ui, source.histogram.as_deref());
        // A toolbar click can load a cached ICE result in this same repaint.
        let display = self.display_channels(&source, &channels);
        let Some(image) = self.preview_image(&source, &display, comparison) else {
            self.empty_canvas(ui, area, &source, &display);
            return;
        };

        let tool = self.canvas_tool(&source);
        let response = self.canvas_input(ui, area, &source, tool, comparison.is_some());
        let placement = self.place_image(ui, area, image.size(), actions.zoom);
        image.paint(&placement.painter, placement.rect, &display);
        self.preview_overlays(
            ui,
            &placement,
            &source,
            &display,
            &image,
            comparison.is_some(),
        );

        if let Some(views) = comparison {
            self.exposure_view.overlay(
                ui,
                &placement.painter,
                placement.rect,
                views,
                placement.overview.map(|(panel, _)| panel),
            );
            self.exposure_view.footer(ui, views);
        } else if source.has_frame {
            let mut focus =
                self.edit_frame_on_canvas(ui, &response, &placement, tool, source.has_preview);
            if let Some(paths) = self.frame_footer(ui, &source, &display, tool, &mut focus) {
                self.review_scans(paths);
                return;
            }
            if let Some(job) = focus {
                self.focus_window = true;
                self.request_focus(job);
                ui.ctx().request_repaint();
            }
        } else {
            self.review_caption(ui, &display, source.histogram.is_some());
        }
        placement.paint_navigator(&image, &display);
    }

    fn canvas_source(&mut self, id: egui::Id, has_frame: bool) -> CanvasSource {
        let can_edit = has_frame && !self.frames[self.active].awaiting_tiff() && !self.busy;
        let live = self
            .live_capture
            .as_ref()
            .filter(|capture| {
                has_frame
                    && capture.source.index() == Some(self.active)
                    && (matches!(capture.source, LiveSource::Preview { .. })
                        || self.scan_frame == Some(self.active) && self.viewed_master.is_none())
            })
            .cloned();
        let showing_scan = live.is_some()
            || has_frame && self.scan_frame == Some(self.active) && self.viewed_master.is_none();
        let framing = if has_frame
            && !showing_scan
            && (self.viewed_master.is_none() || self.master_bounds.is_some())
        {
            self.strip_image
                .clone()
                .zip(self.frames[self.active].adjusted_bounds())
        } else {
            None
        };
        let pending_image =
            has_frame && self.viewed_master.is_some() && self.master_images.is_none();
        let exposure = self
            .current_images()
            .filter(|_| !showing_scan && framing.is_none())
            .and_then(|images| images.comparison.clone());
        let histogram = self
            .current_images()
            .filter(|_| !showing_scan && framing.is_none() && !self.exposure_view.active())
            .and_then(|images| images.histogram.clone());
        if exposure.is_none()
            && !pending_image
            && self
                .review
                .as_ref()
                .is_none_or(|review| review.opened.is_some())
        {
            self.exposure_view.close();
        }
        let fallback = if has_frame {
            let frame = &self.frames[self.active];
            frame
                .capture
                .as_ref()
                .map(|capture| capture.image.clone())
                .or_else(|| frame.thumbnail.clone())
        } else {
            None
        };
        let has_image = framing.is_some()
            || live.is_some()
            || self.current_images().is_some()
            || fallback.is_some();
        let has_preview = framing.is_none()
            && !showing_scan
            && self.viewed_master.is_none()
            && self
                .frames
                .get(self.active)
                .is_some_and(|frame| frame.image.is_some() && !frame.preview_stale);

        CanvasSource {
            id,
            has_frame,
            can_edit,
            live,
            showing_scan,
            pending_image,
            framing,
            exposure,
            histogram,
            fallback,
            has_image,
            has_preview,
        }
    }

    fn available_channels(&self, source: &CanvasSource) -> Channels {
        let has_infrared = source
            .live
            .as_ref()
            .is_some_and(|capture| capture.ir.is_some())
            || !source.showing_scan
                && self
                    .current_images()
                    .is_some_and(|image| image.ir.is_some());
        let preview_ice = (!source.showing_scan)
            .then(|| self.current_images().and_then(|image| image.preview_ice))
            .flatten();
        let ice_warning = if let Some(review) = &self.review {
            review.opened.as_ref().and_then(|opened| {
                opened
                    .saved_tiff
                    .map(|s| s.film)
                    .or_else(|| review.current_hdri_settings().map(|s| s.film))
            })
        } else {
            Some(self.master_tiff.map_or(self.film, |s| s.film))
        }
        .and_then(Film::ls5000_ice_warning);
        let review_supports_ice = ice_warning.is_none()
            && self
                .review
                .as_ref()
                .and_then(|review| review.opened.as_ref())
                .is_some_and(|opened| opened.nkscan_ice.is_some() || opened.format.imported());
        let review_ice = self.review.as_ref().and_then(ScanReview::ice_preview);
        let has_saved_ice = source.has_frame && !source.showing_scan && self.master_ice.is_some();
        let can_compare = preview_ice.is_some() || review_supports_ice || has_saved_ice;
        let show_positive_toggle =
            self.review
                .as_ref()
                .map_or(self.film == Film::Negative, |review| {
                    review.opened.as_ref().is_some_and(|opened| {
                        opened.format.imported() || opened.images.positive.is_some()
                    })
                });
        let needs_negative_film = self.review.as_ref().is_some_and(|review| {
            review.current_is_hdri()
                && review.current_hdri_settings().map(|settings| settings.film)
                    != Some(Film::Negative)
        });
        let can_invert = show_positive_toggle
            && !needs_negative_film
            && (source
                .live
                .as_ref()
                .is_some_and(|capture| capture.positive.is_some())
                || !source.showing_scan
                    && self
                        .current_images()
                        .is_some_and(|images| images.positive.is_some()));
        let can_preview_positive = source.can_edit && self.viewed_master.is_none() && !can_invert;

        Channels {
            has_infrared,
            before_ice_selected: self.before_ice_selected(),
            preview_ice,
            ice_warning,
            review_supports_ice,
            review_ice,
            has_saved_ice,
            can_compare,
            show_positive_toggle,
            needs_negative_film,
            can_invert,
            can_preview_positive,
        }
    }

    fn before_ice_selected(&self) -> bool {
        self.review
            .as_ref()
            .map_or(self.show_before_ice, |review| review.before_ice)
    }

    fn update_preview(&mut self, channels: &Channels, comparing: bool, preview_requested: bool) {
        if !comparing
            && !self.show_ir
            && !self.show_before_ice
            && !self.master_ice_pending
            && channels.has_saved_ice
            && let Some(saved) = self.master_ice
            && channels.preview_ice != Some(saved.quality)
            && let Some(path) = &self.viewed_master
        {
            if let Some(corrected) = self.ice_cache.get(
                path,
                saved.version,
                IceReview::Nkscan(saved.quality),
                saved.additional_gain,
            ) && let Some(images) = &mut self.master_images
            {
                images.replace_with_ice(corrected, saved.quality);
                self.master_ice_error = None;
            } else {
                self.master_ice_pending = self
                    .master_reader
                    .requests
                    .send(MasterRequest::Ice(
                        path.clone(),
                        saved.quality,
                        saved.version,
                    ))
                    .is_ok();
                self.master_ice_error = if self.master_ice_pending {
                    None
                } else {
                    self.show_before_ice = true;
                    Some("The image reader stopped.".into())
                };
            }
        } else if !comparing
            && !self.busy
            && !self.error
            && !self.closing
            && !self.show_ir
            && let Some(review) = &self.review
            && let Some((mode, version)) = review.pending_ice_update()
        {
            let path = review.path().to_owned();
            if let Some(corrected) = self.ice_cache.get(&path, version, mode, None)
                && let Some(review) = &mut self.review
                && let Some(opened) = &mut review.opened
            {
                opened.images.replace_with_ice(corrected, mode.quality());
                review.last_ice = Some(mode);
                self.status = format!("{} ICE preview ready", mode.quality().name());
            } else {
                let command = Command::ReviewIce(path, mode, version);
                self.send(
                    command,
                    &format!("Updating After ICE · {}…", mode.quality().name()),
                );
            }
        } else if preview_requested {
            self.preview_selected(self.show_ir);
        }
    }

    fn canvas_area(&mut self, ui: &mut Ui, histogram: Option<&histogram::Histogram>) -> Rect {
        let (mut area, _) = ui.allocate_exact_size(
            vec2(
                ui.available_width(),
                (ui.available_height() - 27.0).max(90.0),
            ),
            Sense::hover(),
        );
        if self.histogram.open
            && let Some(hist) = histogram
        {
            let mut side = area;
            let width = (area.width() * 0.4).clamp(234., 286.);
            side.min.x = side.right() - width;
            area.max.x = side.left() - 14.;
            let mut panel = ui.new_child(egui::UiBuilder::new().max_rect(side));
            egui::ScrollArea::vertical()
                .id_salt("image-histogram")
                .show(&mut panel, |ui| {
                    self.histogram.panel(ui, hist, side.height());
                });
        }
        ui.painter().rect_filled(area, 8, CANVAS);
        ui.painter()
            .rect_stroke(area, 8, Stroke::new(1.0, BORDER), StrokeKind::Inside);

        area
    }

    fn display_channels(&self, source: &CanvasSource, channels: &Channels) -> PreviewDisplay {
        let images = self.current_images();
        let using_strip_preview =
            source.live.is_none() && images.is_none() && !source.pending_image;
        let infrared = self.show_ir && channels.has_infrared;
        let positive = channels.can_invert && self.positive_preview && !infrared;

        let show_before_ice = self.before_ice_selected();
        let preview_ice = if source.showing_scan {
            None
        } else {
            images.and_then(|image| image.preview_ice)
        };
        let before_ice = channels.can_compare
            && (show_before_ice || channels.has_saved_ice && preview_ice.is_none())
            && !infrared;
        let source_dpi = images.and_then(|image| image.dpi);
        let source_size = images.map(|image| image.rgb.resolution());
        let waiting_for_infrared = self.show_ir && !channels.has_infrared && !source.showing_scan;
        let positive_unavailable = self.positive_preview
            && !self.show_ir
            && !channels.can_invert
            && source.has_frame
            && self.film == Film::Negative
            && self.viewed_master.is_some()
            && !source.showing_scan;

        PreviewDisplay {
            infrared,
            positive,
            before_ice,
            requested_before_ice: show_before_ice,
            preview_ice,
            can_compare: channels.can_compare,
            using_strip_preview,
            waiting_for_infrared,
            positive_unavailable,
            source_dpi,
            source_size,
        }
    }

    fn preview_image(
        &self,
        source: &CanvasSource,
        display: &PreviewDisplay,
        comparison: Option<&exposure_view::Views>,
    ) -> Option<PreviewImage> {
        let full_image = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        let detail = source.framing.as_ref().and_then(|_| {
            let frame = &self.frames[self.active];
            self.master_images
                .as_ref()
                .map(|images| {
                    images.displayed(display.infrared, display.positive, display.before_ice)
                })
                .zip(self.master_bounds)
                .or_else(|| {
                    frame.preview_at_bounds(display.infrared, display.positive, display.before_ice)
                })
                .or_else(|| frame.capture_at_bounds())
                .map(|(image, bounds)| (image.clone(), bounds))
        });
        let live_background = source
            .live
            .as_ref()
            .filter(|_| !display.infrared && !display.positive)
            .and_then(|_| self.frames[self.active].thumbnail.clone());
        let (texture, uv) = if let Some(views) = comparison {
            (self.exposure_view.texture(views).clone(), full_image)
        } else if display.waiting_for_infrared || display.positive_unavailable {
            return None;
        } else if let Some(framing) = &source.framing {
            framing.clone()
        } else {
            let texture = if let Some(capture) = &source.live {
                if display.infrared {
                    capture.ir.as_ref().unwrap_or(&capture.image)
                } else if display.positive {
                    capture.positive.as_ref().unwrap_or(&capture.image)
                } else {
                    &capture.image
                }
            } else if let Some(images) = self.current_images() {
                images.displayed(display.infrared, display.positive, display.before_ice)
            } else {
                source.fallback.as_ref()?
            };
            (texture.clone(), full_image)
        };
        Some(PreviewImage {
            texture,
            uv,
            detail,
            background: live_background,
        })
    }

    fn empty_canvas(
        &self,
        ui: &mut Ui,
        area: Rect,
        source: &CanvasSource,
        display: &PreviewDisplay,
    ) {
        let hint = if self.review.is_some() && self.error {
            "Try another scan, or select Details for the reason."
        } else if display.waiting_for_infrared
            && self.current_images().is_some()
            && (self.viewed_master.is_some() || self.review.is_some())
        {
            "This scan has no infrared channel."
        } else if self.finding_frames && !self.manual_mount && !source.has_frame && !self.stopping {
            "Waiting for the first frame…"
        } else if source.showing_scan || self.review.is_some() || self.busy && !source.has_frame {
            &self.status
        } else if let Some(error) = &self.master_error {
            error
        } else if source.pending_image {
            "Opening full-resolution capture…"
        } else if display.waiting_for_infrared {
            "Select Preview IR to capture the infrared channel."
        } else if display.positive_unavailable {
            "This scan has no positive preview."
        } else if source.has_frame {
            "Select Preview to set the crop or focus point."
        } else if self.waiting_for_adapter {
            "Insert a scanner adapter."
        } else if self.manual_mount {
            "Insert an FH-3 holder or a mounted slide."
        } else if self.connected.is_some() {
            "Insert a film strip and select Find frames."
        } else {
            "Connect a scanner or open a scan."
        };
        let busy = self.busy || source.pending_image;
        let heading = if self.finding_frames {
            "Finding frames"
        } else if self.review.is_some() && self.error {
            "Scan unavailable"
        } else if self.review.is_some() && self.busy {
            "Opening scan"
        } else if source.pending_image {
            "Loading capture"
        } else if self.manual_mount {
            "Single frame"
        } else if source.has_frame {
            "Frame preview"
        } else if self.waiting_for_adapter {
            "No adapter"
        } else {
            "Filmstrip"
        };
        let rect = Rect::from_center_size(
            area.center(),
            vec2((area.width() - 36.).clamp(50., 480.), 96.),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.vertical_centered(|ui| {
                if busy {
                    ui.add(egui::Spinner::new().size(22.).color(ACCENT));
                } else {
                    let (strip, _) = ui.allocate_exact_size(vec2(64., 22.), egui::Sense::hover());
                    for offset in [-22., 0., 22.] {
                        let frame = Rect::from_center_size(
                            strip.center() + vec2(offset, 0.),
                            vec2(19., 13.),
                        );
                        ui.painter().rect_stroke(
                            frame,
                            2,
                            Stroke::new(1.25, ACCENT),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                ui.heading(heading);
                if hint != heading {
                    ui.label(RichText::new(hint).size(14.).color(MUTED));
                }
            });
        });
    }

    fn preview_overlays(
        &mut self,
        ui: &mut Ui,
        placement: &Placement,
        source: &CanvasSource,
        display: &PreviewDisplay,
        image: &PreviewImage,
        comparing: bool,
    ) {
        let viewport = placement.viewport;
        let rect = placement.rect;
        let painter = &placement.painter;
        if self.studio.processing_ice
            || self.master_ice_pending && self.review.is_none() && !source.showing_scan
        {
            let badge = Rect::from_center_size(
                pos2(viewport.center().x, viewport.top() + 28.),
                vec2(160., 34.),
            );
            painter.rect_filled(badge, 8, CANVAS.gamma_multiply(0.95));
            ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("ice-progress")
                    .max_rect(badge.shrink2(vec2(10., 5.))),
            )
            .horizontal_centered(|ui| {
                ui.add(egui::Spinner::new().size(16.).color(ACCENT));
                ui.label("Processing ICE…");
            });
        }
        let changes = self
            .current_images()
            .and_then(|images| images.changes.clone())
            .filter(|_| {
                !display.before_ice
                    && !display.infrared
                    && !source.showing_scan
                    && source.framing.is_none()
                    && !comparing
            });
        // Keep the entire film edge visible, even when the image fits flush to the viewport.
        let edge = Stroke::new(1.0, Color32::from_gray(170));
        ui.painter()
            .with_clip_rect(viewport.expand(edge.width))
            .rect_stroke(rect, 0, edge, StrokeKind::Outside);
        if source.histogram.is_some() && self.histogram.open && self.histogram.mark_area {
            painter.rect_stroke(
                rect.shrink2(rect.size() * 0.05),
                0,
                Stroke::new(1.5, ACCENT),
                StrokeKind::Inside,
            );
        }
        self.studio.paint_repairs(
            ui,
            painter,
            rect,
            image.uv,
            image.texture.resolution(),
            changes,
        );
        if let Some(live) = &source.live {
            live.paint_front(painter, rect);
        }
    }

    pub(super) fn current_images(&self) -> Option<&Images> {
        if let Some(review) = &self.review {
            return review.opened.as_ref().map(|opened| &opened.images);
        }
        if self.viewed_master.is_some() {
            return self.master_images.as_ref();
        }
        self.frames
            .get(self.active)
            .and_then(|frame| frame.image.as_ref())
    }

    pub(super) fn focus_detail(&mut self, ui: &mut Ui, available_height: f32) {
        let top = ui.cursor().top();
        ui.horizontal(|ui| {
            ui.heading("Focus detail");
            if ui.button("Done").clicked() {
                self.focus_window = false;
                self.tool = Tool::View;
                self.pending_focus = None;
            }
        });
        let Some(preview) = self.current_images().map(|images| images.rgb.clone()) else {
            ui.label(RichText::new("Waiting for the frame preview…").color(MUTED));
            return;
        };
        let frame = self.frames.get(self.active);
        let checking = !self.stopping
            && (self.checking_focus == Some(self.active)
                || self
                    .pending_focus
                    .as_ref()
                    .is_some_and(|job| job.index == self.active));
        let editable = frame.is_some_and(|frame| !frame.awaiting_tiff()) && !self.busy;
        let checked = frame.and_then(|frame| {
            frame.detail.as_ref().filter(|detail| {
                detail.target == frame.focus && detail.mode == frame.settings.focus_mode
            })
        });
        let lens = frame.and_then(|frame| frame.lens);
        let current_mode = frame.map(|frame| frame.settings.focus_mode);
        let mut mode = current_mode;
        let current_lens = lens.filter(|(_, _, measured)| Some(*measured) == current_mode);
        let needs_check = lens.is_some() && current_lens.is_none();
        let mut request = None;
        let mut use_position = None;
        let compact = available_height < 235.0;
        let lens_status = current_lens
            .filter(|_| !checking)
            .map(|(focused, position, mode)| {
                let label = match (focused, mode) {
                    (Focused::Yes, FocusMode::Manual(_)) => "Lens positioned",
                    (Focused::Yes, _) => "Autofocus completed",
                    (Focused::NotReached, _) => "Autofocus did not converge",
                    (Focused::Skipped, _) => "Focus held",
                };
                let color = if focused == Focused::NotReached {
                    WARNING
                } else {
                    TEXT
                };
                (label, position, color)
            });
        let patch_dimensions = checked.filter(|_| !checking).map(|detail| {
            let [width, height] = detail.texture.resolution();
            format!("{} dpi · {width} × {height}", detail.dpi)
        });
        let mut controls = |ui: &mut Ui| {
            ui.spacing_mut().slider_width = if compact { 76.0 } else { 100.0 };
            if let Some(mode) = &mut mode {
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        focus_controls(
                            ui,
                            mode,
                            self.focus_range,
                            lens.and_then(|lens| lens.1),
                            self.autofocus_available(),
                        );
                    });
                });
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(frame) = frame
                    && ui
                        .add_enabled(editable, egui::Button::new("Check focus"))
                        .clicked()
                {
                    let mut job = frame.job(self.active);
                    if let Some(mode) = mode {
                        job.settings.focus_mode = mode;
                    }
                    request = Some(job);
                }
                if let (
                    Some(_),
                    Some((Focused::Yes | Focused::Skipped, Some(position), _)),
                    Some([start, end]),
                ) = (checked, current_lens, self.focus_range)
                    && mode == current_mode
                    && mode != Some(FocusMode::Manual(position))
                    && (start..=end).contains(&position)
                    && ui
                        .add_enabled(editable, egui::Button::new("Use lens position"))
                        .clicked()
                {
                    use_position = Some(position);
                }
            });
            if compact {
                if checking {
                    ui.label(RichText::new("Checking focus…").color(MUTED));
                } else if let Some((label, position, color)) = lens_status {
                    ui.label(RichText::new(label).color(color));
                    if let Some(position) = position {
                        ui.label(RichText::new(format!("Lens position {position}")).color(MUTED));
                    }
                }
                if let Some(dimensions) = &patch_dimensions {
                    ui.label(RichText::new(dimensions).color(MUTED));
                }
            }
        };
        let patch = |ui: &mut Ui, side: f32| {
            let (area, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
            ui.painter().rect_filled(area, 4, CANVAS);
            if let Some(detail) = checked.filter(|_| !checking) {
                let texture = &detail.texture;
                let image = fit_native(ui, area, texture, 1.0, Vec2::ZERO);
                paint_image(ui, texture, image);
                ui.painter().circle_stroke(
                    position(image, detail.point),
                    5.0,
                    Stroke::new(1.0, ACCENT),
                );
                if !compact && let Some(dimensions) = &patch_dimensions {
                    ui.label(RichText::new(dimensions).color(MUTED));
                }
            } else if checking {
                let texture = &preview;
                let size = texture.resolution_vec2();
                let half = vec2(0.034, 0.034 * size.x / size.y);
                let point = frame.and_then(|frame| frame.focus).unwrap_or([0.5; 2]);
                let center =
                    pos2(point[0], point[1]).clamp(Pos2::ZERO + half, pos2(1.0, 1.0) - half);
                let region = Rect::from_center_size(center, half * 2.0);
                ui.painter()
                    .image(texture.id(), area, region, Color32::WHITE);
                if !compact {
                    ui.label(RichText::new("Checking focus…").color(MUTED));
                }
            } else {
                let hint = if needs_check {
                    "Check focus to verify"
                } else if compact {
                    "Pick a point"
                } else {
                    "Click the preview"
                };
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, hint));
                let text = ui.painter().layout(
                    hint.into(),
                    FontId::proportional(13.0),
                    MUTED,
                    area.width() - 8.0,
                );
                ui.painter()
                    .galley(area.center() - text.size() / 2.0, text, MUTED);
            }
        };
        if compact {
            let side = (available_height - (ui.cursor().top() - top) - 8.0).clamp(64.0, 124.0);
            ui.horizontal_top(|ui| {
                patch(ui, side);
                ui.vertical(|ui| controls(ui));
            });
        } else {
            controls(ui);
            let side = (available_height - (ui.cursor().top() - top) - 48.0).clamp(90.0, 208.0);
            patch(ui, side);
        }
        if !compact && let Some((label, position, color)) = lens_status {
            let summary = match position {
                Some(position) => format!("{label} · Lens position {position}"),
                None => label.into(),
            };
            ui.label(RichText::new(summary).color(color));
        }
        if let Some(mode) = mode
            && let Some(frame) = self.frames.get_mut(self.active)
        {
            frame.settings.focus_mode = mode;
        }
        if let Some(job) = request {
            self.request_focus(job);
        }
        if let Some(position) = use_position {
            let frame = &mut self.frames[self.active];
            let mode = FocusMode::Manual(position);
            frame.settings.focus_mode = mode;
            frame.lens = Some((Focused::Yes, Some(position), mode));
            if let Some(detail) = &mut frame.detail {
                detail.mode = mode;
            }
        }
    }
}

impl PreviewImage {
    fn size(&self) -> Vec2 {
        self.detail.as_ref().map_or_else(
            || self.texture.resolution_vec2() * self.uv.size(),
            |(image, _)| image.resolution_vec2(),
        )
    }

    fn paint(&self, painter: &egui::Painter, rectangle: Rect, display: &PreviewDisplay) {
        let full_image = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        if let Some(background) = &self.background {
            painter.image(background.id(), rectangle, full_image, Color32::WHITE);
        }
        if self.detail.is_none() || !display.infrared && !display.positive {
            painter.image(self.texture.id(), rectangle, self.uv, Color32::WHITE);
        } else {
            painter.rect_filled(rectangle, 0, CANVAS);
        }
        if let Some((image, captured)) = &self.detail {
            paint_frame_overlap(painter, rectangle, self.uv, image, *captured);
        }
    }
}
