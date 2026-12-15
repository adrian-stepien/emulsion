//! The typed READ and SEND data records, and EXECUTE. Sections 2-11, 2-14, 2-15

use super::{PROBE_TIMEOUT, Session, malformed};
use crate::{
    error::Error,
    protocol::{
        caps::other::DataTypes,
        cdbs::{Execute, GetParameter, Read, Send, SendDiagnostic, SetParameter},
        curves::Curves,
        data::{self, BoundaryType2, FrameTable, PerfInformation, Rect},
        sense::{Fault, Intervention, Refusal},
        window::Channel,
    },
    scan::framing::{Discovery, StripWindow, strip_offset_range},
    transport::{Data, Sense, Status},
};
use std::sync::Arc;
use std::time::Duration;
use tracing::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StripMove {
    Nearest,
    FullWidth,
    Centred,
}

fn shift_strip_frame(frame: Rect, offset: i32) -> Rect {
    Rect {
        top: frame
            .top
            .checked_add_signed(offset)
            .expect("validated offset"),
        bottom: frame
            .bottom
            .checked_add_signed(offset)
            .expect("validated offset"),
        ..frame
    }
}

impl Session {
    /// READ one data type, in two passes so the data header can size the second
    ///
    /// Only for the types the data header
    /// precedes. Image data carries none and goes through
    /// [`read_image`](Session::read_image)
    pub async fn read_data(
        &mut self,
        kind: data::DataType,
        color: u8,
    ) -> Result<(data::Header, data::Values), Error> {
        let (header, valid) = self.read_record(kind, color).await?;
        Ok((header, data::Values::decode(kind.scalar(), &valid)))
    }

    /// As [`read_data`](Self::read_data), but the valid bytes unsplit
    ///
    /// The records with a structure of their own are easier to read this way
    /// than out of [`Values`](data::Values)
    pub async fn read_record(
        &mut self,
        kind: data::DataType,
        color: u8,
    ) -> Result<(data::Header, Vec<u8>), Error> {
        let row = kind.row();
        if !row.header {
            return Err(Error::Unsupported {
                op: "read data type",
                reason: format!("{kind:?} carries no data header to size a read by"),
            });
        }
        let (width, qualifier, color) = self.addressing(kind, row.read, color, "read data type")?;
        let code = row.code;

        let mut fetch = async |len: u32| -> Result<Vec<u8>, Error> {
            let cmd = Read::new(code, color, qualifier, len);
            let mut buf = vec![0u8; cmd.allocation_length()];
            debug!("cdb for read {:02x} {:02x?}", code, &cmd.cdb());
            let completion = self
                .run(&cmd.cdb(), Data::In(&mut buf), PROBE_TIMEOUT)
                .await?;
            buf.truncate(completion.transferred);
            debug!("recv {:02x?}", buf);
            Ok(buf)
        };

        // The header reports what the unit holds whatever we asked for, so one
        // short read is enough to size the real one. It reports the record's
        // own header only if the read includes it, so the probe takes both
        let probe = fetch(data::HEADER as u32 + kind.head()).await?;
        let (probe, _) = data::Header::from_bytes(&probe)
            .ok_or_else(|| malformed(format!("{kind:?} header was {} bytes", probe.len())))?;

        let raw = fetch(data::HEADER as u32 + probe.length).await?;
        let (header, payload) = data::Header::from_bytes(&raw)
            .ok_or_else(|| malformed(format!("{kind:?} header was {} bytes", raw.len())))?;

        // Analog gain reports 16 bytes against a documented 8, and the tail is
        // stale, so the table wins wherever it fixes a count
        let valid: &[u8] = match row.count {
            Some(n) => payload
                .get(..n as usize * width as usize)
                .unwrap_or(payload),
            None => payload,
        };
        debug!(?header, bytes = valid.len(), "read data");
        Ok((header, valid.to_vec()))
    }

    /// What a READ or SEND of `kind` has to carry: element width, the qualifier
    /// encoding it, and the channel 2-11-3 lets it name
    ///
    /// `offered` is the `Features` bit for the direction asked for
    fn addressing(
        &self,
        kind: data::DataType,
        offered: Option<DataTypes>,
        color: u8,
        op: &'static str,
    ) -> Result<(u8, u8, u8), Error> {
        let refuse = |reason| Error::Unsupported { op, reason };

        match offered {
            Some(bit) if self.caps.features.data_types.contains(bit) => {}
            _ => return Err(refuse(format!("this unit does not offer {kind:?}"))),
        }
        let Some((width, qualifier)) = kind.qualifier() else {
            return Err(refuse(format!("{kind:?} has no addressing qualifier")));
        };

        Ok((width, qualifier, if kind.per_color() { color } else { 0 }))
    }

