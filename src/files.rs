//! Web files only. Browser verifies source length, native host verifies transport hash.
use crate::{
    model::{Result, sha256_hex},
    store::{Store, private_dir},
    time::stamp,
    web::field,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub const MIGRATION:&str="BEGIN IMMEDIATE;
CREATE TABLE web_file(id TEXT PRIMARY KEY,sha TEXT UNIQUE NOT NULL,name TEXT NOT NULL,at_ms INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE file_link(cid INTEGER NOT NULL REFERENCES conversation(id),mid TEXT NOT NULL,file_id TEXT NOT NULL REFERENCES web_file(id),name TEXT NOT NULL,part INTEGER,PRIMARY KEY(cid,mid,file_id,name), FOREIGN KEY(cid,part) REFERENCES part(conversation_id,number)) WITHOUT ROWID;
CREATE INDEX pending_file ON file_link(cid) WHERE part IS NULL;
PRAGMA user_version=3; COMMIT;";

/// Longest file name Linux file systems accept, in bytes.
const NAME_MAX: usize = 255;

/// Month folder and on-disk name. The full original name stays in the database.
pub(crate) fn leaf(name: &str, id: &str, at: i64) -> Result<(String, String)> {
    if name.is_empty()
        || name.len() > 4096
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || !(0..=253402271999999).contains(&at)
    {
        return Err("bad file metadata".into());
    }
    let date = stamp(at);
    let day = &date[8..];
    let (mut stem, mut ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, &name[s.len()..]),
        _ => (name, ""),
    };
    // Only names that could not exist on disk are shortened, so earlier paths never move.
    let fixed = day.len() + id.len() + 2;
    if fixed + stem.len() + ext.len() > NAME_MAX {
        if ext.len() > 32 {
            (stem, ext) = (name, "");
        }
        let mut end = stem.len().min(NAME_MAX - fixed - ext.len());
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        stem = &stem[..end];
    }
    Ok((date[..7].into(), format!("{day}_{stem}_{id}{ext}")))
}
fn reference(db: &rusqlite::Connection, v: &Value) -> Result<i64> {
    let cid: i64 = db.query_row(
        "SELECT id FROM conversation WHERE service=? AND account=? AND native_id=?",
        params![field(v, "service")?, field(v, "account")?, field(v, "id")?],
        |r| r.get(0),
    )?;
    let mid = v["mid"].as_str().ok_or("missing reference")?;
    if !mid.is_empty() {
        db.query_row(
            "SELECT 1 FROM message WHERE conversation_id=? AND native_id=?",
            params![cid, mid],
            |_| Ok(()),
        )?;
    }
    Ok(cid)
}

fn file_digest(path: &Path, size: u64) -> Result<String> {
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() != size {
        return Err("file length mismatch".into());
    }
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn matches_file(path: &Path, sha: &str, size: u64) -> Result<bool> {
    Ok(file_digest(path, size)? == sha)
}

/// Removes orphaned `.partial` staging files older than `max_age`.
pub fn cleanup_stale_incoming(root: &Path, max_age: std::time::Duration) -> Result<usize> {
    let stage = root.join(".data/incoming");
    if !stage.try_exists()? || stage.is_symlink() {
        return Ok(0);
    }
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    for entry in fs::read_dir(&stage)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "partial") || !entry.file_type()?.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age > max_age) {
            let _ = fs::remove_file(&path);
            removed += 1;
        }
    }
    Ok(removed)
}

fn ref_native_id(v: &Value) -> Option<&str> {
    for k in ["native_ref", "source_id", "ref_id", "image", "path"] {
        if let Some(s) = v[k]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        {
            return Some(s);
        }
    }
    None
}

fn descriptor_sha(
    scope: (&str, &str, &str),
    mid: &str,
    native_ref: &str,
    name: &str,
    size: u64,
    at: i64,
) -> Result<String> {
    let (service, account, chat_id) = scope;
    let bytes = serde_json::to_vec(&json!([
        1, service, account, chat_id, mid, native_ref, name, size, at
    ]))?;
    Ok(sha256_hex(&bytes))
}

