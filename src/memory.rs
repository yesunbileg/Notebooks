use crate::{
    build::write_atomic,
    model::{Result, sha256_hex},
    store::Store,
};
use rusqlite::params;
use serde_json::{Value, json};
use std::{collections::HashSet, fs, path::Path};

pub fn allowed_kinds(service: &str) -> Option<&'static [&'static str]> {
    match service {
        "claude" | "claude_duet" | "codex" => Some(&["instructions", "memory"]),
        "chatgpt" => Some(&["saved_memory", "saved_memory_legacy", "custom_instructions"]),
        "chatgpt_dots" => Some(&["dot_instructions"]),
        "chatgpt_codex" => Some(&["codex_instructions"]),
        "gemini" => Some(&["saved_info", "memory", "instructions"]),
        "ai_studio" => Some(&["memory", "instructions"]),
        _ => None,
    }
}

pub fn save(root: &Path, service: &str, v: &Value) -> Result<Value> {
    let allowed = allowed_kinds(service).ok_or("unknown memory service")?;
    let account = v["account"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("invalid account")?;

    let mut incoming: Vec<(&str, &str)> = Vec::new();
    if let Some(entries) = v.get("entries") {
        let map = entries.as_object().ok_or("unknown memory response")?;
        if map.is_empty() {
            return Err("empty memory entries".into());
        }
        for (k, val) in map {
            if !allowed.contains(&k.as_str()) {
                return Err("unknown memory type".into());
            }
            let body = val.as_str().ok_or("unknown memory response")?;
            incoming.push((k.as_str(), body));
        }
    } else {
        for &kind in allowed {
            if let Some(val) = v.get(kind) {
                let body = val.as_str().ok_or("unknown memory response")?;
                incoming.push((kind, body));
            }
        }
        if incoming.is_empty() {
            return Err("unknown memory response".into());
        }
    }

    let mut store = Store::open_writer(root)?;
    let changed = record(&mut store, service, account, &incoming)?;
    let manifest = rebuild_active(&store, root)?;
    Ok(json!({"ok":true,"revisions":changed,"parts":manifest.len()}))
}

/// A new revision per changed body; nothing is overwritten.
fn record(
    store: &mut Store,
    service: &str,
    account: &str,
    incoming: &[(&str, &str)],
) -> Result<usize> {
    let tx = store.db.transaction()?;
    let mut changed = 0;
    for &(kind, body) in incoming {
        let sha = sha256_hex(body.as_bytes());
        changed += tx.execute(
            "INSERT INTO memory_revision(service,account,kind,body,sha)
 SELECT ?1,?2,?3,?4,?5 WHERE COALESCE((SELECT sha FROM memory_revision
 WHERE service=?1 AND account=?2 AND kind=?3 ORDER BY id DESC LIMIT 1),'')<>?5",
            params![service, account, kind, body, sha],
        )?;
    }
    tx.commit()?;
    Ok(changed)
}

/// Memory read from local files with the archive already open. An empty body is only
/// recorded when it replaces earlier content.
pub fn sync_local(
    store: &mut Store,
    service: &str,
    account: &str,
    entries: &[(&str, String)],
) -> Result<()> {
    let mut incoming = Vec::new();
    for (kind, body) in entries {
        let known: bool = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_revision WHERE service=? AND account=? AND kind=?)",
            params![service, account, kind],
            |r| r.get(0),
        )?;
        if known || !body.is_empty() {
            incoming.push((*kind, body.as_str()));
        }
    }
    if record(store, service, account, &incoming)? > 0 {
        rebuild_active(store, &store.root)?;
    }
    Ok(())
}

