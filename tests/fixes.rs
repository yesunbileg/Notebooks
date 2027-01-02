//! One regression test per audited defect, run against the real binary.

use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nb-fix-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sandbox = Self(dir);
        assert!(sandbox.run("setup").0);
        sandbox
    }

    fn command(&self, command: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_notebooks"));
        c.arg(command)
            .env_remove("AGY_BACKUP_ROOTS")
            .env_remove("NOTEBOOKS_LOCAL_RAW")
            .env("HOME", &self.0)
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("AGY_HOME", self.0.join("agy"))
            .env("CODEX_HOME", self.0.join("codex"))
            .env("NOTEBOOKS_HOME", self.0.join("Memory"));
        c
    }

    fn run(&self, command: &str) -> (bool, String) {
        let out = self.command(command).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }

    fn native(&self, request: Value) -> Value {
        let body = serde_json::to_vec(&request).unwrap();
        let mut child = self
            .command("native")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        stdin.write_all(&body).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap().stdout;
        serde_json::from_slice(&out[4..]).unwrap()
    }

    fn write(&self, path: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn database(&self, path: &str) -> Connection {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        Connection::open(path).unwrap()
    }

    fn archive(&self) -> Connection {
        Connection::open(self.0.join("Memory/.data/archive.sqlite")).unwrap()
    }

    fn texts(&self) -> Vec<String> {
        self.archive()
            .prepare("SELECT text FROM message ORDER BY text")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn outbox(&self) -> String {
        fs::read_dir(self.0.join("Memory/.data/outbox"))
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const AT: &str = "2026-12-27T08:59:00.000Z";

fn record(kind: &str, payload: Value) -> String {
    format!(
        "{}\n",
        json!({"timestamp":AT,"type":kind,"payload":payload})
    )
}

fn codex_user(text: &str) -> String {
    record(
        "response_item",
        json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]}),
    )
}

/// A line cut in the middle of a two byte Cyrillic letter.
fn torn() -> Vec<u8> {
    let mut line = br#"{"timestamp":"x","type":"response_item","payload":{"text":""#.to_vec();
    line.push("Ж".as_bytes()[0]);
    line
}

#[test]
fn codex_character_cut_in_half_loses_only_that_line() {
    let s = Sandbox::new("torn-codex");
    let mut bytes = record("session_meta", json!({"id":"s1"})).into_bytes();
    bytes.extend(codex_user("өмнөх").bytes());
    bytes.extend(torn());
    bytes.push(b'\n');
    bytes.extend(codex_user("дараах").bytes());
    bytes.extend(torn()); // still being written
    s.write("codex/sessions/a.jsonl", bytes);
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert_eq!(s.texts(), ["дараах", "өмнөх"]);
}

#[test]
fn damaged_prompt_history_does_not_stop_codex() {
    let s = Sandbox::new("history");
    let id = "11111111-1111-1111-1111-111111111111";
    s.write(
        "codex/sessions/a.jsonl",
        record("session_meta", json!({"id":"s1"})) + &codex_user("kept"),
    );
    s.database("codex/state_5.sqlite")
        .execute_batch(&format!(
            "CREATE TABLE threads(id TEXT, title TEXT); INSERT INTO threads VALUES('{id}','t');"
        ))
        .unwrap();
    let mut history = torn();
    history.push(b'\n');
    history.extend(format!("{}\n", json!({"session_id":id,"ts":100,"text":"сэргээсэн"})).bytes());
    history.extend(torn());
    s.write("codex/history.jsonl", history);
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert_eq!(s.texts(), ["kept", "сэргээсэн"]);
}

#[test]
fn upstream_codex_record_types_are_accepted() {
    let s = Sandbox::new("codex-types");
    let audio = record(
        "response_item",
        json!({"type":"message","role":"user","content":[{"type":"input_audio","audio_url":"x"}]}),
    );
    let agent = record(
        "inter_agent_communication",
        json!({"author":"/root","recipient":"/root/a","content":"check","trigger_turn":true}),
    );
    s.write(
        "codex/sessions/a.jsonl",
        record("session_meta", json!({"id":"s1"}))
            + &record("dynamic_tools_updated", json!({"tools":[]}))
            + &record("security_risk_score", json!({}))
            + &audio
            + &agent,
    );
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert_eq!(s.texts(), ["[Agent /root → /root/a]\ncheck", "[audio]"]);
    // A type nobody knows still fails the file.
    s.write(
        "codex/sessions/b.jsonl",
        record("session_meta", json!({"id":"s2"})) + &record("mystery", json!({})),
    );
    let (ok, out) = s.run("sync");
    assert!(!ok && out.contains("unknown record type"), "{out}");
}

