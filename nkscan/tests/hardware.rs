//! Tests that need a scanner. Ignored by default, so `cargo test` stays pure:
//!
//! ```text
//! NKSCAN_TEST_FILM=slide cargo test --test hardware -- --ignored --test-threads=1
//! ```
//! Set NKSCAN_TEST_FILM to negative for colour negatives. NKSCAN_TEST_FRAME
//! optionally selects a frame by number, starting at 1.

use nkscan::{
    device,
    protocol::{
        caps::set_window::ColorInterleaving,
        data::Rect,
        decode::{Image, Samples},
        model::Model,
        window::Channel,
    },
    scan::{
        autoexpose::Exposures,
        frame::{self, Options},
        framing::{self, Discovery, Framing},
        meter::Metering,
        profile::Film,
        window::Recipe,
    },
    session::Session,
};
use std::{ops::ControlFlow, time::Duration};

fn test_film() -> Film {
    let film = match std::env::var("NKSCAN_TEST_FILM") {
        Ok(value) => value
            .parse()
            .expect("NKSCAN_TEST_FILM must be slide or negative"),
        Err(std::env::VarError::NotPresent) => Film::default(),
        Err(error) => panic!("Invalid NKSCAN_TEST_FILM: {error}"),
    };
    assert!(
        matches!(film, Film::Positive | Film::Negative),
        "Use a colour slide or colour negative for these tests"
    );
    eprintln!("Test film: {film:?}");
    film
}

fn test_metering(film: Film, discovery: &Discovery) -> Metering {
    Metering {
        base_density: discovery.base_density,
        ..Metering::new(film)
    }
}

fn test_frame(count: usize, usable: impl Fn(usize) -> bool) -> usize {
    let requested = std::env::var_os("NKSCAN_TEST_FRAME").map(|number| {
        number
            .to_str()
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .expect("NKSCAN_TEST_FRAME must be a positive frame number")
    });
    let index = choose_frame(count, requested, usable)
        .expect("No suitable frame. Check NKSCAN_TEST_FRAME, image width and available travel.");
    eprintln!("Frame {} of {count}", index + 1);
    index
}

fn choose_frame(
    count: usize,
    requested: Option<usize>,
    usable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if let Some(index) = requested {
        return (index < count && usable(index)).then_some(index);
    }
    let middle = count.saturating_sub(1) / 2;
    (0..count)
        .filter(|&i| usable(i))
        .min_by_key(|&i| i.abs_diff(middle))
}

fn measured_neighbours(positions: &[i32]) -> Option<[i32; 3]> {
    positions.windows(3).find_map(|w| match *w {
        [left, 0, right] if left < 0 && right > 0 => Some([0, left, right]),
        _ => None,
    })
}

#[test]
fn frame_selection_respects_strip_length_and_measured_travel() {
    for count in 2..=6 {
        assert_eq!(choose_frame(count, None, |_| true), Some((count - 1) / 2));
        assert_eq!(
            choose_frame(count, None, |i| i == count - 1),
            Some(count - 1)
        );
    }
    assert_eq!(choose_frame(0, None, |_| true), None);
    assert_eq!(choose_frame(3, Some(2), |_| true), Some(2));
    assert_eq!(choose_frame(3, Some(1), |i| i != 1), None);
    assert_eq!(choose_frame(2, Some(2), |_| true), None);
    assert_eq!(
        measured_neighbours(&[-82, -41, 0, 41, 82]),
        Some([0, -41, 41])
    );
    assert_eq!(measured_neighbours(&[-41, 0]), None);
    assert_eq!(measured_neighbours(&[0, 41]), None);
}

/// The mean of each column of the first color plane, down the feed
fn profile(image: &Image) -> Vec<f64> {
    let plane = image.colors.first().expect("a color plane");
    plane_profile(plane, image.rows, image.cols, image.stride)
}

fn plane_profile(plane: &[u16], rows: usize, cols: usize, stride: usize) -> Vec<f64> {
    (0..cols)
        .map(|x| {
            let sum: f64 = (0..rows).map(|y| f64::from(plane[y * stride + x])).sum();
            sum / rows as f64
        })
        .collect()
}

