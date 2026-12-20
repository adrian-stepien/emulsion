use super::*;
use nkscan::{
    protocol::{
        image::Layout,
        window::{self, Window},
    },
    scan::pass::Pass,
    transport::{self, BoxFuture, Completion, Data, Sense, Status, Transport},
};
use std::fs;

fn automatic_names(basename: PathBuf) -> ScanNaming {
    ScanNaming {
        layout: roll::Layout::Split,
        basename,
        number_from: None,
    }
}

fn write_test_master(path: &Path) {
    write_test_master_with_gain(path, None);
}

fn write_test_master_with_gain(path: &Path, gain: Option<hdri::PreviewGain>) {
    write_film_master(path, gain, Film::Negative, None);
}

fn write_film_master(
    path: &Path,
    gain: Option<hdri::PreviewGain>,
    film: Film,
    ice: Option<Quality>,
) {
    let pass = Pass {
        layout: Layout::single_line(8, 8, vec![1, 2, 3]),
        rows: 8,
        cols: 8,
        complete: true,
        blocks: 8,
        cooperation: Vec::new(),
    };
    let samples = Samples {
        colors: vec![vec![8192; 64], vec![4096; 64], vec![2048; 64]],
        ir: Some(vec![50000; 64]),
    };
    let metadata = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film,
        ice,
        calibration: ice.map(|_| nkscan::dust::Calibration {
            c: 0.01,
            ir_ref: 50_000.0,
        }),
        gamma: hdri::TiffGamma::Linear,
        crop: [1, 2, 5, 8],
    };
    hdri::write_capture_with_preview_gain(path, &pass, &samples, &metadata, gain).unwrap();
}

#[test]
fn tiff_copy_follows_the_displayed_correction() {
    let saved = Some(Mode::Normal);
    assert!(matches!(
        TiffIce::for_view(saved, Some(Mode::Normal)),
        TiffIce::Saved
    ));
    for mode in [None, Some(Mode::Fine), Some(Mode::Hybrid)] {
        assert!(matches!(TiffIce::for_view(saved, mode), TiffIce::Override(m) if m == mode));
    }
}

#[test]
fn kodachrome_keeps_ir_and_never_replays_an_old_ice_setting() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Frame_7.dng");
    write_film_master(&source, None, Film::Kodachrome, Some(Quality::Fine));
    let original = fs::read(&source)?;
    let opened = preview::open_scan(&source)?;
    assert!(opened.planes.ir.is_some());
    assert!(opened.nkscan_ice.is_none());
    assert_eq!(opened.saved_tiff.unwrap().ice, None);
    for mode in [Mode::Normal, Mode::Fine, Mode::Hybrid] {
        let mut master = read_master(&source)?;
        assert!(mode.apply(&mut master.scan, Film::Kodachrome).is_err());
    }
    let (send, _events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let run = |command| pollster::block_on(handle(&mut None, command, &report));
    run(Command::ExportTiff(source.clone()))?;
    let tiff = dir.path().join("Frame_7.tiff");
    let mut decoder = tiff::decoder::Decoder::new(File::open(&tiff)?)?;
    let tiff::decoder::DecodingResult::U16(rgb) = decoder.read_image()? else {
        panic!("expected 16-bit TIFF")
    };
    assert_eq!(rgb, [8192, 4096, 2048].repeat(4 * 6));
    let summary = run(Command::ExportBatchIce {
        sources: vec![source.clone()],
        folder: dir.path().to_owned(),
        mode: Mode::Fine,
    })?;
    assert!(summary.contains("1 skipped") && summary.contains("Kodachrome"));
    assert!(!dir.path().join("Frame_7-ice-fine.tiff").exists());
    assert_eq!(fs::read(&source)?, original);
    Ok(())
}

#[test]
fn base_only_counts_the_saved_file_and_stops_before_the_next_frame() {
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let jobs = (0..2)
        .map(|index| Job {
            index,
            settings: Settings::default(),
            crop: preview::FULL,
            focus: None,
        })
        .collect();
    let error = pollster::block_on(scan_jobs(jobs, &report, async |job| {
        assert_eq!(job.index, 0);
        Ok(FrameResult::BaseOnly(anyhow::anyhow!(
            "registration failed"
        )))
    }))
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("1 frame saved")
            && message.contains("base exposure only")
            && message.contains("registration failed")
    );
    assert!(matches!(
        events.try_recv(),
        Ok(Event::FrameProblem(0, FrameProblem::BaseOnly(_)))
    ));
}

#[test]
fn independent_meter_keeps_ir_and_limits_relative_rgb_to_one_stop() {
    let mut times = Exposures::default();
    times.set(Channel::Red, 1000);
    times.set(Channel::Green, 3000);
    times.set(Channel::Blue, 8000);
    times.set(Channel::Infrared, 5555);
    capture::limit_rgb_exposure(&mut times, [100, 200, 150], 1, 5000).unwrap();
    assert_eq!(times.get(Channel::Red), Some(950));
    assert_eq!(times.get(Channel::Green), Some(2850));
    assert_eq!(times.get(Channel::Blue), Some(2850));
    assert_eq!(times.get(Channel::Infrared), Some(5555));
    assert!(capture::limit_rgb_exposure(&mut times, [0, 200, 150], 1, 5000).is_err());
    assert!(capture::limit_rgb_exposure(&mut Exposures::default(), [1; 3], 1, 5000).is_err());
}

#[test]
fn pass_comparison_round_trips_and_tiff_only_keeps_just_the_crop() {
    for step in [hdri::ExposureStep::One, hdri::ExposureStep::Two] {
        check_pass_comparison(step);
    }
}

fn check_pass_comparison(step: hdri::ExposureStep) {
    let dir = tempfile::tempdir().unwrap();
    let pass = Pass {
        layout: Layout::single_line(8, 8, vec![1, 2, 3]),
        rows: 8,
        cols: 8,
        blocks: 8,
        complete: true,
        cooperation: Vec::new(),
    };
    let capture = Samples {
        colors: vec![vec![16000; 64]; 3],
        ir: Some(vec![45_000; 64]),
    };
    let metadata = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Positive,
        ice: None,
        calibration: None,
        gamma: hdri::TiffGamma::Linear,
        crop: [1, 2, 5, 8],
    };
    let info = hdri::CaptureInfo {
        multi_exposure: Some(step),
        ..Default::default()
    };
    let preview = hdri::ExposurePreview {
        pixels: (0..64).map(|i| [i, 0, 0, 128, 255, i, 0]).collect(),
        step,
    };
    let path = dir.path().join("new.dng");
    let scan = hdri::write_capture_with_comparison(
        &path,
        &pass,
        &capture,
        &metadata,
        info,
        Some(&preview),
    )
    .unwrap();
    scan.check_capture(&pass, &capture).unwrap();
    let full = preview::open_scan(&path).unwrap().comparison.unwrap();
    assert_eq!(full.step, step);
    assert_eq!(full.before.resolution(), [8, 8]);
    assert_eq!(full.long.pixels()[17].g(), 17);
    assert!(full.merged.is_none());
    let tiff = path.with_extension("tiff");
    scan.export_tiff_with_comparison(
        &tiff,
        Film::Positive,
        None,
        hdri::TiffPreview {
            gamma: metadata.gamma,
            gain: None,
        },
        Some(&preview),
    )
    .unwrap();
    let cropped = preview::open_scan(&tiff).unwrap();
    let detail = cropped.comparison.unwrap();
    assert_eq!(detail.step, step);
    assert_eq!(detail.before.resolution(), [4, 6]);
    assert_eq!(detail.before.pixels()[0], full.before.pixels()[17]);
    assert_eq!(detail.long.pixels()[23], full.long.pixels()[60]);
    assert!(detail.merged.unwrap() == cropped.planes.rgb);
    // TIFF-only Hybrid keeps the same pass comparison as an untreated TIFF.
    let hybrid_path = dir.path().join("hybrid.tiff");
    let report = Reporter {
        send: mpsc::channel().0,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    export_hybrid(
        read_master(&path).unwrap().scan,
        &hybrid_path,
        Film::Positive,
        None,
        Some(&preview),
        &report,
    )
    .unwrap();
    let hybrid = preview::open_scan(&hybrid_path).unwrap();
    let passes = hybrid.comparison.unwrap();
    assert!(passes.before == detail.before && passes.long == detail.long);
    assert!(passes.merged.unwrap() == hybrid.planes.rgb);
    let legacy = dir.path().join("old.dng");
    hdri::write_capture_with_info(&legacy, &pass, &capture, &metadata, info).unwrap();
    assert!(preview::open_scan(&legacy).unwrap().comparison.is_none());
    let mut bytes = fs::read(&path).unwrap();
    let prefix = match step {
        hdri::ExposureStep::One => b"nkscan+1",
        hdri::ExposureStep::Two => b"nkscan+2",
    };
    let index = bytes
        .windows(prefix.len())
        .position(|x| x == prefix)
        .unwrap();
    bytes[index + prefix.len() + 2] ^= 0xff;
    fs::write(&path, bytes).unwrap();
    assert!(preview::open_scan(&path).unwrap().comparison.is_none());
    hdri::read(fs::File::open(&path).unwrap())
        .unwrap()
        .check_capture(&pass, &capture)
        .unwrap();
}

