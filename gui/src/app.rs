//! Header, floating controls, popups, keyboard shortcuts and the actions views ask for.

use crate::{
    data::{self, Loader, Snapshot, Tone},
    icons::Icon,
    input,
    job::{self, Job},
    pages::{self, Popup, View},
    picker::{Choice, Picker},
    theme,
    widgets::{self, colored, muted},
};
use eframe::egui::{self, Align, Align2, Key, Layout, Modifiers, RichText, Stroke, vec2};
use notebooks::config::{self, Config};
use notebooks::{browser, keepalive, session, sync};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HEADER: f32 = 56.0;
const TOAST: Duration = Duration::from_secs(4);
/// Open and close of a popup, in seconds.
const FADE: f32 = 0.16;
/// Commands whose output is the result, so it is shown when they finish.
const REPORTS: [&str; 5] = ["Verify", "Plan", "Status", "Smoke test", "Probe"];

/// What a view wants done; applied after drawing so views only read state.
pub enum Action {
    Popup(Popup),
    Close,
    /// A title and the CLI commands to run one after another.
    Run(String, Vec<Vec<String>>),
    SyncAll,
    ListNotebooks(String),
    Change(Box<dyn FnOnce(&mut Config)>),
    SetHome(String),
    Browse,
    Timer(bool),
    ConnectBrowser,
    Copy(String),
    /// A folder or address for the desktop's default program.
    Open(String),
    /// A site where the browser extension does the next step.
    Web(&'static str),
    Confirm(Confirm),
    Logout(String),
    /// Stop syncing an account and forget its session and settings.
    Unlink(&'static [&'static str], String),
    Refresh,
    /// Close the window although a task is running.
    Quit,
}

impl Action {
    pub fn run(title: &str, steps: &[&[&str]]) -> Self {
        let steps = steps
            .iter()
            .map(|words| words.iter().map(|w| (*w).to_owned()).collect())
            .collect();
        Self::Run(title.to_owned(), steps)
    }

    pub fn change(change: impl FnOnce(&mut Config) + 'static) -> Self {
        Self::Change(Box::new(change))
    }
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
    /// `None` until the archive popup shows the current folder.
    pub home: Option<String>,
    pub notebook: String,
    pub notes: String,
    pub sources: String,
    pub recent: String,
    pub search: String,
    /// The query the message hits below belong to, so each is looked up once.
    pub found: (String, Vec<notebooks::search::Hit>),
    pub focus_search: bool,
    /// `(id, title)` from the last "list notebooks".
    pub notebooks: Vec<(String, String)>,
}

/// The result of the last direct action.
struct Notice {
    ok: bool,
    text: String,
    at: Instant,
}

/// The local tools a command line syncs.
fn synced_tools(steps: &[Vec<String>]) -> Vec<&'static str> {
    let mut tools = Vec::new();
    for step in steps {
        match step.as_slice() {
            [sync] if sync == "sync" => tools.extend(sync::LOCAL),
            [sync, tool] if sync == "sync" => {
                tools.extend(sync::LOCAL.into_iter().find(|t| t == tool));
            }
            _ => {}
        }
    }
    tools
}

