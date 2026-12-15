use super::{CaptureInfo, Metadata, Model, PRIVATE_DATA, PreviewGain, Scan};
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use std::io::{BufReader, Read, Seek, SeekFrom};
use tiff::{
    decoder::{Decoder, IfdDecoder, ifd::Value},
    tags::{ByteOrder, CompressionMethod, Predictor, Tag},
};

const XMP: Tag = Tag::Unknown(700);
const LINEAR_RAW: u32 = 34892;
const INFRARED_MASK: u32 = 4;
// A full 6 × 9 cm frame at 4000 dpi is about 700 MiB of RGB16.
const MAX_IMAGE_BYTES: usize = 896 * 1024 * 1024;

pub fn read(file: impl Read + Seek) -> Result<Scan> {
    read_with_preview_gain(file).map(|(scan, _)| scan)
}

/// Read a master and the optional display correction from its preview directory.
pub fn read_with_preview_gain(file: impl Read + Seek) -> Result<(Scan, Option<PreviewGain>)> {
    read_with_capture_info(file).map(|(scan, info)| (scan, info.preview_gain))
}

/// Read the optional exposure and display information from the preview directory.
pub fn read_with_capture_info(file: impl Read + Seek) -> Result<(Scan, CaptureInfo)> {
    let mut decoder = Decoder::new(BufReader::new(file)).context("reading the DNG preview IFD")?;
    ensure!(
        decoder.find_tag_unsigned(Tag::Orientation)?.unwrap_or(1u16) == 1,
        "expected top-left DNG orientation"
    );
    let (metadata, infrared) = match nkscan_metadata(&mut decoder)? {
        Some((metadata, infrared)) => (Some(metadata), infrared),
        None => (None, true),
    };
    let info = if metadata.is_some() {
        decoder
            .get_tag_ascii_string(Tag::ImageDescription)
            .ok()
            .map(|text| CaptureInfo::parse(&text))
            .unwrap_or_default()
    } else {
        CaptureInfo::default()
    };
    let dpi = if metadata.is_some() {
        match (
            decoder.get_tag(Tag::XResolution)?,
            decoder.get_tag(Tag::YResolution)?,
            decoder.get_tag_u32(Tag::ResolutionUnit)?,
        ) {
            (Value::Rational(x, 1), Value::Rational(y, 1), 2) if x == y && x > 0 => x,
            _ => bail!("invalid capture DPI in the nkscan master"),
        }
    } else {
        capture_dpi(
            &decoder
                .get_tag_u8_vec(XMP)
                .context("missing or unreadable HDRi XMP metadata")?,
        )?
    };
    let sub_ifds = decoder
        .get_tag(Tag::SubIfd)
        .and_then(|tag| tag.into_ifd_vec())
        .context("missing or unreadable RGB SubIFD list")?;

    let mut rgb = None;
    for offset in sub_ifds {
        let directory = decoder.read_directory(offset)?;
        let mut tags = decoder.read_directory_tags(&directory);
        if tags.find_tag_unsigned(Tag::PhotometricInterpretation)? == Some(LINEAR_RAW)
            && tags.find_tag_unsigned(Tag::NewSubfileType)?.unwrap_or(0u32) == 0
        {
            ensure!(
                rgb.is_none(),
                "more than one full-resolution linear RGB image"
            );
            rgb = Some(Strips::from_tags(&mut tags, 3).context("unsupported RGB image")?);
        }
    }
    let rgb = rgb.context("missing full-resolution linear RGB SubIFD")?;

    let mut ir = None;
    while decoder.more_images() {
        decoder.next_image()?;
        if decoder.find_tag_unsigned(Tag::NewSubfileType)? == Some(INFRARED_MASK)
            && decoder.dimensions()? == rgb.dimensions
        {
            ensure!(ir.is_none(), "more than one matching infrared image");
            let mut tags = decoder.image_ifd();
            ensure!(
                tags.get_tag_u32(Tag::PhotometricInterpretation)? == 1,
                "infrared image must be grayscale with black at zero"
            );
            ir = Some(Strips::from_tags(&mut tags, 1).context("unsupported infrared image")?);
        }
    }
    if infrared {
        ensure!(
            ir.is_some(),
            "missing infrared image with the same dimensions as RGB"
        );
    } else {
        ensure!(
            ir.is_none(),
            "unexpected infrared image in an RGB-only master"
        );
    }

    let dimensions = rgb.dimensions;
    if let Some(metadata) = &metadata {
        metadata.validate(dimensions)?;
    }
    let rgb = rgb
        .read(&mut decoder)
        .context("reading full-resolution RGB strips")?;
    let ir = match ir {
        Some(strips) => {
            let [plane] = strips
                .read(&mut decoder)
                .context("reading infrared strips")?;
            plane
        }
        None => Vec::new(),
    };
    Ok((
        Scan {
            dimensions,
            dpi,
            rgb,
            ir,
            metadata,
        },
        info,
    ))
}

