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
- Local: Codex, Claude Code, OpenCode, Agy (archived, subagent орно; эцэг чаттай нь холбоно).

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
- Backlog-ийг эхлээд зайтай Source дээр залгаж (`AppendSource`), read-back-аар батална.
- Source-ийн дээд тоог account-аас автоматаар уншина; mind map-ийг Summ-д оруулахгүй.
- Note-уудыг зэрэг (default 8) бичиж, 100 тутамд read-back хийнэ.
- Агуулга нь өөрчлөгдөөгүй, Note нь бүрэн хэвээр чатыг дахин угсрахгүй (`nb_stamp` cache).
- Publish сүлжээ хүлээх үед archive-ийн writer lock-ийг суллана; web sync зэрэг ажиллана. Хоёр publish зэрэг явахгүй (`publish.lock`).

## 6. Source баталгаажуулалт
- Эхлээд бүх Source-ийг зэрэг илгээнэ; дараа нь status-аар (`source[3][1]`) бэлэн болохыг хүлээж, бэлэн болсныг л нэг удаа бүтнээр тулгана.
- Боловсруулж дуусаагүй Source-ийг (5 минут хүртэл хүлээнэ) устгахгүй: `nb_source`-д дуусаагүй хэвээр үлдэж, дараагийн run дахин шалгана.
- Дуусаагүй Source дахь чатуудыг давхар Note болгохгүй.
- Алдаатай (status 3) эсвэл агуулга зөрсөн Source-ийг устгаж, чатуудыг Note болгоно.
- Хараахан хийгдээгүй: зөрсөн байрлал, урт, hash-ийг log-д бичих.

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
