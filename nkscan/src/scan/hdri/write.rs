use super::{CaptureInfo, Metadata, Model, PRIVATE_DATA};
use crate::scan::profile::OutputGamma;
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    path::Path,
};
use tiff::{
    encoder::{
        Rational, SRational, TiffEncoder,
        colortype::{Gray16, RGB8},
    },
    tags::{ResolutionUnit, Tag},
};

/// Save an uncompressed scanner master before any TIFF processing.
pub fn write_master(
    path: &Path,
    dimensions: (u32, u32),
    dpi: u32,
    rgb: [&[u16]; 3],
    ir: &[u16],
    metadata: &Metadata,
) -> Result<()> {
    write_master_checked(
        path,
        dimensions,
        dpi,
        (rgb, ir),
        metadata,
        (CaptureInfo::default(), None),
        |_| Ok(()),
    )
}

pub(super) fn write_master_checked<T>(
    path: &Path,
    dimensions: (u32, u32),
    dpi: u32,
    (rgb, ir): ([&[u16]; 3], &[u16]),
    metadata: &Metadata,
    info: (CaptureInfo, Option<&super::ExposurePreview>),
    check: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    let (width, height) = dimensions;
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .filter(|&pixels| pixels > 0);
    ensure!(
        (ir.is_empty() || Some(ir.len()) == pixels)
            && rgb.iter().all(|plane| Some(plane.len()) == pixels),
        "RGB and infrared planes must match the master dimensions"
    );
    ensure!(dpi > 0, "master capture DPI must be positive");
    ensure!(
        !ir.is_empty() || (metadata.ice.is_none() && metadata.calibration.is_none()),
        "RGB-only master cannot include infrared settings"
    );
    metadata.validate(dimensions)?;
    write_new_checked(
        path,
        |output| encode(output, dimensions, dpi, rgb, ir, metadata, info),
        check,
    )
}

pub(super) fn write_new(
    path: &Path,
    encode: impl FnOnce(&mut BufWriter<&mut File>) -> Result<()>,
) -> Result<()> {
    write_new_checked(path, encode, |_| Ok(()))
}

fn write_new_checked<T>(
    path: &Path,
    encode: impl FnOnce(&mut BufWriter<&mut File>) -> Result<()>,
    check: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut output = BufWriter::new(temporary.as_file_mut());
        encode(&mut output)?;
        output.flush()?;
    }
    temporary.as_file().sync_all()?;
    temporary.as_file_mut().rewind()?;
    let checked = check(temporary.as_file_mut())?;
    temporary
        .persist_noclobber(path)
        .with_context(|| format!("saving {} without overwriting", path.display()))?;
    Ok(checked)
}

