use super::*;
use std::cell::Cell;

#[test]
fn nudging_keeps_the_full_resolution_view_and_moves_the_frame_pixels() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, commands) = replace_worker_channels(&mut desktop);
    let bounds = Rect::from_min_max(pos2(0.12, 0.10), pos2(0.82, 0.90));
    let shifted = bounds.translate(vec2(0.04, 0.0));
    results
        .send(scanner::Event::Filmstrip {
            image: Some(egui::ColorImage::filled([210, 96], Color32::GRAY)),
            frames: vec![scanner::FrameInfo {
                feed_start: None,
                thumbnail: None,
                bounds: Some(bounds),
                offsets: Some(vec![
                    StripPosition {
                        window: StripWindow {
                            offset: 0,
                            anchor: 0,
                            inset: 0,
                        },
                        bounds: Some(bounds),
                    },
                    StripPosition {
                        window: StripWindow {
                            offset: 40,
                            anchor: 40,
                            inset: 0,
                        },
                        bounds: Some(shifted),
                    },
                ]),
                offset_step: 40,
                isolated: false,
            }],
        })
        .unwrap();
    results.send(scanner::Event::Done("Ready".into())).unwrap();
    desktop.handle_events(&ctx);

    let make_planes = || preview::Planes {
        histogram: None,
        rgb: egui::ColorImage::filled([1300, 880], Color32::DARK_RED),
        positive: None,
        ir: Some(egui::ColorImage::filled([1300, 880], Color32::GRAY)),
    };
    let master = Images::new(&ctx, "Full capture", make_planes(), Some(4000));
    let (rgb, ir) = (master.rgb.id(), master.ir.as_ref().unwrap().id());
    desktop.frames[0].master = Some("roll_1.dng".into());
    desktop.frames[0].saved = Some("roll_1.tiff".into());
    desktop.frames[0].queued = false;
    desktop.viewed_master = desktop.frames[0].master.clone();
    desktop.master_bounds = Some(bounds);
    desktop.master_images = Some(master);
    desktop.show_ir = true;
    desktop.actual_pixels = true;
    desktop.pan = vec2(60.0, -40.0);

    let render =
        |desktop: &mut Desktop| render_window(&ctx, desktop, vec2(1160.0, 800.0), None, vec![]);
    render(&mut desktop);
    let view = (desktop.zoom, desktop.pan);
    desktop.request_frame_offset(&ctx, 0, 40);
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::SetStripOffset {
            index: 0,
            offset: 40
        })
    ));
    let output = render(&mut desktop);
    assert_eq!((desktop.zoom, desktop.pan), view);
    let clipped_left = (shifted.left() - bounds.left()) / bounds.width();
    for (texture, large) in [(ir, true), (rgb, false)] {
        assert!(
            output.shapes.iter().any(|shape| match &shape.shape {
                egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == texture => {
                    (mesh.calc_bounds().width() > 500.0) == large
                        && mesh
                            .vertices
                            .iter()
                            .all(|vertex| vertex.uv.x >= clipped_left - 1e-5)
                        && mesh
                            .vertices
                            .iter()
                            .any(|vertex| (vertex.uv.x - clipped_left).abs() < 1e-5)
                }
                _ => false,
            }),
            "the previous capture should move with the new framing"
        );
    }

    results
        .send(scanner::Event::FrameShifted {
            index: 0,
            requested: 40,
            offset: 40,
            changed: true,
            thumbnail: None,
            bounds: Some(shifted),
        })
        .unwrap();
    results
        .send(scanner::Event::Done("Adjusted".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    render(&mut desktop);
    assert_eq!((desktop.zoom, desktop.pan), view);
    assert!(desktop.show_ir && desktop.actual_pixels);
    assert_eq!(
        desktop.viewed_master.as_deref(),
        Some(Path::new("roll_1.dng"))
    );

    results
        .send(scanner::Event::Preview(
            0,
            preview::Frame {
                dpi: 285,
                planes: make_planes(),
                before_ice: None,
            },
            Focused::Skipped,
            None,
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    render(&mut desktop);
    assert!(desktop.viewed_master.is_none());
    assert_eq!((desktop.zoom, desktop.pan), view);
    assert!(desktop.show_ir && desktop.actual_pixels);

    let move_to = |desktop: &mut Desktop, offset, bounds| {
        desktop.request_frame_offset(&ctx, 0, offset);
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::SetStripOffset { index: 0, offset: requested }) if requested == offset
        ));
        results
            .send(scanner::Event::FrameShifted {
                index: 0,
                requested: offset,
                offset,
                changed: true,
                thumbnail: None,
                bounds: Some(bounds),
            })
            .unwrap();
        results
            .send(scanner::Event::Done("Adjusted".into()))
            .unwrap();
        desktop.handle_events(&ctx);
    };
    move_to(&mut desktop, 0, bounds);
    let frame = &desktop.frames[0];
    assert_eq!(frame.saved.as_deref(), Some(Path::new("roll_1.tiff")));
    assert_eq!(frame.master.as_deref(), Some(Path::new("roll_1.dng")));
    assert!(!frame.queued);
    assert!(frame.previous_save.is_none());
    assert_eq!(desktop.viewed_master, frame.master);

    move_to(&mut desktop, 40, shifted);
    desktop.frames[0].queued = true;
    move_to(&mut desktop, 0, bounds);
    assert!(
        desktop.frames[0].queued,
        "keep an explicitly requested rescan"
    );

    let rescanned = PathBuf::from("roll_7.dng");
    results
        .send(scanner::Event::Archived(0, rescanned.clone()))
        .unwrap();
    results
        .send(scanner::Event::Failed("TIFF write stopped".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    assert!(desktop.frames[0].awaiting_tiff());
    desktop.scan_queue();
    assert!(
        matches!(commands.try_recv(), Ok(Command::ResumeTiffs(jobs)) if jobs == [(0, rescanned)])
    );
}

#[test]
fn a_middle_frame_can_move_until_the_neighbouring_positions() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (results, _) = replace_worker_channels(&mut desktop);
    results
        .send(scanner::Event::Filmstrip {
            image: None,
            frames: [1000, 1400, 1800]
                .map(|start| scanner::FrameInfo {
                    feed_start: Some(start),
                    offsets: Some(
                        (-15..=15)
                            .map(|step| StripPosition {
                                window: StripWindow {
                                    offset: step * 40,
                                    anchor: step * 40,
                                    inset: 0,
                                },
                                bounds: None,
                            })
                            .collect(),
                    ),
                    offset_step: 40,
                    ..unmeasured_frame()
                })
                .into(),
        })
        .unwrap();
    desktop.handle_events(&ctx);
    let target = |desktop: &Desktop, steps| {
        desktop.frames[1].offset.as_ref().unwrap().after_steps(
            steps,
            false,
            &frame_offset_limits(&desktop.frames, 1),
        )
    };
    assert_eq!(target(&desktop, -20), -360);
    assert_eq!(target(&desktop, 20), 360);
    desktop.frames[2].offset.as_mut().unwrap().requested = 200;
    assert_eq!(target(&desktop, 20), 560);
}

#[test]
fn sparse_strip_selects_the_photo_and_keeps_controls_separate() {
    let ctx = egui::Context::default();
    let mut app = Desktop::new(&ctx, Vec::new());
    let (send, _) = replace_worker_channels(&mut app);
    let bounds = |column: usize| {
        Rect::from_min_size(pos2(column as f32 / 772.0, 0.0), vec2(141.0 / 772.0, 1.0))
    };
    send.send(scanner::Event::Filmstrip {
        image: Some(egui::ColorImage::filled([772, 96], Color32::GRAY)),
        frames: [57, 200, 342, 484, 626]
            .into_iter()
            .map(|column| scanner::FrameInfo {
                bounds: Some(bounds(column)),
                isolated: column == 626,
                offsets: Some(vec![StripPosition {
                    window: StripWindow {
                        offset: 0,
                        anchor: 0,
                        inset: 0,
                    },
                    bounds: Some(bounds(column)),
                }]),
                ..unmeasured_frame()
            })
            .collect(),
    })
    .unwrap();
    app.handle_events(&ctx);
    assert_eq!(app.active, 4);
    assert!(
        app.frames
            .iter()
            .enumerate()
            .all(|(i, f)| f.queued == (i == 4))
    );
    // The old table placed the first two pairs on top of one another.
    for (frame, column) in app.frames.iter_mut().zip([0, 0, 25, 143, 169]) {
        frame.bounds = Some(bounds(column));
    }
    for size in [vec2(850.0, 620.0), vec2(1160.0, 800.0)] {
        let output = render_window(&ctx, &mut app, size, None, vec![]);
        let mut labels = Vec::new();
        let mut arrows = Vec::new();
        for shape in &output.shapes {
            match &shape.shape {
                egui::epaint::Shape::Text(t)
                    if t.pos.y > size.y * 0.7 && t.galley.text().starts_with("Frame ") =>
                {
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    assert!(shape.clip_rect.contains_rect(rect));
                    labels.push(rect);
                }
                egui::epaint::Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if stroke.width == 1.5 && a.y == b.y && (a.x - b.x).abs() == 10.0 => {
                    arrows.push(a.x.midpoint(b.x));
                }
                _ => {}
            }
        }
        assert_eq!(labels.len(), 5);
        assert_eq!(arrows.len(), 10);
        assert!(labels.windows(2).all(|p| p[0].right() + 20.0 < p[1].left()));
        assert!(arrows.windows(2).all(|p| p[1] - p[0] >= 28.0));
        let (pairs, _) = arrows.as_chunks::<2>();
        for (label, [left, right]) in labels.iter().zip(pairs) {
            assert!(left + 14.0 < label.left() && label.right() < right - 14.0);
        }
    }
}

#[test]
fn strip_overlays_select_a_frame_and_follow_reported_offsets() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    desktop.roll_settings.dpi = 2000;
    desktop.roll_settings.samples = 4;
    desktop.roll_settings.ice = Some(Mode::Fine);
    let (results, commands) = replace_worker_channels(&mut desktop);
    results.send(scanner::Event::Done("Ready".into())).unwrap();
    let measured =
        |index| Rect::from_min_size(pos2(index as f32 / 6.0 + 0.01, 0.06), vec2(0.15, 0.88));
    let bounds_at = |index, offset: i32| {
        let mut bounds = measured(index).translate(vec2(offset as f32 / 35000.0, 0.0));
        if offset > 0 {
            bounds.max.x += 0.002;
        }
        bounds
    };
    results
        .send(scanner::Event::Filmstrip {
            image: Some(egui::ColorImage::filled([600, 65], Color32::GRAY)),
            frames: (0..6)
                .map(|index| scanner::FrameInfo {
                    feed_start: None,
                    thumbnail: Some(egui::ColorImage::filled([70, 45], Color32::GRAY)),
                    bounds: Some(measured(index)),
                    offsets: Some(
                        (-20..=20)
                            .map(|pulse| match pulse {
                                -1 => -11,
                                1 => 6,
                                _ => pulse * 7,
                            })
                            .flat_map(|anchor| {
                                let deltas = if anchor == 0 { -3..=3 } else { 0..=1 };
                                deltas.map(move |delta| StripPosition {
                                    window: StripWindow {
                                        offset: anchor + delta,
                                        anchor,
                                        inset: if anchor == 0 && delta != 0 { 3 } else { 0 },
                                    },
                                    bounds: Some(bounds_at(index, anchor + delta)),
                                })
                            })
                            .collect(),
                    ),
                    offset_step: 7,
                    isolated: false,
                })
                .collect(),
        })
        .unwrap();
    let clock = Cell::new(0.0);
    let modifiers = Cell::new(Modifiers::NONE);
    let third_checkbox = Cell::new(Pos2::ZERO);
    let render =
        |desktop: &mut Desktop, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(clock.get()),
                    events: std::iter::once(Event::ModifiersChanged(modifiers.get()))
                        .chain(events)
                        .collect(),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 800.0))),
                    ..Default::default()
                },
                |ui| {
                    desktop.handle_events(ui.ctx());
                    eframe::App::ui(desktop, ui, &mut eframe::Frame::_new_kittest());
                },
            );
            clock.set(clock.get() + 1.0 / 60.0);
            output.textures_delta.clear();
            let outlines: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Rect(shape) if shape.round_to_pixels == Some(false) => {
                        Some((shape.rect, shape.stroke.color))
                    }
                    _ => None,
                })
                .collect();
            let arrows = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::LineSegment {
                        points: [a, b],
                        stroke,
                    } if stroke.width == 1.5 && a.y == b.y && (a.x - b.x).abs() == 10.0 => {
                        Some(a.lerp(*b, 0.5))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let frame_bottom = outlines[2].0.bottom();
            let checkbox_count = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::epaint::Shape::Text(label) = &shape.shape else {
                        return None;
                    };
                    let number = label
                        .galley
                        .text()
                        .strip_prefix("Frame ")?
                        .parse::<usize>()
                        .ok()?;
                    let rect = label.galley.rect.translate(label.pos.to_vec2());
                    (label.pos.y > frame_bottom && shape.clip_rect.contains_rect(rect))
                        .then_some((number, rect))
                })
                .inspect(|(number, rect)| {
                    if *number == 3 {
                        third_checkbox.set(rect.center());
                    }
                })
                .count();
            assert_eq!(checkbox_count, 6);
            let strip_texture = desktop.strip_image.as_ref().unwrap().id();
            let active = &desktop.frames[desktop.active];
            if desktop.viewed_master.is_none()
                && desktop.scan_frame.is_none()
                && active.offset.as_ref().is_some_and(|offset| {
                    !active.preview_stale && offset.applied == offset.requested
                })
                && let Some(thumbnail) = &active.thumbnail
            {
                assert!(
                    output.shapes.iter().any(|shape| matches!(&shape.shape,
                        egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == thumbnail.id()
                            && mesh.calc_bounds().width() > 400.0
                    )),
                    "the main preview should fit the low-resolution overview to the pane"
                );
            }
            if desktop.viewed_master.is_none()
                && desktop.scan_frame.is_none()
                && active.adjusted_bounds().is_some()
                && let Some(offset) = &active.offset
            {
                let expected = bounds_at(desktop.active, offset.requested);
                assert!(
                    output.shapes.iter().any(|shape| match &shape.shape {
                        egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == strip_texture => {
                            mesh.vertices
                                .iter()
                                .all(|vertex| vertex.pos.y < outlines[2].0.top())
                                && mesh.vertices.first().is_some_and(|vertex| {
                                    (vertex.uv.x - expected.left()).abs() < 1e-6
                                })
                                && mesh
                                    .vertices
                                    .iter()
                                    .any(|vertex| (vertex.uv.x - expected.right()).abs() < 1e-6)
                        }
                        _ => false,
                    }),
                    "the main preview should show the adjusted framing"
                );
            }
            let sampled_left = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == strip_texture => {
                    let left = mesh.vertices.first()?.uv.x;
                    (left > 0.0 && (left - measured(2).left()).abs() < 0.01).then_some(left)
                }
                _ => None,
            });
            (
                outlines[2].0,
                outlines
                    .iter()
                    .find(|(_, color)| *color == ACCENT)
                    .unwrap()
                    .0,
                arrows,
                sampled_left,
            )
        };
    let (hit_area, _, _, _) = render(&mut desktop, vec![]);
    assert!(hit_area.height() >= 84.0);
    assert!(desktop.frames.iter().all(|frame| {
        frame.settings.dpi == 2000
            && frame.settings.samples == 4
            && frame.settings.ice == Some(Mode::Fine)
    }));
    let click = |desktop: &mut Desktop, pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: modifiers.get(),
        };
        render(desktop, vec![Event::PointerMoved(pos), button(true)]);
        render(desktop, vec![button(false)]);
    };
    click(&mut desktop, hit_area.center());
    assert_eq!(desktop.active, 2);
    assert!(
        !desktop.edit_frame,
        "selecting a frame keeps the roll settings selected"
    );
    click(&mut desktop, third_checkbox.get());
    assert!(!desktop.frames[2].queued);
    assert_eq!(
        desktop.frames.iter().filter(|frame| frame.queued).count(),
        5
    );
    click(&mut desktop, third_checkbox.get());
    assert!(desktop.frames[2].queued);
    let (_, initial, arrows, _) = render(&mut desktop, vec![]);
    assert_eq!(arrows.len(), 12);
    assert!(arrows.windows(2).all(|pair| pair[0].x < pair[1].x));
    assert!(arrows[4..6].iter().all(|arrow| {
        arrow.y > hit_area.bottom() && (hit_area.left()..hit_area.right()).contains(&arrow.x)
    }));

    for (modifier, offset, button, hold) in [
        (Modifiers::NONE, -21, 5, false),
        (Modifiers::NONE, 0, 4, false),
        (Modifiers::ALT, 1, 4, false),
        (Modifiers::ALT, 2, 4, false),
        (Modifiers::ALT, 3, 4, false),
        (Modifiers::ALT, 2, 5, false),
        (Modifiers::ALT, 1, 5, false),
        (Modifiers::ALT, 0, 5, false),
        (Modifiers::ALT, -1, 5, false),
        (Modifiers::ALT, -2, 5, false),
        (Modifiers::ALT, -1, 4, false),
        (Modifiers::ALT, 0, 4, false),
        (Modifiers::ALT, 1, 4, true),
        (Modifiers::ALT, 1, 5, false),
        (Modifiers::ALT, 0, 5, false),
    ] {
        let requested = offset;
        let (_, _, arrows, _) = render(&mut desktop, vec![]);
        let pos = arrows[button];
        let pointer = |pressed, modifiers| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        if hold {
            modifiers.set(modifier);
            render(
                &mut desktop,
                vec![Event::PointerMoved(pos), pointer(true, modifier)],
            );
        } else if modifier.alt {
            render(
                &mut desktop,
                vec![
                    Event::PointerMoved(pos),
                    Event::ModifiersChanged(modifier),
                    pointer(true, modifier),
                    pointer(false, modifier),
                    Event::ModifiersChanged(Modifiers::NONE),
                ],
            );
        } else {
            click(&mut desktop, pos);
        }
        assert!(
            matches!(commands.try_recv().unwrap(), Command::SetStripOffset { index: 2, offset: value } if value == requested)
        );
        let (_, pending, _, _) = render(&mut desktop, vec![]);
        results
            .send(scanner::Event::FrameShifted {
                index: 2,
                requested,
                offset,
                changed: true,
                thumbnail: Some(egui::ColorImage::filled([5, 3], Color32::WHITE)),
                bounds: Some(bounds_at(2, offset)),
            })
            .unwrap();
        results
            .send(scanner::Event::Done("Adjusted".into()))
            .unwrap();
        let (_, current, moved_arrows, _) = render(&mut desktop, vec![]);
        let midpoint = moved_arrows[4].x.midpoint(moved_arrows[5].x);
        assert!(
            (midpoint - current.center().x).abs() <= 1.0,
            "mid={midpoint:?}, current={current:?}, arrows={moved_arrows:?}"
        );
        if requested == offset {
            assert_eq!(pending, current);
        }
        assert_eq!(desktop.frames[2].offset.as_ref().unwrap().applied, offset);
        assert_eq!(desktop.frames[2].offset.as_ref().unwrap().requested, offset);
        assert!(desktop.frames[2].thumbnail.is_some());
        assert!(commands.try_recv().is_err());
        if offset < 0 {
            assert!(current.left() < initial.left());
        } else if offset > 0 {
            assert!(current.left() > initial.left());
        } else {
            assert_eq!(current, initial);
        }
        if hold {
            modifiers.set(Modifiers::NONE);
            clock.set(clock.get() + 0.42);
            render(&mut desktop, vec![]);
            render(&mut desktop, vec![pointer(false, Modifiers::NONE)]);
            assert_eq!(desktop.frames[2].offset.as_ref().unwrap().requested, 2);
            assert!(
                matches!(
                    commands.try_recv(),
                    Ok(Command::SetStripOffset {
                        index: 2,
                        offset: 2
                    })
                ),
                "releasing Option during a hold must not start a coarse move"
            );
            results
                .send(scanner::Event::FrameShifted {
                    index: 2,
                    requested: 2,
                    offset: 2,
                    changed: true,
                    thumbnail: None,
                    bounds: Some(bounds_at(2, 2)),
                })
                .unwrap();
            results
                .send(scanner::Event::Done("Adjusted".into()))
                .unwrap();
            render(&mut desktop, vec![]);
        }
    }
    let offset = desktop.frames[2].offset.as_ref().unwrap();
    assert_eq!(
        offset.after_steps(-10, true, &(-140..=140)),
        -3,
        "a fine step cannot jump to the previous anchor"
    );
    let arrow_key = |key| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: modifiers.get(),
    };
    render(&mut desktop, vec![arrow_key(egui::Key::ArrowRight)]);
    assert!(commands.try_recv().is_err());
    click(&mut desktop, pos2(315.0, 250.0));
    render(&mut desktop, vec![]);
    for (key, offset, modifier) in [
        (egui::Key::ArrowRight, -1, Modifiers::ALT),
        (egui::Key::ArrowRight, -2, Modifiers::ALT),
        (egui::Key::ArrowLeft, -1, Modifiers::ALT),
        (egui::Key::ArrowLeft, 0, Modifiers::ALT),
        (egui::Key::ArrowRight, -21, Modifiers::NONE),
        (egui::Key::ArrowLeft, 0, Modifiers::NONE),
    ] {
        modifiers.set(modifier);
        render(&mut desktop, vec![arrow_key(key)]);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::SetStripOffset { index: 2, offset: value } if value == offset
        ));
        results
            .send(scanner::Event::FrameShifted {
                index: 2,
                requested: offset,
                offset,
                changed: true,
                thumbnail: None,
                bounds: Some(bounds_at(2, offset)),
            })
            .unwrap();
        results
            .send(scanner::Event::Done("Adjusted".into()))
            .unwrap();
        render(&mut desktop, vec![]);
    }
    let pos = arrows[5];
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    render(&mut desktop, vec![Event::PointerMoved(pos), button(true)]);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::SetStripOffset {
            index: 2,
            offset: -21
        }
    ));
    clock.set(clock.get() + 0.4);
    let (_, moving, _, sampled_left) = render(&mut desktop, vec![]);
    assert!(moving.left() < initial.left());
    assert!(sampled_left.unwrap() < measured(2).left());
    assert_eq!(desktop.frames[2].offset.as_ref().unwrap().requested, -42);
    clock.set(clock.get() + 0.6);
    render(&mut desktop, vec![]);
    assert_eq!(desktop.frames[2].offset.as_ref().unwrap().requested, -140);
    let (_, pending, shifted_arrows, _) = render(&mut desktop, vec![]);
    let midpoint = shifted_arrows[4].x.midpoint(shifted_arrows[5].x);
    assert!(midpoint < initial.center().x - 2.0);
    assert!((midpoint - pending.center().x).abs() <= 1.0);
    assert!(commands.try_recv().is_err());
    results
        .send(scanner::Event::FrameShifted {
            index: 2,
            requested: -21,
            offset: -14,
            changed: true,
            thumbnail: None,
            bounds: Some(bounds_at(2, -14)),
        })
        .unwrap();
    results
        .send(scanner::Event::Done("Adjusted".into()))
        .unwrap();
    render(&mut desktop, vec![button(false)]);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Command::SetStripOffset {
            index: 2,
            offset: -140
        }
    ));
    results
        .send(scanner::Event::FrameShifted {
            index: 2,
            requested: -140,
            offset: -140,
            changed: true,
            thumbnail: None,
            bounds: Some(bounds_at(2, -140)),
        })
        .unwrap();
    results
        .send(scanner::Event::Done("Adjusted".into()))
        .unwrap();

    results
        .send(scanner::Event::Archived(2, "frame_3.dng".into()))
        .unwrap();
    results
        .send(scanner::Event::Failed("TIFF write stopped".into()))
        .unwrap();
    let (_, _, arrows, _) = render(&mut desktop, vec![]);
    click(&mut desktop, arrows[5]);
    assert!(commands.try_recv().is_err());
    assert_eq!(
        desktop.frames[2].master.as_deref(),
        Some(Path::new("frame_3.dng"))
    );
    assert!(desktop.frames[2].queued);
    assert!(desktop.frames[2].saved.is_none());

    results
        .send(scanner::Event::Saved(2, "frame_3.tiff".into()))
        .unwrap();
    render(&mut desktop, vec![]);
    assert!(!desktop.frames[2].queued);
    assert_eq!(
        desktop.frames[2].saved.as_deref(),
        Some(Path::new("frame_3.tiff"))
    );

    desktop.viewed_master = desktop.frames[2].master.clone();
    desktop.master_images = Some(Images::new(
        &ctx,
        "Saved capture",
        preview::Planes {
            histogram: None,
            rgb: egui::ColorImage::filled([5, 3], Color32::WHITE),
            positive: None,
            ir: None,
        },
        Some(4000),
    ));
    desktop.zoom = 1.25;
    results
        .send(scanner::Event::FrameShifted {
            index: 2,
            requested: -140,
            offset: 0,
            changed: true,
            thumbnail: None,
            bounds: Some(measured(2)),
        })
        .unwrap();
    render(&mut desktop, vec![]);
    assert_eq!(
        desktop.viewed_master.as_deref(),
        Some(Path::new("frame_3.dng"))
    );
    assert!(desktop.current_images().is_some());
    assert_eq!(desktop.zoom, 1.25);
    assert!(desktop.frames[2].master.is_none());
    assert!(desktop.frames[2].saved.is_none());
    assert_eq!(
        desktop.frames[2].saved_output(),
        Some(Path::new("frame_3.tiff"))
    );
    assert!(!desktop.frames[2].queued);

    let images = desktop.master_images.as_mut().unwrap();
    images.ir = Some(images.rgb.clone());
    let mut narrow = ctx.run_ui(
        egui::RawInput {
            time: Some(clock.get()),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850.0, 620.0))),
            ..Default::default()
        },
        |ui| eframe::App::ui(&mut desktop, ui, &mut eframe::Frame::_new_kittest()),
    );
    clock.set(clock.get() + 1.0 / 60.0);
    narrow.textures_delta.clear();
    let preview_area = narrow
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
        .unwrap();
    assert!(
        preview_area.height() >= 240.0 && preview_area.width() >= 500.0,
        "preview area at 850 × 620: {preview_area:?}"
    );
    let visible_outlines = narrow
        .shapes
        .iter()
        .filter(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Rect(outline)
            if outline.round_to_pixels == Some(false)
                && shape.clip_rect.contains_rect(outline.rect))
        })
        .count();
    assert_eq!(
        visible_outlines, 6,
        "all six frames should fit at the minimum window width"
    );
    let visible_arrows = narrow
        .shapes
        .iter()
        .filter(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::LineSegment { points: [a, b], stroke }
            if stroke.width == 1.5 && a.y == b.y && (a.x - b.x).abs() == 10.0
                && shape.clip_rect.contains(*a) && shape.clip_rect.contains(*b))
        })
        .count();
    assert_eq!(
        visible_arrows, 12,
        "all fine-adjust arrows should be visible"
    );
    let tools: Vec<_> = narrow
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::epaint::Shape::Text(text) = &shape.shape else {
                return None;
            };
            (text.pos.x < 500.0
                && text.pos.y < 140.0
                && matches!(
                    text.galley.text(),
                    "Frame 3"
                        | "Preview"
                        | "Pan"
                        | "Crop TIFF"
                        | "Focus"
                        | "RGB"
                        | "Infrared"
                        | "Preview IR"
                        | "−"
                        | "+"
                        | "100%"
                        | "Fit"
                ))
            .then_some(text.galley.rect.translate(text.pos.to_vec2()))
        })
        .collect();
    assert_eq!(tools.len(), 8);
    for (index, tool) in tools.iter().enumerate() {
        assert!(
            tools[index + 1..]
                .iter()
                .all(|other| !tool.intersects(*other))
        );
    }
    for control in [
        "Capture",
        "Film",
        "Resolution",
        "DNG + TIFF",
        "Choose folder…",
        "Digital ICE",
        "Normal",
        "Naming and gamma",
        "Scan 5 frames · 2000 dpi · ICE Fine",
        "Frame 6",
    ] {
        assert!(
            visible_label(&narrow, control).is_some(),
            "missing or clipped: {control}"
        );
    }

    // One edited frame makes the cleanup strength mixed for this queue.
    desktop.frames[2].queued = true;
    desktop.frames[2].settings.ice = None;
    for (edit_frame, output, labels) in [
        (
            false,
            Output::MasterAndTiff,
            &["Digital ICE", "Scan 6 frames · 2000 dpi · Mixed ICE"][..],
        ),
        (
            true,
            Output::TiffOnly,
            &[
                "Digital ICE",
                "Frame 3",
                "Scan 6 frames · 2000 dpi · Mixed ICE",
            ][..],
        ),
        (
            false,
            Output::MasterOnly,
            &[
                "Digital ICE",
                "File naming",
                "Scan 6 frames · 2000 dpi · RGB + IR",
            ][..],
        ),
    ] {
        desktop.edit_frame = edit_frame;
        desktop.output = output;
        let mut rendered = ctx.run_ui(
            egui::RawInput {
                time: Some(clock.get()),
                ..Default::default()
            },
            |ui| {
                desktop.inspector(ui);
                desktop.save_controls(ui);
                desktop.queue_controls(ui);
            },
        );
        clock.set(clock.get() + 1.0 / 60.0);
        rendered.textures_delta.clear();
        let has_label = |expected| {
            rendered.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == expected)
        })
        };
        for &expected in labels {
            assert!(has_label(expected), "missing label: {expected}");
        }
        assert!(has_label("Digital ICE"));
        assert!(!has_label("Options"));
        assert!(!has_label("TIFF gamma"));
    }
    desktop.output = Output::MasterAndTiff;
    desktop.edit_frame = false;
    desktop.frames[2].settings.ice = Some(Mode::Fine);

    let previous = desktop.roll_settings.clone();
    desktop.roll_settings.dpi = 1000;
    desktop.roll_settings.ice = Some(Mode::Normal);
    desktop.frames[0].settings.dpi = 500;
    desktop.frames[1].settings.focus_mode = FocusMode::Manual(180);
    desktop.frames[2].master = Some("pending.dng".into());
    desktop.apply_roll_changes(&previous);
    assert_eq!(desktop.frames[0].settings.dpi, 500);
    assert_eq!(desktop.frames[1].settings.dpi, 1000);
    assert_eq!(
        desktop.frames[1].settings.focus_mode,
        FocusMode::Manual(180)
    );
    assert_eq!(desktop.frames[2].settings, previous);
    assert_eq!(desktop.frames[3].settings, desktop.roll_settings);
    let bulk_settings = desktop.frames[1].queued_settings(&desktop.roll_settings);
    assert_eq!(
        bulk_settings,
        Settings {
            focus_mode: FocusMode::Manual(180),
            ..desktop.roll_settings.clone()
        }
    );
    desktop.frames[2].master = None;

    desktop.batch = Some(ScanBatch::new(1));
    desktop.busy = true;
    let thumbnail = egui::ColorImage::filled([20, 13], Color32::BROWN);
    let thumbnail = ctx.load_texture("Overview frame 4", thumbnail, TextureOptions::LINEAR);
    let thumbnail_id = thumbnail.id();
    desktop.frames[3].thumbnail = Some(thumbnail);
    results.send(scanner::Event::ScanStarted(3)).unwrap();
    render(&mut desktop, vec![]);
    assert_eq!(desktop.active, 3);
    assert_eq!(desktop.status, "Preparing frame 4…");
    assert!(desktop.master_images.is_none());

    let paint_capture = |desktop: &mut Desktop, columns, time| {
        let left = desktop
            .live_capture
            .as_ref()
            .map_or(0, |capture| capture.columns);
        results
            .send(scanner::Event::Capturing {
                source: LiveSource::Scan(3),
                patch: preview::LivePatch {
                    planes: preview::Planes {
                        histogram: None,
                        rgb: egui::ColorImage::filled([columns - left, 26], Color32::BROWN),
                        ir: None,
                        positive: None,
                    },
                    width: 40,
                    left,
                    decoded: columns,
                    total: 40,
                },
                dpi: 4000,
            })
            .unwrap();
        desktop.handle_events(&ctx);
        let mut rendered = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 800.0))),
                ..Default::default()
            },
            |ui| eframe::App::ui(desktop, ui, &mut eframe::Frame::_new_kittest()),
        );
        rendered.textures_delta.clear();
        rendered
    };
    let rendered = paint_capture(&mut desktop, 20, clock.get() + 1.0);
    let live = desktop.live_capture.as_ref().unwrap().image.id();
    assert!(rendered.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Text(text)
            if text.galley.text() == "Live RGB · 4000 dpi capture · 50%")
    }));
    assert_eq!(
        rendered
            .shapes
            .iter()
            .filter(|shape| matches!(
                &shape.shape,
                egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == live
            ))
            .count(),
        2,
        "the live texture should be shown in the viewer and filmstrip"
    );
    let viewer = rendered.shapes.iter().rposition(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == live)
    }).unwrap();
    assert!(
        matches!(&rendered.shapes[viewer - 1].shape,
            egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == thumbnail_id
        ),
        "the strip preview should show behind unread columns in the viewer"
    );
    let egui::epaint::Shape::Mesh(preview) = &rendered.shapes[viewer].shape else {
        unreachable!()
    };
    let bounds = preview.calc_bounds();
    assert!(
        rendered.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Rect(edge)
                if edge.rect == bounds && edge.stroke_kind == StrokeKind::Outside
                    && shape.clip_rect.contains_rect(bounds.expand(edge.stroke.width))
        )),
        "the whole outline must fit outside the scanned image"
    );
    let red_line = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::LineSegment { points, stroke } if stroke.color == VIEWPORT_RED => {
                Some(*points)
            }
            _ => None,
        })
    };
    let [top, bottom] = red_line(&rendered).expect("partial capture has a red scan line");
    assert_eq!(top, pos2(bounds.center().x, bounds.top()));
    assert_eq!(bottom, pos2(top.x, bounds.bottom()));
    let rendered = paint_capture(&mut desktop, 30, clock.get() + 1.05);
    assert_eq!(desktop.live_capture.as_ref().unwrap().image.id(), live);
    let moved = red_line(&rendered).unwrap();
    assert!((moved[0].x - (bounds.left() + bounds.width() * 0.75)).abs() < 0.1);
    let complete = paint_capture(&mut desktop, 40, clock.get() + 1.1);
    assert!(
        red_line(&complete).is_none(),
        "the line disappears after the final columns"
    );
    assert!(!complete.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::epaint::Shape::Text(text)
            if matches!(text.galley.text(), "Option-click for 1 px" | "Alt-click for 1 px"))
    }));

    desktop.tool = Tool::Focus;
    desktop.focus_window = true;
    desktop.viewed_master = Some("frame_4.dng".into());
    results
        .send(scanner::Event::Preview(
            3,
            preview::Frame {
                dpi: 285,
                planes: preview::Planes {
                    histogram: None,
                    rgb: egui::ColorImage::filled([40, 26], Color32::BROWN),
                    positive: None,
                    ir: None,
                },
                before_ice: None,
            },
            Focused::Yes,
            Some(193),
        ))
        .unwrap();
    desktop.handle_events(&ctx);
    assert!(desktop.viewed_master.is_none());
    assert!(desktop.focus_window);

    desktop.focus_range = Some([0, 320]);
    desktop.frames[3].settings.focus_mode = FocusMode::Manual(193);
    results
        .send(scanner::Event::FocusChecked {
            index: 3,
            detail: scanner::FocusDetail {
                image: egui::ColorImage::filled([384, 384], Color32::BROWN),
                target: desktop.frames[3].focus,
                mode: FocusMode::Manual(193),
                point: [0.5, 0.5],
                dpi: 4000,
                focused: Focused::Yes,
                position: Some(193),
            },
        })
        .unwrap();
    results
        .send(scanner::Event::Done("Focus detail ready".into()))
        .unwrap();
    desktop.handle_events(&ctx);
    let texture = desktop.frames[3].detail.as_ref().unwrap().texture.id();
    for step in 1..=3 {
        let mut output = ctx.run_ui(
            egui::RawInput {
                time: Some(clock.get() + 2.0 + f64::from(step) * 0.02),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850.0, 620.0))),
                ..Default::default()
            },
            |ui| eframe::App::ui(&mut desktop, ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        if step == 3 {
            assert!(
                output.shapes.iter().any(|shape| {
                    let egui::epaint::Shape::Mesh(mesh) = &shape.shape else {
                        return false;
                    };
                    mesh.texture_id == texture
                        && shape.clip_rect.contains_rect(mesh.calc_bounds())
                        && mesh.calc_bounds().height() >= 80.0
                }),
                "the whole Manual focus patch should fit at minimum window size"
            );
        }
    }

    desktop.frames[3].settings.focus_mode = FocusMode::Auto;
    desktop.frames[3].detail.as_mut().unwrap().mode = FocusMode::Auto;
    for height in [210.0, 360.0] {
        let render = |desktop: &mut Desktop| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(285.0, height))),
                    ..Default::default()
                },
                |ui| desktop.focus_detail(ui, height),
            );
            output.textures_delta.clear();
            output
        };
        let has_label = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().any(|shape| {
                let egui::epaint::Shape::Text(text) = &shape.shape else {
                    return false;
                };
                text.galley.text().contains(label)
                    && shape
                        .clip_rect
                        .contains_rect(text.galley.rect.translate(text.pos.to_vec2()))
            })
        };
        desktop.frames[3].lens = Some((Focused::NotReached, Some(193), FocusMode::Auto));
        render(&mut desktop);
        let output = render(&mut desktop);
        assert!(!has_label(&output, "Use lens position"));
        for label in ["Autofocus did not converge", "193", "4000 dpi · 384 × 384"] {
            assert!(
                has_label(&output, label),
                "{label} should be visible at a focus panel height of {height}"
            );
        }
        desktop.frames[3].lens = Some((Focused::Yes, Some(193), FocusMode::Auto));
        render(&mut desktop);
        let output = render(&mut desktop);
        assert!(has_label(&output, "Autofocus completed"));
        assert!(has_label(&output, "Use lens position"));
        for mode in [FocusMode::Hold, FocusMode::Manual(192)] {
            desktop.frames[3].settings.focus_mode = mode;
            let output = render(&mut desktop);
            assert!(has_label(&output, "Check focus to verify"));
            assert!(!has_label(&output, "Autofocus completed"));
            assert!(!has_label(&output, "4000 dpi · 384 × 384"));
            assert!(!has_label(&output, "Use lens position"));
        }
        desktop.frames[3].settings.focus_mode = FocusMode::Auto;
    }

    let sliver = Rect::from_min_max(pos2(0.996, 0.06), pos2(1.0, 0.94));
    assert!(desktop.strip_image.is_some());
    desktop.frames[5].bounds = Some(sliver);
    for missing_strip_image in [false, true] {
        if missing_strip_image {
            desktop.strip_image = None;
        }
        let output = render_window(
            &ctx,
            &mut desktop,
            vec2(850.0, 620.0),
            Some(clock.get() + if missing_strip_image { 4.0 } else { 3.0 }),
            vec![],
        );
        for index in 1..=6 {
            let expected = format!("Frame {index}");
            assert!(
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::epaint::Shape::Text(text)
                        if text.galley.text() == expected && text.pos.y > 473.0
                            && shape.clip_rect.contains_rect(text.galley.rect.translate(text.pos.to_vec2())))
                }),
                "thumbnail fallback clipped {expected}"
            );
        }
    }
}