    /// SEND one data type, 2-12
    pub async fn send_data(
        &mut self,
        kind: data::DataType,
        color: u8,
        body: &[u8],
    ) -> Result<(), Error> {
        let (_, qualifier, color) =
            self.addressing(kind, kind.row().write, color, "send data type")?;

        let cmd = Send::new(kind.row().code, color, qualifier, body.len() as u32);
        debug!(
            "cdb for send {:02x} {:02x?} data {:02x?}",
            kind.row().code,
            &cmd.cdb(),
            &body
        );
        self.run(&cmd.cdb(), Data::Out(body), PROBE_TIMEOUT).await?;
        Ok(())
    }

    /// Where the unit currently thinks each frame is, 2-11-6
    pub async fn boundaries(&mut self) -> Result<data::Boundary, Error> {
        let (_, record) = self.read_record(data::DataType::Boundary, 0).await?;
        let boundary = data::Boundary::from_bytes(&record)
            .ok_or_else(|| malformed(format!("Boundary was {} bytes", record.len())))?;

        self.frames = Some(FrameTable::Boundary(boundary.clone()));
        self.type2_strip_frames.clear();

        Ok(boundary)
    }

    /// The frame table as far as this session knows it, 2-11-6
    ///
    /// `None` until something reads or writes a 2-11-6 table. A session that
    /// holds a 2-11-9 table answers `None`, because only a 2-11-6 record gives
    /// a frame a length. The stage and the autofocus need that length to say
    /// whether an address is in a frame
    pub fn frames(&self) -> Option<&data::Boundary> {
        match self.frames.as_ref() {
            Some(FrameTable::Boundary(boundary)) => Some(boundary),
            _ => None,
        }
    }

    pub async fn boundaries_type2(&mut self) -> Result<data::BoundaryType2, Error> {
        let (_, record) = self.read_record(data::DataType::Boundary2, 0).await?;
        let boundary = data::BoundaryType2::from_bytes(&record)
            .ok_or_else(|| malformed(format!("BoundaryType2 was {} bytes", record.len())))?;

        self.frames = Some(FrameTable::BoundaryType2(boundary.clone()));
        self.type2_strip_frames.clear();

        Ok(boundary)
    }

    /// The frame table as far as this session knows it, 2-11-9
    ///
    /// `None` until something reads or writes a 2-11-9 table. A record gives a
    /// top and a perforation reading but no length, thus the unit puts an
    /// address in the frame whose top is the last one below the address
    pub fn frames_type2(&self) -> Option<&data::BoundaryType2> {
        match self.frames.as_ref() {
            Some(FrameTable::BoundaryType2(boundary)) => Some(boundary),
            _ => None,
        }
    }

    pub(crate) fn type2_strip_frame(&self, index: usize) -> Option<Rect> {
        self.type2_strip_frames.get(index).copied().flatten()
    }

    /// Tell the unit where each frame is
    ///
    /// 2-11-6: after a thumbnail of strip film the host works these out and
    /// sends them, which is the only way frames the unit cannot measure for
    /// itself come to have a length
    /// A table the unit will not hold comes back as `05h-24h`, invalid field in
    /// CDB, with no field pointer. The rectangles travel in the parameter list,
    /// and illegal data there is `05h-26h`, so the objection is to the CDB, and
    /// the frame count is the only thing in a table that reaches one: it sizes
    /// the transfer length. Neither spec says how many frames the record holds.
    /// A four-frame table is accepted and this one was five, so report the size
    /// that was refused and leave the limit unstated
    pub async fn set_boundaries(&mut self, boundary: &data::Boundary) -> Result<(), Error> {
        let bytes = boundary.to_bytes()?;
        self.send_data(data::DataType::Boundary, 0, &bytes)
            .await
            .map_err(|e| match e {
                Error::Device(fault)
                    if matches!(*fault, Fault::Rejected(Refusal::BadCdbField, _)) =>
                {
                    Error::Unsupported {
                        op: "frame table",
                        reason: format!(
                            "this unit would not take a {}-frame table of {} bytes",
                            boundary.frames.len(),
                            bytes.len()
                        ),
                    }
                }
                e => e,
            })?;
        self.frames = Some(FrameTable::Boundary(boundary.clone()));
        self.type2_strip_frames.clear();
        Ok(())
    }

