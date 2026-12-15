use clap::{Parser, Subcommand};
use nkscan::{dust::Quality, protocol::caps::film::FilmFormat, scan::profile::Film};
use std::{path::PathBuf, str::FromStr, sync::LazyLock};
use tracing_subscriber::filter::LevelFilter;

/// The crate version, and the commit for a build that came off no release. CI
/// sets NKSCAN_BUILD for a preview build, and leaves it unset for a release
static VERSION: LazyLock<String> = LazyLock::new(|| match option_env!("NKSCAN_BUILD") {
    Some(build) if !build.is_empty() => format!("{} ({build})", env!("CARGO_PKG_VERSION")),
    _ => env!("CARGO_PKG_VERSION").to_string(),
});

#[derive(Parser)]
#[command(version = VERSION.as_str(), about)]
/// Scan film on a Nikon Coolscan
pub struct Cli {
    #[command(subcommand)]
    pub action: Action,

    /// Log verbosity: trace, debug, info, warn, error, or off.
    #[arg(long, global = true, default_value_t = LevelFilter::INFO, value_parser = parse_log_level)]
    pub log: LevelFilter,
}

#[derive(Subcommand)]
pub enum Action {
    /// List available scanners
    List,
    /// Perform a scan. Defaults to batch scanning with sensible defaults.
    Scan(Scan),
    /// Convert HDRi masters to 16-bit RGB TIFFs
    ConvertHdri(ConvertHdri),
    /// Dump a scanner's INQUIRY pages. Reads only; nothing moves.
    Dump(Dump),
    /// Eject the loaded film or holder
    Eject(Eject),
}

/// Eject the loaded film or holder
#[derive(clap::Args)]
pub struct Eject {
    /// The scanner to eject. Optional, will default to the first found.
    pub device: Option<String>,
}

/// Which scanner to ask about itself
#[derive(clap::Args)]
pub struct Dump {
    /// The scanner to read. Optional, will default to the first found.
    pub device: Option<String>,
}

#[derive(clap::Args)]
pub struct ConvertHdri {
    /// An HDRi DNG or a folder of DNGs
    pub input: PathBuf,

    /// Directory for the exported TIFFs
    #[arg(long)]
    pub output_dir: PathBuf,

    /// Film type for HDRi masters without saved nkscan settings.
    #[arg(long, value_enum)]
    pub film: Option<Film>,

    /// Infrared dust and scratch removal. Defaults to the saved setting or Off.
    #[arg(long, value_enum, ignore_case = true)]
    pub ice: Option<Ice>,

    /// Output gamma. Defaults to the saved setting or 1.0.
    #[arg(long)]
    pub gamma: Option<f64>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Ice {
    Off,
    Normal,
    Fine,
}

impl Ice {
    pub fn quality(self) -> Option<Quality> {
        match self {
            Self::Off => None,
            Self::Normal => Some(Quality::Normal),
            Self::Fine => Some(Quality::Fine),
        }
    }
}

/// What to scan and how
#[derive(clap::Args)]
pub struct Scan {
    /// The scanner to connect to. Optional, will default to the first found.
    pub device: Option<String>,

    /// Where to write, as a path prefix. Each frame becomes <basename>_<n>.tiff, and its infrared mask <basename>_<n>_IR.tiff
    #[arg(long, default_value = "scan")]
    pub basename: PathBuf,

    /// Autoexpose per channel, taking the film's own cast off. The default for
    /// color negative, where that cast is the orange mask.
    #[arg(long, conflicts_with = "lock_wb")]
    pub unlock_wb: bool,

    /// Autoexpose the channels as one, keeping the film's cast and the factory
    /// balance. The default for slide, Kodachrome and black and white.
    #[arg(long)]
    pub lock_wb: bool,

    /// Autoexpose the first frame and reuse that exposure across all frames.
    #[arg(long)]
    pub lock_ae: bool,

    /// Resolution. Defaults to scanner maximum.
    #[arg(long)]
    pub dpi: Option<u16>,

    /// Number of samples. Defaults to 1.
    #[arg(long, default_value_t = 1)]
    pub samples: u8,

    /// Singleline CCD mode. Only supported on multiline CCD scanners.
    #[arg(long)]
    pub superfine: bool,

    /// Which frame(s) to scan, comma separated. Defaults to all detected.
    /// Naming any stops after one holder rather than batching.
    #[arg(long, value_delimiter = ',')]
    pub frames: Vec<usize>,

    /// Include the IR pass
    #[arg(long)]
    pub ir: bool,

    /// Remove dust and scratches using the infrared channel.
    #[arg(long)]
    pub clean: bool,

    /// Enable Digital ICE at the specified quality. --clean uses Normal by default.
    #[arg(long, value_enum)]
    pub ice_quality: Option<Quality>,

    /// LS-5000 master Analog Gain in EV (-2 to +2).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub analog_gain: f64,

    /// LS-5000 red Analog Gain in EV (-2 to +2).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub red_gain: f64,

    /// LS-5000 green Analog Gain in EV (-2 to +2).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub green_gain: f64,

    /// LS-5000 blue Analog Gain in EV (-2 to +2).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub blue_gain: f64,

    /// Don't eject at the end of the strip
    #[arg(long)]
    pub no_eject: bool,

    /// Keep the framing thumbnail as <basename>_<n>_thumbnail.tiff, on units that support this
    #[arg(long)]
    pub thumbnail: bool,

    /// Film format. One of: 135, half, IX240, 16, 645, 66, 67, 68, 69, or a custom frame length in mm (LS-8000/9000 only, up to 83 mm). Defaults to what the holder reports (if any).
    #[arg(long, value_parser = FilmFormat::from_str)]
    pub format: Option<FilmFormat>,

    /// Film type for metering and infrared cleaning
    #[arg(long, value_enum, default_value_t = Film::Negative)]
    pub film: Film,

    /// Find the frames again, even if the film did not change since the last run
    #[arg(long)]
    pub rediscover: bool,
}

/// A log level flag, by name
pub fn parse_log_level(flag: &str) -> Result<LevelFilter, String> {
    flag.parse()
        .map_err(|_| format!("'{flag}' is not a valid log level (expected one of: trace, debug, info, warn, error, off)"))
}
