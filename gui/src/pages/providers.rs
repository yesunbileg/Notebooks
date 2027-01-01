//! The popup of a source card: its accounts or local tools.

use super::{View, frame};
use crate::{
    app::{Action, Confirm},
    data::{self, Provider, Row},
    icons::Icon,
    theme,
    widgets::{self, colored, muted, primary},
};
use eframe::egui::{self, Align, Layout, RichText, Sense, vec2};
use notebooks::config::{DEFAULT_PARALLEL, MAX_PARALLEL};

fn row(ui: &mut egui::Ui, row: &Row, view: &mut View<'_>) {
    let local = row.site().is_none();
    ui.horizontal(|ui| {
        // The controls keep their place; a long address is cut instead.
        let text = (ui.available_width() - 130.0).max(100.0);
        ui.vertical(|ui| {
            ui.set_width(text);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(RichText::new(&row.name).strong()).truncate());
            ui.horizontal(|ui| {
                let color = match row {
                    _ if row.skipped => theme::MUTED,
                    _ if row.pending > 0 => theme::WARN,
                    _ => theme::GOOD,
                };
                let (dot, _) = ui.allocate_exact_size(vec2(6.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(RichText::new(row.status()).small().color(color));
            });
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(!local && !view.busy, |ui| {
                let tip = if local {
                    "Local tool-ийг унтраалгаар алгасна"
                } else {
                    "Unlink"
                };
                if widgets::icon_button(ui, Icon::Trash, tip).clicked() {
                    view.actions.push(Action::Confirm(Confirm {
                        title: "Account салгах уу?",
                        body: "Sync зогсож, тохиргоо болон (Google бол) NotebookLM session устна. \
                               Архив дахь чатууд хэвээр. Унтраалгаар дахин асааж болно.",
                        button: "Салгах",
                        action: Box::new(Action::Unlink(row.services, row.account.clone())),
                    }));
                }
            });
            ui.add_enabled_ui(!row.skipped && !view.busy, |ui| {
                let tip = if local {
                    "Энэ tool-ийг sync хийх"
                } else {
                    "Сайтыг нээх (extension-оос Sync)"
                };
                if widgets::icon_button(ui, Icon::Refresh, tip).clicked() {
                    view.actions.push(match (row.site(), row.services.first()) {
                        (Some(site), _) => Action::Web(site),
                        (None, Some(tool)) => Action::run("Sync Local", &[&["sync", tool]]),
                        (None, None) => return,
                    });
                }
            });
            let mut on = !row.skipped;
            if widgets::switch(ui, &mut on, &row.name)
                .on_hover_text(if on {
                    "Sync хийнэ"
                } else {
                    "Алгасна"
                })
                .changed()
            {
                let (services, account) = (row.services, row.account.clone());
                view.actions.push(Action::change(move |c| {
                    for service in services {
                        c.set_skipped(service, &account, !on);
                    }
                }));
            }
        });
    });
}

fn parallel(ui: &mut egui::Ui, view: &mut View<'_>) {
    let now = view.s.config.parallel.unwrap_or(DEFAULT_PARALLEL);
    let mut next = now;
    muted(ui, "Parallel accounts");
    if ui
        .add_enabled(now > 1, egui::Button::new("−").min_size(vec2(28.0, 28.0)))
        .clicked()
    {
        next -= 1;
    }
    ui.label(RichText::new(now.to_string()).strong());
    if ui
        .add_enabled(
            now < MAX_PARALLEL,
            egui::Button::new("+").min_size(vec2(28.0, 28.0)),
        )
        .clicked()
    {
        next += 1;
    }
    if next != now {
        view.actions
            .push(Action::change(move |c| c.parallel = Some(next)));
    }
}

pub fn show(ui: &mut egui::Ui, provider: Provider, view: &mut View<'_>) -> bool {
    let title = if provider == Provider::Local {
        "Local tools".to_owned()
    } else {
        format!("{} accounts", provider.name())
    };
    let rows = data::rows(provider, &view.s.config, &view.s.archive);
    frame(
        ui,
        None,
        &title,
        None,
        |_| {},
        |ui| {
            if rows.is_empty() {
                widgets::section(ui, |ui| {
                    muted(
                        ui,
                        "Account алга. Brave дээр сайтад нэвтэрч, Notebooks extension-оос \
                         Sync дарвал энд гарч ирнэ.",
                    );
                });
            }
            for r in &rows {
                widgets::section(ui, |ui| {
                    ui.push_id((r.services, &r.account), |ui| row(ui, r, view));
                });
                widgets::rule(ui);
            }
            widgets::section(ui, |ui| {
                if provider == Provider::Local {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let ready = view.s.overview.exists && rows.iter().any(|r| !r.skipped);
                            view.run(ui, primary("Sync Local"), ready, "Sync Local", &[&["sync"]]);
                        });
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    parallel(ui, view);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let site = rows.iter().find(|r| !r.skipped).and_then(Row::site);
                        let label = format!("Sync {}", provider.name());
                        if ui.add_enabled(site.is_some(), primary(&label)).clicked()
                            && let Some(site) = site
                        {
                            view.actions.push(Action::Web(site));
                        }
                    });
                });
                colored(
                    ui,
                    theme::MUTED,
                    "Web чатыг зөвхөн Brave extension татна: Sync нь сайтыг нээнэ, дараа нь \
                     extension дээр Sync дарна.",
                );
            });
        },
    )
}