fn encode(
    output: impl Write + Seek,
    (width, height): (u32, u32),
    dpi: u32,
    rgb: [&[u16]; 3],
    ir: &[u16],
    metadata: &Metadata,
    (info, comparison): (CaptureInfo, Option<&super::ExposurePreview>),
) -> Result<()> {
    let mut encoder = TiffEncoder::new(output)?;
    let mut raw = encoder.extra_directory()?;
    let rows_per_strip = height.min(16);
    let samples_per_strip = rows_per_strip as usize * width as usize;
    let mut strip = Vec::with_capacity(samples_per_strip * 3);
    let mut offsets = Vec::new();
    let mut counts = Vec::new();
    for start in (0..rgb[0].len()).step_by(samples_per_strip) {
        let end = (start + samples_per_strip).min(rgb[0].len());
        strip.clear();
        for i in start..end {
            strip.extend(rgb.map(|plane| plane[i]));
        }
        offsets.push(u32::try_from(raw.write_data(&strip[..])?)?);
        counts.push(u32::try_from(strip.len() * 2)?);
    }
    raw.write_tag(Tag::NewSubfileType, 0u32)?;
    raw.write_tag(Tag::ImageWidth, width)?;
    raw.write_tag(Tag::ImageLength, height)?;
    raw.write_tag(Tag::PhotometricInterpretation, 34892u16)?;
    raw.write_tag(Tag::SamplesPerPixel, 3u16)?;
    raw.write_tag(Tag::BitsPerSample, [16u16; 3])?;
    raw.write_tag(Tag::Compression, 1u16)?;
    raw.write_tag(Tag::PlanarConfiguration, 1u16)?;
    raw.write_tag(Tag::RowsPerStrip, rows_per_strip)?;
    raw.write_tag(Tag::StripOffsets, &offsets[..])?;
    raw.write_tag(Tag::StripByteCounts, &counts[..])?;
    raw.write_tag(Tag::ResolutionUnit, ResolutionUnit::Inch.to_u16())?;
    raw.write_tag(Tag::XResolution, Rational { n: dpi, d: 1 })?;
    raw.write_tag(Tag::YResolution, Rational { n: dpi, d: 1 })?;
    let raw = raw.finish_with_offsets()?;

    let step = width.max(height).div_ceil(256);
    let mut preview = encoder.new_image::<RGB8>(width.div_ceil(step), height.div_ceil(step))?;
    let tags = preview.encoder();
    tags.write_tag(Tag::NewSubfileType, 1u32)?;
    tags.write_tag(Tag::SubIfd, raw.offset)?;
    tags.write_tag(Tag::Make, "Nikon")?;
    let model = match metadata.model {
        Model::Ls5000 => "SUPER COOLSCAN 5000 ED",
        model => model.name(),
    };
    tags.write_tag(Tag::Model, model)?;
    tags.write_tag(Tag::Software, "nkscan")?;
    tags.write_tag(Tag::Orientation, 1u16)?;
    tags.write_tag(Tag::Unknown(50706), [1u8, 4, 0, 0])?;
    tags.write_tag(Tag::Unknown(50707), [1u8, 0, 0, 0])?;
    tags.write_tag(Tag::Unknown(50708), format!("Nikon {model}").as_str())?;
    tags.write_tag(Tag::Unknown(50778), 23u16)?; // D50
    // The LS-50, 5000 and 9000 share the same D50 colourants. Older
    // profiles use lookup tables with no invertible matrix. Give raw readers
    // a linear sRGB (D50) approximation for those. Never transform the samples.
    let xyz_to_rgb = match metadata.model {
        Model::Ls50 | Model::Ls5000 | Model::Ls9000 => [
            2703587, -1033324, -696078, -1070546, 2387852, -430484, 0, 0, 1211767,
        ],
        Model::Ls40 | Model::Ls4000 | Model::Ls8000 => [
            3133856, -1616867, -490615, -978768, 1915141, 33454, 71945, -228991, 1405243,
        ],
    };
    tags.write_tag(
        Tag::Unknown(50721),
        xyz_to_rgb.map(|n| SRational { n, d: 1_000_000 }),
    )?;
    tags.write_tag(Tag::Unknown(50728), [1; 3].map(|n| Rational { n, d: 1 }))?;
    tags.write_tag(Tag::ResolutionUnit, ResolutionUnit::Inch.to_u16())?;
    tags.write_tag(Tag::XResolution, Rational { n: dpi, d: 1 })?;
    tags.write_tag(Tag::YResolution, Rational { n: dpi, d: 1 })?;
    tags.write_tag(PRIVATE_DATA, metadata.encode(!ir.is_empty()))?;
    if let Some(view) = comparison {
        tags.write_tag(
            super::exposure::TAG,
            view.encode((width, height), None)?.as_slice(),
        )?;
    }
    if let Some(description) = info.description(!ir.is_empty()) {
        tags.write_tag(Tag::ImageDescription, description.as_str())?;
    }
    let gamma = OutputGamma::new(2.2).expect("positive gamma");
    let mut pixels = Vec::new();
    for y in (0..height as usize).step_by(step as usize) {
        for x in (0..width as usize).step_by(step as usize) {
            let i = y * width as usize + x;
            let pixel = rgb.map(|plane| gamma.encode_8(plane[i]));
            pixels.extend(info.preview_gain.map_or(pixel, |gain| gain.apply(pixel)));
        }
    }
    preview.write_data(&pixels)?;

    if ir.is_empty() {
        return Ok(());
    }
    let mut infrared = encoder.new_image::<Gray16>(width, height)?;
    let tags = infrared.encoder();
    tags.write_tag(Tag::NewSubfileType, 4u32)?;
    tags.write_tag(Tag::ResolutionUnit, ResolutionUnit::Inch.to_u16())?;
    tags.write_tag(Tag::XResolution, Rational { n: dpi, d: 1 })?;
    tags.write_tag(Tag::YResolution, Rational { n: dpi, d: 1 })?;
    infrared.write_data(ir)?;
    Ok(())
}
