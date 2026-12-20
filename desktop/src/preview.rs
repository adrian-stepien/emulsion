use crate::ice::{Mode, Target};
mod negative;
pub mod raw_tiff;

use anyhow::{Context, Result, bail, ensure};
use eframe::egui::{self, ColorImage};
use nkscan::{
    dust::Quality,
    protocol::{data::Rect, decode::Image},
    scan::{
        focus::Focus,
        framing::Discovery,
        hdri::{self, PreviewGain, TiffGamma, TiffPreview},
        ls5000::NegativeInversion,
        profile::{Film, OutputGamma},
    },
};
use std::{
    fs::File,
    io::BufReader,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    time::SystemTime,
};
use tiff::{
    ColorType,
    decoder::{Decoder, DecodingResult, ifd::Value},
    tags::Tag,
};

pub const FULL: [[f32; 2]; 2] = [[0.0, 0.0], [1.0, 1.0]];

pub struct Planes {
    pub histogram: Option<std::sync::Arc<crate::histogram::Histogram>>,
    pub rgb: ColorImage,
    pub ir: Option<ColorImage>,
    pub positive: Option<ColorImage>,
}

pub struct Rgb {
    pub changes: Option<std::sync::Arc<crate::ice::Changes>>,
    pub image: ColorImage,
    pub positive: Option<ColorImage>,
}

pub struct Frame {
    pub planes: Planes,
    pub before_ice: Option<(Rgb, Quality)>,
    pub dpi: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScanFormat {
    NkscanDng,
    SilverFastDng,
    RgbiTiff,
    Tiff,
    TiffUnreadableInfrared,
}

impl ScanFormat {
    pub fn imported(self) -> bool {
        matches!(self, Self::SilverFastDng | Self::RgbiTiff)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NkscanDng => "Emulsion DNG",
            Self::SilverFastDng => "HDRi DNG",
            Self::RgbiTiff => "RGBI TIFF",
            Self::Tiff => "TIFF",
            Self::TiffUnreadableInfrared => "TIFF (IR unavailable)",
        }
    }
}

pub struct OpenedScan {
    pub comparison: Option<Box<crate::exposure_view::Prepared>>,
    pub planes: Planes,
    pub preview_gain: Option<PreviewGain>,
    pub can_export_tiff: bool,
    pub format: ScanFormat,
    pub bits: u8,
    pub dpi: Option<u32>,
    pub tiff_crop: Option<[u32; 4]>,
    pub saved_tiff: Option<SavedTiffSettings>,
    pub nkscan_ice: Option<Mode>,
    pub streaks: Option<std::sync::Arc<crate::streaks::Report>>,
    pub scan_version: Option<ScanVersion>,
}

