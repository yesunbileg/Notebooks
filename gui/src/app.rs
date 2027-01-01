//! Window layout, navigation and the actions pages ask for.

use crate::{
    data::{Loader, Snapshot},
    job::{self, Job},
    pages,
    picker::{Choice, Picker},
    theme,
};
use eframe::egui::{self, RichText};
use notebooks::config::{self, Config};
use notebooks::{keepalive, session};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Overview,
    Accounts,
    Publish,
    Settings,
}

impl Page {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Overview, "Тойм"),
        (Self::Accounts, "Account"),
        (Self::Publish, "Publish"),
        (Self::Settings, "Тохиргоо"),
    ];
}

/// What a page wants done; applied after drawing so pages only read state.
pub enum Action {
    Go(Page),
    Run(&'static str, Vec<String>),
    ListNotebooks(String),
    Change(Box<dyn FnOnce(&mut Config)>),
    SetHome(String),
    Browse,
    Timer(bool),
    AskLogout(String),
}

/// Text being edited, kept between frames.
#[derive(Default)]
pub struct Forms {
    pub labels: BTreeMap<String, String>,
    pub home: String,
    pub notebook: String,
    pub recent: String,
    /// `(id, title)` from the last "list notebooks".
    pub notebooks: Vec<(String, String)>,
}

pub struct App {
    page: Page,
    loader: Loader,
    snapshot: Option<Snapshot>,
    load_error: Option<String>,
    /// Result of the last direct action: `(ok, message)`.
    notice: Option<(bool, String)>,
    job: Option<Job>,
    listing: bool,
    picker: Option<Picker>,
    logout: Option<String>,
    forms: Forms,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        let page = match std::env::var("NOTEBOOKS_GUI_PAGE").as_deref() {
            Ok("accounts") => Page::Accounts,
            Ok("publish") => Page::Publish,
            Ok("settings") => Page::Settings,
            _ => Page::Overview,
        };
        Self {
            page,
            loader: Loader::start(ctx.clone()),
            snapshot: None,
            load_error: None,
            notice: None,
            job: None,
            listing: false,
            picker: None,
            logout: None,
            forms: Forms::default(),
        }
    }

    fn running(&self) -> bool {
        self.job.as_ref().is_some_and(Job::running)
    }

    fn start(&mut self, title: &str, args: &[&str], ctx: &egui::Context) {
        if self.running() {
            self.notice = Some((false, "Өмнөх ажил дуусаагүй байна".into()));
            return;
        }
        match Job::start(title, args, ctx) {
            Ok(job) => {
                self.job = Some(job);
                self.listing = false;
                self.notice = None;
            }
            Err(e) => self.notice = Some((false, e)),
        }
    }

