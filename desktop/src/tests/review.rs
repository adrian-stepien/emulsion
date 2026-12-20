use super::*;

#[test]
fn compare_exposures_offline_without_changing_ice_or_contacting_scanner() {
    for step in [
        nkscan::scan::hdri::ExposureStep::One,
        nkscan::scan::hdri::ExposureStep::Two,
    ] {
        check_comparison(step);
    }
}

fn check_comparison(step: nkscan::scan::hdri::ExposureStep) {
    use nkscan::scan::hdri::{ExposurePreview, ExposureViews};
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (events, commands) = replace_worker_channels(&mut desktop);
    let path = PathBuf::from("slide.dng");
    desktop.review_scans(vec![path.clone()]);
    assert!(matches!(commands.try_recv(), Ok(Command::OpenScan { .. })));
    let size = [1200, 800];
    let rgb = egui::ColorImage::filled(size, Color32::GRAY);
    let comparison = exposure_view::Prepared::new(
        ExposureViews {
            passes: ExposurePreview {
                pixels: vec![[5, 0, 0, 128, 180, 120, 80]; size[0] * size[1]],
                step,
            },
            merged: None,
        },
        &rgb,
        None,
    );
    events
        .send(scanner::Event::Opened(
            path,
            preview::OpenedScan {
                comparison: Some(Box::new(comparison)),
                planes: preview::Planes {
                    histogram: None,
                    rgb,
                    positive: None,
                    ir: Some(egui::ColorImage::filled(size, Color32::BLACK)),
                },
                preview_gain: None,
                can_export_tiff: false,
                format: ScanFormat::NkscanDng,
                bits: 16,
                dpi: Some(4000),
                tiff_crop: None,
                saved_tiff: None,
                nkscan_ice: Some(Mode::Normal),
                streaks: None,
                scan_version: None,
            },
        ))
        .unwrap();
    events.send(scanner::Event::Done("Opened".into())).unwrap();
    desktop.handle_events(&ctx);
    desktop.show_ir = true;
    desktop.discover_scanner(&ctx);
    let render =
        |app: &mut Desktop, events| render_window(&ctx, app, vec2(850., 620.), None, events);
    let press = |app: &mut Desktop, label: &str| {
        let output = render(app, vec![]);
        let pos = visible_label(&output, label)
            .unwrap_or_else(|| panic!("Missing {label}"))
            .center();
        render(app, click_at(pos));
        render(app, vec![])
    };
    let mut output = press(&mut desktop, &format!("Compare {}", step.label()));
    let long = format!("Second pass · {}", step.label());
    for label in [
        "Dual exposure",
        "Merged image",
        "Pass map",
        "Detail",
        "Before · Base",
        long.as_str(),
        "After · Merged",
    ] {
        assert!(visible_label(&output, label).is_some(), "{label}");
    }
    let label = visible_label(&output, "Merged image").unwrap();
    let selection = label.left_bottom() + vec2(70., 55.);
    output = render(&mut desktop, click_at(selection));
    assert!(visible_label(&output, &format!("Base 49.8%   {} 50.2%", step.label())).is_some());
    for label in [
        "Detail +3 EV",
        "Base",
        "100%",
        step.label(),
        "Merged",
        "Pass map",
        "Split",
    ] {
        output = press(&mut desktop, label);
    }
    assert!(desktop.actual_pixels);
    assert!(visible_label(&output, "Before · Base").is_some());
    assert!(visible_label(&output, "After · Merged").is_some());
    press(&mut desktop, "Back");
    assert!(!desktop.exposure_view.active() && desktop.show_ir);
    assert!(commands.try_recv().is_err());
}

#[test]
fn cropped_tiff_pan_compares_the_same_master_pixels_in_both_directions() {
    let master = ReviewGeometry {
        path: PathBuf::from("/saved/scan_1.dng"),
        size: [5958, 3946],
        tiff_crop: Some([392, 357, 5613, 3506]),
    };
    let mut tiff = ReviewGeometry {
        path: PathBuf::from("/saved/scan_1.tiff"),
        size: [5221, 3149],
        tiff_crop: None,
    };
    let delta = vec2(23.5, -41.5);
    assert_eq!(master.paired_center_delta(&tiff), Some(delta));
    assert_eq!(tiff.paired_center_delta(&master), Some(-delta));

    tiff.size = master.size;
    assert_eq!(master.paired_center_delta(&tiff), None);
    tiff.size = [5221, 3149];
    tiff.path.set_file_name("scan_2.tiff");
    assert_eq!(master.paired_center_delta(&tiff), None);
}

#[test]
fn returning_from_a_cropped_tiff_restores_the_position_beyond_its_edge() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, _pending) = replace_worker_channels(&mut desktop);
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);

    let master = PathBuf::from("/saved/DNG/scan_1.dng");
    let tiff = PathBuf::from("/saved/TIFF/scan_1.tiff");
    let master_crop = Some([30, 20, 110, 80]);
    let open = |desktop: &mut Desktop, path, size, tiff_crop| {
        send.send(scanner::Event::Opened(
            path,
            preview::OpenedScan {
                comparison: None,
                planes: preview::Planes {
                    histogram: None,
                    rgb: egui::ColorImage::filled(size, Color32::GRAY),
                    positive: None,
                    ir: None,
                },
                preview_gain: None,
                can_export_tiff: false,
                format: ScanFormat::Tiff,
                bits: 16,
                dpi: Some(4000),
                tiff_crop,
                saved_tiff: None,
                nkscan_ice: None,
                streaks: None,
                scan_version: None,
            },
        ))
        .unwrap();
        send.send(scanner::Event::Done("Scan opened".into()))
            .unwrap();
        desktop.handle_events(&ctx);
    };

    desktop.review_scans(vec![master.clone(), tiff.clone()]);
    open(&mut desktop, master.clone(), [120, 100], master_crop);
    desktop.actual_pixels = true;
    let original_pan = vec2(40.0, -15.0);
    desktop.pan = original_pan;
    desktop.open_review_scan(1, false);
    open(&mut desktop, tiff, [80, 60], None);
    assert_eq!(
        desktop.pan,
        original_pan + vec2(10.0, 0.0) / ctx.pixels_per_point()
    );
    desktop.pan.x = 25.0; // The cropped image has less room to pan.
    desktop.open_review_scan(0, false);
    open(&mut desktop, master, [120, 100], master_crop);
    assert_eq!(desktop.pan, original_pan);
}

