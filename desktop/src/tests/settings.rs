use super::*;

#[test]
fn a_new_strip_returns_to_the_overview_with_the_same_roll_settings() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, events) = std::sync::mpsc::channel();
    desktop.worker.events = events;
    let filmstrip = || scanner::Event::Filmstrip {
        image: None,
        frames: vec![unmeasured_frame()],
    };
    desktop.roll_settings.dpi = 2000;
    desktop.lock_exposure = true;
    for strip_removed_first in [false, true] {
        send.send(filmstrip()).unwrap();
        desktop.handle_events(&ctx);
        desktop.tool = Tool::Focus;
        desktop.focus_window = true;
        desktop.edit_frame = true;
        desktop.zoom = 3.0;
        desktop.frames[0].queued = false;
        desktop.frames[0].set_focus_point(Some([0.25, 0.35]));
        desktop.pending_focus = Some(desktop.frames[0].job(0));
        if strip_removed_first {
            send.send(scanner::Event::StripCleared).unwrap();
            desktop.handle_events(&ctx);
            assert!(desktop.frames.is_empty());
            assert!(!desktop.focus_window);
            assert!(desktop.pending_focus.is_none());
        }
        send.send(filmstrip()).unwrap();
        desktop.handle_events(&ctx);
        assert!(desktop.tool == Tool::View);
        assert!(!desktop.focus_window);
        assert!(desktop.pending_focus.is_none());
        assert!(!desktop.edit_frame);
        assert_eq!(desktop.zoom, 1.0);
        assert!(desktop.lock_exposure);
        let frame = &desktop.frames[0];
        assert!(frame.queued);
        assert!(frame.focus.is_none());
        assert_eq!(frame.settings.dpi, 2000);
    }
}

#[test]
fn reviewing_a_roll_preserves_the_loaded_strip_and_scan_destination() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec!["offline.dng".into()]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.eject_media = Some("strip");
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..6).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    app.close_review();
    app.active = 3;
    app.frames[1].queued = false;
    let dest = tempfile::tempdir().unwrap();
    app.folder = Some(dest.path().to_owned());
    app.number_from = "23".into();
    let size = vec2(850., 620.);
    render_window(&ctx, &mut app, size, None, vec![]);
    let window = render_window(&ctx, &mut app, size, None, vec![]);
    assert!(visible_label(&window, "Open roll…").is_some());

    let other = tempfile::tempdir().unwrap();
    roll::prepare(other.path(), Output::MasterAndTiff, roll::Layout::Split).unwrap();
    let two = other.path().join("DNG/Frame_2.dng");
    let ten = other.path().join("DNG/Frame_10.dng");
    for file in [&ten, &two, &roll::tiff_path(&two)] {
        std::fs::write(file, []).unwrap();
    }
    app.review_scans(vec![other.path().to_owned()]);
    assert!(
        matches!(commands.try_recv().unwrap(), Command::OpenScan { path, selection }
        if path == two && selection == [two, ten])
    );
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    app.close_review();
    assert_eq!(app.folder.as_deref(), Some(dest.path()));
    assert_eq!(app.number_from, "23");
    assert_eq!(app.active, 3);
    assert_eq!(
        app.frames.iter().map(|f| f.queued).collect::<Vec<_>>(),
        [true, false, true, true, true, true]
    );
    assert!(commands.try_recv().is_err());
}

