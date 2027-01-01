//! Window layout, navigation, keyboard shortcuts and the actions pages ask for.

use crate::{
    data::{Loader, Snapshot},
    icons::{self, Icon},
    input,
    job::{self, Job},
    pages,
    picker::{Choice, Picker},
    theme,
    widgets::{self, colored, muted},
};
use eframe::egui::{self, Key, Modifiers, RichText};
use notebooks::config::{self, Config};
use notebooks::{browser, keepalive, session};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Below this window width the sidebar shrinks to icons, e.g. in a half-screen tile.
const NARROW: f32 = 760.0;
const TOAST: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Overview,
    Accounts,
    Publish,
    Settings,
}

impl Page {
    const ALL: [(Self, Icon, &'static str, Key); 4] = [
        (Self::Overview, Icon::Home, "Тойм", Key::Num1),
        (Self::Accounts, Icon::Account, "Account", Key::Num2),
        (Self::Publish, Icon::Publish, "Publish", Key::Num3),
        (Self::Settings, Icon::Settings, "Тохиргоо", Key::Num4),
    ];
}

/// What a page wants done; applied after drawing so pages only read state.
pub enum Action {
    Go(Page),
    /// A title and the CLI commands to run one after another.
    Run(&'static str, Vec<Vec<String>>),
    ListNotebooks(String),
    Change(Box<dyn FnOnce(&mut Config)>),
    SetHome(String),
    Browse,
    Timer(bool),
    ConnectBrowser,
    Copy(String),
    /// A folder or address for the desktop's default program.
    Open(String),
    Confirm(Confirm),
    Logout(String),
    /// Close the window although a task is running.
    Quit,
}

/// A question asked before an action that is slow or cannot be undone.
pub struct Confirm {
    pub title: &'static str,
    pub body: &'static str,
    pub button: &'static str,
    pub action: Box<Action>,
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

/// The result of the last direct action.
struct Notice {
    ok: bool,
    text: String,
    at: Instant,
}

pub struct App {
    page: Page,
    loader: Loader,
    snapshot: Option<Snapshot>,
    load_error: Option<String>,
    notice: Option<Notice>,
    job: Option<Job>,
    listing: bool,
    picker: Option<Picker>,
    confirm: Option<Confirm>,
    forms: Forms,
    /// The user agreed to stop the running task by closing.
    quit: bool,
}

/// Starts the desktop's handler without waiting for it, and reaps it afterwards.
fn xdg_open(target: &str) -> std::io::Result<()> {
    let mut child = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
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
            confirm: None,
            forms: Forms::default(),
            quit: false,
        }
    }

    fn running(&self) -> bool {
        self.job.as_ref().is_some_and(Job::running)
    }

    fn notify(&mut self, ok: bool, text: impl Into<String>) {
        self.notice = Some(Notice {
            ok,
            text: text.into(),
            at: Instant::now(),
        });
    }

    fn start(&mut self, title: &str, steps: Vec<Vec<String>>, ctx: &egui::Context) {
        if self.running() {
            self.notify(false, "Өмнөх ажил дуусаагүй байна");
            return;
        }
        match Job::start(title, steps, ctx) {
            Ok(job) => {
                self.job = Some(job);
                self.listing = false;
                self.notice = None;
            }
            Err(e) => self.notify(false, e),
        }
    }