/// The shift, in columns, that puts `b` over `a` best
///
/// The same film read twice aligns at 0. Film the unit positioned differently
/// aligns somewhere else, or nowhere
fn shift(a: &[f64], b: &[f64], most: usize) -> isize {
    let cost = |by: isize| {
        let (from, to) = (most as isize, a.len() as isize - most as isize);
        let mut sum = 0.0;
        for x in from..to {
            let d = a[x as usize] - b[(x + by) as usize];
            sum += d * d;
        }
        sum
    };
    (-(most as isize)..=most as isize)
        .min_by(|&p, &q| cost(p).total_cmp(&cost(q)))
        .expect("a shift")
}

/// A rectangle scanned twice in one session comes back in the same place
///
/// Needs a perforation-framed unit with a 35mm strip loaded. Such a unit
/// positions the film by its own frame table, and a pass that registered its
/// rectangle has to put the measured table back: registering replaces the
/// entry the original top selects, so the second scan selects the entry below
/// it and reads the wrong film. Before the fix the second pass came back 87
/// columns out with the frame's tail off the end.
///
/// The pass is the rectangle, so the two passes are the same film only if the
/// unit positioned the film the same way both times.
#[test]
#[ignore = "needs a perforation-framed scanner with 35mm film loaded"]
fn a_frame_scanned_twice_comes_back_in_the_same_place() {
    let film = test_film();
    pollster::block_on(async {
        let devices = device::list().await;
        let device = devices.first().expect("a scanner");
        let mut session = Session::open(device.open().await.expect("open"))
            .await
            .expect("session");
        if Framing::choose(session.capabilities()) != Framing::Perforation {
            eprintln!("not a perforation-framed unit, nothing to test");
            return;
        }
        let mut samples = Samples::default();
        let discovery = framing::discover(&mut session, None, film, &mut samples)
            .await
            .expect("discovery");
        let frame = discovery.frames[test_frame(discovery.frames.len(), |_| true)];
        let metering = test_metering(film, &discovery);

        let recipe = Recipe {
            dpi: 500,
            samples: 1,
            interleaving: ColorInterleaving::LINE_WITHOUT_DISTANCE,
            infrared: false,
        };

        let mut round = async || {
            let scanned = frame::scan_frame_with(
                &mut session,
                &recipe,
                frame,
                Options {
                    metering,
                    ..Options::default()
                },
                &mut samples,
                |_, _| ControlFlow::Continue(()),
            )
            .await
            .expect("scan");
            let image = Image::new(&scanned.pass.layout, &samples).expect("image");
            profile(&image)
        };

        let first = round().await;
        let second = round().await;
        assert_eq!(
            first.len(),
            second.len(),
            "the passes are different lengths"
        );

        let moved = shift(&first, &second, 40);
        session.close().await.expect("release without ejecting");
        assert!(
            moved.abs() <= 4,
            "the film moved {moved} columns between the two passes"
        );
    })
}

/// Check single-line positioning, first inside the gate
/// and then at full width. Also check the return from both coarse positions.
#[test]
#[ignore = "needs an LS-5000, SA-21 and a detailed frame with travel on both sides"]
fn sa21_single_line_window_and_coarse_return_at_4000_dpi() {
    check_sa21_window_positions(ColorInterleaving::LINE_WITHOUT_DISTANCE);
}

/// Keep the perforation target fixed. Both readouts must track the same
/// one-pixel move even when their sampling positions differ slightly.
#[test]
#[ignore = "needs an LS-5000, SA-21 and a detailed frame with fine travel"]
fn sa21_two_line_alignment_at_4000_dpi() {
    check_sa21_window_positions(ColorInterleaving::MULTILINE_SIMULTANEOUS);
}

// Keep the sample well inside the image, with room to move one column
// either way without selecting the next entry in the scanner's frame table.
fn interior_sample(frame: Rect) -> Rect {
    const SIDE: u32 = 1024;
    Rect {
        left: frame.left + SIDE,
        right: frame.left + 2 * SIDE,
        top: frame.top + 2 * SIDE,
        bottom: frame.top + 3 * SIDE,
    }
}