#[derive(Clone, Copy)]
pub struct SavedTiffSettings {
    pub focus_position: Option<u16>,
    pub readout: Option<hdri::Readout>,
    pub film: Film,
    pub crop: [u32; 4],
    pub hybrid: bool,
    pub target: Option<Target>,
    pub multi_exposure: Option<hdri::ExposureStep>,
    pub ice: Option<Mode>,
    pub gamma: TiffGamma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanVersion {
    main: FileVersion,
    infrared: Option<FileVersion>,
}

impl ScanVersion {
    pub fn read(file: &File) -> Result<Self> {
        Ok(Self {
            main: FileVersion::read(file)?,
            infrared: None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    file_id: (u64, u64),
    #[cfg(windows)]
    file_id: Option<(u64, [u8; 16])>,
}

impl FileVersion {
    fn read(file: &File) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let metadata = file.metadata()?;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            #[cfg(unix)]
            file_id: (metadata.dev(), metadata.ino()),
            #[cfg(windows)]
            file_id: windows_file_id(file),
        })
    }
}

#[cfg(windows)]
fn windows_file_id(file: &File) -> Option<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // The file stays open and FileIdInfo writes one FILE_ID_INFO into this buffer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    // Keep size and timestamp checks on filesystems that don't provide file IDs.
    (ok != 0).then_some((info.VolumeSerialNumber, info.FileId.Identifier))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IceReview {
    Nkscan(Mode),
    Imported(Film, Mode, Option<u32>),
}

impl IceReview {
    pub fn quality(self) -> Mode {
        match self {
            Self::Nkscan(mode) | Self::Imported(_, mode, _) => mode,
        }
    }
}

pub struct MasterReader {
    pub requests: Sender<MasterRequest>,
    pub results: Receiver<MasterResult>,
}

pub enum MasterRequest {
    Open(PathBuf),
    Ice(PathBuf, Mode, ScanVersion),
}

pub enum MasterResult {
    Opened(PathBuf, Result<Box<OpenedScan>>),
    Corrected(PathBuf, Mode, ScanVersion, Result<Box<Rgb>>),
}

impl MasterReader {
    pub fn start(context: egui::Context) -> Self {
        let (requests, pending) = mpsc::channel();
        let (completed, results) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(request) = pending.recv() {
                // Only the latest selected capture can be displayed.
                let result = match pending.try_iter().last().unwrap_or(request) {
                    MasterRequest::Open(path) => {
                        // The capture worker already measured this frame.
                        let image = load_scan(&path, false);
                        MasterResult::Opened(path, image.map(Box::new))
                    }
                    MasterRequest::Ice(path, quality, version) => {
                        let image = review_ice(&path, IceReview::Nkscan(quality), version);
                        MasterResult::Corrected(path, quality, version, image.map(Box::new))
                    }
                };
                if completed.send(result).is_err() {
                    break;
                }
                context.request_repaint();
            }
        });
        Self { requests, results }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FocusMode {
    #[default]
    Auto,
    Hold,
    Manual(u16),
}

pub struct FocusPatch {
    pub rect: Rect,
    /// The focus point in display coordinates within the new patch.
    pub point: [f32; 2],
}

/// Display X follows the film feed. Display Y runs backwards across the CCD.
pub fn scan_rect(frame: Rect, [[x0, y0], [x1, y1]]: [[f32; 2]; 2]) -> Rect {
    let axis = |start, end, fraction: f32| start + ((end - start) as f32 * fraction).round() as u32;
    Rect {
        top: axis(frame.top, frame.bottom, x0),
        bottom: axis(frame.top, frame.bottom, x1),
        left: axis(frame.left, frame.right, 1.0 - y1),
        right: axis(frame.left, frame.right, 1.0 - y0),
    }
}

/// Export crop in pixels of the saved, full-resolution master.
pub fn pixel_crop([[x0, y0], [x1, y1]]: [[f32; 2]; 2], width: u32, height: u32) -> [u32; 4] {
    let at = |position: f32, size: u32| (position.clamp(0.0, 1.0) * size as f32).round() as u32;
    let (left, top) = (at(x0, width).min(width - 1), at(y0, height).min(height - 1));
    [
        left,
        top,
        at(x1, width).max(left + 1),
        at(y1, height).max(top + 1),
    ]
}

pub fn focus(point: Option<[f32; 2]>, crop: [[f32; 2]; 2], mode: FocusMode) -> Focus {
    match mode {
        FocusMode::Hold => return Focus::Hold,
        FocusMode::Manual(position) => return Focus::At(position),
        FocusMode::Auto => {}
    }
    if let Some([x, y]) = point {
        let [[x0, y0], [x1, y1]] = crop;
        return Focus::Auto {
            at: (
                (1.0 - (y - y0) / (y1 - y0)).clamp(0.0, 1.0_f32.next_down()),
                ((x - x0) / (x1 - x0)).clamp(0.0, 1.0_f32.next_down()),
            ),
            color: None,
        };
    }
    Focus::default()
}

/// A small optical-resolution scan around the selected point, bounded by the
/// detected frame. Close to an edge, shift the scan rather than moving focus.
pub fn focus_patch(frame: Rect, point: Option<[f32; 2]>) -> Option<FocusPatch> {
    const SIDE: u32 = 384;

    fn axis(start: u32, end: u32, fraction: f32) -> Option<(u32, u32, f32)> {
        let extent = end.checked_sub(start)?;
        if extent == 0 {
            return None;
        }
        let size = extent.min(SIDE);
        let target = start + ((extent as f32 * fraction.clamp(0.0, 1.0)) as u32).min(extent - 1);
        let low = target.saturating_sub(size / 2).clamp(start, end - size);
        // The centre of the requested pixel avoids rounding to the prior
        // pixel in Session::focus_frame's fraction-to-address conversion.
        Some((
            low,
            low + size,
            (target - low) as f32 / size as f32 + 0.5 / size as f32,
        ))
    }

    let [x, y] = point.unwrap_or([0.5; 2]);
    let (top, bottom, feed) = axis(frame.top, frame.bottom, x)?;
    let (left, right, sensor) = axis(frame.left, frame.right, 1.0 - y)?;
    Some(FocusPatch {
        rect: Rect {
            top,
            bottom,
            left,
            right,
        },
        point: [feed, 1.0 - sensor],
    })
}

pub(crate) fn display_gamma() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let gamma = OutputGamma::new(2.2).expect("positive gamma");
        (0..=u16::MAX).map(|value| gamma.encode_8(value)).collect()
    })
}

