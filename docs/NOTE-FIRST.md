# v0.3 — Note First

```text
Web AI + Local AI → Rust + SQLite → NotebookLM Notes (500) → Text Sources (50) → Summ of …
```

Google Docs, Google Drive publication хасагдсан. NotebookLM authentication (keyring) хэвээр.

## Төлөв

| # | Ажил | Төлөв |
|---|------|-------|
| 1 | Note CRUD + slot чөлөөлөлт | `notebooks probe` бэлэн. **Бодит account дээр ажиллуулаагүй.** |
| 2 | Browser-free Direct API (Rust) | Бичсэн, локал HTTP тесттэй. Бодит сервертэй шалгаагүй. |
| 3 | SQLite migration (v7) | Хийсэн. |
| 4–7 | Note sync, compaction, memory, Summ | Хийсэн, fake NotebookLM дээр тестэлсэн. |
| 8 | Extension UI | Notes/Sources дүүргэлт, NotebookLM session. |
| 9 | Docs/Drive код устгах | Хийсэн. |
| 10 | Live E2E, push main | Хийгдээгүй (session, push эрх шаардана). |

## Эхний удаа

```sh
cargo build --release --locked
target/release/notebooks plan                          # offline тооцоо
# Extension reload → "Save NotebookLM session"
target/release/notebooks session <account-id>
target/release/notebooks probe <account-id>            # эхлээд заавал
target/release/notebooks publish <account-id> <notebook-id>
```

`publish` ажиллах хугацаанд архивын lock барина: extension sync-ийг зэрэг бүү ажиллуул.

## Probe

Өөрөө "NB Probe" түр notebook үүсгээд, дуусахад устгана. Шалгах зүйл: create, read, update,
delete; 490,000 тэмдэгтийн note; Text Source-ийг бүрэн буцааж унших; 500 note дүүргэх;
501 дэх нь татгалзагдах; нэг нэгээр болон 100-гаар устгаад дахин үүсгэх. Нийт 700 орчим хүсэлт.

| Verdict | Утга |
|---------|------|
| `freed` | Slot чөлөөлөгдөнө. Compaction хийнэ. |
| `not_freed` | Soft-delete мөр slot эзэлсээр байна. Архитектурыг өөрчлөх шаардлагатай. |
| `limit_not_enforced` | API 501 дэх note-ийг авсан. Сервер тоолж татгалздаггүй тул compaction хийнэ; 500 (Ultra: 600) хязгаарыг client өөрөө барина. |
| `content_mismatch` | Бичсэн агуулга яг буцаж уншигдаагүй. |
| `inconclusive` | Rate limit гэх мэт. Дахин ажиллуул. |

Урьдчилсан мэдээлэл: `notebooklm-py` төслийн баримтаар `DELETE_NOTE` нь **soft delete**
(`[id, null, 2]` мөр үлдэнэ). Тиймээс slot чөлөөлөгдөхийг таамаглахгүй.

## Дүрэм

- Нэг чат = нэг Note; 490,000 тэмдэгтээс (UTF-16) хэтэрвэл `(Part 2)`. Цорын ганц үл хамаарах зүйл нь доорх Backlog.
- **Backlog:** хамгийн шинэ 100 чат Note болно. Түүнээс хуучин, **хэзээ ч нийтлэгдээгүй** чатуудыг Note үүсгэхгүйгээр
  шууд `NB Archive <sha>` Text Source болгон багцална (чатыг бүтнээр, source бүр 490,000 үг хүртэл).
  - Нэг source-ийн аравны нэгд хүрэхгүй үлдэгдэл, болон нэг source-д багтахгүй том чат Note болно.
  - Source slot-ын 10% (50-аас 5) compaction-д үлдээнэ.
  - Буцааж уншихад зөрвөл source-ийг устгаж, тэр чатуудыг Note болгоно (`Conflict` гэж мэдээлнэ).
  - Багцлагдсан чат үргэлжилбэл зөвхөн шинэ мессежүүд Note болно; дахин backlog болохгүй.
  - `NOTEBOOKS_RECENT_NOTES=<тоо>` хязгаарыг өөрчилнө; `all` бол багцлахгүй.
