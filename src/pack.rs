//! Immutable, verified local candidates for manual publication.
use crate::{
    build::write_atomic,
    model::{Result, sha256_hex},
    store::{Store, private_dir},
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const MAX_SOURCES: usize = 50;
pub const RESERVED_SLOTS: usize = 2;
pub const USABLE_SOURCE_LIMIT: usize = MAX_SOURCES - RESERVED_SLOTS;
const UNITS: usize = 1_000_000;
const WORDS: usize = 500_000;

/// Split on character boundaries, counting a continued word in each part.
pub(crate) fn split_text(text: &str, max_units: usize, max_words: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut units, mut words) = (0, 0, 0);
    let mut space = true;
    for (i, ch) in text.char_indices() {
        if units + ch.len_utf16() > max_units
            || (space && !ch.is_whitespace() && words == max_words)
        {
            parts.push(&text[start..i]);
            start = i;
            units = 0;
            words = 0;
            space = true;
        }
        units += ch.len_utf16();
        words += usize::from(space && !ch.is_whitespace());
        space = ch.is_whitespace();
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

fn part_text(store: &Store, row: &rusqlite::Row<'_>, id: &str, hash: &str) -> Result<String> {
    let dir = store.root.join(".data");
    let mut raw = fs_check(&dir.join("outbox").join(format!("{id}.md")), hash)?;
    let service: String = row.get(2)?;
    if matches!(service.as_str(), "gemini" | "ai_studio") && raw.contains("\nAttachment metadata: ")
    {
        let mut q = store.db.prepare_cached(
                "SELECT text,count(*) FROM message WHERE conversation_id=? AND part=?
                 AND instr(text,char(10)||'Attachment metadata: ')>0 GROUP BY text ORDER BY length(text) DESC",
            )?;
        let mut messages = q.query([row.get::<_, i64>(3)?, row.get::<_, i64>(4)?])?;
        while let Some(m) = messages.next()? {
            project_files(&mut raw, &service, &m.get::<_, String>(0)?, m.get(1)?)?;
        }
    }
    let text = clean(&raw);
    Ok(text)
}

pub fn run(store: &Store) -> Result<usize> {
    let dir = store.root.join(".data");
    let out = dir.join("packs");
    private_dir(&out)?;
    let mut sql = store
        .db
        .prepare("SELECT p.file_id,p.sha256,c.service,c.id,p.number FROM part p JOIN conversation c ON c.id=p.conversation_id ORDER BY p.conversation_id,p.number")?;
    let mut rows = sql.query([])?;
    let mut doc = String::new();
    let mut ids = Vec::new();
    let mut manifest = Vec::new();
    let (mut n, mut w, mut total_units, mut total_words) = (0usize, 0usize, 0usize, 0usize);
    // A pack that already has a Google Doc never changes; only the other parts are repacked.
    let mut frozen = HashSet::new();
    for entry in published(store, &out)? {
        let sha = entry["sha256"].as_str().ok_or("invalid manifest entry")?;
        fs_check(&out.join(format!("{sha}.txt")), sha)?;
        for id in entry["parts"].as_array().ok_or("invalid manifest entry")? {
            frozen.insert(id.as_str().ok_or("invalid part identity")?.to_owned());
        }
        total_units += entry["utf16"].as_u64().ok_or("invalid manifest entry")? as usize;
        total_words += entry["words"].as_u64().ok_or("invalid manifest entry")? as usize;
        manifest.push(entry);
    }
    let mut emit = |body: &str, parts: &[String]| -> Result<()> {
        let sha = sha256_hex(body.as_bytes());
        let path = out.join(format!("{sha}.txt"));
        if !path.try_exists()? {
            write_atomic(&path, body.as_bytes())?;
        }
        if fs_check(&path, &sha).is_err() {
            return Err("invalid pack".into());
        }
        let utf16 = body.encode_utf16().count();
        let words = body.split_whitespace().count();
        total_units += utf16;
        total_words += words;
        manifest.push(json!({"sha256":sha,"parts":parts,"utf16":utf16,"words":words}));
        Ok(())
    };
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let hash: String = row.get(1)?;
        if id.len() != 12 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !hash.starts_with(&id) {
            return Err("invalid part identity".into());
        }
        if frozen.contains(&id) {
            continue;
        }
        let text = part_text(store, row, &id, &hash)?;
        let u = text.encode_utf16().count();
        let words = text.split_whitespace().count();
        if u > UNITS || words > WORDS {
            return Err("oversize part".into());
        }
        let sep = if ids.is_empty() { 0 } else { 2 };
        if !ids.is_empty() && (n + sep + u > UNITS || w + words > WORDS) {
            emit(&doc, &ids)?;
            doc.clear();
            ids.clear();
            n = 0;
            w = 0;
        }
        if !ids.is_empty() {
            doc.push_str("\n\n");
            n += 2;
        }
        doc.push_str(&text);
        ids.push(id);
        n += u;
        w += words;
    }
    if !ids.is_empty() {
        emit(&doc, &ids)?;
    }
    let count = manifest.len();
    // Notebook capacity applies at publication time, never to the local archive.
    let bytes = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "max_sources": MAX_SOURCES,
        "reserved_slots": RESERVED_SLOTS,
        "usable_limit": USABLE_SOURCE_LIMIT,
        "total_utf16": total_units,
        "total_words": total_words,
        "needs_rollover": count >= USABLE_SOURCE_LIMIT,
        "documents": manifest
    }))?;
    write_atomic(&out.join("manifest.json"), &bytes)?;
    // Keep the digest outside packs so verification detects loss of the directory.
    write_atomic(
        &dir.join("pack-manifest.sha256"),
        sha256_hex(&bytes).as_bytes(),
    )?;
    Ok(count)
}

