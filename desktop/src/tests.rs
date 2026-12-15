use super::*;
use egui::{Event, Modifiers, PointerButton};
use std::sync::mpsc;

pub(super) fn replace_worker_channels(
    desktop: &mut Desktop,
) -> (mpsc::Sender<scanner::Event>, mpsc::Receiver<Command>) {
    let (report, events) = mpsc::channel();
    let (worker, commands) = mpsc::channel();
    desktop.worker.events = events;
    desktop.worker.commands = worker;
    (report, commands)
}

fn unmeasured_frame() -> scanner::FrameInfo {
    scanner::FrameInfo {
        thumbnail: None,
        bounds: None,
        feed_start: None,
        offsets: None,
        offset_step: 1,
        isolated: false,
    }
}

pub(super) fn render_window(
    ctx: &egui::Context,
    desktop: &mut Desktop,
    size: Vec2,
    time: Option<f64>,
    events: Vec<Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        time,
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        eframe::App::ui(desktop, ui, &mut eframe::Frame::_new_kittest());
    });
    output.textures_delta.clear();
    output
}

pub(super) fn visible_label(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    output.shapes.iter().find_map(|shape| {
        let egui::epaint::Shape::Text(text) = &shape.shape else {
            return None;
        };
        let bounds = text.galley.rect.translate(text.pos.to_vec2());
        (text.galley.text() == label && shape.clip_rect.contains_rect(bounds)).then_some(bounds)
    })
}

pub(super) fn click_at(pos: Pos2) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        });
    }
    events
}

mod capture;
mod filmstrip;
mod review;
mod settings;
mod workspace;
