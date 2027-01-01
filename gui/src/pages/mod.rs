//! The one view and its popups. They read a snapshot and push actions; nothing here does
//! I/O.

mod notebooklm;
mod overview;
mod providers;
mod search;
mod settings;
mod sqlite;

pub use notebooklm::limit_text;
pub use overview::overview;

use crate::{
    app::{Action, Forms},
    data::{Provider, Snapshot},
    icons::Icon,
    theme,
    widgets::{self, muted},
};
use eframe::egui::{self, Align, Color32, Layout, RichText};

/// What is shown over the view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Popup {
    Provider(Provider),
    Sqlite,
    NotebookLm,
    Search,
    Settings,
    /// Output of the last command.
    Log,
}

impl Popup {
    pub fn border(self) -> Color32 {
        match self {
            Self::NotebookLm => theme::ACCENT,
            _ => theme::BORDER,
        }
    }

    /// For `NOTEBOOKS_GUI_PAGE`, e.g. a compositor key that opens search directly.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "openai" => Self::Provider(Provider::OpenAi),
            "google" | "accounts" => Self::Provider(Provider::Google),
            "anthropic" => Self::Provider(Provider::Anthropic),
            "local" => Self::Provider(Provider::Local),
            "sqlite" => Self::Sqlite,
            "notebooklm" | "publish" => Self::NotebookLm,
            "search" => Self::Search,
            "settings" => Self::Settings,
            _ => return None,
        })
    }
}

/// What every popup needs.
pub struct View<'a> {
    pub s: &'a Snapshot,
    pub forms: &'a mut Forms,
    pub busy: bool,
    /// Problems counted by the last "Verify" of this session.
    pub verified: Option<usize>,
    /// Output of the current or last command.
    pub log: &'a [String],
    pub actions: &'a mut Vec<Action>,
}

impl View<'_> {
    /// A button that starts CLI commands, disabled while one is running.
    fn run(
        &mut self,
        ui: &mut egui::Ui,
        button: egui::Button<'_>,
        enabled: bool,
        title: &'static str,
        steps: &[&[&str]],
    ) {
        if ui.add_enabled(enabled && !self.busy, button).clicked() {
            self.actions.push(Action::run(title, steps));
        }
    }
}

/// Title row with a close button, then the scrolling body. Returns `true` on "×".
fn frame(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    title: &str,
    subtitle: Option<&str>,
    extra: impl FnOnce(&mut egui::Ui),
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut close = false;
    widgets::section(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(icon) = icon {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(20.0, 30.0), egui::Sense::hover());
                crate::icons::paint(ui.painter(), icon, rect.center(), theme::TEXT);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(4.0);
                ui.label(RichText::new(title).heading().strong());
                if let Some(subtitle) = subtitle {
                    muted(ui, subtitle);
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = widgets::icon_button(ui, Icon::Close, "Хаах (Esc)").clicked();
                extra(ui);
            });
        });
    });
    widgets::rule(ui);
    let height = (ui.ctx().content_rect().height() - 130.0).max(120.0);
    egui::ScrollArea::vertical()
        // Both, or a new popup stays as short as egui's default area (400 high).
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            body(ui);
        });
    close
}

/// Draws the popup's content. Returns `true` when its close button was pressed.
pub fn popup(ui: &mut egui::Ui, popup: Popup, view: &mut View<'_>) -> bool {
    match popup {
        Popup::Provider(provider) => providers::show(ui, provider, view),
        Popup::Sqlite => sqlite::show(ui, view),
        Popup::NotebookLm => notebooklm::show(ui, view),
        Popup::Search => search::show(ui, view),
        Popup::Settings => settings::show(ui, view),
        Popup::Log => {
            let log = view.log;
            frame(
                ui,
                None,
                "Гаралт",
                None,
                |ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(log.join("\n"));
                    }
                },
                |ui| {
                    widgets::section(ui, |ui| {
                        for line in log {
                            ui.add(egui::Label::new(RichText::new(line).monospace()).wrap());
                        }
                        if log.is_empty() {
                            muted(ui, "Одоогоор гаралт алга.");
                        }
                    });
                },
            )
        }
    }
}