    /// Move one SA-21 frame along the feed axis. Pass the original table from
    /// discovery so the offset stays relative to the measured frame position.
    pub async fn set_strip_frame_offset(
        &mut self,
        measured: &data::Boundary,
        index: usize,
        offset: i32,
    ) -> Result<Rect, Error> {
        let error = |reason| Error::Unsupported {
            op: "strip offset",
            reason,
        };
        let original = *measured
            .frames
            .get(index)
            .ok_or_else(|| error("that frame is outside the current strip".into()))?;
        let range = strip_offset_range(&self.caps, original, index)
            .ok_or_else(|| error("this frame does not support strip offset".into()))?;
        if !range.contains(&offset) {
            return Err(error(format!(
                "offset must be between {} and {}",
                range.start(),
                range.end()
            )));
        }
        let mut table = self.frames().unwrap_or(measured).clone();
        let frame = table
            .frames
            .get_mut(index)
            .ok_or_else(|| error("that frame is outside the current strip".into()))?;
        let shifted = shift_strip_frame(original, offset);
        let previous = *frame;
        if previous != shifted || self.frames().is_none() {
            *frame = shifted;
            let generation = self.medium_changes();
            self.set_boundaries(&table).await?;
            if generation != self.medium_changes() {
                self.frames = None;
                return Err(error("the film changed while applying the offset".into()));
            }
            for rect in [previous, shifted] {
                self.ice_calibrations.forget(rect);
                self.negative_fits.forget(rect);
            }
        }
        Ok(shifted)
    }

    /// Adjust an SA-21 frame on the current strip. For perforation-based
    /// positioning the address offset snaps to a measured strip sample.
    pub async fn adjust_strip_frame(
        &mut self,
        discovery: &Discovery,
        index: usize,
        offset: i32,
    ) -> Result<Rect, Error> {
        self.position_strip_frame(discovery, index, offset, StripMove::Nearest)
            .await
    }

    /// Position an SA-21 frame at a measured strip offset or within the spare
    /// optical pixels that follow it. The caller must use single-line readout
    /// to capture at an in-between position, since multi-line readout rounds
    /// the window origin to its block size.
    pub async fn adjust_strip_frame_at_pixel(
        &mut self,
        discovery: &Discovery,
        index: usize,
        offset: i32,
    ) -> Result<Rect, Error> {
        self.position_strip_frame(discovery, index, offset, StripMove::FullWidth)
            .await
    }

    /// Move the centre by optical pixels using a position from
    /// [`Discovery::strip_windows`]. At intermediate positions the returned
    /// rectangle may be narrower. Use it for preview, focus and capture.
    pub async fn adjust_strip_frame_centred(
        &mut self,
        discovery: &Discovery,
        index: usize,
        offset: i32,
    ) -> Result<Rect, Error> {
        self.position_strip_frame(discovery, index, offset, StripMove::Centred)
            .await
    }

