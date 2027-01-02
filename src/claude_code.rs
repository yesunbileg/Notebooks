//! Claude Code session logs: `<config>/projects/<project>/<session>.jsonl`, with the
//! subagents of a session under `<session>/subagents/`. Only typed text is a message.

use crate::model::{Conversation, Message, Result, Role, title_from};
use crate::time::parse_utc;
use serde_json::Value;

/// Text of a message: a plain string, or the `text` blocks of a list. Thinking, tool
/// calls and tool results are not part of the transcript.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str(),
                Some("image") => Some("[image]"),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `agent` is the file name of a subagent log; `None` for the session itself.
pub fn parse(raw: &[u8], session: &str, agent: Option<&str>) -> Result<Option<Conversation>> {
    let mut messages = Vec::new();
    let (mut custom, mut summary) = (None, None);
    for (number, line) in raw.split(|&b| b == b'\n').enumerate() {
        let number = number + 1;
        if line.trim_ascii().is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_slice(line) {
            Ok(record) => record,
            // The last line may still be being written.
            Err(e) if e.is_eof() => continue,
            Err(e) => return Err(format!("line {number}: {e}").into()),
        };
        let role = match record["type"].as_str() {
            Some("user") => Role::User,
            Some("assistant") => Role::Ai,
            Some("custom-title") => {
                custom = record["customTitle"].as_str().map(str::to_owned);
                continue;
            }
            Some("summary" | "ai-title") => {
                summary = record["summary"]
                    .as_str()
                    .or_else(|| record["aiTitle"].as_str())
                    .map(str::to_owned);
                continue;
            }
            _ => continue,
        };
        // Injected context and compaction summaries were not typed by anyone.
        if record["isMeta"] == true || record["isCompactSummary"] == true {
            continue;
        }
        let text = text_of(&record["message"]["content"]);
        if text.trim().is_empty() {
            continue;
        }
        let id = record["uuid"]
            .as_str()
            .ok_or_else(|| format!("line {number}: message without uuid"))?;
        let at_ms = record["timestamp"]
            .as_str()
            .and_then(parse_utc)
            .ok_or_else(|| format!("line {number}: bad timestamp"))?;
        messages.push(Message {
            id: id.to_owned(),
            role,
            at_ms,
            model: record["message"]["model"].as_str().map(str::to_owned),
            effort: None,
            text,
        });
    }
    if messages.is_empty() {
        return Ok(None);
    }
    let title = custom.or(summary).unwrap_or_else(|| {
        messages
            .iter()
            .find(|m| m.role == Role::User)
            .map(|m| m.text.clone())
            .unwrap_or_default()
    });
    let id = match agent {
        Some(agent) => {
            messages.push(Message::parent(session, messages[0].at_ms));
            format!("{session}/{agent}")
        }
        None => session.to_owned(),
    };
    Ok(Some(Conversation {
        service: "claude_code",
        account: "local".into(),
        id,
        title: title_from(&title),
        messages,
    }))
}

/// `CLAUDE.md` of the user, kept as this tool's instructions.
pub fn memory(home: &std::path::Path) -> Result<Vec<(&'static str, String)>> {
    let body = match std::fs::read_to_string(home.join("CLAUDE.md")) {
        Ok(body) => body,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    Ok(vec![("instructions", body)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_typed_text_only_and_links_a_subagent_to_its_session() {
        let line = |v: Value| format!("{v}\n");
        let at = "2026-01-02T03:04:05.000Z";
        let log = [
            line(json!({"type":"user","uuid":"u1","timestamp":at,"message":{"content":"Сайн уу"}})),
            line(json!({"type":"user","uuid":"m","timestamp":at,"isMeta":true,"message":{"content":"context"}})),
            line(json!({"type":"user","uuid":"t","timestamp":at,"message":{"content":[{"type":"tool_result","content":"x"}]}})),
            line(json!({"type":"assistant","uuid":"a1","timestamp":at,"message":{"model":"m","content":[
                {"type":"thinking","thinking":"hidden"},{"type":"text","text":"Answer"}]}})),
            "{\"type\":\"assis".to_owned(),
        ]
        .concat();
        let main = parse(log.as_bytes(), "s", None).unwrap().unwrap();
        let texts: Vec<_> = main.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["Сайн уу", "Answer"]);
        assert_eq!((main.id.as_str(), main.title.as_str()), ("s", "Сайн уу"));
        let child = parse(log.as_bytes(), "s", Some("agent-1"))
            .unwrap()
            .unwrap();
        assert_eq!(child.id, "s/agent-1");
        let parent = child.messages.last().unwrap();
        assert!(parent.role == Role::Parent && parent.text == "s");
    }
}
