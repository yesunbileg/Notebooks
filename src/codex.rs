//! Codex rollout JSONL (plain or zstd), and the thread history database for
//! threads that no longer have a rollout file. Read only.

use crate::model::{Conversation, Message, Result, Role, sha256_hex, title_from};
use crate::time::parse_utc;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

/// Context and markers that Codex injects under the user role. The user typed none of it.
const INJECTED: [&str; 5] = [
    "<environment_context",
    "<user_instructions",
    "<permissions instructions",
    "<codex_internal_context",
    "# AGENTS.md instructions",
];

fn injected(text: &str) -> bool {
    let start = text.trim_start();
    let end = start.trim_end();
    INJECTED.iter().any(|p| start.starts_with(p))
        || start.starts_with("<image ")
        || start.starts_with("<image>")
        || start.starts_with("<image\n")
        || end == "</image>"
        // A loaded skill: the whole piece is one <skill> block with a name.
        || (start.starts_with("<skill>") && end.ends_with("</skill>") && start.contains("<name>"))
}

/// The text of a rollout file, decompressing `.zst` (which may hold several frames).
pub fn decode(path: &Path, bytes: &[u8]) -> Result<String> {
    if path.extension().is_none_or(|e| e != "zst") {
        return Ok(String::from_utf8(bytes.to_vec())?);
    }
    let mut source = bytes;
    let mut out = Vec::new();
    while !source.is_empty() {
        ruzstd::decoding::StreamingDecoder::new(&mut source)?.read_to_end(&mut out)?;
    }
    Ok(String::from_utf8(out)?)
}

/// Identity that survives a thread being continued or forked into another file.
fn message(role: Role, at_ms: i64, text: String) -> Message {
    message_with_occurrence(role, at_ms, text, 0)
}

fn message_with_occurrence(role: Role, at_ms: i64, text: String, occurrence: usize) -> Message {
    let seed = if occurrence == 0 {
        format!("{at_ms}\0{}\0{text}", role.as_str())
    } else {
        format!("{at_ms}\0{}\0{text}\0{occurrence}", role.as_str())
    };
    let hash = sha256_hex(seed.as_bytes());
    Message {
        id: hash[..24].to_owned(),
        role,
        at_ms,
        model: None,
        effort: None,
        text,
    }
}

fn conversation(id: String, messages: Vec<Message>) -> Conversation {
    let title = messages
        .iter()
        .find(|m| m.role == Role::User)
        .map(|m| title_from(&m.text))
        .unwrap_or_default();
    Conversation {
        service: "codex",
        account: "local".into(),
        id,
        title,
        messages,
    }
}

