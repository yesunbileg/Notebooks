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
    // A publication releases the writer lock while it talks to NotebookLM.
    ["lock", "publish.lock"].iter().any(|name| {
        std::fs::File::open(root.join(".data").join(name))
            .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
    })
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

/// One `(service, account)` of the archive.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Tally {
    pub service: String,
    pub account: String,
    pub chats: i64,
    /// Chats not in a local part yet, plus chats a web sync has listed but not fetched.
    pub pending: i64,
    pub email: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Title {
    pub service: String,
    pub account: String,
    pub title: String,
}

/// What the app shows beyond the totals of [`Overview`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Archive {
    pub tallies: Vec<Tally>,
    pub parts: i64,
    pub files: i64,
    /// "Summ of …" notebooks made by rollovers.
    pub summaries: i64,
    /// Newest first.
    pub titles: Vec<Title>,
}

/// Calls `row` for each result. A table that an older archive lacks yields nothing.
fn each(db: &Connection, sql: &str, mut row: impl FnMut(&rusqlite::Row) -> rusqlite::Result<()>) {
    let Ok(mut query) = db.prepare(sql) else {
        return;
    };
    let Ok(mut rows) = query.query([]) else {
        return;
    };
    while let Ok(Some(r)) = rows.next() {
        if row(r).is_err() {
            return;
        }
    }
}

pub fn archive(root: &Path) -> Archive {
    let Some(db) = open(root) else {
        return Archive::default();
    };
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    let mut tallies: BTreeMap<(String, String), Tally> = BTreeMap::new();
    let mut tally = |service: String, account: String, set: &dyn Fn(&mut Tally)| {
        let entry = tallies
            .entry((service.clone(), account.clone()))
            .or_insert_with(|| Tally {
                service,
                account,
                ..Default::default()
            });
        set(entry);
    };
    each(
        &db,
        "SELECT service,account,count(*) FROM conversation GROUP BY 1,2",
        |r| {
            let n = r.get(2)?;
            tally(r.get(0)?, r.get(1)?, &|t| t.chats = n);
            Ok(())
        },
    );
    // UNION counts a chat once even when both conditions hold.
    const UNBUILT: &str = "SELECT c.service,c.account,c.native_id FROM conversation c
        WHERE c.id IN (SELECT conversation_id FROM message WHERE part IS NULL)";
    const UNFETCHED: &str = "SELECT r.service,r.account,i.cid FROM web_sync_item i
        JOIN web_sync_run r ON r.id=i.run WHERE i.done=0";
    each(
        &db,
        &format!("SELECT service,account,count(*) FROM ({UNBUILT} UNION {UNFETCHED}) GROUP BY 1,2"),
        |r| {
            let n = r.get(2)?;
            tally(r.get(0)?, r.get(1)?, &|t| t.pending = n);
            Ok(())
        },
    );
    each(
        &db,
        "SELECT service,account,email FROM account_email",
        |r| {
            let email: String = r.get(2)?;
            tally(r.get(0)?, r.get(1)?, &|t| t.email = Some(email.clone()));
            Ok(())
        },
    );
    let mut titles = Vec::new();
    each(
        &db,
        "SELECT service,account,title FROM conversation ORDER BY id DESC",
        |r| {
            titles.push(Title {
                service: r.get(0)?,
                account: r.get(1)?,
                title: r.get(2)?,
            });
            Ok(())
        },
    );
    Archive {
        tallies: tallies.into_values().collect(),
        parts: count("SELECT count(*) FROM part"),
        files: count("SELECT count(*) FROM web_file"),
        summaries: count("SELECT count(*) FROM nb_notebook WHERE title LIKE 'Summ of %'"),
        titles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Conversation, Message, Role};
    use crate::store::Store;

    #[test]
    fn tallies_count_chats_and_pending_work_per_account() {
        let root = std::env::temp_dir().join(format!("nb-tally-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(archive(&root), Archive::default());
        let mut store = Store::setup(&root).unwrap();
        store
            .save(&Conversation {
                service: "claude",
                account: "a".into(),
                id: "1".into(),
                title: "Hello".into(),
                messages: vec![Message {
                    id: "m".into(),
                    role: Role::User,
                    at_ms: 0,
                    model: None,
                    effort: None,
                    text: "hi".into(),
                }],
            })
            .unwrap();
        // One listed chat is already stored (counted once), one is not fetched yet.
        store
            .db
            .execute_batch(
                "INSERT INTO account_email VALUES('claude','a','a@example.com');
                 INSERT INTO web_sync_run(id,service,account) VALUES(1,'claude','a');
                 INSERT INTO web_sync_item VALUES(1,0,'1','\"1\"',0),(1,1,'2','\"2\"',0);",
            )
            .unwrap();
        let seen = archive(&root);
        assert_eq!(
            seen.tallies,
            [Tally {
                service: "claude".into(),
                account: "a".into(),
                chats: 1,
                pending: 2,
                email: Some("a@example.com".into()),
            }]
        );
        assert_eq!(seen.titles[0].title, "Hello");
        crate::build::run(&mut store).unwrap();
        // The unfinished web run still holds both back.
        assert_eq!(archive(&root).tallies[0].pending, 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
