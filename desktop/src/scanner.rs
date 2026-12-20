use crate::ice::{self, Mode};
use crate::preview::{self, FocusMode, raw_tiff};
use crate::scanner_error;
use crate::scanner_info::ScannerInfo;
use crate::{calibration, multi_exposure, roll, streaks};
use anyhow::{Context, Result, bail, ensure};
use eframe::egui::{ColorImage, Context as UiContext};
#[cfg(test)]
use nkscan::dust::Quality;
use nkscan::transport::usb::UsbInfo;
use nkscan::{
    device::{self, Device},
    error::Error,
    protocol::{
        caps::{Capabilities, film::FilmFormat, set_window::ScanMode},
        data::{Op, Rect},
        decode::{Image, Samples},
        model::Model,
        sense::{Activity, Intervention},
        window::Channel,
    },
    scan::{
        autoexpose::Exposures,
        focus::Focused,
        frame::{self, Options, Phase, PreviewOptions, Processing},
        framing::{self, Discovery, SA21_FINE_LENGTH, SA21_FRAME_LENGTH, StripWindow},
        hdri,
        ls5000::{FramePreview, NegativeInversion, preview_dpi, supports_metered_preview},
        meter::Metering,
        pass::{PartialPass, Progress},
        profile::Film,
        window::Recipe,
    },
    session::Session,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    fs::{self, File},
    io::{ErrorKind, Read, Seek},
    num::NonZeroUsize,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub dpi: u16,
    pub use_scan_dpi_for_preview: bool,
    pub samples: u8,
    pub multi_exposure: bool,
    #[serde(default)]
    pub adaptive_exposure: bool,
    #[serde(default)]
    pub independent_rgb: bool,
    pub two_line: bool,
    #[serde(default)]
    pub rgb_only: bool,
    #[serde(with = "crate::studio::quality")]
    pub ice: Option<Mode>,
    pub reuse_exposure: bool,
    pub focus_mode: FocusMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dpi: 4000,
            use_scan_dpi_for_preview: false,
            samples: 1,
            multi_exposure: false,
            adaptive_exposure: false,
            independent_rgb: false,
            two_line: true,
            rgb_only: false,
            ice: Some(Mode::Normal),
            reuse_exposure: false,
            focus_mode: FocusMode::Auto,
        }
    }
}

pub fn supports_multi_exposure(film: Film, dpi: u16, samples: u8) -> bool {
    !film.is_negative() && dpi == 4000 && samples == 1
}

pub fn supports_two_line(dpi: u16, samples: u8) -> bool {
    dpi == 4000 && samples == 1
}

impl Settings {
    pub fn supports_multi_exposure(&self, film: Film) -> bool {
        supports_multi_exposure(film, self.dpi, self.samples)
    }

    pub fn exposure_label(&self) -> Option<&'static str> {
        self.multi_exposure.then_some(if self.adaptive_exposure {
            "Adaptive"
        } else {
            "+2 EV"
        })
    }

    pub fn check_ice_resolution(&mut self) {
        self.ice = self.ice.map(|mode| mode.at_resolution(self.dpi));
    }

    pub fn captures_infrared(&self, film: Film, output: Output) -> bool {
        if output == Output::TiffOnly {
            output.tiff_ice(film, self.ice).is_some()
        } else {
            !self.rgb_only
        }
    }

    pub fn inherit_changes(&mut self, previous: &Self, current: &Self) {
        inherit_value(&mut self.dpi, previous.dpi, current.dpi);
        // Treat these as one choice. A frame set to 4× should keep its
        // override when the rest of the roll switches to two exposures.
        if (self.samples, self.multi_exposure, self.adaptive_exposure)
            == (
                previous.samples,
                previous.multi_exposure,
                previous.adaptive_exposure,
            )
        {
            self.adaptive_exposure = current.adaptive_exposure;
            self.samples = current.samples;
            self.multi_exposure = current.multi_exposure && self.dpi == 4000;
        }
        self.multi_exposure &= self.dpi == 4000;
        inherit_value(
            &mut self.independent_rgb,
            previous.independent_rgb,
            current.independent_rgb,
        );
        inherit_value(&mut self.two_line, previous.two_line, current.two_line);
        // A frame with its own ICE setting also owns its infrared choice.
        if (self.ice, self.rgb_only) == (previous.ice, previous.rgb_only) {
            self.ice = current.ice;
            self.rgb_only = current.rgb_only;
        }
        self.check_ice_resolution();
        inherit_value(
            &mut self.focus_mode,
            previous.focus_mode,
            current.focus_mode,
        );
        inherit_value(
            &mut self.use_scan_dpi_for_preview,
            previous.use_scan_dpi_for_preview,
            current.use_scan_dpi_for_preview,
        );
        inherit_value(
            &mut self.reuse_exposure,
            previous.reuse_exposure,
            current.reuse_exposure,
        );
    }
}

