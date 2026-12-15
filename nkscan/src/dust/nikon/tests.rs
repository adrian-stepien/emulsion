use super::*;
use crate::dust::{ALPHA, Cleaner, Model, Options};

fn encode(density: f32) -> u16 {
    encode_at_depth(density, SampleDepth::Bits16)
}

#[test]
fn flat_slides_only_replace_the_parts_of_calibration_they_can_measure() {
    let saved = Calibration {
        c: 0.01,
        ir_ref: 65_000.0,
    };
    let measure = |ir| {
        calibrate_with_fallback(
            &Prescan {
                red: &[28_000; 80],
                ir: &[ir; 80],
                rows: 8,
                cols: 10,
            },
            Film::Positive,
            SampleDepth::Bits16,
            Some(&saved),
        )
        .unwrap()
    };
    let dark = measure(0);
    assert_eq!((dark.c, dark.ir_ref), (saved.c, saved.ir_ref));
    let clear = measure(44_000);
    assert_eq!(clear.c, saved.c);
    assert!(clear.ir_ref < saved.ir_ref);
}

#[test]
fn encoded_densities_match_nikon() {
    // Fingerprint of all 65,536 integer density outputs from ICEDLL 3.0.0.4012.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for density in 0..=u16::MAX {
        for byte in encode(f32::from(density)).to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    assert_eq!(hash, 0x8859_da8f_1fd2_51b6);
    assert_eq!(encode(65_534.496), 65_523);
    assert_eq!(encode(65_534.5), u16::MAX);
    assert_eq!(encode(66_000.0), u16::MAX);
    assert_eq!(encode(-100.0), 0);
}

#[test]
fn parallel_grain_matches_one_continuous_stream() {
    // Two tiles, a short final band, and densities on both edges of
    // the grain interval. Warm-up draws must carry into the next frame.
    let (cols, rows, first_row) = (311, 2 * BAND + 5, 6);
    let options = Options {
        model: Model::Ls5000,
        quality: Quality::Fine,
        dpi: 4000,
    };
    let cal = Calibration {
        c: 0.02,
        ir_ref: 63000.0,
    };
    for depth in [SampleDepth::Bits14, SampleDepth::Bits16] {
        let p = Params::at_depth(&options, &cal, depth);
        assert!(!p.clamp_l3);
        let [low, high] = p.eta.map(f64::from);
        let mut rebuilt: Vec<_> = (0..6).map(|_| Rebuilt::default()).collect();
        for row in 0..rows + first_row {
            for x in (row % 5..cols).step_by(5) {
                let tile = &mut rebuilt[2 * (row / BAND) + usize::from(x >= cols.div_ceil(2))];
                tile.at.push(((row % BAND) * cols + x) as u32);
                tile.density.push([
                    low,
                    (low + high) / 2.0,
                    if x % 3 == 0 { high } else { high - 20.0 },
                ]);
            }
        }
        // A per-line calibration with the same settings forces serial output.
        let mut serial = p.clone();
        serial.lines.push(RowCalibration {
            dye: cal.clone(),
            clamp: false,
            bypass: false,
        });
        let (mut a, mut b) = (INITIAL_SEED, INITIAL_SEED);
        for _ in 0..2 {
            let mut rgb = [1, 12345, u16::MAX].map(|v| vec![v; rows * cols]);
            let mut expected = rgb.clone();
            let run = |rgb: &mut [Vec<u16>; 3], params, seed: &mut u32| {
                write(
                    rgb.each_mut().map(Vec::as_mut_slice),
                    params,
                    &rebuilt,
                    cols,
                    2,
                    first_row,
                    seed,
                )
            };
            assert_eq!(
                run(&mut rgb, &p, &mut a),
                run(&mut expected, &serial, &mut b)
            );
            assert_eq!(a, b);
            assert_eq!(rgb, expected);
        }
    }
}

