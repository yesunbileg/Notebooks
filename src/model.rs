//! Types shared by every source adapter. A new source only has to produce these.

use sha2::{Digest, Sha256};
use std::error::Error;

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
}

impl Message {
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
            Role::User => "USER",
            Role::Ai => "AI",
            Role::Task => "TASK",
            Role::Execution => "EXECUTION",
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One line, at most 80 characters.
pub fn title_from(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(80).collect()
}
