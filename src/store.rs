//! The archive: one writer, append-only message revisions.

use crate::model::{Conversation, Result, sha256_hex};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const SCHEMA: &str = "
CREATE TABLE conversation (
    id        INTEGER PRIMARY KEY,
    service   TEXT NOT NULL,
    account   TEXT NOT NULL,
    native_id TEXT NOT NULL,
    title     TEXT NOT NULL,
    UNIQUE (service, account, native_id)
);
CREATE TABLE part (
    conversation_id INTEGER NOT NULL REFERENCES conversation(id),
    number          INTEGER NOT NULL,
    file_id         TEXT NOT NULL,
    sha256          TEXT NOT NULL,
    PRIMARY KEY (conversation_id, number)
);
CREATE TABLE message (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversation(id),
    native_id       TEXT NOT NULL,
    revision        INTEGER NOT NULL,
    seq             INTEGER NOT NULL,
    role            TEXT NOT NULL,
    at_ms           INTEGER NOT NULL,
    model           TEXT,
    effort          TEXT,
    text            TEXT NOT NULL,
    sha256          TEXT NOT NULL,
    part            INTEGER,
    UNIQUE (conversation_id, native_id, revision),
    FOREIGN KEY (conversation_id, part) REFERENCES part(conversation_id, number)
);
CREATE INDEX message_unbuilt ON message(conversation_id) WHERE part IS NULL;
PRAGMA user_version = 1;
";

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Counts {
    pub new: usize,
    pub changed: usize,
    pub skipped: usize,
}

pub struct Store {
    pub db: Connection,
    pub root: PathBuf,
    /// `None` while a long publication has handed the writer lock to others.
    lock: Option<File>,
}

/// How long a command waits for another writer before giving up.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// A publication may have to sit out a whole first-time sync before it can continue.
const RECLAIM_WAIT: std::time::Duration = std::time::Duration::from_secs(900);

pub fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

const MIGRATION_6: &str = "BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS account_email(
    service TEXT NOT NULL, account TEXT NOT NULL, email TEXT NOT NULL,
    PRIMARY KEY(service, account)
) WITHOUT ROWID;
PRAGMA user_version = 6;
COMMIT;";

