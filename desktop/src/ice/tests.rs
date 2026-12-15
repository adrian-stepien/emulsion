use super::hybrid::{Rgb, agreement, density, median, ridge, traces};
use super::*;
use nkscan::scan::profile::OutputGamma;
use tiff::decoder::DecodingResult;

// Run all three repairs over the entire image to check the tiled result.
fn full_passes(w: usize, h: usize, raw: &Rgb, ir: &[u16], normal: &Rgb) -> [Rgb; 3] {
    let [mut a, mut b, mut c] = std::array::from_fn(|_| normal.clone());
    ridge::apply(w, h, raw, ir, &mut a);
    traces::apply(w, h, raw, ir, &mut b);
    density::apply_where(w, h, raw, ir, &mut c, |_, _| true);
    [a, b, c]
}

fn reference(w: usize, h: usize, raw: &Rgb, ir: &[u16], normal: &Rgb) -> Rgb {
    let [a, b, c] = full_passes(w, h, raw, ir, normal);
    median(a, &b, &c)
}

const W: usize = 257;
const H: usize = 219;

fn scratch(visible: bool, infrared: bool, vertical: bool) -> (Rgb, Vec<u16>, Rgb) {
    let mut raw = [32000u16, 40000, 35000].map(|v| vec![v; W * H]);
    let mut ir = vec![49000; W * H];
    let mut normal = raw.clone();
    for y in 30..H - 30 {
        for x in 30..W - 30 {
            let d = if vertical {
                x.abs_diff(W / 2)
            } else {
                y.abs_diff(H / 2)
            };
            if d > 1 {
                continue;
            }
            let i = y * W + x;
            let amount = if d == 0 { 1. } else { 0.4 };
            if infrared {
                ir[i] = (49000. * (1. - 0.1 * amount)) as u16;
            }
            if visible {
                for c in 0..3 {
                    normal[c][i] = (raw[c][i] as f32 * (1. - 0.05 * amount)) as u16;
                    raw[c][i] = (raw[c][i] as f32 * (1. - 0.14 * amount)) as u16;
                }
            }
        }
    }
    (raw, ir, normal)
}

#[test]
fn attenuates_a_shared_line_without_replacing_the_background() {
    for vertical in [false, true] {
        let (raw, ir, n) = scratch(true, true, vertical);
        let out = agreement(W, H, &raw, &ir, &n);
        assert!(out == reference(W, H, &raw, &ir, &n));
        let i = H / 2 * W + W / 2;
        assert!(out[1][i].abs_diff(40000) < n[1][i].abs_diff(40000) / 2);
        for i in 0..W * H {
            for c in 0..3 {
                if raw[c][i] == n[c][i] {
                    assert_eq!(out[c][i], n[c][i]);
                }
                assert!(out[c][i] > 0 && out[c][i] < 65535);
            }
        }
    }
}

#[test]
fn leaves_single_channel_controls_alone() {
    for (visible, ir_mark) in [(true, false), (false, true), (false, false)] {
        let (raw, ir, n) = scratch(visible, ir_mark, false);
        assert!(agreement(W, H, &raw, &ir, &n) == n);
        for out in full_passes(W, H, &raw, &ir, &n) {
            assert!(out == n);
        }
    }
}

#[test]
fn minority_estimates_do_not_change_the_result() {
    let plane = |values: [u16; 4]| [(); 3].map(|_| values.to_vec());
    let a = plane([0, 30000, 65535, 30010]);
    let b = plane([30000, 30010, 30000, 30020]);
    let c = plane([30000, 29990, 30000, 30000]);
    assert_eq!(median(a, &b, &c), plane([30000, 30000, 30000, 30010]));
}

#[test]
fn tiled_path_matches_full_passes_at_edges() {
    let mut state = 42u32;
    let mut rand = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 16) as u16
    };
    for (w, h) in [(1, 1), (16, 17), (25, 38), (57, 63), (129, 127)] {
        let ir: Vec<_> = (0..w * h).map(|_| rand()).collect();
        let raw = [(); 3].map(|_| (0..w * h).map(|_| rand()).collect::<Vec<_>>());
        assert!(agreement(w, h, &raw, &ir, &raw) == reference(w, h, &raw, &ir, &raw));
    }
}

