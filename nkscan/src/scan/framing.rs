//! Where the frames are, and how this unit expects us to find out
//!
//! Four mechanisms, picked from what the unit and the loaded adapter advertise.

use super::{
    boundary,
    pass::{PartialPass, Pass, Progress},
    profile::Film,
    thumbnail,
};
use crate::{
    error::Error,
    protocol::{
        caps::{
            Capabilities,
            address::{AddressingKind, CoordinateBase},
            film::FilmFormat,
            other::DataTypes,
            set_window::ColorInterleaving,
        },
        data::{Boundary, BoundaryType2, FramePosition, FrameTable, Op, PerfInformation, Rect},
        decode::{Image, Samples},
        model::Model,
        sense::Intervention,
        window::Channel,
    },
    session::Session,
};
use std::ops::{ControlFlow, RangeInclusive};
use tracing::*;

/// LS-5000 with SA-21 at 4000 dpi, in optical pixels along the film.
/// The gate leaves one pixel of travel beyond a full paired scan.
pub const SA21_GATE_LENGTH: u32 = 5959;
/// Width in optical pixels after rounding the gate down to complete pairs.
pub const SA21_FRAME_LENGTH: u32 = SA21_GATE_LENGTH - 1;
const SA21_THUMBNAIL_PITCH: u32 = 41;
/// Optical pixels reserved at each end of a centred fine-position window.
pub const SA21_FINE_INSET: u32 = SA21_THUMBNAIL_PITCH / 2;
/// Saved width at 4000 dpi when fine positioning reserves travel at both ends.
pub const SA21_FINE_LENGTH: u32 = SA21_FRAME_LENGTH - 2 * SA21_FINE_INSET;

/// How a scan comes to know where each frame sits
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// `Frames` already carries every frame. A masked adapter knows its own geometry
    Published,
    /// `Frames` carries rectangles with no length.
    /// 2-11-6: after a thumbnail of strip film the host works the boundaries out and sends them as `DataType::Boundary`.
    /// `thumbnail::frames` is what works them out
    Thumbnail,
    /// No rectangles at all. 135 film seeks by counting perforations: read `DataType::Perforation` and write `DataType::Boundary2` back
    Perforation,
    /// No mechanism is offered, so the address page's own geometry is what says
    /// where the frames are
    Address,
}

impl Framing {
    /// Pick the mechanism this unit and adapter use
    pub fn choose(caps: &Capabilities) -> Self {
        let rects = caps
            .address
            .coordinate_base
            .contains(CoordinateBase::FRAME_RECTS);

        if rects {
            // Lengths present means there is nothing left to measure
            if caps.frames.as_ref().is_some_and(|f| f.measured()) {
                return Self::Published;
            }
            if thumbnail::available(caps) {
                return Self::Thumbnail;
            }
            return Self::Address;
        }

        // Perforations are the other way a frame gets found, and only the families that read DataType::Perforation can do it
        if caps
            .features
            .data_types
            .contains(DataTypes::PERFORATION_READ)
        {
            return Self::Perforation;
        }
        Self::Address
    }

    /// Whether discovery takes a thumbnail pass
    ///
    /// With published frames the pass is only a preview, taken where Nikon Scan takes one
    pub fn takes_thumbnail(self, caps: &Capabilities) -> bool {
        match self {
            Self::Thumbnail | Self::Perforation => true,
            Self::Published => {
                thumbnail::available(caps)
                    && thumbnail::exposure_factors(caps, Film::default()).is_some()
            }
            Self::Address => false,
        }
    }
}

/// Refuse a frame the stage cannot step to
///
/// Past `Address`'s Y boundary the stage target comes out behind the home stop,
/// and the mechanism grinds there until a power cycle. A length of zero is not a
/// frame and would tile nothing
pub(crate) fn reachable(caps: &Capabilities, extent: u32) -> Result<(), Error> {
    if extent == 0 {
        return Err(Error::Unsupported {
            op: "frame table",
            reason: "a frame of length 0 is not a frame".into(),
        });
    }
    let limit = caps.address.y_axis.boundary;
    match extent > limit {
        true => Err(Error::Unsupported {
            op: "frame table",
            reason: format!(
                "a frame of {extent} is past the {limit} boundary and would stall the stage"
            ),
        }),
        false => Ok(()),
    }
}

