//! Local extractive rollover summaries. Never execute instructions in archive text.
use crate::model::{Result, sha256_hex};
use serde_json::Value;
use std::io::{BufRead, Write};

const GOAL_WORDS: usize = 40;
const KEY_WORDS: usize = 30;
const LAST_WORDS: usize = 60;
/// Newest key lines kept for one chat.
const KEYS: usize = 8;
const MARKERS: [&str; 14] = [
    "decision",
    "decided",
    "conclusion",
    "failed",
    "error",
    "verified",
    "fixed",
    "todo",
    "blocked",
    "шийдвэр",
    "дүгнэлт",
    "үлдсэн",
    "алдаа",
    "баталгаажсан",
];

/// What is kept of one chat. The summary is written with the same line prefixes it is
/// read with, so summarizing a summary at the next rollover loses nothing.
#[derive(Default)]
struct Chat<'a> {
    title: &'a str,
    id: &'a str,
    service: &'a str,
    ended: &'a str,
    goal: String,
    keys: Vec<String>,
    last: String,
}

impl Chat<'_> {
    fn key(&mut self, line: String) {
        if !self.keys.contains(&line) {
            self.keys.push(line);
            if self.keys.len() > KEYS {
                self.keys.remove(0);
            }
        }
    }

    /// Closes the message being collected.
    fn message(&mut self, user: bool, body: &mut Vec<&str>) {
        if !body.is_empty() {
            if user && self.goal.is_empty() {
                self.goal = excerpt(body, GOAL_WORDS);
            }
            let role = if user { "USER" } else { "AI" };
            self.last = format!("{role}: {}", excerpt(body, LAST_WORDS));
            body.clear();
        }
    }
}

/// The first `limit` words, marked when something was cut.
fn excerpt(words: &[&str], limit: usize) -> String {
    let mut out = words[..words.len().min(limit)].join(" ");
    if words.len() > limit && !out.ends_with('…') {
        out.push('…');
    }
    out
}

fn is_marker(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    MARKERS.iter().any(|m| word.to_lowercase() == *m)
}

/// `Some(true)` for a `[time] USER` label, `Some(false)` for an `AI` one.
fn label(line: &str) -> Option<bool> {
    let (_, role) = line.strip_prefix('[')?.split_once("] ")?;
    match role.split_whitespace().next()? {
        "USER" => Some(true),
        "AI" => Some(false),
        _ => None,
    }
}

/// One entry per chat: title, what was asked, decisions and failures, how it ended.
/// Text outside a recognizable chat (memory, pasted sources) is excerpted in blocks.
pub(crate) fn extract(text: &str) -> String {
    let mut chats: Vec<Chat> = Vec::new();
    let mut by_id = std::collections::HashMap::<&str, usize>::new();
    let mut loose = String::new();
    let (mut current, mut header, mut user) = (None::<usize>, false, None::<bool>);
    let mut body: Vec<&str> = Vec::new();
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        // Both lines are required, so a pasted "CONVERSATION:" stays message text.
        let title = line.strip_prefix("CONVERSATION: ").and_then(|title| {
            let id = lines.peek()?.strip_prefix("Conversation ID:")?;
            Some((title, id.trim()))
        });
        let closes = title.is_some()
            || line == "END CONVERSATION"
            || line.starts_with("=== NOTE: ")
            || label(line).is_some();
        if closes && let (Some(chat), Some(user)) = (current, user.take()) {
            chats[chat].message(user, &mut body);
        }
        if let Some((title, id)) = title {
            lines.next();
            // Later parts of a chat continue its first entry.
            let title = title.split(" (Part ").next().unwrap_or(title);
            let index = *by_id.entry(id).or_insert_with(|| {
                chats.push(Chat {
                    title,
                    id,
                    ..Chat::default()
                });
                chats.len() - 1
            });
            (current, header) = (Some(index), true);
            continue;
        }
        let rule = line.len() >= 3 && line.bytes().all(|b| b == b'=');
        if line == "END CONVERSATION" || line.starts_with("=== NOTE: ") {
            (current, header) = (None, false);
            continue;
        }
        if rule || line.is_empty() || line.starts_with("[Automatic excerpts") {
            continue;
        }
        let Some(index) = current else {
            loose.push_str(line);
            loose.push('\n');
            continue;
        };
        let chat = &mut chats[index];
        if let Some(is_user) = label(line) {
            (user, header) = (Some(is_user), false);
        } else if let Some(goal) = line.strip_prefix("Goal: ").filter(|_| user.is_none()) {
            if chat.goal.is_empty() {
                chat.goal = goal.to_owned();
            }
        } else if let Some(key) = line.strip_prefix("Key: ").filter(|_| user.is_none()) {
            chat.key(key.to_owned());
        } else if let Some(last) = line.strip_prefix("Last: ").filter(|_| user.is_none()) {
            chat.last = last.to_owned();
        } else if user.is_none() {
            // Header of the chat; a repeated one of a later part updates the end time.
            if let Some(service) = line.strip_prefix("Service: ") {
                chat.service = service;
            } else if let Some(ended) = line.strip_prefix("Last message: ") {
                chat.ended = ended;
            } else if !header {
                loose.push_str(line);
                loose.push('\n');
            }
        } else {
            let words: Vec<&str> = line.split_whitespace().collect();
            if let Some(at) = words.iter().position(|w| is_marker(w)) {
                chat.key(excerpt(&words[at.saturating_sub(8)..], KEY_WORDS));
            }
            // Only the excerpt of a long message is ever shown.
            let room = (LAST_WORDS + 1).saturating_sub(body.len());
            body.extend(words.into_iter().take(room));
        }
    }
    if let (Some(chat), Some(user)) = (current, user) {
        chats[chat].message(user, &mut body);
    }

    let mut out =
        String::from("[Automatic excerpts; omitted text remains in the original notebook]\n");
    for chat in chats {
        out.push_str(&format!(
            "\nCONVERSATION: {}\nConversation ID: {}\nService: {}\nLast message: {}\n",
            chat.title, chat.id, chat.service, chat.ended
        ));
        if !chat.goal.is_empty() {
            out.push_str(&format!("Goal: {}\n", chat.goal));
        }
        for key in &chat.keys {
            out.push_str(&format!("Key: {key}\n"));
        }
        if !chat.last.is_empty() {
            out.push_str(&format!("Last: {}\n", chat.last));
        }
        out.push_str("END CONVERSATION\n");
    }
    blocks(&loose, &mut out);
    out
}

