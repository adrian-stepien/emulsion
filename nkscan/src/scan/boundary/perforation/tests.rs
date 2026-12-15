//! Against LS-50 captures: the thumbnail, the 8Eh records, and Nikon Scan's 8Fh table

use super::*;
use std::{fs, path::PathBuf};

struct Fixture {
    planes: Vec<Vec<u16>>,
    rows: usize,
    cols: usize,
    bits: u8,
    film: Film,
    frames: usize,
    line_pitch: u32,
    perfs: PerfInformation,
    nikon: BoundaryType2,
}

fn fixture(name: &str) -> Fixture {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/framing")
        .join(name);
    let (planes, rows, cols) =
        crate::scan::boundary::fixtures::read_tiff(&dir.join("thumbnail.tiff"));

    let meta = fs::read_to_string(dir.join("meta.txt")).expect("meta");
    let field = |key: &str| {
        meta.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))
            .unwrap_or_else(|| panic!("{key} in meta.txt"))
            .to_owned()
    };
    let film = match field("film").as_str() {
        "negative" => Film::Negative,
        "positive" => Film::Positive,
        "mono" => Film::MonochromeNegative,
        other => panic!("film {other}"),
    };
    let read = |file: &str| fs::read(dir.join(file)).expect(file);
    Fixture {
        planes,
        rows,
        cols,
        bits: field("bits").parse().expect("bits"),
        film,
        frames: field("frames").parse().expect("frames"),
        line_pitch: field("line_pitch").parse().expect("line_pitch"),
        perfs: PerfInformation::from_bytes(&read("perforation.bin")).expect("8Eh"),
        nikon: BoundaryType2::from_bytes(&read("boundary2.bin")).expect("8Fh"),
    }
}

/// The records, the kept lines, each frame's first line, and Nikon's table
fn found(name: &str) -> (PerfInformation, Vec<usize>, Vec<usize>, BoundaryType2) {
    let f = fixture(name);
    let image = Image {
        colors: f.planes.iter().map(Vec::as_slice).collect(),
        ir: &[],
        rows: f.rows,
        cols: f.cols,
        stride: f.cols,
        bits: f.bits,
    };
    let starts = frames(&image, &f.perfs, 4000, f.line_pitch, f.film, f.frames).expect("frames");
    let kept = resample(&f.perfs, 4000, f.line_pitch);
    (f.perfs, kept, starts, f.nikon)
}

fn lines(starts: &[usize]) -> impl Iterator<Item = i64> + '_ {
    starts.iter().map(|&s| s as i64)
}

fn frames_of(name: &str) -> (BoundaryType2, BoundaryType2) {
    let (perfs, kept, starts, nikon) = found(name);
    (table(&perfs, 4000, &kept, lines(&starts)), nikon)
}

fn tops(table: &BoundaryType2) -> Vec<u32> {
    table.frames.iter().map(|f| f.top).collect()
}

macro_rules! matches_nikon {
    ($test:ident, $name:literal) => {
        #[test]
        fn $test() {
            let (ours, nikon) = frames_of($name);
            assert_eq!(tops(&ours), tops(&nikon));
            assert_eq!(ours.to_bytes().unwrap(), nikon.to_bytes().unwrap());
        }
    };
}

matches_nikon!(
    a_color_negative_strip_is_framed_as_nikon_frames_it,
    "coolscan_v_thumbnail_preview_scan"
);
matches_nikon!(
    a_slide_strip_is_framed_as_nikon_frames_it,
    "coolscan_v_slide"
);
matches_nikon!(
    a_mono_negative_strip_is_framed_as_nikon_frames_it,
    "coolscan_v_bw"
);
matches_nikon!(
    a_thin_negative_strip_is_framed_as_nikon_frames_it,
    "coolscan_v_thin_neg_redo"
);
matches_nikon!(
    a_strip_starting_on_its_first_frame_is_framed_as_nikon_frames_it,
    "coolscan_v_frame_test"
);
matches_nikon!(
    an_ls4000_roll_is_framed_as_nikon_frames_it,
    "ls4000_full_roll"
);

/// A nudge stays after line 0 and before the last record, at most 144 lines
#[test]
fn a_frame_can_be_nudged_within_nikons_range() {
    let (_, kept, starts, _) = found("coolscan_v_thin_neg_redo");
    for (&s, line) in starts.iter().zip(lines(&starts)) {
        let r = nudge_range(kept.len(), s);
        assert_eq!(*r.start(), -line.min(144));
        assert!(*r.end() <= 144, "frame at {s}: {r:?}");
    }
}

/// A nudge moves only that frame, to the record of its new line
#[test]
fn a_nudge_moves_one_frame_onto_its_new_record() {
    let (perfs, kept, starts, _) = found("coolscan_v_thumbnail_preview_scan");
    let before = table(&perfs, 4000, &kept, lines(&starts));
    let nudged = lines(&starts)
        .enumerate()
        .map(|(i, l)| if i == 2 { l + 2 } else { l });
    let after = table(&perfs, 4000, &kept, nudged);
    let moved: Vec<_> = before
        .frames
        .iter()
        .zip(&after.frames)
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(moved.len(), 1);
    assert!(moved[0].1.top > moved[0].0.top);

    let original = before.frames[2];
    let positions = frame_positions(&perfs, &kept, 41, original, -144..=144).unwrap();
    let after_table = after.frames[2];
    let (_, position) = positions.iter().find(|(offset, _)| *offset == 82).unwrap();
    assert_eq!(position.top, original.top + 82);
    assert_eq!(
        *position,
        FramePosition {
            top: position.top,
            ..after_table
        }
    );
}