fn check_sa21_window_positions(interleaving: ColorInterleaving) {
    let film = test_film();
    let two_lines = interleaving == ColorInterleaving::MULTILINE_SIMULTANEOUS;
    pollster::block_on(async {
        let devices = device::list().await;
        let device = devices
            .iter()
            .find(|device| device.model == Some(Model::Ls5000))
            .expect("an LS-5000");
        let mut session = Session::open_unstaged(device.open().await.expect("open"))
            .await
            .expect("session");
        let caps = session.capabilities();
        assert!(matches!(caps.adapter.as_deref(), Some("Strip" | "6Strip")));
        assert_eq!(Framing::choose(caps), Framing::Perforation);
        let gate = caps.address.y_axis.boundary;
        assert_eq!(caps.address.y_axis.optical_dpi, 4000);
        assert!(session.media_loaded().await.expect("checking film"));
        assert!(
            session
                .disable_auto_unload()
                .await
                .expect("disabling auto unload"),
            "the scanner must keep the film loaded"
        );

        let mut samples = Samples::default();
        let discovery = framing::discover(&mut session, None, film, &mut samples)
            .await
            .expect("discovery");
        let caps = session.capabilities();
        let index = test_frame(discovery.frames.len(), |i| {
            let frame = discovery.frames[i];
            let length = frame.bottom.saturating_sub(frame.top);
            let sample = interior_sample(frame);
            // Both the full-width +1 pass and the interior sample must
            // stay on the selected frame, including at the end of a strip.
            if length != framing::SA21_FRAME_LENGTH
                || length >= gate
                || frame.bottom >= caps.address.y_axis.address_range.last
                || sample.right > frame.right
                || discovery
                    .frames
                    .get(i + 1)
                    .is_some_and(|next| sample.top + 1 >= next.top)
            {
                return false;
            }
            if two_lines {
                frame.top.is_multiple_of(2)
                    && discovery.strip_windows(caps, i).is_some_and(|mut windows| {
                        windows.any(|w| {
                            w.anchor == 0
                                && w.offset == 1
                                && w.inset == framing::SA21_FINE_INSET as i32
                        })
                    })
            } else {
                discovery
                    .strip_offsets(caps, i)
                    .and_then(|p| measured_neighbours(&p))
                    .is_some()
            }
        });
        let full = discovery.frames[index];
        let middle = interior_sample(full);
        let recipe = Recipe {
            dpi: 4000,
            samples: 1,
            interleaving,
            infrared: true,
        };
        recipe
            .supported(session.capabilities())
            .expect("readout mode");
        // Check the table while the scanner is still in the discovery phase.
        // Some units reject a boundary query immediately after metering.
        let fixed_table = session
            .frames_type2()
            .expect("type 2 frame positions")
            .clone();
        session
            .test_unit_ready(Duration::from_secs(30))
            .await
            .expect("ready after discovery");
        let before = session
            .read_boundaries_type2()
            .await
            .expect("read frame table");
        assert_eq!(
            before, fixed_table,
            "scanner did not keep the measured frame table"
        );
        let metering = test_metering(film, &discovery);
        let mut exposures =
            frame::meter_frame_with(&mut session, &recipe, full, &metering, |_, _| {
                ControlFlow::Continue(())
            })
            .await
            .expect("metering");
        if exposures.get(Channel::Infrared).is_none() {
            let exposure = session
                .white_balance(Channel::Infrared)
                .await
                .expect("IR exposure");
            exposures.set(Channel::Infrared, exposure);
        }
        let baseline =
            scan_window_profiles(&mut session, &recipe, &exposures, middle, 0, &mut samples).await;
        let mut interior = [[0; 4]; 3];
        for (measured, offset) in interior.iter_mut().zip([1, -1, 0]) {
            let profiles = scan_window_profiles(
                &mut session,
                &recipe,
                &exposures,
                middle,
                offset,
                &mut samples,
            )
            .await;
            *measured = shifts(&baseline, &profiles);
        }
        eprintln!("Interior RGB/IR shifts for +1, -1 and reset: {interior:?}");

        let baseline =
            scan_window_profiles(&mut session, &recipe, &exposures, full, 0, &mut samples).await;
        let forward =
            scan_window_profiles(&mut session, &recipe, &exposures, full, 1, &mut samples).await;
        let returned =
            scan_window_profiles(&mut session, &recipe, &exposures, full, 0, &mut samples).await;
        let full_width = [
            shifts(&baseline, &forward),
            shifts(&forward, &returned),
            shifts(&baseline, &returned),
        ];
        eprintln!(
            "Full-width RGB/IR shifts going forward, back, and against baseline: {full_width:?}"
        );
        let mut alignment = [[0.0; 4]; 2];
        if two_lines {
            // Exercise the exact inset used by a +1 click in Emulsion.
            // Check the picture against the original scan, with no switch
            // of CCD mode and no allowance for a lost or duplicated line.
            let inset = framing::SA21_FINE_INSET as usize;
            let fine = session
                .adjust_strip_frame_centred(&discovery, index, 1)
                .await
                .unwrap();
            assert_eq!(fine.top, full.top + framing::SA21_FINE_INSET + 1);
            assert_eq!(fine.bottom, full.bottom - framing::SA21_FINE_INSET + 1);
            let nudged =
                scan_window_profiles(&mut session, &recipe, &exposures, fine, 0, &mut samples)
                    .await;
            assert_eq!(
                session
                    .adjust_strip_frame_centred(&discovery, index, 0)
                    .await
                    .unwrap(),
                full
            );
            let movement: [f64; 4] = std::array::from_fn(|plane| {
                let original = &returned[plane];
                sampling_offset(&original[inset..original.len() - inset], &nudged[plane])
            });
            eprintln!("Centred +1 move (RGB/IR pixels): {movement:.3?}");
            assert!(movement.iter().all(|px| (px + 1.0).abs() < 0.5));
            let reference = Recipe {
                interleaving: ColorInterleaving::LINE_WITHOUT_DISTANCE,
                ..recipe
            };
            for (offset, image) in [&baseline, &forward].into_iter().enumerate().rev() {
                let single = scan_window_profiles(
                    &mut session,
                    &reference,
                    &exposures,
                    full,
                    offset as i32,
                    &mut samples,
                )
                .await;
                alignment[offset] =
                    std::array::from_fn(|plane| sampling_offset(&single[plane], &image[plane]));
            }
            eprintln!("Two-line minus single-line at 0 and +1 (RGB/IR pixels): {alignment:.3?}");
        }
        session
            .test_unit_ready(Duration::from_secs(30))
            .await
            .expect("ready after capture");
        let after = session
            .read_boundaries_type2()
            .await
            .expect("read frame table after capture");
        let coarse_returns = if two_lines {
            None
        } else {
            Some(
                sa21_coarse_returns(
                    &mut session,
                    &discovery,
                    index,
                    &recipe,
                    &exposures,
                    &mut samples,
                )
                .await,
            )
        };
        let loaded = session
            .media_loaded()
            .await
            .expect("checking film after the last capture");
        session.close().await.expect("release without ejecting");
        eprintln!("Film loaded at release: {loaded}");

        assert!(loaded, "the scanner no longer reported film after the test");
        assert_eq!(
            after, fixed_table,
            "the scanner changed the frame table during the test"
        );
        let direction = interior[0][0];
        assert_eq!(
            direction.abs(),
            1,
            "the inside-gate window did not move one pixel"
        );
        assert_eq!(interior, [[direction; 4], [-direction; 4], [0; 4]]);
        assert_eq!(full_width, [[direction; 4], [-direction; 4], [0; 4]]);
        if let Some(returns) = coarse_returns {
            // Coarse transport can settle a few pixels away from the previous
            // capture. The frame table and window readback are checked exactly.
            assert!(
                returns.iter().flatten().all(|shift| shift.abs() <= 4),
                "coarse return drifted by more than four pixels: {returns:?}"
            );
        } else {
            assert!(
                consistent_readout(alignment),
                "two-line framing changed: {alignment:.3?}"
            );
        }
    });
}

