//! Display-only comparison. Both sides use the same transform and uncleaned RGB.
use super::{ACCENT, CANVAS, Icon, MUTED, TEXT};
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Painter, Rect, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use nkscan::scan::hdri::{ExposureStep, ExposureViews, PreviewGain};
use std::sync::Arc;

const LONG: Color32 = Color32::from_rgb(81, 221, 196);
const MIX: Color32 = Color32::from_rgb(175, 156, 245);
const BASE: Color32 = Color32::from_rgb(255, 185, 103);

pub struct Prepared {
    pub step: ExposureStep,
    pub before: ColorImage,
    pub long: ColorImage,
    target: [f32; 2],
    pub merged: Option<ColorImage>,
    map: ColorImage,
    weights: Vec<u8>,
    shares: [f32; 3],
}

impl Prepared {
    // Run on the file reader. The DNG already has the merged view, while a
    // finished TIFF needs a separate pre-ICE view to keep both sides comparable.
    pub fn new(
        ExposureViews {
            passes: delta,
            merged,
        }: ExposureViews,
        rgb: &ColorImage,
        gain: Option<PreviewGain>,
    ) -> Self {
        let size = rgb.resolution();
        let count = delta.pixels.len();
        let mut before = Vec::with_capacity(count);
        let mut long = Vec::with_capacity(count);
        let mut map = Vec::with_capacity(count);
        let mut weights = Vec::with_capacity(count);
        let mut counts = [0usize; 3];
        let colour = |pixel| {
            let [r, g, b] = gain.map_or(pixel, |gain| gain.apply(pixel));
            Color32::from_rgb(r, g, b)
        };
        for (i, [r, g, b, weight, lr, lg, lb]) in delta.pixels.into_iter().enumerate() {
            long.push(colour([lr, lg, lb]));
            let [x, y, z] = if let Some(after) = &merged {
                after[i]
            } else {
                let c = rgb.pixels()[i];
                [c.r(), c.g(), c.b()]
            };
            before.push(colour([
                x.wrapping_add(r),
                y.wrapping_add(g),
                z.wrapping_add(b),
            ]));
            let class = match weight {
                255 => 0,
                0 => 2,
                _ => 1,
            };
            map.push([LONG, MIX, BASE][class]);
            weights.push(weight);
            counts[class] += 1;
        }
        Self {
            step: delta.step,
            target: shadow_target(size, &before, &weights),
            before: ColorImage::new(size, before),
            long: ColorImage::new(size, long),
            merged: merged.map(|rgb| ColorImage::new(size, rgb.into_iter().map(colour).collect())),
            map: ColorImage::new(size, map),
            weights,
            shares: counts.map(|n| 100. * n as f32 / count as f32),
        }
    }

    pub fn upload(self, ctx: &egui::Context, rgb: &TextureHandle) -> Arc<Views> {
        Arc::new(Views {
            step: self.step,
            target: self.target,
            long: ctx.load_texture("Long exposure", self.long, TextureOptions::LINEAR),
            before: ctx.load_texture("First exposure", self.before, TextureOptions::LINEAR),
            merged: self.merged.map_or_else(
                || rgb.clone(),
                |image| ctx.load_texture("Merged exposures", image, TextureOptions::LINEAR),
            ),
            map: ctx.load_texture("Exposure map", self.map, TextureOptions::NEAREST),
            weights: self.weights,
            shares: self.shares,
        })
    }
}

pub struct Views {
    step: ExposureStep,
    before: TextureHandle,
    long: TextureHandle,
    target: [f32; 2],
    merged: TextureHandle,
    map: TextureHandle,
    weights: Vec<u8>,
    shares: [f32; 3],
}