    fn report(&mut self, result: notebooks::model::Result<()>, done: &str) {
        match result {
            Ok(()) => self.notify(true, done),
            Err(e) => self.notify(false, e.to_string()),
        }
        self.loader.refresh();
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Go(page) => self.page = page,
            Action::Run(title, steps) => self.start(title, steps, ctx),
            Action::ListNotebooks(account) => {
                self.start("Notebook жагсаалт", vec![vec!["list".into(), account]], ctx);
                self.listing = self.running();
            }
            Action::Change(change) => {
                let result = Config::update(change).map(|_| ());
                self.report(result, "Хадгаллаа");
            }
            Action::SetHome(path) => {
                let result = config::set_home(path.trim()).map(|_| ());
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
                let done = if on {
                    "Timer асаалаа"
                } else {
                    "Timer унтраалаа"
                };
                self.report(result, done);
            }
            Action::ConnectBrowser => {
                let result = job::cli_path()
                    .ok_or_else(|| "`notebooks` програм олдсонгүй".into())
                    .and_then(|cli| browser::install(&cli))
                    .map(|_| ());
                self.report(result, "Холболт бүртгэлээ. Brave-ээ дахин нээнэ үү.");
            }
            Action::Copy(text) => {
                ctx.copy_text(text);
                self.notify(true, "Хууллаа");
            }
            Action::Open(target) => {
                if let Err(e) = xdg_open(&target) {
                    self.notify(false, format!("xdg-open: {e}"));
                }
            }
            Action::Confirm(confirm) => self.confirm = Some(confirm),
            Action::Quit => {
                self.quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Action::Logout(account) => {
                let result = session::clear_cookies(&account);
                if result.is_ok() {
                    keepalive::forget(&account);
                }
                self.report(result, "Session устгалаа");
            }
        }
    }