#[test]
fn agy_damaged_line_keeps_the_rest_and_is_reported() {
    let s = Sandbox::new("agy");
    let step = |i: u32, text: &str| {
        format!(
            "{}\n",
            json!({"step_index":i,"type":"PLANNER_RESPONSE","created_at":AT,"content":text})
        )
    };
    let mut bytes = step(1, "first").into_bytes();
    bytes.extend(b"\0\0garbage\n");
    bytes.extend(step(2, "second").bytes());
    bytes.extend(torn());
    bytes.push(b'\n');
    s.write(
        "agy/brain/x/.system_generated/logs/transcript_full.jsonl",
        bytes,
    );
    let (ok, out) = s.run("sync");
    assert!(
        !ok && out.contains("line 2") && out.contains("New: 2"),
        "{out}"
    );
    assert_eq!(s.texts(), ["first", "second"]);
}

#[test]
fn codex_instructions_and_memories_become_memory() {
    let s = Sandbox::new("codex-memory");
    s.write("codex/AGENTS.md", "Хариултаа монголоор өг");
    s.write("codex/memories/notes/a.md", "Likes Rust");
    s.write("codex/memories/.git/config", "secret");
    s.write("codex/memories/Private/b.md", "private");
    s.write("codex/memories/blob.bin", [0xff, 0xfe]);
    assert!(s.run("sync").0);
    let memory = || fs::read_to_string(s.0.join("Memory/.data/memory-1.txt")).unwrap_or_default();
    let text = memory();
    assert!(text.contains("Service: codex") && text.contains("Type: instructions"));
    assert!(text.contains("монголоор") && text.contains("## memories/notes/a.md\nLikes Rust"));
    assert!(!text.contains("secret") && !text.contains("private"));
    fs::remove_file(s.0.join("codex/AGENTS.md")).unwrap();
    assert!(s.run("sync").0);
    assert!(!memory().contains("монголоор") && memory().contains("Likes Rust"));
}

fn v1_message(role: &str, extra: Value) -> Value {
    let mut info = json!({"role":role,"time":{"created":1000}});
    info.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    info
}

#[test]
fn opencode_one_x_database_is_read() {
    let s = Sandbox::new("oc-v1");
    let db = s.database("data/opencode/opencode.db");
    db.execute_batch(
        "CREATE TABLE session(id TEXT, title TEXT, time_created INTEGER);
         CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE part(id TEXT, message_id TEXT, data TEXT);
         INSERT INTO session VALUES('ses_1','T',1);",
    )
    .unwrap();
    let add = |id: &str, info: Value| {
        db.execute(
            "INSERT INTO message VALUES(?1,'ses_1',1,?2)",
            [id, &info.to_string()],
        )
        .unwrap();
    };
    let part = |id: &str, message: &str, data: Value| {
        db.execute(
            "INSERT INTO part VALUES(?,?,?)",
            [id, message, &data.to_string()],
        )
        .unwrap();
    };
    add("msg_1", v1_message("user", json!({})));
    add(
        "msg_2",
        v1_message("assistant", json!({"finish":"stop","modelID":"m"})),
    );
    add("msg_3", v1_message("assistant", json!({}))); // still streaming
    part("p1", "msg_1", json!({"type":"text","text":"асуулт"}));
    part(
        "p2",
        "msg_1",
        json!({"type":"text","text":"injected","synthetic":true}),
    );
    part("p3", "msg_2", json!({"type":"step-start"}));
    part("p4", "msg_2", json!({"type":"reasoning","text":"hidden"}));
    part(
        "p5",
        "msg_2",
        json!({"type":"tool","tool":"bash","state":{"status":"completed"}}),
    );
    part("p6", "msg_2", json!({"type":"text","text":"хариулт"}));
    part("p7", "msg_3", json!({"type":"text","text":"half"}));
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert_eq!(s.texts(), ["асуулт", "хариулт"]);
    let tools: i64 = s
        .archive()
        .query_row("SELECT count(*) FROM activity", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tools, 1);
}

#[test]
fn opencode_inline_content_and_newer_message_types() {
    let s = Sandbox::new("oc-v2");
    s.database("data/opencode/opencode.db")
        .execute_batch(
            r#"CREATE TABLE session_v2(id TEXT, title TEXT, time_created INTEGER);
               CREATE TABLE session_message(id TEXT, session_id TEXT, type TEXT, seq INTEGER,
                                            time_created INTEGER, data TEXT);
               INSERT INTO session_v2 VALUES('ses_1','T',1);
               INSERT INTO session_message VALUES('a','ses_1','skill',1,1,'{}');
               INSERT INTO session_message VALUES('b','ses_1','location-switched',2,1,'{}');
               INSERT INTO session_message VALUES('c','ses_1','assistant',3,1,
                 '{"finish":"stop","content":[{"type":"reasoning","text":"r"},{"type":"text","text":"inline"}]}');"#,
        )
        .unwrap();
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert_eq!(s.texts(), ["inline"]);
}

