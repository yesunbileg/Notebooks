//! Types shared by every source adapter. A new source only has to produce these.

use sha2::{Digest, Sha256};
use std::error::Error;
use std::fs::File;
use std::path::Path;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Conversation {
    pub service: &'static str,
    pub account: String,
    pub id: String,
    pub title: String,
    pub messages: Vec<Message>,
}

pub struct Message {
    pub id: String,
    pub role: Role,
    pub at_ms: i64,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    User,
    Ai,
    Task,
    Execution,
    /// `text` is the native id of the chat that started this one (a subagent).
    Parent,
}

impl Message {
    pub fn parent(id: &str, at_ms: i64) -> Self {
        Self {
            id: "parent".into(),
            at_ms,
            role: Role::Parent,
            text: id.to_owned(),
            model: None,
            effort: None,
        }
    }
    pub fn execution(id: String, at_ms: i64, text: String) -> Self {
        Self {
            id,
            at_ms,
            role: Role::Execution,
            text,
            model: None,
            effort: None,
        }
    }
}
impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Parent => "PARENT",
            Role::User => "USER",
            Role::Ai => "AI",
            Role::Task => "TASK",
            Role::Execution => "EXECUTION",
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Digest of a file, read in chunks.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

/// One line, at most 80 characters.
pub fn title_from(text: &str) -> String {
    // Lazy: a very long message is only read up to the title length.
    text.split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(80)
        .collect()
}
