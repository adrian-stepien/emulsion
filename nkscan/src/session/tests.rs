use super::*;
use crate::{
    protocol::caps::other::DataTypes,
    transport::{BoxFuture, Sense, Status},
};
use std::sync::atomic::{AtomicUsize, Ordering};

const SCAN: [u8; 6] = [0x1B, 0, 0, 0, 0, 0];

/// A unit that answers each command through a closure, given the CDB and
/// the buffer of a data-in phase
struct Unit<F>(F);

impl<F: FnMut(&[u8], Data<'_>) -> Completion + Send> Transport for Unit<F> {
    fn max_transfer(&self) -> usize {
        65536
    }

    fn execute<'a>(
        &'a mut self,
        cdb: &'a [u8],
        data: Data<'a>,
        _: Duration,
    ) -> BoxFuture<'a, Result<Completion, transport::Error>> {
        let completion = (self.0)(cdb, data);
        Box::pin(std::future::ready(Ok(completion)))
    }
}

/// A unit whose SCAN asks for each job `next` gives, until it gives none,
/// and whose cooperation record names the job last asked for. The count is
/// how many SCANs it took
fn asking(mut next: impl FnMut() -> Option<u8> + Send + 'static) -> (Session, Arc<AtomicUsize>) {
    let scans = Arc::new(AtomicUsize::new(0));
    let counted = scans.clone();
    let mut job = 0;
    let unit = Unit(
        move |cdb: &[u8], data: Data<'_>| match (cdb[0], cdb.get(2)) {
            (0x1B, _) => {
                counted.fetch_add(1, Ordering::Relaxed);
                match next() {
                    Some(q) => {
                        job = q;
                        Completion {
                            status: Status::CheckCondition,
                            sense: Some(Sense {
                                key: 0x09,
                                asc: 0x80,
                                ascq: q,
                                tsc: None,
                                ili: false,
                                information: None,
                                raw: Vec::new(),
                            }),
                            transferred: 0,
                        }
                    }
                    None => Completion {
                        status: Status::Good,
                        sense: None,
                        transferred: 0,
                    },
                }
            }
            // READ of the cooperation record: the 2-11-6 header, then the record
            (0x28, Some(0x87)) => {
                let Data::In(buf) = data else {
                    panic!("READ should supply an incoming buffer");
                };
                let mut reply = vec![0x87, 8];
                reply.extend((CooperativeAction::LENGTH as u32).to_be_bytes());
                let mut record = [0u8; CooperativeAction::LENGTH];
                record[0] = job;
                reply.extend(record);
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Completion {
                    status: Status::Good,
                    sense: None,
                    transferred: n,
                }
            }
            _ => panic!("the unit was not expecting {cdb:02X?}"),
        },
    );

    let mut caps = crate::scan::window::tests::caps();
    caps.features.data_types |= DataTypes::COOP_PARAMS_READ;
    let session = Session {
        divisor: caps.address.x_axis.dpi_range.last,
        caps,
        transport: Box::new(unit),
        frames: None,
        type2_strip_frames: Vec::new(),
        curves: None,
        reserved: false,
        unread: None,
        medium_changes: 0,
        activity_observer: None,
        cleaner: Cleaner::default(),
        negative_fits: NegativeFits::default(),
        ice_calibrations: IceCalibrations::default(),
    };
    (session, scans)
}

fn scan(session: &mut Session) -> Result<(Completion, Vec<CooperativeAction>), Error> {
    block_on(session.run_handshake(&SCAN, Data::None, Duration::from_secs(5)))
}

fn ls5000() -> Session {
    use crate::protocol::caps::set_window::{AnalogControl, ScanKind, ScanMode};

    let (mut session, _) = asking(|| None);
    session.caps.identity.product = "LS-5000 ED".into();
    session.caps.adapter = Some("Mount".into());
    session.caps.address.x_axis.dpi_range.start = 285;
    session.caps.address.y_axis.dpi_range.start = 285;
    session.caps.set_window.kind = ScanKind::IMAGE;
    session.caps.set_window.mode = ScanMode::NORMAL_QUALITY | ScanMode::MULTI_READING;
    session.caps.set_window.aic = AnalogControl::EXPOSURE_VALUE;
    session.caps.set_window.exposure = (1..=crate::scan::meter::MAX_EXPOSURE).into();
    session
}

#[test]
fn checking_for_loaded_film_reads_a_pending_mechanical_diagnostic() {
    let mut commands = [0x00, 0x1d].into_iter();
    let mut session = ls5000();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!(Some(cdb[0]), commands.next());
        assert!(matches!(data, Data::None));
        let (key, asc, ascq) = if cdb[0] == 0x00 {
            (0x02, 0x04, 0x02)
        } else {
            (0x04, 0x53, 0x00)
        };
        Completion {
            status: Status::CheckCondition,
            transferred: 0,
            sense: Some(Sense {
                key,
                asc,
                ascq,
                tsc: Some(0),
                ili: false,
                information: None,
                raw: Vec::new(),
            }),
        }
    }));
    let Err(Error::Device(fault)) = block_on(session.media_loaded()) else {
        panic!("expected the scanner fault");
    };
    assert!(matches!(
        *fault,
        Fault::Reported(Failure::Feed, Some(Sense { asc: 0x53, .. }))
    ));
}

fn reply_with_windows(buf: &mut [u8], windows: &mut Vec<crate::protocol::window::Window>) {
    use crate::protocol::window::{self, SetWindowHeader};

    let mut reply = SetWindowHeader {
        descriptor_length: window::LENGTH as u16,
    }
    .to_bytes()
    .to_vec();
    let length = (reply.len() - 2 + window::LENGTH * windows.len()) as u16;
    reply[..2].copy_from_slice(&length.to_be_bytes());
    for window in windows.iter() {
        reply.extend(window.to_bytes());
    }
    if buf.len() > window::HEADER {
        windows.clear();
    }
    buf.copy_from_slice(&reply[..buf.len()]);
}

#[test]
fn an_unstaged_connection_does_not_reapply_windows_or_move_the_lens() {
    use crate::protocol::window::Window;

    let mut replay = probe::tests::Replay(probe::tests::pages("ls50"));
    let held = Window::try_from(
        include_bytes!("../../tests/fixtures/thumbnail_window/ls50/window_1.bin").as_slice(),
    )
    .unwrap();
    let mut windows = vec![held];
    let unit = Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0x12, data) => return replay.answer(cdb, data),
            (0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (0x15, Data::Out(list)) => list.len(),
            (0 | 0x16 | 0x17, Data::None) => 0,
            _ => panic!("unexpected command while connecting {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    });
    let mut session = block_on(Session::open_unstaged(Box::new(unit))).unwrap();
    assert!(block_on(session.media_loaded()).unwrap());
    block_on(session.close()).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn checking_film_after_a_failed_abort_closes_the_old_pass_first() {
    let mut session = ls5000();
    session.caps.frames = None;
    let mut replies = [
        (0xC0, false), // The reader's drop could not abort.
        (0xC0, false), // The first retry still cannot abort.
        (0xC0, true),  // The next retry aborts before asking about the film.
        (0x00, true),  // Wait for the abort to finish.
        (0x00, true),  // Check that film is loaded.
    ]
    .into_iter();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let (opcode, ok) = replies.next().expect("unexpected command");
        assert_eq!(cdb[0], opcode);
        assert!(matches!(data, Data::None));
        Completion {
            status: if ok {
                Status::Good
            } else {
                Status::CheckCondition
            },
            sense: (!ok).then(|| Sense {
                key: 5,
                asc: 0x24,
                ascq: 0,
                tsc: None,
                ili: false,
                information: None,
                raw: Vec::new(),
            }),
            transferred: 0,
        }
    }));
    let layout = crate::protocol::image::Layout::single_line(8, 8, vec![1, 2, 3]);
    drop(session.image_chunks(&layout).unwrap());
    assert!(session.unread.is_some());
    assert!(block_on(session.media_loaded()).is_err());
    assert!(session.unread.is_some());
    assert!(block_on(session.media_loaded()).unwrap());
    assert!(session.unread.is_none());
}