#[test]
fn new_roll_applies_the_draft_without_replacing_the_current_strip() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, commands) = replace_worker_channels(&mut desktop);
    desktop.connected = Some(ScannerInfo::example());
    desktop.lock_exposure = true;
    let old_dir = tempfile::tempdir().unwrap();
    let new_dir = tempfile::tempdir().unwrap();
    desktop.folder = Some(old_dir.path().to_owned());
    desktop.prefix = "roll-a".into();
    desktop.number_from = "23".into();
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..2).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);
    desktop.frames[1].master = Some(old_dir.path().join("roll-a_2.dng"));
    desktop.frames[1].queued = false;

    let mut time = 0.0;
    let mut draw = |desktop: &mut Desktop, events| {
        time += 0.02;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    let label = |rendered: &egui::FullOutput, name| {
        rendered
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == name => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let mut click = |desktop: &mut Desktop, name| {
        draw(desktop, vec![]);
        let pos = label(&draw(desktop, vec![]), name);
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(desktop, vec![egui::Event::PointerMoved(pos), pointer(true)]);
        draw(desktop, vec![pointer(false)]);
    };

    click(&mut desktop, "New roll…");
    let draft = desktop.new_roll.as_mut().unwrap();
    assert!(draft.settings.lock_exposure);
    assert_eq!(draft.settings.prefix, "roll-a");
    draft.settings.prefix = "other/roll".into();
    click(&mut desktop, "Start roll");
    assert!(desktop.new_roll.is_some());
    assert!(commands.try_recv().is_err());
    click(&mut desktop, "Cancel");
    assert!(desktop.new_roll.is_none());
    assert_eq!(desktop.prefix, "roll-a");
    assert_eq!(desktop.number_from, "23");

    click(&mut desktop, "New roll…");
    let draft = desktop.new_roll.as_mut().unwrap();
    draft.settings.prefix = "roll-b".into();
    draft.folder = Some(new_dir.path().to_owned());
    click(&mut desktop, "TIFF only");
    click(&mut desktop, "Roll folder");
    click(&mut desktop, "1.0 · Linear");
    click(&mut desktop, "Start roll");
    assert!(matches!(commands.try_recv(), Ok(Command::StartNewRoll)));
    assert!(commands.try_recv().is_err());
    assert_eq!(desktop.frames.len(), 2);
    assert!(desktop.output == Output::TiffOnly);
    assert_eq!(desktop.layout, roll::Layout::Flat);
    assert_eq!(desktop.gamma, TiffGamma::Linear);
    assert_eq!(
        desktop.frames[1].master,
        Some(old_dir.path().join("roll-a_2.dng"))
    );
    assert!(desktop.lock_exposure);
    assert!(desktop.number_from.is_empty());
    send.send(scanner::Event::Done("New roll ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.scan_queue();
    assert!(
        matches!(commands.try_recv(), Ok(Command::Scan { folder, prefix, lock_exposure: true, jobs, layout: roll::Layout::Flat, output: Output::TiffOnly, gamma: TiffGamma::Linear, .. })
        if folder == new_dir.path() && prefix == "roll-b" && jobs.len() == 1 && jobs[0].index == 0)
    );
}

#[test]
fn strip_reset_warns_when_a_scan_queue_is_partly_complete() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, commands) = replace_worker_channels(&mut desktop);
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..2).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    desktop.handle_events(&ctx);
    assert!(!desktop.has_strip_work());

    desktop.frames[0].saved = Some(PathBuf::from("scan_1.tiff"));
    desktop.frames[0].queued = false;
    assert!(desktop.has_strip_work());
    desktop.request_strip_action(StripAction::Eject("strip"));
    assert!(matches!(
        desktop.confirm_strip_action.take(),
        Some(StripAction::Eject("strip"))
    ));
    assert!(commands.try_recv().is_err());
    desktop.request_strip_action(StripAction::Calibrate);
    assert!(matches!(
        desktop.confirm_strip_action.take(),
        Some(StripAction::Calibrate)
    ));
    assert!(commands.try_recv().is_err());

    desktop.frames[1].saved = Some(PathBuf::from("scan_2.tiff"));
    desktop.frames[1].queued = false;
    assert!(!desktop.has_strip_work());

    desktop.frames[0].queued = true;
    assert!(desktop.has_strip_work());

    let render = |desktop: &mut Desktop, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850.0, 620.0))),
                events,
                ..Default::default()
            },
            |ui| desktop.strip_confirmation(ui.ctx()),
        );
        output.textures_delta.clear();
        output
    };
    desktop.request_strip_action(StripAction::Eject("strip"));
    assert!(commands.try_recv().is_err());
    render(&mut desktop, vec![]);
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
    assert!(desktop.confirm_strip_action.is_none());
    assert!(desktop.frames[0].queued);
    assert!(commands.try_recv().is_err());

    desktop.request_strip_action(StripAction::Disconnect);
    let mut close = egui::RawInput::default();
    close
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let mut output = ctx.run_ui(close, |ui| {
        eframe::App::logic(&mut desktop, ui.ctx(), &mut eframe::Frame::_new_kittest());
    });
    output.textures_delta.clear();
    assert!(
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::CancelClose))
    );
    assert!(desktop.confirm_strip_action.is_none());
    assert!(desktop.frames[0].queued);
    assert!(commands.try_recv().is_err());

    desktop.request_strip_action(StripAction::Calibrate);
    render(&mut desktop, vec![]);
    let output = render(&mut desktop, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == "Calibrate" => {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        })
        .unwrap();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    render(&mut desktop, vec![button(false)]);
    assert!(matches!(commands.try_recv().unwrap(), Command::Calibrate));
    assert!(desktop.confirm_strip_action.is_none());
}

