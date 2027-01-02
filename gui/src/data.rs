//! State is read on a worker thread: SQLite, the disk walk and the keyring (which may
//! show an unlock prompt) must never stall a frame. Nothing is polled: the thread sleeps
//! until the app asks (startup, the refresh button, a finished job, a changed setting).

use eframe::egui;
use notebooks::config::{self, Account, Config, Origin};
use notebooks::control::{self, Archive, Overview};
use notebooks::{browser, keepalive, probe, publish::Limits, session};
use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Clone, PartialEq)]
pub struct AccountView {
    pub id: String,
    pub email: Option<String>,
    pub settings: Account,
    pub is_default: bool,
    pub has_session: bool,
    pub checked: Option<keepalive::State>,
}

#[allow(dead_code)]
pub fn tail(id: &str) -> String {
    let skip = id.chars().count().saturating_sub(6);
    format!("…{}", id.chars().skip(skip).collect::<String>())
}

impl AccountView {
    /// The email, else the last digits of the ID.
    pub fn who(&self) -> String {
        self.email.clone().unwrap_or_else(|| "No email".to_owned())
    }

    pub fn name(&self) -> String {
        if self.settings.label.is_empty() {
            self.who()
        } else {
            self.settings.label.clone()
        }
    }

    pub fn session(&self) -> Session {
        match &self.checked {
            _ if !self.has_session => Session::Missing,
            Some(c) if c.valid => Session::Ok,
            Some(_) => Session::Expired,
            None => Session::Unchecked,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Session {
    Ok,
    Unchecked,
    Expired,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenAi,
    Google,
    Anthropic,
    Local,
}

impl Provider {
    pub const ALL: [Self; 4] = [Self::OpenAi, Self::Google, Self::Anthropic, Self::Local];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Google => "Google",
            Self::Anthropic => "Anthropic",
            Self::Local => "Local",
        }
    }

    /// Services that share one row per account, with the row's prefix.
    fn families(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::OpenAi => &[("", &["chatgpt", "chatgpt_dots", "chatgpt_codex"])],
            Self::Google => &[("", &["gemini"]), ("AI Studio", &["ai_studio"])],
            Self::Anthropic => &[("", &["claude", "claude_duet"])],
            Self::Local => &[
                ("Codex", &["codex"]),
                ("Claude Code", &["claude_code"]),
                ("OpenCode", &["opencode"]),
                ("Agy", &["agy"]),
            ],
        }
    }
}

/// One chip: an account of a web service, or a local tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub account: String,
    pub services: &'static [&'static str],
    pub chats: i64,
    pub pending: i64,
    pub skipped: bool,
}

impl Row {
    /// The site where the extension syncs this row. Local tools have none.
    pub fn site(&self) -> Option<&'static str> {
        match *self.services.first()? {
            "chatgpt" => Some("https://chatgpt.com/"),
            "gemini" => Some("https://gemini.google.com/app"),
            "ai_studio" => Some("https://aistudio.google.com/"),
            "claude" => Some("https://claude.ai/"),
            _ => None,
        }
    }

    pub fn status(&self) -> String {
        let state = if self.skipped {
            "skipped".to_owned()
        } else if self.pending > 0 {
            format!("{} pending", self.pending)
        } else {
            "synced".to_owned()
        };
        format!("{} chats · {state}", self.chats)
    }
}

/// The chips of one card. Local tools are always listed; web accounts once seen.
pub fn rows(provider: Provider, config: &Config, archive: &Archive) -> Vec<Row> {
    let mut rows = Vec::new();
    for &(prefix, services) in provider.families() {
        let mut accounts: BTreeMap<&str, (i64, i64, Option<&str>)> = BTreeMap::new();
        if provider == Provider::Local {
            accounts.insert("local", (0, 0, None));
        }
        let of_family = |service: &str| services.contains(&service);
        for t in archive.tallies.iter().filter(|t| of_family(&t.service)) {
            let entry = accounts.entry(&t.account).or_default();
            entry.0 += t.chats;
            entry.1 += t.pending;
            entry.2 = entry.2.or(t.email.as_deref());
        }
        // An unlinked account stays listed, so it can be switched on again.
        for key in &config.skip {
            if let Some((service, account)) = key.split_once(':')
                && of_family(service)
            {
                accounts.entry(account).or_default();
            }
        }
        for (account, (chats, pending, email)) in accounts {
            let who = email.map_or_else(|| "No email".to_owned(), str::to_owned);
            rows.push(Row {
                name: match (provider, prefix) {
                    (Provider::Local, tool) => tool.to_owned(),
                    (_, "") => who,
                    (_, prefix) => format!("{prefix} · {who}"),
                },
                account: account.to_owned(),
                services,
                chats,
                pending,
                skipped: services.iter().all(|s| config.skips(s, account)),
            });
        }
    }
    rows
}

