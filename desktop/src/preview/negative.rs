use super::region_samples;
use eframe::egui::{Color32, ColorImage};
use nkscan::protocol::decode::Image;

/// A display-only inversion estimated from the negative's RGB. The older
/// HDRi files do not contain the Nikon prescan and exposure used by its curves.
pub(super) struct ImportedNegative {
    tables: [Vec<u8>; 3],
}

impl ImportedNegative {
    pub(super) fn fit(image: &Image<'_>) -> Option<Self> {
        let (cols, rows) = (image.cols, image.rows);
        let step = cols.max(rows).div_ceil(256).max(1);
        // Keep the film holder, clear film border and edge printing out of the fit.
        let (x_margin, y_margin) = (cols / 16, rows / 16);
        let mut channels = [Vec::new(), Vec::new(), Vec::new()];
        for y in (y_margin..rows - y_margin).step_by(step) {
            for x in (x_margin..cols - x_margin).step_by(step) {
                let i = y * image.stride + x;
                for (samples, plane) in channels.iter_mut().zip(&image.colors) {
                    samples.push(plane[i]);
                }
            }
        }
        let mut levels = [(0.0, 0.0); 3];
        for (level, samples) in levels.iter_mut().zip(&mut channels) {
            let last = samples.len().checked_sub(1)?;
            let tail = last / 100;
            let low = (*samples.select_nth_unstable(tail).1).max(1);
            let high = *samples.select_nth_unstable(last - tail).1;
            if high <= low {
                return None;
            }
            *level = (f32::from(low).ln(), f32::from(high).ln());
        }

        // Work in density so that each channel's different exposure and film
        // base are removed by the same two reference points.
        let tables = levels.map(|(low, high)| {
            (0..=u16::MAX)
                .map(|sample| {
                    let density = (high - f32::from(sample.max(1)).ln()) / (high - low);
                    (density.clamp(0.0, 1.0) * 255.0).round() as u8
                })
                .collect()
        });
        Some(Self { tables })
    }

    pub(super) fn render(&self, image: &Image<'_>) -> ColorImage {
        let pixels = region_samples(image, 0..image.cols, 0..image.rows)
            .map(|rgb| {
                let [r, g, b] = std::array::from_fn(|c| self.tables[c][usize::from(rgb[c])]);
                Color32::from_rgb(r, g, b)
            })
            .collect();
        ColorImage::new([image.cols, image.rows], pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_preview_removes_unequal_channel_transmission_and_keeps_the_same_scale_after_ice() {
        fn image(planes: &[Vec<u16>; 3], cols: usize, rows: usize) -> Image<'_> {
            Image {
                colors: planes.each_ref().map(Vec::as_slice).to_vec(),
                ir: &[],
                rows,
                cols,
                stride: cols,
                bits: 16,
            }
        }

        let (cols, rows) = (128, 64);
        let colors = [4, 2, 1].map(|gain| {
            (0..cols * rows)
                .map(|i| {
                    let x = i % cols;
                    if x < cols / 16 || x >= cols - cols / 16 {
                        u16::MAX
                    } else {
                        (150 + x as u16 * 20) * gain
                    }
                })
                .collect::<Vec<_>>()
        });
        let fit = ImportedNegative::fit(&image(&colors, cols, rows)).unwrap();
        let before = fit.render(&image(&colors, cols, rows));
        let sample = before.pixels()[cols / 2];
        assert!(sample.r() > 50 && sample.r() < 220);
        assert_eq!(sample, Color32::from_gray(sample.r()));
        assert_eq!(before.pixels()[0], Color32::BLACK);

        let mut cleaned = colors.clone();
        cleaned[0][cols / 2] = 6400;
        let after = fit.render(&image(&cleaned, cols, rows));
        assert_ne!(sample, after.pixels()[cols / 2]);
        assert_eq!(
            before.pixels()[cols / 2 + 1..],
            after.pixels()[cols / 2 + 1..]
        );
        assert_eq!(before.pixels()[..cols / 2], after.pixels()[..cols / 2]);
    }
}
