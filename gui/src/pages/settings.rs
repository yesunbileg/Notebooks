//! What is set up once: the extension, Google accounts, diagnostics and the compositor.

use super::{View, frame};
use crate::{
    app::{Action, Confirm},
    data::AccountView,
    icons::Icon,
    theme,
    widgets::{self, colored, muted, pill, primary},
};
use eframe::egui::{self, RichText};
use notebooks::{browser, config::Plan};

fn extension(ui: &mut egui::Ui, view: &mut View<'_>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Brave extension").strong());
        if view.s.host.is_some() {
            pill(ui, theme::GOOD, "бүртгэлтэй");
        } else {
            pill(ui, theme::WARN, "бүртгээгүй");
        }
    });
    muted(
        ui,
        "1. Холболт бүртгэх  2. brave://extensions › Developer mode  3. Load unpacked",
    );
    let dir = browser::extension_dir().map(|d| d.display().to_string());
    if let Some(dir) = &dir {
        ui.add(egui::Label::new(RichText::new(dir).monospace()).wrap());
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Холболт бүртгэх").clicked() {
            view.actions.push(Action::ConnectBrowser);
        }
        if let Some(dir) = dir
            && ui.button("Хавтасны зам хуулах").clicked()
        {
            view.actions.push(Action::Copy(dir));
        }
        if ui.button("brave://extensions хуулах").clicked() {
            view.actions.push(Action::Copy("brave://extensions".into()));
        }
    });
}

fn plan_name(plan: Plan) -> String {
    let (notes, sources) = plan.limits();
    let name = match plan {
        Plan::Free => "Free",
        Plan::Plus => "AI Plus",
        Plan::Pro => "AI Pro",
        Plan::Ultra20 => "Ultra 20TB",
        Plan::Ultra30 => "Ultra 30TB",
    };
    format!("{name} · {notes} note / {sources} source")
}

fn account(ui: &mut egui::Ui, view: &mut View<'_>, a: &AccountView) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(a.who()).strong());
        if a.is_default {
            pill(ui, theme::ACCENT, "анхдагч");
        }
        if view.s.overview.account.as_deref() == Some(&a.id) {
            pill(ui, theme::GOOD, "энэ архивын account");
        }
    });
    ui.horizontal_wrapped(|ui| {
        let label = view
            .forms
            .labels
            .entry(a.id.clone())
            .or_insert_with(|| a.settings.label.clone());
        let response = widgets::field(ui, label, "нэр, жишээ нь: ажил", 190.0, false);
        if response.lost_focus() && label.trim() != a.settings.label {
            let (id, label) = (a.id.clone(), label.trim().to_owned());
            view.actions.push(Action::change(move |c| {
                c.accounts.entry(id).or_default().label = label;
            }));
        }
        let mut plan = a.settings.plan;
        egui::ComboBox::from_id_salt("plan")
            .selected_text(plan_name(plan))
            .width(230.0)
            .show_ui(ui, |ui| {
                for p in Plan::ALL {
                    ui.selectable_value(&mut plan, p, plan_name(p));
                }
            });
        if plan != a.settings.plan {
            let id = a.id.clone();
            view.actions.push(Action::change(move |c| {
                c.accounts.entry(id).or_default().plan = plan;
            }));
        }
    });
    ui.horizontal_wrapped(|ui| {
        if !a.is_default && ui.button("Анхдагч болгох").clicked() {
            let id = a.id.clone();
            view.actions.push(Action::change(move |c| {
                c.accounts.entry(id.clone()).or_default();
                c.default_account = Some(id);
            }));
        }
        if ui
            .add_enabled(
                a.has_session && !view.busy,
                egui::Button::new("Session устгах"),
            )
            .clicked()
        {
            view.actions.push(Action::Confirm(Confirm {
                title: "Session устгах уу?",
                body: "Keyring дэх хадгалсан cookie устна. Архив, notebook-д юу ч болохгүй.",
                button: "Устгах",
                action: Box::new(Action::Logout(a.id.clone())),
            }));
        }
    });
}