fn full_range(sample: u16, bits: u8) -> u16 {
    if bits == 16 {
        sample
    } else {
        let max = (1_u32 << bits) - 1;
        (u32::from(sample).min(max) * 65535 / max) as u16
    }
}

fn rgb_at(image: &Image<'_>, index: usize) -> [u16; 3] {
    match image.colors.as_slice() {
        [r, g, b, ..] => [r[index], g[index], b[index]],
        [gray, ..] => [gray[index]; 3],
        [] => [0; 3],
    }
}

fn render(
    [width, height]: [usize; 2],
    samples: impl IntoIterator<Item = [u16; 3]>,
    bits: u8,
) -> ColorImage {
    let gamma = display_gamma();
    let encode = |sample| gamma[usize::from(full_range(sample, bits))];
    let pixels = samples
        .into_iter()
        .map(|[r, g, b]| egui::Color32::from_rgb(encode(r), encode(g), encode(b)))
        .collect();
    ColorImage::new([width, height], pixels)
}

pub fn image_region(image: &Image<'_>, x: Range<usize>, y: Range<usize>) -> ColorImage {
    let shape = [x.len(), y.len()];
    render(shape, region_samples(image, x, y), image.bits)
}

fn region_samples<'a>(
    image: &'a Image<'_>,
    x: Range<usize>,
    y: Range<usize>,
) -> impl Iterator<Item = [u16; 3]> + 'a {
    y.flat_map(move |row| {
        x.clone()
            .map(move |col| rgb_at(image, row * image.stride + col))
    })
}

/// These views use the same linear RGB. The Nikon table applies before display
/// gamma and before the display gain used to match the negative filmstrip.
pub fn frame_rgb(image: &Image<'_>, inversion: Option<&NegativeInversion>) -> Rgb {
    let shape = [image.cols, image.rows];
    let positive = inversion.map(|inversion| {
        debug_assert_eq!(image.bits, 16);
        let gamma = display_gamma();
        let [red, green, blue] = inversion.tables().map(|table| {
            table
                .iter()
                .map(|&value| gamma[usize::from(value)])
                .collect::<Vec<_>>()
        });
        let pixels = region_samples(image, 0..image.cols, 0..image.rows)
            .map(|[r, g, b]| {
                egui::Color32::from_rgb(
                    red[usize::from(r)],
                    green[usize::from(g)],
                    blue[usize::from(b)],
                )
            })
            .collect();
        ColorImage::new(shape, pixels)
    });
    Rgb {
        changes: None,
        image: image_region(image, 0..image.cols, 0..image.rows),
        positive,
    }
}

pub fn infrared([w, h]: [usize; 2], samples: impl IntoIterator<Item = u16>) -> ColorImage {
    let gray: Vec<_> = samples
        .into_iter()
        .map(|value| (value >> 8) as u8)
        .collect();
    ColorImage::from_gray([w, h], &gray)
}

pub fn from_scan(image: &Image<'_>, inversion: Option<&NegativeInversion>) -> Planes {
    let Rgb {
        image: rgb,
        positive,
        ..
    } = frame_rgb(image, inversion);
    let ir = (!image.ir.is_empty()).then(|| {
        infrared(
            rgb.resolution(),
            image
                .ir
                .chunks_exact(image.stride)
                .take(image.rows)
                .flat_map(|row| row[..image.cols].iter().copied()),
        )
    });
    Planes {
        rgb,
        ir,
        positive,
        histogram: None,
    }
}

/// Match the on-screen frame to the whole-strip image. The two passes meter
/// the LEDs differently. Compare the same interior area in both rasters.
pub fn match_negative_preview(
    image: &ColorImage,
    strip_frame: &ColorImage,
    columns: usize,
) -> Option<PreviewGain> {
    match_gain(image.resolution(), strip_frame, columns, |x, y| {
        image.pixels()[y * image.resolution()[0] + x].to_array()
    })
}