fn inherit_value<T: Copy + PartialEq>(value: &mut T, previous: T, current: T) {
    if *value == previous {
        *value = current;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    #[default]
    MasterAndTiff,
    MasterOnly,
    TiffOnly,
}

impl Output {
    pub fn label(self) -> &'static str {
        match self {
            Self::MasterAndTiff => "DNG + TIFF",
            Self::MasterOnly => "DNG only",
            Self::TiffOnly => "TIFF only",
        }
    }

    pub fn tiff_ice(self, film: Film, ice: Option<Mode>) -> Option<Mode> {
        ice.filter(|_| self != Self::MasterOnly && film.ls5000_ice_warning().is_none())
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub index: usize,
    pub settings: Settings,
    pub crop: [[f32; 2]; 2],
    pub focus: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdriSettings {
    pub film: Film,
    pub ice: Option<Mode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanNaming {
    pub layout: roll::Layout,
    pub basename: PathBuf,
    pub number_from: Option<NonZeroUsize>,
}

impl HdriSettings {
    pub fn output_name(self, path: &Path) -> Result<std::ffi::OsString> {
        if raw_tiff::is_tiff(path) {
            TiffIce::Override(self.ice()).filename(path)
        } else {
            TiffIce::Saved.filename(path)
        }
    }

    pub fn ice(self) -> Option<Mode> {
        self.ice
            .filter(|_| self.film.ls5000_ice_warning().is_none())
    }
}

pub enum Command {
    Probe,
    CheckAdapter,
    PollFilm,
    Autofocus(Job),
    CheckFrame(Film),
    Connect(Device),
    Disconnect,
    ReadShading,
    LoadBlank(usize, PathBuf),
    Calibrate,
    Discover {
        film: Film,
        format: Option<FilmFormat>,
        on_insert: bool,
    },
    ClearRollExposure,
    StartNewRoll,
    SetStripOffset {
        index: usize,
        offset: i32,
    },
    Preview {
        job: Job,
        output: Output,
        infrared: bool,
    },
    CheckFocus(Job),
    Scan {
        layout: roll::Layout,
        jobs: Vec<Job>,
        folder: PathBuf,
        prefix: String,
        number_from: Option<NonZeroUsize>,
        lock_exposure: bool,
        output: Output,
        gamma: hdri::TiffGamma,
    },
    Eject,
    OpenScan {
        path: PathBuf,
        selection: Vec<PathBuf>,
    },
    UpdateTiff(ice::Update),
    ReviewIce(PathBuf, preview::IceReview, preview::ScanVersion),
    ExportTiff(PathBuf),
    ExportTiffCopy {
        source: PathBuf,
        version: preview::ScanVersion,
        folder: PathBuf,
        ice: TiffIce,
    },
    ExportMissingTiffs(Vec<PathBuf>),
    ExportBatchIce {
        sources: Vec<PathBuf>,
        folder: PathBuf,
        mode: Mode,
    },
    ResumeTiffs(Vec<(usize, PathBuf)>),
    ExportHdri {
        tiff_inputs: HashMap<PathBuf, raw_tiff::Input>,
        sources: Vec<(PathBuf, HdriSettings)>,
        selection: Vec<PathBuf>,
        folder: PathBuf,
        gamma: hdri::TiffGamma,
    },
    Shutdown,
}

pub enum Event {
    AutoEjectOff(bool),
    Devices(Vec<Device>),
    AdapterChecked(Option<bool>),
    NoAdapter,
    Connected {
        mount: bool,
        watch_adapter: bool,
        info: Box<ScannerInfo>,
        resolutions: Vec<u16>,
        focus_range: Option<[u16; 2]>,
        can_calibrate: bool,
        can_multisample: bool,
        can_multi_expose: bool,
        can_scan_two_lines: bool,
        eject_media: Option<&'static str>,
    },
    Disconnected,
    Shading(calibration::View, Arc<calibration::Tables>),
    Blank(usize, calibration::Blank),
    Filmstrip {
        image: Option<ColorImage>,
        frames: Vec<FrameInfo>,
    },
    StripCleared,
    FrameShifted {
        index: usize,
        requested: i32,
        offset: i32,
        changed: bool,
        thumbnail: Option<ColorImage>,
        bounds: Option<eframe::egui::Rect>,
    },
    Preview(usize, preview::Frame, Focused, Option<u16>),
    FocusChecked {
        index: usize,
        detail: FocusDetail,
    },
    Opened(PathBuf, preview::OpenedScan),
    UpdatedTiff(ice::Update, ice::Target),
    ReviewedIce(PathBuf, preview::Rgb, preview::IceReview),
    ArchiveSelection(Vec<PathBuf>),
    HdriSelection(Vec<PathBuf>, HashMap<PathBuf, raw_tiff::Input>),
    ExportedTiff(PathBuf),
    PlannedReadout(usize, u8),
    ScanStarted(usize),
    ScanReadout(usize, u8),
    ScanRows(usize, Arc<streaks::Report>),
    CaptureFocus(usize, Focused, Option<u16>, FocusMode),
    Capturing {
        source: LiveSource,
        patch: preview::LivePatch,
        dpi: u32,
    },
    Archived(usize, PathBuf),
    TiffDestination(PathBuf),
    Saved(usize, PathBuf),
    FrameProblem(usize, FrameProblem),
    Activity(Option<&'static str>),
    Progress(String, f32),
    FinishingFile(String),
    Done(String),
    Failed(String),
}

pub enum FrameProblem {
    BaseOnly(String),
    Failed(String),
    Stopped,
}

pub struct FocusDetail {
    pub image: ColorImage,
    pub target: Option<[f32; 2]>,
    pub mode: FocusMode,
    pub point: [f32; 2],
    pub dpi: u32,
    pub focused: Focused,
    pub position: Option<u16>,
}

pub struct FrameInfo {
    pub thumbnail: Option<ColorImage>,
    pub bounds: Option<eframe::egui::Rect>,
    pub feed_start: Option<i32>,
    pub offsets: Option<Vec<StripPosition>>,
    pub offset_step: i32,
    pub isolated: bool,
}

pub struct StripPosition {
    pub window: StripWindow,
    pub bounds: Option<eframe::egui::Rect>,
}

pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(context: UiContext) -> Self {
        let (commands, pending) = mpsc::channel();
        let (send, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let thread = std::thread::spawn(move || {
            let reporter = Reporter {
                send,
                context,
                cancel: worker_cancel,
            };
            let mut connection = None;
            for command in pending {
                if matches!(&command, Command::Shutdown) {
                    break;
                }
                // Background discovery must never finish an unrelated review job.
                if matches!(command, Command::Probe) {
                    if connection.is_none() {
                        reporter.emit(Event::Devices(pollster::block_on(device::list())));
                    }
                    continue;
                }
                let checking = matches!(command, Command::CheckAdapter | Command::PollFilm);
                match pollster::block_on(handle(&mut connection, command, &reporter)) {
                    Ok(_) if checking => {}
                    Ok(message) => reporter.emit(Event::Done(message)),
                    Err(error)
                        if matches!(
                            error.downcast_ref::<Error>(),
                            Some(Error::Media(Intervention::AdapterEjected))
                        ) =>
                    {
                        if let Some(old) = connection.take() {
                            let _ = pollster::block_on(old.session.close());
                        }
                        reporter.emit(Event::NoAdapter);
                        if !checking {
                            reporter.emit(Event::Done("Insert a scanner adapter.".into()));
                        }
                    }
                    // An idle check never completes or fails a foreground job.
                    // A manual check still reports the full error.
                    Err(_) if checking => reporter.emit(Event::AdapterChecked(None)),
                    Err(error)
                        if matches!(error.downcast_ref::<Error>(), Some(Error::Cancelled)) =>
                    {
                        reporter.emit(Event::Done("Stopped".into()));
                    }
                    Err(error) => reporter.emit(Event::Failed(scanner_error::message(&error))),
                }
            }
            if let Some(connection) = connection {
                let _ = pollster::block_on(connection.session.close());
            }
        });
        Self {
            commands,
            events,
            cancel,
            thread: Some(thread),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
struct Reporter {
    send: Sender<Event>,
    context: UiContext,
    cancel: Arc<AtomicBool>,
}

impl Reporter {
    fn emit(&self, event: Event) {
        if self.send.send(event).is_ok() {
            self.context.request_repaint();
        }
    }

    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled.into());
        }
        Ok(())
    }

    fn progress(&self, label: String, status: Progress, last: &mut Instant) -> ControlFlow<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return ControlFlow::Break(());
        }
        if last.elapsed() >= Duration::from_millis(75) || status.bytes == status.total {
            let ratio = status.bytes as f32 / status.total.max(1) as f32;
            self.emit(Event::Progress(label, ratio));
            *last = Instant::now();
        }
        ControlFlow::Continue(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LiveSource {
    Strip,
    Preview { index: usize, pass: usize },
    Scan(usize),
    Base(usize),
    Long(usize, hdri::ExposureStep),
    Merged(usize),
}

impl LiveSource {
    pub fn index(self) -> Option<usize> {
        match self {
            Self::Strip => None,
            Self::Preview { index, .. }
            | Self::Scan(index)
            | Self::Base(index)
            | Self::Long(index, _)
            | Self::Merged(index) => Some(index),
        }
    }
}

/// Restart the column counter and display gain for each exposure.
#[derive(Default)]
struct LiveFeed {
    source: Option<LiveSource>,
    last: Option<Instant>,
    sent: usize,
    gain: Option<hdri::PreviewGain>,
}

impl LiveFeed {
    fn update(
        &mut self,
        report: &Reporter,
        source: LiveSource,
        partial: PartialPass<'_>,
        film: Film,
        reference: Option<&ColorImage>,
    ) {
        if Some(source) != self.source {
            *self = Self {
                source: Some(source),
                ..Self::default()
            };
        }
        let Ok(image) = partial.image() else { return };
        if image.cols == 0
            || (image.cols < image.stride
                && self
                    .last
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(80)))
        {
            return;
        }
        // The first columns arrive before a reliable film-base match. Repaint
        // them once when the same gain used for the saved preview is known.
        if self.gain.is_none()
            && image.cols >= image.stride.div_ceil(5)
            && let Some(reference) = reference
            && let Some(gain) = preview::live_gain(&image, reference)
        {
            self.gain = Some(gain);
            self.sent = 0;
        }
        let curve = (source != LiveSource::Strip && film == Film::Negative).then(|| {
            partial
                .negative_inversion()
                .unwrap_or_else(|| NegativeInversion::scanner_default())
        });
        let Some(mut patch) = preview::live_patch(&image, self.sent, curve) else {
            return;
        };
        if let Some(gain) = self.gain {
            preview::apply_display_gain(&mut patch.planes.rgb, gain);
        }
        self.sent += patch.planes.rgb.resolution()[0];
        self.last = Some(Instant::now());
        report.emit(Event::Capturing {
            source,
            patch,
            dpi: partial.dpi(),
        });
    }
}

struct Strip {
    film: Film,
    discovery: Discovery,
    frames: Vec<Rect>,
    thumbnail_samples: Samples,
    generation: u32,
    previews: Vec<Option<FramePreview>>,
    preview_exposures: Vec<Option<Exposures>>,
    scan_exposures: Vec<Option<Exposures>>,
    pending_masters: Vec<Option<PathBuf>>,
}

impl Strip {
    fn new(film: Film, discovery: Discovery, thumbnail_samples: Samples, generation: u32) -> Self {
        let count = discovery.frames.len();
        Self {
            film,
            frames: discovery.frames.clone(),
            discovery,
            thumbnail_samples,
            generation,
            previews: (0..count).map(|_| None).collect(),
            preview_exposures: vec![None; count],
            scan_exposures: vec![None; count],
            pending_masters: vec![None; count],
        }
    }

    fn frame_thumbnail(&self, index: usize) -> Option<ColorImage> {
        let image = self
            .discovery
            .thumbnail
            .as_ref()?
            .image(&self.thumbnail_samples)
            .ok()?;
        let original = self.discovery.frames[index];
        let bounds = preview::strip_bounds(&self.discovery, &image, original, self.frames[index])?;
        preview::thumbnail(&image, bounds)
    }
}

struct Connection {
    session: Session,
    usb: Option<UsbInfo>,
    strip: Option<Strip>,
    staged: Option<u32>,
    roll_exposure: Option<(Film, Exposures)>,
}

impl Connection {
    async fn refresh_adapter(&mut self, report: &Reporter) -> Result<bool> {
        if !self.session.adapter_changed().await? {
            return Ok(false);
        }
        let was_mount = is_manual_mount(self.session.capabilities());
        self.session.refresh().await?;
        self.adapter_updated(was_mount, report);
        Ok(true)
    }

    fn adapter_updated(&mut self, was_mount: bool, report: &Reporter) {
        self.staged = None;
        self.strip = None;
        if !was_mount || !is_manual_mount(self.session.capabilities()) {
            self.roll_exposure = None;
        }
        connected(self.session.capabilities(), self.usb.clone(), report);
    }

    async fn manual_frame_loaded(&mut self, report: &Reporter) -> Result<bool> {
        // The LS-5000 can identify the FH-3 while TEST UNIT READY waits for
        // insertion. A 06/3F/03 refreshes the session inside that call, so
        // the next address poll would no longer see the change.
        let caps = self.session.capabilities();
        ensure!(is_manual_mount(caps), "The manual adapter was removed.");
        let holder = (caps.address.holder_id, caps.address.coordinate_base);
        let loaded = self.session.media_loaded().await;
        let caps = self.session.capabilities();
        let mounted = is_manual_mount(caps);
        if !mounted || holder != (caps.address.holder_id, caps.address.coordinate_base) {
            self.adapter_updated(true, report);
        }
        ensure!(mounted, "The manual adapter was removed.");
        Ok(loaded?)
    }

    fn clear_strip(&mut self, report: &Reporter) {
        if self.strip.take().is_some() {
            report.emit(Event::StripCleared);
        }
    }

    async fn calibrate(&mut self, report: &Reporter) -> Result<String> {
        self.session.refresh().await?;
        let caps = self.session.capabilities();
        if !can_calibrate(caps) {
            bail!("Calibration is unavailable with this scanner and adapter.");
        }
        ensure!(
            self.strip.is_none() && !self.session.media_loaded().await?,
            "Remove the film before calibrating. The queue is unchanged."
        );
        let before = calibration::Tables::read(&mut self.session)
            .await
            .context("Could not read baseline. Calibration cancelled.")?;
        report.check()?;
        ensure!(
            !self.session.media_loaded().await?,
            "Film loaded. Calibration cancelled."
        );
        report.emit(Event::Shading(calibration::View::Before, before));
        self.staged = None;
        self.session.setup_shading(Duration::from_secs(180)).await?;
        let after = calibration::Tables::read(&mut self.session)
            .await
            .context("Calibration finished. Could not read the new tables.")?;
        report.emit(Event::Shading(calibration::View::After, after));
        Ok("Calibration finished".into())
    }

    // Unlike a strip thumbnail, detecting a manual holder must never
    // move the mechanism, even when the adapter changes during the check.
    async fn check_frame(&mut self, film: Film, report: &Reporter) -> Result<String> {
        report.check()?;
        let loaded = self.manual_frame_loaded(report).await?;
        let caps = self.session.capabilities();
        self.staged = None;
        if !loaded {
            self.clear_strip(report);
            return Ok(NO_MOUNT_MEDIA.into());
        }
        let discovery = Discovery::from_address(caps)?;
        ensure!(discovery.frames.len() == 1, "Unexpected MA-21 frame count.");
        if self
            .roll_exposure
            .as_ref()
            .is_some_and(|(locked, _)| *locked != film)
        {
            self.roll_exposure = None;
        }
        self.strip = Some(Strip::new(
            film,
            discovery,
            Samples::default(),
            self.session.medium_changes(),
        ));
        report.emit(Event::Filmstrip {
            image: None,
            frames: vec![FrameInfo {
                thumbnail: None,
                bounds: None,
                feed_start: None,
                offsets: None,
                offset_step: 1,
                isolated: false,
            }],
        });
        Ok("Frame ready · Select Preview or Scan".into())
    }

    async fn discover(
        &mut self,
        film: Film,
        format: Option<FilmFormat>,
        on_insert: bool,
        report: &Reporter,
    ) -> Result<String> {
        report.check()?;
        if self
            .roll_exposure
            .as_ref()
            .is_some_and(|(locked_film, _)| *locked_film != film)
        {
            self.roll_exposure = None;
        }
        let loaded = self.session.media_loaded().await;
        if matches!(loaded, Ok(false))
            || self.strip.as_ref().is_some_and(|strip| {
                strip.film != film || strip.generation != self.session.medium_changes()
            })
        {
            self.clear_strip(report);
        }
        if !loaded.context("Checking for loaded film")? {
            ensure!(!on_insert, "Film removed before frame discovery.");
            self.session.refresh().await?;
            if !self.session.media_loaded().await? {
                let _ = self.session.load().await?;
            }
        }
        if !self.session.media_loaded().await? {
            bail!("Insert a film strip, then choose Find frames.");
        }
        if matches!(
            self.session.capabilities().adapter.as_deref(),
            Some("Strip" | "6Strip")
        ) {
            // The address page can change after the strip is drawn in, even
            // when the readiness check did not report a medium change.
            self.session
                .refresh()
                .await
                .context("Reading strip length")?;
            let feed = &self.session.capabilities().address.y_axis;
            if feed.address_range.last == 0 {
                bail!(
                    "The scanner reports no usable strip length. Once it is idle, choose Find frames again."
                );
            }
        }
        let caps = self.session.capabilities();
        if matches!(
            framing::Framing::choose(caps),
            framing::Framing::Thumbnail | framing::Framing::Perforation
        ) {
            if let Some(format) = format {
                ensure!(
                    FilmFormat::choices(caps).contains(&format),
                    "The holder changed. Select its frame size again."
                );
            }
            FilmFormat::resolve(format, caps)?;
        }
        let auto_unload = self.session.disable_auto_unload().await;
        let generation = self.session.medium_changes();
        if self.staged != Some(generation) {
            self.session.stage().await.context("Preparing the strip")?;
            self.staged = Some(self.session.medium_changes());
        }
        report.check()?;
        let mut samples = Samples::default();
        let mut last = Instant::now();
        let mut live = LiveFeed::default();
        let result = framing::measure_streaming(
            &mut self.session,
            format,
            film,
            &mut samples,
            |progress, partial| {
                let flow = report.progress("Finding frames".into(), progress, &mut last);
                if flow.is_continue() {
                    live.update(report, LiveSource::Strip, partial, film, None);
                }
                flow
            },
        )
        .await;
        if self.session.medium_changes() != generation
            || matches!(result, Err(Error::Media(Intervention::NoMedium)))
        {
            self.clear_strip(report);
            bail!("The film changed while finding frames. Choose Find frames again.");
        }
        let discovery = result.context("Reading the strip preview")?;
        report.check()?;
        if discovery
            .thumbnail
            .as_ref()
            .is_some_and(|pass| !pass.complete)
        {
            bail!("The strip preview was incomplete. Choose Find frames again.");
        }
        if discovery.frames.is_empty() && self.strip.is_some() {
            bail!("No new frames found. The previous strip setup is still available.");
        }
        let thumbnail = discovery
            .thumbnail
            .as_ref()
            .map(|pass| pass.image(&samples))
            .transpose()?;
        let image = thumbnail
            .as_ref()
            .filter(|image| image.cols > 0 && image.rows > 0)
            .map(|image| preview::image_region(image, 0..image.cols, 0..image.rows));
        let caps = self.session.capabilities();
        let frames = discovery
            .frames
            .iter()
            .enumerate()
            .map(|(index, &frame)| {
                let bounds_at = |shifted| {
                    preview::strip_bounds(&discovery, thumbnail.as_ref()?, frame, shifted)
                };
                let bounds = bounds_at(frame);
                FrameInfo {
                    thumbnail: thumbnail
                        .as_ref()
                        .and_then(|image| preview::thumbnail(image, bounds?)),
                    bounds,
                    feed_start: discovery
                        .strip_sample_pitch()
                        .and_then(|_| i32::try_from(frame.top).ok()),
                    offsets: discovery.strip_windows(caps, index).map(|windows| {
                        windows
                            .map(|window| StripPosition {
                                window,
                                bounds: window.rect(frame).and_then(bounds_at),
                            })
                            .collect()
                    }),
                    offset_step: discovery.strip_offset_step(caps),
                    isolated: discovery.isolated_frame == Some(index),
                }
            })
            .collect();
        let count = discovery.frames.len();
        let isolated = discovery.isolated_frame;
        let loaded = self.session.media_loaded().await;
        if matches!(loaded, Ok(false)) || self.session.medium_changes() != generation {
            self.clear_strip(report);
            bail!("The film changed while finding frames. Choose Find frames again.");
        }
        loaded?;
        report.check()?;
        if let Err(error) = discovery.install(&mut self.session).await {
            self.clear_strip(report);
            return Err(error).context("setting the frame positions");
        }
        if self.session.medium_changes() != generation {
            self.clear_strip(report);
            bail!("The film changed while finding frames. Choose Find frames again.");
        }
        self.strip = Some(Strip::new(
            film,
            discovery,
            samples,
            self.session.medium_changes(),
        ));
        report.emit(Event::Filmstrip { image, frames });
        if !matches!(auto_unload, Ok(false)) {
            report.emit(Event::AutoEjectOff(matches!(auto_unload, Ok(true))));
        }
        let timer_status = match auto_unload {
            Ok(true) => " · Automatic eject off".into(),
            Ok(false) => String::new(),
            Err(error) => format!(
                " · Auto-eject unconfirmed · {}",
                scanner_error::describe(&error)
            ),
        };
        if let Some(index) = isolated {
            return Ok(format!(
                "{count} positions · Only frame {} queued{timer_status}",
                index + 1
            ));
        }
        Ok(format!(
            "{count} {} found{timer_status}",
            if count == 1 { "frame" } else { "frames" }
        ))
    }

    async fn set_strip_offset(
        &mut self,
        index: usize,
        requested: i32,
        report: &Reporter,
    ) -> Result<String> {
        self.check_strip(report).await?;
        let strip = self.strip.as_mut().expect("checked strip");
        let thumbnail = strip
            .discovery
            .thumbnail
            .as_ref()
            .map(|pass| pass.image(&strip.thumbnail_samples))
            .transpose()?;
        let shifted = match self
            .session
            .adjust_strip_frame_centred(&strip.discovery, index, requested)
            .await
        {
            Ok(frame) => frame,
            Err(error) => {
                if strip.generation != self.session.medium_changes() {
                    self.strip = None;
                    report.emit(Event::StripCleared);
                }
                return Err(error.into());
            }
        };
        // A fine move shifts the centre. Its left edge includes the inset.
        let offset = requested;
        if strip.frames[index] == shifted {
            report.emit(Event::FrameShifted {
                index,
                requested,
                offset,
                changed: false,
                thumbnail: None,
                bounds: None,
            });
            return Ok(format!("Frame {} is at the nearest position", index + 1));
        }
        strip.frames[index] = shifted;
        strip.previews[index] = None;
        strip.preview_exposures[index] = None;
        strip.scan_exposures[index] = None;
        strip.pending_masters[index] = None;
        let original = strip.discovery.frames[index];
        let bounds = thumbnail
            .as_ref()
            .and_then(|image| preview::strip_bounds(&strip.discovery, image, original, shifted));
        let thumbnail = thumbnail
            .as_ref()
            .and_then(|image| preview::thumbnail(image, bounds?));
        report.emit(Event::FrameShifted {
            index,
            requested,
            offset,
            changed: true,
            thumbnail,
            bounds,
        });
        let number = index + 1;
        let width = shifted.bottom - shifted.top;
        if width < original.bottom - original.top {
            return Ok(format!(
                "Frame {number} · Centre {offset:+} px · {width} px wide at 4000 dpi"
            ));
        }
        let status = if offset == 0 { "reset" } else { "adjusted" };
        Ok(format!("Frame {number} position {status}"))
    }

    async fn check_strip(&mut self, report: &Reporter) -> Result<()> {
        report.check()?;
        let mounted = is_manual_mount(self.session.capabilities());
        let loaded = if mounted {
            self.manual_frame_loaded(report).await?
        } else {
            self.session.media_loaded().await?
        };
        let strip = self.strip.as_ref().context(if mounted {
            "Check the frame again."
        } else {
            "Find the frames on the strip first."
        })?;
        if !loaded || strip.generation != self.session.medium_changes() {
            self.clear_strip(report);
            if mounted {
                self.staged = None;
                bail!("Film changed. Check the frame again.");
            }
            bail!("The film strip changed. Find the frames again.");
        }
        if mounted && self.staged != Some(strip.generation) {
            self.session.stage().await.context("Preparing the frame")?;
            if strip.generation != self.session.medium_changes() {
                self.clear_strip(report);
                bail!("Film changed. Check the frame again.");
            }
            self.staged = Some(strip.generation);
        }
        Ok(())
    }

    async fn preview(
        &mut self,
        job: &Job,
        output: Output,
        include_infrared: bool,
        report: &Reporter,
    ) -> Result<String> {
        self.check_strip(report).await?;
        let strip = self.strip.as_ref().expect("checked strip");
        let film = strip.film;
        let settings = &job.settings;
        let full = strip.frames[job.index];
        let caps = self.session.capabilities();
        let model = supported_model(caps)?;
        let dpi = preview_dpi(
            caps,
            full,
            preview::scan_rect(full, job.crop),
            settings.use_scan_dpi_for_preview.then_some(settings.dpi),
        );
        let mut samples = Samples::default();
        let infrared = include_infrared || settings.captures_infrared(film, output);
        let ice = settings
            .ice
            .filter(|_| infrared && film.ls5000_ice_warning().is_none())
            .map(Mode::base_quality);
        let mut before_ice = None;
        let mut histogram = None;
        let mut fitted = None;
        let fallback = (film == Film::Negative).then(NegativeInversion::scanner_default);
        let reference = (film == Film::Negative)
            .then(|| strip.frame_thumbnail(job.index))
            .flatten();
        let mut live = LiveFeed::default();
        let (scanned, measured) =
            if infrared && settings.samples == 1 && supports_metered_preview(caps, film) {
                let recipe = Recipe::new(caps, Some(dpi), 1, true, true);
                recipe.supported(caps)?;
                let options = PreviewOptions {
                    metering: Metering {
                        base_density: strip.discovery.base_density,
                        ..Metering::new(film)
                    },
                    focus: preview::focus(job.focus, preview::FULL, settings.focus_mode),
                    ice,
                    ..PreviewOptions::default()
                };
                let mut last = Instant::now();
                let (scanned, measured) = frame::preview_ls5000_uninverted_streaming(
                    &mut self.session,
                    &recipe,
                    full,
                    options,
                    &mut samples,
                    |original, measured| {
                        fitted = measured.negative_inversion();
                        histogram = crate::histogram::Histogram::read(original);
                        before_ice =
                            Some(preview::frame_rgb(original, fitted.as_ref().or(fallback)));
                    },
                    |pass, progress, partial| {
                        let action = if pass == 1 {
                            "Previewing"
                        } else {
                            "Refining exposure for"
                        };
                        let flow = report.progress(
                            format!("{action} frame {}", job.index + 1),
                            progress,
                            &mut last,
                        );
                        if flow.is_continue() {
                            live.update(
                                report,
                                LiveSource::Preview {
                                    index: job.index,
                                    pass,
                                },
                                partial,
                                film,
                                reference.as_ref(),
                            );
                        }
                        flow
                    },
                )
                .await?;
                if ice.is_none() {
                    fitted = measured.negative_inversion();
                }
                (scanned, Some(measured))
            } else {
                let recipe = Recipe::new(caps, Some(dpi), settings.samples, true, infrared);
                recipe.supported(caps)?;
                let mut last = Instant::now();
                let scanned = frame::scan_frame_streaming(
                    &mut self.session,
                    &recipe,
                    full,
                    Options {
                        metering: Metering {
                            base_density: strip.discovery.base_density,
                            ..Metering::new(film)
                        },
                        focus: preview::focus(job.focus, preview::FULL, settings.focus_mode),
                        clean: false,
                        exposures: None,
                    },
                    &mut samples,
                    Processing::default(),
                    |phase, progress, partial| {
                        let action = if matches!(phase, Phase::Scan) {
                            "Previewing"
                        } else {
                            "Metering"
                        };
                        let flow = report.progress(
                            format!("{action} frame {}", job.index + 1),
                            progress,
                            &mut last,
                        );
                        if flow.is_continue()
                            && let Some(partial) = partial
                        {
                            live.update(
                                report,
                                LiveSource::Preview {
                                    index: job.index,
                                    pass: 1,
                                },
                                partial,
                                film,
                                reference.as_ref(),
                            );
                        }
                        flow
                    },
                )
                .await?;
                if let Some(quality) = ice {
                    ensure!(scanned.pass.complete, "Incomplete preview");
                    let mut original = scanned.pass.image(&samples)?;
                    original.bits = 16;
                    histogram = crate::histogram::Histogram::read(&original);
                    before_ice = Some(preview::frame_rgb(&original, fallback));
                    nkscan::scan::clean::clean_frame_at_quality(
                        &mut samples,
                        &scanned.pass,
                        Some(model),
                        film,
                        quality,
                    )?;
                }
                (scanned, None)
            };
        report.check()?;
        ensure!(
            strip.generation == self.session.medium_changes() && infrared == samples.ir.is_some(),
            "Film changed or preview channels incomplete."
        );
        let mut image = scanned.pass.image(&samples)?;
        if !scanned.pass.complete || image.cols == 0 || image.rows == 0 {
            bail!("The scanner returned an incomplete preview");
        }
        // The frame API scales decoded samples to 16 bits.
        image.bits = 16;
        let strip = self.strip.as_mut().expect("checked strip");
        strip.previews[job.index] = measured;
        strip.preview_exposures[job.index] = Some(scanned.exposures);
        let captured_dpi = scanned.pass.layout.dpi;
        let mut planes = preview::from_scan(&image, fitted.as_ref().or(fallback));
        planes.histogram = if ice.is_none() {
            crate::histogram::Histogram::read(&image)
        } else {
            histogram
        };
        report.emit(Event::Preview(
            job.index,
            preview::Frame {
                planes,
                before_ice: before_ice.zip(ice),
                dpi: captured_dpi,
            },
            scanned.focused,
            scanned.focus_position,
        ));
        Ok(format!(
            "Frame {} preview at {captured_dpi} dpi",
            job.index + 1
        ))
    }

    async fn check_focus(&mut self, job: &Job, report: &Reporter) -> Result<String> {
        self.check_strip(report).await?;
        let strip = self.strip.as_ref().expect("checked strip");
        let full = strip.frames[job.index];
        let patch = preview::focus_patch(full, job.focus).context("The focus area is empty")?;
        let film = strip.film;
        let caps = self.session.capabilities();
        // One reading at optical resolution so we can see the grain.
        let recipe = Recipe::new(caps, None, 1, true, false);
        recipe.supported(caps)?;
        let measured = strip.previews[job.index].as_ref();
        let exposures = strip.preview_exposures[job.index].as_ref();
        let options = Options {
            exposures,
            metering: Metering {
                base_density: strip.discovery.base_density,
                ..Metering::new(film)
            },
            clean: false,
            focus: preview::focus(Some(patch.point), preview::FULL, job.settings.focus_mode),
        };
        let mut samples = Samples::default();
        let mut last = Instant::now();
        let scanned = frame::scan_frame_with_processing(
            &mut self.session,
            &recipe,
            patch.rect,
            options,
            &mut samples,
            Processing {
                preview: measured,
                ..Processing::default()
            },
            |phase, progress| {
                let label = match phase {
                    Phase::Meter(_) => "Metering focus area",
                    Phase::Scan => "Scanning focus detail",
                };
                report.progress(label.into(), progress, &mut last)
            },
        )
        .await?;
        let mut image = scanned.pass.image(&samples)?;
        let dpi = scanned.pass.layout.dpi;
        if !scanned.pass.complete || image.cols == 0 || image.rows == 0 {
            bail!("The scanner returned an incomplete focus check");
        }
        image.bits = 16;
        report.emit(Event::FocusChecked {
            index: job.index,
            detail: FocusDetail {
                image: preview::image_region(&image, 0..image.cols, 0..image.rows),
                target: job.focus,
                mode: job.settings.focus_mode,
                point: patch.point,
                dpi,
                focused: scanned.focused,
                position: scanned.focus_position,
            },
        });
        Ok(format!("Focus detail ready for frame {}", job.index + 1))
    }

    async fn scan(
        &mut self,
        jobs: Vec<Job>,
        naming: ScanNaming,
        lock_exposure: bool,
        output: Output,
        gamma: hdri::TiffGamma,
        report: &Reporter,
    ) -> Result<String> {
        for job in &jobs {
            if self
                .strip
                .as_ref()
                .and_then(|s| s.pending_masters.get(job.index))
                .is_none_or(Option::is_none)
            {
                let plan = self.plan_capture(job, output)?;
                report.emit(Event::PlannedReadout(
                    job.index,
                    plan.readout_lines(self.session.capabilities()),
                ));
            }
        }
        let folder = naming.basename.parent().context("Missing roll folder")?;
        roll::prepare(folder, output, naming.layout)?;
        let required = jobs
            .iter()
            .map(|job| {
                let pending = self
                    .strip
                    .as_ref()
                    .and_then(|strip| strip.pending_masters.get(job.index))
                    .is_some_and(Option::is_some);
                crate::space::estimate(
                    &job.settings,
                    if pending { Output::TiffOnly } else { output },
                    self.session.capabilities().identity.is_mf_scanner(),
                )
            })
            .sum();
        crate::space::check(folder, required)?;
        self.check_strip(report).await?;
        if !lock_exposure {
            self.roll_exposure = None;
        }
        scan_jobs(jobs, report, async |job| {
            self.scan_frame(job, &naming, lock_exposure, output, gamma, report)
                .await
        })
        .await
    }
}

mod capture;

fn supported_model(caps: &Capabilities) -> Result<Model> {
    use nkscan::protocol::{caps::set_window::ColorComponents, window::deepest_depth};
    let model = caps
        .identity
        .model()
        .context("Unsupported scanner model. Choose a Nikon Coolscan.")?;
    ensure!(
        caps.set_window.components.contains(ColorComponents::RGB)
            && matches!(
                deepest_depth(caps.set_window.depth),
                Some(8 | 10 | 12 | 14 | 16)
            ),
        "The scanner does not advertise a supported RGB capture mode."
    );
    Ok(model)
}

fn capture_preview_gain(
    gamma: hdri::TiffGamma,
    gain: Option<hdri::PreviewGain>,
) -> Option<hdri::PreviewGain> {
    // Record display gamma for new linear captures even when RGB needs no correction.
    if gamma == hdri::TiffGamma::Linear {
        return gain.or(hdri::PreviewGain::new([1.0; 3]));
    }
    gain
}

fn infrared_exposure(exposures: &Exposures) -> Option<u32> {
    exposures.get(Channel::Infrared).filter(|&value| value > 0)
}

enum FrameResult {
    Saved,
    BaseOnly(anyhow::Error),
    TiffPending(anyhow::Error),
}

async fn scan_jobs(
    jobs: Vec<Job>,
    report: &Reporter,
    mut scan_frame: impl AsyncFnMut(Job) -> Result<FrameResult>,
) -> Result<String> {
    let mut saved = 0;
    let mut pending = Vec::new();
    let mut stopped = None;
    for job in jobs {
        report.check()?;
        let index = job.index;
        let number = index + 1;
        match scan_frame(job).await {
            Ok(FrameResult::Saved) => saved += 1,
            Ok(FrameResult::BaseOnly(error)) => {
                saved += 1;
                let reason = format!(
                    "Frame {number} saved at base exposure only. Choose Queue rescan to retry dual exposure."
                );
                report.emit(Event::FrameProblem(
                    index,
                    FrameProblem::BaseOnly(reason.clone()),
                ));
                stopped = Some((number, error.context(reason)));
                break;
            }
            Ok(FrameResult::TiffPending(error)) => {
                pending.push(format!("Frame {number} · {error:#}"));
            }
            Err(error) if matches!(error.downcast_ref::<Error>(), Some(Error::Cancelled)) => {
                report.emit(Event::FrameProblem(index, FrameProblem::Stopped));
                return Err(error);
            }
            Err(error) => {
                report.emit(Event::FrameProblem(
                    index,
                    FrameProblem::Failed(
                        scanner_error::summary(&error).unwrap_or_else(|| format!("{error:#}")),
                    ),
                ));
                stopped = Some((number, error));
                break;
            }
        }
    }
    let unit = if saved == 1 { "frame" } else { "frames" };
    let mut status = format!("{saved} {unit} saved");
    if !pending.is_empty() {
        let format = if pending.len() == 1 { "TIFF" } else { "TIFFs" };
        status.push_str(&format!(" · {} {format} pending", pending.len()));
    }
    if let Some((number, _)) = &stopped {
        status.push_str(&format!(" · stopped at frame {number}"));
    }
    for failure in &pending {
        status.push('\n');
        status.push_str(failure);
    }
    match stopped {
        Some((number, error)) => {
            if !pending.is_empty() {
                status.push_str(&format!("\nFrame {number}"));
            }
            Err(error.context(status))
        }
        None if !pending.is_empty() => Err(anyhow::anyhow!(status)),
        None => Ok(status),
    }
}

fn finish_frame_tiff(
    index: usize,
    pending: &mut Option<PathBuf>,
    master: Option<MasterScan>,
    report: &Reporter,
) -> Result<FrameResult> {
    match export_pending(index, pending, master, report) {
        Ok(()) => Ok(FrameResult::Saved),
        Err(error) => {
            report.check()?;
            report.emit(Event::FrameProblem(
                index,
                FrameProblem::Failed(format!("{error:#}")),
            ));
            Ok(FrameResult::TiffPending(error))
        }
    }
}

fn export_pending(
    index: usize,
    pending: &mut Option<PathBuf>,
    master: Option<MasterScan>,
    report: &Reporter,
) -> Result<()> {
    report.check()?;
    let path = pending.as_deref().context("missing saved master path")?;
    let tiff = roll::matching_tiff(path)?;
    report.emit(Event::TiffDestination(tiff.clone()));
    let master = match master {
        Some(master) => master,
        None => read_master(path)?,
    };
    match tiff.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            roll::ensure_tiff_dir(path, &tiff)?;
            export_capture(master, &tiff, TiffIce::Saved, export_status(index), report)
                .with_context(|| format!("regenerating from {}", path.display()))?;
        }
        Ok(info) => {
            let filename = tiff.file_name().unwrap_or_default().to_string_lossy();
            ensure!(
                info.is_file() && pending_tiff_matches(master, &tiff, report)?,
                "{filename} already exists and differs from this master. Move it before retrying."
            );
        }
        Err(error) => return Err(error).with_context(|| format!("checking {}", tiff.display())),
    }
    *pending = None;
    report.emit(Event::Saved(index, tiff));
    Ok(())
}

fn pending_tiff_matches(mut master: MasterScan, tiff: &Path, report: &Reporter) -> Result<bool> {
    use tiff::{decoder::Decoder, tags::Tag};

    let mut existing = File::open(tiff)?;
    if master.info.preview_gain.is_some() {
        // TIFFs written before preview settings were added can still match exactly.
        let legacy = Decoder::new(&mut existing)
            .and_then(|mut decoder| decoder.find_tag(Tag::ImageDescription))
            .is_ok_and(|description| description.is_none());
        if legacy {
            master.info.preview_gain = None;
        }
        existing.rewind()?;
    }
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("match.tiff");
    export_capture(
        master,
        &copy,
        TiffIce::Saved,
        "Checking the existing TIFF…".into(),
        report,
    )?;
    let mut regenerated = File::open(copy)?;
    let mut remaining = existing.metadata()?.len();
    if regenerated.metadata()?.len() != remaining {
        return Ok(false);
    }
    let (mut old, mut new) = ([0; 64 * 1024], [0; 64 * 1024]);
    while remaining > 0 {
        report.check()?;
        let count = remaining.min(old.len() as u64) as usize;
        existing.read_exact(&mut old[..count])?;
        regenerated.read_exact(&mut new[..count])?;
        if old[..count] != new[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(true)
}

fn export_status(index: usize) -> String {
    format!("Exporting TIFF for frame {}", index + 1)
}

fn export_matching_tiff(
    connection: &mut Option<Connection>,
    path: PathBuf,
    report: &Reporter,
) -> Result<()> {
    report.check()?;
    let pending = connection
        .as_mut()
        .and_then(|connection| connection.strip.as_mut())
        .and_then(|strip| {
            strip
                .pending_masters
                .iter_mut()
                .enumerate()
                .find(|(_, pending)| pending.as_deref() == Some(path.as_path()))
        });
    if let Some((index, pending)) = pending {
        export_pending(index, pending, None, report)?;
    } else {
        let tiff = roll::matching_tiff(&path)?;
        ensure!(
            !tiff_already_saved(&tiff)?,
            "{} already exists.",
            tiff.display()
        );
        let master = read_master(&path)?;
        roll::ensure_tiff_dir(&path, &tiff)?;
        let filename = path.file_name().unwrap_or_default().to_string_lossy();
        export_capture(
            master,
            &tiff,
            TiffIce::Saved,
            format!("Exporting TIFF from {filename}"),
            report,
        )?;
    }
    report.emit(Event::ExportedTiff(path));
    Ok(())
}

enum ArchiveTiff {
    Missing,
    Exists,
    OtherFormat,
}

fn archive_tiff(path: &Path) -> Result<ArchiveTiff> {
    if !hdri::is_nkscan_master(File::open(path)?)? {
        return Ok(ArchiveTiff::OtherFormat);
    }
    Ok(if tiff_already_saved(&roll::matching_tiff(path)?)? {
        ArchiveTiff::Exists
    } else {
        ArchiveTiff::Missing
    })
}

fn tiff_already_saved(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(info) if info.is_file() => Ok(true),
        Ok(_) => bail!(
            "{} is occupied. Move the existing item before retrying.",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("checking {}", path.display())),
    }
}

fn finish_tiff_exports(summary: String, failures: Vec<String>) -> Result<String> {
    if failures.is_empty() {
        return Ok(summary);
    }
    bail!(
        "{summary} · {} failed\n{}",
        failures.len(),
        failures.join("\n")
    );
}

struct MasterScan {
    scan: hdri::Scan,
    info: hdri::CaptureInfo,
}

fn read_master(path: &Path) -> Result<MasterScan> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let (scan, info) = hdri::read_with_capture_info(file)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(MasterScan { scan, info })
}

pub enum TiffIce {
    Saved,
    Override(Option<Mode>),
}

impl TiffIce {
    pub fn for_view(saved: Option<Mode>, shown: Option<Mode>) -> Self {
        if shown == saved {
            Self::Saved
        } else {
            Self::Override(shown)
        }
    }

    fn filename(&self, source: &Path) -> Result<std::ffi::OsString> {
        let mut name = source
            .file_stem()
            .context("Missing scan filename")?
            .to_owned();
        name.push(match self {
            TiffIce::Saved => ".tiff",
            TiffIce::Override(None) => "-ice-off.tiff",
            TiffIce::Override(Some(Mode::Normal)) => "-ice-normal.tiff",
            TiffIce::Override(Some(Mode::Fine)) => "-ice-fine.tiff",
            TiffIce::Override(Some(Mode::Hybrid)) => "-ice-hybrid.tiff",
        });
        Ok(name)
    }
}

fn export_capture(
    master: MasterScan,
    tiff: &Path,
    ice: TiffIce,
    status: String,
    report: &Reporter,
) -> Result<()> {
    report.check()?;
    let metadata = master
        .scan
        .metadata
        .as_ref()
        .context("missing TIFF settings")?;
    if let TiffIce::Override(Some(_)) = ice
        && let Some(reason) = metadata.film.ls5000_ice_warning()
    {
        bail!("Digital ICE off. {reason}");
    }
    let mode = match ice {
        TiffIce::Saved => Mode::saved(&master.scan, master.info),
        TiffIce::Override(mode) => mode,
    };
    let (film, gamma) = (metadata.film, metadata.gamma.value());
    report.emit(Event::FinishingFile(status));
    if mode == Some(Mode::Hybrid) {
        return export_hybrid(
            master.scan,
            tiff,
            film,
            master.info.preview_gain,
            None,
            report,
        );
    }
    let ice = mode.map(Mode::base_quality);
    master
        .scan
        .export_tiff_with_master_preview(tiff, film, ice, gamma, master.info.preview_gain)
        .with_context(|| format!("exporting {}", tiff.display()))?;
    Ok(())
}

fn export_hybrid(
    mut scan: hdri::Scan,
    tiff: &Path,
    film: Film,
    gain: Option<hdri::PreviewGain>,
    comparison: Option<&hdri::ExposurePreview>,
    report: &Reporter,
) -> Result<()> {
    Mode::Hybrid.apply(&mut scan, film)?;
    report.check()?;
    scan.export_processed_tiff_with_comparison(tiff, gain, Mode::Hybrid.name(), comparison)
        .with_context(|| format!("exporting {}", tiff.display()))?;
    Ok(())
}

pub fn next_master(naming: &ScanNaming) -> Result<PathBuf> {
    let basename = &naming.basename;
    let folder = basename
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = basename
        .file_name()
        .and_then(|name| name.to_str())
        .context("Missing scan file prefix")?;
    let prefix = format!("{stem}_");
    let mut used = BTreeSet::new();
    roll::entries(folder, |entry| {
        if let Some(number) = saved_frame_number(Path::new(&entry.file_name()), &prefix) {
            used.insert(number);
        }
        Ok(())
    })?;
    let first = match naming.number_from {
        Some(number) => number.get(),
        None => used
            .last()
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .context("Scan file numbers exhausted")?,
    };
    'frames: for n in first..=usize::MAX {
        if used.contains(&n) {
            continue;
        }
        let master = naming.layout.master(folder, &format!("{prefix}{n}.dng"));
        let tiff = roll::tiff_path(&master);
        let short_tiff = tiff.with_extension("tif");
        let ir = tiff.with_file_name(format!("{prefix}{n}_IR.tiff"));
        for path in [&master, &tiff, &short_tiff, &ir] {
            match path.symlink_metadata() {
                Ok(_) => continue 'frames,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("checking {}", path.display()));
                }
            }
        }
        return Ok(master);
    }
    bail!("Scan file numbers exhausted")
}

