//! A small folder chooser that needs no desktop portal or GTK.

use crate::widgets;
use eframe::egui::{self, RichText};
use std::path::PathBuf;

pub struct Picker {
    current: PathBuf,
    folders: Vec<String>,
    error: Option<String>,
    show_hidden: bool,
    new_name: String,
    /// A typed or pasted destination.
    path: String,
}

pub enum Choice {
    Open,
    Cancelled,
    Chosen(PathBuf),
}

impl Picker {
    pub fn new(start: PathBuf) -> Self {
        // The configured folder may not exist yet.
        let start = start
            .ancestors()
            .find(|p| p.is_dir())
            .map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let mut picker = Self {
            current: start,
            folders: Vec::new(),
            error: None,
            show_hidden: false,
            new_name: String::new(),
            path: String::new(),
        };
        picker.read();
        picker
    }

    fn read(&mut self) {
        self.folders.clear();
        self.error = None;
        match std::fs::read_dir(&self.current) {
            Ok(entries) => {
                self.folders = entries
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| self.show_hidden || !n.starts_with('.'))
                    .collect();
                self.folders.sort_by_key(|n| n.to_lowercase());
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.current = path;
        self.new_name.clear();
        self.path.clear();
        self.read();
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Choice {
        let mut choice = Choice::Open;
        let mut go = None;
        let response = widgets::dialog(ctx, "folder-picker", |ui| {
            ui.set_width(520.0_f32.min(ctx.content_rect().width() - 60.0));
            ui.heading("Архивын хавтас сонгох");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Up").clicked() {
                    go = self.current.parent().map(PathBuf::from);
                }
                ui.monospace(self.current.display().to_string());
            });
            ui.horizontal_wrapped(|ui| {
                let path = widgets::field(
                    ui,
                    &mut self.path,
                    "Paste path and press Enter",
                    320.0,
                    true,
                );
                if widgets::entered(ui, &path) {
                    let typed = PathBuf::from(self.path.trim());
                    if typed.is_dir() && typed.is_absolute() {
                        go = Some(typed);
                    } else {
                        self.error = Some("Ийм хавтас алга (бүтэн зам бичнэ)".into());
                    }
                }
            });
            if ui
                .checkbox(&mut self.show_hidden, "Hidden folders")
                .changed()
            {
                go = Some(self.current.clone());
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 320.0).clamp(80.0, 280.0))
                .auto_shrink(false)
                .show(ui, |ui| {
                    if let Some(error) = &self.error {
                        ui.label(RichText::new(error).color(crate::theme::BAD));
                    }
                    for name in &self.folders {
                        if ui.selectable_label(false, format!("{name}/")).clicked() {
                            go = Some(self.current.join(name));
                        }
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("New folder:");
                widgets::field(ui, &mut self.new_name, "", 240.0, false);
            });
            ui.horizontal(|ui| {
                let name = self.new_name.trim();
                let valid = !name.contains('/') && name != "..";
                // A new folder is only named here; setup creates it with private rights.
                let target = if name.is_empty() {
                    self.current.clone()
                } else {
                    self.current.join(name)
                };
                if ui
                    .add_enabled(valid, widgets::primary("Select folder"))
                    .clicked()
                {
                    choice = Choice::Chosen(target);
                }
                if ui.button("Cancel").clicked() {
                    choice = Choice::Cancelled;
                }
            });
        });
        if let Some(path) = go {
            self.open(path);
        }
        if response.should_close() && matches!(choice, Choice::Open) {
            choice = Choice::Cancelled;
        }
        choice
    }
}
