# Personal AI Archive & NotebookLM System (repo:Notebooks)

> **v0.3 (Note First)** нь доорх Google Docs / Drive-той холбоотой заалтуудыг (§1, §4, §10, §16) орлоно: Docs, Drive хэрэглэхгүй. Дэлгэрэнгүй: [NOTE-FIRST.md](NOTE-FIRST.md).

## 1. Зорилго

Web болон local AI үйлчилгээний чат, Memory, файлыг нэг архивт давхардалгүй хадгалж, Google Docs болон NotebookLM-д sync хийнэ.

## 2. Орчин

- Arch Linux, Brave.
- Core 100% Rust. Extension өөр хэлээр байж болно.
- CLI + Brave Extension. TUI, GUI preview байхгүй.
- SQLite + Folder. Sync зөвхөн manual.
- Optimized, хэрэггүй функц, dependency байхгүй.

## 3. Эх сурвалж

- Web: ChatGPT, ChatGPT Dots, Claude, Claude Duet, Gemini, AI Studio.
- Local: OpenCode, Agy, Codex.
- Эх сурвалж бүр тусдаа adapter. Шинээр нэмэхэд бүтэц өөрчлөгдөхгүй.

## 4. Мэдээлэл авах, бичих

- Бүх web үйлчилгээ (Docs, NotebookLM орно): зөвхөн Private Web API.
- Official API, official MCP, official export ашиглахгүй.
- AI web эх сурвалжийн sync-д Brave дээрх нэвтэрсэн session-ийг ашиглана.
- Google Docs болон NotebookLM-ийн sync/publication нь browser-free Direct Private Web API (HTTP/HTTPS) байна. Sync хийх үед Brave, нээлттэй tab, browser context, extension болон Playwriter шаардахгүй; browser automation/browser fetch рүү fallback хийхгүй.
- Google Docs болон NotebookLM-ийн зөвшөөрөгдсөн account/session-ийг аюулгүй ашиглаж, Account ID-г баталгаажуулна. Session хүчингүй эсвэл зөвшөөрөлгүй бол зогсоно; cookie/token-ийг log эсвэл энгийн текстэд хадгалахгүй.
- Endpoint бүрийг Playwriter-ээр зөвхөн анх илрүүлэх, шалгаж баталгаажуулахад ашиглаж болно. Docs/NotebookLM-ийн production sync нь баталгаажсан endpoint-оо browser-гүйгээр шууд дуудна.
- Танихгүй хариу ирвэл зогсоно.
- Local session файлыг уншина, өөрчлөхгүй.

## 5. Account

- Нээлттэй tab-уудын account-ыг logo-той жагсаана. Сонгох эсвэл All.
- Brave container бүрийг дэмжинэ.
- Gmail-ээр биш, Account ID-аар ялгана.

## 6. Чат

- Бүх chat, thread, message, branch, session, агентын чат.
- Боломжтой бол task, execution мэдээлэл.
- Paste хийсэн урт текст SQLite-д шууд орно.

## 7. Memory

- Claude: Instructions, Claude's memory. Duet-тэй нийтлэг бол нэг удаа.
- ChatGPT: Saved (legacy, шинэ), Custom instructions, Codex instructions, Dots instructions.
- Gemini, AI Studio: Memory, saved info, instructions.
- Жагсаалт дутуу байж болно. Шинэ төрөл нэмэхийн өмнө асууна.

## 8. Storage

```text
~/Memory/
 ├── Files/
 │   ├── 2026-11/
 │   └── 2026-12/
 │       └── 27-16-59_todo_3f9a1c7b20de.md
 ├── skills/summ/SKILL.md
 ├── backups/
 └── .data/
     ├── archive.sqlite
     └── raw/-/
```

- Сар бүр нэг folder, subfolder-гүй.
- Upload, AI-ийн үүсгэсэн файл хамт байна.
- Нэг агуулга нэг л хувь. File ID = SHA-256-ийн эхний 12 тэмдэгт.
- Өөрчлөгдсөн файл шинэ хувилбар, эх хувилбар үлдэнэ.
- SQLite-д файл, бүтэн зам орохгүй: ID, SHA-256, нэр, холбоос.

## 9. SQLite

- Хэрэглэгч, AI-д харагдахгүй. Хайлт, FTS байхгүй.
- Foreign key, WAL, prepared statement, batch transaction, index, migration, integrity check, backup.
- Нэг writer. Бүрэн бүтэн байдал хурдаас дээгүүр.

## 10. NotebookLM