    async fn position_strip_frame(
        &mut self,
        discovery: &Discovery,
        index: usize,
        offset: i32,
        movement: StripMove,
    ) -> Result<Rect, Error> {
        let measured = match &discovery.table {
            FrameTable::Boundary(measured) => {
                return self.set_strip_frame_offset(measured, index, offset).await;
            }
            FrameTable::BoundaryType2(measured) => measured,
        };

        let error = |reason| Error::Unsupported {
            op: "strip offset",
            reason,
        };
        let range = discovery
            .strip_offset_range(&self.caps, index)
            .ok_or_else(|| error("this frame does not support strip offset".into()))?;
        let travel = match movement {
            StripMove::Nearest => 0..=0,
            StripMove::FullWidth => 0..=discovery.strip_optical_steps(&self.caps, index),
            StripMove::Centred => discovery.strip_fine_travel(&self.caps, index),
        };
        let margin = -*travel.start();
        let first = range.start().saturating_sub(margin);
        let last = range.end().saturating_add(margin);
        if !(first..=last).contains(&offset) {
            return Err(error(format!("offset must be between {first} and {last}")));
        }
        let original = discovery.frames[index];
        let current = self
            .frames_type2()
            .filter(|table| table.frames.len() == measured.frames.len())
            .ok_or_else(|| error("find the frames on the current strip first".into()))?;

        let positions = discovery
            .measured_strip_positions(&self.caps, index, range)
            .unwrap_or_default();
        let (anchor_offset, anchor) = if movement != StripMove::Nearest {
            positions
                .into_iter()
                .rev()
                .find(|&(measured, _)| {
                    offset
                        .checked_sub(measured)
                        .is_some_and(|d| travel.contains(&d))
                })
                .ok_or_else(|| error("that pixel is outside the measured scan gate".into()))?
        } else {
            positions
                .into_iter()
                .min_by_key(|&(measured_offset, _)| {
                    (
                        measured_offset.abs_diff(offset),
                        measured_offset.unsigned_abs(),
                    )
                })
                .ok_or_else(|| {
                    error("no measured strip position within the adjustment range".into())
                })?
        };
        let actual = if movement == StripMove::Nearest {
            anchor_offset
        } else {
            offset
        };
        let shifted = StripWindow::new(anchor_offset, actual, margin)
            .rect(original)
            .ok_or_else(|| error("the window is outside the scan area".into()))?;
        if index.checked_sub(1).is_some_and(|i| {
            self.type2_strip_frame(i)
                .map_or(current.frames[i].top, |frame| frame.top)
                >= anchor.top
        }) || current
            .frames
            .get(index + 1)
            .is_some_and(|entry| entry.top <= shifted.top)
        {
            return Err(error(
                "the adjustment would cross into an adjacent frame".into(),
            ));
        }

        let previous = self.type2_strip_frame(index).unwrap_or(original);
        let mut windows = self.type2_strip_frames.clone();
        windows.resize(current.frames.len(), None);
        windows[index] = (actual != 0).then_some(shifted);
        if current.frames[index] != anchor {
            let mut table = current.clone();
            table.frames[index] = anchor;
            let generation = self.medium_changes();
            self.set_boundaries_type2(&table).await?;
            if generation != self.medium_changes() {
                self.frames = None;
                return Err(error("the film changed while applying the offset".into()));
            }
        }
        self.type2_strip_frames = windows;
        if previous != shifted {
            for rect in [previous, shifted] {
                self.ice_calibrations.forget(rect);
                self.negative_fits.forget(rect);
            }
        }
        Ok(shifted)
    }

    /// 2-11-9: Type 2 indexing for film positioned by perforation.
    pub async fn set_boundaries_type2(
        &mut self,
        boundary: &data::BoundaryType2,
    ) -> Result<(), Error> {
        let bytes = boundary.to_bytes()?;
        self.send_data(data::DataType::Boundary2, 0, &bytes).await?;
        self.frames = Some(FrameTable::BoundaryType2(boundary.clone()));
        self.type2_strip_frames.clear();
        Ok(())
    }

    /// Send a table for one pass, without making it what the session knows
    ///
    /// [`framing::register`](crate::scan::framing::register) makes a table for
    /// a rectangle the measured table has no entry for. The session keeps the
    /// measured table, because an entry is replaced and not added
    pub async fn set_boundaries_type2_for_pass(
        &mut self,
        boundary: &data::BoundaryType2,
    ) -> Result<(), Error> {
        self.send_data(data::DataType::Boundary2, 0, &boundary.to_bytes()?)
            .await
    }

    pub async fn read_perforations(&mut self) -> Result<data::PerfInformation, Error> {
        let (_, record) = self.read_record(data::DataType::Perforation, 0).await?;
        self.test_unit_ready(Duration::from_millis(500)).await?;

        let perfs = PerfInformation::from_bytes(&record)
            .ok_or_else(|| malformed(format!("PerfInfo was {} bytes", record.len())))?;
        Ok(perfs)
    }

    pub async fn read_boundaries_type2(&mut self) -> Result<data::BoundaryType2, Error> {
        let (_, record) = self.read_record(data::DataType::Boundary2, 0).await?;

        let bounds = BoundaryType2::from_bytes(&record)
            .ok_or_else(|| malformed(format!("BoundaryType2 was {} bytes", record.len())))?;
        Ok(bounds)
    }