#[test]
fn saves_output_defaults_and_checks_the_folder_before_scanning() {
    let storage = tempfile::tempdir().unwrap();
    let output = storage.path().join("Scans");
    let prefs = storage.path().join("preferences/save.json");
    std::fs::create_dir(&output).unwrap();
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    desktop.load_save_preferences(Some(prefs.clone()));
    assert!(!prefs.exists());
    desktop.folder = Some(output.clone());
    desktop.output = Output::TiffOnly;
    desktop.prefix = "previous roll".into();
    desktop.remember_save_preferences();
    desktop.busy = false;
    desktop.show_save_details = true;
    let render = |desktop: &mut Desktop, events| {
        let mut drawn = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 500.0))),
                events,
                ..Default::default()
            },
            |ui| desktop.save_details(ui),
        );
        drawn.textures_delta.clear();
        drawn
    };
    render(&mut desktop, vec![]);
    let gamma = render(&mut desktop, vec![])
        .shapes
        .iter()
        .find_map(|shape| {
            if let egui::epaint::Shape::Text(text) = &shape.shape
                && text.galley.text() == "1.0 · Linear"
            {
                Some(text.pos + text.galley.rect.center().to_vec2())
            } else {
                None
            }
        })
        .unwrap();
    let click = |pressed| egui::Event::PointerButton {
        pos: gamma,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(gamma), click(true)],
    );
    render(&mut desktop, vec![click(false)]);
    assert!(SavePreferences::read(&prefs).unwrap().linear_tiff);

    let mut reopened = Desktop::new(&ctx, Vec::new());
    reopened.load_save_preferences(Some(prefs));
    assert_eq!(reopened.folder.as_deref(), Some(output.as_path()));
    assert!(reopened.output == Output::TiffOnly);
    assert_eq!(reopened.gamma, TiffGamma::Linear);
    assert_eq!(reopened.prefix, "Frame");
    assert!(!reopened.lock_exposure);

    let (report, commands) = replace_worker_channels(&mut reopened);
    report
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    report.send(scanner::Event::Done("Ready".into())).unwrap();
    reopened.handle_events(&ctx);

    let moved = storage.path().join("Scans moved");
    std::fs::rename(&output, &moved).unwrap();
    reopened.scan_queue();
    assert!(reopened.status.contains("Output folder is unavailable"));
    assert!(commands.try_recv().is_err());
    std::fs::rename(&moved, &output).unwrap();
    reopened.scan_queue();
    assert!(
        matches!(commands.try_recv().unwrap(), Command::Scan { folder, output: Output::TiffOnly, gamma: TiffGamma::Linear, .. }
            if folder == output)
    );
}

#[test]
fn two_line_switch_updates_the_queue_without_starting_a_scan() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![PathBuf::from("offline.dng")]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.can_scan_two_lines = true;
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..6).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    app.close_review();
    let draw = |app: &mut Desktop, time, events| {
        render_window(&ctx, app, vec2(1160., 800.), Some(time), events)
    };
    draw(&mut app, 0., vec![]);
    let first = draw(&mut app, 0.1, vec![]);
    for label in [
        "Multisampling",
        "1×",
        "2×",
        "4×",
        "8×",
        "16×",
        "Focus mode",
        "Autofocus",
        "Higher-resolution preview",
        "Reuse last scan exposure",
    ] {
        assert!(visible_label(&first, label).is_some(), "missing {label}");
    }
    let toggle = visible_label(&first, "Two-line readout").unwrap().center();
    assert!(app.roll_settings.two_line);
    assert!(app.frames.iter().all(|frame| frame.settings.two_line));
    draw(&mut app, 0.9, click_at(toggle));
    assert!(!app.roll_settings.two_line);
    assert!(app.frames.iter().all(|frame| !frame.settings.two_line));
    draw(&mut app, 1.5, click_at(toggle));
    assert!(app.roll_settings.two_line);
    assert!(app.frames.iter().all(|frame| frame.settings.two_line));
    assert!(commands.try_recv().is_err());
}

