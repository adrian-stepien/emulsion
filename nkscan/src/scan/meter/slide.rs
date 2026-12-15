//! LS-5000 slide and Kodachrome metering from a reduced RGBI pass.

use super::boost_dim;
use crate::scan::{analog_gain::exposure_word, profile::Film};
use std::ops::RangeInclusive;

fn normalize_leak(leak: [u16; 3]) -> [f64; 3] {
    let defaults = [0.0036863, 0.003536, 0.001467];
    std::array::from_fn(|i| {
        if leak[i] == u16::MAX {
            defaults[i]
        } else {
            f64::from(leak[i]) * 0.000001
        }
    })
}

/// A region in the reduced preview, in the order of Nikon's RGBI raster.
#[derive(Clone)]
pub struct Region {
    pub rows: RangeInclusive<usize>,
    pub cols: RangeInclusive<usize>,
}

impl Region {
    fn contains(&self, row: usize, col: usize) -> bool {
        self.rows.contains(&row) && self.cols.contains(&col)
    }

    /// The region used to measure red and infrared levels.
    /// The adapter is the descriptor from the scanner's inquiry page C1.
    pub fn for_adapter(adapter: &str) -> Option<Self> {
        let (rows, cols) = match adapter {
            "Mount" | "Feeder" => (43..=368, 36..=245),
            "Strip" | "6Strip" | "36Strip" => (50..=375, 36..=245),
            "240" => (33..=283, 28..=178),
            _ => return None,
        };
        Some(Self { rows, cols })
    }

    /// Where Nikon measures peak RGB. None means it uses the entire raster.
    pub fn peak_for_adapter(adapter: &str, holder: Option<&str>) -> Option<Self> {
        let rows = match (adapter, holder) {
            ("Mount", Some("FH-3" | "FH3")) => 9..=402,
            ("Strip" | "6Strip" | "36Strip", _) => 19..=406,
            _ => return None,
        };
        Some(Self {
            rows,
            cols: 0..=281,
        })
    }
}

/// A reduced, full-range 16-bit RGBI prescan. Nikon computes red and
/// infrared statistics inside both regions.
pub struct Prescan<'a> {
    pub pixels: &'a [[u16; 4]],
    pub cols: usize,
    pub levels: Region,
    pub peak: Option<Region>,
}

/// Infrared measurements from the first 601B pass, kept for the RGB retry.
#[derive(Debug, Clone, Copy)]
pub struct InfraredMeasurement {
    mean: f64,
    sigma: f64,
    scale: f64,
}

/// What an LS-5000 slide prescan calls for next.
#[derive(Debug, Clone, Copy)]
pub enum PrescanDecision {
    /// Capture the same region once more with these exposures in RGBI order.
    Retry {
        exposures: [u32; 4],
        infrared: InfraredMeasurement,
    },
    /// The frame can be scanned at these RGBI exposures.
    Ready { exposures: [u32; 4], red_black: u16 },
}

/// Host metering for the LS-5000's 16-bit positive and Kodachrome path.
pub struct SlideMeter {
    film: Film,
    reference: [u32; 3],
    leak: [f64; 3],
}

impl SlideMeter {
    /// Start from the scanner's RGB white-balance exposures and leak-volume words.
    pub fn new(film: Film, reference: [u32; 3], leak: [u16; 3]) -> Option<Self> {
        if film.is_negative() || reference.contains(&0) {
            return None;
        }
        Some(Self {
            film,
            reference,
            leak: normalize_leak(leak),
        })
    }

