use super::*;
use crate::tests::{click_at, render_window, replace_worker_channels, visible_label};
use std::{fs, sync::mpsc};

fn setup(
    ctx: &egui::Context,
    folder: &Path,
) -> (Desktop, mpsc::Sender<Event>, mpsc::Receiver<Command>) {
    let mut app = Desktop::new(ctx, vec![]);
    app.next_discovery = None;
    let channels = replace_worker_channels(&mut app);
    app.folder = Some(folder.to_owned());
    app.focus_range = Some([50, 300]);
    app.can_scan_two_lines = true;
    app.sync_roll_view();
    (app, channels.0, channels.1)
}

fn strip(seed: u32, drift: u8) -> Event {
    let frames = (0..6)
        .map(|index| {
            let pixels = (0..72 * 48)
                .map(|k| {
                    let a = (k % 72) / 4 + (k / 72) / 4 * 18 + index * 137;
                    let x = if seed == 0 {
                        50
                    } else {
                        ((a * seed * 173 + a * a * 17) % 184 + 20) as u8
                    };
                    Color32::from_rgb(x + drift, x + drift, x + drift)
                })
                .collect();
            scanner::FrameInfo {
                thumbnail: Some(egui::ColorImage::new([72, 48], pixels)),
                bounds: Some(Rect::from_min_max(Pos2::ZERO, pos2(1., 1.))),
                feed_start: Some(index as i32 * 6000),
                offsets: Some(
                    (-3..=3)
                        .map(|offset| StripPosition {
                            window: StripWindow {
                                offset,
                                anchor: offset,
                                inset: 0,
                            },
                            bounds: None,
                        })
                        .collect(),
                ),
                offset_step: 1,
                isolated: false,
            }
        })
        .collect();
    Event::Filmstrip {
        frames,
        image: None,
    }
}

fn preview(index: usize) -> Event {
    let colour = |c| egui::ColorImage::filled([100, 64], c);
    Event::Preview(
        index,
        preview::Frame {
            planes: preview::Planes {
                rgb: colour(Color32::RED),
                ir: Some(colour(Color32::GRAY)),
                positive: Some(colour(Color32::BLUE)),
                histogram: None,
            },
            before_ice: Some((
                preview::Rgb {
                    image: colour(Color32::YELLOW),
                    positive: Some(colour(Color32::GREEN)),
                    changes: None,
                },
                Quality::Fine,
            )),
            dpi: 500,
        },
        Focused::Yes,
        None,
    )
}