    /// Closing would kill the running task, so the window asks first. This covers the
    /// compositor's close key as well as Ctrl+Q.
    fn guard_close(&mut self, ctx: &egui::Context) {
        if !self.quit && self.running() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.picker = None;
            self.confirm = Some(Confirm {
                title: "Ажил дуусаагүй байна",
                body: "Хаавал ажил зогсоно. Юу ч эвдрэхгүй, дараа нь үргэлжлүүлж болно.",
                button: "Зогсоод хаах",
                action: Box::new(Action::Quit),
            });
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
                        None => self.notify(false, "Хавтасны нэр UTF-8 биш"),
                    }
                }
            }
        }
        let Some(confirm) = &self.confirm else { return };
        let mut answer = None;
        let response = widgets::modal(ctx, "confirm", |ui| {
            ui.set_width(380.0_f32.min(ctx.content_rect().width() - 60.0));
            ui.heading(confirm.title);
            ui.label(confirm.body);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(widgets::primary(confirm.button)).clicked() {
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
        if let Some(yes) = answer
            && let Some(confirm) = self.confirm.take()
            && yes
        {
            self.apply(*confirm.action, ctx);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        for (page, _, _, key) in Page::ALL {
            if pressed(key) {
                self.page = page;
            }
        }
        if pressed(Key::Q) || pressed(Key::W) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            self.loader.refresh();
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, narrow: bool) {
        if !narrow {
            ui.add_space(4.0);
            ui.label(RichText::new("Notebooks").size(20.0).strong());
            muted(ui, "AI чат архив");
            ui.add_space(12.0);
        }
        for (i, (page, icon, name, _)) in Page::ALL.into_iter().enumerate() {
            let label = (!narrow).then_some(name);
            if icons::nav_item(ui, icon, label, self.page == page)
                .on_hover_text(format!("{name}  (Ctrl+{})", i + 1))
                .clicked()
            {
                self.page = page;
            }
        }
        if let Some(s) = &self.snapshot {
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                if !narrow {
                    let root = RichText::new(s.root.display().to_string())
                        .small()
                        .color(theme::MUTED);
                    ui.add(egui::Label::new(root).wrap());
                }
                let (color, text) =
                    if s.overview.busy || self.job.as_ref().is_some_and(Job::running) {
                        (theme::ACCENT, "ажиллаж байна")
                    } else {
                        (theme::GOOD, "чөлөөтэй")
                    };
                if narrow {
                    let (rect, dot) =
                        ui.allocate_exact_size(egui::vec2(44.0, 16.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 5.0, color);
                    dot.on_hover_text(text);
                } else {
                    colored(ui, color, text);
                }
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
                Some(false) => (theme::BAD, "алдаатай"),
            };
            if job.running() {
                ui.spinner();
            }
            ui.label(RichText::new(&job.title).strong());
            colored(ui, color, state);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if job.running() {
                    if ui
                        .button("Зогсоох")
                        .on_hover_text("Аюулгүй: дараа үргэлжлүүлнэ")
                        .clicked()
                    {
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
        // The reason for a failure is the last thing the command said.
        if job.success == Some(false)
            && let Some(reason) = job.lines.iter().rev().find(|l| !l.trim().is_empty())
        {
            ui.add(egui::Label::new(RichText::new(reason).color(theme::BAD)).wrap());
        }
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

    /// A short message above the content. Success fades; errors stay until closed.
    fn toast(&mut self, ctx: &egui::Context) {
        let Some(notice) = &self.notice else { return };
        if notice.ok {
            let Some(left) = TOAST.checked_sub(notice.at.elapsed()) else {
                self.notice = None;
                return;
            };
            ctx.request_repaint_after(left);
        }
        let mut close = false;
        egui::Area::new(egui::Id::unique("toast"))
            .anchor(egui::Align2::RIGHT_TOP, [-16.0, 16.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let color = if notice.ok { theme::GOOD } else { theme::BAD };
                egui::Frame::popup(ui.style())
                    .stroke(egui::Stroke::new(1.0, color))
                    .show(ui, |ui| {
                        ui.set_max_width(360.0_f32.min(ctx.content_rect().width() - 60.0));
                        ui.horizontal(|ui| {
                            let text = RichText::new(&notice.text).color(color);
                            ui.add(egui::Label::new(text).wrap());
                            if !notice.ok && ui.small_button("×").clicked() {
                                close = true;
                            }
                        });
                    });
            });
        if close {
            self.notice = None;
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        input::fix(ctx, &mut raw.events);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.guard_close(ctx);
        match self.loader.latest() {
            Some(Ok(snapshot)) => {
                self.snapshot = Some(snapshot);
                self.load_error = None;
            }
            Some(Err(e)) => self.load_error = Some(e),
            None => {}
        }
        if let Some(job) = &mut self.job {
            if job.poll(ctx) {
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
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        let narrow = ctx.content_rect().width() < NARROW;
        let side = egui::Frame::new()
            .fill(theme::SURFACE)
            .inner_margin(if narrow { 8 } else { 14 });
        egui::Panel::left("nav")
            .exact_size(if narrow { 60.0 } else { 190.0 })
            .resizable(false)
            .frame(side)
            .show(ui, |ui| self.sidebar(ui, narrow));
        if self.job.is_some() {
            let height = ctx.content_rect().height();
            egui::Panel::bottom("console")
                .resizable(true)
                .default_size((height * 0.3).clamp(140.0, 280.0))
                .max_size(height * 0.7)
                .frame(egui::Frame::new().fill(theme::SURFACE).inner_margin(12))
                .show(ui, |ui| self.console(ui));
        }
        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(if narrow { 12 } else { 22 }),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(self.page as u8)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // Wide monitors: keep lines readable instead of stretching.
                        // The margin keeps cards clear of the scroll bar.
                        ui.set_max_width((ui.available_width() - 12.0).min(920.0));
                        if let Some(e) = &self.load_error {
                            colored(ui, theme::BAD, e);
                        }
                        let Some(s) = &self.snapshot else {
                            ui.spinner();
                            return;
                        };
                        let busy = self.job.as_ref().is_some_and(Job::running);
                        let forms = &mut self.forms;
                        match self.page {
                            Page::Overview => pages::overview(ui, s, busy, &mut actions),
                            Page::Accounts => pages::accounts(ui, s, forms, busy, &mut actions),
                            Page::Publish => pages::publish(ui, s, forms, busy, &mut actions),
                            Page::Settings => pages::settings(ui, s, forms, busy, &mut actions),
                        }
                    });
            });
        for action in actions {
            self.apply(action, &ctx);
        }
        self.dialogs(&ctx);
        self.toast(&ctx);
    }
}