    /// Measure the reduced RGBI pass. For a retry, supply the infrared
    /// measurements from the first pass. The effective exposures come from the
    /// pass that produced these pixels.
    pub fn measure(
        &self,
        prescan: &Prescan<'_>,
        effective: [u32; 4],
        previous_ir: Option<InfraredMeasurement>,
    ) -> Option<PrescanDecision> {
        let (max_rgb, red, infrared) = prescan.measure(previous_ir)?;
        if previous_ir.is_none()
            && let Some(rgb) = self.retry_rgb(effective, max_rgb)
        {
            return Some(PrescanDecision::Retry {
                exposures: [rgb[0], rgb[1], rgb[2], effective[3]],
                infrared,
            });
        }
        if max_rgb == 0 || effective[0] == 0 {
            return None;
        }

        let rgb_scale = 65535.0 / f64::from(max_rgb);
        let exposures = std::array::from_fn(|c| {
            let scale = if c == 3 { infrared.scale } else { rgb_scale };
            exposure_word(effective[c], scale)
        });
        let gain = rgb_scale * f64::from(effective[0]) / f64::from(self.reference[0]);
        Some(PrescanDecision::Ready {
            exposures,
            red_black: self.red_black(gain, red.deviation(), infrared),
        })
    }

    fn retry_rgb(&self, effective: [u32; 4], peak: u16) -> Option<[u32; 3]> {
        match peak {
            0..=32767 => Some(std::array::from_fn(|c| boost_dim(effective[c], peak))),
            65535 => {
                let gains = if self.film == Film::Kodachrome {
                    [0.8955, 0.9, 0.909]
                } else {
                    [0.98, 1.0, 1.04]
                };
                Some(std::array::from_fn(|c| {
                    exposure_word(self.reference[c], gains[c])
                }))
            }
            _ => None,
        }
    }

    fn red_black(&self, gain: f64, red_sigma: f64, ir: InfraredMeasurement) -> u16 {
        let [leak_g, leak_s, leak_k] = self.leak;
        let ratio = ir.sigma / (red_sigma / gain);
        let black = match self.film {
            Film::Kodachrome if leak_k != 0.0 => {
                leak_k / ir.scale * gain * 41698.05680119582 - (ir.sigma * 0.0283 - 151.59)
            }
            Film::Positive if 0.9 < ratio && ratio < 1.1 => 0.0,
            Film::Positive if ir.sigma > 4000.0 => {
                ir.mean / ir.sigma * leak_s * gain * 3664.833595200686
            }
            Film::Positive if leak_g != 0.0 => {
                let gain = gain * 0.7141836880445651;
                (1.118 - gain * 0.1697) * ir.mean * leak_g * gain - (ir.sigma * 0.0485 - 73.183)
            }
            _ => 0.0,
        };
        black as u16
    }
}

/// Compute Nikon's measured red black point for an accepted slide prescan.
/// A prescan that still needs metering or has too few samples returns None.
pub fn measure_red_black(
    film: Film,
    prescan: &Prescan<'_>,
    effective_red: u32,
    startup_red: u32,
    leak: [u16; 3],
) -> Option<u16> {
    let meter = SlideMeter::new(film, [startup_red; 3], leak)?;
    match meter.measure(prescan, [effective_red; 4], None)? {
        PrescanDecision::Ready { red_black, .. } => Some(red_black),
        PrescanDecision::Retry { .. } => None,
    }
}

impl Prescan<'_> {
    fn measure(
        &self,
        previous_ir: Option<InfraredMeasurement>,
    ) -> Option<(u16, Moments, InfraredMeasurement)> {
        if self.cols == 0 || !self.pixels.len().is_multiple_of(self.cols) {
            return None;
        }
        let (mut max_rgb, mut max_ir) = (0, 0);
        let (mut red, mut ir) = (Moments::default(), Moments::default());
        for (row, samples) in self.pixels.chunks_exact(self.cols).enumerate() {
            for (col, &[r, g, b, infrared]) in samples.iter().enumerate() {
                if previous_ir.is_none() {
                    max_ir = max_ir.max(infrared);
                }
                if self
                    .peak
                    .as_ref()
                    .is_none_or(|region| region.contains(row, col))
                {
                    max_rgb = max_rgb.max(r.max(g).max(b));
                    if self.levels.contains(row, col) {
                        red.add(r);
                        if previous_ir.is_none() {
                            ir.add(infrared);
                        }
                    }
                }
            }
        }
        if red.count < 2.0 {
            return None;
        }
        let infrared = previous_ir.unwrap_or_else(|| InfraredMeasurement {
            mean: ir.mean,
            sigma: ir.deviation(),
            scale: 55704.75 / f64::from(max_ir),
        });
        Some((max_rgb, red, infrared))
    }
}

