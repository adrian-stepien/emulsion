use super::*;

#[test]
fn archived_negative_uses_the_same_display_gain_before_and_after_ice() {
    use nkscan::{
        dust::Calibration,
        protocol::{decode::Samples, image::Layout},
        scan::pass::Pass,
    };

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("matched.dng");
    let legacy_path = folder.path().join("without-preview-gain.dng");
    let (width, height) = (96, 64);
    let count = width * height;
    let pass = Pass {
        layout: Layout::single_line(height as u32, width as u32, vec![1, 2, 3]),
        cols: width,
        rows: height,
        complete: true,
        blocks: width,
        cooperation: Vec::new(),
    };
    let mut samples = Samples {
        colors: vec![vec![40600; count], vec![53400; count], vec![58000; count]],
        ir: Some(vec![50000; count]),
    };
    let dust = width * height / 2 + width / 2;
    samples.ir.as_mut().unwrap()[dust] /= 2;
    for plane in &mut samples.colors {
        plane[dust] /= 2;
    }
    let metadata = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Negative,
        ice: Some(Quality::Normal),
        calibration: Some(Calibration {
            c: 0.12,
            ir_ref: 50000.0,
        }),
        gamma: hdri::TiffGamma::Gamma22,
        crop: [0, 0, width as u32, height as u32],
    };
    let gain = PreviewGain::new([0.78, 0.53, 0.42]).unwrap();
    hdri::write_capture_with_preview_gain(&path, &pass, &samples, &metadata, Some(gain)).unwrap();
    hdri::write_capture(&legacy_path, &pass, &samples, &metadata).unwrap();
    let matched = open_scan(&path).unwrap();
    let legacy = open_scan(&legacy_path).unwrap();
    let mut expected_before = legacy.planes.rgb.clone();
    apply_display_gain(&mut expected_before, gain);
    assert_eq!(matched.planes.rgb.pixels(), expected_before.pixels());
    assert_eq!(matched.planes.positive, legacy.planes.positive);
    assert_eq!(
        matched.planes.ir.unwrap().pixels(),
        legacy.planes.ir.unwrap().pixels()
    );
    for quality in [Quality::Normal, Quality::Fine] {
        let mode = IceReview::Nkscan(quality.into());
        let mut expected = review_ice(&legacy_path, mode, legacy.scan_version.unwrap()).unwrap();
        apply_display_gain(&mut expected.image, gain);
        let corrected = review_ice(&path, mode, matched.scan_version.unwrap()).unwrap();
        assert_eq!(corrected.image.pixels(), expected.image.pixels());
        assert_eq!(corrected.positive, expected.positive);
    }

    for gamma in [TiffGamma::Linear, TiffGamma::Gamma22] {
        let plain = folder.path().join(format!("plain-{}.tiff", gamma.value()));
        let tagged = folder.path().join(format!("tagged-{}.tiff", gamma.value()));
        hdri::read(File::open(&path).unwrap())
            .unwrap()
            .export_tiff(&plain, metadata.film, None, gamma.value())
            .unwrap();
        hdri::read(File::open(&path).unwrap())
            .unwrap()
            .export_tiff_with_preview(
                &tagged,
                metadata.film,
                None,
                TiffPreview {
                    gamma,
                    gain: Some(gain),
                },
            )
            .unwrap();
        let read_samples = |path: &Path| {
            let mut decoder = Decoder::new(File::open(path).unwrap()).unwrap();
            match decoder.read_image().unwrap() {
                DecodingResult::U16(samples) => samples,
                _ => panic!("the exported TIFF must have 16-bit RGB samples"),
            }
        };
        assert_eq!(read_samples(&plain), read_samples(&tagged));
        let opened = open_scan(&tagged).unwrap();
        assert_eq!(opened.planes.rgb.pixels(), expected_before.pixels());
        assert!(opened.planes.ir.is_none());
    }
}
use tiff::encoder::{TiffEncoder, colortype};

