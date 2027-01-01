//! The four screens. They read a snapshot and push actions; nothing here does I/O.

mod accounts;
mod overview;
mod publish;
mod settings;

pub use accounts::accounts;
pub use overview::overview;
pub use publish::publish;
pub use settings::settings;

/// A CLI command line as owned words.
fn command(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}
