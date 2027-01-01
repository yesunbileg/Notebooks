//! Read-only picture of the archive and its accounts, for the app and the terminal menu.
//! It never takes the writer lock for longer than a probe, so it works during a publish.

use crate::{config::Config, model::Result, session};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Overview {
    pub exists: bool,
    /// Another process holds the archive.
    pub busy: bool,
    pub conversations: i64,
    pub messages: i64,
    /// Notes tracked in the current notebook.
    pub notes: i64,
    /// Text sources written to the current notebook by this tool.
    pub sources: i64,
    /// Sources seen in NotebookLM at the end of the last publication.
    pub remote_sources: Option<i64>,
    pub sealed: i64,
    pub notebooks: i64,
    /// The one Google account this archive publishes to.
    pub account: Option<String>,
    /// `(id, title)`
    pub notebook: Option<(String, String)>,
    pub probe: Option<String>,
}

fn open(root: &Path) -> Option<Connection> {
    Connection::open_with_flags(
        root.join(".data/archive.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
}

fn locked(root: &Path) -> bool {
    std::fs::File::open(root.join(".data/lock"))
        .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

pub fn overview(root: &Path) -> Overview {
    let Some(db) = open(root) else {
        return Overview::default();
    };
    // Tables of a newer schema may be missing in an archive that was never migrated.
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let account: Option<String> = db
        .query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
            r.get(0)
        })
        .ok();
    let notebook = db
        .query_row(
            "SELECT id,title FROM nb_notebook WHERE current=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let probe = account.as_deref().and_then(|a| {
        db.query_row("SELECT verdict FROM nb_probe WHERE account=?", [a], |r| {
            r.get(0)
        })
        .ok()
    });
    let remote_sources = std::fs::read(root.join(".data/notebook-status.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["sourceCount"].as_i64());
    const CURRENT: &str = "(SELECT id FROM nb_notebook WHERE current=1)";
    Overview {
        exists: true,
        busy: locked(root),
        conversations: count("SELECT count(*) FROM conversation"),
        messages: count("SELECT count(*) FROM message"),
        notes: count(&format!(
            "SELECT count(*) FROM nb_note WHERE notebook={CURRENT} AND remote_id IS NOT NULL"
        )),
        sources: count(&format!(
            "SELECT count(*) FROM nb_source WHERE notebook={CURRENT} AND state='done'"
        )),
        remote_sources,
        sealed: count("SELECT count(*) FROM nb_sealed"),
        notebooks: count("SELECT count(*) FROM nb_notebook"),
        account,
        notebook,
        probe,
    }
}

#[derive(Debug, Default, Clone)]
pub struct Known {
    pub id: String,
    /// Seen by the Gemini or AI Studio sync.
    pub email: Option<String>,
}

/// Every Google account named by the settings or by the archive.
pub fn accounts(config: &Config, root: &Path) -> Result<Vec<Known>> {
    let mut all: BTreeMap<String, Option<String>> = BTreeMap::new();
    for id in config.accounts.keys().chain(&config.default_account) {
        all.entry(id.clone()).or_default();
    }
    if let Some(db) = open(root) {
        for sql in [
            "SELECT account,NULL FROM google_account",
            "SELECT account,NULL FROM nb_probe",
            "SELECT account,email FROM account_email WHERE service IN ('gemini','ai_studio')",
        ] {
            let Ok(mut query) = db.prepare(sql) else {
                continue;
            };
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let email: Option<String> = row.get(1)?;
                let entry = all.entry(row.get(0)?).or_default();
                if email.is_some() {
                    *entry = email;
                }
            }
        }
    }
    Ok(all
        .into_iter()
        .filter(|(id, _)| session::check_account(id).is_ok())
        .map(|(id, email)| Known { id, email })
        .collect())
}
