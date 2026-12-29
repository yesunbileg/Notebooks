# Notebooks

Personal AI Archive & NotebookLM System. Rust CLI and browser adapters.

    cargo build --release --locked
    target/release/notebooks setup    # creates ~/Memory (override: NOTEBOOKS_HOME)
    target/release/notebooks sync     # reads Codex, OpenCode and Agy, sources are not modified
    target/release/notebooks build    # writes new chat parts to ~/Memory/.data/outbox
    target/release/notebooks pack
    target/release/notebooks status

Archived sessions, Codex backups and recovery copies, and OpenCode backup
databases are read too.

A Codex thread with no transcript keeps only the prompts you typed.

Sources: `$CODEX_HOME` (default `~/.codex`), `$AGY_HOME`
(default `~/.gemini/antigravity-cli`) and
`$XDG_DATA_HOME/opencode/opencode.db` (default `~/.local/share`).

Unknown data is reported as `Failed` and skipped, never guessed.
A Codex line torn by a crash is skipped with a warning.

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

Missing coverage includes encrypted agent payloads, legacy OpenCode tables
and sources whose original messages are no longer stored.

## Manual browser import

The unpacked extension is in extension/. Use Brave Developer mode → Load
unpacked. Register org.yesko.notebooks.json in
~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/ with name
org.yesko.notebooks, type stdio, absolute release executable path, and allowed
origin chrome-extension://oejidfnaopibkcalmohifcjeidgfangk/. Keep the manifest
key stable. The real popup still needs live UI qualification.
Default discovery includes Claude, Claude Duet, ChatGPT, ChatGPT Codex Web,
Gemini and AI Studio. The experimental ChatGPT Dots adapter requires
`includeExperimental: true` in discovery options. Availability depends
on the live account and verified capabilities.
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
remains pending while the extension processes the rest of that account.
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
compaction. Memory has a separate .data/memory-manifest.json.
Test with cargo test --release --locked, cargo clippy --all-targets --locked
-- -D warnings, cargo build --release --locked, and node --test tests/*.mjs. The JavaScript integration tests exercise chunked/ranged files and 13 distinct
accounts, duplicate tabs, signed-out tabs, account switches, identical native
chat IDs, interrupted transfer, and replay against an isolated Rust archive.
Prepared means local only. See [STAGE2.md](../STAGE2.md) for external verification limits.

## Manual private Google Docs publication (experimental)

docs.mjs uses the already signed-in Docs page, the private save endpoint and
exact read-back, without an official API, OAuth provisioning or stored tokens.
Select state.documentId, state.packHash and state.googleAccount (verified Google
Account ID) in Playwriter. It refuses nonempty differing documents. The Rust
host validates the immutable pack and binds the receipt to one Google account.
A synthetic test pack was verified live; the same pack was then verified again
without inserting duplicate text. The separate manual publish.mjs runner allocates/reuses Docs, verifies full
content, binds persistent receipts, attaches sources, syncs NB Memory and
handles owned-source compaction and explicitly enabled rollover. Drive Docs
and the previous notebook are retained. Production archive publication and
zero-duplicate production replay have not yet been completed. A publication plan is refused while
any imported messages, file links, or chat checkpoints remain pending.

[Back to project overview](../README.md)


### Rollover capacity

Set `state.repoDir` or `NOTEBOOKS_REPO` to the checkout root for Playwriter.
Rollover keeps the original notebook. Run `notebooklm.mjs` with
`state.nblmOp = "summ-rollover"` and `state.dryRun = true` to inspect
the source ledger before publication. By default, it copies complete source
text. If there is insufficient space for the next pack, supply
`state.rolloverSummaries` as an object mapping source SHA-256 digests from
the ledger to reviewed summary text. Unmatched sources retain their full
text. Review the dry run again before enabling `state.allowRollover` in
`publish.mjs`. Summaries are supplied by the operator. The tool checks
source hashes and upload fidelity but cannot verify the summaries' accuracy.