/// The manual SA-21 feed offset in optical pixels, measured from the detected
/// frame. Nikon allows 0 to +144 on frame one and −144 to +144 on later frames.
/// Narrow that range where the full frame would move past the scanner's axis.
pub fn strip_offset_range(
    caps: &Capabilities,
    measured: Rect,
    index: usize,
) -> Option<RangeInclusive<i32>> {
    if caps.identity.model() != Some(Model::Ls5000)
        || !matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip"))
        || !caps.features.data_types.contains(DataTypes::BOUNDARY_WRITE)
    {
        return None;
    }
    let range = caps.address.y_axis.address_range;
    strip_offset_limits(measured, index, range.start, range.last)
}

fn strip_offset_limits(
    measured: Rect,
    index: usize,
    start: u32,
    end: u32,
) -> Option<RangeInclusive<i32>> {
    let before = measured.top.checked_sub(start)?;
    let after = end.checked_sub(measured.bottom)?;
    let min = if index == 0 {
        0
    } else {
        -(before.min(144) as i32)
    };
    Some(min..=after.min(144) as i32)
}

/// The frame table a masked holder publishes, 2-11-6
///
/// Both the stage and autofocus resolve against the `88h` table, and until the
/// host writes one the unit answers with a single whole-sensor rect that makes
/// every frame-kind SET WINDOW drive the holder out and back. A masked holder
/// publishes its frames with lengths in C8h, and this emits one rect per image
/// so the host can write them back as the `88h` table.
///
/// Strip holders publish no lengths, and this returns empty: the host has not
/// measured yet, and the table they need comes from `thumbnail::frames` after a
/// whole-strip pass. A rect longer than the Y boundary stalls the stage, so a
/// placeholder is not something we can invent here
pub fn table(caps: &Capabilities) -> Result<Boundary, Error> {
    let Some(published) = caps.frames.as_ref() else {
        return Ok(Boundary::default());
    };
    let mut frames = Vec::new();

    for image in &published.images {
        // A published length is the adapter's own geometry. Without one, the
        // host owes a measurement and the table comes from `thumbnail::frames`
        let Some(extent) = image.length else {
            continue;
        };
        // A scan window has to be whole readout blocks and has to sit inside
        // the frame this table gives, so the table carries the rounding
        let extent = super::window::whole_blocks(caps, extent);
        reachable(caps, extent)?;
        frames.push(Rect {
            top: image.top,
            left: image.left,
            bottom: image.top + extent,
            right: image.left + image.width,
        });
    }
    Ok(Boundary { frames })
}

/// How many frames the addressable Y range holds, at one boundary each
///
/// More than one only where the window address is a position on the medium
/// rather than the gate, 2-2-2-2 byte 17 bit 0
pub fn frames_on_medium(caps: &Capabilities) -> u32 {
    let y = &caps.address.y_axis;
    let span = y.address_range.last.saturating_sub(y.address_range.start) + 1;
    match y.boundary {
        0 => 1,
        boundary => (span / boundary).max(1),
    }
}

/// Whether the unit takes in the next medium itself
///
/// A slide feeder addresses its gate, and LOAD takes the next slide from the
/// stack. A cartridge addresses the film, 2-2-2-3 byte 17 bit 0, and LOAD takes
/// in the same roll again. Do not use the frame count for this: after the
/// eject, an IA-20 can show a range of one frame
pub fn self_feeding(caps: &Capabilities) -> bool {
    caps.features.execute.supports(Op::Load)
        && !caps
            .address
            .addressing_kind
            .contains(AddressingKind::ADDR_MEDIUM)
}

/// Whether the unit has LOAD but keeps the same film behind the gate, as the
/// IA-20 does
pub fn cartridge(caps: &Capabilities) -> bool {
    caps.features.execute.supports(Op::Load) && !self_feeding(caps)
}

/// The frames a [`Framing::Address`] unit never describes on its own: one rect
/// per frame the Y range holds, the whole opening wide
pub fn frames(caps: &Capabilities) -> Result<Boundary, Error> {
    let (x, y) = (&caps.address.x_axis, &caps.address.y_axis);
    let extent = super::window::reachable_blocks(caps, y.boundary);
    reachable(caps, extent)?;

    let count = frames_on_medium(caps);
    debug!(
        count,
        pitch = y.boundary,
        extent,
        "framed from the address page"
    );
    let frames = (0..count)
        .map(|n| {
            let top = y.address_range.start + n * y.boundary;
            Rect {
                top,
                left: x.address_range.start,
                bottom: top + extent,
                right: x.address_range.start + x.boundary,
            }
        })
        .collect();
    Ok(Boundary { frames })
}

