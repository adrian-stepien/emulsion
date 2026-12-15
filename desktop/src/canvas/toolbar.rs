use super::*;

const ZOOM_WIDTH: f32 = 180.0;

impl Desktop {
    pub(super) fn canvas_toolbar(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        channels: &Channels,
    ) -> Option<ToolbarActions> {
        let mut actions = ToolbarActions::default();
        let title = if let Some(review) = &self.review {
            review.title()
        } else if source.has_frame {
            format!("Frame {}", self.active + 1)
        } else {
            "Preview".into()
        };

        if self.exposure_view.active()
            && let Some(views) = &source.exposure
        {
            ui.horizontal(|ui| {
                ui.scope(|ui| self.exposure_view.toolbar(ui, views));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.exposure_view.overview() {
                        self.exposure_view.lift_button(ui);
                    } else {
                        ui.allocate_ui_with_layout(
                            vec2(ZOOM_WIDTH, 28.),
                            Layout::left_to_right(Align::Center),
                            |ui| self.zoom_tools(ui, source, &mut actions),
                        );
                    }
                });
            });
            if !self.exposure_view.active() {
                ui.ctx().request_repaint();
                return None;
            }
            if self.exposure_view.overview() {
                let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
                ui.painter().rect_filled(area, 8, CANVAS);
                self.exposure_view.draw_overview(ui, area, views, &title);
                return None;
            }
        } else if source.has_frame {
            self.capture_toolbar(ui, source, channels, &title, &mut actions);
        } else if self.review.is_some() {
            self.review_toolbar(ui, source, channels, &title, &mut actions);
        } else {
            ui.horizontal_wrapped(|ui| {
                self.frame_tools(ui, source, &title, false, &mut actions);
                if channels.can_compare || channels.has_infrared {
                    ui.separator();
                    self.channel_controls(ui, source, channels, &mut actions);
                }
                if source.has_image {
                    ui.separator();
                    self.zoom_tools(ui, source, &mut actions);
                }
            });
        }
        if !self.exposure_view.active()
            && (channels.has_saved_ice || matches!(channels.review_ice, Some(IceReview::Nkscan(_))))
        {
            self.saved_ice_controls(ui);
        } else if !self.exposure_view.active()
            && self
                .review
                .as_ref()
                .is_some_and(|review| !review.current_is_hdri())
            && let Some(reason) = channels.ice_warning
        {
            ui.colored_label(MUTED, format!("Digital ICE off · {reason}"));
        }

        Some(actions)
    }

    fn capture_toolbar(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        channels: &Channels,
        title: &str,
        actions: &mut ToolbarActions,
    ) {
        let width = ui.available_width();
        let two_rows = width < 1050.0;
        let tools_width = width - ZOOM_WIDTH - ui.spacing().item_spacing.x;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(tools_width, 0.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    self.frame_tools(ui, source, title, tools_width < 440.0, actions);
                    if !two_rows {
                        ui.separator();
                        self.channel_controls(ui, source, channels, actions);
                    }
                },
            );
            self.zoom_tools(ui, source, actions);
        });
        if two_rows {
            ui.horizontal(|ui| self.channel_controls(ui, source, channels, actions));
        }
    }

    fn review_toolbar(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        channels: &Channels,
        title: &str,
        actions: &mut ToolbarActions,
    ) {
        let Some(review) = &self.review else { return };
        let width = ui.available_width();
        let separate_settings = !review.nkscan_paths.is_empty()
            || review
                .opened
                .as_ref()
                .is_some_and(|o| o.saved_tiff.is_some())
            || review.tiff_inputs.contains_key(review.path())
            || (width < 1060.0 && !review.hdri_paths.is_empty())
            || width < 740.0;
        let tools_width = width - ZOOM_WIDTH - ui.spacing().item_spacing.x;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(tools_width, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(tools_width);
                    ui.set_min_height(28.0);
                    self.frame_tools(ui, source, title, false, actions);
                },
            );
            self.zoom_tools(ui, source, actions);
        });
        ui.horizontal(|ui| {
            self.channel_controls(ui, source, channels, actions);
            if !separate_settings {
                self.review_ice_settings(ui, true);
            }
        });
        if separate_settings
            && !self
                .review
                .as_ref()
                .and_then(|review| review.opened.as_ref())
                .is_some_and(|o| o.saved_tiff.is_some() && o.nkscan_ice.is_some())
        {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                self.review_ice_settings(ui, false);
                if let Some(review) = &self.review
                    && review
                        .opened
                        .as_ref()
                        .is_some_and(|opened| opened.format == ScanFormat::Tiff)
                    && let Some(index) = review.paths.iter().position(|p| {
                        roll::paired(p, review.path()) && review.nkscan_paths.contains(p)
                    })
                    && ui
                        .add_enabled(!self.busy, egui::Button::new("Edit ICE on DNG"))
                        .on_hover_text(
                            "Open the matching master at this zoom to compare ICE settings.",
                        )
                        .clicked()
                {
                    self.open_review_scan(index, false);
                }
            });
        }
    }

    fn frame_tools(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        title: &str,
        icons_only: bool,
        actions: &mut ToolbarActions,
    ) {
        let heading = egui::Label::new(RichText::new(title).heading())
            .halign(Align::Min)
            .truncate();
        if source.has_frame {
            ui.add_sized(vec2(72.0, ui.spacing().interact_size.y), heading);
        } else {
            let label = if self.review.is_some() {
                let width = (ui.available_width() * 0.32).min(290.0);
                ui.allocate_ui_with_layout(
                    vec2(width, ui.spacing().interact_size.y),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(width);
                        ui.add(heading)
                    },
                )
                .inner
            } else {
                ui.add(heading)
            };
            if let Some(review) = &self.review {
                label.on_hover_text(review.path().display().to_string());
            }
            self.export_review_tiff(ui);
        }
        if !source.has_frame {
            return;
        }
        if ui
            .add_enabled(!self.busy, egui::Button::new((Icon::Eye.atom(), "Preview")))
            .on_hover_text("Capture a detailed preview of this frame.")
            .clicked()
        {
            actions.request_preview = true;
        }
        ui.separator();
        for (tool, icon, label) in [
            (Tool::View, Icon::Pan, "Pan"),
            (Tool::Crop, Icon::Crop, "Crop TIFF"),
            (Tool::Focus, Icon::Focus, "Focus"),
        ] {
            if preview_tool(
                ui,
                icon,
                label,
                icons_only,
                self.tool == tool,
                source.can_edit,
            ) {
                self.tool = tool;
                self.focus_window = tool == Tool::Focus;
                if tool == Tool::Focus {
                    ui.memory_mut(|memory| memory.request_focus(source.id));
                    ui.ctx().request_repaint();
                }
                actions.request_preview |= tool != Tool::View && !source.has_preview;
            }
        }
    }

    fn channel_controls(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        channels: &Channels,
        actions: &mut ToolbarActions,
    ) {
        if channels.has_infrared
            || channels.can_compare
            || source.has_frame
            || self.review.is_some()
        {
            self.ice_buttons(ui, source, channels);
            self.infrared_button(ui, source, channels, actions);
        }
        if let Some(views) = &source.exposure {
            ui.separator();
            self.exposure_view.open_button(ui, views);
        } else if channels.show_positive_toggle
            && ui
                .add_enabled(
                    !self.show_ir
                        && (channels.can_invert
                            || channels.can_preview_positive
                            || self.positive_preview
                                && source.has_frame
                                && self.viewed_master.is_some()
                                && !source.showing_scan),
                    egui::Button::selectable(
                        channels.can_invert && self.positive_preview && !self.show_ir,
                        "Positive preview",
                    ),
                )
                .on_hover_text(if channels.can_preview_positive {
                    "Scan a positive preview."
                } else {
                    "Invert the preview only. Saved files stay negative."
                })
                .on_disabled_hover_text(if channels.needs_negative_film {
                    "Choose Negative for this scan."
                } else if source.showing_scan {
                    "Waiting for RGB data."
                } else if self.show_ir {
                    "Switch to RGB for a positive preview."
                } else if self.review.is_some() {
                    "Too little tonal range for inversion."
                } else {
                    "Run Preview first."
                })
                .clicked()
        {
            actions.request_preview |= channels.can_preview_positive;
            self.positive_preview = channels.can_preview_positive || !self.positive_preview;
        }
    }

    fn ice_buttons(&mut self, ui: &mut Ui, source: &CanvasSource, channels: &Channels) {
        let show_before_ice = channels.before_ice_selected;
        let original_label = if channels.can_compare {
            "Before ICE"
        } else {
            "RGB"
        };
        let original_selected =
            !(channels.has_infrared && self.show_ir) && (!channels.can_compare || show_before_ice);
        if ui
            .add_sized(
                [90.0, 28.0],
                egui::Button::selectable(original_selected, original_label),
            )
            .clicked()
        {
            self.show_ir = false;
            if let Some(review) = &mut self.review {
                review.before_ice = true;
            } else {
                self.show_before_ice = true;
                if channels.can_compare {
                    self.prefer_after_ice = false;
                }
            }
        }
        let corrected_selected = channels.can_compare && !self.show_ir && !show_before_ice;
        let corrected_enabled = if source.has_frame {
            channels.preview_ice.is_some() || channels.has_saved_ice && !self.master_ice_pending
        } else {
            channels.review_ice.is_some()
        };
        let corrected = ui
            .add_enabled_ui(corrected_enabled, |ui| {
                ui.add_sized(
                    [85.0, 28.0],
                    egui::Button::selectable(corrected_selected, "After ICE"),
                )
            })
            .inner
            .on_disabled_hover_text(self.ice_hint(source, channels));
        if corrected.clicked() {
            self.show_ir = false;
            if let Some(review) = &mut self.review {
                review.before_ice = false;
                if !self.busy {
                    review.ice_update_stopped = false;
                    self.error = false;
                }
            } else {
                self.show_before_ice = false;
                self.prefer_after_ice = true;
            }
        }
    }

    fn ice_hint(&self, source: &CanvasSource, channels: &Channels) -> &'static str {
        if let Some(reason) = channels.ice_warning {
            reason
        } else if source.showing_scan {
            "Available when this frame finishes."
        } else if channels.has_saved_ice {
            "Preparing ICE…"
        } else if source.has_frame && self.viewed_master.is_some() {
            "ICE needs a DNG with infrared."
        } else if source.has_frame {
            "Run Preview with ICE enabled."
        } else if !channels.review_supports_ice {
            "Open a DNG or raw 16-bit TIFF with infrared."
        } else if self.review.as_ref().is_some_and(|r| {
            r.tiff_inputs
                .get(r.path())
                .is_some_and(|input| input.dpi.is_none())
        }) {
            "Set the scan resolution first."
        } else if channels.review_ice.is_none() {
            "Choose a supported film and enable ICE."
        } else {
            "Preparing ICE…"
        }
    }

    fn infrared_button(
        &mut self,
        ui: &mut Ui,
        source: &CanvasSource,
        channels: &Channels,
        actions: &mut ToolbarActions,
    ) {
        let infrared_label = if source.has_frame
            && !channels.has_infrared
            && !source.showing_scan
            && !source.pending_image
        {
            "Preview IR"
        } else {
            "Infrared"
        };
        let infrared = ui
            .add_enabled_ui(
                channels.has_infrared || (source.has_frame && !source.showing_scan && !self.busy),
                |ui| {
                    ui.add_sized(
                        [86.0, 28.0],
                        egui::Button::selectable(
                            self.show_ir && channels.has_infrared,
                            infrared_label,
                        ),
                    )
                },
            )
            .inner;
        let infrared = if source.showing_scan {
            infrared
                .on_disabled_hover_text("Waiting for infrared data. RGB-only scans skip infrared.")
        } else if source.has_frame && !channels.has_infrared {
            infrared.on_hover_text("Capture an infrared preview.")
        } else {
            infrared.on_disabled_hover_text("This file has no readable infrared channel.")
        };
        if infrared.clicked() {
            self.show_ir = true;
            actions.request_preview |= !channels.has_infrared;
        }
    }

    fn zoom_tools(&mut self, ui: &mut Ui, source: &CanvasSource, actions: &mut ToolbarActions) {
        ui.add_enabled_ui(source.has_image, |ui| {
            if ui.button("−").clicked() {
                self.change_zoom(1.0 / 1.25);
            }
            if ui.button("+").clicked() {
                self.change_zoom(1.25);
            }

            if ui
                .button("100%")
                .on_hover_text("Show one image pixel per screen pixel")
                .clicked()
            {
                actions.zoom = Some(Zoom::Actual);
            }
            if ui.button("Fit").clicked() && actions.zoom.is_none() {
                actions.zoom = Some(Zoom::Fit);
            }
        });
    }
}

fn preview_tool(
    ui: &mut Ui,
    icon: Icon,
    label: &'static str,
    icons_only: bool,
    selected: bool,
    enabled: bool,
) -> bool {
    let button = if icons_only {
        egui::Button::selectable(selected, icon.atom())
    } else {
        egui::Button::selectable(selected, (icon.atom(), label))
    };
    let response = ui.add_enabled(enabled, button);
    if icons_only {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    }
    response.on_hover_text(label).clicked()
}
