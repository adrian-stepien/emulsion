//! Acquisition and analysis of the LS-5000's RGBI frame preview and prescan.

use crate::{
    dust,
    error::Error,
    protocol::{
        caps::{Capabilities, film::FilmFormat},
        data::Rect,
        decode::{Image, Samples},
        model::Model,
        window::{Channel, Flags, Window, deepest_depth},
    },
    scan::{
        analog_gain::{exposure_word, scale},
        autoexpose::Exposures,
        clean::prescan_axis,
        meter::{
            MAX_EXPOSURE, Metering, negative, prescan_divisor,
            slide::{Prescan, PrescanDecision, Region, SlideMeter},
        },
        pass::{PartialPass, Pass, Progress, RGB, rgb_indices},
        profile::Film,
        window::{Recipe, reachable_blocks},
    },
    session::Session,
};
use rayon::prelude::*;
use std::{ops::ControlFlow, time::Duration};

pub use negative::NegativeInversion;

const RGBI: [Channel; 4] = [RGB[0], RGB[1], RGB[2], Channel::Infrared];
const TIMEOUT: Duration = Duration::from_secs(300);
const PREVIEW_PIXEL_LIMIT: u64 = 0x80000;

/// The reduced RGBI raster and the metering results for this frame.
pub struct FramePreview {
    /// Exposures for the main scan, in scanner units.
    pub exposures: Exposures,
    /// The measured red black point, on the 16-bit scale.
    pub red_black: u16,
    film: Film,
    frame: Rect,
    reference: [u32; 4],
    raster: Raster,
    ice_raster: Option<Raster>,
    negative: Option<Box<negative::InversionFit>>,
}

/// A preview from the LS-5000 slide workflow.
pub type SlidePreview = FramePreview;

#[derive(Default)]
pub(crate) struct NegativeFits(Vec<NegativeRecord>);

struct NegativeRecord {
    frame: Rect,
    exposures: [u32; 3],
    inversion: NegativeInversion,
}

#[derive(PartialEq)]
pub(crate) struct IceScanSettings {
    film: Film,
    exposures: [u32; 4],
    samples: u8,
    gains: [f64; 3],
}

impl IceScanSettings {
    pub(crate) fn new(
        film: Film,
        exposures: &Exposures,
        samples: u8,
        gains: [f64; 3],
    ) -> Option<Self> {
        let [r, g, b, ir] = RGBI.map(|c| exposures.get(c));
        let exposures = [r?, g?, b?, ir?];
        (!exposures.contains(&0)).then_some(Self {
            film,
            exposures,
            samples,
            gains,
        })
    }
}

#[derive(Default)]
pub(crate) struct IceCalibrations(Vec<(Rect, IceScanSettings, dust::Calibration)>);

impl IceCalibrations {
    pub(crate) fn reuse(
        &mut self,
        frame: Rect,
        settings: &IceScanSettings,
    ) -> Option<dust::Calibration> {
        let i = self.0.iter().position(|(saved, _, _)| *saved == frame)?;
        if self.0[i].1 == *settings {
            return Some(self.0[i].2.clone());
        }
        self.0.swap_remove(i);
        None
    }

    pub(crate) fn save(
        &mut self,
        frame: Rect,
        settings: IceScanSettings,
        calibration: dust::Calibration,
    ) {
        self.forget(frame);
        self.0.push((frame, settings, calibration));
    }