#[test]
fn opens_embedded_infrared_from_scanner_tiffs_without_using_ordinary_alpha() {
    let folder = tempfile::tempdir().unwrap();
    for (software, extra, has_ir) in [
        ("VueScan 9", None, true),
        ("VueScan 9", Some(0u16), true),
        ("VueScan 9", Some(2u16), true),
        ("Image editor", Some(2u16), false),
    ] {
        let path = folder.path().join("four-channels.tiff");
        let mut encoder = TiffEncoder::new(File::create(&path).unwrap()).unwrap();
        let mut image = encoder.image_directory().unwrap();
        let pixels = [
            0x1200u16, 0x3400, 0x5600, 0x7800, 0x9a00, 0xbc00, 0xde00, 0xfe00,
        ];
        let offset = image.write_data(&pixels[..]).unwrap() as u32;
        image.write_tag(Tag::ImageWidth, 2u32).unwrap();
        image.write_tag(Tag::ImageLength, 1u32).unwrap();
        image
            .write_tag(Tag::BitsPerSample, &[16u16; 4][..])
            .unwrap();
        image.write_tag(Tag::SamplesPerPixel, 4u16).unwrap();
        image
            .write_tag(Tag::PhotometricInterpretation, 2u16)
            .unwrap();
        image.write_tag(Tag::RowsPerStrip, 1u32).unwrap();
        image.write_tag(Tag::StripOffsets, offset).unwrap();
        image.write_tag(Tag::StripByteCounts, 16u32).unwrap();
        image.write_tag(Tag::Software, software).unwrap();
        if let Some(extra) = extra {
            image.write_tag(Tag::ExtraSamples, extra).unwrap();
        }
        image.finish().unwrap();

        let scan = open_scan(&path).unwrap();
        let display = |byte: u8| {
            if has_ir {
                display_gamma()[usize::from(byte) << 8]
            } else {
                byte
            }
        };
        assert_eq!(scan.format.imported(), has_ir);
        assert_eq!(
            scan.planes.rgb.pixels(),
            [
                egui::Color32::from_rgb(display(0x12), display(0x34), display(0x56)),
                egui::Color32::from_rgb(display(0x9a), display(0xbc), display(0xde))
            ]
        );
        assert_eq!(scan.planes.ir.is_some(), has_ir);
        if let Some(ir) = scan.planes.ir {
            assert_eq!(
                ir.pixels()
                    .iter()
                    .map(|pixel| pixel.r())
                    .collect::<Vec<_>>(),
                [0x78, 0xfe]
            );
        }
    }

    let path = folder.path().join("separate-page.tiff");
    let mut encoder = TiffEncoder::new(File::create(&path).unwrap()).unwrap();
    encoder
        .write_image::<colortype::RGB16>(2, 1, &[0x2000; 6])
        .unwrap();
    encoder
        .write_image::<colortype::Gray16>(2, 1, &[0xffff; 2])
        .unwrap();
    let mut mask = encoder.new_image::<colortype::Gray16>(2, 1).unwrap();
    mask.encoder().write_tag(Tag::NewSubfileType, 4u32).unwrap();
    mask.write_data(&[0x2600, 0xe400]).unwrap();

    let scan = open_scan(&path).unwrap();
    assert_eq!(
        scan.planes
            .ir
            .unwrap()
            .pixels()
            .iter()
            .map(|pixel| pixel.r())
            .collect::<Vec<_>>(),
        [0x26, 0xe4]
    );
}