#[test]
fn grain_matches_nikon() {
    let mut grain = Grain::new([38_327.95, 65_475.55], ALPHA, INITIAL_SEED);
    for (density, channel, state, bits) in [
        (38_327.95, 0, 12_357, 0),
        (38_327.96, 0, 1_544_626, 0xbf3a_89ff_4fd2_3079),
        (32_000.0, 0, 1_544_626, 0),
        (48_000.125, 1, 8_528_875, 0x4016_16d4_f5a7_9c78),
        (62_810.44, 2, 9_144_768, 0x4039_1023_0ec2_390d),
        (65_535.0, 2, 9_144_768, 0),
        (65_475.547, 2, 2_245_313, 0xbf36_9bbd_38eb_d0d8),
        (35_435.13, 2, 2_245_313, 0),
        (65_475.555, 0, 2_245_313, 0),
        (57_003.125, 1, 12_228_670, 0x4065_0216_352a_44b5),
    ] {
        assert_eq!(grain.noise(density, channel).to_bits(), bits);
        assert_eq!(grain.state, state);
    }
}

#[test]
fn repaired_rgb_matches_nikon_across_resolutions() {
    fn film_with_dust(rows: usize, cols: usize) -> [Vec<u16>; 4] {
        let mut planes = std::array::from_fn(|_| Vec::with_capacity(rows * cols));
        for y in 0..rows {
            for x in 0..cols {
                let values = [
                    18_000 + (83 * x + 43 * y + 7 * x * y % 997) % 6_000,
                    15_000 + (89 * x + 67 * y + 3 * x * y % 701) % 5_100,
                    3_500 + (107 * x + 119 * y + 5 * x * y % 743) % 19_000,
                    46_000 + (29 * x + 17 * y + x * y % 73) % 2_111,
                ];
                let attenuation = if (12..=15).contains(&x) && y % 11 < 7 {
                    8
                } else if (x + 2 * y) % 29 == 0 {
                    3
                } else {
                    1
                };
                for (plane, value) in planes.iter_mut().zip(values) {
                    plane.push((value / attenuation) as u16);
                }
            }
        }
        planes
    }

    // Width 33 leaves nine unused prescan columns. The main scan ends
    // partway through an input block and has repairs in the final row.
    let [pre_red, _, _, pre_ir] = film_with_dust(26, 33);
    let calibration = calibrate_ls5000(
        &Prescan {
            red: &pre_red,
            ir: &pre_ir,
            rows: 26,
            cols: 33,
        },
        Film::Positive,
    )
    .unwrap();
    assert_eq!(calibration.c.to_bits(), 0x3da6_0adf);
    assert_eq!(calibration.ir_ref.to_bits(), 63_935.574_f32.to_bits());

    let (rows, cols) = (43, 71);
    let [red, green, blue, ir] = film_with_dust(rows, cols);
    // Interleaved RGB16 output from ICEDLL 3.0.0.4012 with fresh grain state.
    for (dpi, quality, expected) in [
        (1000, Quality::Normal, 0x7089_5a59_2001_70dd),
        (1000, Quality::Fine, 0xd8b7_304e_5d1c_a123),
        (2000, Quality::Normal, 0x7526_0886_8126_160d),
        (2000, Quality::Fine, 0x4a07_5f07_2582_6117),
        (4000, Quality::Normal, 0x2a1f_139c_bc1c_3121),
        (4000, Quality::Fine, 0x685b_66e4_7df7_3783),
    ] {
        let (mut r, mut g, mut b) = (red.clone(), green.clone(), blue.clone());
        let options = Options {
            model: Model::Ls5000,
            quality,
            dpi,
        };
        super::super::clean(
            [&mut r, &mut g, &mut b],
            &ir,
            &calibration,
            rows,
            cols,
            &options,
        );
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for ((r, g), b) in r.into_iter().zip(g).zip(b) {
            for byte in [r, g, b].into_iter().flat_map(u16::to_le_bytes) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(hash, expected, "{dpi} dpi {quality:?}");
    }
}

#[test]
fn main_scan_calibration_matches_nikon_without_a_prescan() {
    let (rows, cols) = (63, 100);
    let [mut red, mut green, mut blue, mut ir]: [Vec<u16>; 4] =
        std::array::from_fn(|_| Vec::with_capacity(rows * cols));
    for y in 0..rows {
        for x in 0..cols {
            let r = (17_000 + (x * 113 + y * 491) % 22_000) as u16;
            let infrared = (38_000 + (x * 33 + y * 229) % 18_000) as u16;
            red.push(r);
            green.push(r + 4_000);
            blue.push(r / 2);
            ir.push(if (51..60).contains(&x) {
                infrared / 4
            } else {
                infrared
            });
        }
    }

    // ICEDLL 3.0.0.4012, fresh context and grain seed for each case.
    for (film, dpi, quality, expected) in [
        (Film::Positive, 1000, Quality::Fine, 0xc2de_b163_00cb_a436),
        (Film::Positive, 2000, Quality::Normal, 0x52f6_e45e_c45c_334b),
        (Film::Positive, 4000, Quality::Fine, 0xb2d1_1164_8c75_934c),
        (Film::Positive, 4000, Quality::Normal, 0x6133_dd1d_6ef3_cb3a),
        (Film::Negative, 4000, Quality::Fine, 0x9b94_7ff7_9480_8795),
    ] {
        let (mut r, mut g, mut b) = (red.clone(), green.clone(), blue.clone());
        super::super::Cleaner::default().clean_ls5000_without_prescan(
            [&mut r, &mut g, &mut b],
            &ir,
            (rows, cols),
            film,
            dpi,
            quality,
        );
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for ((r, g), b) in r.into_iter().zip(g).zip(b) {
            for byte in [r, g, b].into_iter().flat_map(u16::to_le_bytes) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(hash, expected, "{film:?} {dpi} dpi {quality:?}");
    }
}

#[test]
fn kind9_matches_nikon_with_each_buffer_depth() {
    let (rows, cols) = (43, 71);
    let (prescan_rows, prescan_cols) = (26, 33);
    for (depth, expected) in [
        (
            SampleDepth::Bits14,
            [
                [
                    0xbc48_766a_e59a_6392,
                    0x3f5b_52c9_cb4d_862b,
                    0xf134_081c_9b2c_cf7f,
                    0xc516_43e2_12a5_241d,
                ],
                [
                    0x2abc_248e_6926_6927,
                    0x3873_2f15_1359_6f8a,
                    0x8620_d0f3_2040_7167,
                    0xe35c_ef72_281f_9601,
                ],
                [
                    0x1b0f_ce65_9aa0_b0b0,
                    0x5b66_8425_6166_8bec,
                    0xdb4a_0a2c_e77a_6891,
                    0xb3ef_2e89_202e_9cb7,
                ],
            ],
        ),
        (
            SampleDepth::Bits16,
            [
                [
                    0x777f_9fdb_5d8a_a690,
                    0x1503_9a6c_746f_87ef,
                    0xbfb3_713c_f44d_2592,
                    0x536e_6565_b846_c656,
                ],
                [
                    0x5aaf_ddcd_f79c_a699,
                    0x78f9_9323_c8fe_0153,
                    0x869a_c7b4_6ed2_167f,
                    0xd285_d721_0606_a148,
                ],
                [
                    0x00f4_568b_0a0a_3b48,
                    0x78ab_1bf9_85f9_5e5f,
                    0x4734_e41d_bf75_1fdb,
                    0x96f7_ec47_6c0a_c9f6,
                ],
            ],
        ),
    ] {
        let sample = |v| match depth {
            SampleDepth::Bits14 => v,
            SampleDepth::Bits16 => (v << 2) | (v >> 12),
        };
        let [mut red, mut green, mut blue, mut ir] =
            std::array::from_fn(|_| Vec::with_capacity(rows * cols));
        let marks = [
            (22_usize, 22_usize, 30, 1),
            (8, 14, 16, 4),
            (64, 40, 5, 3),
            (50, 2, 40, 2),
            (27, 0, 23, 1),
        ];
        for y in 0_usize..rows {
            for x in 0_usize..cols {
                let gain = marks
                    .iter()
                    .find(|&&(mx, my, _, radius)| {
                        x.abs_diff(mx) <= radius && y.abs_diff(my) <= radius
                    })
                    .map_or(100, |mark| mark.2);
                let r = (7000 + (x * 83 + y * 97) % 7000) * gain / 100;
                let infrared = (14400 + (x * 13 + y * 11) % 1400) * gain / 100;
                red.push(sample(r as u16));
                green.push(sample((r / 2) as u16));
                blue.push(sample((r / 4) as u16));
                ir.push(sample(infrared as u16));
            }
        }
        let (mut pre_red, mut pre_ir) = (Vec::new(), Vec::new());
        for y in 0..prescan_rows {
            for x in 0..prescan_cols {
                let r = 7000 + (x * 128 + y * 243) % 7550;
                let mut infrared = 13050 + (x * 53 + y * 71) % 1800;
                if (8..17).contains(&y) && (7..13).contains(&x) {
                    infrared /= 10;
                }
                pre_red.push(sample(r as u16));
                pre_ir.push(sample(infrared as u16));
            }
        }
        let calibration = calibrate_nikon(
            &Prescan {
                red: &pre_red,
                ir: &pre_ir,
                rows: prescan_rows,
                cols: prescan_cols,
            },
            Film::Positive,
            depth,
        )
        .unwrap();

        // Fingerprints of interleaved RGB output from ICEDLL 3.0.0.4012.
        for (dpi, hashes) in [850, 1000, 2501].into_iter().zip(expected) {
            for ((paired, quality), expected) in [
                (false, Quality::Normal),
                (false, Quality::Fine),
                (true, Quality::Normal),
                (true, Quality::Fine),
            ]
            .into_iter()
            .zip(hashes)
            {
                let (mut r, mut g, mut b) = (red.clone(), green.clone(), blue.clone());
                let colors = [&mut r[..], &mut g[..], &mut b[..]];
                let opts = Options {
                    model: Model::Ls50,
                    quality,
                    dpi,
                };
                let mut cleaner = Cleaner::with_sample_depth(depth);
                if paired {
                    cleaner.clean(colors, &ir, &calibration, rows, cols, &opts);
                } else {
                    cleaner
                        .clean_without_prescan(colors, &ir, (rows, cols), Film::Positive, &opts)
                        .unwrap();
                }
                let mut hash = 0xcbf2_9ce4_8422_2325u64;
                for ((r, g), b) in r.into_iter().zip(g).zip(b) {
                    for byte in [r, g, b].into_iter().flat_map(u16::to_le_bytes) {
                        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                    }
                }
                assert_eq!(
                    hash, expected,
                    "{depth:?} {dpi} dpi {quality:?}, prescan = {paired}"
                );
            }
        }
    }
}

#[test]
fn resolution_profiles_match_nikon_at_the_cutoffs() {
    let calibration = Calibration {
        c: 0.04,
        ir_ref: 57_000.0,
    };
    for (dpi, gain, gamma, amplitude, probe) in [
        (1200, [1.0, 1.05, 1.05], 1.0, [0.007, 0.007, 0.012], 1),
        (1201, [1.0, 1.25, 1.25], 1.05, [0.011, 0.021, 0.013], 4),
        (2500, [1.0, 1.25, 1.25], 1.05, [0.011, 0.021, 0.013], 4),
        (2501, [1.25; 3], 1.10, ALPHA, 4),
    ] {
        let mut options = Options {
            model: Model::Ls5000,
            quality: Quality::Normal,
            dpi,
        };
        let normal = Params::new(&options, &calibration);
        assert_eq!(normal.detail_gain, gain);
        assert_eq!(normal.gamma, [gamma; 3]);
        assert_eq!(normal.grain_amplitude, amplitude);
        assert_eq!(normal.dust_probe_offset, probe);
        options.quality = Quality::Fine;
        let fine = Params::new(&options, &calibration);
        assert_eq!(fine.detail_gain, [1.0; 3]);
        assert_eq!(fine.gamma, normal.gamma);
        assert_eq!(fine.grain_amplitude, normal.grain_amplitude);
        assert_eq!(fine.dust_probe_offset, probe);
    }
}