fn live_step(image: &Image<'_>) -> usize {
    image.stride.max(image.rows).div_ceil(768).max(1)
}

/// Sample only the points needed for the gain estimate, on the same grid
/// as the live RGB texture. This avoids rebuilding an entire preview.
pub fn live_gain(image: &Image<'_>, strip_frame: &ColorImage) -> Option<PreviewGain> {
    let step = live_step(image);
    let size = [image.stride.div_ceil(step), image.rows.div_ceil(step)];
    let gamma = display_gamma();
    match_gain(size, strip_frame, image.cols.div_ceil(step), |x, y| {
        let pixel = rgb_at(image, (y * image.stride + x) * step);
        let [r, g, b] = pixel.map(|v| gamma[full_range(v, image.bits) as usize]);
        [r, g, b, 255]
    })
}

fn match_gain(
    [width, height]: [usize; 2],
    strip_frame: &ColorImage,
    columns: usize,
    sample: impl Fn(usize, usize) -> [u8; 4],
) -> Option<PreviewGain> {
    let [ref_width, ref_height] = strip_frame.resolution();
    if columns < width.div_ceil(5) || width == 0 || height == 0 || ref_width == 0 || ref_height == 0
    {
        return None;
    }
    let left = width / 9;
    let right = columns.min(width - left);
    let mut ratios = [Vec::new(), Vec::new(), Vec::new()];
    for y in (height / 8..height - height / 8).step_by((height / 28).max(1)) {
        for x in (left..right).step_by((width / 32).max(1)) {
            let source = sample(x, y);
            let reference = strip_frame.pixels()
                [(y * ref_height / height) * ref_width + x * ref_width / width]
                .to_array();
            for channel in 0..3 {
                if (16..=245).contains(&source[channel]) && (10..=245).contains(&reference[channel])
                {
                    ratios[channel]
                        .push(f32::from(reference[channel]) / f32::from(source[channel]));
                }
            }
        }
    }
    let mut gains = [1.0; 3];
    for (gain, samples) in gains.iter_mut().zip(&mut ratios) {
        if samples.len() < 8 {
            return None;
        }
        let median = samples.len() / 2;
        let (_, value, _) = samples.select_nth_unstable_by(median, f32::total_cmp);
        *gain = value.clamp(0.4, 2.5);
    }
    PreviewGain::new(gains)
}

pub fn apply_display_gain(image: &mut ColorImage, gain: PreviewGain) {
    for pixel in image.pixels_mut() {
        if *pixel == egui::Color32::TRANSPARENT {
            continue;
        }
        let [r, g, b] = gain.apply([pixel.r(), pixel.g(), pixel.b()]);
        *pixel = egui::Color32::from_rgb(r, g, b);
    }
}

pub fn open_scan(path: &Path) -> Result<OpenedScan> {
    load_scan(path, true)
}

