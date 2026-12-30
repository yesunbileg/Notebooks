> Historical browser experiments only. For current browser-free publication requirements and test coverage see [publication status](docs/README-full.md#google-publication-status).

# Browser verification, 2026-12-28

A Playwriter run used a new private QA document named Notebooks QA 20261228.
The Docs web client created it with GET /document/u/0/create and sent POST
/document/u/0/d/{id}/save. Reloading the document returned the exact test
line. The NotebookLM entry redirected to notebook.google.com. The Drive picker
imported only this QA document. The batch RPC izAoDd included its document ID.
Opening the source yielded the same test line in hizoJc and tr032e responses
and in the source viewer. No archive text was published.

These were observed client actions. docs.mjs now implements the verified private
Docs save and exact read-back for an explicitly selected empty document. An
isolated synthetic pack passed twice; the second run inserted nothing.
Do not infer account identity, success or permission to remove a source from
a response status. Before publishing, bind the destination by Google account
ID, implement read-back receipts and reconcile pending jobs before any retry.
No private request bodies or browser credentials are included here.

Claude list and tree reads, account profile and memory were verified.
Claude file inventory uses GET wiggle/list-files under the conversation.
GET wiggle/download-file with the path parameter returned the original bytes
for a 19,301,234-byte upload. Images use the original_asset contents URL.
The preview of the test image was 64,710 bytes, while the original was
243,749 bytes. Neither picker automation nor the Downloads folder is used.
Gemini MaZiqc and hNvQHb returned chat lists and turn pages. Timestamp fields
are left blank. No Gemini file or memory endpoint has been qualified.
ChatGPT account check and active account identity were confirmed using the
page session and in-page private API fetch. The adapter lists normal, archived
and project conversations. One live account inventory returned 641 unique
IDs. ChatGPT full sync and unsupported providers are not yet verified.
AI Studio opened its apps view. No prompt history endpoint was confirmed.

Multi-account test: two live Gemini tabs, one default and one native Brave
Yesko container, returned two distinct Google Account IDs. Both inventories
completed independently (234 and 24 chats). The 13-account automated test
checks isolation, duplicate tabs, account switches and replay against Rust
using synthetic accounts, not 13 actual logins.

A 60,702,357-byte ChatGPT attachment exceeded the old native frame bound.
Full browser download timed out; the same signed file route supported HTTP
Range, returning 206 and the exact byte range. Chunked and ranged transport tests
now verify corruption rejection, account binding, build deferral and replay.
The actual 60,702,357-byte file transfer stopped after 50,331,648 bytes.
The same live page retained a strong ETag; resuming read only the remaining
10,370,709 bytes. The chat then verified all ten files, with zero added messages
and 96 existing messages skipped. This is a real interrupted transfer test.

## Update, 2026-12-28 (side session verification)

- Rust memory layer (`src/memory.rs`, `src/web.rs`) generalized for all 7 services (`claude`, `claude_duet`, `chatgpt`, `chatgpt_dots`, `chatgpt_codex`, `gemini`, `ai_studio`) with Claude/Duet active deduplication, empty-body deletion, and stale `memory-N.txt` cleanup.
- ChatGPT memory verified live: `GET /backend-api/memories?include_memory_entries=true` (fixed to retain `status: "warm"` and exclude only `status === "deleted"`) and `GET /backend-api/user_system_messages`. Replay returned `revisions: 0`.
- Gemini Saved Info verified live: `batchexecute` RPC `ZKcapf` with cursor pagination. Both accounts synced cleanly (`[redacted identifier]`: 11 items / 4044 chars; `[redacted identifier]`: 0 items). Replay returned `revisions: 0`.
- Extension popup (`extension/popup.html`, `extension/popup.js`, `extension/accounts.js`) now includes a Memory-only sync button.
- ChatGPT chat reader (`extension/chatgpt.js`) fixed to accept `audio_asset_pointer` matching `metadata.attachments` (unblocked chat `[redacted identifier]`; run 2 advanced 49 -> 50 done, 591 pending).
- NotebookLM private API (`/_/LabsTailwindUi/data/batchexecute`) verified live for `wXbhsf` (list), `rLM1Ne` (get + 50-source/2-reserved slot check), `CCqFvf` (create), `izAoDd` (add text and Google Doc source), `hizoJc` (read-back verify), `tGMBJ` (delete source), `WWINqb` (delete notebook). Implemented in `notebooklm.mjs` and chained with Docs in `publish.mjs`.
- `NB Memory` synced live to `Notebooks Sync Test 2026` (`[redacted identifier]`), verified via `hizoJc` (`[redacted identifier]`); replay skipped with zero duplicates.
- Still pending live browser tabs for endpoint discovery: Claude Duet, ChatGPT Dots, ChatGPT Codex Web, AI Studio prompt history.
- Remaining ChatGPT chats (591 pending in run 2) can be resumed via Brave extension popup Resume button or `manual.mjs`, then published via `publish.mjs` once pending = 0.

## Current implementation (2026-12-29)

The previous pending counts and endpoint gaps above are historical. All seven web service adapters are registered and covered by automated tests; Gemini Saved Info and AI Studio prompt history have adapter coverage. Gemini generated-image bytes and AI Studio Drive originals remain blocked; AI Studio persistent memory is not verified. The live production import and full publication/replay remain incomplete. The popup includes parallel account sync (1–16, default 4), Resume, Memory-only, per-account progress, and NotebookLM capacity. The publication runner now supports persistent receipts, strict ownership compaction, full-content read-back and rollover. Real popup and full production publication are not yet qualified.
