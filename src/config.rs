//! User settings in `$XDG_CONFIG_HOME/notebooks/config.json`. No secrets: Google
//! cookies stay in the keyring.
//!
//! The browser starts the native host without the shell's environment, so a folder chosen
//! here (not only `NOTEBOOKS_HOME`) is what makes the extension write to the right place.

use crate::{
    build::write_atomic,
    model::Result,
    publish::Limits,
    session,
    store::{Store, private_dir},
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Google's published limits per plan ("Learn about Gemini Notebook's plans").
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    #[default]
    Free,
    Plus,
    Pro,
    Ultra20,
    Ultra30,
}

impl Plan {
    pub const ALL: [Self; 5] = [
        Self::Free,
        Self::Plus,
        Self::Pro,
        Self::Ultra20,
        Self::Ultra30,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Plus => "plus",
            Self::Pro => "pro",
            Self::Ultra20 => "ultra20",
            Self::Ultra30 => "ultra30",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.key() == s)
            .ok_or_else(|| "plan must be free, plus, pro, ultra20 or ultra30".into())
    }

    /// `(note sources, other sources)` per notebook.
    pub fn limits(self) -> (usize, usize) {
        match self {
            Self::Free => (500, 50),
            Self::Plus => (500, 100),
            Self::Pro => (500, 300),
            Self::Ultra20 => (600, 500),
            Self::Ultra30 => (600, 600),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Account {
    pub label: String,
    pub plan: Plan,
    /// Lower caps than the plan's; publication never exceeds the plan.
    pub notes: Option<usize>,
    pub sources: Option<usize>,
    /// Sources per notebook as the server last reported it.
    pub detected_sources: Option<usize>,
}

/// Accounts the extension handles at once unless the app says otherwise.
pub const DEFAULT_PARALLEL: u8 = MAX_PARALLEL;
pub const MAX_PARALLEL: u8 = 64;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Config {
    pub home: Option<PathBuf>,
    pub default_account: Option<String>,
    /// Newest chats that are always notes; `usize::MAX` means "all".
    pub recent_notes: Option<usize>,
    pub accounts: BTreeMap<String, Account>,
    /// `service:account` pairs that are not synced.
    pub skip: BTreeSet<String>,
    /// Accounts the browser extension syncs at once.
    pub parallel: Option<u8>,
}

/// Where the archive folder came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Environment,
    ConfigFile,
    Default,
}

/// An optional positive number.
fn limit(v: &Value) -> Result<Option<usize>> {
    if v.is_null() {
        return Ok(None);
    }
    v.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0)
        .map(Some)
        .ok_or_else(|| "a limit must be a positive number".into())
}

fn user_home() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?))
}

/// `~/.config`, honouring `XDG_CONFIG_HOME`.
pub fn xdg_config() -> Result<PathBuf> {
    match env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => Ok(dir),
        _ => Ok(user_home()?.join(".config")),
    }
}

pub fn dir() -> Result<PathBuf> {
    Ok(xdg_config()?.join("notebooks"))
}

fn file() -> Result<PathBuf> {
    Ok(dir()?.join("config.json"))
}

fn skip_key(service: &str, account: &str) -> String {
    format!("{service}:{account}")
}

impl Config {
    pub fn skips(&self, service: &str, account: &str) -> bool {
        !self.skip.is_empty() && self.skip.contains(&skip_key(service, account))
    }

    pub fn set_skipped(&mut self, service: &str, account: &str, skipped: bool) {
        let key = skip_key(service, account);
        if skipped {
            self.skip.insert(key);
        } else {
            self.skip.remove(&key);
        }
    }

    pub fn load() -> Result<Self> {
        Self::read(&file()?)
    }