fn saved_frame_number(path: &Path, prefix: &str) -> Option<usize> {
    let extension = path.extension()?.to_str()?;
    let tiff = extension.eq_ignore_ascii_case("tiff") || extension.eq_ignore_ascii_case("tif");
    if !tiff && !extension.eq_ignore_ascii_case("dng") {
        return None;
    }
    let (file_prefix, rest) = path.file_stem()?.to_str()?.split_at_checked(prefix.len())?;
    if !file_prefix.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let digits = match rest.split_once('_') {
        Some((digits, suffix))
            if tiff
                && (suffix.eq_ignore_ascii_case("ir")
                    || suffix.eq_ignore_ascii_case("thumbnail")) =>
        {
            digits
        }
        Some(_) => return None,
        None => rest,
    };
    digits
        .as_bytes()
        .first()
        .filter(|byte| byte.is_ascii_digit())?;
    digits.parse().ok()
}

// The window axes are CCD width, then travel along the film. The decoded
// image uses the opposite order. A paired scan needs an even line count.
const SA21_CCD_WIDTH: u32 = 3946;

// Switching CCD modes shifts the sampling positions slightly. Keep the
// same mode for fine moves when complete pairs fit inside this frame.
fn paired_window(anchor: u32, frame: Rect) -> bool {
    anchor.is_multiple_of(2)
        && frame.left == 0
        && frame.right == SA21_CCD_WIDTH
        && frame.top >= anchor
        && frame.bottom.saturating_sub(anchor) <= SA21_FRAME_LENGTH
        && matches!(
            frame.bottom.checked_sub(frame.top),
            Some(SA21_FRAME_LENGTH | SA21_FINE_LENGTH)
        )
}

