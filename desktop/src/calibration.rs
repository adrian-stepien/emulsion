//! LS-5000 shading tables and a separate blank-film check.
use crate::{ACCENT, BORDER, CANVAS, MUTED, TEXT, WARNING, preview};
use anyhow::{Context, Result, ensure};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};
use nkscan::{
    error::Error,
    protocol::{
        data::{DataType, Header},
        sense::{Fault, Refusal},
        window::Channel,
    },
    scan::{hdri, profile::Film},
    session::Session,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const PIXELS: usize = 3946;
const BYTES: usize = PIXELS * 6 * 2;
const NAMES: [&str; 4] = ["Red", "Green", "Blue", "Infrared"];
pub const COLOURS: [Color32; 4] = [
    Color32::from_rgb(255, 130, 118),
    Color32::from_rgb(88, 218, 161),
    Color32::from_rgb(101, 173, 255),
    Color32::from_rgb(207, 174, 255),
];

pub struct Tables {
    modes: [Vec<Vec<i32>>; 6],
}

impl Tables {
    fn empty() -> Self {
        Self {
            modes: Default::default(),
        }
    }

    // LS5kIFSpec §2-11-4. Each gain has interleaved A/B pairs followed
    // by one full A line. The header length counts bytes, not words.
    fn add(&mut self, header: Header, bytes: &[u8]) -> Result<()> {
        ensure!(
            header.code == 0x84
                && header.bits == 16
                && header.length as usize == BYTES
                && bytes.len() == BYTES,
            "Invalid shading table ({}, {} bits, {} bytes)",
            header.code,
            header.bits,
            bytes.len()
        );
        for (mode, channels) in self.modes.iter_mut().enumerate() {
            let base = mode / 3 * PIXELS * 3;
            let values = (0..PIXELS)
                .map(|i| {
                    let word = base
                        + match mode % 3 {
                            2 => 2 * PIXELS + i,
                            line => 2 * i + line,
                        };
                    i32::from(u16::from_be_bytes([bytes[2 * word], bytes[2 * word + 1]]))
                })
                .collect();
            channels.push(values);
        }
        Ok(())
    }

    pub async fn read(session: &mut Session) -> Result<Arc<Self>> {
        let mut tables = Self::empty();
        for (index, channel) in [
            Channel::Red,
            Channel::Green,
            Channel::Blue,
            Channel::Infrared,
        ]
        .into_iter()
        .enumerate()
        {
            // Qualifier 09h works on the LS-5000 but isn't in table 2-11-3.
            let record = session.read_record(DataType::Shading, channel.id()).await;
            if channel == Channel::Infrared
                && matches!(&record, Err(Error::Device(fault))
                if matches!(**fault, Fault::Rejected(Refusal::BadCdbField, _)))
            {
                break;
            }
            let (header, bytes) =
                record.with_context(|| format!("{} shading unavailable", NAMES[index]))?;
            tables.add(header, &bytes)?;
        }
        Ok(Arc::new(tables))
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum View {
    #[default]
    Current,
    Before,
    After,
    Difference,
}

pub struct Blank {
    path: PathBuf,
    version: preview::ScanVersion,
    dpi: u32,
    dimensions: (u32, u32),
    film: Film,
    settings: hdri::Readout,
    profile: Vec<Vec<i32>>,
}

impl Blank {
    pub fn load(path: &Path) -> Result<Self> {
        let (scan, info, version) = preview::read_dng(path, None)?;
        ensure!(
            info.multi_exposure.is_none(),
            "Use a single exposure for the blank check."
        );
        let film = scan
            .metadata
            .as_ref()
            .context("Choose an Emulsion DNG.")?
            .film;
        let settings = info
            .readout
            .filter(|r| !r.exposure[..3].contains(&0))
            .context("Exposure settings missing. Use a blank DNG saved by this version.")?;
        let (w, h) = scan.dimensions;
        ensure!(w >= 64 && h >= 32 && scan.dpi > 0, "Incomplete blank scan.");
        let profile = scan
            .rgb
            .iter()
            .map(|plane| residual(plane, w as usize, h as usize))
            .collect::<Result<_>>()?;
        Ok(Self {
            path: path.into(),
            version,
            dpi: scan.dpi,
            dimensions: scan.dimensions,
            film,
            settings,
            profile,
        })
    }

    fn matches(&self, other: &Self) -> bool {
        self.settings == other.settings
            && self.film == other.film
            && self.dpi == other.dpi
            && self.dimensions.1 == other.dimensions.1
            && self.dimensions.0.abs_diff(other.dimensions.0) <= 2
    }
}

// One value per sensor row in hundredths of a percent. Median block means
// suppress dust in the feed direction. Leave out borders and frame markings.
fn residual(plane: &[u16], w: usize, h: usize) -> Result<Vec<i32>> {
    let width = w / 32;
    let mut means = Vec::new();
    for y in h / 20..h - h / 20 {
        let mut blocks = [0_u64; 16];
        for (i, block) in blocks.iter_mut().enumerate() {
            let left = y * w + w / 4 + i * width;
            *block = plane[left..left + width]
                .iter()
                .map(|&v| u64::from(v))
                .sum();
        }
        blocks.sort_unstable();
        means.push((blocks[7] + blocks[8]) as f64 / (2 * width) as f64);
    }
    let mut sorted = means.clone();
    let centre = *sorted
        .select_nth_unstable_by(means.len() / 2, f64::total_cmp)
        .1;
    ensure!(
        centre > 1. && centre < 65534.,
        "Blank scan is too dark or clipped."
    );
    Ok(means
        .iter()
        .map(|v| ((v / centre - 1.) * 10000.).round() as i32)
        .collect())
}

fn difference(a: &[Vec<i32>], b: &[Vec<i32>]) -> Vec<Vec<i32>> {
    a.iter()
        .zip(b)
        .map(|(a, b)| a.iter().zip(b).map(|(a, b)| b - a).collect())
        .collect()
}

#[derive(Default)]
pub struct Viewer {
    pub open: bool,
    pub current: Option<Arc<Tables>>,
    before: Option<Arc<Tables>>,
    after: Option<Arc<Tables>>,
    pub blanks: [Option<Blank>; 2],
    view: View,
    uniformity: bool,
    gain: usize,
    line: usize,
    channel: Option<usize>,
    interior: bool,
    magnify: bool,
    centre: usize,
}

pub enum Action {
    Read,
    Calibrate,
    Load(usize),
}

impl Viewer {
    pub fn received(&mut self, view: View, tables: Arc<Tables>) {
        self.view = view;
        self.current = Some(tables.clone());
        match view {
            View::Before => {
                self.before = Some(tables);
                self.after = None;
                self.current = None;
            }
            View::After => {
                self.after = Some(tables);
            }
            _ => {}
        }
    }

    pub fn show(&mut self, ui: &mut Ui, busy: bool, can_calibrate: bool) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new((crate::Icon::ChevronLeft.atom(), "Back")),
                )
                .clicked()
            {
                self.open = false;
            }
            ui.separator();
            ui.heading("Calibration");
            ui.add_space(8.);
            ui.selectable_value(&mut self.uniformity, false, "Shading");
            ui.selectable_value(&mut self.uniformity, true, "Uniformity");
            if !self.uniformity {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!busy && can_calibrate, egui::Button::new("Calibrate…"))
                        .on_hover_text("Remove film first. The comparison lasts until disconnect.")
                        .on_disabled_hover_text("Remove the film and clear the strip first.")
                        .clicked()
                    {
                        action = Some(Action::Calibrate);
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Read current"))
                        .on_hover_text("Read only. The film stays in place.")
                        .clicked()
                    {
                        action = Some(Action::Read);
                    }
                });
            }
        });
        ui.separator();
        if self.uniformity {
            return self.blank_check(ui, busy);
        }
        ui.horizontal(|ui| {
            for (kind, label, enabled) in [
                (View::Current, "Current", self.current.is_some()),
                (View::Before, "Before", self.before.is_some()),
                (View::After, "After", self.after.is_some()),
                (
                    View::Difference,
                    "Difference",
                    self.after.is_some() && self.before.is_some(),
                ),
            ] {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.selectable_value(&mut self.view, kind, label);
                });
            }
            if self.before.is_none() {
                ui.colored_label(MUTED, "No baseline this session");
            } else if self.after.is_none() {
                ui.colored_label(MUTED, "After table unavailable");
            } else {
                ui.colored_label(MUTED, "Difference = After − Before");
            }
        });
        let pair = self.before.clone().zip(self.after.clone());
        let diff;
        let selected = match self.view {
            View::Before => self.before.clone(),
            View::After => self.after.clone(),
            _ => self.current.clone(),
        };
        let Some(tables) = selected else {
            ui.colored_label(
                MUTED,
                if busy {
                    "Reading shading…"
                } else {
                    "No current table"
                },
            );
            return action;
        };
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.gain, 0, "Gain 1");
            ui.selectable_value(&mut self.gain, 1, "Gain 2");
            ui.separator();
            for (line, label) in ["2-line A", "2-line B", "1-line A"].iter().enumerate() {
                ui.selectable_value(&mut self.line, line, *label);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.colored_label(MUTED, "16-bit · 3,946 CCD positions");
            });
        });
        let mode = self.gain * 3 + self.line;
        let data = if let (View::Difference, Some((a, b))) = (self.view, &pair) {
            diff = difference(&a.modes[mode], &b.modes[mode]);
            &diff
        } else {
            &tables.modes[mode]
        };
        let delta = self.view == View::Difference;
        self.channel_bar(ui, data.len());
        let margin = if self.interior { PIXELS * 3 / 100 } else { 0 };
        let first = if self.magnify {
            self.centre
                .saturating_sub(128)
                .clamp(margin, PIXELS - margin - 256)
        } else {
            margin
        };
        let last = if self.magnify {
            first + 256
        } else {
            PIXELS - margin
        };
        let peak = |v: &[Vec<i32>]| {
            v.iter()
                .flat_map(|row| &row[first..last])
                .copied()
                .max()
                .unwrap_or(1)
        };
        // Identical units per vertical division in all three comparison views.
        let mut span = peak(data);
        if let Some((a, b)) = &pair
            && self.view != View::Current
        {
            let change = a.modes[mode]
                .iter()
                .flatten()
                .zip(b.modes[mode].iter().flatten())
                .map(|(a, b)| (a - b).abs())
                .max()
                .unwrap_or(0);
            span = peak(&a.modes[mode])
                .max(peak(&b.modes[mode]))
                .max(2 * change);
        }
        let span = ((span.max(1) + 3) / 4) * 4;
        let range = if delta {
            [-span / 2, span / 2]
        } else {
            [0, span]
        };
        let chart = Chart {
            data,
            first,
            last,
            offset: 0,
            range,
            channel: self.channel,
            percent: false,
        };
        let height = (ui.available_height() - 164.).max(140.);
        if let Some(i) = chart.paint(ui, height, true) {
            self.centre = i;
            self.magnify = !self.magnify;
        }
        ui.colored_label(MUTED, "Click to zoom · 16-bit correction values");
        action
    }

    fn channel_bar(&mut self, ui: &mut Ui, count: usize) {
        if self.channel.is_some_and(|c| c >= count) {
            self.channel = None;
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.channel, None, "All");
            for c in 0..count {
                ui.selectable_value(
                    &mut self.channel,
                    Some(c),
                    RichText::new(NAMES[c]).color(COLOURS[c]),
                );
            }
            if !self.uniformity {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let centre = ui
                        .selectable_value(&mut self.interior, true, "Centre 94%")
                        .on_hover_text("Exclude the outer 3% at each end of the CCD.")
                        .clicked();
                    if ui
                        .selectable_value(&mut self.interior, false, "Full CCD")
                        .clicked()
                        || centre
                    {
                        self.magnify = false;
                    }
                });
            }
        });
    }

    fn blank_check(&mut self, ui: &mut Ui, busy: bool) -> Option<Action> {
        let mut action = None;
        ui.label("Scan the same blank area twice with exposure locked, once before calibration and once after.");
        ui.horizontal(|ui| {
            let half = (ui.available_width() - 12.) / 2.;
            for i in 0..2 {
                ui.allocate_ui_with_layout(
                    vec2(half, 28.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new(["Before…", "After…"][i]))
                            .clicked()
                        {
                            action = Some(Action::Load(i));
                        }
                        if let Some(blank) = &self.blanks[i] {
                            let name = blank.path.file_name().unwrap_or_default().to_string_lossy();
                            ui.add(egui::Label::new(RichText::new(name).color(MUTED)).truncate())
                                .on_hover_text(blank.path.display().to_string());
                        } else {
                            ui.colored_label(MUTED, "Choose a blank DNG");
                        }
                    },
                );
            }
        });
        let [Some(a), Some(b)] = &self.blanks else {
            ui.colored_label(
                MUTED,
                "Two single-exposure DNGs required · No film movement",
            );
            return action;
        };
        if a.version == b.version {
            ui.colored_label(
                WARNING,
                "Same scan selected twice. Choose a different blank scan.",
            );
            return action;
        }
        if !a.matches(b) {
            ui.colored_label(
                WARNING,
                "Settings differ. Match film type, exposure, resolution, sampling and CCD lines.",
            );
            return action;
        }
        let offset = a.dimensions.1 as usize / 20;
        ui.colored_label(
            MUTED,
            format!(
                "Matched · {} dpi · {}× · {}-line · Row brightness relative to the channel median",
                a.dpi, a.settings.samples, a.settings.lines
            ),
        );
        self.channel_bar(ui, 3);
        let [Some(a), Some(b)] = &self.blanks else {
            unreachable!()
        };
        let peak = a
            .profile
            .iter()
            .chain(&b.profile)
            .flatten()
            .map(|v| v.abs())
            .max()
            .unwrap_or(0)
            .max(2);
        let peak = peak + peak % 2;
        let height = (ui.available_height() / 2. - 65.).max(90.);
        for (name, scan) in [("Before", a), ("After", b)] {
            ui.strong(name);
            Chart {
                data: &scan.profile,
                first: 0,
                last: scan.profile[0].len(),
                offset,
                range: [-peak, peak],
                channel: self.channel,
                percent: true,
            }
            .paint(ui, height, false);
        }
        action
    }
}

