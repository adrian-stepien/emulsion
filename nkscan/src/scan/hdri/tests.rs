use super::*;
use crate::protocol::image::Layout;
use std::fs::{self, File};
use tiff::decoder::{Decoder, DecodingResult};

#[test]
fn ice_repairs_a_speck_without_shifting_the_surrounding_film() {
    let (w, h) = (320, 256);
    let speck = w * (h / 2) + w / 2;
    let rgb = [28_000, 21_000, 17_000];
    // Deliberately meter above the slide's IR level and below the negative's.
    for (film, ir_ref) in [(Film::Positive, 65_000.0), (Film::Negative, 61_500.0)] {
        let capture = || {
            let mut scan = Scan {
                dimensions: (w as u32, h as u32),
                dpi: 4000,
                rgb: rgb.map(|v| vec![v; w * h]),
                ir: vec![44_000; w * h],
                metadata: Some(Metadata {
                    model: crate::protocol::model::Model::Ls5000,
                    film,
                    ice: None,
                    calibration: Some(Calibration { c: 0.01, ir_ref }),
                    gamma: TiffGamma::Linear,
                    crop: [120, 96, 200, 160],
                }),
            };
            for plane in scan.rgb.iter_mut().chain([&mut scan.ir]) {
                plane[speck] /= 4;
            }
            scan
        };
        for quality in [Quality::Normal, Quality::Fine] {
            let mut review = capture();
            review.clean_rgb(film, quality).unwrap();
            for (plane, v) in review.rgb.iter().zip(rgb) {
                // Fine adds grain. Measure a clear patch away from the speck.
                let patch = &plane[32 * w..96 * w];
                let mean = patch.iter().map(|&x| usize::from(x)).sum::<usize>() / patch.len();
                assert!(
                    mean.abs_diff(usize::from(v)) < 64,
                    "{film:?} {quality:?} clear {mean} vs {v}"
                );
                assert!(
                    plane[speck] > v / 2,
                    "{film:?} {quality:?} speck {}",
                    plane[speck]
                );
            }
            assert_eq!(review.ir, capture().ir);
            let temp = tempfile::tempdir().unwrap();
            let file = temp.path().join("copy.tiff");
            capture()
                .export_tiff(&file, film, Some(quality), 1.0)
                .unwrap();
            let mut decoder = Decoder::new(File::open(file).unwrap()).unwrap();
            let DecodingResult::U16(actual) = decoder.read_image().unwrap() else {
                panic!("expected 16-bit RGB");
            };
            let expected = (96..160)
                .flat_map(|y| (120..200).map(move |x| y * w + x))
                .flat_map(|i| review.rgb.iter().map(move |plane| plane[i]))
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn preserves_all_capture_planes_and_exports_the_crop_from_the_master() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("frame.dng");
    let tiff = folder.path().join("frame.tiff");
    let (rows, cols) = (21, 34);
    let colors: Vec<Vec<u16>> = (0..3)
        .map(|c| {
            (0..rows * cols)
                .map(|i| (c * 9011 + i * 43) as u16)
                .collect()
        })
        .collect();
    let samples = Samples {
        colors,
        ir: Some((0..rows * cols).map(|i| (63000 - i * 31) as u16).collect()),
    };
    let pass = Pass {
        layout: Layout::single_line(rows as u32, cols as u32, vec![1, 2, 3]),
        rows,
        cols,
        complete: true,
        blocks: cols,
        cooperation: Vec::new(),
    };
    let metadata = Metadata {
        model: crate::protocol::model::Model::Ls5000,
        film: Film::Negative,
        ice: Some(Quality::Fine),
        calibration: Some(Calibration {
            c: 0.11,
            ir_ref: 65020.25,
        }),
        gamma: TiffGamma::Linear,
        crop: [3, 5, 31, 21],
    };
    let (rgb, ir) = capture_planes(&pass, &samples).unwrap();
    let mut wrong_ir = ir.to_vec();
    wrong_ir[0] ^= 1;
    let failed = write::write_master_checked(
        &path,
        (cols as u32, rows as u32),
        pass.layout.dpi,
        (rgb, &wrong_ir),
        &metadata,
        (CaptureInfo::default(), None),
        |file| read(file)?.check_capture(&pass, &samples),
    );
    assert_eq!(
        failed.unwrap_err().to_string(),
        "the saved master differs from the capture"
    );
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

    let gain = PreviewGain::new([0.81, 0.58, 0.41]).unwrap();
    let master =
        write_capture_with_preview_gain(&path, &pass, &samples, &metadata, Some(gain)).unwrap();
    let mut preview = Decoder::new(File::open(&path).unwrap()).unwrap();
    let gamma = OutputGamma::new(2.2).unwrap();
    let first = gain.apply(rgb.map(|plane| gamma.encode_8(plane[0])));
    assert!(
        matches!(preview.read_image().unwrap(), DecodingResult::U8(pixels) if pixels[..3] == first)
    );
    let (restored, saved_gain) = read_with_preview_gain(File::open(&path).unwrap()).unwrap();
    restored.check_capture(&pass, &samples).unwrap();
    assert_eq!(saved_gain, Some(gain));
    let merged = folder.path().join("merged.dng");
    let info = CaptureInfo {
        hybrid: true,
        preview_gain: Some(gain),
        focus_position: Some(156),
        multi_exposure: Some(super::ExposureStep::Two),
        readout: Some(Readout {
            exposure: [2500, 3100, 4200, 1200],
            samples: 4,
            lines: 1,
        }),
    };
    let hybrid = Metadata {
        ice: Some(Quality::Normal),
        ..metadata.clone()
    };
    write_capture_with_info(&merged, &pass, &samples, &hybrid, info).unwrap();
    let (reopened, restored_info) = read_with_capture_info(File::open(&merged).unwrap()).unwrap();
    assert_eq!(restored_info, info);
    assert_eq!(
        reopened.metadata.as_ref().unwrap().ice,
        Some(Quality::Normal)
    );
    reopened.check_capture(&pass, &samples).unwrap();

    let legacy = folder.path().join("no-preview-gain.dng");
    write_capture(&legacy, &pass, &samples, &metadata).unwrap();
    let (legacy, legacy_gain) = read_with_preview_gain(File::open(legacy).unwrap()).unwrap();
    legacy.check_capture(&pass, &samples).unwrap();
    assert_eq!(legacy_gain, None);
    let original = fs::read(&path).unwrap();
    master.check_capture(&pass, &samples).unwrap();
    let saved = master.metadata.as_ref().unwrap();
    assert_eq!(saved.film, metadata.film);
    assert_eq!(saved.ice, metadata.ice);
    assert_eq!(saved.crop, metadata.crop);
    assert_eq!(saved.gamma, metadata.gamma);
    assert_eq!(saved.calibration.as_ref().unwrap().ir_ref, 65020.25);

    fs::write(&tiff, b"existing TIFF").unwrap();
    assert!(
        master
            .export_tiff(&tiff, Film::Negative, None, 2.2)
            .is_err()
    );
    assert_eq!(fs::read(&tiff).unwrap(), b"existing TIFF");
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::remove_file(&tiff).unwrap();

    let master = read(File::open(&path).unwrap()).unwrap();
    let saved_gamma = master.metadata.as_ref().unwrap().gamma.value();
    assert_eq!(
        master
            .export_tiff(&tiff, Film::Negative, None, saved_gamma)
            .unwrap(),
        (28, 16)
    );
    let mut decoder = Decoder::new(File::open(&tiff).unwrap()).unwrap();
    assert_eq!(decoder.dimensions().unwrap(), (28, 16));
    let DecodingResult::U16(actual) = decoder.read_image().unwrap() else {
        panic!("expected 16-bit TIFF samples");
    };
    let expected = (5..21)
        .flat_map(|y| (3..31).map(move |x| y * cols + x))
        .flat_map(|i| samples.colors.iter().map(move |plane| plane[i]))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    let direct = folder.path().join("direct.tiff");
    Scan::from_capture(&pass, samples.clone(), metadata.clone())
        .unwrap()
        .export_tiff(&direct, Film::Negative, None, saved_gamma)
        .unwrap();
    assert_eq!(fs::read(direct).unwrap(), fs::read(&tiff).unwrap());

    let mut rgb_only = samples.clone();
    rgb_only.ir = None;
    let mut no_ice = metadata.clone();
    no_ice.ice = None;
    no_ice.calibration = None;
    let rgb_only_tiff = folder.path().join("rgb-only.tiff");
    Scan::from_capture(&pass, rgb_only.clone(), no_ice.clone())
        .unwrap()
        .export_tiff(&rgb_only_tiff, Film::Negative, None, saved_gamma)
        .unwrap();
    assert_eq!(fs::read(rgb_only_tiff).unwrap(), fs::read(&tiff).unwrap());
    let missing_ir = folder.path().join("missing-ir.tiff");
    let error = Scan::from_capture(&pass, rgb_only.clone(), no_ice.clone())
        .unwrap()
        .export_tiff(
            &missing_ir,
            Film::Negative,
            Some(Quality::Fine),
            saved_gamma,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "Digital ICE requires an infrared plane");
    assert!(!missing_ir.exists());
    assert!(Scan::from_capture(&pass, rgb_only.clone(), metadata.clone()).is_err());
    let missing_ir_master = folder.path().join("missing-ir.dng");
    assert!(write_capture(&missing_ir_master, &pass, &rgb_only, &metadata).is_err());
    let mut pass = pass;
    pass.layout.channels.push(9);
    assert!(write_capture(&missing_ir_master, &pass, &rgb_only, &no_ice).is_err());
    assert!(Scan::from_capture(&pass, rgb_only.clone(), no_ice.clone()).is_err());
    pass.layout.channels.pop();
    let mut missing_blue = rgb_only.clone();
    missing_blue.colors.pop();
    let incomplete = folder.path().join("incomplete.dng");
    assert!(write_capture(&incomplete, &pass, &missing_blue, &no_ice).is_err());
    assert!(!incomplete.exists());
    assert!(Scan::from_capture(&pass, missing_blue, no_ice.clone()).is_err());
    for gamma in [TiffGamma::Linear, TiffGamma::Gamma22] {
        no_ice.gamma = gamma;
        let rgb_path = folder.path().join(format!("rgb-{gamma:?}.dng"));
        let mut rgb_info = CaptureInfo {
            hybrid: false,
            ..info
        };
        rgb_info.readout.as_mut().unwrap().exposure[3] = 0;
        let master =
            write_capture_with_info(&rgb_path, &pass, &rgb_only, &no_ice, rgb_info).unwrap();
        assert!(master.ir.is_empty());
        let data = fs::read(&rgb_path).unwrap();
        assert!(
            !Decoder::new(std::io::Cursor::new(&data))
                .unwrap()
                .more_images()
        );
        let (scan, saved_info) = read_with_capture_info(File::open(&rgb_path).unwrap()).unwrap();
        assert_eq!(saved_info, rgb_info);
        scan.check_capture(&pass, &rgb_only).unwrap();
        assert_eq!(scan.metadata.as_ref().unwrap().gamma, gamma);
        if gamma == TiffGamma::Linear {
            let dest = folder.path().join("from-rgb.tiff");
            scan.export_tiff(&dest, Film::Negative, None, gamma.value())
                .unwrap();
            assert_eq!(fs::read(dest).unwrap(), fs::read(&tiff).unwrap());
            let mut damaged = data;
            let header = damaged
                .windows(8)
                .position(|w| w == LINEAR_RGB_HEADER)
                .unwrap();
            damaged[header..header + 8].copy_from_slice(LINEAR_METADATA_HEADER);
            assert!(read(std::io::Cursor::new(damaged)).is_err());
        }
    }
    assert!(!missing_ir_master.exists());
    assert!(write_capture(&path, &pass, &samples, &metadata).is_err());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn native_depth_and_infrared_round_trip_without_a_second_stretch() {
    use crate::protocol::{
        caps::{Page, identity::Identity, set_window::SetWindowFunction},
        window::deepest_depth,
    };
    let mut cases = vec![(Model::Ls40, 12), (Model::Ls8000, 14), (Model::Ls5000, 16)];
    for fixture in ["ls50", "ls4000", "ls9000"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/thumbnail_window")
            .join(fixture);
        let identity = Identity::parse(&fs::read(dir.join("page_std.bin")).unwrap()).unwrap();
        let page = Page::new(0xd1, fs::read(dir.join("page_d1.bin")).unwrap()).unwrap();
        let caps = SetWindowFunction::try_from(&page).unwrap();
        cases.push((
            identity.model().unwrap(),
            deepest_depth(caps.depth).unwrap(),
        ));
    }
    for (model, bits) in cases {
        for infrared in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let mut layout = Layout::single_line(
                21,
                34,
                if infrared {
                    vec![9, 1, 2, 3]
                } else {
                    vec![1, 2, 3]
                },
            );
            layout.bits_per_sample = bits;
            let mut pass = Pass {
                layout,
                rows: 21,
                cols: 34,
                complete: true,
                blocks: 34,
                cooperation: vec![],
            };
            let peak = u16::MAX >> (16 - bits);
            let mut samples = Samples {
                colors: [peak / 3, peak / 2, peak].map(|v| vec![v; 21 * 34]).into(),
                ir: infrared.then(|| vec![peak / 4; 21 * 34]),
            };
            samples.to_full_scale(pass.layout.sample_bits());
            let metadata = Metadata {
                model,
                film: Film::Positive,
                ice: None,
                calibration: None,
                gamma: TiffGamma::Linear,
                crop: [0, 0, 34, 21],
            };
            let dng = folder.path().join("scan.dng");
            let master = write_capture(&dng, &pass, &samples, &metadata).unwrap();
            assert_eq!(master.metadata.unwrap().model, model);
            assert_eq!(master.rgb.as_slice(), samples.colors.as_slice());
            assert_eq!(master.ir, samples.ir.as_deref().unwrap_or_default());
            assert_eq!(master.rgb[2][0], 65535);
            let mut tags = Decoder::new(File::open(dng).unwrap()).unwrap();
            let label = tags.get_tag_ascii_string(Tag::Model).unwrap();
            assert!(label.contains(if model == Model::Ls5000 {
                "5000 ED"
            } else {
                model.name()
            }));
            assert_eq!(
                tags.get_tag_ascii_string(Tag::Unknown(50708)).unwrap(),
                format!("Nikon {label}")
            );
            let path = folder.path().join("scan.tiff");
            let expected = samples
                .colors
                .iter()
                .map(|plane| plane[0])
                .collect::<Vec<_>>()
                .repeat(21 * 34);
            pass.complete = false;
            assert!(check_pass(&pass).is_err());
            pass.complete = true;
            Scan::from_capture(&pass, samples, metadata)
                .unwrap()
                .export_tiff(&path, Film::Positive, None, 1.0)
                .unwrap();
            let mut decoder = Decoder::new(File::open(path).unwrap()).unwrap();
            let DecodingResult::U16(rgb) = decoder.read_image().unwrap() else {
                panic!("16-bit output")
            };
            assert_eq!(rgb, expected);
        }
    }
}

#[test]
fn saved_ice_uses_the_same_scanner_and_quality_as_preview() {
    let (rows, cols) = (256, 320);
    let count = rows * cols;
    for model in [
        Model::Ls40,
        Model::Ls4000,
        Model::Ls50,
        Model::Ls8000,
        Model::Ls9000,
    ] {
        let pass = Pass {
            layout: Layout::single_line(rows as u32, cols as u32, vec![9, 1, 2, 3]),
            rows,
            cols,
            complete: true,
            blocks: cols,
            cooperation: vec![],
        };
        let mut samples = Samples {
            colors: [30000, 27000, 21000].map(|v| vec![v; count]).into(),
            ir: Some(vec![52000; count]),
        };
        for plane in samples.colors.iter_mut().chain(samples.ir.as_mut()) {
            plane[count / 2 + cols / 2] /= 4;
        }
        let metadata = Metadata {
            model,
            film: Film::Positive,
            ice: Some(Quality::Fine),
            calibration: None,
            gamma: TiffGamma::Linear,
            crop: [0, 0, cols as u32, rows as u32],
        };
        let folder = tempfile::tempdir().unwrap();
        let mut master =
            write_capture(&folder.path().join("scan.dng"), &pass, &samples, &metadata).unwrap();
        crate::scan::clean::clean_frame_at_quality(
            &mut samples,
            &pass,
            Some(model),
            Film::Positive,
            Quality::Fine,
        )
        .unwrap();
        master.clean_rgb(Film::Positive, Quality::Fine).unwrap();
        assert_eq!(
            master.rgb.as_slice(),
            samples.colors.as_slice(),
            "{model:?}"
        );
    }
}
