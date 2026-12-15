//! Regenerate the offline demonstration. All four channels and both exposures are synthetic.
use nkscan::{
    dust::{Calibration, Quality},
    protocol::{decode::Samples, image::Layout},
    scan::{hdri, pass::Pass, profile::Film},
};
fn main() -> anyhow::Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/Emulsion-Sample.dng");
    let (w, h) = (720, 480);
    let pass = Pass {
        layout: Layout::single_line(h as u32, w as u32, vec![1, 2, 3]),
        cols: w,
        rows: h,
        complete: true,
        blocks: w,
        cooperation: Vec::new(),
    };
    let mut samples = Samples {
        colors: vec![vec![0; w * h]; 3],
        ir: Some(vec![51000; w * h]),
    };
    let mut map = vec![[0; 7]; w * h];
    let mut seed = 9784u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 16) as f32 / 65535. - 0.5
    };
    let gamma = nkscan::scan::profile::OutputGamma::new(2.2).unwrap();
    let encode = |v: f32| gamma.encode_8((v * 65535.).round() as u16);
    for (i, record) in map.iter_mut().enumerate() {
        let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        let sun = ((x - 0.64) * 1.5).hypot(y - 0.374);
        let mut c = [0.16 + 1.45 * y, 0.52 + 0.21 * y, 0.65 - 0.23 * y];
        if sun < 0.104 {
            c = [1., 0.92, 0.71];
        }
        for (k, tint) in [
            [0.63, 0.39, 0.36],
            [0.34, 0.32, 0.37],
            [0.13, 0.24, 0.29],
            [0.05, 0.13, 0.18],
        ]
        .into_iter()
        .enumerate()
        {
            let j = k as f32;
            let ridge = 0.43
                + j * 0.073
                + 0.13 * (x * 6. + j * 2.).sin()
                + 0.037 * (x * 20. + j).sin()
                + 0.009 * (x * 51. + j).cos()
                + noise() * 0.005;
            if y > ridge {
                c = tint;
            }
        }
        if y > 0.69 {
            let wave = (y * 400. + 4. * (x * 24. + y * 12.).sin()).cos() * 0.023 + noise() * 0.025;
            let light = (-((x - 0.64) * 10.).powi(2)).exp() * wave.max(0.) * 14.;
            c = [
                0.05 + light,
                0.32 + wave + 0.6 * light,
                0.36 + wave + 0.22 * light,
            ];
        }
        let dust = [
            (0.22, 0.17, 0.0035),
            (0.31, 0.21, 0.005),
            (0.79, 0.30, 0.004),
            (0.49, 0.41, 0.002),
            (0.51, 0.76, 0.0045),
            (0.86, 0.84, 0.003),
        ]
        .into_iter()
        .any(|(a, b, r)| ((x - a) * 1.5).hypot(y - b) < r)
            || (0.08..0.28).contains(&y) && (x - 0.82 + 0.94 * (y - 0.16).powi(2)).abs() < 0.0015;

        let max = c.into_iter().fold(0f32, f32::max);
        let weight = ((0.52 - max) / 0.16).clamp(0., 1.);
        record[3] = (255. * weight) as u8;
        for k in 0..3 {
            let v = c[k].powf(2.2) * if dust { 0.08 } else { 1. };
            let base = (v + noise() * 0.006).clamp(0., 1.);
            let long = (v * 4. + noise() * 0.006).clamp(0., 1.);
            let merged = base * (1. - weight) + long * weight / 4.;
            samples.colors[k][i] = (merged * 65535.).round() as u16;
            record[k] = encode(base).wrapping_sub(encode(merged));
            record[k + 4] = encode(long);
        }
        // Simulate red dye leakage in the clear-film signal. Physical dirt
        // attenuates infrared more strongly than the surrounding film.
        let red = f32::from(samples.colors[0][i].max(1)) / 65535.;
        samples.ir.as_mut().unwrap()[i] = if dust {
            6400
        } else {
            (53000. * red.powf(0.1)).round() as u16
        };
    }
    let meta = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Positive,
        ice: Some(Quality::Normal),
        calibration: Some(Calibration {
            c: 0.12,
            ir_ref: 51000.,
        }),
        gamma: hdri::TiffGamma::Gamma22,
        crop: [0, 0, w as u32, h as u32],
    };
    hdri::write_capture_with_comparison(
        &path,
        &pass,
        &samples,
        &meta,
        hdri::CaptureInfo {
            multi_exposure: Some(hdri::ExposureStep::Two),
            ..Default::default()
        },
        Some(&hdri::ExposurePreview {
            pixels: map,
            step: hdri::ExposureStep::Two,
        }),
    )?;
    Ok(())
}