#[test]
fn reviewing_files_hides_scanner_actions_and_keeps_the_strip() {
    #[derive(Debug)]
    struct FixtureFile(PathBuf);
    impl egui::DroppedFile for FixtureFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            unreachable!("the scanner worker reads the file")
        }
    }

    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (result, commands) = replace_worker_channels(&mut desktop);
    desktop.connected = Some(ScannerInfo::example());
    desktop.eject_media = Some("strip");
    desktop.folder = Some("/scans".into());
    result
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    result.send(scanner::Event::Done("Ready".into())).unwrap();

    let render = |desktop: &mut Desktop, key: Option<egui::Key>, dropped_files| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850.0, 620.0))),
                dropped_files,
                events: key
                    .into_iter()
                    .map(|key| Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    })
                    .collect(),
                ..Default::default()
            },
            |ui| {
                let mut frame = eframe::Frame::_new_kittest();
                eframe::App::logic(desktop, ui.ctx(), &mut frame);
                eframe::App::ui(desktop, ui, &mut frame);
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    desktop.handle_events(&ctx);
    desktop.frames[0].image = Some(Images::new(
        &ctx,
        "Scanner preview",
        preview::Planes {
            histogram: None,
            rgb: egui::ColorImage::filled([600, 400], Color32::BROWN),
            positive: None,
            ir: Some(egui::ColorImage::filled([600, 400], Color32::GRAY)),
        },
        Some(285),
    ));
    desktop.show_ir = true;
    desktop.actual_pixels = true;
    desktop.tool = Tool::Crop;
    desktop.pan = vec2(18.0, -21.0);
    render(&mut desktop, None, Vec::new());
    let scanner_pan = desktop.pan;
    let scanner_zoom = desktop.zoom;
    assert_ne!(scanner_pan, Vec2::ZERO);

    let first = PathBuf::from("/saved/Frame 1.dng");
    let second = PathBuf::from("/saved/Frame 2.tiff");
    render(
        &mut desktop,
        None,
        [&first, &second]
            .map(|path| -> egui::DroppedFileHandle {
                std::sync::Arc::new(FixtureFile(path.clone()))
            })
            .to_vec(),
    );
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == first)
    );
    result
        .send(scanner::Event::Failed(
            "Couldn’t open this scan.\nUnsupported test file".into(),
        ))
        .unwrap();
    let review = render(&mut desktop, None, Vec::new());
    assert!(review.contains("Back to scanner"));
    assert!(review.contains("1 of 2"));
    assert!(review.contains("Couldn’t open this scan."));
    assert!(review.contains("Try another scan, or select Details for the reason."));
    assert!(!review.contains("Unsupported test file"));
    assert!(!desktop.show_ir);
    assert!(!desktop.actual_pixels);
    for action in ["Eject strip", "Find frames", "Scan 1 frame", "Filmstrip"] {
        assert!(
            !review.contains(action),
            "Unexpected scanner action {action}"
        );
    }
    desktop.scan_queue();
    assert!(commands.try_recv().is_err());

    desktop.zoom = 3.0;
    desktop.pan = vec2(25.0, -30.0);
    render(&mut desktop, Some(egui::Key::ArrowRight), Vec::new());
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == second)
    );
    result
        .send(scanner::Event::Opened(
            second,
            preview::OpenedScan {
                comparison: None,
                planes: preview::Planes {
                    histogram: None,
                    rgb: egui::ColorImage::filled([128, 96], Color32::GRAY),
                    positive: None,
                    ir: None,
                },
                preview_gain: None,
                can_export_tiff: false,
                format: ScanFormat::Tiff,
                bits: 16,
                dpi: Some(4000),
                tiff_crop: None,
                saved_tiff: None,
                nkscan_ice: None,
                streaks: None,
                scan_version: None,
            },
        ))
        .unwrap();
    result
        .send(scanner::Event::Done("Scan opened".into()))
        .unwrap();
    let review = render(&mut desktop, None, Vec::new());
    assert!(review.contains("Navigator"));
    assert_eq!(desktop.zoom, 3.0);
    assert!((desktop.pan - vec2(25.0, -30.0)).length() < 0.01);
    desktop.actual_pixels = true;
    let actual_size = render(&mut desktop, None, Vec::new());
    assert!(!actual_size.contains("Navigator"));
    assert!(desktop.zoom < 1.0);

    let replacement = PathBuf::from("/saved/Another frame.tiff");
    render(
        &mut desktop,
        None,
        vec![std::sync::Arc::new(FixtureFile(replacement.clone()))],
    );
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == replacement)
    );
    result
        .send(scanner::Event::Failed("Unsupported test file".into()))
        .unwrap();

    let scanner = render(&mut desktop, Some(egui::Key::Escape), Vec::new());
    assert!(scanner.contains("Find frames"));
    assert!(scanner.contains("Scan 1 frame"));
    assert!(desktop.frames[0].queued);
    assert!(desktop.show_ir);
    assert!(desktop.actual_pixels);
    assert!(desktop.tool == Tool::Crop);
    assert_eq!(desktop.zoom, scanner_zoom);
    assert_eq!(desktop.pan, scanner_pan);
    assert!(commands.try_recv().is_err());

    let pending = PathBuf::from("/saved/unfinished.dng");
    desktop.frames[0].master = Some(pending.clone());
    desktop.folder = None;
    let queue = render(&mut desktop, None, Vec::new());
    assert!(queue.contains("Resume TIFF export"));
    assert!(!queue.contains("Choose folder"));
    desktop.scan_queue();
    assert!(
        matches!(commands.try_recv().unwrap(), Command::ResumeTiffs(jobs) if jobs == [(0, pending)])
    );
}

#[test]
fn tiff_crop_can_be_drawn_resized_and_moved_after_zooming() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    results
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    results
        .send(scanner::Event::Preview(
            0,
            preview::Frame {
                dpi: 285,
                planes: preview::Planes {
                    histogram: None,
                    rgb: egui::ColorImage::filled([900, 600], Color32::BROWN),
                    ir: None,
                    positive: None,
                },
                before_ice: None,
            },
            Focused::Yes,
            None,
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.tool = Tool::Crop;
    let folder = tempfile::tempdir().unwrap();
    desktop.folder = Some(folder.path().to_owned());
    let texture = desktop.frames[0].image.as_ref().unwrap().rgb.id();
    let time = std::cell::Cell::new(0.0);
    let render = |desktop: &mut Desktop, events| {
        time.set(time.get() + 1.0 / 60.0);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 800.0))),
                time: Some(time.get()),
                events,
                ..Default::default()
            },
            |ui| {
                let mut frame = eframe::Frame::_new_kittest();
                eframe::App::logic(desktop, &ctx, &mut frame);
                eframe::App::ui(desktop, ui, &mut frame);
            },
        );
        output.textures_delta.clear();
        output
    };
    let image_rect = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Mesh(mesh)
                    if mesh.texture_id == texture && mesh.calc_bounds().width() > 300.0 =>
                {
                    Some(mesh.calc_bounds())
                }
                _ => None,
            })
            .unwrap()
    };
    let button = |point, pressed| egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let bounds = |desktop: &Desktop| preview::pixel_crop(desktop.frames[0].crop, 1000, 1000);
    let drag = |desktop: &mut Desktop, image, from, to| {
        let start = position(image, from);
        let end = position(image, to);
        render(
            desktop,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        render(desktop, vec![egui::Event::PointerMoved(end)]);
        render(desktop, vec![button(end, false)])
    };
    let fitted = image_rect(&render(&mut desktop, vec![]));
    let output = drag(&mut desktop, fitted, [0.24, 0.25], [0.72, 0.75]);
    assert_eq!(bounds(&desktop), [240, 250, 720, 750]);
    assert_eq!(
        output
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
            if rect.fill == Color32::from_black_alpha(104))
            })
            .count(),
        4
    );
    desktop.zoom = 1.6;
    desktop.pan = vec2(0.0, -18.0);
    let zoomed = image_rect(&render(&mut desktop, vec![]));
    assert!(zoomed.width() > fitted.width());
    assert!((desktop.pan.y + 18.0).abs() < 1.0);

    drag(&mut desktop, zoomed, [0.72, 0.5], [0.64, 0.5]);
    assert_eq!(bounds(&desktop), [240, 250, 640, 750]);
    drag(&mut desktop, zoomed, [0.24, 0.25], [0.28, 0.30]);
    assert_eq!(bounds(&desktop), [280, 300, 640, 750]);
    drag(&mut desktop, zoomed, [0.46, 0.50], [0.50, 0.47]);
    assert_eq!(bounds(&desktop), [320, 270, 680, 720]);

    let start = position(zoomed, [0.68, 0.48]);
    let end = position(zoomed, [0.70, 0.48]);
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(end), button(end, false)],
    );
    assert_eq!(bounds(&desktop), [320, 270, 700, 720]);

    let start = position(zoomed, [0.70, 0.48]);
    let end = position(zoomed, [0.62, 0.48]);
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    render(&mut desktop, vec![egui::Event::PointerMoved(end)]);
    assert_eq!(bounds(&desktop), [320, 270, 620, 720]);
    render(
        &mut desktop,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    render(&mut desktop, vec![button(end, false)]);
    assert_eq!(bounds(&desktop), [320, 270, 700, 720]);
    desktop.scan_queue();
    assert!(
        matches!(commands.try_recv().unwrap(), Command::Scan { jobs, output: Output::MasterAndTiff, .. }
            if preview::pixel_crop(jobs[0].crop, 1000, 1000) == [320, 270, 700, 720])
    );
}