#[test]
fn opencode_json_layouts_are_read_once() {
    let s = Sandbox::new("oc-json");
    let root = "data/opencode";
    let session = |id: &str| json!({"id":id,"title":"T","time":{"created":1}}).to_string();
    let message = v1_message("user", json!({})).to_string();
    let part = |text: &str| json!({"type":"text","text":text}).to_string();
    s.write(
        &format!("{root}/storage/session/p/ses_new.json"),
        session("ses_new"),
    );
    s.write(
        &format!("{root}/storage/message/ses_new/msg_a.json"),
        &message,
    );
    s.write(
        &format!("{root}/storage/part/msg_a/prt_a.json"),
        part("storage"),
    );
    let legacy = format!("{root}/project/demo/storage/session");
    s.write(&format!("{legacy}/info/ses_old.json"), session("ses_old"));
    s.write(&format!("{legacy}/message/ses_old/msg_b.json"), &message);
    s.write(
        &format!("{legacy}/part/ses_old/msg_b/prt_b.json"),
        part("legacy"),
    );
    // A broken session is reported and does not hide the others.
    s.write(&format!("{root}/storage/session/p/ses_bad.json"), "{");
    let (ok, out) = s.run("sync");
    assert!(!ok && out.contains("ses_bad"), "{out}");
    assert_eq!(s.texts(), ["legacy", "storage"]);
    assert!(s.run("sync").1.contains("New: 0  Changed: 0  Skipped: 2"));
}

fn import(s: &Sandbox, id: &str, extra: Value) -> Value {
    let mut request = json!({"version":1,"service":"claude","account":"a","id":id,"title":"T",
        "messages":[{"id":"m","role":"user","at":1000,"text":format!("text {id}")}]});
    request
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    s.native(request)
}

#[test]
fn long_file_names_are_stored_and_verified() {
    let s = Sandbox::new("long-name");
    assert_eq!(import(&s, "c", json!({}))["ok"], true);
    // 300 Cyrillic letters are 600 bytes, far past the 255 byte file system limit.
    let name = format!("{}.md", "Ж".repeat(300));
    let result = s.native(
        json!({"version":1,"service":"claude","account":"a","id":"c","op":"file",
        "mid":"m","name":name,"at":1000,"size":2,"data":"aGk=",
        "sha":"8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4"}),
    );
    assert_eq!(result["ok"], true, "{result}");
    let month = s.0.join("Memory/Files/1970-01");
    let stored: Vec<_> = fs::read_dir(month)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let leaf = stored[0].file_name().unwrap().to_str().unwrap();
    assert!(
        leaf.len() <= 255 && leaf.ends_with("_8f434346648f.md"),
        "{leaf}"
    );
    assert!(s.run("build").0);
    assert!(s.outbox().contains(&name));
    let (ok, out) = s.run("verify");
    assert!(
        ok && out.contains("1 files") && out.contains("Problems: 0"),
        "{out}"
    );
    fs::write(&stored[0], "xx").unwrap();
    let (ok, out) = s.run("verify");
    assert!(!ok && out.contains("changed:"), "{out}");
}

#[test]
fn chat_header_carries_the_verified_email() {
    let s = Sandbox::new("gmail");
    import(&s, "known", json!({"email":"me@gmail.com"}));
    let other = json!({"account":"b","email":"not an address\nX: y"});
    import(&s, "unknown", other);
    assert!(s.run("build").0);
    let outbox = s.outbox();
    assert!(outbox.contains("Service: claude\nGmail: me@gmail.com\nAccount ID: a\n"));
    assert!(outbox.contains("Gmail: \nAccount ID: b\n"));
    assert!(!outbox.contains("X: y"));
}

#[test]
fn many_missing_chats_warn_and_volatile_reads_are_repeated() {
    let s = Sandbox::new("missing");
    let call = |op: &str, more: Value| {
        let mut v = json!({"version":1,"service":"gemini","account":"a","op":op});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        s.native(v)
    };
    let items = |n: usize| {
        json!({"items": (0..n)
            .map(|i| json!({"id":format!("c{i}"),"title":"t","revision":"1"}))
            .collect::<Vec<_>>()})
    };
    let first = call("sync-start", items(40));
    assert!(first["missing"].is_null());
    for (id, volatile) in [("c0", false), ("c1", true)] {
        call(
            "sync-ack",
            json!({"run":first["run"],"id":id,"empty":true,"volatile":volatile}),
        );
    }
    assert_eq!(call("sync-start", items(40))["done"], 1);
    assert!(call("sync-start", items(31))["missing"].is_null()); // 9 gone: normal
    let warned = call("sync-start", items(2));
    assert_eq!(warned["missing"], json!({"missing":29,"previous":31}));
}