struct Chart<'a> {
    data: &'a [Vec<i32>],
    first: usize,
    last: usize,
    offset: usize,
    range: [i32; 2],
    channel: Option<usize>,
    percent: bool,
}

impl Chart<'_> {
    fn format(&self, value: i32) -> String {
        if self.percent {
            format!("{:.2}%", value as f64 / 100.)
        } else {
            value.to_string()
        }
    }

    fn paint(&self, ui: &mut Ui, height: f32, heat: bool) -> Option<usize> {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, height),
            if heat { Sense::click() } else { Sense::hover() },
        );
        let painter = ui.painter();
        painter.rect_filled(rect, 6, CANVAS);
        let area = Rect::from_min_max(rect.min + vec2(76., 14.), rect.max - vec2(24., 27.));
        let font = FontId::monospace(11.);
        let x = |i: usize| {
            egui::remap(
                i as f32,
                self.first as f32..=(self.last - 1) as f32,
                area.x_range(),
            )
        };
        let y = |v: i32| {
            egui::remap(
                v as f32,
                self.range[0] as f32..=self.range[1] as f32,
                area.bottom()..=area.top(),
            )
        };
        for j in 0..=4 {
            let value = self.range[0] + (self.range[1] - self.range[0]) * j / 4;
            let y = y(value);
            painter.hline(area.x_range(), y, Stroke::new(1., BORDER));
            painter.text(
                pos2(area.left() - 9., y),
                Align2::RIGHT_CENTER,
                self.format(value),
                font.clone(),
                MUTED,
            );
        }
        for j in 0..=6 {
            let i = self.first + (self.last - self.first - 1) * j / 6;
            painter.text(
                pos2(x(i), area.bottom() + 13.),
                Align2::CENTER_CENTER,
                (i + self.offset + 1).to_string(),
                font.clone(),
                MUTED,
            );
        }
        for (c, line) in self.data.iter().enumerate() {
            if self.channel.is_none_or(|k| k == c) {
                let points = (self.first..self.last)
                    .map(|i| pos2(x(i), y(line[i])))
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(1., COLOURS[c])));
            }
        }
        let cursor = response
            .hover_pos()
            .or_else(|| response.interact_pointer_pos())
            .map(|p| {
                egui::remap_clamp(
                    p.x,
                    area.x_range(),
                    self.first as f32..=(self.last - 1) as f32,
                )
                .round() as usize
            });
        if let Some(i) = cursor {
            painter.vline(x(i), area.y_range(), Stroke::new(1., TEXT));
            for (c, line) in self.data.iter().enumerate() {
                if self.channel.is_none_or(|k| k == c) {
                    painter.circle_filled(pos2(x(i), y(line[i])), 3., COLOURS[c]);
                }
            }
        }
        ui.horizontal(|ui| {
            if let Some(i) = cursor {
                ui.monospace(format!(
                    "{} {}",
                    if self.percent { "Row" } else { "CCD" },
                    i + self.offset + 1
                ));
                for (c, line) in self.data.iter().enumerate() {
                    ui.colored_label(
                        COLOURS[c],
                        format!("{}  {}", NAMES[c], self.format(line[i])),
                    );
                }
            } else {
                ui.colored_label(
                    MUTED,
                    if self.percent {
                        "Hover for row values"
                    } else {
                        "Hover for CCD values"
                    },
                );
            }
        });
        if heat {
            ui.horizontal(|ui| {
                ui.strong("Local variation").on_hover_text(
                    "Peak difference from the mean of eight neighbouring positions on each side.",
                );
                ui.colored_label(MUTED, "·  16 neighbours");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.colored_label(WARNING, "+1,024");
                    ui.colored_label(MUTED, "0");
                    ui.colored_label(ACCENT, "−1,024");
                });
            });
            let (map, sense) = ui.allocate_exact_size(vec2(width, 72.), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(map, 4, CANVAS);
            let n = (area.width().ceil() as usize)
                .min(self.last - self.first)
                .max(1);
            let mut mesh = egui::Mesh::default();
            let hovered = sense.hover_pos();
            for (c, line) in self.data.iter().enumerate() {
                let row = map.height() / self.data.len() as f32;
                let top = map.top() + c as f32 * row;
                painter.text(
                    pos2(area.left() - 9., top + row * 0.5),
                    Align2::RIGHT_CENTER,
                    NAMES[c],
                    font.clone(),
                    COLOURS[c],
                );
                for j in 0..n {
                    let index = |k: usize| self.first + k * (self.last - self.first) / n;
                    let edge = |k: usize| area.left() + area.width() * k as f32 / n as f32;
                    let tile =
                        Rect::from_min_max(pos2(edge(j), top), pos2(edge(j + 1), top + row - 1.));
                    let (i, v) = (index(j)..index(j + 1))
                        .map(|i| (i, local(line, i)))
                        .max_by_key(|(_, v)| v.abs())
                        .unwrap();
                    let colour = if v >= 0 { WARNING } else { ACCENT };
                    mesh.add_colored_rect(
                        tile,
                        BORDER.lerp_to_gamma(colour, (v.abs() as f32 / 1024.).min(1.)),
                    );
                    if hovered.is_some_and(|p| tile.contains(p)) {
                        sense.clone().on_hover_text(format!(
                            "{} · CCD {} · {v:+}",
                            NAMES[c],
                            i + 1
                        ));
                    }
                }
            }
            painter.add(mesh);
            if let Some(i) = cursor {
                painter.vline(x(i), map.y_range(), Stroke::new(1., TEXT));
            }
        }
        cursor.filter(|_| response.clicked())
    }
}

