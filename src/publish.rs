//! Note-first publication: one chat is one note; a backlog of older, never published chats
//! goes straight into text sources; the oldest notes are merged into text sources when the
//! note slots are full; a full notebook rolls over into "Summ of …".
//!
//! Every remote change is journaled first and counted only after it is read back. A note
//! is deleted only after its whole content was verified inside a text source. Notes are
//! written several at a time, and imports may run while a publication waits on the network.

use crate::{
    build::{self, Select},
    model::{Result, sha256_hex},
    nblm::{Inventory, NoteWrite, Remote, SourceState, WriteEvent},
    store::Store,
    summ, text,
    time::step,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::OpenOptionsExt as _;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STATUS_FILE: &str = ".data/notebook-status.json";
const MEMORY: &str = "memory";
/// How long one run waits for NotebookLM to ingest text sources.
const INGEST_WAIT: Duration = Duration::from_secs(300);
/// A cache: which chats are already published as they are in the archive.
const STAMPS: &str = "CREATE TABLE IF NOT EXISTS nb_stamp(
    notebook TEXT NOT NULL, key TEXT NOT NULL, stamp TEXT NOT NULL, rows INTEGER NOT NULL,
    PRIMARY KEY(notebook,key)
) WITHOUT ROWID";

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
    /// Text sources NotebookLM is still ingesting; the next run checks them again.
    pub pending: usize,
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
        if drop_rules {
            let trimmed = line.trim_end();
            let mut bytes = trimmed.bytes();
            if let Some(first) = bytes.next()
                && trimmed.len() >= 3
                && matches!(first, b'=' | b'-' | b'*' | b'_')
                && bytes.all(|b| b == first)
            {
                continue;
            }
        }
        if drop_rules && (line.starts_with("```") || line.starts_with("~~~")) {
            continue;
        }
        let line = if drop_rules {
            let bq = line.trim_start_matches('>');
            if bq.len() < line.len() {
                bq.trim_start_matches([' ', '\t'])
            } else {
                line
            }
        } else {
            line
        };
        let rest = line.trim_start_matches(['-', '*', '•']);
        let rest = if rest == line {
            line.trim_start_matches('#')
        } else {
            rest
        };
        let rest = if rest == line {
            let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
            if digits.len() < line.len() {
                digits
                    .strip_prefix('.')
                    .or_else(|| digits.strip_prefix(')'))
                    .unwrap_or(line)
            } else {
                line
            }
        } else {
            rest
        };
        let marker = rest.len() < line.len() && rest.starts_with([' ', '\t']);
        let stripped = (if marker { rest } else { line }).replace("**", "");
        let stripped = if drop_rules {
            stripped.replace('`', "")
        } else {
            stripped
        };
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
fn looks_whole(sent: &str, read: &str) -> bool {
    if sent.len() < 1000 {
        return false;
    }
    let sa: String = without_markers(sent, true)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    let ra: String = without_markers(read, true)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    let (sl, rl) = (sa.chars().count(), ra.chars().count());
    if sl < 200 || rl * 100 < sl * 95 || rl * 100 > sl * 105 {
        return false;
    }
    let slice = |start: usize| -> String { sa.chars().skip(start).take(40).collect() };
    let head = slice(0);
    let mid = slice(sl / 2);
    let tail = slice(sl.saturating_sub(40));
    ra.contains(&head) && ra.contains(&mid) && ra.contains(&tail)
}

pub fn same_source(sent: &str, read: &str) -> bool {
    !sent.trim().is_empty()
        && (without_space(sent) == without_space(read)
            || without_markers(sent, false) == without_markers(read, false)
            || without_markers(sent, true) == without_markers(read, true)
            || looks_whole(sent, read))
}