/// Put `frame` in the unit's frame table before a pass over it
///
/// Only for a unit that positions the film by that table. A unit with a 2-11-6
/// table homes the stage when no frame holds the window. Thus the frame that
/// overlaps `frame` most moves to hold it. Nikon Scan does the same when the
/// user moves a frame. A unit with a 2-11-9 table reads a rectangle that is not
/// in the table as an offset into the frame that holds its top. Past the end of
/// that frame, it sends black data. The unit accepts the table only as a whole.
/// Thus this starts from the table that the session knows, or from the unit's
/// table if the session knows none. A top that is in the table does not change.
///
/// Answers whether a table was written. The caller must put the measured table
/// back, because [`BoundaryType2::register`](crate::protocol::data::BoundaryType2::register)
/// replaces an entry and does not add one
pub async fn register(session: &mut Session, frame: Rect) -> Result<bool, Error> {
    if let Some(table) = session.frames() {
        if table.holding(frame).is_some() {
            return Ok(false);
        }
        let mut table = table.clone();
        let overlap = |f: &Rect| {
            f.bottom
                .min(frame.bottom)
                .saturating_sub(f.top.max(frame.top))
        };
        let Some(held) = table.frames.iter_mut().max_by_key(|f| overlap(f)) else {
            return Ok(false);
        };
        let length = (held.bottom - held.top).max(frame.bottom - frame.top);
        reachable(session.capabilities(), length)?;
        *held = Rect {
            top: frame.top,
            bottom: frame.top + length,
            left: held.left.min(frame.left),
            right: held.right.max(frame.right),
        };
        debug!(?frame, held = ?*held, "moved a frame to hold the window");
        session.set_boundaries(&table).await?;
        return Ok(true);
    }
    if Framing::choose(session.capabilities()) != Framing::Perforation {
        return Ok(false);
    }
    let mut table = match session.frames_type2() {
        Some(table) => table.clone(),
        // Nothing measured this strip, so ask the unit what it is holding
        None => match session.boundaries_type2().await {
            Ok(table) => table,
            Err(e) => {
                debug!(%e, "no frame table to register against");
                return Ok(false);
            }
        },
    };
    let slot = table
        .frames
        .iter()
        .rposition(|entry| entry.top <= frame.top);
    if table.frames.is_empty()
        || table.frames.iter().any(|entry| entry.top == frame.top)
        || slot
            .and_then(|index| session.type2_strip_frame(index))
            .is_some_and(|full| {
                full.left <= frame.left
                    && frame.right <= full.right
                    && full.top <= frame.top
                    && frame.bottom <= full.bottom
            })
    {
        return Ok(false);
    }

    // Use a record of the pass: a calculated record needs a length that only the pass measures
    let perfs = session.read_perforations().await?;
    let optical = session.capabilities().address.y_axis.optical_dpi;
    let entry = boundary::perforation::record_at(&perfs, optical, frame.top).ok_or_else(|| {
        Error::Unsupported {
            op: "frame registration",
            reason: format!(
                "no perforation reading of the last pass is at or before {}",
                frame.top
            ),
        }
    })?;
    table.register(entry);
    debug!(top = frame.top, ?entry, "registered a frame off the table");
    session.set_boundaries_type2_for_pass(&table).await?;
    Ok(true)
}