#[test]
fn viewed_ice_export_preserves_the_master_and_matching_tiff() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("Roll_3.dng");
    let (width, height) = (96, 64);
    let pass = Pass {
        layout: Layout::single_line(height as u32, width as u32, vec![1, 2, 3]),
        rows: height,
        cols: width,
        complete: true,
        blocks: width,
        cooperation: Vec::new(),
    };
    let samples = [40600, 53400, 58000];
    let mut colors = samples.map(|value| vec![value; width * height]);
    let mut ir = vec![50000; width * height];
    let dust = width * (height / 2) + width / 2;
    ir[dust] /= 2;
    for plane in &mut colors {
        plane[dust] /= 2;
    }
    let capture = Samples {
        colors: colors.into(),
        ir: Some(ir),
    };
    let metadata = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Negative,
        ice: None,
        calibration: Some(nkscan::dust::Calibration {
            // Low dye leakage used to let Fine darken the whole negative.
            c: 0.01,
            ir_ref: 61_500.0,
        }),
        gamma: hdri::TiffGamma::Gamma22,
        crop: [8, 4, 88, 60],
    };
    hdri::write_capture(&source, &pass, &capture, &metadata).unwrap();
    let version = preview::open_scan(&source).unwrap().scan_version.unwrap();
    let original = fs::read(&source).unwrap();
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let run = |command| pollster::block_on(handle(&mut None, command, &report));
    run(Command::ExportTiff(source.clone())).unwrap();
    let matching = source.with_extension("tiff");
    let matching_bytes = fs::read(&matching).unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::FinishingFile(_)
    ));
    assert!(matches!(events.try_recv().unwrap(), Event::ExportedTiff(_)));
    let export = || Command::ExportTiffCopy {
        source: source.clone(),
        version,
        folder: folder.path().to_owned(),
        ice: TiffIce::Override(Some(Mode::Fine)),
    };
    run(export()).unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::FinishingFile(_)
    ));
    assert!(events.try_recv().is_err());

    let alternate = folder.path().join("Another folder");
    fs::create_dir(&alternate).unwrap();
    let saved_copy = || Command::ExportTiffCopy {
        source: source.clone(),
        version,
        folder: alternate.clone(),
        ice: TiffIce::Saved,
    };
    fs::write(&matching, b"unrelated TIFF").unwrap();
    assert!(!preview::open_scan(&source).unwrap().can_export_tiff);
    run(saved_copy()).unwrap();
    assert_eq!(
        fs::read(alternate.join("Roll_3.tiff")).unwrap(),
        matching_bytes
    );
    assert!(
        run(saved_copy())
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    assert_eq!(fs::read(&matching).unwrap(), b"unrelated TIFF");
    fs::write(&matching, &matching_bytes).unwrap();

    let copy = folder.path().join("Roll_3-ice-fine.tiff");
    let read_pixels = |path: &Path| {
        let mut decoder = tiff::decoder::Decoder::new(File::open(path).unwrap()).unwrap();
        assert_eq!(decoder.dimensions().unwrap(), (80, 56));
        assert_eq!(decoder.colortype().unwrap(), tiff::ColorType::RGB(16));
        let tiff::decoder::DecodingResult::U16(samples) = decoder.read_image().unwrap() else {
            panic!("expected 16-bit RGB");
        };
        samples
    };
    let untreated = read_pixels(&matching);
    let treated = read_pixels(&copy);
    let dust = ((height / 2 - 4) * 80 + width / 2 - 8) * 3;
    let gamma = nkscan::scan::profile::OutputGamma::new(2.2).unwrap();
    let clear = samples.map(|value| gamma.encode_16(value));
    assert_eq!(&untreated[..3], &clear);
    for (&actual, reference) in treated[..3].iter().zip(clear) {
        assert!(actual.abs_diff(reference) < 16);
    }
    assert!(treated[dust] > untreated[dust]);
    assert_eq!(
        &untreated[dust..dust + 3],
        &samples.map(|value| gamma.encode_16(value / 2))
    );
    let mut expected = hdri::read(File::open(&source).unwrap()).unwrap();
    expected.clean_rgb(Film::Negative, Quality::Fine).unwrap();
    let expected_pixels = (4..60)
        .flat_map(|y| (8..88).map(move |x| y * width + x))
        .flat_map(|i| {
            expected
                .rgb
                .each_ref()
                .map(|plane| gamma.encode_16(plane[i]))
        })
        .collect::<Vec<_>>();
    assert_eq!(treated, expected_pixels);
    assert_ne!(treated, untreated);
    let copy_bytes = fs::read(&copy).unwrap();
    assert!(
        run(export())
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    // A batch must produce the same pixels as separate exports at each quality.
    let second_roll = folder.path().join("Roll B");
    fs::create_dir(&second_roll).unwrap();
    let second = second_roll.join(source.file_name().unwrap());
    fs::copy(&source, &second).unwrap();
    let batch = |mode| Command::ExportBatchIce {
        sources: vec![source.clone(), second.clone()],
        folder: alternate.clone(),
        mode,
    };
    for (mode, suffix) in [
        (Mode::Normal, "normal"),
        (Mode::Fine, "fine"),
        (Mode::Hybrid, "hybrid"),
    ] {
        let name = format!("Roll_3-ice-{suffix}.tiff");
        if mode != Mode::Fine {
            run(Command::ExportTiffCopy {
                source: source.clone(),
                version,
                folder: folder.path().to_owned(),
                ice: TiffIce::Override(Some(mode)),
            })
            .unwrap();
        }
        assert_eq!(run(batch(mode)).unwrap(), "2 TIFFs saved");
        let expected = fs::read(folder.path().join(&name)).unwrap();
        for roll in [folder.path(), second_roll.as_path()] {
            assert_eq!(
                fs::read(alternate.join(roll.file_name().unwrap()).join(&name)).unwrap(),
                expected
            );
        }
        assert_eq!(run(batch(mode)).unwrap(), "0 TIFFs saved · 2 existing kept");
    }
    // A mixed batch must never save Normal under a Hybrid filename.
    let low = folder.path().join("Reduced.dng");
    let mut reduced = pass;
    reduced.layout.dpi = 2000;
    hdri::write_capture(&low, &reduced, &capture, &metadata).unwrap();
    let destination = tempfile::tempdir().unwrap();
    let result = run(Command::ExportBatchIce {
        folder: destination.path().to_owned(),
        sources: vec![low, source.clone()],
        mode: Mode::Hybrid,
    })
    .unwrap();
    assert!(
        result.contains("1 TIFF saved") && result.contains("1 skipped (Hybrid needs 4000 dpi)")
    );
    assert!(!destination.path().join("Reduced-ice-hybrid.tiff").exists());
    assert!(destination.path().join("Roll_3-ice-hybrid.tiff").exists());

    // Reopening the DNG after an interrupted capture must regenerate the same TIFF.
    let retry = folder.path().join("Retry.dng");
    let info = hdri::CaptureInfo {
        hybrid: true,
        ..Default::default()
    };
    let metadata = hdri::Metadata {
        ice: Some(Quality::Normal),
        ..metadata
    };
    reduced.layout.dpi = 4000;
    hdri::write_capture_with_info(&retry, &reduced, &capture, &metadata, info).unwrap();
    let reopened = preview::open_scan(&retry).unwrap();
    assert_eq!(reopened.nkscan_ice, Some(Mode::Hybrid));
    assert_eq!(reopened.saved_tiff.unwrap().ice, Some(Mode::Hybrid));
    run(Command::ExportTiff(retry.clone())).unwrap();
    assert_eq!(
        fs::read(retry.with_extension("tiff")).unwrap(),
        fs::read(destination.path().join("Roll_3-ice-hybrid.tiff")).unwrap()
    );
    read_master(&retry)
        .unwrap()
        .scan
        .check_capture(&reduced, &capture)
        .unwrap();
    assert_eq!(fs::read(&second).unwrap(), original);
    assert_eq!(fs::read(&copy).unwrap(), copy_bytes);
    assert_eq!(fs::read(&matching).unwrap(), matching_bytes);
    assert_eq!(fs::read(&source).unwrap(), original);
}

#[test]
fn a_tiff_update_requires_the_same_master_and_destination() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let source = folder.path().join("Frame_3.dng");
    let path = source.with_extension("tiff");
    let gain = hdri::PreviewGain::new([0.8, 0.63, 0.49]);
    write_test_master_with_gain(&source, gain);
    let original = fs::read(&source)?;
    let opened = preview::open_scan(&source)?;
    let settings = opened.saved_tiff.unwrap();
    let mut update = ice::Update {
        source: source.clone(),
        version: opened.scan_version.unwrap(),
        path: path.clone(),
        target: settings.target.unwrap(),
        mode: Mode::Fine,
    };
    // A new file arriving after the user opened the DNG must win.
    fs::write(&path, b"other file")?;
    assert!(update.write(|| Ok(())).is_err());
    assert_eq!(fs::read(&path)?, b"other file");
    fs::remove_file(&path)?;
    update.target = update.write(|| Ok(()))?;
    let saved_bytes = fs::read(&path)?;
    let mut decoder = tiff::decoder::Decoder::new(File::open(&path)?)?;
    assert_eq!(decoder.dimensions()?, (4, 6));
    assert_eq!(decoder.colortype()?, tiff::ColorType::RGB(16));
    let description = decoder.get_tag_ascii_string(tiff::tags::Tag::ImageDescription)?;
    assert_eq!(
        hdri::TiffPreview::from_description(&description),
        Some(hdri::TiffPreview {
            gamma: hdri::TiffGamma::Linear,
            gain
        })
    );
    assert_eq!(preview::open_scan(&source)?.nkscan_ice, Some(Mode::Fine));
    update.mode = Mode::Hybrid;
    let calls = std::cell::Cell::new(0);
    let cancelled = update.write(|| {
        calls.set(calls.get() + 1);
        ensure!(calls.get() < 4, "Cancelled");
        Ok(())
    });
    assert_eq!(cancelled.unwrap_err().to_string(), "Cancelled");
    assert_eq!(fs::read(&path)?, saved_bytes);
    // Replacing either file, even with byte-identical data, invalidates the old request.
    let replacement = folder.path().join("replacement");
    fs::write(&replacement, &saved_bytes)?;
    fs::rename(&replacement, &path)?;
    assert!(update.write(|| Ok(())).is_err());
    assert_eq!(fs::read(&path)?, saved_bytes);
    update.target = ice::Target::read(&source, settings.crop, settings.ice)?;
    fs::write(&replacement, &original)?;
    fs::rename(&replacement, &source)?;
    assert!(update.write(|| Ok(())).is_err());
    assert_eq!(fs::read(&source)?, original);
    assert_eq!(fs::read(&path)?, saved_bytes);
    Ok(())
}

#[test]
fn reopened_master_exports_its_missing_tiff_without_a_scanner() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Roll_3.dng");
    let gain = hdri::PreviewGain::new([0.8, 0.63, 0.49]);
    write_test_master_with_gain(&path, gain);
    let original = fs::read(&path).unwrap();
    let version = preview::open_scan(&path).unwrap().scan_version.unwrap();
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let mut connection = None;

    let mut open_scan = || {
        pollster::block_on(handle(
            &mut connection,
            Command::OpenScan {
                path: path.clone(),
                selection: Vec::new(),
            },
            &report,
        ))
        .unwrap();
        match events.try_recv().unwrap() {
            Event::Opened(source, scan) => {
                assert_eq!(source, path);
                assert_eq!(scan.planes.rgb.resolution(), [8, 8]);
                assert_eq!(scan.planes.ir.unwrap().resolution(), [8, 8]);
                assert_eq!(scan.nkscan_ice, Some(Mode::Normal));
                scan.can_export_tiff
            }
            _ => panic!("expected an opened scan"),
        }
    };
    assert!(open_scan());
    let export = || {
        pollster::block_on(handle(
            &mut None,
            Command::ExportTiff(path.clone()),
            &report,
        ))
    };
    let tiff = path.with_extension("tiff");
    fs::create_dir(&tiff).unwrap();
    assert!(!open_scan());
    let error = export().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Roll_3.tiff is occupied. Move the existing item before retrying.")
    );
    assert!(tiff.is_dir());
    assert!(events.try_recv().is_err());
    fs::rename(&tiff, folder.path().join("occupied output")).unwrap();
    export().unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::FinishingFile(_)
    ));
    assert!(matches!(events.try_recv().unwrap(), Event::ExportedTiff(source) if source == path));

    let mut decoder = tiff::decoder::Decoder::new(File::open(&tiff).unwrap()).unwrap();
    assert_eq!(decoder.dimensions().unwrap(), (4, 6));
    let description = decoder
        .get_tag_ascii_string(tiff::tags::Tag::ImageDescription)
        .unwrap();
    assert_eq!(
        hdri::TiffPreview::from_description(&description),
        Some(hdri::TiffPreview {
            gamma: hdri::TiffGamma::Linear,
            gain
        })
    );
    assert!(
        matches!(decoder.read_image().unwrap(), tiff::decoder::DecodingResult::U16(rgb)
        if rgb == [8192, 4096, 2048].repeat(4 * 6))
    );
    let saved = fs::read(&tiff).unwrap();
    assert!(!open_scan());
    assert!(export().is_err());
    assert_eq!(fs::read(&tiff).unwrap(), saved);
    assert_eq!(fs::read(&path).unwrap(), original);

    let pending = folder.path().join("Roll_4.dng");
    fs::copy(&path, &pending).unwrap();
    let occupied = folder.path().join("Roll_2.dng");
    fs::copy(&path, &occupied).unwrap();
    fs::write(occupied.with_extension("tiff"), b"another file").unwrap();
    let legacy = folder.path().join("Roll_5.dng");
    fs::copy(&path, &legacy).unwrap();
    let legacy_tiff = legacy.with_extension("tiff");
    hdri::read(File::open(&legacy).unwrap())
        .unwrap()
        .export_tiff(&legacy_tiff, Film::Negative, None, 1.0)
        .unwrap();
    let legacy_bytes = fs::read(&legacy_tiff).unwrap();
    assert!(events.try_recv().is_err());
    let result = pollster::block_on(handle(
        &mut None,
        Command::ResumeTiffs(vec![
            (1, occupied.clone()),
            (2, path.clone()),
            (3, pending.clone()),
            (4, legacy),
        ]),
        &report,
    ));
    let failure = result.unwrap_err().to_string();
    assert!(failure.contains("3 TIFFs saved · 1 failed"));
    assert!(failure.contains("Frame 2"));
    assert!(failure.contains("already exists and differs"));
    let saved_events = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Saved(index, path) => Some((index, path)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        saved_events,
        [
            (2, tiff.clone()),
            (3, pending.with_extension("tiff")),
            (4, legacy_tiff.clone())
        ]
    );
    assert_eq!(fs::read(legacy_tiff).unwrap(), legacy_bytes);
    assert_eq!(fs::read(pending.with_extension("tiff")).unwrap(), saved);
    assert_eq!(fs::read(pending).unwrap(), original);
    assert_eq!(fs::read(tiff).unwrap(), saved);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(
        fs::read(occupied.with_extension("tiff")).unwrap(),
        b"another file"
    );

    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
        .unwrap();
    let error = pollster::block_on(handle(
        &mut None,
        Command::ReviewIce(path, preview::IceReview::Nkscan(Mode::Fine), version),
        &report,
    ))
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("The master changed. Open it again")
    );
}

#[test]
fn archive_batch_keeps_existing_files_and_continues_after_a_bad_master() {
    let folder = tempfile::tempdir().unwrap();
    let [existing, damaged, other, blocked, missing] = ["one", "two", "three", "blocked", "four"]
        .map(|name| folder.path().join(format!("{name}.dng")));
    write_test_master(&existing);
    let existing_bytes = b"already saved";
    fs::write(existing.with_extension("tiff"), existing_bytes).unwrap();
    fs::write(&damaged, b"broken DNG").unwrap();
    nkscan::scan::tiff_output::write_rgb16(
        File::create(&other).unwrap(),
        (1, 1),
        4000,
        [&[1], &[2], &[3]],
    )
    .unwrap();
    fs::copy(&existing, &blocked).unwrap();
    let blocked_tiff = blocked.with_extension("tiff");
    fs::create_dir(&blocked_tiff).unwrap();
    fs::copy(&existing, &missing).unwrap();
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let opening = pollster::block_on(handle(
        &mut None,
        Command::OpenScan {
            path: damaged.clone(),
            selection: vec![damaged.clone(), other.clone(), missing.clone()],
        },
        &report,
    ));
    assert!(opening.is_err());
    assert!(
        matches!(events.try_recv(), Ok(Event::ArchiveSelection(paths)) if paths == [missing.clone()])
    );
    let result = pollster::block_on(handle(
        &mut None,
        Command::ExportMissingTiffs(vec![
            existing.clone(),
            damaged.clone(),
            other.clone(),
            blocked,
            missing.clone(),
        ]),
        &report,
    ));
    let failure = result.unwrap_err().to_string();
    assert!(
        failure
            .contains("1 TIFF saved · 1 existing kept · 1 from other formats skipped · 2 failed")
    );
    assert!(failure.contains("two.dng"));
    assert!(failure.contains("blocked.tiff is occupied. Move the existing item before retrying."));
    assert!(blocked_tiff.is_dir());
    assert!(
        events
            .try_iter()
            .any(|event| matches!(event, Event::ExportedTiff(path) if path == missing))
    );
    assert!(missing.with_extension("tiff").is_file());
    assert!(!damaged.with_extension("tiff").exists());
    assert!(!other.with_extension("tiff").exists());
    assert_eq!(
        fs::read(existing.with_extension("tiff")).unwrap(),
        existing_bytes
    );
    assert_eq!(fs::read(missing).unwrap(), fs::read(existing).unwrap());
}