    fn report(&mut self, result: notebooks::model::Result<()>, done: &str) {
        self.notice = Some(match result {
            Ok(()) => (true, done.to_owned()),
            Err(e) => (false, e.to_string()),
        });
        self.loader.refresh();
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Go(page) => self.page = page,
            Action::Run(title, args) => {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                self.start(title, &args, ctx);
            }
            Action::ListNotebooks(account) => {
                self.start("Notebook жагсаалт", &["list", &account], ctx);
                self.listing = self.running();
            }
            Action::Change(change) => {
                let result = Config::update(change).map(|_| ());
                self.report(result, "Хадгаллаа");
            }
            Action::SetHome(path) => {
                let result = config::set_home(&path).map(|_| ());
                if result.is_ok() {
                    self.forms.home.clear();
                    self.forms.notebooks.clear();
                }
                self.report(result, "Архивын хавтас солигдлоо. Файл зөөгөөгүй.");
            }
            Action::Browse => {
                let start = self
                    .snapshot
                    .as_ref()
                    .map_or_else(|| "/".into(), |s| s.root.clone());
                self.picker = Some(Picker::new(start));
            }
            Action::Timer(on) => {
                let result = if on {
                    job::cli_path()
                        .ok_or_else(|| "`notebooks` програм олдсонгүй".into())
                        .and_then(|cli| keepalive::install_timer(&cli))
                } else {
                    keepalive::remove_timer()
                };
                self.report(
                    result,
                    if on {
                        "Timer асаалаа"
                    } else {
                        "Timer унтраалаа"
                    },
                );
            }
            Action::AskLogout(account) => self.logout = Some(account),
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(picker) = &mut self.picker {
            match picker.show(ctx) {
                Choice::Open => {}
                Choice::Cancelled => self.picker = None,
                Choice::Chosen(path) => {
                    self.picker = None;
                    match path.to_str() {
                        Some(path) => self.apply(Action::SetHome(path.to_owned()), ctx),
                        None => self.notice = Some((false, "Хавтасны нэр UTF-8 биш".into())),
                    }
                }
            }
        }
        let Some(account) = self.logout.clone() else {
            return;
        };
        let mut answer = None;
        let response = egui::Modal::new(egui::Id::unique("logout")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Session устгах уу?");
            ui.label("Keyring дэх хадгалсан cookie устна. Архив, notebook-д юу ч болохгүй.");
            ui.horizontal(|ui| {
                if ui.add(theme::primary("Устгах")).clicked() {
                    answer = Some(true);
                }
                if ui.button("Болих").clicked() {
                    answer = Some(false);
                }
            });
        });
        if response.should_close() {
            answer.get_or_insert(false);
        }
        if let Some(yes) = answer {
            self.logout = None;
            if yes {
                let result = session::clear_cookies(&account);
                if result.is_ok() {
                    keepalive::forget(&account);
                }
                self.report(result, "Session устгалаа");
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Notebooks").size(20.0).strong());
        theme::muted(ui, "AI чат архив");
        ui.add_space(14.0);
        for (page, name) in Page::ALL {
            let button = egui::Button::selectable(self.page == page, name)
                .min_size(egui::vec2(ui.available_width(), 36.0));
            if ui.add(button).clicked() {
                self.page = page;
            }
        }
        if let Some(s) = &self.snapshot {
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(s.root.display().to_string())
                            .small()
                            .color(theme::MUTED),
                    )
                    .wrap(),
                );
                let (color, text) = if s.overview.busy {
                    (theme::ACCENT, "ажиллаж байна")
                } else {
                    (theme::MUTED, "чөлөөтэй")
                };
                ui.label(RichText::new(text).color(color));
            });
        }
    }

    fn console(&mut self, ui: &mut egui::Ui) {
        let Some(job) = &mut self.job else { return };
        let mut close = false;
        ui.horizontal(|ui| {
            let (color, state) = match job.success {
                None => (theme::ACCENT, "ажиллаж байна…"),
                Some(true) => (theme::GOOD, "амжилттай"),
                Some(false) => (theme::BAD, "алдаатай дууслаа"),
            };
            if job.running() {
                ui.spinner();
            }
            ui.label(RichText::new(&job.title).strong());
            ui.label(RichText::new(state).color(color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if job.running() {
                    if ui.button("Зогсоох").clicked() {
                        job.stop();
                    }
                } else if ui.button("Хаах").clicked() {
                    close = true;
                }
                if ui.button("Хуулах").clicked() {
                    ui.ctx().copy_text(job.lines.join("\n"));
                }
            });
        });
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show_rows(ui, height, job.lines.len(), |ui, rows| {
                for line in &job.lines[rows] {
                    ui.add(egui::Label::new(RichText::new(line).monospace()).truncate());
                }
            });
        if close {
            self.job = None;
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        match self.loader.latest() {
            Some(Ok(snapshot)) => {
                self.snapshot = Some(snapshot);
                self.load_error = None;
            }
            Some(Err(e)) => self.load_error = Some(e),
            None => {}
        }
        if let Some(job) = &mut self.job {
            if job.poll() {
                if self.listing && job.success == Some(true) {
                    self.forms.notebooks = job
                        .lines
                        .iter()
                        .filter_map(|l| l.split_once('\t'))
                        .map(|(id, title)| (id.to_owned(), title.to_owned()))
                        .collect();
                }
                self.loader.refresh();
            }
            // Exit is noticed even when a command prints nothing.
            if job.running() {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let side = egui::Frame::new().fill(theme::SURFACE).inner_margin(14);
        egui::Panel::left("nav")
            .exact_size(190.0)
            .resizable(false)
            .frame(side)
            .show(ui, |ui| self.sidebar(ui));
        if self.job.is_some() {
            egui::Panel::bottom("console")
                .resizable(true)
                .default_size(220.0)
                .frame(side)
                .show(ui, |ui| self.console(ui));
        }
        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(22))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        if let Some(e) = &self.load_error {
                            ui.label(RichText::new(e).color(theme::BAD));
                        }
                        if let Some((ok, message)) = &self.notice {
                            let color = if *ok { theme::GOOD } else { theme::BAD };
                            ui.label(RichText::new(message).color(color));
                        }
                        let Some(s) = &self.snapshot else {
                            ui.spinner();
                            return;
                        };
                        let busy = self.job.as_ref().is_some_and(Job::running);
                        match self.page {
                            Page::Overview => pages::overview(ui, s, &mut actions),
                            Page::Accounts => {
                                pages::accounts(ui, s, &mut self.forms, busy, &mut actions)
                            }
                            Page::Publish => {
                                pages::publish(ui, s, &mut self.forms, busy, &mut actions)
                            }
                            Page::Settings => {
                                pages::settings(ui, s, &mut self.forms, busy, &mut actions)
                            }
                        }
                    });
            });
        for action in actions {
            self.apply(action, &ctx);
        }
        self.dialogs(&ctx);
    }
}