// The stream layout includes the requested channel order. Confirm the
// active descriptors with GET WINDOW as well. A stale IR descriptor can
// remain after an RGB scan, so check only channels that were acquired.
pub(super) fn verify_two_line(
    pass: &nkscan::scan::pass::Pass,
    windows: &[nkscan::protocol::window::Window],
    full: Rect,
    infrared: bool,
) -> Result<()> {
    use nkscan::protocol::caps::set_window::ColorInterleaving;
    let layout = &pass.layout;
    let length = full
        .bottom
        .checked_sub(full.top)
        .context("Invalid frame edges")?;
    // For an odd start the driver requests one extra column on each side
    // and removes those two columns while decoding the CCD pairs.
    let trim = full.top % 2;
    ensure!(
        full.left == 0
            && full.right == SA21_CCD_WIDTH
            && (length == SA21_FINE_LENGTH || (length == SA21_FRAME_LENGTH && trim == 0)),
        "Unexpected two-line frame size."
    );
    // In a paired RGBI stream the infrared plane comes first.
    const CHANNEL_ORDER: [u8; 4] = [
        Channel::Infrared.id(),
        Channel::Red.id(),
        Channel::Green.id(),
        Channel::Blue.id(),
    ];
    let channels = if infrared {
        &CHANNEL_ORDER[..]
    } else {
        &CHANNEL_ORDER[1..]
    };
    ensure!(
        pass.complete
            && (pass.cols, pass.rows) == (length as usize, SA21_CCD_WIDTH as usize)
            && (layout.lines, layout.pixels) == (length, SA21_CCD_WIDTH)
            && layout.dpi == 4000
            && layout.sample_bits() == 16
            && layout.readings() == 1
            && layout.packed_rows == 2
            && layout.interleaving == ColorInterleaving::MULTILINE_SIMULTANEOUS
            && layout.truncated_lines_frame == (trim, trim)
            && layout.channels == channels,
        "The scanner did not confirm two-line readout. Turn it off and retry."
    );
    for &id in channels {
        ensure!(
            windows.iter().any(|window| window.id == id
                && window.color_interleaving == ColorInterleaving::MULTILINE_SIMULTANEOUS
                && window.resolution == (4000, 4000)
                && window.bpp == 16
                && window.origin == (full.left, full.top - trim)
                && window.size == (SA21_CCD_WIDTH, length + 2 * trim)),
            "The scanner changed the two-line window. Turn off Two-line readout and retry."
        );
    }
    Ok(())
}

