use super::*;

const W: usize = 768;
const H: usize = 512;

fn rgb(g: &[u16]) -> Image<'_> {
    Image {
        colors: vec![g, g, g],
        ir: &[],
        rows: H,
        cols: W,
        stride: W,
        bits: 16,
    }
}

#[test]
fn streak_check_requires_a_complete_frame_and_allows_rgb_only() {
    let g = vec![16384; W * H];
    let mut image = rgb(&g);
    image.cols = W / 2;
    assert!(analyse(&image, 4000, Film::Negative).is_none());
    image.cols = W;
    assert!(analyse(&image, 4000, Film::Negative).is_some());
}

#[test]
fn compare_only_distinct_matching_captures_and_require_five_of_six() {
    let mut history = History::default();
    let mut g = vec![20000; W * H];
    for i in 0..6 {
        g.fill(20000 + i as u16 * 10);
        g[200 * W..201 * W].fill(19000);
        g[(300 + i) * W..(301 + i) * W].fill(18500);
        if i > 0 {
            g[100 * W..101 * W].fill(18500);
        }
        if i > 1 {
            g[130 * W..131 * W].fill(18500);
        }
        g[150 * W..150 * W + 10].fill(1000);
        let report = analyse(&rgb(&g), 4000, Film::Negative).unwrap();
        history.record(&report);
        history.record(&report);
        let frames = history.comparable(&report);
        assert_eq!(frames.len(), i + 1);
        if i < 5 {
            assert!(recurring(&frames).is_empty());
        } else {
            assert_eq!(recurring(&frames), vec![(100, 5), (200, 6)]);
        }
    }
    for (dpi, film) in [(2000, Film::Negative), (4000, Film::Positive)] {
        let other = analyse(&rgb(&g), dpi, film).unwrap();
        assert!(history.comparable(&other).is_empty());
    }
    let old = history.reports[0].clone();
    g.fill(30000);
    let new = analyse(&rgb(&g), 4000, Film::Negative).unwrap();
    history.replace(Some(&old), &new);
    assert_eq!(history.reports.len(), 6);
    assert!(history.reports.iter().all(|r| r.id != old.id));
}

#[test]
fn detects_a_one_percent_streak_only_when_it_stays_on_the_same_sensor_row() {
    let sample = include_bytes!("../../../docs/Emulsion-Sample.dng");
    let mut master = hdri::read(std::io::Cursor::new(sample)).unwrap();
    let width = master.dimensions.0 as usize;
    let shift = master.dimensions.1 as usize / MIN_FRAMES * width;
    let mut originals = History::default();
    let mut marked = History::default();
    for frame in 0..MIN_FRAMES {
        // Move the scene between exposures. Only the scanner streak stays fixed.
        for plane in &mut master.rgb {
            plane.rotate_left(shift);
        }
        originals.replace(None, &from_master(&master).unwrap());
        let green = master.rgb[1].clone();
        for row in [100, 200 + frame * 27] {
            for pixel in &mut master.rgb[1][row * width..(row + 1) * width] {
                *pixel = (u32::from(*pixel) * 99 / 100) as u16;
            }
        }
        marked.replace(None, &from_master(&master).unwrap());
        master.rgb[1] = green;
    }
    assert!(originals.warning().is_none());
    assert_eq!(marked.warning().unwrap().row, 100);
}

#[test]
fn new_lines_get_flagged_after_a_long_clean_run_and_clear_when_gone() {
    let mut history = History::default();
    let mut g = vec![0; W * H];
    for i in 0..24 {
        g.fill(20000 + i);
        if (12..18).contains(&i) {
            g[100 * W..101 * W].fill(19000);
        }
        let r = analyse(&rgb(&g), 4000, Film::Negative).unwrap();
        history.replace(None, &r);
        assert_eq!(history.warning().is_some(), (16..19).contains(&i));
    }
}