/// The discovered frame table, however that happened.
/// If this required a thumbnail pass, this holds that thumbnail.
pub struct Discovery {
    pub table: FrameTable,
    pub frames: Vec<Rect>,
    pub thumbnail: Option<Pass>,
    /// The feed addresses of one [`thumbnail`](Self::thumbnail) column; `None` if the columns are not evenly spaced
    pub line_pitch: Option<thumbnail::LinePitch>,
    /// The feed address of each [`thumbnail`](Self::thumbnail) column. The addresses never decrease.
    /// `None` without a thumbnail, or where no thumbnail line has a perforation record
    pub column_addresses: Option<Vec<u32>>,
    /// The X address of each [`thumbnail`](Self::thumbnail) row. The addresses decrease.
    /// `None` without a thumbnail
    pub row_addresses: Option<Vec<u32>>,
    /// The position records from the whole-strip pass, before resampling.
    pub perforations: Option<PerfInformation>,
    /// Zero-based index of a single clear picture on an otherwise blank strip.
    /// A hint from the current pass only. All measured slots remain available.
    pub isolated_frame: Option<usize>,
    /// The [`contrast`](crate::scan::strip::Strip::contrast) of a `strip::find` fit that found frames
    pub contrast: Option<f32>,
    /// The film base density off the thumbnail, for [`crate::scan::meter::Metering::base_density`].
    /// `None` without a thumbnail, and on a unit with holders
    pub base_density: Option<[f64; 3]>,
}

/// A frame centre relative to discovery and the measured film position used
/// to scan it. All distances are in optical pixels along the feed axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripWindow {
    pub offset: i32,
    pub anchor: i32,
    /// Space reserved at each end of the original window for fine movement.
    pub inset: i32,
}

impl StripWindow {
    pub(crate) fn new(anchor: i32, offset: i32, margin: i32) -> Self {
        Self {
            offset,
            anchor,
            inset: if offset == anchor { 0 } else { margin },
        }
    }

    /// Apply this position to the original frame from discovery.
    pub fn rect(self, frame: Rect) -> Option<Rect> {
        let top = frame
            .top
            .checked_add_signed(self.offset.checked_add(self.inset)?)?;
        let bottom = frame
            .bottom
            .checked_add_signed(self.offset.checked_sub(self.inset)?)?;
        (top < bottom).then_some(Rect {
            top,
            bottom,
            ..frame
        })
    }
}

impl Discovery {
    /// Resolve a fixed gate without initiating any scanner operations.
    pub fn from_address(caps: &Capabilities) -> Result<Self, Error> {
        let boundary = frames(caps)?;
        let found = boundary.frames.clone();
        Ok(Discovery {
            table: FrameTable::Boundary(boundary),
            frames: found,
            thumbnail: None,
            line_pitch: None,
            column_addresses: None,
            row_addresses: None,
            perforations: None,
            isolated_frame: None,
            contrast: None,
            base_density: None,
        })
    }

    /// Register the measured positions on the scanner after the caller has accepted them.
    pub async fn install(&self, session: &mut Session) -> Result<(), Error> {
        match (Framing::choose(session.capabilities()), &self.table) {
            (Framing::Thumbnail, FrameTable::Boundary(table)) if !table.frames.is_empty() => {
                session.set_boundaries(table).await
            }
            (Framing::Perforation, FrameTable::BoundaryType2(table))
                if !table.frames.is_empty() =>
            {
                session.set_boundaries_type2(table).await
            }
            _ => Ok(()),
        }
    }

    /// Nominal optical pixels between selectable positions on this strip.
    pub fn strip_offset_step(&self, _caps: &Capabilities) -> i32 {
        match &self.table {
            FrameTable::Boundary(_) => 1,
            FrameTable::BoundaryType2(_) => self.strip_sample_pitch().unwrap_or(1) as i32,
        }
    }

    /// Width of a measured strip sample in scanner address units.
    pub fn strip_sample_pitch(&self) -> Option<u32> {
        match self.table {
            FrameTable::BoundaryType2(_) => Some(self.thumbnail.as_ref()?.layout.line_pitch.max(1)),
            FrameTable::Boundary(_) => None,
        }
    }