#[test]
fn tiff_only_reads_infrared_only_when_ice_can_run() {
    for film in [
        Film::Negative,
        Film::Positive,
        Film::Kodachrome,
        Film::MonochromeNegative,
    ] {
        for ice in [
            None,
            Some(Mode::Normal),
            Some(Mode::Fine),
            Some(Mode::Hybrid),
        ] {
            let mut settings = Settings {
                ice,
                ..Default::default()
            };
            assert!(settings.captures_infrared(film, Output::MasterOnly));
            assert!(settings.captures_infrared(film, Output::MasterAndTiff));
            settings.rgb_only = true;
            assert!(!settings.captures_infrared(film, Output::MasterOnly));
            assert!(!settings.captures_infrared(film, Output::MasterAndTiff));
            assert_eq!(
                settings.captures_infrared(film, Output::TiffOnly),
                matches!(film, Film::Negative | Film::Positive) && ice.is_some(),
            );
            assert_eq!(Output::MasterOnly.tiff_ice(film, ice), None);
        }
    }
}

#[test]
fn paired_windows_require_the_actual_channels_and_matching_edges() {
    use nkscan::protocol::caps::set_window::ColorInterleaving;
    let paired = ColorInterleaving::MULTILINE_SIMULTANEOUS;
    let single = ColorInterleaving::LINE_WITHOUT_DISTANCE;
    let full = Rect {
        left: 0,
        right: 3946,
        top: 12348,
        bottom: 18306,
    };
    let mut layout = Layout::single_line(3946, 5958, vec![1, 2, 3]);
    layout.interleaving = paired;
    layout.packed_rows = 2;
    let mut pass = Pass {
        layout,
        rows: 3946,
        cols: 5958,
        complete: true,
        blocks: 2979,
        cooperation: vec![],
    };
    let mut windows = [1, 2, 3, 9].map(|id| {
        let mut w = Window::try_from(&[0; window::LENGTH][..]).unwrap();
        w.id = id;
        w.resolution = (4000, 4000);
        w.bpp = 16;
        w.origin = (0, 12348);
        w.size = (3946, 5958);
        w.color_interleaving = if id == 9 { single } else { paired };
        w
    });
    let check = |p: &Pass, w: &[Window], ir| verify_two_line(p, w, full, ir).is_ok();
    assert!(check(&pass, &windows, false));
    assert!(!check(&pass, &windows, true));
    assert!(!check(&pass, &windows[..2], false));
    pass.layout.channels.insert(0, 9);
    assert!(!check(&pass, &windows, true));
    windows[3].color_interleaving = paired;
    assert!(check(&pass, &windows, true));
    assert!(!check(&pass, &windows, false));
    pass.layout.truncated_lines_frame = (1, 1);
    assert!(!check(&pass, &windows, true));
    pass.layout.truncated_lines_frame = (0, 0);
    pass.layout.packed_rows = 1;
    assert!(!check(&pass, &windows, true));
    pass.layout.packed_rows = 2;
    windows[1].resolution.1 = 2000;
    assert!(!check(&pass, &windows, true));
    windows[1].resolution.1 = 4000;
    windows[1].origin.1 += 1;
    assert!(!check(&pass, &windows, true));

    // The +1 px inset starts on the second half of a pair. The next
    // position starts on a pair boundary and needs no extra columns.
    pass.cols = 5918;
    pass.layout.lines = 5918;
    for (start, wire_start, wire_width, trim) in [(12369, 12368, 5920, 1), (12370, 12370, 5918, 0)]
    {
        let frame = Rect {
            top: start,
            bottom: start + 5918,
            ..full
        };
        for window in &mut windows {
            window.origin.1 = wire_start;
            window.size.1 = wire_width;
        }
        pass.layout.truncated_lines_frame = (trim, trim);
        assert!(verify_two_line(&pass, &windows, frame, true).is_ok());
        pass.layout.truncated_lines_frame = (trim, 1 - trim);
        assert!(verify_two_line(&pass, &windows, frame, true).is_err());
        pass.layout.truncated_lines_frame = (trim, trim);
        windows[3].origin.1 += 1;
        assert!(verify_two_line(&pass, &windows, frame, true).is_err());
        pass.layout.channels.remove(0);
        assert!(verify_two_line(&pass, &windows, frame, false).is_ok());
        windows[1].size.1 -= 2;
        assert!(verify_two_line(&pass, &windows, frame, false).is_err());
        pass.layout.channels.insert(0, 9);
    }
}

#[test]
fn two_line_readout_only_uses_checked_4000_dpi_strip_settings() {
    let mut settings = Settings::default();
    assert!(settings.two_line);
    let mut frame = settings.clone();
    let old = settings.clone();
    settings.two_line = false;
    frame.inherit_changes(&old, &settings);
    assert!(!frame.two_line);
    assert!(supports_two_line(frame.dpi, frame.samples));
    assert!(!supports_two_line(2000, 1));
    assert!(!supports_two_line(4000, 2));

    for film in [
        Film::Negative,
        Film::Positive,
        Film::MonochromeNegative,
        Film::Kodachrome,
    ] {
        for output in [Output::MasterOnly, Output::MasterAndTiff, Output::TiffOnly] {
            frame.rgb_only = true;
            frame.ice = None;
            assert!(!frame.captures_infrared(film, output));
            frame.rgb_only = false;
            frame.ice = Some(Mode::Normal);
            let safe = film.ls5000_ice_warning().is_none();
            assert_eq!(
                frame.captures_infrared(film, output),
                output != Output::TiffOnly || safe
            );
            assert_eq!(
                output.tiff_ice(film, frame.ice).is_some(),
                output != Output::MasterOnly && safe
            );
        }
    }

    let full = |top| Rect {
        left: 0,
        right: 3946,
        top,
        bottom: top + 5958,
    };
    assert!(paired_window(12292, full(12292)));
    assert!(!paired_window(12292, full(12293)));
    assert!(!paired_window(12292, full(12294)));
    assert!(!paired_window(12291, full(12291)));
    assert!(!paired_window(12292, full(12291)));
    for offset in -21..=21 {
        let fine = framing::StripWindow {
            anchor: 0,
            offset,
            inset: 20,
        }
        .rect(full(12292))
        .unwrap();
        assert_eq!(paired_window(12292, fine), offset.abs() <= 20);
        assert!(!paired_window(12291, fine));
    }
    assert!(!paired_window(
        12292,
        Rect {
            right: 1024,
            ..full(12292)
        }
    ));
    assert!(!paired_window(
        12292,
        Rect {
            bottom: 18249,
            ..full(12292)
        }
    ));
}

fn coolscan_v_pages() -> std::collections::HashMap<String, Vec<u8>> {
    let mut pages = std::collections::HashMap::new();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nkscan/tests/fixtures/thumbnail_window/ls50");
    for entry in fs::read_dir(fixtures).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if let Some(code) = name
            .to_str()
            .and_then(|name| name.strip_prefix("page_"))
            .and_then(|name| name.strip_suffix(".bin"))
        {
            pages.insert(code.to_owned(), fs::read(entry.path()).unwrap());
        }
    }
    pages
}

struct CoolscanReplay<F> {
    pages: std::collections::HashMap<String, Vec<u8>>,
    command: F,
    windows: Vec<Window>,
}

impl<F> CoolscanReplay<F> {
    fn new(pages: std::collections::HashMap<String, Vec<u8>>, command: F) -> Self {
        Self {
            pages,
            command,
            windows: Vec::new(),
        }
    }
}

impl<F: FnMut(&[u8], Data<'_>) -> Completion + Send> Transport for CoolscanReplay<F> {
    fn max_transfer(&self) -> usize {
        65536
    }

    fn execute<'a>(
        &'a mut self,
        cdb: &'a [u8],
        data: Data<'a>,
        _: Duration,
    ) -> BoxFuture<'a, std::result::Result<Completion, transport::Error>> {
        let answer = match (cdb[0], data) {
            (0x12, Data::In(buf)) => {
                let key = if cdb[1] & 1 == 0 {
                    "std".into()
                } else {
                    format!("{:02x}", cdb[2])
                };
                match self.pages.get(&key) {
                    Some(page) => {
                        let len = buf.len().min(page.len());
                        buf[..len].copy_from_slice(&page[..len]);
                        good(len)
                    }
                    None if key == "c1" => (self.command)(cdb, Data::In(buf)),
                    None => scanner_sense(5, 0x24),
                }
            }
            (0x24, Data::Out(payload)) => {
                let set = Window::try_from(&payload[window::HEADER..]).unwrap();
                self.windows.retain(|w| w.id != set.id);
                self.windows.push(set);
                (self.command)(cdb, Data::Out(payload))
            }
            (0x25, Data::In(buf)) => {
                let length = (6 + self.windows.len() * window::LENGTH) as u16;
                buf[..2].copy_from_slice(&length.to_be_bytes());
                buf[6..8].copy_from_slice(&(window::LENGTH as u16).to_be_bytes());
                for (out, window) in buf[window::HEADER..]
                    .as_chunks_mut::<{ window::LENGTH }>()
                    .0
                    .iter_mut()
                    .zip(&self.windows)
                {
                    out.copy_from_slice(&window.to_bytes());
                }
                good(buf.len())
            }
            (0x16 | 0x17, Data::None) => good(0),
            (0x15, Data::Out(bytes)) => good(bytes.len()),
            (_, data) => (self.command)(cdb, data),
        };
        Box::pin(std::future::ready(Ok(answer)))
    }
}

fn good(transferred: usize) -> Completion {
    Completion {
        status: Status::Good,
        sense: None,
        transferred,
    }
}

fn scanner_sense(key: u8, asc: u8) -> Completion {
    Completion {
        status: Status::CheckCondition,
        sense: Some(Sense {
            key,
            asc,
            ascq: 0,
            tsc: None,
            ili: false,
            information: None,
            raw: Vec::new(),
        }),
        transferred: 0,
    }
}

#[test]
fn ma21_waits_for_fh3_and_detects_one_frame_without_moving_the_stage() {
    pollster::block_on(async {
        let mut pages = coolscan_v_pages();
        pages.get_mut("std").unwrap()[16..32].copy_from_slice(b"LS-5000 ED      ");
        pages.insert("01".into(), b"\x06\x01\0\x07\x06Mount\0".to_vec());
        pages.insert("10".into(), b"\x06\x10\0\x06\x05FH-3\0".to_vec());
        // The MA-21 has no perforation reader, LOAD or UNLOAD.
        let features = pages.get_mut("e1").unwrap();
        features[4..11].copy_from_slice(&[0x82, 0x0c, 0x80, 0xb0, 0x90, 0x9a, 0x7c]);
        features[22..24].copy_from_slice(&[2, 0]);
        features[26] = 0x09;
        features[30] = 0;
        let mut address = pages.remove("c1").unwrap();
        address[17] = 0x22;
        address[46..50].copy_from_slice(&5781u32.to_be_bytes());
        address[58..62].copy_from_slice(&5782u32.to_be_bytes());
        address[62..74].fill(0);
        address[74..76].fill(1);
        let inserted = Arc::new(AtomicBool::new(false));
        let holder = inserted.clone();
        let mut announced = false;
        let mut changed = false;
        let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
            (0x12, Data::In(buf)) if cdb[2] == 0xc1 => {
                address[15] = if announced && holder.load(Ordering::Relaxed) {
                    0x10
                } else {
                    0
                };
                let len = buf.len().min(address.len());
                buf[..len].copy_from_slice(&address[..len]);
                good(len)
            }
            // On insertion the real MA-21 first reported an empty
            // address page, then 06/3F/03 and 06/28/00 in that order.
            (0, Data::None) if holder.load(Ordering::Relaxed) && !announced => {
                announced = true;
                let mut attention = scanner_sense(6, 0x3f);
                attention.sense.as_mut().unwrap().ascq = 3;
                attention
            }
            (0, Data::None) if holder.load(Ordering::Relaxed) && !changed => {
                changed = true;
                scanner_sense(6, 0x28)
            }
            (0, Data::None) if holder.load(Ordering::Relaxed) => good(0),
            (0, Data::None) => scanner_sense(2, 0x3a),
            (0xe1, _) | (0x28, _) => scanner_sense(5, 0x24),
            _ => panic!("unexpected command during holder detection {cdb:02x?}"),
        };
        let session = Session::open_unstaged(Box::new(CoolscanReplay::new(pages, command)))
            .await
            .unwrap();
        let mut connection = Some(Connection {
            usb: None,
            session,
            strip: None,
            staged: None,
            roll_exposure: None,
        });
        let (send, rx) = mpsc::channel();
        let report = Reporter {
            send,
            context: UiContext::default(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        handle(&mut connection, Command::CheckAdapter, &report)
            .await
            .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::AdapterChecked(Some(false)))
        ));
        assert_eq!(
            handle(
                &mut connection,
                Command::CheckFrame(Film::Negative),
                &report
            )
            .await
            .unwrap(),
            NO_MOUNT_MEDIA
        );
        let lock = Some((Film::Negative, Exposures::default()));
        connection.as_mut().unwrap().roll_exposure = lock.clone();
        inserted.store(true, Ordering::Relaxed);
        handle(&mut connection, Command::CheckAdapter, &report)
            .await
            .unwrap();
        assert!(
            matches!(rx.try_recv(), Ok(Event::Connected { info, mount: true, eject_media: None, .. }) if info.label().contains("FH-3"))
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::AdapterChecked(Some(true)))
        ));
        handle(
            &mut connection,
            Command::CheckFrame(Film::Negative),
            &report,
        )
        .await
        .unwrap();
        assert!(
            matches!(rx.try_recv(), Ok(Event::Filmstrip { image: None, frames }) if frames.len() == 1 && frames[0].offsets.is_none())
        );
        let c = connection.as_ref().unwrap();
        assert_eq!(c.strip.as_ref().unwrap().frames[0].bottom, 5782);
        assert!(c.staged.is_none());
        assert_eq!(c.roll_exposure, lock);
        inserted.store(false, Ordering::Relaxed);
        handle(&mut connection, Command::CheckAdapter, &report)
            .await
            .unwrap();
        assert!(connection.as_ref().unwrap().strip.is_none());
        assert_eq!(connection.as_ref().unwrap().roll_exposure, lock);
        connection.unwrap().session.close().await.unwrap();
    });
}