// Note-first publication. The former Docs receipt tables are dropped after a backup.
const MIGRATION_7: &str = "BEGIN IMMEDIATE;
DROP TABLE IF EXISTS google_doc;
DROP TABLE IF EXISTS google_notebook_source;
DROP TABLE IF EXISTS google_summ_rollover;
CREATE TABLE nb_notebook(
    id TEXT PRIMARY KEY, title TEXT NOT NULL, current INTEGER NOT NULL DEFAULT 0,
    predecessor TEXT
) WITHOUT ROWID;
CREATE UNIQUE INDEX nb_current ON nb_notebook(current) WHERE current=1;
CREATE TABLE nb_note(
    id          INTEGER PRIMARY KEY,
    notebook    TEXT NOT NULL REFERENCES nb_notebook(id),
    key         TEXT NOT NULL,
    part        INTEGER NOT NULL,
    remote_id   TEXT,
    title       TEXT NOT NULL,
    sha         TEXT,
    pending_sha TEXT,
    snapshot    TEXT,
    items       TEXT NOT NULL,
    updated_ms  INTEGER NOT NULL,
    UNIQUE(notebook,key,part)
);
CREATE TABLE nb_source(
    id        INTEGER PRIMARY KEY,
    notebook  TEXT NOT NULL REFERENCES nb_notebook(id),
    remote_id TEXT,
    title     TEXT NOT NULL,
    sha       TEXT NOT NULL,
    body      TEXT NOT NULL,
    members   TEXT NOT NULL,
    state     TEXT NOT NULL CHECK(state IN ('adding','verified','done'))
);
CREATE TABLE nb_sealed(
    key TEXT NOT NULL, kind TEXT NOT NULL, ref TEXT NOT NULL,
    PRIMARY KEY(key,kind,ref)
) WITHOUT ROWID;
CREATE TABLE nb_sealed_part(key TEXT PRIMARY KEY, part INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE nb_rollover(
    old TEXT PRIMARY KEY, new TEXT, title TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE nb_probe(
    account TEXT PRIMARY KEY, verdict TEXT NOT NULL, report TEXT NOT NULL, at_ms INTEGER NOT NULL
) WITHOUT ROWID;
PRAGMA user_version = 7;
COMMIT;";

// Full-text index kept in step by triggers, and the journal of appends to a source.
const MIGRATION_8: &str = "BEGIN IMMEDIATE;
CREATE VIRTUAL TABLE message_fts USING fts5(text, content='message', content_rowid='id', tokenize='trigram');
CREATE TRIGGER message_fts_insert AFTER INSERT ON message BEGIN
    INSERT INTO message_fts(rowid,text) VALUES(new.id,new.text);
END;
CREATE TRIGGER message_fts_delete AFTER DELETE ON message BEGIN
    INSERT INTO message_fts(message_fts,rowid,text) VALUES('delete',old.id,old.text);
END;
CREATE TRIGGER message_fts_update AFTER UPDATE OF text ON message BEGIN
    INSERT INTO message_fts(message_fts,rowid,text) VALUES('delete',old.id,old.text);
    INSERT INTO message_fts(rowid,text) VALUES(new.id,new.text);
END;
INSERT INTO message_fts(message_fts) VALUES('rebuild');
CREATE TABLE nb_append(
    source  INTEGER PRIMARY KEY REFERENCES nb_source(id),
    added   TEXT NOT NULL,
    members TEXT NOT NULL
);
PRAGMA user_version = 8;
COMMIT;";

const SUMM_SKILL: &str = include_str!("summ_skill.md");

const MIGRATION_5: &str = "BEGIN IMMEDIATE;
CREATE INDEX IF NOT EXISTS message_conv_seq ON message(conversation_id, seq);
CREATE TABLE IF NOT EXISTS branch_edge(
    conversation_id INTEGER NOT NULL REFERENCES conversation(id),
    child           TEXT NOT NULL,
    parent          TEXT,
    PRIMARY KEY(conversation_id, child)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS file_receipt(
    service        TEXT NOT NULL,
    account        TEXT NOT NULL,
    chat_id        TEXT NOT NULL,
    mid            TEXT NOT NULL,
    native_ref     TEXT NOT NULL,
    descriptor_sha TEXT NOT NULL,
    name           TEXT NOT NULL,
    size           INTEGER NOT NULL,
    at_ms          INTEGER NOT NULL,
    file_id        TEXT NOT NULL REFERENCES web_file(id),
    sha256         TEXT NOT NULL,
    PRIMARY KEY(service, account, chat_id, mid, native_ref)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS memory_revision(
    id      INTEGER PRIMARY KEY,
    service TEXT NOT NULL,
    account TEXT NOT NULL,
    kind    TEXT NOT NULL,
    body    TEXT NOT NULL,
    sha     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_latest ON memory_revision(service, account, kind, id);
CREATE TABLE IF NOT EXISTS google_account(slot INTEGER PRIMARY KEY CHECK(slot=1), account TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS google_doc(sha TEXT PRIMARY KEY, document_id TEXT UNIQUE NOT NULL, verified INTEGER NOT NULL DEFAULT 0, revision INTEGER) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS google_notebook_source(sha TEXT NOT NULL, notebook_id TEXT NOT NULL, source_id TEXT NOT NULL, verified INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(sha, notebook_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS google_summ_rollover(old_notebook_id TEXT PRIMARY KEY, new_notebook_id TEXT NOT NULL, old_title TEXT NOT NULL, coverage_sha TEXT NOT NULL, source_count INTEGER NOT NULL, parts_json TEXT NOT NULL, verified INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
PRAGMA user_version = 5;
COMMIT;";

impl Store {
    pub fn setup(root: &Path) -> Result<Self> {
        for dir in ["Files", "skills", "backups", ".data/raw", ".data/outbox"] {
            private_dir(&root.join(dir))?;
        }
        // Create the database with private permissions before SQLite touches it.
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(root.join(".data/archive.sqlite"))?;
        // Written once; a user's edits are kept.
        private_dir(&root.join("skills/summ"))?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join("skills/summ/SKILL.md"))
        {
            Ok(mut file) => file.write_all(SUMM_SKILL.as_bytes())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        Self::open(root)
    }

    pub fn acquire_lock_wait(path: &Path, timeout: std::time::Duration) -> Result<File> {
        let lock = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)?;
        let start = std::time::Instant::now();
        let mut delay = std::time::Duration::from_millis(2);
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if start.elapsed() >= timeout {
                        return Err("another notebooks process is running (lock timeout)".into());
                    }
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(std::time::Duration::from_millis(25));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
    }

    /// Opens the archive as its only writer, waiting for another one to finish.
    /// Damage is not looked for here, which would read the whole database on every
    /// command and native-host message: `notebooks verify` runs the full check.
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join(".data/archive.sqlite");
        if !path.exists() {
            return Err("archive not found, run `notebooks setup` first".into());
        }
        let lock = Self::acquire_lock_wait(&root.join(".data/lock"), LOCK_WAIT)?;
        let mut db = Connection::open(path)?;
        // A transaction takes the write lock when it begins, where `busy_timeout` applies:
        // a publication that has released the writer lock stays safe next to an import.
        db.set_transaction_behavior(TransactionBehavior::Immediate);
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 30000;",
        )?;
        let mut version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            0 => {
                db.execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))?;
                version = 1;
            }
            1..=8 => {}
            v => return Err(format!("unknown archive version {v}").into()),
        }
        let original = version;
        if version == 1 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
 CREATE TABLE activity(
 conversation_id INTEGER NOT NULL REFERENCES conversation(id),
 native_id TEXT NOT NULL, kind TEXT NOT NULL, at_ms INTEGER NOT NULL,
 detail TEXT NOT NULL, PRIMARY KEY(conversation_id,native_id,kind,detail)
 ) WITHOUT ROWID;
 PRAGMA user_version=2;
 COMMIT;",
            )?;
            version = 2;
        }
        if version == 2 {
            db.execute_batch(crate::files::MIGRATION)?;
            version = 3;
        }
        if version == 3 {
            db.execute_batch(crate::checkpoint::MIGRATION)?;
            version = 4;
        }
        if version == 4 {
            db.execute_batch(MIGRATION_5)?;
            version = 5;
        }
        if version == 5 {
            db.execute_batch(MIGRATION_6)?;
            version = 6;
        }
        let store = Self {
            db,
            root: root.to_owned(),
            lock: Some(lock),
        };
        if version == 6 {
            // Receipt tables are removed, so keep a copy of the database first.
            store.backup()?;
            store.db.execute_batch(MIGRATION_7)?;
            version = 7;
        }
        if version == 7 {
            // An older build cannot open schema 8, so the way back is kept.
            if original == 7 {
                store.backup()?;
            }
            store.db.execute_batch(MIGRATION_8)?;
        }
        Ok(store)
    }

    /// Adds what is new. An edited message becomes a new revision; nothing is deleted.
    pub fn save(&mut self, conversation: &Conversation) -> Result<Counts> {
        Ok(self.save_with_id(conversation)?.1)
    }

    pub fn save_with_id(&mut self, conversation: &Conversation) -> Result<(i64, Counts)> {
        let tx = self.db.transaction()?;
        let mut counts = Counts::default();
        let key: i64 = tx.query_row(
            "INSERT INTO conversation (service, account, native_id, title) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (service, account, native_id) DO UPDATE SET title = excluded.title
             RETURNING id",
            params![
                conversation.service,
                conversation.account,
                conversation.id,
                conversation.title
            ],
            |r| r.get(0),
        )?;
        let mut seq = 0;
        for m in &conversation.messages {
            if matches!(
                m.role,
                crate::model::Role::Task
                    | crate::model::Role::Execution
                    | crate::model::Role::Parent
            ) {
                tx.prepare_cached("INSERT INTO activity(conversation_id,native_id,kind,at_ms,detail) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING")?.execute(params![key,m.id,m.role.as_str(),m.at_ms,m.text])?;
                continue;
            }
            seq += 1;
            let hash = sha256_hex(format!("{}\0{}", m.role.as_str(), m.text).as_bytes());
            let previous: Option<(i64, String)> = tx
                .prepare_cached(
                    "SELECT revision, sha256 FROM message
                     WHERE conversation_id = ?1 AND native_id = ?2
                     ORDER BY revision DESC LIMIT 1",
                )?
                .query_row(params![key, m.id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let revision = match previous {
                Some((_, old)) if old == hash => {
                    counts.skipped += 1;
                    continue;
                }
                Some((revision, _)) => {
                    counts.changed += 1;
                    revision + 1
                }
                None => {
                    counts.new += 1;
                    1
                }
            };
            tx.prepare_cached(
                "INSERT INTO message (conversation_id, native_id, revision, seq, role, at_ms,
                                      model, effort, text, sha256)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute(params![
                key,
                m.id,
                revision,
                seq - 1,
                m.role.as_str(),
                m.at_ms,
                m.model,
                m.effort,
                m.text,
                hash
            ])?;
        }
        tx.commit()?;
        Ok((key, counts))
    }

    /// The writer lock for one short step of a run that released it.
    pub fn writer(&self) -> Result<File> {
        Self::acquire_lock_wait(&self.root.join(".data/lock"), RECLAIM_WAIT)
    }

    /// Lets imports run while this process waits on the network. Every write it still
    /// makes is a transaction of its own, which SQLite keeps apart from other writers.
    pub fn release_writer(&mut self) {
        self.lock = None;
    }

    /// Takes the writer lock back, waiting out whatever import or sync is running.
    pub fn reclaim_writer(&mut self) -> Result<()> {
        if self.lock.is_none() {
            self.lock = Some(self.writer()?);
        }
        Ok(())
    }

    pub fn backup(&self) -> Result<()> {
        let dir = self.root.join("backups");
        let temp = dir.join("archive.tmp");
        let _ = fs::remove_file(&temp);
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        // All pages in one step: a copy made in steps starts over whenever a writer that
        // shares the archive with this process commits in between.
        let mut target = Connection::open(&temp)?;
        if Backup::new(&self.db, &mut target)?.step(-1)? != StepResult::Done {
            return Err("the backup could not finish".into());
        }
        target.close().map_err(|(_, e)| e)?;
        fs::File::open(&temp)?.sync_all()?;
        fs::rename(temp, dir.join("archive.sqlite"))?;
        fs::File::open(&dir)?.sync_all()?;
        Ok(())
    }
}