#[test]
fn multi_exposure_is_opt_in_for_slides_and_respects_frame_overrides() {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("save.json");
    let mut app = Desktop::new(&ctx, vec![PathBuf::from("offline.dng")]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.load_save_preferences(Some(path.clone()));
    app.connected = Some(ScannerInfo::example());
    app.can_multi_expose = true;
    app.can_scan_two_lines = true;
    app.apply_strip_action(StripAction::ChangeFilm(Film::Positive));
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..6).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    app.close_review();
    let toggle = "Dual exposure";
    for size in [vec2(850., 620.), vec2(1160., 800.), vec2(1600., 1100.)] {
        render_window(&ctx, &mut app, size, None, vec![]);
        let panel = render_window(&ctx, &mut app, size, None, vec![]);
        let rect = visible_label(&panel, toggle).unwrap();
        assert!(rect.top() > visible_label(&panel, "Focus mode").unwrap().bottom());
        assert!(
            rect.bottom()
                < visible_label(&panel, "Reuse last scan exposure")
                    .unwrap()
                    .top()
        );
    }
    let click = |app: &mut Desktop, label: &str| {
        let size = vec2(1160., 800.);
        let panel = render_window(&ctx, app, size, None, vec![]);
        let p = visible_label(&panel, label).unwrap().center();
        render_window(&ctx, app, size, None, click_at(p));
    };
    assert!(!app.roll_settings.multi_exposure);
    click(&mut app, "RGB only");
    assert!(
        app.frames
            .iter()
            .all(|f| f.settings.two_line && f.settings.rgb_only && f.settings.ice.is_none())
    );
    assert!(!app.roll_settings.independent_rgb && !app.roll_settings.adaptive_exposure);
    click(&mut app, "Independent RGB");
    click(&mut app, "Adaptive");
    assert!(
        app.frames
            .iter()
            .all(|f| f.settings.independent_rgb && f.settings.exposure_label() == Some("Adaptive"))
    );
    let saved = SavePreferences::read(&path).unwrap();
    assert!(saved.independent_rgb && saved.adaptive_exposure && saved.slide_multi_exposure);
    click(&mut app, "+2 EV");
    assert!(
        app.frames
            .iter()
            .all(|f| f.settings.exposure_label() == Some("+2 EV"))
    );
    app.edit_frame = true;
    click(&mut app, "4×");
    click(&mut app, toggle);
    assert!(!app.frames[0].settings.multi_exposure);
    assert_eq!(app.frames[0].settings.samples, 4);
    assert!(SavePreferences::read(&path).unwrap().slide_multi_exposure);
    app.edit_frame = false;
    click(&mut app, toggle);
    assert!(!SavePreferences::read(&path).unwrap().slide_multi_exposure);
    click(&mut app, toggle);
    assert!(!app.frames[0].settings.multi_exposure);
    assert!(app.frames[1..].iter().all(|f| f.settings.multi_exposure));
    app.request_strip_action(StripAction::ChangeFilm(Film::Negative));
    assert!(app.confirm_strip_action.is_some());
    assert_eq!(SavePreferences::read(&path).unwrap().film, Film::Positive);
    app.confirm_strip_action = None;
    app.apply_strip_action(StripAction::ChangeFilm(Film::Negative));
    click(&mut app, toggle);
    assert!(!app.roll_settings.multi_exposure);
    assert_eq!(SavePreferences::read(&path).unwrap().film, Film::Negative);
    app.apply_strip_action(StripAction::ChangeFilm(Film::Positive));
    assert!(app.roll_settings.multi_exposure);
    click(&mut app, "4×");
    assert!(!app.roll_settings.multi_exposure);
    click(&mut app, "1×");
    assert!(app.roll_settings.multi_exposure);
    assert!(commands.try_recv().is_err());
}

fn click_roll_control(ctx: &egui::Context, app: &mut Desktop, size: Vec2, label: &str) {
    render_window(ctx, app, size, None, vec![]);
    let view = render_window(ctx, app, size, None, vec![]);
    // The inspector under the modal has the same labels.
    let pos = view
        .shapes
        .iter()
        .rev()
        .find_map(|shape| {
            let egui::epaint::Shape::Text(t) = &shape.shape else {
                return None;
            };
            let rect = t.galley.rect.translate(t.pos.to_vec2());
            (t.galley.text() == label && shape.clip_rect.contains_rect(rect))
                .then_some(rect.center())
        })
        .unwrap_or_else(|| panic!("missing {label}"));
    render_window(ctx, app, size, None, click_at(pos));
}

