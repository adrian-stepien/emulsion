use super::*;
use crate::scan::ls5000::raster_indices;

#[test]
fn rotation_matches_scanner_order_including_partial_strips() {
    for (sensor, feed) in [(1, 1), (67, 1), (1, 129), (64, 128), (197, 131)] {
        let input: Vec<_> = (0..sensor * feed).map(|i| i as u16).collect();
        let raster = to_raster(&input, sensor, feed);
        assert!(
            raster
                .iter()
                .copied()
                .eq(raster_indices(sensor, feed).map(|i| input[i]))
        );
        let mut host = vec![0; input.len()];
        from_raster(&raster, &mut host, sensor, feed);
        assert_eq!(host, input);
    }
}

fn ls5000_ice_fixture(dpi: u32) -> (Samples, Pass) {
    use crate::protocol::image::Layout;

    let (sensor, feed) = (96, 64);
    let host_index = |x, y| (sensor - 1 - x) * feed + y;
    let mut planes = [0; 4].map(|_| vec![0; sensor * feed]);
    for y in 0..feed {
        for x in 0..sensor {
            let rgb_ir = [
                20_000 + (543 * x + 339 * y) % 33_000,
                24_000 + (666 * x + 371 * y) % 30_000,
                27_000 + (451 * x + 271 * y) % 28_000,
                27_000 + (441 * x + 109 * y) % 33_000,
            ];
            let scratch = (16..46).contains(&y) && ((31..34).contains(&x) || x == 60);
            for ((plane, sample), divisor) in planes.iter_mut().zip(rgb_ir).zip([3, 3, 3, 6]) {
                plane[host_index(x, y)] = (if scratch { sample / divisor } else { sample }) as u16;
            }
        }
    }
    let [r, g, b, ir] = planes;
    let original = Samples {
        colors: vec![r, g, b],
        ir: Some(ir),
    };
    let pass = Pass {
        layout: Layout {
            dpi,
            ..Layout::single_line(sensor as u32, feed as u32, vec![9, 1, 2, 3])
        },
        cooperation: Vec::new(),
        complete: true,
        blocks: feed,
        rows: sensor,
        cols: feed,
    };
    (original, pass)
}

