//! OpenCode history, read only. Four layouts exist:
//! SQLite 2.x (`session_v2` / `session_message`, assistant content in `session_part`
//! or inline), SQLite 1.x (`session` / `message` / `part`), and the two JSON file
//! layouts used before SQLite (`storage/` and `project/<name>/storage/`).

use crate::model::{Conversation, Message, Result, Role};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One result per session, so a bad session does not hide the others.
pub type Sessions = Vec<(String, Result<Option<Conversation>>)>;

fn conversation(id: &str, title: String, messages: Vec<Message>) -> Option<Conversation> {
    (!messages.is_empty()).then(|| Conversation {
        service: "opencode",
        account: "local".into(),
        id: id.to_owned(),
        title,
        messages,
    })
}

/// Tool use is recorded as activity: name and status only, never arguments or output.
fn tool(id: String, at_ms: i64, name: &Value, status: &Value) -> Message {
    Message::execution(id, at_ms, json!({"name":name,"status":status}).to_string())
}

fn paragraph(text: &mut String, piece: &str) {
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(piece);
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )?)
}

fn session_rows(db: &Connection, table: &str) -> Result<Vec<(String, String)>> {
    let mut query = db.prepare(&format!(
        "SELECT id, coalesce(title, '') FROM {table} ORDER BY time_created, id"
    ))?;
    let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name=?)",
        [table, column],
        |r| r.get(0),
    )?)
}

/// Adds the link from a subagent session to the session that started it.
fn link_parent(
    db: &Connection,
    table: &str,
    id: &str,
    result: Result<Option<Conversation>>,
) -> Result<Option<Conversation>> {
    let Some(mut chat) = result? else {
        return Ok(None);
    };
    if has_column(db, table, "parent_id")? {
        let parent: Option<String> = db
            .prepare_cached(&format!("SELECT parent_id FROM {table} WHERE id=?"))?
            .query_row([id], |r| r.get(0))?;
        if let Some(parent) = parent.filter(|p| !p.is_empty()) {
            let at_ms = chat.messages[0].at_ms;
            chat.messages.push(Message::parent(&parent, at_ms));
        }
    }
    Ok(Some(chat))
}

/// What each session is made of, without parsing it: per table the row count, the newest
/// `time_updated` and the data size. `None` for a layout that cannot tell an edit apart.
fn stamps(db: &Connection, session: &str, message: &str, part: &str) -> Result<Option<Stamps>> {
    let has_part = has_table(db, part)?;
    if !has_column(db, session, "time_updated")?
        || !has_column(db, message, "time_updated")?
        || has_part && !has_column(db, part, "time_updated")?
    {
        return Ok(None);
    }
    let mut out = Stamps::new();
    let mut add = |sql: String| -> Result<()> {
        let mut query = db.prepare(&sql)?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let stamp: &mut String = out.entry(row.get(0)?).or_default();
            stamp.push_str(&row.get::<_, String>(1)?);
        }
        Ok(())
    };
    add(format!(
        "SELECT id, json_array(title, time_updated) FROM {session}"
    ))?;
    add(format!(
        "SELECT session_id, json_array(count(*), max(time_updated), sum(octet_length(data)))
         FROM {message} GROUP BY session_id"
    ))?;
    if has_part {
        add(format!(
            "SELECT m.session_id,
                 json_array(count(*), max(p.time_updated), sum(octet_length(p.data)))
             FROM {part} p JOIN {message} m ON m.id=p.message_id GROUP BY m.session_id"
        ))?;
    }
    Ok(Some(out))
}

type Stamps = HashMap<String, String>;

/// Every session in one database. A migrated database may hold both schemas.
pub fn read(path: &Path) -> Result<Sessions> {
    read_changed(path, |_, _| true)
}

/// The sessions for which `wanted(id, stamp)` is true. The stamps come from the same
/// snapshot as the content.
pub fn read_changed(
    path: &Path,
    mut wanted: impl FnMut(&str, Option<&str>) -> bool,
) -> Result<Sessions> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let snapshot = db.transaction()?;
    let v2 = has_table(&snapshot, "session_v2")?;
    let v1 = has_table(&snapshot, "session")? && has_table(&snapshot, "message")?;
    if !v1 && !v2 {
        return Err("unknown OpenCode database schema".into());
    }
    let mut out = Sessions::new();
    if v2 {
        let parts = has_table(&snapshot, "session_part")?;
        let stamps = stamps(&snapshot, "session_v2", "session_message", "session_part")?;
        for (id, title) in session_rows(&snapshot, "session_v2")? {
            if !wanted(&id, stamp_of(&stamps, &id)) {
                continue;
            }
            let result = session_v2(&snapshot, &id, title, parts);
            let result = link_parent(&snapshot, "session_v2", &id, result);
            out.push((id, result));
        }
    }
    if v1 {
        let migrated: HashSet<String> = out.iter().map(|(id, _)| id.clone()).collect();
        let stamps = stamps(&snapshot, "session", "message", "part")?;
        for (id, title) in session_rows(&snapshot, "session")? {
            if !migrated.contains(&id) && wanted(&id, stamp_of(&stamps, &id)) {
                let result = session_v1(&snapshot, &id, title);
                let result = link_parent(&snapshot, "session", &id, result);
                out.push((id, result));
            }
        }
    }
    Ok(out)
}