fn diagnostics(ui: &mut egui::Ui, view: &mut View<'_>) {
    ui.label(RichText::new("Оношилгоо").strong());
    let exists = view.s.overview.exists;
    let session = view.s.publish_account().filter(|a| a.has_session);
    ui.horizontal_wrapped(|ui| {
        view.run(
            ui,
            egui::Button::new("Plan estimate"),
            exists,
            "Plan",
            &[&["plan"]],
        );
        view.run(
            ui,
            egui::Button::new("Status"),
            exists,
            "Status",
            &[&["status"]],
        );
        let ready = exists && session.is_some() && !view.busy;
        if ui
            .add_enabled(ready, egui::Button::new("Smoke test"))
            .on_hover_text("Түр notebook үүсгэж шалгаад устгана")
            .clicked()
            && let Some(a) = session
        {
            view.actions
                .push(Action::run("Smoke test", &[&["smoke", &a.id]]));
        }
        if ui.add_enabled(ready, egui::Button::new("Probe…")).clicked()
            && let Some(a) = session
        {
            view.actions.push(Action::Confirm(Confirm {
                title: "Probe ажиллуулах уу?",
                body: "500-аас олон хүсэлт илгээх тул удаан үргэлжилнэ.",
                button: "Ажиллуулах",
                action: Box::new(Action::run("Probe", &[&["probe", &a.id]])),
            }));
        }
    });
}

/// Lua configuration, Hyprland 0.55 and later.
fn hyprland_config() -> String {
    let program = std::env::current_exe()
        .map_or_else(|_| "notebooks-gui".to_owned(), |p| p.display().to_string());
    format!(
        "hl.bind(\"SUPER + N\", hl.dsp.exec_cmd([[{program}]]))\n\
         -- Сонголт: tile биш, голд нь хөвөгч цонх болгох\n\
         hl.window_rule({{ match = {{ class = \"^notebooks$\" }}, float = true, \
         size = \"1100 720\", center = true }})"
    )
}

fn hyprland(ui: &mut egui::Ui, view: &mut View<'_>) {
    ui.label(RichText::new("Hyprland").strong());
    muted(ui, "~/.config/hypr/hyprland.lua дотор нэмнэ.");
    let config = hyprland_config();
    ui.add(egui::Label::new(RichText::new(&config).monospace()).wrap());
    if ui.button("Хуулах").clicked() {
        view.actions.push(Action::Copy(config));
    }
}

pub fn show(ui: &mut egui::Ui, view: &mut View<'_>) -> bool {
    frame(
        ui,
        Some(Icon::Settings),
        "Settings",
        None,
        |_| {},
        |ui| {
            let s = view.s;
            if !s.secret_tool {
                widgets::section(ui, |ui| {
                    colored(
                        ui,
                        theme::BAD,
                        "`secret-tool` алга: sudo pacman -S libsecret gnome-keyring",
                    );
                });
            }
            widgets::section(ui, |ui| extension(ui, view));
            widgets::rule(ui);
            for a in &s.accounts {
                widgets::section(ui, |ui| {
                    ui.push_id(&a.id, |ui| account(ui, view, a));
                });
                widgets::rule(ui);
            }
            widgets::section(ui, |ui| diagnostics(ui, view));
            widgets::rule(ui);
            if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
                widgets::section(ui, |ui| hyprland(ui, view));
                widgets::rule(ui);
            }
            widgets::section(ui, |ui| {
                muted(
                    ui,
                    "F5 шинэчлэх · Ctrl+F хайх · Ctrl+, тохиргоо · Esc хаах · Ctrl+Q гарах",
                );
                ui.horizontal(|ui| {
                    if ui.add(primary("Архивын хавтас…")).clicked() {
                        view.actions.push(Action::Browse);
                    }
                });
            });
        },
    )
}