#[test]
fn switching_between_overview_and_ice_preview_keeps_the_toolbar_still() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, events) = std::sync::mpsc::channel();
    desktop.worker.events = events;
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..2)
            .map(|_| scanner::FrameInfo {
                feed_start: None,
                thumbnail: Some(egui::ColorImage::filled([144, 96], Color32::BROWN)),
                bounds: None,
                offsets: None,
                offset_step: 1,
                isolated: false,
            })
            .collect(),
    })
    .unwrap();
    send.send(scanner::Event::Preview(
        1,
        preview::Frame {
            dpi: 285,
            planes: preview::Planes {
                histogram: histogram::Histogram::read(&nkscan::protocol::decode::Image {
                    colors: vec![&[123]; 3],
                    ir: &[45],
                    rows: 1,
                    cols: 1,
                    stride: 1,
                    bits: 16,
                }),
                rgb: egui::ColorImage::filled([600, 400], Color32::BROWN),
                positive: None,
                ir: Some(egui::ColorImage::filled([600, 400], Color32::GRAY)),
            },
            before_ice: Some((
                preview::Rgb {
                    changes: None,
                    image: egui::ColorImage::filled([600, 400], Color32::BROWN),
                    positive: None,
                },
                Quality::Normal,
            )),
        },
        Focused::Yes,
        None,
    ))
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);

    let stable_controls = [
        "After ICE",
        "Infrared",
        "Positive preview",
        "−",
        "+",
        "100%",
        "Fit",
    ];
    for width in [850.0, 1160.0, 1600.0] {
        let mut render = |active| {
            desktop.active = active;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 760.0))),
                    ..Default::default()
                },
                |ui| eframe::App::ui(&mut desktop, ui, &mut eframe::Frame::_new_kittest()),
            );
            output.textures_delta.clear();
            let image_rect = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(rect)
                        if rect.fill == CANVAS && rect.corner_radius == 8.into() =>
                    {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .expect("preview viewport");
            let controls = stable_controls.map(|label| {
                let infrared = label == "Infrared";
                let label = if infrared && active == 0 {
                    "Preview IR"
                } else {
                    label
                };
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                            let bounds = text.galley.rect.translate(text.pos.to_vec2());
                            assert!(
                                shape.clip_rect.contains_rect(bounds),
                                "{label} is clipped at {width}"
                            );
                            assert!(
                                bounds.bottom() <= image_rect.top(),
                                "{label} is on top of the image at {width}"
                            );
                            Some(if infrared {
                                Rect::from_center_size(bounds.center().round(), Vec2::ZERO)
                            } else {
                                bounds
                            })
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{label} is missing at {width}"))
            });
            (image_rect, controls)
        };
        render(0);
        assert_eq!(render(0), render(1), "the toolbar moved at {width} points");
    }
    desktop.active = 1;
    for size in [vec2(850., 620.), vec2(1440., 960.)] {
        desktop.histogram.open = false;
        let draw = |app: &mut Desktop| render_window(&ctx, app, size, None, vec![]);
        draw(&mut desktop);
        let closed = draw(&mut desktop);
        desktop.histogram.open = true;
        draw(&mut desktop);
        let open = draw(&mut desktop);
        for label in ["Capture", "Digital ICE", "Save", "Filmstrip"] {
            let rect = visible_label(&closed, label)
                .unwrap_or_else(|| panic!("missing {label} at {size}"));
            assert_eq!(visible_label(&open, label), Some(rect), "{label} moved");
        }
        for label in ["RAW  16-bit", "At 65,535", "Blue"] {
            assert!(
                visible_label(&open, label).is_some(),
                "missing {label} at {size}"
            );
        }
    }
}

