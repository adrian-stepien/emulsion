use super::*;

// Keep the original, unadjusted Find frames images as the reference. The film
// borders and edge lettering move slightly between feeds, so omit the edges.
const COLS: usize = 16;
const ROWS: usize = 10;
pub(super) const CELLS: usize = COLS * ROWS;

pub(super) fn fingerprint(image: &egui::ColorImage) -> Vec<[u8; 3]> {
    let [width, height] = image.resolution();
    if width < COLS + 2 || height < ROWS + 2 {
        return Vec::new();
    }
    let mut cells = Vec::with_capacity(CELLS);
    for row in 1..=ROWS {
        for col in 1..=COLS {
            let mut sum = [0u32; 3];
            let mut pixel_count = 0;
            for y in row * height / (ROWS + 2)..(row + 1) * height / (ROWS + 2) {
                for x in col * width / (COLS + 2)..(col + 1) * width / (COLS + 2) {
                    let pixel = image.pixels()[y * width + x];
                    for (total, channel) in sum.iter_mut().zip(pixel.to_array()) {
                        *total += u32::from(channel);
                    }
                    pixel_count += 1;
                }
            }
            cells.push(sum.map(|total| (total / pixel_count) as u8));
        }
    }
    cells
}

#[derive(PartialEq, Debug)]
pub(super) enum Match {
    New,
    Certain(usize),
    Check(Vec<usize>),
}

// Errors are RMS differences in 8-bit RGB levels. A tentative match can
// appear in the picker. Restoring a queue needs a closer, unambiguous match.
const MAX_CANDIDATE_MEAN: f32 = 14.;
const MAX_CANDIDATE_WORST: f32 = 26.;
const MAX_RESTORE_MEAN: f32 = 6.;
const MAX_RESTORE_WORST: f32 = 11.;
const MIN_RUNNER_UP_GAP: f32 = 4.;
const MIN_DISTINCT_FRAMES: usize = 2;

struct Candidate {
    index: usize,
    mean_error: f32,
    can_restore: bool,
}

fn score(index: usize, saved: &Strip, incoming: &Strip) -> Option<Candidate> {
    if saved.film != incoming.film || saved.frames.len() != incoming.frames.len() {
        return None;
    }
    let mut distinct = 0;
    let mut worst_error = 0.0_f32;
    let mut total_error = 0.;
    for (saved_frame, new_frame) in saved.frames.iter().zip(&incoming.frames) {
        let reference = &saved_frame.signature;
        let observed = &new_frame.signature;
        if reference.len() != CELLS || observed.len() != CELLS {
            return None;
        }
        let mut difference = 0.;
        let mut contrast = 0.;
        for channel in 0..3 {
            // Allow a small brightness shift between feeds on each channel.
            const MAX_DRIFT: f32 = 8.;
            let mean = |cells: &[[u8; 3]]| {
                cells.iter().map(|cell| cell[channel] as f32).sum::<f32>() / CELLS as f32
            };
            let saved_mean = mean(reference);
            let new_mean = mean(observed);
            let drift = (saved_mean - new_mean).clamp(-MAX_DRIFT, MAX_DRIFT);
            for (old_cell, new_cell) in reference.iter().zip(observed) {
                let old = old_cell[channel] as f32;
                let new = new_cell[channel] as f32;
                difference += (old - new - drift).powi(2);
                contrast += (old - saved_mean).abs().min((new - new_mean).abs()).powi(2);
            }
        }
        // Blank leaders can have a low error without identifying the strip.
        const MIN_CONTRAST: f32 = 7.;
        const MAX_ERROR_TO_CONTRAST: f32 = 0.38;
        let rms = |sum: f32| (sum / (CELLS * 3) as f32).sqrt();
        let error = rms(difference);
        let detail = rms(contrast);
        if detail > MIN_CONTRAST && error < detail * MAX_ERROR_TO_CONTRAST {
            distinct += 1;
        }
        total_error += error;
        worst_error = worst_error.max(error);
    }
    let mean_error = total_error / saved.frames.len() as f32;
    (mean_error < MAX_CANDIDATE_MEAN && worst_error < MAX_CANDIDATE_WORST).then_some(Candidate {
        index,
        mean_error,
        can_restore: distinct >= MIN_DISTINCT_FRAMES
            && mean_error < MAX_RESTORE_MEAN
            && worst_error < MAX_RESTORE_WORST,
    })
}

pub(super) fn identify(strips: &[Strip], incoming: &Strip) -> Match {
    let mut matches = strips
        .iter()
        .enumerate()
        .filter_map(|(index, saved)| score(index, saved, incoming))
        .collect::<Vec<_>>();
    matches.sort_by(|a, b| a.mean_error.total_cmp(&b.mean_error));
    let Some(best) = matches.first() else {
        return Match::New;
    };
    if best.can_restore
        && matches
            .get(1)
            .is_none_or(|next| next.mean_error > best.mean_error + MIN_RUNNER_UP_GAP)
    {
        Match::Certain(best.index)
    } else {
        Match::Check(
            matches
                .into_iter()
                .map(|candidate| candidate.index)
                .collect(),
        )
    }
}
