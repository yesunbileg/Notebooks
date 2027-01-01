//! The four screens. They read a snapshot and push actions; nothing here does I/O.

use crate::{
    app::{Action, Forms, Page},
    data::{self, Snapshot, Tone},
    theme::{self, card, muted},
};
use eframe::egui::{self, RichText};
use notebooks::config::{Origin, Plan};

fn title(ui: &mut egui::Ui, text: &str, about: &str) {
    ui.heading(text);
    muted(ui, about);
    ui.add_space(8.0);
}

pub fn overview(ui: &mut egui::Ui, s: &Snapshot, actions: &mut Vec<Action>) {
    title(ui, "Тойм", "Архив болон NotebookLM-ийн одоогийн байдал");
    let (tone, headline, detail) = data::advice(s);
    card(ui, |ui| {
        ui.label(
            RichText::new(headline)
                .size(18.0)
                .strong()
                .color(theme::tone(tone)),
        );
        ui.label(detail);
        let target = match (s.overview.exists, tone) {
            (false, _) => Some((Page::Settings, "Тохиргоо нээх")),
            (true, Tone::Bad | Tone::Warn) => Some((Page::Accounts, "Account харах")),
            (true, Tone::Info | Tone::Good) => Some((Page::Publish, "Publish нээх")),
        };
        if let Some((page, label)) = target
            && ui.button(label).clicked()
        {
            actions.push(Action::Go(page));
        }
    });
    let o = &s.overview;
    ui.columns(2, |c| {
        theme::gauge(
            &mut c[0],
            "Note sources",
            o.notes,
            s.limits.notes,
            "Энэ хэрэгслийн хөтөлж буй note",
        );
        theme::gauge(
            &mut c[1],
            "Бусад sources",
            o.remote_sources.unwrap_or(o.sources),
            s.limits.sources,
            "Сүүлийн publish-ийн байдлаар",
        );
    });
    ui.columns(3, |c| {
        for (ui, (name, value)) in c.iter_mut().zip([
            ("Чат", o.conversations),
            ("Мессеж", o.messages),
            ("Source-д нэгтгэсэн", o.sealed),
        ]) {
            card(ui, |ui| {
                muted(ui, name);
                ui.label(RichText::new(value.to_string()).size(24.0).strong());
            });
        }
    });
    card(ui, |ui| {
        muted(ui, "Notebook");
        match &o.notebook {
            Some((id, name)) => {
                ui.label(RichText::new(name).strong());
                ui.hyperlink_to(
                    "Вэб дээр нээх",
                    format!("https://notebook.google.com/notebook/{id}"),
                );
            }
            None => {
                ui.label("Хараахан холбоогүй. Эхний publish дээр сонгоно.");
            }
        }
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

pub fn accounts(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    title(
        ui,
        "Google account",
        "Cookie зөвхөн системийн keyring-д хадгалагдана.",
    );
    if s.accounts.is_empty() {
        card(ui, |ui| {
            ui.label("Account алга. Brave extension дээрээс «Save NotebookLM session» дарна уу.");
        });
    }
    for a in &s.accounts {
        ui.push_id(&a.id, |ui| {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(a.name()).size(17.0).strong());
                    muted(ui, format!("…{}", a.tail()));
                    if a.is_default {
                        ui.label(RichText::new("анхдагч").color(theme::ACCENT));
                    }
                    if s.overview.account.as_deref() == Some(&a.id) {
                        ui.label(RichText::new("энэ архивын account").color(theme::GOOD));
                    }
                });
                if let Some(email) = &a.email {
                    muted(ui, email.clone());
                }
                let (color, status) = match (&a.checked, a.has_session) {
                    (_, false) => (theme::BAD, "Keyring-д session алга".to_owned()),
                    (None, true) => (theme::WARN, "Session хадгалсан, шалгаагүй".to_owned()),
                    (Some(c), true) => (
                        if c.valid { theme::GOOD } else { theme::BAD },
                        format!("{} · {}", c.detail, data::ago(c.at_ms)),
                    ),
                };
                ui.label(RichText::new(status).color(color));
                ui.horizontal(|ui| {
                    let label = forms
                        .labels
                        .entry(a.id.clone())
                        .or_insert_with(|| a.settings.label.clone());
                    ui.add(
                        egui::TextEdit::singleline(label)
                            .hint_text("Шошго (жишээ нь: ажил)")
                            .desired_width(200.0),
                    );
                    if ui
                        .add_enabled(*label != a.settings.label, egui::Button::new("Хадгалах"))
                        .clicked()
                    {
                        let (id, label) = (a.id.clone(), label.trim().to_owned());
                        actions.push(Action::Change(Box::new(move |c| {
                            c.accounts.entry(id).or_default().label = label;
                        })));
                    }
                    let mut plan = a.settings.plan;
                    egui::ComboBox::from_id_salt("plan")
                        .selected_text(data::plan_name(plan))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for p in Plan::ALL {
                                ui.selectable_value(&mut plan, p, data::plan_name(p));
                            }
                        });
                    if plan != a.settings.plan {
                        let id = a.id.clone();
                        actions.push(Action::Change(Box::new(move |c| {
                            c.accounts.entry(id).or_default().plan = plan;
                        })));
                    }
                });
                ui.horizontal(|ui| {
                    let ready = a.has_session && !busy;
                    if ui
                        .add_enabled(ready, egui::Button::new("Session шалгах"))
                        .clicked()
                    {
                        actions.push(Action::Run(
                            "Session шалгах",
                            vec!["session".into(), a.id.clone()],
                        ));
                    }
                    if ui
                        .add_enabled(!a.is_default, egui::Button::new("Анхдагч болгох"))
                        .clicked()
                    {
                        let id = a.id.clone();
                        actions.push(Action::Change(Box::new(move |c| {
                            c.accounts.entry(id.clone()).or_default();
                            c.default_account = Some(id);
                        })));
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Session устгах"))
                        .clicked()
                    {
                        actions.push(Action::AskLogout(a.id.clone()));
                    }
                });
            });
        });
    }
    if !s.accounts.is_empty() {
        muted(
            ui,
            "Нэг архив = нэг account. Өөр account-д publish хийх бол тохиргооноос өөр хавтас сонгоно.",
        );
    }
}