impl Views {
    fn source_at(&self, [x, y]: [f32; 2]) -> (usize, usize, String, Color32) {
        let [w, h] = self.map.resolution();
        let col = ((x * w as f32) as usize).min(w - 1);
        let row = ((y * h as f32) as usize).min(h - 1);
        let (name, colour) = match self.weights[row * w + col] {
            0 => ("Base only".to_owned(), BASE),
            255 => (format!("{} only", self.step.label()), LONG),
            weight => {
                let long = f32::from(weight) / 2.55;
                (
                    format!(
                        "Base {:.1}%   {} {long:.1}%",
                        100. - long,
                        self.step.label()
                    ),
                    MIX,
                )
            }
        };
        (col, row, name, colour)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Scan,
    Overview,
    Long,
    Before,
    Split,
    After,
    Map,
}

pub struct Controls {
    mode: Mode,
    split: f32,
    target: Option<[f32; 2]>,
    lift: bool,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            mode: Mode::Scan,
            split: 0.5,
            target: None,
            lift: true,
        }
    }
}

impl Controls {
    pub fn active(&self) -> bool {
        self.mode != Mode::Scan
    }

    pub fn overview(&self) -> bool {
        self.mode == Mode::Overview
    }

    pub fn open_button(&mut self, ui: &mut Ui, views: &Views) {
        if ui
            .button((
                Icon::Compare.atom(),
                format!("Compare {}", views.step.label()),
            ))
            .on_hover_text("Exposure comparison and pass map")
            .clicked()
        {
            self.mode = Mode::Overview;
            self.target = None;
        }
    }

    pub fn close(&mut self) {
        self.mode = Mode::Scan;
    }

    pub fn toolbar(&mut self, ui: &mut Ui, views: &Views) {
        if ui.button((Icon::ChevronLeft.atom(), "Back")).clicked() {
            self.close();
        }
        ui.separator();
        ui.spacing_mut().item_spacing.x = 4.;
        for (mode, label, hint) in [
            (Mode::Overview, "Overview", "Dual exposure"),
            (Mode::Before, "Base", "First pass"),
            (Mode::Long, views.step.label(), "Second pass, aligned"),
            (Mode::After, "Merged", "Merged RGB before ICE"),
            (Mode::Split, "Split", "Base and merged · Movable divider"),
            (Mode::Map, "Pass map", "Pixel source and blend weights"),
        ] {
            if ui
                .add_sized(
                    [68., 28.],
                    egui::Button::selectable(self.mode == mode, label),
                )
                .on_hover_text(hint)
                .clicked()
            {
                self.mode = mode;
            }
        }
    }

    pub fn lift_button(&mut self, ui: &mut Ui) {
        ui.toggle_value(&mut self.lift, "Detail +3 EV")
            .on_hover_text("Display gain for all three crops");
    }

