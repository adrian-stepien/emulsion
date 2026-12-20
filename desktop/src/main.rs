mod calibration;
mod canvas;
mod capture;
mod chrome;
mod connection;
mod crop;
mod events;
mod exposure_view;
mod filmstrip;
mod histogram;
mod ice;
mod icons;
mod multi_exposure;
mod output;
mod output_path;
mod preview;
mod project;
mod review;
mod roll;
mod roll_view;
mod save_preferences;
mod scanner;
mod scanner_error;
mod scanner_info;
mod space;
mod streaks;
mod studio;
mod viewport;

use capture::{
    TIFF_GAMMA_HELP, capture_channels, capture_choices, dual_exposure_control, film_choices,
    film_name, focus_controls, gamma_options, ice_name, independent_rgb_control,
    resolution_control, sampling_controls, two_line_control,
};
use chrome::{action_button, settings_menu};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use filmstrip::paint_frame_overlap;
use ice::Mode;
use icons::Icon;
use nkscan::{
    device::Device,
    dust::Quality,
    scan::{
        focus::Focused,
        framing::{SA21_FINE_LENGTH, StripWindow},
        hdri::{PreviewGain, TiffGamma},
        profile::Film,
    },
};
use output::{scan_number_from, scan_prefix};
use preview::{FocusMode, IceReview, MasterRequest, MasterResult, ScanFormat};
use project::NewRoll;
use save_preferences::SavePreferences;
use scanner::{
    Command, Event, FrameProblem, HdriSettings, Job, LiveSource, Output, ScanNaming, Settings,
    StripPosition, Worker,
};
use scanner_info::ScannerInfo;
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroUsize,
    ops::RangeInclusive,
    path::{Component, Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use viewport::{
    arrow_movement, fit, fit_native, fit_size, navigator_target, normalized, paint_image, position,
    visible_on_thumbnail,
};

const SURFACE: Color32 = Color32::from_rgb(25, 29, 35);
const CANVAS: Color32 = Color32::from_rgb(13, 16, 20);
const PREVIEW_NAVIGATOR: &str = "preview-navigator";
const BORDER: Color32 = Color32::from_rgb(54, 63, 73);
const MUTED: Color32 = Color32::from_rgb(162, 173, 185);
const TEXT: Color32 = Color32::from_rgb(235, 241, 246);
const ACCENT: Color32 = Color32::from_rgb(101, 217, 197);
const WARNING: Color32 = Color32::from_rgb(248, 176, 153);
const VIEWPORT_RED: Color32 = Color32::from_rgb(255, 77, 84);

fn main() -> eframe::Result<()> {
    let files = std::env::args_os().skip(1).map(PathBuf::from).collect();
    // Empty skips eframe's Dock icon override. None would install the egui icon.
    #[cfg(target_os = "macos")]
    let icon = egui::IconData::default();
    #[cfg(not(target_os = "macos"))]
    let icon = studio::icon();
    eframe::run_native(
        "Emulsion",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(icon)
                .with_inner_size([1160.0, 800.0])
                .with_min_inner_size([850.0, 620.0]),
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        },
        Box::new(move |context| {
            let mut desktop = Desktop::new(&context.egui_ctx, files);
            let path = save_preferences::path();
            desktop.studio.init(&context.egui_ctx, path.as_deref());
            desktop.load_save_preferences(path);
            Ok(Box::new(desktop))
        }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    View,
    Crop,
    Focus,
}

struct FilmFrame {
    streaks: Option<std::sync::Arc<streaks::Report>>,
    image: Option<Images>,
    image_bounds: Option<Rect>,
    preview_stale: bool,
    thumbnail: Option<TextureHandle>,
    strip_reference: Option<egui::ColorImage>,
    preview_gain: Option<PreviewGain>,
    capture: Option<FrameCapture>,
    bounds: Option<Rect>,
    feed_start: Option<i32>,
    offset: Option<FrameOffset>,
    settings: Settings,
    crop: [[f32; 2]; 2],
    focus: Option<[f32; 2]>,
    lens: Option<(Focused, Option<u16>, FocusMode)>,
    detail: Option<CheckedFocus>,
    queued: bool,
    master: Option<PathBuf>,
    saved: Option<PathBuf>,
    problem: Option<FrameProblem>,
    previous_save: Option<SavedFramePosition>,
}

struct FrameOffset {
    positions: Vec<StripPosition>,
    normal_steps: i32,
    applied: i32,
    requested: i32,
    feedback: Option<(i32, f64)>,
}

struct FrameCapture {
    image: TextureHandle,
    bounds: Option<Rect>,
    dpi: u32,
}

#[derive(Clone)]
struct LiveCapture {
    source: LiveSource,
    image: TextureHandle,
    ir: Option<TextureHandle>,
    positive: Option<TextureHandle>,
    columns: usize,
    total: usize,
    dpi: u32,
}

impl LiveCapture {
    fn paint_front(&self, painter: &egui::Painter, rect: Rect) {
        if self.columns > 0 && self.columns < self.total {
            let x = egui::lerp(
                rect.left()..=rect.right(),
                self.columns as f32 / self.total as f32,
            );
            painter.line_segment(
                [pos2(x, rect.top()), pos2(x, rect.bottom())],
                Stroke::new(1.5, VIEWPORT_RED),
            );
        }
    }

    fn update(
        current: &mut Option<Self>,
        ctx: &egui::Context,
        source: LiveSource,
        patch: preview::LivePatch,
        dpi: u32,
    ) {
        let preview::LivePatch {
            planes,
            left,
            width,
            decoded,
            total,
        } = patch;
        let shape = [width, planes.rgb.resolution()[1]];
        let texture = |name| {
            ctx.load_texture(
                name,
                egui::ColorImage::filled(shape, Color32::TRANSPARENT),
                TextureOptions::LINEAR,
            )
        };
        if left == 0 {
            // Sweep the long exposure over the completed base. Reuse only
            // this frame's RGB texture, never a preview, IR or another frame.
            let base = current.take().filter(|previous| {
                matches!((previous.source, source),
                    (LiveSource::Base(a) | LiveSource::Scan(a), LiveSource::Long(b, _)) if a == b)
                    && previous.columns == previous.total
                    && previous.total == total
                    && previous.dpi == dpi
                    && previous.image.resolution() == shape
            });
            *current = Some(Self {
                source,
                dpi,
                columns: 0,
                total,
                image: base.map_or_else(|| texture("Live RGB"), |base| base.image),
                ir: planes.ir.as_ref().map(|_| texture("Live infrared")),
                positive: planes.positive.as_ref().map(|_| texture("Live positive")),
            });
        }
        let Some(live) = current.as_mut().filter(|live| live.source == source) else {
            return;
        };
        live.columns = decoded;
        live.image
            .set_partial([left, 0], planes.rgb, TextureOptions::LINEAR);
        if let (Some(texture), Some(ir)) = (&mut live.ir, planes.ir) {
            texture.set_partial([left, 0], ir, TextureOptions::LINEAR);
        }
        if let (Some(texture), Some(positive)) = (&mut live.positive, planes.positive) {
            texture.set_partial([left, 0], positive, TextureOptions::LINEAR);
        }
    }
}

struct SavedFramePosition {
    offset: i32,
    master: Option<PathBuf>,
    output: PathBuf,
}

impl FrameOffset {
    fn requested_index(&self) -> Result<usize, usize> {
        self.positions
            .binary_search_by_key(&self.requested, |position| position.window.offset)
    }

    fn requested_window(&self) -> Option<StripWindow> {
        Some(self.positions[self.requested_index().ok()?].window)
    }

    fn after_steps(&self, steps: i32, fine: bool, limits: &RangeInclusive<i32>) -> i32 {
        let Ok(mut index) = self.requested_index() else {
            return self.requested;
        };
        let mut target = self.requested;
        let direction = steps.signum();
        let mut remaining = steps.unsigned_abs();
        while remaining > 0 {
            let Some(next) = index.checked_add_signed(direction as isize) else {
                break;
            };
            let Some(position) = self.positions.get(next) else {
                break;
            };
            index = next;
            let window = position.window;
            if !fine && window.offset != window.anchor {
                continue;
            }
            if fine && window.offset != target + direction {
                break;
            }
            if !limits.contains(&window.offset)
                || window.anchor < *limits.start()
                || window.offset + window.inset > *limits.end()
            {
                break;
            }
            target = window.offset;
            remaining -= 1;
        }
        target
    }

    fn preview_bounds(&self, bounds: Rect) -> Rect {
        if self.requested == self.applied {
            return bounds;
        }
        self.requested_index()
            .ok()
            .and_then(|index| self.positions[index].bounds)
            .unwrap_or(bounds)
    }
}

fn frame_offset_limits(frames: &[FilmFrame], index: usize) -> RangeInclusive<i32> {
    let Some(start) = frames.get(index).and_then(|frame| frame.feed_start) else {
        return i32::MIN..=i32::MAX;
    };
    let relative_position = |index: usize, use_anchor: bool| {
        let frame = frames.get(index)?;
        let relative = frame.offset.as_ref().and_then(|offset| {
            let window = offset.requested_window()?;
            Some(if use_anchor {
                window.anchor
            } else {
                window.offset + window.inset
            })
        });
        Some(frame.feed_start? - start + relative.unwrap_or(0))
    };
    let first = index
        .checked_sub(1)
        .and_then(|previous| relative_position(previous, false))
        .map_or(i32::MIN, |offset| offset + 1);
    let last = relative_position(index + 1, true).map_or(i32::MAX, |offset| offset - 1);
    first..=last
}

struct CheckedFocus {
    texture: TextureHandle,
    dpi: u32,
    target: Option<[f32; 2]>,
    mode: FocusMode,
    point: [f32; 2],
}

impl FilmFrame {
    fn awaiting_tiff(&self) -> bool {
        self.master.is_some() && self.saved.is_none()
    }

    fn keep_final_capture(&mut self, live: &mut Option<LiveCapture>, index: usize) {
        let Some(capture) = live.take_if(|c| c.source.index() == Some(index)) else {
            return;
        };
        // Neither individual exposure represents a saved dual exposure scan.
        self.capture = matches!(capture.source, LiveSource::Scan(_) | LiveSource::Merged(_))
            .then_some(FrameCapture {
                image: capture.image,
                bounds: self.bounds,
                dpi: capture.dpi,
            });
    }

    fn set_focus_point(&mut self, point: Option<[f32; 2]>) {
        if self.focus != point {
            self.focus = point;
            self.detail = None;
            self.lens = None;
        }
    }

    fn adjusted_bounds(&self) -> Option<Rect> {
        let offset = self.offset.as_ref()?;
        if offset.requested != offset.applied
            || self.preview_stale && self.master.is_none() && self.saved.is_none()
        {
            self.bounds.map(|bounds| offset.preview_bounds(bounds))
        } else {
            None
        }
    }

    fn saved_output(&self) -> Option<&Path> {
        self.saved.as_deref().or_else(|| {
            self.previous_save
                .as_ref()
                .map(|saved| saved.output.as_path())
        })
    }

    fn move_saved_frame(&mut self, from: i32, to: i32) -> bool {
        if let Some(output) = self.saved.take() {
            self.previous_save = Some(SavedFramePosition {
                offset: from,
                master: self.master.take(),
                output,
            });
        }
        if self
            .previous_save
            .as_ref()
            .is_some_and(|previous| previous.offset == to)
        {
            let previous = self.previous_save.take().expect("saved position checked");
            self.master = previous.master;
            self.saved = Some(previous.output);
            true
        } else {
            false
        }
    }

    fn preview_at_bounds(
        &self,
        infrared: bool,
        positive: bool,
        before_ice: bool,
    ) -> Option<(&TextureHandle, Rect)> {
        self.image
            .as_ref()
            .map(|image| image.displayed(infrared, positive, before_ice))
            .zip(self.image_bounds)
    }

    fn capture_at_bounds(&self) -> Option<(&TextureHandle, Rect)> {
        let capture = self.capture.as_ref()?;
        Some((&capture.image, capture.bounds?))
    }

    fn job(&self, index: usize) -> Job {
        Job {
            index,
            settings: self.settings.clone(),
            crop: self.crop,
            focus: self.focus,
        }
    }

    fn queued_settings(&self, settings: &Settings) -> Settings {
        Settings {
            focus_mode: self.settings.focus_mode,
            ..settings.clone()
        }
    }
}

struct Images {
    changes: Option<std::sync::Arc<ice::Changes>>,
    histogram: Option<std::sync::Arc<histogram::Histogram>>,
    comparison: Option<std::sync::Arc<exposure_view::Views>>,
    rgb: TextureHandle,
    ir: Option<TextureHandle>,
    positive: Option<TextureHandle>,
    before_ice: Option<TextureHandle>,
    positive_before_ice: Option<TextureHandle>,
    preview_ice: Option<Mode>,
    dpi: Option<u32>,
}

#[derive(Clone)]
struct RgbTextures {
    changes: Option<std::sync::Arc<ice::Changes>>,
    image: TextureHandle,
    positive: Option<TextureHandle>,
}

impl RgbTextures {
    fn new(ctx: &egui::Context, name: &str, rgb: preview::Rgb) -> Self {
        Self {
            changes: rgb.changes,
            image: ctx.load_texture(name, rgb.image, TextureOptions::LINEAR),
            positive: rgb.positive.map(|image| {
                ctx.load_texture(format!("{name} positive"), image, TextureOptions::LINEAR)
            }),
        }
    }
}

impl Images {
    fn new(ctx: &egui::Context, name: &str, planes: preview::Planes, dpi: Option<u32>) -> Self {
        let rgb = RgbTextures::new(
            ctx,
            name,
            preview::Rgb {
                changes: None,
                image: planes.rgb,
                positive: planes.positive,
            },
        );
        let ir = planes
            .ir
            .map(|image| ctx.load_texture(format!("{name} IR"), image, TextureOptions::LINEAR));
        Self {
            changes: None,
            histogram: planes.histogram,
            comparison: None,
            rgb: rgb.image,
            ir,
            positive: rgb.positive,
            before_ice: None,
            positive_before_ice: None,
            preview_ice: None,
            dpi,
        }
    }

    fn displayed(&self, infrared: bool, positive: bool, before_ice: bool) -> &TextureHandle {
        if infrared {
            self.ir.as_ref().unwrap_or(&self.rgb)
        } else if before_ice
            && positive
            && let Some(original) = &self.positive_before_ice
        {
            original
        } else if before_ice && let Some(original) = &self.before_ice {
            original
        } else if positive {
            self.positive.as_ref().unwrap_or(&self.rgb)
        } else {
            &self.rgb
        }
    }

    fn replace_with_ice(&mut self, corrected: RgbTextures, quality: Mode) {
        self.clear_ice();
        self.changes = corrected.changes;
        self.before_ice = Some(std::mem::replace(&mut self.rgb, corrected.image));
        self.positive_before_ice = std::mem::replace(&mut self.positive, corrected.positive);
        self.preview_ice = Some(quality);
    }

    fn clear_ice(&mut self) {
        if let Some(original) = self.before_ice.take() {
            self.rgb = original;
            self.positive = self.positive_before_ice.take();
            self.changes = None;
            self.preview_ice = None;
        }
    }
}

struct OpenedImage {
    streaks: Option<std::sync::Arc<streaks::Report>>,
    images: Images,
    geometry: ReviewGeometry,
    can_export_tiff: bool,
    format: ScanFormat,
    bits: u8,
    saved_tiff: Option<preview::SavedTiffSettings>,
    nkscan_ice: Option<Mode>,
    scan_version: Option<preview::ScanVersion>,
}

struct ReviewGeometry {
    path: PathBuf,
    size: [usize; 2],
    tiff_crop: Option<[u32; 4]>,
}

impl ReviewGeometry {
    fn paired_center_delta(&self, next: &Self) -> Option<Vec2> {
        let (master, tiff, direction) = match (self.tiff_crop, next.tiff_crop) {
            (Some(_), None) => (self, next, 1.0),
            (None, Some(_)) => (next, self, -1.0),
            _ => return None,
        };
        let [left, top, right, bottom] = master.tiff_crop?;
        let crop_size = [(right - left) as usize, (bottom - top) as usize];
        if !roll::paired(&master.path, &tiff.path) || tiff.size != crop_size {
            return None;
        }
        let [width, height] = master.size;
        let center_delta = vec2(
            (left as f32 + right as f32 - width as f32) * 0.5,
            (top as f32 + bottom as f32 - height as f32) * 0.5,
        );
        Some(direction * center_delta)
    }
}

struct ScanReview {
    paths: Vec<PathBuf>,
    index: usize,
    scanner_view: ScannerView,
    opened: Option<OpenedImage>,
    previous_geometry: Option<ReviewGeometry>,
    comparison_pan: Option<Vec2>,
    before_ice: bool,
    ice_update_stopped: bool,
    ice_views: HashMap<PathBuf, SavedIceView>,
    last_ice: Option<IceReview>,
    nkscan_paths: Vec<PathBuf>,
    batch_ice: Mode,
    hdri_paths: Vec<PathBuf>,
    tiff_inputs: HashMap<PathBuf, preview::raw_tiff::Input>,
    unreadable_hdri: HashSet<PathBuf>,
    hdri_settings: HashMap<PathBuf, HdriSettings>,
    export_gamma: TiffGamma,
}

struct ScannerView {
    zoom: f32,
    pan: Vec2,
    actual_pixels: bool,
    show_ir: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct SavedCaptureIce {
    quality: Mode,
    version: preview::ScanVersion,
    additional_gain: Option<PreviewGain>,
}

struct SavedIceView {
    version: preview::ScanVersion,
    mode: IceReview,
    before_ice: bool,
    ice_update_stopped: bool,
}

impl ScanReview {
    fn path(&self) -> &Path {
        &self.paths[self.index]
    }

    fn title(&self) -> String {
        let path = self.path();
        let name = path.file_name().unwrap_or(path.as_os_str());
        let matches_another = self.paths.iter().any(|other| {
            other != path
                && other
                    .file_name()
                    .is_some_and(|other| other.eq_ignore_ascii_case(name))
        });
        if matches_another
            && let Some(roll) = path.parent().map(roll::root).and_then(Path::file_name)
        {
            format!("{} · {}", name.to_string_lossy(), roll.to_string_lossy())
        } else {
            name.to_string_lossy().into_owned()
        }
    }

    fn current_is_hdri(&self) -> bool {
        self.opened
            .as_ref()
            .is_some_and(|opened| opened.format.imported())
    }

    fn current_hdri_settings(&self) -> Option<HdriSettings> {
        self.hdri_settings.get(self.path()).copied()
    }

    fn silverfast_hybrid(&self) -> bool {
        self.opened.as_ref().is_some_and(|opened| {
            opened.format == ScanFormat::SilverFastDng
                && opened.images.dpi == Some(4000)
                && opened.images.ir.is_some()
        })
    }

    fn ice_preview(&self) -> Option<IceReview> {
        let opened = self.opened.as_ref()?;
        if opened.format.imported() {
            let settings = self.current_hdri_settings()?;
            let mode = settings.ice()?;
            if mode == Mode::Hybrid && !self.silverfast_hybrid() {
                return None;
            }
            let dpi = if opened.format == ScanFormat::RgbiTiff {
                Some(self.tiff_inputs.get(self.path())?.dpi?)
            } else {
                None
            };
            Some(IceReview::Imported(settings.film, mode, dpi))
        } else {
            opened.nkscan_ice.map(IceReview::Nkscan)
        }
    }

    fn pending_ice_update(&self) -> Option<(IceReview, preview::ScanVersion)> {
        if self.before_ice || self.ice_update_stopped {
            return None;
        }
        let mode = self.ice_preview()?;
        let version = self.opened.as_ref()?.scan_version?;
        (self.last_ice != Some(mode)).then_some((mode, version))
    }

    fn remember_ice_view(&mut self) {
        if let (Some(mode), Some(opened)) = (self.ice_preview(), &self.opened)
            && let Some(version) = opened.scan_version
        {
            self.ice_views.insert(
                opened.geometry.path.clone(),
                SavedIceView {
                    version,
                    mode,
                    before_ice: self.before_ice,
                    ice_update_stopped: self.ice_update_stopped,
                },
            );
        }
    }

    fn restore_ice_view(&mut self, cache: &mut ice::Cache) {
        self.last_ice = None;
        let requested = self.ice_preview();
        let Some(opened) = self.opened.as_mut() else {
            return;
        };
        let path = &opened.geometry.path;
        let Some(view) = self.ice_views.get(path) else {
            return;
        };
        if opened.scan_version != Some(view.version)
            || match view.mode {
                IceReview::Nkscan(_) => opened.nkscan_ice.is_none(),
                IceReview::Imported(..) => requested != Some(view.mode),
            }
        {
            self.ice_views.remove(path);
            return;
        }
        if let IceReview::Nkscan(quality) = view.mode {
            opened.nkscan_ice = Some(quality);
        }
        if let Some(corrected) = cache.get(path, view.version, view.mode, None) {
            opened
                .images
                .replace_with_ice(corrected, view.mode.quality());
            self.last_ice = Some(view.mode);
        }
        self.before_ice =
            view.before_ice || view.ice_update_stopped && opened.images.preview_ice.is_none();
        self.ice_update_stopped = view.ice_update_stopped;
    }

    fn dng_paths(&self) -> impl Iterator<Item = &PathBuf> + Clone {
        self.paths.iter().filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("dng"))
        })
    }
}