/// Match only complete archived messages. Never filter arbitrary lines of pasted text.
fn project_files(body: &mut String, service: &str, message: &str, expected: usize) -> Result<()> {
    let Some((prefix, meta)) = message.rsplit_once("\nAttachment metadata: ") else {
        return Ok(());
    };
    let Ok(files) = serde_json::from_str::<Vec<Value>>(meta) else {
        return Ok(());
    };
    let mut display = Vec::new();
    for f in files {
        match (service, f["source"].as_str(), f["status"].as_str()) {
            ("gemini", Some("gemini_generated_image"), Some("blocked_cors_reencoded")) => {
                display.push(format!(
                    "File: {} | ID: ",
                    f["name"].as_str().unwrap_or_default()
                ));
            }
            ("ai_studio", Some("ai_studio_drive_ref"), Some("blocked_drive_auth")) => {
                let id = f["id"].as_str().ok_or("missing Drive id")?;
                if !prefix.contains(&format!("[Drive image: {id}]"))
                    && !prefix.contains(&format!("[Drive file: {id}]"))
                {
                    display.push(format!("Drive ID: {id}"));
                }
            }
            _ => return Ok(()),
        }
    }
    if meta == "[]" {
        return Ok(());
    }
    if display.iter().any(|s| s.chars().any(char::is_control)) {
        return Err("invalid attachment label".into());
    }
    // Repeated messages are valid. Refuse extra matches inside pasted text.
    let positions: Vec<_> = body.match_indices(message).map(|(at, _)| at).collect();
    if positions.len() != expected {
        return Err("attachment count differs from archive".into());
    }
    let mut suffix = String::new();
    for label in display {
        suffix.push('\n');
        suffix.push_str(&label);
    }
    for at in positions.into_iter().rev() {
        body.replace_range(at + prefix.len()..at + message.len(), &suffix);
    }
    Ok(())
}

/// Published source text rejects control characters. The archive keeps the original.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // ANSI terminal sequence, for example "ESC [ 31 m".
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
                chars.next_if(|c| matches!(c, '@'..='~'));
            }
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\t' | '\n' => out.push(c),
            '\u{0}'..='\u{1f}' | '\u{e000}'..='\u{f8ff}' => {}
            _ => out.push(c),
        }
    }
    out
}

