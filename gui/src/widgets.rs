//! The few building blocks every page shares.

use crate::{icons, theme};
use eframe::egui::{self, Color32, Margin, RichText, Stroke};

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // `ui.columns` justifies, which would spread a wrapped label letter by letter.
            ui.vertical(add).inner
        })
        .inner
}

pub fn page_title(ui: &mut egui::Ui, text: &str, about: &str) {
    ui.heading(text);
    muted(ui, about);
    ui.add_space(6.0);
}

pub fn section(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong());
}

pub fn muted(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(theme::MUTED));
}

pub fn colored(ui: &mut egui::Ui, color: Color32, text: impl Into<String>) {
    ui.label(RichText::new(text).color(color));
}

pub fn badge(ui: &mut egui::Ui, color: Color32, text: &str) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.18))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(color));
        });
}

/// The one button on a card that moves the user forward.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE)).fill(theme::ACCENT_FILL)
}

/// A dialog with comfortable padding.
pub fn modal<R>(
    ctx: &egui::Context,
    id: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::ModalResponse<R> {
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(Margin::same(18));
    egui::Modal::new(egui::Id::unique(id))
        .frame(frame)
        .show(ctx, add)
}

/// Replaces the field with the clipboard: focus it, then ask the window for a paste,
/// which arrives as an ordinary paste event on the next frame.
fn paste_into(ui: &egui::Ui, field: &egui::Response, text: &mut String) {
    text.clear();
    field.request_focus();
    ui.ctx()
        .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
}

/// A one line text field with a right-click menu and, optionally, a visible paste button.
/// Returns `true` when the user pressed Enter in it.
pub fn field(
    ui: &mut egui::Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    paste_button: bool,
) -> bool {
    let width = width.min(ui.available_width() - 16.0).max(80.0);
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(width)
            .margin(Margin::symmetric(8, 7)),
    );
    let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    response.context_menu(|ui| {
        if ui.button("Буулгах    Ctrl+V").clicked() {
            paste_into(ui, &response, text);
        }
        if ui
            .add_enabled(!text.is_empty(), egui::Button::new("Бүгдийг хуулах"))
            .clicked()
        {
            ui.ctx().copy_text(text.clone());
        }
        if ui
            .add_enabled(!text.is_empty(), egui::Button::new("Цэвэрлэх"))
            .clicked()
        {
            text.clear();
        }
    });
    if paste_button && ui.button("Буулгах").clicked() {
        paste_into(ui, &response, text);
    }
    entered
}

/// A used/limit meter that turns amber near the limit and red at it.
pub fn gauge(ui: &mut egui::Ui, title: &str, used: i64, limit: usize, note: &str) {
    card(ui, |ui| {
        muted(ui, title);
        ui.label(
            RichText::new(format!("{used} / {limit}"))
                .size(26.0)
                .strong(),
        );
        let ratio = used as f32 / limit.max(1) as f32;
        let color = if ratio >= 1.0 {
            theme::BAD
        } else if ratio >= 0.9 {
            theme::WARN
        } else {
            theme::ACCENT
        };
        ui.add(
            egui::ProgressBar::new(ratio.min(1.0))
                // An empty bar still draws a dot of fill.
                .fill(if used > 0 {
                    color
                } else {
                    Color32::TRANSPARENT
                })
                .desired_height(8.0),
        );
        muted(ui, note);
    });
}

/// A numbered step; done steps show a check mark. `add` draws its body.
pub fn step(
    ui: &mut egui::Ui,
    number: usize,
    done: bool,
    title: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        if done {
            ui.painter().circle_filled(rect.center(), 13.0, theme::GOOD);
            icons::check(ui.painter(), rect.center(), theme::BG);
        } else {
            ui.painter()
                .circle_filled(rect.center(), 13.0, theme::ACCENT_FILL);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                number.to_string(),
                egui::FontId::proportional(13.0),
                Color32::WHITE,
            );
        }
        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.label(RichText::new(title).strong());
            add(ui);
        });
    });
}