pub fn publish(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    title(ui, "Publish", "Дарааллаар нь: цуглуулах, тооцох, нийтлэх");
    let ready = s.overview.exists && !busy;
    let mut run = |ui: &mut egui::Ui, enabled: bool, label: &'static str, args: &[&str]| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            actions.push(Action::Run(
                label,
                args.iter().map(|a| (*a).to_owned()).collect(),
            ));
        }
    };
    card(ui, |ui| {
        ui.label(RichText::new("1. Архив").strong());
        muted(ui, "Codex, OpenCode, Agy-г уншаад part болгоно.");
        ui.horizontal(|ui| {
            run(ui, ready, "Sync local", &["sync"]);
            run(ui, ready, "Build parts", &["build"]);
            run(ui, ready, "Тооцоо (plan)", &["plan"]);
            run(ui, ready, "Архив шалгах", &["verify"]);
        });
    });
    let account = s.publish_account().filter(|a| a.has_session);
    card(ui, |ui| {
        ui.label(RichText::new("2. NotebookLM").strong());
        let Some(a) = account else {
            ui.label(RichText::new("Session бүхий account алга.").color(theme::WARN));
            return;
        };
        muted(ui, format!("Account: {}", a.name()));
        let bound = s.overview.notebook.as_ref();
        if let Some((_, name)) = bound {
            ui.label(format!("Notebook: {name}"));
        } else {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut forms.notebook)
                        .hint_text("Notebook ID")
                        .desired_width(320.0),
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Жагсаалт татах"))
                    .clicked()
                {
                    actions.push(Action::ListNotebooks(a.id.clone()));
                }
            });
            for (id, name) in &forms.notebooks {
                if ui
                    .selectable_label(forms.notebook == *id, name)
                    .on_hover_text(id)
                    .clicked()
                {
                    forms.notebook.clone_from(id);
                }
            }
        }
        let notebook = bound.map_or(forms.notebook.trim(), |(id, _)| id);
        let can = ready && !notebook.is_empty() && !s.overview.busy;
        if ui
            .add_enabled(can, theme::primary("Publish хийх"))
            .clicked()
        {
            actions.push(Action::Run(
                "Publish",
                vec!["publish".into(), a.id.clone(), notebook.to_owned()],
            ));
        }
        muted(
            ui,
            "Note-ыг зөвхөн бүх агуулга нь text source дотроос яг уншигдсаны дараа устгана. \
             Зогсоосон ч дараагийн publish үргэлжлүүлнэ.",
        );
    });
    card(ui, |ui| {
        ui.label(RichText::new("Оношилгоо").strong());
        muted(
            ui,
            "Түр notebook үүсгэж шалгаад устгана. Probe нь 500+ хүсэлт илгээдэг.",
        );
        ui.horizontal(|ui| {
            if let Some(a) = account {
                for (label, command) in [("Smoke test", "smoke"), ("Probe", "probe")] {
                    if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                        actions.push(Action::Run(label, vec![command.into(), a.id.clone()]));
                    }
                }
            } else {
                muted(ui, "Session хэрэгтэй.");
            }
        });
    });
}