async fn sa21_coarse_returns(
    session: &mut Session,
    discovery: &Discovery,
    index: usize,
    recipe: &Recipe,
    exposures: &Exposures,
    samples: &mut Samples,
) -> [[isize; 4]; 3] {
    let original = discovery.frames[index];
    let positions = discovery
        .strip_offsets(session.capabilities(), index)
        .expect("measured strip positions");
    let offsets = measured_neighbours(&positions).expect("travel on both sides");
    let baseline = scan_window_profiles(session, recipe, exposures, original, 0, samples).await;
    let table = session.read_boundaries_type2().await.expect("frame table");
    assert_eq!(Some(&table), session.frames_type2());
    let windows = session.windows().await.expect("scan windows");
    assert!([1, 2, 3, 9].into_iter().all(|id| {
        windows
            .iter()
            .any(|window| window.id == id && window.origin == (original.left, original.top))
    }));
    let mut returns = [[0; 4]; 3];
    // The unchanged position gives a control for ordinary scan-to-scan movement.
    for (result, offset) in returns.iter_mut().zip(offsets) {
        if offset != 0 {
            let moved = session
                .adjust_strip_frame_at_pixel(discovery, index, offset)
                .await
                .expect("move to measured position");
            scan_window_profiles(session, recipe, exposures, moved, 0, samples).await;
            let reset = session
                .adjust_strip_frame_at_pixel(discovery, index, 0)
                .await
                .expect("reset to detected position");
            assert_eq!(reset, original);
        }
        let image = scan_window_profiles(session, recipe, exposures, original, 0, samples).await;
        *result = shifts(&baseline, &image);
        eprintln!("Return from {offset:+} to zero, RGB/IR shifts: {result:?}");
        assert_eq!(
            session.read_boundaries_type2().await.expect("frame table"),
            table,
            "frame table changed after returning from {offset:+}"
        );
        assert_eq!(
            session.windows().await.expect("scan windows"),
            windows,
            "scan windows changed after returning from {offset:+}"
        );
    }
    returns
}

