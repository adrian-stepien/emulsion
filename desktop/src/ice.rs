//! Capture and review share the same ICE modes. Only the TIFF receives the repair.
mod hybrid;

use crate::{
    RgbTextures,
    preview::{self, IceReview, ScanVersion},
    roll,
};
use anyhow::{Context, Result, ensure};
use nkscan::scan::hdri::PreviewGain;
use nkscan::{
    dust::Quality,
    scan::{hdri, profile::Film},
};
use std::{
    fs::{self, File},
    io::{BufReader, ErrorKind},
    path::{Path, PathBuf},
};
use tiff::{ColorType, decoder::Decoder, tags::Tag};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Normal,
    Fine,
    Hybrid,
}

impl From<Quality> for Mode {
    fn from(value: Quality) -> Self {
        match value {
            Quality::Normal => Self::Normal,
            Quality::Fine => Self::Fine,
        }
    }
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Fine => "Fine",
            Self::Hybrid => "Hybrid",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Self::Normal => "Standard dust and scratch removal.",
            Self::Fine => "Dust removal with less detail boost.",
            Self::Hybrid => "Normal plus thin scratch repair at 4000 dpi. Experimental.",
        }
    }

    /// Scanner previews and older DNG readers only know Normal and Fine.
    pub fn base_quality(self) -> Quality {
        match self {
            Self::Fine => Quality::Fine,
            Self::Normal | Self::Hybrid => Quality::Normal,
        }
    }

    pub fn at_resolution(self, dpi: u16) -> Self {
        match self {
            Self::Hybrid if dpi != 4000 => Self::Normal,
            _ => self,
        }
    }

    pub fn saved(scan: &hdri::Scan, info: hdri::CaptureInfo) -> Option<Self> {
        let metadata = scan.metadata.as_ref()?;
        if metadata.film.ls5000_ice_warning().is_some() || scan.ir.is_empty() {
            return None;
        }
        if info.hybrid && Self::supports_hybrid(scan) {
            Some(Self::Hybrid)
        } else {
            metadata.ice.map(Self::from)
        }
    }

    // SilverFast DNGs have no Emulsion metadata. Their film type comes from
    // the review controls and is checked in process() before any correction.
    pub fn supports_hybrid(scan: &hdri::Scan) -> bool {
        scan.dpi == 4000
            && !scan.ir.is_empty()
            && scan
                .metadata
                .as_ref()
                .is_none_or(|m| matches!(m.film, Film::Negative | Film::Positive))
    }

    pub fn apply(self, scan: &mut hdri::Scan, film: Film) -> Result<()> {
        self.process(scan, film, false).map(|_| ())
    }

    pub fn process(
        self,
        scan: &mut hdri::Scan,
        film: Film,
        track: bool,
    ) -> Result<Option<std::sync::Arc<Changes>>> {
        if let Some(reason) = film.ls5000_ice_warning() {
            anyhow::bail!("Digital ICE off. {reason}");
        }
        ensure!(
            self != Self::Hybrid || Self::supports_hybrid(scan),
            "Hybrid requires a 4000 dpi colour negative or slide with infrared"
        );
        let raw = (track || self == Self::Hybrid).then(|| scan.rgb.clone());
        scan.clean_rgb(film, self.base_quality())?;
        let normal = if self == Self::Hybrid {
            let (w, h) = scan.dimensions;
            let combined = hybrid::agreement(
                w as usize,
                h as usize,
                raw.as_ref().unwrap(),
                &scan.ir,
                &scan.rgb,
            );
            Some(std::mem::replace(&mut scan.rgb, combined))
        } else {
            None
        };
        Ok(track.then(|| {
            std::sync::Arc::new(Changes::measure(
                raw.as_ref().unwrap(),
                &scan.rgb,
                normal.as_ref(),
            ))
        }))
    }
}

