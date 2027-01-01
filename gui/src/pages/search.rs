//! Finds a chat by its title. Filters the loaded snapshot, so typing costs no I/O.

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
                let response =
                    widgets::field(ui, &mut view.forms.search, "Чатын гарчиг…", width, false);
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
                if archive.titles.is_empty() {
                    muted(ui, "Архивд чат алга.");
                }
            });
        },
    )
}