#[test]
fn roll_setup_edits_capture_settings_only_on_accept() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.can_multi_expose = true;
    app.can_scan_two_lines = true;
    app.connected = Some(ScannerInfo::example());
    app.film = Film::Positive;
    let folder = tempfile::tempdir().unwrap();
    let size = vec2(850., 620.);
    let click = |app: &mut Desktop, label: &str| click_roll_control(&ctx, app, size, label);
    let dual = "Dual exposure";
    app.begin_roll_setup(Some(folder.path().to_owned()));
    click(&mut app, dual);
    click(&mut app, "Two-line readout");
    assert!(app.roll_settings.two_line);
    click(&mut app, "Cancel");
    assert!(app.roll_settings.two_line);
    assert!(app.new_roll.is_none() && !app.slide_multi_exposure);
    assert!(commands.try_recv().is_err());

    app.begin_roll_setup(Some(folder.path().to_owned()));
    click(&mut app, "4000 dpi");
    click(&mut app, "2000 dpi");
    click(&mut app, dual);
    click(&mut app, "4×");
    assert_eq!(app.roll_settings.dpi, 4000);
    assert_eq!(app.roll_settings.samples, 1);
    click(&mut app, "Start roll");
    assert_eq!(app.roll_settings.dpi, 2000);
    assert_eq!(app.roll_settings.samples, 4);
    assert!(!app.slide_multi_exposure);
    assert!(matches!(commands.try_recv(), Ok(Command::StartNewRoll)));
    send.send(scanner::Event::Done("New roll ready".into()))
        .unwrap();
    app.handle_events(&ctx);

    app.begin_roll_setup(Some(folder.path().to_owned()));
    click(&mut app, "2000 dpi");
    click(&mut app, "4000 dpi");
    click(&mut app, "1×");
    click(&mut app, "Adaptive");
    click(&mut app, "Independent RGB");
    click(&mut app, "Hybrid");
    click(&mut app, "Two-line readout");
    click(&mut app, "Save changes");
    assert!(app.roll_settings.independent_rgb && app.roll_settings.adaptive_exposure);
    assert_eq!(app.roll_settings.ice, Some(Mode::Hybrid));
    assert!(!app.roll_settings.two_line);
    assert!(app.roll_settings.multi_exposure && app.slide_multi_exposure);
    assert_eq!(app.roll_settings.dpi, 4000);
    assert_eq!(app.roll_settings.samples, 1);
    assert!(commands.try_recv().is_err());
}

#[test]
fn new_roll_explains_ice_limits_without_changing_filenames() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (_send, _commands) = replace_worker_channels(&mut app);
    app.begin_roll_setup(None);
    app.new_roll.as_mut().unwrap().settings.prefix = "Holiday".into();
    let size = vec2(1160., 800.);
    for (label, film) in [
        ("Silver B&W", Film::MonochromeNegative),
        ("Negative", Film::MonochromeNegative),
        ("Silver B&W", Film::Negative),
        ("Slide", Film::Positive),
        ("Kodachrome", Film::Kodachrome),
        ("Slide", Film::Kodachrome),
        ("Negative", Film::Negative),
    ] {
        click_roll_control(&ctx, &mut app, size, label);
        let view = render_window(&ctx, &mut app, size, None, vec![]);
        if let Some(reason) = film.ls5000_ice_warning() {
            assert!(
                visible_label(&view, &format!("Off · {reason}")).is_some(),
                "{label}"
            );
        } else {
            assert!(visible_label(&view, "Fine").is_some());
        }
        assert_eq!(app.new_roll.as_ref().unwrap().settings.prefix, "Holiday");
    }
}

#[test]
fn roll_setup_reopens_silver_negatives_and_kodachrome_without_changing_film() {
    for (base, option, film) in [
        ("Negative", "Silver B&W", Film::MonochromeNegative),
        ("Slide", "Kodachrome", Film::Kodachrome),
    ] {
        let ctx = egui::Context::default();
        let folder = tempfile::tempdir().unwrap();
        let mut app = Desktop::new(&ctx, vec![]);
        let _worker = replace_worker_channels(&mut app);
        app.next_discovery = None;
        app.begin_roll_setup(Some(folder.path().to_owned()));
        for label in [base, option, "Start roll"] {
            click_roll_control(&ctx, &mut app, vec2(850., 620.), label);
        }
        assert_eq!(app.film, film);
        let mut reopened = Desktop::new(&ctx, vec![]);
        let _worker = replace_worker_channels(&mut reopened);
        reopened.next_discovery = None;
        reopened.begin_roll_setup(Some(folder.path().to_owned()));
        click_roll_control(&ctx, &mut reopened, vec2(850., 620.), "Resume roll");
        assert_eq!(reopened.film, film);
        assert!(reopened.roll_settings.ice.is_none());
    }
}