#[derive(Default)]
struct Moments {
    count: f64,
    mean: f64,
    sum: f64,
}

impl Moments {
    fn add(&mut self, sample: u16) {
        let delta = f64::from(sample) - self.mean;
        self.count += 1.0;
        self.mean += delta * (1.0 / self.count);
        self.sum += delta * delta * (self.count - 1.0) / self.count;
    }

    fn deviation(&self) -> f64 {
        (self.sum * (1.0 / (self.count - 1.0))).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same RGBI pixels and regions as analysis/check_metered_black.py.
    const PIXELS: [[u16; 4]; 9] = [
        [15000, 43000, 30000, 12000],
        [22000, 35000, 34000, 15000],
        [23000, 32000, 41000, 15500],
        [17000, 34000, 28000, 9000],
        [25000, 36000, 43000, 20000],
        [16000, 44000, 22500, 12000],
        [11000, 14000, 60000, 65000],
        [5000, 14000, 60000, 22221],
        [200, 14000, 60000, 22111],
    ];

    fn prescan(pixels: &[[u16; 4]]) -> Prescan<'_> {
        Prescan {
            pixels,
            cols: 3,
            levels: Region {
                rows: 0..=1,
                cols: 0..=1,
            },
            peak: Some(Region {
                rows: 0..=1,
                cols: 0..=2,
            }),
        }
    }

    #[test]
    fn measured_black_matches_nikon_scan() {
        let prescan = prescan(&PIXELS);
        let measured = |film| measure_red_black(film, &prescan, 11000, 12000, [u16::MAX; 3]);
        assert_eq!(measured(Film::Positive), Some(52));
        assert_eq!(measured(Film::Kodachrome), Some(116));
    }

    #[test]
    fn single_retry_keeps_infrared_measurements_from_the_first_pass() {
        let current = [11000, 22000, 67000000, 44000];
        let dimmed = PIXELS.map(|[r, g, b, ir]| [r / 2, g / 2, b / 2, ir]);
        let clipped = std::array::from_fn::<_, 9, _>(|i| {
            if i == 0 {
                [15000, 65535, 30000, 12000]
            } else {
                PIXELS[i]
            }
        });
        let changed_ir = PIXELS.map(|[r, g, b, _]| [r, g, b, 1000]);
        for (film, clipped_rgb, black) in [
            (Film::Positive, [9800, 20001, 31201], 52),
            (Film::Kodachrome, [8955, 18000, 27270], 116),
        ] {
            let meter = SlideMeter::new(film, [10001, 20001, 30001], [u16::MAX; 3]).unwrap();
            for (pixels, expected) in [(&dimmed, [29490, 58981, 67108863]), (&clipped, clipped_rgb)]
            {
                let Some(PrescanDecision::Retry {
                    exposures,
                    infrared,
                }) = meter.measure(&prescan(pixels), current, None)
                else {
                    panic!("expected an exposure retry");
                };
                assert_eq!(exposures[..3], expected);
                assert_eq!(exposures[3], current[3]);
                let meter = SlideMeter::new(film, [12000, 24000, 36000], [u16::MAX; 3]).unwrap();
                assert!(matches!(
                    meter.measure(&prescan(&changed_ir), [11000, 22000, 33000, 44000], Some(infrared)),
                    Some(PrescanDecision::Ready { exposures: [16383, 32767, 49151, 37707], red_black }) if black == red_black
                ));
            }
        }
    }
}
