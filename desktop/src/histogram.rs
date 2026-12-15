//! Count linear scanner samples once, before display gain, inversion or ICE.
use crate::{BORDER, CANVAS, Icon, MUTED, TEXT, calibration::COLOURS};
use eframe::egui::{self, Align2, FontId, RichText, Sense, Stroke, Ui, pos2, vec2};
use nkscan::protocol::decode::Image;
use std::sync::Arc;

struct Distribution {
    bins: [u32; 256],
    black: u32,
    white: u32,
}

impl Distribution {
    fn new() -> Self {
        Self {
            bins: [0; 256],
            black: 0,
            white: 0,
        }
    }
    fn add(&mut self, v: u16) {
        self.bins[usize::from(v >> 8)] += 1;
        self.black += u32::from(v == 0);
        self.white += u32::from(v == u16::MAX);
    }
}

pub struct Histogram {
    channels: Vec<[Distribution; 2]>,
}

impl Histogram {
    pub fn read(image: &Image<'_>) -> Option<Arc<Self>> {
        if image.bits != 16 || image.colors.len() < 3 || image.cols == 0 || image.rows == 0 {
            return None;
        }
        let x = image.cols / 20;
        let y = image.rows / 20;
        let mut channels = Vec::new();
        for &plane in image.colors[..3]
            .iter()
            .chain((!image.ir.is_empty()).then_some(&image.ir))
        {
            let mut full = Distribution::new();
            let mut centre = Distribution::new();
            for (r, row) in plane
                .chunks_exact(image.stride)
                .take(image.rows)
                .enumerate()
            {
                // Count each sample once. Accumulate the border separately,
                // then add the centre bins to produce the full-frame counts.
                let row = &row[..image.cols];
                if !(y..image.rows - y).contains(&r) {
                    for &v in row {
                        full.add(v);
                    }
                    continue;
                }
                for &v in row[..x].iter().chain(&row[image.cols - x..]) {
                    full.add(v);
                }
                for &v in &row[x..image.cols - x] {
                    centre.add(v);
                }
            }
            for (total, &inside) in full.bins.iter_mut().zip(&centre.bins) {
                *total += inside;
            }
            full.black += centre.black;
            full.white += centre.white;
            channels.push([full, centre]);
        }
        Some(Arc::new(Self { channels }))
    }
}

#[derive(Default)]
pub struct Controls {
    pub open: bool,
    full: bool,
    pub mark_area: bool,
    scale: Scale,
    channel: Option<usize>,
}

impl Controls {
    pub fn button(&mut self, ui: &mut Ui) {
        if ui
            .add(egui::Button::selectable(
                self.open,
                (Icon::Histogram.atom(), "Histogram"),
            ))
            .on_hover_text("Raw 16-bit samples before ICE and display adjustments.")
            .clicked()
        {
            self.open = !self.open;
        }
    }

