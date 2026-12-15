//! High-level scanning operations
//!
//! This is where we work out what a scan should do, from what the unit says it
//! can do, and then order the session calls to do it. Checks that a single
//! argument is legal stay down in `session`; picking between two mechanisms
//! happens here, once, before anything moves.

pub mod analog_gain;
pub mod autoexpose;
pub mod boundary;
pub mod cache;
pub mod clean;
pub mod focus;
pub mod frame;
pub mod framing;
#[cfg(feature = "tiff-output")]
pub mod hdri;
pub mod ls5000;
pub mod meter;
pub mod pass;
pub mod profile;
pub mod strip;
pub mod thumbnail;
#[cfg(feature = "tiff-output")]
pub mod tiff_output;
pub mod window;
