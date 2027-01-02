//! Renders messages that are not in any part yet into the next chat document.

use crate::model::{Result, sha256_hex};
use crate::store::Store;
use crate::time::stamp;
use rusqlite::{Connection, OptionalExtension, params};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Largest part, in UTF-16 units. Local parts and NotebookLM notes share it.
pub const LIMIT: usize = 490_000;
fn units(s: &str) -> usize {
    s.encode_utf16().count()
}
const RULE: &str = "========================================";

pub struct Part {
    pub number: i64,
    pub text: String,
    /// Message revisions that start in this part.
    pub ids: Vec<i64>,
    /// `(message id, file id, name)` listed by this part.
    pub links: Vec<(String, String, String)>,
}

#[derive(Clone, Copy)]
pub enum Select<'a> {
    /// Messages not yet in any local part.
    Pending,
    /// Messages not yet covered by a NotebookLM source or a retired notebook, for this key.
    Unsealed(&'a str),
}

/// Renders one conversation into parts of at most `LIMIT` units. Reads only.
pub fn render(
    tx: &Connection,
    key: i64,
    select: Select<'_>,
    first: i64,
    limit: usize,
) -> Result<Vec<Part>> {
    let (service, account, native_id, title): (String, String, String, String) = tx.query_row(
        "SELECT service, account, native_id, title FROM conversation WHERE id = ?1",
        [key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut number = first;
    let (started, last): (i64, i64) = tx.query_row(
        "SELECT coalesce(min(nullif(at_ms, ?2)), ?2), coalesce(max(at_ms), ?2) FROM message WHERE conversation_id = ?1",
        params![key, i64::MIN],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut links = std::collections::BTreeMap::<String, String>::new();
    let mut link_keys = std::collections::BTreeMap::<String, Vec<(String, String)>>::new();
    let mut header_links = Vec::<(String, String)>::new();
    let mut listing = String::new();
    {
        let mut q = tx.prepare_cached(match select {
            Select::Pending => "SELECT mid,name,file_id FROM file_link WHERE cid=?1 AND part IS NULL ORDER BY mid,name,file_id",
            Select::Unsealed(_) => "SELECT mid,name,file_id FROM file_link f WHERE cid=?1 AND NOT EXISTS(SELECT 1 FROM nb_sealed s WHERE s.key=?2 AND s.kind='f' AND s.ref=json_array(f.mid,f.file_id,f.name)) ORDER BY mid,name,file_id",
        })?;
        let mut rows = match select {
            Select::Pending => q.query([key])?,
            Select::Unsealed(sealed) => q.query(params![key, sealed])?,
        };
        while let Some(row) = rows.next()? {
            let mid: String = row.get(0)?;
            let name: String = row.get(1)?;
            let file_id: String = row.get(2)?;
            let line = format!("File: {name} | ID: {file_id}");
            writeln!(listing, "{line}")?;
            if mid.is_empty() {
                header_links.push((file_id, name));
            } else {
                write!(links.entry(mid.clone()).or_default(), "\n{line}")?;
                link_keys.entry(mid).or_default().push((file_id, name));
            }
        }
    }

    // Only a verified address the site reported; unknown stays empty.
    let email: String = tx
        .query_row(
            "SELECT email FROM account_email WHERE service=? AND account=?",
            params![service, account],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();
    // The chat that started this one, when it is a subagent.
    let parent: String = tx
        .prepare_cached(
            "SELECT a.detail, coalesce((SELECT p.title FROM conversation p
                 WHERE p.service=c.service AND p.account=c.account AND p.native_id=a.detail),'')
             FROM activity a JOIN conversation c ON c.id=a.conversation_id
             WHERE a.conversation_id=?1 AND a.kind='PARENT'",
        )?
        .query_row([key], |r| {
            let (id, title): (String, String) = (r.get(0)?, r.get(1)?);
            Ok(format!("Parent chat: {title} [{id}]\n"))
        })
        .optional()?
        .unwrap_or_default();
    let header = |number: i64| {
        let suffix = if number > 1 {
            format!(" (Part {number})")
        } else {
            String::new()
        };
        // Unknown values stay empty: nothing is guessed.
        format!(
            "{RULE}\nCONVERSATION: {title}{suffix}\nConversation ID: {native_id}\n{parent}Provider: {service}\n\
         Service: {service}\nGmail: {email}\nAccount ID: {account}\nStarted: {}\nLast message: {}\n\
         Timezone: Asia/Ulaanbaatar\nFiles:\n{listing}{RULE}\n",
            stamp(started),
            stamp(last)
        )
    };
    let mut doc = header(number);
    let footer = format!("\n{RULE}\nEND CONVERSATION\n");
    let mut used = units(&doc) + units(&footer);
    let mut ids = Vec::new();
    let mut part_links = Vec::<(String, String, String)>::new();
    let mut filled = false;
    let mut parts = Vec::<Part>::new();
    let mut flush = |number: i64,
                     doc: &mut String,
                     ids: &mut Vec<i64>,
                     links: &mut Vec<(String, String, String)>| {
        doc.push_str(&footer);
        parts.push(Part {
            number,
            text: std::mem::take(doc),
            ids: std::mem::take(ids),
            links: std::mem::take(links),
        });
    };
    struct PendingMsg {
        role: String,
        at_ms: i64,
        sort_at: i64,
        seq: i64,
        model: Option<String>,
        effort: Option<String>,
        text: String,
        revision: i64,
        id: i64,
        native_id: String,
    }
    let mut messages: Vec<PendingMsg> = {
        let mut query = tx.prepare_cached(match select {
            Select::Pending => {
                "SELECT role, at_ms, seq, model, effort, text, revision, id, native_id
                 FROM message WHERE conversation_id = ?1 AND part IS NULL
                 ORDER BY seq, revision, id"
            }
            Select::Unsealed(_) => {
                "SELECT role, at_ms, seq, model, effort, text, revision, id, native_id
                 FROM message m WHERE conversation_id = ?1 AND NOT EXISTS(SELECT 1 FROM nb_sealed s
                     WHERE s.key=?2 AND s.kind='m' AND s.ref=CAST(m.id AS TEXT))
                 ORDER BY seq, revision, id"
            }
        })?;
        let args: Vec<&dyn rusqlite::ToSql> = match &select {
            Select::Pending => vec![&key],
            Select::Unsealed(sealed) => vec![&key, sealed],
        };
        query
            .query_map(args.as_slice(), |row| {
                let at_ms: i64 = row.get(1)?;
                Ok(PendingMsg {
                    role: row.get(0)?,
                    at_ms,
                    sort_at: at_ms,
                    seq: row.get(2)?,
                    model: row.get(3)?,
                    effort: row.get(4)?,
                    text: row.get(5)?,
                    revision: row.get(6)?,
                    id: row.get(7)?,
                    native_id: row.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    // O(N) neighbor timestamp fill for undated messages (replaces O(N^2) correlated subqueries).
    if messages.iter().any(|m| m.at_ms == i64::MIN) {
        let mut prev = i64::MIN;
        for m in &mut messages {
            if m.at_ms != i64::MIN {
                prev = m.at_ms;
            } else {
                m.sort_at = prev;
            }
        }
        let mut next = i64::MIN;
        for m in messages.iter_mut().rev() {
            if m.at_ms != i64::MIN {
                next = m.at_ms;
            } else if m.sort_at == i64::MIN {
                m.sort_at = next;
            }
        }
    }
    messages.sort_by_key(|m| (m.sort_at, m.seq, m.revision, m.id));
    // Attach file lines to the latest unbuilt revision of each message ID.
    let mut last_idx_by_mid = std::collections::HashMap::<String, usize>::new();
    for (i, m) in messages.iter().enumerate() {
        last_idx_by_mid.insert(m.native_id.clone(), i);
    }
    let mut branches = tx.prepare_cached("SELECT child,parent FROM branch_edge WHERE conversation_id=?1 AND parent IN (SELECT parent FROM branch_edge WHERE conversation_id=?1 GROUP BY parent HAVING count(*)>1)")?;
    let forks = branches
        .query_map([key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
    drop(branches);
    for (idx, m) in messages.into_iter().enumerate() {
        let edited = if m.revision > 1 {
            " шинэчилсэн"
        } else {
            ""
        };
        let mut label = String::new();
        write!(label, "\n[{}] {}", stamp(m.at_ms), m.role)?;
        if m.role == "AI" {
            let model = m.model.as_deref().map(str::trim).unwrap_or("");
            let effort = m.effort.as_deref().map(str::trim).unwrap_or("");
            match (model.is_empty(), effort.is_empty()) {
                (false, false) => write!(label, " (Model: {model}, Effort: {effort})")?,
                (false, true) => write!(label, " (Model: {model})")?,
                (true, false) => write!(label, " (Effort: {effort})")?,
                (true, true) => {}
            }
        }
        if let Some(parent) = forks.get(&m.native_id) {
            write!(label, " [Branch {} from {parent}]", m.native_id)?;
        }
        writeln!(label, "{edited}")?;
        // Local parts stay raw; only published notes get readable attachment lines.
        let mut body = match select {
            Select::Pending => m.text,
            Select::Unsealed(_) => crate::text::project_files(&service, m.text),
        };
        let mut msg_links = Vec::new();
        if last_idx_by_mid.get(&m.native_id) == Some(&idx)
            && let Some(lines) = links.remove(&m.native_id)
        {
            body.push_str(&lines);
            if let Some(entries) = link_keys.remove(&m.native_id) {
                for (fid, name) in entries {
                    msg_links.push((m.native_id.clone(), fid, name));
                }
            }
        }
        let mut rest = body.as_str();
        let mut remaining = units(rest);
        let mut first = true;
        loop {
            let extra = units(&label) + 1;
            if filled && used + extra + remaining > limit {
                flush(number, &mut doc, &mut ids, &mut part_links);
                number += 1;
                doc = header(number);
                used = units(&doc) + units(&footer);
            }
            let room = limit
                .checked_sub(used + extra)
                .ok_or("document metadata too large")?;
            let (piece, tail) = if remaining <= room {
                (rest, "")
            } else {
                let mut left = room;
                let end = rest
                    .char_indices()
                    .find_map(|(i, c)| {
                        if c.len_utf16() > left {
                            Some(i)
                        } else {
                            left -= c.len_utf16();
                            None
                        }
                    })
                    .ok_or("invalid split")?;
                if end == 0 {
                    return Err("no room for message".into());
                }
                rest.split_at(end)
            };
            if first {
                ids.push(m.id);
                part_links.append(&mut msg_links);
                first = false;
            }
            writeln!(doc, "{label}{piece}")?;
            filled = true;
            let n = units(piece);
            used += extra + n;
            if tail.is_empty() {
                break;
            }
            remaining -= n;
            rest = tail;
            if !label.ends_with(" (continued)\n") {
                label.pop();
                label.push_str(" (continued)\n");
            }
            flush(number, &mut doc, &mut ids, &mut part_links);
            number += 1;
            doc = header(number);
            used = units(&doc) + units(&footer);
            filled = false;
        }
    }
    if !listing.is_empty() && !filled && used > limit {
        return Err("files exceed document limit".into());
    }
    if filled || !listing.is_empty() {
        flush(number, &mut doc, &mut ids, &mut part_links);
    }
    // Header-only links, and links of messages that are already covered, belong to the first part.
    if let Some(part) = parts.first_mut() {
        for (fid, name) in header_links {
            part.links.push((String::new(), fid, name));
        }
        for (mid, entries) in link_keys {
            for (fid, name) in entries {
                part.links.push((mid.clone(), fid, name));
            }
        }
    }
    Ok(parts)
}

pub fn run(store: &mut Store) -> Result<usize> {
    let pending: Vec<i64> = store
        .db
        .prepare(
            "SELECT id FROM conversation c
             WHERE (EXISTS (SELECT 1 FROM message WHERE conversation_id = c.id AND part IS NULL) OR EXISTS(SELECT 1 FROM file_link WHERE cid=c.id AND part IS NULL))
             AND NOT EXISTS(SELECT 1 FROM web_sync_run r JOIN web_sync_item i ON i.run=r.id WHERE r.service=c.service AND r.account=c.account AND i.cid=c.native_id AND i.done=0)
             ORDER BY id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let outbox = store.root.join(".data/outbox");

    let mut built = 0;
    for key in pending {
        let tx = store.db.transaction()?;
        let first: i64 = tx.query_row(
            "SELECT coalesce(max(number), 0) + 1 FROM part WHERE conversation_id = ?1",
            [key],
            |r| r.get(0),
        )?;
        for part in render(&tx, key, Select::Pending, first, LIMIT)? {
            let sha = sha256_hex(part.text.as_bytes());
            let file_id = &sha[..12];
            let path = outbox.join(format!("{file_id}.md"));
            if path.try_exists()? {
                if fs::read(&path)? != part.text.as_bytes() {
                    return Err("outbox collision or damaged part".into());
                }
            } else {
                write_atomic(&path, part.text.as_bytes())?;
            }
            tx.execute(
                "INSERT INTO part (conversation_id,number,file_id,sha256) VALUES (?1,?2,?3,?4)",
                params![key, part.number, file_id, sha],
            )?;
            for id in &part.ids {
                if tx.execute(
                    "UPDATE message SET part=?1 WHERE id=?2 AND part IS NULL",
                    params![part.number, id],
                )? != 1
                {
                    return Err("pending message changed".into());
                }
            }
            for (mid, fid, name) in &part.links {
                tx.execute(
                    "UPDATE file_link SET part=?1 WHERE cid=?2 AND mid=?3 AND file_id=?4 AND name=?5 AND part IS NULL",
                    params![part.number, key, mid, fid, name],
                )?;
            }
            built += 1;
        }
        tx.commit()?;
    }
    Ok(built)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let fname = path
        .file_name()
        .ok_or("missing output file name")?
        .to_string_lossy();
    let temp = path.with_file_name(format!("{fname}.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temp, path)?;
    fs::File::open(path.parent().ok_or("missing output directory")?)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Conversation, Message, Role};

    #[test]
    fn file_link_records_actual_part_and_null_timestamp_stays_in_place() {
        let root = std::env::temp_dir().join(format!("nb-build-fix-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut s = Store::setup(&root).unwrap();
        let conv = Conversation {
            service: "claude",
            account: "a".into(),
            id: "c1".into(),
            title: "Split".into(),
            messages: vec![
                Message {
                    id: "m1".into(),
                    role: Role::User,
                    at_ms: 1000,
                    model: None,
                    effort: None,
                    text: "a".repeat(350_000),
                },
                Message {
                    id: "m2".into(),
                    role: Role::Ai,
                    at_ms: i64::MIN,
                    model: None,
                    effort: None,
                    text: "b".repeat(200_000),
                },
                Message {
                    id: "m3".into(),
                    role: Role::User,
                    at_ms: 3000,
                    model: None,
                    effort: None,
                    text: "tail".into(),
                },
            ],
        };
        let (cid, _) = s.save_with_id(&conv).unwrap();
        s.db.execute(
            "INSERT INTO web_file(id,sha,name,at_ms) VALUES('0123456789ab','0123456789ab','f.txt',1000)",
            [],
        )
        .unwrap();
        s.db.execute(
            "INSERT INTO file_link(cid,mid,file_id,name,part) VALUES(?,'m2','0123456789ab','f.txt',NULL)",
            [cid],
        )
        .unwrap();
        assert_eq!(run(&mut s).unwrap(), 2);
        let m2_part: i64 =
            s.db.query_row(
                "SELECT part FROM message WHERE conversation_id=? AND native_id='m2'",
                [cid],
                |r| r.get(0),
            )
            .unwrap();
        let link_part: i64 =
            s.db.query_row(
                "SELECT part FROM file_link WHERE cid=? AND mid='m2'",
                [cid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(m2_part, 2);
        assert_eq!(link_part, 2);
        let _ = fs::remove_dir_all(&root);
    }
}
