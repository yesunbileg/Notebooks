//! One dark palette, the text styles and the fonts the desktop already uses.

use crate::data::Tone;
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};
use std::process::Command;
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(15, 17, 21);
pub const SURFACE: Color32 = Color32::from_rgb(23, 26, 33);
pub const RAISED: Color32 = Color32::from_rgb(36, 41, 52);
pub const BORDER: Color32 = Color32::from_rgb(48, 54, 68);
pub const TEXT: Color32 = Color32::from_rgb(230, 233, 240);
pub const MUTED: Color32 = Color32::from_rgb(154, 161, 178);
pub const ACCENT: Color32 = Color32::from_rgb(122, 144, 255);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(76, 99, 214);
pub const GOOD: Color32 = Color32::from_rgb(82, 201, 144);
pub const WARN: Color32 = Color32::from_rgb(235, 185, 86);
pub const BAD: Color32 = Color32::from_rgb(242, 112, 118);

pub fn tone(t: Tone) -> Color32 {
    match t {
        Tone::Good => GOOD,
        Tone::Info => ACCENT,
        Tone::Warn => WARN,
        Tone::Bad => BAD,
    }
}

/// The font fontconfig picks for `pattern`, so the app looks like the rest of the desktop.
fn system_font(pattern: &str) -> Option<FontData> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}", pattern])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (file, index) = text.split_once('\n')?;
    let lower = file.to_ascii_lowercase();
    if ![".ttf", ".otf", ".ttc"].iter().any(|e| lower.ends_with(e)) {
        return None;
    }
    let mut data = FontData::from_owned(std::fs::read(file).ok()?);
    // The upper half selects a named instance of a variable font, not a face.
    data.index = index.trim().parse::<u32>().ok()? & 0xffff;
    Some(data)
}

/// System fonts go first; egui's built-in fonts stay as fallback for symbols and emoji.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (family, pattern) in [
        (FontFamily::Proportional, "sans-serif:lang=mn"),
        (FontFamily::Monospace, "monospace:lang=mn"),
    ] {
        if let Some(data) = system_font(pattern) {
            let name = format!("system-{pattern}");
            fonts.font_data.insert(name.clone(), Arc::new(data));
            fonts.families.entry(family).or_default().insert(0, name);
        }
    }
    fonts
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        use egui::{FontFamily::Monospace, FontFamily::Proportional, FontId, TextStyle};
        for (text_style, size, family) in [
            (TextStyle::Body, 14.5, Proportional),
            (TextStyle::Button, 14.5, Proportional),
            (TextStyle::Heading, 22.0, Proportional),
            (TextStyle::Small, 12.0, Proportional),
            (TextStyle::Monospace, 13.0, Monospace),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::new(size, family));
        }
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 32.0;
        let v = &mut style.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.extreme_bg_color = Color32::from_rgb(10, 12, 16);
        v.selection.bg_fill = ACCENT_FILL.gamma_multiply(0.7);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.hyperlink_color = ACCENT;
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
        // Keyboard focus must be visible when moving with Tab.
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    });
}
