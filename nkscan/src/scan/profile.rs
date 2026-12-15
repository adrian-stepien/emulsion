//! Film types for exposure metering and dust removal.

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