/// Bytes on disk, by part of the archive folder.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Usage {
    pub raw: u64,
    pub files: u64,
    pub sqlite: u64,
    pub backups: u64,
    pub outbox: u64,
    pub total: u64,
}

impl Usage {
    pub fn parts(&self) -> [(&'static str, u64); 6] {
        let named = self.raw + self.files + self.sqlite + self.backups + self.outbox;
        [
            ("raw", self.raw),
            ("Files", self.files),
            ("sqlite", self.sqlite),
            ("backups", self.backups),
            ("outbox", self.outbox),
            ("other", self.total.saturating_sub(named)),
        ]
    }

    /// Hard-linked copies (see "Clean duplicates") are counted once.
    fn measure(root: &Path) -> Self {
        fn walk(root: &Path, dir: &Path, seen: &mut HashSet<(u64, u64)>, usage: &mut Usage) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                let path = entry.path();
                if meta.is_dir() {
                    walk(root, &path, seen, usage);
                } else if meta.is_file()
                    && (meta.nlink() < 2 || seen.insert((meta.dev(), meta.ino())))
                {
                    let size = meta.len();
                    usage.total += size;
                    let Ok(at) = path.strip_prefix(root) else {
                        continue;
                    };
                    if at.starts_with(".data/raw") {
                        usage.raw += size;
                    } else if at.starts_with(".data/outbox") {
                        usage.outbox += size;
                    } else if at.starts_with("Files") {
                        usage.files += size;
                    } else if at.starts_with("backups") {
                        usage.backups += size;
                    } else if at
                        .to_str()
                        .is_some_and(|s| s.starts_with(".data/archive.sqlite"))
                    {
                        usage.sqlite += size;
                    }
                }
            }
        }
        let mut usage = Self::default();
        // Only an archive is measured: a chosen folder may hold anything else.
        if root.join(".data/archive.sqlite").is_file() {
            walk(root, root, &mut HashSet::new(), &mut usage);
        }
        usage
    }
}

#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub config: Config,
    pub root: PathBuf,
    pub origin: Origin,
    pub overview: Overview,
    pub archive: Archive,
    pub usage: Usage,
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

    /// The command that publishes, once a session and a notebook are known.
    pub fn publish_command(&self) -> Option<Vec<String>> {
        let account = self.publish_account().filter(|a| a.has_session)?;
        let (notebook, _) = self.overview.notebook.as_ref()?;
        Some(vec!["publish".into(), account.id.clone(), notebook.clone()])
    }

    pub fn sources_used(&self) -> i64 {
        self.overview
            .remote_sources
            .unwrap_or(self.overview.sources)
    }
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(program).is_file()))
}

fn load() -> Result<Snapshot, String> {
    let text = |e: Box<dyn std::error::Error>| e.to_string();
    let config = Config::load().map_err(text)?;
    let (root, origin) = config.root().map_err(text)?;
    let overview = control::overview(&root);
    let accounts: Vec<AccountView> = control::accounts(&config, &root)
        .map_err(text)?
        .into_iter()
        .map(|known| AccountView {
            has_session: session::has_cookies(&known.id),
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
        archive: control::archive(&root),
        usage: Usage::measure(&root),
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
            loop {
                if send.send(load()).is_err() {
                    return;
                }
                ctx.request_repaint();
                if requests.recv().is_err() {
                    return;
                }
                // Several requests while loading need only one more load.
                while requests.try_recv().is_ok() {}
            }
        });
        Self { refresh, results }
    }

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

pub struct Advice {
    pub tone: Tone,
    pub title: &'static str,
    pub detail: String,
}