/// Check for nkscan capture settings without reading the RGB and infrared planes.
pub fn is_nkscan_master(file: impl Read + Seek) -> Result<bool> {
    let mut decoder = Decoder::new(BufReader::new(file)).context("reading the DNG preview IFD")?;
    Ok(nkscan_metadata(&mut decoder)?.is_some())
}

/// Check for SilverFast capture DPI without reading the RGB and infrared planes.
pub fn has_silverfast_capture_dpi(file: impl Read + Seek) -> Result<bool> {
    let mut decoder = Decoder::new(BufReader::new(file)).context("reading the DNG preview IFD")?;
    Ok(decoder
        .find_tag(XMP)?
        .and_then(|tag| tag.into_u8_vec().ok())
        .is_some_and(|xmp| capture_dpi(&xmp).is_ok()))
}

fn nkscan_metadata(decoder: &mut Decoder<impl Read + Seek>) -> Result<Option<(Metadata, bool)>> {
    decoder
        .find_tag(PRIVATE_DATA)?
        .map(Value::into_u8_vec)
        .transpose()?
        .as_deref()
        .filter(|data| data.starts_with(b"nkscan\0"))
        .map(|bytes| {
            let name = decoder
                .get_tag_ascii_string(Tag::Model)
                .context("missing scanner model")?;
            let model = match name.trim_end_matches('\0') {
                "SUPER COOLSCAN 5000 ED" => Model::Ls5000,
                name => Model::from_product(name).context("unknown scanner model in master")?,
            };
            Metadata::decode(bytes, model)
        })
        .transpose()
}

/// Read all four samples of an uncompressed RGBI TIFF on the decoder's current page.
/// The caller determines whether the fourth sample represents infrared.
pub fn read_uncompressed_rgbi(decoder: &mut Decoder<impl Read + Seek>) -> Result<[Vec<u16>; 4]> {
    read_rgbi_strips(decoder, false)
}

/// Read all four samples of a strip-based RGBI TIFF with no compression, LZW or Deflate.
/// The caller determines whether the fourth sample represents infrared.
pub fn read_rgbi(decoder: &mut Decoder<impl Read + Seek>) -> Result<[Vec<u16>; 4]> {
    read_rgbi_strips(decoder, true)
}

fn read_rgbi_strips(
    decoder: &mut Decoder<impl Read + Seek>,
    allow_compression: bool,
) -> Result<[Vec<u16>; 4]> {
    let mut tags = decoder.image_ifd();
    ensure!(
        tags.get_tag_u32(Tag::PhotometricInterpretation)? == 2,
        "expected RGBI TIFF photometric interpretation"
    );
    Strips::from_tags_with_compression(&mut tags, 4, allow_compression)?.read(decoder)
}

