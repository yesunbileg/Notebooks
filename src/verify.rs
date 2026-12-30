//! Compares the database with every file it names. Reads only.

use crate::model::{Result, sha256_hex};
use crate::{files, store::Store};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

/// `None` when the file holds exactly the recorded content.
fn check(path: &Path, sha: &str) -> Option<String> {
    let digest = || -> std::io::Result<String> {
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    };
    match digest() {
        Ok(actual) if actual == sha => None,
        Ok(_) => Some(format!("changed: {}", path.display())),
        Err(e) => Some(format!("unreadable: {}: {e}", path.display())),
    }
}

/// Manifest entries that name `<file>` with a `sha256`.
fn manifest(
    path: &Path,
    required: bool,
    list: fn(&Value) -> &Value,
    file: impl Fn(usize, &str) -> String,
    problems: &mut Vec<String>,
) -> Result<usize> {
    if !path.try_exists()? {
        if required {
            problems.push(format!("missing manifest: {}", path.display()));
        }
        return Ok(0);
    }
    let json: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let entries = list(&json).as_array().ok_or("invalid manifest")?;
    let dir = path.parent().ok_or("missing manifest folder")?;
    for (i, entry) in entries.iter().enumerate() {
        let sha = entry["sha256"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("invalid manifest digest")?;
        problems.extend(check(&dir.join(file(i, sha)), sha));
    }
    Ok(entries.len())
}

/// Prints every problem and returns how many there are.
pub fn run(store: &Store) -> Result<usize> {
    let data = store.root.join(".data");
    let mut problems = Vec::new();
    let db = &store.db;

    for row in db
        .prepare("PRAGMA integrity_check")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        let row = row?;
        if row != "ok" {
            problems.push(format!("database: {row}"));
        }
    }
    let mut query = db.prepare("PRAGMA foreign_key_check")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        problems.push(format!(
            "database: broken link in {}",
            row.get::<_, String>(0)?
        ));
    }

    let mut messages = 0usize;
    let mut query = db.prepare("SELECT id, role, text, sha256 FROM message")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let text = format!("{}\0{}", row.get::<_, String>(1)?, row.get::<_, String>(2)?);
        if sha256_hex(text.as_bytes()) != row.get::<_, String>(3)? {
            problems.push(format!(
                "database: message {} changed",
                row.get::<_, i64>(0)?
            ));
        }
        messages += 1;
    }

    let mut parts = 0usize;
    let mut query = db.prepare("SELECT file_id, sha256 FROM part")?;
    let mut rows = query.query(params![])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let path = data.join("outbox").join(format!("{id}.md"));
        problems.extend(check(&path, &row.get::<_, String>(1)?));
        parts += 1;
    }

    let mut attachments = 0usize;
    let mut query = db.prepare("SELECT id, sha, name, at_ms FROM web_file")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let (month, leaf) = files::leaf(&row.get::<_, String>(2)?, &id, row.get(3)?)?;
        let path = store.root.join("Files").join(month).join(leaf);
        problems.extend(check(&path, &row.get::<_, String>(1)?));
        attachments += 1;
    }

    // Build can precede the first pack. Only packing creates the packs directory.
    let receipt = data.join("pack-manifest.sha256");
    let pack_path = data.join("packs/manifest.json");
    let tracked = receipt.try_exists()?;
    if tracked && pack_path.try_exists()? {
        problems.extend(check(&pack_path, std::fs::read_to_string(&receipt)?.trim()));
    }
    let packed = tracked
        || data.join("packs").try_exists()?
        || db.query_row("SELECT EXISTS(SELECT 1 FROM google_doc)", [], |r| {
            r.get::<_, bool>(0)
        })?;
    let has_memory = data.join("memory-1.txt").try_exists()?
        || db.query_row("SELECT EXISTS(SELECT 1 FROM memory_revision)", [], |r| {
            r.get::<_, bool>(0)
        })?;
    let packs = manifest(
        &pack_path,
        packed,
        |v| &v["documents"],
        |_, sha| format!("{sha}.txt"),
        &mut problems,
    )?;
    let memory = manifest(
        &data.join("memory-manifest.json"),
        has_memory,
        |v| v,
        |i, _| format!("memory-{}.txt", i + 1),
        &mut problems,
    )?;

    for problem in &problems {
        eprintln!("Problem: {problem}");
    }
    println!(
        "Checked: {messages} messages, {parts} parts, {attachments} files, {packs} packs, {memory} memory parts. Problems: {}",
        problems.len()
    );
    Ok(problems.len())
}