    pub fn draw_overview(&mut self, ui: &mut Ui, area: Rect, views: &Views, filename: &str) {
        let painter = ui.painter().with_clip_rect(area);
        let inset = if area.width() < 920. { 12. } else { 18. };
        let inner = area.shrink(inset);
        let compact = inner.height() < 550.;
        let title_h = if compact { 30. } else { 42. };
        let head_h = if compact { 22. } else { 28. };
        let chart_h = if compact { 32. } else { 42. };
        let detail_h = if compact { 32. } else { 46. };
        let available = (inner.height() - title_h - head_h - chart_h - detail_h).max(60.);
        let texture_size = views.merged.resolution_vec2();
        let gap = if compact { 12. } else { 18. };
        let top_h =
            (available * 0.65).min((inner.width() - gap) * 0.5 * texture_size.y / texture_size.x);
        let w = (top_h * texture_size.x / texture_size.y).min((inner.width() - gap) * 0.5);
        let block_width = (2. * w + gap)
            .max((inner.width() * 0.80).min(900.))
            .min(inner.width());
        let x = inner.center().x - block_width * 0.5;
        let y = inner.top();
        let text = |x, y, align, label: &str, points, colour| {
            painter.text(
                pos2(x, y),
                align,
                label,
                FontId::proportional(points),
                colour,
            )
        };
        text(
            x,
            y,
            Align2::LEFT_TOP,
            "Dual exposure",
            if compact { 18. } else { 21. },
            TEXT,
        );
        if block_width > 590. {
            let name = egui::WidgetText::from(filename).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                block_width - 350.,
                egui::FontSelection::Default,
            );
            painter.galley(pos2(x + block_width - name.size().x, y + 4.), name, MUTED);
        }
        let top = y + title_h + head_h;
        let picture =
            Rect::from_min_size(pos2(inner.center().x - gap * 0.5 - w, top), vec2(w, top_h));
        let map = picture.translate(vec2(w + gap, 0.));
        let full = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
        text(
            picture.left(),
            top - head_h,
            Align2::LEFT_TOP,
            "Merged image",
            14.,
            TEXT,
        );
        text(
            map.left(),
            top - head_h,
            Align2::LEFT_TOP,
            "Pass map",
            14.,
            TEXT,
        );
        painter.image(views.merged.id(), picture, full, Color32::WHITE);
        painter.image(views.map.id(), map, full, Color32::WHITE);
        let divider = picture.bottom() + chart_h;
        let crops_y = divider + detail_h;
        let crop_size = vec2(
            (block_width - gap * 2.) / 3.,
            (inner.bottom() - crops_y).max(12.),
        );
        // Two physical display pixels per scan pixel, also on Retina.
        let ratio =
            (crop_size * ui.pixels_per_point() / (2. * texture_size)).min(egui::Vec2::splat(1.));
        for (i, r) in [picture, map].into_iter().enumerate() {
            let response = ui
                .interact(
                    r,
                    ui.scope_id().with(("exposure-picker", i)),
                    Sense::click_and_drag(),
                )
                .on_hover_and_drag_cursor(egui::CursorIcon::Crosshair);
            if (response.clicked() || response.is_pointer_button_down_on() || response.dragged())
                && let Some(point) = response.interact_pointer_pos()
            {
                self.target = Some(super::normalized(r, point));
            }
        }
        let [cx, cy] = self.target.unwrap_or(views.target);
        let half = ratio * 0.5;
        let center = vec2(cx, cy).clamp(half, egui::Vec2::splat(1.) - half);
        let uv = Rect::from_center_size(center.to_pos2(), ratio);
        for r in [picture, map] {
            let marker = Rect::from_min_max(
                r.min + uv.min.to_vec2() * r.size(),
                r.min + uv.max.to_vec2() * r.size(),
            );
            for (width, colour) in [(4., CANVAS), (1.5, Color32::WHITE)] {
                painter.rect_stroke(
                    marker,
                    1,
                    Stroke::new(width, colour),
                    egui::StrokeKind::Middle,
                );
            }
        }
        let mid = picture.bottom() + chart_h * 0.5;
        let (col, row, source, colour) = views.source_at([center.x, center.y]);
        let position = format!("X {col}   Y {row}");
        let coords = text(
            picture.left(),
            mid,
            Align2::LEFT_CENTER,
            &position,
            12.5,
            MUTED,
        );
        if w > 320. || source.len() < 14 {
            text(
                coords.right() + 14.,
                mid,
                Align2::LEFT_CENTER,
                &source,
                12.5,
                colour,
            );
        }
        let only = format!("{} only", views.step.label());
        let names = if w >= 355. {
            [only.as_str(), "Blended", "Base only"]
        } else {
            [views.step.label(), "Mix", "Base"]
        };
        let mut at = map.left();
        for (i, colour) in [LONG, MIX, BASE].into_iter().enumerate() {
            let value = if w >= 340. {
                format!("{} {:.2}%", names[i], views.shares[i])
            } else {
                format!("{} {:.0}%", names[i], views.shares[i])
            };
            painter.rect_filled(
                Rect::from_center_size(pos2(at + 4., mid), vec2(8., 8.)),
                1,
                colour,
            );
            text(
                at + 11.,
                mid,
                Align2::LEFT_CENTER,
                &value,
                if w >= 340. { 12.5 } else { 11.5 },
                colour,
            );
            at += w / 3.;
        }
        painter.hline(x..=x + block_width, divider, Stroke::new(1., super::BORDER));
        let y = divider + detail_h * 0.5;
        text(x, y, Align2::LEFT_CENTER, "Detail", 16., TEXT);
        let caption = if self.lift {
            "2×   ·   +3 EV   ·   RGB before ICE"
        } else {
            "2×   ·   RGB before ICE"
        };
        text(
            x + block_width,
            y,
            Align2::RIGHT_CENTER,
            caption,
            12.5,
            MUTED,
        );
        let long_label = format!("Second pass · {}", views.step.label());
        for (index, (texture, label, colour)) in [
            (&views.before, "Before · Base", BASE),
            (&views.long, long_label.as_str(), TEXT),
            (&views.merged, "After · Merged", LONG),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                pos2(x + index as f32 * (crop_size.x + gap), crops_y),
                crop_size,
            );
            painter.image(texture.id(), r, uv, Color32::WHITE);
            if self.lift {
                // egui blends in display space. 2^(3/2.2) ≈ 2 + 146/255.
                for v in [255, 146] {
                    painter.image(texture.id(), r, uv, Color32::from_rgb_additive(v, v, v));
                }
            }
            badge(&painter, r.left_top() + vec2(8., 20.), 1., label, colour);
        }
    }

    pub fn texture<'a>(&self, views: &'a Views) -> &'a TextureHandle {
        match self.mode {
            Mode::Before => &views.before,
            Mode::Long => &views.long,
            Mode::Map => &views.map,
            _ => &views.merged,
        }
    }

    pub fn overlay(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        rect: Rect,
        views: &Views,
        navigator: Option<Rect>,
    ) {
        let visible = painter.clip_rect().intersect(rect);
        if visible.height() < 32. || visible.width() < 32. {
            return;
        }
        if self.mode == Mode::Map {
            if let Some(p) = ui.ctx().pointer_hover_pos().filter(|p| {
                visible.contains(*p)
                    && !navigator.is_some_and(|panel| panel.contains(*p))
                    && !egui::Popup::is_any_open(ui.ctx())
                    && ui.rect_contains_pointer(visible)
            }) {
                let (_, _, text, colour) = views.source_at(super::normalized(rect, p));
                let side = if p.x > visible.center().x { -1. } else { 1. };
                let pos = pos2(
                    p.x + 14. * side,
                    (p.y - 20.).clamp(visible.top() + 15., visible.bottom() - 15.),
                );
                badge(painter, pos, side, &text, colour);
            }
            return;
        }
        if self.mode != Mode::Split {
            return;
        }
        let x = |fraction| visible.left() + visible.width() * fraction;
        let grab = Rect::from_center_size(
            pos2(x(self.split), visible.center().y),
            vec2(24., visible.height()),
        );
        let response = ui
            .interact(
                grab,
                ui.scope_id().with("exposure-divider"),
                Sense::click_and_drag(),
            )
            .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
        if response.double_clicked() {
            self.split = 0.5;
        } else if response.dragged()
            && let Some(p) = response.interact_pointer_pos()
        {
            self.split = ((p.x - visible.left()) / visible.width()).clamp(0.025, 0.975);
        }
        let x = x(self.split);
        let left = Rect::from_min_max(visible.min, pos2(x, visible.bottom()));
        painter.with_clip_rect(left).image(
            views.before.id(),
            rect,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
        for (width, colour) in [(4., Color32::from_black_alpha(100)), (1.5, TEXT)] {
            painter.vline(x, visible.y_range(), Stroke::new(width, colour));
        }
        let center = pos2(x, visible.center().y);
        painter.circle(
            center,
            14.,
            CANVAS,
            Stroke::new(
                1.5,
                if response.hovered() || response.dragged() {
                    ACCENT
                } else {
                    TEXT
                },
            ),
        );
        for sign in [-1., 1.] {
            for up in [-1., 1.] {
                painter.line_segment(
                    [
                        center + vec2(7. * sign, 0.),
                        center + vec2(3.5 * sign, up * 3.5),
                    ],
                    Stroke::new(1.6, TEXT),
                );
            }
        }
        if left.width() > 112. {
            badge(
                painter,
                visible.left_top() + vec2(12., 24.),
                1.,
                "Before · Base",
                BASE,
            );
        }
        if visible.right() - x > 130. {
            badge(
                painter,
                visible.right_top() + vec2(-12., 24.),
                -1.,
                "After · Merged",
                LONG,
            );
        }
    }

    pub fn footer(&self, ui: &mut Ui, views: &Views) {
        ui.horizontal(|ui| {
            if self.mode == Mode::Map {
                for ((label, colour), share) in
                    [(views.step.label(), LONG), ("Blended", MIX), ("Base", BASE)]
                        .into_iter()
                        .zip(views.shares)
                {
                    let (rect, _) = ui.allocate_exact_size(vec2(9., 9.), Sense::hover());
                    ui.painter().rect_filled(rect, 2, colour);
                    ui.label(
                        RichText::new(format!("{label} {share:.2}%"))
                            .color(colour)
                            .strong(),
                    );
                    ui.add_space(5.);
                }
                if ui.available_width() > 180. {
                    ui.label(RichText::new("Full frame").color(MUTED));
                }
            } else {
                let long_label = format!("Second pass · {}", views.step.label());
                let title = match self.mode {
                    Mode::Before => "Before · Base exposure",
                    Mode::Long => long_label.as_str(),
                    Mode::After => "After · Merged",
                    _ => "Base / Merged",
                };
                ui.label(RichText::new(title).color(TEXT));
                if ui.available_width() > 120. {
                    ui.separator();
                    ui.label(RichText::new("RGB before ICE").color(MUTED));
                }
            }
        });
    }
}

