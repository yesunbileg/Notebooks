//! Native messaging input. The browser sends only normalized visible data.
use crate::{
    config::{Config, MAX_PARALLEL},
    model::{Conversation, Message, Result, Role},
    store::Store,
};
use serde_json::{Value, json};
use std::io::{Read, Write};
pub(crate) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing field".into())
}
fn import(root: &std::path::Path, v: &Value) -> Result<Value> {
    if v["version"] == 1 && v["op"] == "notebook-status" {
        let mut status = crate::publish::status(root)?;
        if let Some(n) = Config::load()?.parallel {
            status["parallelAccounts"] = json!(n);
        }
        return Ok(status);
    }
    if v["version"] == 1 && v["op"] == "set-parallel" {
        let n = v["value"]
            .as_u64()
            .filter(|n| (1..=u64::from(MAX_PARALLEL)).contains(n))
            .ok_or("invalid value")?;
        Config::update(|c| c.parallel = Some(n as u8))?;
        return Ok(json!({"ok":true}));
    }
    if v["version"] == 1 && v["op"] == "google-master-store" {
        let account = field(v, "account")?;
        let email = field(v, "email")?;
        let oauth_token = field(v, "oauth_token")?;
        let minted = crate::master_auth::bootstrap(account, email, oauth_token)?;
        crate::keepalive::forget(account);
        let _ = Config::update(|c| {
            let entry = c.accounts.entry(account.to_owned()).or_default();
            if entry.label.is_empty() && !email.trim().is_empty() {
                entry.label = email.trim().to_owned();
            }
            c.default_account.get_or_insert_with(|| account.to_owned());
        });
        return Ok(json!({"ok":true,"account":account,"minted":minted}));
    }
    if v["version"] == 1 && v["op"] == "google-session-store" {
        let account = field(v, "account")?;
        crate::session::store_cookies(account, field(v, "cookies")?)?;
        crate::keepalive::forget(account);
        // Listed in the app from now on. The session itself is already saved.
        let _ = Config::update(|c| {
            c.accounts.entry(account.to_owned()).or_default();
            c.default_account.get_or_insert_with(|| account.to_owned());
        });
        return Ok(json!({"ok":true,"account":account,"stored":true}));
    }
    let service = match field(v, "service")? {
        "claude" => "claude",
        "claude_duet" => "claude_duet",
        "gemini" => "gemini",
        "ai_studio" => "ai_studio",
        "chatgpt" => "chatgpt",
        "chatgpt_dots" => "chatgpt_dots",
        "chatgpt_codex" => "chatgpt_codex",
        _ => return Err("unknown service".into()),
    };
    if v["version"] != 1 {
        return Err("unsupported data".into());
    }
    // Switched off in the app: nothing of this account is written.
    if let Some(account) = v["account"].as_str()
        && Config::load()?.skips(service, account)
    {
        return Err("account is skipped in the Notebooks app".into());
    }
    if v["op"].as_str().is_some_and(|s| s.starts_with("sync-")) {
        return crate::checkpoint::handle(root, v, service);
    }
    if v["op"] == "prepare" {
        let mut store = Store::open(root)?;
        let built = crate::build::run(&mut store)?;
        store.backup()?;
        return Ok(json!({"ok":true,"built":built}));
    }
    if v["op"] == "memory" {
        return crate::memory::save(root, service, v);
    }
    if v["op"] == "file-receipts" {
        return crate::files::check_receipts(root, v);
    }
    if v["op"] == "file-range-position" {
        return crate::files::range_position(root, v);
    }
    if v["op"] == "file-chunk" || v["op"] == "file-range" {
        return crate::files::save_chunk(root, v);
    }
    if v["op"] == "file" {
        return crate::files::save(root, v);
    }
    if !v["op"].is_null() {
        return Err("unknown operation".into());
    }
    let account = field(v, "account")?;
    let id = field(v, "id")?;
    let mut seen = std::collections::HashSet::new();
    let mut messages = Vec::new();
    for row in v["messages"].as_array().ok_or("invalid messages")? {
        let mid = field(row, "id")?;
        if !seen.insert(mid) {
            return Err("duplicate message".into());
        }
        let role = match field(row, "role")? {
            "user" => Role::User,
            "assistant" => Role::Ai,
            _ => return Err("invalid role".into()),
        };
        let at_ms = if matches!(service, "gemini" | "ai_studio" | "chatgpt")
            && row.get("at").is_some_and(Value::is_null)
        {
            i64::MIN
        } else {
            row["at"]
                .as_i64()
                .filter(|n| (0..=253402300799999).contains(n))
                .ok_or("invalid time")?
        };
        let mut text = row["text"]
            .as_str()
            .filter(|s| !s.is_empty() || row["hasFile"] == true)
            .ok_or("missing text")?
            .to_owned();
        if let Some(meta) = row["fileMeta"].as_array().filter(|m| !m.is_empty()) {
            text.push_str("\nAttachment metadata: ");
            text.push_str(&serde_json::to_string(meta)?);
        }
        messages.push(Message {
            id: mid.into(),
            role,
            at_ms,
            model: row["model"].as_str().map(str::to_owned),
            effort: row["effort"].as_str().map(str::to_owned),
            text,
        });
    }
    if messages.is_empty() {
        return Err("empty conversation".into());
    }
    let mut store = Store::open(root)?;
    // Older AI Studio imports used positional ch_N keys. Reuse matching
    // archive identities without renaming rows or changing published parts.
    let mut aliases = std::collections::HashMap::new();
    if service == "ai_studio" {
        let mut q = store.db.prepare("SELECT m.native_id,m.role,m.text FROM message m JOIN conversation c ON m.conversation_id=c.id
          WHERE c.service='ai_studio' AND c.account=? AND c.native_id=? AND m.native_id GLOB 'ch_[0-9]*'
          AND substr(m.native_id,4) NOT GLOB '*[^0-9]*'
          AND m.revision=(SELECT max(revision) FROM message WHERE conversation_id=c.id AND native_id=m.native_id)
          ORDER BY m.seq DESC")?;
        let mut legacy = std::collections::HashMap::<_, Vec<String>>::new();
        let mut rows = q.query([account, id])?;
        while let Some(row) = rows.next()? {
            legacy
                .entry((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?
                        .split("\nAttachment metadata: ")
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                ))
                .or_default()
                .push(row.get(0)?);
        }
        if !legacy.is_empty() {
            for m in &mut messages {
                let key = (
                    m.role.as_str().to_owned(),
                    m.text
                        .split("\nAttachment metadata: ")
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                );
                if let Some(old) = legacy.get_mut(&key).and_then(Vec::pop)
                    && !seen.contains(old.as_str())
                {
                    aliases.insert(m.id.clone(), old.clone());
                    m.id = old;
                }
            }
        }
    }
    let conversation = Conversation {
        service,
        account: account.into(),
        id: id.into(),
        title: v["title"].as_str().ok_or("invalid title")?.into(),
        messages,
    };
    if let Some(email) = v["email"].as_str().filter(|s| valid_email(s)) {
        store.db.execute(
            "INSERT INTO account_email VALUES(?1,?2,?3)
             ON CONFLICT(service,account) DO UPDATE SET email=excluded.email",
            rusqlite::params![service, account, email],
        )?;
    }
    let (cid, counts) = store.save_with_id(&conversation)?;
    let tx = store.db.transaction()?;
    retract_thoughts(&tx, cid, &v["retract"])?;
    if counts.changed > 0 {
        retire_garbled(&tx, cid)?;
    }
    {
        let mut insert_edge = tx.prepare_cached(
            "INSERT OR REPLACE INTO branch_edge(conversation_id,child,parent) VALUES(?,?,?)",
        )?;
        for row in v["messages"].as_array().ok_or("missing messages")? {
            insert_edge.execute(rusqlite::params![
                cid,
                aliases
                    .get(field(row, "id")?)
                    .map_or(field(row, "id")?, String::as_str),
                row["parent"]
                    .as_str()
                    .map(|p| aliases.get(p).map_or(p, String::as_str))
            ])?;
        }
    }
    tx.commit()?;
    Ok(json!({"ok":true,"new":counts.new,"changed":counts.changed,"skipped":counts.skipped}))
}
/// Model thinking that an older importer stored as an answer moves to `activity`:
/// nothing is lost, and it leaves the transcript, the search and the next publish.
fn retract_thoughts(db: &rusqlite::Connection, cid: i64, rows: &Value) -> Result<()> {
    // Older imports used positional `ch_N` ids, so those are matched by their text.
    const MATCH: &str = "conversation_id=?1 AND role=?4 AND (native_id=?2 OR (text=?3
        AND native_id GLOB 'ch_[0-9]*' AND substr(native_id,4) NOT GLOB '*[^0-9]*'))";
    for row in rows.as_array().into_iter().flatten() {
        let args = rusqlite::params![
            cid,
            field(row, "id")?,
            field(row, "text")?,
            Role::Ai.as_str()
        ];
        db.prepare_cached(&format!(
            "INSERT OR IGNORE INTO activity(conversation_id,native_id,kind,at_ms,detail)
             SELECT conversation_id,native_id,'THOUGHT',at_ms,text FROM message WHERE {MATCH}"
        ))?
        .execute(args)?;
        db.prepare_cached(&format!("DELETE FROM message WHERE {MATCH}"))?
            .execute(args)?;
    }
    Ok(())
}
/// Whether an older answer adds nothing to the newer one: it holds raw markers the
/// importer now resolves, or every line of it is still there, in order.
fn superseded(old: &str, new: &str) -> bool {
    let garbled = |s: &str| {
        s.contains('\u{e200}')
            || s.contains("googleusercontent.com/immersive_entry_chip/")
            || s.starts_with("[Gemini attachment]")
    };
    let mut rest = new.lines();
    (garbled(old) && !garbled(new))
        || old
            .lines()
            .filter(|line| !line.trim().is_empty())
            .all(|line| rest.any(|other| other == line))
}

