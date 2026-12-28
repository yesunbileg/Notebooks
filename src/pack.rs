//! Immutable, verified local candidates for manual publication.
use crate::{
    build::write_atomic,
    model::{Result, sha256_hex},
    store::{Store, private_dir},
};
use serde_json::json;

pub const MAX_SOURCES: usize = 50;
pub const RESERVED_SLOTS: usize = 2;
pub const USABLE_SOURCE_LIMIT: usize = MAX_SOURCES - RESERVED_SLOTS;
const UNITS: usize = 1_000_000;
const WORDS: usize = 500_000;

pub fn run(store: &Store) -> Result<usize> {
    let dir = store.root.join(".data");
    let out = dir.join("packs");
    private_dir(&out)?;
    let mut sql = store
        .db
        .prepare("SELECT file_id,sha256 FROM part ORDER BY conversation_id,number")?;
    let mut rows = sql.query([])?;
    let mut doc = String::new();
    let mut ids = Vec::new();
    let mut manifest = Vec::new();
    let (mut n, mut w, mut total_units, mut total_words) = (0usize, 0usize, 0usize, 0usize);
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
        let text = fs_check(&dir.join("outbox").join(format!("{id}.md")), &hash)?;
        let u = text.encode_utf16().count();
        let words = text.split_whitespace().count();
        if u > UNITS || words > WORDS {
            return Err("oversize part".into());
        }
        if text.chars().any(|c| matches!(c, '\u{0000}'..='\u{0008}' | '\u{000b}'..='\u{001f}' | '\u{e000}'..='\u{f8ff}')) {
            return Err("unsupported control or binary character in part".into());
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
    if count > USABLE_SOURCE_LIMIT {
        return Err("consolidation required before reserving memory and merge slots".into());
    }
    write_atomic(
        &out.join("manifest.json"),
        &serde_json::to_vec_pretty(&json!({
            "version": 1,
            "max_sources": MAX_SOURCES,
            "reserved_slots": RESERVED_SLOTS,
            "usable_limit": USABLE_SOURCE_LIMIT,
            "total_utf16": total_units,
            "total_words": total_words,
            "needs_rollover": count >= USABLE_SOURCE_LIMIT,
            "documents": manifest
        }))?,
    )?;
    Ok(count)
}

fn fs_check(path: &std::path::Path, hash: &str) -> Result<String> {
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
    fn rejects_control_chars_and_enforces_48_usable_limit() {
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
                text: "ok\u{0000}nul".into(),
            }],
        };
        s.save(&bad).unwrap();
        assert_eq!(crate::build::run(&mut s).unwrap(), 1);
        assert!(run(&s).is_err());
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
        assert!(run(&s2).is_err());
        std::fs::remove_dir_all(&root2).unwrap();
    }
}
