use crate::{ACCENT, normalized, position, preview::FULL};
use eframe::egui::{Color32, CursorIcon, Painter, Pos2, Rect, Stroke, StrokeKind, vec2};

const HANDLE_REACH: f32 = 8.0;
const MIN_EXTENT: f32 = 0.01;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Near,
    Far,
}

impl Edge {
    fn at(point: f32, near: f32, far: f32) -> Option<Self> {
        let near = (point - near).abs();
        let far = (point - far).abs();
        if near <= far && near <= HANDLE_REACH {
            Some(Self::Near)
        } else if far <= HANDLE_REACH {
            Some(Self::Far)
        } else {
            None
        }
    }

    fn resize(self, near: &mut f32, far: &mut f32, delta: f32) {
        match self {
            Self::Near => *near = (*near + delta).clamp(0.0, (*far - MIN_EXTENT).max(0.0)),
            Self::Far => *far = (*far + delta).clamp((*near + MIN_EXTENT).min(1.0), 1.0),
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Draw,
    Move,
    Resize { x: Option<Edge>, y: Option<Edge> },
}

impl Action {
    fn at(image: Rect, bounds: [[f32; 2]; 2], point: Pos2) -> Option<Self> {
        let crop = screen_rect(image, bounds);
        if crop.expand(HANDLE_REACH).contains(point) {
            let x = Edge::at(point.x, crop.left(), crop.right());
            let y = Edge::at(point.y, crop.top(), crop.bottom());
            if x.is_some() || y.is_some() {
                return Some(Self::Resize { x, y });
            }
        }
        if bounds != FULL && crop.contains(point) {
            Some(Self::Move)
        } else {
            image.contains(point).then_some(Self::Draw)
        }
    }

    fn cursor(self, dragging: bool) -> CursorIcon {
        match self {
            Self::Draw => CursorIcon::Crosshair,
            Self::Move if dragging => CursorIcon::Grabbing,
            Self::Move => CursorIcon::Grab,
            Self::Resize {
                x: Some(x),
                y: Some(y),
            } if x == y => CursorIcon::ResizeNwSe,
            Self::Resize {
                x: Some(_),
                y: Some(_),
            } => CursorIcon::ResizeNeSw,
            Self::Resize {
                x: Some(_),
                y: None,
            } => CursorIcon::ResizeHorizontal,
            Self::Resize { x: None, .. } => CursorIcon::ResizeVertical,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Drag {
    pub original: [[f32; 2]; 2],
    origin: [f32; 2],
    action: Action,
}

impl Drag {
    pub fn begin(image: Rect, original: [[f32; 2]; 2], point: Pos2) -> Option<Self> {
        Some(Self {
            original,
            origin: normalized(image, point),
            action: Action::at(image, original, point)?,
        })
    }

    pub fn bounds(self, image: Rect, point: Pos2) -> [[f32; 2]; 2] {
        let [x, y] = normalized(image, point);
        let [start_x, start_y] = self.origin;
        let dx = x - start_x;
        let dy = y - start_y;
        let [[mut left, mut top], [mut right, mut bottom]] = self.original;
        match self.action {
            Action::Draw => {
                if dx.abs() < MIN_EXTENT || dy.abs() < MIN_EXTENT {
                    return self.original;
                }
                [
                    [start_x.min(x), start_y.min(y)],
                    [start_x.max(x), start_y.max(y)],
                ]
            }
            Action::Move => {
                let dx = dx.clamp(-left, 1.0 - right);
                let dy = dy.clamp(-top, 1.0 - bottom);
                [[left + dx, top + dy], [right + dx, bottom + dy]]
            }
            Action::Resize { x, y } => {
                if let Some(edge) = x {
                    edge.resize(&mut left, &mut right, dx);
                }
                if let Some(edge) = y {
                    edge.resize(&mut top, &mut bottom, dy);
                }
                [[left, top], [right, bottom]]
            }
        }
    }

    pub fn cursor(self) -> CursorIcon {
        self.action.cursor(true)
    }
}

pub fn cursor(image: Rect, bounds: [[f32; 2]; 2], point: Pos2) -> Option<CursorIcon> {
    Action::at(image, bounds, point).map(|action| action.cursor(false))
}

fn screen_rect(image: Rect, [min, max]: [[f32; 2]; 2]) -> Rect {
    Rect::from_min_max(position(image, min), position(image, max))
}

pub fn paint(painter: &Painter, image: Rect, bounds: [[f32; 2]; 2], editing: bool) {
    let crop = screen_rect(image, bounds);
    if editing {
        let bands = [
            Rect::from_min_max(image.min, Pos2::new(image.right(), crop.top())),
            Rect::from_min_max(Pos2::new(image.left(), crop.bottom()), image.max),
            Rect::from_min_max(Pos2::new(image.left(), crop.top()), crop.left_bottom()),
            Rect::from_min_max(crop.right_top(), Pos2::new(image.right(), crop.bottom())),
        ];
        for band in bands.into_iter().filter(|band| band.is_positive()) {
            painter.rect_filled(band, 0, Color32::from_black_alpha(104));
        }
    }
    painter.rect_stroke(crop, 0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    if editing {
        for point in [
            crop.left_top(),
            crop.center_top(),
            crop.right_top(),
            crop.left_center(),
            crop.right_center(),
            crop.left_bottom(),
            crop.center_bottom(),
            crop.right_bottom(),
        ] {
            let marker = Rect::from_center_size(point, vec2(6.0, 6.0));
            painter.rect(
                marker,
                1,
                ACCENT,
                Stroke::new(1.0, Color32::BLACK),
                StrokeKind::Outside,
            );
        }
    }
}