/// A note shows every revision, so a better reading of the same answer (citations,
/// artifacts, canvas) must replace the old one instead of standing next to it. The old
/// text is kept in `activity`.
fn retire_garbled(db: &rusqlite::Connection, cid: i64) -> Result<()> {
    let old: Vec<i64> = db
        .prepare_cached(
            "SELECT o.id,o.text,n.text FROM message n JOIN message o
               ON o.conversation_id=n.conversation_id AND o.native_id=n.native_id
                  AND o.revision<n.revision
             WHERE n.conversation_id=?1 AND n.role=?2 AND n.revision=(SELECT max(revision)
               FROM message WHERE conversation_id=n.conversation_id AND native_id=n.native_id)",
        )?
        .query_map(rusqlite::params![cid, Role::Ai.as_str()], |r| {
            let (id, old, new): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            Ok(superseded(&old, &new).then_some(id))
        })?
        .filter_map(rusqlite::Result::transpose)
        .collect::<rusqlite::Result<_>>()?;
    for id in old {
        db.prepare_cached(
            "INSERT OR IGNORE INTO activity(conversation_id,native_id,kind,at_ms,detail)
             SELECT conversation_id,native_id,'SUPERSEDED',at_ms,text FROM message WHERE id=?1",
        )?
        .execute([id])?;
        db.prepare_cached("DELETE FROM message WHERE id=?1")?
            .execute([id])?;
    }
    Ok(())
}

/// Shape check only: the value goes into one header line.
fn valid_email(s: &str) -> bool {
    s.len() <= 254
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && s.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty() && host.contains('.') && !host.contains('@')
        })
}
/// `root` is asked for every message, so a folder changed in the app applies at once
/// instead of the running host writing to the old one.
pub fn native(root: impl Fn() -> Result<std::path::PathBuf>) -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout().lock();
    let mut len = [0; 4];
    loop {
        match input.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let size = u32::from_le_bytes(len) as usize;
        if size > 32 * 1024 * 1024 {
            return Err("frame too large".into());
        }
        let mut data = vec![0; size];
        input.read_exact(&mut data)?;
        let result = match serde_json::from_slice::<Value>(&data) {
            Ok(v) => match root().and_then(|root| import(&root, &v)) {
                Ok(ok) => ok,
                Err(e) => json!({"ok":false,"error":e.to_string()}),
            },
            Err(e) => json!({"ok":false,"error":e.to_string()}),
        };
        let bytes = serde_json::to_vec(&result)?;
        out.write_all(&(bytes.len() as u32).to_le_bytes())?;
        out.write_all(&bytes)?;
        out.flush()?;
    }
}
