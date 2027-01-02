//! Subagent links, thoughts, parser upgrades, local tools and an archive upgrade.
use notebooks::store::Store;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn sandbox(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("nb-audit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    assert!(run(&root, &["setup"]).status().unwrap().success());
    root
}

fn run(root: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_notebooks"));
    c.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root.join("home"))
        .env("NOTEBOOKS_HOME", root)
        .args(args);
    c
}

fn send(root: &Path, v: Value) -> Value {
    let data = serde_json::to_vec(&v).unwrap();
    let mut child = run(root, &["native"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
    pipe.write_all(&data).unwrap();
    drop(pipe);
    serde_json::from_slice(&child.wait_with_output().unwrap().stdout[4..]).unwrap()
}

fn count(store: &Store, sql: &str) -> i64 {
    store.db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn an_imported_thought_leaves_the_transcript_but_is_kept() {
    let root = sandbox("thought");
    let mut chat = json!({"version":1,"service":"ai_studio","account":"a","id":"p","title":"t","messages":[
        {"id":"ch_q","at":1,"role":"user","text":"question"},
        {"id":"ch_t","at":2,"role":"assistant","text":"draft thinking"},
        {"id":"ch_a","at":3,"role":"assistant","text":"answer"}]});
    assert_eq!(send(&root, chat.clone())["new"], 3);
    chat["messages"].as_array_mut().unwrap().remove(1);
    chat["retract"] = json!([{"id":"ch_t","text":"draft thinking"}]);
    assert_eq!(send(&root, chat.clone())["ok"], true);
    assert_eq!(send(&root, chat)["skipped"], 2);
    let store = Store::open(&root).unwrap();
    assert_eq!(count(&store, "SELECT count(*) FROM message"), 2);
    assert_eq!(
        count(&store, "SELECT count(*) FROM activity WHERE kind='THOUGHT'"),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'thinking'"
        ),
        0
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_new_parser_reads_unchanged_chats_once_more() {
    let root = sandbox("parser");
    let start = json!({"version":1,"service":"claude","account":"a","op":"sync-start",
        "items":[{"id":"c","title":"t","revision":"1"}]});
    let chat = json!({"version":1,"service":"claude","account":"a","id":"c","title":"t",
        "messages":[{"id":"m","at":1,"role":"user","text":"hi"}]});
    assert_eq!(send(&root, chat)["ok"], true);
    let run_id = send(&root, start.clone())["run"].clone();
    let ack =
        json!({"version":1,"service":"claude","account":"a","op":"sync-ack","run":run_id,"id":"c"});
    assert_eq!(send(&root, ack)["ok"], true);
    assert_eq!(send(&root, start.clone())["done"], 1);
    Store::open(&root)
        .unwrap()
        .db
        .execute("DELETE FROM web_parser", [])
        .unwrap();
    assert_eq!(send(&root, start)["done"], 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn codex_and_claude_code_subagents_are_linked_and_no_answer_is_lost() {
    let root = sandbox("local");
    let write = |path: &str, lines: &[Value]| {
        let path = root.join("home").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(path, text).unwrap();
    };
    let at = "2026-01-02T03:04:05.000Z";
    let parent = "11111111-1111-1111-1111-111111111111";
    let child = "22222222-2222-2222-2222-222222222222";
    let said = |role: &str, kind: &str, text: &str| {
        json!({"timestamp":at,"type":"response_item",
        "payload":{"type":"message","role":role,"content":[{"type":kind,"text":text}]}})
    };
    let event = |text: &str| json!({"timestamp":at,"type":"event_msg","payload":{"type":"agent_message","message":text}});
    write(
        &format!(".codex/sessions/rollout-{parent}.jsonl"),
        &[
            json!({"type":"session_meta","payload":{"id":parent}}),
            said("user", "input_text", "Phase 7 migration"),
            said("assistant", "output_text", "mirrored answer"),
            event("mirrored answer"),
            event("only in the event log"),
        ],
    );
    write(
        &format!(".codex/sessions/rollout-{child}.jsonl"),
        &[
            json!({"type":"session_meta","payload":{"id":child,"source":{"subagent":{"thread_spawn":{"parent_thread_id":parent}}}}}),
            said("user", "input_text", "child task"),
        ],
    );
    write(
        ".claude/projects/p/s1.jsonl",
        &[
            json!({"type":"user","uuid":"u","timestamp":at,"message":{"content":"from claude code"}}),
        ],
    );
    write(
        ".claude/projects/p/s1/subagents/agent-1.jsonl",
        &[json!({"type":"user","uuid":"v","timestamp":at,"message":{"content":"subtask"}})],
    );
    for tool in ["codex", "claude_code"] {
        for _ in 0..2 {
            assert!(run(&root, &["sync", tool]).status().unwrap().success());
        }
    }
    let mut store = Store::open(&root).unwrap();
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message WHERE text='only in the event log'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message WHERE text='mirrored answer'"
        ),
        1
    );
    assert_eq!(
        count(&store, "SELECT count(*) FROM activity WHERE kind='PARENT'"),
        2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM conversation WHERE service='claude_code'"
        ),
        2
    );
    notebooks::build::run(&mut store).unwrap();
    drop(store);
    let mut all = String::new();
    let mut folders = vec![root.join(".data/outbox")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                all += &std::fs::read_to_string(path).unwrap();
            }
        }
    }
    assert!(
        all.contains(&format!("Parent chat: Phase 7 migration [{parent}]")),
        "{all}"
    );
    assert!(all.contains("Parent chat: from claude code [s1]"), "{all}");
    let found = run(&root, &["search", "event", "log"]).output().unwrap();
    assert!(String::from_utf8(found.stdout).unwrap().contains(parent));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_version_7_archive_is_upgraded_and_indexed() {
    let root = sandbox("upgrade");
    let chat = json!({"version":1,"service":"claude","account":"a","id":"c","title":"t",
        "messages":[{"id":"m","at":1,"role":"user","text":"хуучин архивын мессеж"}]});
    assert_eq!(send(&root, chat)["new"], 1);
    Store::open(&root).unwrap().db.execute_batch(
        "DROP TRIGGER message_fts_insert; DROP TRIGGER message_fts_delete; DROP TRIGGER message_fts_update;
         DROP TABLE message_fts; DROP TABLE nb_append; PRAGMA user_version=7;").unwrap();
    let store = Store::open(&root).unwrap();
    assert_eq!(count(&store, "PRAGMA user_version"), 8);
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'архив'"
        ),
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_better_reading_replaces_the_garbled_answer_but_a_real_edit_keeps_both() {
    let root = sandbox("supersede");
    let chat = |a: &str, b: &str| {
        json!({"version":1,"service":"chatgpt","account":"a","id":"c","title":"t",
        "messages":[{"id":"cite","at":1,"role":"assistant","text":a},{"id":"edit","at":2,"role":"assistant","text":b}]})
    };
    assert_eq!(
        send(
            &root,
            chat("Answer \u{e200}cite\u{e202}turn0search0\u{e201}", "first")
        )["new"],
        2
    );
    assert_eq!(
        send(&root, chat("Answer [E](<https://e.org>)", "rewritten"))["changed"],
        2
    );
    let store = Store::open(&root).unwrap();
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message WHERE native_id='cite'"
        ),
        1
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM message WHERE native_id='edit'"
        ),
        2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM activity WHERE kind='SUPERSEDED'"
        ),
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}
