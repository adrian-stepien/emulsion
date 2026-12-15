//! Offline ICE needs the original, aligned 16-bit samples. The display
//! textures have already lost both precision and the linear RGB response.
use super::{FileVersion, ScanVersion, tiff_dpi};
use anyhow::{Context, Result, bail, ensure};
use nkscan::scan::hdri;
use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
};
use tiff::{
    ColorType,
    decoder::{Decoder, DecodingResult},
    tags::Tag,
};

type Page = Decoder<BufReader<File>>;

pub fn is_tiff(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff"))
}

pub(super) fn sidecar(path: &Path) -> Option<PathBuf> {
    let mut name = path.file_stem()?.to_owned();
    name.push("_IR.");
    name.push(path.extension()?);
    Some(path.with_file_name(name))
}

pub(super) fn vuescan_rgbi(page: &mut Page) -> Result<bool> {
    Ok(
        matches!(page.colortype()?, ColorType::RGB(16) | ColorType::RGBA(16))
            && page.find_tag_unsigned(Tag::SamplesPerPixel)? == Some(4u16)
            && page
                .get_tag_ascii_string(Tag::Software)
                .is_ok_and(|software| software.trim_start().starts_with("VueScan")),
    )
}

fn open(path: &Path) -> Result<Page> {
    Ok(Decoder::new(BufReader::new(File::open(path)?))?)
}

fn upright(page: &mut Page) -> Result<bool> {
    Ok(page.find_tag_unsigned(Tag::Orientation)?.unwrap_or(1u16) == 1)
}

enum Infrared {
    VueScan,
    Mask(usize),
    Sidecar(Box<Page>),
}

#[derive(Clone, Copy)]
pub struct Input {
    pub version: ScanVersion,
    pub dpi: Option<u32>,
}

impl Input {
    pub fn read(self, path: &Path) -> Result<hdri::Scan> {
        let dpi = self
            .dpi
            .filter(|&dpi| dpi > 0)
            .context("Set the TIFF scan resolution first.")?;
        let (mut scan, _) = Source::open(path)?.read(Some(self.version))?;
        scan.dpi = dpi;
        Ok(scan)
    }
}

pub struct Source {
    rgb: Page,
    infrared: Infrared,
    version: ScanVersion,
}

impl Source {
    // Inspect directories only. Opening a roll must not decode every frame.
    pub fn open(path: &Path) -> Result<Self> {
        let mut rgb = open(path)?;
        let mut version = ScanVersion::read(rgb.inner().get_ref())?;
        ensure!(upright(&mut rgb)?, "Open the unrotated raw TIFF");
        let dimensions = rgb.dimensions()?;
        let infrared = if vuescan_rgbi(&mut rgb)? {
            Infrared::VueScan
        } else {
            ensure!(
                rgb.colortype()? == ColorType::RGB(16)
                    && rgb.find_tag_unsigned(Tag::SamplesPerPixel)? == Some(3u16)
                    && !rgb
                        .get_tag_ascii_string(Tag::ImageDescription)
                        .is_ok_and(|text| hdri::TiffPreview::from_description(&text).is_some()),
                "Expected a 16-bit raw RGB scan with infrared"
            );
            let mut mask = None;
            let mut index = 0;
            while rgb.more_images() {
                rgb.next_image()?;
                index += 1;
                if rgb.find_tag_unsigned(Tag::NewSubfileType)?.unwrap_or(0u32) & 4 != 0
                    && rgb.dimensions()? == dimensions
                {
                    ensure!(
                        mask.is_none()
                            && rgb.colortype()? == ColorType::Gray(16)
                            && upright(&mut rgb)?,
                        "Expected one matching 16-bit infrared page"
                    );
                    mask = Some(index);
                }
            }
            if index != 0 {
                rgb.seek_to_image(0)?;
            }
            if let Some(index) = mask {
                Infrared::Mask(index)
            } else {
                let mut ir = open(&sidecar(path).context("Missing infrared filename")?)
                    .context("Missing matching _IR TIFF")?;
                ensure!(
                    ir.dimensions()? == dimensions
                        && ir.colortype()? == ColorType::Gray(16)
                        && upright(&mut ir)?,
                    "Expected a matching 16-bit greyscale _IR TIFF"
                );
                version.infrared = Some(FileVersion::read(ir.inner().get_ref())?);
                Infrared::Sidecar(Box::new(ir))
            }
        };
        Ok(Self {
            rgb,
            infrared,
            version,
        })
    }

    pub fn input(&mut self) -> Input {
        Input {
            version: self.version,
            dpi: tiff_dpi(&mut self.rgb).filter(|&dpi| dpi > 0),
        }
    }

    pub fn read(mut self, expected: Option<ScanVersion>) -> Result<(hdri::Scan, ScanVersion)> {
        let changed = "The TIFF or its infrared image changed. Open it again.";
        ensure!(expected.is_none_or(|v| v == self.version), changed);
        let dimensions = self.rgb.dimensions()?;
        // No capture DPI is preferable to silently processing a scan at a guessed resolution.
        let dpi = tiff_dpi(&mut self.rgb).unwrap_or(0);
        let (rgb, ir) = match &mut self.infrared {
            Infrared::VueScan => {
                // The standard TIFF decoder can drop the fourth interleaved sample.
                let [r, g, b, ir] =
                    if self.rgb.find_tag_unsigned(Tag::PlanarConfiguration)? == Some(2u16) {
                        planes(&mut self.rgb)?
                    } else {
                        hdri::read_rgbi(&mut self.rgb)?
                    };
                ([r, g, b], ir)
            }
            Infrared::Mask(index) => {
                let rgb = planes(&mut self.rgb)?;
                self.rgb.seek_to_image(*index)?;
                let [ir] = planes(&mut self.rgb)?;
                (rgb, ir)
            }
            Infrared::Sidecar(page) => {
                let rgb = planes(&mut self.rgb)?;
                let [ir] = planes(page)?;
                ensure!(
                    Some(FileVersion::read(page.inner().get_ref())?) == self.version.infrared,
                    changed
                );
                (rgb, ir)
            }
        };
        ensure!(
            FileVersion::read(self.rgb.inner().get_ref())? == self.version.main,
            changed
        );
        Ok((
            hdri::Scan {
                dimensions,
                dpi,
                rgb,
                ir,
                metadata: None,
            },
            self.version,
        ))
    }
}

fn planes<const N: usize>(page: &mut Page) -> Result<[Vec<u16>; N]> {
    let (w, h) = page.dimensions()?;
    let size = (w as usize)
        .checked_mul(h as usize)
        .context("Invalid TIFF size")?;
    let mut buffer = DecodingResult::U16(Vec::new());
    let layout = page.read_image_to_buffer(&mut buffer)?;
    let DecodingResult::U16(mut data) = buffer else {
        bail!("Digital ICE requires 16-bit TIFF samples");
    };
    ensure!(
        (layout.planes == 1 || layout.planes == N)
            && size.checked_mul(N) == Some(data.len())
            && data.len() * 2 == layout.complete_len,
        "Missing TIFF samples"
    );
    Ok(std::array::from_fn(|channel| {
        if N == 1 {
            std::mem::take(&mut data)
        } else if layout.planes == N {
            data[channel * size..(channel + 1) * size].to_vec()
        } else {
            data.as_chunks::<N>()
                .0
                .iter()
                .map(|pixel| pixel[channel])
                .collect()
        }
    }))
}