fn capture_dpi(xmp: &[u8]) -> Result<u32> {
    let mut reader = Reader::from_reader(xmp);
    loop {
        match reader.read_event().context("invalid HDRi XMP metadata")? {
            Event::Start(element) | Event::Empty(element) => {
                for attribute in element.attributes() {
                    let attribute = attribute.context("invalid HDRi XMP attribute")?;
                    if attribute.key.as_ref() == b"Silverfast:ScanRes" {
                        let dpi: u32 = std::str::from_utf8(&attribute.value)?
                            .trim()
                            .parse()
                            .context("invalid capture DPI in HDRi XMP metadata")?;
                        ensure!(dpi > 0, "capture DPI in HDRi XMP metadata must be positive");
                        return Ok(dpi);
                    }
                }
            }
            Event::Eof => bail!("missing capture DPI in HDRi XMP metadata"),
            _ => {}
        }
    }
}

struct Strips {
    dimensions: (u32, u32),
    rows_per_strip: usize,
    segments: Vec<(u64, u64)>,
    compression: StripCompression,
    horizontal_predictor: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StripCompression {
    None,
    Lzw,
    Deflate,
}

impl Strips {
    fn from_tags(tags: &mut IfdDecoder<'_>, channels: usize) -> Result<Self> {
        Self::from_tags_with_compression(tags, channels, false)
    }