    /// The exposure the unit measured for this channel when it started up
    ///
    /// 2-11-8, `DataType::WhiteBalanceExposure`, one 4-byte value. Across the
    /// visible channels the ratios are the unit's own white balance, so metering
    /// that wants to preserve neutral starts from these rather than from
    /// whatever the last session left in the descriptors.
    ///
    /// 2-11-3 lists only the default, R, G and B qualifiers, but the unit
    /// answers for infrared as well and Nikon Scan reads it in every capture.
    /// The qualifier is the window identifier
    pub async fn white_balance(&mut self, channel: Channel) -> Result<u32, Error> {
        let color = channel.id();
        let (_, values) = self
            .read_data(data::DataType::WhiteBalanceExposure, color)
            .await?;
        let data::Values::Longs(v) = values else {
            return Err(malformed(format!(
                "WhiteBalanceExposure color {color} did not come back as longs"
            )));
        };
        let exposure = *v
            .first()
            .ok_or_else(|| malformed(format!("WhiteBalanceExposure color {color} was empty")))?;
        debug!(color, exposure, "start-up exposure");
        Ok(exposure)
    }

    /// The three leak-volume words (data type 0x93), in millionths.
    /// A value of 0xffff means the corresponding measurement is absent.
    pub async fn leak_volume(&mut self) -> Result<[u16; 3], Error> {
        let (_, values) = self.read_data(data::DataType::LeakVolume, 0).await?;
        if let data::Values::Words(words) = values
            && let [first, second, third] = words.as_slice()
        {
            Ok([*first, *second, *third])
        } else {
            Err(malformed("LeakVolume did not contain three words".into()))
        }
    }

    /// What the unit remembers about the film and the images on it
    ///
    /// 2-11-7, `DataType::Setup`, per color. Holds the base level and, for each
    /// image, what a prescan decided. Survives across sessions
    pub async fn setup(&mut self, color: u8) -> Result<data::Setup, Error> {
        let (_, values) = self.read_data(data::DataType::Setup, color).await?;
        let data::Values::Bytes(record) = values else {
            return Err(malformed("Setup did not come back as bytes".into()));
        };
        data::Setup::from_bytes(&record)
            .ok_or_else(|| malformed(format!("Setup was {} bytes", record.len())))
    }

    /// Read the CCD's own response curves once and cache them on the session
    ///
    /// `CcdData` is not per-color, so one read covers every channel. The
    /// measurement type is fixed at 0, the only one Nikon Scan or this
    /// driver uses. Returns whether curves were cached; `false` covers both
    /// a unit that offers none and a reply that does not match the page
    /// describing it
    pub async fn fetch_curves(&mut self) -> bool {
        let Some(ccd) = self.caps.ccd.clone() else {
            return false;
        };
        let rows = usize::from(self.caps.address.lines).max(1);
        let Ok((_, values)) = self
            .read_data(data::DataType::CcdData, 0)
            .await
            .inspect_err(|e| debug!(%e, "no CCD curves to correct with"))
        else {
            return false;
        };
        let data::Values::Words(words) = values else {
            debug!("CcdData did not come back as words");
            return false;
        };
        let curves = Curves::parse(&ccd, &words, rows, 0);
        if curves.is_none() {
            warn!(
                curves = ccd.curves(),
                points = ccd.points.len(),
                got = words.len(),
                "the CCD curves do not match the page describing them, scanning uncorrected"
            );
        }
        self.curves = curves.map(Arc::new);
        self.curves.is_some()
    }

    /// The cached CCD curves, refcount-bumped for the decoder thread
    pub fn curves(&self) -> Option<Arc<Curves>> {
        self.curves.clone()
    }

    /// Read the initiator cooperative action parameter a SCAN just asked for
    pub async fn cooperation(&mut self) -> Result<data::CooperativeAction, Error> {
        let (_, values) = self.read_data(data::DataType::Cooperation, 0).await?;
        let data::Values::Bytes(record) = values else {
            return Err(malformed("Cooperation did not come back as bytes".into()));
        };
        data::CooperativeAction::from_bytes(&record)
            .ok_or_else(|| malformed(format!("Cooperation was {} bytes", record.len())))
    }

    /// Measure the scanner's shading data on a prepared adapter.
    ///
    /// This sends the B0 operation used by Nikon Scan's Calibrate action. The
    /// scanner handles temporarily moving film in the SA-21 and SA-30. Remove
    /// any mounted slide or rewind an APS cartridge before calibrating.
    pub async fn setup_shading(&mut self, timeout: Duration) -> Result<(), Error> {
        self.execute(data::Op::SetupShading, data::Operation::default(), timeout)
            .await
    }

