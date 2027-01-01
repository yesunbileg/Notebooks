//! Note-first publication: one chat is one note; a backlog of older, never published chats
//! goes straight into text sources; the oldest notes are merged into text sources when the
//! note slots are full; a full notebook rolls over into "Summ of …".
//!
//! Every remote change is journaled first and counted only after it is read back. A note
//! is deleted only after its whole content was verified inside a text source.

use crate::{
    build::{self, Select},
    model::{Result, sha256_hex},
    nblm::{Inventory, Remote},
    store::Store,
    summ, text,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

const STATUS_FILE: &str = ".data/notebook-status.json";
const MEMORY: &str = "memory";

#[derive(Clone, Copy, PartialEq)]
pub struct Limits {
    pub notes: usize,
    pub sources: usize,
    /// Characters (UTF-16 units) per note.
    pub note_units: usize,
    /// Words per merged text source.
    pub source_words: usize,
    /// Note writes between two read-back checkpoints.
    pub batch: usize,
    /// Newest chats that are always notes. Older ones that were never published are
    /// packed into text sources; `usize::MAX` turns packing off.
    pub recent_notes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            notes: 500,
            sources: 50,
            note_units: build::LIMIT,
            source_words: 490_000,
            batch: 100,
            recent_notes: 100,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub deleted: usize,
    pub sources: usize,
    pub rollovers: usize,
    /// Notes left untouched because they no longer match what was published.
    pub conflicts: Vec<String>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Note identity ignores trailing whitespace only.
pub fn content_sha(content: &str) -> String {
    sha256_hex(content.trim_end().as_bytes())
}

fn without_space(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// NotebookLM may drop list, heading, and bold markers and decode HTML entities in pasted text.
fn without_markers(s: &str, drop_rules: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let line = line.trim_start_matches([' ', '\t']);
        if drop_rules && line.len() >= 3 && line.trim_end().bytes().all(|b| b == b'=') {
            continue;
        }
        let rest = line.trim_start_matches(['-', '*', '•']);
        let rest = if rest == line {
            line.trim_start_matches('#')
        } else {
            rest
        };
        let marker = rest.len() < line.len() && rest.starts_with([' ', '\t']);
        let stripped = (if marker { rest } else { line }).replace("**", "");
        let decoded = stripped
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"");
        out.extend(decoded.chars().filter(|c| !c.is_whitespace()));
    }
    out
}

/// Whole-content comparison of a text source with what was sent.
pub fn same_source(sent: &str, read: &str) -> bool {
    !sent.trim().is_empty()
        && (without_space(sent) == without_space(read)
            || without_markers(sent, false) == without_markers(read, false)
            || without_markers(sent, true) == without_markers(read, true))
}

/// Reads a source back, allowing the server a moment to process it.
pub(crate) fn source_matches(
    remote: &mut impl Remote,
    notebook: &str,
    source: &str,
    body: &str,
) -> Result<bool> {
    let mut last = Ok(false);
    for attempt in 0..5 {
        if attempt > 0 && !cfg!(test) {
            std::thread::sleep(std::time::Duration::from_secs(attempt * 2));
        }
        last = remote
            .source_text(notebook, source)
            .map(|read| same_source(body, &read));
        if matches!(last, Ok(true)) {
            break;
        }
    }
    last
}

/// Adds a text source once: an earlier copy with the same title is verified and reused.
/// A copy that does not read back exactly is removed again and `None` is returned.
fn ensure_source(
    remote: &mut impl Remote,
    notebook: &str,
    title: &str,
    body: &str,
) -> Result<Option<String>> {
    let existing = remote.notebook(notebook)?.sources;
    for (id, _) in existing.iter().filter(|(_, t)| t == title) {
        if source_matches(remote, notebook, id, body)? {
            return Ok(Some(id.clone()));
        }
        // The title carries our content hash, so this is our own incomplete upload.
        remote.delete_source(notebook, id)?;
    }
    let id = remote.add_text(notebook, title, body)?;
    if !source_matches(remote, notebook, &id, body)? {
        remote.delete_source(notebook, &id)?;
        return Ok(None);
    }
    Ok(Some(id))
}

fn differs(title: &str) -> String {
    format!("read-back of \"{title}\" differs; it was removed, notes kept")
}

/// Notes of one chat, considered for merging.
struct Chat {
    key: String,
    /// `(row, text for the source)`
    notes: Vec<(i64, String)>,
    intact: bool,
}

/// A chat part carried by a text source instead of a note: `(key, items, part)`.
type Packed = (String, String, i64);

/// Whole chats that fill one text source.
#[derive(Default)]
struct Batch {
    body: String,
    members: Vec<Packed>,
    chats: usize,
    words: usize,
}

/// `(key, remote id, published sha, items, part, title)`
type Member = (String, Option<String>, Option<String>, String, i64, String);

struct Row {
    id: i64,
    remote: Option<String>,
    sha: Option<String>,
    pending: Option<String>,
}

struct Publisher<'a, R: Remote> {
    store: &'a mut Store,
    remote: &'a mut R,
    limits: Limits,
    account: String,
    notebook: String,
    live: HashMap<String, String>,
    deleted: HashSet<String>,
    /// Rows written in this run and not read back yet.
    unverified: Vec<i64>,
    report: Report,
}

