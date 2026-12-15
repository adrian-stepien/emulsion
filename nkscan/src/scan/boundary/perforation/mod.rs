//! Locate frames on strips using the perforations counted by the scanner.
//!
//! [`resample`] the thumbnail against the 8Eh records, find the [`frames`], and make the 8Fh [`table`].

mod adjust;
mod resample;
mod search;

use super::{analysis_image, saturating};
use crate::{
    protocol::{
        data::{BoundaryType2, FramePosition, PerfInformation},
        decode::Image,
    },
    scan::profile::Film,
};
use resample::Spec;
use std::ops::RangeInclusive;
use tracing::*;

/// Resampled lines in one frame
const FRAME_LINES: usize = 144;

/// The maximum nudge in lines
const MAX_NUDGE: i64 = 144;

/// The pass lines that Nikon keeps, as indices into `perfs`
pub fn resample(perfs: &PerfInformation, optical_dpi: u16, line_pitch: u32) -> Vec<usize> {
    resample::resample(&perfs.perfs, &Spec::for_dpi(optical_dpi), line_pitch)
}

/// The first line of each frame in the [`resample`]d thumbnail; `frames` is the number the strip holds
pub fn frames(
    image: &Image,
    perfs: &PerfInformation,
    optical_dpi: u16,
    line_pitch: u32,
    film: Film,
    frames: usize,
) -> Option<Vec<usize>> {
    if image.colors.len() < 3 {
        return None;
    }
    let kept = resample(perfs, optical_dpi, line_pitch);
    let valid = kept.len();
    if valid == 0 {
        return None;
    }
    // The resampled lines, then lines up to two frames past the last
    let lines = ((frames + 2) * FRAME_LINES).min(image.stride);
    // Nikon turns the image only if it has more lines than pixels
    if lines < image.rows {
        return None;
    }
    let gray = analysis_image(image, &kept, film, lines, saturating);
    let found = search::search(gray, frames, film.is_negative())?;
    let found = adjust::adjust(&found, valid as i64)?;
    debug!(?found, valid, "frames on the resampled thumbnail");
    // Nikon reads a line below 1 as line 1
    Some(
        found
            .iter()
            .map(|&(s, _)| usize::try_from(s).unwrap_or(0))
            .collect(),
    )
}

/// The 8Fh table for frames at `lines` of the resampled `kept`
pub fn table(
    perfs: &PerfInformation,
    optical_dpi: u16,
    kept: &[usize],
    lines: impl IntoIterator<Item = i64>,
) -> BoundaryType2 {
    let spec = Spec::for_dpi(optical_dpi);
    let valid = kept.len() as i64;
    let mut frames: Vec<FramePosition> = lines
        .into_iter()
        .filter_map(|line| {
            let r = perfs.at(*kept.get(line.clamp(1, valid.max(1)) as usize - 1)?)?;
            Some(FramePosition::new(spec.address(r), r))
        })
        .collect();
    frames.sort_by_key(|f| f.top);
    BoundaryType2 { frames }
}

/// Lines Nikon shows before a frame's record line
const SHOWN_BEFORE: usize = 2;

/// The feed address of each line of the [`resample`]d thumbnail. The addresses never decrease
///
/// A line takes the record address of the line [`SHOWN_BEFORE`] lines after it.
/// Where that address is lower than the one before it, the line keeps the one before it.
/// This occurs where a decimal changes and past the end of the film.
pub(crate) fn addresses(perfs: &PerfInformation, optical_dpi: u16, kept: &[usize]) -> Vec<u32> {
    let spec = Spec::for_dpi(optical_dpi);
    let records: Vec<u32> = kept
        .iter()
        .filter_map(|&line| perfs.at(line))
        .scan(0, |last, r| {
            *last = spec.address(r).max(*last);
            Some(*last)
        })
        .collect();
    let last = records.len().saturating_sub(1);
    (0..records.len())
        .map(|i| records[(i + SHOWN_BEFORE).min(last)])
        .collect()
}