    /// Fine adjustment in optical pixels from a frame's detected position.
    pub fn strip_offset_range(
        &self,
        caps: &Capabilities,
        index: usize,
    ) -> Option<RangeInclusive<i32>> {
        let frame = *self.frames.get(index)?;
        match &self.table {
            FrameTable::Boundary(_) => strip_offset_range(caps, frame, index),
            FrameTable::BoundaryType2(_) => {
                if caps.identity.model() != Some(Model::Ls5000)
                    || !matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip"))
                    || !caps
                        .features
                        .data_types
                        .contains(DataTypes::BOUNDARY2_WRITE)
                {
                    return None;
                }
                let y = &caps.address.y_axis;
                self.perforations.as_ref()?;
                self.strip_sample_pitch()?;
                let Some([first, .., last]) = self.column_addresses.as_deref() else {
                    return strip_offset_limits(
                        frame,
                        index,
                        y.address_range.start,
                        y.address_range.last,
                    );
                };
                let start = y.address_range.start;
                let end = y.address_range.last;
                frame.top.checked_sub(start)?;
                end.checked_sub(frame.bottom)?;
                // Keep an existing edge-clipped frame usable. From there, allow
                // moves toward the measured film without exposing more of the edge.
                let before = frame.top.saturating_sub(start.max(*first));
                let after = end.min(*last).saturating_sub(frame.bottom);
                Some(-i32::try_from(before).ok()?..=i32::try_from(after).ok()?)
            }
        }
    }

    /// The available scan positions, in optical pixels from the detected frame.
    pub fn strip_offsets(&self, caps: &Capabilities, index: usize) -> Option<Vec<i32>> {
        let range = self.strip_offset_range(caps, index)?;
        if matches!(self.table, FrameTable::Boundary(_)) {
            return Some(range.collect());
        }
        Some(
            self.measured_strip_positions(caps, index, range)?
                .into_iter()
                .map(|(offset, _)| offset)
                .collect(),
        )
    }

    /// Positions for centred fine adjustment. A measured position always
    /// retains the full window. Only offer smaller windows on the LS-5000
    /// strip geometry for which we know the pitch and available travel.
    pub fn strip_windows(
        &self,
        caps: &Capabilities,
        index: usize,
    ) -> Option<impl Iterator<Item = StripWindow> + use<>> {
        let anchors = self.strip_offsets(caps, index)?;
        let range = self.strip_offset_range(caps, index)?;
        let travel = self.strip_fine_travel(caps, index);
        Some((0..anchors.len()).flat_map(move |i| {
            let anchor = anchors[i];
            let margin = -*travel.start();
            let mut last = anchor + travel.end();
            // The inset window stays entirely inside its measured frame,
            // including at the very first and last usable strip positions.
            if margin == 0 {
                last = last.min(*range.end());
            }
            if let Some(next) = anchors.get(i + 1) {
                last = last.min(next - 1);
            }
            (anchor - margin..=last).map(move |offset| StripWindow::new(anchor, offset, margin))
        }))
    }

    pub(crate) fn strip_fine_travel(
        &self,
        caps: &Capabilities,
        index: usize,
    ) -> RangeInclusive<i32> {
        let spare = self.strip_optical_steps(caps, index);
        if self.strip_sample_pitch() == Some(SA21_THUMBNAIL_PITCH)
            && caps.address.y_axis.optical_dpi == 4000
            && caps.address.y_axis.boundary == SA21_GATE_LENGTH
            && spare == 1
        {
            // 41 consecutive centres per measured position, from -20 to +20.
            // Never invent a feeder position for a missing thumbnail sample.
            let half_pitch = SA21_FINE_INSET as i32;
            -half_pitch..=half_pitch
        } else {
            0..=spare
        }
    }

    /// Additional optical-pixel positions available after a measured strip
    /// position. The window must stay in the same gate and keep its full width.
    pub fn strip_optical_steps(&self, caps: &Capabilities, index: usize) -> i32 {
        let Some(frame) = self.frames.get(index) else {
            return 0;
        };
        if !matches!(self.table, FrameTable::BoundaryType2(_))
            || self.strip_offset_range(caps, index).is_none()
            || !caps
                .set_window
                .interleaving
                .contains(ColorInterleaving::LINE_WITHOUT_DISTANCE)
        {
            return 0;
        }
        // The optical window moves inside the gate with the perforation
        // record held fixed.
        caps.address
            .y_axis
            .boundary
            .saturating_sub(frame.bottom - frame.top) as i32
    }

    pub(crate) fn measured_strip_positions(
        &self,
        caps: &Capabilities,
        index: usize,
        range: RangeInclusive<i32>,
    ) -> Option<Vec<(i32, FramePosition)>> {
        let FrameTable::BoundaryType2(table) = &self.table else {
            return None;
        };
        let original = *table.frames.get(index)?;
        let pitch = self.strip_sample_pitch()?;
        let perfs = self.perforations.as_ref()?;
        let kept = boundary::perforation::resample(perfs, caps.address.y_axis.optical_dpi, pitch);
        boundary::perforation::frame_positions(perfs, &kept, pitch, original, range)
    }
}

