use super::hybrid::{Rgb, agreement, density, median, ridge, traces};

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