#[test]
fn restart_then_reinsert_restores_the_right_frames_planes_and_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let prefs = dir.path().join("prefs.json");
    let folder = dir.path().join("Test roll");
    fs::create_dir(&folder).unwrap();
    let master = folder.join("Frame_23.dng");
    fs::write(&master, b"original").unwrap();
    let crop = [[0.05, 0.12], [0.9, 0.7]];
    let point = Some([0.4, 0.6]);
    {
        let ctx = egui::Context::default();
        let (mut app, send, rx) = setup(&ctx, &folder);
        app.save_preferences_path = Some(prefs.clone());
        app.remember_save_preferences();
        send.send(strip(1, 0)).unwrap();
        send.send(preview(0)).unwrap();
        send.send(Event::Archived(4, master.clone())).unwrap();
        send.send(Event::Saved(4, master.clone())).unwrap();
        app.handle_events(&ctx);
        let frame = &mut app.frames[0];
        frame.crop = crop;
        frame.focus = point;
        frame.settings.focus_mode = FocusMode::Manual(185);
        frame.settings.ice = Some(Mode::Fine);
        frame.settings.samples = 4;
        frame.settings.dpi = 2000;
        frame.settings.use_scan_dpi_for_preview = true;
        frame.settings.reuse_exposure = true;
        app.frames[1].queued = false;
        app.frames[1].settings.two_line = false;
        app.frames[1].settings.rgb_only = true;
        app.frames[1].settings.ice = None;
        let offset = app.frames[2].offset.as_mut().unwrap();
        offset.requested = 2;
        offset.applied = 2;
        send.send(Event::StripCleared).unwrap();
        send.send(strip(2, 0)).unwrap();
        app.handle_events(&ctx);
        assert_eq!(app.roll_view.live, Some(1));
        assert_eq!(app.frames[0].crop, preview::FULL);
        assert!(rx.try_recv().is_err());
    }
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, vec![]);
    let (send, rx) = replace_worker_channels(&mut app);
    app.focus_range = Some([50, 300]);
    app.can_scan_two_lines = true;
    app.load_save_preferences(Some(prefs));
    assert_eq!(app.roll_view.library.strips.len(), 2);
    let row = &app.roll_view.library.strips[0];
    assert!(row.frames.iter().all(|f| f.thumbnail.is_some()));
    assert_eq!(row.frames[0].paths().count(), 6);
    send.send(strip(1, 4)).unwrap();
    app.handle_events(&ctx);
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::SetStripOffset {
            index: 2,
            offset: 2
        })
    ));
    send.send(Event::FrameShifted {
        index: 2,
        requested: 2,
        offset: 2,
        changed: true,
        thumbnail: None,
        bounds: None,
    })
    .unwrap();
    send.send(Event::Done("Ready".into())).unwrap();
    app.handle_events(&ctx);
    assert_eq!(app.roll_view.live, Some(0));
    assert_eq!(app.roll_view.library.strips.len(), 2);
    assert!(!app.frames[1].settings.two_line && app.frames[1].settings.rgb_only);
    assert!(app.frames[1].settings.ice.is_none());
    let frame = &app.frames[0];
    assert_eq!(frame.crop, crop);
    assert_eq!(frame.focus, point);
    assert_eq!(frame.settings.focus_mode, FocusMode::Manual(185));
    assert_eq!(frame.settings.ice, Some(Mode::Fine));
    assert_eq!(frame.settings.samples, 4);
    assert!(frame.settings.two_line);
    assert_eq!(frame.settings.dpi, 2000);
    assert!(frame.settings.use_scan_dpi_for_preview && frame.settings.reuse_exposure);
    assert!(!app.frames[1].queued);
    assert_eq!(app.frames[2].offset.as_ref().unwrap().applied, 2);
    assert_eq!(
        app.frames[4].master.as_deref(),
        Some(master.canonicalize().unwrap().as_path())
    );
    assert!(!app.frames[4].queued);
    let image = frame.image.as_ref().unwrap();
    assert!(
        image.positive.is_some()
            && image.ir.is_some()
            && image.positive_before_ice.is_some()
            && image.before_ice.is_some()
    );
    assert_eq!(image.preview_ice, Some(Mode::Fine));
    assert_eq!(image.dpi, Some(500));
    assert_eq!(fs::read(&master).unwrap(), b"original");
    assert!(rx.try_recv().is_err());
}

#[test]
fn blank_and_ambiguous_strips_require_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let (mut app, send, rx) = setup(&ctx, dir.path());
    send.send(strip(0, 0)).unwrap();
    app.handle_events(&ctx);
    app.frames[2].queued = false;
    send.send(strip(0, 2)).unwrap();
    app.handle_events(&ctx);
    assert_eq!(app.roll_view.live, None);
    assert!(app.frames[2].queued);
    let size = vec2(850., 620.);
    render_window(&ctx, &mut app, size, None, vec![]);
    let screen = render_window(&ctx, &mut app, size, None, vec![]);
    let action = visible_label(&screen, "Restore strip 01").unwrap();
    render_window(&ctx, &mut app, size, None, click_at(action.center()));
    assert_eq!(app.roll_view.live, Some(0));
    assert!(!app.frames[2].queued);
    send.send(strip(5, 1)).unwrap();
    app.handle_events(&ctx);
    let photo = &app.roll_view.library.strips[1];
    let two = [photo.clone(), photo.clone()];
    assert_eq!(
        recognition::identify(&two, photo),
        recognition::Match::Check(vec![0, 1])
    );
    let mut other = photo.clone();
    other.film = Film::Positive;
    assert_eq!(recognition::identify(&two, &other), recognition::Match::New);
    assert!(rx.try_recv().is_err());
}

#[test]
fn editing_the_first_strip_in_roll_view_leaves_the_current_strip_alone() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let (mut app, send, rx) = setup(&ctx, dir.path());
    send.send(strip(1, 0)).unwrap();
    send.send(preview(0)).unwrap();
    send.send(strip(3, 0)).unwrap();
    app.handle_events(&ctx);
    let size = vec2(850., 620.);
    let render = |app: &mut Desktop, events| render_window(&ctx, app, size, None, events);
    app.roll_view.open = true;
    render(&mut app, vec![]);
    let screen = render(&mut app, vec![]);
    let tile = visible_label(&screen, "01").unwrap();
    render(&mut app, click_at(tile.center()));
    assert_eq!(app.roll_view.selected, Some((0, 0)));
    for label in ["Fine", "4×", "Focus", "Queue for scanning"] {
        render(&mut app, vec![]);
        let screen = render(&mut app, vec![]);
        let button = visible_label(&screen, label).unwrap_or_else(|| panic!("{label}"));
        render(&mut app, click_at(button.center()));
        if label == "Focus" {
            render(&mut app, click_at(pos2(200., 305.)));
        }
    }
    assert_eq!(app.frames[0].settings.samples, 1);
    assert!(app.frames[0].queued && app.frames[0].focus.is_none());
    assert!(rx.try_recv().is_err());
    let (mut second, events, commands) = setup(&ctx, dir.path());
    events.send(strip(1, 0)).unwrap();
    second.handle_events(&ctx);
    assert_eq!(second.frames[0].settings.ice, Some(Mode::Fine));
    assert_eq!(second.frames[0].settings.samples, 4);
    assert!(second.frames[0].focus.is_some());
    assert!(!second.frames[0].queued);
    assert!(commands.try_recv().is_err());
}

