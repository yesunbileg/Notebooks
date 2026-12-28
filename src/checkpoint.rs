//! Durable, per-service/account work list. A chat is acknowledged only after import.
use crate::{model::Result, store::Store, web::field};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub const MIGRATION:&str="BEGIN IMMEDIATE;
CREATE TABLE web_sync_run(id INTEGER PRIMARY KEY AUTOINCREMENT, service TEXT NOT NULL, account TEXT NOT NULL, prepared INTEGER NOT NULL DEFAULT 0, UNIQUE(service,account));
CREATE TABLE web_sync_item(run INTEGER NOT NULL REFERENCES web_sync_run(id) ON DELETE CASCADE, ordinal INTEGER NOT NULL, cid TEXT NOT NULL, descriptor TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(run,cid), UNIQUE(run,ordinal));
PRAGMA user_version=4; COMMIT;";

fn snapshot(db: &rusqlite::Connection, service: &str, account: &str) -> Result<Value> {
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
    let total: i64 = db.query_row(
        "SELECT count(*) FROM web_sync_item WHERE run=?",
        [run],
        |r| r.get(0),
    )?;
    let mut q =
        db.prepare("SELECT descriptor FROM web_sync_item WHERE run=? AND done=0 ORDER BY ordinal")?;
    let rows = q
        .query_map([run], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let pending = rows
        .iter()
        .map(|s| serde_json::from_str::<Value>(s))
        .collect::<serde_json::Result<Vec<_>>>()?;
    Ok(
        json!({"ok":true,"run":run,"total":total,"done":total-pending.len() as i64,"pending":pending,"prepared":prepared}),
    )
}

pub fn handle(root: &Path, v: &Value, service: &str) -> Result<Value> {
    let account = field(v, "account")?;
    let op = field(v, "op")?;
    let mut s = Store::open_writer(root)?;
    if op == "sync-state" {
        return snapshot(&s.db, service, account);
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
                (
                    id,
                    json!({"id":id,"title":item["title"].as_str().ok_or("missing title")?}),
                )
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
                "INSERT INTO web_sync_item(run,ordinal,cid,descriptor) VALUES(?,?,?,?)",
                params![run, i as i64, cid, desc],
            )?;
        }
        tx.commit()?;
        return snapshot(&s.db, service, account);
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
        if s.db.execute(
            "UPDATE web_sync_item SET done=1 WHERE run=? AND cid=?",
            params![run, id],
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
        let built = crate::build::run(&mut s)?;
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
        std::fs::remove_dir_all(root).unwrap();
    }
}
