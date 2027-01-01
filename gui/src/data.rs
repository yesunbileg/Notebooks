//! State is read on a worker thread: SQLite and the keyring (which may show an unlock
//! prompt) must never stall a frame. The window is repainted only when something changed,
//! so an idle app costs no frames.

use eframe::egui;
use notebooks::config::{self, Account, Config, Origin, Plan};
use notebooks::control::{self, Overview};
use notebooks::{browser, keepalive, probe, publish::Limits, session};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

const TICK: Duration = Duration::from_secs(3);
/// The keyring is asked on request and on every n-th tick.
const KEYRING_TICKS: u32 = 10;

#[derive(Clone, PartialEq)]
pub struct AccountView {
    pub id: String,
    pub email: Option<String>,
    pub settings: Account,
    pub is_default: bool,
    pub has_session: bool,
    pub checked: Option<keepalive::State>,
}

impl AccountView {
    pub fn tail(&self) -> &str {
        &self.id[self.id.len().saturating_sub(6)..]
    }

    pub fn name(&self) -> String {
        if !self.settings.label.is_empty() {
            self.settings.label.clone()
        } else if let Some(email) = &self.email {
            email.clone()
        } else {
            format!("Account …{}", self.tail())
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub config: Config,
    pub root: PathBuf,
    pub origin: Origin,
    pub overview: Overview,
    pub accounts: Vec<AccountView>,
    pub limits: Limits,
    pub timer: bool,
    /// The program the browser starts for the extension, when registered.
    pub host: Option<PathBuf>,
    /// `secret-tool` is how cookies reach the keyring; nothing works without it.
    pub secret_tool: bool,
}

impl Snapshot {
    /// The archive is bound to one account; before that the default one is used.
    pub fn publish_account(&self) -> Option<&AccountView> {
        let id = self
            .overview
            .account
            .as_ref()
            .or(self.config.default_account.as_ref())?;
        self.accounts.iter().find(|a| &a.id == id)
    }

    pub fn has_session(&self) -> bool {
        self.publish_account().is_some_and(|a| a.has_session)
    }

    pub fn extension_connected(&self) -> bool {
        self.host.is_some() || self.accounts.iter().any(|a| a.has_session)
    }

    /// Every first-run step is behind the user.
    pub fn onboarded(&self) -> bool {
        self.overview.exists
            && self.extension_connected()
            && self.has_session()
            && self.overview.conversations > 0
            && self.overview.notebook.is_some()
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(program).is_file()))
}

fn load(keyring: Option<&[AccountView]>) -> Result<Snapshot, String> {
    let text = |e: Box<dyn std::error::Error>| e.to_string();
    let config = Config::load().map_err(text)?;
    let (root, origin) = config.root().map_err(text)?;
    let overview = control::overview(&root);
    let accounts: Vec<AccountView> = control::accounts(&config, &root)
        .map_err(text)?
        .into_iter()
        .map(|known| AccountView {
            has_session: keyring
                .and_then(|old| old.iter().find(|a| a.id == known.id))
                .map_or_else(|| session::has_cookies(&known.id), |a| a.has_session),
            checked: keepalive::state(&known.id),
            settings: config.accounts.get(&known.id).cloned().unwrap_or_default(),
            is_default: config.default_account.as_deref() == Some(&known.id),
            email: known.email,
            id: known.id,
        })
        .collect();
    let account = overview
        .account
        .clone()
        .or_else(|| config.default_account.clone());
    let limits = config.limits(account.as_deref()).map_err(text)?;
    Ok(Snapshot {
        config,
        root,
        origin,
        overview,
        accounts,
        limits,
        timer: keepalive::timer_installed(),
        host: browser::registered(),
        secret_tool: on_path("secret-tool"),
    })
}

pub struct Loader {
    refresh: Sender<()>,
    results: Receiver<Result<Snapshot, String>>,
}

impl Loader {
    pub fn start(ctx: egui::Context) -> Self {
        let (refresh, requests) = mpsc::channel::<()>();
        let (send, results) = mpsc::channel();
        std::thread::spawn(move || {
            let mut last: Option<Result<Snapshot, String>> = None;
            let mut tick = 0;
            loop {
                let cached = last.as_ref().and_then(|r| r.as_ref().ok());
                let reuse = cached
                    .filter(|_| tick % KEYRING_TICKS != 0)
                    .map(|s| s.accounts.as_slice());
                let snapshot = load(reuse);
                if last.as_ref() != Some(&snapshot) {
                    if send.send(snapshot.clone()).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    last = Some(snapshot);
                }
                match requests.recv_timeout(TICK) {
                    Ok(()) => tick = 0,
                    Err(RecvTimeoutError::Timeout) => tick = tick.wrapping_add(1),
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self { refresh, results }
    }

    /// Reload now, including the keyring.
    pub fn refresh(&self) {
        let _ = self.refresh.send(());
    }

    pub fn latest(&self) -> Option<Result<Snapshot, String>> {
        self.results.try_iter().last()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    Info,
    Warn,
    Bad,
}

/// The button offered with the advice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    Nothing,
    Setup,
    Connect,
    Accounts,
    Publish,
}

pub struct Advice {
    pub tone: Tone,
    pub title: &'static str,
    pub detail: String,
    pub next: Next,
}

/// The single most useful thing to tell the user right now.
pub fn advice(s: &Snapshot) -> Advice {
    let say = |tone, title, detail: String, next| Advice {
        tone,
        title,
        detail,
        next,
    };
    let o = &s.overview;
    if !o.exists {
        return say(
            Tone::Warn,
            "Архив үүсгээгүй байна",
            format!("{} дотор үүснэ.", s.root.display()),
            Next::Setup,
        );
    }
    if o.busy {
        return say(
            Tone::Info,
            "Ажиллаж байна",
            "Архивыг ашиглаж байна. Тоонууд өөрөө шинэчлэгдэнэ.".into(),
            Next::Nothing,
        );
    }
    let Some(account) = s.publish_account() else {
        let (detail, next) = if s.extension_connected() {
            (
                "Brave extension дээр «Save NotebookLM session» дарна уу.",
                Next::Accounts,
            )
        } else {
            ("Эхлээд Brave extension-оо холбоно уу.", Next::Connect)
        };
        return say(Tone::Warn, "Google account алга", detail.into(), next);
    };
    if !account.has_session || account.checked.as_ref().is_some_and(|c| !c.valid) {
        return say(
            Tone::Bad,
            "Google session хүчингүй",
            format!(
                "{}: extension-оос session дахин хадгална уу.",
                account.name()
            ),
            Next::Accounts,
        );
    }
    let full = o.notes >= s.limits.notes as i64;
    if full && !probe::allows_compaction(o.probe.as_deref()) {
        return say(
            Tone::Bad,
            "Note дүүрсэн, publish зогсоно",
            format!(
                "Probe: {}. Publish хэсгийн «Оношилгоо»-оос Probe ажиллуулна уу. Юу ч устгаагүй.",
                o.probe.as_deref().unwrap_or("хийгээгүй")
            ),
            Next::Publish,
        );
    }
    if full {
        return say(
            Tone::Info,
            "Note дүүрсэн",
            "Дараагийн publish хамгийн хуучин чатуудыг text source болгож, буцааж уншиж \
             баталгаажуулсны дараа note-ыг чөлөөлнө."
                .into(),
            Next::Publish,
        );
    }
    say(
        Tone::Good,
        "Бэлэн",
        format!("{} note-ын зай үлдсэн.", s.limits.notes as i64 - o.notes),
        Next::Publish,
    )
}

/// Accepts a bare notebook ID or the address copied from the browser.
pub fn notebook_id(input: &str) -> Option<&str> {
    let input = input.trim();
    let id = match input.split_once("/notebook/") {
        Some((_, rest)) => rest.split(['/', '?', '#']).next().unwrap_or_default(),
        None => input,
    };
    let valid = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then_some(id)
}

pub fn ago(at_ms: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    match (now - at_ms).max(0) / 1000 {
        0..60 => "саяхан".to_owned(),
        s @ 60..3600 => format!("{} минутын өмнө", s / 60),
        s @ 3600..86_400 => format!("{} цагийн өмнө", s / 3600),
        s => format!("{} өдрийн өмнө", s / 86_400),
    }
}

pub fn plan_name(plan: Plan) -> String {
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

pub fn root_origin(origin: config::Origin) -> &'static str {
    match origin {
        Origin::Environment => "NOTEBOOKS_HOME",
        Origin::ConfigFile => "таны сонгосон",
        Origin::Default => "анхдагч",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(notes: i64, probe: Option<&str>) -> Snapshot {
        let id = "1".repeat(21);
        Snapshot {
            config: Config::default(),
            root: "/x".into(),
            origin: Origin::Default,
            overview: Overview {
                exists: true,
                notes,
                account: Some(id.clone()),
                probe: probe.map(str::to_owned),
                ..Default::default()
            },
            accounts: vec![AccountView {
                id,
                email: None,
                settings: Account::default(),
                is_default: true,
                has_session: true,
                checked: None,
            }],
            limits: Limits::default(),
            timer: false,
            host: None,
            secret_tool: true,
        }
    }

    #[test]
    fn advice_matches_what_publish_will_do_at_the_note_limit() {
        assert_eq!(advice(&snapshot(499, None)).tone, Tone::Good);
        assert_eq!(advice(&snapshot(500, None)).tone, Tone::Bad);
        assert_eq!(advice(&snapshot(500, Some("not_freed"))).tone, Tone::Bad);
        for verdict in ["freed", "limit_not_enforced"] {
            assert_eq!(advice(&snapshot(500, Some(verdict))).tone, Tone::Info);
        }
        let mut expired = snapshot(1, None);
        expired.accounts[0].has_session = false;
        assert_eq!(advice(&expired).tone, Tone::Bad);
    }

    #[test]
    fn a_pasted_browser_address_yields_the_notebook_id() {
        let id = "3f2a9c1b-7e4d-4a10-9b2c-0d1e2f3a4b5c";
        for input in [
            id.to_owned(),
            format!("  {id}\n"),
            format!("https://notebook.google.com/notebook/{id}"),
            format!("https://notebooklm.google.com/notebook/{id}?authuser=1#x"),
        ] {
            assert_eq!(notebook_id(&input), Some(id));
        }
        for bad in ["", "two words", "https://notebook.google.com/"] {
            assert_eq!(notebook_id(bad), None);
        }
    }
}
