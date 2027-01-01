# Agent.md — Notebooks дээр ажиллах дүрэм

## Эхлэхдээ
- `Goal.md`, `Design.md`, `README.md`-г уншина.
- Path: `/mnt/work/Code/Notebooks/`; GitHub `yesunbileg/Notebooks`; branch `main`.

## Ажиллах арга
- Ажлыг дутуу орхихгүй. Хэрэглэгч бол client, agent бол senior developer.
- Root cause-ийг нотлоод засна; `no guess`.
- `Confirm first` гэсэн үед ойлгосноо бичиж, батлуулаад эхэлнэ.
- Өөрийн орчинд аль болох их хийж, дараа нь хэрэглэгчид command өгнө.
- Боломжтой бол subagent-уудад хуваана; ижил шалгалтыг давтахгүй.
- Browser шалгалтад Playwriter ашиглана.

## Хариулах хэлбэр
- Богино, ELI5; англи нэр томьёог англиар нь.
- Нэг хариултад дээд тал нь нэг bash code block; тайлбар 1–2 өгүүлбэр.
- `sudo` хэрэгтэй бол `pkexec`.

## Code-ийн дүрэм
- Core 100% Rust; хэрэггүй функц, dependency, hardcode өгөгдөл байхгүй.
- Official API, official MCP, official export ашиглахгүй.
- Endpoint, payload-ийг бодитоор шалгана; танихгүй хариу ирвэл зогсоно.
- Cookie, token-ыг log, энгийн текстэд бичихгүй.
- CAPTCHA, MFA, access control тойрохгүй.
- Эх session файлыг зөвхөн уншина.

## Шалгалт
- `cargo fmt --check`
- `cargo clippy --all-targets --locked -- -D warnings`
- `cargo test --locked`
- `cargo build --release --locked`
- `node --test tests/*.mjs`
- `cargo build -p notebooks-gui --locked`
- Fake server дээрх PASS-ыг бодит account дээр батлагдсан гэж хэлэхгүй.

## Дуусгахдаа
- Өөрчлөлт бүрд version ахиулж (app, extension адил), memory-д хадгална.
- Хэрэггүй файл, backup-ыг cleanup хийнэ.
- `main` руу push хийнэ.
