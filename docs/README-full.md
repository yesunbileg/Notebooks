# Notebooks

Personal AI Archive & NotebookLM System. Rust CLI and browser adapters.

    cargo build --release --locked
    target/release/notebooks setup    # creates ~/Memory (override: NOTEBOOKS_HOME)
    target/release/notebooks sync     # reads Codex, OpenCode and Agy, sources are not modified
    target/release/notebooks build    # writes new chat parts to ~/Memory/.data/outbox
    target/release/notebooks pack
    target/release/notebooks status
    target/release/notebooks verify   # compares the database with every file it names

Each successful `pack` saves the manifest digest in `.data/pack-manifest.sha256`.
Keep it with the archive so read-only `verify` can detect a changed manifest
or a missing packs directory. Older archives gain this check on the next `pack`.

Archived sessions, Codex backups and recovery copies, and OpenCode backup
databases are read too. OpenCode is read from the 2.x and 1.x databases and from
the older `storage/` and `project/<name>/storage/` JSON files; a database wins
over JSON for the same session. Codex `AGENTS.md`, `AGENTS.override.md`,
`memories/` and `memories_v2/` are saved as Codex memory, so they reach NB Memory.

For missing Codex rollouts, history recovery keeps available messages and command execution metadata (ID, timestamp, status, exit code and duration). Activity alone does not suppress prompt recovery. Command arguments and output are excluded. Agy inputs ending in its explicit truncation notice retain that notice. Other unterminated inputs still fail.

Sources: `$CODEX_HOME` (default `~/.codex`), `$AGY_HOME`
(default `~/.gemini/antigravity-cli`) and
`$XDG_DATA_HOME/opencode/opencode.db` (default `~/.local/share`).

Unknown data is reported as `Failed` and skipped, never guessed.
A Codex or Agy line torn by a crash, even inside a character, is skipped with a
warning. Another damaged Agy line is reported as `Failed` and the other lines
are still imported. File names too long for the file system are shortened on
disk; the database and documents keep the full name.

## Local archive

Files/ is reserved for web attachments. Local chats keep their text unmasked.
Codex and Agy source snapshots can contain embedded data. Set NOTEBOOKS_LOCAL_RAW=0
to skip future snapshots without deleting existing files. OpenCode is read directly.
Additional Agy backup trees containing brain/ can be supplied via AGY_BACKUP_ROOTS
(colon separated). The live step wins on overlapping session and step IDs.

Schema 2 records Codex task events and tool calls/results, OpenCode tool and shell
metadata, and Agy tool names separately from the transcript. No command arguments
or output bodies are added to activity. Events are not counts of unique tool runs.
Activity-only sessions are excluded from the transcript count.

Build caps each part at 1,000,000 UTF-16 units including framing. An oversized
message links to its first part. Continuations follow in numeric part order.
All parts of a conversation commit together. Use the part table as the inventory.
Pending means unbuilt locally. No network publication is performed.

Missing coverage includes encrypted agent payloads and sources whose original
messages are no longer stored. The older OpenCode layouts are tested with
constructed data that follows the upstream schema, not with a real old install.

## Manual browser import

The unpacked extension is in extension/. Use Brave Developer mode → Load
unpacked. Register org.yesko.notebooks.json in
~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/ with name
org.yesko.notebooks, type stdio, absolute release executable path, and allowed
origin chrome-extension://oejidfnaopibkcalmohifcjeidgfangk/. Keep the manifest
key stable. The real popup still needs live UI qualification.
Choose accounts independently from Google, OpenAI and Anthropic. Select
Skip to exclude a company, or Clear to start with nothing selected. A
single account can supply several sources. Sync, Resume and Memory only
use the sources selected when you start. If a selected source is no longer
available, refresh before trying again.

