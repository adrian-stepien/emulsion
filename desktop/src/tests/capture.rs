use super::*;

#[test]
fn streak_warning_only_appears_for_repeated_lines_and_never_moves_the_scanner() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![PathBuf::from("offline.dng")]);
    let (send, commands) = replace_worker_channels(&mut app);
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..6).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    let size = vec2(850., 620.);
    let first = render_window(&ctx, &mut app, size, None, vec![]);
    assert!(visible_label(&first, "Recurring streak").is_none());
    for i in 0..6 {
        let mut g = vec![12000 + i as u16; 1536 * 1024];
        g[400 * 1536..401 * 1536].fill(11000);
        let image = nkscan::protocol::decode::Image {
            colors: vec![&g, &g, &g],
            ir: &[],
            stride: 1536,
            cols: 1536,
            rows: 1024,
            bits: 16,
        };
        let report = streaks::analyse(&image, 4000, Film::Negative).unwrap();
        send.send(scanner::Event::ScanRows(i, report)).unwrap();
        app.handle_events(&ctx);
        let output = render_window(&ctx, &mut app, size, None, vec![]);
        assert_eq!(visible_label(&output, "Recurring streak").is_some(), i == 5);
    }
    let path = PathBuf::from("frame.dng");
    app.frames[0].master = Some(path.clone());
    app.viewed_master = Some(path);
    app.master_images = Some(Images::new(
        &ctx,
        "master",
        preview::Planes {
            histogram: None,
            rgb: egui::ColorImage::filled([1536, 1024], Color32::BROWN),
            positive: None,
            ir: None,
        },
        Some(4000),
    ));
    let output = render_window(&ctx, &mut app, size, None, vec![]);
    let inspect = visible_label(&output, "Inspect streak").unwrap();
    render_window(&ctx, &mut app, size, None, click_at(inspect.center()));
    assert!(app.actual_pixels);
    assert!((app.pan.y * ctx.pixels_per_point() - (512. - 400.5)).abs() < 0.01);
    assert!(commands.try_recv().is_err());
}

#[test]
fn long_exposure_sweeps_over_the_base_and_only_the_merge_stays_in_the_strip() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, Vec::new());
    let (send, _commands) = replace_worker_channels(&mut app);
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: vec![unmeasured_frame()],
    })
    .unwrap();
    app.handle_events(&ctx);
    app.busy = true;
    app.film = Film::Positive;
    let draw = |app: &mut Desktop, source, left: usize, end: usize, color| {
        let slice = |c| egui::ColorImage::filled([end - left, 26], c);
        send.send(scanner::Event::Capturing {
            source,
            dpi: 4000,
            patch: preview::LivePatch {
                planes: preview::Planes {
                    histogram: None,
                    rgb: slice(color),
                    positive: None,
                    ir: (!matches!(source, LiveSource::Long(_, _))).then(|| slice(Color32::GRAY)),
                },
                width: 40,
                left,
                decoded: end,
                total: 40,
            },
        })
        .unwrap();
        app.handle_events(&ctx);
        let out = render_window(&ctx, app, vec2(1160., 800.), None, vec![]);
        let id = app.live_capture.as_ref().unwrap().image.id();
        let viewer = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::epaint::Shape::Mesh(m)
                    if m.texture_id == id && m.calc_bounds().height() > 100. =>
                {
                    Some(m.calc_bounds())
                }
                _ => None,
            })
            .unwrap();
        let line = out.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::LineSegment { points, stroke } if stroke.color == VIEWPORT_RED => {
                Some(points[0].x)
            }
            _ => None,
        });
        if end == 40 {
            assert!(line.is_none());
        } else {
            let x = viewer.left() + viewer.width() * end as f32 / 40.;
            assert!((line.unwrap() - x).abs() < 0.1);
        }
        (out, id)
    };
    use nkscan::scan::hdri::ExposureStep;
    for (step, save) in [
        (
            ExposureStep::Two,
            scanner::Event::Archived(0, "test.dng".into()),
        ),
        (
            ExposureStep::One,
            scanner::Event::Saved(0, "other.tiff".into()),
        ),
    ] {
        send.send(scanner::Event::ScanStarted(0)).unwrap();
        let (out, base) = draw(&mut app, LiveSource::Base(0), 0, 40, Color32::BROWN);
        assert!(visible_label(&out, "Pass 1 of 2 · Base · RGB · 4000 dpi · 100%").is_some());
        let (out, long) = draw(&mut app, LiveSource::Long(0, step), 0, 10, Color32::WHITE);
        assert_eq!(base, long, "unread columns must still show the base");
        assert!(app.live_capture.as_ref().unwrap().ir.is_none());
        assert!(
            visible_label(
                &out,
                &format!("Pass 2 of 2 · {} · RGB · 4000 dpi · 25%", step.label())
            )
            .is_some()
        );
        draw(&mut app, LiveSource::Long(0, step), 10, 30, Color32::WHITE);
        draw(&mut app, LiveSource::Long(0, step), 30, 40, Color32::WHITE);
        let (out, merged) = draw(&mut app, LiveSource::Merged(0), 0, 40, Color32::BLUE);
        assert_ne!(long, merged);
        assert!(app.live_capture.as_ref().unwrap().ir.is_some());
        assert!(visible_label(&out, "Merged · RGB · 4000 dpi").is_some());
        send.send(save).unwrap();
        app.handle_events(&ctx);
        assert_eq!(app.frames[0].capture.as_ref().unwrap().image.id(), merged);
    }
}

