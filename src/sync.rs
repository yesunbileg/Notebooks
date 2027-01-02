//! Manual sync of the local sources into the archive.

use crate::build::write_atomic;
use crate::model::{Conversation, Result, sha256_hex, title_from};
use crate::scan::{Cache, Source, parallel};
use crate::store::{Counts, Store, private_dir};
use crate::time::step;
use crate::{agy, claude_code, codex, memory, opencode};
use rusqlite::params;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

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

    /// Returns `false` when the conversation could not be saved.
    fn save(
        &mut self,
        store: &mut Store,
        what: &str,
        parsed: Result<Option<Conversation>>,
    ) -> bool {
        match parsed.and_then(|c| c.map(|c| store.save(&c)).transpose()) {
            Ok(counts) => {
                let counts = counts.unwrap_or_default();
                self.counts.new += counts.new;
                self.counts.changed += counts.changed;
                self.counts.skipped += counts.skipped;
                true
            }
            Err(e) => {
                self.fail(what, e);
                false
            }
        }
    }

    /// A conversation whose files did not change: its messages count as skipped.
    fn unchanged(&mut self, store: &Store, service: &str, id: &str) {
        let stored = store
            .db
            .prepare_cached(
                "SELECT count(DISTINCT m.native_id) FROM message m
                 JOIN conversation c ON c.id=m.conversation_id
                 WHERE c.service=?1 AND c.account='local' AND c.native_id=?2",
            )
            .and_then(|mut q| q.query_row([service, id], |r| r.get::<_, usize>(0)));
        match stored {
            Ok(count) => self.counts.skipped += count,
            Err(e) => self.fail(id, e),
        }
    }
}

/// A save, made by a reader and run by the only writer.
type Job = Box<dyn FnOnce(&mut Store, &mut Report) -> Result<()> + Send>;

/// Where a tool's reader sends what it read. Bounded, so parsed chats do not pile up.
struct Writer {
    tool: &'static str,
    jobs: SyncSender<(&'static str, Job)>,
}

impl Writer {
    fn save(
        &self,
        job: impl FnOnce(&mut Store, &mut Report) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.jobs
            .send((self.tool, Box::new(job)))
            .map_err(|_| "the archive writer stopped".into())
    }