pub fn rebuild_active(store: &Store, root: &Path) -> Result<Vec<Value>> {
    let mut q = store.db.prepare(
        "SELECT service,account,kind,body,sha FROM memory_revision
 WHERE id IN (SELECT max(id) FROM memory_revision GROUP BY service,account,kind)
 AND body<>'' ORDER BY CASE service WHEN 'claude' THEN 0 WHEN 'claude_duet' THEN 1 ELSE 2 END, service,account,kind",
    )?;
    let mut rows = q.query([])?;
    let mut seen_claude_duet = HashSet::<(String, String, String)>::new();
    let mut shared = std::collections::HashMap::new();
    let mut text = String::new();
    while let Some(row) = rows.next()? {
        let service: String = row.get(0)?;
        let account: String = row.get(1)?;
        let kind: String = row.get(2)?;
        let body: String = row.get(3)?;
        let sha: String = row.get(4)?;
        if service == "claude" || service == "claude_duet" {
            let dedup_key = (account.clone(), kind.clone(), sha);
            if !seen_claude_duet.insert(dedup_key) {
                continue;
            }
        }
        if service == "claude" && kind == "instructions" {
            shared.insert(account.clone(), format!("{body}\n\n"));
        }
        let body = if service == "claude_duet" && kind == "instructions" {
            shared
                .get(&account)
                .and_then(|s| body.strip_prefix(s))
                .unwrap_or(&body)
        } else {
            &body
        };
        text.push_str(&format!(
            "Service: {service}\nAccount ID: {account}\nType: {kind}\n{body}\n\n"
        ));
    }

    let data_dir = root.join(".data");
    let mut manifest = Vec::new();
    // Reserve space for the SHA256 marker, digest and surrounding newlines.
    const FOOTER: usize = "\nSHA256: ".len() + 64 + 1;
    for chunk in crate::pack::split_text(&text, 1_000_000 - FOOTER, 500_000 - 2) {
        let n = manifest.len() + 1;
        let title = if n == 1 {
            "NB Memory".to_owned()
        } else {
            format!("NB Memory {n}")
        };
        let hash = sha256_hex(chunk.as_bytes());
        write_atomic(&data_dir.join(format!("memory-{n}.txt")), chunk.as_bytes())?;
        manifest.push(json!({"title":title,"sha256":hash}));
    }

    // Remove stale memory-N.txt files if active memory shrank.
    let keep = manifest.len();
    for entry in fs::read_dir(&data_dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(rest) = name
            .strip_prefix("memory-")
            .and_then(|s| s.strip_suffix(".txt"))
            && let Ok(n) = rest.parse::<usize>()
            && n > keep
        {
            fs::remove_file(path)?;
        }
    }

    write_atomic(
        &data_dir.join("memory-manifest.json"),
        &serde_json::to_vec(&manifest)?,
    )?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_service_dedup_and_delete() {
        let root = std::env::temp_dir().join(format!("nb-memory-{}", std::process::id()));
        drop(Store::setup(&root).unwrap());

        let r1 = save(
            &root,
            "claude",
            &json!({"account":"acc1","instructions":"Be concise","memory":"Fact A"}),
        )
        .unwrap();
        assert_eq!(r1["revisions"], 2);
        // Replay identical -> 0 revisions
        let r2 = save(
            &root,
            "claude",
            &json!({"account":"acc1","instructions":"Be concise","memory":"Fact A"}),
        )
        .unwrap();
        assert_eq!(r2["revisions"], 0);
        // Identical claude_duet memory -> stored in history, deduplicated in active output
        save(
            &root,
            "claude_duet",
            &json!({"account":"acc1","instructions":"Be concise","memory":"Fact A"}),
        )
        .unwrap();
        let active = fs::read_to_string(root.join(".data/memory-1.txt")).unwrap();
        assert_eq!(active.matches("Fact A").count(), 1);
        // ChatGPT + Gemini entries
        save(
            &root,
            "chatgpt",
            &json!({"account":"gpt1","entries":{"saved_memory":"GPT Fact","custom_instructions":"Use Rust"}}),
        )
        .unwrap();
        save(
            &root,
            "gemini",
            &json!({"account":"gem1","entries":{"saved_info":"Gem Fact"}}),
        )
        .unwrap();
        let active2 = fs::read_to_string(root.join(".data/memory-1.txt")).unwrap();
        assert!(active2.contains("GPT Fact") && active2.contains("Gem Fact"));
        // Delete memory (empty string) removes it from active output
        save(
            &root,
            "gemini",
            &json!({"account":"gem1","entries":{"saved_info":""}}),
        )
        .unwrap();
        let active3 = fs::read_to_string(root.join(".data/memory-1.txt")).unwrap();
        assert!(!active3.contains("Gem Fact"));
        // Unknown kind rejected
        assert!(
            save(
                &root,
                "gemini",
                &json!({"account":"gem1","entries":{"bogus":"x"}})
            )
            .is_err()
        );

        fs::remove_dir_all(root).unwrap();
    }
}