- Агуулгын SHA-256 өөрчлөгдөөгүй бол бичихгүй.
- Алсын өөрчлөлт бүрийг эхлээд SQLite-д тэмдэглэж, буцааж уншсаны дараа баталгаажуулна.
  100 бичилт тутам checkpoint. Тасарвал дараагийн `publish` үргэлжлүүлнэ.
- HTTP 429, 5xx, тасарсан холболтыг 4 хүртэл удаа давтана (2, 5, 15, 45 s; `Retry-After` 120 s хүртэл).
  Юм үүсгэдэг хүсэлтийг (note, source, notebook) давхардахаас сэргийлж **зөвхөн 429** дээр давтана. Timeout давтахгүй.
- NotebookLM дээр гараар зассан note-ийг дарж бичихгүй, устгахгүй: `Conflict` гэж мэдээлнэ.
- 500 дүүрвэл хамгийн удаан шинэчлэгдээгүй чатуудыг **бүтнээр** нь 490,000 үг хүртэл
  `NB Archive <sha>` Text Source болгоно → бүрэн тулгана → тэгээд л note устгана.
  Тулгалт нь хоосон зай, мөрийн эхний list/heading тэмдэг, `===` мөрийг тооцохгүй.
- Нэгтгэсэн чат үргэлжилбэл зөвхөн шинэ мессежүүд дараагийн Part болно.
- Memory: `NB Memory`, `NB Memory 2`, … тусдаа note.
- **Summ:** 50 Source дүүрсэн **бөгөөд** шинэ note багтахгүй болсон үед ажиллана
  (50 дахь Source нэмэгдмэгц шууд шилжвэл дөнгөж суларсан note slot-ууд ашиглагдахгүй үлдэнэ).
  `Summ of <notebook>` үүсгэж, локал extractive summary болон Memory шилжүүлнэ. Хуучин нь хэвээр.
  Summary нь чат бүрийн гарчиг, ID, эхний асуулт (`Goal`), шийдвэр/алдаа/TODO мөр (`Key`, сүүлийн 8),
  эцсийн хариу (`Last`)-г авна. LLM ашиглахгүй тул алдагдалтай хэвээр; дараагийн rollover эдгээр мөрийг хадгална.
- Эх өгөгдөл (SQLite) устахгүй, masking хийхгүй. Control тэмдэгтийг publication-д л цэвэрлэнэ.
- Хуучин Docs receipt хүснэгтүүдийг migration v7 backup авсны дараа устгана.

## Live шалгаагүй таамаг

- Google-ийн тусламжийн хуудсаар шинэ note нь Sources panel-д орж чатад ашиглагддаг, харин Studio panel-ийн
  note-ийг **Convert** хийх хүртэл ашиглахгүй
  ([Create & add notes](https://support.google.com/gemininotebook/answer/16262519)).
  `CYK0Xb` API-аар үүсгэсэн note аль төрөлд орох, 50 source-ийн тоонд орох эсэх тодорхойгүй.
  Эхний `publish`-ийн дараа вэб дээр шалгана.
- 490,000 үгийн Text Source-ийг API хүлээж авах, яг буцааж уншуулах эсэх (`probe` нь 490,000 тэмдэгтийг шалгадаг).

## Эх сурвалж

Note RPC ID, параметр: [teng-lin/notebooklm-py](https://github.com/teng-lin/notebooklm-py) (MIT),
commit 60efd08. Python код хуулаагүй, Rust дээр шинээр бичсэн. GitHub дээрх Rust
хувилбаруудаас шалгасан `maisonnat/notebooklm-rust-mcp`-д note delete алга.
Notebook/Source RPC нь энэ repo-ийн өмнөх JS client-ээс.
