//! Registers this program as the extension's native messaging host, so nobody has to
//! write the browser's JSON manifest by hand.

use crate::{build::write_atomic, config, model::Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const HOST: &str = "org.yesko.notebooks";
/// Derived from the fixed `key` in `extension/manifest.json`.
pub const EXTENSION_ID: &str = "oejidfnaopibkcalmohifcjeidgfangk";
/// Browser profile roots under `~/.config`. Brave, the supported browser, comes first.
const BROWSERS: [&str; 5] = [
    "BraveSoftware/Brave-Browser",
    "BraveSoftware/Brave-Browser-Beta",
    "BraveSoftware/Brave-Browser-Nightly",
    "chromium",
    "google-chrome",
];

fn manifest(config_home: &Path, browser: &str) -> PathBuf {
    config_home
        .join(browser)
        .join("NativeMessagingHosts")
        .join(format!("{HOST}.json"))
}

/// Registers `program` for every installed browser, or for Brave when none is found.
pub fn install_in(config_home: &Path, program: &Path) -> Result<Vec<PathBuf>> {
    if !program.is_absolute() || !program.is_file() {
        return Err("the native host needs the absolute path of the `notebooks` program".into());
    }
    let bytes = serde_json::to_vec_pretty(&json!({
        "name": HOST,
        "description": "Notebooks native host",
        "path": program.to_str().ok_or("program path is not UTF-8")?,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    }))?;
    let mut targets: Vec<&str> = BROWSERS
        .into_iter()
        .filter(|b| config_home.join(b).is_dir())
        .collect();
    if targets.is_empty() {
        targets.push(BROWSERS[0]);
    }
    targets
        .into_iter()
        .map(|browser| {
            let path = manifest(config_home, browser);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_atomic(&path, &bytes)?;
            Ok(path)
        })
        .collect()
}

/// The program a browser would start, if a manifest points at an existing file.
pub fn registered_in(config_home: &Path) -> Option<PathBuf> {
    BROWSERS.into_iter().find_map(|browser| {
        let bytes = std::fs::read(manifest(config_home, browser)).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let program = PathBuf::from(value["path"].as_str()?);
        program.is_file().then_some(program)
    })
}

pub fn install(program: &Path) -> Result<Vec<PathBuf>> {
    install_in(&config::xdg_config()?, program)
}

pub fn registered() -> Option<PathBuf> {
    registered_in(&config::xdg_config().ok()?)
}

/// The unpacked extension to load in the browser: installed next to the program, system
/// wide, or in the source checkout this build came from.
pub fn extension_dir() -> Option<PathBuf> {
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("share/notebooks/extension")));
    installed
        .into_iter()
        .chain([
            PathBuf::from("/usr/share/notebooks/extension"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("extension"),
        ])
        .find(|dir| dir.join("manifest.json").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_registers_brave_and_every_other_browser_present() {
        let home = std::env::temp_dir().join(format!("notebooks-host-{}", std::process::id()));
        let program = std::env::current_exe().unwrap();
        assert_eq!(registered_in(&home), None);
        assert_eq!(install_in(&home, &program).unwrap().len(), 1);
        std::fs::create_dir_all(home.join("chromium")).unwrap();
        assert_eq!(install_in(&home, &program).unwrap().len(), 2);
        assert_eq!(registered_in(&home), Some(program));
        assert!(install_in(&home, Path::new("relative")).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }
}
