//! The stage 1 exit criteria, run against the real binary.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("notebooks-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("codex/sessions/2026")).unwrap();
        Self(dir)
    }

    fn run(&self, command: &str) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .arg(command)
            .env_remove("AGY_BACKUP_ROOTS")
            .env("HOME", &self.0)
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("AGY_HOME", self.0.join("agy"))
            .env("NOTEBOOKS_HOME", self.0.join("Memory"))
            .env("CODEX_HOME", self.0.join("codex"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    }

    fn outbox(&self) -> Vec<String> {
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

fn append(path: &Path, text: &str) {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn message(role: &str, text: &str) -> String {
    let kind = if role == "user" {
        "input_text"
    } else {
        "output_text"
    };
    format!(
        "{{\"timestamp\":\"2026-12-27T08:59:00.000Z\",\"type\":\"response_item\",\"payload\":\
         {{\"type\":\"message\",\"role\":\"{role}\",\"content\":[{{\"type\":\"{kind}\",\"text\":\"{text}\"}}]}}}}\n"
    )
}

const META: &str = "{\"timestamp\":\"2026-12-27T08:59:00Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"s1\"}}\n";

#[test]
fn codex_is_idempotent_incremental_and_untouched() {
    let sandbox = Sandbox::new("codex");
    let source = sandbox.0.join("codex/sessions/2026/a.jsonl");
    append(&source, META);
    append(&source, &message("user", "first question"));
    append(&source, &message("assistant", "first answer"));
    let original = fs::read(&source).unwrap();

    assert!(sandbox.run("setup").0);
    assert!(
        sandbox
            .run("sync")
            .1
            .contains("New: 2  Changed: 0  Skipped: 0")
    );
    assert!(
        sandbox
            .run("sync")
            .1
            .contains("New: 0  Changed: 0  Skipped: 2")
    );
    assert!(sandbox.run("build").1.starts_with("Built: 1\n"));
    assert!(sandbox.run("build").1.starts_with("Built: 0\n"));
    assert_eq!(fs::read(&source).unwrap(), original);

    append(&source, "{\"torn\":\n");
    append(&source, &message("user", "second question"));
    append(&source, "{\"half a li");
    assert!(
        sandbox
            .run("sync")
            .1
            .contains("New: 1  Changed: 0  Skipped: 2")
    );
    assert!(sandbox.run("build").1.starts_with("Built: 1\n"));
    let docs = sandbox.outbox();
    let second = docs.iter().find(|d| d.contains("(Part 2)")).unwrap();
    assert!(second.contains("[2026-12-27-16-59] USER\nsecond question"));
    assert!(!second.contains("first answer"));
}

#[test]
fn opencode_edit_becomes_a_revision_and_unknown_data_fails() {
    let sandbox = Sandbox::new("opencode");
    fs::create_dir_all(sandbox.0.join("data/opencode")).unwrap();
    let db = rusqlite::Connection::open(sandbox.0.join("data/opencode/opencode.db")).unwrap();
    db.execute_batch(
        r#"CREATE TABLE session_v2(id TEXT, title TEXT, time_created INTEGER);
           CREATE TABLE session_message(id TEXT, session_id TEXT, type TEXT, seq INTEGER,
                                        time_created INTEGER, data TEXT);
           CREATE TABLE session_part(message_id TEXT, ordinal INTEGER, type TEXT, data TEXT);
           INSERT INTO session_v2 VALUES('s','Title',1);
           INSERT INTO session_message VALUES('m','s','assistant',1,1,
               '{"finish":"stop","model":{"id":"x","variant":"high"},"content":[]}');
           INSERT INTO session_part VALUES('m',0,'tool','{}');
           INSERT INTO session_part VALUES('m',1,'text','{"text":"old"}');"#,
    )
    .unwrap();
    assert!(sandbox.run("setup").0);
    assert!(sandbox.run("sync").1.contains("New: 1"));
    sandbox.run("build");

    db.execute_batch(r#"UPDATE session_part SET data='{"text":"new"}' WHERE ordinal=1;"#)
        .unwrap();
    assert!(sandbox.run("sync").1.contains("Changed: 1"));
    sandbox.run("build");
    assert!(
        sandbox
            .outbox()
            .iter()
            .any(|d| d.contains("шинэчилсэн\nnew"))
    );

    db.execute_batch(r#"INSERT INTO session_part VALUES('m',2,'mystery','{}');"#)
        .unwrap();
    let (ok, output) = sandbox.run("sync");
    assert!(!ok);
    assert!(output.contains("unknown part type"));
}

#[test]
fn agy_and_compressed_codex_split_over_files() {
    let sandbox = Sandbox::new("sources");
    let logs = sandbox.0.join("agy/brain/a1/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    append(
        &logs.join("transcript_full.jsonl"),
        concat!(
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-10-19T01:10:20Z","content":"<USER_REQUEST>\nhello agy\n</USER_REQUEST>\n<ADDITIONAL_METADATA>noise</ADDITIONAL_METADATA>"}"#,
            "\n",
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-10-19T01:10:21Z","content":"hi"}"#,
            "\n"
        ),
    );
    let sessions = sandbox.0.join("codex/sessions/2026");
    let first = [META, &message("user", "one")].concat();
    let packed = ruzstd::encoding::compress_to_vec(
        first.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    fs::write(sessions.join("a.jsonl.zst"), packed).unwrap();
    // The continuation repeats one message and adds one.
    append(&sessions.join("b.jsonl"), &first);
    append(&sessions.join("b.jsonl"), &message("assistant", "two"));

    assert!(sandbox.run("setup").0);
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 4  Changed: 0  Skipped: 0"),
        "{output}"
    );
    assert!(
        sandbox
            .run("sync")
            .1
            .contains("New: 0  Changed: 0  Skipped: 4")
    );
    assert!(sandbox.run("build").1.starts_with("Built: 2\n"));
    let docs = sandbox.outbox().concat();
    assert!(docs.contains("USER\nhello agy\n") && !docs.contains("noise"));
}

#[test]
fn codex_backups_and_recovery_are_read_once() {
    let sandbox = Sandbox::new("backups");
    let session = [META, &message("user", "kept")].concat();
    for dir in ["codex/backups/old", "state/codex-recovery/x"] {
        fs::create_dir_all(sandbox.0.join(dir)).unwrap();
        append(&sandbox.0.join(dir).join("s1.jsonl"), &session);
    }
    assert!(sandbox.run("setup").0);
    assert!(sandbox.run("sync").1.contains("New: 1  Changed: 0"));
    assert!(
        sandbox
            .run("sync")
            .1
            .contains("New: 0  Changed: 0  Skipped: 1")
    );
}

#[test]
fn lost_threads_keep_prompts_and_skill_blocks_are_dropped() {
    let sandbox = Sandbox::new("lost");
    let codex = sandbox.0.join("codex");
    let db = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE threads(id TEXT, name TEXT, title TEXT, first_user_message TEXT, created_at INTEGER);
         INSERT INTO threads VALUES('h','','','first',1);
         INSERT INTO threads VALUES('f','','','only first',1);",
    )
    .unwrap();
    append(
        &codex.join("history.jsonl"),
        "{\"session_id\":\"h\",\"ts\":2,\"text\":\"typed\"}\n",
    );
    let skill = message("user", "<skill>\\n<name>x</name>\\nbody\\n</skill>");
    append(
        &codex.join("sessions/2026/a.jsonl"),
        &[META, &skill, &message("user", "real")].concat(),
    );

    assert!(sandbox.run("setup").0);
    let (ok, output) = sandbox.run("sync");
    assert!(ok && output.contains("New: 3  Changed: 0"), "{output}");
    sandbox.run("build");
    let docs = sandbox.outbox().concat();
    assert!(docs.contains("typed") && docs.contains("only first") && !docs.contains("<skill>"));
}

#[test]
fn long_unicode_message_is_lossless_and_bounded() {
    let sandbox = Sandbox::new("split");
    let path = sandbox.0.join("codex/sessions/a.jsonl");
    append(&path, META);
    let body = "😀Ө".repeat(750_000);
    append(&path, &message("assistant", &body));
    append(&path, &message("user", "done"));
    assert!(sandbox.run("setup").0);
    assert!(sandbox.run("sync").0);
    assert!(sandbox.run("build").1.starts_with("Built: 5\n"));
    let mut docs = sandbox.outbox();
    docs.sort_by_key(|d| d.lines().nth(1).unwrap().to_owned());
    assert!(docs.iter().all(|d| d.encode_utf16().count() <= 490_000));
    assert_eq!(
        docs.iter()
            .flat_map(|d| d.lines())
            .filter(|l| l.starts_with(['😀', 'Ө']))
            .collect::<String>(),
        body
    );
    assert!(sandbox.run("build").1.starts_with("Built: 0\n"));
    assert!(sandbox.run("status").1.contains("Pending: 0"));
}

#[test]
fn metadata_is_separate_and_agy_backup_is_incremental() {
    let s = Sandbox::new("activity");
    let path = s.0.join("codex/sessions/t.jsonl");
    append(&path, META);
    append(&path, &message("user", "keep"));
    append(
        &path,
        concat!(
            r#"{"timestamp":"2026-10-19T01:10:20Z","type":"event_msg","payload":{"type":"task_started","turn_id":"x"}}"#,
            "\n",
            r#"{"timestamp":"2026-10-19T01:10:21Z","type":"response_item","payload":{"type":"function_call","name":"read","arguments":"private_argument","call_id":"42"}}"#,
            "\n"
        ),
    );
    let log = s.0.join("agy/backups/old/brain/a/.system_generated/logs");
    fs::create_dir_all(&log).unwrap();
    append(
        &log.join("transcript_full.jsonl"),
        concat!(
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-10-19T01:10:21Z","content":"backup text","tool_calls":[{"name":"test","args":"private_argument"}]}"#,
            "\n"
        ),
    );
    assert!(s.run("setup").0);
    for _ in 0..2 {
        assert!(s.run("sync").0);
        assert!(s.run("status").1.contains("Activity records: 3"));
    }
    assert!(s.run("build").0);
    let docs = s.outbox().concat();
    assert!(
        docs.contains("backup text") && docs.contains("keep") && !docs.contains("private_argument")
    );
    assert_eq!(fs::read_dir(s.0.join("Memory/Files")).unwrap().count(), 0);
}

#[test]
fn lost_rollout_does_not_duplicate_prompts_with_truncated_timestamps() {
    let sandbox = Sandbox::new("fallback");
    let codex = sandbox.0.join("codex");
    let source = codex.join("sessions/2026/a.jsonl");
    append(&source, META);
    append(&source, &message("user", "first").replace(".000Z", ".123Z"));
    let db = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE threads(id TEXT, title TEXT);
        INSERT INTO threads VALUES('s1','test');",
    )
    .unwrap();
    assert!(sandbox.run("setup").0);
    assert!(sandbox.run("sync").1.contains("New: 1"));
    fs::remove_file(source).unwrap();
    append(
        &codex.join("history.jsonl"),
        concat!(
            "{\"session_id\":\"s1\",\"ts\":1798361940,\"text\":\"first\"}\n",
            "{\"session_id\":\"s1\",\"ts\":1798361941,\"text\":\"second\"}\n"
        ),
    );
    for _ in 0..2 {
        assert!(sandbox.run("sync").0);
        assert!(sandbox.run("status").1.contains("Messages: 2\n"));
    }
}

#[test]
fn execution_history_preserves_prompt_fallback_and_replays_once() {
    let sandbox = Sandbox::new("history-execution");
    let codex = sandbox.0.join("codex");
    rusqlite::Connection::open(codex.join("state_5.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE threads(id TEXT,title TEXT,first_user_message TEXT,created_at INTEGER);
         INSERT INTO threads VALUES ('mixed','','user prompt',1),('activity','','',2);",
        )
        .unwrap();
    let history = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
    history.execute_batch("CREATE TABLE thread_items(thread_id TEXT,item_type TEXT,created_at_ms INTEGER,item_json TEXT,rollout_ordinal INTEGER)").unwrap();
    for id in ["mixed", "activity"] {
        history
            .execute(
                "INSERT INTO thread_items VALUES(?1,'commandExecution',3000,?2,1)",
                [
                    id,
                    r#"{"id":"run","command":"PRIVATE","aggregatedOutput":"PRIVATE","exitCode":0}"#,
                ],
            )
            .unwrap();
    }
    drop(history);
    for cmd in ["setup", "sync", "sync", "build"] {
        let (ok, log) = sandbox.run(cmd);
        assert!(ok, "{log}");
    }
    let db = rusqlite::Connection::open(sandbox.0.join("Memory/.data/archive.sqlite")).unwrap();
    let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM activity"), 2);
    assert_eq!(
        count("SELECT count(*) FROM activity WHERE detail LIKE '%PRIVATE%'"),
        0
    );
    assert_eq!(count("SELECT count(*) FROM message"), 1);
    let docs = sandbox.outbox();
    assert_eq!(docs.len(), 1);
    assert!(docs[0].contains("user prompt") && !docs[0].contains("PRIVATE"));
}

#[test]
fn unchanged_files_are_not_read_again_and_a_changed_thread_is_read_whole() {
    let sandbox = Sandbox::new("unchanged");
    let sessions = sandbox.0.join("codex/sessions/2026");
    let first = sessions.join("a.jsonl");
    append(&first, META);
    append(&first, &message("user", "one"));
    // Parsing this file prints a warning, which shows whether it was read.
    append(&first, "{\"torn\":\n");
    let second = sessions.join("b.jsonl");
    append(&second, META);
    append(&second, &message("assistant", "two"));

    assert!(sandbox.run("setup").0);
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 2  Changed: 0  Skipped: 0"),
        "{output}"
    );
    assert!(output.contains("torn line"), "{output}");

    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 0  Changed: 0  Skipped: 2"),
        "{output}"
    );
    assert!(!output.contains("torn line"), "{output}");

    // Nothing was written, so the backup is not copied again.
    let backup = sandbox.0.join("Memory/backups/archive.sqlite");
    let modified = || fs::metadata(&backup).unwrap().modified().unwrap();
    let before = modified();
    assert!(sandbox.run("sync").0);
    assert_eq!(modified(), before);

    // A rename in the thread index reaches the archive without reading the rollouts.
    let index = rusqlite::Connection::open(sandbox.0.join("codex/state_5.sqlite")).unwrap();
    index
        .execute_batch(
            "CREATE TABLE threads(id TEXT, name TEXT, title TEXT, first_user_message TEXT, created_at INTEGER);
             INSERT INTO threads VALUES('s1','Renamed','Renamed','one',1);",
        )
        .unwrap();
    let (ok, output) = sandbox.run("sync");
    assert!(ok && !output.contains("torn line"), "{output}");
    assert_ne!(modified(), before);
    for archive in [
        "Memory/.data/archive.sqlite",
        "Memory/backups/archive.sqlite",
    ] {
        let title: String = rusqlite::Connection::open(sandbox.0.join(archive))
            .unwrap()
            .query_row("SELECT title FROM conversation", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "Renamed");
    }

    // One file of the thread grows: its unchanged sibling is read again with it.
    append(&second, &message("user", "three"));
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 1  Changed: 0  Skipped: 2"),
        "{output}"
    );
    assert!(output.contains("torn line"), "{output}");

    // A lost raw copy is written again.
    let raw = sandbox
        .0
        .join("Memory/.data/raw/codex-local/sessions__2026__a.jsonl");
    fs::remove_file(&raw).unwrap();
    assert!(sandbox.run("sync").0);
    assert_eq!(fs::read(&raw).unwrap(), fs::read(&first).unwrap());
}

#[test]
fn an_unchanged_agy_session_keeps_its_live_copy_over_an_older_backup() {
    let sandbox = Sandbox::new("agy-unchanged");
    let step = |index: usize, text: &str| {
        format!(
            "{{\"step_index\":{index},\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"2026-10-19T01:10:20Z\",\"content\":\"{text}\"}}\n"
        )
    };
    let transcript = |root: &str| {
        let logs = sandbox.0.join(root).join("brain/a1/.system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        logs.join("transcript_full.jsonl")
    };
    let backup = transcript("agy/backups/old");
    append(&transcript("agy"), &step(0, "new text"));
    append(&backup, &step(0, "old text"));
    append(&backup, &step(1, "only in the backup"));

    assert!(sandbox.run("setup").0);
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 2  Changed: 0  Skipped: 0"),
        "{output}"
    );
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 0  Changed: 0  Skipped: 2"),
        "{output}"
    );

    // Only the backup changes: the live copy is read again and still wins.
    append(&backup, &step(2, "later"));
    let (ok, output) = sandbox.run("sync");
    assert!(
        ok && output.contains("New: 1  Changed: 0  Skipped: 2"),
        "{output}"
    );
}
