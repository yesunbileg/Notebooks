//! Manual sync of the local sources into the archive.

use crate::build::write_atomic;
use crate::model::{Conversation, Result, sha256_hex, title_from};
use crate::store::{Counts, Store, private_dir};
use crate::{agy, codex, opencode};
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Report {
    counts: Counts,
    failed: usize,
}

impl Report {
    fn fail(&mut self, what: &str, error: impl std::fmt::Display) {
        self.failed += 1;
        eprintln!("Failed: {what}: {error}");
    }

    fn save(&mut self, store: &mut Store, what: &str, parsed: Result<Option<Conversation>>) {
        match parsed.and_then(|c| c.map(|c| store.save(&c)).transpose()) {
            Ok(counts) => {
                let counts = counts.unwrap_or_default();
                self.counts.new += counts.new;
                self.counts.changed += counts.changed;
                self.counts.skipped += counts.skipped;
            }
            Err(e) => self.fail(what, e),
        }
    }
}

fn dir_from(var: &str, fallback: &str) -> Result<PathBuf> {
    match env::var_os(var).filter(|v| !v.is_empty()) {
        Some(dir) => Ok(dir.into()),
        None => Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(fallback)),
    }
}

fn rollout_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?; // does not follow symlinks
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if kind.is_dir() {
            rollout_files(&entry.path(), out)?;
        } else if kind.is_file() && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")) {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// Keeps a raw copy. A rewritten (not merely appended) source never overwrites the old copy.
fn keep_raw(dir: &Path, name: &str, raw: &[u8]) -> Result<()> {
    if env::var_os("NOTEBOOKS_LOCAL_RAW").as_deref() == Some(std::ffi::OsStr::new("0")) {
        return Ok(());
    }
    let target = dir.join(name);
    match fs::read(&target) {
        Ok(old) if old == raw => return Ok(()),
        Ok(old) if !raw.starts_with(&old) => {
            let kept = format!("{name}.{}", &sha256_hex(&old)[..12]);
            write_atomic(&dir.join(kept), &old)?;
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    write_atomic(&target, raw)
}

fn sync_codex(store: &mut Store, report: &mut Report) -> Result<()> {
    let home = dir_from("CODEX_HOME", ".codex")?;
    let raw_dir = store.root.join(".data/raw/codex-local");
    private_dir(&raw_dir)?;
    let mut files = Vec::new();
    let state = dir_from("XDG_STATE_HOME", ".local/state")?;
    for dir in [
        home.join("sessions"),
        home.join("archived_sessions"),
        home.join("backups"),
        state.join("codex-recovery"),
    ] {
        rollout_files(&dir, &mut files)?;
    }
    files.sort();

    // A thread may be spread over several files, so gather before saving.
    let mut found: BTreeMap<String, Conversation> = BTreeMap::new();
    let mut names = Vec::new();
    for path in files {
        let what = path.display().to_string();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let read = fs::read(&path).map_err(Into::into).and_then(|bytes| {
            keep_raw(&raw_dir, &name, &bytes)?;
            codex::parse(&codex::decode(&path, &bytes)?)
        });
        names.push(name.into_owned());
        match read {
            Ok(Some(part)) => match found.get_mut(&part.id) {
                Some(whole) => whole.messages.extend(part.messages),
                None => {
                    found.insert(part.id.clone(), part);
                }
            },
            Ok(None) => {}
            Err(e) => report.fail(&what, e),
        }
    }

    let titles = codex::threads(&home)?;
    let missing: HashSet<&String> = titles
        .keys()
        .filter(|id| !names.iter().any(|name| name.contains(id.as_str())))
        .collect();
    for (id, parsed) in codex::history(&home, &missing)? {
        match parsed {
            Ok(Some(conversation)) => {
                found.insert(id, conversation);
            }
            Ok(None) => {}
            Err(e) => report.fail(&format!("codex thread {id}"), e),
        }
    }
    let lost: HashSet<&String> = missing
        .iter()
        .copied()
        .filter(|id| !found.contains_key(*id))
        .collect();
    let recovered = codex::prompts(&home, &lost)?;
    let empty = lost.len() - recovered.len();
    if !recovered.is_empty() {
        println!(
            "Codex threads with only your prompts left: {}",
            recovered.len()
        );
    }
    found.extend(recovered.into_iter().map(|c| (c.id.clone(), c)));
    if empty > 0 {
        println!("Codex threads with no stored messages: {empty}");
    }

    for (id, mut conversation) in found {
        let mut ids = HashSet::new();
        conversation.messages.sort_by_key(|m| m.at_ms);
        conversation.messages.retain(|m| ids.insert(m.id.clone()));
        if let Some(title) = titles.get(&id).filter(|t| !t.is_empty()) {
            conversation.title = title_from(title);
        }
        report.save(store, &format!("codex thread {id}"), Ok(Some(conversation)));
    }
    Ok(())
}

fn sync_agy(store: &mut Store, report: &mut Report) -> Result<()> {
    let home = dir_from("AGY_HOME", ".gemini/antigravity-cli")?;
    let mut roots = vec![home.join("brain")];
    for sub in ["backups", "archives", "archived_sessions"] {
        let dir = home.join(sub);
        if dir.try_exists()? {
            find_brains(&dir, &mut roots)?;
        }
    }
    if let Some(paths) = env::var_os("AGY_BACKUP_ROOTS") {
        for path in env::split_paths(&paths).filter(|p| !p.as_os_str().is_empty()) {
            find_brains(&path, &mut roots)?;
        }
    }
    let raw_dir = store.root.join(".data/raw/agy-local");
    private_dir(&raw_dir)?;
    let mut seen = HashSet::new();
    for brain in roots {
        if !brain.try_exists()? {
            continue;
        }
        for entry in fs::read_dir(brain)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let id = entry
                .file_name()
                .into_string()
                .map_err(|_| "invalid Agy session ID")?;
            let path = entry
                .path()
                .join(".system_generated/logs/transcript_full.jsonl");
            if !path.try_exists()? || path.is_symlink() {
                continue;
            }
            let parsed = fs::read_to_string(&path)
                .map_err(Into::into)
                .and_then(|raw| {
                    let name = if path.starts_with(home.join("brain")) {
                        format!("{id}.jsonl")
                    } else {
                        format!("{id}.{}.jsonl", &sha256_hex(raw.as_bytes())[..12])
                    };
                    keep_raw(&raw_dir, &name, raw.as_bytes())?;
                    agy::parse(&id, &raw)
                })
                .map(|chat| {
                    chat.and_then(|mut c| {
                        c.messages
                            .retain(|m| seen.insert((id.clone(), m.id.clone())));
                        (!c.messages.is_empty()).then_some(c)
                    })
                });
            report.save(store, &format!("agy conversation {id}"), parsed);
        }
    }
    Ok(())
}

fn find_brains(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if dir.is_symlink() {
        return Ok(());
    }
    if dir.file_name().is_some_and(|n| n == "brain") {
        out.push(dir.to_owned());
        return Ok(());
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            children.push(entry.path());
        }
    }
    children.sort();
    for child in children.into_iter().rev() {
        find_brains(&child, out)?;
    }
    Ok(())
}

