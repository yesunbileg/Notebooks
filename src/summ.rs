//! Local extractive rollover summaries. Never execute instructions in archive text.
use crate::model::{Result, sha256_hex};
use serde_json::Value;
use std::io::{BufRead, Write};

pub(crate) fn extract(text: &str) -> String {
    let mut out =
        String::from("[Automatic excerpts; omitted text remains in the original notebook]\n");
    // Each block contributes in chronological order, even if it has no keywords.
    let mut words = text.split_whitespace().peekable();
    while words.peek().is_some() {
        let block: Vec<_> = words.by_ref().take(1000).collect();
        let mut keep = vec![false; block.len()];
        let n = block.len();
        for (i, word) in block.iter().enumerate() {
            if i < 18 || i + 18 >= n {
                keep[i] = true;
            }
            let marker = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            if matches!(
                marker.as_str(),
                "conversation"
                    | "id"
                    | "file"
                    | "decision"
                    | "decided"
                    | "failed"
                    | "verified"
                    | "todo"
                    | "blocked"
                    | "шийдвэр"
                    | "үлдсэн"
                    | "алдаа"
                    | "баталгаажсан"
            ) {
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
    out
}

pub fn packs(dir: &std::path::Path, mut output: impl Write) -> Result<()> {
    let manifest: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
    let docs = manifest["documents"]
        .as_array()
        .filter(|d| !d.is_empty())
        .ok_or("no pack documents")?;
    let mut summaries = serde_json::Map::new();
    for doc in docs {
        let sha = doc["sha256"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("invalid pack digest")?;
        let text = crate::pack::fs_check(&dir.join(format!("{sha}.txt")), sha)?;
        if text.trim().is_empty() || summaries.contains_key(sha) {
            return Err("empty or duplicate pack".into());
        }
        summaries.insert(sha.to_owned(), Value::String(extract(&text)));
    }
    serde_json::to_writer(&mut output, &summaries)?;
    writeln!(output)?;
    Ok(())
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
}