#[test]
fn selecting_a_saved_frame_preserves_the_channel_without_showing_an_rgb_thumbnail() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    let (requests, pending) = mpsc::channel();
    let (opened, images) = mpsc::channel();
    desktop.master_reader = preview::MasterReader {
        requests,
        results: images,
    };
    let frame_image = |color| egui::ColorImage::filled([72, 48], color);
    results
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: (0..3)
                .map(|_| scanner::FrameInfo {
                    thumbnail: Some(frame_image(Color32::BROWN)),
                    ..unmeasured_frame()
                })
                .collect(),
        })
        .unwrap();
    results.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);
    let paths = ["Frame_1.dng", "Frame_2.dng", "Frame_3.tiff"].map(PathBuf::from);
    for (frame, path) in desktop.frames.iter_mut().zip(&paths) {
        frame.saved = Some(path.clone());
    }
    let thumbnails: Vec<_> = desktop
        .frames
        .iter()
        .map(|frame| frame.thumbnail.as_ref().unwrap().id())
        .collect();
    let bounds = |view: &egui::FullOutput, id| {
        view.shapes
            .iter()
            .filter_map(move |shape| match &shape.shape {
                egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == id => {
                    Some(mesh.calc_bounds())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let load = |desktop: &mut Desktop, index| {
        let path: &PathBuf = &paths[index];
        assert!(
            matches!(pending.try_recv().unwrap(), MasterRequest::Open(source) if &source == path)
        );
        opened
            .send(MasterResult::Opened(
                path.clone(),
                Ok(Box::new(preview::OpenedScan {
                    comparison: None,
                    planes: preview::Planes {
                        histogram: None,
                        rgb: frame_image(Color32::BROWN),
                        positive: (index != 2).then(|| frame_image(Color32::BLUE)),
                        ir: (index != 2).then(|| frame_image(Color32::GRAY)),
                    },
                    preview_gain: None,
                    can_export_tiff: false,
                    format: ScanFormat::Tiff,
                    bits: 16,
                    dpi: Some(4000),
                    tiff_crop: None,
                    saved_tiff: None,
                    nkscan_ice: None,
                    streaks: None,
                    scan_version: None,
                })),
            ))
            .unwrap();
        desktop.handle_events(&ctx);
    };
    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 1.0 / 60.0;
        render_window(&ctx, desktop, vec2(1160.0, 800.0), Some(time), events)
    };
    desktop.view_master(Some(paths[0].clone()));
    load(&mut desktop, 0);
    let view = render(&mut desktop, vec![]);
    let toggle = visible_label(&view, "Positive preview").unwrap().center();
    render(&mut desktop, click_at(toggle));
    render(
        &mut desktop,
        click_at(bounds(&view, thumbnails[1])[0].center()),
    );
    let opening = render(&mut desktop, vec![]);
    assert!(visible_label(&opening, "Opening full-resolution capture…").is_some());
    assert_eq!(
        bounds(&opening, thumbnails[1]).len(),
        1,
        "thumbnail stays in the strip"
    );
    load(&mut desktop, 1);
    let positive = desktop
        .current_images()
        .unwrap()
        .positive
        .as_ref()
        .unwrap()
        .id();
    let view = render(&mut desktop, vec![]);
    assert_eq!(bounds(&view, positive).len(), 1);
    render(
        &mut desktop,
        click_at(visible_label(&view, "Infrared").unwrap().center()),
    );
    render(
        &mut desktop,
        click_at(bounds(&view, thumbnails[2])[0].center()),
    );
    let opening = render(&mut desktop, vec![]);
    assert!(visible_label(&opening, "Opening full-resolution capture…").is_some());
    assert_eq!(bounds(&opening, thumbnails[2]).len(), 1);
    load(&mut desktop, 2);
    let unavailable = render(&mut desktop, vec![]);
    assert!(visible_label(&unavailable, "This scan has no infrared channel.").is_some());
    render(
        &mut desktop,
        click_at(bounds(&view, thumbnails[0])[0].center()),
    );
    load(&mut desktop, 0);
    let loaded = render(&mut desktop, vec![]);
    let infrared = desktop.current_images().unwrap().ir.as_ref().unwrap().id();
    assert_eq!(bounds(&loaded, infrared).len(), 1);
    assert!(desktop.show_ir && desktop.positive_preview);
    assert!(commands.try_recv().is_err());
}

#[test]
fn a_finished_capture_can_show_ice_without_a_preview() {
    use nkscan::{
        dust::Calibration,
        protocol::{decode::Samples, image::Layout},
        scan::{hdri, pass::Pass},
    };

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Frame_7.dng");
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
        ice: Some(Quality::Fine),
        calibration: Some(Calibration {
            c: 0.12,
            ir_ref: 50000.0,
        }),
        gamma: TiffGamma::Gamma22,
        crop: [0, 0, width as u32, height as u32],
    };
    hdri::write_capture(&path, &pass, &samples, &metadata).unwrap();
    hdri::read(std::fs::File::open(&path).unwrap())
        .unwrap()
        .export_tiff(
            &path.with_extension("tiff"),
            metadata.film,
            metadata.ice,
            metadata.gamma.value(),
        )
        .unwrap();
    let saved_bytes = std::fs::read(&path).unwrap();

    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    let (requests, pending) = mpsc::channel();
    let (opened, images) = mpsc::channel();
    desktop.master_reader = preview::MasterReader {
        requests,
        results: images,
    };
    desktop.batch = Some(ScanBatch::new(1));
    desktop.follow_scan = true;
    for event in [
        scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        },
        scanner::Event::Archived(0, path.clone()),
        scanner::Event::Saved(0, path.with_extension("tiff")),
        scanner::Event::Done("1 frame saved".into()),
    ] {
        results.send(event).unwrap();
    }
    // Handle the archive first, even when both reads are ready in the same repaint.
    opened
        .send(MasterResult::Opened(
            folder.path().join("Frame_6.dng"),
            Err(anyhow::anyhow!("late read from the previous frame")),
        ))
        .unwrap();
    opened
        .send(MasterResult::Opened(
            path.clone(),
            preview::open_scan(&path).map(Box::new),
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    assert!(matches!(
        pending.try_recv().unwrap(),
        MasterRequest::Open(source) if source == path
    ));
    assert!(desktop.frames[0].image.is_none());
    assert!(desktop.master_error.is_none());
    let original = desktop.current_images().unwrap().rgb.id();
    desktop.busy = true;
    desktop.batch = Some(ScanBatch::new(1));
    desktop.scan_frame = Some(1);
    desktop.status = "Metering frame 2".into();

    let render = |desktop: &mut Desktop, events| {
        render_window(&ctx, desktop, vec2(1160.0, 800.0), None, events)
    };
    desktop.scan_frame = Some(0);
    let before = render(&mut desktop, vec![]);
    assert!(visible_label(&before, "Before ICE").is_some());
    render(
        &mut desktop,
        click_at(visible_label(&before, "After ICE").unwrap().center()),
    );
    let MasterRequest::Ice(source, quality, version) = pending.try_recv().unwrap() else {
        panic!("After ICE must read the saved scan");
    };
    assert_eq!(source, path);
    assert_eq!(quality, Mode::Fine);
    let corrected = preview::review_ice(&source, IceReview::Nkscan(quality), version);
    opened
        .send(MasterResult::Corrected(
            source,
            quality,
            version,
            corrected.map(Box::new),
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    assert_eq!(desktop.status, "Metering frame 2");
    assert!(desktop.busy && desktop.batch.is_some());
    desktop.scan_frame = Some(1);
    let images = desktop.current_images().unwrap();
    assert_eq!(images.preview_ice, Some(Mode::Fine));
    assert_eq!(images.displayed(false, false, true).id(), original);
    let negative = images.displayed(false, false, false).id();
    let positive = images.displayed(false, true, false).id();
    assert_ne!(negative, original);
    assert_ne!(negative, positive);

    for expected in [positive, negative, positive, negative] {
        let view = render(&mut desktop, vec![]);
        let click = click_at(visible_label(&view, "Positive preview").unwrap().center());
        let repainted = render(&mut desktop, click);
        assert!(repainted.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == expected)
        }));
    }
    let after = render(&mut desktop, vec![]);
    render(
        &mut desktop,
        click_at(visible_label(&after, "Before ICE").unwrap().center()),
    );
    assert!(desktop.show_before_ice);
    let before = render(&mut desktop, vec![]);
    render(
        &mut desktop,
        click_at(visible_label(&before, "After ICE").unwrap().center()),
    );
    assert!(!desktop.show_before_ice);
    assert!(commands.try_recv().is_err());
    assert!(pending.try_recv().is_err());

    desktop.view_master(None);
    desktop.view_master(Some(path.clone()));
    assert!(matches!(pending.try_recv().unwrap(), MasterRequest::Open(source) if source == path));
    opened
        .send(MasterResult::Opened(
            path.clone(),
            preview::open_scan(&path).map(Box::new),
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    assert_eq!(desktop.current_images().unwrap().rgb.id(), negative);
    assert!(
        !desktop.show_before_ice,
        "returning to a saved frame keeps After ICE"
    );
    let before = render(&mut desktop, vec![]);
    render(
        &mut desktop,
        click_at(visible_label(&before, "After ICE").unwrap().center()),
    );
    assert!(!desktop.show_before_ice);
    assert!(pending.try_recv().is_err());
    // Changing ICE on a completed frame must not edit the capture settings.
    desktop.busy = false;
    desktop.batch = None;
    desktop.scan_frame = None;
    let capture = desktop.roll_settings.ice;
    let select = |desktop: &mut Desktop, label: &str| {
        let view = render(desktop, vec![]);
        let button = view
            .shapes
            .iter()
            .find_map(|shape| {
                let egui::epaint::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                (text.galley.text() == label && text.pos.x < 820.0)
                    .then(|| text.galley.rect.translate(text.pos.to_vec2()).center())
            })
            .unwrap_or_else(|| panic!("missing button {label}"));
        render(desktop, click_at(button));
    };
    let correct = |desktop: &mut Desktop, mode: Mode| {
        select(desktop, mode.name());
        let MasterRequest::Ice(source, quality, version) = pending.try_recv().unwrap() else {
            panic!("missing ICE request")
        };
        assert_eq!(mode, quality);
        let image = preview::review_ice(&source, IceReview::Nkscan(quality), version);
        opened
            .send(MasterResult::Corrected(
                source,
                quality,
                version,
                image.map(Box::new),
            ))
            .unwrap();
        desktop.handle_events(&ctx);
        desktop.current_images().unwrap().rgb.id()
    };
    let hybrid = correct(&mut desktop, Mode::Hybrid);
    let normal = correct(&mut desktop, Mode::Normal);
    for (mode, id) in [
        (Mode::Fine, negative),
        (Mode::Hybrid, hybrid),
        (Mode::Normal, normal),
    ] {
        select(&mut desktop, mode.name());
        assert_eq!(desktop.current_images().unwrap().rgb.id(), id);
        assert!(pending.try_recv().is_err());
    }
    assert_eq!(desktop.roll_settings.ice, capture);
    assert!(commands.try_recv().is_err());
    let previous = std::fs::read(path.with_extension("tiff")).unwrap();
    select(&mut desktop, "Update TIFF…");
    assert!(desktop.pending_tiff.is_some());
    render(&mut desktop, vec![]);
    select(&mut desktop, "Cancel");
    assert!(desktop.pending_tiff.is_none());
    assert!(commands.try_recv().is_err());
    assert_eq!(
        std::fs::read(path.with_extension("tiff")).unwrap(),
        previous
    );
    select(&mut desktop, "Update TIFF…");
    render(&mut desktop, vec![]);
    select(&mut desktop, "Update TIFF");
    let Command::UpdateTiff(update) = commands.try_recv().unwrap() else {
        panic!("missing update")
    };
    assert_eq!(update.mode, Mode::Normal);
    let target = update.write(|| Ok(())).unwrap();
    results
        .send(scanner::Event::UpdatedTiff(update, target))
        .unwrap();
    results.send(scanner::Event::Done("Saved".into())).unwrap();
    desktop.handle_events(&ctx);
    let saved = render(&mut desktop, vec![]);
    assert!(visible_label(&saved, "TIFF · Normal").is_some());
    assert!(visible_label(&saved, "Update TIFF…").is_none());
    assert_eq!(
        preview::open_scan(&path).unwrap().nkscan_ice,
        Some(Mode::Normal)
    );
    assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
}

#[test]
fn infrared_can_be_requested_and_ice_views_keep_the_same_framing() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    results
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    results.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);
    desktop.output = Output::TiffOnly;
    desktop.frames[0].settings.ice = None;
    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 1.0 / 60.0;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    let button = |rendered: &egui::FullOutput, name| {
        rendered
            .shapes
            .iter()
            .find_map(|shape| {
                let egui::epaint::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                (text.galley.text() == name).then(|| text.pos + text.galley.rect.center().to_vec2())
            })
            .unwrap()
    };
    let click = click_at;
    let overview = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&overview, "Positive preview")));
    assert!(desktop.positive_preview);
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Preview {
            infrared: false,
            ..
        })
    ));
    let thumb = egui::ColorImage::filled([8, 8], Color32::GRAY);
    results
        .send(scanner::Event::Preview(
            0,
            preview::Frame {
                dpi: 285,
                planes: preview::Planes {
                    histogram: None,
                    rgb: thumb.clone(),
                    positive: Some(thumb),
                    ir: None,
                },
                before_ice: None,
            },
            Focused::Yes,
            None,
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let ready = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&ready, "Positive preview")));
    assert!(!desktop.positive_preview);
    assert!(commands.try_recv().is_err());
    let first = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&first, "Preview IR")));
    assert!(
        matches!(commands.try_recv().unwrap(), Command::Preview { job, output: Output::TiffOnly, infrared: true } if job.settings.ice.is_none())
    );

    let sized = [144, 96];
    let planes = || preview::Planes {
        histogram: None,
        rgb: egui::ColorImage::filled(sized, Color32::BROWN),
        positive: Some(egui::ColorImage::filled(sized, Color32::BLUE)),
        ir: Some(egui::ColorImage::filled(sized, Color32::GRAY)),
    };
    results
        .send(scanner::Event::Preview(
            0,
            preview::Frame {
                dpi: 285,
                planes: planes(),
                before_ice: None,
            },
            Focused::Yes,
            None,
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Infrared preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    assert!(desktop.show_ir);
    assert!(desktop.frames[0].settings.ice.is_none());

    let original = egui::ColorImage::filled(sized, Color32::RED);
    desktop.frames[0].settings.ice = Some(Mode::Normal);
    results
        .send(scanner::Event::Preview(
            0,
            preview::Frame {
                dpi: 285,
                planes: planes(),
                before_ice: Some((
                    preview::Rgb {
                        changes: None,
                        image: original,
                        positive: Some(egui::ColorImage::filled(sized, Color32::YELLOW)),
                    },
                    Quality::Normal,
                )),
            },
            Focused::Yes,
            None,
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.show_ir = false;
    desktop.zoom = 1.25;
    let rendered = render(&mut desktop, vec![]);
    let images = desktop.frames[0].image.as_ref().unwrap();
    let after = images.rgb.id();
    let before = images.before_ice.as_ref().unwrap().id();
    let ir = images.ir.as_ref().unwrap().id();
    let positive_after = images.positive.as_ref().unwrap().id();
    let positive_before = images.positive_before_ice.as_ref().unwrap().id();
    let has_caption = |output: &egui::FullOutput, expected| {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text)
                if text.galley.text() == expected)
        })
    };
    assert_eq!(desktop.frames[0].settings.dpi, 4000);
    assert!(has_caption(
        &rendered,
        "Preview · After ICE Normal · 285 dpi · 144 × 96"
    ));
    let bounds = |rendered: &egui::FullOutput, texture_id| {
        rendered
            .shapes
            .iter()
            .find_map(|shape| {
                let egui::epaint::Shape::Mesh(mesh) = &shape.shape else {
                    return None;
                };
                (mesh.texture_id == texture_id).then(|| mesh.calc_bounds())
            })
            .unwrap()
    };
    let original_bounds = bounds(&rendered, after);
    let rendered = render(&mut desktop, click(button(&rendered, "Before ICE")));
    assert_eq!(bounds(&rendered, before), original_bounds);
    assert!(has_caption(
        &rendered,
        "Preview · Before ICE · 285 dpi · 144 × 96"
    ));
    let rendered = render(&mut desktop, click(button(&rendered, "Infrared")));
    assert_eq!(bounds(&rendered, ir), original_bounds);
    assert!(has_caption(
        &rendered,
        "Preview · Infrared · 285 dpi · 144 × 96"
    ));
    let mut rendered = rendered;
    for (control, texture) in [
        ("After ICE", after),
        ("Positive preview", positive_after),
        ("Before ICE", positive_before),
        ("Infrared", ir),
        ("Before ICE", positive_before),
        ("Positive preview", before),
    ] {
        rendered = render(&mut desktop, click(button(&rendered, control)));
        assert_eq!(bounds(&rendered, texture), original_bounds, "{control}");
    }
    render(&mut desktop, click(button(&rendered, "After ICE")));
    assert!(commands.try_recv().is_err());

    let path = PathBuf::from("scan_1.dng");
    let tiff = path.with_extension("tiff");
    desktop.review_scans(vec![path.clone(), tiff.clone()]);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    let source_file = tempfile::tempfile().unwrap();
    let version = preview::ScanVersion::read(&source_file).unwrap();
    let open = |desktop: &mut Desktop, source: &Path, scan_version| {
        let dng = source == path;
        let image = if dng {
            planes()
        } else {
            preview::Planes {
                histogram: None,
                rgb: egui::ColorImage::filled([102, 69], Color32::BROWN),
                positive: None,
                ir: None,
            }
        };
        results
            .send(scanner::Event::Opened(
                source.to_owned(),
                preview::OpenedScan {
                    comparison: None,
                    planes: image,
                    preview_gain: None,
                    can_export_tiff: false,
                    format: if dng {
                        ScanFormat::NkscanDng
                    } else {
                        ScanFormat::Tiff
                    },
                    bits: 16,
                    dpi: Some(4000),
                    tiff_crop: dng.then_some([10, 10, 112, 79]),
                    saved_tiff: dng.then_some(preview::SavedTiffSettings {
                        focus_position: None,
                        readout: None,
                        film: Film::Negative,
                        crop: [10, 10, 112, 79],
                        target: None,
                        hybrid: false,
                        multi_exposure: None,
                        ice: None,
                        gamma: TiffGamma::Gamma22,
                    }),
                    nkscan_ice: dng.then_some(Mode::Fine),
                    streaks: None,
                    scan_version,
                },
            ))
            .unwrap();
        results.send(scanner::Event::Done("Opened".into())).unwrap();
        desktop.handle_events(&ctx);
    };
    open(&mut desktop, &path, Some(version));
    desktop.zoom = 1.25;
    let before = desktop.current_images().unwrap().rgb.id();
    let ir = desktop.current_images().unwrap().ir.as_ref().unwrap().id();
    let navigator = egui::Id::unique(PREVIEW_NAVIGATOR);
    ctx.memory_mut(|memory| memory.request_focus(navigator));
    let rendered = render(&mut desktop, vec![]);
    let (background_index, navigator_panel) = rendered
        .shapes
        .iter()
        .enumerate()
        .find_map(|(index, shape)| match &shape.shape {
            egui::epaint::Shape::Rect(rect)
                if rect.fill == SURFACE && rect.corner_radius == 5.into() =>
            {
                Some((index, rect.rect))
            }
            _ => None,
        })
        .expect("zoomed review draws the navigator");
    assert!(rendered.shapes[background_index + 1..].iter().any(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Rect(rect)
            if rect.rect == navigator_panel && rect.stroke.color == ACCENT)
    }));
    ctx.memory_mut(|memory| memory.surrender_focus(navigator));
    assert!(has_caption(&rendered, "Export TIFF…"));
    let view_bounds = bounds(&rendered, before);
    let rendered = render(&mut desktop, click(button(&rendered, "After ICE")));
    assert_eq!(bounds(&rendered, before), view_bounds);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::ReviewIce(source, IceReview::Nkscan(Mode::Fine), _) if source == path)
    );
    render(&mut desktop, click(button(&rendered, "Infrared")));
    results
        .send(scanner::Event::ReviewedIce(
            path.clone(),
            preview::Rgb {
                changes: None,
                image: egui::ColorImage::filled(sized, Color32::RED),
                positive: Some(egui::ColorImage::filled(sized, Color32::YELLOW)),
            },
            IceReview::Nkscan(Mode::Fine),
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("ICE ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let images = desktop.current_images().unwrap();
    let after = images.rgb.id();
    let positive_after = images.positive.as_ref().unwrap().id();
    let positive_before = images.positive_before_ice.as_ref().unwrap().id();
    let mut rendered = render(&mut desktop, vec![]);
    assert_eq!(bounds(&rendered, ir), view_bounds);
    for (control, texture) in [
        ("After ICE", after),
        ("Before ICE", before),
        ("Positive preview", positive_before),
        ("After ICE", positive_after),
        ("Positive preview", after),
    ] {
        rendered = render(&mut desktop, click(button(&rendered, control)));
        assert_eq!(bounds(&rendered, texture), view_bounds, "{control}");
    }
    assert!(commands.try_recv().is_err());

    let opened = desktop.review.as_mut().unwrap().opened.as_mut().unwrap();
    opened.can_export_tiff = true;
    render(&mut desktop, click(button(&rendered, "Export TIFF…")));
    let rendered = render(&mut desktop, vec![]);
    assert!(has_caption(&rendered, "This frame · ICE Fine · Gamma 2.2"));
    assert!(has_caption(&rendered, "Save a copy…"));
    assert!(!has_caption(&rendered, "Save TIFF without ICE"));
    assert!(!has_caption(&rendered, "Batch ICE"));
    render(&mut desktop, click(button(&rendered, "Export TIFF…")));
    let rendered = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&rendered, "Before ICE")));
    let rendered = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&rendered, "Export TIFF…")));
    let rendered = render(&mut desktop, vec![]);
    assert!(has_caption(&rendered, "This frame · ICE Off · Gamma 2.2"));
    render(
        &mut desktop,
        click(button(&rendered, "Save TIFF without ICE")),
    );
    assert!(matches!(commands.try_recv().unwrap(), Command::ExportTiff(source) if source == path));
    results
        .send(scanner::Event::ExportedTiff(path.clone()))
        .unwrap();
    results
        .send(scanner::Event::Done("TIFF saved".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let rendered = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&rendered, "After ICE")));
    desktop.actual_pixels = true;
    let rendered = render(&mut desktop, vec![]);
    let view_bounds = bounds(&rendered, after);
    desktop.open_review_scan(1, false);
    assert!(matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == tiff));
    open(&mut desktop, &tiff, None);
    assert_eq!(desktop.pan, vec2(-11.0, -3.5));
    desktop.open_review_scan(0, false);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path: source, .. } if source == path)
    );
    open(&mut desktop, &path, Some(version));
    let rendered = render(&mut desktop, vec![]);
    assert_eq!(bounds(&rendered, after), view_bounds);
    assert!(commands.try_recv().is_err());

    desktop.open_review_scan(1, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    open(&mut desktop, &tiff, None);
    // Another master's rendered correction can replace the cached texture.
    desktop.review.as_mut().unwrap().last_ice = None;
    desktop.ice_cache = ice::Cache::default();
    desktop.open_review_scan(0, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    open(&mut desktop, &path, Some(version));
    render(&mut desktop, vec![]);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::ReviewIce(source, IceReview::Nkscan(Mode::Fine), _) if source == path
    ));
    results
        .send(scanner::Event::ReviewedIce(
            path.clone(),
            preview::Rgb {
                changes: None,
                image: egui::ColorImage::filled(sized, Color32::RED),
                positive: None,
            },
            IceReview::Nkscan(Mode::Fine),
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("ICE ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let rendered = render(&mut desktop, vec![]);
    let before = desktop
        .current_images()
        .unwrap()
        .before_ice
        .as_ref()
        .unwrap()
        .id();

    let fine_texture = desktop.current_images().unwrap().rgb.id();
    let rendered = render(&mut desktop, click(button(&rendered, "Normal")));
    assert_eq!(bounds(&rendered, fine_texture), view_bounds);
    assert!(!desktop.review.as_ref().unwrap().before_ice);
    assert_eq!(
        desktop.current_images().unwrap().preview_ice,
        Some(Mode::Fine)
    );
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::ReviewIce(source, IceReview::Nkscan(Mode::Normal), _) if source == path
    ));
    results
        .send(scanner::Event::ReviewedIce(
            path.clone(),
            preview::Rgb {
                changes: None,
                image: egui::ColorImage::filled(sized, Color32::GREEN),
                positive: None,
            },
            IceReview::Nkscan(Mode::Normal),
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("ICE ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    assert_eq!(
        desktop.current_images().unwrap().preview_ice,
        Some(Mode::Normal)
    );
    let rendered = render(&mut desktop, vec![]);
    render(&mut desktop, click(button(&rendered, "Fine")));
    assert_eq!(desktop.current_images().unwrap().rgb.id(), fine_texture);
    assert!(commands.try_recv().is_err());
    let rendered = render(&mut desktop, vec![]);
    let rendered = render(&mut desktop, click(button(&rendered, "Before ICE")));
    assert_eq!(bounds(&rendered, before), view_bounds);
    render(&mut desktop, click(button(&rendered, "After ICE")));
    assert!(commands.try_recv().is_err());
    desktop.open_review_scan(1, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    open(&mut desktop, &tiff, None);
    desktop.open_review_scan(0, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    source_file.set_len(12).unwrap();
    let changed = preview::ScanVersion::read(&source_file).unwrap();
    open(&mut desktop, &path, Some(changed));
    let review = desktop.review.as_ref().unwrap();
    assert!(review.before_ice);
    assert!(review.last_ice.is_none());
    assert!(matches!(
        review.ice_preview(),
        Some(IceReview::Nkscan(Mode::Fine))
    ));
    assert_eq!(desktop.current_images().unwrap().preview_ice, None);
    desktop.close_review();
    assert!(!desktop.show_before_ice);

    for (master, saved, expected) in [
        (Some(&path), Some(&path), vec![path.clone()]),
        (Some(&path), None, vec![path.clone()]),
        (None, Some(&tiff), vec![tiff.clone()]),
        (Some(&path), Some(&tiff), vec![tiff.clone(), path.clone()]),
    ] {
        desktop.frames[0].master = master.cloned();
        desktop.frames[0].saved = saved.cloned();
        let rendered = render(&mut desktop, vec![]);
        render(&mut desktop, click(button(&rendered, "Review saved frame")));
        assert_eq!(desktop.review.as_ref().unwrap().paths, expected);
        assert!(
            matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == expected[0])
        );
        open(&mut desktop, &expected[0], None);
        desktop.close_review();
    }
}

#[test]
fn hdri_review_keeps_settings_per_scan_and_invalidates_old_ice() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    results.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);
    let master = PathBuf::from("Negative/Imported.dng");
    let tiff = master.with_extension("tiff");
    let nkscan_master = PathBuf::from("nkscan.dng");
    let slide = PathBuf::from("Slide/Imported.dng");
    let size = [144, 96];
    desktop.review_scans(vec![
        master.clone(),
        tiff.clone(),
        nkscan_master.clone(),
        slide.clone(),
    ]);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { selection, .. }
        if selection == [master.clone(), tiff.clone(), nkscan_master.clone(), slide.clone()])
    );
    results
        .send(scanner::Event::HdriSelection(
            vec![master.clone(), slide.clone()],
            HashMap::new(),
        ))
        .unwrap();

    let open = |desktop: &mut Desktop, path, format| {
        results
            .send(scanner::Event::Opened(
                path,
                preview::OpenedScan {
                    comparison: None,
                    planes: preview::Planes {
                        histogram: None,
                        rgb: egui::ColorImage::filled(size, Color32::BROWN),
                        positive: None,
                        ir: matches!(format, ScanFormat::SilverFastDng | ScanFormat::NkscanDng)
                            .then(|| egui::ColorImage::filled(size, Color32::GRAY)),
                    },
                    preview_gain: None,
                    can_export_tiff: false,
                    format,
                    bits: 16,
                    dpi: Some(4000),
                    tiff_crop: None,
                    saved_tiff: None,
                    nkscan_ice: (format == ScanFormat::NkscanDng).then_some(Mode::Normal),
                    streaks: None,
                    scan_version: Some(
                        preview::ScanVersion::read(&tempfile::tempfile().unwrap()).unwrap(),
                    ),
                },
            ))
            .unwrap();
        results
            .send(scanner::Event::Done("Scan opened".into()))
            .unwrap();
        desktop.handle_events(&ctx);
    };
    open(&mut desktop, master.clone(), ScanFormat::SilverFastDng);

    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 1.0 / 60.0;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    let click = |rendered: &egui::FullOutput, label| {
        let at = rendered
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        click_at(at)
    };
    let viewport = |rendered: &egui::FullOutput| {
        rendered
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Rect(rect)
                    if rect.fill == CANVAS && rect.corner_radius == 8.into() =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .unwrap()
    };
    desktop.review.as_mut().unwrap().nkscan_paths = vec![nkscan_master.clone()];
    let rendered = render(&mut desktop, Vec::new());
    let labels = rendered
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(labels.contains(&"Export HDRi to TIFF…"));
    assert!(labels.contains(&"Film"));
    assert!(labels.iter().any(|text| text.starts_with("HDRi DNG ·")));
    assert!(labels.iter().all(|text| !text.contains("SilverFast")));
    desktop.review.as_mut().unwrap().nkscan_paths.clear();
    render(&mut desktop, click(&rendered, "After ICE"));
    assert!(commands.try_recv().is_err(), "don't guess the film type");
    render(&mut desktop, click(&rendered, "Negative"));
    let rendered = render(&mut desktop, Vec::new());
    render(&mut desktop, click(&rendered, "Hybrid"));
    let original = desktop.current_images().unwrap().rgb.id();
    let rendered = render(&mut desktop, Vec::new());
    let before = viewport(&rendered);
    assert!(rendered.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Text(text)
            if text.galley.text() == "Imported.dng · Negative" && (text.pos.x - before.left()).abs() <= 1.0)
    }));
    render(&mut desktop, click(&rendered, "Repairs"));
    assert!(!desktop.studio.repairs);
    render(&mut desktop, click(&rendered, "After ICE"));
    let hybrid = IceReview::Imported(Film::Negative, Mode::Hybrid, None);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::ReviewIce(path, mode, _) if path == master && mode == hybrid)
    );

    let mut scan = nkscan::scan::hdri::Scan {
        dimensions: (size[0] as u32, size[1] as u32),
        dpi: 4000,
        rgb: [32000, 40000, 35000].map(|v| vec![v; size[0] * size[1]]),
        ir: vec![49000; size[0] * size[1]],
        metadata: None,
    };
    results
        .send(scanner::Event::ReviewedIce(
            master.clone(),
            preview::Rgb {
                changes: Mode::Hybrid
                    .process(&mut scan, Film::Negative, true)
                    .unwrap(),
                image: egui::ColorImage::filled(size, Color32::RED),
                positive: None,
            },
            hybrid,
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Hybrid ICE preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let corrected = desktop.current_images().unwrap().rgb.id();
    assert_ne!(corrected, original);
    let rendered = render(&mut desktop, Vec::new());
    render(&mut desktop, click(&rendered, "Repairs"));
    let overlay = render(&mut desktop, Vec::new());
    assert!(visible_label(&overlay, "All changes").is_some());
    render(&mut desktop, click(&overlay, "Repairs"));
    assert!(visible_label(&render(&mut desktop, Vec::new()), "All changes").is_none());
    assert!(commands.try_recv().is_err());
    render(&mut desktop, click(&rendered, "Fine"));
    let review = desktop.review.as_ref().unwrap();
    assert_eq!(
        review.current_hdri_settings().unwrap().ice,
        Some(Mode::Fine)
    );
    assert!(!review.before_ice);
    assert_eq!(desktop.current_images().unwrap().rgb.id(), corrected);
    let fine = IceReview::Imported(Film::Negative, Mode::Fine, None);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::ReviewIce(path, mode, _) if path == master && mode == fine)
    );
    let rendered = render(&mut desktop, Vec::new());
    render(&mut desktop, click(&rendered, "Stop"));
    assert!(desktop.worker.cancel.load(Ordering::Relaxed));
    results
        .send(scanner::Event::Done("Stopped".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let stopped = render(&mut desktop, Vec::new());
    assert!(!desktop.busy);
    assert!(commands.try_recv().is_err());
    assert_eq!(desktop.current_images().unwrap().rgb.id(), corrected);
    assert!(desktop.status.starts_with("ICE preview stopped."));

    render(&mut desktop, click(&stopped, "After ICE"));
    assert!(
        matches!(commands.try_recv().unwrap(), Command::ReviewIce(path, mode, _) if path == master && mode == fine)
    );
    results
        .send(scanner::Event::ReviewedIce(
            master.clone(),
            preview::Rgb {
                changes: None,
                image: egui::ColorImage::filled(size, Color32::GREEN),
                positive: None,
            },
            fine,
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Fine ICE preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    assert_eq!(
        desktop.current_images().unwrap().preview_ice,
        Some(Mode::Fine)
    );
    desktop.open_review_scan(1, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    open(&mut desktop, tiff, ScanFormat::Tiff);
    let rendered = render(&mut desktop, Vec::new());
    assert_eq!(viewport(&rendered), before);
    assert!(
        desktop
            .review
            .as_ref()
            .unwrap()
            .current_hdri_settings()
            .is_none()
    );
    render(&mut desktop, click(&rendered, "After ICE"));
    assert!(
        commands.try_recv().is_err(),
        "an ordinary TIFF has no infrared to compare"
    );
    desktop.open_review_scan(2, false);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::OpenScan { .. }
    ));
    open(&mut desktop, nkscan_master, ScanFormat::NkscanDng);
    let rendered = render(&mut desktop, Vec::new());
    assert_eq!(viewport(&rendered), before);
    render(&mut desktop, click(&rendered, "Export HDRi to TIFF…"));
    let menu = render(&mut desktop, Vec::new());
    assert!(menu.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Text(text)
            if text.galley.text() == "Film type set for 1 of 2 HDRi scans" && shape.clip_rect.contains(text.pos))
    }));
    desktop.open_review_scan(3, false);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path, .. } if path == slide)
    );
    open(&mut desktop, slide.clone(), ScanFormat::SilverFastDng);
    assert!(
        desktop
            .review
            .as_ref()
            .unwrap()
            .current_hdri_settings()
            .is_none()
    );
    let review = desktop.review.as_mut().unwrap();
    review.hdri_settings.insert(
        slide,
        HdriSettings {
            film: Film::Positive,
            ice: Some(Mode::Normal),
        },
    );
    assert!(matches!(
        review.ice_preview(),
        Some(IceReview::Imported(Film::Positive, Mode::Normal, None))
    ));
    assert_eq!(
        review.hdri_settings[&master],
        HdriSettings {
            film: Film::Negative,
            ice: Some(Mode::Fine)
        }
    );
}