#[test]
fn shading_reads_leave_loaded_film_alone_and_bracket_manual_calibration() {
    use calibration::View;
    pollster::block_on(async {
        let mut pages = coolscan_v_pages();
        pages.get_mut("std").unwrap()[16..32].copy_from_slice(b"LS-5000 ED      ");
        let loaded = Arc::new(AtomicBool::new(true));
        let film = loaded.clone();
        let mut calibrated = false;
        let mut prepared = false;
        let mut reads = 0;
        let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
            (0, Data::None) if film.load(Ordering::Relaxed) => good(0),
            (0, Data::None) => scanner_sense(2, 0x3a),
            (0x28, Data::In(buf)) if cdb[2] == 0x84 => {
                assert_eq!(cdb[4], [1, 2, 3, 9][reads % 4]);
                assert_eq!(cdb[5], 1);
                buf[..6].copy_from_slice(&[0x84, 16, 0, 0, 0xb8, 0xf8]);
                if buf.len() > 6 {
                    assert_eq!(buf.len(), 47358);
                    buf[6..].fill(if calibrated { 2 } else { 1 });
                    reads += 1;
                }
                good(buf.len())
            }
            (0xe0, Data::Out(payload)) if cdb[2] == 0xb0 => {
                assert_eq!(reads, 8);
                assert!(!film.load(Ordering::Relaxed));
                prepared = true;
                good(payload.len())
            }
            (0xc1, Data::None) if prepared => {
                calibrated = true;
                good(0)
            }
            (0xe1, _) | (0x28, _) => scanner_sense(5, 0x24),
            _ => panic!("unexpected command {cdb:02x?}"),
        };
        let session = Session::open_unstaged(Box::new(CoolscanReplay::new(pages, command)))
            .await
            .unwrap();
        let mut connection = Some(Connection {
            usb: None,
            session,
            strip: None,
            staged: Some(0),
            roll_exposure: None,
        });
        let (send, rx) = mpsc::channel();
        let report = Reporter {
            send,
            context: UiContext::default(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        handle(&mut connection, Command::ReadShading, &report)
            .await
            .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Shading(View::Current, _))
        ));
        let error = handle(&mut connection, Command::Calibrate, &report)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Remove the film"), "{error}");
        assert_eq!(connection.as_ref().unwrap().staged, Some(0));
        assert!(rx.try_recv().is_err());
        loaded.store(false, Ordering::Relaxed);
        handle(&mut connection, Command::Calibrate, &report)
            .await
            .unwrap();
        let Ok(Event::Shading(View::Before, a)) = rx.try_recv() else {
            panic!("missing baseline")
        };
        let Ok(Event::Shading(View::After, b)) = rx.try_recv() else {
            panic!("missing measurement")
        };
        assert!(!Arc::ptr_eq(&a, &b));
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn coolscan_v_infrared_capture_keeps_all_four_channels() {
    use nkscan::protocol::data::{BoundaryType2, FramePosition, FrameTable};
    pollster::block_on(async {
        let pages = coolscan_v_pages();
        let mut ids = Vec::new();
        let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
            (0x00, Data::None) => good(0),
            (0x24, Data::Out(bytes)) => {
                let w = Window::try_from(&bytes[window::HEADER..]).unwrap();
                assert_eq!(w.bpp, 14);
                ids.push(w.id);
                good(bytes.len())
            }
            (0x1b, Data::Out(channels)) => {
                assert_eq!(ids, channels);
                assert_eq!(channels, [9, 1, 2, 3]);
                ids.clear();
                good(channels.len())
            }
            (0x28, Data::In(bytes)) if cdb[2] == 0 => {
                bytes.fill(0x21);
                good(bytes.len())
            }
            (0x2a, Data::Out(bytes)) if cdb[2] == 0x8f => good(bytes.len()),
            (0xe1, _) | (0x28, _) => scanner_sense(5, 0x24),
            _ => panic!("unexpected command {cdb:02x?}"),
        };
        let mut session = Session::open_unstaged(Box::new(CoolscanReplay::new(pages, command)))
            .await
            .unwrap();
        let rect = Rect {
            top: 1000,
            bottom: 1256,
            left: 224,
            right: 480,
        };
        let table = BoundaryType2 {
            frames: vec![FramePosition {
                top: rect.top,
                ..Default::default()
            }],
        };
        session.set_boundaries_type2(&table).await.unwrap();
        let discovery = Discovery {
            table: FrameTable::BoundaryType2(table),
            frames: vec![rect],
            thumbnail: None,
            line_pitch: None,
            column_addresses: None,
            row_addresses: None,
            perforations: None,
            isolated_frame: None,
            contrast: None,
            base_density: None,
        };
        let generation = session.medium_changes();
        let mut exposure = Exposures::default();
        for c in [
            Channel::Red,
            Channel::Green,
            Channel::Blue,
            Channel::Infrared,
        ] {
            exposure.set(c, 10000);
        }
        let mut connection = Connection {
            session,
            usb: None,
            staged: Some(generation),
            roll_exposure: Some((Film::Positive, exposure)),
            strip: Some(Strip::new(
                Film::Positive,
                discovery,
                Samples::default(),
                generation,
            )),
        };
        let (send, events) = mpsc::channel();
        let report = Reporter {
            send,
            context: UiContext::default(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let job = Job {
            index: 0,
            crop: preview::FULL,
            focus: None,
            settings: Settings {
                focus_mode: FocusMode::Hold,
                ..Default::default()
            },
        };
        let dir = tempfile::tempdir().unwrap();
        connection
            .scan(
                vec![job],
                automatic_names(dir.path().join("Frame")),
                true,
                Output::MasterAndTiff,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        let mut master = None;
        for event in events.try_iter() {
            match event {
                Event::Archived(_, path) => {
                    master = Some(hdri::read(File::open(path).unwrap()).unwrap())
                }
                Event::Saved(_, path) => assert!(path.is_file()),
                _ => {}
            }
        }
        let master = master.unwrap();
        assert_eq!(master.metadata.unwrap().model, Model::Ls50);
        assert_eq!(master.dimensions, (256, 256));
        assert_eq!(master.ir.len(), 256 * 256);
        assert_eq!(master.ir, master.rgb[0]);
        assert!(master.ir[0] > 32000);
        assert_eq!(fs::read_dir(dir.path().join("TIFF")).unwrap().count(), 1);
    });
}

#[test]
fn rgb_only_preview_and_capture_never_request_an_infrared_read() {
    use nkscan::protocol::{
        caps::set_window::{BitDepth, ColorInterleaving},
        data::{BoundaryType2, FramePosition, FrameTable, PerfInformation},
    };
    use std::sync::{Mutex, atomic::AtomicU8};
    use tiff::{
        decoder::{Decoder, DecodingResult, ifd::Value},
        tags::Tag,
    };

    pollster::block_on(async {
        let mut pages = coolscan_v_pages();
        // Model the LS-5000's resolutions and readout modes with a small gate.
        pages.get_mut("std").unwrap()[16..32].copy_from_slice(b"LS-5000 ED      ");
        let set_window = pages.get_mut("d1").unwrap();
        set_window[6] |= ColorInterleaving::MULTILINE_SIMULTANEOUS.bits();
        set_window[10] = BitDepth::BIT_16.bits();
        let address = pages.get_mut("c1").unwrap();
        address[16] = (address[16] & !0b11) | 0b11; // Optical pitch or an even multiple.
        address[58..62].copy_from_slice(&169_u32.to_be_bytes()); // Small test gate, one spare pixel.
        address[85..87].copy_from_slice(&[1, 2]);

        let passes = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&passes);
        let origins = Arc::new(Mutex::new(Vec::new()));
        let log_origins = Arc::clone(&origins);
        let changed = Arc::new(AtomicBool::new(false));
        let attention = Arc::clone(&changed);
        let sample = Arc::new(AtomicU8::new(0xa0));
        let scan_sample = Arc::clone(&sample);
        let mut windows = Vec::new();
        let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
            (0x00, Data::None) if attention.swap(false, Ordering::Relaxed) => {
                scanner_sense(6, 0x28)
            }
            (0x00, Data::None) => good(0),
            (0x24, Data::Out(payload)) => {
                let window = Window::try_from(&payload[window::HEADER..]).unwrap();
                assert!(
                    (1..=3).contains(&window.id),
                    "unexpected window {}",
                    window.id
                );
                windows.push(window);
                good(payload.len())
            }
            (0x1b, Data::Out(ids)) => {
                assert_eq!(ids, [1, 2, 3]);
                assert_eq!(windows.len(), 3);
                log.lock()
                    .unwrap()
                    .push((windows[0].resolution.0, windows[0].color_interleaving));
                log_origins.lock().unwrap().push(windows[0].origin.1);
                windows.clear();
                good(ids.len())
            }
            (0x28, Data::In(buf)) if cdb[2] == 0 => {
                buf.fill(scan_sample.load(Ordering::Relaxed));
                good(buf.len())
            }
            (0x28, Data::In(buf)) if cdb[2] == 0x8c => {
                assert!(
                    (1..=3).contains(&cdb[4]),
                    "unexpected exposure channel {}",
                    cdb[4]
                );
                let reply = [0x8c, cdb[5], 0, 0, 0, 4, 0, 0, 0x27, 0x10];
                buf.copy_from_slice(&reply[..buf.len()]);
                good(buf.len())
            }
            (0x2a, Data::Out(bytes)) if cdb[2] == 0x8f => good(bytes.len()),
            (0xe1, _) | (0x28, _) if cdb[2] != 0x8e => scanner_sense(5, 0x24),
            _ => panic!("unexpected scanner command {cdb:02x?}"),
        };
        let mut session = Session::open_unstaged(Box::new(CoolscanReplay::new(pages, command)))
            .await
            .unwrap();
        let resolutions = scan_resolutions(session.capabilities());
        assert_eq!(
            resolutions,
            [
                4000, 2000, 1000, 666, 500, 400, 333, 285, 250, 222, 200, 181, 166, 153, 142, 133,
                125, 117, 111, 105, 100, 95, 90
            ]
        );
        let frames = [1000, 7000]
            .map(|top| Rect {
                top,
                bottom: top + 168,
                left: 224,
                right: 392,
            })
            .to_vec();
        let table = BoundaryType2 {
            frames: frames
                .iter()
                .map(|frame| FramePosition {
                    top: frame.top,
                    ..Default::default()
                })
                .collect(),
        };
        session.set_boundaries_type2(&table).await.unwrap();
        let mut connection = Connection {
            usb: None,
            staged: Some(session.medium_changes()),
            roll_exposure: None,
            strip: Some(Strip {
                film: Film::Negative,
                generation: session.medium_changes(),
                frames: frames.clone(),
                discovery: Discovery {
                    table: FrameTable::BoundaryType2(table),
                    frames,
                    thumbnail: None,
                    line_pitch: None,
                    column_addresses: None,
                    row_addresses: None,
                    perforations: None,
                    isolated_frame: None,
                    contrast: None,
                    base_density: None,
                },
                thumbnail_samples: Samples::default(),
                previews: vec![None, None],
                preview_exposures: vec![None; 2],
                scan_exposures: vec![None; 2],
                pending_masters: vec![None; 2],
            }),
            session,
        };
        let (send, events) = mpsc::channel();
        let report = Reporter {
            send,
            context: UiContext::default(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let job = |index| Job {
            index,
            crop: preview::FULL,
            focus: None,
            settings: Settings {
                two_line: true,
                ice: None,
                focus_mode: FocusMode::Hold,
                ..Settings::default()
            },
        };
        connection
            .preview(&job(0), Output::TiffOnly, false, &report)
            .await
            .unwrap();
        assert!(
            events.try_iter().any(|event| matches!(event,
                Event::Capturing {source: LiveSource::Preview {index: 0, pass: 1}, patch, ..}
                if patch.planes.ir.is_none() && patch.decoded > 0
            )),
            "a preview must send live pixels before the completed image"
        );
        assert!(events.try_iter().any(
            |event| matches!(event, Event::Preview(0, image, _, _) if image.planes.ir.is_none() && image.before_ice.is_none())
        ));
        let preview_passes = passes.lock().unwrap().len();
        assert!(preview_passes >= 2, "the preview must meter before reading");
        let folder = tempfile::tempdir().unwrap();
        connection
            .scan(
                vec![job(0), job(1)],
                automatic_names(folder.path().join("roll")),
                false,
                Output::TiffOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        let readouts: Vec<_> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::PlannedReadout(i, lines) => Some(("planned", i, lines)),
                Event::ScanReadout(i, lines) => Some(("captured", i, lines)),
                _ => None,
            })
            .collect();
        assert_eq!(
            readouts,
            [
                ("planned", 0, 1),
                ("planned", 1, 1),
                ("captured", 0, 1),
                ("captured", 1, 1),
            ]
        );
        {
            let passes = passes.lock().unwrap();
            // Paired readout is advertised but the gate is too small for it.
            let optical = (4000, ColorInterleaving::LINE_WITHOUT_DISTANCE);
            assert_eq!(
                passes[preview_passes], optical,
                "the first capture reuses its preview exposure"
            );
            let (last, metering) = passes[preview_passes + 1..].split_last().unwrap();
            assert_eq!(*last, optical);
            assert!(!metering.is_empty());
            assert!(metering.iter().all(|&(dpi, _)| dpi < 4000));
        }
        assert!(!folder.path().join("DNG").exists());
        let tiffs = folder.path().join("TIFF");
        assert_eq!(fs::read_dir(&tiffs).unwrap().count(), 2);
        let check_tiff = |path: &Path, dpi, side| {
            let mut tiff = Decoder::new(File::open(path).unwrap()).unwrap();
            let description = tiff.get_tag_ascii_string(Tag::ImageDescription).unwrap();
            assert_eq!(
                hdri::TiffPreview::from_description(&description)
                    .unwrap()
                    .gamma,
                hdri::TiffGamma::Linear
            );
            for tag in [Tag::XResolution, Tag::YResolution] {
                assert_eq!(tiff.find_tag(tag).unwrap(), Some(Value::Rational(dpi, 1)));
            }
            assert_eq!(
                tiff.find_tag(Tag::ResolutionUnit).unwrap(),
                Some(Value::Short(2))
            );
            assert_eq!(tiff.dimensions().unwrap(), (side, side));
            assert_eq!(tiff.colortype().unwrap(), ::tiff::ColorType::RGB(16));
            let expected = u16::from_be_bytes([sample.load(Ordering::Relaxed); 2]);
            assert!(
                matches!(tiff.read_image().unwrap(), DecodingResult::U16(rgb)
                if rgb.iter().all(|&sample| sample == expected))
            );
        };
        for frame in [1, 2] {
            check_tiff(&tiffs.join(format!("roll_{frame}.tiff")), 4000, 168);
        }
        let first = tiffs.join("roll_1.tiff");
        let second = tiffs.join("roll_2.tiff");
        let second_bytes = fs::read(&second).unwrap();
        fs::rename(&first, folder.path().join("rejected.tiff")).unwrap();
        connection
            .scan(
                vec![job(0)],
                automatic_names(folder.path().join("roll")),
                false,
                Output::TiffOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        check_tiff(&tiffs.join("roll_3.tiff"), 4000, 168);
        assert!(!first.exists());
        assert_eq!(fs::read(&second).unwrap(), second_bytes);
        // Reuse the same frame and exposure so only the selected resolution changes.
        for (index, &dpi) in resolutions.iter().enumerate().skip(1) {
            let mut next = job(0);
            next.settings.dpi = dpi;
            let prefix = folder.path().join(format!("dpi_{dpi}"));
            let before = passes.lock().unwrap().len();
            connection
                .scan(
                    vec![next],
                    automatic_names(prefix),
                    false,
                    Output::TiffOnly,
                    hdri::TiffGamma::Linear,
                    &report,
                )
                .await
                .unwrap();
            assert_eq!(
                passes.lock().unwrap()[before..],
                [(dpi, ColorInterleaving::LINE_WITHOUT_DISTANCE)]
            );
            check_tiff(
                &tiffs.join(format!("dpi_{dpi}_1.tiff")),
                u32::from(dpi),
                168 / (2 * index as u32),
            );
        }

        // The transport above rejects every channel outside RGB, including during metering.
        let mut rgb = job(0);
        rgb.settings.rgb_only = true;
        connection
            .preview(&rgb, Output::MasterAndTiff, false, &report)
            .await
            .unwrap();
        connection
            .scan(
                vec![rgb],
                automatic_names(folder.path().join("RGB")),
                false,
                Output::MasterAndTiff,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        let source = folder.path().join("DNG/RGB_1.dng");
        check_tiff(&tiffs.join("RGB_1.tiff"), 4000, 168);
        let opened = preview::open_scan(&source).unwrap();
        assert!(opened.planes.ir.is_none() && opened.nkscan_ice.is_none());
        assert!(opened.planes.histogram.is_some());
        let (master, info) = hdri::read_with_capture_info(File::open(&source).unwrap()).unwrap();
        assert!(master.ir.is_empty());
        assert_eq!(info.readout.unwrap().exposure[3], 0);
        let summary = handle(
            &mut None,
            Command::ExportBatchIce {
                sources: vec![source],
                folder: folder.path().to_owned(),
                mode: Mode::Normal,
            },
            &report,
        )
        .await
        .unwrap();
        assert!(summary.contains("1 skipped") && summary.contains("no infrared"));
        assert!(!folder.path().join("RGB_1-ice-normal.tiff").exists());

        let mut measured = BoundaryType2::from_bytes(include_bytes!(
            "../../../nkscan/tests/fixtures/framing/coolscan_v_thumbnail_preview_scan/boundary2.bin"
        ))
        .unwrap();
        measured.frames.truncate(2);
        let perforations = PerfInformation::from_bytes(include_bytes!(
            "../../../nkscan/tests/fixtures/framing/coolscan_v_thumbnail_preview_scan/perforation.bin"
        ))
        .unwrap();
        let columns = perforations.perfs.len();
        let mut layout = Layout::single_line(1, columns as u32, vec![1, 2, 3]);
        layout.line_pitch = 41;
        let old = connection.strip.as_ref().unwrap();
        let saved_exposure = old.scan_exposures[0].clone().unwrap();
        let generation = old.generation;
        let new_frames = old
            .frames
            .iter()
            .zip(&measured.frames)
            .map(|(frame, record)| Rect {
                top: record.top,
                bottom: record.top + 168,
                ..*frame
            })
            .collect();
        connection.roll_exposure = Some((Film::Negative, saved_exposure.clone()));
        let third = tiffs.join("roll_3.tiff");
        let third_bytes = fs::read(&third).unwrap();
        let pending = folder.path().join("roll_4.dng");
        write_test_master(&pending);
        let pending_bytes = fs::read(&pending).unwrap();
        connection.strip.as_mut().unwrap().pending_masters[0] = Some(pending.clone());
        let roll = folder.path().join("roll");
        let scan_count = passes.lock().unwrap().len();
        changed.store(true, Ordering::Relaxed);
        sample.store(0xb0, Ordering::Relaxed);
        let error = connection
            .scan(
                vec![job(0)],
                automatic_names(roll.clone()),
                true,
                Output::TiffOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("film strip changed"));
        assert_eq!(connection.session.medium_changes(), generation + 1);
        assert!(connection.session.frames_type2().is_none());
        assert!(connection.strip.is_none());
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::StripCleared))
        );
        assert_eq!(passes.lock().unwrap().len(), scan_count);

        // Use measured positions from the next strip's thumbnail fixture.
        let discovery = Discovery {
            table: FrameTable::BoundaryType2(measured.clone()),
            frames: new_frames,
            thumbnail: Some(Pass {
                layout,
                cols: columns,
                rows: 1,
                complete: true,
                blocks: columns,
                cooperation: Vec::new(),
            }),
            line_pitch: None,
            column_addresses: None,
            row_addresses: None,
            perforations: Some(perforations),
            isolated_frame: None,
            contrast: None,
            base_density: None,
        };
        discovery.install(&mut connection.session).await.unwrap();
        connection.strip = Some(Strip::new(
            Film::Negative,
            discovery,
            Samples {
                colors: vec![vec![128; columns]; 3],
                ir: None,
            },
            connection.session.medium_changes(),
        ));
        connection
            .scan(
                vec![job(0)],
                automatic_names(roll),
                true,
                Output::TiffOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        assert_eq!(
            connection.roll_exposure,
            Some((Film::Negative, saved_exposure))
        );
        assert_eq!(
            passes.lock().unwrap()[scan_count..],
            [(4000, ColorInterleaving::LINE_WITHOUT_DISTANCE)]
        );
        assert_eq!(
            origins.lock().unwrap()[scan_count..],
            [measured.frames[0].top]
        );
        assert_eq!(fs::read(&second).unwrap(), second_bytes);
        assert_eq!(fs::read(&third).unwrap(), third_bytes);
        assert_eq!(fs::read(&pending).unwrap(), pending_bytes);
        assert!(!pending.with_extension("tiff").exists());
        check_tiff(&tiffs.join("roll_5.tiff"), 4000, 168);

        // Start a different roll of the same film with the lock option still enabled.
        let strip = connection.strip.as_mut().unwrap();
        strip.preview_exposures[0] = strip.scan_exposures[0].clone();
        strip.pending_masters[1] = Some(pending.clone());
        let before = passes.lock().unwrap().len();
        let mut connected = Some(connection);
        handle(&mut connected, Command::StartNewRoll, &report)
            .await
            .unwrap();
        let connection = connected.unwrap();
        assert!(connection.roll_exposure.is_none());
        let strip = connection.strip.as_ref().unwrap();
        assert_eq!(strip.frames[0].top, measured.frames[0].top);
        assert_eq!(strip.pending_masters[1].as_ref(), Some(&pending));
        assert!(strip.preview_exposures.iter().all(Option::is_none));
        assert!(strip.scan_exposures.iter().all(Option::is_none));
        assert_eq!(passes.lock().unwrap().len(), before);
        let new_folder = folder.path().join("Next roll");
        fs::create_dir(&new_folder).unwrap();
        let scan = |folder| Command::Scan {
            layout: roll::Layout::Split,
            jobs: vec![job(0)],
            folder,
            prefix: "new".into(),
            number_from: NonZeroUsize::new(17),
            lock_exposure: true,
            output: Output::TiffOnly,
            gamma: hdri::TiffGamma::Linear,
        };
        let mut connected = Some(connection);
        let path_is_a_file = folder.path().join("Not a directory");
        fs::write(&path_is_a_file, []).unwrap();
        let err = handle(&mut connected, scan(path_is_a_file), &report)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Cannot write to output folder"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let original = fs::metadata(&new_folder).unwrap().permissions();
            fs::set_permissions(&new_folder, fs::Permissions::from_mode(0o500)).unwrap();
            // Some test runners have permission to write regardless of mode bits.
            if tempfile::NamedTempFile::new_in(&new_folder).is_err() {
                let err = handle(&mut connected, scan(new_folder.clone()), &report)
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("Cannot write to output folder"));
            }
            fs::set_permissions(&new_folder, original).unwrap();
        }
        assert_eq!(passes.lock().unwrap().len(), before);
        handle(&mut connected, scan(new_folder.clone()), &report)
            .await
            .unwrap();
        let mut connection = connected.unwrap();
        assert!(
            passes.lock().unwrap().len() >= before + 2,
            "the first capture must meter again"
        );
        assert!(connection.roll_exposure.is_some());
        assert_eq!(
            connection.strip.as_ref().unwrap().pending_masters[1].as_ref(),
            Some(&pending)
        );
        check_tiff(&new_folder.join("TIFF/new_17.tiff"), 4000, 168);
        assert_eq!(fs::read_dir(&new_folder).unwrap().count(), 1);

        // Switch layout without restarting the strip. The same TIFF-only
        // queue must skip the number used in TIFF/ and write no DNG.
        let flat = ScanNaming {
            layout: roll::Layout::Flat,
            basename: new_folder.join("new"),
            number_from: NonZeroUsize::new(17),
        };
        connection
            .scan(
                vec![job(0)],
                flat,
                true,
                Output::TiffOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        check_tiff(&new_folder.join("new_18.tiff"), 4000, 168);
        assert_eq!(fs::read_dir(&new_folder).unwrap().count(), 2);
        assert!(!new_folder.join("DNG").exists());

        let anchor = measured.frames[0].top;
        for (sequence, step) in [0, 1, 0].into_iter().enumerate() {
            connection.set_strip_offset(0, step, &report).await.unwrap();
            let start = passes.lock().unwrap().len();
            connection
                .preview(&job(0), Output::TiffOnly, false, &report)
                .await
                .unwrap();
            connection.check_focus(&job(0), &report).await.unwrap();
            let prefix = folder.path().join(format!("fine_{sequence}"));
            connection
                .scan(
                    vec![job(0)],
                    automatic_names(prefix),
                    false,
                    Output::TiffOnly,
                    hdri::TiffGamma::Linear,
                    &report,
                )
                .await
                .unwrap();
            assert_eq!(connection.session.frames_type2(), Some(&measured));
            let passes = passes.lock().unwrap();
            assert!(
                passes[start..]
                    .iter()
                    .all(|&(_, mode)| mode == ColorInterleaving::LINE_WITHOUT_DISTANCE)
            );
            assert_eq!(passes.last().unwrap().0, 4000);
            assert!(
                origins.lock().unwrap()[start..]
                    .iter()
                    .all(|&y| y == anchor + step as u32)
            );
            check_tiff(&tiffs.join(format!("fine_{sequence}_1.tiff")), 4000, 168);
        }

        // Start with a cached ordinary preview. Independent RGB must meter
        // again, send those times to the three windows and save their values.
        let mut slide = job(0);
        slide.settings.rgb_only = true;
        slide.settings.independent_rgb = true;
        assert!(connection.plan_capture(&slide, Output::MasterOnly).is_err());
        connection.strip.as_mut().unwrap().film = Film::Positive;
        connection.roll_exposure = None;
        let start = passes.lock().unwrap().len();
        connection
            .scan(
                vec![slide],
                automatic_names(folder.path().join("Slide")),
                false,
                Output::MasterOnly,
                hdri::TiffGamma::Linear,
                &report,
            )
            .await
            .unwrap();
        assert!(passes.lock().unwrap().len() >= start + 2);
        let (_, info) = hdri::read_with_capture_info(
            File::open(folder.path().join("DNG/Slide_1.dng")).unwrap(),
        )
        .unwrap();
        let exposure = info.readout.unwrap().exposure;
        assert_eq!(exposure[3], 0);
        let windows = connection.session.windows().await.unwrap();
        let actual = Exposures::read(&windows);
        for (c, value) in [Channel::Red, Channel::Green, Channel::Blue]
            .into_iter()
            .zip(exposure)
        {
            assert!(value > 0);
            assert_eq!(actual.get(c), Some(value));
        }
        connection.session.close().await.unwrap();
    });
}

#[test]
fn find_frames_measures_the_replacement_strips_own_preview() {
    use nkscan::protocol::{caps::set_window::ScanKind, data::BoundaryType2};
    use tiff::decoder::{Decoder, DecodingResult};

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nkscan/tests/fixtures/framing");
    let recordings = ["coolscan_v_thumbnail_preview_scan", "coolscan_v_frame_test"].map(|name| {
        let folder = fixtures.join(name);
        let mut preview = Decoder::new(File::open(folder.join("thumbnail.tiff")).unwrap()).unwrap();
        let (width, height) = preview.dimensions().unwrap();
        let DecodingResult::U16(rgb) = preview.read_image().unwrap() else {
            panic!("thumbnail fixture must be 16-bit RGB");
        };
        let (width, height) = (width as usize, height as usize);
        let mut wire = Vec::with_capacity(rgb.len() * 2);
        // A single-line pass sends all of one colour's row before the next.
        for x in 0..width {
            for colour in 0..3 {
                for y in (0..height).rev() {
                    wire.extend_from_slice(&rgb[3 * (y * width + x) + colour].to_be_bytes());
                }
            }
        }
        (
            wire,
            fs::read(folder.join("perforation.bin")).unwrap(),
            fs::read(folder.join("boundary2.bin")).unwrap(),
        )
    });
    let expected = recordings
        .each_ref()
        .map(|(_, _, table)| BoundaryType2::from_bytes(table).unwrap());
    assert_ne!(expected[0], expected[1]);
    let change = Arc::new(AtomicBool::new(false));
    let attention = Arc::clone(&change);
    let strip_measured = Arc::new(AtomicBool::new(false));
    let measured = Arc::clone(&strip_measured);
    let mut pages = coolscan_v_pages();
    let address_page = pages.remove("c1").unwrap();
    let mut current = 0;
    let mut image_offset = 0;
    let reply = |data: &[u8], code, bits, buf: &mut [u8]| {
        let count = (data.len() as u32).to_be_bytes();
        let length = buf.len().min(data.len() + 6);
        for (out, byte) in buf[..length].iter_mut().zip(
            [code, bits]
                .into_iter()
                .chain(count)
                .chain(data.iter().copied()),
        ) {
            *out = byte;
        }
        good(length)
    };
    let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
        (0x12, Data::In(buf)) if cdb[2] == 0xc1 => {
            let len = buf.len().min(address_page.len());
            buf[..len].copy_from_slice(&address_page[..len]);
            if !measured.load(Ordering::Relaxed) {
                buf[46..50].fill(0);
                buf[75] = 0;
            }
            good(len)
        }
        (0x00, Data::None) if attention.swap(false, Ordering::Relaxed) => {
            current = 1;
            scanner_sense(6, 0x28)
        }
        (0x00, Data::None) => good(0),
        (0x24, Data::Out(payload)) => {
            assert!(measured.load(Ordering::Relaxed));
            let descriptor = Window::try_from(&payload[window::HEADER..]).unwrap();
            assert_eq!(descriptor.scanning_kind, ScanKind::THUMBNAIL);
            good(payload.len())
        }
        (0x1b, Data::Out(ids)) => {
            assert_eq!(ids, [1, 2, 3]);
            image_offset = 0;
            good(ids.len())
        }
        (0x28, Data::In(buf)) if cdb[2] == 0 => {
            let wire = &recordings[current].0;
            let end = image_offset + buf.len();
            buf.copy_from_slice(&wire[image_offset..end]);
            image_offset = end;
            good(buf.len())
        }
        (0x28, Data::In(buf)) if cdb[2] == 0x8c => reply(&10000_u32.to_be_bytes(), 0x8c, 0, buf),
        (0x28, Data::In(buf)) if cdb[2] == 0x8e => reply(&recordings[current].1, 0x8e, 0, buf),
        (0x28, Data::In(buf)) if cdb[2] == 0x8f => reply(&recordings[current].2, 0x8f, 0, buf),
        (0x2a, Data::Out(bytes)) if cdb[2] == 0x8f => {
            assert_eq!(bytes, recordings[current].2);
            good(bytes.len())
        }
        (0x28 | 0xe1, _) => scanner_sense(5, 0x24),
        _ => panic!("unexpected scanner command {cdb:02x?}"),
    };
    let replay = CoolscanReplay::new(pages, command);
    let session = pollster::block_on(Session::open_unstaged(Box::new(replay))).unwrap();
    let mut connection = Connection {
        usb: None,
        session,
        strip: None,
        staged: None,
        roll_exposure: None,
    };
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let error =
        pollster::block_on(connection.discover(Film::Negative, None, false, &report)).unwrap_err();
    assert!(
        error.to_string().contains("no usable strip length"),
        "{error:#}"
    );
    assert!(connection.staged.is_none());
    // The scanner now reports a length, even though readiness never sent a
    // medium-change notice. Find frames must read the updated address page.
    strip_measured.store(true, Ordering::Relaxed);
    let mut previous_strip = None;
    for (strip, table) in expected.iter().enumerate() {
        if strip > 0 {
            change.store(true, Ordering::Relaxed);
        }
        let result =
            pollster::block_on(connection.discover(Film::Negative, None, false, &report)).unwrap();
        assert!(result.starts_with("6 frames found"));
        assert_eq!(connection.session.frames_type2(), Some(table));
        let detected: Vec<_> = events.try_iter().collect();
        assert_eq!(
            detected
                .iter()
                .any(|event| matches!(event, Event::StripCleared)),
            strip > 0
        );
        assert!(
            detected
                .iter()
                .take_while(|e| !matches!(e, Event::Filmstrip { .. }))
                .any(|e| matches!(
                    e, Event::Capturing {source: LiveSource::Strip, patch, ..}
                    if patch.decoded > 0 && patch.planes.positive.is_none()
                ))
        );
        let (image, frames) = detected
            .into_iter()
            .find_map(|event| match event {
                Event::Filmstrip {
                    image: Some(image),
                    frames,
                } => Some((image, frames)),
                _ => None,
            })
            .expect("the app receives the new strip image");
        assert_eq!(frames.len(), 6);
        assert!(frames.iter().all(|frame| frame.thumbnail.is_some()));
        let bounds: Vec<_> = frames
            .iter()
            .map(|frame| frame.bounds.expect("the app receives each frame boundary"))
            .collect();
        if let Some((previous_pixels, previous_bounds)) = previous_strip.take() {
            assert!(image.pixels() != previous_pixels);
            assert_ne!(bounds, previous_bounds);
        }
        previous_strip = Some((image.pixels().to_vec(), bounds));
    }
    pollster::block_on(connection.session.close()).unwrap();
}

