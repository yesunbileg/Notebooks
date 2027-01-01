//! Google session kept in the Linux Secret Service. Cookies are never written to files or logs.
use crate::model::Result;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::process::{Command, Stdio};

const SERVICE: &str = "notebooks-google";

pub fn check_account(account: &str) -> Result<()> {
    if account.len() != 21 || !account.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid Google account".into());
    }
    Ok(())
}

pub fn store_cookies(account: &str, header: &str) -> Result<()> {
    check_account(account)?;
    if header.is_empty() || header.len() > 65536 || header.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("invalid session payload".into());
    }
    let mut child = Command::new("secret-tool")
        .args([
            "store",
            "--label=Notebooks Google Session",
            "service",
            SERVICE,
            "account",
            account,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "secret-tool unavailable")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(header.as_bytes())
            .map_err(|_| "secret-tool write failed")?;
    }
    if !child
        .wait()
        .map_err(|_| "secret-tool wait failed")?
        .success()
    {
        return Err("secret-tool store failed".into());
    }
    Ok(())
}

pub fn load_cookies(account: &str) -> Result<Jar> {
    check_account(account)?;
    let out = Command::new("secret-tool")
        .args(["lookup", "service", SERVICE, "account", account])
        .stderr(Stdio::null())
        .output()
        .map_err(|_| "secret-tool unavailable")?;
    let text = String::from_utf8(out.stdout).map_err(|_| "invalid stored session")?;
    let jar = Jar::parse(&text);
    if !out.status.success() || jar.is_empty() {
        return Err("no Google session in the keyring; save it from the extension first".into());
    }
    Ok(jar)
}

pub fn has_cookies(account: &str) -> bool {
    load_cookies(account).is_ok()
}

pub fn clear_cookies(account: &str) -> Result<()> {
    check_account(account)?;
    let ok = Command::new("secret-tool")
        .args(["clear", "service", SERVICE, "account", account])
        .stderr(Stdio::null())
        .status()
        .map_err(|_| "secret-tool unavailable")?
        .success();
    if !ok {
        return Err("secret-tool clear failed".into());
    }
    Ok(())
}

#[derive(Default)]
pub struct Jar {
    cookies: BTreeMap<String, String>,
    pub changed: bool,
}

impl Jar {
    pub fn parse(header: &str) -> Self {
        let cookies = header
            .trim()
            .split(';')
            .filter_map(|pair| pair.trim().split_once('='))
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Self {
            cookies,
            changed: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Applies one `Set-Cookie` value, so rotated cookies survive the run.
    /// Returns whether this value changed the jar.
    pub fn apply(&mut self, set_cookie: &str) -> bool {
        let Some((name, value)) = set_cookie.split(';').next().unwrap_or("").split_once('=') else {
            return false;
        };
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() {
            return false;
        }
        let changed = if value.is_empty() {
            self.cookies.remove(name).is_some()
        } else if self.cookies.get(name).map(String::as_str) != Some(value) {
            self.cookies.insert(name.to_owned(), value.to_owned());
            true
        } else {
            false
        };
        self.changed |= changed;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar_keeps_values_and_applies_rotation() {
        let mut jar = Jar::parse("SID=a=b; HSID=c\n");
        assert_eq!(jar.header(), "HSID=c; SID=a=b");
        assert!(!jar.apply("HSID=c; Path=/"));
        assert!(!jar.changed);
        assert!(jar.apply("HSID=d; Path=/; Secure"));
        // A later rotation is still reported after the jar has already changed.
        assert!(jar.apply("SID=; Max-Age=0"));
        assert_eq!(jar.header(), "HSID=d");
        assert!(jar.changed);
    }
}