#[test]
fn navigator_keeps_the_grab_offset_and_captures_the_drag() {
    let ctx = egui::Context::default();
    let canvas = Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
    let thumbnail = Rect::from_min_size(pos2(440.0, 280.0), vec2(140.0, 100.0));
    let visible = Rect::from_center_size(thumbnail.center(), vec2(60.0, 40.0));
    let mut grab = None;
    let mut frame = |events| {
        let mut target = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                let preview = ui.interact(
                    canvas,
                    ui.scope_id().with("preview"),
                    Sense::click_and_drag(),
                );
                let navigator = ui.interact(
                    thumbnail,
                    ui.scope_id().with("navigator"),
                    Sense::click_and_drag(),
                );
                target = navigator_target(&navigator, visible, &mut grab);
                assert!(!preview.is_pointer_button_down_on());
                assert!(!preview.clicked() && !preview.dragged() && !preview.drag_stopped());
            },
        );
        output.textures_delta.clear();
        target
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let origin = visible.center() + vec2(15.0, -7.0);
    frame(vec![Event::PointerMoved(origin)]);
    assert_eq!(frame(vec![button(origin, true)]), Some(visible.center()));
    assert_eq!(
        frame(vec![Event::PointerMoved(origin + vec2(1.0, 0.0))]),
        Some(visible.center() + vec2(1.0, 0.0)),
    );
    let edge = thumbnail.min - vec2(5.0, 5.0);
    assert_eq!(
        frame(vec![Event::PointerMoved(edge)]),
        Some(edge - (origin - visible.center())),
    );
    let released = edge - vec2(2.0, 2.0);
    assert_eq!(
        frame(vec![Event::PointerMoved(released), button(released, false)]),
        Some(released - (origin - visible.center())),
    );
    let jump = thumbnail.max - vec2(5.0, 5.0);
    assert_eq!(
        frame(vec![
            Event::PointerMoved(jump),
            button(jump, true),
            button(jump, false)
        ]),
        Some(jump),
    );
    let quick_release = thumbnail.min + vec2(8.0, 8.0);
    assert_eq!(
        frame(vec![
            Event::PointerMoved(origin),
            button(origin, true),
            Event::PointerMoved(quick_release),
            button(quick_release, false)
        ]),
        Some(quick_release - (origin - visible.center())),
    );
}

