//! Linear RGB film masters with optional infrared, with the settings for their TIFF copy.

pub(super) mod exposure;
mod read;
mod write;

pub use exposure::{ExposurePreview, ExposureStep, ExposureViews};
pub use read::{
    has_silverfast_capture_dpi, is_nkscan_master, read, read_rgbi, read_uncompressed_rgbi,
    read_with_capture_info, read_with_preview_gain,
};
pub use write::write_master;

use crate::{
    dust::{self, Calibration, Quality},
    protocol::{decode::Samples, model::Model},
    scan::{
        clean::{clean_planes, clean_saved_ls5000, ls5000_calibration_from_scan},
        ls5000::{from_raster, to_raster},
        pass::{Pass, rgb_indices},
        profile::{Film, OutputGamma},
        tiff_output::write_rgb16_with_description,
    },
};
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use std::path::Path;
use tiff::tags::Tag;

const PRIVATE_DATA: Tag = Tag::Unknown(50740);
const METADATA_HEADER: &[u8; 8] = b"nkscan\0\x01";
const LINEAR_METADATA_HEADER: &[u8; 8] = b"nkscan\0\x02";

// RGB-only files are explicit so a damaged RGB+IR file cannot silently lose its mask.
const RGB_HEADER: &[u8; 8] = b"nkscan\0\x03";
const LINEAR_RGB_HEADER: &[u8; 8] = b"nkscan\0\x04";

/// RGB multipliers for the displayed 8-bit preview.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewGain([f32; 3]);

impl PreviewGain {
    const LABEL: &str = "nkscan preview RGB gain: ";

    pub fn new(gains: [f32; 3]) -> Option<Self> {
        gains
            .iter()
            .all(|&gain| (0.125..=8.0).contains(&gain))
            .then_some(Self(gains))
    }

    pub fn apply(self, rgb: [u8; 3]) -> [u8; 3] {
        std::array::from_fn(|i| (f32::from(rgb[i]) * self.0[i]).round() as u8)
    }

    fn encode(self) -> String {
        let [r, g, b] = self.0;
        format!("{}{r} {g} {b}", Self::LABEL)
    }

    fn decode(text: &str) -> Option<Self> {
        let mut values = text.strip_prefix(Self::LABEL)?.split_ascii_whitespace();
        let gains = [
            values.next()?.parse().ok()?,
            values.next()?.parse().ok()?,
            values.next()?.parse().ok()?,
        ];
        if values.next().is_some() {
            return None;
        }
        Self::new(gains)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TiffGamma {
    #[default]
    Gamma22,
    Linear,
}

impl TiffGamma {
    pub fn value(self) -> f64 {
        match self {
            Self::Gamma22 => 2.2,
            Self::Linear => 1.0,
        }
    }
}

/// How nkscan displays a TIFF from a capture or its saved master.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TiffPreview {
    pub gamma: TiffGamma,
    pub gain: Option<PreviewGain>,
}

impl TiffPreview {
    const LABEL: &str = "nkscan TIFF preview gamma ";

    /// Read the display settings from the TIFF's image description.
    pub fn from_description(text: &str) -> Option<Self> {
        let (gamma, gain) = text.strip_prefix(Self::LABEL)?.split_once('\n')?;
        let gamma = match gamma {
            "1.0" => TiffGamma::Linear,
            "2.2" => TiffGamma::Gamma22,
            _ => return None,
        };
        let gain = gain.split_once("\nnkscan ICE ").map_or(gain, |(g, _)| g);
        let gain = if gain.is_empty() {
            None
        } else {
            Some(PreviewGain::decode(gain)?)
        };
        Some(Self { gamma, gain })
    }

    fn description(self) -> String {
        let gamma = match self.gamma {
            TiffGamma::Gamma22 => "2.2",
            TiffGamma::Linear => "1.0",
        };
        let gain = self.gain.map(PreviewGain::encode).unwrap_or_default();
        format!("{}{gamma}\n{gain}", Self::LABEL)
    }
}

/// Optional details kept alongside the linear RGB and infrared planes.
/// Multi-exposure RGB is already combined. Never apply the merge again on read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CaptureInfo {
    /// Hybrid adds scratch repair to Normal ICE. Older readers use the
    /// Normal setting in the binary metadata and ignore this extra line.
    pub hybrid: bool,
    pub preview_gain: Option<PreviewGain>,
    pub multi_exposure: Option<ExposureStep>,
    pub readout: Option<Readout>,
    /// Lens position reported for the base capture, when available.
    pub focus_position: Option<u16>,
}