    fn fail(&self, what: impl Into<String>, error: impl std::fmt::Display) -> Result<()> {
        let (what, error) = (what.into(), error.to_string());
        self.save(move |_, report| {
            report.fail(&what, error);
            Ok(())
        })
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

fn raw_enabled() -> bool {
    env::var_os("NOTEBOOKS_LOCAL_RAW").as_deref() != Some(std::ffi::OsStr::new("0"))
}

/// Keeps a raw copy. A rewritten (not merely appended) source never overwrites the old copy.
fn keep_raw(dir: &Path, name: &str, raw: &[u8]) -> Result<()> {
    if !raw_enabled() {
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

fn read_codex(root: &Path, cache: &Cache, out: &Writer) -> Result<()> {
    let home = dir_from("CODEX_HOME", ".codex")?;
    let raw_dir = root.join(".data/raw/codex-local");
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

    let checked = raw_enabled().then_some(raw_dir.as_path());
    let mut name_uuids = HashSet::new();
    let mut names = Vec::with_capacity(files.len());
    let mut sources = Vec::with_capacity(files.len());
    let (mut stale, mut fresh) = (Vec::new(), Vec::new());
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        extract_uuids(&name, &mut name_uuids);
        names.push(name.into_owned());
        let source = Cache::source(path);
        if cache.unchanged(&source, checked) {
            fresh.push(sources.len());
        } else {
            stale.push(sources.len());
        }
        sources.push(source);
    }

    let read = |index: &usize| {
        let path = &sources[*index].path;
        let snap = snapshot_name(&roots, path);
        let parsed = fs::read(path)
            .map_err(Into::into)
            .and_then(|bytes| {
                keep_raw(&raw_dir, &snap, &bytes)?;
                codex::parse(&codex::decode(path, bytes)?)
            })
            .map_err(|e: Box<dyn std::error::Error>| e.to_string());
        (*index, snap, parsed)
    };
    let mut parts = parallel(&stale, read);
    // A thread may span several files: one changed file means reading all of them.
    let dirty: HashSet<&str> = parts
        .iter()
        .filter_map(|(_, _, parsed)| Some(parsed.as_ref().ok()?.as_ref()?.id.as_str()))
        .chain(stale.iter().filter_map(|&i| cache.thread(&sources[i])))
        .collect();
    let mut unchanged = HashSet::new();
    let mut siblings = Vec::new();
    for index in fresh {
        match cache.thread(&sources[index]) {
            Some(id) if dirty.contains(id) => siblings.push(index),
            Some(id) => {
                unchanged.insert(id);
            }
            None => {}
        }
    }
    parts.extend(parallel(&siblings, read));
    parts.sort_by_key(|(index, _, _)| *index);

    // Gather every file of a thread before saving.
    let mut found: BTreeMap<String, Conversation> = BTreeMap::new();
    let mut seen_files = Vec::with_capacity(parts.len());
    for (index, snap, parsed) in parts {
        match parsed {
            Ok(Some(part)) => {
                seen_files.push((index, snap, Some(part.id.clone())));
                match found.get_mut(&part.id) {
                    Some(whole) => whole.messages.extend(part.messages),
                    None => {
                        found.insert(part.id.clone(), part);
                    }
                }
            }
            Ok(None) => seen_files.push((index, snap, None)),
            Err(e) => out.fail(sources[index].path.display().to_string(), e)?,
        }
    }

    let titles = match codex::threads(&home) {
        Ok(titles) => titles,
        Err(e) => {
            out.fail("Codex thread index", e)?;
            Default::default()
        }
    };
    let missing: HashSet<&String> = titles
        .keys()
        .filter(|id| {
            if found.contains_key(id.as_str()) || unchanged.contains(id.as_str()) {
                return false;
            }
            if is_uuid(id.as_bytes()) {
                !name_uuids.contains(id.as_str())
            } else {
                !names.iter().any(|name| name.contains(id.as_str()))
            }
        })
        .collect();
    let history = match codex::history(&home, &missing) {
        Ok(history) => history,
        Err(e) => {
            out.fail("Codex history", e)?;
            Vec::new()
        }
    };
    for (id, parsed) in history {
        match parsed {
            Ok(Some(conversation)) => {
                found.insert(id, conversation);
            }
            Ok(None) => {}
            Err(e) => out.fail(format!("codex thread {id}"), e)?,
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
    let recovered = match codex::prompts(&home, &lost) {
        Ok(recovered) => recovered,
        Err(e) => {
            out.fail("Codex prompt history", e)?;
            Vec::new()
        }
    };
    let empty = lost.len().saturating_sub(recovered.len());
    if empty > 0 {
        println!("Codex threads with no stored messages: {empty}");
    }
    if !recovered.is_empty() {
        println!(
            "Codex threads with only your prompts left: {}",
            recovered.len()
        );
    }
    let unchanged: Vec<String> = unchanged.into_iter().map(str::to_owned).collect();
    out.save(move |store, report| {
        save_codex(
            store, report, &home, found, recovered, titles, unchanged, &sources, seen_files,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn save_codex(
    store: &mut Store,
    report: &mut Report,
    home: &Path,
    mut found: BTreeMap<String, Conversation>,
    recovered: Vec<Conversation>,
    titles: std::collections::HashMap<String, String>,
    unchanged: Vec<String>,
    sources: &[Source],
    seen_files: Vec<(usize, String, Option<String>)>,
) -> Result<()> {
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

    let mut unsaved = HashSet::new();
    for (id, mut conversation) in found {
        let mut ids = HashSet::new();
        conversation.messages.sort_by_key(|m| m.at_ms);
        conversation.messages.retain(|m| ids.insert(m.id.clone()));
        if let Some(title) = titles.get(&id).filter(|t| !t.is_empty()) {
            conversation.title = title_from(title);
        }
        let what = format!("codex thread {id}");
        if !report.save(store, &what, Ok(Some(conversation))) {
            unsaved.insert(id);
        }
    }
    for id in &unchanged {
        report.unchanged(store, "codex", id);
        // A thread renamed in Codex keeps its rollout files as they are.
        if let Some(title) = titles.get(id).filter(|t| !t.is_empty()) {
            store
                .db
                .prepare_cached(
                    "UPDATE conversation SET title=?1
                     WHERE service='codex' AND account='local' AND native_id=?2 AND title<>?1",
                )?
                .execute(params![title_from(title), id])?;
        }
    }
    let tx = store.db.transaction()?;
    for (index, snap, thread) in seen_files {
        if thread.as_ref().is_none_or(|id| !unsaved.contains(id)) {
            Cache::remember(&tx, &sources[index], &snap, thread.as_deref())?;
        }
    }
    tx.commit()?;
    // A missing home means nothing to read, not that the memory was deleted.
    if home.is_dir() {
        memory::sync_local(store, "codex", "local", &codex::memory(home)?)?;
    }
    Ok(())
}

fn read_agy(root: &Path, cache: &Cache, out: &Writer) -> Result<()> {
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
                out.fail(path.display().to_string(), e)?;
            }
        }
    }
    let raw_dir = root.join(".data/raw/agy-local");
    let live_brain = home.join("brain");
    private_dir(&raw_dir)?;

    // Every copy of a session, live first, so a backup only adds what the live one lost.
    let mut sessions: BTreeMap<String, Vec<Source>> = BTreeMap::new();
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
            sessions.entry(id).or_default().push(Cache::source(path));
        }
    }

    let checked = raw_enabled().then_some(raw_dir.as_path());
    let mut changed = Vec::with_capacity(sessions.len());
    for (id, sources) in sessions {
        if sources.iter().all(|s| cache.unchanged(s, checked)) {
            out.save(move |store, report| {
                report.unchanged(store, "agy", &id);
                Ok(())
            })?;
        } else {
            changed.push((id, sources));
        }
    }

    let read = |(id, sources): &(String, Vec<Source>)| {
        sources
            .iter()
            .map(|source| {
                let path = &source.path;
                let mut name = format!("{id}.jsonl");
                let parsed = fs::read(path)
                    .map_err(Into::into)
                    .and_then(|raw| {
                        if !path.starts_with(&live_brain) {
                            name = format!("{id}.{}.jsonl", &sha256_hex(&raw)[..12]);
                        }
                        keep_raw(&raw_dir, &name, &raw)?;
                        agy::parse(id, &raw)
                    })
                    .map_err(|e: Box<dyn std::error::Error>| e.to_string());
                (name, parsed)
            })
            .collect::<Vec<_>>()
    };
    // In batches, so parsed sessions do not pile up in memory.
    for batch in changed.chunks(64) {
        for ((id, sources), files) in batch.iter().zip(parallel(batch, read)) {
            let id = id.clone();
            let stamps: Vec<Source> = sources.clone();
            out.save(move |store, report| save_agy(store, report, &id, &stamps, files))?;
        }
    }
    Ok(())
}

fn save_agy(
    store: &mut Store,
    report: &mut Report,
    id: &str,
    sources: &[Source],
    files: Vec<(String, std::result::Result<agy::Parsed, String>)>,
) -> Result<()> {
    let what = format!("agy conversation {id}");
    let mut seen = HashSet::new();
    for (source, (raw, parsed)) in sources.iter().zip(files) {
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(e) => {
                report.fail(&what, e);
                continue;
            }
        };
        let conversation = parsed.conversation.and_then(|mut c| {
            c.messages.retain(|m| seen.insert(m.id.clone()));
            (!c.messages.is_empty()).then_some(c)
        });
        let saved = report.save(store, &what, Ok(conversation));
        // A damaged file is read again, so its failure keeps being reported.
        if saved && parsed.damaged.is_empty() {
            Cache::remember(&store.db, source, &raw, Some(id))?;
        }
        for line in parsed.damaged {
            report.fail(&format!("{what} (other lines imported)"), line);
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

/// Parse errors as text, so the sessions can cross to the writer thread.
/// `(session id, subagent name)` of a log below `projects/`.
fn claude_code_ids(path: &Path) -> Option<(String, Option<String>)> {
    let name = path.file_stem()?.to_str()?.to_owned();
    let folder = path.parent()?;
    Some(if folder.file_name()? == "subagents" {
        (
            folder.parent()?.file_name()?.to_str()?.to_owned(),
            Some(name),
        )
    } else {
        (name, None)
    })
}

fn read_claude_code(root: &Path, cache: &Cache, out: &Writer) -> Result<()> {
    let home = dir_from("CLAUDE_CONFIG_DIR", ".claude")?;
    if !home.is_dir() {
        return Ok(());
    }
    let raw_dir = root.join(".data/raw/claude-code-local");
    private_dir(&raw_dir)?;
    let projects = home.join("projects");
    let mut files = Vec::new();
    rollout_files(&projects, &mut files)?;
    files.sort();
    let roots = [projects];
    let checked = raw_enabled().then_some(raw_dir.as_path());
    let (mut stale, mut unchanged) = (Vec::new(), Vec::new());
    for path in files {
        let source = Cache::source(path);
        match cache.thread(&source) {
            Some(id) if cache.unchanged(&source, checked) => unchanged.push(id.to_owned()),
            _ if cache.unchanged(&source, checked) => {}
            _ => stale.push(source),
        }
    }
    let parsed = parallel(&stale, |source| {
        let snap = snapshot_name(&roots, &source.path);
        let parsed = fs::read(&source.path)
            .map_err(Into::into)
            .and_then(|bytes| {
                keep_raw(&raw_dir, &snap, &bytes)?;
                match claude_code_ids(&source.path) {
                    Some((session, agent)) => {
                        claude_code::parse(&bytes, &session, agent.as_deref())
                    }
                    None => Ok(None),
                }
            })
            .map_err(|e: Box<dyn std::error::Error>| e.to_string());
        (source.clone(), snap, parsed)
    });
    out.save(move |store, report| {
        for (source, snap, parsed) in parsed {
            let what = source.path.display().to_string();
            let thread = match &parsed {
                Ok(c) => c.as_ref().map(|c| c.id.clone()),
                Err(_) => None,
            };
            if report.save(store, &what, parsed.map_err(Into::into)) {
                let tx = store.db.transaction()?;
                Cache::remember(&tx, &source, &snap, thread.as_deref())?;
                tx.commit()?;
            }
        }
        for id in &unchanged {
            report.unchanged(store, "claude_code", id);
        }
        memory::sync_local(store, "claude_code", "local", &claude_code::memory(&home)?)?;
        Ok(())
    })
}

fn sendable(
    sessions: opencode::Sessions,
) -> Vec<(String, std::result::Result<Option<Conversation>, String>)> {
    sessions
        .into_iter()
        .map(|(id, parsed)| (id, parsed.map_err(|e| e.to_string())))
        .collect()
}

fn read_opencode(cache: &Cache, out: &Writer) -> Result<()> {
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
    for database in databases.iter().filter(|path| path.exists()) {
        let mut stamps = std::collections::HashMap::new();
        let mut unchanged = Vec::new();
        let sessions = opencode::read_changed(database, |id, stamp| {
            if seen.contains(id) {
                return false;
            }
            let Some(stamp) = stamp else {
                return true;
            };
            let key = format!("opencode:{}\0{id}", database.display());
            let source = Cache::keyed(key, stamp);
            if cache.unchanged(&source, None) {
                unchanged.push(id.to_owned());
                false
            } else {
                stamps.insert(id.to_owned(), source);
                true
            }
        });
        match sessions {
            Ok(mut sessions) => {
                sessions.retain(|(id, _)| seen.insert(id.clone()));
                seen.extend(unchanged.iter().cloned());
                let sessions = sendable(sessions);
                out.save(move |store, report| {
                    for id in unchanged {
                        report.unchanged(store, "opencode", &id);
                    }
                    for (id, parsed) in sessions {
                        let parsed = parsed.map_err(Into::into);
                        if report.save(store, &format!("opencode session {id}"), parsed)
                            && let Some(source) = stamps.get(&id)
                        {
                            Cache::remember(&store.db, source, "", None)?;
                        }
                    }
                    Ok(())
                })?;
            }
            Err(e) => out.fail(database.display().to_string(), e)?,
        }
    }
    for root in databases.iter().filter_map(|path| path.parent()) {
        match opencode::read_files(root) {
            Ok(mut sessions) => {
                sessions.retain(|(id, _)| seen.insert(id.clone()));
                let sessions = sendable(sessions);
                out.save(move |store, report| {
                    for (id, parsed) in sessions {
                        let parsed = parsed.map_err(Into::into);
                        report.save(store, &format!("opencode session {id}"), parsed);
                    }
                    Ok(())
                })?;
            }
            Err(e) => out.fail(root.display().to_string(), e)?,
        }
    }
    Ok(())
}

/// Reads the named tools at the same time and saves what they send, one job at a time.
fn read_and_save(store: &mut Store, report: &mut Report, tools: &[&str]) -> Result<()> {
    let cache = Cache::load(&store.db)?;
    let (cache, root) = (&cache, store.root.clone());
    let root = root.as_path();
    let mut saving = [Duration::ZERO; LOCAL.len()];
    std::thread::scope(|scope| {
        let (jobs, queue) = sync_channel::<(&'static str, Job)>(32);
        for tool in LOCAL.into_iter().filter(|tool| tools.contains(tool)) {
            let out = Writer {
                tool,
                jobs: jobs.clone(),
            };
            scope.spawn(move || {
                let read = step(&format!("{tool} read"), || {
                    let read = match tool {
                        "codex" => read_codex(root, cache, &out),
                        "agy" => read_agy(root, cache, &out),
                        "claude_code" => read_claude_code(root, cache, &out),
                        _ => read_opencode(cache, &out),
                    };
                    read.map_err(|e| e.to_string())
                });
                if let Err(e) = read {
                    let _ = out.fail(tool, e);
                }
            });
        }
        drop(jobs);
        for (tool, job) in queue {
            let start = Instant::now();
            if let Err(e) = job(store, report) {
                report.fail(tool, e);
            }
            if let Some(i) = LOCAL.iter().position(|t| *t == tool) {
                saving[i] += start.elapsed();
            }
        }
    });
    for (tool, time) in LOCAL.iter().zip(saving) {
        if tools.contains(tool) {
            eprintln!("⏱ {tool} save: {:.1}s", time.as_secs_f64());
        }
    }
    Ok(())
}

fn backup_is_stale(store: &Store) -> bool {
    let stat = |name: &str| fs::metadata(store.root.join(name)).ok();
    let modified = |m: fs::Metadata| m.modified().ok();
    let Some(backup) = stat("backups/archive.sqlite").and_then(modified) else {
        return true;
    };
    store.db.total_changes() > 0
        || stat(".data/archive.sqlite")
            .and_then(modified)
            .is_none_or(|at| at >= backup)
        // Opening the archive creates an empty WAL; only one with frames holds writes.
        || stat(".data/archive.sqlite-wal")
            .filter(|m| m.len() > 0)
            .and_then(modified)
            .is_some_and(|at| at >= backup)
}

/// The local tools this command reads.
pub const LOCAL: [&str; 4] = ["codex", "agy", "opencode", "claude_code"];

/// Syncs every local tool. Returns the number of failures.
pub fn run(store: &mut Store) -> Result<usize> {
    run_only(store, &LOCAL)
}

/// Syncs the named tools only. Returns the number of failures.
pub fn run_only(store: &mut Store, tools: &[&str]) -> Result<usize> {
    let mut report = Report::default();
    // One fsync at the end instead of one per conversation. A power loss in between can
    // only drop the newest commits, which the untouched source files provide again.
    store.db.execute_batch("PRAGMA synchronous = NORMAL")?;
    read_and_save(store, &mut report, tools)?;
    store.db.execute_batch("PRAGMA synchronous = FULL")?;
    let busy: i64 = store
        .db
        .query_row("PRAGMA wal_checkpoint(FULL)", [], |r| r.get(0))?;
    if busy != 0 {
        return Err("archive is busy; run sync again".into());
    }

    if backup_is_stale(store) {
        step("backup", || store.backup())?;
    }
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
