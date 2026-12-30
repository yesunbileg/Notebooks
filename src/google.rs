//! Local publication receipts. Network calls are made only through the signed-in web client.
use crate::{
    model::{Result, sha256_hex},
    store::Store,
    web::field,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control)
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_doc_id(id: &str) -> bool {
    (20..=150).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

/// Unfinished chats are left out of the build, so they do not block the finished ones.
fn check_archive_ready(s: &Store) -> Result<()> {
    if s.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation c
             WHERE (EXISTS(SELECT 1 FROM message WHERE conversation_id=c.id AND part IS NULL)
                 OR EXISTS(SELECT 1 FROM file_link WHERE cid=c.id AND part IS NULL))
             AND NOT EXISTS(SELECT 1 FROM web_sync_run r JOIN web_sync_item i ON i.run=r.id
                 WHERE r.service=c.service AND r.account=c.account AND i.cid=c.native_id AND i.done=0))",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Err("archive not fully prepared".into());
    }
    Ok(())
}
fn verify_pack_file(dir: &Path, hash: &str) -> Result<String> {
    if !valid_hash(hash) {
        return Err("invalid hash".into());
    }
    let text = std::fs::read_to_string(dir.join(format!("{hash}.txt")))?;
    if sha256_hex(text.as_bytes()) != hash
        || text.encode_utf16().count() > 1_000_000
        || text.split_whitespace().count() > 500_000
    {
        return Err("pack integrity mismatch".into());
    }
    Ok(text)
}

fn load_pack(root: &Path, hash: &str) -> Result<String> {
    if !valid_hash(hash) {
        return Err("invalid hash".into());
    }
    let dir = root.join(".data/packs");
    let m: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
    if m["version"] != 1 {
        return Err("unsupported manifest version".into());
    }
    if !m["documents"]
        .as_array()
        .ok_or("invalid manifest")?
        .iter()
        .any(|v| v["sha256"] == hash)
    {
        return Err("pack not current".into());
    }
    verify_pack_file(&dir, hash)
}

const NOTEBOOK_STATUS: &str = ".data/notebook-status.json";

/// The fill level recorded by the last publication; `null` until one has run.
pub fn notebook_status(root: &Path) -> Result<Value> {
    let mut status = match std::fs::read(root.join(NOTEBOOK_STATUS)) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"sourceCount":null}),
        Err(e) => return Err(e.into()),
    };
    status["ok"] = json!(true);
    Ok(status)
}

