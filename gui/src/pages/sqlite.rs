//! The popup of the local archive: folder, disk use and maintenance.

use super::{View, frame};
use crate::{
    app::Action,
    data::{self, Usage},
    icons::Icon,
    theme,
    widgets::{self, colored, muted, pill, primary},
};
use eframe::egui::{self, Align, Color32, Layout, Rect, RichText, Sense, pos2, vec2};
use notebooks::config::Origin;

const COLORS: [Color32; 6] = [
    theme::WARN,
    theme::INFO,
    theme::ACCENT,
    theme::GOOD,
    theme::BAD,
    theme::MUTED,
];

fn folder(ui: &mut egui::Ui, view: &mut View<'_>) {
    let root = view.s.root.display().to_string();
    muted(
        ui,
        format!("Archive folder · {}", data::root_origin(view.s.origin)),
    );
    if view.s.origin == Origin::Environment {
        colored(
            ui,
            theme::WARN,
            "NOTEBOOKS_HOME тохируулсан тул сонголт энэ апп-д үйлчлэхгүй.",
        );
    }
    let typed = view.forms.home.get_or_insert_with(|| root.clone());
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 120.0).max(120.0);
        let response = widgets::field(ui, typed, "/mnt/work/Documents/Notebooks", width, false);
        let changed = !typed.trim().is_empty() && typed.trim() != root;
        if widgets::entered(ui, &response) && !view.busy && changed {
            view.actions.push(Action::SetHome(typed.clone()));
        }
        if ui
            .add_enabled(!view.busy && changed, primary("Save"))
            .clicked()
        {
            view.actions.push(Action::SetHome(typed.clone()));
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(view.s.overview.exists, egui::Button::new("Open"))
            .clicked()
        {
            view.actions.push(Action::Open(root.clone()));
        }
        if ui.button("Copy path").clicked() {
            view.actions.push(Action::Copy(root.clone()));
        }
        muted(
            ui,
            "Enter эсвэл Save = хэрэглэх. /mnt гэх мэт бүх зам болно.",
        );
    });
}

fn storage(ui: &mut egui::Ui, usage: &Usage) {
    ui.horizontal(|ui| {
        muted(ui, "Storage");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("{} total", data::size(usage.total))).strong());
        });
    });
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    ui.painter().rect_filled(bar, 3, theme::RAISED);
    let mut x = bar.left();
    for ((_, bytes), color) in usage.parts().into_iter().zip(COLORS) {
        if bytes == 0 {
            continue;
        }
        let width = bar.width() * (bytes as f32 / usage.total.max(1) as f32);
        let segment = Rect::from_min_max(
            pos2(x, bar.top()),
            pos2((x + width).min(bar.right()), bar.bottom()),
        );
        ui.painter().rect_filled(segment, 0, color);
        x += width;
    }
    ui.horizontal_wrapped(|ui| {
        for ((name, bytes), color) in usage.parts().into_iter().zip(COLORS) {
            if bytes == 0 {
                continue;
            }
            // The square lives in the label's indent, so it never wraps away.
            let mut job = egui::text::LayoutJob::default();
            let font = egui::FontId::proportional(12.0);
            let text = format!("{name}: {}", data::size(bytes));
            job.append(&text, 13.0, egui::TextFormat::simple(font, theme::TEXT));
            let label = ui.add(egui::Label::new(job).extend()).rect;
            let center = pos2(label.left() + 4.0, label.center().y);
            ui.painter()
                .rect_filled(Rect::from_center_size(center, vec2(8.0, 8.0)), 2, color);
        }
    });
}

pub fn show(ui: &mut egui::Ui, view: &mut View<'_>) -> bool {
    frame(
        ui,
        Some(Icon::Database),
        "Local SQLite archive",
        None,
        |_| {},
        |ui| {
            let s = view.s;
            widgets::section(ui, |ui| folder(ui, view));
            widgets::rule(ui);
            widgets::section(ui, |ui| storage(ui, &s.usage));
            widgets::rule(ui);
            widgets::section(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let chats = format!("{} chats", data::count(s.overview.conversations));
                    pill(ui, theme::TEXT, &chats);
                    let messages = format!("{} messages", data::count(s.overview.messages));
                    pill(ui, theme::TEXT, &messages);
                    match view.verified {
                        Some(0) => pill(ui, theme::GOOD, "0 problems"),
                        Some(n) => pill(ui, theme::BAD, &format!("{n} problems")),
                        None => pill(ui, theme::MUTED, "not verified"),
                    }
                    if s.overview.busy {
                        pill(ui, theme::WARN, "busy");
                    }
                });
            });
            widgets::rule(ui);
            widgets::section(ui, |ui| {
                let exists = s.overview.exists;
                ui.horizontal_wrapped(|ui| {
                    if !exists {
                        view.run(ui, primary("Setup"), true, "Setup", &[&["setup"]]);
                    }
                    for (title, command) in [
                        ("Verify", "verify"),
                        ("Backup", "backup"),
                        ("Clean duplicates", "clean"),
                        ("Build parts", "build"),
                    ] {
                        let button = egui::Button::new(title);
                        let tip = match command {
                            "clean" => "Ижил raw хуулбаруудыг hard link болгоно. Юу ч устахгүй.",
                            "backup" => "backups/archive.sqlite",
                            _ => title,
                        };
                        if ui
                            .add_enabled(exists && !view.busy, button)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            view.actions.push(Action::run(title, &[&[command]]));
                        }
                    }
                    view.run(
                        ui,
                        primary("Sync Local"),
                        exists,
                        "Sync Local",
                        &[&["sync"]],
                    );
                });
            });
        },
    )
}