#[test]
fn ls5000_slide_preview_retries_rgb_and_keeps_the_first_ir_measurement() {
    check_ls5000_slide_preview(285);
}

#[test]
fn ls5000_500_dpi_preview_processes_the_accepted_capture_without_another_scan() {
    check_ls5000_slide_preview(500);
}

fn check_ls5000_slide_preview(dpi: u16) {
    use crate::{
        dust::Quality,
        protocol::{
            data::Rect,
            decode::Samples,
            window::{self, Channel, Window},
        },
        scan::{
            focus::Focus,
            frame::{
                PreviewOptions, preview_ls5000_slide_with, preview_ls5000_uninverted_streaming,
            },
            meter::Metering,
            profile::Film,
            window::Recipe,
        },
    };

    const COLS: usize = 282;
    const ROWS: usize = 407;
    let frame = Rect {
        left: 0,
        top: 0,
        right: COLS as u32 * 14,
        bottom: ROWS as u32 * 14,
    };
    let mut session = ls5000();
    let pitch = u32::from(session.capabilities().address.x_axis.optical_dpi / dpi);
    let sensor_pixels = (frame.right / pitch) as usize;
    let feed_lines = (frame.bottom / pitch) as usize;
    session.caps.features.data_types |= DataTypes::EXPOSURE_READ | DataTypes::LEAK_READ;

    let mut windows: Vec<Window> = Vec::new();
    let mut raster = Vec::new();
    let mut position = 0;
    let mut passes = 0;
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0, Data::None) => 0,
            (0x24, Data::Out(bytes)) => {
                let descriptor = &bytes[window::HEADER..];
                let w = Window::try_from(descriptor).unwrap();
                assert_eq!(w.resolution, (dpi, dpi));
                assert_eq!(w.size, (frame.right, frame.bottom));
                assert_eq!(descriptor[26], 16);
                assert_eq!(&descriptor[40..45], &[0, 0x81, 1, 2, 2]);
                windows.push(w);
                bytes.len()
            }
            (0x1b, Data::Out(ids)) => {
                assert_eq!(ids, [9, 1, 2, 3]);
                let exposures: Vec<_> = windows.iter().map(|w| w.exposure).collect();
                let (expected, levels) = match passes {
                    0 => ([9000, 12000, 12245, 12735], [9000u16, 18000, 12000, 50000]),
                    1 => ([9000, 39321, 40123, 41729], [20000u16, 44000, 30000, 16000]),
                    _ => panic!("unexpected third prescan"),
                };
                assert_eq!(exposures, expected);
                raster.clear();
                for _ in 0..feed_lines {
                    for level in levels {
                        for _ in 0..sensor_pixels {
                            raster.extend_from_slice(&level.to_be_bytes());
                        }
                    }
                }
                passes += 1;
                position = 0;
                ids.len()
            }
            (0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (0x28, Data::In(buf)) if matches!(cdb[2], 0x8c | 0x93) => {
                let words = if cdb[2] == 0x8c {
                    10_000_u32.to_be_bytes().to_vec()
                } else {
                    vec![0xff; 6]
                };
                let mut reply = vec![cdb[2], cdb[5]];
                reply.extend((words.len() as u32).to_be_bytes());
                reply.extend(words);
                buf.copy_from_slice(&reply[..buf.len()]);
                buf.len()
            }
            (0x28, Data::In(buf)) if cdb[2] == 0 => {
                let n = buf.len().min(raster.len() - position);
                buf[..n].copy_from_slice(&raster[position..position + n]);
                position += n;
                n
            }
            _ => panic!("unexpected scanner command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));

    let mut completed_passes = 0;
    let mut progress = |pass, _| {
        completed_passes = completed_passes.max(pass);
        std::ops::ControlFlow::Continue(())
    };
    let preview = if dpi == 285 {
        block_on(preview_ls5000_slide_with(
            &mut session,
            frame,
            Film::Positive,
            &mut progress,
        ))
        .unwrap()
    } else {
        let recipe = Recipe::new(session.capabilities(), Some(dpi), 1, true, true);
        let mut samples = Samples::default();
        let mut before_ice = None;
        let mut live = [0; 2];
        let mut partial_pass = [false; 2];
        let (scanned, preview) = block_on(preview_ls5000_uninverted_streaming(
            &mut session,
            &recipe,
            frame,
            PreviewOptions {
                metering: Metering::new(Film::Positive),
                focus: Focus::Hold,
                ice: Some(Quality::Fine),
                ..PreviewOptions::default()
            },
            &mut samples,
            |original, _| {
                assert!(before_ice.is_none());
                assert_eq!((original.cols, original.rows), (feed_lines, sensor_pixels));
                before_ice = Some([
                    original.colors[0][0],
                    original.colors[1][0],
                    original.colors[2][0],
                    original.ir[0],
                ]);
            },
            |pass, status, partial| {
                let image = partial.image().unwrap();
                assert_eq!((image.stride, image.rows), (feed_lines, sensor_pixels));
                assert!(image.cols >= live[pass - 1]);
                if image.cols > 0 {
                    assert_eq!(image.ir[image.cols - 1], [50_000, 16_000][pass - 1]);
                    partial_pass[pass - 1] |= image.cols < image.stride;
                }
                live[pass - 1] = image.cols;
                progress(pass, status)
            },
        ))
        .unwrap();
        assert_eq!(live, [feed_lines; 2]);
        assert_eq!(partial_pass, [true; 2]);
        assert_eq!(scanned.exposures.get(Channel::Red), Some(39321));
        assert_eq!(scanned.exposures.get(Channel::Infrared), Some(9000));
        assert!(scanned.cleaned.is_some());
        let image = scanned.pass.image(&samples).unwrap();
        assert_eq!((image.cols, image.rows), (feed_lines, sensor_pixels));
        for (row, values) in image.ir.chunks_exact(image.stride).enumerate() {
            for (col, &value) in values[..image.cols].iter().enumerate() {
                assert_eq!(value, 16_000, "IR at ({col}, {row})");
            }
        }
        assert_eq!(before_ice, Some([20_000, 44_000, 30_000, 16_000]));
        // Fine ICE rounds the blue sample up by one in this preview.
        assert_eq!(
            [image.colors[0][0], image.colors[1][0], image.colors[2][0]],
            [20_000, 44_000, 30_001],
        );
        preview
    };
    assert_eq!(completed_passes, 2);
    assert_eq!(preview.rgbi().0, (ROWS, COLS));
    assert_eq!(
        preview.rgbi().1.next(),
        Some([20_000, 44_000, 30_000, 16_000])
    );
    assert_eq!(preview.exposures.get(Channel::Infrared), Some(10026));
    assert!(preview.ice_calibration().is_some());
}

#[test]
fn ls5000_locked_negative_calibrates_full_frame_before_scanning_crop() {
    ls5000_negative_frame(true, false, None);
}

#[test]
fn ls5000_fresh_negative_meters_full_frame_before_scanning_crop() {
    ls5000_negative_frame(false, false, None);
}

#[test]
fn ls5000_negative_conversion_applies_fitted_tables_to_the_final_rgb() {
    let raw = ls5000_negative_frame(false, false, None);
    let converted = ls5000_negative_frame(false, true, None);
    assert_ne!(raw, converted);
    // Native table output at 0xA810. ICE can move the input by a few codes.
    for (actual, native) in converted.into_iter().zip([3492, 3542, 3468]) {
        assert!(actual.abs_diff(native) <= 2, "{converted:?}");
    }
}

#[test]
fn ls5000_locked_negative_conversion_uses_the_builtin_table_without_a_fit() {
    let raw = ls5000_negative_frame(true, false, None);
    let converted = ls5000_negative_frame(true, true, None);
    // The simulated frame is below the white clip point after inversion.
    let expected = raw.map(|code| (65535 * 787 / (u32::from(code) - 3027)) as u16);
    assert_eq!(converted, expected);
}

#[test]
fn ls5000_reuses_a_full_frame_ice_calibration_for_matching_scans() {
    use crate::{
        dust::Quality,
        protocol::{
            data::{Boundary, Rect},
            decode::Samples,
            window::{self, Channel, Window},
        },
        scan::{
            analog_gain::AnalogGain,
            autoexpose::Exposures,
            focus::Focus,
            frame::{Options, Phase, Processing, scan_frame_with_processing},
            ls5000::preview_dpi,
            meter::Metering,
            profile::Film,
            window::Recipe,
        },
    };
    use std::ops::ControlFlow;

    let full = Rect {
        left: 0,
        top: 0,
        right: 282 * 14,
        bottom: 407 * 14,
    };
    let crop = Rect {
        left: 56,
        top: 84,
        right: 172,
        bottom: 160,
    };
    let narrow = Rect { right: 124, ..crop };
    let other = Rect {
        top: full.bottom,
        bottom: full.bottom * 2,
        ..full
    };
    let next = Rect {
        top: crop.top + other.top,
        bottom: crop.bottom + other.top,
        ..crop
    };

    let mut session = ls5000();
    session.caps.features.data_types |= DataTypes::EXPOSURE_READ;
    session.frames = Some(FrameTable::Boundary(Boundary {
        frames: vec![full, other],
    }));
    let mut windows: Vec<Window> = Vec::new();
    let captures = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&captures);
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0, Data::None) => 0,
            (0x24, Data::Out(bytes)) => {
                if windows.len() == 4 {
                    windows.clear();
                }
                let window = Window::try_from(&bytes[window::HEADER..]).unwrap();
                if window.resolution.0 == 500 {
                    assert!(!window.flags.contains(window::Flags::POSITIVE));
                }
                windows.push(window);
                bytes.len()
            }
            (0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (0x1b, Data::Out(ids)) => {
                assert_eq!(ids, [9, 1, 2, 3]);
                recorded.lock().unwrap().push(windows[0].resolution.0);
                ids.len()
            }
            (0x28, Data::In(buf)) if cdb[2] == 0 => {
                for word in buf.as_chunks_mut::<2>().0 {
                    word.copy_from_slice(&0xA810u16.to_be_bytes());
                }
                buf.len()
            }
            (0x28, Data::In(buf)) if cdb[2] == 0x8c => {
                let mut reply = vec![cdb[2], cdb[5], 0, 0, 0, 4];
                reply.extend(10000u32.to_be_bytes());
                buf.copy_from_slice(&reply[..buf.len()]);
                buf.len()
            }
            _ => panic!("unexpected scanner command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));

    let mut terms = Exposures::default();
    for channel in [
        Channel::Red,
        Channel::Green,
        Channel::Blue,
        Channel::Infrared,
    ] {
        terms.set(channel, 24000);
    }
    let mut brighter_ir = terms.clone();
    brighter_ir.set(Channel::Infrared, 25000);
    let neutral = AnalogGain::default();
    let green_gain = AnalogGain::new(0.0, [0.0, 0.2, 0.0]).unwrap();
    let reduced = Recipe::new(&session.caps, Some(285), 1, true, true);
    let selected = preview_dpi(&session.caps, full, full, Some(500));
    assert_eq!(selected, 500);
    assert_eq!(preview_dpi(&session.caps, full, full, Some(1000)), 285);
    assert_eq!(preview_dpi(&session.caps, full, crop, Some(500)), 285);
    let detailed = Recipe::new(&session.caps, Some(selected), 1, true, true);
    let one = Recipe::new(&session.caps, Some(1000), 1, false, true);
    let two = Recipe::new(&session.caps, Some(1000), 2, false, true);
    let mut run = |frame, recipe: &Recipe, exposures, gain, quality, expected: &[u16]| {
        // Keep the grain sequence equal when comparing fresh and cached output.
        session.cleaner = Cleaner::default();
        let mut samples = Samples::default();
        let mut phases = Vec::new();
        let scan = block_on(scan_frame_with_processing(
            &mut session,
            recipe,
            frame,
            Options {
                exposures,
                metering: Metering::new(Film::Negative),
                clean: true,
                focus: Focus::Hold,
            },
            &mut samples,
            Processing {
                analog_gain: gain,
                ice_quality: quality,
                ..Processing::default()
            },
            |phase, _| {
                if phases.last() != Some(&phase) {
                    phases.push(phase);
                }
                ControlFlow::Continue(())
            },
        ))
        .unwrap();
        assert_eq!(std::mem::take(&mut *captures.lock().unwrap()), expected);
        assert_eq!(phases.last(), Some(&Phase::Scan));
        assert!(scan.pass.complete && scan.cleaned.is_some());
        samples.colors
    };

    let paired = &[285, 1000];
    let main = &[1000];
    run(
        full,
        &reduced,
        Some(&terms),
        neutral,
        Quality::Normal,
        &[285],
    );
    run(
        full,
        &detailed,
        Some(&terms),
        neutral,
        Quality::Fine,
        &[500],
    );
    let fresh = run(crop, &one, Some(&terms), neutral, Quality::Normal, paired);
    let cached = run(crop, &one, Some(&terms), neutral, Quality::Normal, main);
    assert_eq!(fresh, cached);
    run(narrow, &one, Some(&terms), neutral, Quality::Fine, main);
    run(crop, &one, Some(&terms), green_gain, Quality::Fine, paired);
    run(
        crop,
        &one,
        Some(&brighter_ir),
        green_gain,
        Quality::Fine,
        paired,
    );
    run(
        crop,
        &two,
        Some(&brighter_ir),
        green_gain,
        Quality::Fine,
        paired,
    );
    run(
        crop,
        &two,
        Some(&brighter_ir),
        green_gain,
        Quality::Fine,
        main,
    );
    run(
        next,
        &two,
        Some(&brighter_ir),
        green_gain,
        Quality::Fine,
        paired,
    );
    run(crop, &two, None, green_gain, Quality::Fine, paired);
    run(
        crop,
        &two,
        Some(&brighter_ir),
        green_gain,
        Quality::Fine,
        paired,
    );
}

#[test]
fn ls5000_colour_negative_preview_applies_the_fitted_curves_to_one_capture() {
    for dpi in [285, 500] {
        ls5000_negative_frame(false, true, Some(dpi));
    }
}

fn ls5000_negative_frame(
    locked: bool,
    render_negative: bool,
    preview_dpi: Option<u16>,
) -> [u16; 3] {
    use crate::{
        dust::Quality,
        protocol::{
            data::{Boundary, Rect},
            decode::Samples,
            window::{self, Channel, Window},
        },
        scan::{
            autoexpose::Exposures,
            focus::Focus,
            frame::{
                Options, Phase, PreviewOptions, Processing, preview_ls5000_with,
                scan_frame_with_processing,
            },
            meter::Metering,
            profile::Film,
            window::Recipe,
        },
    };
    use std::ops::ControlFlow;

    let full = Rect {
        top: 0,
        left: 0,
        right: 282 * 14,
        bottom: 407 * 14,
    };
    let crop = Rect {
        top: 56,
        left: 84,
        right: 172,
        bottom: 160,
    };
    let mut session = ls5000();
    session.frames = Some(FrameTable::Boundary(Boundary { frames: vec![full] }));
    if !locked {
        session.caps.features.data_types |= DataTypes::EXPOSURE_READ;
    }
    let recipe = Recipe::new(
        &session.caps,
        preview_dpi.or(Some(1000)),
        if preview_dpi.is_some() { 1 } else { 2 },
        true,
        true,
    );
    let mut exposures = Exposures::default();
    for (channel, value) in [
        (Channel::Infrared, 11111),
        (Channel::Red, 22222),
        (Channel::Green, 33333),
        (Channel::Blue, 44444),
    ] {
        exposures.set(channel, value);
    }

    let mut windows = Vec::new();
    let passes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&passes);
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0, Data::None) => 0,
            (0x24, Data::Out(bytes)) => {
                let descriptor = &bytes[window::HEADER..];
                let window = Window::try_from(descriptor).unwrap();
                if windows.len() == 4 {
                    windows.clear();
                }
                let (dpi, frame, samples) = match counted.load(Ordering::Relaxed) {
                    0 => (preview_dpi.unwrap_or(285), full, if locked { 2 } else { 1 }),
                    1 if preview_dpi.is_none() => (1000, crop, 2),
                    _ => panic!("unexpected extra pass"),
                };
                assert_eq!(window.resolution, (dpi, dpi));
                assert_eq!(window.origin, (frame.left, frame.top));
                assert_eq!(
                    window.size,
                    (frame.right - frame.left, frame.bottom - frame.top)
                );
                assert_eq!(window.bpp, 16);
                let controls = if samples == 2 {
                    [0x10, 0x80, 1, 0x12, 2]
                } else {
                    [0, 0x80, 1, 2, 2]
                };
                assert_eq!(&descriptor[40..45], &controls);
                windows.push(window);
                bytes.len()
            }
            (0x1b, Data::Out(ids)) => {
                assert_eq!(ids, [9, 1, 2, 3]);
                let terms: Vec<_> = windows.iter().map(|w| w.exposure).collect();
                if locked {
                    assert_eq!(terms, [11111, 22222, 33333, 44444]);
                } else if counted.load(Ordering::Relaxed) == 0 {
                    assert_eq!(terms, [9000, 16595, 39810, 53703]);
                } else {
                    assert_eq!(terms[0], 11652);
                }
                counted.fetch_add(1, Ordering::Relaxed);
                ids.len()
            }
            (0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (0x28, Data::In(buf)) if cdb[2] == 0 => {
                for word in buf.as_chunks_mut::<2>().0 {
                    word.copy_from_slice(&0xA810_u16.to_be_bytes());
                }
                buf.len()
            }
            (0x28, Data::In(buf)) if cdb[2] == 0x8c && !locked => {
                let mut reply = vec![cdb[2], cdb[5], 0, 0, 0, 4];
                reply.extend(10_000_u32.to_be_bytes());
                buf.copy_from_slice(&reply[..buf.len()]);
                buf.len()
            }
            _ => panic!("unexpected scanner command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));

    let mut samples = Samples::default();
    if let Some(dpi) = preview_dpi {
        let (scanned, preview) = block_on(preview_ls5000_with(
            &mut session,
            &recipe,
            full,
            PreviewOptions {
                metering: Metering::new(Film::Negative),
                focus: Focus::Hold,
                ..PreviewOptions::default()
            },
            &mut samples,
            |pass, _| {
                assert_eq!(pass, 1);
                ControlFlow::Continue(())
            },
        ))
        .unwrap();
        assert_eq!(passes.load(Ordering::Relaxed), 1);
        assert_eq!(scanned.pass.layout.dpi, u32::from(dpi));
        assert_eq!(scanned.exposures.get(Channel::Infrared), Some(9000));
        assert_eq!(preview.exposures.get(Channel::Infrared), Some(11652));
        assert_eq!(preview.rgbi().0, (407, 282));
        let image = scanned.pass.image(&samples).unwrap();
        assert_eq!(image.ir[0], 0xA810);
        let output = std::array::from_fn(|c| image.colors[c][0]);
        assert_eq!(
            output,
            preview.negative_inversion().unwrap().convert([0xA810; 3])
        );
        assert_ne!(output, [0xA810; 3]);
        return output;
    }
    let mut phases = Vec::new();
    let scanned = block_on(scan_frame_with_processing(
        &mut session,
        &recipe,
        crop,
        Options {
            exposures: locked.then_some(&exposures),
            metering: Metering::new(Film::Negative),
            clean: true,
            focus: Focus::Hold,
        },
        &mut samples,
        Processing {
            ice_quality: Quality::Fine,
            render_negative,
            ..Processing::default()
        },
        |phase, _| {
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
            ControlFlow::Continue(())
        },
    ))
    .unwrap();

    assert_eq!(passes.load(Ordering::Relaxed), 2);
    assert_eq!(phases, [Phase::Meter(1), Phase::Scan]);
    if locked {
        assert_eq!(scanned.exposures, exposures);
    } else {
        assert_eq!(scanned.exposures.get(Channel::Infrared), Some(11652));
        let next = Rect {
            top: full.bottom,
            bottom: full.bottom * 2,
            ..full
        };
        let frame_fit = session.negative_fits.get(full, &scanned.exposures).unwrap();
        let source_fit = session.negative_fits.get(next, &scanned.exposures).unwrap();
        assert_eq!(
            frame_fit.convert([0xA810; 3]),
            source_fit.convert([0xA810; 3])
        );
        assert!(session.negative_fits.get(next, &exposures).is_none());
    }
    assert_eq!(
        (scanned.pass.layout.pixels, scanned.pass.layout.lines),
        (22, 26)
    );
    assert!(scanned.pass.complete);
    assert!(scanned.cleaned.is_some());
    assert_eq!(samples.ir.as_deref(), Some(&vec![0xA810; 22 * 26][..]));
    std::array::from_fn(|c| samples.colors[c][0])
}

#[test]
fn ls5000_focus_check_moves_to_the_point_and_reads_only_the_optical_patch() {
    use crate::{
        protocol::{
            caps::other::ExecuteOps,
            data::{Boundary, Rect},
            decode::Samples,
            window::{self, Channel, Window},
        },
        scan::{
            autoexpose::Exposures,
            focus::{Focus, Focused},
            frame,
            window::Recipe,
        },
    };

    let full = Rect {
        left: 500,
        top: 1000,
        right: 4500,
        bottom: 6959,
    };
    let patch = Rect {
        left: 800,
        top: 1200,
        right: 1184,
        bottom: 1584,
    };
    let mut session = ls5000();
    session.frames = Some(FrameTable::Boundary(Boundary { frames: vec![full] }));
    session.caps.features.execute = ExecuteOps::of(&[Op::AutoFocus, Op::FocusMove]);
    let recipe = Recipe::new(&session.caps, None, 1, true, false);
    let mut exposures = Exposures::default();
    for channel in [Channel::Red, Channel::Green, Channel::Blue] {
        exposures.set(channel, 15000);
    }
    let mut phase = 0;
    let mut windows = Vec::new();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (phase, cdb[0], data) {
            (0, 0xe0, Data::Out(bytes)) => {
                assert_eq!(cdb, [0xe0, 0, 0xa0, 0, 0, 0, 0, 0, 9, 0]);
                assert_eq!(
                    Operation::from_bytes(bytes).unwrap(),
                    Operation {
                        first: 896,
                        second: 1488,
                        ..Operation::default()
                    }
                );
                phase = 1;
                bytes.len()
            }
            (1, 0xc1, Data::None) => {
                phase = 2;
                0
            }
            (2, 0, Data::None) => {
                phase = 3;
                0
            }
            (3, 0xe1, Data::In(buf)) => {
                assert_eq!(cdb, [0xe1, 0, 0xc1, 0, 0, 0, 0, 0, 9, 0]);
                buf.copy_from_slice(
                    &Operation {
                        first: 412,
                        ..Operation::default()
                    }
                    .to_bytes(),
                );
                phase = 4;
                buf.len()
            }
            (4, 0x24, Data::Out(bytes)) => {
                let window = Window::try_from(&bytes[window::HEADER..]).unwrap();
                assert_eq!(window.resolution, (4000, 4000));
                assert_eq!(window.origin, (patch.left, patch.top));
                assert_eq!(window.size, (384, 384));
                assert_eq!(window.exposure, 15000);
                windows.push(window);
                bytes.len()
            }
            (4, 0x1b, Data::Out(ids)) => {
                assert_eq!(ids, [1, 2, 3]);
                assert_eq!(windows.len(), 3);
                phase = 5;
                ids.len()
            }
            (5, 0x25, Data::In(buf)) => {
                reply_with_windows(buf, &mut windows);
                buf.len()
            }
            (5, 0, Data::None) => 0,
            (5, 0x28, Data::In(buf)) if cdb[2] == 0 => {
                buf.fill(0x49);
                buf.len()
            }
            _ => panic!("unexpected scanner command {cdb:02x?} in phase {phase}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));

    let mut samples = Samples::default();
    let scanned = block_on(frame::scan_frame(
        &mut session,
        &recipe,
        patch,
        frame::Options {
            exposures: Some(&exposures),
            focus: Focus::Auto {
                at: (0.25, 0.75),
                color: None,
            },
            ..Default::default()
        },
        &mut samples,
    ))
    .unwrap();
    assert_eq!(scanned.focused, Focused::Yes);
    assert_eq!(scanned.focus_position, Some(412));
    assert_eq!((scanned.pass.rows, scanned.pass.cols), (384, 384));
    assert!(scanned.pass.complete);
    assert!(scanned.cleaned.is_none());
    assert!(samples.ir.is_none());
    assert!(
        samples
            .colors
            .iter()
            .all(|plane| plane.len() == 384 * 384 && plane[0] == 0x4949)
    );
}

#[test]
fn sa21_strip_offset_writes_the_frame_table_without_accumulating() {
    use crate::protocol::data::{Boundary, Rect};

    let first = Rect {
        left: 0,
        top: 0,
        right: 3948,
        bottom: 5600,
    };
    let second = Rect {
        top: 6100,
        bottom: 11700,
        ..first
    };
    let measured = Boundary {
        frames: vec![first, second],
    };
    let first_shifted = Rect {
        top: 80,
        bottom: 5680,
        ..first
    };
    let second_shifted = Rect {
        top: 6052,
        bottom: 11652,
        ..second
    };
    let mut session = ls5000();
    session.caps.adapter = Some("6Strip".into());
    session.caps.address.y_axis.address_range = (0..=11800).into();
    session.caps.features.data_types |= DataTypes::BOUNDARY_WRITE;
    let mut expected = [
        [first_shifted, second],
        [first_shifted, second_shifted],
        [first_shifted, second],
    ]
    .into_iter();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let Data::Out(bytes) = data else {
            panic!("expected a frame table");
        };
        assert_eq!(cdb, [0x2a, 0, 0x88, 0, 0, 3, 0, 0, 36, 0]);
        assert_eq!(&bytes[..4], &[0, 36, 2, 0]);
        assert_eq!(
            Boundary::from_bytes(bytes).unwrap().frames,
            expected.next().unwrap()
        );
        counted.fetch_add(1, Ordering::Relaxed);
        Completion {
            status: Status::Good,
            sense: None,
            transferred: bytes.len(),
        }
    }));
    assert!(block_on(session.set_strip_frame_offset(&measured, 0, -1)).is_err());
    assert!(block_on(session.set_strip_frame_offset(&measured, 1, 101)).is_err());
    assert_eq!(
        block_on(session.set_strip_frame_offset(&measured, 0, 80)).unwrap(),
        first_shifted
    );
    for _ in 0..2 {
        assert_eq!(
            block_on(session.set_strip_frame_offset(&measured, 1, -48)).unwrap(),
            second_shifted
        );
    }
    assert_eq!(
        session.frames().unwrap().holding(second_shifted),
        Some(second_shifted)
    );
    assert_eq!(
        block_on(session.set_strip_frame_offset(&measured, 1, 0)).unwrap(),
        second
    );
    assert_eq!(session.frames().unwrap().frames, [first_shifted, second]);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn sa21_pairs_stay_inside_the_selected_frame() {
    use crate::protocol::data::{BoundaryType2, FramePosition, Rect};
    use crate::scan::window::Recipe;

    let mut session = ls5000();
    session.caps.adapter = Some("6Strip".into());
    session.caps.address.lines = 2;
    session.caps.address.line_gap = 1;
    session.caps.address.y_axis.boundary = 5959;
    session.caps.address.y_axis.address_range = (0..=36470).into();
    session.frames = Some(FrameTable::BoundaryType2(BoundaryType2 {
        frames: vec![FramePosition {
            top: 12000,
            ..Default::default()
        }],
    }));
    let request = |y, length, single| {
        let rect = Rect {
            left: 0,
            right: 1024,
            top: y,
            bottom: y + length,
        };
        Recipe::new(&session.caps, Some(4000), 1, single, true)
            .windows(&session.caps, rect)
            .unwrap()
    };
    let windows = request(14049, 1024, false);
    let paired = session.enclosing_pairs(&windows).unwrap();
    assert_eq!(paired.len(), 4);
    for (mut actual, expected) in paired.into_iter().zip(windows) {
        assert_eq!(actual.origin.1, 14048);
        assert_eq!(actual.size.1, 1026);
        actual.origin.1 += 1;
        actual.size.1 -= 2;
        assert_eq!(actual, expected);
    }
    for windows in [
        request(14048, 1024, false),
        request(14049, 1024, true),
        request(12001, 5958, false),
        request(11999, 1024, false),
    ] {
        assert!(session.enclosing_pairs(&windows).is_none());
    }
}

fn measured_strip() -> (Session, crate::scan::framing::Discovery) {
    use crate::{
        protocol::{
            caps::set_window::ColorInterleaving,
            data::{BoundaryType2, PerfInformation},
            image::Layout,
        },
        scan::{framing::Discovery, pass::Pass},
    };

    let measured = BoundaryType2::from_bytes(include_bytes!(
        "../../tests/fixtures/framing/coolscan_v_thumbnail_preview_scan/boundary2.bin"
    ))
    .unwrap();
    let perfs = PerfInformation::from_bytes(include_bytes!(
        "../../tests/fixtures/framing/coolscan_v_thumbnail_preview_scan/perforation.bin"
    ))
    .unwrap();
    let mut layout = Layout::single_line(1, perfs.perfs.len() as u32, Vec::new());
    layout.line_pitch = 41;
    let discovery = Discovery {
        table: FrameTable::BoundaryType2(measured.clone()),
        frames: measured
            .frames
            .iter()
            .map(|p| p.rect(0, 3946, 5958))
            .collect(),
        thumbnail: Some(Pass {
            layout,
            cooperation: Vec::new(),
            complete: true,
            blocks: 0,
            rows: 1,
            cols: perfs.perfs.len(),
        }),
        line_pitch: None,
        column_addresses: None,
        row_addresses: None,
        perforations: Some(perfs),
        isolated_frame: None,
        contrast: None,
        base_density: None,
    };
    let mut session = ls5000();
    session.caps.adapter = Some("6Strip".into());
    session.caps.address.x_axis.optical_dpi = 4000;
    session.caps.address.y_axis.optical_dpi = 4000;
    session.caps.address.y_axis.address_range = (0..=36470).into();
    session.caps.address.x_axis.address_range = (0..=3946).into();
    session.caps.address.x_axis.boundary = 3946;
    session.caps.address.y_axis.boundary = 5959;
    session.caps.address.line_gap = 1;
    session.caps.address.lines = 2;
    session.caps.features.data_types = DataTypes::PERFORATION_READ | DataTypes::BOUNDARY2_WRITE;
    session.caps.features.execute = crate::protocol::caps::other::ExecuteOps::of(&[Op::AutoFocus]);
    session.frames = Some(discovery.table.clone());
    session.caps.set_window.interleaving |= ColorInterleaving::LINE_WITHOUT_DISTANCE;
    (session, discovery)
}

#[test]
fn fine_strip_moves_cross_measured_positions_one_pixel_at_a_time() {
    use crate::{protocol::data::BoundaryType2, scan::window::Recipe};
    let (mut session, discovery) = measured_strip();
    let original = discovery.frames[1];
    let positions: Vec<_> = discovery.strip_windows(&session.caps, 1).unwrap().collect();
    assert!(
        positions
            .windows(2)
            .all(|pair| pair[0].offset < pair[1].offset)
    );
    let writes = Arc::new(AtomicUsize::new(0));
    let sent = writes.clone();
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!((cdb[0], cdb[2]), (0x2a, 0x8f));
        let Data::Out(bytes) = data else {
            panic!("expected a boundary table")
        };
        let table = BoundaryType2::from_bytes(bytes).unwrap();
        let delta = [-41, 0, 41, 0][sent.fetch_add(1, Ordering::Relaxed)];
        assert_eq!(
            table.frames[1].top,
            original.top.checked_add_signed(delta).unwrap()
        );
        Completion {
            status: Status::Good,
            sense: None,
            transferred: bytes.len(),
        }
    }));
    let recipe = Recipe::new(&session.caps, Some(4000), 1, true, true);
    for offset in (-41..=0).rev().chain(-40..=41).chain((0..41).rev()) {
        let i = positions
            .binary_search_by_key(&offset, |p| p.offset)
            .unwrap();
        let window = positions[i];
        let frame = block_on(session.adjust_strip_frame_centred(&discovery, 1, offset)).unwrap();
        let anchor = session.frames_type2().unwrap().frames[1].top;
        assert_eq!(frame, window.rect(original).unwrap());
        assert_eq!(
            anchor,
            original.top.checked_add_signed(window.anchor).unwrap()
        );
        assert!(frame.top >= anchor && frame.bottom <= anchor + 5959);
        assert_eq!(
            frame.top + frame.bottom,
            (original.top + original.bottom)
                .checked_add_signed(2 * offset)
                .unwrap()
        );
        let width = if offset % 41 == 0 { 5958 } else { 5918 };
        assert!(!block_on(crate::scan::framing::register(&mut session, frame)).unwrap());
        let planes = recipe.windows(&session.caps, frame).unwrap();
        assert_eq!(planes.len(), 4);
        for plane in planes {
            assert_eq!(plane.origin, (0, frame.top));
            assert_eq!(plane.size, (3946, width));
        }
    }
    assert_eq!(writes.load(Ordering::Relaxed), 4);
    assert_eq!(session.frames.as_ref(), Some(&discovery.table));
    assert!(session.type2_strip_frame(1).is_none());
}

