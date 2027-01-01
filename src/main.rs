mod agy;
mod build;
mod checkpoint;
mod codex;
mod files;
mod memory;
mod menu;
mod model;
mod nblm;
mod opencode;
mod probe;
mod publish;
mod scan;
mod session;
mod store;
mod summ;
mod sync;
mod text;
mod time;
mod verify;
mod web;

use model::Result;
use nblm::Remote;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use store::Store;

const USAGE: &str = "usage: notebooks <menu|setup|sync|build|status|verify|plan|summ>
       notebooks session <google-account-id>
       notebooks smoke <google-account-id>
       notebooks probe <google-account-id>
       notebooks publish <google-account-id> [notebook-id]";

/// `NOTEBOOKS_RECENT_NOTES`: how many of the newest chats are always notes (default 100),
/// or `all` to never pack a backlog into text sources.
fn limits() -> model::Result<publish::Limits> {
    let mut limits = publish::Limits::default();
    if let Some(value) = std::env::var_os("NOTEBOOKS_RECENT_NOTES") {
        limits.recent_notes = match value.to_str() {
            Some("all") => usize::MAX,
            Some(n) => n
                .parse()
                .map_err(|_| "NOTEBOOKS_RECENT_NOTES must be a number or \"all\"")?,
            None => return Err("NOTEBOOKS_RECENT_NOTES must be a number or \"all\"".into()),
        };
    }
    Ok(limits)
}

fn root() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("NOTEBOOKS_HOME").filter(|v| !v.is_empty()) {
        return Ok(dir.into());
    }
    Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join("Memory"))
}

/// Commands that talk to NotebookLM with the keyring session. All are started by hand.
fn remote_command(command: &str, account: &str, rest: &[String]) -> Result<ExitCode> {
    match (command, rest) {
        ("session", []) => {
            let mut direct = nblm::Direct::connect(account)?;
            let notebooks = direct.notebooks()?;
            println!(
                "NotebookLM session is valid for this account; read-only notebook list: {}",
                notebooks.len()
            );
        }
        ("smoke", []) => {
            let mut remote = nblm::Direct::connect(account)?;
            for line in probe::smoke(&mut remote)? {
                println!("{line}");
            }
        }
        ("probe", []) => {
            let store = Store::open(&root()?)?;
            let mut remote = nblm::Direct::connect(account)?;
            let outcome = probe::run(&mut remote, publish::Limits::default(), true)?;
            store.db.execute(
                "INSERT OR REPLACE INTO nb_probe VALUES(?,?,?,unixepoch()*1000)",
                [account, outcome.verdict, &outcome.report.join("\n")],
            )?;
            if outcome.verdict != probe::FREED {
                return Ok(ExitCode::FAILURE);
            }
        }
        ("publish", [] | [_]) => {
            let mut store = Store::open(&root()?)?;
            let mut remote = nblm::Direct::connect(account)?;
            let r = publish::run(
                &mut store,
                &mut remote,
                account,
                rest.first().map(String::as_str),
                limits()?,
            )?;
            store.backup()?;
            println!(
                "Notes: {} created, {} updated, {} unchanged, {} freed\nText sources added: {}  Rollovers: {}",
                r.created, r.updated, r.skipped, r.deleted, r.sources, r.rollovers
            );
            for conflict in &r.conflicts {
                eprintln!("Conflict: {conflict}");
            }
            if !r.conflicts.is_empty() {
                return Ok(ExitCode::FAILURE);
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn run() -> Result<ExitCode> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|s| s.starts_with("chrome-extension://") || s == "native")
    {
        web::native(&root()?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [command, account, rest @ ..] = args.as_slice() {
        return remote_command(command, account, rest);
    }
    let [command] = args.as_slice() else {
        return Err(USAGE.into());
    };
    if command == "summ" {
        summ::run(std::io::stdin().lock(), std::io::stdout().lock())?;
        return Ok(ExitCode::SUCCESS);
    }
    let root = root()?;
    match command.as_str() {
        "menu" => menu::run(&root)?,
        "setup" => {
            Store::setup(&root)?;
            println!("Ready: {}", root.display());
        }
        "sync" => {
            if sync::run(&mut Store::open(&root)?)? > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        "build" => println!("Built: {}", build::run(&mut Store::open(&root)?)?),
        "plan" => {
            let limits = limits()?;
            let p = publish::plan(&Store::open(&root)?, limits)?;
            println!(
                "Chats: {}\nChat notes: {}\nMemory notes: {}\nNotes: {}/{}\nText sources: {}/{}\nNotebooks: {}\nEstimate for an empty notebook.",
                p.chats,
                p.chat_notes,
                p.memory_notes,
                p.notes,
                limits.notes,
                p.sources,
                limits.sources,
                p.notebooks
            );
        }
        "verify" => {
            if verify::run(&Store::open(&root)?)? > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        "status" => {
            let store = Store::open(&root)?;
            let count = |sql: &str| store.db.query_row(sql, [], |r| r.get::<_, i64>(0));
            println!(
                "Web files: {}  Links: {}",
                count("SELECT count(*) FROM web_file")?,
                count("SELECT count(*) FROM file_link")?
            );
            println!(
                "Activity records: {}",
                count("SELECT count(*) FROM activity")?
            );
            println!(
                "Conversations: {}\nMessages: {}\nPending: {}\nBuilt parts: {}",
                count("SELECT count(distinct conversation_id) FROM message")?,
                count("SELECT count(*) FROM message")?,
                count("SELECT count(*) FROM message WHERE part IS NULL")?
                    + count("SELECT count(*) FROM file_link WHERE part IS NULL")?,
                count("SELECT count(*) FROM part")?,
            );
            let mut runs = store.db.prepare(
                "SELECT r.service,r.id,coalesce(sum(i.done),0),count(i.cid),r.prepared
                 FROM web_sync_run r LEFT JOIN web_sync_item i ON i.run=r.id
                 GROUP BY r.id ORDER BY r.service,r.id",
            )?;
            let mut rows = runs.query([])?;
            while let Some(row) = rows.next()? {
                let service: String = row.get(0)?;
                let run: i64 = row.get(1)?;
                let done: i64 = row.get(2)?;
                let total: i64 = row.get(3)?;
                let prepared: bool = row.get(4)?;
                println!(
                    "{service} run {run}: {done}/{total} chats, {} pending, prepared={prepared}",
                    total - done
                );
            }
            println!(
                "Published notes: {}  Text sources: {}",
                count("SELECT count(*) FROM nb_note WHERE sha IS NOT NULL")?,
                count("SELECT count(*) FROM nb_source WHERE state='done'")?
            );
        }
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::FAILURE
    })
}
