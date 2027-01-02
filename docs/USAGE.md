# Notebooks: ашиглах заавар

Archive your AI conversations and memory locally, and prepare them for NotebookLM using a Rust CLI and Brave extension.

- Import local Codex, Claude Code, OpenCode and Antigravity CLI sessions.
- Import chats through seven web service adapters across multiple browser accounts.
- Archive supported AI memory and attachments with hash-checked file storage.
- Resume interrupted imports with account-specific checkpoints.
- Verify the database against stored files with `notebooks verify`.
- Publish to NotebookLM without a browser: the newest 100 chats as one note each, an older never-published backlog packed into verified text sources, old notes merged into sources when slots fill up, "Summ of …" rollover ([v0.3 note first](NOTE-FIRST.md)). Not yet qualified live.

[Detailed documentation](README-full.md)

[User Requirements](USER-REQUIREMENTS.md)

## Desktop app (Linux, Wayland/Hyprland)

One of:

```sh
./packaging/install.sh                 # current user, no root; `--remove` undoes it
cd packaging/arch && makepkg -si       # Arch package
```

Then open **Notebooks** from the launcher. One view: source cards (OpenAI, Google,
Anthropic, local tools) → Local SQLite → NotebookLM; click a card for its details.
Web chats are collected by the Brave extension; the app syncs the local tools, builds and
publishes. Numbers refresh at startup, after each task and on the refresh button.
`install.sh` registers the native messaging host itself; after `makepkg`, press
"Холболт бүртгэх" in Settings (or run `notebooks extension install`).

Keys: `F5` reload, `Ctrl+F` search, `Ctrl+,` settings, `Esc` close a popup, `Ctrl+Q`
quit. Right-click any field to paste. If the keep-alive timer was enabled before, switch
it off and on once to get the 8 minute interval.

Hyprland 0.55+ (`~/.config/hypr/hyprland.lua`), optional:

```lua
hl.bind("SUPER + N", hl.dsp.exec_cmd(os.getenv("HOME") .. "/.local/bin/notebooks-gui"))
hl.window_rule({ match = { class = "^notebooks$" }, float = true, size = "1100 720", center = true })
```

## Archive folder and accounts

```sh
notebooks home ~/Documents/Memory     # saved; the extension's native host uses it too
notebooks accounts
notebooks account default <id>
notebooks account plan <id> pro       # free|plus|pro|ultra20|ultra30
notebooks keepalive install           # systemd --user timer, every 8 minutes
```

`NOTEBOOKS_HOME` still overrides the saved folder. Changing the folder moves no files.
Rotating a session that a browser still uses may sign that browser out: capture from a
separate private window and close it before enabling the timer.

## Sync and publish settings

- `sync` reads only Codex and Agy files that changed since the last run. `NOTEBOOKS_FULL_SYNC=1` reads everything again.
- `NOTEBOOKS_PARALLEL=<n>` sets how many notes are written at once (default 8, 1–16). A 429 pauses all of them.
- `NOTEBOOKS_RECENT_NOTES=<n>` sets how many of the newest chats are always notes (default 100); `all` never packs a backlog.
- NotebookLM requests are retried after HTTP 429, and reads and updates also after 5xx or a lost connection.

## Search, automatic sync and upgrading to 0.4.0

```bash
notebooks search өнөөдөр миграц     # every word, in any message or title
notebooks autosync install          # local sources every hour (systemd --user)
notebooks autosync remove
```

- The desktop search box also looks inside messages.
- The extension syncs accounts with an open tab every hour.
- 0.4.0 upgrades the archive to schema 8 on first open. An older build refuses it, so copy
  `.data/archive.sqlite` first if you may go back.
- The first web sync after the upgrade reads every ChatGPT, Claude, Gemini and AI Studio
  chat once more, so citations, artifacts, canvas files and thinking are corrected.
- Reload the extension after installing.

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