fn scanner_rgb_hash(samples: &Samples, pass: &Pass) -> u64 {
    let mut fingerprint = 0xcbf2_9ce4_8422_2325_u64;
    for y in 0..pass.cols {
        for x in 0..pass.rows {
            let index = (pass.rows - 1 - x) * pass.cols + y;
            for plane in &samples.colors {
                fingerprint = (fingerprint ^ u64::from(plane[index])).wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    fingerprint
}

#[cfg(feature = "tiff-output")]
#[test]
fn negative_fine_preview_and_master_agree_for_the_same_samples() {
    use crate::scan::hdri::{Metadata, Scan, TiffGamma};

    let (mut preview, pass) = ls5000_ice_fixture(500);
    let calibration = dust::Calibration {
        c: 0.01,
        ir_ref: 61_500.0,
    };
    let film = Film::Negative;
    let quality = dust::Quality::Fine;
    let metadata = Metadata {
        model: crate::protocol::model::Model::Ls5000,
        film,
        ice: Some(quality),
        calibration: Some(calibration.clone()),
        gamma: TiffGamma::Linear,
        crop: [0, 0, pass.cols as u32, pass.rows as u32],
    };
    let mut review = Scan::from_capture(&pass, preview.clone(), metadata).unwrap();
    review.clean_rgb(film, quality).unwrap();
    clean_ls5000_raster(
        &mut dust::Cleaner::default(),
        &mut preview,
        &pass,
        Ls5000Calibration::Prescan(&calibration),
        quality,
        [1.0; 3],
        Some(film),
    )
    .unwrap();
    assert_eq!(preview.colors, review.rgb);
    assert_eq!(preview.ir.as_ref(), Some(&review.ir));
}

#[test]
fn ls5000_combined_ice_matches_nikons_285_dpi_pass() {
    let (original, pass) = ls5000_ice_fixture(LS5000_ICE_DPI);
    // Fingerprints from DICE phase 1 in Nikon Scan 4.0.3's ICEDLL.dll.
    for (film, analog_gain, expected) in [
        (
            Film::Positive,
            [1.0; 3],
            [0x6ace_b853_7d83_3457, 0x802b_af62_4b57_7aba],
        ),
        (
            Film::Negative,
            [1.0; 3],
            [0x4b24_891f_a2d5_6a15, 0x2cf6_7657_39cc_ff89],
        ),
        (
            Film::Positive,
            [0.875, 1.25, 1.5],
            [0x99be_9527_7357_b026, 0xde8d_e914_c376_23ea],
        ),
        (
            Film::Negative,
            [0.875, 1.25, 1.5],
            [0x1571_a516_0f34_4110, 0x439a_d977_dfc7_c727],
        ),
    ] {
        for (quality, expected) in [dust::Quality::Normal, dust::Quality::Fine]
            .into_iter()
            .zip(expected)
        {
            let mut samples = original.clone();
            let count = clean_ls5000_raster(
                &mut dust::Cleaner::default(),
                &mut samples,
                &pass,
                Ls5000Calibration::Combined(film),
                quality,
                analog_gain,
                None,
            )
            .unwrap();
            assert!(count > 0);
            assert_eq!(
                scanner_rgb_hash(&samples, &pass),
                expected,
                "{film:?} {quality:?} {analog_gain:?}"
            );
            assert_eq!(samples.ir, original.ir);
        }
    }
}

#[test]
fn ls5000_ice_matches_nikon_when_a_500_dpi_scan_supplies_the_prescan() {
    let (original, pass) = ls5000_ice_fixture(500);
    // Nikon's 0x6005 stage resized a 775 × 519 window to 55 × 36 before
    // the phase-2 call. Scaling the decoded 96 × 64 size gives 54 × 36.
    for (film, expected) in [
        (
            Film::Positive,
            [0x532e_e8f8_714a_aab8, 0x353a_3a73_b081_a1fd],
        ),
        (
            Film::Negative,
            [0x5c6a_4271_fd39_d3bc, 0xac55_d1ef_bfc8_b950],
        ),
    ] {
        for (quality, expected) in [dust::Quality::Normal, dust::Quality::Fine]
            .into_iter()
            .zip(expected)
        {
            let mut samples = original.clone();
            let count = clean_ls5000_raster(
                &mut dust::Cleaner::default(),
                &mut samples,
                &pass,
                Ls5000Calibration::Resized {
                    film,
                    rows: 36,
                    cols: 55,
                },
                quality,
                [0.875, 1.25, 1.5],
                None,
            )
            .unwrap();
            assert!(count > 0);
            assert_eq!(
                scanner_rgb_hash(&samples, &pass),
                expected,
                "{film:?} {quality:?}"
            );
            assert_eq!(samples.ir, original.ir);
        }
    }
}

#[test]
fn ls5000_analog_gain_matches_nikon_in_both_ice_modes() {
    use crate::{protocol::image::Layout, scan::analog_gain::AnalogGain};

    let (rows, cols) = (126, 294);
    let mut colors = vec![Vec::new(); 3];
    let mut infrared = Vec::new();
    for i in 0..rows * cols {
        let scratch = (3833..3910).contains(&i);
        let rgb = [
            20_000 + i * 73 % 38_000,
            12_000 + i * 71 % 11_000,
            16_000 + i * 19 % 25_000,
        ];
        for (plane, value) in colors.iter_mut().zip(rgb) {
            plane.push((if scratch { value / 4 } else { value }) as u16);
        }
        let ir = 42_000 + i * 71 % 22_000;
        infrared.push((if scratch { ir / 40 } else { ir }) as u16);
    }
    let samples = Samples {
        colors,
        ir: Some(infrared),
    };
    let pass = Pass {
        layout: Layout {
            dpi: 4000,
            ..Layout::single_line(cols as u32, rows as u32, vec![9, 1, 2, 3])
        },
        cooperation: Vec::new(),
        complete: true,
        blocks: rows,
        rows,
        cols,
    };
    let analog_gain = AnalogGain::new(0.25, [-0.5, 0.6, -0.125])
        .unwrap()
        .multipliers(Film::Positive);
    // Nikon's resize and gain stages used the same RGBI as the ICE DLL.
    for (quality, reference) in [
        (dust::Quality::Normal, 0x75ac_4ff8_70ad_6671),
        (dust::Quality::Fine, 0x4bca_2e67_3d42_dab9),
    ] {
        let mut processed = samples.clone();
        clean_frame_with(
            &mut dust::Cleaner::default(),
            &mut processed,
            &pass,
            Some(Model::Ls5000),
            Film::Positive,
            quality,
            analog_gain,
        )
        .unwrap();
        let mut fingerprint = 0xcbf2_9ce4_8422_2325_u64;
        for i in 0..rows * cols {
            for plane in &processed.colors {
                fingerprint = (fingerprint ^ u64::from(plane[i])).wrapping_mul(0x100_0000_01b3);
            }
        }
        assert_eq!(fingerprint, reference, "{quality:?}");
        assert_eq!(processed.ir, samples.ir);
    }
}

#[test]
fn paired_ls5000_cleaning_uses_nikons_raster_order() {
    use crate::protocol::image::Layout;

    let (sensor, feed) = (43, 71);
    let len = sensor * feed;
    let original: [Vec<u16>; 4] = [29_000_u16, 21_000, 16_000, 58_000].map(|base| {
        (0..len)
            .map(|i| {
                let value = base + (i * 31 % 7000) as u16;
                if (8..=12).contains(&(i % sensor)) {
                    value / 3
                } else {
                    value
                }
            })
            .collect()
    });
    let [red, _, _, ir] = &original;
    let cal = dust::calibrate_ls5000(
        &dust::Prescan {
            red,
            ir,
            rows: feed,
            cols: sensor,
        },
        Film::Positive,
    )
    .unwrap();
    let to_host = |raster: &[u16]| {
        let mut host = vec![0; len];
        for (host_index, &value) in raster_indices(sensor, feed).zip(raster) {
            host[host_index] = value;
        }
        host
    };
    let [r, g, b, infrared] = original.each_ref().map(|plane| to_host(plane));
    let samples = Samples {
        colors: vec![r, g, b],
        ir: Some(infrared),
    };
    let pass = Pass {
        layout: Layout {
            dpi: 4000,
            ..Layout::single_line(sensor as u32, feed as u32, vec![9, 1, 2, 3])
        },
        cooperation: Vec::new(),
        complete: true,
        blocks: feed,
        rows: sensor,
        cols: feed,
    };
    let [normal, fine] = [dust::Quality::Normal, dust::Quality::Fine].map(|quality| {
        let mut expected = original.clone();
        let [r, g, b, ir] = &mut expected;
        let count = dust::Cleaner::default().clean(
            [r, g, b],
            ir,
            &cal,
            feed,
            sensor,
            &dust::Options {
                model: dust::Model::Ls5000,
                quality,
                dpi: 4000,
            },
        );
        let mut samples = samples.clone();
        let cleaned = clean_ls5000_raster(
            &mut dust::Cleaner::default(),
            &mut samples,
            &pass,
            Ls5000Calibration::Prescan(&cal),
            quality,
            [1.0; 3],
            None,
        )
        .unwrap();
        assert_eq!(cleaned, count);
        assert!(cleaned > 0);
        let [r, g, b, infrared] = expected.each_ref().map(|plane| to_host(plane));
        assert_eq!(samples.colors, vec![r, g, b]);
        assert_eq!(samples.ir, Some(infrared));
        samples.colors
    });
    assert_ne!(normal, fine);
}

#[test]
fn ls5000_selects_ice_using_acquisition_depth_after_averaging() {
    use crate::protocol::image::Layout;

    let (rows, cols) = (43, 71);
    let layout = Layout {
        dpi: 1000,
        bits_per_sample: 14,
        readings_per_line: 4,
        ..Layout::single_line(rows as u32, 2, vec![1, 2, 3, 9])
    };
    assert_eq!(layout.sample_bits(), 16);
    let pass = Pass {
        layout,
        cooperation: Vec::new(),
        complete: true,
        blocks: rows,
        rows,
        cols,
    };

    // Full-range samples from a 14-bit pass, with a strip of attenuated RGBI.
    let planes = [29_000_u16, 21_000, 16_000, 58_000].map(|base| {
        (0..rows * cols)
            .map(|i| {
                let value = base + (i * 31 % 7000) as u16;
                if (34..=37).contains(&(i % cols)) {
                    value / 3
                } else {
                    value
                }
            })
            .collect::<Vec<_>>()
    });
    let [red, green, blue, ir] = planes;
    let calibration = ls5000_calibration_from_scan(
        &dust::Prescan {
            red: &red,
            ir: &ir,
            rows,
            cols,
        },
        pass.layout.dpi,
        Film::Positive,
        1.0,
        None,
    )
    .unwrap();

    let mut samples = Samples {
        colors: vec![red, green, blue],
        ir: Some(ir),
    };
    let mut kind9 = samples.clone();
    let mut kind8 = samples.clone();
    let direct = |data: &mut Samples, model| {
        let [r, g, b] = data.colors.as_mut_slice() else {
            unreachable!();
        };
        dust::clean(
            [r, g, b],
            data.ir.as_deref().unwrap(),
            &calibration,
            rows,
            cols,
            &dust::Options {
                model,
                quality: dust::Quality::Normal,
                dpi: pass.layout.dpi,
            },
        )
    };
    direct(&mut kind9, dust::Model::Ls50);
    direct(&mut kind8, dust::Model::Ls5000);
    clean_frame(&mut samples, &pass, Some(Model::Ls5000), Film::Positive).unwrap();
    assert_eq!(samples.colors, kind9.colors);
    assert_ne!(samples.colors, kind8.colors);
}

#[test]
fn ls5000_calibration_uses_nikons_resize_grid() {
    let (rows, cols) = (126, 294);
    let reds: Vec<_> = (0..rows * cols)
        .map(|i| 20_000 + (i * 73 % 38_000) as u16)
        .collect();
    let infrared: Vec<_> = (0..rows * cols)
        .map(|i| 55_000 + (i * 71 % 10_500) as u16)
        .collect();
    let scan = dust::Prescan {
        red: &reds,
        ir: &infrared,
        rows,
        cols,
    };

    // Sample positions from LS5000.md3 with 294×126 RGBI at 4000 dpi.
    let xs = [
        0, 14, 29, 44, 58, 73, 88, 102, 117, 132, 146, 161, 176, 191, 205, 220, 235, 249, 264, 279,
    ];
    let ys = [0, 15, 31, 47, 63, 78, 94, 110];
    assert_eq!(prescan_axis(cols, xs.len()), xs);
    assert_eq!(prescan_axis(rows, ys.len()), ys);
    let sample = |plane: &[u16]| -> Vec<_> {
        ys.iter()
            .flat_map(|y| xs.iter().map(move |x| plane[y * cols + x]))
            .collect()
    };
    let expected = dust::calibrate_ls5000(
        &dust::Prescan {
            red: &sample(&reds),
            ir: &sample(&infrared),
            rows: ys.len(),
            cols: xs.len(),
        },
        Film::Positive,
    )
    .unwrap();
    let actual = ls5000_calibration_from_scan(&scan, 4000, Film::Positive, 1.0, None).unwrap();
    assert_eq!(actual.c.to_bits(), expected.c.to_bits());
    assert_eq!(actual.ir_ref.to_bits(), expected.ir_ref.to_bits());
}