#[test]
fn opens_a_16_bit_tiff_with_separate_rgb_planes() {
    use tiff::{
        encoder::{Rational, TiffEncoder},
        tags::{PhotometricInterpretation, PlanarConfiguration, ResolutionUnit},
    };

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("planar.tiff");
    let mut encoder = TiffEncoder::new(File::create(&path).unwrap()).unwrap();
    let mut image = encoder.image_directory().unwrap();
    let offsets = [[0x1200u16, 0x3400], [0x5600, 0x7800], [0x9a00, 0xbc00]]
        .map(|channel| image.write_data(&channel[..]).unwrap() as u32);
    image.write_tag(Tag::ImageWidth, 2u32).unwrap();
    image.write_tag(Tag::ImageLength, 1u32).unwrap();
    image
        .write_tag(Tag::BitsPerSample, &[16u16; 3][..])
        .unwrap();
    image.write_tag(Tag::SamplesPerPixel, 3u16).unwrap();
    image
        .write_tag(
            Tag::PhotometricInterpretation,
            PhotometricInterpretation::RGB.to_u16(),
        )
        .unwrap();
    image
        .write_tag(
            Tag::PlanarConfiguration,
            PlanarConfiguration::Planar.to_u16(),
        )
        .unwrap();
    image.write_tag(Tag::RowsPerStrip, 1u32).unwrap();
    image.write_tag(Tag::StripOffsets, &offsets[..]).unwrap();
    image
        .write_tag(Tag::StripByteCounts, &[4u32; 3][..])
        .unwrap();
    image
        .write_tag(Tag::ResolutionUnit, ResolutionUnit::Inch.to_u16())
        .unwrap();
    for tag in [Tag::XResolution, Tag::YResolution] {
        image.write_tag(tag, Rational { n: 4000, d: 1 }).unwrap();
    }
    image.finish().unwrap();

    let scan = open_scan(&path).unwrap();
    assert_eq!(scan.bits, 16);
    assert_eq!(scan.dpi, Some(4000));
    assert_eq!(scan.planes.rgb.resolution(), [2, 1]);
    assert_eq!(
        scan.planes.rgb.pixels(),
        [
            egui::Color32::from_rgb(0x12, 0x56, 0x9a),
            egui::Color32::from_rgb(0x34, 0x78, 0xbc)
        ]
    );
}

#[test]
fn restores_the_unspecified_infrared_sample_in_a_compressed_vuescan_tiff() {
    use tiff::{
        encoder::{Compression, DeflateLevel},
        tags::{ExtraSamples, Predictor},
    };

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("compressed-rgbi.tiff");
    let pixels = [
        [0x1201, 0x3402, 0x5603, 0x7804],
        [0x9a05, 0xbc06, 0xde07, 0xfe08],
        [0xb109, 0x7810, 0x6511, 0x9a12],
        [0x1413, 0x4514, 0x5615, 0x9916],
        [0x6117, 0x1218, 0x0019, 0x3020],
        [0x1621, 0x5422, 0xbb23, 0x0024],
    ];
    for (compression, predictor) in [
        (Compression::Lzw, Predictor::None),
        (Compression::Lzw, Predictor::Horizontal),
        (
            Compression::Deflate(DeflateLevel::Balanced),
            Predictor::None,
        ),
        (
            Compression::Deflate(DeflateLevel::Best),
            Predictor::Horizontal,
        ),
    ] {
        let mut encoder = TiffEncoder::new(File::create(&path).unwrap())
            .unwrap()
            .with_compression(compression)
            .with_predictor(predictor);
        let mut image = encoder.new_image::<colortype::RGBA16>(2, 3).unwrap();
        image
            .encoder()
            .write_tag(Tag::ExtraSamples, &[ExtraSamples::Unspecified.to_u16()][..])
            .unwrap();
        image.rows_per_strip(2).unwrap();
        image
            .encoder()
            .write_tag(Tag::Software, "VueScan 9")
            .unwrap();
        image.write_data(pixels.as_flattened()).unwrap();

        let mut decoder = Decoder::new(BufReader::new(File::open(&path).unwrap())).unwrap();
        let planes = hdri::read_rgbi(&mut decoder).unwrap();
        for (channel, plane) in planes.iter().enumerate() {
            assert_eq!(plane.as_slice(), pixels.map(|pixel| pixel[channel]));
        }
        let scan = open_scan(&path).unwrap();
        assert_eq!(scan.format.label(), "RGBI TIFF");
        assert_eq!(
            scan.planes.rgb.pixels(),
            pixels.map(|[r, g, b, _]| {
                egui::Color32::from_rgb(
                    display_gamma()[r as usize],
                    display_gamma()[g as usize],
                    display_gamma()[b as usize],
                )
            })
        );
        assert_eq!(
            scan.planes.ir.unwrap().pixels(),
            pixels.map(|pixel| { egui::Color32::from_gray((pixel[3] >> 8) as u8) })
        );
    }
}