#[test]
fn fine_moves_at_the_strip_edges_stay_within_the_last_measured_frame() {
    use crate::protocol::caps::set_window::ColorInterleaving;

    let (mut session, mut discovery) = measured_strip();
    let frame = discovery.frames[1];
    discovery.column_addresses = Some(vec![frame.top, frame.bottom]);
    let windows = discovery.strip_windows(&session.caps, 1).unwrap();
    assert_eq!(
        windows.map(|w| w.offset).collect::<Vec<_>>(),
        (-20..=20).collect::<Vec<_>>()
    );
    for offset in [-21, -20, 20, 21, 0] {
        let result = block_on(session.adjust_strip_frame_centred(&discovery, 1, offset));
        if offset.abs() > 20 {
            assert!(result.is_err());
        } else {
            let actual = result.unwrap();
            assert!(actual.top >= frame.top && actual.bottom <= frame.bottom);
        }
    }
    session
        .caps
        .set_window
        .interleaving
        .remove(ColorInterleaving::LINE_WITHOUT_DISTANCE);
    assert_eq!(
        discovery.strip_windows(&session.caps, 1).unwrap().count(),
        1
    );
    assert!(block_on(session.adjust_strip_frame_centred(&discovery, 1, 1)).is_err());
}

#[test]
fn perforation_strip_nudge_keeps_optical_window_coordinates_at_4000_dpi() {
    use crate::{
        protocol::{
            caps::{film::FilmFormat, set_window::ColorInterleaving},
            data::{BoundaryType2, FramePosition, Operation, Rect},
            window::{HEADER, Window},
        },
        scan::{focus::Focus, meter::Metering, profile::Film, window::Recipe},
    };
    let (mut session, discovery) = measured_strip();
    let measured = session.frames_type2().unwrap().clone();

    let original = discovery.frames[1];
    let positions = discovery.strip_offsets(session.capabilities(), 1).unwrap();
    let center = positions.binary_search(&0).unwrap();
    assert_eq!(positions[center - 1..=center + 1], [-41, 0, 41]);
    let earlier = FramePosition {
        top: original.top - 41,
        perf_number: 8,
        perf_decimal: 1,
        pulse_number: 10,
    };
    let mut changed = measured.clone();
    changed.frames[1] = earlier;
    let later = FramePosition {
        top: original.top + 41,
        pulse_number: 22,
        ..earlier
    };
    let mut forward_table = measured.clone();
    forward_table.frames[1] = later;
    let mut writes = [changed, measured.clone(), forward_table, measured.clone()].into_iter();
    let top = original.top;
    let bottom = original.bottom;
    assert_eq!(discovery.strip_optical_steps(session.capabilities(), 1), 1);
    let tables = Arc::new(AtomicUsize::new(0));
    let sent = Arc::clone(&tables);
    let payloads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sent_windows = Arc::clone(&payloads);
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        let transferred = match (cdb[0], data) {
            (0x2a, Data::Out(bytes)) => {
                assert_eq!(cdb, [0x2a, 0, 0x8f, 0, 0, 3, 0, 0, 52, 0]);
                assert_eq!(
                    BoundaryType2::from_bytes(bytes).unwrap(),
                    writes.next().unwrap()
                );
                sent.fetch_add(1, Ordering::Relaxed);
                bytes.len()
            }
            (0x24, Data::Out(bytes)) => {
                let window = Window::try_from(&bytes[HEADER..]).unwrap();
                assert_eq!(
                    window.color_interleaving,
                    ColorInterleaving::LINE_WITHOUT_DISTANCE
                );
                assert_eq!(window.size, (3946, bottom - top));
                assert_eq!(window.resolution, (4000, 4000));
                sent_windows.lock().unwrap().push(bytes.to_vec());
                bytes.len()
            }
            (0xe0, Data::Out(bytes)) => {
                assert_eq!(cdb[2], 0xa0);
                let focus = Operation::from_bytes(bytes).unwrap();
                assert_eq!((focus.first, focus.second), (150, top + 109));
                bytes.len()
            }
            (0 | 0xc1, Data::None) => 0,
            _ => panic!("unexpected command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));
    let set_capture_windows = |session: &mut Session, frame: Rect| {
        assert!(!block_on(crate::scan::framing::register(session, frame)).unwrap());
        let windows = Recipe::new(&session.caps, None, 1, true, true)
            .windows(&session.caps, frame)
            .unwrap();
        assert_eq!(windows.len(), 4);
        for window in &windows {
            block_on(session.set_window(window)).unwrap();
        }
    };
    set_capture_windows(&mut session, original);
    assert!(block_on(session.adjust_strip_frame(&discovery, 0, -1)).is_err());
    assert!(block_on(session.adjust_strip_frame(&discovery, 5, 63)).is_err());
    let forward = block_on(session.adjust_strip_frame(&discovery, 1, 1)).unwrap();
    assert_eq!((forward.top, forward.bottom), (top, bottom));
    assert_eq!(session.frames_type2(), Some(&measured));
    assert!(!block_on(crate::scan::framing::register(&mut session, forward)).unwrap());
    assert_eq!(tables.load(Ordering::Relaxed), 0);

    assert!(block_on(session.adjust_strip_frame_at_pixel(&discovery, 1, -1)).is_err());
    assert!(block_on(session.adjust_strip_frame_at_pixel(&discovery, 1, 2)).is_err());
    let pixel = block_on(session.adjust_strip_frame_at_pixel(&discovery, 1, 1)).unwrap();
    assert_eq!((pixel.top, pixel.bottom), (top + 1, bottom + 1));
    assert_eq!(session.frames_type2(), Some(&measured));
    assert_eq!(session.type2_strip_frame(1), Some(pixel));
    set_capture_windows(&mut session, pixel);
    assert_eq!(
        block_on(session.adjust_strip_frame_at_pixel(&discovery, 1, 0)).unwrap(),
        original
    );
    assert!(session.type2_strip_frame(1).is_none());
    assert_eq!(tables.load(Ordering::Relaxed), 0);

    assert_eq!(
        block_on(session.adjust_strip_frame(&discovery, 1, -1)).unwrap(),
        original
    );
    assert_eq!(tables.load(Ordering::Relaxed), 0);
    let shifted = block_on(session.adjust_strip_frame(&discovery, 1, -41)).unwrap();
    assert_eq!((shifted.top, shifted.bottom), (top - 41, bottom - 41));
    assert_eq!(session.frames_type2().unwrap().frames[1], earlier);
    let patch = Rect {
        left: 100,
        right: 200,
        top: shifted.top + 100,
        bottom: shifted.top + 200,
    };
    assert!(!block_on(crate::scan::framing::register(&mut session, patch)).unwrap());
    let mut metering = Metering::new(Film::Negative);
    metering.format = Some(FilmFormat::F135);
    assert_eq!(
        crate::scan::ls5000::containing_frame(&session, patch, &metering),
        Some(shifted)
    );
    block_on(session.focus_frame(
        patch,
        Focus::Auto {
            at: (0.5, 0.5),
            color: None,
        },
    ))
    .unwrap();

    set_capture_windows(&mut session, shifted);

    assert_eq!(
        block_on(session.adjust_strip_frame(&discovery, 1, 0)).unwrap(),
        original
    );
    assert_eq!(session.frames_type2(), Some(&measured));
    assert!(session.type2_strip_frame(1).is_none());
    set_capture_windows(&mut session, original);
    let shifted = block_on(session.adjust_strip_frame(&discovery, 1, 41)).unwrap();
    assert_eq!((shifted.top, shifted.bottom), (top + 41, bottom + 41));
    assert_eq!(session.frames_type2().unwrap().frames[1], later);
    set_capture_windows(&mut session, shifted);
    assert_eq!(
        block_on(session.adjust_strip_frame(&discovery, 1, 0)).unwrap(),
        original
    );
    assert_eq!(tables.load(Ordering::Relaxed), 4);
    assert_eq!(session.frames_type2(), Some(&measured));
    set_capture_windows(&mut session, original);

    let payloads = payloads.lock().unwrap();
    assert_eq!(payloads.len(), 6 * 4);
    for (payloads, expected_top) in
        payloads
            .as_chunks::<4>()
            .0
            .iter()
            .zip([top, top + 1, top - 41, top, top + 41, top])
    {
        for payload in payloads {
            let window = Window::try_from(&payload[HEADER..]).unwrap();
            assert_eq!(window.origin, (0, expected_top));
        }
    }
    assert_eq!(payloads[..4], payloads[12..16]);
    assert_eq!(payloads[..4], payloads[20..24]);

    // Replay the whole-strip measurements and request a correction beyond
    // the old 144-pixel limit on an interior frame.
    let mut discovery = discovery;
    let perfs = discovery.perforations.as_ref().unwrap();
    let kept = crate::scan::boundary::perforation::resample(perfs, 4000, 41);
    discovery.column_addresses = Some(crate::scan::boundary::perforation::addresses(
        perfs, 4000, &kept,
    ));
    let range = discovery
        .strip_offset_range(session.capabilities(), 1)
        .unwrap();
    let candidates = discovery
        .measured_strip_positions(session.capabilities(), 1, range)
        .unwrap();
    let (offset, anchor) = candidates
        .into_iter()
        .find(|(offset, _)| *offset > 144)
        .unwrap();
    let mut expected = measured.clone();
    expected.frames[1] = anchor;
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!(cdb, [0x2a, 0, 0x8f, 0, 0, 3, 0, 0, 52, 0]);
        let Data::Out(bytes) = data else {
            panic!("expected a boundary table");
        };
        assert_eq!(BoundaryType2::from_bytes(bytes).unwrap(), expected);
        Completion {
            status: Status::Good,
            sense: None,
            transferred: bytes.len(),
        }
    }));
    let shifted = block_on(session.adjust_strip_frame_at_pixel(&discovery, 1, offset)).unwrap();
    assert_eq!(shifted.top, top.checked_add_signed(offset).unwrap());
    assert_eq!(shifted.bottom - shifted.top, bottom - top);
    let end_limit = discovery
        .strip_offset_range(session.capabilities(), 5)
        .unwrap();
    assert!(
        block_on(session.adjust_strip_frame_at_pixel(&discovery, 5, end_limit.end() + 1)).is_err()
    );
}