impl<R: Remote> Publisher<'_, R> {
    fn refresh(&mut self) -> Result<Inventory> {
        let inventory = self.remote.notes(&self.notebook)?;
        self.live = inventory
            .live
            .iter()
            .map(|n| (n.id.clone(), content_sha(&n.content)))
            .collect();
        self.deleted = inventory.deleted.iter().cloned().collect();
        Ok(inventory)
    }

    fn row(&self, key: &str, part: i64) -> Result<Option<Row>> {
        Ok(self
            .store
            .db
            .query_row(
                "SELECT id,remote_id,sha,pending_sha FROM nb_note WHERE notebook=? AND key=? AND part=?",
                params![self.notebook, key, part],
                |r| {
                    Ok(Row {
                        id: r.get(0)?,
                        remote: r.get(1)?,
                        sha: r.get(2)?,
                        pending: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    fn forget(&self, row: i64) -> Result<()> {
        self.store
            .db
            .execute("DELETE FROM nb_note WHERE id=?", [row])?;
        Ok(())
    }

    fn mark_verified(&self, row: i64, sha: &str) -> Result<()> {
        self.store.db.execute(
            "UPDATE nb_note SET sha=?, pending_sha=NULL, snapshot=NULL WHERE id=?",
            params![sha, row],
        )?;
        Ok(())
    }

    /// Settles notes whose creation was interrupted.
    fn recover(&mut self) -> Result<()> {
        let creating: Vec<(i64, String, String)> = self
            .store
            .db
            .prepare("SELECT id,coalesce(snapshot,'[]'),coalesce(pending_sha,'') FROM nb_note WHERE notebook=? AND remote_id IS NULL")?
            .query_map([&self.notebook], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if creating.is_empty() {
            return Ok(());
        }
        let mut tracked: HashSet<String> = self
            .store
            .db
            .prepare("SELECT remote_id FROM nb_note WHERE remote_id IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let empty = content_sha("");
        for (row, snapshot, pending) in creating {
            let before: HashSet<String> = serde_json::from_str(&snapshot)?;
            let orphan = self.live.iter().find(|(id, sha)| {
                !before.contains(*id)
                    && !tracked.contains(*id)
                    && (**sha == pending || **sha == empty)
            });
            match orphan {
                Some((id, _)) => {
                    self.store.db.execute(
                        "UPDATE nb_note SET remote_id=? WHERE id=?",
                        params![id, row],
                    )?;
                    tracked.insert(id.clone());
                }
                None => self.forget(row)?,
            }
        }
        Ok(())
    }

    /// Reads back every unverified write. This is the sync checkpoint.
    fn flush(&mut self) -> Result<()> {
        if self.unverified.is_empty() {
            return Ok(());
        }
        self.refresh()?;
        for row in std::mem::take(&mut self.unverified) {
            let found: Option<(String, String, String)> = self
                .store
                .db
                .query_row(
                    "SELECT remote_id,pending_sha,title FROM nb_note WHERE id=? AND pending_sha IS NOT NULL",
                    [row],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((remote, pending, title)) = found else {
                continue;
            };
            if self.live.get(&remote) != Some(&pending) {
                return Err(format!("note \"{title}\" did not read back exactly").into());
            }
            self.mark_verified(row, &pending)?;
        }
        Ok(())
    }

    /// Creates or updates one note. Returns `false` when a new slot is needed first.
    fn put(&mut self, key: &str, part: i64, title: &str, body: &str, items: &str) -> Result<bool> {
        let sha = content_sha(body);
        let mut row = self.row(key, part)?;
        if let Some(r) = &row
            && let Some(remote) = &r.remote
            && !self.live.contains_key(remote)
        {
            if !self.deleted.contains(remote) {
                return Err(
                    format!("published note \"{title}\" is missing from the notebook").into(),
                );
            }
            // Removed in NotebookLM: publish it again.
            self.forget(r.id)?;
            row = None;
        }
        let (row, remote) = match row {
            Some(Row {
                id,
                remote: Some(remote),
                sha: published,
                pending,
            }) => {
                let current = self.live[&remote].clone();
                if current == sha {
                    self.store
                        .db
                        .execute("UPDATE nb_note SET items=? WHERE id=?", params![items, id])?;
                    if published.as_ref() != Some(&sha) || pending.is_some() {
                        self.mark_verified(id, &sha)?;
                    }
                    self.report.skipped += 1;
                    return Ok(true);
                }
                let ours = [published, pending, Some(content_sha(""))]
                    .iter()
                    .flatten()
                    .any(|known| *known == current);
                if !ours {
                    self.report.conflicts.push(format!(
                        "\"{title}\" was changed in NotebookLM; not overwritten"
                    ));
                    return Ok(true);
                }
                self.store.db.execute(
                    "UPDATE nb_note SET pending_sha=?, title=?, items=?, updated_ms=? WHERE id=?",
                    params![sha, title, items, now_ms(), id],
                )?;
                self.report.updated += 1;
                (id, remote)
            }
            _ => {
                if self.live.len() >= self.limits.notes {
                    return Ok(false);
                }
                let snapshot = serde_json::to_string(&self.live.keys().collect::<Vec<_>>())?;
                self.store.db.execute(
                    "INSERT OR REPLACE INTO nb_note(notebook,key,part,title,pending_sha,snapshot,items,updated_ms) VALUES(?,?,?,?,?,?,?,?)",
                    params![self.notebook, key, part, title, sha, snapshot, items, now_ms()],
                )?;
                let id = self.store.db.last_insert_rowid();
                let remote = self.remote.create_note(&self.notebook)?;
                self.store.db.execute(
                    "UPDATE nb_note SET remote_id=? WHERE id=?",
                    params![remote, id],
                )?;
                self.live.insert(remote.clone(), content_sha(""));
                self.report.created += 1;
                (id, remote)
            }
        };
        self.remote
            .update_note(&self.notebook, &remote, title, body)?;
        self.unverified.push(row);
        if self.unverified.len() >= self.limits.batch {
            self.flush()?;
        }
        Ok(true)
    }

    /// Removes notes that hold parts which no longer exist.
    fn trim(&mut self, key: &str, last: i64) -> Result<()> {
        let surplus: Vec<(i64, Option<String>, Option<String>, String)> = self
            .store
            .db
            .prepare(
                "SELECT id,remote_id,sha,title FROM nb_note WHERE notebook=? AND key=? AND part>?",
            )?
            .query_map(params![self.notebook, key, last], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (row, remote, sha, title) in surplus {
            if let Some(remote) = remote
                && let Some(current) = self.live.get(&remote)
            {
                if Some(current) != sha.as_ref() {
                    self.report.conflicts.push(format!(
                        "\"{title}\" was changed in NotebookLM; not removed"
                    ));
                    continue;
                }
                self.remote
                    .delete_notes(&self.notebook, std::slice::from_ref(&remote))?;
                self.live.remove(&remote);
                self.report.deleted += 1;
            }
            self.forget(row)?;
        }
        Ok(())
    }

    fn make_room(&mut self, current: &str) -> Result<()> {
        self.flush()?;
        // Reading every note back is the expensive call: one inventory serves both
        // the check and the merge.
        let inventory = self.refresh()?;
        if self.live.len() < self.limits.notes {
            return Ok(());
        }
        let verdict: Option<String> = self
            .store
            .db
            .query_row(
                "SELECT verdict FROM nb_probe WHERE account=?",
                [&self.account],
                |r| r.get(0),
            )
            .optional()?;
        if !crate::probe::allows_compaction(verdict.as_deref()) {
            return Err(format!(
                "note slots are full and freeing them is not proven for this account (probe: {}); nothing was deleted. Run `notebooks probe {}`",
                verdict.as_deref().unwrap_or("never run"),
                self.account
            )
            .into());
        }
        if self.remote.notebook(&self.notebook)?.sources.len() >= self.limits.sources {
            return self.rollover();
        }
        let before = self.live.len();
        self.compact(current, inventory)?;
        if self.live.len() >= before {
            return Err("compaction did not free a note slot".into());
        }
        Ok(())
    }

    /// Merges the longest-unchanged chats, whole, into one text source.
    fn compact(&mut self, current: &str, inventory: Inventory) -> Result<()> {
        let contents: HashMap<String, String> = inventory
            .live
            .into_iter()
            .map(|n| (n.id, n.content))
            .collect();
        type Candidate = (
            i64,
            String,
            Option<String>,
            String,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<Candidate> = self
            .store
            .db
            .prepare(
                "SELECT n.id,n.key,n.remote_id,n.title,n.sha,n.pending_sha FROM nb_note n
                 WHERE n.notebook=?1 AND n.key LIKE 'chat:%' AND n.key<>?2
                  ORDER BY coalesce((SELECT nullif(max(at_ms),?3) FROM message
                      WHERE conversation_id=CAST(substr(n.key,6) AS INTEGER)),
                      max(n.updated_ms) OVER (PARTITION BY n.key)), n.key, n.part",
            )?
            .query_map(params![self.notebook, current, i64::MIN], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;

        // A chat moves only as a whole, and only while every note is exactly as published.
        let mut chats: Vec<Chat> = Vec::new();
        for (row, key, remote, title, sha, pending) in rows {
            if chats.last().is_none_or(|c| c.key != key) {
                chats.push(Chat {
                    key,
                    notes: Vec::new(),
                    intact: true,
                });
            }
            let chat = chats.last_mut().ok_or("no chat")?;
            match remote.and_then(|id| contents.get(&id)) {
                Some(body) if pending.is_none() && sha == Some(content_sha(body)) => {
                    chat.notes
                        .push((row, format!("=== NOTE: {title} ===\n{}\n", body.trim_end())));
                }
                _ => chat.intact = false,
            }
        }
        let (mut members, mut body, mut words) = (Vec::new(), String::new(), 0);
        for Chat { notes, intact, .. } in chats {
            if !intact {
                continue;
            }
            let size: usize = notes.iter().map(|n| n.1.split_whitespace().count()).sum();
            if words + size > self.limits.source_words {
                if members.is_empty() {
                    continue;
                }
                break;
            }
            words += size;
            for (row, piece) in notes {
                members.push(row);
                body.push_str(&piece);
                body.push('\n');
            }
        }
        if members.is_empty() {
            return Err("note slots are full and no chat can be merged safely".into());
        }
        eprintln!(
            "Notes are full: merging {} of the oldest into one text source ({words} words)",
            members.len()
        );
        let job = self.journal_source(&body, &serde_json::to_string(&members)?)?;
        self.finish_source(job)?;
        Ok(())
    }

    /// Journals a text source before anything is sent.
    fn journal_source(&mut self, body: &str, members: &str) -> Result<i64> {
        let sha = sha256_hex(body.as_bytes());
        self.store.db.execute(
            "INSERT INTO nb_source(notebook,title,sha,body,members,state) VALUES(?,?,?,?,?,'adding')",
            params![
                self.notebook,
                format!("NB Archive {}", &sha[..12]),
                sha,
                body,
                members
            ],
        )?;
        Ok(self.store.db.last_insert_rowid())
    }

    /// Sends the backlog as text sources, keeping some source slots for compaction.
    fn pack(&mut self) -> Result<()> {
        let chats = backlog(self.store, self.limits)?;
        if chats.is_empty() {
            return Ok(());
        }
        let reserve = (self.limits.sources / 10).max(1);
        let mut used = self.remote.notebook(&self.notebook)?.sources.len();
        let mut queue = chats.as_slice();
        while used + reserve < self.limits.sources {
            let Some(batch) = next_batch(self.store, &mut queue, self.limits)? else {
                break;
            };
            let job = self.journal_source(&batch.body, &serde_json::to_string(&batch.members)?)?;
            // Not readable as sent: these chats are published as notes instead.
            if !self.finish_source(job)? {
                break;
            }
            used += 1;
        }
        Ok(())
    }

    /// Runs a journaled text source to its end; safe to repeat after any interruption.
    /// `false`: a backlog source did not read back and was dropped, so nothing covers
    /// its chats yet.
    fn finish_source(&mut self, job: i64) -> Result<bool> {
        let (title, body, members, state): (String, String, String, String) =
            self.store.db.query_row(
                "SELECT title,body,members,state FROM nb_source WHERE id=?",
                [job],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        // Verified again on every attempt: notes are only deleted while the copy is whole.
        let backlog = serde_json::from_str::<Vec<Packed>>(&members).ok();
        let Some(source) = ensure_source(self.remote, &self.notebook, &title, &body)? else {
            if backlog.is_none() {
                return Err(differs(&title).into());
            }
            self.store
                .db
                .execute("DELETE FROM nb_source WHERE id=?", [job])?;
            self.report.conflicts.push(format!(
                "{}; publishing those chats as notes",
                differs(&title)
            ));
            return Ok(false);
        };
        self.store.db.execute(
            "UPDATE nb_source SET remote_id=?, state='verified' WHERE id=?",
            params![source, job],
        )?;
        if state == "adding" {
            self.report.sources += 1;
        }
        if let Some(packed) = backlog {
            let tx = self.store.db.transaction()?;
            for (key, items, part) in packed {
                seal(&tx, &key, &items, part)?;
            }
            tx.execute("UPDATE nb_source SET state='done' WHERE id=?", [job])?;
            tx.commit()?;
            return Ok(true);
        }
        self.refresh()?;
        let members: Vec<i64> = serde_json::from_str(&members)?;
        let mut changed = HashSet::new();
        let mut rows = Vec::new();
        for row in members {
            let found: Option<Member> = self
                .store
                .db
                .query_row(
                    "SELECT key,remote_id,sha,items,part,title FROM nb_note WHERE id=? AND notebook=?",
                    params![row, self.notebook],
                    |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
                    },
                )
                .optional()?;
            let Some((key, remote, sha, items, part, note)) = found else {
                continue;
            };
            if let Some(current) = remote.as_ref().and_then(|id| self.live.get(id))
                && Some(current) != sha.as_ref()
            {
                changed.insert(key.clone());
                self.report
                    .conflicts
                    .push(format!("\"{note}\" changed during compaction; kept"));
            }
            rows.push((row, key, remote, items, part));
        }
        rows.retain(|r| !changed.contains(&r.1));
        let ids: Vec<String> = rows
            .iter()
            .filter_map(|r| r.2.clone())
            .filter(|id| self.live.contains_key(id))
            .collect();
        if !ids.is_empty() {
            self.remote.delete_notes(&self.notebook, &ids)?;
            self.refresh()?;
            if ids.iter().any(|id| self.live.contains_key(id)) {
                return Err("note deletion was not confirmed".into());
            }
            self.report.deleted += ids.len();
        }
        let tx = self.store.db.transaction()?;
        for (row, key, _, items, part) in rows {
            seal(&tx, &key, &items, part)?;
            tx.execute("DELETE FROM nb_note WHERE id=?", [row])?;
        }
        tx.execute("UPDATE nb_source SET state='done' WHERE id=?", [job])?;
        tx.commit()?;
        Ok(true)
    }

    /// Starts "Summ of <notebook>" with a summary; the old notebook stays as it is.
    fn rollover(&mut self) -> Result<()> {
        let old = self.notebook.clone();
        let old_notebook = self.remote.notebook(&old)?;
        self.store.db.execute(
            "INSERT OR IGNORE INTO nb_rollover(old,title) VALUES(?,?)",
            params![old, format!("Summ of {}", old_notebook.title)],
        )?;
        let (new, title): (Option<String>, String) = self.store.db.query_row(
            "SELECT new,title FROM nb_rollover WHERE old=?",
            [&old],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let new = match new {
            Some(id) => id,
            None => {
                // Reuse an empty notebook left by an interrupted attempt.
                let mut found = None;
                for (id, name) in self.remote.notebooks()? {
                    if name == title
                        && id != old
                        && self.remote.notebook(&id)?.sources.is_empty()
                        && self.remote.notes(&id)?.live.is_empty()
                    {
                        found = Some(id);
                        break;
                    }
                }
                let id = match found {
                    Some(id) => id,
                    None => self.remote.create_notebook(&title)?,
                };
                self.store
                    .db
                    .execute("UPDATE nb_rollover SET new=? WHERE old=?", params![id, old])?;
                id
            }
        };
        let mut all = String::new();
        for (source, name) in &old_notebook.sources {
            all.push_str(&format!("\nSOURCE {name}\n"));
            all.push_str(&self.remote.source_text(&old, source)?);
        }
        let memory: HashSet<String> = self
            .store
            .db
            .prepare("SELECT remote_id FROM nb_note WHERE notebook=? AND key=? AND remote_id IS NOT NULL")?
            .query_map(params![old, MEMORY], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut notes = self.remote.notes(&old)?.live;
        notes.sort_by(|a, b| a.id.cmp(&b.id));
        for note in notes.iter().filter(|n| !memory.contains(&n.id)) {
            all.push_str(&format!("\nNOTE {}\n{}", note.title, note.content));
        }
        let summary = summ::extract(&all);
        for (i, piece) in text::split_text(&summary, usize::MAX / 2, self.limits.source_words)
            .into_iter()
            .enumerate()
        {
            let name = format!(
                "Summary {} · {}",
                i + 1,
                &sha256_hex(piece.as_bytes())[..12]
            );
            if ensure_source(self.remote, &new, &name, piece)?.is_none() {
                return Err(differs(&name).into());
            }
        }

        // Everything verified in the old notebook is covered; later messages go to the new one.
        let tx = self.store.db.transaction()?;
        let rows: Vec<(String, String, i64)> = tx
            .prepare("SELECT key,items,part FROM nb_note WHERE notebook=? AND key<>? AND sha IS NOT NULL AND pending_sha IS NULL")?
            .query_map(params![old, MEMORY], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (key, items, part) in rows {
            seal(&tx, &key, &items, part)?;
        }
        tx.execute("DELETE FROM nb_note WHERE notebook=?", [&old])?;
        tx.execute("UPDATE nb_notebook SET current=0 WHERE id=?", [&old])?;
        tx.execute(
            "INSERT INTO nb_notebook(id,title,current,predecessor) VALUES(?,?,1,?)",
            params![new, title, old],
        )?;
        tx.execute("UPDATE nb_rollover SET done=1 WHERE old=?", [&old])?;
        tx.commit()?;
        self.report.rollovers += 1;
        self.notebook = new;
        self.refresh()?;
        // Memory moves with the summary, before any further chat.
        self.memory()
    }

    fn resume(&mut self) -> Result<()> {
        if self.store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM nb_rollover WHERE old=? AND done=0)",
            [&self.notebook],
            |r| r.get::<_, bool>(0),
        )? {
            self.rollover()?;
        }
        self.refresh()?;
        self.recover()?;
        if self.limits.recent_notes == usize::MAX {
            // Packing was turned off: forget backlog sources that never completed.
            self.store.db.execute(
                "DELETE FROM nb_source WHERE state<>'done' AND members LIKE '[[%'",
                [],
            )?;
        }
        let jobs: Vec<i64> = self
            .store
            .db
            .prepare("SELECT id FROM nb_source WHERE notebook=? AND state<>'done' ORDER BY id")?
            .query_map([&self.notebook], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for job in jobs {
            self.finish_source(job)?;
        }
        Ok(())
    }

    /// Memory is published first so that it always holds its own notes.
    fn memory(&mut self) -> Result<()> {
        let parts = memory_parts(self.store)?;
        let mut index = 0;
        while index < parts.len() {
            let (title, body) = &parts[index];
            if self.put(MEMORY, index as i64 + 1, title, body, "{}")? {
                index += 1;
            } else {
                self.make_room(MEMORY)?;
                index = 0;
            }
        }
        self.trim(MEMORY, parts.len() as i64)
    }

    fn chat(&mut self, cid: i64) -> Result<()> {
        let key = format!("chat:{cid}");
        loop {
            let (base, parts) = chat_parts(self.store, cid, self.limits.note_units)?;
            let mut full = false;
            for part in &parts {
                let items = json!({"m": part.ids, "f": part.links}).to_string();
                let title = note_title(self.store, cid, part.number)?;
                let body = text::clean(&part.text);
                if !self.put(&key, part.number, &title, &body, &items)? {
                    full = true;
                    break;
                }
            }
            if !full {
                if let Some(last) = parts.last() {
                    self.trim(&key, last.number.max(base))?;
                }
                return Ok(());
            }
            // Room may have moved content or changed notebooks, so render again.
            self.make_room(&key)?;
        }
    }
}

fn seal(db: &rusqlite::Connection, key: &str, items: &str, part: i64) -> Result<()> {
    let items: Value = serde_json::from_str(items)?;
    for id in items["m"].as_array().into_iter().flatten() {
        db.execute(
            "INSERT OR IGNORE INTO nb_sealed VALUES(?,'m',CAST(? AS TEXT))",
            params![key, id.as_i64().ok_or("invalid note item")?],
        )?;
    }
    for f in items["f"].as_array().into_iter().flatten() {
        db.execute(
            "INSERT OR IGNORE INTO nb_sealed VALUES(?,'f',json_array(?,?,?))",
            params![key, f[0].as_str(), f[1].as_str(), f[2].as_str()],
        )?;
    }
    db.execute(
        "INSERT INTO nb_sealed_part VALUES(?,?) ON CONFLICT(key) DO UPDATE SET part=max(part,excluded.part)",
        params![key, part],
    )?;
    Ok(())
}

/// `(last sealed part, parts still to be held in notes)`
fn chat_parts(store: &Store, cid: i64, limit: usize) -> Result<(i64, Vec<build::Part>)> {
    let key = format!("chat:{cid}");
    let base: i64 = store
        .db
        .query_row("SELECT part FROM nb_sealed_part WHERE key=?", [&key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0);
    let parts = build::render(&store.db, cid, Select::Unsealed(&key), base + 1, limit)?;
    Ok((base, parts))
}

fn note_title(store: &Store, cid: i64, part: i64) -> Result<String> {
    let title: String =
        store
            .db
            .query_row("SELECT title FROM conversation WHERE id=?", [cid], |r| {
                r.get(0)
            })?;
    let mut title: String = text::clean(&title)
        .replace('\n', " ")
        .chars()
        .take(150)
        .collect();
    if title.trim().is_empty() {
        title = format!("Chat {cid}");
    }
    if part > 1 {
        title.push_str(&format!(" (Part {part})"));
    }
    Ok(title)
}

fn memory_parts(store: &Store) -> Result<Vec<(String, String)>> {
    let manifest = crate::memory::rebuild_active(store, &store.root)?;
    manifest
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let body =
                std::fs::read_to_string(store.root.join(format!(".data/memory-{}.txt", i + 1)))?;
            let title = entry["title"].as_str().ok_or("invalid memory manifest")?;
            Ok((title.to_owned(), text::clean(&body)))
        })
        .collect()
}

/// Finished chats, longest unchanged first.
fn chats(store: &Store) -> Result<Vec<i64>> {
    Ok(store
        .db
        .prepare(
            "SELECT id FROM conversation c
             WHERE (EXISTS(SELECT 1 FROM message WHERE conversation_id=c.id) OR EXISTS(SELECT 1 FROM file_link WHERE cid=c.id))
             AND NOT EXISTS(SELECT 1 FROM web_sync_run r JOIN web_sync_item i ON i.run=r.id
                 WHERE r.service=c.service AND r.account=c.account AND i.cid=c.native_id AND i.done=0)
             ORDER BY (SELECT max(at_ms) FROM message WHERE conversation_id=c.id), id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Never published chats older than the newest `recent_notes`, oldest first.
fn backlog(store: &Store, limits: Limits) -> Result<Vec<i64>> {
    let mut all = chats(store)?;
    all.truncate(all.len().saturating_sub(limits.recent_notes));
    let mut published = store.db.prepare(
        "SELECT EXISTS(SELECT 1 FROM nb_note WHERE key=?1)
             OR EXISTS(SELECT 1 FROM nb_sealed_part WHERE key=?1)",
    )?;
    let mut out = Vec::with_capacity(all.len());
    for cid in all {
        if !published.query_row([format!("chat:{cid}")], |r| r.get::<_, bool>(0))? {
            out.push(cid);
        }
    }
    Ok(out)
}

/// Takes whole chats off `queue` until the next one no longer fits. A chat too large for
/// any source stays a note, and so does a run of chats that would not fill a tenth of a
/// source: that is not worth one of the few source slots.
fn next_batch(store: &Store, queue: &mut &[i64], limits: Limits) -> Result<Option<Batch>> {
    let mut batch = Batch::default();
    while let Some((&cid, rest)) = queue.split_first() {
        let key = format!("chat:{cid}");
        let (_, parts) = chat_parts(store, cid, limits.note_units)?;
        let mut body = String::new();
        let mut members = Vec::with_capacity(parts.len());
        for part in &parts {
            let title = note_title(store, cid, part.number)?;
            let text = text::clean(&part.text);
            body.push_str(&format!("=== NOTE: {title} ===\n{}\n\n", text.trim_end()));
            let items = json!({"m": part.ids, "f": part.links}).to_string();
            members.push((key.clone(), items, part.number));
        }
        let words = body.split_whitespace().count();
        if batch.words + words > limits.source_words && batch.chats > 0 {
            if batch.words >= limits.source_words / 10 {
                break;
            }
            // Too little before a large chat: leave it to notes and start over.
            batch = Batch::default();
        }
        *queue = rest;
        if members.is_empty() || words > limits.source_words {
            continue;
        }
        batch.body.push_str(&body);
        batch.members.append(&mut members);
        batch.words += words;
        batch.chats += 1;
    }
    Ok((batch.chats > 0 && batch.words >= limits.source_words / 10).then_some(batch))
}

pub fn run(
    store: &mut Store,
    remote: &mut impl Remote,
    account: &str,
    notebook: Option<&str>,
    limits: Limits,
) -> Result<Report> {
    crate::session::check_account(account)?;
    let bound: Option<String> = store
        .db
        .query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    if bound.as_deref().is_some_and(|b| b != account) {
        return Err("Google account mismatch".into());
    }
    let current: Option<String> = store
        .db
        .query_row("SELECT id FROM nb_notebook WHERE current=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    let notebook = match (current, notebook) {
        (Some(current), Some(wanted)) if current != wanted => {
            let known: bool = store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM nb_notebook WHERE id=?)",
                [wanted],
                |r| r.get(0),
            )?;
            if !known {
                return Err("this archive already publishes to another notebook".into());
            }
            current
        }
        (Some(current), _) => current,
        (None, Some(wanted)) => {
            let title = remote.notebook(wanted)?.title;
            store.db.execute(
                "INSERT OR IGNORE INTO google_account VALUES(1,?)",
                [account],
            )?;
            store.db.execute(
                "INSERT INTO nb_notebook(id,title,current) VALUES(?,?,1)",
                params![wanted, title],
            )?;
            wanted.to_owned()
        }
        (None, None) => return Err("give the notebook ID for the first publication".into()),
    };
    let mut publisher = Publisher {
        store,
        remote,
        limits,
        account: account.to_owned(),
        notebook,
        live: HashMap::new(),
        deleted: HashSet::new(),
        unverified: Vec::new(),
        report: Report::default(),
    };
    publisher.resume()?;
    publisher.memory()?;
    publisher.pack()?;
    let all = chats(publisher.store)?;
    for (index, cid) in all.iter().enumerate() {
        if index % 25 == 0 {
            eprintln!("Publishing chats: {index}/{}", all.len());
        }
        publisher.chat(*cid)?;
    }
    publisher.flush()?;
    let notebook = publisher.remote.notebook(&publisher.notebook)?;
    let notes = publisher.remote.notes(&publisher.notebook)?.live.len();
    build::write_atomic(
        &publisher.store.root.join(STATUS_FILE),
        &serde_json::to_vec(&json!({
            "notebookId": publisher.notebook,
            "title": notebook.title,
            "noteCount": notes,
            "sourceCount": notebook.sources.len(),
            "updatedAt": now_ms(),
        }))?,
    )?;
    Ok(publisher.report)
}

/// The fill level recorded by the last publication; `null` until one has run.
pub fn status(root: &std::path::Path) -> Result<Value> {
    let mut status = match std::fs::read(root.join(STATUS_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json!({"noteCount":null,"sourceCount":null})
        }
        Err(e) => return Err(e.into()),
    };
    status["ok"] = json!(true);
    Ok(status)
}

#[derive(Debug, PartialEq)]
pub struct Plan {
    pub chats: usize,
    pub chat_notes: usize,
    pub memory_notes: usize,
    pub notes: usize,
    pub sources: usize,
    pub notebooks: usize,
}

/// Offline estimate for a first publication into an empty notebook. Changes nothing remote.
pub fn plan(store: &Store, limits: Limits) -> Result<Plan> {
    let memory_notes = memory_parts(store)?.len();
    let mut queue = std::collections::VecDeque::<(usize, usize)>::new();
    let mut plan = Plan {
        chats: 0,
        chat_notes: 0,
        memory_notes,
        notes: memory_notes,
        sources: 0,
        notebooks: 1,
    };
    let chats = chats(store)?;
    let waiting = backlog(store, limits)?;
    let mut queued = waiting.as_slice();
    let mut packed = HashSet::new();
    while plan.sources + (limits.sources / 10).max(1) < limits.sources {
        let Some(batch) = next_batch(store, &mut queued, limits)? else {
            break;
        };
        plan.sources += 1;
        plan.chats += batch.chats;
        packed.extend(batch.members.into_iter().map(|m| m.0));
    }
    for cid in chats {
        let key = format!("chat:{cid}");
        if packed.contains(&key) {
            continue;
        }
        let parts = build::render(&store.db, cid, Select::Unsealed(&key), 1, limits.note_units)?;
        if parts.is_empty() {
            continue;
        }
        let words = parts
            .iter()
            .map(|p| p.text.split_whitespace().count())
            .sum();
        plan.chats += 1;
        plan.chat_notes += parts.len();
        while plan.notes + parts.len() > limits.notes {
            if plan.sources >= limits.sources {
                plan.notebooks += 1;
                plan.sources = 1;
                plan.notes = memory_notes;
                queue.clear();
                break;
            }
            let (mut merged, mut used) = (0, 0);
            while let Some(&(count, size)) = queue.front() {
                if merged > 0 && used + size > limits.source_words {
                    break;
                }
                queue.pop_front();
                merged += count;
                used += size;
            }
            if merged == 0 {
                return Err("one chat does not fit in the note slots".into());
            }
            plan.notes -= merged;
            plan.sources += 1;
        }
        plan.notes += parts.len();
        queue.push_back((parts.len(), words));
    }
    Ok(plan)
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;
