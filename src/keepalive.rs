//! Keeps saved Google sessions fresh while no publication is running.
//!
//! Google rotates `__Secure-1PSIDTS` and replaces the old value. A browser that still
//! uses the same session can be signed out by this, so the timer is opt-in.

use crate::{
    build::write_atomic,
    config,
    model::{Result, sha256_hex},
    nblm::{self, Rotation},
    session,
    store::private_dir,
};
use serde_json::{Value, json};
use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Google answers RotateCookies with this cadence in mind.
const INTERVAL_MINUTES: u32 = 8;
const MIN_GAP_MS: i64 = 60_000;
/// After a 401 the same cookies are not sent again for this long.
const COOLDOWN_MS: i64 = 30 * 60_000;
const UNIT: &str = "notebooks-keepalive";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn state_dir() -> Result<PathBuf> {
    let dir = config::dir()?.join("state");
    private_dir(&dir)?;
    Ok(dir)
}

/// One process at a time may hold and rewrite a saved session. `None`: it is in use.
pub fn try_session_lock(account: &str) -> Result<Option<File>> {
    session::check_account(account)?;
    let lock = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(state_dir()?.join(format!("{account}.lock")))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// The result of the last check, for display.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub at_ms: i64,
    pub valid: bool,
    pub detail: String,
    /// RotateCookies answered 401 for the cookies with this hash.
    refused: Option<String>,
}

pub fn state(account: &str) -> Option<State> {
    session::check_account(account).ok()?;
    let path = config::dir()
        .ok()?
        .join("state")
        .join(format!("{account}.json"));
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(State {
        at_ms: v["atMs"].as_i64()?,
        valid: v["valid"].as_bool()?,
        detail: v["detail"].as_str().unwrap_or_default().to_owned(),
        refused: v["refused"].as_str().map(str::to_owned),
    })
}

pub fn record(account: &str, valid: bool, detail: &str, refused: Option<String>) -> Result<()> {
    session::check_account(account)?;
    write_atomic(
        &state_dir()?.join(format!("{account}.json")),
        &serde_json::to_vec(
            &json!({"atMs": now_ms(), "valid": valid, "detail": detail, "refused": refused}),
        )?,
    )
}

