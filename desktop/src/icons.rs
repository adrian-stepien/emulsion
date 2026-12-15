use eframe::egui::{Atom, Rect, Shape, Stroke, StrokeKind, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    Compare,
    Histogram,
    Strip,
    Eject,
    Folder,
    Eye,
    Pan,
    Crop,
    Focus,
}

impl Icon {
    pub fn atom(self) -> Atom<'static> {
        Atom::paint(vec2(16.0, 16.0), move |ui, args| {
            let painter = ui.painter();
            let stroke = Stroke::new(1.3, args.fallback_text_color);
            let center = args.rect.center();
            let point = |[x, y]: [f32; 2]| center + vec2(x, y);
            let line = |points: &[[f32; 2]]| {
                painter.add(Shape::line(
                    points.iter().copied().map(point).collect(),
                    stroke,
                ));
            };
            match self {
                Self::Histogram => {
                    for (x, y) in [(-6., 2.), (-3., -3.), (0., 0.), (3., -6.), (6., -1.)] {
                        line(&[[x, 6.], [x, y]]);
                    }
                }
                Self::Compare => {
                    painter.rect_stroke(
                        Rect::from_center_size(center, vec2(14., 10.)),
                        1,
                        stroke,
                        StrokeKind::Inside,
                    );
                    line(&[[0., -7.], [0., 7.]]);
                    painter.rect_filled(
                        Rect::from_center_size(point([-3., 0.]), vec2(3., 5.)),
                        0,
                        stroke.color,
                    );
                }
                Self::ChevronLeft => line(&[[2.0, -4.5], [-2.5, 0.0], [2.0, 4.5]]),
                Self::ChevronRight => line(&[[-2.0, -4.5], [2.5, 0.0], [-2.0, 4.5]]),
                Self::ChevronDown => line(&[[-4.5, -2.0], [0.0, 2.5], [4.5, -2.0]]),
                Self::Strip => {
                    painter.rect_stroke(
                        Rect::from_center_size(center, vec2(14.0, 11.0)),
                        1,
                        stroke,
                        StrokeKind::Inside,
                    );
                    for x in [-4.5, 0.0, 4.5] {
                        line(&[[x, -3.0], [x, -1.5]]);
                        line(&[[x, 1.5], [x, 3.0]]);
                    }
                }
                Self::Eject => {
                    line(&[[-5.5, 1.5], [0.0, -4.8], [5.5, 1.5], [-5.5, 1.5]]);
                    line(&[[-5.5, 4.8], [5.5, 4.8]]);
                }
                Self::Folder => line(&[
                    [-6.5, 5.0],
                    [-6.5, -4.5],
                    [-1.0, -4.5],
                    [0.8, -2.5],
                    [6.5, -2.5],
                    [6.5, 5.0],
                    [-6.5, 5.0],
                ]),
                Self::Eye => {
                    line(&[
                        [-7.0, 0.0],
                        [-4.5, -2.8],
                        [0.0, -4.0],
                        [4.5, -2.8],
                        [7.0, 0.0],
                        [4.5, 2.8],
                        [0.0, 4.0],
                        [-4.5, 2.8],
                        [-7.0, 0.0],
                    ]);
                    painter.circle_stroke(center, 1.8, stroke);
                }
                Self::Pan => {
                    for (x, y) in [(1.0, 0.0), (0.0, 1.0)] {
                        let tip = vec2(x, y) * 6.0;
                        let side = vec2(y, x) * 2.0;
                        painter.line_segment([center - tip, center + tip], stroke);
                        for direction in [-1.0, 1.0] {
                            let end = center + tip * direction;
                            let base = end - tip * (0.42 * direction);
                            painter.add(Shape::line(vec![base - side, end, base + side], stroke));
                        }
                    }
                }
                Self::Crop => {
                    line(&[[-3.8, -6.5], [-3.8, 3.8], [6.5, 3.8]]);
                    line(&[[-6.5, -3.8], [3.8, -3.8], [3.8, 6.5]]);
                }
                Self::Focus => {
                    painter.circle_stroke(center, 4.5, stroke);
                    line(&[[-6.6, 0.0], [-2.5, 0.0]]);
                    line(&[[2.5, 0.0], [6.6, 0.0]]);
                    line(&[[0.0, -6.6], [0.0, -2.5]]);
                    line(&[[0.0, 2.5], [0.0, 6.6]]);
                }
            }
        })
    }
}