#[test]
fn failed_rediscovery_preserves_the_queue_until_the_strip_changes() {
    use nkscan::protocol::data::{BoundaryType2, FrameTable};

    let removed_during_find = Arc::new(AtomicBool::new(false));
    let removed = Arc::clone(&removed_during_find);
    let command = move |cdb: &[u8], data: Data<'_>| match (cdb[0], data) {
        (0x00, Data::None) => good(0),
        (0x28, _) if cdb[2] == 0x8e && removed.load(Ordering::Relaxed) => scanner_sense(2, 0x3a),
        (0x28, _) | (0xe1, _) if cdb[0] == 0x28 || cdb[2] == 0xb4 => scanner_sense(5, 0x24),
        _ => panic!("unexpected scanner command {cdb:02x?}"),
    };
    let session = pollster::block_on(Session::open_unstaged(Box::new(CoolscanReplay::new(
        coolscan_v_pages(),
        command,
    ))))
    .unwrap();
    assert_eq!(
        framing::Framing::choose(session.capabilities()),
        framing::Framing::Perforation
    );
    let mut connection = Some(Connection {
        usb: None,
        staged: Some(session.medium_changes()),
        strip: Some(Strip {
            film: Film::Negative,
            generation: session.medium_changes(),
            frames: vec![Rect {
                top: 30,
                bottom: 150,
                left: 0,
                right: 80,
            }],
            discovery: Discovery {
                table: FrameTable::BoundaryType2(BoundaryType2::default()),
                frames: Vec::new(),
                thumbnail: None,
                line_pitch: None,
                column_addresses: None,
                row_addresses: None,
                perforations: None,
                isolated_frame: None,
                contrast: None,
                base_density: None,
            },
            thumbnail_samples: Samples::default(),
            previews: vec![None],
            preview_exposures: vec![None],
            scan_exposures: vec![None],
            pending_masters: vec![Some("Frame 1.dng".into())],
        }),
        roll_exposure: None,
        session,
    });
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let discover = |connection: &mut Option<Connection>| {
        pollster::block_on(handle(
            connection,
            Command::Discover {
                film: Film::Negative,
                format: None,
                on_insert: false,
            },
            &report,
        ))
    };
    assert!(discover(&mut connection).is_err());
    assert!(events.try_recv().is_err());
    let old = connection.as_ref().unwrap().strip.as_ref().unwrap();
    assert_eq!(old.frames[0].top, 30);
    assert_eq!(
        old.pending_masters[0].as_deref(),
        Some(Path::new("Frame 1.dng"))
    );

    report.cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        discover(&mut connection).unwrap_err().downcast_ref(),
        Some(Error::Cancelled)
    ));
    assert!(connection.as_ref().unwrap().strip.is_some());
    assert!(events.try_recv().is_err());

    report.cancel.store(false, Ordering::Relaxed);
    removed_during_find.store(true, Ordering::Relaxed);
    assert!(
        discover(&mut connection)
            .unwrap_err()
            .to_string()
            .contains("film changed")
    );
    assert!(connection.as_ref().unwrap().strip.is_none());
    assert!(matches!(events.try_recv(), Ok(Event::StripCleared)));
}

