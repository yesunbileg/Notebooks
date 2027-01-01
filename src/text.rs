//! Splitting and cleaning of published text.
use serde_json::Value;

/// Split on character boundaries, counting a continued word in each part.
pub(crate) fn split_text(text: &str, max_units: usize, max_words: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut units, mut words) = (0, 0, 0);
    let mut space = true;
    for (i, ch) in text.char_indices() {
        if units + ch.len_utf16() > max_units
            || (space && !ch.is_whitespace() && words == max_words)
        {
            parts.push(&text[start..i]);
            start = i;
            units = 0;
            words = 0;
            space = true;
        }
        units += ch.len_utf16();
        words += usize::from(space && !ch.is_whitespace());
        space = ch.is_whitespace();
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

/// Published source text rejects control characters. The archive keeps the original.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // ANSI terminal sequence, for example "ESC [ 31 m".
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
                chars.next_if(|c| matches!(c, '@'..='~'));
            }
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\t' | '\n' => out.push(c),
            '\u{0}'..='\u{1f}' | '\u{e000}'..='\u{f8ff}' => {}
            _ => out.push(c),
        }
    }
    out
}

/// Replaces the attachment bookkeeping that Gemini and AI Studio append to a message
/// with readable file lines. Unknown metadata is kept as it is; SQLite keeps the original.
pub fn project_files(service: &str, message: String) -> String {
    if !matches!(service, "gemini" | "ai_studio") {
        return message;
    }
    let Some((prefix, meta)) = message.rsplit_once("\nAttachment metadata: ") else {
        return message;
    };
    let Ok(files) = serde_json::from_str::<Vec<Value>>(meta) else {
        return message;
    };
    if files.is_empty() {
        return message;
    }
    let mut out = prefix.to_owned();
    for f in files {
        let line = match (service, f["source"].as_str(), f["status"].as_str()) {
            ("gemini", Some("gemini_generated_image"), Some("blocked_cors_reencoded")) => {
                format!("File: {} | ID: ", f["name"].as_str().unwrap_or_default())
            }
            ("ai_studio", Some("ai_studio_drive_ref"), Some("blocked_drive_auth")) => {
                let Some(id) = f["id"].as_str() else {
                    return message;
                };
                if prefix.contains(&format!("[Drive image: {id}]"))
                    || prefix.contains(&format!("[Drive file: {id}]"))
                {
                    continue;
                }
                format!("Drive ID: {id}")
            }
            _ => return message,
        };
        if line.chars().any(char::is_control) {
            return message;
        }
        out.push('\n');
        out.push_str(&line);
    }
    out
}