#[test]
fn film_controls_keep_the_selected_variant_and_protect_strip_edits() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.next_discovery = None;
    let render =
        |app: &mut Desktop, events| render_window(&ctx, app, vec2(850., 620.), None, events);
    let press = |app: &mut Desktop, label: &str| {
        let view = render(app, vec![]);
        let at = visible_label(&view, label).expect(label).center();
        render(app, click_at(at));
    };
    render(&mut app, vec![]);
    for (label, expected) in [
        ("Silver B&W", Film::MonochromeNegative),
        ("Negative", Film::MonochromeNegative),
        ("Slide", Film::Positive),
        ("Kodachrome", Film::Kodachrome),
        ("Slide", Film::Kodachrome),
        ("Kodachrome", Film::Positive),
        ("Negative", Film::Negative),
    ] {
        press(&mut app, label);
        assert_eq!(app.film, expected);
        let view = render(&mut app, vec![]);
        assert_eq!(
            visible_label(&view, "Kodachrome").is_some(),
            !expected.is_negative()
        );
        assert_eq!(
            visible_label(&view, "Silver B&W").is_some(),
            expected.is_negative()
        );
    }
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: vec![unmeasured_frame()],
    })
    .unwrap();
    app.handle_events(&ctx);
    app.frames[0].queued = false;
    press(&mut app, "Silver B&W");
    assert!(matches!(
        app.confirm_strip_action,
        Some(StripAction::ChangeFilm(Film::MonochromeNegative))
    ));
    assert_eq!(app.film, Film::Negative);
    assert!(!app.frames[0].queued);
    assert!(commands.try_recv().is_err());
}

#[test]
fn restart_restores_the_film_and_only_queues_supported_slide_exposures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("save.json");
    std::fs::write(&path, r#"{"linear_tiff":true}"#).unwrap();
    let legacy = SavePreferences::read(&path).unwrap();
    assert!(legacy.linear_tiff && !legacy.slide_multi_exposure);
    assert_eq!(legacy.film, Film::Negative);

    for film in [
        Film::Positive,
        Film::Kodachrome,
        Film::Negative,
        Film::MonochromeNegative,
    ] {
        let ctx = egui::Context::default();
        SavePreferences {
            film,
            slide_multi_exposure: true,
            adaptive_exposure: true,
            independent_rgb: true,
            folder: Some(dir.path().as_os_str().to_owned()),
            ..Default::default()
        }
        .write(&path)
        .unwrap();
        let mut app = Desktop::new(&ctx, vec![]);
        let (send, commands) = replace_worker_channels(&mut app);
        app.load_save_preferences(Some(path.clone()));
        assert_eq!(app.film, film);
        for supported in [false, true] {
            send.send(scanner::Event::Connected {
                mount: false,
                watch_adapter: false,
                info: Box::new(ScannerInfo::example()),
                resolutions: vec![4000],
                focus_range: None,
                can_calibrate: false,
                can_multisample: true,
                can_multi_expose: supported,
                can_scan_two_lines: supported,
                eject_media: None,
            })
            .unwrap();
            send.send(scanner::Event::Filmstrip {
                image: None,
                frames: vec![unmeasured_frame()],
            })
            .unwrap();
            send.send(scanner::Event::Done("Ready".into())).unwrap();
            app.handle_events(&ctx);
            app.scan_queue();
            let Command::Scan { jobs, .. } = commands.try_recv().unwrap() else {
                panic!("expected a scan")
            };
            assert!(app.roll_settings.two_line);
            assert_eq!(jobs[0].settings.two_line, supported);
            let slides = supported && !film.is_negative();
            assert_eq!(jobs[0].settings.multi_exposure, slides);
            assert_eq!(jobs[0].settings.independent_rgb, slides);
            assert_eq!(
                jobs[0].settings.exposure_label(),
                slides.then_some("Adaptive")
            );
        }
    }
}

