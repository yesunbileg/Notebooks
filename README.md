# Notebooks

Archive your AI conversations and memory locally, and prepare them for NotebookLM using a Rust CLI and Brave extension.

- Import local Codex, OpenCode and Antigravity CLI sessions.
- Import chats through seven web service adapters across multiple browser accounts.
- Archive supported AI memory and attachments with hash-checked file storage.
- Resume interrupted imports with account-specific checkpoints.
- Verify the database against stored files with `notebooks verify`.
- Publish to NotebookLM without a browser: the newest 100 chats as one note each, an older never-published backlog packed into verified text sources, old notes merged into sources when slots fill up, "Summ of …" rollover ([v0.3 note first](docs/NOTE-FIRST.md)). Not yet qualified live.

[Detailed documentation](docs/README-full.md)

[User Requirements](docs/USER-REQUIREMENTS.md)

## Desktop app (Linux)

```sh
cargo build --release --locked -p notebooks -p notebooks-gui
target/release/notebooks-gui          # needs the `notebooks` CLI beside it or on PATH
```

Arch Linux: `cd packaging/arch && makepkg -si`. Point the browser's native messaging
manifest at `/usr/bin/notebooks` if you switch to the packaged binary.

## Archive folder and accounts

```sh
notebooks home ~/Documents/Memory     # saved; the extension's native host uses it too
notebooks accounts
notebooks account default <id>
notebooks account plan <id> pro       # free|plus|pro|ultra20|ultra30
notebooks keepalive install           # systemd --user timer, every 10 minutes
```

`NOTEBOOKS_HOME` still overrides the saved folder. Changing the folder moves no files.
Rotating a session that a browser still uses may sign that browser out: capture from a
separate private window and close it before enabling the timer.

## Sync and publish settings

- `sync` reads only Codex and Agy files that changed since the last run. `NOTEBOOKS_FULL_SYNC=1` reads everything again.
- `NOTEBOOKS_RECENT_NOTES=<n>` sets how many of the newest chats are always notes (default 100); `all` never packs a backlog.
- NotebookLM requests are retried after HTTP 429, and reads and updates also after 5xx or a lost connection.

## Benchmark

```sh
cargo build --release
node scripts/bench.mjs target/release/notebooks   # [codex sessions] [agy sessions]
```

2,500 generated sessions (50,000 messages), 4-core Linux, compared with commit `a2d5c8b`:

| `sync`               | Before     | After  |
| -------------------- | ---------- | ------ |
| First                | 4.2–4.7 s  | 1.9 s  |
| Unchanged            | 0.8–0.9 s  | 0.09 s |
| 1% of files appended | 0.8–0.9 s  | 0.27 s |

## Development

The Node tests drive the release binary, so build it first.

```sh
cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
node --test tests/*.mjs
```
