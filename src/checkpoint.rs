//! Durable, per-service/account work list. A chat is acknowledged only after import.
use crate::{model::Result, store::Store, web::field};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub const MIGRATION:&str="BEGIN IMMEDIATE;
CREATE TABLE web_sync_run(id INTEGER PRIMARY KEY AUTOINCREMENT, service TEXT NOT NULL, account TEXT NOT NULL, prepared INTEGER NOT NULL DEFAULT 0, UNIQUE(service,account));
CREATE TABLE web_sync_item(run INTEGER NOT NULL REFERENCES web_sync_run(id) ON DELETE CASCADE, ordinal INTEGER NOT NULL, cid TEXT NOT NULL, descriptor TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(run,cid), UNIQUE(run,ordinal));
PRAGMA user_version=4; COMMIT;";

fn snapshot(
    db: &rusqlite::Connection,
    service: &str,
    account: &str,
    request: &Value,
) -> Result<Value> {
    let run: Option<(i64, bool)> = db
        .query_row(
            "SELECT id,prepared FROM web_sync_run WHERE service=? AND account=?",
            params![service, account],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((run, prepared)) = run else {
        return Ok(json!({"ok":true,"run":null}));
    };
    let (total, done): (i64, i64) = db.query_row(
        "SELECT count(*),coalesce(sum(done),0) FROM web_sync_item WHERE run=?",
        [run],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Extension replies must fit the browser's native-message limit. Manual
    // callers can still request the entire queue to apply their own filters.
    let limit = request["batch"].as_i64().unwrap_or(-1);
    let deferred = serde_json::to_string(&request["deferred"])?;
    let mut q = db.prepare(
        "SELECT descriptor FROM web_sync_item WHERE run=? AND done=0
        AND cid NOT IN (SELECT value FROM json_each(?) WHERE type='text') ORDER BY ordinal LIMIT ?",
    )?;
    let rows = q
        .query_map(params![run, deferred, limit], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let pending = rows
        .iter()
        .map(|s| serde_json::from_str::<Value>(s))
        .collect::<serde_json::Result<Vec<_>>>()?;
    Ok(json!({"ok":true,"run":run,"total":total,"done":done,"pending":pending,"prepared":prepared}))
}

pub fn handle(root: &Path, v: &Value, service: &str) -> Result<Value> {
    let account = field(v, "account")?;
    let op = field(v, "op")?;
    let mut s = Store::open_writer(root)?;
    if op == "sync-state" {
        return snapshot(&s.db, service, account, v);
    }
    if op == "sync-start" {
        let items = v["items"].as_array().ok_or("missing inventory")?;
        if items.len() > 100000 {
            return Err("inventory too large".into());
        }
        let mut seen = HashSet::new();
        let mut descriptors = Vec::with_capacity(items.len());
        for item in items {
            let (cid, desc) = if let Some(id) = item.as_str() {
                (id, json!(id))
            } else {
                let id = field(item, "id")?;
                (id, {
                    item["title"].as_str().ok_or("missing title")?;
                    item.clone()
                })
            };
            if cid.is_empty()
                || cid.len() > 512
                || cid.chars().any(char::is_control)
                || !seen.insert(cid)
            {
                return Err("invalid inventory".into());
            }
            descriptors.push((cid, serde_json::to_string(&desc)?));
        }
        let tx = s.db.transaction()?;
        // Reuse only acknowledged items with an explicit provider revision.
        let previous = {
            let mut q = tx.prepare("SELECT descriptor FROM web_sync_item i JOIN web_sync_run r ON i.run=r.id WHERE r.service=? AND r.account=? AND i.done=1")?;
            q.query_map(params![service, account], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<HashSet<_>>>()?
        };
        // Many chats vanishing at once usually means a broken list or the wrong account.
        // Nothing is deleted from the archive; the user is only told.
        let listed: Vec<String> = tx
            .prepare("SELECT cid FROM web_sync_item i JOIN web_sync_run r ON i.run=r.id WHERE r.service=? AND r.account=?")?
            .query_map(params![service, account], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let missing = listed
            .iter()
            .filter(|id| !seen.contains(id.as_str()))
            .count();
        tx.execute(
            "DELETE FROM web_sync_run WHERE service=? AND account=?",
            params![service, account],
        )?;
        tx.execute(
            "INSERT INTO web_sync_run(service,account) VALUES(?,?)",
            params![service, account],
        )?;
        let run = tx.last_insert_rowid();
        for (i, (cid, desc)) in descriptors.iter().enumerate() {
            tx.execute(
                "INSERT INTO web_sync_item(run,ordinal,cid,descriptor,done) VALUES(?,?,?,?,?)",
                params![
                    run,
                    i as i64,
                    cid,
                    desc,
                    previous.contains(desc)
                        && items[i]["revision"].as_str().is_some_and(|s| !s.is_empty())
                ],
            )?;
        }
        tx.commit()?;
        let mut state = snapshot(&s.db, service, account, v)?;
        if missing >= 10 && missing * 5 > listed.len() {
            state["missing"] = json!({"missing":missing,"previous":listed.len()});
        }
        return Ok(state);
    }
    let run = v["run"].as_i64().ok_or("missing run")?;
    if s.db
        .query_row(
            "SELECT id FROM web_sync_run WHERE service=? AND account=?",
            params![service, account],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        != Some(run)
    {
        return Err("stale run".into());
    }
    if op == "sync-ack" {
        let id = field(v, "id")?;
        if v["empty"] != true {
            s.db.query_row(
                "SELECT 1 FROM conversation WHERE service=? AND account=? AND native_id=?",
                params![service, account, id],
                |_| Ok(()),
            )?;
        }
        // A chat read while an answer was still empty loses its revision, so it is read again.
        if s.db.execute(
            "UPDATE web_sync_item SET done=1,
             descriptor=CASE WHEN ?3 AND json_type(descriptor)='object'
                 THEN json_remove(descriptor,'$.revision') ELSE descriptor END
             WHERE run=?1 AND cid=?2",
            params![run, id, v["volatile"] == true],
        )? != 1
        {
            return Err("unknown chat".into());
        }
        return Ok(json!({"ok":true}));
    }
    if op == "sync-finish" {
        if s.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM web_sync_item WHERE run=? AND done=0)",
            [run],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("unfinished run".into());
        }
        let _ =
            crate::files::cleanup_stale_incoming(root, std::time::Duration::from_secs(24 * 3600));
        let built = crate::build::run(&mut s)?;
        s.backup()?;
        let documents = crate::pack::run(&s)?;
        s.db.execute("UPDATE web_sync_run SET prepared=1 WHERE id=?", [run])?;
        s.backup()?;
        return Ok(json!({"ok":true,"built":built,"documents":documents}));
    }
    Err("unknown checkpoint operation".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistent_isolated_and_stale_run_rejected() {
        let root = std::env::temp_dir().join(format!("nb-checkpoint-{}", std::process::id()));
        let _s = Store::setup(&root).unwrap();
        drop(_s);
        let call = |op: &str, account: &str, more: Value| {
            let mut v = json!({"op":op,"account":account});
            v.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            handle(&root, &v, "claude")
        };
        let run = call("sync-start", "a", json!({"items":["a","b"]})).unwrap()["run"].clone();
        assert!(call("sync-finish", "a", json!({"run":run})).is_err());
        assert!(call("sync-ack", "a", json!({"run":run,"id":"a"})).is_err());
        call("sync-ack", "a", json!({"run":run,"id":"a","empty":true})).unwrap();
        assert_eq!(
            call("sync-state", "a", json!({})).unwrap()["pending"],
            json!(["b"])
        );
        assert!(call("sync-state", "b", json!({})).unwrap()["run"].is_null());
        assert!(call("sync-start", "a", json!({"items":["x","x"]})).is_err());
        call("sync-start", "a", json!({"items":["x"]})).unwrap();
        assert!(call("sync-ack", "a", json!({"run":run,"id":"b","empty":true})).is_err());
        let inventory =
            |rev: &str| json!({"items":[{"id":"c","title":"Chat","revision":rev},"unversioned"]});
        let first = call("sync-start", "a", inventory("1")).unwrap();
        let page = call("sync-state", "a", json!({"batch":1,"deferred":["c"]})).unwrap();
        assert_eq!(page["pending"], json!(["unversioned"]));
        assert_eq!(page["done"], 0);
        for id in ["c", "unversioned"] {
            call(
                "sync-ack",
                "a",
                json!({"run":first["run"],"id":id,"empty":true}),
            )
            .unwrap();
        }
        assert_eq!(
            call("sync-start", "a", inventory("1")).unwrap()["pending"],
            json!(["unversioned"])
        );
        assert_eq!(call("sync-start", "b", inventory("1")).unwrap()["done"], 0);
        assert_eq!(call("sync-start", "a", inventory("2")).unwrap()["done"], 0);
        std::fs::remove_dir_all(root).unwrap();
    }
}
