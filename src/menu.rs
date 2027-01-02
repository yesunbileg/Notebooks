use crate::config::Config;
use crate::control::{self, Overview};
use crate::model::Result;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[38;5;196m";
const GOLD: &str = "\x1b[38;5;220m";
const GREEN: &str = "\x1b[38;5;78m";
const CYAN: &str = "\x1b[38;5;117m";
const CLEAR: &str = "\x1b[2J\x1b[H";
const HIDE_CURSOR: &str = "\x1b[?25l";
const SHOW_CURSOR: &str = "\x1b[?25h";

struct Item {
    label: &'static str,
    hint: &'static str,
    action: Action,
}

enum Action {
    Watch,
    Cli(&'static [&'static str]),
    Session,
    Publish,
    Quit,
}

const ITEMS: &[Item] = &[
    Item {
        label: "WATCH PUBLISH",
        hint: "live notes / sources / sealed",
        action: Action::Watch,
    },
    Item {
        label: "STATUS",
        hint: "archive counts & sync runs",
        action: Action::Cli(&["status"]),
    },
    Item {
        label: "PLAN",
        hint: "notes / sources estimate",
        action: Action::Cli(&["plan"]),
    },
    Item {
        label: "SYNC LOCAL",
        hint: "codex, claude code, opencode, agy",
        action: Action::Cli(&["sync"]),
    },
    Item {
        label: "BUILD PARTS",
        hint: "pack new messages into parts",
        action: Action::Cli(&["build"]),
    },
    Item {
        label: "CHECK SESSION",
        hint: "verify keyring Google session",
        action: Action::Session,
    },
    Item {
        label: "PUBLISH NOTEBOOKLM",
        hint: "push notes & sources",
        action: Action::Publish,
    },
    Item {
        label: "VERIFY ARCHIVE",
        hint: "check SQLite & files integrity",
        action: Action::Cli(&["verify"]),
    },
    Item {
        label: "QUIT",
        hint: "exit menu",
        action: Action::Quit,
    },
];

struct RawTerm {
    saved: String,
}

impl RawTerm {
    fn enter() -> Result<Self> {
        let out = Command::new("stty")
            .arg("-g")
            .stdin(Stdio::inherit())
            .output()?;
        if !out.status.success() {
            return Err("failed to read terminal state".into());
        }
        let saved = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let status = Command::new("stty")
            .args(["-icanon", "-echo", "min", "1", "time", "0"])
            .stdin(Stdio::inherit())
            .status()?;
        if !status.success() {
            return Err("failed to enable raw terminal mode".into());
        }
        let _ = write!(io::stdout(), "{HIDE_CURSOR}");
        let _ = io::stdout().flush();
        Ok(Self { saved })
    }
}

impl Drop for RawTerm {
    fn drop(&mut self) {
        let _ = Command::new("stty")
            .arg(&self.saved)
            .stdin(Stdio::inherit())
            .status();
        let _ = write!(io::stdout(), "{SHOW_CURSOR}{RESET}");
        let _ = io::stdout().flush();
    }
}

fn read_stats(root: &Path) -> Overview {
    control::overview(root)
}

fn draw(root: &Path, selected: usize) -> io::Result<()> {
    let st = read_stats(root);
    let mut out = io::stdout();
    let pub_badge = if st.busy {
        format!("{GREEN}● busy{RESET}")
    } else {
        format!("{DIM}○ idle{RESET}")
    };
    writeln!(
        out,
        "{CLEAR}\n  {BOLD}{RED}NOTEBOOKS{RESET}  {DIM}v{}{RESET}",
        env!("CARGO_PKG_VERSION")
    )?;
    write!(
        out,
        "  {DIM}notes{RESET} {GOLD}{}{RESET}  {DIM}· sources{RESET} {}  {DIM}· sealed{RESET} {}  {DIM}· nb{RESET} {}  {pub_badge}\n\n",
        st.notes, st.sources, st.sealed, st.notebooks
    )?;
    for (idx, item) in ITEMS.iter().enumerate() {
        if idx == selected {
            writeln!(
                out,
                "  {BOLD}{RED}▸{RESET} {BOLD}{GOLD}{:<20}{RESET} {CYAN}{}{RESET}",
                item.label, item.hint
            )?;
        } else {
            writeln!(out, "    {DIM}{:<20} {}{RESET}", item.label, item.hint)?;
        }
    }
    writeln!(out, "\n  {DIM}↑/↓ or j/k · Enter · 1-9 · q quit{RESET}")?;
    out.flush()
}

