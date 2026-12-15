//! Nikon Scan's LS-5000 Analog Gain controls for RGB scans.

use crate::{error::Error, scan::profile::Film};

/// Master and per-channel Analog Gain, in EV.
#[derive(Debug, Default, Clone, Copy)]
pub struct AnalogGain {
    master: f64,
    rgb: [f64; 3],
}

impl AnalogGain {
    /// Set the master and red, green and blue adjustments. Nikon limits each
    /// control independently to -2 through +2 EV.
    pub fn new(master: f64, rgb: [f64; 3]) -> Result<Self, Error> {
        if !master.is_finite() || rgb.iter().any(|ev| !ev.is_finite()) {
            return Err(Error::Unsupported {
                op: "Analog Gain",
                reason: "the EV values must be finite".into(),
            });
        }
        Ok(Self {
            master: master.clamp(-2.0, 2.0),
            rgb: rgb.map(|ev| ev.clamp(-2.0, 2.0)),
        })
    }

    /// Whether the controls leave the scan unchanged.
    pub fn is_neutral(self) -> bool {
        self.master == 0.0 && self.rgb == [0.0; 3]
    }

    pub(crate) fn multipliers(self, film: Film) -> [f64; 3] {
        let sign = if film.is_negative() { -1.0 } else { 1.0 };
        let master = (sign * self.master).exp2();
        self.rgb.map(|ev| master * (sign * ev).exp2())
    }
}

pub(crate) fn scale_rgb(rgb: [&mut [u16]; 3], gains: [f64; 3]) {
    for (plane, gain) in rgb.into_iter().zip(gains) {
        if gain != 1.0 {
            for sample in plane {
                *sample = scale(*sample, gain);
            }
        }
    }
}

pub(crate) fn scale(sample: u16, gain: f64) -> u16 {
    truncated_product(f64::from(sample), gain) as u16
}

fn truncated_product(value: f64, gain: f64) -> f64 {
    let product = value * gain;
    let integer = product.trunc();
    if product != integer || product == 0.0 || !product.is_finite() {
        return integer;
    }

    // A product just below an integer can round up in f64 before the cast.
    // Only keep the rounded integer if x87's 64-bit mantissa rounds up too.
    if value.mul_add(gain, -product) < -half_x87_step_below(product) {
        integer - 1.0
    } else {
        integer
    }
}

pub(crate) fn exposure_word(exposure: u32, gain: f64) -> u32 {
    let product = truncated_product(f64::from(exposure), gain);
    // Nikon reads the low word of the truncated x87 integer. The
    // integer-indefinite result of a divide by zero has a zero low word.
    if product.is_finite() {
        product as u64 as u32
    } else {
        0
    }
}

fn half_x87_step_below(value: f64) -> f64 {
    let exponent_below = value.next_down().to_bits() >> 52;
    f64::from_bits((exponent_below - 64) << 52)
}
