//! Read-only checks in sensor coordinates, before ICE or display adjustments.

use crate::preview;
use nkscan::{
    protocol::decode::Image,
    scan::{hdri, profile::Film},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

const MIN_FRAMES: usize = 6;

fn usable(image: &Image<'_>) -> bool {
    image.bits == 16 && image.stride >= 64 && image.rows >= 30 && image.colors.len() == 3
}

// Median contrast against adjacent sensor rows across 32 sections of the feed.
// One speck, or a short horizontal edge, should not dominate a whole row.
fn dark_rows(g: &[u16], w: usize, h: usize) -> Vec<usize> {
    const BLOCKS: usize = 32;
    let len = (w - 2 * (w / 15)) / BLOCKS;
    let sums = |y: usize| -> [u64; BLOCKS] {
        std::array::from_fn(|b| {
            let i = y * w + w / 15 + b * len;
            g[i..i + len].iter().map(|&x| u64::from(x)).sum()
        })
    };
    let top = h / 15;
    let mut above = sums(top - 1);
    let mut current = sums(top);
    let mut candidates = Vec::new();
    for y in top..h - top {
        let below = sums(y + 1);
        let mut contrast: [f32; BLOCKS] = std::array::from_fn(|i| {
            let reference = (above[i] + below[i]) as f32 * 0.5;
            (current[i] as f32 - reference) / reference.max(512.0 * len as f32)
        });
        contrast.sort_unstable_by(f32::total_cmp);
        if (contrast[15] + contrast[16]) * 0.5 < -0.006 {
            candidates.push(y);
        }
        above = current;
        current = below;
    }
    candidates
}

pub struct Report {
    id: u64,
    dpi: u32,
    height: usize,
    film: Film,
    rows: Vec<usize>,
}

pub fn from_master(master: &hdri::Scan) -> Option<Arc<Report>> {
    analyse(
        &preview::master_image(master),
        master.dpi,
        master.metadata.as_ref()?.film,
    )
}

pub fn analyse(image: &Image<'_>, dpi: u32, film: Film) -> Option<Arc<Report>> {
    if !usable(image) || image.cols != image.stride {
        return None;
    }
    let (w, h) = (image.cols, image.rows);
    let mut hash = DefaultHasher::new();
    (w, h, dpi).hash(&mut hash);
    // Reopening a file must not count as another frame.
    for plane in &image.colors {
        for y in (h / 15..h - h / 15).step_by(16) {
            for x in (w / 15..w - w / 15).step_by(16) {
                plane[y * w + x].hash(&mut hash);
            }
        }
    }
    Some(Arc::new(Report {
        id: hash.finish(),
        dpi,
        height: h,
        film,
        rows: dark_rows(image.colors[1], w, h),
    }))
}

#[derive(Default)]
pub struct History {
    reports: Vec<Arc<Report>>,
    warning: Option<Warning>,
}

pub struct Warning {
    row: usize,
    pub hits: usize,
    reference: Arc<Report>,
}

impl Warning {
    pub fn position(&self, report: &Report) -> Option<f32> {
        (report.matches(&self.reference) && report.rows.contains(&self.row))
            .then(|| (self.row as f32 + 0.5) / report.height as f32)
    }
}

impl Report {
    fn matches(&self, other: &Self) -> bool {
        self.dpi == other.dpi && self.height == other.height && self.film == other.film
    }
}

impl History {
    fn record(&mut self, report: &Arc<Report>) {
        if !self.reports.iter().any(|item| item.id == report.id) {
            self.reports.push(report.clone());
        }
    }

    pub fn replace(&mut self, old: Option<&Arc<Report>>, report: &Arc<Report>) {
        if let Some(old) = old {
            self.reports.retain(|item| item.id != old.id);
        }
        self.record(report);
        if self.reports.len() > 60 {
            self.reports.remove(0);
        }
        let group = self.comparable(report);
        self.warning = recurring(recent(&group))
            .into_iter()
            .max_by_key(|&(_, hits)| hits)
            .map(|(row, hits)| Warning {
                row,
                hits,
                reference: report.clone(),
            });
    }

    pub fn warning(&self) -> Option<&Warning> {
        self.warning.as_ref()
    }

    fn comparable(&self, reference: &Report) -> Vec<&Report> {
        self.reports
            .iter()
            .map(Arc::as_ref)
            .filter(|r| r.matches(reference))
            .collect()
    }
}

// Keep new streaks visible even after a long run of clean frames.
fn recent<'a>(frames: &'a [&'a Report]) -> &'a [&'a Report] {
    &frames[frames.len().saturating_sub(MIN_FRAMES)..]
}

fn recurring(frames: &[&Report]) -> Vec<(usize, usize)> {
    if frames.len() < MIN_FRAMES {
        return Vec::new();
    }
    let mut counts = vec![0; frames[0].height];
    for frame in frames {
        for &y in &frame.rows {
            counts[y] += 1;
        }
    }
    counts
        .into_iter()
        .enumerate()
        .filter(|&(_, n)| n * 5 >= frames.len() * 4)
        .collect()
}

#[cfg(test)]
mod tests;