fn load_scan(path: &Path, analyse: bool) -> Result<OpenedScan> {
    let tiff = raw_tiff::is_tiff(path);
    let (master, info, scan_version) = if tiff {
        // Unsupported infrared layouts can still be inspected in the TIFF viewer.
        match raw_tiff::Source::open(path).and_then(|source| source.read(None)) {
            Ok((scan, version)) => (scan, hdri::CaptureInfo::default(), version),
            Err(_) => return open_tiff(path),
        }
    } else {
        read_dng(path, None)?
    };
    let preview_gain = info.preview_gain;
    let saved_ice = Mode::saved(&master, info);
    let target = master
        .metadata
        .as_ref()
        .and_then(|m| Target::read(path, m.crop, saved_ice).ok());
    let can_export_tiff = target.is_some_and(|t| t.version.is_none());
    let hybrid = Mode::supports_hybrid(&master);
    let inversion = master
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.film == Film::Negative)
        .then(NegativeInversion::scanner_default);
    let image = master_image(&master);
    let mut planes = from_scan(&image, inversion);
    planes.histogram = crate::histogram::Histogram::read(&image);
    let comparison = if info.multi_exposure.is_some() {
        let file = File::open(path)?;
        ensure!(
            ScanVersion::read(&file)? == scan_version,
            "The master changed. Open it again to continue."
        );
        let mut decoder = Decoder::new(BufReader::new(file))?;
        hdri::ExposurePreview::read(&mut decoder, planes.rgb.resolution(), false).map(|data| {
            Box::new(crate::exposure_view::Prepared::new(
                data,
                &planes.rgb,
                preview_gain,
            ))
        })
    } else {
        None
    };
    if master.metadata.is_none() {
        planes.positive = negative::ImportedNegative::fit(&image).map(|fit| fit.render(&image));
    }
    if let Some(gain) = preview_gain {
        apply_display_gain(&mut planes.rgb, gain);
    }
    Ok(OpenedScan {
        comparison,
        planes,
        preview_gain,
        can_export_tiff,
        format: if master.metadata.is_some() {
            ScanFormat::NkscanDng
        } else if tiff {
            ScanFormat::RgbiTiff
        } else {
            ScanFormat::SilverFastDng
        },
        bits: 16,
        dpi: (master.dpi > 0).then_some(master.dpi),
        tiff_crop: master.metadata.as_ref().map(|metadata| metadata.crop),
        saved_tiff: master.metadata.as_ref().map(|metadata| SavedTiffSettings {
            focus_position: info.focus_position,
            readout: info.readout,
            film: metadata.film,
            crop: metadata.crop,
            target,
            hybrid,
            multi_exposure: info.multi_exposure,
            ice: saved_ice,
            gamma: metadata.gamma,
        }),
        nkscan_ice: master
            .metadata
            .as_ref()
            .filter(|metadata| {
                metadata.film.ls5000_ice_warning().is_none() && !master.ir.is_empty()
            })
            .map(|_| {
                target
                    .and_then(|t| t.mode)
                    .filter(|mode| *mode != Mode::Hybrid || hybrid)
                    .or(saved_ice)
                    .unwrap_or(Mode::Normal)
            }),
        streaks: if analyse {
            crate::streaks::from_master(&master)
        } else {
            None
        },
        scan_version: Some(scan_version),
    })
}

pub(crate) fn read_dng(
    path: &Path,
    expected: Option<ScanVersion>,
) -> Result<(hdri::Scan, hdri::CaptureInfo, ScanVersion)> {
    let file = File::open(path)?;
    let version = ScanVersion::read(&file)?;
    let changed = "The master changed. Open it again to continue.";
    ensure!(expected.is_none_or(|expected| expected == version), changed);
    let (master, info) = hdri::read_with_capture_info(BufReader::new(&file))?;
    ensure!(ScanVersion::read(&file)? == version, changed);
    Ok((master, info, version))
}

pub fn review_ice(path: &Path, mode: IceReview, expected: ScanVersion) -> Result<Rgb> {
    let (mut master, gain) = if raw_tiff::is_tiff(path) {
        let IceReview::Imported(_, quality, dpi) = mode else {
            bail!("Choose a film type for this TIFF");
        };
        ensure!(quality != Mode::Hybrid, "Hybrid requires a DNG");
        (
            raw_tiff::Input {
                version: expected,
                dpi,
            }
            .read(path)?,
            None,
        )
    } else {
        let (scan, info, _) = read_dng(path, Some(expected))?;
        (scan, info.preview_gain)
    };
    let film = match (mode, &master.metadata) {
        (IceReview::Nkscan(_), Some(metadata)) => metadata.film,
        (IceReview::Imported(film, _, _), None) => film,
        _ => bail!("The master changed. Open it again before previewing Digital ICE."),
    };
    let imported = if film == Film::Negative && master.metadata.is_none() {
        negative::ImportedNegative::fit(&master_image(&master))
    } else {
        None
    };
    let changes = mode.quality().process(&mut master, film, true)?;
    let image = master_image(&master);
    let inversion = (film == Film::Negative && master.metadata.is_some())
        .then(NegativeInversion::scanner_default);
    let mut rgb = frame_rgb(&image, inversion);
    rgb.changes = changes;
    if let Some(fit) = imported {
        rgb.positive = Some(fit.render(&image));
    }
    if let Some(gain) = gain {
        apply_display_gain(&mut rgb.image, gain);
    }
    Ok(rgb)
}

pub(crate) fn master_image(master: &hdri::Scan) -> Image<'_> {
    let (cols, rows) = master.dimensions;
    Image {
        colors: master.rgb.iter().map(Vec::as_slice).collect(),
        ir: &master.ir,
        rows: rows as usize,
        cols: cols as usize,
        stride: cols as usize,
        bits: 16,
    }
}