#[test]
fn sampling_is_visible_and_respects_roll_and_frame_settings() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![PathBuf::from("offline.dng")]);
    let (send, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.can_scan_two_lines = true;
    send.send(scanner::Event::Filmstrip {
        image: None,
        frames: (0..6).map(|_| unmeasured_frame()).collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    app.close_review();

    let mut size = vec2(850., 620.);
    for height in [620., 670., 720., 780., 800., 1080., 1300.] {
        size.y = height;
        render_window(&ctx, &mut app, size, None, vec![]);
        let panel = render_window(&ctx, &mut app, size, None, vec![]);
        let mut bottom = 0.;
        for name in [
            "Film",
            "Lock exposure across roll",
            "Roll defaults",
            "Resolution",
            "DNG channels",
            "Digital ICE",
            "Multisampling",
            "Focus mode",
            "Two-line readout",
            "Reuse last scan exposure",
            "Higher-resolution preview",
            "Save",
            "Scan 6 frames · 4000 dpi · ICE Normal",
        ] {
            let rect =
                visible_label(&panel, name).unwrap_or_else(|| panic!("{name} clipped at {size:?}"));
            assert!(rect.top() > bottom, "{name} overlaps at {size:?}");
            bottom = rect.bottom();
        }
    }
    let click = |app: &mut Desktop, name| {
        let panel = render_window(&ctx, app, size, None, vec![]);
        let button = visible_label(&panel, name).unwrap();
        render_window(&ctx, app, size, None, click_at(button.center()));
    };
    click(&mut app, "RGB only");
    assert!(
        app.frames
            .iter()
            .all(|f| f.settings.rgb_only && f.settings.ice.is_none())
    );
    click(&mut app, "RGB + IR");
    assert!(!app.roll_settings.rgb_only && app.roll_settings.ice.is_none());
    click(&mut app, "RGB only");
    click(&mut app, "Normal");
    assert!(
        app.frames
            .iter()
            .all(|f| !f.settings.rgb_only && f.settings.ice == Some(Mode::Normal))
    );
    click(&mut app, "RGB only");
    click(&mut app, "Hybrid");
    assert!(
        app.frames
            .iter()
            .all(|frame| !frame.settings.rgb_only && frame.settings.ice == Some(Mode::Hybrid))
    );
    app.edit_frame = true;
    click(&mut app, "4000 dpi");
    click(&mut app, "2000 dpi");
    click(&mut app, "Hybrid");
    assert_eq!(app.frames[0].settings.ice, Some(Mode::Normal));
    assert_eq!(app.roll_settings.ice, Some(Mode::Hybrid));
    app.edit_frame = false;
    click(&mut app, "4×");
    assert_eq!(app.roll_settings.samples, 4);
    assert!(app.frames.iter().all(|frame| frame.settings.samples == 4));
    click(&mut app, "Two-line readout");
    assert!(app.roll_settings.two_line);
    // Select the frame tab, not its namesake in the filmstrip.
    app.edit_frame = true;
    click(&mut app, "16×");
    assert_eq!(app.frames[0].settings.samples, 16);
    assert_eq!(app.roll_settings.samples, 4);
    app.edit_frame = false;
    click(&mut app, "2×");
    assert_eq!(app.frames[0].settings.samples, 16);
    assert!(app.frames[1..].iter().all(|f| f.settings.samples == 2));
    assert!(commands.try_recv().is_err());
}

#[test]
fn compact_settings_keep_the_queue_action_in_place() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, events) = std::sync::mpsc::channel();
    desktop.worker.events = events;
    results
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.busy = false;
    let folder = tempfile::tempdir().unwrap();
    let long = folder
        .path()
        .join("A very long parent folder for this roll");
    let destination = long.join("Roll 12");
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(destination.join("Frame_9.tiff"), []).unwrap();
    desktop.folder = Some(destination.clone());

    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 1.0 / 60.0;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    let canvas = |rendered: &egui::FullOutput| {
        rendered.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Rect(rect)
                if rect.fill == CANVAS && rect.corner_radius == 8.into() =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
    };
    render(&mut desktop, vec![]);
    let collapsed = render(&mut desktop, vec![]);
    let scope = visible_label(&collapsed, "Roll defaults").unwrap();
    for setting in ["Film", "Lock exposure across roll"] {
        assert!(visible_label(&collapsed, setting).unwrap().bottom() < scope.top());
    }
    assert!(scope.bottom() < visible_label(&collapsed, "Resolution").unwrap().top());
    assert!(
        visible_label(&collapsed, "Digital ICE").unwrap().top()
            < visible_label(&collapsed, "Save").unwrap().top()
    );
    let scan = visible_label(&collapsed, "Scan 1 frame · 4000 dpi · ICE Normal").unwrap();
    let canvas_before = canvas(&collapsed).unwrap();
    let disclosure = visible_label(&collapsed, "Naming and gamma")
        .unwrap()
        .center();
    let click = |pressed| egui::Event::PointerButton {
        pos: disclosure,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    render(
        &mut desktop,
        vec![egui::Event::PointerMoved(disclosure), click(true)],
    );
    render(&mut desktop, vec![click(false)]);
    assert!(desktop.show_save_details);
    for _ in 0..20 {
        render(&mut desktop, vec![]);
    }
    let expanded = render(&mut desktop, vec![]);
    assert_eq!(canvas(&expanded), Some(canvas_before));
    assert_eq!(
        visible_label(&expanded, "Scan 1 frame · 4000 dpi · ICE Normal"),
        Some(scan)
    );
    let rows = ["Save", "File prefix", "Number from", "TIFF gamma"];
    let bounds = rows.map(|name| {
        visible_label(&expanded, name).unwrap_or_else(|| panic!("missing or clipped: {name}"))
    });
    assert!(
        bounds
            .windows(2)
            .all(|rects| rects[0].bottom() < rects[1].top())
    );
    assert!(bounds.last().unwrap().bottom() < scan.top());
    desktop.focus_window = true;
    desktop.tool = Tool::Focus;
    let focus = render(&mut desktop, vec![]);
    assert!(visible_label(&focus, "Focus detail").is_some());
    assert_eq!(canvas(&focus), Some(canvas_before));
    assert_eq!(
        visible_label(&focus, "Scan 1 frame · 4000 dpi · ICE Normal"),
        Some(scan)
    );
    let next_file = "Next · Frame_10.dng + TIFF";
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let focus = loop {
        let draw = render(&mut desktop, vec![]);
        if visible_label(&draw, next_file).is_some() {
            break draw;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing next output filename"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    for control in ["DNG + TIFF", "Roll 12", next_file] {
        assert!(visible_label(&focus, control).unwrap().bottom() < scan.top());
    }
    desktop.output = Output::TiffOnly;
    let tiff = render(&mut desktop, vec![]);
    assert!(visible_label(&tiff, "Next · Frame_10.tiff").is_some());
    desktop.folder = None;
    let missing = render(&mut desktop, vec![]);
    assert!(visible_label(&missing, "Choose a save folder to enable Scan").is_some());
    desktop.folder = Some(destination);

    let (worker, commands) = std::sync::mpsc::channel();
    desktop.worker.commands = worker;
    desktop.number_from = "0".into();
    let invalid = render(&mut desktop, vec![]);
    assert!(visible_label(&invalid, scan_number_from("0").unwrap_err()).is_some());
    desktop.scan_queue();
    assert!(commands.try_recv().is_err());
    std::fs::write(desktop.folder.as_ref().unwrap().join("Frame_3.dng"), []).unwrap();
    desktop.number_from = "3".into();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let draw = render(&mut desktop, vec![]);
        if visible_label(&draw, "Next · Frame_4.tiff").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "number override did not update the filename"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    desktop.scan_queue();
    assert!(
        matches!(commands.try_recv().unwrap(), Command::Scan {number_from: Some(number), ..} if number.get() == 3)
    );
    results
        .send(scanner::Event::Done("Stopped".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.frames[0].master = Some("roll_1.dng".into());
    let idle = render(&mut desktop, vec![]);
    let resume = visible_label(&idle, "Resume TIFF export").unwrap();
    assert!((resume.center().y - scan.center().y).abs() <= 1.0);
    render(&mut desktop, click_at(resume.center()));
    assert!(desktop.batch.is_some());
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::ResumeTiffs(jobs) if jobs == [(0, "roll_1.dng".into())]
    ));
    results
        .send(scanner::Event::TiffDestination(
            "another-roll/roll_9.tiff".into(),
        ))
        .unwrap();
    results
        .send(scanner::Event::FinishingFile("Saving TIFF".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let exporting = render(&mut desktop, vec![]);
    let stop = visible_label(&exporting, "Stop after this file").unwrap();
    assert!(visible_label(&exporting, "TIFF folder · another-roll").is_some());
    assert!(visible_label(&exporting, "TIFF · roll_9.tiff").is_some());
    assert!((stop.center().y - scan.center().y).abs() <= 1.0);
    assert!(visible_label(&exporting, "Resume TIFF export").is_none());
    render(&mut desktop, click_at(stop.center()));
    assert!(desktop.stopping);
    assert!(desktop.worker.cancel.load(Ordering::Relaxed));
    assert_eq!(desktop.status, "Finishing this file before stopping…");

    results
        .send(scanner::Event::Done("Stopped".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let stopped = render(&mut desktop, vec![]);
    let resumed = visible_label(&stopped, "Resume TIFF export").unwrap();
    assert!((resumed.center().y - resume.center().y).abs() <= 1.0);
}