#[test]
fn preview_streams_the_selected_channel_and_resets_on_each_exposure() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, events) = std::sync::mpsc::channel();
    desktop.worker.events = events;
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: vec![unmeasured_frame()],
    })
    .unwrap();
    desktop.handle_events(&ctx);
    desktop.busy = true;
    desktop.film = Film::Negative;
    desktop.positive_preview = true;
    desktop.show_ir = true;
    let draw = |desktop: &mut Desktop| {
        desktop.handle_events(&ctx);
        render_window(&ctx, desktop, vec2(1160.0, 800.0), None, vec![])
    };
    let start = |pass| {
        let slice = |colour| egui::ColorImage::filled([10, 26], colour);
        send.send(scanner::Event::Capturing {
            source: LiveSource::Preview { index: 0, pass },
            dpi: 500,
            patch: preview::LivePatch {
                planes: preview::Planes {
                    histogram: None,
                    rgb: slice(Color32::BROWN),
                    ir: Some(slice(Color32::GRAY)),
                    positive: Some(slice(Color32::BLUE)),
                },
                width: 40,
                left: 0,
                decoded: 10,
                total: 40,
            },
        })
        .unwrap();
    };
    let painted = |output: &egui::FullOutput, texture| {
        output.shapes.iter().any(|shape|
        matches!(&shape.shape, egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == texture))
    };
    desktop.status = "Previewing frame 1".into();
    send.send(scanner::Event::Activity(Some("Adapter moving")))
        .unwrap();
    assert!(visible_label(&draw(&mut desktop), "Previewing frame 1 · Adapter moving").is_some());
    send.send(scanner::Event::Activity(None)).unwrap();
    assert!(visible_label(&draw(&mut desktop), "Previewing frame 1").is_some());
    start(1);
    let output = draw(&mut desktop);
    let pass = desktop.live_capture.as_ref().unwrap();
    let infrared = pass.ir.as_ref().unwrap().id();
    let positive = pass.positive.as_ref().unwrap().id();
    assert!(painted(&output, infrared) && !painted(&output, positive));
    assert!(visible_label(&output, "Live infrared · 500 dpi preview · pass 1 · 25%").is_some());
    desktop.show_ir = false;
    let output = draw(&mut desktop);
    assert!(painted(&output, positive) && !painted(&output, infrared));
    start(2);
    let output = draw(&mut desktop);
    assert!(!painted(&output, positive));
    assert!(visible_label(&output, "Live positive · 500 dpi preview · pass 2 · 25%").is_some());
    send.send(scanner::Event::Done("Stopped".into())).unwrap();
    draw(&mut desktop);
    assert!(desktop.live_capture.is_none() && desktop.positive_preview);

    for focused in [Focused::NotReached, Focused::Yes] {
        send.send(scanner::Event::CaptureFocus(
            0,
            focused,
            Some(190),
            FocusMode::Auto,
        ))
        .unwrap();
        let output = draw(&mut desktop);
        assert_eq!(
            visible_label(&output, "Check focus").is_some(),
            focused == Focused::NotReached
        );
    }
}