    fn from_tags_with_compression(
        tags: &mut IfdDecoder<'_>,
        channels: usize,
        allow_compression: bool,
    ) -> Result<Self> {
        let width = tags.get_tag_u32(Tag::ImageWidth)?;
        let height = tags.get_tag_u32(Tag::ImageLength)?;
        let image_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(channels * 2));
        ensure!(
            image_bytes.is_some_and(|bytes| (1..=MAX_IMAGE_BYTES).contains(&bytes)),
            "invalid or oversized image dimensions ({width} × {height})"
        );
        let default_is_one = |tags: &mut IfdDecoder<'_>, tag| {
            tags.find_tag_unsigned(tag)
                .map(|value| value.unwrap_or(1u32) == 1)
        };
        ensure!(
            tags.find_tag_unsigned(Tag::SamplesPerPixel)?
                .unwrap_or(1usize)
                == channels
                && tags.get_tag_u16_vec(Tag::BitsPerSample)? == vec![16; channels]
                && tags
                    .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)?
                    .is_none_or(|formats| formats == vec![1; channels]),
            "expected {channels} unsigned 16-bit sample(s) per pixel"
        );
        ensure!(
            default_is_one(tags, Tag::Orientation)?
                && default_is_one(tags, Tag::PlanarConfiguration)?,
            "expected top-left orientation and interleaved samples"
        );
        let compression = match tags.find_tag_unsigned(Tag::Compression)? {
            None | Some(1) => StripCompression::None,
            Some(value) if allow_compression && value == CompressionMethod::LZW.to_u16() => {
                StripCompression::Lzw
            }
            Some(value)
                if allow_compression
                    && [CompressionMethod::Deflate, CompressionMethod::OldDeflate]
                        .iter()
                        .any(|mode| value == mode.to_u16()) =>
            {
                StripCompression::Deflate
            }
            _ => bail!("unsupported strip compression"),
        };
        let compressed = compression != StripCompression::None;
        let horizontal_predictor = compressed
            && tags.find_tag_unsigned(Tag::Predictor)? == Some(Predictor::Horizontal.to_u16());
        ensure!(
            (horizontal_predictor || default_is_one(tags, Tag::Predictor)?)
                && tags.find_entry(Tag::TileOffsets).is_none(),
            "unsupported strip compression or predictor"
        );
        let rows_per_strip = tags.find_tag_unsigned(Tag::RowsPerStrip)?.unwrap_or(height) as usize;
        ensure!(rows_per_strip > 0, "RowsPerStrip is zero");
        let offsets = tags.get_tag_u64_vec(Tag::StripOffsets)?;
        let byte_counts = tags.get_tag_u64_vec(Tag::StripByteCounts)?;
        let strip_count = (height as usize).div_ceil(rows_per_strip);
        ensure!(
            offsets.len() == strip_count && byte_counts.len() == strip_count,
            "strip count does not match the image dimensions"
        );
        for (i, &count) in byte_counts.iter().enumerate() {
            let rows = rows_per_strip.min(height as usize - i * rows_per_strip);
            let expected = rows as u64 * u64::from(width) * channels as u64 * 2;
            ensure!(
                if compressed {
                    count > 0
                } else {
                    count == expected
                },
                "strip {} has the wrong byte count",
                i + 1
            );
        }
        Ok(Self {
            dimensions: (width, height),
            rows_per_strip,
            segments: offsets.into_iter().zip(byte_counts).collect(),
            compression,
            horizontal_predictor,
        })
    }

    // The TIFF crate reads the SubIFD tags but doesn't decode DNG LinearRaw.
    // These uncompressed strips already contain the samples in file byte order.
    fn read<const N: usize>(
        self,
        decoder: &mut Decoder<impl Read + Seek>,
    ) -> Result<[Vec<u16>; N]> {
        let (width, height) = (self.dimensions.0 as usize, self.dimensions.1 as usize);
        let mut planes = std::array::from_fn(|_| Vec::with_capacity(width * height));
        let row_bytes = width * N * 2;
        let mut row = vec![0; row_bytes];
        let byte_order = decoder.byte_order();
        let mut push_pixels = |row: &[u8]| {
            // Decode a contiguous run of one channel at a time. The common
            // case (no predictor) has no dependency on the preceding pixel.
            let pixels = row.as_chunks::<2>().0.as_chunks::<N>().0;
            for (channel, plane) in planes.iter_mut().enumerate() {
                let values = pixels.iter().map(|pixel| match byte_order {
                    ByteOrder::LittleEndian => u16::from_le_bytes(pixel[channel]),
                    ByteOrder::BigEndian => u16::from_be_bytes(pixel[channel]),
                });
                if self.horizontal_predictor {
                    let mut previous = 0u16;
                    plane.extend(values.map(|delta| {
                        previous = previous.wrapping_add(delta);
                        previous
                    }));
                } else {
                    plane.extend(values);
                }
            }
        };
        let mut strip = Vec::new();
        let stream = decoder.inner();
        for (index, (offset, count)) in self.segments.into_iter().enumerate() {
            stream.seek(SeekFrom::Start(offset))?;
            let rows = self
                .rows_per_strip
                .min(height - index * self.rows_per_strip);
            match self.compression {
                StripCompression::Lzw => {
                    strip.resize(row_bytes * rows, 0);
                    let mut lzw =
                        weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8);
                    let result = lzw
                        .into_stream(strip.as_mut_slice())
                        .decode_all(BufReader::new((&mut *stream).take(count)));
                    result.status.context("invalid LZW strip")?;
                    ensure!(result.bytes_written == strip.len(), "short LZW strip");
                    for row in strip.chunks_exact(row_bytes) {
                        push_pixels(row);
                    }
                }
                StripCompression::Deflate => {
                    let mut data = flate2::read::ZlibDecoder::new((&mut *stream).take(count));
                    for _ in 0..rows {
                        data.read_exact(&mut row).context("invalid Deflate strip")?;
                        push_pixels(&row);
                    }
                    ensure!(
                        data.read(&mut [0]).context("invalid Deflate strip")? == 0,
                        "Deflate strip has more samples than expected"
                    );
                }
                StripCompression::None => {
                    let mut bytes = rows * row_bytes;
                    // A strip can cover a whole roll. Keep the read buffer bounded.
                    let batch = (1024 * 1024 / (N * 2)) * (N * 2);
                    while bytes > 0 {
                        let n = bytes.min(batch);
                        strip.resize(n, 0);
                        stream.read_exact(&mut strip)?;
                        push_pixels(&strip);
                        bytes -= n;
                    }
                }
            }
        }
        Ok(planes)
    }
}
