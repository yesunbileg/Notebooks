use notebooks::config::{self, Config, Plan};
use notebooks::model::Result;
use notebooks::nblm::{self, Remote};
use notebooks::store::Store;
use notebooks::time::step;
use notebooks::{
    browser, build, clean, control, keepalive, menu, probe, publish, search, session, summ, sync,
    verify, web,
};
use std::env;
use std::process::ExitCode;

const USAGE: &str = "usage: notebooks <menu|setup|sync|build|status|verify|plan|summ|backup|clean>
       notebooks sync [codex|agy|opencode|claude_code]
       notebooks search <words...>
       notebooks autosync [install|remove]
       notebooks home [folder]
       notebooks accounts
       notebooks account default <google-account-id>
       notebooks account label <google-account-id> <text>
       notebooks account plan <google-account-id> <free|plus|pro|ultra20|ultra30>
       notebooks keepalive [install|remove]
       notebooks extension [install]
       notebooks session|smoke|probe|list|logout [google-account-id]
       notebooks publish [google-account-id] [notebook-id]";

/// Commands that talk to NotebookLM with the keyring session. All are started by hand.
fn remote_command(command: &str, account: &str, rest: &[String]) -> Result<ExitCode> {
    let limits = || Config::load()?.limits(Some(account));
    match (command, rest) {
        ("session", []) => {
            let mut direct = nblm::Direct::connect(account).inspect_err(|e| {
                if nblm::is_session_error(&e.to_string()) {
                    let _ = keepalive::record(account, false, &e.to_string(), None);
                }
            })?;
            let notebooks = direct.notebooks()?;
            keepalive::record(account, true, "checked", None)?;
            println!(
                "NotebookLM session is valid for this account; read-only notebook list: {}",
                notebooks.len()
            );
        }
        ("list", []) => {
            for (id, title) in nblm::Direct::connect(account)?.notebooks()? {
                println!("{id}\t{}", title.replace(['\t', '\n'], " "));
            }
        }
        ("logout", []) => {
            session::clear_cookies(account)?;
            keepalive::forget(account);
            println!("Removed the saved Google session from the keyring");
        }
        ("smoke", []) => {
            let mut remote = nblm::Direct::connect(account)?;
            for line in probe::smoke(&mut remote)? {
                println!("{line}");
            }
        }
        ("probe", []) => {
            let store = Store::open(&config::root()?)?;
            let mut remote = nblm::Direct::connect(account)?;
            let outcome = probe::run(&mut remote, limits()?, true)?;
            store.db.execute(
                "INSERT OR REPLACE INTO nb_probe VALUES(?,?,?,unixepoch()*1000)",
                [account, outcome.verdict, &outcome.report.join("\n")],
            )?;
            if !probe::allows_compaction(Some(outcome.verdict)) {
                return Ok(ExitCode::FAILURE);
            }
        }
        ("publish", [] | [_]) => {
            let mut store = Store::open(&config::root()?)?;
            let mut remote = nblm::Direct::connect(account)?;
            // Free and paid accounts differ; without an answer the chosen plan stands.
            match remote.source_limit() {
                Ok(Some(n)) => {
                    let id = account.to_owned();
                    Config::update(|c| {
                        c.accounts.entry(id).or_default().detected_sources = Some(n)
                    })?;
                }
                Ok(None) => {}
                Err(e) => eprintln!("Warning: account limits not read: {e}"),
            }
            let r = publish::run(
                &mut store,
                &mut remote,
                account,
                rest.first().map(String::as_str),
                limits()?,
            )?;
            step("backup", || store.backup())?;
            if r.pending > 0 {
                println!(
                    "Text sources still processing in NotebookLM: {} (checked again on the next publish)",
                    r.pending
                );
            }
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

fn home_command(folder: Option<&str>) -> Result<()> {
    if let Some(folder) = folder {
        let path = config::set_home(folder)?;
        if !path.join(".data/archive.sqlite").exists() {
            println!("No archive there yet: run `notebooks setup`");
        }
    }
    let (root, origin) = Config::load()?.root()?;
    println!("{}", root.display());
    if origin == config::Origin::Environment && folder.is_some() {
        eprintln!("NOTEBOOKS_HOME is set and overrides the saved folder in this shell");
    }
    Ok(())
}

fn list_accounts() -> Result<()> {
    let config = Config::load()?;
    let accounts = control::accounts(&config, &config.root()?.0)?;
    if accounts.is_empty() {
        println!("No Google accounts yet: save a NotebookLM session from the extension");
    }
    for known in accounts {
        let settings = config.accounts.get(&known.id).cloned().unwrap_or_default();
        let mark = if config.default_account.as_deref() == Some(&known.id) {
            '*'
        } else {
            ' '
        };
        println!(
            "{mark} {}  {}  {}  {}",
            known.id,
            settings.plan.key(),
            settings.label,
            known.email.unwrap_or_default()
        );
    }
    Ok(())
}

fn account_command(action: &str, account: &str, value: Option<&str>) -> Result<()> {
    session::check_account(account)?;
    let id = account.to_owned();
    match (action, value) {
        ("default", None) => Config::update(|c| {
            c.accounts.entry(id.clone()).or_default();
            c.default_account = Some(id);
        })?,
        ("label", Some(label)) => {
            let label = label.to_owned();
            Config::update(|c| c.accounts.entry(id).or_default().label = label)?
        }
        ("plan", Some(plan)) => {
            let plan = Plan::parse(plan)?;
            Config::update(|c| c.accounts.entry(id).or_default().plan = plan)?
        }
        _ => return Err(USAGE.into()),
    };
    println!("Saved");
    Ok(())
}

/// Run by the systemd timer: one refresh of every account that has a saved session.
fn keepalive_all() -> Result<ExitCode> {
    let config = Config::load()?;
    let mut failed = false;
    for known in control::accounts(&config, &config.root()?.0)? {
        if !session::has_cookies(&known.id) {
            continue;
        }
        let tail = &known.id[known.id.len() - 6..];
        match keepalive::refresh(&known.id) {
            Ok(keepalive::Outcome::Invalid(why)) => {
                failed = true;
                eprintln!("…{tail}: {why}");
            }
            Ok(outcome) => println!("…{tail}: {outcome:?}"),
            Err(e) => {
                failed = true;
                eprintln!("…{tail}: {e}");
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn run() -> Result<ExitCode> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|s| s.starts_with("chrome-extension://") || s == "native")
    {
        web::native(config::root)?;
        return Ok(ExitCode::SUCCESS);
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["home"] => home_command(None)?,
        // Naming a tool is explicit, so a skipped one is synced too.
        ["sync", tool] if sync::LOCAL.contains(tool) => {
            if sync::run_only(&mut Store::open(&config::root()?)?, &[tool])? > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        ["home", folder] => home_command(Some(folder))?,
        ["search", first, rest @ ..] => {
            let query = [&[*first], rest].concat().join(" ");
            let db = search::open(&config::root()?)?;
            for hit in search::find(&db, &query, 30)? {
                let title = hit.title.replace(['\t', '\n'], " ");
                println!(
                    "{}\t{}\t{title}\t{}",
                    hit.service, hit.native_id, hit.snippet
                );
            }
        }
        ["autosync", "install"] => {
            keepalive::install_sync_timer(&env::current_exe()?)?;
            println!("Timer installed: local sources are synced every hour");
        }
        ["autosync", "remove"] => {
            keepalive::remove_sync_timer()?;
            println!("Timer removed");
        }
        ["accounts"] => list_accounts()?,
        ["account", action, account] => account_command(action, account, None)?,
        ["account", action, account, value] => account_command(action, account, Some(value))?,
        ["keepalive"] => return keepalive_all(),
        ["keepalive", "install"] => {
            keepalive::install_timer(&env::current_exe()?)?;
            println!("Timer installed: sessions are refreshed every 8 minutes");
            println!(
                "A browser that still uses a captured session may be signed out by this; \
                 capture from a separate private window and close it"
            );
        }
        ["master", account, email] => {
            use std::io::Read as _;
            let mut token = String::new();
            std::io::stdin().read_to_string(&mut token)?;
            let count = notebooks::master_auth::bootstrap(account, email, &token)?;
            println!("Master token saved in keyring; minted {count} fresh cookies");
            return Ok(ExitCode::SUCCESS);
        }
        ["master-clear", account] => {
            notebooks::session::clear_master(account)?;
            println!("Master token removed from keyring");
            return Ok(ExitCode::SUCCESS);
        }
        ["keepalive", "remove"] => {
            keepalive::remove_timer()?;
            println!("Timer removed");
        }
        ["extension"] => match browser::registered() {
            Some(program) => println!("Browser native host: {}", program.display()),
            None => println!("Not registered: run `notebooks extension install`"),
        },
        ["extension", "install"] => {
            for manifest in browser::install(&env::current_exe()?)? {
                println!("Wrote {}", manifest.display());
            }
            if let Some(dir) = browser::extension_dir() {
                println!("Load unpacked in brave://extensions: {}", dir.display());
            }
        }
        [command @ ("session" | "smoke" | "probe" | "list" | "logout" | "publish")] => {
            return remote_command(command, Config::load()?.account()?, &[]);
        }
        [_, _, ..] => return remote_command(&args[0], &args[1], &args[2..]),
        [command] => return local_command(command),
        [] => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn local_command(command: &str) -> Result<ExitCode> {
    if command == "summ" {
        summ::run(std::io::stdin().lock(), std::io::stdout().lock())?;
        return Ok(ExitCode::SUCCESS);
    }
    let config = Config::load()?;
    let root = config.root()?.0;
    match command {
        "menu" => menu::run(&root)?,
        "setup" => {
            Store::setup(&root)?;
            println!("Ready: {}", root.display());
        }
        "sync" => {
            let tools: Vec<&str> = sync::LOCAL
                .into_iter()
                .filter(|tool| !config.skips(tool, "local"))
                .collect();
            if sync::run_only(&mut Store::open(&root)?, &tools)? > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        "backup" => {
            Store::open(&root)?.backup()?;
            println!(
                "Backup written: {}",
                root.join("backups/archive.sqlite").display()
            );
        }
        "clean" => {
            let r = clean::duplicates(&Store::open(&root)?)?;
            println!(
                "Linked {} duplicate raw copies, freed {} bytes; removed {} stale partial files",
                r.linked, r.bytes, r.partials
            );
        }
        "build" => {
            let mut store = Store::open(&root)?;
            let built = step("build", || build::run(&mut store))?;
            println!("Built: {built}");
        }
        "plan" => {
            let store = Store::open(&root)?;
            let account = control::overview(&root)
                .account
                .or_else(|| config.default_account.clone());
            let limits = config.limits(account.as_deref())?;
            let p = publish::plan(&store, limits)?;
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
            let store = Store::open(&root)?;
            if step("verify", || verify::run(&store))? > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        "status" => status(&Store::open(&root)?)?,
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn status(store: &Store) -> Result<()> {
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
    Ok(())
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::FAILURE
    })
}