fn can_multi_expose(caps: &Capabilities) -> bool {
    caps.identity.model() == Some(Model::Ls5000)
        && matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip" | "Mount"))
}

fn is_ls5000_strip(caps: &Capabilities) -> bool {
    caps.identity.model() == Some(Model::Ls5000)
        && matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip"))
}

fn can_scan_two_lines(caps: &Capabilities) -> bool {
    is_ls5000_strip(caps)
        && caps.address.lines == 2
        && caps.address.line_gap == 1
        && caps.address.y_axis.boundary == framing::SA21_GATE_LENGTH
        && caps.reads_lines_at_once_at(4000)
}

fn can_calibrate(caps: &Capabilities) -> bool {
    caps.identity.model() == Some(Model::Ls5000)
        && caps.features.execute.supports(Op::SetupShading)
        && matches!(
            caps.adapter.as_deref(),
            Some("Mount" | "Strip" | "6Strip" | "36Strip")
        )
}

fn eject_media(caps: &Capabilities) -> &'static str {
    match caps.adapter.as_deref() {
        Some("Strip" | "6Strip") => "strip",
        _ => "film",
    }
}

enum DngSource {
    Nkscan,
    SilverFast,
    Other,
}

fn dng_source(path: &Path) -> Result<DngSource> {
    let mut file = File::open(path)?;
    if hdri::is_nkscan_master(&mut file)? {
        return Ok(DngSource::Nkscan);
    }
    file.rewind()?;
    Ok(if hdri::has_silverfast_capture_dpi(file)? {
        DngSource::SilverFast
    } else {
        DngSource::Other
    })
}