#[test]
fn disables_the_unload_timer_without_changing_its_delay() {
    use crate::protocol::{caps::other::ExecuteOps, data::Operation};

    let mut session = ls5000();
    session.caps.features.execute = ExecuteOps::of(&[Op::AutoUnloadTimer]);
    let mut expected = [0xe1, 0xe0, 0xc1, 0, 0xe1, 0xe1].into_iter();
    let mut setting = Operation {
        first: 900,
        second: 1,
        ..Default::default()
    };
    session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
        assert_eq!(Some(cdb[0]), expected.next());
        let transferred = match (cdb[0], data) {
            (0xe1, Data::In(buf)) => {
                assert_eq!(cdb, [0xe1, 0, 0xb4, 0, 0, 0, 0, 0, 9, 0]);
                buf.copy_from_slice(&setting.to_bytes());
                buf.len()
            }
            (0xe0, Data::Out(buf)) => {
                assert_eq!(cdb, [0xe0, 0, 0xb4, 0, 0, 0, 0, 0, 9, 0]);
                assert_eq!(
                    Operation::from_bytes(buf).unwrap(),
                    Operation {
                        second: 0,
                        ..setting
                    }
                );
                buf.len()
            }
            (0xc1, Data::None) => {
                setting.second = 0;
                0
            }
            (0, Data::None) => 0,
            _ => panic!("unexpected command {cdb:02x?}"),
        };
        Completion {
            status: Status::Good,
            sense: None,
            transferred,
        }
    }));
    assert!(block_on(session.disable_auto_unload()).unwrap());
    assert!(block_on(session.disable_auto_unload()).unwrap());
}

