//! Film types and output gamma for scanner RGB.

/// Nikon Scan's RGB output gamma with neutral user curves and colour
/// management off. The interpolation matches the 16-bit acquisition path.
pub struct OutputGamma {
    knots: [u16; 256],
}

impl OutputGamma {
    /// Build the transfer curve for a positive, finite gamma such as 2.2.
    pub fn new(gamma: f64) -> Option<Self> {
        if !gamma.is_finite() || gamma <= 0.0 {
            return None;
        }
        let knots = std::array::from_fn(|i| {
            (f64::from(u16::MAX) * (i as f64 / 255.0).powf(gamma.recip())).round() as u16
        });
        Some(Self { knots })
    }

    /// Encode a scanner RGB sample for 16-bit output.
    pub fn encode_16(&self, sample: u16) -> u16 {
        let knot = usize::from(sample / 257);
        let remainder = u32::from(sample % 257);
        let lower = self.knots[knot];
        let upper = self.knots[(knot + 1).min(255)];
        lower + (u32::from(upper - lower) * remainder / 257) as u16
    }

    /// Encode a sample when Nikon uses 16-bit ICE acquisition with 8-bit output.
    pub fn encode_8(&self, sample: u16) -> u8 {
        (self.encode_16(sample) >> 8) as u8
    }
}

/// Film type used to meter a frame and choose infrared settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum Film {
    /// Slide film, and what Nikon Scan uses when nothing else is chosen
    #[default]
    #[cfg_attr(feature = "cli", value(help = "Slide film"))]
    Positive,
    /// Color negative, mask and all
    #[cfg_attr(feature = "cli", value(help = "Color negative"))]
    Negative,
    /// Kodachrome slide film
    #[cfg_attr(feature = "cli", value(help = "Kodachrome slide film"))]
    Kodachrome,
    /// Black and white negative
    #[cfg_attr(
        feature = "cli",
        value(name = "mono", help = "Black and white negative")
    )]
    MonochromeNegative,
}

impl Film {
    /// Why LS-5000 clients leave infrared repair off for this film.
    /// Capturing a separate infrared plane is still possible.
    pub fn ls5000_ice_warning(self) -> Option<&'static str> {
        match self {
            Self::Kodachrome => Some("ICE can blur fine detail on Kodachrome."),
            Self::MonochromeNegative => Some("ICE can mistake silver grains for dust."),
            Self::Positive | Self::Negative => None,
        }
    }

    /// Whether the film is a negative
    pub fn is_negative(self) -> bool {
        matches!(self, Self::Negative | Self::MonochromeNegative)
    }
}

impl std::str::FromStr for Film {
    type Err = String;

    /// Parse "positive", "slide", "negative", "kodachrome" or "mono". Case
    /// does not matter
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name.to_ascii_lowercase().as_str() {
            "positive" | "slide" => Ok(Self::Positive),
            "negative" => Ok(Self::Negative),
            "kodachrome" => Ok(Self::Kodachrome),
            "mono" | "monochrome" | "monochromenegative" => Ok(Self::MonochromeNegative),
            other => Err(format!("unknown film type {other:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_output_gamma_matches_nikon_scan() {
        let gamma = OutputGamma::new(2.2).unwrap();
        let fingerprint = (0..=u16::MAX).fold(0xcbf2_9ce4_8422_2325_u64, |hash, v| {
            (hash ^ u64::from(gamma.encode_16(v))).wrapping_mul(0x0100_0000_01b3)
        });
        assert_eq!(fingerprint, 0x9a60_9640_a28e_2f5f);
        assert_eq!(gamma.encode_8(32768), 186);
        assert_eq!(gamma.encode_8(u16::MAX), 255);
    }
}