#[test]
fn infrared_tiff_review_copies_settings_and_keeps_each_scans_resolution() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    let paths = ["Roll/1.tif", "Roll/2.tif", "Roll/3.tif", "Other/4.tif"].map(PathBuf::from);
    desktop.review_scans(paths.to_vec());
    assert!(matches!(commands.try_recv(), Ok(Command::OpenScan { .. })));
    use tiff::{
        encoder::{Rational, TiffEncoder, colortype},
        tags::{ResolutionUnit, Tag},
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("1.tif");
    let mut encoder = TiffEncoder::new(std::fs::File::create(&source).unwrap()).unwrap();
    let mut image = encoder.new_image::<colortype::RGBA16>(96, 64).unwrap();
    image
        .encoder()
        .write_tag(Tag::Software, "VueScan 9")
        .unwrap();
    image.resolution(ResolutionUnit::Inch, Rational { n: 4000, d: 1 });
    image.write_data(&vec![30000; 96 * 64 * 4]).unwrap();
    let scan = preview::open_scan(&source).unwrap();
    let version = scan.scan_version.unwrap();
    let inputs = paths
        .iter()
        .cloned()
        .zip(
            [Some(4000), Some(2000), None, None]
                .map(|dpi| preview::raw_tiff::Input { version, dpi }),
        )
        .collect();
    results
        .send(scanner::Event::HdriSelection(paths.to_vec(), inputs))
        .unwrap();
    results
        .send(scanner::Event::Opened(paths[0].clone(), scan))
        .unwrap();
    results.send(scanner::Event::Done("Opened".into())).unwrap();
    desktop.handle_events(&ctx);
    desktop.next_discovery = None;
    let render =
        |app: &mut Desktop, events| render_window(&ctx, app, vec2(850., 620.), None, events);
    let press = |app: &mut Desktop, label: &str| {
        let frame = render(app, vec![]);
        let pos = visible_label(&frame, label)
            .unwrap_or_else(|| panic!("Missing {label}"))
            .center();
        render(app, click_at(pos));
    };
    render(&mut desktop, vec![]);
    press(&mut desktop, "After ICE");
    assert!(commands.try_recv().is_err());
    assert!(
        desktop
            .review
            .as_ref()
            .unwrap()
            .current_hdri_settings()
            .is_none()
    );
    press(&mut desktop, "Negative");
    press(&mut desktop, "Silver B&W");
    assert!(desktop.review.as_ref().unwrap().ice_preview().is_none());
    press(&mut desktop, "Slide");
    press(&mut desktop, "Kodachrome");
    assert!(desktop.review.as_ref().unwrap().ice_preview().is_none());
    press(&mut desktop, "Kodachrome");
    assert!(visible_label(&render(&mut desktop, vec![]), "Hybrid").is_none());
    assert!(visible_label(&render(&mut desktop, vec![]), "Repairs").is_some());
    press(&mut desktop, "Fine");
    press(&mut desktop, "Export TIFF copies…");
    press(&mut desktop, "Apply to remaining TIFFs in this folder");
    let frame = render(&mut desktop, vec![]);
    assert!(visible_label(&frame, "3 of 4 scans ready").is_some());
    let review = desktop.review.as_ref().unwrap();
    assert_eq!(review.hdri_settings.len(), 3);
    assert_eq!(review.hdri_settings[&paths[1]].ice(), Some(Mode::Fine));
    assert_eq!(review.tiff_inputs[&paths[1]].dpi, Some(2000));
    assert_eq!(review.tiff_inputs[&paths[2]].dpi, Some(4000));
    assert!(review.tiff_inputs[&paths[3]].dpi.is_none());
    press(&mut desktop, "Export TIFF copies…");
    press(&mut desktop, "After ICE");
    let Ok(Command::ReviewIce(path, mode, _)) = commands.try_recv() else {
        panic!("No ICE preview requested");
    };
    assert_eq!(path, paths[0]);
    assert!(matches!(
        mode,
        IceReview::Imported(Film::Positive, Mode::Fine, Some(4000))
    ));
}