Default discovery includes Claude, ChatGPT, Gemini and AI Studio.
ChatGPT Dots appears only when its endpoint exists and lists an item.
Claude Duet appears only when an active or archived conversation explicitly
identifies its platform as DUET or CLAUDE_DUET. Codex Web requires a listed
task. A shared login alone does not add these services to Sync all. The Dots
endpoint returned 404 on the only live account probed, so its response shape is
unverified and an unknown shape stops that source.
All open tabs in this Brave profile are discovered, including native containers.
Requests execute in each selected tab's MAIN world, never in a shared/default cookie jar.
Accounts are grouped by service and verified Account ID (Claude includes organization ID).
Verified email labels are for display only; repeated tabs for the same account
do not create multiple imports. A changed or unavailable
tab cannot be used to import another account. All syncs accounts in parallel (1–16, default 4);
an unknown response stops only the affected account, and Resume continues its pending work.
Closed containers/accounts are not discovered until an authenticated supported tab is open.
All reuses acknowledged chats when the provider reports the same update
revision and title. Unversioned chats are fetched again. An unreadable chat
remains pending while the extension processes the rest of that account, and
the chats that did import are still prepared. This includes a chat the native
host rejects. A locked or damaged archive or a full disk still stops the batch.
Network failures are retried twice. A 429 pauses that account only; the pause is
stored and grows from 30 seconds to 10 minutes. If at least 10 and more than a
fifth of the previously listed chats disappear, the popup warns; nothing is
deleted. Gemini and AI Studio chats with an unchanged last-activity time are not
read again.
Resume retries pending chats. If memory failed separately, use Memory to retry.
Separate browser profiles require their own installed extension and manual sync.
The Memory button syncs supported memory without chat import. Claude/Duet
shared memory is deduplicated; ChatGPT Memory and Custom Instructions and
Gemini Saved Info are supported. Unknown timestamps stay blank. Gemini
generated-image originals and AI Studio Drive attachments are metadata-only
where original bytes cannot be verified. AI Studio memory is unsupported.
A new response shape stops the affected account. Claude fetches originals and generated outputs via same-origin web requests.
The Rust host checks the length and SHA-256 of each file before linking it.
Schema 3 stores one physical copy per hash in Files/YYYY-MM and keeps the
original names on links. A generated file with no unique message match
appears only in the conversation header. Web file transfers larger than 4 MiB use bounded 4 MiB chunks, staged in
.data/incoming. ChatGPT uses validated HTTP 206 Content-Range responses and
checks each chunk digest; Claude splits the validated browser Blob. A still-live
ChatGPT transfer can resume its staged range offset after a timeout, using its
original signed URL and strong ETag. An incomplete new chat is never built; the incomplete file is never linked. Rust verifies
the complete SHA-256 and length before publishing; replays verify existing files. The popup prepares local packs and refreshes the database
backup after import. Publication is separate.

For manual imports, set state.expectedService to select a same-origin adapter (including claude_duet, chatgpt_codex or chatgpt_dots). The manual runner accepts AI Studio at aistudio.google.com. A denied ChatGPT file download is deferred only after an identity recheck and leaves the chat pending. Other 403 errors stop the run.

An alternative path uses Playwriter with a selected tab in state.c and
manual.mjs in this directory. Each invocation runs up to state.batch (default 3)
chats. A fresh run uses state.restart=true once; otherwise it resumes the
account-specific inventory and durable, per-chat checkpoint in schema 4.
The popup background worker continues a manual sync after the popup closes.
No automatic scheduler runs. For ChatGPT, run
`./run-chatgpt.sh SESSION_ID [MAX_LOOPS]` to resume an existing checkpoint;
the runner resolves the account from the archive. Set RUN_ID or ACCT when more
than one incomplete checkpoint matches. The browser identity must match.
Use state.repoDir or NOTEBOOKS_REPO for a different checkout path.

