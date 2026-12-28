//! The archive: one writer, append-only message revisions.

use crate::model::{Conversation, Result, sha256_hex};
use rusqlite::{Connection, OptionalExtension, params};
use std::fs::{self, File};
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
    _lock: File,
}

pub fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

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

    pub fn open(root: &Path) -> Result<Self> {
        Self::open_with_options(root, true)
    }

    /// Single-writer queue open for native host calls: waits for the exclusive lock
    /// instead of failing on parallel host invocations, and skips per-frame quick_check.
    pub fn open_writer(root: &Path) -> Result<Self> {
        Self::open_with_options(root, false)
    }

    fn open_with_options(root: &Path, check_integrity: bool) -> Result<Self> {
        let path = root.join(".data/archive.sqlite");
        if !path.exists() {
            return Err("archive not found, run `notebooks setup` first".into());
        }
        let lock = Self::acquire_lock_wait(
            &root.join(".data/lock"),
            std::time::Duration::from_secs(30),
        )?;
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 30000;",
        )?;
        if check_integrity {
            let check: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
            if check != "ok" {
                return Err(format!("archive is damaged: {check}").into());
            }
        }
        match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => db.execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))?,
            1..=4 => {}
            v => return Err(format!("unknown archive version {v}").into()),
        }
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 1 {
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
        }
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 2 {
            db.execute_batch(crate::files::MIGRATION)?;
        }
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 3 {
            db.execute_batch(crate::checkpoint::MIGRATION)?;
        }
        Ok(Self {
            db,
            root: root.to_owned(),
            _lock: lock,
        })
    }

    /// Adds what is new. An edited message becomes a new revision; nothing is deleted.
    pub fn save(&mut self, conversation: &Conversation) -> Result<Counts> {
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
                crate::model::Role::Task | crate::model::Role::Execution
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
        Ok(counts)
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
        self.db.backup(rusqlite::DatabaseName::Main, &temp, None)?;
        fs::rename(temp, dir.join("archive.sqlite"))?;
        Ok(())
    }
}
