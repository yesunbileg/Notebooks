//! Line icons drawn with the painter: no icon font or image to load, and they stay sharp
//! at any fractional scale.

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Stroke, vec2};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Icon {
    Search,
    Settings,
    Refresh,
    Trash,
    Close,
    Database,
    Monitor,
    OpenAi,
    Google,
    Anthropic,
    NotebookLm,
}

/// Draws `icon` inside a 16×16 box around `c`.
pub fn paint(painter: &Painter, icon: Icon, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| at(x, y)).collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    // Angles in turns, clockwise from the right.
    let arc = |center: Pos2, rx: f32, ry: f32, from: f32, to: f32| {
        let points = (0..=16)
            .map(|i| {
                let a = TAU * (from + (to - from) * i as f32 / 16.0);
                center + vec2(rx * a.cos(), ry * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    let text = |s: &str, size: f32| {
        painter.text(
            c,
            Align2::CENTER_CENTER,
            s,
            FontId::proportional(size),
            color,
        );
    };
    match icon {
        Icon::Search => {
            painter.circle_stroke(at(-1.5, -1.5), 5.0, stroke);
            line(&[(2.2, 2.2), (6.5, 6.5)]);
        }
        Icon::Settings => {
            painter.circle_stroke(c, 2.2, stroke);
            painter.circle_stroke(c, 5.2, stroke);
            for i in 0..8 {
                let (sin, cos) = (TAU * i as f32 / 8.0).sin_cos();
                line(&[(5.2 * cos, 5.2 * sin), (7.4 * cos, 7.4 * sin)]);
            }
        }
        Icon::Refresh => {
            arc(c, 6.0, 6.0, 0.55, 0.95);
            arc(c, 6.0, 6.0, 0.05, 0.45);
            line(&[(6.0, -6.0), (5.7, -1.8), (1.8, -2.4)]);
            line(&[(-6.0, 6.0), (-5.7, 1.8), (-1.8, 2.4)]);
        }
        Icon::Trash => {
            line(&[(-6.0, -4.0), (6.0, -4.0)]);
            line(&[(-2.0, -4.0), (-2.0, -6.5), (2.0, -6.5), (2.0, -4.0)]);
            line(&[(-4.5, -4.0), (-3.8, 6.5), (3.8, 6.5), (4.5, -4.0)]);
        }
        Icon::Close => {
            line(&[(-4.5, -4.5), (4.5, 4.5)]);
            line(&[(4.5, -4.5), (-4.5, 4.5)]);
        }
        Icon::Database => {
            arc(at(0.0, -4.5), 6.0, 2.5, 0.0, 1.0);
            arc(at(0.0, 0.0), 6.0, 2.5, 0.0, 0.5);
            arc(at(0.0, 4.5), 6.0, 2.5, 0.0, 0.5);
            line(&[(-6.0, -4.5), (-6.0, 4.5)]);
            line(&[(6.0, -4.5), (6.0, 4.5)]);
        }
        Icon::Monitor => {
            line(&[
                (-7.0, -5.5),
                (7.0, -5.5),
                (7.0, 3.5),
                (-7.0, 3.5),
                (-7.0, -5.5),
            ]);
            line(&[(-3.5, 6.5), (3.5, 6.5)]);
            line(&[(0.0, 3.5), (0.0, 6.5)]);
        }
        Icon::OpenAi => {
            let corner = |i: usize, r: f32| {
                let (sin, cos) = (TAU * i as f32 / 6.0).sin_cos();
                (r * cos, r * sin)
            };
            for i in 0..6 {
                line(&[corner(i, 7.0), corner(i + 1, 7.0), corner(i + 3, 2.5)]);
            }
        }
        Icon::Google => text("G", 17.0),
        Icon::Anthropic => text("A\\", 15.0),
        Icon::NotebookLm => {
            for r in [7.5, 5.0, 2.5] {
                arc(at(0.0, 5.0), r, r + 2.0, 0.5, 1.0);
            }
        }
    }
}