#[test]
fn retrying_tiff_from_the_strip_does_not_change_the_scan_queue() {
    use scanner::Event;

    for continuous in [true, false] {
        let ctx = egui::Context::default();
        let mut desktop = Desktop::new(&ctx, Vec::new());
        let (report, commands) = replace_worker_channels(&mut desktop);
        let frames = (0..6)
            .map(|i| scanner::FrameInfo {
                feed_start: None,
                thumbnail: None,
                bounds: continuous.then(|| {
                    Rect::from_min_max(pos2(i as f32 / 6.0, 0.0), pos2((i + 1) as f32 / 6.0, 1.0))
                }),
                offsets: None,
                offset_step: 1,
                isolated: false,
            })
            .collect();
        let strip = continuous.then(|| egui::ColorImage::filled([900, 100], Color32::BROWN));
        let master = PathBuf::from("originals/roll_2.dng");
        for event in [
            Event::Filmstrip {
                image: strip,
                frames,
            },
            Event::Saved(0, "originals/roll_1.tiff".into()),
            Event::Archived(1, master.clone()),
            Event::FrameProblem(1, FrameProblem::Failed("TIFF already exists".into())),
            Event::FrameProblem(
                2,
                FrameProblem::Failed("Scanner lost contact with film".into()),
            ),
            Event::FrameProblem(3, FrameProblem::Stopped),
            Event::Done("Ready".into()),
        ] {
            report.send(event).unwrap();
        }
        desktop.handle_events(&ctx);
        desktop.frames[1].queued = false;
        desktop.active = 4;
        desktop.folder = Some("new-scans".into());
        let queue = desktop
            .frames
            .iter()
            .map(|frame| frame.queued)
            .collect::<Vec<_>>();
        let mut time = 0.0;
        let mut render = |desktop: &mut Desktop, events| {
            time += 0.02;
            render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
        };
        let label = |rendered: &egui::FullOutput, name| {
            rendered.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == name => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    shape.clip_rect.contains_rect(rect).then_some(rect)
                }
                _ => None,
            })
        };
        render(&mut desktop, vec![]);
        let output = render(&mut desktop, vec![]);
        let statuses = ["Saved", "Retry TIFF", "Scan failed", "Stopped"].map(|name| {
            label(&output, name)
                .unwrap_or_else(|| panic!("missing {name} with continuous={continuous}"))
        });
        assert!(
            statuses
                .windows(2)
                .all(|pair| pair[0].right() < pair[1].left())
        );
        let pos = statuses[1].center();
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        render(
            &mut desktop,
            vec![egui::Event::PointerMoved(pos), pointer(true)],
        );
        let exporting = render(&mut desktop, vec![pointer(false)]);
        assert!(label(&exporting, "TIFF folder · originals").is_some());
        assert!(label(&exporting, "TIFF · roll_2.tiff").is_some());
        assert!(label(&exporting, "new-scans").is_none());
        assert!(matches!(commands.try_recv().unwrap(),
            Command::ResumeTiffs(jobs) if jobs == [(1, master.clone())]
        ));
        assert_eq!(desktop.active, 4);
        assert!(desktop.frames.iter().map(|frame| frame.queued).eq(queue));
        assert!(commands.try_recv().is_err());

        report
            .send(Event::Saved(1, master.with_extension("tiff")))
            .unwrap();
        report.send(Event::Done("TIFF saved".into())).unwrap();
        desktop.handle_events(&ctx);
        assert!(desktop.frames[1].problem.is_none());
        assert!(!desktop.frames[1].awaiting_tiff());
        let output = render(&mut desktop, vec![]);
        assert!(label(&output, "Retry TIFF").is_none());
        assert!(label(&output, "new-scans").is_some());
        let mut click_at = |desktop: &mut Desktop, pos| {
            let pointer = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            render(desktop, vec![egui::Event::PointerMoved(pos), pointer(true)]);
            render(desktop, vec![pointer(false)]);
            render(desktop, vec![])
        };
        let output = click_at(&mut desktop, label(&output, "Frame 1").unwrap().center());
        assert!(!desktop.frames[0].queued);
        let output = click_at(&mut desktop, label(&output, "Queue all").unwrap().center());
        assert!(!desktop.frames[0].queued && !desktop.frames[1].queued);
        let menu = click_at(&mut desktop, label(&output, "Saved").unwrap().center());
        let rescan = label(&menu, "Queue rescan").unwrap_or_else(|| {
            panic!("missing rescan menu with continuous={continuous}");
        });
        let output = click_at(&mut desktop, rescan.center());
        assert!(desktop.frames[0].queued);
        assert_eq!(
            desktop.frames[0].saved_output(),
            Some(Path::new("originals/roll_1.tiff"))
        );
        click_at(
            &mut desktop,
            label(&output, "Clear queue").unwrap().center(),
        );
        assert!(!desktop.frames[0].queued);
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn browsing_a_batch_and_queueing_one_frame_use_the_visible_controls() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (report, commands) = replace_worker_channels(&mut desktop);
    let folder = tempfile::tempdir().unwrap();
    desktop.folder = Some(folder.path().into());
    report
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: (0..4).map(|_| unmeasured_frame()).collect(),
        })
        .unwrap();
    report.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);
    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 0.05;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    render(&mut desktop, vec![]);
    let strip = render(&mut desktop, vec![]);
    let tile = |view: &egui::FullOutput, name| {
        let label = visible_label(view, name).unwrap();
        pos2(label.center().x, label.top() - 32.0)
    };
    render(&mut desktop, click_at(tile(&strip, "Frame 3")));
    let view = render(&mut desktop, vec![]);
    let only = visible_label(&view, "Queue only frame 3").unwrap();
    render(&mut desktop, click_at(only.center()));
    assert!(
        desktop
            .frames
            .iter()
            .map(|f| f.queued)
            .eq([false, false, true, false])
    );
    assert!(commands.try_recv().is_err());

    desktop.frames[1].queued = true;
    desktop.frames[2].master = Some(folder.path().join("old.dng"));
    desktop.frames[2].saved = Some(folder.path().join("old.tiff"));
    desktop.scan_queue();
    assert!(matches!(commands.try_recv(), Ok(Command::Scan { jobs, .. })
        if jobs.iter().map(|j| j.index).eq([1, 2])));
    let saved = folder.path().join("new.dng");
    for event in [
        scanner::Event::ScanStarted(1),
        scanner::Event::Archived(1, saved.clone()),
        scanner::Event::Saved(1, saved.with_extension("tiff")),
        scanner::Event::ScanStarted(2),
    ] {
        report.send(event).unwrap();
    }
    desktop.handle_events(&ctx);
    assert_eq!(desktop.active, 2);
    let view = render(&mut desktop, vec![]);
    assert!(
        visible_label(
            &view,
            &format!(
                "1 of 2 saved · {}",
                desktop.batch.as_ref().unwrap().elapsed()
            )
        )
        .is_some()
    );
    render(&mut desktop, click_at(tile(&view, "Frame 2")));
    assert!(!desktop.follow_scan);
    assert_eq!(desktop.viewed_master.as_ref(), Some(&saved));
    let view = render(&mut desktop, vec![]);
    let follow = visible_label(&view, "Follow live scan").unwrap();
    render(&mut desktop, click_at(follow.center()));
    assert!(desktop.follow_scan);
    assert_eq!(desktop.active, 2);
    assert!(
        desktop.viewed_master.is_none(),
        "a rescan should show the live pass"
    );
    assert!(commands.try_recv().is_err());

    report.send(scanner::Event::Done("Stopped".into())).unwrap();
    desktop.handle_events(&ctx);
    assert!(desktop.status.starts_with("Stopped · 1 of 2 saved in "));
    assert!(desktop.batch.is_none());
    assert!(desktop.frames[2].queued);
}