pub fn hdri_names_overlap<'a>(sources: impl Iterator<Item = &'a Path>) -> bool {
    let mut names = HashSet::new();
    sources
        .filter_map(Path::file_stem)
        .any(|name| !names.insert(name.to_string_lossy().to_lowercase()))
}

pub fn hdri_roll_folders<'a>(
    folder: &Path,
    sources: impl Iterator<Item = &'a Path> + Clone,
) -> HashMap<&'a Path, PathBuf> {
    if !hdri_names_overlap(sources.clone()) {
        return HashMap::new();
    }
    let mut used_names = HashSet::new();
    sources
        .filter_map(Path::parent)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|parent| {
            let name = parent.file_name().unwrap_or_else(|| OsStr::new("HDRi"));
            let mut unique = name.to_owned();
            let mut suffix = 2;
            while !used_names.insert(unique.to_string_lossy().to_lowercase()) {
                unique = name.to_owned();
                unique.push(format!(" ({suffix})"));
                suffix += 1;
            }
            (parent, folder.join(unique))
        })
        .collect()
}

enum BatchTiff {
    Nkscan(Mode),
    Imported(HdriSettings, hdri::TiffGamma, Option<raw_tiff::Input>),
}

fn export_tiff_batch<'a>(
    folder: &Path,
    selection: &[PathBuf],
    jobs: impl ExactSizeIterator<Item = (&'a Path, BatchTiff)>,
    mut failures: Vec<String>,
    report: &Reporter,
) -> Result<String> {
    enum Export {
        Saved,
        Kept,
        IceDisabled,
        WrongResolution,
    }
    let mut skipped = 0;
    let mut wrong_resolution = 0;
    let mut names = HashSet::new();
    let roll_folders = hdri_roll_folders(folder, selection.iter().map(PathBuf::as_path));
    let (mut saved, mut kept) = (0, 0);
    let total = jobs.len();
    let mut single_destination = None;
    for (index, (source, settings)) in jobs.enumerate() {
        report.check()?;
        let result = (|| {
            let filename = source.file_name().context("The master needs a filename")?;
            let destination = source.parent().and_then(|parent| roll_folders.get(parent));
            if let Some(directory) = destination {
                match fs::create_dir(directory) {
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                        ensure!(
                            directory.symlink_metadata()?.is_dir(),
                            "{} is not a directory",
                            directory.display()
                        );
                    }
                    result => {
                        result.with_context(|| format!("creating {}", directory.display()))?
                    }
                }
            }
            let output_name = match settings {
                BatchTiff::Nkscan(mode) => TiffIce::Override(Some(mode)).filename(source)?,
                BatchTiff::Imported(settings, ..) => settings.output_name(source)?,
            };
            let tiff = destination
                .map(PathBuf::as_path)
                .unwrap_or(folder)
                .join(output_name);
            if total == 1 {
                single_destination = Some(tiff.clone());
            }
            ensure!(
                names.insert(tiff.clone()),
                "another selected master uses the same TIFF filename"
            );
            if tiff_already_saved(&tiff)? {
                return Ok(Export::Kept);
            }
            let displayed_name = destination
                .and_then(|directory| directory.file_name())
                .map(|roll| Path::new(roll).join(filename))
                .unwrap_or_else(|| PathBuf::from(filename));
            let progress = format!("{} of {total} · {}", index + 1, displayed_name.display());
            report.emit(Event::Progress(
                format!("Reading {progress}"),
                index as f32 / total as f32,
            ));
            let status = format!("Exporting {progress}");
            match settings {
                BatchTiff::Nkscan(mode) => {
                    let master = read_master(source)?;
                    let ice = TiffIce::Override(Some(mode));
                    if master.scan.ir.is_empty()
                        || master
                            .scan
                            .metadata
                            .as_ref()
                            .is_some_and(|m| m.film.ls5000_ice_warning().is_some())
                    {
                        return Ok(Export::IceDisabled);
                    }
                    if mode == Mode::Hybrid && !Mode::supports_hybrid(&master.scan) {
                        return Ok(Export::WrongResolution);
                    }
                    export_capture(master, &tiff, ice, status, report)?;
                }
                BatchTiff::Imported(settings, gamma, input) => {
                    let mut scan = match input {
                        Some(input) => input.read(source)?,
                        None => read_master(source)?.scan,
                    };
                    ensure!(
                        scan.metadata.is_none(),
                        "The file is now an Emulsion master"
                    );
                    report.check()?;
                    let ice = settings.ice();
                    if ice == Some(Mode::Hybrid) {
                        ensure!(input.is_none(), "Hybrid requires a DNG");
                        if !Mode::supports_hybrid(&scan) {
                            return Ok(Export::WrongResolution);
                        }
                    }
                    report.emit(Event::FinishingFile(status));
                    // Match the preview on linear samples, before TIFF gamma.
                    if let Some(mode) = ice {
                        mode.apply(&mut scan, settings.film)?;
                        report.check()?;
                    }
                    if input.is_some() {
                        scan.export_tiff_with_preview(
                            &tiff,
                            settings.film,
                            None,
                            hdri::TiffPreview { gamma, gain: None },
                        )
                    } else {
                        scan.export_tiff(&tiff, settings.film, None, gamma.value())
                    }
                    .with_context(|| format!("exporting {}", tiff.display()))?;
                }
            }
            Ok(Export::Saved)
        })();
        match result {
            Ok(Export::Saved) => saved += 1,
            Ok(Export::Kept) => kept += 1,
            Ok(Export::IceDisabled) => skipped += 1,
            Ok(Export::WrongResolution) => wrong_resolution += 1,
            Err(error) => {
                report.check()?;
                failures.push(format!("{} · {error:#}", source.display()));
            }
        }
    }
    let mut summary = if saved == 1 {
        "1 TIFF saved".to_owned()
    } else {
        format!("{saved} TIFFs saved")
    };
    if kept > 0 {
        summary.push_str(&format!(" · {kept} existing kept"));
    }
    if skipped > 0 {
        summary.push_str(&format!(
            " · {skipped} skipped (no infrared, Kodachrome or B&W)"
        ));
    }
    if wrong_resolution > 0 {
        summary.push_str(&format!(
            " · {wrong_resolution} skipped (Hybrid needs 4000 dpi)"
        ));
    }
    if skipped == 0
        && wrong_resolution == 0
        && let Some(destination) = single_destination
        && failures.is_empty()
    {
        summary = if saved == 1 {
            format!("Saved {}", destination.display())
        } else {
            format!("Kept existing {}", destination.display())
        };
    }
    finish_tiff_exports(summary, failures)
}