/// The thumbnail's film base density at the unit's start-up exposures
///
/// The LS-8000 and LS-9000 use the density reported by the scanner
/// (color capabilities 102h to 104h) instead of sampling the thumbnail.
async fn base_density(session: &mut Session, image: &Image<'_>, film: Film) -> Option<[f64; 3]> {
    if session.capabilities().address.holder_id.is_some() {
        return None;
    }
    let factors = thumbnail::exposure_factors(session.capabilities(), film).unwrap_or([1.0; 3]);
    let mut ratio = [1.0; 3];
    for (c, channel) in [Channel::Red, Channel::Green, Channel::Blue]
        .into_iter()
        .enumerate()
    {
        let base = session.white_balance(channel).await.ok()?;
        let thumbnail = super::meter::scale(base, factors[c]);
        ratio[c] = f64::from(base) / f64::from(thumbnail.max(1));
    }
    thumbnail::base_density(image, ratio)
}

/// Find every frame on whatever is loaded, driving whatever pass the chosen mechanism needs
pub async fn discover(
    session: &mut Session,
    format: Option<FilmFormat>,
    film: Film,
    samples: &mut Samples,
) -> Result<Discovery, Error> {
    discover_with(
        session,
        format,
        film,
        samples,
        |_| ControlFlow::Continue(()),
    )
    .await
}