fn sync_opencode(store: &mut Store, report: &mut Report) -> Result<()> {
    let data = dir_from("XDG_DATA_HOME", ".local/share")?;
    let mut backups = Vec::new();
    if data.exists() {
        for entry in fs::read_dir(&data)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("opencode") && name.contains("backup") {
                backups.push(entry.path().join("share/opencode.db"));
            }
        }
    }
    backups.sort();
    backups.reverse();
    let mut databases = vec![data.join("opencode/opencode.db")];
    databases.append(&mut backups);

    // The live database, then newer backups, win: an old copy never overwrites a session.
    let mut seen = HashSet::new();
    for database in databases.iter().filter(|path| path.exists()) {
        for (id, parsed) in opencode::read(database)? {
            if seen.insert(id.clone()) {
                report.save(store, &format!("opencode session {id}"), parsed);
            }
        }
    }
    Ok(())
}

/// Returns the number of failures.
pub fn run(store: &mut Store) -> Result<usize> {
    let mut report = Report::default();
    if let Err(e) = sync_codex(store, &mut report) {
        report.fail("codex", e);
    }
    if let Err(e) = sync_agy(store, &mut report) {
        report.fail("agy", e);
    }
    if let Err(e) = sync_opencode(store, &mut report) {
        report.fail("opencode", e);
    }

    store.backup()?;
    let c = report.counts;
    println!(
        "New: {}  Changed: {}  Skipped: {}  Failed: {}",
        c.new, c.changed, c.skipped, report.failed
    );
    Ok(report.failed)
}