pub const NO_MOUNT_MEDIA: &str = "MA-21 · No holder or slide detected.";

fn connected(caps: &Capabilities, usb: Option<UsbInfo>, report: &Reporter) -> &'static str {
    let mount = is_manual_mount(caps);
    report.emit(Event::Connected {
        info: Box::new(ScannerInfo::new(caps, mount, usb)),
        mount,
        watch_adapter: caps.identity.model() == Some(Model::Ls5000) || mount || watches_strip(caps),
        resolutions: scan_resolutions(caps),
        focus_range: caps.features.execute.supports(Op::FocusMove).then_some([
            caps.address.focus_range.start,
            caps.address.focus_range.last,
        ]),
        can_calibrate: can_calibrate(caps),
        can_multisample: caps.set_window.mode.contains(ScanMode::MULTI_READING),
        can_multi_expose: can_multi_expose(caps),
        can_scan_two_lines: can_scan_two_lines(caps),
        eject_media: caps
            .features
            .execute
            .supports(Op::Unload)
            .then(|| eject_media(caps)),
    });
    if mount {
        "Checking the MA-21…"
    } else {
        "Ready. Choose Find frames when the film is loaded."
    }
}

pub(super) fn watches_strip(caps: &Capabilities) -> bool {
    matches!(
        caps.adapter.as_deref(),
        Some("Strip" | "6Strip" | "36Strip")
    )
}

fn is_manual_mount(caps: &Capabilities) -> bool {
    !caps.identity.is_mf_scanner()
        && caps.adapter.as_deref() == Some("Mount")
        && framing::Framing::choose(caps) == framing::Framing::Address
}

mod commands;
use commands::handle;

fn scan_resolutions(caps: &Capabilities) -> Vec<u16> {
    let address = &caps.address;
    let axis = &address.x_axis;
    let optical = u32::from(axis.optical_dpi);
    let range = axis.dpi_range;
    let mut resolutions = (range.start.max(1)..=range.last)
        .rev()
        .map(|requested| (optical / address.pitch_rule.snap(optical / u32::from(requested))) as u16)
        .filter(|dpi| range.contains(dpi))
        .collect::<Vec<_>>();
    resolutions.dedup();
    resolutions
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sa21_test;
