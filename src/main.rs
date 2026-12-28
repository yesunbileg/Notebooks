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
mod store;
mod sync;
mod time;
mod web;

use model::Result;
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use store::Store;

const USAGE: &str = "usage: notebooks <setup|sync|build|status|pack>";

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
    let [command] = args.as_slice() else {
        return Err(USAGE.into());
    };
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
        "pack" => println!(
            "Prepared: {} local documents",
            pack::run(&Store::open(&root)?)?
        ),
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
