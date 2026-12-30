//! Prepare a rollover from a complete source snapshot without contacting Google.
use crate::{
    model::{Result, sha256_hex},
    pack::{MAX_SOURCES, USABLE_SOURCE_LIMIT},
    summ::extract,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, Write},
};

fn part(title: String, text: String) -> Value {
    json!({"title":title,"sha256":sha256_hex(text.as_bytes()),"text":text})
}

pub fn plan(input: impl BufRead, mut output: impl Write) -> Result<()> {
    let mut lines = input.lines();
    let header: Value = serde_json::from_str(&lines.next().ok_or("missing notebook")??)?;
    let title = header["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("missing title")?;
    let notebook = header["notebook_id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("missing notebook id")?;
    let ids = header["source_ids"]
        .as_array()
        .filter(|a| a.len() == MAX_SOURCES)
        .ok_or("expected full notebook inventory")?;
    let mut wanted = HashSet::new();
    for id in ids {
        let id = id
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("invalid source id")?;
        if !wanted.insert(id) {
            return Err("duplicate source id".into());
        }
    }
    let mut coverage = vec![];
    let mut memory = vec![];
    let mut excerpts = String::new();
    for line in lines {
        let row: Value = serde_json::from_str(&line?)?;
        let id = row["id"].as_str().ok_or("missing source id")?;
        if !wanted.remove(id) {
            return Err("unknown or repeated source".into());
        }
        let text = row["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("empty source")?;
        let hash = sha256_hex(text.as_bytes());
        if row["sha256"].as_str() != Some(&hash) {
            return Err("source digest mismatch".into());
        }
        let is_memory = row["memory"].as_bool().ok_or("missing memory flag")?;
        coverage.push(json!({"id":id,"sha256":hash,"memory":is_memory}));
        if is_memory {
            if text.split_whitespace().count() > 500_000 || text.encode_utf16().count() > 1_000_000
            {
                return Err("oversized memory".into());
            }
            let n = memory.len() + 1;
            memory.push(part(
                if n == 1 {
                    "NB Memory".into()
                } else {
                    format!("NB Memory {n}")
                },
                text.into(),
            ));
        } else {
            excerpts.push_str(&format!(
                "Source {}\n{}",
                serde_json::to_string(id)?,
                extract(text)
            ));
        }
    }
    if !wanted.is_empty() || excerpts.is_empty() {
        return Err("incomplete source coverage".into());
    }
    let mut parts = vec![];
    let base = format!("Summ of {title}");
    let mut start = 0;
    let mut words = 0;
    let mut space = true;
    for (i, ch) in excerpts.char_indices() {
        if space && !ch.is_whitespace() {
            if words == 500_000 {
                parts.push(excerpts[start..i].to_owned());
                start = i;
                words = 0;
            }
            words += 1;
        }
        space = ch.is_whitespace();
    }
    parts.push(excerpts[start..].to_owned());
    if parts.len() + memory.len() >= USABLE_SOURCE_LIMIT {
        return Err("no room for next pack".into());
    }
    let summaries: Vec<_> = parts
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            part(
                if i == 0 {
                    base.clone()
                } else {
                    format!("{base} {}", i + 1)
                },
                s,
            )
        })
        .collect();
    serde_json::to_writer(
        &mut output,
        &json!({"old_notebook_id":notebook,"title":base,"coverage":coverage,"summaries":summaries,"memory":memory,"verified":false}),
    )?;
    writeln!(output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_snapshot_preserves_memory_and_rejects_partial_output() {
        let ids: Vec<_> = (0..50).map(|i| i.to_string()).collect();
        let mut lines = vec![json!({"title":"Old","notebook_id":"n","source_ids":ids}).to_string()];
        for id in &ids {
            let body = format!("text {id}");
            lines.push(
                json!({"id":id,"memory":id=="49","text":body,"sha256":sha256_hex(body.as_bytes())})
                    .to_string(),
            );
        }
        let mut out = vec![];
        plan(lines.join("\n").as_bytes(), &mut out).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["coverage"].as_array().unwrap().len(), 50);
        assert_eq!(v["memory"][0]["text"], "text 49");
        assert_eq!(v["summaries"][0]["title"], "Summ of Old");
        assert!(
            !v["summaries"][0]["text"]
                .as_str()
                .unwrap()
                .contains("text 49")
        );
        assert_eq!(v["verified"], false);
        let last = lines.pop().unwrap();
        for tail in [
            String::new(),
            lines[1].clone(),
            last.replace("text 49", "changed"),
        ] {
            out.clear();
            let input = format!("{}\n{tail}", lines.join("\n"));
            assert!(plan(input.as_bytes(), &mut out).is_err());
            assert!(out.is_empty());
        }
    }
}