/// Acquisition settings for comparing two blank-film scans. Exposure units
/// match the Nikon window descriptors (10 ns), in R, G, B, IR order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readout {
    pub exposure: [u32; 4],
    pub samples: u8,
    pub lines: u8,
}

impl Readout {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.strip_prefix("nkscan readout v1 ")?.split_whitespace();
        let mut exposure = [0; 4];
        for value in &mut exposure {
            *value = fields.next()?.parse().ok()?;
        }
        let samples = fields.next()?.parse().ok()?;
        let lines = fields.next()?.parse().ok()?;
        (fields.next().is_none() && samples > 0 && lines > 0).then_some(Self {
            exposure,
            samples,
            lines,
        })
    }
}

impl CaptureInfo {
    fn merged_label(step: ExposureStep, infrared: bool) -> String {
        let ir = if infrared { ", base infrared" } else { "" };
        format!(
            "nkscan multi-exposure {} (merged linear RGB{ir})",
            step.label()
        )
    }

    fn description(self, infrared: bool) -> Option<String> {
        let mut description = self
            .preview_gain
            .map(PreviewGain::encode)
            .into_iter()
            .collect::<Vec<_>>();
        if self.hybrid {
            description.push("nkscan ICE Hybrid".into());
        }
        if let Some(step) = self.multi_exposure {
            description.push(Self::merged_label(step, infrared));
        }
        if let Some(position) = self.focus_position {
            description.push(format!("nkscan focus v1 {position}"));
        }
        if let Some(Readout {
            exposure: [r, g, b, ir],
            samples,
            lines,
        }) = self.readout
        {
            description.push(format!(
                "nkscan readout v1 {r} {g} {b} {ir} {samples} {lines}"
            ));
        }
        (!description.is_empty()).then(|| description.join("\n"))
    }

    fn parse(description: &str) -> Self {
        Self {
            hybrid: description.lines().any(|line| line == "nkscan ICE Hybrid"),
            preview_gain: description.lines().find_map(PreviewGain::decode),
            multi_exposure: [ExposureStep::One, ExposureStep::Two]
                .into_iter()
                .find(|&step| {
                    let rgb = Self::merged_label(step, false);
                    let rgbi = Self::merged_label(step, true);
                    description.lines().any(|line| line == rgb || line == rgbi)
                }),
            readout: description.lines().find_map(Readout::parse),
            focus_position: description
                .lines()
                .find_map(|line| line.strip_prefix("nkscan focus v1 ")?.parse().ok()),
        }
    }
}

/// Save the full capture and check every captured plane before publishing the file.
pub fn write_capture(
    path: &Path,
    pass: &Pass,
    samples: &Samples,
    metadata: &Metadata,
) -> Result<Scan> {
    write_capture_with_preview_gain(path, pass, samples, metadata, None)
}

/// Save a checked capture with an optional colour correction for its preview.
pub fn write_capture_with_preview_gain(
    path: &Path,
    pass: &Pass,
    samples: &Samples,
    metadata: &Metadata,
    preview_gain: Option<PreviewGain>,
) -> Result<Scan> {
    write_capture_with_info(
        path,
        pass,
        samples,
        metadata,
        CaptureInfo {
            preview_gain,
            ..Default::default()
        },
    )
}

/// Save a checked capture including the origin of its RGB samples.
pub fn write_capture_with_info(
    path: &Path,
    pass: &Pass,
    samples: &Samples,
    metadata: &Metadata,
    info: CaptureInfo,
) -> Result<Scan> {
    write_capture_with_comparison(path, pass, samples, metadata, info, None)
}

