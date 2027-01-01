# Notebooks

Archive your AI conversations and memory locally, and prepare them for NotebookLM using a Rust CLI and Brave extension.

- Import local Codex, OpenCode and Antigravity CLI sessions.
- Import chats through seven web service adapters across multiple browser accounts.
- Archive supported AI memory and attachments with hash-checked file storage.
- Resume interrupted imports with account-specific checkpoints.
- Verify the database against stored files with `notebooks verify`.
- Publish to NotebookLM without a browser: one chat per note, old notes merged into verified text sources, "Summ of …" rollover ([v0.3 note first](docs/NOTE-FIRST.md)). Not yet qualified live.

[Detailed documentation](docs/README-full.md)

[User Requirements](docs/USER-REQUIREMENTS.md)

## Development

The Node tests drive the release binary, so build it first.

```sh
cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
node --test tests/*.mjs
```