#[test]
fn hdri_roll_folders_keep_duplicate_frame_names_with_their_roll() {
    let output = Path::new("/exports");
    let negative = Path::new("/2024/Roll/Frame 1.dng");
    let slide = Path::new("/2025/Roll/frame 1.DNG");
    let other = Path::new("/2025/More slides/Frame 2.dng");
    let folders = hdri_roll_folders(output, [slide, negative, other].into_iter());
    assert_eq!(folders[negative.parent().unwrap()], output.join("Roll"));
    assert_eq!(folders[slide.parent().unwrap()], output.join("Roll (2)"));
    assert_eq!(folders[other.parent().unwrap()], output.join("More slides"));
    assert_eq!(
        folders,
        hdri_roll_folders(output, [negative, slide, other].into_iter())
    );
    assert!(hdri_roll_folders(output, [negative, other].into_iter()).is_empty());
}

#[test]
fn silverfast_batch_keeps_existing_tiffs_and_reports_a_bad_master() {
    use tiff::{
        decoder::{Decoder, DecodingResult, ifd::Value},
        encoder::{TiffEncoder, colortype},
        tags::Tag,
    };

    let folder = tempfile::tempdir().unwrap();
    let [bad, existing, missing, archived, camera] =
        ["bad", "existing", "missing", "archived", "camera"]
            .map(|name| folder.path().join(format!("{name}.dng")));
    write_test_master(&archived);
    let samples = [512u16, 128, 7];
    let low = folder.path().join("low.dng");
    let high = folder.path().join("high.dng");
    for path in [&bad, &existing, &missing, &camera, &low, &high] {
        let mut encoder = TiffEncoder::new(File::create(path).unwrap()).unwrap();
        let mut rgb = encoder.extra_directory().unwrap();
        let pixels = rgb.write_data(&samples[..]).unwrap() as u32;
        rgb.write_tag(Tag::ImageWidth, 1u32).unwrap();
        rgb.write_tag(Tag::ImageLength, 1u32).unwrap();
        rgb.write_tag(Tag::PhotometricInterpretation, 34892u16)
            .unwrap();
        rgb.write_tag(Tag::SamplesPerPixel, 3u16).unwrap();
        rgb.write_tag(Tag::BitsPerSample, &[16u16; 3][..]).unwrap();
        rgb.write_tag(Tag::StripOffsets, pixels).unwrap();
        rgb.write_tag(Tag::StripByteCounts, 6u32).unwrap();
        let child = rgb.finish_with_offsets().unwrap();
        let mut preview = encoder.new_image::<colortype::RGB16>(1, 1).unwrap();
        preview
            .encoder()
            .write_tag(Tag::SubIfd, child.offset)
            .unwrap();
        if path != &camera {
            let dpi = if path == &low { 2000 } else { 4000 };
            let xmp = format!("<scan Silverfast:ScanRes='{dpi}'/>");
            preview
                .encoder()
                .write_tag(Tag::Unknown(700), xmp.as_bytes())
                .unwrap();
        }
        preview.write_data(&[10; 3]).unwrap();
        if path != &bad {
            let mut ir = encoder.new_image::<colortype::Gray16>(1, 1).unwrap();
            ir.encoder().write_tag(Tag::NewSubfileType, 4u32).unwrap();
            ir.write_data(&[15000]).unwrap();
        }
    }

    let output = folder.path().join("tiffs");
    fs::create_dir(&output).unwrap();
    let occupied = output.join("existing.tiff");
    fs::write(&occupied, b"finished scan").unwrap();
    let unrelated = output.join("camera.tiff");
    fs::write(&unrelated, b"unrelated scan").unwrap();
    let original = fs::read(&missing).unwrap();
    let sources = vec![
        bad.clone(),
        existing,
        archived.clone(),
        camera,
        missing.clone(),
    ];
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let open = pollster::block_on(handle(
        &mut None,
        Command::OpenScan {
            path: bad,
            selection: sources.clone(),
        },
        &report,
    ));
    let message = format!("{:#}", open.unwrap_err());
    let (summary, details) = message.split_once('\n').unwrap();
    assert_eq!(summary, "Couldn’t open this scan.");
    assert!(!details.is_empty());
    assert!(matches!(events.try_recv(), Ok(Event::ArchiveSelection(paths)) if paths == [archived]));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::HdriSelection(paths, inputs)) if paths.len() == 3 && inputs.is_empty()
    ));

    let export = || {
        pollster::block_on(handle(
            &mut None,
            Command::ExportHdri {
                tiff_inputs: HashMap::new(),
                sources: sources
                    .iter()
                    .cloned()
                    .map(|path| {
                        let film = if path == missing {
                            Film::Positive
                        } else {
                            Film::Negative
                        };
                        (path, HdriSettings { film, ice: None })
                    })
                    .collect(),
                selection: vec![sources[0].clone(), sources[1].clone(), missing.clone()],
                folder: output.clone(),
                gamma: hdri::TiffGamma::Linear,
            },
            &report,
        ))
        .unwrap_err()
        .to_string()
    };
    let failure = export();
    assert!(failure.contains("1 TIFF saved · 1 existing kept · 2 failed"));
    assert!(failure.contains("bad.dng"));
    assert!(failure.contains("missing infrared image"));
    assert!(failure.contains("camera.dng · Missing capture DPI in HDRi metadata"));
    let progress: Vec<_> = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Progress(message, _) => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(
        progress,
        ["Reading 1 of 3 · bad.dng", "Reading 3 of 3 · missing.dng"]
    );
    assert_eq!(fs::read_dir(&output).unwrap().count(), 3);
    assert_eq!(fs::read(&occupied).unwrap(), b"finished scan");
    assert_eq!(fs::read(unrelated).unwrap(), b"unrelated scan");
    let tiff = output.join("missing.tiff");
    let saved = fs::read(&tiff).unwrap();
    let mut decoder = Decoder::new(File::open(&tiff).unwrap()).unwrap();
    assert_eq!(
        decoder.get_tag(Tag::XResolution).unwrap(),
        Value::Rational(4000, 1)
    );
    assert!(matches!(decoder.read_image().unwrap(), DecodingResult::U16(rgb) if rgb == samples));
    assert!(export().contains("0 TIFFs saved · 2 existing kept · 2 failed"));
    assert_eq!(fs::read(tiff).unwrap(), saved);
    assert_eq!(fs::read(&missing).unwrap(), original);

    let duplicate_roll = folder.path().join("Other roll");
    let duplicate = duplicate_roll.join(missing.file_name().unwrap());
    fs::create_dir(&duplicate_roll).unwrap();
    fs::copy(&missing, &duplicate).unwrap();
    let output = folder.path().join("Mixed exports");
    fs::create_dir(&output).unwrap();
    let settings = HdriSettings {
        film: Film::Negative,
        ice: None,
    };
    let export = |selection, sources| {
        pollster::block_on(handle(
            &mut None,
            Command::ExportHdri {
                tiff_inputs: HashMap::new(),
                sources,
                selection,
                folder: output.clone(),
                gamma: hdri::TiffGamma::Gamma22,
            },
            &report,
        ))
        .unwrap()
    };
    let pair = vec![missing.clone(), duplicate.clone()];
    let second_tiff = output.join("Other roll").join("missing.tiff");
    assert_eq!(
        export(pair.clone(), vec![(duplicate.clone(), settings)]),
        format!("Saved {}", second_tiff.display())
    );
    let second_bytes = fs::read(&second_tiff).unwrap();
    assert_eq!(
        export(
            pair.clone(),
            vec![(missing.clone(), settings), (duplicate.clone(), settings)]
        ),
        "1 TIFF saved · 1 existing kept"
    );
    assert!(!output.join("missing.tiff").exists());
    assert_eq!(fs::read(&second_tiff).unwrap(), second_bytes);
    assert_eq!(
        export(pair, vec![(duplicate, settings)]),
        format!("Kept existing {}", second_tiff.display())
    );

    let hybrid = HdriSettings {
        ice: Some(Mode::Hybrid),
        ..settings
    };
    assert_eq!(
        export(
            vec![low.clone(), high.clone()],
            vec![(low, hybrid), (high, hybrid)]
        ),
        "1 TIFF saved · 1 skipped (Hybrid needs 4000 dpi)"
    );
    assert!(!output.join("low.tiff").exists());
    assert!(output.join("high.tiff").is_file());
}

