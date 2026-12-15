//! Optional full-resolution display data for comparing a dual exposure.
//! Keep this outside DNGPrivateData and the image planes so ordinary reads,
//! ICE and TIFF exports never need to unpack it.
use super::OutputGamma;
use anyhow::{Result, ensure};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::io::{Read, Seek, Write};
use tiff::{
    decoder::Decoder,
    tags::{Tag, Type},
};

pub(crate) const TAG: Tag = Tag::Unknown(65021);
/// The verified RGB exposure ratio of the second pass to the base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureStep {
    One,
    Two,
}

impl ExposureStep {
    pub fn factor(self) -> u32 {
        match self {
            Self::One => 2,
            Self::Two => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::One => "+1 EV",
            Self::Two => "+2 EV",
        }
    }

    // Preserve the original identifier for existing +2 EV files.
    fn header(self) -> &'static [u8; 9] {
        match self {
            Self::One => b"nkscan+1\x01",
            Self::Two => b"nkscan+2\x01",
        }
    }
}

/// One display pixel per captured pixel, before any ICE or display gain.
/// The first three bytes are first-pass RGB minus merged RGB (wrapping,
/// gamma 2.2). The fourth is the long-pass share, 0 and 255 reserved for
/// pure base and pure long. The final three bytes hold the aligned
/// long-pass display RGB. This data never feeds the image processing path.
pub struct ExposurePreview {
    pub pixels: Vec<[u8; 7]>,
    pub step: ExposureStep,
}

/// A direct TIFF stores pre-ICE merged RGB too. A DNG already contains it.
pub struct ExposureViews {
    pub passes: ExposurePreview,
    pub merged: Option<Vec<[u8; 3]>>,
}

type TiffSource<'a> = ([u32; 4], [&'a [u16]; 3]);

impl ExposurePreview {
    pub(super) fn encode(
        &self,
        dimensions: (u32, u32),
        tiff: Option<TiffSource<'_>>,
    ) -> Result<Vec<u8>> {
        let (w, h) = dimensions;
        ensure!(
            Some(self.pixels.len()) == (w as usize).checked_mul(h as usize),
            "Exposure preview dimensions differ from the scan"
        );
        let mut bytes = self.step.header().to_vec();
        bytes.push(u8::from(tiff.is_some()));
        let mut stream = ZlibEncoder::new(bytes, Compression::fast());
        if let Some(([left, top, right, bottom], rgb)) = tiff {
            // A TIFF may have ICE baked in. Retain the uncleaned merged view
            // too, and never include data outside the user's crop.
            let gamma = OutputGamma::new(2.2).unwrap();
            let rows = (top..bottom).map(|y| {
                let start = y as usize * w as usize + left as usize;
                start..start + (right - left) as usize
            });
            for row in rows.clone() {
                stream.write_all(self.pixels[row].as_flattened())?;
            }
            let mut line = Vec::with_capacity((right - left) as usize * 3);
            for row in rows {
                line.clear();
                for i in row {
                    line.extend(rgb.map(|channel| gamma.encode_8(channel[i])));
                }
                stream.write_all(&line)?;
            }
        } else {
            stream.write_all(self.pixels.as_flattened())?;
        }
        Ok(stream.finish()?)
    }

    /// A damaged or missing preview must not make a scan unreadable. Skip
    /// unknown versions and bound both compressed and decompressed sizes.
    pub fn read<R: Read + Seek>(
        decoder: &mut Decoder<R>,
        size: [usize; 2],
        tiff: bool,
    ) -> Option<ExposureViews> {
        let n = size[0].checked_mul(size[1])?;
        let mut ifd = decoder.image_ifd();
        let entry = ifd.find_entry(TAG)?;
        let len = usize::try_from(entry.count()).ok()?;
        let header = ExposureStep::Two.header().len() + 1;
        if entry.field_type() != Type::BYTE
            || n == 0
            || n > 32_000_000
            || len < header
            || len > n * 11 + 1024
        {
            return None;
        }
        let mut bytes = vec![0; len];
        if ifd.find_tag_bytes(TAG, &mut bytes, 0).ok()?? != len
            || bytes[header - 1] != u8::from(tiff)
        {
            return None;
        }
        let step = [ExposureStep::One, ExposureStep::Two]
            .into_iter()
            .find(|s| bytes.starts_with(s.header()))?;
        let mut stream = ZlibDecoder::new(&bytes[header..]);
        let mut delta = vec![[0; 7]; n];
        stream.read_exact(delta.as_flattened_mut()).ok()?;
        let merged = if tiff {
            let mut rgb = vec![[0; 3]; n];
            stream.read_exact(rgb.as_flattened_mut()).ok()?;
            Some(rgb)
        } else {
            None
        };
        if stream.read(&mut [0]).ok()? != 0 || stream.total_in() != (len - header) as u64 {
            return None;
        }
        Some(ExposureViews {
            passes: Self {
                pixels: delta,
                step,
            },
            merged,
        })
    }
}