#[test]
fn choosing_hybrid_for_a_batch_keeps_the_current_preview_setting() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let source = app.studio.open_sample().unwrap();
    let scan = preview::open_scan(&source).unwrap();
    let previous = scan.nkscan_ice;
    let paths = vec![source.clone(), source.with_file_name("Second.dng")];
    let (events, commands) = replace_worker_channels(&mut app);
    app.review_scans(paths.clone());
    assert!(matches!(commands.try_recv(), Ok(Command::OpenScan { .. })));
    events
        .send(scanner::Event::ArchiveSelection(paths))
        .unwrap();
    events.send(scanner::Event::Opened(source, scan)).unwrap();
    events.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    let mut time = 0.;
    let mut render = |app: &mut Desktop, events| {
        time += 0.1;
        render_window(&ctx, app, vec2(980., 720.), Some(time), events)
    };
    render(&mut app, vec![]);
    let toolbar = render(&mut app, vec![]);
    let button = visible_label(&toolbar, "Export TIFFs…").unwrap();
    render(&mut app, click_at(button.center()));
    render(&mut app, vec![]);
    let menu = render(&mut app, vec![]);
    let batch = visible_label(&menu, "Batch ICE").unwrap();
    // Both the toolbar and the menu offer Hybrid.
    let hybrid = menu
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::epaint::Shape::Text(t) = &shape.shape else {
                return None;
            };
            let rect = t.galley.rect.translate(t.pos.to_vec2());
            (t.galley.text() == "Hybrid" && rect.y_range().contains(batch.center().y))
                .then_some(rect)
        })
        .unwrap();
    render(&mut app, click_at(hybrid.center()));
    let review = app.review.as_ref().unwrap();
    assert_eq!(review.batch_ice, Mode::Hybrid);
    assert_eq!(review.opened.as_ref().unwrap().nkscan_ice, previous);
    assert!(commands.try_recv().is_err());
}
