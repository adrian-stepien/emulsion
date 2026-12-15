use super::*;

#[test]
fn emulsion_offline_views_fit_without_scanner_commands() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (_, commands) = replace_worker_channels(&mut app);
    let size = vec2(850., 620.);
    let render = |app: &mut Desktop| render_window(&ctx, app, size, None, vec![]);
    render(&mut app);
    let welcome = render(&mut app);
    for label in ["Open scans…", "Open roll…", "Open sample scan"] {
        assert!(visible_label(&welcome, label).is_some(), "{label}");
    }
    app.studio_action(&ctx, "about");
    for _ in 0..5 {
        render(&mut app);
    }
    let about = render(&mut app);
    for label in [
        "Developed by Adrian Stepien",
        "Forked from nkscan 0.21.1 (084fd96)",
        "Original software by Kira Shila and contributors",
        "Done",
    ] {
        assert!(visible_label(&about, label).is_some(), "{label}");
    }
    let licences = visible_label(&about, "Third-party licences")
        .unwrap()
        .center();
    render_window(&ctx, &mut app, size, None, click_at(licences));
    for _ in 0..5 {
        render(&mut app);
    }
    let notices = render(&mut app);
    let back = visible_label(&notices, "Back").unwrap().center();
    render_window(&ctx, &mut app, size, None, click_at(back));
    for _ in 0..5 {
        render(&mut app);
    }
    assert!(visible_label(&render(&mut app), "Done").is_some());
    assert!(commands.try_recv().is_err());
}

#[test]
fn opening_calibration_only_requests_a_read_and_keeps_the_queue() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, Vec::new());
    let (events, commands) = replace_worker_channels(&mut app);
    events
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: (0..6).map(|_| unmeasured_frame()).collect(),
        })
        .unwrap();
    app.handle_events(&ctx);
    app.active = 5;
    app.frames[0].queued = false;
    app.frames[5].focus = Some([0.4, 0.2]);
    app.open_calibration();
    assert!(matches!(commands.try_recv(), Ok(Command::ReadShading)));
    events
        .send(scanner::Event::Failed("No data".into()))
        .unwrap();
    app.handle_events(&ctx);
    assert_eq!(app.active, 5);
    assert_eq!(app.frames[5].focus, Some([0.4, 0.2]));
    assert!(!app.frames[0].queued && app.frames[5].queued);
    assert!(app.calibration.open && app.calibration.current.is_none());
    assert!(commands.try_recv().is_err());
}

#[test]
fn manual_holder_checks_one_frame_once_and_preserves_the_roll() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, Vec::new());
    let (events, commands) = replace_worker_channels(&mut app);
    let folder = PathBuf::from("/scans/roll");
    app.folder = Some(folder.clone());
    app.number_from = "23".into();
    events.send(scanner::Event::NoAdapter).unwrap();
    app.handle_events(&ctx);
    assert!(!app.error && app.waiting_for_adapter && app.next_discovery.is_some());
    events
        .send(scanner::Event::Connected {
            mount: true,
            watch_adapter: true,
            info: Box::new(ScannerInfo::example()),
            resolutions: vec![4000],
            focus_range: None,
            can_calibrate: true,
            can_multisample: true,
            can_multi_expose: true,
            can_scan_two_lines: false,
            eject_media: None,
        })
        .unwrap();
    events
        .send(scanner::Event::AdapterChecked(Some(false)))
        .unwrap();
    app.handle_events(&ctx);
    assert_eq!(app.status, scanner::NO_MOUNT_MEDIA);
    assert!(commands.try_recv().is_err());
    events
        .send(scanner::Event::AdapterChecked(Some(true)))
        .unwrap();
    app.handle_events(&ctx);
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::CheckFrame(Film::Negative))
    ));
    events
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: vec![unmeasured_frame()],
        })
        .unwrap();
    events.send(scanner::Event::Done("Ready".into())).unwrap();
    events
        .send(scanner::Event::AdapterChecked(Some(true)))
        .unwrap();
    app.handle_events(&ctx);
    assert!(commands.try_recv().is_err());
    assert_eq!(app.frames.len(), 1);
    assert!(app.frames[0].queued);
    let output = render_window(&ctx, &mut app, vec2(1050., 740.), None, vec![]);
    assert!(visible_label(&output, "Check frame").is_some());
    for label in ["Find frames", "Filmstrip", "Queue all", "Eject strip"] {
        assert!(visible_label(&output, label).is_none());
    }
    events.send(scanner::Event::NoAdapter).unwrap();
    app.handle_events(&ctx);
    assert!(app.frames.is_empty());
    assert_eq!(app.folder.as_ref(), Some(&folder));
    assert_eq!(app.number_from, "23");
}

#[test]
fn auto_connect_waits_for_one_free_scanner_and_respects_disconnect() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (events, commands) = replace_worker_channels(&mut desktop);
    let device = Device {
        attach: nkscan::device::Attach::Usb {
            bus: "test".into(),
            ports: vec![1],
        },
        model: None,
        identity: None,
        opened: true,
    };
    let update = |desktop: &mut Desktop, devices| {
        events.send(scanner::Event::Devices(devices)).unwrap();
        desktop.handle_events(&ctx);
        desktop.discover_scanner(&ctx);
    };
    desktop.discover_scanner(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::Probe)));
    update(&mut desktop, vec![]);
    assert!(desktop.next_discovery.is_some() && commands.try_recv().is_err());
    desktop.next_discovery = Some(Instant::now());
    desktop.discover_scanner(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::Probe)));
    update(&mut desktop, vec![device.clone(), device.clone()]);
    assert!(desktop.next_discovery.is_none() && commands.try_recv().is_err());
    update(
        &mut desktop,
        vec![Device {
            opened: false,
            ..device.clone()
        }],
    );
    assert!(desktop.next_discovery.is_none() && commands.try_recv().is_err());
    update(&mut desktop, vec![device]);
    assert!(matches!(commands.try_recv(), Ok(Command::Connect(_))));
    events
        .send(scanner::Event::Failed("In use".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    desktop.discover_scanner(&ctx);
    assert!(commands.try_recv().is_err());
    events.send(scanner::Event::Disconnected).unwrap();
    desktop.handle_events(&ctx);
    desktop.discover_scanner(&ctx);
    assert!(commands.try_recv().is_err());
}

#[test]
fn error_details_copy_the_full_message_from_the_compact_footer() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (report, commands) = replace_worker_channels(&mut desktop);
    let message = "Stopped at frame 6\nThe scanner timed out while metering.";
    report.send(scanner::Event::Failed(message.into())).unwrap();
    desktop.handle_events(&ctx);
    let mut time = 0.0;
    let mut render = |desktop: &mut Desktop, events| {
        time += 0.1;
        render_window(&ctx, desktop, vec2(850.0, 620.0), Some(time), events)
    };
    render(&mut desktop, vec![]);
    let view = render(&mut desktop, vec![]);
    render(
        &mut desktop,
        click_at(visible_label(&view, "Details…").unwrap().center()),
    );
    let menu = render(&mut desktop, vec![]);
    let copied = render(
        &mut desktop,
        click_at(visible_label(&menu, "Copy error details").unwrap().center()),
    );
    assert!(
        copied.platform_output.commands.iter().any(
            |command| matches!(command, egui::OutputCommand::CopyText(text) if text == message)
        )
    );
    assert!(commands.try_recv().is_err());
}