pub fn handle(root: &Path, v: &Value) -> Result<Value> {
    let account = field(v, "account")?;
    if account.len() != 21 || !account.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid Google account".into());
    }
    let op = field(v, "op")?;
    if op == "google-session-store" {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let cookies = field(v, "cookies")?;
        if cookies.is_empty()
            || cookies.len() > 65536
            || cookies.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n')
        {
            return Err("invalid session payload".into());
        }
        let mut child = Command::new("secret-tool")
            .args([
                "store",
                "--label=Notebooks Google Session",
                "service",
                "notebooks-google",
                "account",
                account,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "secret-tool unavailable")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(cookies.as_bytes())
                .map_err(|_| "secret-tool write failed")?;
        }
        let status = child.wait().map_err(|_| "secret-tool wait failed")?;
        if !status.success() {
            return Err("secret-tool store failed".into());
        }
        return Ok(json!({"ok":true,"account":account,"stored":true}));
    }
    // Separate publication queue lock for Google Docs / NotebookLM mutations.
    // Strict lock order: publish.lock -> .data/lock (no deadlock, no sourceCount race).
    let _pub_lock = if op != "google-receipts" && op != "google-preflight" {
        Some(Store::acquire_lock_wait(
            &root.join(".data/publish.lock"),
            std::time::Duration::from_secs(60),
        )?)
    } else {
        None
    };
    let mut s = Store::open_writer(root)?;

    if op == "google-notebook-status" {
        let notebook_id = field(v, "notebook_id")?;
        let title = v["title"].as_str().unwrap_or_default();
        let count = v["source_count"]
            .as_u64()
            .filter(|n| *n <= 1000)
            .ok_or("invalid source_count")?;
        if !valid_id(notebook_id) || title.len() > 1000 {
            return Err("invalid notebook status".into());
        }
        let bound: String =
            s.db.query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })?;
        if bound != account {
            return Err("Google account mismatch".into());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        crate::build::write_atomic(
            &root.join(NOTEBOOK_STATUS),
            &serde_json::to_vec(&json!({
                "notebookId":notebook_id,"title":title,"sourceCount":count,"updatedAt":now
            }))?,
        )?;
        return Ok(json!({"ok":true}));
    }

    if op == "google-preflight" {
        check_archive_ready(&s)?;
        let tx = s.db.transaction()?;
        let bound: Option<String> = tx
            .query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(ref b) = bound
            && b != account
        {
            return Err("Google account mismatch".into());
        }
        let dir = root.join(".data/packs");
        let m: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
        if m["version"] != 1 {
            return Err("unsupported manifest version".into());
        }
        let docs = m["documents"].as_array().ok_or("invalid manifest")?;
        let mut seen = std::collections::HashSet::new();
        for entry in docs {
            let h = entry["sha256"].as_str().ok_or("invalid manifest entry")?;
            if !valid_hash(h) {
                return Err("invalid hash".into());
            }
            if !seen.insert(h.to_owned()) {
                return Err("duplicate pack hash in manifest".into());
            }
        }
        let target_sha = v.get("sha256").and_then(|x| x.as_str());
        let target_doc_id = v.get("document_id").and_then(|x| x.as_str());
        if target_doc_id.is_some() && target_sha.is_none() {
            return Err("sha256 required with document_id".into());
        }
        let mut checked = 0usize;
        if let Some(sha) = target_sha {
            if !seen.contains(sha) {
                return Err("pack not current".into());
            }
            verify_pack_file(&dir, sha)?;
            checked = 1;
            if let Some(doc_id) = target_doc_id {
                if !valid_doc_id(doc_id) {
                    return Err("invalid document ID".into());
                }
                let prior_doc: Option<String> = tx
                    .query_row(
                        "SELECT document_id FROM google_doc WHERE sha=?",
                        [sha],
                        |r| r.get(0),
                    )
                    .optional()?;
                if prior_doc.as_deref().is_some_and(|old| old != doc_id) {
                    return Err("pack already bound".into());
                }
                let prior_sha: Option<String> = tx
                    .query_row(
                        "SELECT sha FROM google_doc WHERE document_id=?",
                        [doc_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if prior_sha.as_deref().is_some_and(|old| old != sha) {
                    return Err("document already bound to another pack".into());
                }
            }
        } else {
            for entry in docs {
                let h = entry["sha256"].as_str().ok_or("invalid manifest entry")?;
                verify_pack_file(&dir, h)?;
                checked += 1;
            }
        }
        tx.commit()?;
        return Ok(json!({"ok":true,"ready":true,"account":account,"checked":checked}));
    }

    if op == "google-receipts" {
        let tx = s.db.transaction()?;
        let bound: Option<String> = tx
            .query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(ref b) = bound
            && b != account
        {
            return Err("Google account mismatch".into());
        }
        let mut docs = serde_json::Map::new();
        {
            let mut q = tx.prepare("SELECT sha,document_id,verified,revision FROM google_doc")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let sha: String = r.get(0)?;
                docs.insert(
                    sha,
                    json!({
                        "document_id": r.get::<_, String>(1)?,
                        "verified": r.get::<_, bool>(2)?,
                        "revision": r.get::<_, Option<i64>>(3)?
                    }),
                );
            }
        }
        let mut sources = serde_json::Map::new();
        {
            let mut q = tx
                .prepare("SELECT sha,notebook_id,source_id,verified FROM google_notebook_source")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let sha: String = r.get(0)?;
                let nb: String = r.get(1)?;
                sources.insert(
                    format!("{nb}:{sha}"),
                    json!({
                        "sha256": sha,
                        "notebook_id": nb,
                        "source_id": r.get::<_, String>(2)?,
                        "verified": r.get::<_, bool>(3)?
                    }),
                );
            }
        }
        let mut rollovers = serde_json::Map::new();
        {
            let mut q = tx.prepare(
                "SELECT old_notebook_id,new_notebook_id,old_title,coverage_sha,source_count,parts_json,verified FROM google_summ_rollover",
            )?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let old_nb: String = r.get(0)?;
                let parts_str: String = r.get(5)?;
                let parts: Value = serde_json::from_str(&parts_str).unwrap_or(json!([]));
                rollovers.insert(
                    old_nb,
                    json!({
                        "new_notebook_id": r.get::<_, String>(1)?,
                        "old_title": r.get::<_, String>(2)?,
                        "coverage_sha": r.get::<_, String>(3)?,
                        "source_count": r.get::<_, i64>(4)?,
                        "parts": parts,
                        "verified": r.get::<_, bool>(6)?
                    }),
                );
            }
        }
        tx.commit()?;
        return Ok(
            json!({"ok":true,"account":account,"docs":docs,"sources":sources,"rollovers":rollovers}),
        );
    }

    if op == "google-rollover-verified" {
        let old_nb = field(v, "old_notebook_id")?;
        let new_nb = field(v, "new_notebook_id")?;
        let old_title = field(v, "old_title")?;
        let coverage_sha = field(v, "coverage_sha")?;
        let source_count = v["source_count"]
            .as_i64()
            .filter(|n| *n > 0)
            .ok_or("invalid source_count")?;
        let parts = v["parts"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or("missing parts")?;
        if !valid_id(old_nb) || !valid_id(new_nb) || old_nb == new_nb || !valid_hash(coverage_sha) {
            return Err("invalid rollover receipt".into());
        }
        for p in parts {
            let title_ok = p["title"].as_str().is_some_and(|t| !t.trim().is_empty());
            let sid_ok = p["sourceId"].as_str().is_some_and(valid_id);
            let sha_ok = p["sha256"].as_str().is_some_and(valid_hash);
            if !title_ok || !sid_ok || !sha_ok {
                return Err("invalid rollover part entry".into());
            }
        }
        let tx = s.db.transaction()?;
        tx.execute(
            "INSERT INTO google_account VALUES(1,?) ON CONFLICT DO NOTHING",
            [account],
        )?;
        let bound: String =
            tx.query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })?;
        if bound != account {
            return Err("Google account mismatch".into());
        }
        let prior_ro: Option<(String, bool)> = tx
            .query_row(
                "SELECT new_notebook_id,verified FROM google_summ_rollover WHERE old_notebook_id=?",
                [old_nb],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((ref existing_new, true)) = prior_ro
            && existing_new != new_nb
        {
            return Err("rollover already bound to another notebook".into());
        }
        tx.execute(
            "INSERT INTO google_summ_rollover(old_notebook_id,new_notebook_id,old_title,coverage_sha,source_count,parts_json,verified)
             VALUES(?1,?2,?3,?4,?5,?6,1)
             ON CONFLICT(old_notebook_id) DO UPDATE SET new_notebook_id=excluded.new_notebook_id,old_title=excluded.old_title,coverage_sha=excluded.coverage_sha,source_count=excluded.source_count,parts_json=excluded.parts_json,verified=1",
            params![old_nb, new_nb, old_title, coverage_sha, source_count, serde_json::to_string(parts)?],
        )?;
        tx.commit()?;
        return Ok(
            json!({"ok":true,"verified":true,"old_notebook_id":old_nb,"new_notebook_id":new_nb}),
        );
    }

    if op == "google-source-compacted" {
        let notebook_id = field(v, "notebook_id")?;
        let new_source_id = field(v, "new_source_id")?;
        if !valid_id(notebook_id) || !valid_id(new_source_id) {
            return Err("invalid compaction identifiers".into());
        }
        let old_ids = v["old_source_ids"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or("missing old_source_ids")?;
        let tx = s.db.transaction()?;
        let bound: String =
            tx.query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })?;
        if bound != account {
            return Err("Google account mismatch".into());
        }
        let mut updated = 0usize;
        for item in old_ids {
            let old_id = item
                .as_str()
                .filter(|x| valid_id(x))
                .ok_or("invalid old source id")?;
            updated += tx.execute(
                "UPDATE google_notebook_source SET source_id=?1,verified=1 WHERE notebook_id=?2 AND source_id=?3",
                params![new_source_id, notebook_id, old_id],
            )?;
        }
        tx.commit()?;
        return Ok(
            json!({"ok":true,"updated":updated,"notebook_id":notebook_id,"new_source_id":new_source_id}),
        );
    }

    let hash = field(v, "sha256")?;
    if op == "google-source-verified" {
        let notebook_id = field(v, "notebook_id")?;
        let source_id = field(v, "source_id")?;
        if !valid_hash(hash) || !valid_id(notebook_id) || !valid_id(source_id) {
            return Err("invalid source receipt".into());
        }
        let tx = s.db.transaction()?;
        let bound: String =
            tx.query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
                r.get(0)
            })?;
        if bound != account {
            return Err("Google account mismatch".into());
        }
        tx.execute(
            "INSERT INTO google_notebook_source(sha,notebook_id,source_id,verified) VALUES(?,?,?,1)
             ON CONFLICT(sha,notebook_id) DO UPDATE SET source_id=excluded.source_id,verified=1",
            params![hash, notebook_id, source_id],
        )?;
        tx.commit()?;
        return Ok(
            json!({"ok":true,"verified":true,"notebook_id":notebook_id,"source_id":source_id}),
        );
    }

    let id = field(v, "document_id")?;
    if !valid_doc_id(id) {
        return Err("invalid document ID".into());
    }
    check_archive_ready(&s)?;
    let text = load_pack(root, hash)?;
    let tx = s.db.transaction()?;
    tx.execute(
        "INSERT INTO google_account VALUES(1,?) ON CONFLICT DO NOTHING",
        [account],
    )?;
    if tx.query_row("SELECT account FROM google_account WHERE slot=1", [], |r| {
        r.get::<_, String>(0)
    })? != account
    {
        return Err("Google account mismatch".into());
    }
    let prior: Option<(String, bool)> = tx
        .query_row(
            "SELECT document_id,verified FROM google_doc WHERE sha=?",
            [hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if prior.as_ref().is_some_and(|(old, _)| old != id) {
        return Err("pack already bound".into());
    }
    let prior_sha: Option<String> = tx
        .query_row(
            "SELECT sha FROM google_doc WHERE document_id=?",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if prior_sha.as_deref().is_some_and(|old| old != hash) {
        return Err("document already bound to another pack".into());
    }
    let result = match op {
        "google-plan" => {
            tx.execute(
                "INSERT INTO google_doc(sha,document_id) VALUES(?,?) ON CONFLICT(sha) DO NOTHING",
                params![hash, id],
            )?;
            json!({"ok":true,"account":account,"document_id":id,"sha256":hash,"text":text,"verified":prior.is_some_and(|(_,b)|b)})
        }
        "google-verified" => {
            if prior.is_none() || v["content"].as_str() != Some(&text) {
                return Err("read-back mismatch".into());
            }
            let revision = v["revision"]
                .as_i64()
                .filter(|i| *i >= 0)
                .ok_or("invalid revision")?;
            if tx.execute(
                "UPDATE google_doc SET verified=1,revision=? WHERE sha=? AND document_id=?",
                params![revision, hash, id],
            )? != 1
            {
                return Err("unknown receipt".into());
            }
            json!({"ok":true,"verified":true})
        }
        _ => return Err("unknown Google operation".into()),
    };
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_receipts_compaction_and_rollover() {
        let root = std::env::temp_dir().join(format!("nb-google-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        drop(Store::setup(&root).unwrap());
        let d = root.join(".data/packs");
        std::fs::create_dir_all(&d).unwrap();
        let text = "Mongolian \u{1f600}\n";
        let hash = sha256_hex(text.as_bytes());
        let text2 = "Second pack\n";
        let hash2 = sha256_hex(text2.as_bytes());
        std::fs::write(d.join(format!("{hash}.txt")), text).unwrap();
        std::fs::write(d.join(format!("{hash2}.txt")), text2).unwrap();
        std::fs::write(
            d.join("manifest.json"),
            serde_json::to_vec(
                &json!({"version":1,"documents":[{"sha256":hash},{"sha256":hash2}]}),
            )
            .unwrap(),
        )
        .unwrap();
        let acct = "123456789012345678901";
        let empty = handle(&root, &json!({"op":"google-receipts","account":acct})).unwrap();
        assert_eq!(empty["docs"], json!({}));
        assert_eq!(empty["rollovers"], json!({}));

        let mut v = json!({"op":"google-plan","account":acct,"sha256":hash,"document_id":"abcdefghijklmnopqrst"});
        assert_eq!(handle(&root, &v).unwrap()["text"], text);
        v["document_id"] = json!("abcdefghijklmnopqrstu");
        assert!(handle(&root, &v).is_err());
        v["document_id"] = json!("abcdefghijklmnopqrst");
        v["op"] = json!("google-verified");
        v["revision"] = json!(2);
        v["content"] = json!("wrong");
        assert!(handle(&root, &v).is_err());
        v["content"] = json!(text);
        assert_eq!(handle(&root, &v).unwrap()["verified"], true);

        handle(&root, &json!({"op":"google-source-verified","account":acct,"sha256":hash,"notebook_id":"nb-1","source_id":"src-1"})).unwrap();
        handle(&root, &json!({"op":"google-source-verified","account":acct,"sha256":hash2,"notebook_id":"nb-1","source_id":"src-2"})).unwrap();

        let comp = handle(
            &root,
            &json!({"op":"google-source-compacted","account":acct,"notebook_id":"nb-1","old_source_ids":["src-1","src-2"],"new_source_id":"src-merged"}),
        )
        .unwrap();
        assert_eq!(comp["updated"], 2);

        let cov_sha = sha256_hex(b"coverage");
        let ro = handle(
            &root,
            &json!({"op":"google-rollover-verified","account":acct,"old_notebook_id":"nb-1","new_notebook_id":"nb-2","old_title":"Old QA","coverage_sha":cov_sha,"source_count":2,"parts":[{"title":"Summ of Old QA","sourceId":"s-new","sha256":cov_sha}]}),
        )
        .unwrap();
        assert_eq!(ro["verified"], true);

        let receipts = handle(&root, &json!({"op":"google-receipts","account":acct})).unwrap();
        assert_eq!(
            receipts["sources"]["nb-1:".to_owned() + &hash]["source_id"],
            "src-merged"
        );
        assert_eq!(
            receipts["sources"]["nb-1:".to_owned() + &hash2]["source_id"],
            "src-merged"
        );
        assert_eq!(receipts["rollovers"]["nb-1"]["new_notebook_id"], "nb-2");
        assert_eq!(receipts["rollovers"]["nb-1"]["verified"], true);

        // Wrong account rejected
        assert!(
            handle(
                &root,
                &json!({"op":"google-receipts","account":"123456789012345678900"})
            )
            .is_err()
        );
        // Same old_nb == new_nb rejected
        assert!(handle(&root, &json!({"op":"google-rollover-verified","account":acct,"old_notebook_id":"nb-1","new_notebook_id":"nb-1","old_title":"Old","coverage_sha":cov_sha,"source_count":1,"parts":[{"title":"T","sourceId":"s","sha256":cov_sha}]})).is_err());
        // Incomplete rollover part entry rejected
        assert!(handle(&root, &json!({"op":"google-rollover-verified","account":acct,"old_notebook_id":"nb-1","new_notebook_id":"nb-3","old_title":"Old","coverage_sha":cov_sha,"source_count":1,"parts":[{}]})).is_err());
        // Conflicting rollover target rejected; idempotent replay allowed
        assert!(handle(&root, &json!({"op":"google-rollover-verified","account":acct,"old_notebook_id":"nb-1","new_notebook_id":"nb-3","old_title":"Old","coverage_sha":cov_sha,"source_count":1,"parts":[{"title":"T","sourceId":"s","sha256":cov_sha}]})).is_err());
        assert_eq!(handle(&root, &json!({"op":"google-rollover-verified","account":acct,"old_notebook_id":"nb-1","new_notebook_id":"nb-2","old_title":"Old QA","coverage_sha":cov_sha,"source_count":2,"parts":[{"title":"Summ of Old QA","sourceId":"s-new","sha256":cov_sha}]})).unwrap()["verified"], true);
        // Same document_id bound to a different pack rejected with clear error
        assert!(handle(&root, &json!({"op":"google-plan","account":acct,"sha256":hash2,"document_id":"abcdefghijklmnopqrst"})).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn preflight_blocks_incomplete_archive_and_tampered_packs_without_mutating() {
        let root = std::env::temp_dir().join(format!("nb-google-preflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let s = Store::setup(&root).unwrap();
        let acct = "123456789012345678901";
        let d = root.join(".data/packs");
        std::fs::create_dir_all(&d).unwrap();
        let text = "Ready pack
";
        let hash = sha256_hex(text.as_bytes());
        std::fs::write(d.join(format!("{hash}.txt")), text).unwrap();
        std::fs::write(
            d.join("manifest.json"),
            serde_json::to_vec(&json!({"version":1,"documents":[{"sha256":hash}]})).unwrap(),
        )
        .unwrap();

        // An unbuilt message blocks preflight without creating google_account/google_doc rows.
        s.db.execute_batch(
            "INSERT INTO conversation(service,account,native_id,title) VALUES('claude','a','c1','t');
             INSERT INTO message(conversation_id,native_id,revision,seq,role,at_ms,text,sha256)
             VALUES(1,'m1',1,0,'USER',0,'x','x');",
        )
        .unwrap();
        drop(s);
        assert!(handle(&root, &json!({"op":"google-preflight","account":acct})).is_err());

        // The same message in a chat that is still being fetched does not block.
        let s = Store::open_writer(&root).unwrap();
        s.db.execute_batch(
            "INSERT INTO web_sync_run(id,service,account) VALUES(1,'claude','a');
             INSERT INTO web_sync_item(run,ordinal,cid,descriptor) VALUES(1,0,'c1','{}');",
        )
        .unwrap();
        drop(s);

        // Ready archive passes preflight (read-only)
        let ok = handle(&root, &json!({"op":"google-preflight","account":acct})).unwrap();
        assert_eq!(ok["ready"], true);
        assert_eq!(ok["checked"], 1);

        // Tampered pack fails preflight
        std::fs::write(
            d.join(format!("{hash}.txt")),
            "tampered
",
        )
        .unwrap();
        assert!(handle(&root, &json!({"op":"google-preflight","account":acct})).is_err());
        std::fs::write(d.join(format!("{hash}.txt")), text).unwrap();

        // Duplicate manifest entry fails preflight
        std::fs::write(
            d.join("manifest.json"),
            serde_json::to_vec(&json!({"version":1,"documents":[{"sha256":hash},{"sha256":hash}]}))
                .unwrap(),
        )
        .unwrap();
        assert!(handle(&root, &json!({"op":"google-preflight","account":acct})).is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }
}