async fn scan_window_profiles(
    session: &mut Session,
    recipe: &Recipe,
    exposures: &Exposures,
    frame: Rect,
    offset: i32,
    samples: &mut Samples,
) -> [Vec<f64>; 4] {
    let shifted = Rect {
        top: frame.top.checked_add_signed(offset).expect("window origin"),
        bottom: frame.bottom.checked_add_signed(offset).expect("window end"),
        ..frame
    };
    let mut windows = recipe
        .windows(session.capabilities(), shifted)
        .expect("windows");
    assert!(windows.iter().all(|window| {
        window.origin.1 == shifted.top && window.size.1 == frame.bottom - frame.top
    }));
    exposures.apply(&mut windows);
    // Use the session pass directly, so frame registration cannot choose
    // a different perforation position for the offset windows.
    let start = std::time::Instant::now();
    let pass = session
        .scan_pass(&windows, Duration::from_secs(180), samples)
        .await
        .expect("scan");
    eprintln!(
        "{:?} Y={} size={}x{} extra lines={:?} {:.2}s",
        recipe.interleaving,
        shifted.top,
        pass.cols,
        pass.rows,
        pass.layout.truncated_lines_frame,
        start.elapsed().as_secs_f64()
    );
    assert!(pass.complete);
    let paired = recipe.interleaving == ColorInterleaving::MULTILINE_SIMULTANEOUS;
    assert_eq!(pass.layout.interleaving, recipe.interleaving);
    assert_eq!(pass.layout.packed_rows, if paired { 2 } else { 1 });
    let trim = if paired { shifted.top % 2 } else { 0 };
    assert_eq!(pass.layout.truncated_lines_frame, (trim, trim));
    let actual = session.windows().await.expect("read scan windows");
    for requested in &windows {
        let active = actual
            .iter()
            .find(|w| w.id == requested.id)
            .expect("active channel");
        assert_eq!(active.color_interleaving, recipe.interleaving);
        assert_eq!(active.exposure, requested.exposure);
        assert_eq!(active.resolution, (4000, 4000));
        assert_eq!(active.bpp, 16);
    }
    let image = pass.image(samples).expect("image");
    assert_eq!(image.colors.len(), 3);
    assert!(!image.ir.is_empty());
    assert_eq!(
        image.cols,
        (frame.bottom - frame.top) as usize,
        "missing film border"
    );
    std::array::from_fn(|plane| {
        let data = image.colors.get(plane).copied().unwrap_or(image.ir);
        let profile = plane_profile(data, image.rows, image.cols, image.stride);
        assert!(
            profile[0] > 0.0 && profile[profile.len() - 1] > 0.0,
            "black padding at a frame edge"
        );
        profile
    })
}

fn shifts(a: &[Vec<f64>; 4], b: &[Vec<f64>; 4]) -> [isize; 4] {
    std::array::from_fn(|plane| {
        assert_eq!(a[plane].len(), b[plane].len());
        shift(&a[plane], &b[plane], 8)
    })
}

