//! OpenCode SQLite (session_v2 / session_message / session_part). Opened read only.

use crate::model::{Conversation, Message, Result, Role};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::Path;

/// One result per session, so a bad session does not hide the others.
pub fn read(path: &Path) -> Result<Vec<(String, Result<Option<Conversation>>)>> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let snapshot = db.transaction()?;
    let sessions: Vec<(String, String)> = snapshot
        .prepare("SELECT id, coalesce(title, '') FROM session_v2 ORDER BY time_created, id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(sessions
        .into_iter()
        .map(|(id, title)| {
            let result = session(&snapshot, &id, title);
            (id, result)
        })
        .collect())
}

fn session(db: &Connection, id: &str, title: String) -> Result<Option<Conversation>> {
    let mut query = db.prepare_cached(
        "SELECT id, type, time_created, data FROM session_message
         WHERE session_id = ?1 ORDER BY seq",
    )?;
    let rows: Vec<(String, String, i64, String)> = query
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut parts = db.prepare_cached(
        "SELECT type, data, ordinal FROM session_part WHERE message_id = ?1 ORDER BY ordinal",
    )?;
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
                let mut text = String::new();
                let mut rows = parts.query([&message_id])?;
                while let Some(row) = rows.next()? {
                    match row.get::<_, String>(0)?.as_str() {
                        "text" => {
                            let part: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
                            if !text.is_empty() {
                                text.push_str("\n\n");
                            }
                            text.push_str(part["text"].as_str().ok_or("text part without text")?);
                        }
                        "reasoning"=>{},
 "tool"=>{
 let part:Value=serde_json::from_str(&row.get::<_,String>(1)?)?;
 if let Some(name)=part["name"].as_str(){
 let ordinal:i64=row.get(2)?;
 messages.push(Message::execution(format!("{message_id}:{ordinal}"),at_ms,serde_json::json!({"name":name,"status":part["state"]["status"]}).to_string()));
 }
 }
                        other => return Err(format!("unknown part type {other}").into()),
                    }
                }
                (Role::Ai, text)
            }
            // Harness bookkeeping, not something either side said.
            "synthetic" | "system" | "idle" | "model-switched" | "agent-switched"
            | "compaction" => continue,
 "shell"=>(Role::Execution,serde_json::json!({"name":"shell","status":info["status"],"exit":info["exit"].as_i64()}).to_string()),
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

    Ok((!messages.is_empty()).then(|| Conversation {
        service: "opencode",
        account: "local".into(),
        id: id.to_owned(),
        title,
        messages,
    }))
}