/// The single most useful thing to tell the user right now.
pub fn advice(s: &Snapshot) -> Advice {
    let say = |tone, title, detail: String| Advice {
        tone,
        title,
        detail,
    };
    let o = &s.overview;
    if !o.exists {
        return say(
            Tone::Warn,
            "Архив үүсгээгүй байна",
            format!("{} дотор үүснэ.", s.root.display()),
        );
    }
    if o.busy {
        return say(
            Tone::Info,
            "Ажиллаж байна",
            "Архивыг өөр процесс ашиглаж байна. Дууссаны дараа шинэчилнэ үү.".into(),
        );
    }
    let Some(account) = s.publish_account() else {
        return say(
            Tone::Warn,
            "Google account алга",
            "Brave extension дээр «Save NotebookLM session» дарна уу.".into(),
        );
    };
    if matches!(account.session(), Session::Missing | Session::Expired) {
        return say(
            Tone::Bad,
            "Google session хүчингүй",
            format!(
                "{}: extension-оос session дахин хадгална уу.\nRun: Save from Brave",
                account.name()
            ),
        );
    }
    let full = o.notes >= s.limits.notes as i64;
    if full && !probe::allows_compaction(o.probe.as_deref()) {
        return say(
            Tone::Bad,
            "Note дүүрсэн, publish зогсоно",
            format!(
                "Probe: {}. Тохиргоо › Оношилгоо дотроос Probe ажиллуулна уу. Юу ч устгаагүй.",
                o.probe.as_deref().unwrap_or("хийгээгүй")
            ),
        );
    }
    if full {
        return say(
            Tone::Info,
            "Note дүүрсэн",
            "Дараагийн publish хамгийн хуучин чатуудыг text source болгож, буцааж уншиж \
             баталгаажуулсны дараа note-ыг чөлөөлнө."
                .into(),
        );
    }
    say(
        Tone::Good,
        "Бэлэн",
        format!("{} note-ын зай үлдсэн.", s.limits.notes as i64 - o.notes),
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

/// `1748` → `1,748`.
pub fn count(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1023.5 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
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
    use notebooks::control::Tally;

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
            archive: Archive::default(),
            usage: Usage::default(),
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

    #[test]
    fn chips_group_services_per_account_and_keep_unlinked_ones() {
        let tally = |service: &str, account: &str, chats, email: Option<&str>| Tally {
            service: service.into(),
            account: account.into(),
            chats,
            pending: 1,
            email: email.map(str::to_owned),
        };
        let archive = Archive {
            tallies: vec![
                tally("chatgpt", "user-abcdef123456", 5, Some("a@example.com")),
                tally("chatgpt_codex", "user-abcdef123456", 2, None),
                tally("ai_studio", "999000111", 9, None),
                tally("codex", "local", 3, None),
            ],
            ..Default::default()
        };
        let mut config = Config::default();
        config.set_skipped("claude", "gone", true);
        config.set_skipped("claude_duet", "gone", true);

        let openai = rows(Provider::OpenAi, &config, &archive);
        assert_eq!(openai.len(), 1);
        assert_eq!(
            (openai[0].name.as_str(), openai[0].chats, openai[0].pending),
            ("a@example.com", 7, 2)
        );
        let google = rows(Provider::Google, &config, &archive);
        assert_eq!(google[0].name, "AI Studio · No email");
        let anthropic = rows(Provider::Anthropic, &config, &archive);
        assert!(anthropic[0].skipped && anthropic[0].chats == 0);
        let local = rows(Provider::Local, &config, &archive);
        let names: Vec<_> = local.iter().map(|r| (r.name.as_str(), r.chats)).collect();
        assert_eq!(
            names,
            [
                ("Codex", 3),
                ("Claude Code", 0),
                ("OpenCode", 0),
                ("Agy", 0)
            ]
        );
    }

    #[test]
    fn numbers_and_sizes_are_readable() {
        assert_eq!(
            [count(0), count(999), count(1748), count(1_234_567)],
            ["0", "999", "1,748", "1,234,567"]
        );
        assert_eq!(
            [size(0), size(1536), size(741 << 20), size(1_181_116_006)],
            ["0 B", "1.5 KB", "741 MB", "1.1 GB"]
        );
        assert_eq!(tail("user-abcdef123456"), "…123456");
    }
}