    pub(crate) fn forget(&mut self, frame: Rect) {
        self.0.retain(|(saved, _, _)| *saved != frame);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

impl NegativeFits {
    pub(crate) fn save(
        &mut self,
        frame: Rect,
        exposures: &Exposures,
        inversion: NegativeInversion,
    ) {
        let Some(exposures) = Self::rgb_exposures(exposures) else {
            return;
        };
        self.forget(frame);
        self.0.push(NegativeRecord {
            frame,
            exposures,
            inversion,
        });
    }

    pub(crate) fn get(&self, frame: Rect, exposures: &Exposures) -> Option<&NegativeInversion> {
        let exposures = Self::rgb_exposures(exposures)?;
        // Nikon uses the frame fit first, then the most recent fit for the strip.
        // An explicit Rust exposure override may differ from the fitted values.
        let matches = |record: &&NegativeRecord| record.exposures == exposures;
        self.0
            .iter()
            .find(|record| record.frame == frame)
            .filter(matches)
            .or_else(|| self.0.last().filter(matches))
            .map(|record| &record.inversion)
    }

    pub(crate) fn forget(&mut self, frame: Rect) {
        self.0.retain(|record| record.frame != frame);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    fn rgb_exposures(exposures: &Exposures) -> Option<[u32; 3]> {
        let [r, g, b] = RGB.map(|channel| exposures.get(channel));
        Some([r?, g?, b?])
    }
}

impl FramePreview {
    /// The scanner coordinates covered by the prescan.
    pub fn frame(&self) -> Rect {
        self.frame
    }

    /// The 16-bit metering raster in the same row-major orientation as a
    /// full scan. Pixels contain red, green, blue and infrared in that order.
    /// The dimensions are (columns, rows).
    pub fn rgbi(&self) -> ((usize, usize), impl Iterator<Item = [u16; 4]> + '_) {
        let (cols, rows) = (self.raster.rows, self.raster.cols);
        ((cols, rows), self.raster.host_pixels())
    }

    pub(crate) fn covers(&self, frame: Rect, film: Film) -> bool {
        self.film == film && contains(self.frame, frame)
    }

    pub(crate) async fn scan_exposures(
        &self,
        session: &mut Session,
        infrared: bool,
    ) -> Result<Exposures, Error> {
        let mut exposures = Exposures::default();
        for (channel, startup) in RGBI.into_iter().zip(self.reference) {
            if channel == Channel::Infrared && !infrared {
                continue;
            }
            let fitted = self.exposures.get(channel).unwrap_or_default();
            let ratio = f64::from(fitted) / f64::from(startup);
            let current = session.white_balance(channel).await?;
            exposures.set(channel, exposure_word(current, ratio).min(MAX_EXPOSURE));
        }
        Ok(exposures)
    }

    /// Build the fitted Nikon inversion tables for a colour-negative preview.
    /// These tables use the exposure recorded by the preview.
    pub fn negative_inversion(&self) -> Option<NegativeInversion> {
        Some(self.negative.as_ref()?.inversion())
    }

    /// Measure Digital ICE calibration from the prescan at neutral Analog Gain.
    pub fn ice_calibration(&self) -> Option<dust::Calibration> {
        self.ice_calibration_with_gain(1.0)
    }

    pub(crate) fn ice_calibration_with_gain(&self, red_gain: f64) -> Option<dust::Calibration> {
        self.ice_raster
            .as_ref()
            .unwrap_or(&self.raster)
            .ice_calibration(self.film, red_gain)
    }
}

impl Raster {
    fn ice_calibration(&self, film: Film, red_gain: f64) -> Option<dust::Calibration> {
        let (red, infrared): (Vec<_>, Vec<_>) = self
            .pixels
            .iter()
            .map(|&[red, _, _, infrared]| (scale(red, red_gain), infrared))
            .unzip();
        dust::calibrate_ls5000(
            &dust::Prescan {
                red: &red,
                ir: &infrared,
                rows: self.rows,
                cols: self.cols,
            },
            film,
        )
    }
}

/// Select the full-frame prescan for Nikon's two-acquisition recipe.
pub(crate) fn separate_prescan(
    session: &Session,
    recipe: &Recipe,
    frame: Rect,
    metering: &Metering,
    locked: Option<&Exposures>,
) -> Option<Rect> {
    let caps = session.capabilities();
    let full = ice_frame(session, recipe, frame, metering)?;
    if let Some(locked) = locked {
        // Both physical passes can use the same four exposure terms.
        if !RGBI
            .into_iter()
            .all(|c| locked.get(c).is_some_and(|v| v > 0))
        {
            return None;
        }
    } else if metering.percentile != 1.0
        || metering.lock_white_balance != Metering::locks_white_balance(metering.film)
        || caps
            .adapter
            .as_deref()
            .and_then(Region::for_adapter)
            .is_none()
    {
        return None;
    }
    (full != frame
        || !fits_preview(caps.address.x_axis.optical_dpi, recipe.dpi, frame)
        || recipe.samples > 1)
        .then_some(full)
}

pub(crate) fn fits_preview(optical_dpi: u16, dpi: u16, frame: Rect) -> bool {
    if dpi == 0 || dpi > optical_dpi {
        return false;
    }
    let pitch = u64::from(optical_dpi / dpi);
    let width = u64::from(frame.right.saturating_sub(frame.left)) / pitch;
    let height = u64::from(frame.bottom.saturating_sub(frame.top));
    width * height / pitch <= PREVIEW_PIXEL_LIMIT
}

/// The normal LS-5000 preview resolution. The optional scan resolution is
/// used for an uncropped frame when Nikon's preview buffer can hold it.
pub fn preview_dpi(caps: &Capabilities, frame: Rect, crop: Rect, scan_dpi: Option<u16>) -> u16 {
    let ladder = caps.address.x_axis.dpi_range;
    if caps.identity.model() != Some(Model::Ls5000) {
        return ladder.start;
    }
    let optical = caps.address.x_axis.optical_dpi;
    let reduced = (optical / prescan_divisor(caps)).max(ladder.start);
    scan_dpi
        .filter(|&dpi| {
            dpi > reduced
                && ladder.contains(&dpi)
                && crop == frame
                && fits_preview(optical, dpi, frame)
        })
        .unwrap_or(reduced)
}

/// The physical frame a separate ICE calibration measures.
pub(crate) fn ice_frame(
    session: &Session,
    recipe: &Recipe,
    frame: Rect,
    metering: &Metering,
) -> Option<Rect> {
    let caps = session.capabilities();
    let optical = caps.address.x_axis.optical_dpi;
    if caps.identity.model() != Some(Model::Ls5000)
        || !recipe.infrared
        || metering.film == Film::MonochromeNegative
        || deepest_depth(caps.set_window.depth) != Some(16)
        || recipe.dpi <= optical / prescan_divisor(caps)
        || recipe.dpi > optical
    {
        return None;
    }
    containing_frame(session, frame, metering)
}

pub(crate) fn containing_frame(
    session: &Session,
    frame: Rect,
    metering: &Metering,
) -> Option<Rect> {
    if let Some(table) = session.frames() {
        return table.holding(frame);
    }
    let caps = session.capabilities();
    let format = metering
        .format
        .or_else(|| FilmFormat::resolve(None, caps).ok())?;
    let table = session.frames_type2()?;
    let x = &caps.address.x_axis;
    let length = reachable_blocks(caps, format.height_dots(caps.address.y_axis.optical_dpi));
    table
        .frames
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            session
                .type2_strip_frame(index)
                .unwrap_or_else(|| entry.rect(x.address_range.start, x.boundary, length))
        })
        .filter(|&candidate| contains(candidate, frame))
        .max_by_key(|candidate| candidate.top)
}

fn contains(full: Rect, crop: Rect) -> bool {
    full.left <= crop.left
        && full.top <= crop.top
        && crop.right <= full.right
        && crop.bottom <= full.bottom
}

fn prescan_recipe(caps: &Capabilities, samples: u8) -> Recipe {
    let dpi = caps.address.x_axis.optical_dpi / prescan_divisor(caps);
    Recipe::new(caps, Some(dpi), samples, true, true)
}

fn preview_windows(
    caps: &Capabilities,
    frame: Rect,
    recipe: &Recipe,
) -> Result<Vec<Window>, Error> {
    let windows = recipe.windows(caps, frame)?;
    if windows.len() != 4 || windows.iter().any(|w| w.bpp != 16) {
        return Err(unsupported(
            "the prescan requires four 16-bit scanner channels",
        ));
    }
    Ok(windows)
}

/// Capture the full-frame phase-2 image at the same exposures and sample
/// count as the main pass when metering is off.
pub(crate) async fn locked_calibration_with(
    session: &mut Session,
    frame: Rect,
    film: Film,
    exposures: &Exposures,
    samples_per_line: u8,
    red_gain: f64,
    on: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<dust::Calibration, Error> {
    let caps = session.capabilities();
    let mut windows = preview_windows(caps, frame, &prescan_recipe(caps, samples_per_line))?;
    set_film_polarity(&mut windows, film);
    exposures.apply(&mut windows);
    let mut samples = Samples::default();
    let pass = session
        .scan_pass_with(&windows, TIMEOUT, &mut samples, on)
        .await?;
    Raster::from_pass(&pass, &samples)?
        .ice_calibration(film, red_gain)
        .ok_or_else(|| unsupported("the LS-5000 prescan could not be calibrated"))
}

pub(crate) fn set_film_polarity(windows: &mut [Window], film: Film) {
    for window in windows {
        window.flags.set(Flags::POSITIVE, !film.is_negative());
    }
}

/// Acquire and meter a registered, full frame. The final preview contains
/// the last RGBI acquisition. If Nikon calls for an exposure retry, the
/// metering uses the IR statistics from the first acquisition.
pub(crate) async fn slide_preview_with(
    session: &mut Session,
    frame: Rect,
    film: Film,
    on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<SlidePreview, Error> {
    if session.capabilities().identity.model() != Some(Model::Ls5000) || film.is_negative() {
        return Err(unsupported(
            "requires slide film or Kodachrome in an LS-5000",
        ));
    }
    metered_preview_with(session, frame, Metering::new(film), on).await
}

enum PreviewMeter {
    Slide(SlideMeter),
    Negative(negative::Ls5000Meter),
}

pub(crate) async fn metered_preview_with(
    session: &mut Session,
    frame: Rect,
    metering: Metering,
    mut on: impl FnMut(usize, Progress) -> ControlFlow<()>,
) -> Result<FramePreview, Error> {
    let recipe = prescan_recipe(session.capabilities(), 1);
    let capture = metered_capture_with(
        session,
        frame,
        &recipe,
        metering,
        &mut Samples::default(),
        |number, progress, _| on(number, progress),
    )
    .await?;
    Ok(capture.preview)
}

/// Whether the scanner and film can use Nikon's 16-bit RGBI preview metering.
pub fn supports_metered_preview(caps: &Capabilities, film: Film) -> bool {
    caps.identity.model() == Some(Model::Ls5000)
        && deepest_depth(caps.set_window.depth) == Some(16)
        && film != Film::MonochromeNegative
        && caps
            .adapter
            .as_deref()
            .and_then(Region::for_adapter)
            .is_some()
}

pub(crate) struct MeteredCapture {
    pub(crate) preview: FramePreview,
    pub(crate) pass: Pass,
    pub(crate) effective: Exposures,
}

pub(crate) async fn metered_capture_with(
    session: &mut Session,
    frame: Rect,
    recipe: &Recipe,
    metering: Metering,
    samples: &mut Samples,
    mut on: impl FnMut(usize, Progress, PartialPass<'_>) -> ControlFlow<()>,
) -> Result<MeteredCapture, Error> {
    let film = metering.film;
    let caps = session.capabilities();
    if caps.identity.model() != Some(Model::Ls5000) || film == Film::MonochromeNegative {
        return Err(unsupported("requires a 16-bit LS-5000 RGBI scan"));
    }
    let adapter = caps.adapter.as_deref().unwrap_or_default();
    let region = Region::for_adapter(adapter)
        .ok_or_else(|| unsupported("the scanner did not report a known film adapter"))?;
    let peak = Region::peak_for_adapter(adapter, caps.holder.as_deref());
    let unity_seed =
        film == Film::Positive && matches!(caps.holder.as_deref(), Some("FH-G1" | "FHG1"));
    let mut windows = preview_windows(caps, frame, recipe)?;
    set_film_polarity(&mut windows, film);
    let optical_dpi = u64::from(caps.address.x_axis.optical_dpi);
    let divisor = u32::from(prescan_divisor(caps));
    let (width, height) = windows[0].size;
    // Metering (0x601B) divides the extent by 14. ICE's resizer (0x6005)
    // uses the rounded-down preview DPI, which can make its image smaller.
    let metering_size = (
        (height / divisor).max(1) as usize,
        (width / divisor).max(1) as usize,
    );
    let reduced_dpi = optical_dpi / u64::from(divisor);
    let ice_axis = |extent| ((u64::from(extent) * reduced_dpi / optical_dpi).max(1)) as usize;
    let ice_size = (ice_axis(height), ice_axis(width));
    let metering_window = Window {
        resolution: (reduced_dpi as u16, reduced_dpi as u16),
        ..windows[0].clone()
    };

    let mut reference = Exposures::default();
    for channel in RGBI {
        reference.set(channel, session.white_balance(channel).await?);
    }
    let base = windows
        .iter()
        .map(|w| reference.get(w.channel()).unwrap_or_default())
        .collect::<Vec<_>>();
    let seeded = metering.seed(&windows, &base);
    for ((w, exposure), startup) in windows.iter_mut().zip(seeded).zip(base) {
        let term = if unity_seed && RGB.contains(&w.channel()) {
            startup
        } else {
            exposure
        };
        w.exposure = term.min(MAX_EXPOSURE);
    }
    let reference = RGBI.map(|ch| reference.get(ch).unwrap_or_default());
    if reference.contains(&0) {
        return Err(unsupported(
            "the startup white-balance exposures are missing",
        ));
    }
    let [red, green, blue, _] = reference;
    let rgb = [red, green, blue];
    let (mut meter, limit) = if film == Film::Negative {
        (
            PreviewMeter::Negative(negative::Ls5000Meter::new(rgb, metering)),
            negative::Ls5000Meter::PASSES,
        )
    } else {
        let slide = SlideMeter::new(film, rgb, session.leak_volume().await?)
            .ok_or_else(|| unsupported("the startup white-balance exposures are missing"))?;
        (PreviewMeter::Slide(slide), 2)
    };
    let mut prior_ir = None;
    let mut attempts = 1..=limit;
    let (pass, effective, raster, ice_raster, fitted, red_black, negative) = loop {
        let number = attempts
            .next()
            .ok_or_else(|| unsupported("the prescan did not produce a metered frame"))?;
        let pass = session
            .scan_pass_streaming(&windows, TIMEOUT, samples, |p, image| on(number, p, image))
            .await?;
        let image = prescan_image(&pass, samples)?;
        let readback = Exposures::read(&session.windows().await?);
        let effective = RGBI.map(|c| readback.get(c).unwrap_or_default());
        if effective.contains(&0) {
            return Err(unsupported("the effective RGBI exposures are missing"));
        }
        let raster = Raster::from_image_at_size(&image, metering_size);
        let calibration_raster = || {
            (pass.layout.dpi > reduced_dpi as u32 && metering_size != ice_size)
                .then(|| Raster::from_image_at_size(&image, ice_size))
        };
        let rgb = match &mut meter {
            PreviewMeter::Negative(meter) => {
                let reduced;
                let metering_image = if (image.cols, image.rows) == metering_size {
                    image.clone()
                } else {
                    reduced = raster.host_samples();
                    Image {
                        colors: reduced.colors.iter().map(Vec::as_slice).collect(),
                        ir: reduced.ir.as_deref().unwrap_or_default(),
                        rows: raster.cols,
                        cols: raster.rows,
                        stride: raster.rows,
                        bits: 16,
                    }
                };
                let crop = metering.crop(session.capabilities(), &metering_window, &metering_image);
                match meter.measure(&metering_image, crop, effective, number) {
                    Some(negative::Decision::Retry(rgb)) => rgb,
                    Some(negative::Decision::Ready {
                        exposures,
                        inversion,
                    }) => {
                        let ice = calibration_raster();
                        break (pass, readback, raster, ice, exposures, 0, Some(inversion));
                    }
                    None => {
                        return Err(unsupported("the prescan could not fit the negative curve"));
                    }
                }
            }
            PreviewMeter::Slide(meter) => {
                let prescan = Prescan {
                    pixels: &raster.pixels,
                    cols: raster.cols,
                    levels: region.clone(),
                    peak: peak.clone(),
                };
                match meter.measure(&prescan, effective, prior_ir) {
                    Some(PrescanDecision::Ready {
                        exposures,
                        red_black,
                    }) => {
                        let ice = calibration_raster();
                        break (pass, readback, raster, ice, exposures, red_black, None);
                    }
                    Some(PrescanDecision::Retry {
                        exposures: [r, g, b, _],
                        infrared,
                    }) => {
                        prior_ir = Some(infrared);
                        [r, g, b]
                    }
                    None => return Err(unsupported("the prescan did not produce a metered frame")),
                }
            }
        };
        for w in &mut windows {
            if let Some(c) = RGB.iter().position(|&channel| channel == w.channel()) {
                w.exposure = rgb[c];
            }
        }
    };
    let mut exposures = Exposures::default();
    for (channel, value) in RGBI.into_iter().zip(fitted) {
        exposures.set(channel, value);
    }
    Ok(MeteredCapture {
        preview: FramePreview {
            exposures,
            red_black,
            reference,
            film,
            frame,
            raster,
            ice_raster,
            negative,
        },
        pass,
        effective,
    })
}

struct Raster {
    pixels: Vec<[u16; 4]>,
    rows: usize,
    cols: usize,
}

impl Raster {
    fn from_pass(pass: &Pass, samples: &Samples) -> Result<Self, Error> {
        Ok(Self::from_image(&prescan_image(pass, samples)?))
    }

    fn from_image(image: &Image) -> Self {
        let cols = image.rows;
        let rows = image.cols;
        // Nikon's cache keeps lines in feed order with CCD samples in wire order.
        // The shared decoder rotates these into the host image orientation.
        let pixels = raster_indices(cols, rows)
            .map(|i| {
                [
                    image.colors[0][i],
                    image.colors[1][i],
                    image.colors[2][i],
                    image.ir[i],
                ]
            })
            .collect();
        Self { pixels, rows, cols }
    }

    fn from_image_at_size(image: &Image, (rows, cols): (usize, usize)) -> Self {
        if (rows, cols) == (image.cols, image.rows) {
            return Self::from_image(image);
        }
        let xs = prescan_axis(image.rows, cols);
        let ys = prescan_axis(image.cols, rows);
        let mut pixels = Vec::with_capacity(rows * cols);
        for y in ys {
            for &x in &xs {
                let index = (image.rows - 1 - x) * image.stride + y;
                pixels.push([
                    image.colors[0][index],
                    image.colors[1][index],
                    image.colors[2][index],
                    image.ir[index],
                ]);
            }
        }
        Self { pixels, rows, cols }
    }

    fn host_pixels(&self) -> impl Iterator<Item = [u16; 4]> + '_ {
        (0..self.cols).rev().flat_map(move |sensor| {
            (0..self.rows).map(move |feed| self.pixels[feed * self.cols + sensor])
        })
    }

    fn host_samples(&self) -> Samples {
        let mut planes = [(); 4].map(|()| Vec::with_capacity(self.pixels.len()));
        for pixel in self.host_pixels() {
            for (plane, value) in planes.iter_mut().zip(pixel) {
                plane.push(value);
            }
        }
        let [r, g, b, ir] = planes;
        Samples {
            colors: vec![r, g, b],
            ir: Some(ir),
        }
    }
}

fn prescan_image<'a>(pass: &Pass, samples: &'a Samples) -> Result<Image<'a>, Error> {
    if !pass.complete || pass.layout.bits_per_sample != 16 {
        return Err(unsupported(
            "the prescan did not return a complete 16-bit raster",
        ));
    }
    let mut image = Image::new(&pass.layout, samples)?;
    let rgb = rgb_indices(&pass.layout, "LS-5000 prescan")?;
    if image.ir.is_empty() {
        return Err(unsupported("the prescan did not include infrared"));
    }
    image.colors = rgb.map(|c| image.colors[c]).to_vec();
    Ok(image)
}

pub(crate) fn raster_indices(sensor: usize, feed: usize) -> impl Iterator<Item = usize> {
    (0..feed).flat_map(move |y| (0..sensor).rev().map(move |x| x * feed + y))
}

/// Rotate a host plane into the feed order used by the scanner.
pub(crate) fn to_raster(input: &[u16], sensor: usize, feed: usize) -> Vec<u16> {
    let mut raster = vec![0; input.len()];
    rotate_plane(input, &mut raster, feed, sensor, true);
    raster
}

pub(crate) fn from_raster(input: &[u16], host: &mut [u16], sensor: usize, feed: usize) {
    rotate_plane(input, host, sensor, feed, false);
}

fn rotate_plane(input: &[u16], output: &mut [u16], width: usize, height: usize, clockwise: bool) {
    // Give each worker a strip of output rows. Read neighbouring samples
    // together so a full-frame rotation doesn't fetch a cache line per pixel.
    const STRIP: usize = 64;
    output
        .par_chunks_mut(STRIP * height)
        .enumerate()
        .for_each(|(i, strip)| {
            let rows = strip.len() / height;
            let left = if clockwise {
                i * STRIP
            } else {
                width - i * STRIP - rows
            };
            // Transpose eight rows together so each store writes eight
            // consecutive samples, even when the scan is wider than cache.
            let mut lines = input.chunks_exact(width * 8);
            for (block, batch) in lines.by_ref().enumerate() {
                let slices: [&[u16]; 8] = std::array::from_fn(|i| {
                    let r = if clockwise { 7 - i } else { i };
                    &batch[r * width + left..][..rows]
                });
                let dst = if clockwise {
                    height - (block + 1) * 8
                } else {
                    block * 8
                };
                for (i, row) in strip.chunks_exact_mut(height).enumerate() {
                    let x = if clockwise { i } else { rows - 1 - i };
                    row[dst..dst + 8].copy_from_slice(&slices.map(|line| line[x]));
                }
            }
            for (i, line) in lines.remainder().chunks_exact(width).enumerate() {
                let y = height - height % 8 + i;
                let src = &line[left..left + rows];
                if clockwise {
                    for (row, &sample) in strip.chunks_exact_mut(height).zip(src) {
                        row[height - 1 - y] = sample;
                    }
                } else {
                    for (row, &sample) in strip.chunks_exact_mut(height).zip(src.iter().rev()) {
                        row[y] = sample;
                    }
                }
            }
        });
}

#[test]
fn rotations_follow_scanner_order_across_short_strips_and_partial_blocks() {
    for (sensor, feed) in [(5, 7), (8, 64), (65, 71), (131, 132)] {
        let input: Vec<_> = (0..sensor * feed).map(|x| x as u16).collect();
        let scanner = to_raster(&input, sensor, feed);
        assert!(
            scanner
                .iter()
                .copied()
                .eq(raster_indices(sensor, feed).map(|i| input[i]))
        );
        let mut restored = vec![0; input.len()];
        from_raster(&scanner, &mut restored, sensor, feed);
        assert_eq!(restored, input);
    }
}

fn unsupported(reason: &str) -> Error {
    Error::Unsupported {
        op: "LS-5000 prescan",
        reason: reason.into(),
    }
}