/// Recover full 35 mm gates when the gap search stacks them on the leader.
/// The picture and the perforations are from the same resampled pass. Keep
/// every usable position, even on a strip with just one exposed frame.
pub(crate) fn recover_strip(
    measured: &mut BoundaryType2,
    image: &Image<'_>,
    columns: &[u32],
    perfs: &PerfInformation,
    kept: &[usize],
    held: usize,
    length: u32,
) -> Option<usize> {
    let columns = columns.get(..image.cols)?;
    let first = *columns.first()?;
    let last = columns.last()?.checked_sub(length)?;
    let span = last.checked_sub(first)?;
    let spec = Spec::for_dpi(4000);
    let pitch = 8 * spec.pitch;
    if held == 0 {
        return None;
    }
    let picture = crate::scan::strip::isolated_picture(image, FRAME_LINES);
    let clustered = measured
        .frames
        .windows(2)
        .any(|p| p[1].top.saturating_sub(p[0].top) < length * 9 / 10);
    if picture.is_none() && !clustered && !measured.frames.is_empty() {
        return None;
    }

    // Position the grid in scanner addresses. Centre the gate on the
    // photograph, or centre the grid on the strip if it is entirely blank.
    let centre = picture.map(|run| columns[run.start.midpoint(run.end)]);
    let (origin, count) = if let Some(mid) = centre {
        // Fit blank positions outwards from the photo. A partial piece of
        // leader must never force the photograph out of its own window.
        let start = mid.saturating_sub(length / 2).clamp(first, last);
        let before = ((start - first) / pitch).min(held as u32 - 1);
        let after = (last - start) / pitch;
        (
            start - before * pitch,
            held.min((before + 1 + after) as usize),
        )
    } else {
        let count = held.min(1 + (span / pitch) as usize);
        let slack = span - (count as u32 - 1) * pitch;
        (first + slack / 2, count)
    };

    // Use real encoder records. Addresses can briefly run backwards at
    // phase boundaries, so don't binary-search the raw records.
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let target = origin + i as u32 * pitch;
        let min = frames
            .last()
            .map_or(first, |p: &FramePosition| p.top + length);
        let max = last - (count - i - 1) as u32 * length;
        let record = kept
            .iter()
            .filter_map(|&line| perfs.at(line))
            .map(|r| FramePosition::new(spec.address(r), r))
            .filter(|r| (min..=max).contains(&r.top))
            .min_by_key(|r| r.top.abs_diff(target))?;
        frames.push(record);
    }
    measured.frames = frames;
    let mid = centre?;
    measured
        .frames
        .iter()
        .position(|frame| (frame.top + length / 2).abs_diff(mid) < length / 10)
}

/// The entry for a rectangle at `top`: the last record at or before `top`
pub fn record_at(perfs: &PerfInformation, optical_dpi: u16, top: u32) -> Option<FramePosition> {
    let spec = Spec::for_dpi(optical_dpi);
    let r = perfs.perfs.iter().rev().find(|r| spec.address(r) <= top)?;
    Some(FramePosition::new(top, r))
}

/// Take positions in strip image order. The nominal address derived from the
/// encoder can repeat or run backward at a phase change. The boundary's top
/// address selects a window; the measured record tells the feeder where to go.
pub(crate) fn frame_positions(
    perfs: &PerfInformation,
    kept: &[usize],
    pitch: u32,
    original: FramePosition,
    limits: RangeInclusive<i32>,
) -> Option<Vec<(i32, FramePosition)>> {
    let pitch = i32::try_from(pitch).ok().filter(|&pitch| pitch > 0)?;
    let records: Vec<_> = kept
        .iter()
        .map(|&index| perfs.at(index))
        .collect::<Option<_>>()?;
    let start = records
        .iter()
        .position(|record| FramePosition::new(original.top, record) == original)?
        as i32;
    let first = (*limits.start() / pitch).max(-start);
    let last = (*limits.end() / pitch).min(records.len() as i32 - 1 - start);
    let mut positions = Vec::new();
    for column in first..=last {
        let offset = column * pitch;
        let top = original.top.checked_add_signed(offset)?;
        let record = records[(start + column) as usize];
        // Some thumbnail rows repeat a reading. There is no step between them.
        let repeats = column != 0 && record == records[(start + column - column.signum()) as usize];
        if !repeats {
            positions.push((offset, FramePosition::new(top, record)));
        }
    }
    Some(positions)
}

/// The nudge range of a frame at line `start`
pub fn nudge_range(valid: usize, start: usize) -> RangeInclusive<i64> {
    let (start, valid) = (start as i64, valid as i64);
    let max = if ((valid - start) as u32) <= MAX_NUDGE as u32 {
        0
    } else {
        (valid - (start + MAX_NUDGE)).min(MAX_NUDGE)
    };
    -start.min(MAX_NUDGE)..=max
}

#[cfg(test)]
mod tests;
