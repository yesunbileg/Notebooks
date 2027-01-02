//! Finds a chat by its title, filtered from the loaded snapshot, and by the text of
//! its messages, read from the full-text index once per changed query.

use super::{View, frame};
use crate::{
    app::Action,
    data,
    icons::Icon,
    widgets::{self, muted},
};
use eframe::egui::{self, RichText};

const SHOWN: usize = 50;

pub fn show(ui: &mut egui::Ui, view: &mut View<'_>) -> bool {
    frame(
        ui,
        Some(Icon::Search),
        "Search chats",
        None,
        |_| {},
        |ui| {
            widgets::section(ui, |ui| {
                let width = ui.available_width();
                let response = widgets::field(
                    ui,
                    &mut view.forms.search,
                    "Гарчиг эсвэл мессежний үг…",
                    width,
                    false,
                );
                if std::mem::take(&mut view.forms.focus_search) {
                    response.request_focus();
                }
                let needle = view.forms.search.trim().to_lowercase();
                let archive = &view.s.archive;
                let mut found = archive
                    .titles
                    .iter()
                    .filter(|t| needle.is_empty() || t.title.to_lowercase().contains(&needle));
                for t in found.by_ref().take(SHOWN) {
                    let email = archive
                        .tallies
                        .iter()
                        .find(|a| a.service == t.service && a.account == t.account)
                        .and_then(|a| a.email.as_deref());
                    let from = match email {
                        Some(email) => format!("{} · {email}", t.service),
                        None => t.service.clone(),
                    };
                    let row = egui::Button::new(RichText::new(&t.title))
                        .right_text(RichText::new(from).small())
                        .truncate()
                        .frame_when_inactive(false)
                        .min_size(egui::vec2(ui.available_width(), 28.0));
                    if ui.add(row).on_hover_text("Гарчгийг хуулах").clicked() {
                        view.actions.push(Action::Copy(t.title.clone()));
                    }
                }
                let more = found.count();
                if more > 0 {
                    muted(ui, format!("+{} дахиад", data::count(more as i64)));
                }
                if needle != view.forms.found.0 {
                    let hits = if needle.chars().count() < 2 {
                        Vec::new()
                    } else {
                        // An archive that cannot be read yet simply has no hits.
                        notebooks::search::open(&view.s.root)
                            .and_then(|db| notebooks::search::find(&db, &needle, SHOWN))
                            .unwrap_or_default()
                    };
                    view.forms.found = (needle.clone(), hits);
                }
                // Title matches are already listed above.
                for hit in view.forms.found.1.iter().filter(|h| !h.snippet.is_empty()) {
                    let row = egui::Button::new(RichText::new(&hit.title))
                        .right_text(RichText::new(&hit.service).small())
                        .truncate()
                        .frame_when_inactive(false)
                        .min_size(egui::vec2(ui.available_width(), 28.0));
                    if ui.add(row).on_hover_text(&hit.snippet).clicked() {
                        view.actions.push(Action::Copy(hit.title.clone()));
                    }
                    muted(ui, &hit.snippet);
                }
                if archive.titles.is_empty() {
                    muted(ui, "Архивд чат алга.");
                }
            });
        },
    )
}
