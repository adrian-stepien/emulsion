use super::*;
use crate::scanner::FrameInfo;
use crate::tests::{click_at, render_window, replace_worker_channels, visible_label};

fn strip() -> Event {
    Event::Filmstrip {
        image: None,
        frames: (0..3)
            .map(|i| FrameInfo {
                thumbnail: None,
                bounds: None,
                feed_start: None,
                offsets: None,
                offset_step: 1,
                isolated: i == 2,
            })
            .collect(),
    }
}

#[test]
fn insertion_runs_once_and_does_not_change_the_capture_job() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (events, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.watch_adapter = true;
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(commands.try_recv().is_err());
    app.studio.journal.data.preferences = Preferences {
        find_frames: true,
        autofocus: true,
        preview: true,
        channels: Channels::Rgb,
        focus: PreviewFocus::Hold,
        samples: Some(4),
        batch_log: false,
    };
    app.next_discovery = Some(Instant::now());
    app.discover_scanner(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::PollFilm)));
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Discover {
            on_insert: true,
            ..
        })
    ));
    events.send(strip()).unwrap();
    events.send(Event::Done("Found".into())).unwrap();
    app.handle_events(&ctx);
    let Command::Preview { job, infrared, .. } = commands.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(job.index, 2);
    assert!(!infrared && job.settings.rgb_only && job.settings.ice.is_none());
    assert_eq!(job.settings.focus_mode, FocusMode::Auto);
    assert_eq!(job.settings.samples, 4);
    assert_eq!(app.frames[2].settings, app.roll_settings);
    assert_eq!(app.frames[2].settings.samples, 1);
    events.send(Event::Done("Preview".into())).unwrap();
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(commands.try_recv().is_err());
    app.studio.journal.data.preferences.focus = PreviewFocus::Auto;
    app.start_preview(false, Some(false));
    assert!(
        matches!(commands.try_recv(), Ok(Command::Preview { job, .. }) if job.settings.focus_mode == FocusMode::Hold)
    );
    events.send(Event::Done("Preview".into())).unwrap();
    app.handle_events(&ctx);
    app.studio.journal.data.preferences.focus = PreviewFocus::Hold;
    app.preview_selected(true);
    assert!(
        matches!(commands.try_recv(), Ok(Command::Preview { job, infrared: true, .. }) if job.settings.focus_mode == FocusMode::Hold)
    );
}

#[test]
fn focus_only_and_cancelled_discovery_never_queue_a_scan() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (events, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.manual_mount = true;
    app.studio.journal.data.preferences.autofocus = true;
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::CheckFrame(_))));
    events.send(strip()).unwrap();
    events.send(Event::Done("Found".into())).unwrap();
    app.handle_events(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::Autofocus(job)) if job.index == 2));
    events.send(Event::Done("Focused".into())).unwrap();
    events.send(Event::StripCleared).unwrap();
    events.send(Event::AdapterChecked(Some(false))).unwrap();
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(matches!(commands.try_recv(), Ok(Command::CheckFrame(_))));
    events.send(Event::Failed("stopped".into())).unwrap();
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(!app.studio.insertion_pending);
    assert!(commands.try_recv().is_err());
}

#[test]
fn scanner_preferences_fit_and_persist_without_moving_film() {
    let ctx = egui::Context::default();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("session.json");
    let mut app = Desktop::new(&ctx, vec![]);
    let (_, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.studio.journal.load(path.clone());
    app.studio.show_preferences = true;
    let render =
        |app: &mut Desktop, events| render_window(&ctx, app, vec2(850., 620.), None, events);
    for _ in 0..4 {
        render(&mut app, vec![]);
    }
    for label in [
        "Find frames automatically",
        "Autofocus on insertion",
        "Preview on insertion",
        "Save a scan log in the roll folder",
        "Done",
    ] {
        let rect =
            visible_label(&render(&mut app, vec![]), label).unwrap_or_else(|| panic!("{label}"));
        assert!(rect.top() > 0. && rect.bottom() < 620.);
        render(&mut app, click_at(rect.center()));
    }
    let mut journal = super::super::session::Journal::default();
    journal.load(path);
    let prefs = journal.data.preferences;
    assert!(prefs.find_frames && prefs.preview && prefs.autofocus && prefs.batch_log);
    assert!(commands.try_recv().is_err());
}

#[test]
fn pending_edits_and_unsafe_film_are_protected() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (events, commands) = replace_worker_channels(&mut app);
    app.connected = Some(ScannerInfo::example());
    app.studio.journal.data.preferences = Preferences {
        find_frames: true,
        preview: true,
        channels: Channels::Fine,
        ..Default::default()
    };
    app.film = Film::Kodachrome;
    events.send(strip()).unwrap();
    events.send(Event::AdapterChecked(Some(false))).unwrap();
    events.send(Event::AdapterChecked(Some(true))).unwrap();
    app.handle_events(&ctx);
    assert!(app.confirm_strip_action.is_some());
    assert!(commands.try_recv().is_err());
    app.confirm_strip_action = None;
    app.preview_selected(false);
    assert!(
        matches!(commands.try_recv(), Ok(Command::Preview { job, .. }) if job.settings.ice.is_none())
    );
}

#[test]
fn preview_can_add_infrared_without_changing_an_rgb_only_capture() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (events, commands) = replace_worker_channels(&mut app);
    let mut info = ScannerInfo::example();
    info.can_autofocus = false;
    app.connected = Some(info);
    app.film = Film::Negative;
    app.roll_settings.rgb_only = true;
    app.roll_settings.ice = None;
    app.can_multisample = false;
    app.studio.journal.data.preferences = Preferences {
        focus: PreviewFocus::Auto,
        channels: Channels::Fine,
        samples: Some(16),
        ..Default::default()
    };
    events.send(strip()).unwrap();
    app.handle_events(&ctx);
    app.preview_selected(false);
    let Command::Preview { job, infrared, .. } = commands.try_recv().unwrap() else {
        panic!("expected a preview")
    };
    assert!(infrared && !job.settings.rgb_only);
    assert_eq!(job.settings.ice, Some(Mode::Fine));
    assert_eq!(job.settings.samples, 1);
    assert_eq!(job.settings.focus_mode, FocusMode::Hold);
    let capture = &app.frames[app.active].settings;
    assert!(capture.rgb_only && capture.ice.is_none());
}