#[test]
fn live_slices_match_the_finished_rgb_infrared_and_positive() {
    let red = std::array::from_fn::<_, 10, _>(|i| i as u16 * 7100);
    let blue = red.map(|v| u16::MAX - v);
    let mut image = Image {
        colors: vec![&red, &blue, &red],
        ir: &blue,
        rows: 2,
        cols: 2,
        stride: 5,
        bits: 16,
    };
    let curve = Some(NegativeInversion::scanner_default());
    let first = live_patch(&image, 0, curve).unwrap();
    assert_eq!(
        (first.left, first.width, first.decoded, first.total),
        (0, 5, 2, 5)
    );
    assert!(live_patch(&image, 2, curve).is_none());
    image.cols = 5;
    let last = live_patch(&image, 2, curve).unwrap();
    let finished = from_scan(&image, curve);
    let channels = |planes: Planes| [planes.rgb, planes.ir.unwrap(), planes.positive.unwrap()];
    for ((a, b), expected) in channels(first.planes)
        .into_iter()
        .zip(channels(last.planes))
        .zip(channels(finished))
    {
        for row in 0..2 {
            assert_eq!(
                &a.pixels()[row * 2..row * 2 + 2],
                &expected.pixels()[row * 5..row * 5 + 2]
            );
            assert_eq!(
                &b.pixels()[row * 3..row * 3 + 3],
                &expected.pixels()[row * 5 + 2..row * 5 + 5]
            );
        }
    }
}

#[test]
fn last_live_slice_is_emitted_even_when_the_display_rounds_up() {
    let gray = [400; 770];
    let mut image = Image {
        colors: vec![&gray],
        ir: &[],
        rows: 1,
        cols: 769,
        stride: 770,
        bits: 16,
    };
    let partial = live_patch(&image, 0, None).unwrap();
    assert_eq!(partial.planes.rgb.resolution(), [384, 1]);
    image.cols = 770;
    let done = live_patch(&image, 384, None).unwrap();
    assert_eq!((done.left, done.width, done.decoded), (384, 385, 770));
    assert_eq!(done.planes.rgb.resolution(), [1, 1]);
    assert!(done.planes.ir.is_none() && done.planes.positive.is_none());
}

#[test]
fn sparse_live_gain_matches_a_rendered_thumbnail() {
    let samples = (0..800 * 80)
        .map(|i| (i * 53 % 12000 + 1000) as u16)
        .collect::<Vec<_>>();
    let mut image = Image {
        colors: vec![&samples],
        ir: &[],
        rows: 80,
        cols: 800,
        stride: 800,
        bits: 14,
    };
    let strip = ColorImage::filled([100, 10], egui::Color32::from_rgb(132, 88, 100));
    let rendered = live_patch(&image, 0, None).unwrap().planes.rgb;
    for count in [80, 171, 800] {
        image.cols = count;
        let gain = live_gain(&image, &strip);
        assert_eq!(gain.is_some(), count >= 160);
        assert_eq!(
            gain,
            match_negative_preview(&rendered, &strip, count.div_ceil(2))
        );
    }
}

#[test]
fn rgb_display_matches_the_strip() {
    let size = [120, 90];
    let mut metered = ColorImage::filled(size, egui::Color32::from_rgb(180, 220, 230));
    let negative = ColorImage::filled(size, egui::Color32::from_rgb(132, 88, 100));
    for row in metered.pixels_mut().chunks_exact_mut(size[0]) {
        row[30..].fill(egui::Color32::BLACK);
    }
    let gain = match_negative_preview(&metered, &negative, 30).unwrap();
    apply_display_gain(&mut metered, gain);
    assert_eq!(metered.pixels()[29], negative.pixels()[29]);
    assert_eq!(metered.pixels()[30], egui::Color32::BLACK);
}

#[test]
fn positive_preview_applies_nikon_fallback_to_linear_rgb() {
    let red = [3_813, 8_000];
    let green = [3_814, 20_000];
    let blue = [u16::MAX, 1_000];
    let image = Image {
        colors: vec![&red, &green, &blue],
        ir: &[],
        rows: 1,
        cols: 2,
        stride: 2,
        bits: 16,
    };
    let rgb = frame_rgb(&image, Some(NegativeInversion::scanner_default()));
    let gamma = OutputGamma::new(2.2).unwrap();
    assert_eq!(
        rgb.positive.unwrap().pixels(),
        [
            egui::Color32::from_rgb(255, 255, gamma.encode_8(825)),
            egui::Color32::from_rgb(gamma.encode_8(10_371), gamma.encode_8(3_038), 255),
        ]
    );
    assert_eq!(
        rgb.image.pixels()[1],
        egui::Color32::from_rgb(
            gamma.encode_8(red[1]),
            gamma.encode_8(green[1]),
            gamma.encode_8(blue[1]),
        )
    );
}