// Two bits per pixel, measured before inversion, gamma or display resampling.
// A Hybrid change can also restore a pixel to its original value.
pub struct Changes {
    pub count: usize,
    pub strong: usize,
    pub hybrid: usize,
    pub len: usize,
    marks: Vec<u8>,
}
impl Changes {
    fn measure(
        before: &[Vec<u16>; 3],
        after: &[Vec<u16>; 3],
        normal: Option<&[Vec<u16>; 3]>,
    ) -> Self {
        let len = after[0].len();
        let mut map = Self {
            count: 0,
            strong: 0,
            hybrid: 0,
            len,
            marks: vec![0; len.div_ceil(4)],
        };
        let clean = nkscan::dust::ls5000_unrepaired_rgb16();
        let gamma = preview::display_gamma();
        for i in 0..len {
            let differs = |rgb: &[Vec<u16>; 3]| (0..3).any(|c| rgb[c][i] != after[c][i]);
            let changed = (0..3).any(|c| clean[usize::from(before[c][i])] != after[c][i]);
            let extra = normal.is_some_and(differs);
            // Very small changes in the grain can cover most of a slide.
            // Default to conspicuous changes in display RGB, plus all Hybrid edits.
            let strong = changed
                && (0..3).any(|c| {
                    gamma[usize::from(clean[usize::from(before[c][i])])]
                        .abs_diff(gamma[usize::from(after[c][i])])
                        >= 16
                });
            let mark = if extra {
                3
            } else if strong {
                1
            } else if changed {
                2
            } else {
                0
            };
            map.strong += usize::from(strong && !extra);
            map.count += usize::from(changed && !extra);
            map.hybrid += usize::from(extra);
            map.marks[i / 4] |= mark << (2 * (i % 4));
        }
        map
    }
    pub fn overlay(&self, size: [usize; 2], all: bool) -> eframe::egui::ColorImage {
        use eframe::egui::{Color32, ColorImage};
        let pink = Color32::from_rgb(255, 76, 110);
        let colours = [
            Color32::TRANSPARENT,
            pink,
            if all { pink } else { Color32::TRANSPARENT },
            Color32::from_rgb(57, 242, 222),
        ];
        let pixels = (0..self.len)
            .map(|i| colours[((self.marks[i / 4] >> (2 * (i % 4))) & 3) as usize])
            .collect();
        ColorImage::new(size, pixels)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub version: Option<ScanVersion>,
    pub mode: Option<Mode>,
}

impl Target {
    pub fn read(source: &Path, crop: [u32; 4], original: Option<Mode>) -> Result<Self> {
        let path = roll::matching_tiff(source)?;
        match path.symlink_metadata() {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    version: None,
                    mode: None,
                });
            }
            other => ensure!(other?.is_file(), "The TIFF must be a regular file"),
        }
        let file = File::open(path)?;
        ensure!(
            !file.metadata()?.permissions().readonly(),
            "The TIFF is read-only"
        );
        let version = ScanVersion::read(&file)?;
        let mut decoder = Decoder::new(BufReader::new(file))?;
        let [x, y, r, b] = crop;
        ensure!(
            decoder.dimensions()? == (r - x, b - y)
                && decoder.colortype()? == ColorType::RGB(16)
                && !decoder.more_images(),
            "The existing TIFF does not match this master"
        );
        let description = decoder
            .get_tag_ascii_string(Tag::ImageDescription)
            .unwrap_or_default();
        let mode = match description
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("nkscan ICE "))
        {
            Some("Normal") => Some(Mode::Normal),
            Some("Fine") => Some(Mode::Fine),
            Some("Hybrid") => Some(Mode::Hybrid),
            _ => original,
        };
        Ok(Self {
            version: Some(version),
            mode,
        })
    }
}

pub struct Update {
    pub source: PathBuf,
    pub version: ScanVersion,
    pub path: PathBuf,
    pub target: Target,
    pub mode: Mode,
}

impl Update {
    pub fn write(&self, check: impl Fn() -> Result<()>) -> Result<Target> {
        check()?;
        let (mut scan, info, _) = preview::read_dng(&self.source, Some(self.version))?;
        let metadata = scan.metadata.as_ref().context("Missing TIFF settings")?;
        let (film, crop, original) = (metadata.film, metadata.crop, Mode::saved(&scan, info));
        let verify = || -> Result<()> {
            check()?;
            ensure!(
                ScanVersion::read(&File::open(&self.source)?)? == self.version,
                "The master changed. Open it again."
            );
            ensure!(
                roll::matching_tiff(&self.source)? == self.path
                    && Target::read(&self.source, crop, original)? == self.target,
                "The TIFF changed. Open the master again."
            );
            Ok(())
        };
        verify()?;
        self.mode.apply(&mut scan, film)?;
        check()?;
        roll::ensure_tiff_dir(&self.source, &self.path)?;
        let parent = self.path.parent().context("Missing TIFF folder")?;
        let stage = tempfile::tempdir_in(parent)?;
        let staged = stage.path().join("updated.tiff");
        scan.export_processed_tiff(&staged, info.preview_gain, self.mode.name())?;
        let version = ScanVersion::read(&File::open(&staged)?)?;
        verify()?;
        if self.target.version.is_some() {
            fs::rename(staged, &self.path)?;
        } else {
            // Publish without overwriting a file created while ICE was running.
            fs::hard_link(staged, &self.path)?;
        }
        Ok(Target {
            version: Some(version),
            mode: Some(self.mode),
        })
    }
}

struct Entry {
    path: PathBuf,
    version: ScanVersion,
    mode: IceReview,
    gain: Option<PreviewGain>,
    image: RgbTextures,
}

/// Keep the three most recently viewed corrections across both viewers.
/// A colour negative can have two full-resolution textures per setting.
#[derive(Default)]
pub struct Cache(Vec<Entry>);

impl Cache {
    pub fn remember(
        &mut self,
        path: PathBuf,
        version: ScanVersion,
        mode: IceReview,
        gain: Option<PreviewGain>,
        image: RgbTextures,
    ) {
        self.0.retain(|e| {
            e.path != path || (e.version == version && (e.mode != mode || e.gain != gain))
        });
        self.0.insert(
            0,
            Entry {
                path,
                version,
                mode,
                gain,
                image,
            },
        );
        self.0.truncate(3);
    }

    pub fn get(
        &mut self,
        path: &Path,
        version: ScanVersion,
        mode: IceReview,
        gain: Option<PreviewGain>,
    ) -> Option<RgbTextures> {
        let index = self.0.iter().position(|e| {
            e.path == path && e.version == version && e.mode == mode && e.gain == gain
        })?;
        self.0[..=index].rotate_right(1);
        Some(self.0[0].image.clone())
    }
}

#[cfg(test)]
mod tests;