/// A horizontal slice of the live display. Unread scanner memory is never
/// sampled, even when the decoder reuses buffers for a second metering pass.
pub struct LivePatch {
    pub planes: Planes,
    pub left: usize,
    pub width: usize,
    pub decoded: usize,
    pub total: usize,
}

pub fn live_patch(
    image: &Image<'_>,
    left: usize,
    inversion: Option<&NegativeInversion>,
) -> Option<LivePatch> {
    if image.rows == 0 || image.cols == 0 {
        return None;
    }
    let step = live_step(image);
    let width = image.stride.div_ceil(step);
    // Reserve the last display column for the final sample. Otherwise a
    // partial chunk can round up to 100% and suppress the last update.
    let end = if image.cols == image.stride {
        width
    } else {
        image.cols.div_ceil(step).min(width - 1)
    };
    if left >= end {
        return None;
    }
    let shape = [end - left, image.rows.div_ceil(step)];
    let mut rgb = Vec::with_capacity(shape[0] * shape[1]);
    let mut ir = (!image.ir.is_empty()).then(|| Vec::with_capacity(rgb.capacity()));
    let mut positive = inversion.map(|_| Vec::with_capacity(rgb.capacity()));
    let gamma = display_gamma();
    let linear = |sample| full_range(sample, image.bits);
    let display = |samples: [u16; 3]| {
        let [r, g, b] = samples.map(|s| gamma[s as usize]);
        egui::Color32::from_rgb(r, g, b)
    };
    for y in (0..image.rows).step_by(step) {
        for x in left..end {
            let i = y * image.stride + x * step;
            let sample = rgb_at(image, i).map(linear);
            rgb.push(display(sample));
            if let (Some(dst), Some(curve)) = (&mut positive, inversion) {
                dst.push(display(curve.convert(sample)));
            }
            if let Some(dst) = &mut ir {
                dst.push(egui::Color32::from_gray((linear(image.ir[i]) >> 8) as u8));
            }
        }
    }
    let image_data = |pixels| ColorImage::new(shape, pixels);
    Some(LivePatch {
        planes: Planes {
            histogram: None,
            rgb: image_data(rgb),
            ir: ir.map(image_data),
            positive: positive.map(image_data),
        },
        left,
        width,
        decoded: image.cols,
        total: image.stride,
    })
}

fn open_tiff(path: &Path) -> Result<OpenedScan> {
    // Allow full 6 × 9 cm scans at 4000 dpi while keeping a finite ceiling.
    let mut limits = tiff::decoder::Limits::default();
    limits.decoding_buffer_size = 896 * 1024 * 1024;
    let mut decoder = Decoder::new(BufReader::new(File::open(path)?))?.with_limits(limits);
    let mut scan = read_tiff_image(&mut decoder)?;
    let shape = scan.planes.rgb.resolution();
    if scan.planes.ir.is_none() && decoder.colortype()?.num_samples() >= 3 {
        // Reviewing the first page still works if an auxiliary TIFF page is unreadable.
        scan.planes.ir = embedded_tiff_mask(&mut decoder, shape).ok().flatten();
    }
    if scan.planes.ir.is_none() {
        scan.planes.ir = raw_tiff::sidecar(path).and_then(|name| {
            let source = File::open(name).ok()?;
            let mut sidecar = Decoder::new(BufReader::new(source)).ok()?;
            let rgb = read_tiff_image(&mut sidecar).ok()?.planes.rgb;
            (rgb.resolution() == shape).then_some(rgb)
        });
    }
    if scan.planes.ir.is_some() {
        scan.format = ScanFormat::Tiff;
    }
    Ok(scan)
}

fn embedded_tiff_mask(
    decoder: &mut Decoder<BufReader<File>>,
    [width, height]: [usize; 2],
) -> Result<Option<ColorImage>> {
    let mut mask = None;
    while decoder.more_images() {
        decoder.next_image()?;
        let subfile = decoder
            .find_tag_unsigned::<u32>(Tag::NewSubfileType)?
            .unwrap_or(0);
        if subfile & 4 != 0
            && decoder.dimensions()? == (width as u32, height as u32)
            && matches!(decoder.colortype(), Ok(ColorType::Gray(8 | 16)))
        {
            ensure!(mask.is_none(), "More than one matching infrared page");
            mask = Some(read_tiff_image(decoder)?.planes.rgb);
        }
    }
    Ok(mask)
}