/// Drops what is known about a session that was replaced or removed.
pub fn forget(account: &str) {
    if session::check_account(account).is_ok()
        && let Ok(dir) = state_dir()
    {
        let _ = std::fs::remove_file(dir.join(format!("{account}.json")));
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Valid,
    Invalid(String),
    /// A publication holds the session and rotates it itself.
    Busy,
    TooSoon,
    CoolingDown,
}

fn throttle(previous: Option<&State>, fingerprint: &str, now: i64) -> Option<Outcome> {
    let previous = previous?;
    let age = now - previous.at_ms;
    if previous.refused.as_deref() == Some(fingerprint) && (0..COOLDOWN_MS).contains(&age) {
        return Some(Outcome::CoolingDown);
    }
    // A newly captured session is checked at once: only a good result is reused.
    (previous.valid && (0..MIN_GAP_MS).contains(&age)).then_some(Outcome::TooSoon)
}

/// Rotates one saved session, then proves it still opens NotebookLM.
pub fn refresh(account: &str) -> Result<Outcome> {
    let Some(_lock) = try_session_lock(account)? else {
        return Ok(Outcome::Busy);
    };
    let jar = session::load_cookies(account)?;
    let fingerprint = sha256_hex(jar.header().as_bytes());
    if let Some(skip) = throttle(state(account).as_ref(), &fingerprint, now_ms()) {
        return Ok(skip);
    }
    let (rotation, checked) = nblm::keep_alive(account, jar);
    let refused = matches!(rotation, Ok(Rotation::Refused(401))).then_some(fingerprint);
    let (outcome, detail) = match checked {
        Ok(()) => (
            Outcome::Valid,
            match rotation {
                Ok(Rotation::Rotated) => "refreshed".to_owned(),
                Ok(Rotation::Unchanged) => "valid, nothing to rotate".to_owned(),
                Ok(Rotation::Refused(code)) => format!("valid, rotation refused ({code})"),
                Err(e) => format!("valid, rotation failed: {e}"),
            },
        ),
        // Offline or a server fault says nothing about the session: keep the last state.
        Err(e) if !nblm::is_session_error(&e.to_string()) => return Err(e),
        Err(e) => (Outcome::Invalid(e.to_string()), e.to_string()),
    };
    record(account, outcome == Outcome::Valid, &detail, refused)?;
    Ok(outcome)
}

fn unit_dir() -> Result<PathBuf> {
    Ok(config::xdg_config()?.join("systemd/user"))
}

pub fn timer_installed() -> bool {
    unit_dir().is_ok_and(|d| d.join(format!("{UNIT}.timer")).exists())
}

fn systemctl(args: &[&str]) -> Result<()> {
    let ok = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .status()
        .map_err(|_| "systemctl unavailable")?
        .success();
    if !ok {
        return Err(format!("systemctl --user {} failed", args.join(" ")).into());
    }
    Ok(())
}

/// Quotes a path for `ExecStart=`, where `%` and `$` are expanded by systemd.
fn exec_quote(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// Installs and starts a `systemd --user` timer that runs `<cli> <command>`.
fn install_units(
    unit: &str,
    description: &str,
    cli: &std::path::Path,
    command: &str,
    schedule: &str,
) -> Result<()> {
    let cli = cli
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or("unusable program path")?;
    let dir = unit_dir()?;
    std::fs::create_dir_all(&dir)?;
    write_atomic(
        &dir.join(format!("{unit}.service")),
        format!(
            "[Unit]\nDescription={description}\n\n\
             [Service]\nType=oneshot\nExecStart={} {command}\n",
            exec_quote(cli)
        )
        .as_bytes(),
    )?;
    write_atomic(
        &dir.join(format!("{unit}.timer")),
        format!(
            "[Unit]\nDescription={description}\n\n\
             [Timer]\n{schedule}\n\n\
             [Install]\nWantedBy=timers.target\n"
        )
        .as_bytes(),
    )?;
    let enabled = systemctl(&["daemon-reload"])
        .and_then(|()| systemctl(&["enable", "--now", &format!("{unit}.timer")]));
    // A timer that never started must not be shown as installed.
    if enabled.is_err() {
        let _ = remove_units(unit);
    }
    enabled
}

fn remove_units(unit: &str) -> Result<()> {
    let dir = unit_dir()?;
    // Absent or already stopped units are fine; the files are what make it return.
    let _ = systemctl(&["disable", "--now", &format!("{unit}.timer")]);
    for name in [format!("{unit}.timer"), format!("{unit}.service")] {
        match std::fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let _ = systemctl(&["daemon-reload"]);
    Ok(())
}

/// Refreshes the saved sessions every few minutes.
pub fn install_timer(cli: &std::path::Path) -> Result<()> {
    install_units(
        UNIT,
        "Refresh the saved NotebookLM session",
        cli,
        "keepalive",
        &format!("OnActiveSec=1min\nOnUnitActiveSec={INTERVAL_MINUTES}min\nAccuracySec=15s"),
    )
}

pub fn remove_timer() -> Result<()> {
    remove_units(UNIT)
}

const SYNC_UNIT: &str = "notebooks-sync";

/// Imports the local tools every hour; a missed run happens at the next start.
pub fn install_sync_timer(cli: &std::path::Path) -> Result<()> {
    install_units(
        SYNC_UNIT,
        "Sync local AI chats into Notebooks",
        cli,
        "sync",
        "OnCalendar=hourly\nPersistent=true\nRandomizedDelaySec=5min",
    )
}

pub fn remove_sync_timer() -> Result<()> {
    remove_units(SYNC_UNIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_cookies_cool_down_and_new_cookies_do_not() {
        let refused = State {
            at_ms: 1_000,
            valid: false,
            detail: String::new(),
            refused: Some("old".into()),
        };
        assert_eq!(
            throttle(Some(&refused), "old", 2_000),
            Some(Outcome::CoolingDown)
        );
        assert_eq!(throttle(Some(&refused), "new", 2_000), None);
        assert_eq!(throttle(Some(&refused), "old", 1_000 + COOLDOWN_MS), None);
        let good = State {
            valid: true,
            refused: None,
            ..refused
        };
        assert_eq!(throttle(Some(&good), "x", 2_000), Some(Outcome::TooSoon));
        assert_eq!(throttle(Some(&good), "x", 1_000 + MIN_GAP_MS), None);
        assert_eq!(exec_quote("/a b/%x$"), "\"/a b/%%x$$\"");
    }
}
