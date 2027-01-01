use super::command;
use crate::{
    app::{Action, Forms},
    data::{self, Snapshot},
    theme,
    widgets::{badge, card, colored, field, muted, page_title, primary, section},
};
use eframe::egui;
use notebooks::{browser, config::Origin};

fn folder(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    let root = s.root.display().to_string();
    section(ui, "Архивын хавтас");
    ui.monospace(&root);
    muted(ui, format!("Эх сурвалж: {}", data::root_origin(s.origin)));
    if s.origin == Origin::Environment {
        colored(
            ui,
            theme::WARN,
            "NOTEBOOKS_HOME тохируулсан тул сонголт энэ апп-д үйлчлэхгүй.",
        );
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(!busy, primary("Хавтас сонгох…")).clicked() {
            actions.push(Action::Browse);
        }
        if ui
            .add_enabled(s.overview.exists, egui::Button::new("Нээх"))
            .clicked()
        {
            actions.push(Action::Open(root.clone()));
        }
        if ui.button("Зам хуулах").clicked() {
            actions.push(Action::Copy(root.clone()));
        }
        if !s.overview.exists
            && ui
                .add_enabled(!busy, egui::Button::new("Энд архив үүсгэх"))
                .clicked()
        {
            actions.push(Action::Run("Setup", vec![command(&["setup"])]));
        }
    });
    ui.horizontal_wrapped(|ui| {
        let entered = field(
            ui,
            &mut forms.home,
            "эсвэл зам: ~/Documents/Memory",
            320.0,
            true,
        );
        let typed = !busy && !forms.home.trim().is_empty();
        if (ui
            .add_enabled(typed, egui::Button::new("Хэрэглэх"))
            .clicked()
            || entered)
            && typed
        {
            actions.push(Action::SetHome(forms.home.clone()));
        }
    });
    muted(
        ui,
        "Хавтас солиход хуучин файл зөөгдөхгүй. Зөөх бол өөрөө хуулаад дараа нь сонгоно.",
    );
}

fn extension(ui: &mut egui::Ui, s: &Snapshot, actions: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        section(ui, "Brave extension");
        if s.host.is_some() {
            badge(ui, theme::GOOD, "бүртгэлтэй");
        } else {
            badge(ui, theme::WARN, "бүртгээгүй");
        }
    });
    muted(
        ui,
        "1. Холболт бүртгэх  2. brave://extensions › Developer mode  3. Load unpacked › доорх хавтас",
    );
    if let Some(program) = &s.host {
        muted(
            ui,
            format!("Browser ажиллуулах програм: {}", program.display()),
        );
    }
    let dir = browser::extension_dir().map(|d| d.display().to_string());
    if let Some(dir) = &dir {
        ui.monospace(dir);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add(primary("Холболт бүртгэх")).clicked() {
            actions.push(Action::ConnectBrowser);
        }
        if let Some(dir) = dir
            && ui.button("Хавтасны зам хуулах").clicked()
        {
            actions.push(Action::Copy(dir));
        }
        if ui.button("brave://extensions хуулах").clicked() {
            actions.push(Action::Copy("brave://extensions".into()));
        }
    });
}

fn keep_alive(ui: &mut egui::Ui, s: &Snapshot, actions: &mut Vec<Action>) {
    section(ui, "Session keep-alive");
    muted(ui, "systemd --user timer 10 минут тутамд cookie сунгана.");
    colored(
        ui,
        theme::WARN,
        "Анхаар: Brave ижил session-ийг ашигласаар байвал logout болж болзошгүй. \
         Тусдаа private цонхноос session хадгалаад цонхыг нь хаагаарай.",
    );
    let mut on = s.timer;
    if ui.checkbox(&mut on, "Timer асаалттай").changed() {
        actions.push(Action::Timer(on));
    }
}

fn backlog(ui: &mut egui::Ui, s: &Snapshot, forms: &mut Forms, actions: &mut Vec<Action>) {
    section(ui, "Backlog");
    let current = match s.config.recent_notes {
        Some(usize::MAX) => "all".to_owned(),
        Some(n) => n.to_string(),
        None => "100".to_owned(),
    };
    muted(
        ui,
        format!("Хамгийн шинэ {current} чат үргэлж note байна (all = багцлахгүй)."),
    );
    ui.horizontal_wrapped(|ui| {
        let entered = field(ui, &mut forms.recent, &current, 100.0, false);
        let typed = forms.recent.trim();
        let value = if typed == "all" {
            Some(usize::MAX)
        } else {
            typed.parse().ok()
        };
        if (ui
            .add_enabled(value.is_some(), egui::Button::new("Хадгалах"))
            .clicked()
            || entered)
            && value.is_some()
        {
            forms.recent.clear();
            actions.push(Action::Change(Box::new(move |c| c.recent_notes = value)));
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

fn hyprland(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    section(ui, "Hyprland");
    muted(
        ui,
        "~/.config/hypr/hyprland.lua дотор нэмнэ. SUPER + N завгүй бол өөр товч сонгоно.",
    );
    let config = hyprland_config();
    ui.add(egui::Label::new(egui::RichText::new(&config).monospace()).wrap());
    if ui.button("Хуулах").clicked() {
        actions.push(Action::Copy(config));
    }
}

pub fn settings(
    ui: &mut egui::Ui,
    s: &Snapshot,
    forms: &mut Forms,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    page_title(
        ui,
        "Тохиргоо",
        "Extension, CLI, апп гурав ижил тохиргоо ашиглана.",
    );
    card(ui, |ui| folder(ui, s, forms, busy, actions));
    card(ui, |ui| extension(ui, s, actions));
    card(ui, |ui| keep_alive(ui, s, actions));
    card(ui, |ui| backlog(ui, s, forms, actions));
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        card(ui, |ui| hyprland(ui, actions));
    }
    muted(
        ui,
        "Товчлол: Ctrl+1…4 хуудас · F5 шинэчлэх · Ctrl+Q хаах · баруун товч = буулгах/хуулах",
    );
}
