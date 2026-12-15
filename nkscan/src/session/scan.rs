//! Taking scan passes: thumbnail, prescan, and full resolution
//!
//! Every kind of pass is the same sequence: stage the windows, start the scan,
//! read the stream a chunk at a time while a decoder unscrambles it.

use super::Session;
use crate::time::Instant;
use crate::{
    error::Error,
    protocol::{
        caps::set_window::{ColorInterleaving, ScanKind},
        decode::{Decoder, Samples},
        image::Layout,
        model::Model,
        window::Window,
    },
    scan::{
        meter,
        pass::{self, PartialPass, Pass, Progress},
        profile::Film,
    },
    session::window::Started,
};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};
use std::{
    ops::ControlFlow,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tracing::*;

/// How many raw chunks the reader and decoder have in flight between them
#[cfg(not(target_arch = "wasm32"))]
const POOL: usize = 3;

/// A chunk handed from the reader thread to the decoder, or how the stream ended
#[cfg(not(target_arch = "wasm32"))]
enum Chunk {
    Data(Vec<u8>),
    End,
    Failed(Error),
}

/// The reading and byte offset at the end of the last chunk.
struct TruncationState {
    reading: u32,
    offset_in_reading: usize,
}

impl TruncationState {
    fn new() -> Self {
        Self {
            reading: 0,
            offset_in_reading: 0,
        }
    }
}

fn strip_truncation(buf: &mut Vec<u8>, state: &mut TruncationState, layout: &Layout) {
    // 2-11-5-3 counts the invalid bytes per CCD row, so packed rows carry one
    // set each and the whole group is what a reading means here
    let rows = usize::from(layout.packed_rows);

    let readings = layout.readings();
    let mut read = 0;
    let mut write = 0;

    while read < buf.len() {
        // The unit attaches its invalid bytes to each reading of a line, so
        // each reading is stripped separately
        let reading_bytes = (layout.bytes_per_reading(state.reading) as usize * rows).max(1);
        let (first_bytes, last_bytes) = layout.truncated_bytes(state.reading);
        let (first_bytes, last_bytes) = (first_bytes as usize * rows, last_bytes as usize * rows);
        let remaining_in_reading = reading_bytes.saturating_sub(state.offset_in_reading);
        let n = remaining_in_reading.min(buf.len() - read);

        // Strip byte padding here. Only the decoder can discard a single
        // feed line from the interleaved samples of a packed CCD pair.
        let reading_start = state.offset_in_reading;
        let keep_start = reading_start.max(first_bytes);
        let keep_end = (reading_start + n).min(reading_bytes.saturating_sub(last_bytes));
        if keep_start < keep_end {
            let src_start = read + (keep_start - reading_start);
            let len = keep_end - keep_start;
            buf.copy_within(src_start..src_start + len, write);
            write += len;
        }

        read += n;
        state.offset_in_reading += n;

        if state.offset_in_reading == reading_bytes {
            state.offset_in_reading = 0;
            state.reading += 1;
            if state.reading == readings {
                state.reading = 0;
            }
        }
    }

    buf.truncate(write);
}

impl Session {
    /// Stage the windows and start a scan pass, returning once the data is ready
    ///
    /// `timeout` bounds the wait for the unit to report ready after SCAN, and
    /// nothing else. Each read of the data that follows carries its own
    /// `MOVE_TIMEOUT`, so a long pass is bounded a chunk
    /// at a time rather than as a whole.
    ///
    /// The caller owes the unit a read: a scan whose data is never read locks
    /// out every command that follows
    pub async fn start_pass(
        &mut self,
        windows: &[Window],
        timeout: Duration,
    ) -> Result<Started, Error> {
        for w in windows {
            self.set_window(w).await?;
        }
        let started = self.scan(windows).await?;
        // Whether the unit reports ready as soon as it is streaming or only
        // once the whole pass is taken decides what this budget has to cover
        let waited = Instant::now();
        self.test_unit_ready(timeout).await?;
        debug!(ready_in = ?waited.elapsed(), "scan ready");
        Ok(started)
    }

    /// Start a pass and unscramble it into `samples` as it arrives
    ///
    /// `samples` is resized for this pass's shape; the caller owns it, so a
    /// batch reuses the one allocation pass to pass rather than growing a new
    /// one. `samples.color` is row-major, channels interleaved per pixel, and
    /// `samples.ir` is likewise but only `Some` where the windows carried
    /// infrared. See [`Samples`].
    pub async fn scan_pass(
        &mut self,
        windows: &[Window],
        timeout: Duration,
        samples: &mut Samples,
    ) -> Result<Pass, Error> {
        self.scan_pass_with(windows, timeout, samples, |_| ControlFlow::Continue(()))
            .await
    }

    /// The same as [`Self::scan_pass`], telling `on` how far along the pass is
    /// after every chunk and letting it cancel the pass by returning `Break`
    ///
    /// `on` runs on the decoding thread between chunks, so anything slow in it
    /// is time the unit spends waiting for the next read with its buffer filling.
    /// A cancelled pass fails with [`Error::Cancelled`]; the unread remainder is
    /// drained by [`Chunks`](super::image::Chunks)'s own `Drop`, the same path
    /// a consumer that simply stops reading already takes, so nothing here has
    /// to wait for the mechanism or send `ABORT`
    pub async fn scan_pass_with(
        &mut self,
        windows: &[Window],
        timeout: Duration,
        samples: &mut Samples,
        mut on: impl FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Pass, Error> {
        self.scan_pass_streaming(windows, timeout, samples, |progress, _| on(progress))
            .await
    }

    // The SA-21 can silently round an odd start when a pair fits whole
    // USB packets (e.g. 1024 pixels of 16-bit RGBI). Ask for whole pairs
    // inside the same film gate, then trim the two margins in the decoder.
    // At the gate edge only the scanner can supply the extra samples.
    pub(super) fn enclosing_pairs(&self, windows: &[Window]) -> Option<Vec<Window>> {
        let w = windows.first()?;
        if self.caps.identity.model() != Some(Model::Ls5000)
            || !matches!(self.caps.adapter.as_deref(), Some("Strip" | "6Strip"))
            || self.divisor != 4000
            || w.resolution != (4000, 4000)
            || w.bpp != 16
            || w.scanning_kind != ScanKind::IMAGE
            || w.color_interleaving != ColorInterleaving::MULTILINE_SIMULTANEOUS
            || w.origin.1.is_multiple_of(2)
            || !w.size.1.is_multiple_of(2)
            || w.size.1 == 0
            || windows
                .iter()
                .any(|v| v.origin != w.origin || v.size != w.size)
        {
            return None;
        }
        let y = &self.caps.address.y_axis;
        let start = w.origin.1 - 1;
        let end = w.origin.1.checked_add(w.size.1)?.checked_add(1)?;
        let anchor = self
            .frames_type2()?
            .frames
            .iter()
            .rev()
            .find(|f| f.top <= w.origin.1)?;
        if start < anchor.top
            || start < y.address_range.start
            || end > y.address_range.last
            || end - anchor.top > y.boundary
        {
            return None;
        }
        let mut paired = windows.to_vec();
        for window in &mut paired {
            window.origin.1 = start;
            window.size.1 = end - start;
        }
        Some(paired)
    }

    pub(crate) async fn scan_pass_streaming(
        &mut self,
        windows: &[Window],
        timeout: Duration,
        samples: &mut Samples,
        mut on: impl FnMut(Progress, PartialPass<'_>) -> ControlFlow<()>,
    ) -> Result<Pass, Error> {
        let paired = self.enclosing_pairs(windows);
        let mut started = self
            .start_pass(paired.as_deref().unwrap_or(windows), timeout)
            .await?;
        if paired.is_some() {
            started.layout.lines -= 2;
            started.layout.truncated_lines_frame.0 += 1;
            started.layout.truncated_lines_frame.1 += 1;
        }
        let layout = started.layout.clone();

        let total = layout.total_bytes();

        // The scan is valid from here, and nothing above the read closes one,
        // so a stream we cannot decode has to stop it on the way out
        let curves = self.curves();
        let mut decoder = match pass::decoder(&layout, curves.as_deref()) {
            Ok(decoder) => decoder,
            Err(e) => {
                self.abandon_scan().await;
                return Err(e);
            }
        };
        samples.resize_for(&decoder);

        let timing = Timing::default();
        let mut decoding = Duration::ZERO;
        let mut truncation = TruncationState::new();
        let reader_layout = layout.clone();

        // Strips and decodes one chunk, and says how far the pass has got
        let mut bytes = 0u64;
        let mut decode = |chunk: &mut Vec<u8>,
                          decoder: &mut Decoder<'_>,
                          samples: &mut Samples|
         -> Result<Progress, Error> {
            bytes += chunk.len() as u64;
            strip_truncation(chunk, &mut truncation, &layout);
            let pushed = Instant::now();
            let decoded = decoder.push(chunk, samples);
            decoding += pushed.elapsed();
            decoded?;
            Ok(Progress {
                bytes,
                total,
                blocks: decoder.decoded(),
            })
        };
        let mut report = |progress, decoder: &Decoder<'_>, samples: &Samples| {
            on(
                progress,
                PartialPass {
                    layout: &layout,
                    samples,
                    columns: decoder.decoded_columns(),
                    inversion: None,
                },
            )
        };

        // Natively a separate thread reads the unit, so the unit does not wait while a chunk decodes
        #[cfg(not(target_arch = "wasm32"))]
        thread::scope(|scope| {
            let (full_tx, full_rx) = mpsc::channel::<Chunk>();
            let (empty_tx, empty_rx) = mpsc::channel::<Vec<u8>>();
            let timing = &timing;
            scope.spawn(move || {
                super::block_on(read_chunks(
                    self,
                    &reader_layout,
                    &full_tx,
                    &empty_rx,
                    timing,
                ))
            });

            loop {
                let waited = Instant::now();
                let msg = full_rx.recv();
                Timing::add(&timing.idle, waited.elapsed().as_nanos() as u64);

                let mut chunk = match msg {
                    Ok(Chunk::Data(buf)) => buf,
                    Ok(Chunk::End) | Err(_) => return Ok(()),
                    Ok(Chunk::Failed(e)) => return Err(e),
                };
                let decoded = decode(&mut chunk, &mut decoder, samples);
                let _ = empty_tx.send(chunk);
                if report(decoded?, &decoder, samples).is_break() {
                    return Err(Error::Cancelled);
                }
            }
        })?;

        // A browser has no reader thread, so it reads and decodes one chunk at a time
        #[cfg(target_arch = "wasm32")]
        {
            let mut chunks = self.image_chunks(&reader_layout)?;
            let mut buf = Vec::with_capacity(chunks.capacity());
            loop {
                let reading = Instant::now();
                let filled = chunks.fill(&mut buf).await;
                Timing::add(&timing.read, reading.elapsed().as_nanos() as u64);
                match filled {
                    Some(Ok(got)) => {
                        Timing::add(&timing.chunks, 1);
                        Timing::add(&timing.bytes, got as u64);
                    }
                    Some(Err(e)) => return Err(e),
                    None => break,
                }
                let progress = decode(&mut buf, &mut decoder, samples)?;
                if report(progress, &decoder, samples).is_break() {
                    return Err(Error::Cancelled);
                }
            }
        }

        // `starved` is the only one of these the unit can feel: it is time we
        // spent not asking for data, with its buffer filling behind the stage
        debug!(
            blocks = decoder.decoded(),
            complete = decoder.complete(),
            chunks = Timing::get(&timing.chunks),
            bytes = Timing::get(&timing.bytes),
            read_ms = Timing::get(&timing.read) / 1_000_000,
            starved_ms = Timing::get(&timing.starved) / 1_000_000,
            decode_ms = decoding.as_millis(),
            idle_ms = Timing::get(&timing.idle) / 1_000_000,
            "pass"
        );
        if !decoder.complete() {
            warn!(
                blocks = decoder.decoded(),
                "the unit gave less than the pass promised"
            );
        }
        let (rows, cols) = decoder.shape();
        Ok(Pass {
            layout: started.layout,
            cooperation: started.cooperations,
            complete: decoder.complete(),
            blocks: decoder.decoded(),
            rows,
            cols,
        })
    }

    /// Scan everything loaded at the lowest resolution
    ///
    /// Builds its own windows from the capabilities (whole strip, lowest dpi,
    /// one channel per color), exposed as Nikon Scan exposes them for `film`
    pub async fn scan_thumbnail(
        &mut self,
        samples: &mut Samples,
        film: Film,
    ) -> Result<Pass, Error> {
        self.scan_thumbnail_with(samples, film, |_| ControlFlow::Continue(()))
            .await
    }

    /// The same as [`Self::scan_thumbnail`], letting `on` cancel by returning `Break`
    pub async fn scan_thumbnail_with(
        &mut self,
        samples: &mut Samples,
        film: Film,
        mut on: impl FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Pass, Error> {
        self.scan_thumbnail_streaming(samples, film, |progress, _| on(progress))
            .await
    }

    pub(crate) async fn scan_thumbnail_streaming(
        &mut self,
        samples: &mut Samples,
        film: Film,
        on: impl FnMut(Progress, PartialPass<'_>) -> ControlFlow<()>,
    ) -> Result<Pass, Error> {
        if !crate::scan::thumbnail::available(self.capabilities()) {
            return Err(Error::Unsupported {
                op: "thumbnail",
                reason: "this unit and adapter do not offer thumbnail scanning".into(),
            });
        }

        let windows = crate::scan::thumbnail::windows(self.capabilities())?;
        let mut windows = self.seed_white_balance(&windows).await?;
        let factors = crate::scan::thumbnail::exposure_factors(self.capabilities(), film);
        for w in &mut windows {
            if let (Some(f), Some(c)) = (factors, meter::color(w)) {
                w.exposure = meter::scale(w.exposure, f[c]);
            }
        }
        debug!(?film, ?factors, "thumbnail exposure");
        self.scan_pass_streaming(&windows, THUMBNAIL_TIMEOUT, samples, on)
            .await
    }
}

/// Long enough for a whole-strip pass at thumbnail resolution
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(600);

/// Where a pass spent its time, so a unit that pauses can be told from a
/// decoder that will not keep up
///
/// The unit streams while the stage runs and has only its own buffer to hold
/// what we have not taken yet. Nothing is read while the reader waits for a
/// buffer to come back, so `starved` is time we spend not asking for data, and
/// it is the only one of these that stalls the mechanism. `idle` is the other
/// way round: the decoder had nothing to do because the unit had nothing to give
#[derive(Default)]
struct Timing {
    /// In READ, which is the unit's own pace
    read: AtomicU64,
    /// Waiting for the decoder to give a buffer back
    starved: AtomicU64,
    /// The decoder waiting for the reader thread, which a browser does not have
    idle: AtomicU64,
    chunks: AtomicU64,
    bytes: AtomicU64,
}

impl Timing {
    fn add(counter: &AtomicU64, by: u64) {
        counter.fetch_add(by, Ordering::Relaxed);
    }

    fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }
}

/// Read the whole stream off the unit a chunk at a time, forwarding each chunk
/// down `full` and drawing the buffer to fill from the pool `empty` keeps up
#[cfg(not(target_arch = "wasm32"))]
async fn read_chunks(
    session: &mut Session,
    layout: &Layout,
    full: &Sender<Chunk>,
    empty: &Receiver<Vec<u8>>,
    timing: &Timing,
) {
    let mut chunks = match session.image_chunks(layout) {
        Ok(chunks) => chunks,
        Err(e) => {
            let _ = full.send(Chunk::Failed(e));
            let _ = full.send(Chunk::End);
            return;
        }
    };

    let mut pool: VecDeque<Vec<u8>> = (0..POOL).map(|_| vec![0u8; chunks.capacity()]).collect();

    loop {
        let mut buf = match pool.pop_front() {
            Some(buf) => buf,
            None => {
                let waited = Instant::now();
                let buf = match empty.recv() {
                    Ok(buf) => {
                        trace!("got empty buffer");
                        buf
                    }
                    Err(_) => return,
                };
                Timing::add(&timing.starved, waited.elapsed().as_nanos() as u64);
                buf
            }
        };

        let reading = Instant::now();
        let filled = chunks.fill(&mut buf).await;
        Timing::add(&timing.read, reading.elapsed().as_nanos() as u64);

        match filled {
            Some(Ok(got)) => {
                Timing::add(&timing.chunks, 1);
                Timing::add(&timing.bytes, got as u64);
            }
            Some(Err(e)) => {
                let _ = full.send(Chunk::Failed(e));
                let _ = full.send(Chunk::End);
                return;
            }
            None => {
                let _ = full.send(Chunk::End);
                return;
            }
        }
        if full.send(Chunk::Data(buf)).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::image::Layout;

    /// Four pixels of three 16-bit colors, read twice, with three bytes
    /// attached to each reading
    fn layout(readings: u8) -> Layout {
        Layout {
            lines: 2,
            readings_per_line: readings,
            truncated_bytes_line: (0, 3),
            ..Layout::single_line(4, 2, vec![1, 2, 3])
        }
    }

    /// One line of `layout`. The valid bytes count up, the attached ones are
    /// 0xFF
    fn wire(l: &Layout) -> Vec<u8> {
        let mut wire = Vec::new();
        let mut n = 0u8;
        for r in 0..l.readings() {
            let pad = l.truncated_bytes(r).1 as usize;
            for _ in 0..l.bytes_per_reading(r) as usize - pad {
                wire.push(n);
                n = n.wrapping_add(1);
            }
            wire.extend(vec![0xFF; pad]);
        }
        wire
    }

    #[test]
    fn each_reading_of_a_line_is_stripped_on_its_own() {
        let l = layout(2);
        let mut buf = wire(&l);
        assert_eq!(buf.len(), 54);

        strip_truncation(&mut buf, &mut TruncationState::new(), &l);

        assert_eq!(buf.len(), 48);
        assert!(!buf.contains(&0xFF));
        assert_eq!(buf, (0..48).collect::<Vec<u8>>());
    }

    /// The state keeps a reading that a chunk boundary divides
    #[test]
    fn a_chunk_that_ends_inside_a_reading_picks_up_where_it_left_off() {
        let l = layout(2);
        let whole = wire(&l);
        let mut state = TruncationState::new();

        let mut out = Vec::new();
        for part in whole.chunks(7) {
            let mut buf = part.to_vec();
            strip_truncation(&mut buf, &mut state, &l);
            out.extend_from_slice(&buf);
        }

        assert_eq!(out, (0..48).collect::<Vec<u8>>());
    }

    /// The unit attaches its own count to the reading that includes infrared
    #[test]
    fn a_reading_with_infrared_strips_the_count_of_its_own() {
        let l = Layout {
            lines: 2,
            readings_per_line: 2,
            truncated_bytes_line: (0, 3),
            truncated_bytes_once: (0, 5),
            ..Layout::single_line(4, 2, vec![9, 1, 2, 3])
        };
        let mut buf = wire(&l);
        assert_eq!(buf.len(), 37 + 27);

        strip_truncation(&mut buf, &mut TruncationState::new(), &l);

        assert_eq!(buf, (0..56).collect::<Vec<u8>>());
    }

    /// A pass that reads a line one time strips the line as a whole
    #[test]
    fn one_reading_a_line_is_the_line_itself() {
        let l = layout(1);
        let mut buf = wire(&l);
        assert_eq!(buf.len(), 27);

        strip_truncation(&mut buf, &mut TruncationState::new(), &l);

        assert_eq!(buf, (0..24).collect::<Vec<u8>>());
    }

    #[test]
    fn ls5000_keeps_the_requested_columns_when_the_window_starts_between_ccd_pairs() {
        use crate::protocol::caps::set_window::ColorInterleaving;
        // A bar two pixels high. Every sample identifies its feed position,
        // sensor pixel and channel. Only the first reading includes infrared.
        for (width, first, last) in [(4, 1, 1), (3, 1, 0), (3, 0, 1), (4, 0, 0)] {
            let layout = Layout {
                interleaving: ColorInterleaving::MULTILINE_SIMULTANEOUS,
                ccd_lines: 2,
                packed_rows: 2,
                registration_gap: 1,
                readings_per_line: 2,
                truncated_bytes_line: (1, 2),
                truncated_bytes_once: (0, 4),
                truncated_lines_frame: (first, last),
                ..Layout::single_line(2, width, vec![9, 1, 2, 3])
            };
            let mut data = Vec::new();
            let sample = |x, p, c| (1000 * x + 100 * p + c) as u16;
            for pair in (0..width + first + last).step_by(2) {
                for r in 0..2 {
                    let (head, tail) = layout.truncated_bytes(r);
                    data.extend(vec![0xff; 2 * head as usize]);
                    for c in 0..4 - r {
                        for p in 0..2 {
                            for x in [pair, pair + 1] {
                                data.extend(sample(x, p, c).to_be_bytes());
                            }
                        }
                    }
                    data.extend(vec![0xff; 2 * tail as usize]);
                }
            }
            assert_eq!(data.len() as u64, layout.total_bytes());
            let mut decoder = pass::decoder(&layout, None).unwrap();
            let mut samples = Samples::default();
            samples.resize_for(&decoder);
            let mut state = TruncationState::new();
            let pair_bytes = 2 * layout.bytes_per_line() as usize;
            for (i, chunk) in data.chunks(7).enumerate() {
                let mut buf = chunk.to_vec();
                strip_truncation(&mut buf, &mut state, &layout);
                decoder.push(&buf, &mut samples).unwrap();
                let received = ((i + 1) * 7).min(data.len());
                let columns = (2 * (received / pair_bytes)).saturating_sub(first as usize);
                assert_eq!(decoder.decoded_columns(), columns.min(width as usize));
                assert_eq!(decoder.complete(), received == data.len());
            }
            let image = crate::protocol::decode::Image::new(&layout, &samples).unwrap();
            assert_eq!(image.cols, width as usize);
            for (c, plane) in image.colors.into_iter().chain([image.ir]).enumerate() {
                for (i, &value) in plane.iter().enumerate() {
                    let i = i as u32;
                    assert_eq!(value, sample(first + i % width, 1 - i / width, c as u32));
                }
            }
        }
    }
}
