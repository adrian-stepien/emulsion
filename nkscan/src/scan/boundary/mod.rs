//! Find frame boundaries in a thumbnail using Nikon Scan's layout rules.
//!
//! [`perforation`] handles 35 mm strips with perforation records (8Eh and 8Fh).
//! [`rectangle`] handles 120 film in holders with frame rectangles (88h).

mod core;
#[cfg(test)]
pub(crate) mod fixtures;
pub mod perforation;
pub mod rectangle;

use crate::{protocol::decode::Image, scan::profile::Film};
use core::Gray;

/// Nikon Scan's inverting lookup for negatives, 256 entries each for red, green and blue
static NEGATIVE_LUT: &[u8; 768] = include_bytes!("negative_lut.bin");

/// The LS-5000 clips samples above 255 before measuring the frame edges.
pub(crate) fn saturating(u: u16, shift: u32) -> u8 {
    if u > 0xff {
        255
    } else {
        ((u & 0xff) >> shift) as u8
    }
}

/// The LS-9000 uses the top eight bits of each sample.
pub(crate) fn top_bits(u: u16, shift: u32) -> u8 {
    (u >> shift) as u8
}

/// Convert the selected columns to an 8-bit grayscale strip in feed order.
///
/// Lines after `columns` are zero samples, and the negative lookup also applies to them.
pub(crate) fn analysis_image(
    image: &Image,
    columns: &[usize],
    film: Film,
    lines: usize,
    positive: fn(u16, u32) -> u8,
) -> Gray {
    let shift = u32::from(image.bits.saturating_sub(8));
    let negative = film.is_negative();
    let eight = |c: usize, u: u16| -> u32 {
        if negative {
            u32::from(NEGATIVE_LUT[c * 256 + usize::from((u >> shift) & 0xff)])
        } else {
            u32::from(positive(u, shift))
        }
    };
    let h = image.rows;
    let mut px = vec![0u8; lines * h];
    for x in 0..lines {
        let src = columns.get(x).copied();
        for y in 0..h {
            let sum: u32 = (0..3)
                .map(|c| {
                    let u = src.map_or(0, |s| image.colors[c][y * image.stride + s]);
                    eight(c, u)
                })
                .sum();
            px[y * lines + x] = (sum / 3) as u8;
        }
    }
    Gray { w: lines, h, px }
}