/// Checks durable per-file receipts for a pending chat without trusting filenames or bare IDs.
/// A ref is returned in `verified` only when descriptor hash, DB linkage, file length, and
/// on-disk SHA-256 all match.
pub fn check_receipts(root: &Path, v: &Value) -> Result<Value> {
    let service = field(v, "service")?;
    let account = field(v, "account")?;
    let chat_id = field(v, "id")?;
    let refs = v["refs"].as_array().ok_or("missing refs")?;
    let store = Store::open_writer(root)?;
    let cid: Option<i64> = store
        .db
        .query_row(
            "SELECT id FROM conversation WHERE service=? AND account=? AND native_id=?",
            params![service, account, chat_id],
            |r| r.get(0),
        )
        .optional()?;
    let mut verified = Vec::new();
    let mut pending = Vec::new();
    let Some(cid) = cid else {
        for i in 0..refs.len() {
            pending.push(i);
        }
        return Ok(json!({"ok":true,"verified":verified,"pending":pending}));
    };
    let mut seen = std::collections::HashSet::new();
    let mut disk_cache = std::collections::HashMap::<std::path::PathBuf, Option<String>>::new();
    for (index, r) in refs.iter().enumerate() {
        let Some(native_ref) = ref_native_id(r) else {
            pending.push(index);
            continue;
        };
        let Some(name) = r["name"].as_str().filter(|s| !s.is_empty()) else {
            pending.push(index);
            continue;
        };
        let mid = r["mid"].as_str().unwrap_or("");
        let (Some(size), Some(at)) = (r["size"].as_u64(), r["at"].as_i64()) else {
            pending.push(index);
            continue;
        };
        if !seen.insert((mid.to_owned(), native_ref.to_owned())) {
            return Err("duplicate ref in receipt check".into());
        }
        let Ok(desc_sha) =
            descriptor_sha((service, account, chat_id), mid, native_ref, name, size, at)
        else {
            pending.push(index);
            continue;
        };
        let row: Option<(String, String, i64, i64, String, String)> = store
            .db
            .query_row(
                "SELECT r.descriptor_sha, r.name, r.size, r.at_ms, r.file_id, r.sha256
                 FROM file_receipt r
                 JOIN web_file wf ON wf.id = r.file_id AND wf.sha = r.sha256
                 JOIN file_link fl ON fl.cid = ?1 AND fl.mid = r.mid AND fl.file_id = r.file_id AND fl.name = r.name
                 WHERE r.service = ?2 AND r.account = ?3 AND r.chat_id = ?4 AND r.mid = ?5 AND r.native_ref = ?6",
                params![cid, service, account, chat_id, mid, native_ref],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )
            .optional()?;
        let Some((db_desc, db_name, db_size, db_at, file_id, db_sha)) = row else {
            pending.push(index);
            continue;
        };
        if db_desc != desc_sha || db_name != name || db_size as u64 != size || db_at != at {
            pending.push(index);
            continue;
        }
        let wf_meta: Option<(String, i64)> = store
            .db
            .query_row(
                "SELECT name, at_ms FROM web_file WHERE id=?",
                [&file_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((wf_name, wf_at)) = wf_meta else {
            pending.push(index);
            continue;
        };
        let Ok(target) = leaf(&wf_name, &file_id, wf_at) else {
            pending.push(index);
            continue;
        };
        let disk_path = root.join("Files").join(target.0).join(target.1);
        let actual = disk_cache.entry(disk_path.clone()).or_insert_with(|| {
            if disk_path.is_symlink() || !disk_path.is_file() {
                None
            } else {
                file_digest(&disk_path, size).ok()
            }
        });
        if actual.as_deref() == Some(db_sha.as_str()) {
            verified.push(json!({
                "index": index,
                "native_ref": native_ref,
                "descriptor_sha": desc_sha,
                "file_id": file_id,
                "sha256": db_sha,
                "size": size,
            }));
        } else {
            pending.push(index);
        }
    }
    Ok(json!({"ok":true,"verified":verified,"pending":pending}))
}

pub fn save(root: &Path, v: &Value) -> Result<Value> {
    let bytes = STANDARD.decode(v["data"].as_str().ok_or("file data")?)?;
    let sha = sha256_hex(&bytes);
    if field(v, "sha")? != sha || v["size"].as_u64() != Some(bytes.len() as u64) {
        return Err("invalid bytes".into());
    }
    publish(
        &mut Store::open_writer(root)?,
        v,
        &sha,
        FileSource::Bytes(&bytes),
    )
}

fn staging_path(root: &Path, v: &Value, ranged: bool, digest: &str) -> Result<std::path::PathBuf> {
    let stage = root.join(".data/incoming");
    if stage.is_symlink() {
        return Err("unsafe directory".into());
    }
    private_dir(&stage)?;
    let binding = serde_json::to_vec(&json!([
        field(v, "service")?,
        field(v, "account")?,
        field(v, "id")?,
        v["mid"],
        field(v, "name")?,
        v["at"].as_i64().ok_or("file date")?,
        v["size"].as_u64().ok_or("file size")?,
        if ranged { "range" } else { "blob" },
        if ranged {
            field(v, "source_id")?
        } else {
            digest
        }
    ]))?;
    let path = stage.join(format!("{}.partial", sha256_hex(&binding)));
    if path.is_symlink() {
        return Err("unsafe file".into());
    }
    Ok(path)
}

/// Resume only a still-live browser transfer. The caller reuses the same signed
/// URL and checks the same representation tag on every subsequent range.
pub fn range_position(root: &Path, v: &Value) -> Result<Value> {
    let store = Store::open_writer(root)?;
    reference(&store.db, v)?;
    let size = v["size"].as_u64().ok_or("file size")?;
    let path = staging_path(root, v, true, "")?;
    let next = match fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() < size && m.len() % (4 * 1024 * 1024) == 0 => m.len(),
        Ok(_) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e.into()),
    };
    Ok(json!({"ok":true,"next":next}))
}

