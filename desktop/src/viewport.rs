use super::*;

pub(super) fn fit(area: Rect, texture: &TextureHandle, zoom: f32, pan: Vec2) -> Rect {
    fit_size(area, texture.resolution_vec2(), zoom, pan, f32::INFINITY)
}

pub(super) fn fit_native(
    ui: &Ui,
    area: Rect,
    texture: &TextureHandle,
    zoom: f32,
    pan: Vec2,
) -> Rect {
    fit_size(
        area,
        texture.resolution_vec2(),
        zoom,
        pan,
        1.0 / ui.pixels_per_point(),
    )
}

pub(super) fn arrow_movement(input: &mut egui::InputState) -> Vec2 {
    let mut pressed = |key| input.count_and_consume_key(egui::Modifiers::NONE, key) as f32;
    vec2(
        pressed(egui::Key::ArrowRight) - pressed(egui::Key::ArrowLeft),
        pressed(egui::Key::ArrowDown) - pressed(egui::Key::ArrowUp),
    )
}

pub(super) fn fit_size(area: Rect, size: Vec2, zoom: f32, pan: Vec2, max_scale: f32) -> Rect {
    let scale = (area.width() / size.x)
        .min(area.height() / size.y)
        .min(max_scale)
        * zoom;
    let size = size * scale;
    let limit = ((size - area.size()) / 2.0).max(Vec2::ZERO);
    Rect::from_center_size(area.center() + pan.clamp(-limit, limit), size)
}

pub(super) fn paint_image(ui: &Ui, image: &TextureHandle, rect: Rect) {
    ui.painter().image(
        image.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

pub(super) fn position(rect: Rect, [x, y]: [f32; 2]) -> Pos2 {
    pos2(
        rect.left() + rect.width() * x,
        rect.top() + rect.height() * y,
    )
}

pub(super) fn normalized(rect: Rect, point: Pos2) -> [f32; 2] {
    [
        ((point.x - rect.left()) / rect.width()).clamp(0.0, 1.0),
        ((point.y - rect.top()) / rect.height()).clamp(0.0, 1.0),
    ]
}

pub(super) fn visible_on_thumbnail(thumbnail: Rect, image: Rect, viewport: Rect) -> Rect {
    Rect::from_min_max(
        position(thumbnail, normalized(image, viewport.min)),
        position(thumbnail, normalized(image, viewport.max)),
    )
}

pub(super) fn navigator_target(
    navigator: &egui::Response,
    visible: Rect,
    grab: &mut Option<Vec2>,
) -> Option<Pos2> {
    let offset_from_center = |origin| {
        if visible.contains(origin) {
            origin - visible.center()
        } else {
            Vec2::ZERO
        }
    };
    let pointer = navigator.interact_pointer_pos();
    if navigator.is_pointer_button_down_on()
        && let Some(pointer) = pointer
        && let Some(origin) = navigator.ctx.input(|input| {
            input
                .pointer
                .press_origin()
                .filter(|_| input.pointer.primary_down())
        })
    {
        let offset = grab.get_or_insert_with(|| offset_from_center(origin));
        return Some(pointer - *offset);
    }
    if let Some(offset) = grab.take()
        && navigator.drag_stopped_by(egui::PointerButton::Primary)
    {
        return pointer.map(|pointer| pointer - offset);
    }
    // A press and release in the same repaint can disappear from egui's drag state.
    let gesture = navigator.ctx.input(|input| {
        let mut origin = None;
        let mut gesture = None;
        for event in &input.events {
            if let egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } = event
            {
                if *pressed {
                    origin = Some(*pos);
                } else if let Some(from) = origin.take() {
                    gesture = Some((from, *pos));
                }
            }
        }
        gesture
    });
    if let Some((origin, end)) = gesture
        && navigator.enabled()
        && navigator.interact_rect.contains(origin)
        && (navigator.hovered() || navigator.ctx.layer_id_at(origin) == Some(navigator.layer_id))
    {
        return Some(end - offset_from_center(origin));
    }
    if navigator.clicked() {
        return pointer.filter(|pointer| !visible.contains(*pointer));
    }
    None
}