    /// Keep loaded film from being ejected when the scanner is idle (LS-5000, B4h).
    /// Returns false if the scanner does not offer an automatic unload timer.
    pub async fn disable_auto_unload(&mut self) -> Result<bool, Error> {
        let operation = data::Op::AutoUnloadTimer;
        if !self.caps.features.execute.supports(operation) {
            return Ok(false);
        }
        let current = self.get_parameter(operation).await?;
        // Keep the configured delay, or use the documented default if it is unset.
        let delay = if (60..=3600).contains(&current.first) {
            current.first
        } else {
            600
        };
        let params = data::Operation {
            first: delay,
            ..Default::default()
        };
        if current != params {
            self.execute(operation, params, PROBE_TIMEOUT).await?;
            if self.get_parameter(operation).await? != params {
                return Err(malformed(
                    "the scanner did not confirm automatic unload is off".into(),
                ));
            }
        }
        Ok(true)
    }

    /// Set the operation parameter, activate the operation, and confirm its
    /// termination
    ///
    /// 2-14: EXECUTE performs the operation *after* returning GOOD status, and
    /// no command other than a basic command may be issued before the operation
    /// termination is confirmed by TEST UNIT READY. So all three are one call
    pub async fn execute(
        &mut self,
        operation: data::Op,
        params: data::Operation,
        timeout: Duration,
    ) -> Result<(), Error> {
        if !self.caps.features.execute.supports(operation) {
            return Err(Error::Unsupported {
                op: "execute operation",
                reason: format!("this unit does not offer {operation:?}"),
            });
        }

        let shading_empty_adapter = if operation == data::Op::SetupShading {
            // B0 can measure shading without film. Remember whether the adapter
            // was already empty so removing film during calibration stays an error.
            match self.test_unit_ready(timeout).await {
                Ok(()) => false,
                Err(Error::Media(Intervention::NoMedium)) => true,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        let generation = self.medium_changes();

        let block = params.to_bytes();
        let cmd = SetParameter::new(operation.code(), block.len() as u32);
        self.run(&cmd.cdb(), Data::Out(&block), PROBE_TIMEOUT)
            .await?;

        if operation == data::Op::SetupShading {
            // Calibration can change both the film's position and the signal
            // used for exposure and ICE. Get fresh measurements after it runs.
            self.frames = None;
            self.clear_film_records();
        }
        debug!(?operation, ?params, "executing");
        self.run(&Execute.cdb(), Data::None, PROBE_TIMEOUT).await?;

        match self.test_unit_ready(timeout).await {
            // The LS-5000 reports the empty adapter again once B0 has finished.
            Err(Error::Media(Intervention::NoMedium))
                if shading_empty_adapter && generation == self.medium_changes() =>
            {
                Ok(())
            }
            other => other,
        }
    }

    /// Read back what an operation is currently set to
    ///
    /// 2-16, the other half of SET PARAMETER. Worth it after an autofocus: the
    /// unit reports the focus position it settled on, which is what makes a
    /// focus repeatable without focusing again
    pub async fn get_parameter(&mut self, operation: data::Op) -> Result<data::Operation, Error> {
        if !self.caps.features.execute.supports(operation) {
            return Err(Error::Unsupported {
                op: "get parameter",
                reason: format!("this unit does not offer {operation:?}"),
            });
        }

        let cmd = GetParameter::new(operation.code(), data::Operation::LENGTH as u32);
        let mut buf = vec![0u8; cmd.allocation_length()];
        let completion = self
            .run(&cmd.cdb(), Data::In(&mut buf), PROBE_TIMEOUT)
            .await?;
        buf.truncate(completion.transferred);

        let params = data::Operation::from_bytes(&buf)
            .ok_or_else(|| malformed(format!("{operation:?} was {} bytes", buf.len())))?;
        debug!(?operation, ?params, "read parameters");
        Ok(params)
    }

    /// Ask what actually went wrong, after a generic mechanical error
    ///
    /// 2-8. The concrete fault only comes back here, and reading it clears it,
    /// so there is one chance at it. `None` means the unit had nothing to say.
    pub async fn diagnose(&mut self) -> Result<Option<Sense>, Error> {
        let completion = self
            .transport
            .execute(&SendDiagnostic.cdb(), Data::None, PROBE_TIMEOUT)
            .await?;
        debug!(status = ?completion.status, sense = ?completion.sense, "diagnostic");
        Ok(completion
            .sense
            .filter(|_| completion.status == Status::CheckCondition))
    }
}