/// Which of the synced tools failed, judged from the command's output.
fn failed_tools(synced: &[&'static str], success: bool, lines: &[String]) -> Vec<&'static str> {
    let failures: Vec<String> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("Failed: "))
        .map(str::to_lowercase)
        .collect();
    let named: Vec<_> = synced
        .iter()
        .copied()
        .filter(|tool| failures.iter().any(|f| f.contains(tool)))
        .collect();
    // Sync prints its totals last; without them it did not get that far.
    let finished = lines.iter().any(|l| l.starts_with("New: "));
    if named.is_empty() && !success && !finished {
        synced.to_vec()
    } else {
        named
    }
}

/// `Problems: N` from the end of `notebooks verify`.
fn problems(lines: &[String]) -> Option<usize> {
    lines
        .iter()
        .rev()
        .find(|l| l.starts_with("Checked: "))?
        .rsplit_once("Problems: ")?
        .1
        .trim()
        .parse()
        .ok()
}

pub struct App {
    loader: Loader,
    snapshot: Option<Snapshot>,
    load_error: Option<String>,
    notice: Option<Notice>,
    job: Option<Job>,
    /// Local tools the current job syncs.
    syncing: Vec<&'static str>,
    failed: Vec<&'static str>,
    verified: Option<usize>,
    listing: bool,
    picker: Option<Picker>,
    confirm: Option<Confirm>,
    forms: Forms,
    popup: Option<Popup>,
    /// The popup being drawn; outlives `popup` while it fades out.
    shown: Option<Popup>,
    /// An error the user closed; it stays hidden until it changes.
    dismissed: Option<String>,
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
        let popup = std::env::var("NOTEBOOKS_GUI_PAGE")
            .ok()
            .and_then(|name| Popup::named(&name));
        Self {
            loader: Loader::start(ctx.clone()),
            snapshot: None,
            load_error: None,
            notice: None,
            job: None,
            syncing: Vec::new(),
            failed: Vec::new(),
            verified: None,
            listing: false,
            picker: None,
            confirm: None,
            forms: Forms {
                focus_search: true,
                ..Default::default()
            },
            popup,
            shown: None,
            dismissed: None,
            quit: false,
        }
    }

    fn running(&self) -> bool {
        self.job.as_ref().is_some_and(Job::running)
    }

    fn notify(&mut self, ok: bool, text: impl Into<String>) {
        if !ok {
            self.dismissed = None;
        }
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
        let syncing = synced_tools(&steps);
        match Job::start(title, steps, ctx) {
            Ok(job) => {
                // Anything that writes makes the last verification stale.
                if !REPORTS.contains(&title) {
                    self.verified = None;
                }
                self.job = Some(job);
                self.syncing = syncing;
                self.listing = false;
                self.notice = None;
                self.dismissed = None;
            }
            Err(e) => self.notify(false, e),
        }
    }

    /// Everything the app itself can sync, then publish when that is set up.
    fn sync_all(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.snapshot else { return };
        let mut steps = Vec::new();
        if !s.overview.exists {
            steps.push(vec!["setup".to_owned()]);
        }
        steps.push(vec!["sync".to_owned()]);
        steps.push(vec!["build".to_owned()]);
        steps.extend(s.publish_command());
        self.start("Sync All", steps, ctx);
    }

    fn report(&mut self, result: notebooks::model::Result<()>, done: &str) {
        match result {
            Ok(()) => self.notify(true, done),
            Err(e) => self.notify(false, e.to_string()),
        }
        self.loader.refresh();
    }

    /// Fills the popup's fields with what is in effect now.
    fn open(&mut self, popup: Popup) {
        self.forms.home = None;
        self.forms.focus_search = true;
        if let Some(s) = &self.snapshot {
            let account = s.publish_account();
            self.forms.notes = pages::limit_text(account.and_then(|a| a.settings.notes));
            self.forms.sources = pages::limit_text(account.and_then(|a| a.settings.sources));
            self.forms.recent = pages::limit_text(s.config.recent_notes);
        }
        self.popup = Some(popup);
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Popup(popup) => self.open(popup),
            Action::Close => self.popup = None,
            Action::Run(title, steps) => self.start(&title, steps, ctx),
            Action::SyncAll => self.sync_all(ctx),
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
                    self.forms.home = None;
                    self.forms.notebooks.clear();
                    self.failed.clear();
                    self.verified = None;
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
            Action::Web(site) => match xdg_open(site) {
                Ok(()) => self.notify(true, "Brave дээр: Notebooks extension-ээ нээнэ үү"),
                Err(e) => self.notify(false, format!("xdg-open: {e}")),
            },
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
            Action::Unlink(services, account) => {
                // Only Google accounts have a session in the keyring.
                let mut result = Ok(());
                if session::check_account(&account).is_ok() && session::has_cookies(&account) {
                    result = session::clear_cookies(&account);
                    keepalive::forget(&account);
                }
                let result = result.and_then(|()| {
                    Config::update(|c| {
                        for service in services {
                            c.set_skipped(service, &account, true);
                        }
                        c.accounts.remove(&account);
                        if c.default_account.as_ref() == Some(&account) {
                            c.default_account = None;
                        }
                    })
                    .map(|_| ())
                });
                self.report(result, "Account салгалаа. Архив хэвээр.");
            }
            Action::Refresh => self.loader.refresh(),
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

    fn finished(&mut self) {
        let Some(job) = &self.job else { return };
        let success = job.success == Some(true);
        if !self.syncing.is_empty() {
            let failed = failed_tools(&self.syncing, success, &job.lines);
            self.failed.retain(|t| !self.syncing.contains(t));
            self.failed.extend(failed);
        }
        if job.title == "Verify" {
            self.verified = problems(&job.lines);
        }
        if self.listing && success {
            self.forms.notebooks = job
                .lines
                .iter()
                .filter_map(|l| l.split_once('\t'))
                .map(|(id, title)| (id.to_owned(), title.to_owned()))
                .collect();
        }
        let title = job.title.clone();
        if REPORTS.contains(&title.as_str()) {
            self.open(Popup::Log);
        } else if success {
            self.notify(true, format!("{title} — амжилттай"));
        }
        self.loader.refresh();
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
        let response = widgets::dialog(ctx, "confirm", |ui| {
            ui.set_width(380.0_f32.min(ctx.content_rect().width() - 60.0));
            ui.heading(confirm.title);
            ui.label(confirm.body);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(widgets::primary(confirm.button)).clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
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
        if pressed(Key::Q) || pressed(Key::W) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if pressed(Key::F) {
            self.open(Popup::Search);
        }
        if pressed(Key::Comma) {
            self.open(Popup::Settings);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            self.loader.refresh();
        }
    }

    fn header(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new("Notebooks").size(17.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Refresh, "Шинэчлэх (F5)").clicked() {
                    actions.push(Action::Refresh);
                }
                if widgets::icon_button(ui, Icon::Settings, "Тохиргоо (Ctrl+,)").clicked() {
                    actions.push(Action::Popup(Popup::Settings));
                }
                if widgets::icon_button(ui, Icon::Search, "Хайх (Ctrl+F)").clicked() {
                    actions.push(Action::Popup(Popup::Search));
                }
            });
        });
    }

    /// The most pressing problem, if any: a failed action or command, else what would
    /// stop the next publication.
    fn error(&self) -> Option<String> {
        if let Some(notice) = self.notice.as_ref().filter(|n| !n.ok) {
            return Some(format!("ERR: {}", notice.text));
        }
        if let Some(job) = self.job.as_ref().filter(|j| j.success == Some(false)) {
            let mut last: Vec<&str> = job
                .lines
                .iter()
                .rev()
                .map(String::as_str)
                .filter(|l| !l.trim().is_empty())
                .take(3)
                .collect();
            last.reverse();
            return Some(format!("ERR {}\n{}", job.title, last.join("\n")));
        }
        if let Some(e) = &self.load_error {
            return Some(format!("ERR: {e}"));
        }
        let advice = data::advice(self.snapshot.as_ref()?);
        (advice.tone == Tone::Bad).then(|| format!("ERR: {}\n{}", advice.title, advice.detail))
    }

    /// Bottom left: the error, as a copyable code block.
    fn error_box(&mut self, ctx: &egui::Context) {
        let Some(error) = self.error() else { return };
        if self.dismissed.as_ref() == Some(&error) {
            return;
        }
        // Stops short of the centred NotebookLM card in the default window.
        let width = (ctx.content_rect().width() - 180.0).clamp(180.0, 316.0);
        let mut close = false;
        let mut log = false;
        // An error raised from inside a popup must stay readable and clickable above
        // its backdrop.
        let order = if self.shown.is_some() {
            egui::Order::Tooltip
        } else {
            egui::Order::Middle
        };
        egui::Area::new(egui::Id::unique("error"))
            .anchor(Align2::LEFT_BOTTOM, [16.0, -16.0])
            .order(order)
            .show(ctx, |ui| {
                let response = egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(6)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 10,
                        top: 8,
                        bottom: 10,
                    })
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            close = widgets::icon_button(ui, Icon::Close, "Нуух").clicked();
                            if ui.button("Copy").clicked() {
                                ui.ctx().copy_text(error.clone());
                            }
                            if self.job.is_some() {
                                log = ui.button("Log").clicked();
                            }
                        });
                        egui::ScrollArea::vertical()
                            .max_height(96.0)
                            .show(ui, |ui| {
                                let text = RichText::new(&error).monospace();
                                ui.add(egui::Label::new(text).wrap());
                            });
                    })
                    .response;
                let mut edge = response.rect;
                edge.set_width(4.0);
                ui.painter().rect_filled(edge, 2, theme::BAD);
            });
        if log {
            self.open(Popup::Log);
        }
        if close {
            if self.notice.as_ref().is_some_and(|n| !n.ok) {
                self.notice = None;
            } else {
                self.dismissed = Some(error);
            }
        }
    }

    /// Bottom right: "Sync All", or what is running and how to stop it.
    fn floating(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::Area::new(egui::Id::unique("sync-all"))
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -16.0])
            .show(ctx, |ui| {
                let pill = |ui: &mut egui::Ui, button: egui::Button<'static>| {
                    ui.add_sized(vec2(112.0, 36.0), button.corner_radius(18))
                };
                let Some(job) = self.job.as_mut().filter(|j| j.running()) else {
                    let button = egui::Button::new(
                        RichText::new("Sync All")
                            .strong()
                            .color(egui::Color32::WHITE),
                    )
                    .fill(theme::ACCENT_FILL);
                    let ready = self.snapshot.is_some();
                    if ui
                        .add_enabled_ui(ready, |ui| pill(ui, button))
                        .inner
                        .on_hover_text("Local sync → build → publish (web чатыг extension татна)")
                        .clicked()
                    {
                        actions.push(Action::SyncAll);
                    }
                    return;
                };
                ui.vertical(|ui| {
                    let title = format!("{}…", job.title);
                    if pill(ui, egui::Button::new(title).truncate())
                        .on_hover_text(job.lines.last().map_or("", String::as_str))
                        .clicked()
                    {
                        actions.push(Action::Popup(Popup::Log));
                    }
                    if pill(ui, egui::Button::new("Stop"))
                        .on_hover_text("Аюулгүй: дараа үргэлжлүүлнэ")
                        .clicked()
                    {
                        job.stop();
                    }
                });
            });
    }

    /// A success message that fades by itself.
    fn toast(&mut self, ctx: &egui::Context) {
        let Some(notice) = self.notice.as_ref().filter(|n| n.ok) else {
            return;
        };
        let Some(left) = TOAST.checked_sub(notice.at.elapsed()) else {
            self.notice = None;
            return;
        };
        ctx.request_repaint_after(left);
        egui::Area::new(egui::Id::unique("toast"))
            .anchor(Align2::RIGHT_TOP, [-16.0, HEADER + 8.0])
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .stroke(Stroke::new(1.0, theme::GOOD))
                    .show(ui, |ui| {
                        ui.set_max_width(320.0);
                        colored(ui, theme::GOOD, &notice.text);
                    });
            });
    }

    fn popup(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let open = self.popup.is_some();
        // Called every frame so the first opening animates too; it repaints only while
        // the value is moving.
        let t = ctx.animate_bool_with_time(egui::Id::unique("popup-fade"), open, FADE);
        if let Some(popup) = self.popup {
            self.shown = Some(popup);
        } else if t <= 0.0 {
            self.shown = None;
        }
        let (Some(popup), Some(s)) = (self.shown, &self.snapshot) else {
            return;
        };
        let busy = self.job.as_ref().is_some_and(Job::running);
        let mut asked = Vec::new();
        let mut view = View {
            s,
            forms: &mut self.forms,
            busy,
            verified: self.verified,
            log: self.job.as_ref().map_or(&[], |j| &j.lines),
            actions: &mut asked,
        };
        let response = widgets::popup(ctx, t, popup.border(), |ui| {
            pages::popup(ui, popup, &mut view)
        });
        if open && (response.inner || (response.should_close() && self.confirm.is_none())) {
            actions.push(Action::Close);
        }
        // A popup on its way out takes no more orders, except saving the field that
        // lost focus because it is closing.
        actions.extend(
            asked
                .into_iter()
                .filter(|a| open || matches!(a, Action::Change(_))),
        );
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
                self.finished();
            }
            // Exit is noticed even when a command prints nothing.
            if self.running() {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        let mut actions = Vec::new();
        egui::Panel::top("header")
            .exact_size(HEADER)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::HEADER)
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| self.header(ui, &mut actions));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let Some(s) = &self.snapshot else {
                            ui.centered_and_justified(|ui| muted(ui, "Уншиж байна…"));
                            return;
                        };
                        let busy = self.job.as_ref().is_some_and(Job::running);
                        pages::overview(ui, s, busy, &self.failed, &mut actions);
                        // Narrow windows: room to scroll cards above the floating parts.
                        if ui.available_width() < 900.0 {
                            ui.add_space(150.0);
                        }
                    });
            });
        self.floating(&ctx, &mut actions);
        self.error_box(&ctx);
        self.popup(&ctx, &mut actions);
        for action in actions {
            self.apply(action, &ctx);
        }
        self.dialogs(&ctx);
        self.toast(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &[&str]) -> Vec<String> {
        line.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn sync_failures_are_pinned_to_their_tool() {
        let all = synced_tools(&[words(&["sync"]), words(&["build"])]);
        assert_eq!(all, sync::LOCAL);
        assert_eq!(synced_tools(&[words(&["sync", "agy"])]), ["agy"]);
        assert!(synced_tools(&[words(&["verify"])]).is_empty());

        let partial = words(&["Failed: agy conversation 1: bad", "New: 1  Failed: 1"]);
        assert_eq!(failed_tools(&all, false, &partial), ["agy"]);
        // Sync finished; a later step (publish) failed.
        let later = words(&["New: 0  Failed: 0", "session expired"]);
        assert!(failed_tools(&all, false, &later).is_empty());
        assert_eq!(failed_tools(&all, false, &words(&["locked"])), all);
        assert!(failed_tools(&all, true, &[]).is_empty());
    }

    #[test]
    fn verify_summary_is_read_from_the_output() {
        let lines = words(&["Problem: x", "Checked: 5 messages, 1 parts. Problems: 1"]);
        assert_eq!(problems(&lines), Some(1));
        assert_eq!(problems(&words(&["archive not found"])), None);
    }
}