#[test]
fn nudges_follow_strip_order_even_when_nominal_addresses_go_backwards() {
    use crate::protocol::data::PerforationInformation;

    let perfs = PerfInformation {
        perfs: [(1, 20), (1, 26), (2, 2), (2, 2), (2, 8)]
            .into_iter()
            .map(|(perf_decimal, pulse_number)| PerforationInformation {
                perf_decimal,
                pulse_number,
                ..Default::default()
            })
            .collect(),
    };
    let spec = Spec::for_dpi(4000);
    let original = FramePosition::new(spec.address(&perfs.perfs[1]), &perfs.perfs[1]);
    assert!(spec.address(&perfs.perfs[2]) < original.top);

    let positions = frame_positions(&perfs, &[0, 1, 2, 3, 4], 41, original, -144..=144).unwrap();
    assert_eq!(
        positions
            .iter()
            .map(|(offset, _)| *offset)
            .collect::<Vec<_>>(),
        [-41, 0, 41, 123]
    );
    assert_eq!(positions[1].1, original);
    assert_eq!(
        positions[2].1,
        FramePosition::new(original.top + 41, &perfs.perfs[2])
    );
    assert_eq!(
        positions[3].1,
        FramePosition::new(original.top + 123, &perfs.perfs[4])
    );
}

/// A frame's first column is the one Nikon shows first, two lines before its record line
#[test]
fn a_frame_starts_at_the_column_nikon_shows_first() {
    for name in [
        "coolscan_v_thumbnail_preview_scan",
        "coolscan_v_slide",
        "coolscan_v_bw",
        "coolscan_v_thin_neg_redo",
        "coolscan_v_frame_test",
    ] {
        let (perfs, kept, starts, _) = found(name);
        let columns = addresses(&perfs, 4000, &kept);
        assert_eq!(columns.len(), kept.len(), "{name}");
        assert!(columns.is_sorted(), "{name}");
        let table = table(&perfs, 4000, &kept, lines(&starts));
        for (frame, &start) in table.frames.iter().zip(&starts) {
            let first = columns.partition_point(|&a| a < frame.top);
            assert_eq!(first, (start.max(1) - 1).saturating_sub(2), "{name}");
        }
    }
}

#[test]
fn sparse_strip_uses_the_photo_and_keeps_full_measured_gates() {
    use crate::protocol::data::PerforationInformation;
    const LENGTH: u32 = 5958;
    const COLS: usize = 772;
    let perfs = PerfInformation {
        perfs: (0..COLS)
            .map(|x| PerforationInformation {
                perf_number: (x / 18) as u16,
                pulse_number: (x % 18 * 6) as u8,
                ..Default::default()
            })
            .collect(),
    };
    let kept: Vec<_> = (0..COLS).collect();
    let columns = addresses(&perfs, 4000, &kept);
    let positions = [0, 0, 30, 148, 174];
    let mut plane = vec![0u16; COLS * 96];
    for y in 0..96 {
        let row = &mut plane[y * COLS..][..COLS];
        row[..300].fill(60000);
        // Short printed label, then blank leader, then the only photograph.
        row[9..37].fill(if y % 2 == 0 { 0 } else { 60000 });
        row[630..767].fill(if y % 2 == 0 { 10000 } else { 50000 });
    }
    let detect = |plane: &[u16], starts: &[usize]| {
        let image = Image {
            colors: vec![plane; 3],
            ir: &[],
            rows: 96,
            cols: COLS,
            stride: COLS,
            bits: 16,
        };
        let mut t = table(&perfs, 4000, &kept, lines(starts));
        let isolated = recover_strip(&mut t, &image, &columns, &perfs, &kept, 5, LENGTH);
        (isolated, t)
    };
    let (chosen, recovered) = detect(&plane, &positions);
    assert_eq!(chosen, Some(4));
    assert_eq!(recovered.frames.len(), 5);
    assert!(
        recovered
            .frames
            .windows(2)
            .all(|p| p[0].top + LENGTH <= p[1].top)
    );
    let last = recovered.frames[4];
    assert!(last.top <= columns[630] && last.top + LENGTH >= columns[766]);
    assert!(last.top + LENGTH <= columns[COLS - 1]);
    for &p in &recovered.frames {
        let steps = frame_positions(&perfs, &kept, 41, p, -41..=41).unwrap();
        assert_eq!(steps[1], (0, p));
    }
    // A repeated search can also put the last window partway into the photo.
    assert_eq!(
        detect(&plane, &[0, 177, 296, 437, 668]),
        (chosen, recovered)
    );

    // With slide exposure the leader is no longer saturated. A weak
    // gradient on it and a bright cut edge must not change the selection.
    for (y, row) in plane.as_chunks_mut::<COLS>().0.iter_mut().enumerate() {
        row[145..296].fill(50000 + y as u16 * 160);
        row[770] = if y % 2 == 0 { 0 } else { 65000 };
    }
    assert_eq!(detect(&plane, &[1, 144, 359, 497, 630]).0, Some(4));
    for row in plane.as_chunks_mut::<COLS>().0 {
        row.copy_within(630..767, 345);
    }
    let regular = [35, 179, 323, 467, 611];
    assert_eq!(
        detect(&plane, &regular),
        (None, table(&perfs, 4000, &kept, lines(&regular)))
    );
    plane.fill(0);
    let (chosen, blank) = detect(&plane, &positions);
    assert_eq!(chosen, None);
    assert!(
        blank
            .frames
            .windows(2)
            .all(|p| p[0].top + LENGTH <= p[1].top)
    );
}
