use super::command;
use crate::{
    app::{Action, Page},
    data::{self, Next, Snapshot, Tone},
    theme,
    widgets::{card, colored, gauge, muted, page_title, primary, section, step},
};
use eframe::egui::{self, RichText};

/// The first-run path: each step says what to do and offers the button that does it.
fn getting_started(ui: &mut egui::Ui, s: &Snapshot, busy: bool, actions: &mut Vec<Action>) {
    let o = &s.overview;
    // Only the first unfinished step gets the prominent button.
    let current = [
        o.exists,
        s.extension_connected(),
        s.has_session(),
        o.conversations > 0,
        o.notebook.is_some(),
    ]
    .iter()
    .position(|done| !done);
    let action = |step: usize, text: &'static str| {
        if current == Some(step) {
            primary(text)
        } else {
            egui::Button::new(text)
        }
    };
    card(ui, |ui| {
        section(ui, "Эхлэх алхмууд");
        step(ui, 1, o.exists, "Архив үүсгэх", |ui| {
            if !o.exists {
                muted(ui, s.root.display().to_string());
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, action(0, "Энд үүсгэх")).clicked() {
                        actions.push(Action::Run("Setup", vec![command(&["setup"])]));
                    }
                    if ui.button("Өөр хавтас…").clicked() {
                        actions.push(Action::Browse);
                    }
                });
            }
        });
        step(
            ui,
            2,
            s.extension_connected(),
            "Brave extension холбох",
            |ui| {
                if !s.extension_connected() {
                    muted(
                        ui,
                        "Холболтыг бүртгээд brave://extensions › Developer mode › Load unpacked.",
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(action(1, "Холболт бүртгэх")).clicked() {
                            actions.push(Action::ConnectBrowser);
                        }
                        if ui.button("Дэлгэрэнгүй").clicked() {
                            actions.push(Action::Go(Page::Settings));
                        }
                    });
                }
            },
        );
        step(
            ui,
            3,
            s.has_session(),
            "NotebookLM session хадгалах",
            |ui| {
                if !s.has_session() {
                    muted(
                        ui,
                        "notebook.google.com нээгээд extension дээр «Save NotebookLM session» дарна. \
                     Энэ дэлгэц өөрөө шинэчлэгдэнэ.",
                    );
                }
            },
        );
        step(
            ui,
            4,
            o.conversations > 0,
            "Чатаа цуглуулах",
            |ui| {
                if o.conversations == 0 {
                    muted(ui, "Codex, OpenCode, Agy. Web чатыг extension-оос.");
                    if ui
                        .add_enabled(o.exists && !busy, action(3, "Sync + Build"))
                        .clicked()
                    {
                        actions.push(Action::Run(
                            "Sync + Build",
                            vec![command(&["sync"]), command(&["build"])],
                        ));
                    }
                }
            },
        );
        step(
            ui,
            5,
            o.notebook.is_some(),
            "NotebookLM руу publish",
            |ui| {
                if o.notebook.is_none()
                    && ui
                        .add_enabled(s.has_session(), action(4, "Publish нээх"))
                        .clicked()
                {
                    actions.push(Action::Go(Page::Publish));
                }
            },
        );
    });
}

fn status(ui: &mut egui::Ui, s: &Snapshot, busy: bool, actions: &mut Vec<Action>) {
    let advice = data::advice(s);
    card(ui, |ui| {
        ui.label(
            RichText::new(advice.title)
                .size(18.0)
                .strong()
                .color(theme::tone(advice.tone)),
        );
        ui.label(advice.detail);
        let label = match advice.next {
            Next::Nothing => return,
            Next::Setup => "Архив үүсгэх",
            Next::Connect => "Extension холбох",
            Next::Accounts => "Account харах",
            Next::Publish => "Publish нээх",
        };
        if ui.add_enabled(!busy, primary(label)).clicked() {
            actions.push(match advice.next {
                Next::Setup => Action::Run("Setup", vec![command(&["setup"])]),
                Next::Connect => Action::ConnectBrowser,
                Next::Accounts => Action::Go(Page::Accounts),
                Next::Publish | Next::Nothing => Action::Go(Page::Publish),
            });
        }
    });
}

fn stats(ui: &mut egui::Ui, s: &Snapshot) {
    let o = &s.overview;
    let values = [
        ("Чат", o.conversations),
        ("Мессеж", o.messages),
        ("Source-д нэгтгэсэн", o.sealed),
    ];
    let columns = if ui.available_width() < 420.0 { 1 } else { 3 };
    for row in values.chunks(columns) {
        ui.columns(columns, |c| {
            for (ui, (name, value)) in c.iter_mut().zip(row) {
                card(ui, |ui| {
                    muted(ui, *name);
                    ui.label(RichText::new(value.to_string()).size(24.0).strong());
                });
            }
        });
    }
}

pub fn overview(ui: &mut egui::Ui, s: &Snapshot, busy: bool, actions: &mut Vec<Action>) {
    page_title(ui, "Тойм", "Архив болон NotebookLM-ийн одоогийн байдал");
    if !s.secret_tool {
        card(ui, |ui| {
            colored(
                ui,
                theme::BAD,
                "`secret-tool` алга: sudo pacman -S libsecret gnome-keyring",
            );
        });
    }
    if !s.onboarded() {
        getting_started(ui, s, busy, actions);
    }
    // While the checklist is the guide, only report states it cannot show.
    if s.onboarded() || data::advice(s).tone == Tone::Bad {
        status(ui, s, busy, actions);
    }
    if !s.overview.exists {
        return;
    }
    stats(ui, s);
    let o = &s.overview;
    let columns = if ui.available_width() < 520.0 { 1 } else { 2 };
    ui.columns(columns, |c| {
        gauge(
            &mut c[0],
            "Note sources",
            o.notes,
            s.limits.notes,
            "Энэ хэрэгслийн хөтөлж буй note",
        );
        gauge(
            &mut c[columns - 1],
            "Бусад sources",
            o.remote_sources.unwrap_or(o.sources),
            s.limits.sources,
            "Сүүлийн publish-ийн байдлаар",
        );
    });
    if let Some((id, name)) = &o.notebook {
        card(ui, |ui| {
            muted(ui, "Notebook");
            ui.label(RichText::new(name).strong());
            let url = format!("https://notebook.google.com/notebook/{id}");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Вэб дээр нээх").clicked() {
                    actions.push(Action::Open(url.clone()));
                }
                if ui.button("Холбоос хуулах").clicked() {
                    actions.push(Action::Copy(url.clone()));
                }
            });
            muted(
                ui,
                format!(
                    "Notebook тоо: {} · Probe: {}",
                    o.notebooks,
                    o.probe.as_deref().unwrap_or("хийгээгүй")
                ),
            );
        });
    }
}