/// One rollout file. Several files may belong to the same thread.
pub fn parse(raw: &str) -> Result<Option<Conversation>> {
    // A session still being written may end in half a line. Take whole lines only.
    let complete = &raw[..raw.rfind('\n').map_or(0, |i| i + 1)];
    let (mut id, mut model, mut effort) = (None, None, None);
    // A forked subagent starts with a copy of its parent; that belongs to the parent.
    let mut own_from = 0;
    let mut messages: Vec<Message> = Vec::new();

    for (number, line) in complete.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_str(line) {
            Ok(record) => record,
            // A write cut off by a crash; Codex carried on at the next line.
            Err(e) if e.is_eof() => {
                eprintln!("Warning: torn line {} skipped", number + 1);
                continue;
            }
            Err(e) => return Err(format!("line {}: {e}", number + 1).into()),
        };
        let payload = &record["payload"];
        let text_of = |key: &str| payload[key].as_str().map(str::to_owned);
        let inherited = record["ordinal"].as_u64().is_some_and(|o| o < own_from);

        let (role, text) = match record["type"].as_str() {
            Some("session_meta") => {
                // Later ones describe the parent thread.
                if id.is_none() {
                    id = text_of("id");
                    own_from = payload["subagent_history_start_ordinal"]
                        .as_u64()
                        .unwrap_or(0);
                }
                continue;
            }
            Some("turn_context") => {
                model = text_of("model").or(model);
                effort = text_of("effort").or(effort);
                continue;
            }
            Some("event_msg")
                if matches!(
                    payload["type"].as_str(),
                    Some("task_started" | "task_complete" | "turn_aborted")
                ) =>
            {
                let mut data = serde_json::Map::new();
                for field in ["type", "turn_id", "duration_ms"] {
                    if !payload[field].is_null() {
                        data.insert(field.into(), payload[field].clone());
                    }
                }
                if !payload["error"].is_null() {
                    data.insert("error".into(), Value::Bool(true));
                }
                (Role::Task, Value::Object(data).to_string())
            }
            Some("response_item")
                if matches!(
                    payload["type"].as_str(),
                    Some(
                        "function_call"
                            | "custom_tool_call"
                            | "function_call_output"
                            | "custom_tool_call_output"
                    )
                ) =>
            {
                let mut data = serde_json::Map::new();
                for field in ["type", "call_id", "name", "status"] {
                    if let Some(v) = text_of(field) {
                        data.insert(field.into(), Value::String(v));
                    }
                }
                (Role::Execution, Value::Object(data).to_string())
            }
            Some("response_item") if payload["type"] == "message" => {
                let role = match payload["role"].as_str() {
                    Some("user") => Role::User,
                    Some("assistant") => Role::Ai,
                    Some("system" | "developer") => continue,
                    other => return Err(format!("unknown role {other:?}").into()),
                };
                let mut text = String::new();
                for part in payload["content"].as_array().into_iter().flatten() {
                    let piece = match part["type"].as_str() {
                        Some("input_text" | "output_text" | "text") => {
                            part["text"].as_str().unwrap_or_default()
                        }
                        Some("input_image") => "[image]",
                        other => return Err(format!("unknown content type {other:?}").into()),
                    };
                    if role == Role::Ai || !injected(piece) {
                        text.push_str(piece);
                    }
                }
                (role, text)
            }
            // Voice conversations.
            Some("realtime_item") => match payload["type"].as_str() {
                Some("transcript_segment") => {
                    let role = match payload["role"].as_str() {
                        Some("user") => Role::User,
                        Some("assistant") => Role::Ai,
                        other => return Err(format!("unknown voice role {other:?}").into()),
                    };
                    (role, text_of("text").ok_or("voice segment without text")?)
                }
                Some("realtime_session_started" | "realtime_session_closed") => continue,
                other => return Err(format!("unknown voice item {other:?}").into()),
            },
            // Tool calls, reasoning and UI event mirrors are not transcript messages.
            Some(
                "response_item"
                | "event_msg"
                | "compacted"
                | "world_state"
                | "inter_agent_communication_metadata"
                | "token_usage_record"
                | "retained_context",
            ) => continue,
            other => return Err(format!("unknown record type {other:?}").into()),
        };
        if text.is_empty() || inherited {
            continue;
        }
        let at_ms = record["timestamp"]
            .as_str()
            .and_then(parse_utc)
            .ok_or_else(|| format!("line {}: bad timestamp", number + 1))?;
        let mut new = message(role, at_ms, text);
        if role == Role::Ai {
            new.model = model.clone();
            new.effort = effort.clone();
        }
        messages.push(new);
    }

    if messages.is_empty() {
        return Ok(None);
    }
    Ok(Some(conversation(
        id.ok_or("no session_meta id")?,
        messages,
    )))
}

fn read_only(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(db)
}