#[test]
fn a_focus_check_uses_only_the_latest_click_while_busy() {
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
                    rgb: egui::ColorImage::filled([160, 110], Color32::BROWN),
                    positive: None,
                    ir: None,
                },
                before_ice: None,
            },
            Focused::Yes,
            Some(190),
        ))
        .unwrap();
    results
        .send(scanner::Event::Done("Preview ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.tool = Tool::Focus;
    desktop.focus_window = true;

    let render = |desktop: &mut Desktop, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                desktop.handle_events(ui.ctx());
                eframe::App::ui(desktop, ui, &mut eframe::Frame::_new_kittest());
            },
        );
        output.textures_delta.clear();
        output
    };
    let texture = desktop.frames[0].image.as_ref().unwrap().rgb.id();
    let output = render(&mut desktop, Vec::new());
    let picture = output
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
        .expect("the main preview");
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click = |desktop: &mut Desktop, x, y| {
        let pos = position(picture, [x, y]);
        render(
            desktop,
            vec![egui::Event::PointerMoved(pos), button(pos, true)],
        );
        render(desktop, vec![button(pos, false)]);
    };
    click(&mut desktop, 0.25, 0.45);
    let Command::CheckFocus(first) = commands.try_recv().unwrap() else {
        panic!("expected a focus check");
    };
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    render(&mut desktop, Vec::new());
    render(
        &mut desktop,
        vec![key(egui::Key::ArrowRight), key(egui::Key::ArrowDown)],
    );
    let [x, y] = desktop.frames[0].focus.unwrap();
    let [first_x, first_y] = first.focus.unwrap();
    assert!((x - first_x - 0.01).abs() < 0.0001);
    assert!((y - first_y - 0.01).abs() < 0.0001);
    assert!(desktop.pending_focus.is_none());
    render(&mut desktop, vec![key(egui::Key::Enter)]);
    assert_eq!(desktop.pending_focus.as_ref().unwrap().focus, Some([x, y]));
    click(&mut desktop, 0.50, 0.45);
    click(&mut desktop, 0.75, 0.45);
    let latest = desktop.frames[0].focus;
    assert!((latest.unwrap()[0] - 0.75).abs() < 0.01);
    assert!(commands.try_recv().is_err());

    let checked = |job: &Job, lens| scanner::Event::FocusChecked {
        index: job.index,
        detail: scanner::FocusDetail {
            image: egui::ColorImage::filled([384, 384], Color32::BROWN),
            target: job.focus,
            mode: job.settings.focus_mode,
            point: [0.5, 0.5],
            dpi: 4000,
            focused: Focused::Yes,
            position: Some(lens),
        },
    };
    results.send(checked(&first, 195)).unwrap();
    results
        .send(scanner::Event::Done("Focus checked".into()))
        .unwrap();
    render(&mut desktop, Vec::new());
    assert!(desktop.frames[0].detail.is_none());
    assert!(desktop.frames[0].lens.is_none());
    let Command::CheckFocus(last) = commands.try_recv().unwrap() else {
        panic!("expected the replacement focus check");
    };
    assert_eq!(last.focus, latest);
    assert!(commands.try_recv().is_err());

    click(&mut desktop, 0.75, 0.45);
    results.send(checked(&last, 188)).unwrap();
    results
        .send(scanner::Event::Done("Focus checked".into()))
        .unwrap();
    render(&mut desktop, Vec::new());
    assert!(!desktop.busy);
    assert_eq!(desktop.frames[0].detail.as_ref().unwrap().target, latest);
    assert_eq!(desktop.frames[0].lens.unwrap().1, Some(188));
    assert!(
        commands.try_recv().is_err(),
        "the same point already has a patch"
    );

    for (row, control) in [(0.60, "Stop"), (0.65, "Done")] {
        click(&mut desktop, 0.25, row);
        assert!(matches!(commands.try_recv(), Ok(Command::CheckFocus(_))));
        click(&mut desktop, 0.75, row);
        assert!(desktop.pending_focus.is_some());
        let output = render(&mut desktop, Vec::new());
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == control => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap();
        render(
            &mut desktop,
            vec![egui::Event::PointerMoved(pos), button(pos, true)],
        );
        results
            .send(scanner::Event::Done("Focus checked".into()))
            .unwrap();
        render(&mut desktop, vec![button(pos, false)]);
        assert!(desktop.pending_focus.is_none());
        assert!(
            commands.try_recv().is_err(),
            "{control} cancels the next check"
        );
    }
}