#[test]
fn notebook_fill_level_is_unknown_until_publication_and_docs_ops_are_gone() {
    let s = Sandbox::new("nblm");
    let status = s.native(json!({"version":1,"op":"notebook-status"}));
    assert_eq!(status["noteCount"], Value::Null);
    assert_eq!(status["sourceCount"], Value::Null);
    for op in ["google-plan", "google-verified", "google-receipts"] {
        let reply = s.native(json!({"version":1,"op":op,"account":"123456789012345678901"}));
        assert_eq!(reply["ok"], false, "{op}");
    }
    assert!(!s.run("pack").0);
}

#[test]
fn setup_writes_the_summ_skill_once() {
    let s = Sandbox::new("skill");
    let path = Path::new(&s.0).join("Memory/skills/summ/SKILL.md");
    assert!(fs::read_to_string(&path).unwrap().contains("name: summ"));
    fs::write(&path, "mine").unwrap();
    assert!(s.run("setup").0);
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
}

/// Recorded-shape input for every local adapter against one committed transcript.
/// After an intended change: `UPDATE_SNAPSHOTS=1 cargo test local_adapters`.
#[test]
fn local_adapters_match_their_snapshot() {
    let s = Sandbox::new("snapshot");
    s.write(
        "codex/sessions/a.jsonl",
        include_str!("fixtures/codex.jsonl"),
    );
    s.write(
        "agy/brain/snapshot-agy/.system_generated/logs/transcript_full.jsonl",
        include_str!("fixtures/agy.jsonl"),
    );
    s.database("data/opencode/opencode.db")
        .execute_batch(include_str!("fixtures/opencode.sql"))
        .unwrap();
    let (ok, out) = s.run("sync");
    assert!(ok, "{out}");
    assert!(s.run("build").0);
    let mut parts: Vec<String> = fs::read_dir(s.0.join("Memory/.data/outbox"))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    parts.sort();
    let output = parts.concat();
    let snapshot = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/local.txt");
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        fs::write(&snapshot, &output).unwrap();
    }
    assert_eq!(output, fs::read_to_string(snapshot).unwrap());
    assert!(!output.contains("secret") && !output.contains("injected"));
}

#[test]
fn verify_requires_manifests_after_generation_but_not_before() {
    let s = Sandbox::new("manifest-loss");
    assert!(s.run("verify").0);
    assert_eq!(import(&s, "c", json!({}))["ok"], true);
    assert!(s.run("build").0);
    assert!(s.run("verify").0);
    assert_eq!(
        s.native(
            json!({"version":1,"service":"claude","account":"a","op":"memory","memory":"hello"})
        )["ok"],
        true
    );
    assert!(s.run("verify").0);
    let memory = s.0.join("Memory/.data/memory-manifest.json");
    fs::remove_file(&memory).unwrap();
    let (ok, out) = s.run("verify");
    assert!(!ok && out.contains("memory-manifest.json"), "{out}");
    assert!(!memory.exists());
}

#[test]
fn an_unchanged_opencode_session_is_not_parsed_again() {
    let s = Sandbox::new("opencode-stamp");
    let db = s.database("data/opencode/opencode.db");
    db.execute_batch(
        r#"CREATE TABLE session(id TEXT, title TEXT, time_created INTEGER, time_updated INTEGER);
           CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
           CREATE TABLE part(id TEXT, message_id TEXT, time_updated INTEGER, data TEXT);
           INSERT INTO session VALUES('ses_a','A',1,1);
           INSERT INTO message VALUES('m1','ses_a',1000,1,'{"role":"user","time":{"created":1000}}');
           INSERT INTO part VALUES('p1','m1',1,'{"type":"text","text":"first"}');"#,
    )
    .unwrap();
    assert!(s.run("sync").1.contains("New: 1"));
    // Unreadable now, but nothing it is made of says it changed: it is not parsed.
    db.execute_batch("UPDATE part SET data=replace(data,'\"text\",','\"wxyz\",')")
        .unwrap();
    let (ok, out) = s.run("sync");
    assert!(ok && out.contains("Skipped: 1  Failed: 0"), "{out}");
    db.execute_batch(
        r#"UPDATE part SET data='{"type":"text","text":"edited"}', time_updated=2"#,
    )
    .unwrap();
    let (ok, out) = s.run("sync");
    assert!(ok && out.contains("Changed: 1"), "{out}");
}