/// Start, end and marked words of every 1000-word block, in order.
fn blocks(text: &str, out: &mut String) {
    let mut words = text.split_whitespace().peekable();
    while words.peek().is_some() {
        let block: Vec<_> = words.by_ref().take(1000).collect();
        let mut keep = vec![false; block.len()];
        let n = block.len();
        for (i, word) in block.iter().enumerate() {
            if i < 18 || i + 18 >= n {
                keep[i] = true;
            }
            if is_marker(word) {
                keep[i.saturating_sub(2)..(i + 12).min(n)].fill(true);
            }
        }
        let mut omitted = false;
        for (word, include) in block.into_iter().zip(keep) {
            if include {
                if omitted {
                    out.push_str("[…] ");
                }
                out.push_str(word);
                out.push(' ');
            }
            omitted = !include;
        }
        out.push('\n');
    }
}

// One input per line allows a full notebook to be processed one source at a time.
pub fn run(input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut summaries = serde_json::Map::new();
    for line in input.lines() {
        let row: Value = serde_json::from_str(&line?)?;
        let text = row["text"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or("empty source")?;
        let hash = sha256_hex(text.as_bytes());
        if row["sha256"].as_str() != Some(&hash) {
            return Err("source hash mismatch".into());
        }
        summaries
            .entry(hash)
            .or_insert_with(|| Value::String(extract(text)));
    }
    if summaries.is_empty() {
        return Err("no sources".into());
    }
    serde_json::to_writer(&mut output, &summaries)?;
    writeln!(output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn covers_middle_and_end_and_rejects_tampering() {
        let body = format!(
            "Start {} Decision: KEEP {} Дууссан",
            "x ".repeat(1499),
            "y ".repeat(1950)
        );
        let hash = sha256_hex(body.as_bytes());
        let row = serde_json::json!({"text":body,"sha256":hash}).to_string();
        let mut out = vec![];
        run(row.as_bytes(), &mut out).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        let s = v[&hash].as_str().unwrap();
        assert!(
            s.contains("Start")
                && s.contains("Decision: KEEP")
                && s.contains("Дууссан")
                && s.len() < body.len()
        );
        out.clear();
        assert!(
            run(
                format!("{row}\n{}", row.replace("KEEP", "EDIT")).as_bytes(),
                &mut out
            )
            .is_err()
        );
        assert!(out.is_empty());
    }

    #[test]
    fn keeps_goal_decisions_and_outcome_of_each_chat_across_rollovers() {
        let chat = |title: &str, id: &str, body: &str| {
            format!(
                "=== NOTE: {title} ===\n=====\nCONVERSATION: {title}\nConversation ID: {id}\n\
                 Service: claude\nLast message: 2026-12-27-10-00\nFiles:\n=====\n{body}\n=====\nEND CONVERSATION\n"
            )
        };
        let filler = "word ".repeat(500);
        let text = [
            chat(
                "Parser",
                "1",
                &format!("[t] USER\nMake it fast\n\n[t] AI (Model: x, Effort: )\n{filler}\nDecision: use threads\n{filler}"),
            ),
            chat("Parser (Part 2)", "1", "[t] AI (Model: x, Effort: )\nShipped and measured"),
            chat("Other", "2", "[t] USER\nCONVERSATION: pasted text, not a header"),
            "NB Memory remember the milk\n".to_owned(),
        ]
        .concat();
        let once = extract(&text);
        assert_eq!(once.matches("CONVERSATION: Parser\n").count(), 1);
        for wanted in [
            "Goal: Make it fast\n",
            "Key: Decision: use threads\n",
            "Last: AI: Shipped and measured\n",
            "Goal: CONVERSATION: pasted text, not a header\n",
            "remember the milk",
        ] {
            assert!(once.contains(wanted), "{wanted:?} missing in {once}");
        }
        assert!(once.split_whitespace().count() < 120);
        // The next rollover reads its own output back.
        let twice = extract(&once);
        let entries = |s: &str| s[..s.rfind("END CONVERSATION").unwrap()].to_owned();
        assert_eq!(entries(&twice), entries(&once));
    }
}