/// Bounded native frames; a partial file is not a published file or a link.
/// Interrupted transfers can safely restart at offset zero.
pub fn save_chunk(root: &Path, v: &Value) -> Result<Value> {
    const CHUNK: usize = 4 * 1024 * 1024;
    let ranged = v["op"] == "file-range";
    let digest = field(v, if ranged { "chunkSha" } else { "sha" })?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid digest".into());
    }
    let size = v["size"].as_u64().ok_or("file size")?;
    let offset = v["offset"].as_u64().ok_or("chunk offset")?;
    let bytes = STANDARD.decode(v["data"].as_str().ok_or("file data")?)?;
    if ranged && sha256_hex(&bytes) != digest {
        return Err("chunk digest mismatch".into());
    }
    let next = offset
        .checked_add(bytes.len() as u64)
        .ok_or("chunk overflow")?;
    if bytes.is_empty()
        || bytes.len() > CHUNK
        || offset % CHUNK as u64 != 0
        || next > size
        || (next < size && bytes.len() != CHUNK)
    {
        return Err("invalid chunk".into());
    }
    let name = field(v, "name")?;
    let at = v["at"].as_i64().ok_or("file date")?;
    leaf(name, &digest[..12], at)?;
    let mut store = Store::open_writer(root)?;
    reference(&store.db, v)?;
    let path = staging_path(root, v, ranged, digest)?;
    if offset == 0 {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    } else {
        let mut file = fs::OpenOptions::new().append(true).open(&path)?;
        if file.metadata()?.len() != offset {
            return Err("chunk out of order".into());
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    if next != size {
        return Ok(json!({"ok":true,"next":next}));
    }
    let sha = file_digest(&path, size)?;
    if !ranged && sha != digest {
        fs::remove_file(&path)?;
        return Err("invalid assembled file".into());
    }
    let mut result = publish(&mut store, v, &sha, FileSource::Staged(&path))?;
    result["sha256"] = json!(sha);
    let _ = fs::remove_file(&path);
    result["next"] = json!(next);
    Ok(result)
}

fn is_web_service(service: &str) -> bool {
    matches!(
        service,
        "claude"
            | "claude_duet"
            | "gemini"
            | "ai_studio"
            | "chatgpt"
            | "chatgpt_dots"
            | "chatgpt_codex"
    )
}

enum FileSource<'a> {
    Bytes(&'a [u8]),
    Staged(&'a Path),
}

fn publish(store: &mut Store, v: &Value, sha: &str, source: FileSource<'_>) -> Result<Value> {
    if !is_web_service(field(v, "service")?) {
        return Err("non-web service files are not allowed in Files".into());
    }
    let name = field(v, "name")?;
    let at = v["at"].as_i64().ok_or("file date")?;
    let size = v["size"].as_u64().ok_or("file size")?;
    let id = &sha[..12];
    let mut target = leaf(name, id, at)?;
    let root = store.root.clone();
    let tx = store.db.transaction()?;
    let cid = reference(&tx, v)?;
    let mid = v["mid"].as_str().ok_or("missing reference")?;
    let old: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT sha,name,at_ms FROM web_file WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((hash, first, at)) = &old {
        if hash != sha {
            return Err("file ID collision".into());
        }
        target = leaf(first, id, *at)?;
    }
    let base = root.join("Files");
    let dir = base.join(target.0);
    if base.is_symlink() || dir.is_symlink() {
        return Err("unsafe directory".into());
    }
    private_dir(&dir)?;
    let path = dir.join(target.1);
    if path.is_symlink() {
        return Err("unsafe file".into());
    }
    if !path.try_exists()? {
        match source {
            FileSource::Staged(staged) => {
                // Single-filesystem move avoids copying and re-hashing multi-MB staged files.
                if fs::rename(staged, &path).is_err() {
                    let tmp = dir.join(format!(".{sha}.partial"));
                    if tmp.try_exists()? {
                        fs::remove_file(&tmp)?;
                    }
                    let mut file = fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(&tmp)?;
                    if std::io::copy(&mut fs::File::open(staged)?, &mut file)? != size {
                        return Err("file length changed".into());
                    }
                    file.sync_all()?;
                    fs::hard_link(&tmp, &path)?;
                    fs::remove_file(tmp)?;
                }
                fs::File::open(&dir)?.sync_all()?;
            }
            FileSource::Bytes(bytes) => {
                if bytes.len() as u64 != size {
                    return Err("file length changed".into());
                }
                let tmp = dir.join(format!(".{sha}.partial"));
                if tmp.try_exists()? {
                    fs::remove_file(&tmp)?;
                }
                let mut file = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&tmp)?;
                file.write_all(bytes)?;
                file.sync_all()?;
                fs::hard_link(&tmp, &path)?;
                fs::remove_file(tmp)?;
                fs::File::open(&dir)?.sync_all()?;
            }
        }
    } else if !matches_file(&path, sha, size)? {
        return Err("damaged file".into());
    }
    tx.execute(
        "INSERT INTO web_file VALUES(?,?,?,?) ON CONFLICT(id) DO NOTHING",
        params![id, sha, name, at],
    )?;
    let n = tx.execute(
        "INSERT INTO file_link(cid,mid,file_id,name) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
        params![cid, mid, id, name],
    )?;
    if let Some(native_ref) = ref_native_id(v) {
        let svc = field(v, "service")?;
        let acct = field(v, "account")?;
        let chat_id = field(v, "id")?;
        let desc_sha = descriptor_sha((svc, acct, chat_id), mid, native_ref, name, size, at)?;
        tx.execute(
            "INSERT INTO file_receipt(service,account,chat_id,mid,native_ref,descriptor_sha,name,size,at_ms,file_id,sha256)
             VALUES(?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(service,account,chat_id,mid,native_ref) DO UPDATE SET
               descriptor_sha=excluded.descriptor_sha,
               name=excluded.name,
               size=excluded.size,
               at_ms=excluded.at_ms,
               file_id=excluded.file_id,
               sha256=excluded.sha256",
            params![svc, acct, chat_id, mid, native_ref, desc_sha, name, size as i64, at, id, sha],
        )?;
    }
    tx.commit()?;
    Ok(json!({"ok":true,"id":id,"linked":n}))
}
