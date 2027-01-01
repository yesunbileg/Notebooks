# Design.md — Notebooks

## 1. Урсгал
`Web AI (extension) + Local AI → Rust → SQLite + Files → NotebookLM Note / Text Source → Summ → шинэ notebook`

## 2. Хэсгүүд
- Rust core, CLI: import, dedup, checkpoint, publish.
- Brave extension: web чат, Memory, файл, token авна.
- Native GUI (egui): төлөв харуулж, command ажиллуулна.
- Эх сурвалж бүр тусдаа adapter.

## 3. Эх сурвалж
- Web: ChatGPT, ChatGPT Dots, Codex web, Claude, Claude Duet, Gemini, AI Studio.
- Local: Codex, OpenCode, Agy (archived, subagent орно).

## 4. Storage
- Path-ыг хэрэглэгч сонгоно (default `~/Memory/`).
- `Files/YYYY-MM/DD-HH-MM_нэр_ID.өргөтгөл`; ID = SHA-256-ийн эхний 12 тэмдэгт.
- `.data/archive.sqlite`, `.data/raw/`, `backups/`, `skills/summ/SKILL.md`.
- Local AI-ийн файл `Files/`-д орохгүй.

## 5. NotebookLM
- Notebook бүр 500 Note, 50 Source; Google Docs, Drive хэрэглэхгүй.
- Шинэ 100 чат: 1 чат = 1 Note (`NOTEBOOKS_RECENT_NOTES`-оор өөрчилнө).
- Хуучин, publish хийгдээгүй чат: бүтнээр нь Text Source-д багцална (490,000 үг хүртэл).
- Багцлагдсан чат үргэлжилбэл зөвхөн шинэ message Note болно.
- Note 490,000 тэмдэгтээс хэтэрвэл `(Part 2)`.
- Memory тусдаа `NB Memory` Note.
- 500 Note дүүрвэл хамгийн удаан өөрчлөгдөөгүйг нь Source болгоно.
- 50 Source дүүрч, шинэ Note багтахгүй болбол `Summ of …`.
- Binary файл, raw data явуулахгүй.

## 6. Source баталгаажуулалт
### Одоогийн bug
- Read-back-ийг 5 удаа шалгаж, нийт ~20 секунд хүлээгээд (request-ийн хугацаа тусдаа) таарахгүй бол Source-ийг устгаж, чатуудыг Note болгоно.

### Засах design (хараахан хийгдээгүй)
- Боловсруулж дуусаагүй Source-ийг устгахгүй; `Pending` болгож SQLite-д тэмдэглэнэ.
- Бэлэн болтол нь уртасгасан timeout-тай хүлээнэ; дараагийн run дээр дахин шалгана.
- Бэлэн болсон ч агуулга зөрвөл зөрсөн байрлал, урт, hash-ийг log-д бичнэ.
- `Pending` чатуудыг давхар Note болгохгүй.
- Бүрэн тулгаж баталгаажуулсны дараа л `Verified` болгоно.

## 7. Authentication
- Brave-аас тусдаа Master Token (`gpsoauth` helper), Linux keyring.
- Extension-ий нэг товчоор авна; session-ийг өөрөө шинэчилнэ.
- Installer helper болон venv-ийг суулгадаг байна (одоо дутуу).

## 8. GUI
- Эх сурвалжийн card → Local SQLite → NotebookLM визуал урсгал; sidebar байхгүй.
- Card дарахад ~50% popup, зөөлөн animation.
- Баруун доод `Sync All`; зүүн доод алдааны block + `Copy`.
- Зөвхөн account нэр, Gmail; ID харуулахгүй.
- Товч бүр UX feedback өгнө; түгээмэл үгийг англиар.
- Path-ыг текстээр бичиж `Save` хийнэ.

## 9. Бүрэн бүтэн байдал
- Алсын өөрчлөлт бүрийг эхлээд SQLite-д тэмдэглэж, read-back дараа батална.
- SHA-256 dedup, checkpoint, resume.
- Гараар зассан Note-ийг дарахгүй: `Conflict`.