#[test]
fn old_index_and_unknown_files_survive_an_invalid_or_stale_write() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let (mut app, send, _) = setup(&ctx, dir.path());
    send.send(strip(4, 0)).unwrap();
    send.send(preview(0)).unwrap();
    app.handle_events(&ctx);
    let path = dir.path().join(DIRECTORY);
    let unknown = path.join("unrelated.png");
    fs::write(&unknown, b"leave alone").unwrap();
    let mut stale = Library::load(path.clone());
    let old = stale.strips[0].frames[0]
        .preview
        .as_ref()
        .unwrap()
        .rgb
        .clone();
    send.send(preview(0)).unwrap();
    app.handle_events(&ctx);
    assert!(!path.join(old).exists());
    let index = path.join("index.json");
    let latest = fs::read(&index).unwrap();
    stale.dirty = true;
    stale.flush();
    assert!(stale.error.is_some());
    assert_eq!(fs::read(&index).unwrap(), latest);
    let mut data: serde_json::Value = serde_json::from_slice(&latest).unwrap();
    data["strips"][0]["frames"][0]["saved"] = "../different.dng".into();
    let invalid = serde_json::to_vec(&data).unwrap();
    fs::write(&index, &invalid).unwrap();
    let broken = Library::load(path);
    assert!(broken.error.is_some());
    assert_eq!(fs::read(index).unwrap(), invalid);
    assert_eq!(fs::read(unknown).unwrap(), b"leave alone");
}

#[test]
fn a_quick_rgb_pass_keeps_the_ir_comparison_when_choosing_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let (mut app, events, commands) = setup(&ctx, dir.path());
    app.folder = None;
    app.save_preferences_path = Some(dir.path().join("settings/save.json"));
    events.send(strip(2, 0)).unwrap();
    events.send(preview(0)).unwrap();
    app.handle_events(&ctx);
    let mut quick = preview(0);
    if let Event::Preview(_, frame, ..) = &mut quick {
        frame.planes.ir = None;
        frame.before_ice = None;
        frame.dpi = 285;
    }
    events.send(quick).unwrap();
    app.handle_events(&ctx);
    let root = dir.path().join("Project");
    fs::create_dir(&root).unwrap();
    app.folder = Some(root.clone());
    app.sync_roll_view();
    let saved = Library::load(root.join(DIRECTORY));
    let frame = &saved.strips[0].frames[0];
    assert_eq!(frame.preview.as_ref().unwrap().dpi, 285);
    assert!(frame.alternate.as_ref().unwrap().ir.is_some());
    assert_eq!(frame.paths().count(), 8);
    assert!(frame.paths().all(|s| saved.dir.join(s).is_file()));
    assert!(commands.try_recv().is_err());
}

#[test]
fn opening_a_different_roll_does_not_retarget_the_scanner() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let (mut app, events, commands) = setup(&ctx, a.path());
    events.send(strip(7, 0)).unwrap();
    app.handle_events(&ctx);
    app.frames[0].settings.samples = 8;
    app.sync_roll_view();
    let (mut second, tx, rx) = setup(&ctx, b.path());
    tx.send(strip(7, 0)).unwrap();
    second.handle_events(&ctx);
    second.review_scans(vec![a.path().to_owned()]);
    assert!(second.roll_view.open && second.roll_view.other.is_some());
    assert_eq!(second.folder.as_deref(), Some(b.path()));
    assert_eq!(second.frames[0].settings.samples, 1);
    second.folder = Some(a.path().to_owned());
    second.sync_roll_view();
    assert_eq!(second.frames[0].settings.samples, 8);
    assert!(second.roll_view.other.is_none());
    assert!(rx.try_recv().is_err() && commands.try_recv().is_err());
}