fn stamp_of<'a>(stamps: &'a Option<Stamps>, id: &str) -> Option<&'a str> {
    stamps.as_ref()?.get(id).map(String::as_str)
}

fn session_v2(
    db: &Connection,
    id: &str,
    title: String,
    has_parts: bool,
) -> Result<Option<Conversation>> {
    let mut query = db.prepare_cached(
        "SELECT id, type, time_created, data FROM session_message
         WHERE session_id = ?1 ORDER BY seq",
    )?;
    let rows: Vec<(String, String, i64, String)> = query
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut messages = Vec::new();

    for (message_id, kind, at_ms, data) in rows {
        let info: Value = serde_json::from_str(&data)?;
        let (role, text) = match kind.as_str() {
            "user" => (
                Role::User,
                info["text"].as_str().unwrap_or_default().to_owned(),
            ),
            "assistant" => {
                // Still streaming: take it on a later sync, once it is complete.
                if info["finish"].is_null() && info["error"].is_null() {
                    continue;
                }
                let mut blocks: Vec<(i64, String, Value)> = Vec::new();
                if has_parts {
                    let mut parts = db.prepare_cached(
                        "SELECT ordinal, type, data FROM session_part
                         WHERE message_id = ?1 ORDER BY ordinal",
                    )?;
                    let mut rows = parts.query([&message_id])?;
                    while let Some(row) = rows.next()? {
                        let data = serde_json::from_str(&row.get::<_, String>(2)?)?;
                        blocks.push((row.get(0)?, row.get(1)?, data));
                    }
                }
                if blocks.is_empty() {
                    for (i, block) in info["content"].as_array().into_iter().flatten().enumerate() {
                        let kind = block["type"].as_str().ok_or("content block without type")?;
                        blocks.push((i as i64, kind.to_owned(), block.clone()));
                    }
                }
                let mut text = String::new();
                for (ordinal, kind, part) in blocks {
                    match kind.as_str() {
                        "text" => paragraph(
                            &mut text,
                            part["text"].as_str().ok_or("text part without text")?,
                        ),
                        "reasoning" => {}
                        "tool" => {
                            if !part["name"].is_null() {
                                messages.push(tool(
                                    format!("{message_id}:{ordinal}"),
                                    at_ms,
                                    &part["name"],
                                    &part["state"]["status"],
                                ));
                            }
                        }
                        other => return Err(format!("unknown part type {other}").into()),
                    }
                }
                (Role::Ai, text)
            }
            // Harness bookkeeping, not something either side said.
            "synthetic" | "system" | "skill" | "idle" | "model-switched" | "agent-switched"
            | "location-switched" | "compaction" => continue,
            "shell" => (
                Role::Execution,
                json!({"name":"shell","status":info["status"],"exit":info["exit"].as_i64()})
                    .to_string(),
            ),
            other => return Err(format!("unknown message type {other}").into()),
        };
        if !text.is_empty() {
            messages.push(Message {
                id: message_id,
                role,
                at_ms,
                model: info["model"]["id"].as_str().map(str::to_owned),
                effort: info["model"]["variant"].as_str().map(str::to_owned),
                text,
            });
        }
    }
    Ok(conversation(id, title, messages))
}

