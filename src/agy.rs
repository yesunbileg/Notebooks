//! Agy (Antigravity CLI) transcripts: `brain/<id>/.system_generated/logs/`. Read only.

use crate::codex::whole_lines;
use crate::model::{Conversation, Message, Result, Role, title_from};
use crate::time::parse_utc;
use serde_json::Value;

/// What the user typed, without the metadata Agy wraps around it.
fn request(content: &str) -> Result<&str> {
    let (_, rest) = content
        .split_once("<USER_REQUEST>")
        .ok_or("user input without USER_REQUEST")?;
    // Agy may truncate a long input before its closing tag. Keep its
    // explicit truncation notice, but never guess at other malformed input.
    const TRUNCATED: &str = "The output was truncated because it was too long. Use a more targeted query or a smaller range to get the information you need.";
    if rest.trim_end().ends_with(TRUNCATED) && !rest.contains("<ADDITIONAL_METADATA>") {
        eprintln!("Warning: Agy reported truncated USER_REQUEST");
        return Ok(rest.trim());
    }
    let (text, _) = rest
        .rsplit_once("</USER_REQUEST>")
        .ok_or("unterminated USER_REQUEST")?;
    Ok(text.trim())
}

pub struct Parsed {
    pub conversation: Option<Conversation>,
    /// Lines that are not JSON. The rest of the session is still imported.
    pub damaged: Vec<String>,
}

pub fn parse(id: &str, raw: &[u8]) -> Result<Parsed> {
    let mut messages: Vec<Message> = Vec::new();
    let mut damaged = Vec::new();

    for (number, line) in whole_lines(raw).enumerate() {
        if line.is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_slice(line) {
            Ok(record) => record,
            Err(e) if e.is_eof() => {
                eprintln!("Warning: torn line {} skipped", number + 1);
                continue;
            }
            Err(e) => {
                damaged.push(format!("line {}: {e}", number + 1));
                continue;
            }
        };
        if matches!(record["status"].as_str(), Some("RUNNING" | "CANCELED")) {
            continue;
        }
        if let Some(calls) = record["tool_calls"].as_array() {
            for (i, call) in calls.iter().enumerate() {
                let step = record["step_index"].as_u64().ok_or("missing tool step")?;
                let at = record["created_at"]
                    .as_str()
                    .and_then(parse_utc)
                    .ok_or("invalid tool time")?;
                let name = call["name"].as_str().ok_or("missing tool name")?;
                messages.push(Message::execution(
                    format!("tool:{step}:{i}"),
                    at,
                    serde_json::json!({"name":name,"step_status":record["status"]}).to_string(),
                ));
            }
        }
        let content = record["content"].as_str().unwrap_or_default();
        let (role, text) = match record["type"].as_str() {
            Some("USER_INPUT") => {
                let mut text = request(content)?.to_owned();
                for _ in record["media"].as_array().into_iter().flatten() {
                    text.push_str("[media]");
                }
                (Role::User, text)
            }
            Some("PLANNER_RESPONSE") => (Role::Ai, content.to_owned()),
            // Tool results and harness notices.
            Some("GENERIC" | "SYSTEM_MESSAGE" | "ERROR_MESSAGE" | "CHECKPOINT") => continue,
            other => return Err(format!("unknown step type {other:?}").into()),
        };
        if text.is_empty() {
            continue;
        }
        let step = record["step_index"].as_u64().ok_or("step without index")?;
        messages.push(Message {
            id: step.to_string(),
            role,
            at_ms: record["created_at"]
                .as_str()
                .and_then(parse_utc)
                .ok_or_else(|| format!("line {}: bad timestamp", number + 1))?,
            model: record["model"].as_str().map(str::to_owned),
            effort: None,
            text,
        });
    }

    let title = messages
        .iter()
        .find(|m| m.role == Role::User)
        .map(|m| title_from(&m.text))
        .unwrap_or_default();
    let conversation = (!messages.is_empty()).then(|| Conversation {
        service: "agy",
        account: "local".into(),
        id: id.to_owned(),
        title,
        messages,
    });
    Ok(Parsed {
        conversation,
        damaged,
    })
}

#[test]
fn recover_only_explicitly_truncated_input() {
    let body = "hello\nThe output was truncated because it was too long. Use a more targeted query or a smaller range to get the information you need.";
    assert_eq!(request(&format!("<USER_REQUEST>{body}")).unwrap(), body);
    assert!(request("<USER_REQUEST>broken").is_err());
    assert!(request(&format!("<USER_REQUEST><ADDITIONAL_METADATA>{body}")).is_err());
}