/// Entries of the current manifest that are bound to a Google Doc.
fn published(store: &Store, out: &std::path::Path) -> Result<Vec<Value>> {
    let path = out.join("manifest.json");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let manifest: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let mut query = store
        .db
        .prepare("SELECT EXISTS(SELECT 1 FROM google_doc WHERE sha=?)")?;
    let mut kept = Vec::new();
    for entry in manifest["documents"].as_array().ok_or("invalid manifest")? {
        let sha = entry["sha256"].as_str().ok_or("invalid manifest entry")?;
        if query.query_row([sha], |r| r.get::<_, bool>(0))? {
            kept.push(entry.clone());
        }
    }
    Ok(kept)
}

pub(crate) fn fs_check(path: &std::path::Path, hash: &str) -> Result<String> {
    let s = std::fs::read_to_string(path)?;
    if sha256_hex(s.as_bytes()) != hash {
        return Err("content hash mismatch".into());
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Conversation, Message, Role};

    #[test]
    fn partial_filling_and_exact_unit_boundary() {
        let root = std::env::temp_dir().join(format!("nb-pack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut s = Store::setup(&root).unwrap();
        let mut conv = Conversation {
            service: "claude",
            account: "a".into(),
            id: "c1".into(),
            title: "Small 1".into(),
            messages: vec![Message {
                id: "m1".into(),
                role: Role::User,
                at_ms: 1000,
                model: None,
                effort: None,
                text: "alpha beta".into(),
            }],
        };
        s.save(&conv).unwrap();
        conv.id = "c2".into();
        conv.title = "Small 2".into();
        conv.messages[0].text = "gamma delta".into();
        s.save(&conv).unwrap();
        assert_eq!(crate::build::run(&mut s).unwrap(), 2);
        assert_eq!(run(&s).unwrap(), 1);
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join(".data/packs/manifest.json")).unwrap())
                .unwrap();
        assert_eq!(m["version"], 1);
        assert_eq!(m["max_sources"], 50);
        assert_eq!(m["reserved_slots"], 2);
        assert_eq!(m["usable_limit"], 48);
        assert_eq!(m["documents"][0]["parts"].as_array().unwrap().len(), 2);
        assert_eq!(m["needs_rollover"], false);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cleans_control_chars_and_allows_local_overflow() {
        let root = std::env::temp_dir().join(format!("nb-pack-limits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut s = Store::setup(&root).unwrap();
        let bad = Conversation {
            service: "claude",
            account: "a".into(),
            id: "bad1".into(),
            title: "Bad".into(),
            messages: vec![Message {
                id: "m1".into(),
                role: Role::User,
                at_ms: 1000,
                model: None,
                effort: None,
                text: "ok\u{0000}nul\r\n\u{1b}[31mred\u{1b}[0m".into(),
            }],
        };
        s.save(&bad).unwrap();
        assert_eq!(crate::build::run(&mut s).unwrap(), 1);
        assert_eq!(run(&s).unwrap(), 1);
        let pack = std::fs::read_dir(root.join(".data/packs"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "txt"))
            .unwrap();
        assert!(
            std::fs::read_to_string(pack)
                .unwrap()
                .contains("oknul\nred\n")
        );
        std::fs::remove_dir_all(&root).unwrap();

        let root2 = std::env::temp_dir().join(format!("nb-pack-49-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root2);
        let mut s2 = Store::setup(&root2).unwrap();
        let chunk = "x".repeat(600_000);
        for i in 0..49 {
            let conv = Conversation {
                service: "claude",
                account: "a".into(),
                id: format!("c{i:02}"),
                title: format!("Conv {i}"),
                messages: vec![Message {
                    id: format!("m{i}"),
                    role: Role::User,
                    at_ms: 1000 + i as i64,
                    model: None,
                    effort: None,
                    text: chunk.clone(),
                }],
            };
            s2.save(&conv).unwrap();
        }
        assert_eq!(crate::build::run(&mut s2).unwrap(), 49);
        assert_eq!(run(&s2).unwrap(), 49);
        std::fs::remove_dir_all(&root2).unwrap();
    }

    #[test]
    fn published_pack_survives_later_messages() {
        let root = std::env::temp_dir().join(format!("nb-pack-frozen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut s = Store::setup(&root).unwrap();
        let message = |id: &str, at_ms| Message {
            id: id.into(),
            role: Role::User,
            at_ms,
            model: None,
            effort: None,
            text: id.into(),
        };
        let mut conv = Conversation {
            service: "claude",
            account: "a".into(),
            id: "c1".into(),
            title: "t".into(),
            messages: vec![message("first", 1000)],
        };
        let shas = || -> Vec<String> {
            let bytes = std::fs::read(root.join(".data/packs/manifest.json")).unwrap();
            let manifest: Value = serde_json::from_slice(&bytes).unwrap();
            let docs = manifest["documents"].as_array().unwrap();
            docs.iter()
                .map(|d| d["sha256"].as_str().unwrap().to_owned())
                .collect()
        };
        s.save(&conv).unwrap();
        crate::build::run(&mut s).unwrap();
        run(&s).unwrap();
        let old = shas();
        s.db.execute(
            "INSERT INTO google_doc(sha, document_id) VALUES(?, 'doc-1')",
            [&old[0]],
        )
        .unwrap();
        conv.messages.push(message("second", 2000));
        s.save(&conv).unwrap();
        crate::build::run(&mut s).unwrap();
        assert_eq!(run(&s).unwrap(), 2);
        assert_eq!(shas()[0], old[0]);
        assert_eq!(run(&s).unwrap(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// Local dry run. No remote state is inferred from a plan.
pub fn notes_plan(store: &Store) -> Result<()> {
    let mut q=store.db.prepare("SELECT p.file_id,p.sha256,c.service,c.id,p.number,c.account,c.native_id FROM part p JOIN conversation c ON c.id=p.conversation_id ORDER BY c.id,p.number")?;
    let mut rows = q.query([])?;
    let mut chat = String::new();
    let mut key = String::new();
    let mut notes = Vec::new();
    let mut sources = Vec::new();
    let mut merged = String::new();
    let mut words = 0;
    let mut chats = 0;
    let mut flush = |key: &str, chat: &str| {
        if chat.is_empty() {
            return;
        }
        chats += 1;
        for (i, t) in split_text(chat, 499_999, usize::MAX).iter().enumerate() {
            if notes.len() < 500 {
                notes.push(json!({"chat":key,"part":i+1,"sha256":sha256_hex(t.as_bytes()),"utf16":t.encode_utf16().count()}));
            } else {
                for piece in split_text(t, usize::MAX, 490_000) {
                    let n = piece.split_whitespace().count();
                    if words + n > 490_000 {
                        sources.push(json!({"sha256":sha256_hex(merged.as_bytes()),"words":words}));
                        merged.clear();
                        words = 0;
                    }
                    if !merged.is_empty() {
                        merged.push_str("\n\n");
                    }
                    merged.push_str(piece);
                    words += n;
                }
            }
        }
    };
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let hash: String = row.get(1)?;
        if id.len() != 12 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || !hash.starts_with(&id) {
            return Err("invalid part identity".into());
        }
        let k = sha256_hex(&serde_json::to_vec(&(
            row.get::<_, String>(2)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
        ))?);
        if k != key {
            flush(&key, &chat);
            chat.clear();
            key = k;
        }
        if !chat.is_empty() {
            chat.push_str("\n\n");
        }
        chat.push_str(&part_text(store, row, &id, &hash)?);
    }
    flush(&key, &chat);
    if !merged.is_empty() {
        sources.push(json!({"sha256":sha256_hex(merged.as_bytes()),"words":words}));
    }
    println!(
        "{}",
        json!({"dry_run":true,"chats":chats,"notes":notes,"sources":sources,"overflow":sources.len()>50})
    );
    Ok(())
}
#[test]
fn strict_note_boundary() {
    let s = "a".repeat(499998) + "😀";
    let parts = split_text(&s, 499999, usize::MAX);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts.concat(), s);
    assert_eq!(split_text(&"a".repeat(499999), 499999, usize::MAX).len(), 1);
}