/// One 1.x message with its parts, the same shape in SQLite and in the JSON files.
fn push_v1(
    messages: &mut Vec<Message>,
    id: &str,
    info: &Value,
    parts: &[Value],
    created: Option<i64>,
) -> Result<()> {
    let time = &info["time"];
    let role = match info["role"].as_str() {
        Some("user") => Role::User,
        Some("assistant") => {
            // Still streaming.
            if info["finish"].is_null() && info["error"].is_null() && time["completed"].is_null() {
                return Ok(());
            }
            Role::Ai
        }
        other => return Err(format!("unknown message role {other:?}").into()),
    };
    let at_ms = time["created"]
        .as_i64()
        .or(created)
        .ok_or("message without time")?;
    let mut text = String::new();
    for (index, part) in parts.iter().enumerate() {
        match part["type"].as_str() {
            // Synthetic text is injected by the harness, not typed.
            Some("text") if part["synthetic"] == true => {}
            Some("text") => paragraph(
                &mut text,
                part["text"].as_str().ok_or("text part without text")?,
            ),
            Some("subtask") => paragraph(
                &mut text,
                part["prompt"].as_str().ok_or("subtask without prompt")?,
            ),
            Some("file") => {
                let name = part["filename"].as_str().unwrap_or_default();
                paragraph(&mut text, &format!("[file: {name}]"));
            }
            Some("agent") => {
                let name = part["name"].as_str().unwrap_or_default();
                paragraph(&mut text, &format!("[@{name}]"));
            }
            Some("tool") => messages.push(tool(
                format!("{id}:{index}"),
                at_ms,
                &part["tool"],
                &part["state"]["status"],
            )),
            Some(
                "reasoning" | "step-start" | "step-finish" | "snapshot" | "patch" | "retry"
                | "compaction",
            ) => {}
            other => return Err(format!("unknown part type {other:?}").into()),
        }
    }
    if !text.is_empty() {
        let pick = |a: &Value, b: &Value| a.as_str().or(b.as_str()).map(str::to_owned);
        messages.push(Message {
            id: id.to_owned(),
            role,
            at_ms,
            model: pick(&info["modelID"], &info["model"]["modelID"]),
            effort: pick(&info["variant"], &info["model"]["variant"]),
            text,
        });
    }
    Ok(())
}

fn session_v1(db: &Connection, id: &str, title: String) -> Result<Option<Conversation>> {
    let mut query = db.prepare_cached(
        "SELECT id, time_created, data FROM message WHERE session_id = ?1 ORDER BY time_created, id",
    )?;
    let mut parts = db.prepare_cached("SELECT data FROM part WHERE message_id = ?1 ORDER BY id")?;
    let mut rows = query.query([id])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let message_id: String = row.get(0)?;
        let info: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let blocks = parts
            .query_map([&message_id], |r| r.get::<_, String>(0))?
            .map(|data| Ok(serde_json::from_str(&data?)?))
            .collect::<Result<Vec<Value>>>()?;
        push_v1(
            &mut messages,
            &message_id,
            &info,
            &blocks,
            Some(row.get(1)?),
        )?;
    }
    Ok(conversation(id, title, messages))
}

/// Sorted entries of a folder; a missing folder is empty. Symlinks are not followed.
fn entries(dir: &Path, directories: bool) -> Result<Vec<PathBuf>> {
    let list = match std::fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in list {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if (directories && kind.is_dir())
            || (!directories && kind.is_file() && path.extension().is_some_and(|e| e == "json"))
        {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

fn json_file(path: &Path) -> Result<Value> {
    serde_json::from_slice(&std::fs::read(path)?)
        .map_err(|e| format!("{}: {e}", path.display()).into())
}

/// The JSON layouts below an OpenCode data folder.
pub fn read_files(root: &Path) -> Result<Sessions> {
    let mut out = Sessions::new();
    let storage = root.join("storage");
    for project in entries(&storage.join("session"), true)? {
        for file in entries(&project, false)? {
            let id = stem(&file)?;
            let result = session_files(
                &file,
                &storage.join("message").join(&id),
                &storage.join("part"),
            );
            out.push((id, result));
        }
    }
    for project in entries(&root.join("project"), true)? {
        let base = project.join("storage/session");
        for file in entries(&base.join("info"), false)? {
            let id = stem(&file)?;
            let result = session_files(
                &file,
                &base.join("message").join(&id),
                &base.join("part").join(&id),
            );
            out.push((id, result));
        }
    }
    Ok(out)
}

fn stem(path: &Path) -> Result<String> {
    Ok(path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("invalid OpenCode file name")?
        .to_owned())
}

fn session_files(
    info: &Path,
    messages_dir: &Path,
    parts_dir: &Path,
) -> Result<Option<Conversation>> {
    let session = json_file(info)?;
    let id = session["id"].as_str().ok_or("session without id")?;
    let mut messages = Vec::new();
    for file in entries(messages_dir, false)? {
        let info = json_file(&file)?;
        let message_id = stem(&file)?;
        let parts = entries(&parts_dir.join(&message_id), false)?
            .iter()
            .map(|p| json_file(p))
            .collect::<Result<Vec<_>>>()?;
        push_v1(&mut messages, &message_id, &info, &parts, None)?;
    }
    messages.sort_by_key(|m| m.at_ms);
    let title = session["title"].as_str().unwrap_or_default().to_owned();
    Ok(conversation(id, title, messages))
}
