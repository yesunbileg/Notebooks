//! Manual sync of the local sources into the archive.

use crate::build::write_atomic;
use crate::model::{Conversation, Result, sha256_hex, title_from};
use crate::store::{Counts, Store, private_dir};
use crate::{agy, codex, memory, opencode};
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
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
    let existing_len = match fs::metadata(&target) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return write_atomic(&target, raw);
        }
        Err(e) => return Err(e.into()),
    };
    if existing_len == raw.len() as u64 && same_bytes(&target, raw)? {
        return Ok(());
    }
    let old = fs::read(&target)?;
    if !raw.starts_with(&old) {
        let kept = format!("{name}.{}", &sha256_hex(&old)[..12]);
        write_atomic(&dir.join(kept), &old)?;
    }
    write_atomic(&target, raw)
}

/// Compares a file with `raw` chunk by chunk: no second copy in memory, no hashing.
fn same_bytes(path: &Path, mut raw: &[u8]) -> std::io::Result<bool> {
    let mut reader = BufReader::with_capacity(65536, fs::File::open(path)?);
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(raw.is_empty());
        }
        let Some(rest) = raw.strip_prefix(chunk) else {
            return Ok(false);
        };
        raw = rest;
        let read = chunk.len();
        reader.consume(read);
    }
}

