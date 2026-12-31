mod agy;
mod build;
mod checkpoint;
mod codex;
mod files;
mod google;
mod memory;
mod model;
mod opencode;
mod pack;
mod rollover;
mod store;
mod summ;
mod sync;
mod time;
mod verify;
mod web;

use model::Result;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use store::Store;

const USAGE: &str =
    "usage: notebooks <setup|sync|build|notes-plan|status|verify|pack|summ [--packs|--rollover]>";

fn root() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("NOTEBOOKS_HOME").filter(|v| !v.is_empty()) {
        return Ok(dir.into());
    }
    Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join("Memory"))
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
    if args == ["summ", "--rollover"] {
        rollover::plan(std::io::stdin().lock(), std::io::stdout().lock())?;
        return Ok(ExitCode::SUCCESS);
    }
    if args == ["summ", "--packs"] {
        summ::packs(&root()?.join(".data/packs"), std::io::stdout().lock())?;
        return Ok(ExitCode::SUCCESS);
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
        "notes-plan" => pack::notes_plan(&Store::open(&root)?)?,
        "pack" => println!(
            "Prepared: {} local documents",
            pack::run(&Store::open(&root)?)?
        ),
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
                "Verified Docs: {}  Verified NotebookLM pack receipts: {}",
                count("SELECT count(*) FROM google_doc WHERE verified=1")?,
                count("SELECT count(*) FROM google_notebook_source WHERE verified=1")?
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
