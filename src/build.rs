//! Renders messages that are not in any part yet into the next chat document.

use crate::model::{Result, sha256_hex};
use crate::store::Store;
use crate::time::stamp;
use rusqlite::params;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const LIMIT: usize = 1_000_000;
fn units(s: &str) -> usize {
    s.encode_utf16().count()
}
const RULE: &str = "========================================";

pub fn run(store: &mut Store) -> Result<usize> {
    let pending: Vec<(i64, String, String, String, String)> = store
        .db
        .prepare(
            "SELECT id, service, account, native_id, title FROM conversation c
             WHERE (EXISTS (SELECT 1 FROM message WHERE conversation_id = c.id AND part IS NULL) OR EXISTS(SELECT 1 FROM file_link WHERE cid=c.id AND part IS NULL))
             AND NOT EXISTS(SELECT 1 FROM web_sync_run r JOIN web_sync_item i ON i.run=r.id WHERE r.service=c.service AND r.account=c.account AND i.cid=c.native_id AND i.done=0)
             ORDER BY id",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let outbox = store.root.join(".data/outbox");

    let mut built = 0;
    for (key, service, account, native_id, title) in &pending {
        let tx = store.db.transaction()?;
        let mut number: i64 = tx.query_row(
            "SELECT coalesce(max(number), 0) + 1 FROM part WHERE conversation_id = ?1",
            [key],
            |r| r.get(0),
        )?;
        let (started, last): (i64, i64) = tx.query_row(
            "SELECT min(at_ms), max(at_ms) FROM message WHERE conversation_id = ?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut links = std::collections::BTreeMap::<String, String>::new();
        let mut listing = String::new();
        {
            let mut q=tx.prepare("SELECT mid,name,file_id FROM file_link WHERE cid=? AND part IS NULL ORDER BY mid,name,file_id")?;
            let mut rows = q.query([key])?;
            while let Some(row) = rows.next()? {
                let mid: String = row.get(0)?;
                let line = format!(
                    "File: {} | ID: {}",
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?
                );
                writeln!(listing, "{line}")?;
                if !mid.is_empty() {
                    write!(links.entry(mid).or_default(), "\n{line}")?;
                }
            }
        }

        let initial = number;
        let header = |number: i64| {
            let suffix = if number > 1 {
                format!(" (Part {number})")
            } else {
                String::new()
            };
            // Unknown values stay empty: nothing is guessed.
            format!(
                "{RULE}\nCONVERSATION: {title}{suffix}\nConversation ID: {native_id}\nProvider:\n\
             Service: {service}\nGmail:\nAccount ID: {account}\nStarted: {}\nLast message: {}\n\
             Timezone: Asia/Ulaanbaatar\nFiles:\n{listing}{RULE}\n",
                stamp(started),
                stamp(last)
            )
        };
        let mut doc = header(number);
        let footer = format!("\n{RULE}\nEND CONVERSATION\n");
        let mut used = units(&doc) + units(&footer);
        let mut ids = Vec::new();
        let mut filled = false;
        let flush = |number: i64, doc: &mut String, ids: &mut Vec<i64>| -> Result<()> {
            doc.push_str(&footer);
            let sha = sha256_hex(doc.as_bytes());
            let file_id = &sha[..12];
            let path = outbox.join(format!("{file_id}.md"));
            if path.try_exists()? {
                if fs::read(&path)? != doc.as_bytes() {
                    return Err("outbox collision or damaged part".into());
                }
            } else {
                write_atomic(&path, doc.as_bytes())?;
            }
            tx.execute(
                "INSERT INTO part (conversation_id,number,file_id,sha256) VALUES (?1,?2,?3,?4)",
                params![key, number, file_id, sha],
            )?;
            let mut update =
                tx.prepare_cached("UPDATE message SET part=?1 WHERE id=?2 AND part IS NULL")?;
            for id in ids.drain(..) {
                if update.execute(params![number, id])? != 1 {
                    return Err("pending message changed".into());
                }
            }
            Ok(())
        };
        {
            let mut query = tx.prepare(
                "SELECT role, at_ms, model, effort, text, revision, id, native_id FROM message
                 WHERE conversation_id = ?1 AND part IS NULL ORDER BY at_ms, seq, revision, id",
            )?;
            let mut rows = query.query([key])?;
            while let Some(row) = rows.next()? {
                let role: String = row.get(0)?;
                let edited = if row.get::<_, i64>(5)? > 1 {
                    " шинэчилсэн"
                } else {
                    ""
                };
                let mut label = String::new();
                write!(label, "\n[{}] {role}", stamp(row.get(1)?))?;
                if role == "AI" {
                    let model: Option<String> = row.get(2)?;
                    let effort: Option<String> = row.get(3)?;
                    write!(
                        label,
                        " (Model: {}, Effort: {})",
                        model.unwrap_or_default(),
                        effort.unwrap_or_default()
                    )?;
                }
                writeln!(label, "{edited}")?;
                let mut body: String = row.get(4)?;
                if let Some(lines) = links.remove(&row.get::<_, String>(7)?) {
                    body.push_str(&lines);
                }
                let mut rest = body.as_str();
                let mut remaining = units(rest);
                let mut first = true;
                loop {
                    let extra = units(&label) + 1;
                    if filled && used + extra + remaining > LIMIT {
                        flush(number, &mut doc, &mut ids)?;
                        built += 1;
                        number += 1;
                        doc = header(number);
                        used = units(&doc) + units(&footer);
                    }
                    let room = LIMIT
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
                        ids.push(row.get(6)?);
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
                    flush(number, &mut doc, &mut ids)?;
                    built += 1;
                    number += 1;
                    doc = header(number);
                    used = units(&doc) + units(&footer);
                    filled = false;
                }
            }
        }
        if !listing.is_empty() && !filled && used > LIMIT {
            return Err("files exceed document limit".into());
        }
        if filled || !listing.is_empty() {
            flush(number, &mut doc, &mut ids)?;
            built += 1;
        }
        tx.execute(
            "UPDATE file_link SET part=? WHERE cid=? AND part IS NULL",
            params![initial, key],
        )?;
        tx.commit()?;
    }
    Ok(built)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let fname = path.file_name().ok_or("missing output file name")?.to_string_lossy();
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
