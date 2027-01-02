//! Master Token bridge backed by the isolated gpsoauth venv and Linux keyring.
//! Secrets are passed strictly via stdin/stdout JSON and never written to disk or logs.

use crate::{
    model::Result,
    session::{self, Jar},
};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn helper_paths() -> Result<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME").ok_or("HOME not set")?;
    let base = PathBuf::from(home).join(".local/share/notebooks");
    let py = base.join("gpsoauth-venv/bin/python");
    let script = base.join("nblm-master-auth.py");
    if py.exists() && script.exists() {
        return Ok((py, script));
    }
    // A system package ships the script and depends on the distribution's gpsoauth.
    let system = PathBuf::from("/usr/share/notebooks/nblm-master-auth.py");
    if system.exists() {
        return Ok(("python3".into(), system));
    }
    Err("gpsoauth helper not installed; run packaging/install.sh".into())
}

fn call_helper(payload: &Value) -> Result<Value> {
    let (py, script) = helper_paths()?;
    let mut child = Command::new(py)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "failed to start gpsoauth helper")?;
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(payload)?;
        stdin
            .write_all(&bytes)
            .map_err(|_| "failed to write to gpsoauth helper")?;
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "failed to wait for gpsoauth helper")?;
    let v: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| "invalid response from gpsoauth helper")?;
    if v["ok"].as_bool() != Some(true) {
        let msg = v["error"]
            .as_str()
            .unwrap_or("gpsoauth helper failed")
            .to_owned();
        return Err(msg.into());
    }
    Ok(v)
}

/// Exchanges a single-use browser `oauth_token` for a durable Master Token,
/// saves it in Linux keyring, and mints the initial web cookie jar.
pub fn bootstrap(account: &str, email: &str, oauth_token: &str) -> Result<usize> {
    session::check_account(account)?;
    let email = email.trim();
    let oauth_token = oauth_token.trim();
    if email.is_empty() || !email.contains('@') {
        return Err("invalid email".into());
    }
    if oauth_token.is_empty() {
        return Err("empty oauth_token".into());
    }
    let res = call_helper(&json!({
        "action": "exchange",
        "email": email,
        "oauth_token": oauth_token,
    }))?;
    let master_token = res["master_token"]
        .as_str()
        .ok_or("missing master_token in helper response")?;
    let android_id = res["android_id"]
        .as_str()
        .ok_or("missing android_id in helper response")?;
    let stored = json!({
        "email": email,
        "master_token": master_token,
        "android_id": android_id,
    });
    session::store_master(account, &serde_json::to_string(&stored)?)?;
    let (_, count) = remint_with_count(account)?;
    Ok(count)
}

/// Mints a fresh web cookie jar from the stored Master Token and saves it in keyring.
pub fn remint(account: &str) -> Result<Jar> {
    let (jar, _) = remint_with_count(account)?;
    Ok(jar)
}

fn remint_with_count(account: &str) -> Result<(Jar, usize)> {
    let (email, master_token, android_id) = session::load_master(account)?;
    let res = call_helper(&json!({
        "action": "mint",
        "email": email,
        "master_token": master_token,
        "android_id": android_id,
    }))?;
    let header = res["cookie_header"]
        .as_str()
        .ok_or("missing cookie_header in helper response")?;
    let count = res["count"].as_u64().unwrap_or(0) as usize;
    session::store_cookies(account, header)?;
    Ok((Jar::parse(header), count))
}