- NotebookLM нь Gemini болон AI Studio-оос тусдаа account discovery/session adapter байна.
- Зөвхөн нэвтэрсэн `notebook.google.com` tab-аас Account ID-г баталгаажуулна; Gemini эсвэл AI Studio tab-аас NotebookLM identity таамаглахгүй.
- Brave regular болон Incognito/container бүрийн session-ийг тусад нь сонгож, зөвхөн тухайн tab-ийн cookie store-ийг ашиглана. Incognito store тодорхойгүй бол regular cookie руу fallback хийхгүй.
- Нэг Google account. Бүх AI account нэг идэвхтэй notebook-т.
- 50 source, NB source бүр 500,000 үг, Google Doc 1,000,000 тэмдэгт.
- Шинэ мэдээлэл эхлээд Doc-д орж sync хийгдэнэ.
- Нэгтгэхэд хэрэгтэй сул slot үлдээнэ.
- Slot хүрэлцэхгүй болохоос өмнө Doc-уудыг NB source болгож, орсныг шалгаад Doc source-уудыг хасна. Drive дээрх Doc үлдэнэ.
- Дутуу NB source-ийг эхлээд дүүргэнэ.
- Binary файл явуулахгүй, нэр, ID л орно.
- Raw data орохгүй. Mask хийхгүй.
- Memory бүгд "NB Memory"-д, AI, account-аар ялгагдана. Өөрчлөгдвөл шинэчилнэ. Дүүрвэл "NB Memory 2".

## 11. Чатын хэлбэр

```text
======================================
CONVERSATION: <чатын нэр>
Conversation ID:
Provider:
Service:
Gmail:
Account ID:
Started: YYYY-MM-DD-HH-MM
Last message: YYYY-MM-DD-HH-MM
Timezone: Asia/Ulaanbaatar
Files:
======================================

[YYYY-MM-DD-HH-MM] USER
<текст>
File: <нэр> | ID:

[YYYY-MM-DD-HH-MM] AI (Model: , Effort: )
<хариулт>
File: <нэр> | ID:

========================================
END CONVERSATION
```

- Үргэлжлэл: "(Part 2)", зөвхөн шинэ message.
- Мэдэгдэхгүй утгыг таамаглахгүй.

## 12. Sync

- New, Changed, Skipped, Pending, Uploaded, Verified, Failed.
- Баталгаажсаны дараа л амжилттай.
- Давхар явуулахгүй. Тасарвал үргэлжилнэ.
- Засагдсан хариултыг "шинэчилсэн" гэж нэмнэ.
- Сайт дээр устсан чат архивт үлдэнэ.

## 13. Summ

- 50 source бүгд дүүрвэл source бүрийг хураангуйлж нэгтгэнэ.
- Шинэ notebook-т "Summ of <хуучин notebook>" болон Memory оруулна. Олон бол дугаарлана. Хуучин notebook үлдэнэ.
- Summ skill дурын AI дээр ажиллана.

## 14. Extension UI

Account, logo, All, Sync, Resume, progress, шинэ/алгассан/алдаа, source-ийн тоо, дүүргэлт.
NotebookLM session capture нь тусдаа NotebookLM account picker ашиглаж, Gemini/AI Studio account picker-ээс хамаарахгүй. Аль болох цөөн алхам.

## 15. Аюулгүй байдал

- Cookie, token-ийг log, энгийн текстэд хадгалахгүй.
- Эх файлыг өөрчлөхгүй.

## 16. Шат

1. CLI + local (Codex, OpenCode, Agy): setup, sync, build, status.
2. NotebookLM, Docs-ийн private API турших.
3. Extension + Claude.
4. Бусад web эх сурвалж.

1-р шат дууссан шалгуур:

- Хоёр удаа sync хийхэд давхардал гарахгүй.
- Үргэлжилсэн чатын зөвхөн шинэ хэсэг нэмэгдэнэ.
- Эх session файл өөрчлөгдөөгүй.

### Added in progress

- Archived backup-ууд орно. Codex, OpenCode, Agy, бас subagent-ууд.
- Масклалт байхгүй, шууд орно гэж хэлсэн би чамд!!
- ~/Memory/Files/ нь local AI орохгүй. Codex CLI, Claude Code CLI, Agy гэх мэт. Тэгвэл маш их data болно.
- Олон account, жишээ нь Claude 4 account, Gemini 4, ChatGPT 5, тус бүр Brave-ийн container байсан ч дэмжих.
- Олон account-ууд дээр parallel буюу зэрэг sync хийх.