/// Waits while NotebookLM is still ingesting any of `ids`, asking for the states only:
/// no source text is downloaded until the server says it is ready.
fn await_sources(
    remote: &mut impl Remote,
    notebook: &str,
    ids: &[String],
) -> Result<HashMap<String, SourceState>> {
    let start = Instant::now();
    let mut wait = Duration::from_millis(500);
    let mut polls = 0;
    loop {
        let states = remote.notebook(notebook)?.states;
        polls += 1;
        let busy = ids
            .iter()
            .any(|id| states.get(id) == Some(&SourceState::Processing));
        if !busy || start.elapsed() >= INGEST_WAIT || (cfg!(test) && polls >= 3) {
            return Ok(states);
        }
        if !cfg!(test) {
            std::thread::sleep(wait);
        }
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}

/// Compares the whole text. A source without a reported state may still be processing,
/// so it gets more attempts than one the server calls ready.
fn read_back(
    remote: &mut impl Remote,
    notebook: &str,
    source: &str,
    body: &str,
    ready: bool,
) -> Result<bool> {
    let mut last = Ok(false);
    for attempt in 0..if ready { 2 } else { 5 } {
        if attempt > 0 && !cfg!(test) {
            std::thread::sleep(Duration::from_secs(attempt * 2));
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

#[derive(Debug, Clone, PartialEq)]
enum Delivery {
    Verified(String),
    /// Failed to ingest or did not read back; it was removed again.
    Rejected,
    /// Still being ingested; kept, and checked again later.
    Pending,
}

fn check_source(
    remote: &mut impl Remote,
    notebook: &str,
    id: &str,
    body: &str,
    state: Option<SourceState>,
) -> Result<Delivery> {
    let whole = match state {
        Some(SourceState::Processing) => return Ok(Delivery::Pending),
        Some(SourceState::Failed) => false,
        state => read_back(remote, notebook, id, body, state.is_some())?,
    };
    if whole {
        return Ok(Delivery::Verified(id.to_owned()));
    }
    remote.delete_source(notebook, id)?;
    Ok(Delivery::Rejected)
}

pub(crate) fn source_matches(
    remote: &mut impl Remote,
    notebook: &str,
    source: &str,
    body: &str,
) -> Result<bool> {
    let states = await_sources(remote, notebook, &[source.to_owned()])?;
    match states.get(source) {
        Some(SourceState::Processing | SourceState::Failed) => Ok(false),
        state => read_back(remote, notebook, source, body, state.is_some()),
    }
}

/// Adds text sources `(title, body)` once each: all missing ones are sent first, then
/// all are awaited and verified. An earlier copy with the same title is reused; the
/// title carries our content hash, so a broken copy is our own incomplete upload.
fn deliver(
    remote: &mut impl Remote,
    notebook: &str,
    texts: &[(&str, &str)],
) -> Result<Vec<Delivery>> {
    let mut out = vec![Delivery::Rejected; texts.len()];
    let existing = remote.notebook(notebook)?.sources;
    let copies: Vec<(usize, String)> = texts
        .iter()
        .enumerate()
        .flat_map(|(i, (title, _))| {
            let same = existing.iter().filter(move |(_, t)| t == title);
            same.map(move |(id, _)| (i, id.clone()))
        })
        .collect();
    if !copies.is_empty() {
        let ids: Vec<String> = copies.iter().map(|c| c.1.clone()).collect();
        let states = await_sources(remote, notebook, &ids)?;
        for (i, id) in copies {
            if out[i] == Delivery::Rejected {
                out[i] = check_source(remote, notebook, &id, texts[i].1, states.get(&id).copied())?;
            }
        }
    }
    let missing: Vec<usize> = (0..texts.len())
        .filter(|&i| out[i] == Delivery::Rejected)
        .collect();
    if missing.is_empty() {
        return Ok(out);
    }
    let batch: Vec<(&str, &str)> = missing.iter().map(|&i| texts[i]).collect();
    let mut added: Vec<(usize, String)> = Vec::with_capacity(batch.len());
    remote.add_texts(notebook, &batch, &mut |i, id| {
        added.push((missing[i], id));
        Ok(())
    })?;
    added.sort_unstable();
    let ids: Vec<String> = added.iter().map(|a| a.1.clone()).collect();
    let states = await_sources(remote, notebook, &ids)?;
    for (i, id) in added {
        out[i] = check_source(remote, notebook, &id, texts[i].1, states.get(&id).copied())?;
    }
    Ok(out)
}

/// A mind map is kept by NotebookLM as a note holding a JSON tree.
fn is_mind_map(content: &str) -> bool {
    content.trim_start().starts_with('{')
        && (content.contains("\"children\":") || content.contains("\"nodes\":"))
}

/// Letters and digits only, as `looks_whole` compares.
fn letters(s: &str) -> String {
    without_markers(s, true)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Whether `read` is the source after `added` was appended to `full`. `same_source`
/// tolerates a few percent, which a small append fits into, so every appended note
/// must also be found at its start, middle and end.
fn holds_append(full: &str, added: &str, read: &str) -> bool {
    let have = letters(read);
    same_source(full, read)
        && added.split("=== NOTE: ").all(|note| {
            let want: Vec<char> = letters(note).chars().collect();
            let last = want.len().saturating_sub(40);
            [0, want.len() / 2, last].iter().all(|&at| {
                let piece: String = want.iter().skip(at).take(40).collect();
                have.contains(&piece)
            })
        })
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

/// A journaled note write that has not been sent yet.
struct Queued {
    row: i64,
    write: NoteWrite,
}

struct Publisher<'a, R: Remote> {
    store: &'a mut Store,
    remote: &'a mut R,
    limits: Limits,
    account: String,
    notebook: String,
    live: HashMap<String, String>,
    deleted: HashSet<String>,
    queue: Vec<Queued>,
    /// Notes in `queue` that will take a new slot.
    creating: usize,
    /// Rows written in this run and not read back yet.
    unverified: Vec<i64>,
    /// `(key, stamp)` of chats to remember once their writes are verified.
    stamps: Vec<(String, String)>,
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
        let creating = creating
            .into_iter()
            .map(|(row, snapshot, pending)| {
                let before: HashSet<String> = serde_json::from_str(&snapshot)?;
                Ok((row, before, pending))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut settled = HashSet::new();
        // Several creations may have been in flight: notes that already hold a row's
        // content are claimed before any empty one is handed out.
        for wanted in [None, Some(&empty)] {
            for (row, before, pending) in &creating {
                if settled.contains(row) {
                    continue;
                }
                let wanted = wanted.unwrap_or(pending);
                let orphan = self.live.iter().find(|(id, sha)| {
                    !before.contains(*id) && !tracked.contains(*id) && *sha == wanted
                });
                if let Some((id, _)) = orphan {
                    self.store.db.execute(
                        "UPDATE nb_note SET remote_id=? WHERE id=?",
                        params![id, row],
                    )?;
                    tracked.insert(id.clone());
                    settled.insert(*row);
                }
            }
        }
        for (row, ..) in &creating {
            if !settled.contains(row) {
                self.forget(*row)?;
            }
        }
        Ok(())
    }

    /// Sends the queued writes, several at a time.
    fn send(&mut self) -> Result<()> {
        if self.queue.is_empty() {
            return Ok(());
        }
        let (rows, writes): (Vec<i64>, Vec<NoteWrite>) = std::mem::take(&mut self.queue)
            .into_iter()
            .map(|q| (q.row, q.write))
            .unzip();
        self.creating = 0;
        let Self {
            store,
            remote,
            notebook,
            live,
            unverified,
            report,
            ..
        } = self;
        remote.write_notes(notebook, &writes, &mut |index, event| {
            match event {
                WriteEvent::Created(id) => {
                    store.db.execute(
                        "UPDATE nb_note SET remote_id=? WHERE id=?",
                        params![id, rows[index]],
                    )?;
                    live.insert(id, content_sha(""));
                    report.created += 1;
                }
                WriteEvent::Saved => unverified.push(rows[index]),
            }
            Ok(())
        })
    }

    /// Sends and reads back every write. This is the sync checkpoint.
    fn flush(&mut self) -> Result<()> {
        self.send()?;
        if !self.unverified.is_empty() {
            self.verify_writes()?;
        }
        // Only now is it true that these chats are published as they were read.
        let tx = self.store.db.transaction()?;
        for (key, stamp) in self.stamps.drain(..) {
            tx.prepare_cached(
                "INSERT OR REPLACE INTO nb_stamp
                 SELECT ?1,?2,?3,count(*) FROM nb_note WHERE notebook=?1 AND key=?2",
            )?
            .execute(params![self.notebook, key, stamp])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn verify_writes(&mut self) -> Result<()> {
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
        let (row, id) = match row {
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
                (id, Some(remote))
            }
            _ => {
                if self.live.len() + self.creating >= self.limits.notes {
                    return Ok(false);
                }
                let snapshot = serde_json::to_string(&self.live.keys().collect::<Vec<_>>())?;
                self.store.db.execute(
                    "INSERT OR REPLACE INTO nb_note(notebook,key,part,title,pending_sha,snapshot,items,updated_ms) VALUES(?,?,?,?,?,?,?,?)",
                    params![self.notebook, key, part, title, sha, snapshot, items, now_ms()],
                )?;
                self.creating += 1;
                (self.store.db.last_insert_rowid(), None)
            }
        };
        self.queue.push(Queued {
            row,
            write: NoteWrite {
                id,
                title: title.to_owned(),
                content: body.to_owned(),
            },
        });
        if self.queue.len() >= self.limits.batch {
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
        if self.store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM nb_source WHERE notebook=? AND state<>'done' AND members NOT LIKE '[[%')",
            [&self.notebook],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("a merged text source is still processing in NotebookLM; run publish again later".into());
        }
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
            return Err(if self.report.pending > 0 {
                "NotebookLM is still processing the merged text source; run publish again later"
            } else {
                "compaction did not free a note slot"
            }
            .into());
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

    /// Chats inside a backlog source that NotebookLM has not finished ingesting: they are
    /// neither packed again nor published as notes.
    fn held(&self) -> Result<HashSet<i64>> {
        let members: Vec<String> = self
            .store
            .db
            .prepare("SELECT members FROM nb_source WHERE notebook=? AND state<>'done' AND members LIKE '[[%'")?
            .query_map([&self.notebook], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut held = HashSet::new();
        for list in members {
            for (key, ..) in serde_json::from_str::<Vec<Packed>>(&list)? {
                held.extend(
                    key.strip_prefix("chat:")
                        .and_then(|n| n.parse::<i64>().ok()),
                );
            }
        }
        Ok(held)
    }

    /// Sends the backlog as text sources, keeping some source slots for compaction.
    fn pack(&mut self) -> Result<()> {
        let held = self.held()?;
        let mut chats = backlog(self.store, self.limits)?;
        chats.retain(|c| !held.contains(c));
        if chats.is_empty() {
            return Ok(());
        }
        self.append_backlog(&mut chats)?;
        let reserve = (self.limits.sources / 10).max(1);
        let mut used = self.remote.notebook(&self.notebook)?.sources.len();
        let mut queue = chats.as_slice();
        let mut jobs = Vec::new();
        while used + reserve < self.limits.sources {
            let Some(batch) = next_batch(self.store, &mut queue, self.limits)? else {
                break;
            };
            jobs.push(self.journal_source(&batch.body, &serde_json::to_string(&batch.members)?)?);
            used += 1;
        }
        self.finish_backlog(&jobs)
    }

    /// Fills the sources already there before a new slot is taken.
    fn append_backlog(&mut self, chats: &mut Vec<i64>) -> Result<()> {
        while !chats.is_empty() {
            let sources: Vec<(i64, String)> = self
                .store
                .db
                .prepare(
                    "SELECT id,body FROM nb_source
                     WHERE notebook=? AND state='done' AND remote_id IS NOT NULL",
                )?
                .query_map([&self.notebook], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let emptiest = sources
                .iter()
                .map(|(id, body)| (body.split_whitespace().count(), *id))
                .min();
            let Some((words, source)) = emptiest else {
                return Ok(());
            };
            let room = Limits {
                source_words: self.limits.source_words.saturating_sub(words),
                ..self.limits
            };
            if room.source_words < self.limits.source_words / 10 {
                return Ok(());
            }
            let Some(batch) = next_batch(self.store, &mut chats.as_slice(), room)? else {
                return Ok(());
            };
            self.store.db.execute(
                "INSERT OR REPLACE INTO nb_append VALUES(?,?,?)",
                params![source, batch.body, serde_json::to_string(&batch.members)?],
            )?;
            if !self.finish_append(source)? {
                return Ok(());
            }
            let sent: HashSet<&str> = batch.members.iter().map(|m| m.0.as_str()).collect();
            chats.retain(|cid| !sent.contains(format!("chat:{cid}").as_str()));
        }
        Ok(())
    }

    /// Runs a journaled append to its end; safe to repeat, and never appends twice
    /// because the source is read first. `false` leaves the source and the chats as
    /// they were, so the chats take a new source or notes instead.
    fn finish_append(&mut self, source: i64) -> Result<bool> {
        let (remote, title, body, added, members): (String, String, String, String, String) =
            self.store.db.query_row(
                "SELECT s.remote_id,s.title,s.body,a.added,a.members
                 FROM nb_append a JOIN nb_source s ON s.id=a.source WHERE s.id=?",
                [source],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let full = format!("{}\n\n{added}", body.trim_end());
        let forget = |db: &rusqlite::Connection| {
            db.execute("DELETE FROM nb_append WHERE source=?", [source])
        };
        let sources = self.remote.notebook(&self.notebook)?.sources;
        if !sources.iter().any(|(id, _)| *id == remote) {
            forget(&self.store.db)?;
            return Ok(false);
        }
        let mut read = self.remote.source_text(&self.notebook, &remote)?;
        if !holds_append(&full, &added, &read) {
            if !same_source(&body, &read) {
                forget(&self.store.db)?;
                return Ok(false);
            }
            let sent = self
                .remote
                .append_source(&self.notebook, &remote, &title, &added);
            for attempt in 0..5 {
                if attempt > 0 && !cfg!(test) {
                    std::thread::sleep(Duration::from_secs(attempt * 2));
                }
                read = self.remote.source_text(&self.notebook, &remote)?;
                if holds_append(&full, &added, &read) || sent.is_err() {
                    break;
                }
            }
            if !holds_append(&full, &added, &read) {
                if sent.is_err() && same_source(&body, &read) {
                    forget(&self.store.db)?;
                    return Ok(false);
                }
                return Err(format!(
                    "\"{title}\" does not read back after an append; run publish again later"
                )
                .into());
            }
        }
        let tx = self.store.db.transaction()?;
        for (key, items, part) in serde_json::from_str::<Vec<Packed>>(&members)? {
            seal(&tx, &key, &items, part)?;
        }
        tx.execute(
            "UPDATE nb_source SET body=?, sha=? WHERE id=?",
            params![full, sha256_hex(full.as_bytes()), source],
        )?;
        forget(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    /// Sends every journaled backlog source, then verifies them; safe to repeat. One that
    /// does not read back is dropped, so its chats are published as notes instead.
    fn finish_backlog(&mut self, jobs: &[i64]) -> Result<()> {
        if jobs.is_empty() {
            return Ok(());
        }
        let mut sources: Vec<(String, String, String)> = Vec::with_capacity(jobs.len());
        for job in jobs {
            sources.push(self.store.db.query_row(
                "SELECT title,body,members FROM nb_source WHERE id=?",
                [job],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?);
        }
        let texts: Vec<(&str, &str)> = sources
            .iter()
            .map(|(title, body, _)| (title.as_str(), body.as_str()))
            .collect();
        let delivered = deliver(self.remote, &self.notebook, &texts)?;
        for ((job, (title, _, members)), delivery) in jobs.iter().zip(&sources).zip(delivered) {
            match delivery {
                Delivery::Verified(source) => {
                    let tx = self.store.db.transaction()?;
                    for (key, items, part) in serde_json::from_str::<Vec<Packed>>(members)? {
                        seal(&tx, &key, &items, part)?;
                    }
                    tx.execute(
                        "UPDATE nb_source SET remote_id=?, state='done' WHERE id=?",
                        params![source, job],
                    )?;
                    tx.commit()?;
                    self.report.sources += 1;
                }
                Delivery::Rejected => {
                    self.store
                        .db
                        .execute("DELETE FROM nb_source WHERE id=?", [job])?;
                    return Err(differs(title).into());
                }
                Delivery::Pending => self.report.pending += 1,
            }
        }
        Ok(())
    }

    /// Runs a journaled merge of notes to its end; safe to repeat after any interruption.
    /// Notes are deleted only while the text source holding them reads back whole.
    fn finish_source(&mut self, job: i64) -> Result<()> {
        let (title, body, members, state): (String, String, String, String) =
            self.store.db.query_row(
                "SELECT title,body,members,state FROM nb_source WHERE id=?",
                [job],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        // Verified again on every attempt: notes are only deleted while the copy is whole.
        let delivery = deliver(self.remote, &self.notebook, &[(&title, &body)])?.pop();
        let source = match delivery {
            Some(Delivery::Verified(source)) => source,
            Some(Delivery::Pending) => {
                self.report.pending += 1;
                return Ok(());
            }
            _ => return Err(differs(&title).into()),
        };
        self.store.db.execute(
            "UPDATE nb_source SET remote_id=?, state='verified' WHERE id=?",
            params![source, job],
        )?;
        if state == "adding" {
            self.report.sources += 1;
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
        Ok(())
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
        for note in notes
            .iter()
            .filter(|n| !memory.contains(&n.id) && !is_mind_map(&n.content))
        {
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
            match deliver(self.remote, &new, &[(&name, piece)])?.pop() {
                Some(Delivery::Verified(_)) => {}
                Some(Delivery::Pending) => {
                    return Err(format!("\"{name}\" is still processing; run publish again").into());
                }
                _ => return Err(differs(&name).into()),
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

    fn held_sources(&self) -> Result<usize> {
        Ok(self.store.db.query_row(
            "SELECT count(*) FROM nb_source WHERE notebook=? AND state<>'done' AND members LIKE '[[%'",
            [&self.notebook],
            |r| r.get(0),
        )?)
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
        let appends: Vec<i64> = self
            .store
            .db
            .prepare(
                "SELECT s.id FROM nb_append a JOIN nb_source s ON s.id=a.source WHERE s.notebook=?",
            )?
            .query_map([&self.notebook], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for source in appends {
            self.finish_append(source)?;
        }
        if self.limits.recent_notes == usize::MAX {
            // Packing was turned off: forget backlog sources that never completed.
            self.store.db.execute(
                "DELETE FROM nb_source WHERE state<>'done' AND members LIKE '[[%'",
                [],
            )?;
        }
        let jobs: Vec<(i64, bool)> = self
            .store
            .db
            .prepare("SELECT id, members LIKE '[[%' FROM nb_source WHERE notebook=? AND state<>'done' ORDER BY id")?
            .query_map([&self.notebook], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let backlog: Vec<i64> = jobs.iter().filter(|j| j.1).map(|j| j.0).collect();
        self.finish_backlog(&backlog)?;
        // Counted again by `pack` and by the merges below.
        self.report.pending = 0;
        for (job, _) in jobs.into_iter().filter(|j| !j.1) {
            self.finish_source(job)?;
        }
        self.report.pending += self.held_sources()?;
        Ok(())
    }

    /// Memory is published first so that it always holds its own notes.
    fn memory(&mut self) -> Result<()> {
        let parts = {
            // Rebuilds the memory files, which an import also writes.
            let _writer = self.store.writer()?;
            memory_parts(self.store)?
        };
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

    /// Everything `render` and the note title read, in one cheap query. Messages and file
    /// links are only ever added, so their count and newest id stand for their content.
    /// `None` while a web sync still has to finish the chat.
    fn stamp(&self, cid: i64, key: &str) -> Result<Option<String>> {
        let mut query = self.store.db.prepare_cached(
            "SELECT json_array(c.title,
                (SELECT email FROM account_email e WHERE e.service=c.service AND e.account=c.account),
                (SELECT count(*) FROM message WHERE conversation_id=c.id),
                (SELECT max(id) FROM message WHERE conversation_id=c.id),
                (SELECT count(*) FROM file_link WHERE cid=c.id),
                (SELECT group_concat(json_array(child,parent)) FROM branch_edge WHERE conversation_id=c.id),
                (SELECT part FROM nb_sealed_part WHERE key=?2),
                (SELECT count(*) FROM nb_sealed WHERE key=?2),
                (SELECT detail FROM activity WHERE conversation_id=c.id AND kind='PARENT')),
              EXISTS(SELECT 1 FROM web_sync_run r JOIN web_sync_item i ON i.run=r.id
                WHERE r.service=c.service AND r.account=c.account AND i.cid=c.native_id AND i.done=0)
             FROM conversation c WHERE c.id=?1",
        )?;
        let (inputs, incomplete): (String, bool) =
            query.query_row(params![cid, key], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((!incomplete).then(|| {
            let version = env!("CARGO_PKG_VERSION");
            let units = self.limits.note_units;
            sha256_hex(format!("{version}\0{units}\0{inputs}").as_bytes())
        }))
    }

    /// The number of notes of a chat that needs no rendering: nothing it is made of has
    /// changed, and every note of it is still exactly as published.
    fn unchanged(&self, key: &str, stamp: &str) -> Result<Option<usize>> {
        let rows: Option<usize> = self
            .store
            .db
            .prepare_cached("SELECT rows FROM nb_stamp WHERE notebook=? AND key=? AND stamp=?")?
            .query_row(params![self.notebook, key, stamp], |r| r.get(0))
            .optional()?;
        let Some(rows) = rows else {
            return Ok(None);
        };
        let mut query = self.store.db.prepare_cached(
            "SELECT remote_id,sha FROM nb_note WHERE notebook=? AND key=? AND pending_sha IS NULL",
        )?;
        let mut found = query.query(params![self.notebook, key])?;
        let mut intact = 0;
        while let Some(row) = found.next()? {
            let (remote, sha): (Option<String>, Option<String>) = (row.get(0)?, row.get(1)?);
            if remote.and_then(|id| self.live.get(&id)) != sha.as_ref() || sha.is_none() {
                return Ok(None);
            }
            intact += 1;
        }
        Ok((intact == rows).then_some(rows))
    }

    fn chat(&mut self, cid: i64) -> Result<()> {
        let key = format!("chat:{cid}");
        loop {
            // Taken before rendering: a change in between is seen by the next run.
            let Some(stamp) = self.stamp(cid, &key)? else {
                return Ok(());
            };
            if let Some(notes) = self.unchanged(&key, &stamp)? {
                self.report.skipped += notes;
                return Ok(());
            }
            let (base, parts) = chat_parts(self.store, cid, self.limits.note_units)?;
            let conflicts = self.report.conflicts.len();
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
                // A conflict is reported again on every run until it is resolved.
                if conflicts == self.report.conflicts.len() {
                    self.stamps.push((key, stamp));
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
    // One snapshot for all of its queries, even while an import is writing.
    store.db.execute_batch("BEGIN DEFERRED")?;
    let parts = build::render(&store.db, cid, Select::Unsealed(&key), base + 1, limit);
    store.db.execute_batch("COMMIT")?;
    let parts = parts?;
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
    // One publication at a time; the archive itself stays open to imports meanwhile.
    let lock = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(store.root.join(".data/publish.lock"))?;
    lock.try_lock()
        .map_err(|_| "another publication is running")?;
    store.db.execute_batch(STAMPS)?;
    store.release_writer();
    let report = publish(store, remote, account, notebook, limits);
    store.reclaim_writer()?;
    report
}

fn publish(
    store: &mut Store,
    remote: &mut impl Remote,
    account: &str,
    notebook: String,
    limits: Limits,
) -> Result<Report> {
    let mut publisher = Publisher {
        store,
        remote,
        limits,
        account: account.to_owned(),
        notebook,
        live: HashMap::new(),
        deleted: HashSet::new(),
        queue: Vec::new(),
        creating: 0,
        unverified: Vec::new(),
        stamps: Vec::new(),
        report: Report::default(),
    };
    step("check the notebook", || publisher.resume())?;
    step("memory", || {
        publisher.memory().and_then(|()| publisher.flush())
    })?;
    step("text sources", || publisher.pack())?;
    step("notes", || {
        let held = publisher.held()?;
        let all = chats(publisher.store)?;
        for (index, cid) in all.iter().enumerate() {
            if index % 100 == 0 {
                eprintln!("Publishing chats: {index}/{}", all.len());
            }
            if !held.contains(cid) {
                publisher.chat(*cid)?;
            }
        }
        publisher.flush()
    })?;
    // The note count is already known; only the source list is asked for.
    let notebook = publisher.remote.notebook(&publisher.notebook)?;
    build::write_atomic(
        &publisher.store.root.join(STATUS_FILE),
        &serde_json::to_vec(&json!({
            "notebookId": publisher.notebook,
            "title": notebook.title,
            "noteCount": publisher.live.len(),
            "sourceCount": notebook.sources.len(),
            "updatedAt": now_ms(),
        }))?,
    )?;
    Ok(publisher.report)
}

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