pub fn thumbnail(image: &Image<'_>, bounds: egui::Rect) -> Option<ColorImage> {
    let sample =
        |fraction: f32, length: usize| ((fraction * length as f32).round() as usize).min(length);
    let x0 = sample(bounds.min.x, image.cols);
    let x1 = sample(bounds.max.x, image.cols);
    let y0 = sample(bounds.min.y, image.rows);
    let y1 = sample(bounds.max.y, image.rows);
    (x1 > x0 && y1 > y0).then(|| image_region(image, x0..x1, y0..y1))
}

/// Place the optical frame edges within the strip image. Keep fractional
/// thumbnail pixels so an adjustment moves the overlay even between samples.
pub fn strip_bounds(
    discovery: &Discovery,
    image: &Image<'_>,
    frame: Rect,
    shifted: Rect,
) -> Option<egui::Rect> {
    let columns = discovery.column_addresses.as_ref()?.get(..image.cols)?;
    let rows = discovery.row_addresses.as_ref()?.get(..image.rows)?;
    if columns.len() < 2 || rows.len() < 2 {
        return None;
    }
    let x = |original: u32, edge: u32| {
        if let Some(pitch) = discovery.strip_sample_pitch() {
            // Project each edge separately. A fine move can also change the width.
            let delta = (i64::from(edge) - i64::from(original)) as f32;
            (strip_edge(columns, original, false) + delta / pitch as f32 / columns.len() as f32)
                .clamp(0.0, 1.0)
        } else {
            strip_edge(columns, edge, false)
        }
    };
    let bounds = egui::Rect::from_min_max(
        egui::pos2(
            x(frame.top, shifted.top),
            strip_edge(rows, frame.right, true),
        ),
        egui::pos2(
            x(frame.bottom, shifted.bottom),
            strip_edge(rows, frame.left, true),
        ),
    );
    bounds.is_positive().then_some(bounds)
}

fn strip_edge(addresses: &[u32], address: u32, reversed: bool) -> f32 {
    let index = addresses.partition_point(|&edge| {
        if reversed {
            edge > address
        } else {
            edge < address
        }
    });
    if index == 0 {
        return 0.0;
    }
    let before = index - 1;
    let pitch = if let Some(&next) = addresses.get(index) {
        next.abs_diff(addresses[before])
    } else {
        addresses[before].abs_diff(addresses[before - 1])
    };
    let fraction = address.abs_diff(addresses[before]) as f32 / pitch.max(1) as f32;
    ((before as f32 + fraction) / addresses.len() as f32).min(1.0)
}

fn tiff_dpi(decoder: &mut Decoder<BufReader<File>>) -> Option<u32> {
    match (
        decoder.find_tag_unsigned::<u16>(Tag::ResolutionUnit),
        decoder.find_tag(Tag::XResolution),
        decoder.find_tag(Tag::YResolution),
    ) {
        (
            Ok(Some(unit @ (2 | 3))),
            Ok(Some(Value::Rational(x, dx))),
            Ok(Some(Value::Rational(y, dy))),
        ) if dx != 0
            && dy != 0
            && x != 0
            && u64::from(x) * u64::from(dy) == u64::from(y) * u64::from(dx) =>
        {
            let scale = if unit == 3 { 2.54 } else { 1.0 };
            Some((scale * f64::from(x) / f64::from(dx)).round() as u32)
        }
        _ => None,
    }
}