#[test]
fn finding_frames_paints_only_in_the_bottom_strip_and_keeps_it_in_place() {
    for size in [
        vec2(850.0, 620.0),
        vec2(1160.0, 800.0),
        vec2(1792.0, 1250.0),
    ] {
        check_strip_layout(size);
    }
}

fn check_strip_layout(size: Vec2) {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx, Vec::new());
    let (send, _commands) = replace_worker_channels(&mut desktop);
    desktop.busy = false;
    desktop.apply_strip_action(StripAction::FindFrames);
    let draw = |desktop: &mut Desktop| {
        desktop.handle_events(&ctx);
        render_window(&ctx, desktop, size, None, vec![])
    };
    let start = draw(&mut desktop);
    let incoming = || scanner::Event::Capturing {
        source: LiveSource::Strip,
        dpi: 100,
        patch: preview::LivePatch {
            planes: preview::Planes {
                histogram: None,
                rgb: egui::ColorImage::filled([200, 65], Color32::BROWN),
                ir: None,
                positive: None,
            },
            width: 600,
            left: 0,
            decoded: 200,
            total: 600,
        },
    };
    send.send(incoming()).unwrap();
    let output = draw(&mut desktop);
    assert!(desktop.frames.is_empty());
    let strip_rect = |output: &egui::FullOutput, id| {
        let mut images = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == id => Some(mesh.calc_bounds()),
            _ => None,
        });
        let rect = images.next().unwrap();
        assert!(images.next().is_none());
        assert!(rect.top() >= visible_label(output, "Filmstrip").unwrap().bottom());
        assert!(rect.width() > 700.0 && rect.bottom() < size.y - 34.0);
        rect
    };
    let live = strip_rect(&output, desktop.live_capture.as_ref().unwrap().image.id());
    assert_eq!(
        visible_label(&start, "Filmstrip"),
        visible_label(&output, "Filmstrip")
    );
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::epaint::Shape::LineSegment { points, stroke }
            if stroke.color == VIEWPORT_RED && points[0].y == live.top()
            && points[1].y == live.bottom()
            && (points[0].x - live.left() - live.width() / 3.0).abs() < 0.1
    )));
    send.send(scanner::Event::Filmstrip {
        image: Some(egui::ColorImage::filled([600, 65], Color32::BROWN)),
        frames: (0..6)
            .map(|i| scanner::FrameInfo {
                bounds: Some(Rect::from_min_size(
                    pos2(i as f32 / 6.0, 0.0),
                    vec2(0.16, 1.0),
                )),
                thumbnail: Some(egui::ColorImage::filled([96, 65], Color32::BROWN)),
                ..unmeasured_frame()
            })
            .collect(),
    })
    .unwrap();
    send.send(scanner::Event::Done("6 frames found".into()))
        .unwrap();
    let measured = draw(&mut desktop);
    assert!(desktop.live_capture.is_none());
    assert_eq!(desktop.frames.len(), 6);
    let strip = desktop.strip_image.as_ref().unwrap().id();
    assert_eq!(strip_rect(&measured, strip), live);

    desktop.active = 2;
    desktop.frames[2].queued = false;
    desktop.apply_strip_action(StripAction::FindFrames);
    send.send(incoming()).unwrap();
    let retry = draw(&mut desktop);
    assert_eq!(
        strip_rect(&retry, desktop.live_capture.as_ref().unwrap().image.id()),
        live
    );
    assert!(visible_label(&retry, "Frame 3").unwrap().bottom() < live.top());
    let selected = desktop.frames[2].thumbnail.as_ref().unwrap().id();
    assert!(retry.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::epaint::Shape::Mesh(mesh)
            if mesh.texture_id == selected && mesh.calc_bounds().bottom() < live.top()
    )));
    assert!(visible_label(&retry, "Queue all").is_none());
    send.send(scanner::Event::Failed("Read failed".into()))
        .unwrap();
    let restored = draw(&mut desktop);
    assert_eq!(strip_rect(&restored, strip), live);
    assert_eq!(desktop.active, 2);
    assert!(!desktop.frames[2].queued);
}