#[derive(Clone, Copy)]
enum StripAction {
    FindFrames,
    Disconnect,
    Calibrate,
    ChangeFilm(Film),
    Eject(&'static str),
}

struct ScanBatch {
    started: Instant,
    total: usize,
    saved: usize,
    current_file: Option<PathBuf>,
}

impl ScanBatch {
    fn new(total: usize) -> Self {
        Self {
            started: Instant::now(),
            total,
            saved: 0,
            current_file: None,
        }
    }

    fn elapsed(&self) -> String {
        let secs = self.started.elapsed().as_secs();
        if secs < 60 {
            format!("{secs}s")
        } else {
            format!("{}m {:02}s", secs / 60, secs % 60)
        }
    }
}

struct Desktop {
    studio: studio::Studio,
    histogram: histogram::Controls,
    calibration: calibration::Viewer,
    exposure_view: exposure_view::Controls,
    session_streaks: streaks::History,
    review_streaks: streaks::History,
    streak_target: Option<f32>,
    worker: Worker,
    devices: Vec<Device>,
    device_index: usize,
    next_discovery: Option<Instant>,
    connected: Option<ScannerInfo>,
    watch_adapter: bool,
    waiting_for_adapter: bool,
    manual_mount: bool,
    mount_loaded: Option<bool>,
    frame_size: Option<nkscan::protocol::caps::film::FilmFormat>,
    optical_dpi: u16,
    resolutions: Vec<u16>,
    focus_range: Option<[u16; 2]>,
    can_calibrate: bool,
    can_multisample: bool,
    can_multi_expose: bool,
    can_scan_two_lines: bool,
    eject_media: Option<&'static str>,
    film: Film,
    // Keep the slide preference while another film type or adapter is in use.
    slide_multi_exposure: bool,
    roll_settings: Settings,
    edit_frame: bool,
    frames: Vec<FilmFrame>,
    confirm_strip_action: Option<StripAction>,
    new_roll: Option<NewRoll>,
    layout: roll::Layout,
    roll_view: roll_view::RollView,
    project: Option<project::Active>,
    strip_image: Option<TextureHandle>,
    active: usize,
    review: Option<ScanReview>,
    master_reader: preview::MasterReader,
    viewed_master: Option<PathBuf>,
    master_bounds: Option<Rect>,
    master_images: Option<Images>,
    master_ice: Option<SavedCaptureIce>,
    master_ice_pending: bool,
    prefer_after_ice: bool,
    master_ice_error: Option<String>,
    ice_cache: ice::Cache,
    master_tiff: Option<preview::SavedTiffSettings>,
    pending_tiff: Option<ice::Update>,
    master_error: Option<String>,
    live_capture: Option<LiveCapture>,
    scan_frame: Option<usize>,
    batch: Option<ScanBatch>,
    tiff_destination: Option<PathBuf>,
    checking_focus: Option<usize>,
    pending_focus: Option<Job>,
    adjusting: Option<usize>,
    follow_scan: bool,
    folder: Option<PathBuf>,
    prefix: String,
    number_from: String,
    next_output: output_path::NextOutput,
    output: Output,
    gamma: TiffGamma,
    save_preferences_path: Option<PathBuf>,
    lock_exposure: bool,
    show_save_details: bool,
    status: String,
    error: bool,
    busy: bool,
    finding_frames: bool,
    calibrating: bool,
    stopping: bool,
    closing: bool,
    progress: Option<f32>,
    scanner_activity: Option<&'static str>,
    finishing_file: bool,
    tool: Tool,
    crop_drag: Option<crop::Drag>,
    zoom: f32,
    actual_pixels: bool,
    pan: Vec2,
    navigator_grab: Option<Vec2>,
    show_ir: bool,
    show_before_ice: bool,
    positive_preview: bool,
    focus_window: bool,
}

impl Desktop {
    fn new(ctx: &egui::Context, files: Vec<PathBuf>) -> Self {
        let mut style = (*ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = SURFACE;
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.extreme_bg_color = CANVAS;
        style.visuals.selection.bg_fill = Color32::from_rgb(40, 88, 82);
        style.visuals.selection.stroke.color = ACCENT;
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(11.0, 6.0);
        ctx.set_global_style(style);
        let mut desktop = Self {
            studio: Default::default(),
            histogram: Default::default(),
            calibration: Default::default(),
            exposure_view: Default::default(),
            session_streaks: Default::default(),
            review_streaks: Default::default(),
            streak_target: None,
            worker: Worker::start(ctx.clone()),
            devices: Vec::new(),
            device_index: 0,
            next_discovery: Some(Instant::now()),
            connected: None,
            watch_adapter: false,
            waiting_for_adapter: false,
            manual_mount: false,
            mount_loaded: None,
            frame_size: None,
            optical_dpi: 4000,
            resolutions: vec![4000, 2000, 1000, 666, 500, 400, 333, 285, 250, 222, 200],
            focus_range: None,
            can_calibrate: false,
            can_multisample: true,
            can_multi_expose: false,
            can_scan_two_lines: false,
            eject_media: None,
            film: Film::Negative,
            slide_multi_exposure: false,
            roll_settings: Settings::default(),
            edit_frame: false,
            frames: Vec::new(),
            confirm_strip_action: None,
            new_roll: None,
            layout: Default::default(),
            roll_view: Default::default(),
            project: None,
            strip_image: None,
            active: 0,
            review: None,
            master_reader: preview::MasterReader::start(ctx.clone()),
            viewed_master: None,
            master_bounds: None,
            master_images: None,
            master_ice: None,
            master_ice_pending: false,
            prefer_after_ice: false,
            master_ice_error: None,
            ice_cache: ice::Cache::default(),
            master_tiff: None,
            pending_tiff: None,
            master_error: None,
            live_capture: None,
            scan_frame: None,
            batch: None,
            tiff_destination: None,
            checking_focus: None,
            pending_focus: None,
            adjusting: None,
            follow_scan: true,
            folder: None,
            prefix: "Frame".into(),
            number_from: String::new(),
            next_output: output_path::NextOutput::start(ctx.clone()),
            output: Output::MasterAndTiff,
            gamma: TiffGamma::default(),
            save_preferences_path: None,
            lock_exposure: false,
            show_save_details: false,
            status: "Looking for scanners…".into(),
            error: false,
            busy: false,
            finding_frames: false,
            calibrating: false,
            stopping: false,
            closing: false,
            progress: None,
            scanner_activity: None,
            finishing_file: false,
            tool: Tool::View,
            crop_drag: None,
            zoom: 1.0,
            actual_pixels: false,
            pan: Vec2::ZERO,
            navigator_grab: None,
            show_ir: false,
            show_before_ice: false,
            positive_preview: false,
            focus_window: false,
        };
        if !files.is_empty() {
            desktop.review_scans(files);
        }
        desktop
    }
}

#[cfg(test)]
mod tests;