    pub fn panel(&mut self, ui: &mut Ui, hist: &Histogram, height: f32) {
        if self.channel.is_some_and(|c| c >= hist.channels.len()) {
            self.channel = None;
        }
        let compact = height < 380.;
        ui.spacing_mut().item_spacing = vec2(6., if compact { 3. } else { 8. });
        ui.spacing_mut().button_padding = vec2(6., 3.);
        ui.spacing_mut().interact_size.y = 22.;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Histogram").strong().size(15.));
            ui.label(RichText::new("RAW  16-bit").size(11.).color(MUTED))
                .on_hover_text("Linear samples before ICE, gamma and inversion.");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("×").size(17.)).frame(false))
                    .on_hover_text("Close histogram")
                    .clicked()
                {
                    self.open = false;
                }
            });
        });

        let graph_height = if compact {
            (height - 168.).clamp(78., 168.)
        } else {
            168.
        };
        self.plot(ui, hist, graph_height);
        egui::Frame::new()
            .fill(CANVAS)
            .corner_radius(6)
            .inner_margin(2)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    let count = hist.channels.len() + 1;
                    let w = ((ui.available_width() + 2.) / count as f32 - 2.).floor();
                    for (index, label) in
                        ["RGB", "R", "G", "B", "IR"].iter().take(count).enumerate()
                    {
                        let channel = index.checked_sub(1);
                        let selected = self.channel == channel;
                        let color = channel.map_or(TEXT, |c| COLOURS[c]);
                        let label = RichText::new(*label).color(color).strong();
                        let button = egui::Button::selectable(selected, label)
                            .corner_radius(4)
                            .fill(if selected { BORDER } else { CANVAS });
                        if ui.add_sized([w, 23.], button).clicked() {
                            self.channel = channel;
                        }
                    }
                });
            });
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 6.) / 2.;
            let area = egui::ComboBox::from_id_salt("histogram-area")
                .width(w)
                .selected_text(if self.full {
                    "Full frame"
                } else {
                    "Centre 90%"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.full, false, "Centre 90%");
                    ui.selectable_value(&mut self.full, true, "Full frame");
                });
            self.mark_area = !self.full && area.response.hovered();
            area.response
                .on_hover_text("Exclude 5% per edge from the histogram only.");
            egui::ComboBox::from_id_salt("histogram-height")
                .width(w)
                .selected_text(self.scale.label())
                .show_ui(ui, |ui| {
                    for mode in [Scale::Linear, Scale::Root, Scale::Log] {
                        ui.selectable_value(&mut self.scale, mode, mode.label());
                    }
                })
                .response
                .on_hover_text("Scale pixel counts. Sample values stay linear.");
        });
        if !compact {
            ui.separator();
        }
        let columns = |ui: &mut Ui, name: &str, color, values: [String; 2]| {
            let (r, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 16.), Sense::hover());
            let p = ui.painter();
            let (left, centre, right) = (r.left() + 3., r.center().x + 18., r.right() - 3.);
            let header = color == MUTED;
            if !header {
                p.circle_filled(pos2(left + 3., r.center().y), 3.5, color);
            }
            p.text(
                pos2(if header { left } else { left + 14. }, r.center().y),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(12.),
                if header { MUTED } else { TEXT },
            );
            for (x, text) in [centre, right].into_iter().zip(values) {
                p.text(
                    pos2(x, r.center().y),
                    Align2::RIGHT_CENTER,
                    text,
                    if header {
                        FontId::proportional(12.)
                    } else {
                        FontId::monospace(12.)
                    },
                    if header { MUTED } else { TEXT },
                );
            }
            response
        };
        columns(ui, "Channel", MUTED, ["At 0".into(), "At 65,535".into()]);
        for (c, d) in self.visible(hist) {
            let total: u32 = d.bins.iter().sum();
            let shares = [d.black, d.white].map(|count| {
                let pct = 100. * count as f64 / total.max(1) as f64;
                if count == 0 {
                    "0%".into()
                } else if pct < 0.001 {
                    "<0.001%".into()
                } else if pct < 0.1 {
                    format!("{pct:.3}%")
                } else {
                    format!("{pct:.2}%")
                }
            });
            columns(
                ui,
                ["Red", "Green", "Blue", "Infrared"][c],
                COLOURS[c],
                shares,
            )
            .on_hover_text(format!(
                "{} at 0  ·  {} at 65,535\n{total} samples",
                d.black, d.white
            ));
        }
    }

    fn visible<'a>(&self, hist: &'a Histogram) -> impl Iterator<Item = (usize, &'a Distribution)> {
        hist.channels
            .iter()
            .enumerate()
            .filter(|(c, _)| self.channel.map_or(*c < 3, |k| k == *c))
            .map(|(c, d)| (c, &d[usize::from(!self.full)]))
    }

    fn plot(&self, ui: &mut Ui, hist: &Histogram, height: f32) {
        let max = self
            .visible(hist)
            .flat_map(|(_, d)| &d.bins)
            .copied()
            .max()
            .unwrap_or(0)
            .max(1);
        let (rect, hover) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 5, CANVAS);
        let mut plot = rect.shrink2(vec2(6., 7.));
        plot.max.y -= 23.;
        for j in 1..4 {
            p.hline(
                plot.x_range(),
                plot.bottom() - plot.height() * j as f32 / 4.,
                Stroke::new(0.75, BORDER),
            );
            p.vline(
                plot.left() + plot.width() * j as f32 / 4.,
                plot.y_range(),
                Stroke::new(0.75, BORDER),
            );
        }
        let x = |i: usize| plot.left() + plot.width() * i as f32 / 255.;
        // Additive RGB fill keeps overlap neutral regardless of drawing order.
        let mut fill = egui::Mesh::default();
        for i in 0..256 {
            let ramp = egui::Color32::from_gray(i as u8);
            fill.add_colored_rect(
                egui::Rect::from_min_max(
                    pos2(x(i), plot.bottom() + 3.),
                    pos2(x(i + 1).min(plot.right()), plot.bottom() + 7.),
                ),
                ramp,
            );
        }
        let mut edges = Vec::new();
        for (c, d) in self.visible(hist) {
            let colour = if self.channel.is_some() {
                COLOURS[c]
            } else {
                [
                    egui::Color32::from_rgb(235, 31, 34),
                    egui::Color32::from_rgb(19, 210, 65),
                    egui::Color32::from_rgb(22, 40, 217),
                ][c]
            }
            .additive();
            let mut points = Vec::with_capacity(256);
            let base = fill.vertices.len() as u32;
            for (i, &v) in d.bins.iter().enumerate() {
                let height = self.scale.height(v) / self.scale.height(max);
                let point = pos2(x(i), plot.bottom() - plot.height() * height);
                points.push(point);
                fill.colored_vertex(point, colour.gamma_multiply(0.86));
                fill.colored_vertex(pos2(x(i), plot.bottom()), colour.gamma_multiply(0.48));
                if i > 0 {
                    let n = base + i as u32 * 2;
                    fill.add_triangle(n - 2, n - 1, n);
                    fill.add_triangle(n - 1, n, n + 1);
                }
            }
            edges.push(egui::Shape::line(points, Stroke::new(1.15, COLOURS[c])));
        }
        p.add(fill);
        p.extend(edges);
        for (i, align, label) in [
            (0, Align2::LEFT_CENTER, "0"),
            (128, Align2::CENTER_CENTER, "32,768"),
            (255, Align2::RIGHT_CENTER, "65,535"),
        ] {
            p.text(
                pos2(x(i), plot.bottom() + 17.),
                align,
                label,
                FontId::monospace(10.5),
                MUTED,
            );
        }
        if let Some(pos) = hover.hover_pos() {
            let i = egui::remap_clamp(pos.x, plot.x_range(), 0.0..=255.).round() as usize;
            p.vline(x(i), plot.y_range(), Stroke::new(1., TEXT));
            hover.on_hover_ui(|ui| {
                ui.monospace(format!("{} – {}", i * 256, i * 256 + 255));
                for (c, d) in self.visible(hist) {
                    ui.colored_label(
                        COLOURS[c],
                        format!("{}  {} pixels", ["R", "G", "B", "IR"][c], d.bins[i]),
                    );
                }
            });
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Scale {
    Linear,
    #[default]
    Root,
    Log,
}

impl Scale {
    fn height(self, n: u32) -> f32 {
        let v = n as f32;
        match self {
            Self::Linear => v,
            Self::Root => v.sqrt(),
            Self::Log => v.ln_1p(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Root => "Square root",
            Self::Log => "Logarithmic",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_true_endpoints_across_rgb_and_ir_excluding_padding() {
        let mut plane = vec![129; 21 * 20];
        plane[0] = 0;
        plane[22] = 65535;
        plane[23] = 65534;
        for i in 0..20 {
            plane[i * 21 + 20] = 65535;
        }
        let image = Image {
            colors: vec![&plane; 3],
            ir: &plane,
            rows: 20,
            cols: 20,
            stride: 21,
            bits: 16,
        };
        let h = Histogram::read(&image).unwrap();
        assert_eq!(h.channels.len(), 4);
        for [full, centre] in &h.channels {
            assert_eq!((full.black, full.white, full.bins[255]), (1, 1, 2));
            assert_eq!(full.bins.iter().sum::<u32>(), 400);
            assert_eq!(
                (centre.black, centre.white, centre.bins.iter().sum::<u32>()),
                (0, 1, 324)
            );
        }
    }
}
