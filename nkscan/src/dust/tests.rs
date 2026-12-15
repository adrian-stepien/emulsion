use super::*;

#[test]
fn density_tables_match_nikon() {
    // Fingerprints of the two little-endian f32 tables from Nikon Scan 4.0.3.
    for (depth, expected) in [
        (SampleDepth::Bits16, 0x9ffa_baa1_693d_6b55),
        (SampleDepth::Bits14, 0x33dd_b2e9_6bba_cc98),
    ] {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for density in &depth.table()[..=usize::from(depth.max())] {
            for byte in density.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(hash, expected, "{depth:?}");
    }
}

#[test]
fn ls5000_writes_unrepaired_pixels_like_nikon() {
    // Captured from a full RGB ramp with opaque IR in ICEDLL profile 8.
    let plane: Vec<u16> = (0..=u16::MAX).collect();
    let [mut red, mut green, mut blue] = std::array::from_fn(|_| plane.clone());
    let ir = vec![0; plane.len()];
    let calibration = Calibration {
        c: 0.14,
        ir_ref: 57_805.844,
    };
    let options = Options {
        model: Model::Ls5000,
        quality: Quality::Normal,
        dpi: 4000,
    };
    assert_eq!(
        clean(
            [&mut red, &mut green, &mut blue],
            &ir,
            &calibration,
            256,
            256,
            &options
        ),
        0
    );
    assert_eq!(red, green);
    assert_eq!(red, blue);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for sample in red {
        for byte in sample.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    assert_eq!(hash, 0x8d4d_a741_e8ff_374d);
}

#[test]
fn ls5000_gate_and_weight_match_nikon_at_4000_dpi() {
    const ROWS: usize = 16;
    const COLS: usize = 19;
    let (mut red, mut ir) = (Vec::new(), Vec::new());
    for y in 0..ROWS {
        for x in 0..COLS {
            red.push((6_000 + (1_327 * x + 983 * y + 104 * x * y) % 48_001) as u16);
            ir.push((1_000 + (2_507 * x + 1_983 * y + 135 * x * y) % 64_000) as u16);
        }
    }
    let frame = Frame {
        ir: &ir,
        colors: [&red; 3],
        rows: ROWS,
        first_row: 0,
        cols: COLS,
        pitch: COLS,
        left: 0,
        own: 0..COLS,
    };
    let options = Options {
        model: Model::Ls5000,
        quality: Quality::Normal,
        dpi: 4000,
    };
    let calibration = Calibration {
        c: 0.14,
        ir_ref: 64_548.816,
    };
    let (mut gates, mut weights) = (Vec::new(), Vec::new());
    gate_and_weigh(
        &frame,
        &Params::new(&options, &calibration),
        &mut gates,
        &mut weights,
        0,
        ROWS,
    );
    for (rows, expected) in [
        (gates, 0x8f83_c037_f15a_d79d),
        (weights, 0x5bb1_c02b_6acb_5bcd),
    ] {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for row in &rows {
            for value in &inner(row)[..COLS] {
                for byte in value.to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
        assert_eq!(hash, expected);
    }
}

#[test]
fn ls5000_keeps_nikons_grain_sequence_between_frames() {
    let (cols, rows) = (32, 24);
    let len = cols * rows;
    let calibration = Calibration {
        c: 0.14,
        ir_ref: 64_548.816,
    };
    let options = Options {
        model: Model::Ls5000,
        quality: Quality::Fine,
        dpi: 4000,
    };
    let ir = vec![49_000; len];
    let mut cleaner = Cleaner::default();
    for seed in [15_449_893, 5_478_690] {
        let [mut red, mut green, mut blue] =
            [26_000, 20_000, 16_000].map(|sample| vec![sample; len]);
        assert_eq!(
            cleaner.clean(
                [&mut red, &mut green, &mut blue],
                &ir,
                &calibration,
                rows,
                cols,
                &options
            ),
            len,
        );
        assert_eq!(cleaner.grain_seed, seed);
    }
}

#[test]
fn ls5000_calibration_matches_nikon_prescans() {
    // Calibration from Nikon Scan 4.0.3 ICEDLL, profile 8, with 16-bit samples.
    for (cols, rows, film, reversed_ir, leakage, reference) in [
        (32, 24, Film::Positive, false, 0x3d2b_74bc, 0x477b_c7b5),
        (37, 28, Film::Positive, false, 0x3d29_a84c, 0x477b_cdb2),
        (37, 28, Film::Negative, false, 0x3d29_f571, 0x477b_ce04),
        (24, 24, Film::Positive, false, 0x3d46_7f65, 0x477b_ed52),
        (16, 16, Film::Positive, false, 0x3e0f_5c29, 0x4761_cdd8),
        (17, 7, Film::Positive, false, 0x3e0f_5c29, 0x4761_cdd8),
        (32, 24, Film::Positive, true, 0x3d4d_5b02, 0x4779_2290),
    ] {
        let mut red = Vec::with_capacity(rows * cols);
        let mut ir = Vec::with_capacity(rows * cols);
        for y in 0..rows {
            for x in 0..cols {
                let r = 6_000 + (1_327 * x + 983 * y + 104 * x * y) % 48_001;
                red.push(r as u16);
                let dark =
                    cols == 16 || (cols == 24 && (5..11).contains(&y) && (3..20).contains(&x));
                let base = if reversed_ir {
                    50_000 - r / 10
                } else {
                    50_000 + r / 10
                };
                let i = if dark {
                    8_847
                } else {
                    base + (151 * x + 113 * y + 198 * x * y) % 2_289 - 1_144
                };
                ir.push(i as u16);
            }
        }
        let calibration = calibrate_ls5000(
            &Prescan {
                red: &red,
                ir: &ir,
                rows,
                cols,
            },
            film,
        )
        .expect("valid prescan");
        assert_eq!(
            calibration.c.to_bits(),
            leakage,
            "{cols} by {rows}, {film:?}"
        );
        assert_eq!(
            calibration.ir_ref.to_bits(),
            reference,
            "{cols} by {rows}, {film:?}"
        );
    }
}

/// Without a clear 8x8 tile to measure it, the leakage is the one ICE keeps for the film
#[test]
fn every_profile_scales_the_far_edge_more() {
    // The dead zone in `rebuild_at` adds its two sides, which is exact only if `a_hi >= a_lo`
    for profile in &PROFILES {
        for &(a_hi, a_lo) in profile.a.iter().flatten() {
            assert!(a_hi >= a_lo && a_lo > 0.0, "{a_hi} {a_lo}");
        }
    }
}

#[test]
fn an_unmeasured_leakage_is_the_film_default() {
    let (rows, cols) = (16, 16);
    // Clear and dense pixels alternate, so clear film exists but no tile is clear throughout
    let ir: Vec<u16> = (0..rows * cols)
        .map(|i| {
            if (i / cols + i % cols) % 2 == 0 {
                50000
            } else {
                1000
            }
        })
        .collect();
    let red = vec![30000; rows * cols];
    let prescan = Prescan {
        red: &red,
        ir: &ir,
        rows,
        cols,
    };

    for (film, c) in [
        (Film::Positive, 0.14),
        (Film::Kodachrome, 0.14),
        (Film::Negative, 0.17),
        (Film::MonochromeNegative, 0.17),
    ] {
        let cal = calibrate(&prescan, film).expect("clear film");
        assert_eq!(cal.c, c, "{film:?}");
    }
}

/// A fixed noise in `[-0.5, 0.5)` per pixel and stream
fn noise(i: usize, stream: usize) -> f32 {
    uniform(i, stream) - 0.5
}

/// Flat film with 1% noise and infrared metered to 85%, crossed by
/// scratches three columns wide that block `depths` of the light in every
/// channel. Answers how much of the lost red each scratch got back
fn recovered(depths: &[f32]) -> Vec<f64> {
    const ROWS: usize = 200;
    const PITCH: usize = 100;
    let cols = PITCH * depths.len();
    let depth = |x: usize| (x % PITCH >= 50 && x % PITCH < 53).then(|| depths[x / PITCH]);

    let scene = [30_000.0, 20_000.0, 15_000.0];
    let truth: [Vec<u16>; 3] = std::array::from_fn(|c| {
        (0..ROWS * cols)
            .map(|i| (scene[c] * (1.0 + 0.01 * noise(i, c))) as u16)
            .collect()
    });
    let mut ir: Vec<u16> = (0..ROWS * cols)
        .map(|i| (M * 0.85 * (1.0 + 0.01 * noise(i, 3))) as u16)
        .collect();
    let mut planes = truth.clone();
    for i in 0..ROWS * cols {
        if let Some(d) = depth(i % cols) {
            for plane in &mut planes {
                plane[i] = (f32::from(plane[i]) * (1.0 - d)) as u16;
            }
            ir[i] = (f32::from(ir[i]) * (1.0 - d)) as u16;
        }
    }
    let dirty = planes[0].clone();

    let cal = calibrate_ls5000(
        &Prescan {
            red: &planes[0],
            ir: &ir,
            rows: ROWS,
            cols,
        },
        Film::Positive,
    )
    .expect("clear film");
    let opts = Options {
        model: Model::Ls5000,
        quality: Quality::Normal,
        dpi: 4000,
    };
    let [r, g, b] = &mut planes;
    clean([r, g, b], &ir, &cal, ROWS, cols, &opts);

    (0..depths.len())
        .map(|n| {
            let (mut lost, mut back) = (0.0, 0.0);
            for y in 10..ROWS - 10 {
                for x in n * PITCH + 50..n * PITCH + 53 {
                    let i = y * cols + x;
                    lost += f64::from(truth[0][i]) - f64::from(dirty[i]);
                    back += f64::from(planes[0][i]) - f64::from(dirty[i]);
                }
            }
            back / lost
        })
        .collect()
}

/// A scratch that takes 3% off the infrared is rebuilt, with the infrared
/// metered to 85% as the host meter does. Before, the gate moved with the
/// metering target and let through anything under about 17%
#[test]
fn shallow_scratches_are_rebuilt() {
    let depths = [0.03, 0.05, 0.10, 0.30];
    // The LS-5000 DLL's mean recovery for this frame and calibration.
    let nikon = [0.754_569, 0.950_889, 0.976_114, 1.002_830];
    for (depth, (back, expected)) in depths
        .into_iter()
        .zip(recovered(&depths).into_iter().zip(nikon))
    {
        assert!(
            (back - expected).abs() < 0.001,
            "a {depth} scratch recovered {back:.4}, Nikon recovered {expected:.4}"
        );
    }
}