fn read_key() -> io::Result<Option<u8>> {
    let mut buf = [0u8; 3];
    let n = io::stdin().read(&mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf[0] == 0x1b && n >= 3 && buf[1] == b'[' {
        return Ok(Some(match buf[2] {
            b'A' => b'k',
            b'B' => b'j',
            _ => 0,
        }));
    }
    Ok(Some(buf[0]))
}

fn wait_enter() {
    print!("\n{DIM}Press Enter to return...{RESET}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

fn run_self(args: &[String]) {
    let exe = std::env::current_exe().unwrap_or_else(|_| "notebooks".into());
    println!();
    match Command::new(exe).args(args).status() {
        Ok(s) if s.success() => println!("\n{GREEN}OK{RESET}"),
        Ok(s) => println!("\n{RED}Exited: {s}{RESET}"),
        Err(e) => println!("\n{RED}Error: {e}{RESET}"),
    }
    wait_enter();
}

fn watch_loop(root: &Path) -> Result<()> {
    let _raw = RawTerm::enter()?;
    let _ = Command::new("stty")
        .args(["-icanon", "-echo", "min", "0", "time", "20"])
        .stdin(Stdio::inherit())
        .status();
    let start = Instant::now();
    let start_notes = read_stats(root).notes;
    loop {
        let st = read_stats(root);
        let elapsed = start.elapsed().as_secs();
        let added = st.notes - start_notes;
        let state = if st.busy {
            format!("{GREEN}● busy{RESET}")
        } else {
            format!("{GOLD}○ stopped{RESET}")
        };
        let mut out = io::stdout();
        write!(
            out,
            "{CLEAR}\n  {BOLD}{RED}WATCH PUBLISH{RESET}  {state}\n\n"
        )?;
        writeln!(
            out,
            "  {DIM}notes  :{RESET} {BOLD}{GOLD}{}{RESET}  (+{added})",
            st.notes
        )?;
        writeln!(out, "  {DIM}sources:{RESET} {BOLD}{}{RESET}", st.sources)?;
        writeln!(out, "  {DIM}sealed :{RESET} {BOLD}{}{RESET}", st.sealed)?;
        write!(out, "  {DIM}elapsed:{RESET} {}s\n\n", elapsed)?;
        writeln!(out, "  {DIM}press q or Enter to return{RESET}")?;
        out.flush()?;

        let mut b = [0u8; 1];
        if let Ok(n) = io::stdin().read(&mut b)
            && n > 0
            && matches!(b[0], b'q' | b'Q' | b'\n' | b'\r' | 0x1b)
        {
            break;
        }
        if !st.busy && Duration::from_secs(elapsed) > Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(())
}

pub fn run(root: &Path) -> Result<()> {
    let mut selected = 0usize;
    loop {
        {
            let _raw = RawTerm::enter()?;
            draw(root, selected)?;
            loop {
                match read_key()? {
                    Some(b'k') | Some(b'K') => {
                        selected = selected.checked_sub(1).unwrap_or(ITEMS.len() - 1);
                        draw(root, selected)?;
                    }
                    Some(b'j') | Some(b'J') => {
                        selected = (selected + 1) % ITEMS.len();
                        draw(root, selected)?;
                    }
                    Some(d @ b'1'..=b'9') => {
                        let idx = (d - b'1') as usize;
                        if idx < ITEMS.len() {
                            selected = idx;
                            break;
                        }
                    }
                    Some(b'\n') | Some(b'\r') => break,
                    Some(b'q') | Some(b'Q') | Some(0x1b) | None => {
                        println!("{CLEAR}");
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
        let mut st = read_stats(root);
        // Before the first publication the account comes from the settings.
        st.account = st
            .account
            .or_else(|| Config::load().ok().and_then(|c| c.default_account));
        match ITEMS[selected].action {
            Action::Watch => watch_loop(root)?,
            Action::Cli(args) => {
                let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
                run_self(&owned);
            }
            Action::Session => {
                if let Some(acc) = st.account {
                    run_self(&["session".into(), acc]);
                } else {
                    println!(
                        "\n{RED}No Google account yet: set `notebooks account default <id>`.{RESET}"
                    );
                    wait_enter();
                }
            }
            Action::Publish => {
                if let Some(acc) = st.account {
                    let mut args = vec!["publish".into(), acc];
                    if let Some(nb) = st.notebook {
                        args.push(nb.0);
                    }
                    run_self(&args);
                } else {
                    println!(
                        "\n{RED}No Google account yet: set `notebooks account default <id>`.{RESET}"
                    );
                    wait_enter();
                }
            }
            Action::Quit => {
                println!("{CLEAR}");
                return Ok(());
            }
        }
    }
}