pub fn settings(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    title(
        ui,
        "Тохиргоо",
        "Extension, CLI, апп гурав ижил тохиргоо ашиглана.",
    );
    card(ui, |ui| {
        ui.label(RichText::new("Архивын хавтас").strong());
        ui.monospace(s.root.display().to_string());
        muted(ui, format!("Эх сурвалж: {}", data::root_origin(s.origin)));
        if s.origin == Origin::Environment {
            ui.label(
                RichText::new("NOTEBOOKS_HOME тохируулсан тул сонголт энэ апп-д үйлчлэхгүй.")
                    .color(theme::WARN),
            );
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, theme::primary("Хавтас сонгох…"))
                .clicked()
            {
                actions.push(Action::Browse);
            }
            ui.add(
                egui::TextEdit::singleline(&mut forms.home)
                    .hint_text("эсвэл бүтэн зам: ~/Documents/Memory")
                    .desired_width(300.0),
            );
            let typed = !busy && !forms.home.trim().is_empty();
            if ui
                .add_enabled(typed, egui::Button::new("Хэрэглэх"))
                .clicked()
            {
                actions.push(Action::SetHome(forms.home.clone()));
            }
        });
        if !s.overview.exists
            && ui
                .add_enabled(!busy, egui::Button::new("Энд архив үүсгэх"))
                .clicked()
        {
            actions.push(Action::Run("Setup", vec!["setup".into()]));
        }
        muted(
            ui,
            "Хавтас солиход хуучин файл зөөгдөхгүй. Зөөх бол өөрөө хуулаад дараа нь сонгоно.",
        );
    });
    card(ui, |ui| {
        ui.label(RichText::new("Session keep-alive").strong());
        muted(ui, "systemd --user timer 10 минут тутамд cookie сунгана.");
        ui.label(
            RichText::new(
                "Анхаар: Brave ижил session-ийг ашигласаар байвал logout болж болзошгүй. \
                 Тусдаа private цонхноос session хадгалаад цонхыг нь хаагаарай.",
            )
            .color(theme::WARN),
        );
        let mut on = s.timer;
        if ui.checkbox(&mut on, "Timer асаалттай").changed() {
            actions.push(Action::Timer(on));
        }
    });
    card(ui, |ui| {
        ui.label(RichText::new("Backlog").strong());
        let current = match s.config.recent_notes {
            Some(usize::MAX) => "all".to_owned(),
            Some(n) => n.to_string(),
            None => "100".to_owned(),
        };
        muted(
            ui,
            format!("Хамгийн шинэ {current} чат үргэлж note байна (all = багцлахгүй)."),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut forms.recent)
                    .hint_text(current)
                    .desired_width(100.0),
            );
            let typed = forms.recent.trim();
            let value = if typed == "all" {
                Some(usize::MAX)
            } else {
                typed.parse().ok()
            };
            if ui
                .add_enabled(value.is_some(), egui::Button::new("Хадгалах"))
                .clicked()
            {
                actions.push(Action::Change(Box::new(move |c| c.recent_notes = value)));
            }
        });
    });
}
