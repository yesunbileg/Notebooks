//! One dark palette, the text styles and the fonts the desktop already uses.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};
use std::process::Command;
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(19, 20, 23);
pub const HEADER: Color32 = Color32::from_rgb(23, 24, 27);
pub const SURFACE: Color32 = Color32::from_rgb(28, 29, 34);
pub const RAISED: Color32 = Color32::from_rgb(40, 42, 49);
pub const BORDER: Color32 = Color32::from_rgb(48, 50, 58);
pub const DOT: Color32 = Color32::from_rgb(44, 46, 53);
pub const TEXT: Color32 = Color32::from_rgb(230, 231, 236);
pub const MUTED: Color32 = Color32::from_rgb(150, 154, 166);
pub const ACCENT: Color32 = Color32::from_rgb(139, 92, 246);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(116, 72, 222);
pub const GOOD: Color32 = Color32::from_rgb(82, 201, 150);
pub const WARN: Color32 = Color32::from_rgb(217, 161, 74);
pub const BAD: Color32 = Color32::from_rgb(239, 100, 97);
pub const INFO: Color32 = Color32::from_rgb(56, 152, 196);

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
            (TextStyle::Body, 14.0, Proportional),
            (TextStyle::Button, 13.0, Proportional),
            (TextStyle::Heading, 17.0, Proportional),
            (TextStyle::Small, 12.0, Proportional),
            (TextStyle::Monospace, 12.5, Monospace),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::new(size, family));
        }
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(11.0, 5.0);
        style.spacing.interact_size.y = 28.0;
        let v = &mut style.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.extreme_bg_color = Color32::from_rgb(15, 16, 19);
        v.selection.bg_fill = ACCENT_FILL.gamma_multiply(0.6);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.hyperlink_color = ACCENT;
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(7);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        // Keyboard focus must be visible when moving with Tab.
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    });
}
