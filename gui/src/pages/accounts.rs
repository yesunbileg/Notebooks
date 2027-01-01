use super::command;
use crate::{
    app::{Action, Confirm, Forms},
    data::{self, AccountView, Snapshot},
    theme,
    widgets::{badge, card, colored, field, muted, page_title, primary, section},
};
use eframe::egui::{self, RichText};
use notebooks::config::Plan;
use std::time::Duration;

fn empty(ui: &mut egui::Ui, s: &Snapshot, actions: &mut Vec<Action>) {
    card(ui, |ui| {
        section(ui, "Account алга байна");
        ui.label("1. Brave extension-оо холбоно.");
        ui.label("2. notebook.google.com дээр нэвтэрнэ.");
        ui.label("3. Extension дээр «Save NotebookLM session» дарна.");
        muted(ui, "Account энд өөрөө гарч ирнэ.");
        if !s.extension_connected() && ui.add(primary("Extension холбох")).clicked() {
            actions.push(Action::ConnectBrowser);
        }
    });
}

fn account(
    ui: &mut egui::Ui,
    s: &Snapshot,
    a: &AccountView,
    label: &mut String,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(a.name()).size(17.0).strong());
        // The fallback name already ends in these digits.
        if !a.settings.label.is_empty() || a.email.is_some() {
            muted(ui, format!("…{}", a.tail()));
        }
        if a.is_default {
            badge(ui, theme::ACCENT, "анхдагч");
        }
        if s.overview.account.as_deref() == Some(&a.id) {
            badge(ui, theme::GOOD, "энэ архивын account");
        }
    });
    if let Some(email) = &a.email {
        muted(ui, email.clone());
    }
    let (color, status) = match (&a.checked, a.has_session) {
        (_, false) => (
            theme::BAD,
            "Session алга: extension-оос хадгална уу".to_owned(),
        ),
        (None, true) => (theme::WARN, "Session хадгалсан, шалгаагүй".to_owned()),
        (Some(c), true) => (
            if c.valid { theme::GOOD } else { theme::BAD },
            format!("{} · {}", c.detail, data::ago(c.at_ms)),
        ),
    };
    colored(ui, color, status);
    ui.horizontal_wrapped(|ui| {
        muted(ui, "Нэр");
        let entered = field(ui, label, "жишээ нь: ажил", 200.0, false);
        let changed = label.trim() != a.settings.label;
        if (ui
            .add_enabled(changed, egui::Button::new("Хадгалах"))
            .clicked()
            || entered)
            && changed
        {
            let (id, label) = (a.id.clone(), label.trim().to_owned());
            actions.push(Action::Change(Box::new(move |c| {
                c.accounts.entry(id).or_default().label = label;
            })));
        }
    });
    ui.horizontal_wrapped(|ui| {
        muted(ui, "Plan");
        let mut plan = a.settings.plan;
        egui::ComboBox::from_id_salt("plan")
            .selected_text(data::plan_name(plan))
            .width(260.0_f32.min(ui.available_width() - 20.0))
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
    ui.horizontal_wrapped(|ui| {
        let ready = a.has_session && !busy;
        if ui.add_enabled(ready, primary("Session шалгах")).clicked() {
            actions.push(Action::Run(
                "Session шалгах",
                vec![command(&["session", &a.id])],
            ));
        }
        if !a.is_default && ui.button("Анхдагч болгох").clicked() {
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
            actions.push(Action::Confirm(Confirm {
                title: "Session устгах уу?",
                body: "Keyring дэх хадгалсан cookie устна. Архив, notebook-д юу ч болохгүй.",
                button: "Устгах",
                action: Box::new(Action::Logout(a.id.clone())),
            }));
        }
    });
}

pub fn accounts(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    page_title(
        ui,
        "Google account",
        "Cookie зөвхөн системийн keyring-д хадгалагдана.",
    );
    if s.accounts.is_empty() {
        empty(ui, s, actions);
        return;
    }
    // "5 minutes ago" must move on even when nothing else changes.
    ui.ctx().request_repaint_after(Duration::from_secs(30));
    for a in &s.accounts {
        let label = forms
            .labels
            .entry(a.id.clone())
            .or_insert_with(|| a.settings.label.clone());
        ui.push_id(&a.id, |ui| {
            card(ui, |ui| account(ui, s, a, label, busy, actions));
        });
    }
    muted(
        ui,
        "Нэг архив = нэг account. Өөр account-д publish хийх бол тохиргооноос өөр хавтас сонгоно.",
    );
}