fn snapshot_name(roots: &[PathBuf], path: &Path) -> String {
    for (idx, base) in roots.iter().enumerate() {
        if let Ok(rel) = path.strip_prefix(base) {
            let rel_s = rel.to_string_lossy().replace(['/', '\\'], "__");
            let tag = match idx {
                0 => "sessions",
                1 => "archived",
                2 => "backups",
                _ => "recovery",
            };
            return format!("{tag}__{rel_s}");
        }
    }
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn is_uuid(s: &[u8]) -> bool {
    s.len() == 36
        && s.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn extract_uuids(text: &str, out: &mut HashSet<String>) {
    for window in text.as_bytes().windows(36) {
        if is_uuid(window)
            && let Ok(uuid) = std::str::from_utf8(window)
        {
            out.insert(uuid.to_owned());
        }
    }
}

fn sync_codex(store: &mut Store, report: &mut Report) -> Result<()> {
    let home = dir_from("CODEX_HOME", ".codex")?;
    let raw_dir = store.root.join(".data/raw/codex-local");
    private_dir(&raw_dir)?;
    let mut files = Vec::new();
    let state = dir_from("XDG_STATE_HOME", ".local/state")?;
    let roots = [
        home.join("sessions"),
        home.join("archived_sessions"),
        home.join("backups"),
        state.join("codex-recovery"),
    ];
    for dir in &roots {
        rollout_files(dir, &mut files)?;
    }
    files.sort();

    // A thread may be spread over several files, so gather before saving.
    let mut found: BTreeMap<String, Conversation> = BTreeMap::new();
    let mut names = Vec::with_capacity(files.len());
    let mut name_uuids = HashSet::new();
    for path in files {
        let what = path.display().to_string();
        let snap = snapshot_name(&roots, &path);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let read = fs::read(&path).map_err(Into::into).and_then(|bytes| {
            keep_raw(&raw_dir, &snap, &bytes)?;
            codex::parse(&codex::decode(&path, bytes)?)
        });
        extract_uuids(&name, &mut name_uuids);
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

    let titles = codex::threads(&home).unwrap_or_else(|e| {
        report.fail("Codex thread index", e);
        Default::default()
    });
    let missing: HashSet<&String> = titles
        .keys()
        .filter(|id| {
            if found.contains_key(id.as_str()) {
                return false;
            }
            if is_uuid(id.as_bytes()) {
                !name_uuids.contains(id.as_str())
            } else {
                !names.iter().any(|name| name.contains(id.as_str()))
            }
        })
        .collect();
    for (id, parsed) in codex::history(&home, &missing).unwrap_or_else(|e| {
        report.fail("Codex history", e);
        Vec::new()
    }) {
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
        .filter(|id| {
            !found.get(*id).is_some_and(|c| {
                c.messages
                    .iter()
                    .any(|m| matches!(m.role, crate::model::Role::User | crate::model::Role::Ai))
            })
        })
        .collect();
    // The prompt history is a fallback: if it fails, the sessions found above are still saved.
    let recovered = codex::prompts(&home, &lost).unwrap_or_else(|e| {
        report.fail("Codex prompt history", e);
        Vec::new()
    });
    let empty = lost.len().saturating_sub(recovered.len());
    if !recovered.is_empty() {
        println!(
            "Codex threads with only your prompts left: {}",
            recovered.len()
        );
    }
    // history.jsonl truncates rollout timestamps to seconds. Match occurrences
    // against the archive without hiding additional prompts in a lost thread.
    for mut c in recovered {
        let mut existing = std::collections::HashMap::new();
        let mut q = store.db.prepare_cached("SELECT m.at_ms/1000,m.text,count(*) FROM message m JOIN conversation c ON c.id=m.conversation_id WHERE c.service='codex' AND c.account='local' AND c.native_id=? AND m.role='USER' GROUP BY m.at_ms/1000,m.text")?;
        let mut rows = q.query([&c.id])?;
        while let Some(row) = rows.next()? {
            existing.insert(
                (row.get::<_, i64>(0)?, row.get::<_, String>(1)?),
                row.get::<_, usize>(2)?,
            );
        }
        c.messages.retain(|m| {
            if let Some(n) = existing.get_mut(&(m.at_ms / 1000, m.text.clone()))
                && *n > 0
            {
                *n -= 1;
                return false;
            }
            true
        });
        if !c.messages.is_empty() {
            if let Some(existing) = found.get_mut(&c.id) {
                existing.messages.extend(c.messages);
                existing.title = c.title;
            } else {
                found.insert(c.id.clone(), c);
            }
        }
    }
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
    // A missing home means nothing to read, not that the memory was deleted.
    if home.is_dir() {
        memory::sync_local(store, "codex", "local", &codex::memory(&home)?)?;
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
            if let Err(e) = find_brains(&path, &mut roots) {
                report.fail(&path.display().to_string(), e);
            }
        }
    }
    let raw_dir = store.root.join(".data/raw/agy-local");
    let live_brain = home.join("brain");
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
            let mut damaged = Vec::new();
            let parsed = fs::read(&path)
                .map_err(Into::into)
                .and_then(|raw| {
                    let name = if path.starts_with(&live_brain) {
                        format!("{id}.jsonl")
                    } else {
                        format!("{id}.{}.jsonl", &sha256_hex(&raw)[..12])
                    };
                    keep_raw(&raw_dir, &name, &raw)?;
                    agy::parse(&id, &raw)
                })
                .map(|parsed| {
                    damaged = parsed.damaged;
                    parsed.conversation
                })
                .map(|chat| {
                    chat.and_then(|mut c| {
                        c.messages
                            .retain(|m| seen.insert((id.clone(), m.id.clone())));
                        (!c.messages.is_empty()).then_some(c)
                    })
                });
            report.save(store, &format!("agy conversation {id}"), parsed);
            for line in damaged {
                report.fail(
                    &format!("agy conversation {id} (other lines imported)"),
                    line,
                );
            }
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

    // Databases before the older JSON files, live before backups: an old copy never
    // overwrites a session.
    let mut seen = HashSet::new();
    let mut save = |store: &mut Store, report: &mut Report, sessions: opencode::Sessions| {
        for (id, parsed) in sessions {
            if seen.insert(id.clone()) {
                report.save(store, &format!("opencode session {id}"), parsed);
            }
        }
    };
    for database in databases.iter().filter(|path| path.exists()) {
        match opencode::read(database) {
            Ok(sessions) => save(store, report, sessions),
            Err(e) => report.fail(&database.display().to_string(), e),
        }
    }
    for root in databases.iter().filter_map(|path| path.parent()) {
        match opencode::read_files(root) {
            Ok(sessions) => save(store, report, sessions),
            Err(e) => report.fail(&root.display().to_string(), e),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_copies_follow_appends_and_keep_rewritten_originals() {
        let dir = env::temp_dir().join(format!("nb-raw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        private_dir(&dir).unwrap();
        // Longer than one read buffer, so the comparison spans several chunks.
        let first = vec![b'a'; 200_000];
        keep_raw(&dir, "s.jsonl", &first).unwrap();
        keep_raw(&dir, "s.jsonl", &first).unwrap();
        let mut appended = first.clone();
        appended.push(b'b');
        keep_raw(&dir, "s.jsonl", &appended).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // Same length, different last byte: a rewrite, so the old copy is kept.
        let mut rewritten = appended.clone();
        *rewritten.last_mut().unwrap() = b'c';
        keep_raw(&dir, "s.jsonl", &rewritten).unwrap();
        assert_eq!(fs::read(dir.join("s.jsonl")).unwrap(), rewritten);
        let kept = format!("s.jsonl.{}", &sha256_hex(&appended)[..12]);
        assert_eq!(fs::read(dir.join(kept)).unwrap(), appended);
        fs::remove_dir_all(dir).unwrap();
    }
}