#[test]
fn roll_review_and_recovery_keep_existing_pairs_and_share_the_counter() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let names = automatic_names(root.join("Frame"));
    assert_eq!(next_master(&names).unwrap(), root.join("DNG/Frame_1.dng"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    roll::prepare(root, Output::MasterOnly, roll::Layout::Split).unwrap();
    let first = root.join("DNG/Frame_1.dng");
    let second = root.join("DNG/Frame_2.dng");
    write_test_master(&first);
    write_test_master(&second);
    let original = fs::read(&first).unwrap();
    assert!(preview::open_scan(&first).unwrap().can_export_tiff);
    assert!(!root.join("TIFF").exists());
    let (send, _events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let recover = |files| {
        pollster::block_on(handle(
            &mut None,
            Command::ExportMissingTiffs(files),
            &report,
        ))
        .unwrap()
    };
    assert_eq!(recover(vec![first.clone()]), "1 TIFF saved");
    let saved = root.join("TIFF/Frame_1.tiff");
    assert!(saved.is_file());
    let bytes = fs::read(&saved).unwrap();
    assert!(!first.with_extension("tiff").exists());
    assert!(!preview::open_scan(&first).unwrap().can_export_tiff);
    assert_eq!(
        recover(vec![first.clone(), second.clone()]),
        "1 TIFF saved · 1 existing kept"
    );
    assert_eq!(fs::read(&saved).unwrap(), bytes);
    assert_eq!(fs::read(&first).unwrap(), original);

    let flat = root.join("Frame_4.dng");
    write_test_master(&flat);
    fs::write(root.join("Frame_4.TIF"), b"keep").unwrap();
    let lone = root.join("TIFF/Frame_10.tiff");
    fs::write(&lone, b"standalone").unwrap();
    fs::write(root.join("TIFF/Frame_10_IR.tiff"), []).unwrap();
    fs::write(root.join("DNG/._Frame_1.dng"), []).unwrap();
    assert_eq!(
        roll::frames(root).unwrap(),
        [first, second, flat.clone(), lone]
    );
    assert!(matches!(archive_tiff(&flat), Ok(ArchiveTiff::Exists)));
    assert_eq!(roll::frames(&root.join("TIFF")).unwrap().len(), 3);
    assert_eq!(next_master(&names).unwrap(), root.join("DNG/Frame_11.dng"));
    let manual = ScanNaming {
        number_from: NonZeroUsize::new(1),
        ..names
    };
    assert_eq!(next_master(&manual).unwrap(), root.join("DNG/Frame_3.dng"));
    assert_eq!(roll::root(&root.join("DNG")), root);
    assert_eq!(roll::root(&root.join("TIFF")), root);
}

#[test]
fn mixed_roll_recovers_tiffs_in_the_original_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut naming = automatic_names(root.join("Frame"));
    naming.layout = roll::Layout::Flat;
    roll::prepare(root, Output::MasterOnly, naming.layout).unwrap();
    let flat = next_master(&naming).unwrap();
    assert_eq!(flat, root.join("Frame_1.dng"));
    write_test_master(&flat);
    let original = fs::read(&flat).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    naming.layout = roll::Layout::Split;
    roll::prepare(root, Output::MasterOnly, naming.layout).unwrap();
    let split = next_master(&naming).unwrap();
    assert_eq!(split, root.join("DNG/Frame_2.dng"));
    write_test_master(&split);
    let (send, _rx) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let files = roll::frames(root).unwrap();
    let status = pollster::block_on(handle(
        &mut None,
        Command::ExportMissingTiffs(files),
        &report,
    ))
    .unwrap();
    assert_eq!(status, "2 TIFFs saved");
    assert!(root.join("Frame_1.tiff").is_file());
    assert!(root.join("TIFF/Frame_2.tiff").is_file());
    assert!(!root.join("TIFF/Frame_1.tiff").exists());
    assert_eq!(fs::read(&flat).unwrap(), original);
    assert_eq!(roll::frames(root).unwrap(), [flat, split]);
    naming.layout = roll::Layout::Flat;
    assert_eq!(next_master(&naming).unwrap(), root.join("Frame_3.dng"));
}

#[test]
fn continues_numbering_after_the_last_master_or_tiff_for_this_prefix() {
    let folder = tempfile::tempdir().unwrap();
    let naming = automatic_names(folder.path().join("Roll 2"));
    for (name, expected_next) in [
        ("Roll 2_1.dng", 2),
        ("Roll 2_3.tiff", 4),
        ("roll 2_0006.TIF", 7),
        ("Roll 2_8_IR.tiff", 9),
        ("Roll 2_10_thumbnail.tiff", 11),
        ("Roll 2_90_copy.tiff", 11),
        ("Roll 2_90_IR.dng", 11),
        ("Roll 2_90.dng.tmp", 11),
        ("Roll 20_90.dng", 11),
    ] {
        fs::write(folder.path().join(name), []).unwrap();
        assert_eq!(
            next_master(&naming).unwrap(),
            folder
                .path()
                .join(format!("DNG/Roll 2_{expected_next}.dng"))
        );
    }
    assert_eq!(
        next_master(&automatic_names(folder.path().join("New roll"))).unwrap(),
        folder.path().join("DNG/New roll_1.dng")
    );
}

#[test]
fn manual_numbering_can_fill_gaps_without_reusing_a_scan_number() {
    let folder = tempfile::tempdir().unwrap();
    let naming = ScanNaming {
        layout: roll::Layout::Split,
        basename: folder.path().join("Roll"),
        number_from: NonZeroUsize::new(20),
    };
    for name in [
        "Roll_20.dng",
        "Roll_21.tiff",
        "roll_0022.TIF",
        "Roll_23_IR.tiff",
        "Roll_24_thumbnail.tiff",
        "Roll_30.dng",
    ] {
        fs::write(folder.path().join(name), b"original").unwrap();
    }
    roll::prepare(folder.path(), Output::MasterOnly, roll::Layout::Split).unwrap();
    assert!(!folder.path().join("TIFF").exists());
    let first = next_master(&naming).unwrap();
    assert_eq!(first, folder.path().join("DNG/Roll_25.dng"));
    fs::write(first, b"new master").unwrap();
    assert_eq!(
        next_master(&naming).unwrap(),
        folder.path().join("DNG/Roll_26.dng")
    );
    assert_eq!(
        next_master(&automatic_names(naming.basename)).unwrap(),
        folder.path().join("DNG/Roll_31.dng")
    );
    assert_eq!(
        fs::read(folder.path().join("Roll_20.dng")).unwrap(),
        b"original"
    );
}

#[test]
fn a_blocked_tiff_retry_does_not_stop_later_frames_in_the_scan_queue() {
    let folder = tempfile::tempdir().unwrap();
    roll::prepare(folder.path(), Output::MasterAndTiff, roll::Layout::Split).unwrap();
    let naming = automatic_names(folder.path().join("Roll"));
    let first_master = next_master(&naming).unwrap();
    write_test_master(&first_master);
    let original = fs::read(&first_master).unwrap();
    let blocked_tiff = roll::tiff_path(&first_master);
    fs::write(&blocked_tiff, b"already here").unwrap();
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let job = |index| Job {
        index,
        settings: Settings::default(),
        crop: preview::FULL,
        focus: None,
    };
    let jobs = (0..6).map(job).collect();
    let mut pending = vec![None; 6];
    pending[0] = Some(first_master.clone());
    let mut captures = Vec::new();
    let result = pollster::block_on(scan_jobs(jobs, &report, async |job| {
        let slot = &mut pending[job.index];
        if slot.is_none() {
            let path = next_master(&naming)?;
            write_test_master(&path);
            captures.push(job.index);
            *slot = Some(path);
        }
        finish_frame_tiff(job.index, slot, None, &report)
    }));
    let status = result.unwrap_err().to_string();
    assert!(status.contains("5 frames saved · 1 TIFF pending"));
    assert!(status.contains("Frame 1 · Roll_1.tiff already exists"));
    assert_eq!(captures, [1, 2, 3, 4, 5]);
    assert_eq!(pending[0].as_ref(), Some(&first_master));
    assert!(pending[1..].iter().all(Option::is_none));
    assert_eq!(fs::read(&blocked_tiff).unwrap(), b"already here");
    assert_eq!(fs::read(&first_master).unwrap(), original);

    let later_failure = pollster::block_on(scan_jobs(
        vec![job(0), job(1), job(2)],
        &report,
        async |job| match job.index {
            0 => finish_frame_tiff(0, &mut pending[0], None, &report),
            1 => Ok(FrameResult::Saved),
            _ => bail!("The scanner lost contact with the film."),
        },
    ))
    .unwrap_err();
    let status = format!("{later_failure:#}");
    assert!(status.contains("1 frame saved · 1 TIFF pending · stopped at frame 3"));
    assert!(status.contains("Frame 1 · Roll_1.tiff already exists"));
    assert!(status.contains("Frame 3: The scanner lost contact with the film."));

    let stopped = pollster::block_on(scan_jobs(vec![job(0), job(1)], &report, async |job| {
        assert_eq!(job.index, 0, "a stop must leave the next frame alone");
        let first = finish_frame_tiff(0, &mut pending[0], None, &report);
        report.cancel.store(true, Ordering::Relaxed);
        first
    }))
    .unwrap_err();
    assert!(matches!(
        stopped.downcast_ref::<Error>(),
        Some(Error::Cancelled)
    ));
    assert_eq!(pending[0].as_ref(), Some(&first_master));
    report.cancel.store(false, Ordering::Relaxed);

    let stopped_during_frame = pollster::block_on(scan_jobs(vec![job(3)], &report, async |_| {
        Err(Error::Cancelled.into())
    }));
    assert!(stopped_during_frame.is_err());

    fs::rename(&blocked_tiff, folder.path().join("other.tiff")).unwrap();
    let resumed = pollster::block_on(handle(
        &mut None,
        Command::ResumeTiffs(vec![(0, first_master.clone())]),
        &report,
    ));
    assert_eq!(resumed.unwrap(), "TIFF saved");
    assert_eq!(fs::read(first_master).unwrap(), original);
    assert_eq!(
        fs::read(&blocked_tiff).unwrap(),
        fs::read(folder.path().join("TIFF/Roll_2.tiff")).unwrap()
    );
    let events = events.try_iter().collect::<Vec<_>>();
    assert!(events.iter().any(|event| matches!(event,
        Event::FrameProblem(0, FrameProblem::Failed(message))
            if message.contains("Roll_1.tiff already exists")
    )));
    assert!(events.iter().any(|event| matches!(event,
        Event::FrameProblem(2, FrameProblem::Failed(message))
            if message.contains("The scanner lost contact with the film")
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::FrameProblem(3, FrameProblem::Stopped)))
    );
    assert_eq!(
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Saved(index, _) => Some(index),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 0]
    );
    assert_eq!(
        next_master(&naming).unwrap(),
        folder.path().join("DNG/Roll_7.dng")
    );
}

