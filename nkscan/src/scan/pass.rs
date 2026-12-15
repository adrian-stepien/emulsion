//! Taking one scan pass over the film
//!
//! Every kind of pass, thumbnail, prescan and scan alike, is the same four
//! commands. The I/O lives on [`Session`](crate::session::Session); this module holds the pure types
//! and the decoder builder.

use crate::{
    error::Error,
    protocol::{
        caps::set_window::ColorInterleaving,
        curves::Curves,
        data::CooperativeAction,
        decode::{Image, Samples, filled_columns},
        image::Layout,
        window::Channel,
    },
};

pub(crate) const RGB: [Channel; 3] = [Channel::Red, Channel::Green, Channel::Blue];

pub(crate) fn rgb_indices(layout: &Layout, op: &'static str) -> Result<[usize; 3], Error> {
    let ids: Vec<_> = layout.colors().collect();
    let indices = RGB.map(|want| ids.iter().position(|&id| Channel::from(id) == want));
    if let [Some(r), Some(g), Some(b)] = indices {
        Ok([r, g, b])
    } else {
        Err(Error::Unsupported {
            op,
            reason: format!("needs a red, green and blue plane, this pass has {ids:?}"),
        })
    }
}

pub(crate) fn rgb_mut(colors: &mut [Vec<u16>], indices: [usize; 3]) -> [&mut [u16]; 3] {
    colors
        .get_disjoint_mut(indices)
        .expect("three distinct color planes")
        .map(Vec::as_mut_slice)
}

/// A finished scan pass
///
/// The samples are the caller's buffer, so this struct carries only what describes them
#[derive(Debug, Clone)]
pub struct Pass {
    /// The stream's shape, as far as 2-10's formula describes it
    pub layout: Layout,
    /// What the unit asked the host to do with the data, if anything
    pub cooperation: Vec<CooperativeAction>,
    /// Whether every block the layout promised arrived
    pub complete: bool,
    /// How many of them did. A pass can come back short, and one that comes
    /// back with none is a pass the unit gave nothing for
    pub blocks: usize,
    /// Image rows and columns: the sensor (the layout's pixels) and the feed
    /// (its lines)
    pub rows: usize,
    pub cols: usize,
}

impl Pass {
    /// The image this pass filled
    ///
    /// The tail of a short pass is padding, and zeros read flatter down the
    /// sensor than film does. Anything that measures the pass has to stop
    /// where the data stops
    pub fn image<'a>(&self, samples: &'a Samples) -> Result<Image<'a>, Error> {
        let planes: Vec<&[u16]> = samples.colors.iter().map(Vec::as_slice).collect();
        let cols = filled_columns(&planes, self.rows, self.cols);
        Image::partial(&self.layout, samples, cols)
    }

    /// Keep only the feed columns `columns`, in that order, in `samples` and in this pass
    pub fn keep_columns(&mut self, samples: &mut Samples, columns: &[usize]) {
        let (rows, stride) = (self.rows, self.cols);
        let gather = |plane: &mut Vec<u16>| {
            *plane = (0..rows)
                .flat_map(|y| columns.iter().map(move |&x| (y, x)))
                .map(|(y, x)| plane[y * stride + x])
                .collect();
        };
        samples.colors.iter_mut().for_each(gather);
        if let Some(ir) = samples.ir.as_mut().filter(|ir| !ir.is_empty()) {
            gather(ir);
        }
        self.cols = columns.len();
        self.layout.lines = columns.len() as u32;
    }
}

/// How far along a pass is, reported once per chunk
///
/// `total` is the layout's own arithmetic and the cooperative modes can make it
/// wrong, so a pass can finish short of it or run past. [`Pass::complete`] is
/// what answers whether everything arrived
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Bytes taken off the unit so far
    pub bytes: u64,
    /// Bytes the layout says the pass holds
    pub total: u64,
    /// Blocks the decoder has unscrambled
    pub blocks: usize,
}

/// A borrow of the image buffers while a pass is in progress.
pub struct PartialPass<'a> {
    pub(crate) layout: &'a Layout,
    pub(crate) samples: &'a Samples,
    pub(crate) columns: usize,
    pub(crate) inversion: Option<&'a crate::scan::ls5000::NegativeInversion>,
}

impl<'a> PartialPass<'a> {
    /// Resolution of the active pass in dots per inch.
    pub fn dpi(&self) -> u32 {
        self.layout.dpi
    }

    /// Colour-negative fit for this exposure, if the meter has one.
    /// Apply only to a display copy of the linear samples.
    pub fn negative_inversion(&self) -> Option<&'a crate::scan::ls5000::NegativeInversion> {
        self.inversion
    }

    /// The decoded portion so far, with the final raster width in `Image::stride`.
    pub fn image(&self) -> Result<Image<'a>, Error> {
        Image::partial(self.layout, self.samples, self.columns)
    }
}

/// Build a decoder for a scan pass, applying CCD correction only for multi-line
pub fn decoder<'a>(
    layout: &Layout,
    curves: Option<&'a Curves>,
) -> Result<crate::protocol::decode::Decoder<'a>, Error> {
    let decoder = crate::protocol::decode::Decoder::new(layout)?;
    match curves.filter(|_| {
        layout
            .interleaving
            .contains(ColorInterleaving::MULTILINE_SIMULTANEOUS)
    }) {
        Some(curves) => Ok(decoder.correcting(curves)),
        None => Ok(decoder),
    }
}