/// Every known thread and the title Codex shows for it (empty if it has none).
pub fn threads(home: &Path) -> Result<HashMap<String, String>> {
    let path = home.join("state_5.sqlite");
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let db = read_only(&path)?;
    let mut columns = db.prepare("PRAGMA table_info(threads)")?;
    let fields = columns
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let title = match (fields.contains("name"), fields.contains("title")) {
        (true, true) => "coalesce(nullif(name, ''), title, '')",
        (true, false) => "coalesce(name,'')",
        (false, true) => "coalesce(title,'')",
        _ => "''",
    };
    let mut query = db.prepare(&format!("SELECT id, {title} FROM threads"))?;
    let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Threads that have messages in the history database but no rollout file.
pub fn history(
    home: &Path,
    wanted: &HashSet<&String>,
) -> Result<Vec<(String, Result<Option<Conversation>>)>> {
    let path = home.join("thread_history_1.sqlite");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let db = read_only(&path)?;
    let mut query = db.prepare(
        "SELECT item_type, created_at_ms, item_json FROM thread_items
         WHERE thread_id = ?1 AND item_type IN ('userMessage', 'agentMessage', 'commandExecution')
         ORDER BY rollout_ordinal",
    )?;
    let mut out = Vec::new();
    for &id in wanted {
        let rows: Vec<(String, i64, String)> = query
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let parsed = history_thread(id, rows);
        out.push((id.clone(), parsed));
    }
    Ok(out)
}

fn history_thread(id: &str, rows: Vec<(String, i64, String)>) -> Result<Option<Conversation>> {
    let mut messages = Vec::new();
    for (kind, at_ms, json) in rows {
        let item: Value = serde_json::from_str(&json)?;
        if kind == "commandExecution" {
            let key = item["id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or("execution without id")?;
            let mut detail = serde_json::Map::new();
            detail.insert("type".into(), Value::String(kind));
            if let Some(status) = item["status"].as_str() {
                detail.insert("status".into(), Value::String(status.into()));
            }
            for field in ["exitCode", "durationMs"] {
                if let Some(n) = item[field].as_i64() {
                    detail.insert(field.into(), n.into());
                }
            }
            messages.push(Message::execution(
                format!("history:{key}"),
                at_ms,
                Value::Object(detail).to_string(),
            ));
            continue;
        }
        let (role, text) = if kind == "agentMessage" {
            (
                Role::Ai,
                item["text"]
                    .as_str()
                    .ok_or("agent message without text")?
                    .to_owned(),
            )
        } else {
            let mut text = String::new();
            for part in item["content"].as_array().into_iter().flatten() {
                match part["type"].as_str() {
                    Some("text") => {
                        let piece = part["text"].as_str().unwrap_or_default();
                        if !injected(piece) {
                            text.push_str(piece);
                        }
                    }
                    Some("image" | "localImage") => text.push_str("[image]"),
                    Some("skill" | "mention") => {
                        text.push_str(&format!("[{}]", part["name"].as_str().unwrap_or_default()));
                    }
                    other => return Err(format!("unknown input type {other:?}").into()),
                }
            }
            (Role::User, text)
        };
        if !text.is_empty() {
            messages.push(message(role, at_ms, text));
        }
    }
    Ok((!messages.is_empty()).then(|| conversation(id.to_owned(), messages)))
}

/// What the user typed in threads whose transcript is gone; the replies are lost.
/// Uses the prompt history, else the first message kept in the thread index.
pub fn prompts(home: &Path, wanted: &HashSet<&String>) -> Result<Vec<Conversation>> {
    let mut typed: HashMap<String, Vec<Message>> = HashMap::new();
    let wanted_strs: HashSet<&str> = wanted.iter().map(|s| s.as_str()).collect();
    let mut dup_counts: HashMap<(String, i64, String), usize> = HashMap::new();
    let path = home.join("history.jsonl");
    if path.exists() {
        for line in std::fs::read_to_string(path)?.lines() {
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let (Some(id), Some(seconds), Some(text)) = (
                record["session_id"].as_str(),
                record["ts"].as_i64(),
                record["text"].as_str(),
            ) else {
                continue;
            };
            if wanted_strs.contains(id) && !text.is_empty() && !injected(text) {
                let at_ms = seconds * 1000;
                let occ_key = (id.to_owned(), at_ms, text.to_owned());
                let occ = *dup_counts
                    .entry(occ_key)
                    .and_modify(|n| *n += 1)
                    .or_insert(0);
                let new = message_with_occurrence(Role::User, at_ms, text.to_owned(), occ);
                typed.entry(id.to_owned()).or_default().push(new);
            }
        }
    }
    let index = home.join("state_5.sqlite");
    if index.exists() && !wanted.is_empty() {
        let db = read_only(&index)?;
        let available: bool = db.query_row("SELECT count(*)=2 FROM pragma_table_info('threads') WHERE name IN ('first_user_message','created_at')", [], |r| r.get(0))?;
        if available {
            let mut query = db.prepare(
                "SELECT first_user_message, created_at FROM threads
             WHERE id = ?1 AND first_user_message <> ''",
            )?;
            for &id in wanted {
                if typed.contains_key(id) {
                    continue;
                }
                let mut rows = query.query([id])?;
                if let Some(row) = rows.next()? {
                    let text: String = row.get(0)?;
                    if !injected(&text) {
                        let new = message(Role::User, row.get::<_, i64>(1)? * 1000, text);
                        typed.insert(id.clone(), vec![new]);
                    }
                }
            }
        }
    }
    Ok(typed
        .into_iter()
        .map(|(id, messages)| conversation(id, messages))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_same_second_duplicate_prompts_and_tightened_injected_filter() {
        assert!(!injected("<image_url> is a tag I am asking about"));
        assert!(injected("<image name=\"a.png\">"));
        assert!(injected("</image>"));
        let root = std::env::temp_dir().join(format!("nb-codex-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("history.jsonl"),
            "{\"session_id\":\"s1\",\"ts\":100,\"text\":\"ok\"}\n\
             {\"session_id\":\"s1\",\"ts\":100,\"text\":\"ok\"}\n",
        )
        .unwrap();
        let id = "s1".to_owned();
        let mut wanted = HashSet::new();
        wanted.insert(&id);
        let convs = prompts(&root, &wanted).unwrap();
        assert_eq!(convs.len(), 1);
        assert_eq!(convs[0].messages.len(), 2);
        assert_ne!(convs[0].messages[0].id, convs[0].messages[1].id);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn history_execution_keeps_metadata_only() {
    let item = serde_json::json!({"id":"job","status":"completed","exitCode":0,"durationMs":10,"command":"secret","aggregatedOutput":"secret"});
    let c = history_thread(
        "test",
        vec![("commandExecution".into(), 1000, item.to_string())],
    )
    .unwrap()
    .unwrap();
    let m = &c.messages[0];
    assert!(m.role == Role::Execution);
    assert_eq!(m.id, "history:job");
    assert!(!m.text.contains("secret"));
    assert_eq!(
        serde_json::from_str::<Value>(&m.text).unwrap()["exitCode"],
        0
    );
}
