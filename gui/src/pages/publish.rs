use super::command;
use crate::{
    app::{Action, Confirm, Forms, Page},
    data::{self, Snapshot},
    theme,
    widgets::{card, colored, field, muted, page_title, primary, step},
};
use eframe::egui::{self, RichText};

fn collect(ui: &mut egui::Ui, s: &Snapshot, ready: bool, actions: &mut Vec<Action>) {
    let mut run = |ui: &mut egui::Ui, button: egui::Button<'_>, title, steps| {
        if ui.add_enabled(ready, button).clicked() {
            actions.push(Action::Run(title, steps));
        }
    };
    step(
        ui,
        1,
        s.overview.conversations > 0,
        "Чат цуглуулах",
        |ui| {
            muted(ui, "Codex, OpenCode, Agy-г уншаад part болгоно.");
            ui.horizontal_wrapped(|ui| {
                run(
                    ui,
                    primary("Sync + Build"),
                    "Sync + Build",
                    vec![command(&["sync"]), command(&["build"])],
                );
                for (title, word) in [
                    ("Sync", "sync"),
                    ("Build", "build"),
                    ("Тооцоо", "plan"),
                    ("Архив шалгах", "verify"),
                ] {
                    run(ui, egui::Button::new(title), title, vec![command(&[word])]);
                }
            });
        },
    );
}

/// Step 2. Returns the notebook to publish into, once one is known.
fn choose<'a>(
    ui: &mut egui::Ui,
    s: &'a Snapshot,
    forms: &'a mut Forms,
    account: &str,
    busy: bool,
    actions: &mut Vec<Action>,
) -> Option<&'a str> {
    if let Some((id, name)) = &s.overview.notebook {
        step(ui, 2, true, "Notebook", |ui| {
            ui.label(RichText::new(name).strong());
            if ui.button("Вэб дээр нээх").clicked() {
                actions.push(Action::Open(format!(
                    "https://notebook.google.com/notebook/{id}"
                )));
            }
        });
        return Some(id);
    }
    let chosen = data::notebook_id(&forms.notebook).is_some();
    step(ui, 2, chosen, "Notebook сонгох", |ui| {
        muted(
            ui,
            "Browser-ийн хаягийг шууд буулгаж болно, эсвэл жагсаалтаас сонгоно.",
        );
        ui.horizontal_wrapped(|ui| {
            field(
                ui,
                &mut forms.notebook,
                "Notebook URL эсвэл ID",
                340.0,
                true,
            );
            if ui
                .add_enabled(!busy, egui::Button::new("Жагсаалт татах"))
                .clicked()
            {
                actions.push(Action::ListNotebooks(account.to_owned()));
            }
        });
        if !forms.notebook.trim().is_empty() && !chosen {
            colored(ui, theme::WARN, "Notebook-ийн хаяг эсвэл ID биш байна.");
        }
        for (id, name) in &forms.notebooks {
            if ui
                .radio(data::notebook_id(&forms.notebook) == Some(id), name)
                .on_hover_text(id)
                .clicked()
            {
                forms.notebook.clone_from(id);
            }
        }
    });
    data::notebook_id(&forms.notebook)
}

pub fn publish(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    page_title(ui, "Publish", "Дээрээс доош дарааллаар нь");
    let ready = s.overview.exists && !busy;
    if !s.overview.exists {
        card(ui, |ui| {
            colored(ui, theme::WARN, "Эхлээд архив үүсгэнэ.");
            if ui.add(primary("Эхлэх алхмууд")).clicked() {
                actions.push(Action::Go(Page::Overview));
            }
        });
        return;
    }
    card(ui, |ui| collect(ui, s, ready, actions));
    let Some(a) = s.publish_account().filter(|a| a.has_session) else {
        card(ui, |ui| {
            colored(ui, theme::WARN, "NotebookLM session бүхий account алга.");
            if ui.button("Account харах").clicked() {
                actions.push(Action::Go(Page::Accounts));
            }
        });
        return;
    };
    card(ui, |ui| {
        muted(ui, format!("Account: {}", a.name()));
        let notebook = choose(ui, s, forms, &a.id, busy, actions);
        ui.add_space(8.0);
        step(ui, 3, false, "Publish", |ui| {
            let ready = ready && !s.overview.busy;
            let response = ui.add_enabled(ready && notebook.is_some(), primary("Publish хийх"));
            if notebook.is_none() {
                muted(ui, "Эхлээд notebook сонгоно.");
            }
            if response.clicked()
                && let Some(notebook) = notebook
            {
                actions.push(Action::Run(
                    "Publish",
                    vec![command(&["publish", &a.id, notebook])],
                ));
            }
            muted(
                ui,
                "Note-ыг зөвхөн бүх агуулга нь text source дотроос яг уншигдсаны дараа устгана. \
                 Зогсоосон ч дараагийн publish үргэлжлүүлнэ.",
            );
        });
    });
    card(ui, |ui| {
        egui::CollapsingHeader::new("Оношилгоо").show(ui, |ui| {
            muted(ui, "Түр notebook үүсгэж шалгаад устгана.");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Smoke test"))
                    .clicked()
                {
                    actions.push(Action::Run("Smoke test", vec![command(&["smoke", &a.id])]));
                }
                if ui.add_enabled(ready, egui::Button::new("Probe…")).clicked() {
                    actions.push(Action::Confirm(Confirm {
                        title: "Probe ажиллуулах уу?",
                        body: "500-аас олон хүсэлт илгээх тул удаан үргэлжилнэ.",
                        button: "Ажиллуулах",
                        action: Box::new(Action::Run("Probe", vec![command(&["probe", &a.id])])),
                    }));
                }
            });
        });
    });
}