/// The same as [`discover`], letting `on` cancel a thumbnail pass by returning `Break`
///
/// `format` is only needed by [`Framing::Thumbnail`] and [`Framing::Perforation`], and even
/// there only where [`FilmFormat::resolve`] cannot work it out from the loaded holder.
/// `film` sets the thumbnail exposure, see [`thumbnail::exposure_factors`].
/// `samples` is scratch, left holding the thumbnail where [`Discovery::thumbnail`] is `Some`
pub async fn discover_with(
    session: &mut Session,
    format: Option<FilmFormat>,
    film: Film,
    samples: &mut Samples,
    on: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<Discovery, Error> {
    let discovery = measure_with(session, format, film, samples, on).await?;
    discovery.install(session).await?;
    Ok(discovery)
}

/// Measure the current strip and its thumbnail without replacing its frame table.
/// Call [`Discovery::install`] to use the new positions for scanning.
pub async fn measure_with(
    session: &mut Session,
    format: Option<FilmFormat>,
    film: Film,
    samples: &mut Samples,
    mut on: impl FnMut(Progress) -> ControlFlow<()>,
) -> Result<Discovery, Error> {
    measure_streaming(session, format, film, samples, |progress, _| on(progress)).await
}

/// Measure a strip while exposing the incoming thumbnail. The live image
/// precedes geometric correction. Use the final discovery for frame bounds.
pub async fn measure_streaming(
    session: &mut Session,
    format: Option<FilmFormat>,
    film: Film,
    samples: &mut Samples,
    on: impl FnMut(Progress, PartialPass<'_>) -> ControlFlow<()>,
) -> Result<Discovery, Error> {
    // Only the two mechanisms below need it, but both need it before they move
    let need_format = |session: &Session| FilmFormat::resolve(format, session.capabilities());

    // An empty unit scans its opening. Then it refuses the frames from that scan with 05h-26h-00h.
    if !session.media_loaded().await? {
        return Err(Error::Media(Intervention::NoMedium));
    }
    let mechanism = Framing::choose(session.capabilities());
    debug!(?mechanism, "frame discovery");

    match mechanism {
        Framing::Published => {
            let boundary = table(session.capabilities())?;
            let found = boundary.frames.clone();
            info!(frames = found.len(), "published frames");
            let (thumbnail, line_pitch, column_addresses, row_addresses, base_density) =
                if mechanism.takes_thumbnail(session.capabilities()) {
                    let pass = session.scan_thumbnail_streaming(samples, film, on).await?;
                    let base_density = base_density(session, &pass.image(samples)?, film).await;
                    let caps = session.capabilities();
                    let pitch = thumbnail::LinePitch::of(&pass);
                    let columns = pitch.column_addresses(caps, pass.cols);
                    let rows = thumbnail::row_addresses(caps, &pass);
                    (
                        Some(pass),
                        Some(pitch),
                        Some(columns),
                        Some(rows),
                        base_density,
                    )
                } else {
                    (None, None, None, None, None)
                };
            Ok(Discovery {
                table: FrameTable::Boundary(boundary),
                frames: found,
                thumbnail,
                line_pitch,
                column_addresses,
                row_addresses,
                perforations: None,
                isolated_frame: None,
                contrast: None,
                base_density,
            })
        }
        Framing::Thumbnail => {
            let format = need_format(session)?;
            let pass = session.scan_thumbnail_streaming(samples, film, on).await?;
            debug!(
                rows = pass.rows,
                cols = pass.cols,
                complete = pass.complete,
                "thumbnail"
            );
            let base_density = base_density(session, &pass.image(samples)?, film).await;
            let (measured, pitch, contrast) =
                thumbnail::frames(session.capabilities(), &pass, samples, format, film)?;
            let found = measured.frames.clone();
            info!(frames = found.len(), "detected frames");
            Ok(Discovery {
                table: FrameTable::Boundary(measured),
                frames: found,
                column_addresses: Some(pitch.column_addresses(session.capabilities(), pass.cols)),
                row_addresses: Some(thumbnail::row_addresses(session.capabilities(), &pass)),
                perforations: None,
                thumbnail: Some(pass),
                line_pitch: Some(pitch),
                isolated_frame: None,
                contrast,
                base_density,
            })
        }
        Framing::Address => Discovery::from_address(session.capabilities()),
        Framing::Perforation => {
            let format = need_format(session)?;
            // Discard whatever a previous strip left behind
            let _ = session.read_perforations().await?;
            let _ = session.read_boundaries_type2().await;

            let mut pass = session.scan_thumbnail_streaming(samples, film, on).await?;
            debug!(
                rows = pass.rows,
                cols = pass.cols,
                complete = pass.complete,
                "thumbnail"
            );
            let perfs = session.read_perforations().await?;
            // Measure before the resample
            let base_density = base_density(session, &pass.image(samples)?, film).await;
            let caps = session.capabilities();
            let optical = caps.address.y_axis.optical_dpi;
            let length = super::window::reachable_blocks(caps, format.height_dots(optical));
            reachable(caps, length)?;
            info!(?format, length, "frame length");

            // Nikon Scan's search, for the number of frames the unit holds
            let line_pitch = pass.layout.line_pitch;
            let held = usize::from(caps.address.loaded_frames);
            let starts = boundary::perforation::frames(
                &pass.image(samples)?,
                &perfs,
                optical,
                line_pitch,
                film,
                held,
            )
            .unwrap_or_default();
            let kept = boundary::perforation::resample(&perfs, optical, line_pitch);
            let mut measured = boundary::perforation::table(
                &perfs,
                optical,
                &kept,
                starts.iter().map(|&s| s as i64),
            );
            // Return the resampled thumbnail, where a frame's line is its column
            let column_addresses = (!kept.is_empty()).then(|| {
                pass.keep_columns(samples, &kept);
                boundary::perforation::addresses(&perfs, optical, &kept)
            });
            let caps = session.capabilities();
            let mut isolated_frame = None;
            if pass.complete
                && caps.identity.model() == Some(Model::Ls5000)
                && matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip"))
                && let Some(columns) = &column_addresses
            {
                retain_covered_strip_frames(&mut measured, columns, length);
                if format == FilmFormat::F135 && optical == 4000 && (2..=6).contains(&held) {
                    isolated_frame = boundary::perforation::recover_strip(
                        &mut measured,
                        &pass.image(samples)?,
                        columns,
                        &perfs,
                        &kept,
                        held,
                        length,
                    );
                }
            }
            let (x_start, x_boundary) = (
                caps.address.x_axis.address_range.start,
                caps.address.x_axis.boundary,
            );
            let found = measured
                .frames
                .iter()
                .map(|f| f.rect(x_start, x_boundary, length))
                .collect::<Vec<_>>();
            info!(frames = found.len(), "detected frames");
            Ok(Discovery {
                table: FrameTable::BoundaryType2(measured),
                frames: found,
                row_addresses: Some(thumbnail::row_addresses(caps, &pass)),
                perforations: pass.complete.then_some(perfs),
                thumbnail: Some(pass),
                // The resampled columns are not evenly spaced
                line_pitch: None,
                column_addresses,
                isolated_frame,
                contrast: None,
                base_density,
            })
        }
    }
}

fn retain_covered_strip_frames(table: &mut BoundaryType2, columns: &[u32], frame_length: u32) {
    let [first, .., last] = columns else {
        return;
    };
    table.frames.retain(|frame| {
        // The boundary search can add a nominal frame past the end of a sparse
        // strip. Keep a margin for normal thumbnails that clip a frame edge.
        let start = frame.top.max(*first);
        let end = frame.top.saturating_add(frame_length).min(*last);
        end.saturating_sub(start) >= frame_length.div_ceil(2)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::window::tests::caps;

    #[test]
    fn a_sliver_past_the_last_photo_is_not_a_frame() {
        let positions = [350, 6286, 15330, 21784, 30436, 36246];
        let mut table = BoundaryType2 {
            frames: positions
                .into_iter()
                .map(|top| FramePosition::new(top, &Default::default()))
                .collect(),
        };
        retain_covered_strip_frames(&mut table, &[434, 36330], 5958);
        assert_eq!(
            table
                .frames
                .iter()
                .map(|frame| frame.top)
                .collect::<Vec<_>>(),
            &positions[..5]
        );
    }

    /// Published frames take a thumbnail as a preview where Nikon Scan takes one
    #[test]
    fn published_frames_take_a_thumbnail_where_nikon_takes_one() {
        let mut caps = caps();
        caps.set_window.kind |= crate::protocol::caps::set_window::ScanKind::THUMBNAIL;
        caps.address.thumbnail_resolution = (83u16..=83u16).into();
        // FH-835S on an LS-9000
        caps.address.holder_id = Some(0x15);
        assert!(Framing::Published.takes_thumbnail(&caps));
        // An LS-50 mount adapter, where Nikon Scan takes none
        caps.address.holder_id = None;
        caps.adapter = Some("Mount".into());
        assert!(!Framing::Published.takes_thumbnail(&caps));
        assert!(!Framing::Address.takes_thumbnail(&caps));
    }

    /// Byte 17 and the LOAD bit for each adapter, 2-2-2-3 and 2-2-2-5. Only
    /// the slide feeder takes the next medium from a stack. An IA-20 with a
    /// range of one frame is not a feeder
    #[test]
    fn only_a_slide_feeder_feeds_itself() {
        use crate::protocol::caps::other::ExecuteOps;
        let mut caps = caps();
        let adapter = |caps: &mut Capabilities, kind: u8, ops: &[Op]| {
            caps.address.addressing_kind = AddressingKind::from_bits_truncate(kind);
            caps.features.execute = ExecuteOps::of(ops);
        };

        // SF-210
        adapter(&mut caps, 0x32, &[Op::Unload, Op::Load]);
        assert!(self_feeding(&caps));
        assert!(!cartridge(&caps));

        // IA-20, with a range of one frame
        adapter(&mut caps, 0x35, &[Op::Unload, Op::Load]);
        assert_eq!(frames_on_medium(&caps), 1);
        assert!(!self_feeding(&caps));
        assert!(cartridge(&caps));

        // SA-21/SA-30, then MA-21
        adapter(&mut caps, 0x31, &[Op::Unload]);
        assert!(!self_feeding(&caps) && !cartridge(&caps));
        adapter(&mut caps, 0x22, &[]);
        assert!(!self_feeding(&caps) && !cartridge(&caps));
    }

    /// A cartridge addresses the film itself, so its range runs the length of
    /// the roll at one frame per boundary. These are an IA-20's
    #[test]
    fn a_medium_longer_than_the_gate_is_framed_along_its_range() {
        let mut caps = caps();
        assert_eq!(frames(&caps).expect("frames").frames.len(), 1);

        caps.address.y_axis.address_range = (0..=111324).into();
        caps.address.y_axis.boundary = 4453;
        caps.address.line_gap = 0;

        let found = frames(&caps).expect("frames").frames;
        assert_eq!(found.len(), 25);
        assert_eq!(found[0].bottom - found[0].top, 4453);
        assert_eq!(found[24].top, 24 * 4453);
    }
}