    /// A damaged file is an error: falling back silently would write to the wrong folder.
    fn read(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Self::from_json(&serde_json::from_slice(&bytes)?)
                .map_err(|e| format!("{}: {e}", path.display()).into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn from_json(v: &Value) -> Result<Self> {
        if !v.is_object() {
            return Err("settings must be a JSON object".into());
        }
        let text = |key: &str| v[key].as_str().filter(|s| !s.is_empty());
        let mut accounts = BTreeMap::new();
        for (id, a) in v["accounts"].as_object().into_iter().flatten() {
            session::check_account(id)?;
            accounts.insert(
                id.clone(),
                Account {
                    label: a["label"].as_str().unwrap_or_default().to_owned(),
                    plan: a["plan"].as_str().map_or(Ok(Plan::Free), Plan::parse)?,
                    notes: limit(&a["notes"])?,
                    sources: limit(&a["sources"])?,
                    detected_sources: limit(&a["detected_sources"])?,
                },
            );
        }
        let recent_notes = match &v["recent_notes"] {
            Value::Null => None,
            Value::String(s) if s == "all" => Some(usize::MAX),
            n => Some(
                n.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("recent_notes must be a number or \"all\"")?,
            ),
        };
        let home = text("home").map(PathBuf::from);
        if home.as_ref().is_some_and(|p| !p.is_absolute()) {
            return Err("home must be an absolute path".into());
        }
        Ok(Self {
            home,
            default_account: text("default_account").map(str::to_owned),
            recent_notes,
            accounts,
            skip: v["skip"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect(),
            parallel: v["parallel"]
                .as_u64()
                .map(|n| n.clamp(1, u64::from(MAX_PARALLEL)) as u8),
        })
    }

    fn to_json(&self) -> Value {
        let accounts: Map<String, Value> = self
            .accounts
            .iter()
            .map(|(id, a)| {
                let mut v = json!({"label": a.label, "plan": a.plan.key()});
                if let Some(n) = a.notes {
                    v["notes"] = json!(n);
                }
                if let Some(n) = a.sources {
                    v["sources"] = json!(n);
                }
                if let Some(n) = a.detected_sources {
                    v["detected_sources"] = json!(n);
                }
                (id.clone(), v)
            })
            .collect();
        let recent = self.recent_notes.map(|n| {
            if n == usize::MAX {
                json!("all")
            } else {
                json!(n)
            }
        });
        json!({
            "home": self.home,
            "default_account": self.default_account,
            "recent_notes": recent,
            "accounts": accounts,
            "skip": self.skip,
            "parallel": self.parallel,
        })
    }

    /// Read, change and atomically replace the file under a lock, so the app, the CLI and
    /// the native host cannot lose each other's changes.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self> {
        let path = file()?;
        private_dir(&dir()?)?;
        let _lock = Store::acquire_lock_wait(&dir()?.join("config.lock"), Duration::from_secs(10))?;
        let mut config = Self::read(&path)?;
        change(&mut config);
        write_atomic(&path, &serde_json::to_vec_pretty(&config.to_json())?)?;
        Ok(config)
    }

    /// `NOTEBOOKS_HOME`, then the chosen folder, then `~/Memory`.
    pub fn root(&self) -> Result<(PathBuf, Origin)> {
        if let Some(dir) = env::var_os("NOTEBOOKS_HOME").filter(|v| !v.is_empty()) {
            return Ok((dir.into(), Origin::Environment));
        }
        match &self.home {
            Some(dir) => Ok((dir.clone(), Origin::ConfigFile)),
            None => Ok((user_home()?.join("Memory"), Origin::Default)),
        }
    }

    /// The account to use when a command names none.
    pub fn account(&self) -> Result<&str> {
        self.default_account
            .as_deref()
            .ok_or_else(|| "no default Google account; run `notebooks account default <id>`".into())
    }

    /// Publication limits for one account. Environment variables win over the file.
    pub fn limits(&self, account: Option<&str>) -> Result<Limits> {
        let mut limits = Limits::default();
        if let Some(a) = account.and_then(|id| self.accounts.get(id)) {
            let (notes, sources) = a.plan.limits();
            limits.notes = a.notes.map_or(notes, |n| n.min(notes));
            // What the server reports wins over the plan picked by hand.
            let sources = a.detected_sources.unwrap_or(sources);
            limits.sources = a.sources.map_or(sources, |n| n.min(sources));
        }
        if let Some(n) = self.recent_notes {
            limits.recent_notes = n;
        }
        if let Some(value) = env::var_os("NOTEBOOKS_RECENT_NOTES") {
            limits.recent_notes = match value.to_str() {
                Some("all") => usize::MAX,
                Some(n) => n
                    .parse()
                    .map_err(|_| "NOTEBOOKS_RECENT_NOTES must be a number or \"all\"")?,
                None => return Err("NOTEBOOKS_RECENT_NOTES must be a number or \"all\"".into()),
            };
        }
        Ok(limits)
    }
}

/// The archive folder every command and the native host use.
pub fn root() -> Result<PathBuf> {
    Ok(Config::load()?.root()?.0)
}

/// `~` is expanded; anything else must be absolute, because the browser, the shell and
/// systemd each start in a different directory.
pub fn absolute(input: &str) -> Result<PathBuf> {
    let input = input.trim();
    let path = match input.strip_prefix("~") {
        Some("") => user_home()?,
        Some(rest) if rest.starts_with('/') => user_home()?.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(input),
    };
    if !path.is_absolute() {
        return Err("the archive folder must be an absolute path".into());
    }
    Ok(path)
}

/// Remembers the folder. Nothing is moved: an existing archive stays where it is.
pub fn set_home(input: &str) -> Result<PathBuf> {
    let path = absolute(input)?;
    if path.exists() && !path.is_dir() {
        return Err("the archive folder is a file".into());
    }
    let chosen = path.clone();
    Config::update(|c| c.home = Some(chosen))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_reject_damage() {
        let mut config = Config {
            home: Some("/data/My Memory".into()),
            default_account: Some("1".repeat(21)),
            recent_notes: Some(usize::MAX),
            accounts: BTreeMap::new(),
            skip: BTreeSet::from(["codex:local".to_owned()]),
            parallel: Some(6),
        };
        config.accounts.insert(
            "1".repeat(21),
            Account {
                label: "work".into(),
                plan: Plan::Pro,
                notes: Some(400),
                sources: None,
                detected_sources: Some(300),
            },
        );
        assert_eq!(Config::from_json(&config.to_json()).unwrap(), config);
        assert_eq!(Config::from_json(&json!({})).unwrap(), Config::default());
        assert!(Config::from_json(&json!([])).is_err());
        assert!(Config::from_json(&json!({"home": "Memory"})).is_err());
        assert!(Config::from_json(&json!({"recent_notes": "many"})).is_err());
        assert!(Config::from_json(&json!({"accounts": {"12": {}}})).is_err());
    }

    #[test]
    fn plan_sets_the_limits_and_paths_must_be_absolute() {
        let mut config = Config::default();
        config.accounts.insert(
            "2".repeat(21),
            Account {
                label: String::new(),
                plan: Plan::Ultra30,
                ..Default::default()
            },
        );
        let limits = config.limits(Some(&"2".repeat(21))).unwrap();
        assert_eq!((limits.notes, limits.sources), (600, 600));
        assert_eq!(config.limits(None).unwrap().sources, 50);
        // An override lowers a plan's limit and never raises it.
        let account = config.accounts.get_mut(&"2".repeat(21)).unwrap();
        (account.notes, account.sources) = (Some(10), Some(9000));
        let limits = config.limits(Some(&"2".repeat(21))).unwrap();
        assert_eq!((limits.notes, limits.sources), (10, 600));
        config.set_skipped("agy", "local", true);
        assert!(config.skips("agy", "local") && !config.skips("codex", "local"));
        assert!(absolute("relative/dir").is_err());
        assert!(absolute("~/Memory").unwrap().ends_with("Memory"));
    }
}