#[test]
fn repairs_ignore_density_rounding_and_distinguish_hybrid() {
    let before = [
        vec![1234, 800, 399, 5200, 6000],
        vec![8800; 5],
        vec![14000; 5],
    ];
    let table = nkscan::dust::ls5000_unrepaired_rgb16();
    let mut normal = before.clone().map(|plane| {
        plane
            .into_iter()
            .map(|n| table[n as usize])
            .collect::<Vec<_>>()
    });
    normal[0][1] += 30;
    let mut hybrid = normal.clone();
    hybrid[2][4] += 90;
    let map = Changes::measure(&before, &hybrid, Some(&normal));
    assert_eq!((map.count, map.hybrid), (1, 1));
    let pixels = map.overlay([5, 1], true);
    assert_eq!(map.overlay([5, 1], false).pixels()[1].a(), 0);
    assert_eq!(pixels.pixels()[0].a(), 0);
    assert_ne!(pixels.pixels()[1], pixels.pixels()[4]);
}

#[test]
fn sample_has_ice_repairs_and_embedded_passes() -> Result<()> {
    let mut studio = crate::studio::Studio::default();
    let path = studio.open_sample()?;
    let saved = fs::read(&path)?;
    let scan = preview::open_scan(&path)?;
    assert!(scan.comparison.is_some() && scan.planes.ir.is_some());
    for mode in [Mode::Normal, Mode::Fine, Mode::Hybrid] {
        let corrected =
            preview::review_ice(&path, IceReview::Nkscan(mode), scan.scan_version.unwrap())?;
        let map = corrected.changes.unwrap();
        assert!(
            map.strong > 10 && map.count < map.len / 10,
            "{mode:?} · {} displayed / {} total",
            map.strong,
            map.count
        );
    }
    assert_eq!(fs::read(&path)?, saved);
    Ok(())
}

#[test]
fn saved_ice_matches_full_resolution_references() -> Result<()> {
    let mut studio = crate::studio::Studio::default();
    let source = studio.open_sample()?;
    let original = fs::read(&source)?;
    let opened = preview::open_scan(&source)?;
    let version = opened.scan_version.unwrap();
    let path = roll::matching_tiff(&source)?;
    let mut target = opened.saved_tiff.unwrap().target.unwrap();
    for mode in [Mode::Fine, Mode::Hybrid, Mode::Normal] {
        let (mut expected, _, _) = preview::read_dng(&source, Some(version))?;
        let (w, h) = expected.dimensions;
        let meta = expected.metadata.as_ref().unwrap();
        assert_eq!(meta.crop, [0, 0, w, h]);
        let gamma = OutputGamma::new(meta.gamma.value()).unwrap();
        let raw = (mode == Mode::Hybrid).then(|| expected.rgb.clone());
        let quality = match mode {
            Mode::Fine => Quality::Fine,
            Mode::Normal | Mode::Hybrid => Quality::Normal,
        };
        expected.clean_rgb(meta.film, quality)?;
        if let Some(raw) = raw {
            expected.rgb = reference(w as usize, h as usize, &raw, &expected.ir, &expected.rgb);
        }
        let preview = preview::review_ice(&source, IceReview::Nkscan(mode), version)?;
        let display = preview::frame_rgb(&preview::master_image(&expected), None);
        assert!(preview.image == display.image, "{mode:?} preview differs");

        target = Update {
            source: source.clone(),
            version,
            path: path.clone(),
            target,
            mode,
        }
        .write(|| Ok(()))?;
        let reopened = preview::open_scan(&source)?;
        assert_eq!(reopened.nkscan_ice, Some(mode));
        assert_eq!(reopened.saved_tiff.unwrap().target, Some(target));
        assert!(reopened.comparison.is_some());

        let mut decoder = Decoder::new(BufReader::new(File::open(&path)?))?;
        assert_eq!(decoder.dimensions()?, (w, h));
        assert_eq!(decoder.colortype()?, ColorType::RGB(16));
        let DecodingResult::U16(pixels) = decoder.read_image()? else {
            panic!("Expected 16-bit TIFF");
        };
        let (pixels, trailing) = pixels.as_chunks::<3>();
        assert!(trailing.is_empty());
        assert_eq!(pixels.len(), w as usize * h as usize);
        for (i, &pixel) in pixels.iter().enumerate() {
            let rgb = expected
                .rgb
                .each_ref()
                .map(|plane| gamma.encode_16(plane[i]));
            assert_eq!(pixel, rgb, "{mode:?} TIFF pixel {i}");
        }
    }
    assert!(fs::read(source)? == original);
    Ok(())
}