The popup and manual.mjs both prepare packs after a complete import. For
local CLI sync run notebooks build followed by notebooks pack to assemble
hash-checked local text in ~/Memory/.data/packs. Only manifest.json lists
current packs. Local preparation can exceed 48 packs. The 48-source limit
applies to each destination notebook, with two slots reserved for memory and
compaction. Memory has a separate `.data/memory-manifest.json`. Each
published memory part includes a SHA-256 footer within the size limit.
If an older local part exceeds the limit, run Memory sync again to rebuild
the parts. The publisher stops before replacing or removing memory when
the existing content does not match its footer. Inspect the remote copy
for edits before retrying.
Test with cargo test --release --locked, cargo clippy --all-targets --locked
-- -D warnings, cargo build --release --locked, and node --test tests/*.mjs. The JavaScript integration tests exercise chunked/ranged files and 13 distinct
accounts, duplicate tabs, signed-out tabs, account switches, identical native
chat IDs, interrupted transfer, and replay against an isolated Rust archive.
Prepared means local only. See [STAGE2.md](../STAGE2.md) for external verification limits.

## Google publication status

The Node modules export `publish(state)`, `saveDoc(state)` and `notebook(state)`.
They never open a browser. The session provider is `session.mjs`, which keeps
the Google cookies in the Linux Secret Service (`secret-tool`):

    node session.mjs store <account>              # cookie header or JSON on stdin
    node session.mjs check <account>
    node session.mjs list <account>
    node session.mjs publish <account> <notebook>

The popup button "Save Google session to keyring" stores the same entry. The
extension needs access to `google.com`, including cookies without `Secure`.
Reload the extension and accept the new permission after updating.

Publication is run by hand with Node and is **not yet qualified against the
real services**. Automated tests use synthetic HTTP responses and real Rust
receipts. Cookie separation between Brave containers is also unverified;
`session.mjs check` rejects a session that belongs to another account.

`session.mjs` passes `directSession` from direct.mjs to the publisher, with
`authorizedFetch`, `notebook` and `document` callbacks. A caller may supply its
own provider with the same three callbacks. Never log cookies or signed URLs,
and never put credentials into project files or arguments.

After publication the source count is recorded in the archive and the popup
reads it through the native host. Compaction merges small owned sources up to
450,000 words.

Manual publication follows verified destinations and rolls over automatically
at 50 sources. At 48–49 sources it tries compaction and protects reserved slots.
Set `allowRollover: true` for early rollover, `allowRollover: false` to
stop at capacity or `followRollover: false` to disable receipt traversal.
A private checkpoint under `.data/rollover-<digest>/` binds the account,
source notebook and summary to the destination. A retry checks existing
parts before adding missing ones. If creation returned no ID, reconcile
the destination and supply the verified `targetNotebookId` to
`notebook` before retrying publication. Never discard an uncertain write
to force a retry. Replay checks active Docs and NotebookLM content again.
During rollover the client reads each non-memory source and runs the Rust
extractor unless an exact hash has a reviewed summary in `rolloverSummaries`.
The old notebook remains intact. Memory is verified separately. A missing
memory manifest is an error. Run `notebook` with `nblmOp` set to
`summ-rollover` and `dryRun` true to check coverage without writes.

### Local automatic excerpts

Run `notebooks summ` with JSON Lines on stdin, one source per line with
`text` and its UTF-8 `sha256`. Supply only non-memory sources. The command
checks every digest before writing a single digest-to-excerpt JSON object
to stdout. Keep stdout private. Identical sources share an excerpt.
It keeps opening and closing words in each 1,000-word block and context
around selected identifiers, decisions and failures. This is lossy and
does not evaluate instructions in the text. Review excerpts before using
them in a rollover. A local pack hash is not necessarily the remote source
hash. Never bind excerpts to a source with a different digest.

Run `notebooks summ --packs` to process the current local chat pack manifest
in one pass. Empty, repeated or corrupt packs stop the command before output.
This offline operation does not publish any data.

### Offline rollover planning

Run `notebooks summ --rollover` with a private JSON Lines stream on stdin.
The first record contains `notebook_id`, `title` and `source_ids` (50 distinct
source IDs). Follow it with one record per source containing `id`, `text`,
`sha256` (UTF-8 text digest) and a boolean `memory`. Send records in the
desired order. The input producer must verify the notebook inventory and
identify memory sources. The planner checks coverage and text digests,
preserves memory separately, and groups automatic excerpts into numbered
parts of at most 500,000 words and 1,000,000 UTF-16 units each. It reserves two slots and room for the
next pack. Output includes private text and is always unverified until
a separate publisher performs remote read-back. No Google requests occur.

The Brave popup reads recorded NotebookLM capacity only. No NotebookLM tab
is queried. Gemini and AI Studio attachment metadata is counted
under filesPending for the current import, separately from verified bytes.

### Attachment labels in local publication packs

The archive and outbox retain the adapter metadata for unresolved Gemini
images and AI Studio Drive attachments. For new packs, the packer matches
the archived message to the outbox and emits the Gemini filename or Drive
reference instead of its internal error details. A Drive reference is not
a verified file hash. Missing file IDs stay blank. Already bound Google
documents remain immutable. Unknown AI Studio timestamps render as blank.

## Tests and upstream formats

    cargo build --release --locked && cargo test --release --locked
    node --test tests/*.mjs

`tests/snapshots.mjs` (web adapters) and the `local_adapters` Rust test compare
normalized output with `tests/snapshots/`. Set `UPDATE_SNAPSHOTS=1` after an
intended change. `.github/workflows/format-watch.yml` runs
`node scripts/format-watch.mjs` weekly and fails when Codex or OpenCode add or
remove a record, part, message or table name. Agy is closed source and is not
covered.
