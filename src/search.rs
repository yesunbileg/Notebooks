//! Full-text search over the newest revision of every message.
//!
//! Words of three or more characters use the FTS5 trigram index, which matches any
//! substring and folds case for every script (Cyrillic included). Shorter words cannot
//! be indexed by trigrams and are checked in Rust.

use crate::model::Result;
use rusqlite::{Connection, OpenFlags, params_from_iter};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub service: String,
    pub account: String,
    pub native_id: String,
    pub title: String,
    pub snippet: String,
}

/// A connection that takes no writer lock, safe to use while a sync is running.
pub fn open(root: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        root.join(".data/archive.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    Ok(db)
}

/// Chats with one message, or a title, that holds every word of `query`.
/// Newest first, one hit per chat.
pub fn find(db: &Connection, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let indexed: Vec<String> = words
        .iter()
        .filter(|w| w.chars().count() >= 3)
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    let holds = |text: &str| words.iter().all(|w| text.contains(w.as_str()));

    const NEWEST: &str = "m.revision=(SELECT max(revision) FROM message
        WHERE conversation_id=m.conversation_id AND native_id=m.native_id)";
    let sql = if indexed.is_empty() {
        format!(
            "SELECT m.conversation_id,m.text FROM message m WHERE {NEWEST} ORDER BY m.at_ms DESC"
        )
    } else {
        format!(
            "SELECT m.conversation_id,m.text FROM message_fts f JOIN message m ON m.id=f.rowid
             WHERE message_fts MATCH ?1 AND {NEWEST} ORDER BY m.at_ms DESC"
        )
    };
    let mut chat =
        db.prepare("SELECT service,account,native_id,title FROM conversation WHERE id=?1")?;
    let mut hit = |id: i64, snippet: String| {
        chat.query_row([id], |r| {
            Ok(Hit {
                service: r.get(0)?,
                account: r.get(1)?,
                native_id: r.get(2)?,
                title: r.get(3)?,
                snippet,
            })
        })
    };

    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let mut titles = db.prepare("SELECT id,title FROM conversation ORDER BY id DESC")?;
    let mut rows = titles.query([])?;
    while let Some(row) = rows.next()? {
        if out.len() == limit {
            return Ok(out);
        }
        if holds(&row.get::<_, String>(1)?.to_lowercase()) {
            let id = row.get(0)?;
            seen.insert(id);
            out.push(hit(id, String::new())?);
        }
    }

    let mut messages = db.prepare(&sql)?;
    let args = (!indexed.is_empty()).then(|| indexed.join(" "));
    let mut rows = messages.query(params_from_iter(args.iter()))?;
    while out.len() < limit {
        let Some(row) = rows.next()? else { break };
        let id: i64 = row.get(0)?;
        if seen.contains(&id) {
            continue;
        }
        let text: String = row.get(1)?;
        let lower = text.to_lowercase();
        if holds(&lower) {
            seen.insert(id);
            out.push(hit(id, snippet(&text, &lower, &words[0]))?);
        }
    }
    Ok(out)
}

/// One line of context around the first place `word` occurs.
fn snippet(text: &str, lower: &str, word: &str) -> String {
    let at = lower
        .find(word)
        .map_or(0, |byte| lower[..byte].chars().count());
    text.chars()
        .skip(at.saturating_sub(40))
        .take(120)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Conversation, Message, Role};
    use crate::store::Store;

    #[test]
    fn finds_mongolian_substrings_in_the_newest_revision_only() {
        let root = std::env::temp_dir().join(format!("nb-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut store = Store::setup(&root).unwrap();
        let chat = |text: &str| Conversation {
            service: "codex",
            account: "local".into(),
            id: "c".into(),
            title: "Гарчиг".into(),
            messages: vec![Message {
                id: "m".into(),
                role: Role::User,
                at_ms: 1,
                model: None,
                effort: None,
                text: text.into(),
            }],
        };
        store.save(&chat("Хуучин бичвэр")).unwrap();
        store
            .save(&chat("ӨНӨӨДӨР Phase 7 миграцыг шийдвэрлэ"))
            .unwrap();
        let db = open(&root).unwrap();
        let count = |q: &str| find(&db, q, 10).unwrap().len();
        // Case folds for Cyrillic, any substring matches, words are combined.
        assert_eq!(count("өнөөдөр миграц"), 1);
        assert_eq!(count("7 шийд"), 1);
        assert_eq!(count("гарч"), 1);
        assert_eq!(count("хуучин"), 0);
        assert_eq!(count("\"миграц"), 0);
        assert!(
            find(&db, "грацы", 10).unwrap()[0]
                .snippet
                .contains("миграцыг")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
