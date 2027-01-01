//! Native desktop control panel. All publication logic lives in the `notebooks` library
//! and CLI; this crate only shows state and starts commands.

mod app;
mod data;
mod icons;
mod input;
mod job;
mod pages;
mod picker;
mod theme;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Matches `notebooks.desktop` and is the class Hyprland rules see.
            .with_app_id("notebooks")
            .with_inner_size([1100.0, 720.0])
            // Tiling compositors pick the size; the layout adapts down to this.
            .with_min_inner_size([360.0, 300.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Notebooks",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx)))),
    )
}