fn read_tiff_image(decoder: &mut Decoder<BufReader<File>>) -> Result<OpenedScan> {
    let (width, height) = decoder.dimensions()?;
    let (width, height) = (width as usize, height as usize);
    let color = decoder.colortype()?;
    let channels: usize = match color {
        ColorType::Gray(_) => 1,
        ColorType::GrayA(_) => 2,
        ColorType::RGB(_) => 3,
        ColorType::RGBA(_) => 4,
        _ => bail!("Open an RGB or grayscale TIFF"),
    };
    ensure!(
        matches!(color.bit_depth(), 8 | 16),
        "Open an 8- or 16-bit TIFF"
    );
    let rgbi = raw_tiff::vuescan_rgbi(decoder)?;
    let preview = if color == ColorType::RGB(16) && !rgbi {
        decoder
            .get_tag_ascii_string(Tag::ImageDescription)
            .ok()
            .and_then(|description| TiffPreview::from_description(&description))
    } else {
        None
    };
    let linear_to_display = preview
        .filter(|preview| preview.gamma == TiffGamma::Linear)
        .and_then(|_| OutputGamma::new(2.2));
    let interleaved = decoder
        .find_tag_unsigned(Tag::PlanarConfiguration)?
        .unwrap_or(1u16)
        == 1;
    let needs_all_samples = rgbi && channels == 3 && interleaved;
    let ir_in_decoder = rgbi && !needs_all_samples;
    let size = [width, height];
    let pixel_count = width
        .checked_mul(height)
        .context("TIFF dimensions are too large")?;
    let shape = |read: &dyn Fn(usize) -> u8, planes: usize| {
        let planar = planes > 1;
        let sample = |pixel, channel| {
            read(if planar {
                channel * pixel_count + pixel
            } else {
                pixel * channels + channel
            })
        };
        let pixels = (0..pixel_count)
            .map(|pixel| {
                if channels < 3 {
                    egui::Color32::from_gray(sample(pixel, 0))
                } else {
                    egui::Color32::from_rgb(sample(pixel, 0), sample(pixel, 1), sample(pixel, 2))
                }
            })
            .collect();
        Planes {
            histogram: None,
            rgb: ColorImage::new(size, pixels),
            positive: None,
            ir: ir_in_decoder.then(|| {
                let grays: Vec<_> = (0..pixel_count).map(|pixel| sample(pixel, 3)).collect();
                ColorImage::from_gray(size, &grays)
            }),
        }
    };
    let dpi = tiff_dpi(decoder);
    // The TIFF decoder drops unspecified extra samples from interleaved RGB.
    if needs_all_samples && let Ok([red, green, blue, ir]) = hdri::read_rgbi(decoder) {
        let pixels = (0..pixel_count)
            .map(|i| {
                egui::Color32::from_rgb(
                    (red[i] >> 8) as u8,
                    (green[i] >> 8) as u8,
                    (blue[i] >> 8) as u8,
                )
            })
            .collect();
        return Ok(OpenedScan {
            comparison: None,
            planes: Planes {
                histogram: None,
                rgb: ColorImage::new(size, pixels),
                positive: None,
                ir: Some(infrared(size, ir)),
            },
            preview_gain: None,
            can_export_tiff: false,
            format: ScanFormat::Tiff,
            bits: 16,
            dpi,
            tiff_crop: None,
            saved_tiff: None,
            nkscan_ice: None,
            streaks: None,
            scan_version: None,
        });
    }
    let mut data = DecodingResult::U8(Vec::new());
    let layout = decoder.read_image_to_buffer(&mut data)?;
    let required = if ir_in_decoder { 4 } else { channels };
    ensure!(
        (layout.planes == 1 || layout.planes >= required)
            && data.as_buffer(0).as_bytes().len() == layout.complete_len,
        "Could not read all of the TIFF colour planes"
    );
    let expected = pixel_count
        .checked_mul(required)
        .context("TIFF dimensions are too large")?;
    let (mut planes, bits) = match data {
        DecodingResult::U8(data) if data.len() >= expected => {
            (shape(&|i| data[i], layout.planes), 8)
        }
        DecodingResult::U16(data) if data.len() >= expected => {
            let planes = match linear_to_display {
                Some(curve) => shape(&|i| curve.encode_8(data[i]), layout.planes),
                None => shape(&|i| (data[i] >> 8) as u8, layout.planes),
            };
            (planes, 16)
        }
        _ => bail!("Open an 8- or 16-bit TIFF"),
    };
    let preview_gain = preview.and_then(|preview| preview.gain);
    let comparison = preview
        .and_then(|_| hdri::ExposurePreview::read(decoder, size, true))
        .map(|data| {
            Box::new(crate::exposure_view::Prepared::new(
                data,
                &planes.rgb,
                preview_gain,
            ))
        });
    if let Some(gain) = preview_gain {
        apply_display_gain(&mut planes.rgb, gain);
    }
    Ok(OpenedScan {
        comparison,
        planes,
        preview_gain,
        can_export_tiff: false,
        format: if needs_all_samples {
            ScanFormat::TiffUnreadableInfrared
        } else {
            ScanFormat::Tiff
        },
        bits,
        dpi,
        tiff_crop: None,
        saved_tiff: None,
        nkscan_ice: None,
        streaks: None,
        scan_version: None,
    })
}

#[cfg(test)]
mod tests;