// A half-pixel offset between readouts can round in opposite directions
// on consecutive passes. Measure it on interior detail, away from the
// holder. Smooth each side of a four-pixel difference to suppress the
// alternating CCD response and remove the brightness offset.
fn sampling_offset(single: &[f64], paired: &[f64]) -> f64 {
    assert_eq!(single.len(), paired.len());
    let detail = |v: &[f64]| {
        let border = v.len() / 10;
        v[border..v.len() - border]
            .windows(7)
            .map(|p| (p[4] - p[0]) + 2.0 * (p[5] - p[1]) + (p[6] - p[2]))
            .collect::<Vec<_>>()
    };
    let a = detail(single);
    let b = detail(paired);
    let cost = |shift: isize| {
        (4..a.len() - 4)
            .map(|i| (a[i] - b[i.checked_add_signed(shift).unwrap()]).powi(2))
            .sum::<f64>()
    };
    let best = (-3..=3)
        .min_by(|&i, &j| cost(i).total_cmp(&cost(j)))
        .unwrap();
    let (left, centre, right) = (cost(best - 1), cost(best), cost(best + 1));
    let curvature = left + right - 2.0 * centre;
    assert!(curvature > 0.0, "no detail for readout comparison");
    best as f64 + 0.5 * (left - right) / curvature
}

fn consistent_readout(offsets: [[f64; 4]; 2]) -> bool {
    // A whole line is never expendable. Each channel must also stay
    // within half a pixel of green and of its own offset after the nudge.
    offsets.iter().all(|position| {
        position
            .iter()
            .all(|value| value.abs() < 1.0 && (value - position[1]).abs() < 0.5)
    }) && (0..4).all(|channel| (offsets[0][channel] - offsets[1][channel]).abs() < 0.5)
}

#[test]
fn readout_comparison_distinguishes_fractional_sampling_from_a_lost_line() {
    let profile = |delta: f64| {
        (0..1024)
            .map(|i| {
                let x = i as f64 - delta;
                (0.27 * x).sin() + (0.41 * x).cos()
            })
            .collect::<Vec<_>>()
    };
    let reference = profile(0.);
    for delta in [-1.0, -0.67, -0.39, 0.0, 0.48, 0.55, 1.0] {
        assert!((sampling_offset(&reference, &profile(delta)) - delta).abs() < 0.02);
    }
    let baseline = [-0.34, -0.39, -0.49, -0.66];
    assert!(consistent_readout([baseline, [-0.46, -0.53, -0.55, -0.74]]));
    assert!(!consistent_readout([baseline, baseline.map(|v| v + 1.0)]));
    assert!(!consistent_readout([[0.0, 0.0, 0.0, 0.75]; 2]));
    assert!(!consistent_readout([[-1.0; 4]; 2]));
}

/// A frame scanned at the exposures metered for it is scanned at those
///
/// Needs a scanner with film loaded. Metering on its own has to leave the unit
/// where a scan expects it, and answer every channel the scan carries.
#[test]
#[ignore = "needs a scanner with film loaded"]
fn a_frame_scans_at_the_exposures_metered_for_it() {
    let film = test_film();
    pollster::block_on(async {
        let devices = device::list().await;
        let device = devices.first().expect("a scanner");
        let mut session = Session::open(device.open().await.expect("open"))
            .await
            .expect("session");
        let mut samples = Samples::default();
        let discovery = framing::discover(&mut session, None, film, &mut samples)
            .await
            .expect("discovery");
        let frame = discovery.frames[test_frame(discovery.frames.len(), |_| true)];

        let recipe = Recipe {
            dpi: 500,
            samples: 1,
            interleaving: ColorInterleaving::LINE_WITHOUT_DISTANCE,
            infrared: false,
        };

        let metering = test_metering(film, &discovery);
        let metered = frame::meter_frame_with(&mut session, &recipe, frame, &metering, |_, _| {
            ControlFlow::Continue(())
        })
        .await
        .expect("metering");
        assert_eq!(metered.iter().count(), 3, "every color channel is metered");

        let scanned = frame::scan_frame_with(
            &mut session,
            &recipe,
            frame,
            Options {
                exposures: Some(&metered),
                metering,
                ..Options::default()
            },
            &mut samples,
            |_, _| ControlFlow::Continue(()),
        )
        .await
        .expect("scan");
        session.close().await.expect("release without ejecting");
        assert_eq!(scanned.exposures, metered);
    })
}