fn local(line: &[i32], i: usize) -> i32 {
    let window = &line[i.saturating_sub(8)..(i + 9).min(line.len())];
    line[i] - (window.iter().sum::<i32>() - line[i]) / (window.len() as i32 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shading_offsets_follow_the_two_gain_blocks_and_interleaved_pairs() {
        let bytes: Vec<_> = (0..(BYTES / 2) as u16).flat_map(u16::to_be_bytes).collect();
        let header = || Header {
            code: 0x84,
            bits: 16,
            length: BYTES as u32,
        };
        let mut t = Tables::empty();
        assert!(t.add(header(), &bytes[2..]).is_err());
        t.add(header(), &bytes).unwrap();
        for (mode, (first, last)) in [
            (0, 7890),
            (1, 7891),
            (7892, 11837),
            (11838, 19728),
            (11839, 19729),
            (19730, 23675),
        ]
        .into_iter()
        .enumerate()
        {
            let v = &t.modes[mode][0];
            assert_eq!((v[0], v[3945]), (first, last));
        }
        let mut view = Viewer::default();
        let t = Arc::new(t);
        view.received(View::Current, t.clone());
        assert!(view.before.is_none());
        view.received(View::Before, t.clone());
        view.received(View::After, t.clone());
        view.received(View::Current, t.clone());
        assert!(view.before.is_some() && view.after.is_some());
        view.received(View::Before, t);
        assert!(view.after.is_none() && view.current.is_none());
        assert_eq!(
            difference(&[vec![65535, 0]], &[vec![0, 65535]]),
            [vec![-65535, 65535]]
        );
    }

    #[test]
    fn uniformity_excludes_edges_and_isolated_dust_but_keeps_a_sensor_band() {
        let mut plane = vec![10000; 128 * 100];
        plane[0..128].fill(0);
        plane[45 * 128 + 50] = 0;
        plane[52 * 128..53 * 128].fill(10100);
        let v = residual(&plane, 128, 100).unwrap();
        assert_eq!(v.len(), 90);
        assert_eq!(v[40], 0);
        assert_eq!(v[47], 100);
        assert_eq!(local(&v, 47), 100);
        let mut a = Blank {
            path: "A".into(),
            version: preview::ScanVersion::read(&tempfile::tempfile().unwrap()).unwrap(),
            dpi: 4000,
            dimensions: (5958, 3946),
            film: Film::Negative,
            settings: hdri::Readout {
                exposure: [100, 200, 300, 400],
                samples: 1,
                lines: 1,
            },
            profile: vec![v],
        };
        let b = Blank {
            path: "B".into(),
            profile: vec![],
            ..a
        };
        assert!(a.matches(&b));
        a.settings.exposure[1] += 1;
        assert!(!a.matches(&b));
        a.settings = b.settings;
        a.settings.lines = 2;
        assert!(!a.matches(&b));
    }
}