fn badge(painter: &Painter, at: egui::Pos2, side: f32, text: &str, colour: Color32) {
    let font = FontId::proportional(13.);
    let size = painter
        .layout_no_wrap(text.to_owned(), font.clone(), colour)
        .size()
        + vec2(20., 10.);
    let center = at + vec2(side * size.x * 0.5, 0.);
    painter.rect_filled(
        Rect::from_center_size(center, size),
        6,
        Color32::from_black_alpha(221),
    );
    painter.text(center, Align2::CENTER_CENTER, text, font, colour);
}

// Start on actual shadow detail from this frame. Ignore the dark holder,
// bright borders and saturated regions. This only positions the loupe.
fn shadow_target([w, h]: [usize; 2], rgb: &[Color32], weights: &[u8]) -> [f32; 2] {
    let mut best = f32::INFINITY;
    let mut target = [0.5; 2];
    let step = (w.min(h) / 64).max(1);
    let margin = (step * 3).max(w.min(h) / 14);
    for y in (margin..h.saturating_sub(margin)).step_by(step) {
        for x in (margin..w.saturating_sub(margin)).step_by(step) {
            let mut score = 0.;
            for dy in 0..5 {
                for dx in 0..5 {
                    let i = (y + (dy * step) / 2 - step) * w + x + (dx * step) / 2 - step;
                    let c = rgb[i];
                    let luma = (f32::from(c.r()) + 2. * f32::from(c.g()) + f32::from(c.b())) / 4.;
                    score += (luma - 37.).abs() + f32::from(255 - weights[i]);
                }
            }
            if score < best {
                best = score;
                target = [x as f32 / w as f32, y as f32 / h as f32];
            }
        }
    }
    target
}