#[test]
fn saves_six_frames_through_stop_and_export_retry() {
    let folder = tempfile::tempdir().unwrap();
    roll::prepare(folder.path(), Output::MasterAndTiff, roll::Layout::Split).unwrap();
    let naming = automatic_names(folder.path().join("Roll"));
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let mut pass = Pass {
        layout: Layout::single_line(8, 8, vec![1, 2, 3]),
        rows: 8,
        cols: 8,
        complete: true,
        blocks: 8,
        cooperation: Vec::new(),
    };
    let metadata = hdri::Metadata {
        model: nkscan::protocol::model::Model::Ls5000,
        film: Film::Negative,
        ice: None,
        calibration: None,
        gamma: hdri::TiffGamma::default(),
        crop: [0, 0, 8, 8],
    };
    for index in 0..6 {
        let level = (index as u16 + 1) * 4096;
        let samples = Samples {
            colors: vec![
                vec![level; 64],
                vec![level + 4096; 64],
                vec![level + 8192; 64],
            ],
            ir: Some(vec![50000; 64]),
        };
        let path = next_master(&naming).unwrap();
        assert_eq!(
            path,
            folder.path().join(format!("DNG/Roll_{}.dng", index + 1))
        );
        if index == 1 {
            pass.complete = false;
            assert!(hdri::write_capture(&path, &pass, &samples, &metadata).is_err());
            assert_eq!(next_master(&naming).unwrap(), path);
            pass.complete = true;
        }
        let (metadata, measured_gain) = if index == 2 {
            (
                hdri::Metadata {
                    model: nkscan::protocol::model::Model::Ls5000,
                    film: Film::Positive,
                    gamma: hdri::TiffGamma::Linear,
                    ..metadata.clone()
                },
                None,
            )
        } else {
            (metadata.clone(), hdri::PreviewGain::new([0.8, 0.63, 0.49]))
        };
        let preview_gain = capture_preview_gain(metadata.gamma, measured_gain);
        let scan =
            hdri::write_capture_with_preview_gain(&path, &pass, &samples, &metadata, preview_gain)
                .unwrap();
        let original = fs::read(&path).unwrap();
        let tiff = roll::tiff_path(&path);
        let mut pending = Some(path.clone());
        let mut ready = Some(MasterScan {
            scan,
            info: hdri::CaptureInfo {
                preview_gain,
                ..Default::default()
            },
        });

        if index == 2 {
            report.cancel.store(true, Ordering::Relaxed);
            let stopped = export_pending(index, &mut pending, ready.take(), &report).unwrap_err();
            assert!(matches!(
                stopped.downcast_ref::<Error>(),
                Some(Error::Cancelled)
            ));
            assert!(!tiff.exists());
            assert_eq!(pending.as_ref(), Some(&path));
            report.cancel.store(false, Ordering::Relaxed);
        } else if index == 3 {
            fs::write(&tiff, b"existing TIFF").unwrap();
            assert!(export_pending(index, &mut pending, ready.take(), &report).is_err());
            assert_eq!(fs::read(&tiff).unwrap(), b"existing TIFF");
            assert_eq!(pending.as_ref(), Some(&path));
            fs::remove_file(&tiff).unwrap();
        }

        export_pending(index, &mut pending, ready, &report).unwrap();
        assert!(pending.is_none());
        assert!(tiff.exists());
        let reopened = preview::open_scan(&tiff).unwrap();
        assert_eq!(reopened.preview_gain, preview_gain);
        if index == 2 {
            assert_eq!(
                reopened.planes.rgb.pixels(),
                preview::open_scan(&path).unwrap().planes.rgb.pixels()
            );
        }
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    let saved: Vec<_> = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Saved(index, _) => Some(index),
            _ => None,
        })
        .collect();
    assert_eq!(saved, [0, 1, 2, 3, 4, 5]);
    for name in ["DNG", "TIFF"] {
        assert_eq!(fs::read_dir(folder.path().join(name)).unwrap().count(), 6);
    }
    assert_eq!(roll::frames(folder.path()).unwrap().len(), 6);
}

#[test]
fn offline_rgbi_batch_matches_the_preview_and_preserves_sources() -> Result<()> {
    use tiff::{
        decoder::{Decoder, DecodingResult, ifd::Value},
        encoder::{Rational, TiffEncoder, colortype},
        tags::{ResolutionUnit, Tag},
    };
    let temp = tempfile::tempdir()?;
    let path = |name: &str| temp.path().join(name);
    let original = [path("slide.TIF"), path("negative.tiff")];
    let (w, h) = (160, 128);
    let dust = w * h / 2 + w / 2;
    let mut pixels = vec![[41237u16, 39627, 35103, 51005]; w * h];
    for c in &mut pixels[dust] {
        *c /= 3;
    }
    for file in &original {
        let mut encoder = TiffEncoder::new(File::create(file)?)?;
        let mut image = encoder.new_image::<colortype::RGBA16>(w as u32, h as u32)?;
        image.encoder().write_tag(Tag::Software, "VueScan 9")?;
        image.resolution(ResolutionUnit::Inch, Rational { n: 4000, d: 1 });
        image.write_data(pixels.as_flattened())?;
    }
    let before = fs::read(&original[0])?;
    let plain = path("ordinary.tif");
    TiffEncoder::new(File::create(&plain)?)?.write_image::<colortype::RGBA16>(
        w as u32,
        h as u32,
        pixels.as_flattened(),
    )?;
    let (send, events) = mpsc::channel();
    let report = Reporter {
        send,
        context: UiContext::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let run = |cmd| pollster::block_on(handle(&mut None, cmd, &report));
    run(Command::OpenScan {
        path: original[0].clone(),
        selection: vec![plain, original[0].clone(), original[1].clone()],
    })?;
    let Ok(Event::HdriSelection(selection, inputs)) = events.try_recv() else {
        panic!("RGBI selection missing")
    };
    assert_eq!(selection, original);
    assert_eq!(inputs.len(), 2);
    let settings = [
        HdriSettings {
            film: Film::Positive,
            ice: Some(Mode::Normal),
        },
        HdriSettings {
            film: Film::Negative,
            ice: Some(Mode::Fine),
        },
    ];
    let export = || {
        run(Command::ExportHdri {
            tiff_inputs: inputs.clone(),
            sources: original.clone().into_iter().zip(settings).collect(),
            selection: selection.clone(),
            folder: temp.path().to_owned(),
            gamma: hdri::TiffGamma::Linear,
        })
    };
    assert_eq!(export()?, "2 TIFFs saved");
    for (i, name) in ["slide-ice-normal.tiff", "negative-ice-fine.tiff"]
        .iter()
        .enumerate()
    {
        let src = &original[i];
        assert_eq!(fs::read(src)?, before);
        let input = inputs[src];
        assert_eq!(input.dpi, Some(4000));
        let mode =
            preview::IceReview::Imported(settings[i].film, settings[i].ice().unwrap(), input.dpi);
        let corrected = preview::review_ice(src, mode, input.version)?;
        assert!(corrected.changes.as_ref().unwrap().count > 0);
        let saved = preview::open_scan(&path(name))?;
        assert!(saved.planes.ir.is_none());
        assert_eq!(saved.planes.rgb.pixels(), corrected.image.pixels());
        let mut decoder = Decoder::new(File::open(path(name))?)?;
        assert_eq!(decoder.get_tag(Tag::XResolution)?, Value::Rational(4000, 1));
        let DecodingResult::U16(rgb) = decoder.read_image()? else {
            bail!("Expected 16-bit RGB")
        };
        assert_eq!(rgb.len(), w * h * 3);
        assert!(rgb[dust * 3] > pixels[dust][0] * 2);
        assert!(rgb.iter().any(|value| value % 257 != 0));
    }
    assert_eq!(export()?, "0 TIFFs saved · 2 existing kept");
    Ok(())
}