/// Include the optional first-pass comparison without changing the linear master.
pub fn write_capture_with_comparison(
    path: &Path,
    pass: &Pass,
    samples: &Samples,
    metadata: &Metadata,
    info: CaptureInfo,
    comparison: Option<&ExposurePreview>,
) -> Result<Scan> {
    ensure!(
        comparison.is_none_or(|preview| info.multi_exposure == Some(preview.step)),
        "The pass comparison must match the recorded exposure step"
    );
    ensure!(
        !info.hybrid
            || (samples.ir.is_some()
                && pass.layout.dpi == 4000
                && matches!(metadata.film, Film::Negative | Film::Positive)
                && metadata.ice != Some(Quality::Fine)),
        "Hybrid requires a 4000 dpi colour scan with infrared and Normal base processing"
    );
    check_pass(pass)?;
    write::write_master_checked(
        path,
        (pass.cols.try_into()?, pass.rows.try_into()?),
        pass.layout.dpi,
        capture_planes(pass, samples)?,
        metadata,
        (info, comparison),
        |file| {
            let (master, saved) =
                read_with_capture_info(file).context("reading back the master")?;
            ensure!(
                info == saved,
                "the saved capture information differs from the scan"
            );
            ensure!(
                master.metadata.as_ref().map(|m| m.model) == Some(metadata.model),
                "the saved scanner model differs from the capture"
            );
            master.check_capture(pass, samples)?;
            Ok(master)
        },
    )
}

// Frame acquisition already expands the native samples to u16 once.
// The layout continues to describe the scanner, including at 1×.
fn check_pass(pass: &Pass) -> Result<()> {
    ensure!(pass.complete, "the capture is incomplete");
    ensure!(
        matches!(pass.layout.sample_bits(), 8 | 10 | 12 | 14 | 16),
        "unsupported capture precision"
    );
    Ok(())
}