#[test]
fn strip_edge_tracks_optical_offsets_between_thumbnail_columns() {
    let columns = [100, 118, 137, 156, 175, 193];
    let edge = strip_edge(&columns, 137, false);
    let shifted = strip_edge(&columns, 138, false);
    assert!((edge - 2.0 / 6.0).abs() < 1e-6);
    assert!((shifted - edge - 1.0 / (19.0 * 6.0)).abs() < 1e-6);
    assert_eq!(strip_edge(&columns, 99, false), 0.0);
    assert_eq!(strip_edge(&columns, 250, false), 1.0);

    let rows = [82, 63, 45, 26];
    assert!((strip_edge(&rows, 63, true) - 0.25).abs() < 1e-6);
    assert!((strip_edge(&rows, 35, true) - (2.0 + 10.0 / 19.0) / 4.0).abs() < 1e-6);
}

#[test]
fn a_measured_nudge_moves_the_outline_and_thumbnail_by_one_strip_column() {
    use nkscan::{
        protocol::{
            data::{BoundaryType2, FrameTable},
            image::Layout,
        },
        scan::pass::Pass,
    };

    let frame = Rect {
        top: 41,
        bottom: 136,
        left: 0,
        right: 5,
    };
    let mut layout = Layout::single_line(2, 6, Vec::new());
    layout.line_pitch = 41;
    let discovery = Discovery {
        table: FrameTable::BoundaryType2(BoundaryType2::default()),
        frames: vec![frame],
        thumbnail: Some(Pass {
            layout,
            cooperation: Vec::new(),
            complete: true,
            blocks: 0,
            rows: 2,
            cols: 6,
        }),
        line_pitch: None,
        column_addresses: Some(vec![0, 41, 90, 136, 136, 192]),
        row_addresses: Some(vec![5, 0]),
        perforations: None,
        isolated_frame: None,
        contrast: None,
        base_density: None,
    };
    let red = [0, 9000, 18000, 27000, 36000, 45000].repeat(2);
    let dark = [0; 12];
    let image = Image {
        colors: vec![&red, &dark, &dark],
        ir: &[],
        rows: 2,
        cols: 6,
        stride: 6,
        bits: 16,
    };
    let bounds = |delta: i32, inset: i32| {
        let shifted = Rect {
            top: frame.top.checked_add_signed(delta + inset).unwrap(),
            bottom: frame.bottom.checked_add_signed(delta - inset).unwrap(),
            ..frame
        };
        strip_bounds(&discovery, &image, frame, shifted).unwrap()
    };
    let initial = bounds(0, 0);
    let right = bounds(41, 0);
    let left = bounds(-41, 0);
    for delta in -20..=20 {
        let fine = bounds(delta, 20);
        let scale = 41.0 * 6.0;
        assert!(((fine.center().x - initial.center().x) * scale - delta as f32).abs() < 1e-4);
        assert!(((initial.width() - fine.width()) * scale - 40.0).abs() < 1e-4);
    }
    assert!((right.min.x - initial.min.x - 1.0 / 6.0).abs() < 1e-6);
    assert!((initial.min.x - left.min.x - 1.0 / 6.0).abs() < 1e-6);
    let initial_image = thumbnail(&image, initial).unwrap();
    let right_image = thumbnail(&image, right).unwrap();
    let left_image = thumbnail(&image, left).unwrap();
    assert_eq!(initial_image.resolution(), right_image.resolution());
    assert_eq!(initial_image.resolution(), left_image.resolution());
    assert_eq!(initial_image.pixels()[1], right_image.pixels()[0]);
    assert_eq!(initial_image.pixels()[0], left_image.pixels()[1]);
}

#[test]
fn display_crop_and_focus_follow_the_scanner_axes() {
    let frame = Rect {
        top: 100,
        bottom: 900,
        left: 200,
        right: 600,
    };
    let crop = [[0.25, 0.5], [0.75, 1.0]];
    assert_eq!(
        scan_rect(frame, crop),
        Rect {
            top: 300,
            bottom: 700,
            left: 200,
            right: 400
        }
    );
    assert_eq!(
        focus(Some([0.375, 0.75]), crop, FocusMode::Auto),
        Focus::Auto {
            at: (0.5, 0.25),
            color: None
        }
    );
}

