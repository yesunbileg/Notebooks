//! Line icons drawn with the painter: egui ships no emoji font by default, and these stay
//! sharp at any fractional scale without adding one.

use crate::theme;
use eframe::egui::{self, Color32, Pos2, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Home,
    Account,
    Publish,
    Settings,
}

/// Draws `icon` inside an 18×18 box around `center`.
fn paint(painter: &egui::Painter, icon: Icon, center: Pos2, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.6, color);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| at(x, y)).collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    match icon {
        Icon::Home => {
            line(&[(-8.0, -0.5), (0.0, -7.5), (8.0, -0.5)]);
            line(&[(-5.5, -2.0), (-5.5, 7.0), (5.5, 7.0), (5.5, -2.0)]);
        }
        Icon::Account => {
            painter.circle_stroke(at(0.0, -3.5), 3.5, stroke);
            line(&[
                (-7.0, 7.5),
                (-5.5, 3.5),
                (-2.0, 2.0),
                (2.0, 2.0),
                (5.5, 3.5),
                (7.0, 7.5),
            ]);
        }
        Icon::Publish => {
            line(&[(0.0, 3.5), (0.0, -7.0)]);
            line(&[(-4.5, -2.5), (0.0, -7.0), (4.5, -2.5)]);
            line(&[(-7.5, 3.0), (-7.5, 7.5), (7.5, 7.5), (7.5, 3.0)]);
        }
        Icon::Settings => {
            for (y, knob) in [(-5.0, -2.5), (0.0, 3.5), (5.0, -0.5)] {
                line(&[(-8.0, y), (8.0, y)]);
                painter.circle_filled(at(knob, y), 2.4, color);
            }
        }
    }
}

pub fn check(painter: &egui::Painter, center: Pos2, color: Color32) {
    painter.add(egui::Shape::line(
        vec![
            center + vec2(-5.0, 0.0),
            center + vec2(-1.5, 3.5),
            center + vec2(5.0, -3.5),
        ],
        Stroke::new(2.0, color),
    ));
}

/// A sidebar entry: icon plus label, or the icon alone when `label` is `None`.
pub fn nav_item(
    ui: &mut egui::Ui,
    icon: Icon,
    label: Option<&str>,
    selected: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 38.0), egui::Sense::click());
    let painter = ui.painter();
    let fill = if selected {
        theme::ACCENT_FILL.gamma_multiply(0.7)
    } else if response.hovered() {
        theme::RAISED
    } else {
        Color32::TRANSPARENT
    };
    let outline = if response.has_focus() {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        Stroke::NONE
    };
    painter.rect(rect, 8, fill, outline, egui::StrokeKind::Inside);
    let color = if selected {
        Color32::WHITE
    } else {
        theme::TEXT
    };
    let x = match label {
        Some(_) => rect.left() + 22.0,
        None => rect.center().x,
    };
    paint(painter, icon, pos2(x, rect.center().y), color);
    if let Some(label) = label {
        painter.text(
            pos2(rect.left() + 42.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::TextStyle::Button.resolve(ui.style()),
            color,
        );
    }
    response
}
