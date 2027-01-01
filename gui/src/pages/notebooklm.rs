//! The popup of the destination: session, fill level, notebook, limits and publishing.

use super::{View, frame, overview::session_pill};
use crate::{
    app::Action,
    data::{self, AccountView},
    icons::Icon,
    theme,
    widgets::{self, colored, muted, pill, primary},
};
use eframe::egui::{self, Align, Layout};

const SITE: &str = "https://notebooklm.google.com/";

/// A setting on the left, its control on the right.
fn line(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        muted(ui, title);
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

fn notebook(ui: &mut egui::Ui, view: &mut View<'_>, account: Option<&AccountView>) {
    let s = view.s;
    if let Some((id, name)) = &s.overview.notebook {
        let short: String = id.chars().take(8).collect();
        line(ui, "Default notebook", |ui| {
            ui.add_enabled_ui(false, |ui| {
                egui::ComboBox::from_id_salt("notebook")
                    .selected_text(format!("{name} ({short})"))
                    .width(220.0_f32.min(ui.available_width() - 40.0))
                    .show_ui(ui, |_| {});
            })
            .response
            .on_disabled_hover_text("Архив эхний publish-ээс энэ notebook-т холбогдсон");
            if ui.button("Web").on_hover_text("Вэб дээр нээх").clicked() {
                view.actions.push(Action::Open(format!(
                    "https://notebook.google.com/notebook/{id}"
                )));
            }
        });
        return;
    }
    let chosen = data::notebook_id(&view.forms.notebook).map(str::to_owned);
    line(ui, "Default notebook", |ui| {
        let title = view
            .forms
            .notebooks
            .iter()
            .find(|(id, _)| chosen.as_ref() == Some(id))
            .map_or("Сонгоогүй", |(_, title)| title);
        egui::ComboBox::from_id_salt("notebook")
            .selected_text(title)
            .width(220.0_f32.min(ui.available_width() - 60.0))
            .show_ui(ui, |ui| {
                for (id, title) in &view.forms.notebooks {
                    if ui
                        .selectable_label(chosen.as_ref() == Some(id), title)
                        .clicked()
                    {
                        view.forms.notebook.clone_from(id);
                    }
                }
            });
        if ui
            .add_enabled(!view.busy && account.is_some(), egui::Button::new("List"))
            .on_hover_text("Notebook жагсаалт татах")
            .clicked()
            && let Some(a) = account
        {
            view.actions.push(Action::ListNotebooks(a.id.clone()));
        }
    });
    ui.horizontal(|ui| {
        let width = ui.available_width();
        widgets::field(
            ui,
            &mut view.forms.notebook,
            "эсвэл notebook URL / ID",
            width,
            true,
        );
    });
    if !view.forms.notebook.trim().is_empty() && chosen.is_none() {
        colored(ui, theme::WARN, "Notebook-ийн хаяг эсвэл ID биш байна.");
    }
}

/// A number saved when the field is left. Empty means "use the default".
fn number(
    ui: &mut egui::Ui,
    title: &str,
    text: &mut String,
    hint: &str,
    current: Option<usize>,
    all: bool,
) -> Option<Option<usize>> {
    let mut saved = None;
    line(ui, title, |ui| {
        let response = widgets::field(ui, text, hint, 56.0, false);
        if response.lost_focus() {
            let typed = text.trim();
            let value = match typed {
                "" => Some(None),
                "all" if all => Some(Some(usize::MAX)),
                _ => typed.parse().ok().filter(|&n| n > 0 || all).map(Some),
            };
            match value {
                Some(value) if value != current => saved = Some(value),
                Some(_) => {}
                // Not a number: show what is in effect again.
                None => *text = limit_text(current),
            }
        }
    });
    saved
}

/// The text of a limit field.
pub fn limit_text(value: Option<usize>) -> String {
    match value {
        Some(usize::MAX) => "all".to_owned(),
        Some(n) => n.to_string(),
        None => String::new(),
    }
}

fn limits(ui: &mut egui::Ui, view: &mut View<'_>, account: Option<&AccountView>) {
    let s = view.s;
    let plan = account.map(|a| a.settings.plan).unwrap_or_default();
    let (max_notes, max_sources) = plan.limits();
    ui.add_enabled_ui(account.is_some(), |ui| {
        let current = account.and_then(|a| a.settings.notes);
        let saved = number(
            ui,
            "Note limit",
            &mut view.forms.notes,
            &max_notes.to_string(),
            current,
            false,
        );
        if let (Some(value), Some(a)) = (saved, account) {
            let id = a.id.clone();
            view.actions.push(Action::change(move |c| {
                c.accounts.entry(id).or_default().notes = value;
            }));
        }
    });
    let saved = number(
        ui,
        "Recent notes",
        &mut view.forms.recent,
        "100",
        s.config.recent_notes,
        true,
    );
    if let Some(value) = saved {
        view.actions
            .push(Action::change(move |c| c.recent_notes = value));
    }
    ui.add_enabled_ui(account.is_some(), |ui| {
        let current = account.and_then(|a| a.settings.sources);
        let saved = number(
            ui,
            "Source limit",
            &mut view.forms.sources,
            &max_sources.to_string(),
            current,
            false,
        );
        if let (Some(value), Some(a)) = (saved, account) {
            let id = a.id.clone();
            view.actions.push(Action::change(move |c| {
                c.accounts.entry(id).or_default().sources = value;
            }));
        }
    });
    muted(
        ui,
        format!(
            "Plan-ий дээд хэмжээ: {max_notes} note / {max_sources} source (Тохиргоо дотор). \
             Recent: хамгийн шинэ хэдэн чат note хэвээр үлдэх («all» = бүгд)."
        ),
    );
}

fn switch_account(ui: &mut egui::Ui, view: &mut View<'_>) {
    let s = view.s;
    ui.menu_button("Switch account", |ui| {
        if s.overview.account.is_some() {
            muted(ui, "Энэ архив нэг account-д холбогдсон.");
            if ui
                .add_enabled(!view.busy, egui::Button::new("Өөр архив хавтас…"))
                .clicked()
            {
                view.actions.push(Action::Browse);
            }
            return;
        }
        if s.accounts.is_empty() {
            muted(ui, "Account алга. «Save from Brave» дарна.");
        }
        for a in &s.accounts {
            if ui.selectable_label(a.is_default, a.name()).clicked() {
                let id = a.id.clone();
                view.actions.push(Action::change(move |c| {
                    c.accounts.entry(id.clone()).or_default();
                    c.default_account = Some(id);
                }));
            }
        }
    });
}

pub fn show(ui: &mut egui::Ui, view: &mut View<'_>) -> bool {
    let s = view.s;
    let account = s.publish_account();
    let (color, text) = session_pill(account.map(AccountView::session));
    let who = account.map_or_else(|| "Google account алга".to_owned(), AccountView::who);
    frame(
        ui,
        Some(Icon::NotebookLm),
        "NotebookLM",
        Some(&who),
        |ui| pill(ui, color, text),
        |ui| {
            widgets::section(ui, |ui| {
                widgets::meter(ui, "Notes", s.overview.notes, s.limits.notes, None);
                let summ = format!("Summ: {}", s.archive.summaries);
                widgets::meter(
                    ui,
                    "Text sources",
                    s.sources_used(),
                    s.limits.sources,
                    Some(&summ),
                );
                if let Some(c) = account.and_then(|a| a.checked.as_ref())
                    && !c.valid
                {
                    colored(ui, theme::BAD, &c.detail);
                }
            });
            widgets::rule(ui);
            widgets::section(ui, |ui| {
                notebook(ui, view, account);
                line(ui, "Keep-alive", |ui| {
                    muted(ui, "Rotate every 8 min");
                    let mut on = s.timer;
                    if widgets::switch(ui, &mut on, "Keep-alive")
                        .on_hover_text(
                            "systemd --user timer. Brave ижил session-ийг ашигласаар байвал \
                             logout болж болзошгүй: private цонхноос хадгалаад хаа.",
                        )
                        .changed()
                    {
                        view.actions.push(Action::Timer(on));
                    }
                });
                limits(ui, view, account);
            });
            widgets::rule(ui);
            widgets::section(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let session = account.filter(|a| a.has_session);
                    if ui
                        .add_enabled(
                            session.is_some() && !view.busy,
                            egui::Button::new("Check session"),
                        )
                        .clicked()
                        && let Some(a) = session
                    {
                        view.actions
                            .push(Action::run("Check session", &[&["session", &a.id]]));
                    }
                    if ui
                        .button("Save from Brave")
                        .on_hover_text("NotebookLM-ийг нээнэ; extension дээр Save дарна")
                        .clicked()
                    {
                        if s.host.is_none() {
                            view.actions.push(Action::ConnectBrowser);
                        }
                        view.actions.push(Action::Web(SITE));
                    }
                    switch_account(ui, view);
                    // The bound notebook, else the one chosen above for the first time.
                    let bound = s.overview.notebook.as_ref().map(|(id, _)| id.as_str());
                    let command = session
                        .zip(bound.or_else(|| data::notebook_id(&view.forms.notebook)))
                        .map(|(a, notebook)| {
                            vec!["publish".into(), a.id.clone(), notebook.to_owned()]
                        });
                    let ready = !view.busy && !s.overview.busy && s.overview.exists;
                    if ui
                        .add_enabled(ready && command.is_some(), primary("Sync / Publish"))
                        .on_disabled_hover_text("Архив, session, notebook гурав хэрэгтэй")
                        .clicked()
                        && let Some(command) = command
                    {
                        view.actions
                            .push(Action::Run("Publish".into(), vec![command]));
                    }
                });
                muted(
                    ui,
                    "Note-ыг зөвхөн агуулга нь text source дотроос яг уншигдсаны дараа устгана.",
                );
            });
        },
    )
}