#[test]
fn optical_focus_patch_stays_in_the_frame_and_keeps_the_requested_point() {
    let frame = Rect {
        top: 1000,
        bottom: 6959,
        left: 500,
        right: 4500,
    };
    let address = |rect: Rect, at: (f32, f32)| {
        (
            rect.left + ((rect.right - rect.left) as f32 * at.0) as u32,
            rect.top + ((rect.bottom - rect.top) as f32 * at.1) as u32,
        )
    };
    for point in [[0.1, 0.4], [0.0, 0.0], [1.0, 1.0], [0.999, 0.5]] {
        let patch = focus_patch(frame, Some(point)).unwrap();
        assert_eq!(patch.rect.right - patch.rect.left, 384);
        assert_eq!(patch.rect.bottom - patch.rect.top, 384);
        assert!(patch.rect.left >= frame.left && patch.rect.right <= frame.right);
        assert!(patch.rect.top >= frame.top && patch.rect.bottom <= frame.bottom);
        let Focus::Auto { at: original, .. } = focus(Some(point), FULL, FocusMode::Auto) else {
            panic!("expected autofocus");
        };
        let Focus::Auto { at: window, .. } = focus(Some(patch.point), FULL, FocusMode::Auto) else {
            panic!("expected autofocus");
        };
        assert_eq!(address(patch.rect, window), address(frame, original));
    }
    assert_eq!(focus(None, FULL, FocusMode::Hold), Focus::Hold);
    assert_eq!(focus(None, FULL, FocusMode::Manual(400)), Focus::At(400));
}

#[test]
fn raw_tiff_uses_only_aligned_16_bit_infrared_and_tracks_sidecar_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("frame.tif");
    let ir = dir.path().join("frame_IR.tif");
    let rgb = [901, 1123, 4567, 8910, 1112, 1314];
    let gray = [45001, 31901];
    TiffEncoder::new(File::create(&source)?)?.write_image::<colortype::RGB16>(2, 1, &rgb)?;
    TiffEncoder::new(File::create(&ir)?)?.write_image::<colortype::Gray8>(2, 1, &[4, 5])?;
    assert!(!open_scan(&source)?.format.imported());
    TiffEncoder::new(File::create(&ir)?)?.write_image::<colortype::Gray16>(1, 2, &gray)?;
    assert!(!open_scan(&source)?.format.imported());
    TiffEncoder::new(File::create(&ir)?)?.write_image::<colortype::Gray16>(2, 1, &gray)?;
    let mut input = raw_tiff::Source::open(&source)?.input();
    input.dpi = None;
    assert!(input.read(&source).is_err());
    input.dpi = Some(2000);
    let scan = input.read(&source)?;
    assert_eq!(scan.rgb[1], [1123, 1112]);
    assert_eq!(scan.ir, gray);
    assert_eq!(scan.dpi, 2000);
    std::fs::rename(&ir, dir.path().join("old.tif"))?;
    TiffEncoder::new(File::create(&ir)?)?.write_image::<colortype::Gray16>(2, 1, &[3, 4])?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTimesExt;
        // Reproduce a same-size replacement within one clock tick on every run.
        let old = input.version.infrared.unwrap();
        let times = std::fs::FileTimes::new()
            .set_created(old.created.unwrap())
            .set_modified(old.modified.unwrap());
        File::options().write(true).open(&ir)?.set_times(times)?;
    }
    assert!(input.read(&source).is_err());
    assert_eq!(raw_tiff::Source::open(&source)?.read(None)?.0.ir, [3, 4]);

    let page = dir.path().join("mask.tiff");
    let mut encoder = TiffEncoder::new(File::create(&page)?)?;
    encoder.write_image::<colortype::RGB16>(2, 1, &rgb)?;
    let mut mask = encoder.new_image::<colortype::Gray16>(2, 1)?;
    mask.encoder().write_tag(Tag::NewSubfileType, 4u32)?;
    mask.write_data(&gray)?;
    let (embedded, _) = raw_tiff::Source::open(&page)?.read(None)?;
    assert_eq!(embedded.rgb, scan.rgb);
    assert_eq!(embedded.ir, scan.ir);
    Ok(())
}