fn capture_planes<'a>(pass: &Pass, samples: &'a Samples) -> Result<([&'a [u16]; 3], &'a [u16])> {
    let indices = rgb_indices(&pass.layout, "archive capture")?;
    ensure!(
        indices.iter().all(|&index| index < samples.colors.len()),
        "the capture has missing RGB planes"
    );
    let rgb = indices.map(|index| samples.colors[index].as_slice());
    let ir = match samples.ir.as_deref() {
        Some([]) => bail!("empty infrared plane"),
        Some(plane) => plane,
        None if pass.layout.channels.contains(&9) => bail!("the capture has no infrared plane"),
        None => &[][..],
    };
    Ok((rgb, ir))
}

pub struct Scan {
    pub dimensions: (u32, u32),
    pub dpi: u32,
    pub rgb: [Vec<u16>; 3],
    pub ir: Vec<u16>,
    /// Absent in SilverFast masters.
    pub metadata: Option<Metadata>,
}

impl Scan {
    /// Take ownership of a complete capture for direct TIFF export.
    /// An RGB-only capture can be exported with ICE off.
    pub fn from_capture(pass: &Pass, mut samples: Samples, metadata: Metadata) -> Result<Self> {
        check_pass(pass)?;
        let indices = rgb_indices(&pass.layout, "export capture")?;
        let dimensions = (pass.cols.try_into()?, pass.rows.try_into()?);
        metadata.validate(dimensions)?;
        let ir = samples.ir.take();
        ensure!(
            ir.is_some() || !pass.layout.channels.contains(&9),
            "the capture has no infrared plane"
        );
        ensure!(
            metadata.ice.is_none() || ir.is_some(),
            "Digital ICE requires an infrared plane"
        );
        let rgb = samples
            .colors
            .get_disjoint_mut(indices)
            .map_err(|_| anyhow::anyhow!("the capture has missing RGB planes"))?
            .map(std::mem::take);
        let count = pass.rows.checked_mul(pass.cols).filter(|&count| count > 0);
        ensure!(
            rgb.iter().all(|plane| Some(plane.len()) == count)
                && ir.as_ref().is_none_or(|plane| Some(plane.len()) == count),
            "RGB and infrared planes must match the capture dimensions"
        );
        Ok(Self {
            dimensions,
            dpi: pass.layout.dpi,
            rgb,
            ir: ir.unwrap_or_default(),
            metadata: Some(metadata),
        })
    }

    /// Compare a saved master with the original capture buffers.
    pub fn check_capture(&self, pass: &Pass, samples: &Samples) -> Result<()> {
        let (rgb, ir) = capture_planes(pass, samples)?;
        let dimensions = (pass.cols.try_into()?, pass.rows.try_into()?);
        ensure!(
            self.dimensions == dimensions
                && self.dpi == pass.layout.dpi
                && self.rgb.each_ref().map(Vec::as_slice) == rgb
                && self.ir == ir,
            "the saved master differs from the capture"
        );
        Ok(())
    }

    /// Apply Digital ICE to the full-resolution linear RGB planes.
    /// The infrared plane, original polarity and full image dimensions are retained.
    pub fn clean_rgb(&mut self, film: Film, quality: Quality) -> Result<()> {
        self.validate_planes(true)?;
        self.clean_rgb_planes(film, quality)
    }

    fn validate_planes(&self, needs_ir: bool) -> Result<()> {
        let (width, height) = self.dimensions;
        let count = (width as usize)
            .checked_mul(height as usize)
            .filter(|&count| count > 0);
        ensure!(
            !needs_ir || !self.ir.is_empty(),
            "Digital ICE requires an infrared plane"
        );
        ensure!(
            self.rgb.iter().all(|plane| Some(plane.len()) == count)
                && (self.ir.is_empty() || Some(self.ir.len()) == count),
            "RGB and infrared planes must match the capture dimensions"
        );
        Ok(())
    }

    /// Develop the TIFF without changing the master. ICE runs on the entire
    /// capture before the TIFF crop and gamma are applied.
    pub fn export_tiff(
        self,
        path: &Path,
        film: Film,
        ice: Option<Quality>,
        gamma: f64,
    ) -> Result<(u32, u32)> {
        self.export_tiff_inner(path, film, ice, gamma, None, None)
    }

    /// Export a capture with the settings needed to display it on reopening.
    pub fn export_tiff_with_preview(
        self,
        path: &Path,
        film: Film,
        ice: Option<Quality>,
        preview: TiffPreview,
    ) -> Result<(u32, u32)> {
        self.export_tiff_with_comparison(path, film, ice, preview, None)
    }

    /// Save a TIFF-only capture with an optional cropped comparison.
    pub fn export_tiff_with_comparison(
        self,
        path: &Path,
        film: Film,
        ice: Option<Quality>,
        preview: TiffPreview,
        comparison: Option<&ExposurePreview>,
    ) -> Result<(u32, u32)> {
        self.export_tiff_inner(
            path,
            film,
            ice,
            preview.gamma.value(),
            Some(preview.description().as_str()),
            comparison,
        )
    }

    /// Export a TIFF using the preview correction saved in its master.
    /// Older masters and custom gamma values keep the plain TIFF layout.
    pub fn export_tiff_with_master_preview(
        self,
        path: &Path,
        film: Film,
        ice: Option<Quality>,
        gamma: f64,
        gain: Option<PreviewGain>,
    ) -> Result<(u32, u32)> {
        let preview = match (gamma, gain) {
            (1.0, Some(gain)) => Some(TiffPreview {
                gamma: TiffGamma::Linear,
                gain: Some(gain),
            }),
            (2.2, Some(gain)) => Some(TiffPreview {
                gamma: TiffGamma::Gamma22,
                gain: Some(gain),
            }),
            _ => None,
        };
        match preview {
            Some(preview) => self.export_tiff_with_preview(path, film, ice, preview),
            None => self.export_tiff(path, film, ice, gamma),
        }
    }

    /// Save an already corrected master with its original crop and transfer curve.
    /// The ICE label describes this TIFF only. No second correction is applied.
    pub fn export_processed_tiff(
        self,
        path: &Path,
        gain: Option<PreviewGain>,
        ice_label: &str,
    ) -> Result<(u32, u32)> {
        self.export_processed_tiff_with_comparison(path, gain, ice_label, None)
    }

    /// TIFF-only captures need the pass comparison in the TIFF itself.
    pub fn export_processed_tiff_with_comparison(
        self,
        path: &Path,
        gain: Option<PreviewGain>,
        ice_label: &str,
        comparison: Option<&ExposurePreview>,
    ) -> Result<(u32, u32)> {
        ensure!(
            matches!(ice_label, "Normal" | "Fine" | "Hybrid"),
            "Unknown ICE setting"
        );
        let metadata = self.metadata.as_ref().context("Missing master settings")?;
        let film = metadata.film;
        let preview = TiffPreview {
            gamma: metadata.gamma,
            gain,
        };
        let description = format!("{}\nnkscan ICE {ice_label}", preview.description());
        self.export_tiff_inner(
            path,
            film,
            None,
            preview.gamma.value(),
            Some(&description),
            comparison,
        )
    }

    fn export_tiff_inner(
        mut self,
        path: &Path,
        film: Film,
        ice: Option<Quality>,
        gamma: f64,
        description: Option<&str>,
        comparison: Option<&ExposurePreview>,
    ) -> Result<(u32, u32)> {
        let (width, height) = self.dimensions;
        self.validate_planes(ice.is_some())?;
        let transfer = OutputGamma::new(gamma).context("gamma must be positive and finite")?;
        if let Some(metadata) = &self.metadata {
            metadata.validate(self.dimensions)?;
        }
        let [left, top, right, bottom] = self
            .metadata
            .as_ref()
            .map_or([0, 0, width, height], |metadata| metadata.crop);
        let comparison = comparison
            .map(|view| {
                view.encode(
                    self.dimensions,
                    Some((
                        [left, top, right, bottom],
                        self.rgb.each_ref().map(Vec::as_slice),
                    )),
                )
            })
            .transpose()?;
        if let Some(quality) = ice {
            self.clean_rgb_planes(film, quality)?;
        }
        let (out_width, out_height) = ((right - left) as usize, (bottom - top) as usize);
        if [left, top, right, bottom] != [0, 0, width, height] {
            for plane in &mut self.rgb {
                let stride = width as usize;
                for (out, row) in (top as usize..bottom as usize).enumerate() {
                    let first = row * stride + left as usize;
                    plane.copy_within(first..first + out_width, out * out_width);
                }
                plane.truncate(out_width * out_height);
            }
        }
        if gamma != 1.0 {
            for plane in &mut self.rgb {
                plane.par_chunks_mut(32 * 1024).for_each(|chunk| {
                    for sample in chunk {
                        *sample = transfer.encode_16(*sample);
                    }
                });
            }
        }
        let dimensions = (out_width as u32, out_height as u32);
        write::write_new(path, |output| {
            write_rgb16_with_description(
                output,
                dimensions,
                self.dpi,
                self.rgb.each_ref().map(Vec::as_slice),
                description,
                comparison.as_deref(),
            )
        })?;
        Ok(dimensions)
    }

    fn clean_rgb_planes(&mut self, film: Film, quality: Quality) -> Result<()> {
        ensure!(
            !self.ir.is_empty(),
            "Digital ICE requires an infrared plane"
        );
        let (width, height) = self.dimensions;
        let (rows, cols) = (height as usize, width as usize);
        let count = if let Some(model) = self
            .metadata
            .as_ref()
            .map(|m| m.model)
            .filter(|&m| m != Model::Ls5000)
        {
            clean_planes(
                &mut dust::Cleaner::default(),
                self.rgb.each_mut().map(Vec::as_mut_slice),
                &self.ir,
                (rows, cols),
                (Some(model), film),
                &dust::Options {
                    model: model.into(),
                    quality,
                    dpi: self.dpi,
                },
                [1.0; 3],
            )?
        } else if let Some(calibration) = self
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.calibration.as_ref())
        {
            let ir = to_raster(&self.ir, rows, cols);
            let mut rgb = self
                .rgb
                .each_ref()
                .map(|plane| to_raster(plane, rows, cols));
            // Metering and the final pass may expose infrared differently.
            // Measure the slide in scanner order, after any exposure merge
            // and before applying the TIFF crop or gamma.
            let measured = if film.is_negative() {
                None
            } else {
                ls5000_calibration_from_scan(
                    &dust::Prescan {
                        red: &rgb[0],
                        ir: &ir,
                        rows: cols,
                        cols: rows,
                    },
                    self.dpi,
                    film,
                    1.0,
                    Some(calibration),
                )
            };
            let count = dust::Cleaner::default().clean_capture(
                rgb.each_mut().map(Vec::as_mut_slice),
                &ir,
                measured.as_ref().unwrap_or(calibration),
                (cols, rows),
                Some(film),
                &dust::Options {
                    model: dust::Model::Ls5000,
                    quality,
                    dpi: self.dpi,
                },
            );
            for (plane, scanner) in self.rgb.iter_mut().zip(rgb) {
                from_raster(&scanner, plane, rows, cols);
            }
            count
        } else {
            clean_saved_ls5000(
                self.rgb.each_mut().map(Vec::as_mut_slice),
                &self.ir,
                (rows, cols),
                film,
                self.dpi,
                quality,
            )
            .context("could not calibrate ICE from the saved scan")?
        };
        tracing::debug!(count, "ICE rebuilt pixels");
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Metadata {
    /// Stored in the DNG Model tag. Selects the ICE algorithm on reopen.
    pub model: Model,
    pub film: Film,
    pub ice: Option<Quality>,
    pub calibration: Option<Calibration>,
    /// The transfer curve of a TIFF regenerated from the linear master.
    pub gamma: TiffGamma,
    /// The TIFF rectangle in master pixels, as left, top, right, bottom.
    pub crop: [u32; 4],
}

impl Metadata {
    fn encode(&self, infrared: bool) -> [u8; 35] {
        let mut bytes = [0; 35];
        bytes[..8].copy_from_slice(match (self.gamma, infrared) {
            (TiffGamma::Gamma22, true) => METADATA_HEADER,
            (TiffGamma::Linear, true) => LINEAR_METADATA_HEADER,
            (TiffGamma::Gamma22, false) => RGB_HEADER,
            (TiffGamma::Linear, false) => LINEAR_RGB_HEADER,
        });
        bytes[8] = match self.film {
            Film::Positive => 0,
            Film::Negative => 1,
            Film::Kodachrome => 2,
            Film::MonochromeNegative => 3,
        };
        bytes[9] = match self.ice {
            None => 0,
            Some(Quality::Normal) => 1,
            Some(Quality::Fine) => 2,
        };
        if let Some(calibration) = &self.calibration {
            bytes[10] = 1;
            bytes[11..15].copy_from_slice(&calibration.c.to_le_bytes());
            bytes[15..19].copy_from_slice(&calibration.ir_ref.to_le_bytes());
        }
        for (destination, value) in bytes[19..].as_chunks_mut::<4>().0.iter_mut().zip(self.crop) {
            *destination = value.to_le_bytes();
        }
        bytes
    }

    fn decode(bytes: &[u8], model: Model) -> Result<(Self, bool)> {
        let (gamma, infrared) = match bytes.get(..8).filter(|_| bytes.len() == 35) {
            Some(header) if header == METADATA_HEADER => (TiffGamma::Gamma22, true),
            Some(header) if header == LINEAR_METADATA_HEADER => (TiffGamma::Linear, true),
            Some(header) if header == RGB_HEADER => (TiffGamma::Gamma22, false),
            Some(header) if header == LINEAR_RGB_HEADER => (TiffGamma::Linear, false),
            _ => bail!("unsupported nkscan master metadata version"),
        };
        let film = match bytes[8] {
            0 => Film::Positive,
            1 => Film::Negative,
            2 => Film::Kodachrome,
            3 => Film::MonochromeNegative,
            _ => bail!("invalid film type in the nkscan master"),
        };
        let ice = match bytes[9] {
            0 => None,
            1 => Some(Quality::Normal),
            2 => Some(Quality::Fine),
            _ => bail!("invalid ICE quality in the nkscan master"),
        };
        let calibration = match bytes[10] {
            0 => None,
            1 => Some(Calibration {
                c: f32::from_le_bytes(bytes[11..15].try_into()?),
                ir_ref: f32::from_le_bytes(bytes[15..19].try_into()?),
            }),
            _ => bail!("invalid ICE calibration in the nkscan master"),
        };
        let mut crop = [0; 4];
        for (value, &stored) in crop.iter_mut().zip(bytes[19..].as_chunks::<4>().0) {
            *value = u32::from_le_bytes(stored);
        }
        ensure!(
            infrared || (ice.is_none() && calibration.is_none()),
            "RGB-only master has infrared settings"
        );
        Ok((
            Self {
                model,
                film,
                ice,
                calibration,
                gamma,
                crop,
            },
            infrared,
        ))
    }

    fn validate(&self, (width, height): (u32, u32)) -> Result<()> {
        let [left, top, right, bottom] = self.crop;
        ensure!(
            left < right && top < bottom && right <= width && bottom <= height,
            "the TIFF crop is outside the master image"
        );
        ensure!(
            self.calibration.as_ref().is_none_or(|calibration| {
                (0.0..1.0).contains(&calibration.c) && calibration.ir_ref.is_finite()
            }),
            "invalid ICE calibration in the nkscan master"
        );
        ensure!(
            self.model != Model::Ls5000 || self.ice.is_none() || self.calibration.is_some(),
            "ICE is enabled but the master has no ICE calibration"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
