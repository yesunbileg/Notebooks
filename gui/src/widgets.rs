//! The few building blocks the view and its popups share.

use crate::{
    icons::{self, Icon},
    theme,
};
use eframe::egui::{
    self, Align, Align2, Color32, Layout, Margin, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, pos2, vec2,
};

pub fn muted(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(theme::MUTED));
}

pub fn colored(ui: &mut egui::Ui, color: Color32, text: impl Into<String>) {
    ui.label(RichText::new(text).color(color));
}

/// A rounded label such as "Session OK".
pub fn pill(ui: &mut egui::Ui, color: Color32, text: &str) {
    // Painted by hand: a frame would stretch to the height of a centred header row.
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = galley.size() + vec2(18.0, 5.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, 10, color.gamma_multiply(0.16));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// The one button that moves the user forward.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(theme::ACCENT_FILL)
        .stroke(Stroke::NONE)
}

/// A square button showing only an icon.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    let enabled = ui.is_enabled();
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(rect, 7, theme::RAISED);
    }
    let color = if enabled { theme::TEXT } else { theme::BORDER };
    icons::paint(ui.painter(), icon, rect.center(), color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    response.on_hover_text(tip)
}

/// An on/off switch.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, label)
    });
    let t = ui.ctx().animate_bool(response.id, *on);
    let track = if *on {
        theme::ACCENT_FILL
    } else {
        theme::RAISED
    };
    let outline = if response.has_focus() {
        theme::TEXT
    } else {
        theme::BORDER
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        10,
        track,
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
    let x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    painter.circle_filled(pos2(x, rect.center().y), 7.0, Color32::WHITE);
    response
}

/// Amber near the limit, red past it.
pub fn fill_color(used: i64, limit: usize) -> Color32 {
    let limit = limit as i64;
    if used > limit {
        theme::BAD
    } else if used * 10 >= limit * 9 {
        theme::WARN
    } else {
        theme::ACCENT
    }
}

/// A track with a fill. Zero draws no fill at all, not even a dot.
pub fn bar(painter: &egui::Painter, rect: Rect, used: i64, limit: usize) {
    painter.rect_filled(rect, 3, theme::RAISED);
    let ratio = (used.max(0) as f32 / limit.max(1) as f32).min(1.0);
    if ratio > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * ratio).max(2.0));
        painter.rect_filled(fill, 3, fill_color(used, limit));
    }
}

/// "Notes 12 / 500" over its bar.
pub fn meter(ui: &mut egui::Ui, title: &str, used: i64, limit: usize, extra: Option<&str>) {
    ui.horizontal(|ui| {
        muted(ui, title);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(format!("{used} / {limit}"));
            if let Some(extra) = extra {
                pill(ui, theme::MUTED, extra);
            }
        });
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    bar(ui.painter(), rect, used, limit);
}

/// Replaces the field with the clipboard: focus it, then ask the window for a paste,
/// which arrives as an ordinary paste event on the next frame.
fn paste_into(ui: &egui::Ui, field: &Response, text: &mut String) {
    text.clear();
    field.request_focus();
    ui.ctx()
        .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
}

/// A one line text field with a right-click menu and, optionally, a visible paste button.
pub fn field(
    ui: &mut egui::Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    paste_button: bool,
) -> Response {
    let reserved = if paste_button { 84.0 } else { 0.0 };
    let width = width.min(ui.available_width() - 20.0 - reserved).max(48.0);
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(width)
            .margin(Margin::symmetric(8, 5)),
    );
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
    response
}

/// Enter pressed in a [`field`].
pub fn entered(ui: &egui::Ui, response: &Response) -> bool {
    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn dialog_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style())
        .inner_margin(Margin::same(18))
        .corner_radius(12)
}

/// A small dialog that appears at once, above any popup.
pub fn dialog<R>(
    ctx: &egui::Context,
    id: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::ModalResponse<R> {
    egui::Modal::new(egui::Id::unique(id))
        .frame(dialog_frame(ctx))
        .show(ctx, add)
}

/// Width of a popup: about half the window, but never cramped or wider than it.
pub fn popup_width(window: f32) -> f32 {
    (window * 0.5).clamp(460.0, 640.0).min(window - 24.0)
}

/// A centred popup over a dimmed backdrop. `t` runs 0→1 while opening and back while
/// closing; it fades and rises with it.
pub fn popup<R>(
    ctx: &egui::Context,
    t: f32,
    border: Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::ModalResponse<R> {
    let id = egui::Id::unique("popup");
    let area = egui::Modal::default_area(id)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, (1.0 - t) * 14.0))
        .fade_in(false);
    let frame = dialog_frame(ctx)
        .stroke(Stroke::new(1.0, border))
        .inner_margin(Margin::ZERO);
    egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha((150.0 * t) as u8))
        .show(ctx, |ui| {
            ui.multiply_opacity(t);
            ui.set_width(popup_width(ctx.content_rect().width()));
            add(ui)
        })
}

/// A thin full-width rule between popup sections.
pub fn rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme::BORDER),
    );
}

/// A padded popup section.
pub fn section<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(18, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}
