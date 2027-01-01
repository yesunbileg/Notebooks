//! One dark palette and the few widgets the pages share.

use crate::data::Tone;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

pub const BG: Color32 = Color32::from_rgb(15, 17, 21);
pub const SURFACE: Color32 = Color32::from_rgb(23, 26, 33);
pub const RAISED: Color32 = Color32::from_rgb(34, 38, 48);
pub const BORDER: Color32 = Color32::from_rgb(45, 50, 62);
pub const TEXT: Color32 = Color32::from_rgb(228, 231, 238);
pub const MUTED: Color32 = Color32::from_rgb(145, 152, 168);
pub const ACCENT: Color32 = Color32::from_rgb(106, 130, 251);
pub const GOOD: Color32 = Color32::from_rgb(76, 195, 138);
pub const WARN: Color32 = Color32::from_rgb(232, 180, 76);
pub const BAD: Color32 = Color32::from_rgb(240, 100, 108);

pub fn tone(t: Tone) -> Color32 {
    match t {
        Tone::Good => GOOD,
        Tone::Info => ACCENT,
        Tone::Warn => WARN,
        Tone::Bad => BAD,
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        use egui::{FontFamily::Proportional, FontId, TextStyle};
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(14.5, Proportional));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::new(14.5, Proportional));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(22.0, Proportional));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::new(12.0, Proportional));
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        let v = &mut style.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.extreme_bg_color = Color32::from_rgb(10, 12, 16);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
    });
}

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE)).fill(ACCENT)
}

pub fn muted(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(MUTED));
}

/// A used/limit meter that turns amber near the limit and red at it.
pub fn gauge(ui: &mut egui::Ui, title: &str, used: i64, limit: usize, note: &str) {
    card(ui, |ui| {
        muted(ui, title);
        ui.label(
            RichText::new(format!("{used} / {limit}"))
                .size(28.0)
                .strong(),
        );
        let ratio = used as f32 / limit.max(1) as f32;
        let color = if ratio >= 1.0 {
            BAD
        } else if ratio >= 0.9 {
            WARN
        } else {
            ACCENT
        };
        ui.add(
            egui::ProgressBar::new(ratio.min(1.0))
                .fill(color)
                .desired_height(8.0),
        );
        muted(ui, note);
    });
}