#[test]
fn setup_shading_follows_nikons_command_order_and_waits_for_completion() {
    for (empty_before, empty_after) in [(false, false), (true, false), (true, true), (false, true)]
    {
        let mut session = ls5000();
        session.caps.adapter = Some("6Strip".into());
        session.caps.features.execute =
            crate::protocol::caps::other::ExecuteOps::of(&[Op::SetupShading]);
        session.frames = Some(FrameTable::Boundary(crate::protocol::data::Boundary {
            frames: vec![],
        }));
        assert!(session.frames().is_some());
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        session.transport = Box::new(Unit(move |cdb: &[u8], data: Data<'_>| {
            let count = counted.fetch_add(1, Ordering::Relaxed);
            let (transferred, sense) = match (count, data) {
                (0 | 3 | 4, Data::None) => {
                    assert_eq!(cdb, &[0; 6]);
                    let sense = match count {
                        0 if empty_before => Some([0x3a, 0, 1]),
                        3 => Some([4, 1, 2]), // Correction data measurement in progress.
                        4 if empty_after => Some([0x3a, 0, 1]),
                        _ => None,
                    };
                    (0, sense)
                }
                (1, Data::Out(bytes)) => {
                    assert_eq!(cdb, &[0xE0, 0, 0xB0, 0, 0, 0, 0, 0, 9, 0]);
                    assert_eq!(bytes, &[0; 9]);
                    (bytes.len(), None)
                }
                (2, Data::None) => {
                    assert_eq!(cdb, &[0xC1, 0, 0, 0, 0, 0]);
                    (0, None)
                }
                _ => panic!("unexpected command {cdb:02X?}"),
            };
            Completion {
                status: if sense.is_some() {
                    Status::CheckCondition
                } else {
                    Status::Good
                },
                sense: sense.map(|[asc, ascq, tsc]| Sense {
                    key: 2,
                    asc,
                    ascq,
                    tsc: Some(tsc),
                    ili: false,
                    information: None,
                    raw: Vec::new(),
                }),
                transferred,
            }
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        session.on_activity(move |activity| tx.send(activity).unwrap());
        let result = block_on(session.setup_shading(Duration::from_secs(5)));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [Some(Activity::MeasuringCorrection), None]
        );
        if !empty_before && empty_after {
            assert!(matches!(result, Err(Error::Media(Intervention::NoMedium))));
        } else {
            result.unwrap();
        }
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        assert!(session.frames().is_none());
    }
}

/// Before a multi-reading pass, the LS-50 asks for Averaging, Truncate, then
/// Averaging again. Its truncation job clears the averaging flag
#[test]
fn a_job_can_come_back_after_another() {
    let mut jobs = [0x02, 0x06, 0x02].into_iter();
    let (mut session, scans) = asking(move || jobs.next());
    let (_, cooperations) = scan(&mut session).expect("the scan starts");
    let kinds: Vec<Coop> = cooperations.iter().map(CooperativeAction::kind).collect();
    assert_eq!(kinds, [Coop::Averaging, Coop::Truncate, Coop::Averaging]);
    assert_eq!(scans.load(Ordering::Relaxed), 4);
}

/// Reading the record and re-issuing did not satisfy the job, so asking a
/// third time would get the same answer
#[test]
fn the_same_job_straight_back_is_refused() {
    let mut jobs = [0x02, 0x02].into_iter();
    let (mut session, scans) = asking(move || jobs.next());
    assert!(matches!(
        scan(&mut session),
        Err(Error::Unsupported {
            op: "host cooperation",
            ..
        })
    ));
    assert_eq!(scans.load(Ordering::Relaxed), 2);
}

/// Two jobs that alternate with no end stop at the cap
#[test]
fn a_cycle_of_jobs_stops_at_the_cap() {
    let mut jobs = [0x02, 0x06].into_iter().cycle();
    let (mut session, scans) = asking(move || jobs.next());
    assert!(matches!(
        scan(&mut session),
        Err(Error::Unsupported {
            op: "host cooperation",
            ..
        })
    ));
    assert_eq!(scans.load(Ordering::Relaxed), MAX_COOPERATION + 1);
}
