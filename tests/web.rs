use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};
#[test]
fn framed_input_replay_reject_and_build() {
    let root = std::env::temp_dir().join(format!("nb-web-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let run = |cmd: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_notebooks"));
        c.env("NOTEBOOKS_HOME", &root).arg(cmd);
        c
    };
    assert!(run("setup").output().unwrap().status.success());
    let send = |v: Value| {
        let data = serde_json::to_vec(&v).unwrap();
        let mut child = run("native")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        pipe.write_all(&data).unwrap();
        drop(pipe);
        let out = child.wait_with_output().unwrap().stdout;
        assert_eq!(
            u32::from_le_bytes(out[..4].try_into().unwrap()) as usize,
            out.len() - 4
        );
        serde_json::from_slice::<Value>(&out[4..]).unwrap()
    };
    let mut v = json!({"version":1,"service":"claude","account":"a","id":"c","title":"test","messages":[{"id":"m","at":1000,"role":"user","text":"hello"}]});
    assert_eq!(send(v.clone())["new"], 1);
    assert_eq!(send(v.clone())["skipped"], 1);
    let mut file = json!({"version":1,"service":"claude","account":"a","id":"c","op":"file","mid":"m","at":1000,"name":"hello.txt","data":"YWJj","size":3,"sha":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"});
    assert_eq!(send(file.clone())["linked"], 1);
    assert_eq!(send(file.clone())["linked"], 0);
    assert_eq!(
        fs::read(root.join("Files/1970-01/01-08-00_hello_ba7816bf8f01.txt")).unwrap(),
        b"abc"
    );
    for (k, val) in [
        ("name", json!("../unsafe")),
        ("account", json!("bad")),
        ("mid", json!("other")),
        ("size", json!(2)),
        ("data", json!("YmJi")),
        ("service", json!("codex")),
    ] {
        let old = file[k].take();
        file[k] = val;
        assert_eq!(send(file.clone())["ok"], false);
        file[k] = old;
    }
    v["messages"][0]["role"] = json!("unknown");
    assert_eq!(send(v.clone())["ok"], false);
    v["messages"][0]["role"] = json!("user");
    v["account"] = json!("b");
    assert_eq!(send(v)["new"], 1);
    assert!(run("build").output().unwrap().status.success());
    let docs = fs::read_dir(root.join(".data/outbox"))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect::<String>();
    assert_eq!(
        docs.matches("File: hello.txt | ID: ba7816bf8f01").count(),
        2
    );
    assert!(!docs.contains("YWJj"));
    let prepare = json!({"version":1,"service":"claude","op":"prepare"});
    assert_eq!(send(prepare.clone())["built"], 0);
    file["name"] = json!("second.txt");
    assert_eq!(send(file)["linked"], 1);
    assert_eq!(send(prepare.clone())["built"], 1);
    assert_eq!(send(prepare)["built"], 0);
    assert_eq!(fs::read_dir(root.join("Files/1970-01")).unwrap().count(), 1);
    let part = fs::read_dir(root.join(".data/outbox"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(part, "corruption").unwrap();
    assert!(!run("pack").output().unwrap().status.success());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn concurrent_native_writers_serialize_without_conflict() {
    let root = std::env::temp_dir().join(format!("nb-par-writers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    let setup = Command::new(env!("CARGO_BIN_EXE_notebooks"))
        .env("NOTEBOOKS_HOME", &root)
        .arg("setup")
        .output()
        .unwrap();
    assert!(setup.status.success());

    let mut handles = Vec::new();
    for (svc, count) in [("claude", 4), ("gemini", 4), ("chatgpt", 5)] {
        for i in 0..count {
            let root = root.clone();
            handles.push(std::thread::spawn(move || {
                let send = |v: Value| {
                    let data = serde_json::to_vec(&v).unwrap();
                    let mut child = Command::new(env!("CARGO_BIN_EXE_notebooks"))
                        .env("NOTEBOOKS_HOME", &root)
                        .arg("native")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap();
                    let mut pipe = child.stdin.take().unwrap();
                    pipe.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
                    pipe.write_all(&data).unwrap();
                    drop(pipe);
                    let out = child.wait_with_output().unwrap();
                    assert!(out.status.success(), "native exited nonzero");
                    let stdout = out.stdout;
                    assert_eq!(
                        u32::from_le_bytes(stdout[..4].try_into().unwrap()) as usize,
                        stdout.len() - 4
                    );
                    serde_json::from_slice::<Value>(&stdout[4..]).unwrap()
                };
                let acct = format!("acc-{i}");
                let start = send(json!({
                    "version": 1, "service": svc, "account": acct,
                    "op": "sync-start", "items": ["shared-cid"]
                }));
                assert_eq!(start["ok"], true);
                let run = start["run"].as_i64().unwrap();
                let saved = send(json!({
                    "version": 1, "service": svc, "account": acct,
                    "id": "shared-cid", "title": "Parallel",
                    "messages": [{"id": "m1", "at": 1000, "role": "user", "text": format!("{svc}:{acct}")}]
                }));
                assert_eq!(saved["ok"], true);
                assert_eq!(saved["new"], 1);
                let ack = send(json!({
                    "version": 1, "service": svc, "account": acct,
                    "op": "sync-ack", "run": run, "id": "shared-cid", "empty": false
                }));
                assert_eq!(ack["ok"], true);
                let fin = send(json!({
                    "version": 1, "service": svc, "account": acct,
                    "op": "sync-finish", "run": run
                }));
                assert_eq!(fin["ok"], true);
            }));
        }
    }
    for h in handles {
        h.join().unwrap();
    }
    let status = Command::new(env!("CARGO_BIN_EXE_notebooks"))
        .env("NOTEBOOKS_HOME", &root)
        .arg("status")
        .output()
        .unwrap();
    let text = String::from_utf8(status.stdout).unwrap();
    assert!(text.contains("Conversations: 13"), "{text}");
    assert!(text.contains("Messages: 13"), "{text}");
    assert!(text.contains("Pending: 0"), "{text}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn rejects_local_ai_services_and_surfaces_errors() {
    let root = std::env::temp_dir().join(format!("nb-local-reject-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .env("NOTEBOOKS_HOME", &root)
            .arg("setup")
            .output()
            .unwrap()
            .status
            .success()
    );
    let send_raw = |data: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .env("NOTEBOOKS_HOME", &root)
            .arg("native")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        pipe.write_all(data).unwrap();
        drop(pipe);
        let out = child.wait_with_output().unwrap().stdout;
        serde_json::from_slice::<Value>(&out[4..]).unwrap()
    };
    let bad_json = send_raw(b"{not-json");
    assert_eq!(bad_json["ok"], false);
    assert!(bad_json["error"].as_str().is_some_and(|s| !s.is_empty()));

    for svc in ["codex", "opencode", "agy"] {
        let v = json!({
            "version": 1, "service": svc, "account": "local", "id": "c1", "op": "file",
            "mid": "m1", "at": 1000, "name": "secret.txt", "data": "YWJj", "size": 3,
            "sha": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        });
        let res = send_raw(&serde_json::to_vec(&v).unwrap());
        assert_eq!(res["ok"], false);
        assert!(res["error"].as_str().is_some_and(|s| !s.is_empty()));
    }
    assert_eq!(fs::read_dir(root.join("Files")).unwrap().count(), 0);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cross_account_file_dedup_and_receipt_integrity() {
    let root = std::env::temp_dir().join(format!("nb-receipt-iso-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .env("NOTEBOOKS_HOME", &root)
            .arg("setup")
            .output()
            .unwrap()
            .status
            .success()
    );
    let send = |v: Value| {
        let data = serde_json::to_vec(&v).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .env("NOTEBOOKS_HOME", &root)
            .arg("native")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        pipe.write_all(&data).unwrap();
        drop(pipe);
        let out = child.wait_with_output().unwrap().stdout;
        serde_json::from_slice::<Value>(&out[4..]).unwrap()
    };
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    for (acct, nref) in [("accA", "ref-a"), ("accB", "ref-b")] {
        assert_eq!(
            send(
                json!({"version":1,"service":"claude","account":acct,"id":"c","title":"t","messages":[{"id":"m","at":1000,"role":"user","text":"hi"}] })
            )["new"],
            1
        );
        assert_eq!(
            send(
                json!({"version":1,"service":"claude","account":acct,"id":"c","op":"file","mid":"m","native_ref":nref,"at":1000,"name":"doc.txt","data":"YWJj","size":3,"sha":sha})
            )["linked"],
            1
        );
    }
    assert_eq!(fs::read_dir(root.join("Files/1970-01")).unwrap().count(), 1);
    let rc_a = send(
        json!({"version":1,"service":"claude","account":"accA","id":"c","op":"file-receipts","refs":[{"native_ref":"ref-a","mid":"m","name":"doc.txt","size":3,"at":1000},{"native_ref":"ref-b","mid":"m","name":"doc.txt","size":3,"at":1000}]}),
    );
    assert_eq!(rc_a["verified"].as_array().unwrap().len(), 1);
    assert_eq!(rc_a["verified"][0]["native_ref"], "ref-a");
    assert_eq!(rc_a["pending"], json!([1]));

    let disk = root.join("Files/1970-01/01-08-00_doc_ba7816bf8f01.txt");
    fs::write(&disk, b"xyz").unwrap();
    let rc_corrupt = send(
        json!({"version":1,"service":"claude","account":"accA","id":"c","op":"file-receipts","refs":[{"native_ref":"ref-a","mid":"m","name":"doc.txt","size":3,"at":1000}]}),
    );
    assert_eq!(rc_corrupt["verified"].as_array().unwrap().len(), 0);
    assert_eq!(rc_corrupt["pending"], json!([0]));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn persistent_native_loop_handles_multiple_frames_in_one_process() {
    use std::io::Read;
    let root = std::env::temp_dir().join(format!("nb-native-loop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_notebooks"))
            .env("NOTEBOOKS_HOME", &root)
            .arg("setup")
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_notebooks"))
        .env("NOTEBOOKS_HOME", &root)
        .arg("native")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut rpc = |v: Value| {
        let data = serde_json::to_vec(&v).unwrap();
        stdin.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        stdin.write_all(&data).unwrap();
        stdin.flush().unwrap();
        let mut len = [0u8; 4];
        stdout.read_exact(&mut len).unwrap();
        let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
        stdout.read_exact(&mut buf).unwrap();
        serde_json::from_slice::<Value>(&buf).unwrap()
    };
    let r1 = rpc(
        json!({"version":1,"service":"claude","account":"a","id":"c1","title":"t1","messages":[{"id":"m1","at":1000,"role":"user","text":"one"}]}),
    );
    let r2 = rpc(
        json!({"version":1,"service":"claude","account":"a","id":"c2","title":"t2","messages":[{"id":"m2","at":2000,"role":"user","text":"two"}]}),
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert_eq!(r1["new"], 1);
    assert_eq!(r2["new"], 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_finished_list_is_handed_back_so_a_short_list_can_stop_early() {
    let root = std::env::temp_dir().join(format!("nb-known-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    notebooks::store::Store::setup(&root).unwrap();
    let send = |mut v: Value| {
        v["version"] = json!(1);
        v["account"] = json!("a");
        notebooks::checkpoint::handle(&root, &v, "chatgpt").unwrap()
    };
    let known = || send(json!({"op":"sync-known","offset":0}));
    assert_eq!(known()["items"], json!([]), "nothing listed yet");

    let item = json!({"id":"c1","title":"T","revision":"r1"});
    let run = send(json!({"op":"sync-start","items":[item, "c2"],"full":true}))["run"].clone();
    send(json!({"op":"sync-ack","run":run,"id":"c1","empty":true}));
    assert_eq!(
        known()["items"],
        json!([{"id":"c1","title":"T","revision":"r1","done":true}, {"id":"c2","done":false}])
    );

    // The same descriptor merged back by a short list stays imported.
    let again = send(json!({"op":"sync-start","items":[item, "c2"],"full":false}));
    assert_eq!(
        (again["done"].as_i64(), again["total"].as_i64()),
        (Some(1), Some(2))
    );
    fs::remove_dir_all(&root).unwrap();
}
