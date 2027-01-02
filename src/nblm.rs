//! NotebookLM private web API over plain HTTPS. No browser is involved.
//!
//! Notebook and source RPCs were observed in the web client by this project. Note RPC
//! shapes (CYK0Xb, cFji9, cYAfTb, AH0mwd) follow teng-lin/notebooklm-py (MIT) and are
//! not yet confirmed on this account: `notebooks probe` does that.
use crate::{
    model::Result,
    session::{self, Jar},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

const ORIGIN: &str = "https://notebook.google.com";
const ROTATE_URL: &str = "https://accounts.google.com/RotateCookies";
const ROTATE_INTERVAL: Duration = Duration::from_secs(480);
const RPC_PATH: &str = "/_/LabsTailwindUi/data/batchexecute";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
/// A full inventory of 500 large notes is far above the HTTP client's default limit.
const MAX_BODY: u64 = 2 << 30;
/// RPCs that add something (note, text source, notebook). A lost answer may mean it was
/// added, so these are repeated only after HTTP 429, which rejects the request.
const CREATES: [&str; 4] = ["CYK0Xb", "izAoDd", "CCqFvf", "QsNTEd"];
const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);
/// Writes in flight at once; `NOTEBOOKS_PARALLEL` overrides. A 429 pauses all of them.
const DEFAULT_PARALLEL: usize = 8;
const MAX_PARALLEL: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Default)]
pub struct Inventory {
    pub live: Vec<Note>,
    /// Soft-deleted rows the server still returns as `[id, null, 2]`.
    pub deleted: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Notebook {
    pub title: String,
    /// `(source id, title)`
    pub sources: Vec<(String, String)>,
    /// Ingestion state by source id; a source the server says nothing about is absent.
    pub states: HashMap<String, SourceState>,
}

/// What NotebookLM reports about a source in `source[3][1]`: 1 processing, 2 ready,
/// 3 error, 5 preparing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SourceState {
    Processing,
    Ready,
    Failed,
}

/// One note to write. `id: None` creates it first.
pub struct NoteWrite {
    pub id: Option<String>,
    pub title: String,
    pub content: String,
}

pub enum WriteEvent {
    /// The server made an empty note; its id must be recorded even if filling it fails.
    Created(String),
    Saved,
}

fn write_note<R: Remote + ?Sized>(
    remote: &mut R,
    notebook: &str,
    write: &NoteWrite,
    emit: &mut dyn FnMut(WriteEvent) -> Result<()>,
) -> Result<()> {
    let created;
    let id = match &write.id {
        Some(id) => id,
        None => {
            created = remote.create_note(notebook)?;
            emit(WriteEvent::Created(created.clone()))?;
            &created
        }
    };
    remote.update_note(notebook, id, &write.title, &write.content)?;
    emit(WriteEvent::Saved)
}

pub trait Remote {
    fn notes(&mut self, notebook: &str) -> Result<Inventory>;
    fn create_note(&mut self, notebook: &str) -> Result<String>;
    fn update_note(&mut self, notebook: &str, id: &str, title: &str, content: &str) -> Result<()>;
    fn delete_notes(&mut self, notebook: &str, ids: &[String]) -> Result<()>;
    fn notebook(&mut self, notebook: &str) -> Result<Notebook>;
    fn add_text(&mut self, notebook: &str, title: &str, body: &str) -> Result<String>;
    fn source_text(&mut self, notebook: &str, source: &str) -> Result<String>;
    /// Writes many notes, several at once where the transport can. `on_event` runs on
    /// the calling thread with the index of the write.
    fn write_notes(
        &mut self,
        notebook: &str,
        writes: &[NoteWrite],
        on_event: &mut dyn FnMut(usize, WriteEvent) -> Result<()>,
    ) -> Result<()> {
        for (index, write) in writes.iter().enumerate() {
            write_note(self, notebook, write, &mut |event| on_event(index, event))?;
        }
        Ok(())
    }
    /// Adds many text sources `(title, body)`. `on_added` gets every id the server
    /// returned, also when another addition fails.
    fn add_texts(
        &mut self,
        notebook: &str,
        texts: &[(&str, &str)],
        on_added: &mut dyn FnMut(usize, String) -> Result<()>,
    ) -> Result<()> {
        for (index, (title, body)) in texts.iter().enumerate() {
            on_added(index, self.add_text(notebook, title, body)?)?;
        }
        Ok(())
    }
    fn delete_source(&mut self, notebook: &str, source: &str) -> Result<()>;
    /// `(notebook id, title)`
    fn notebooks(&mut self) -> Result<Vec<(String, String)>>;
    fn create_notebook(&mut self, title: &str) -> Result<String>;
    fn delete_notebook(&mut self, notebook: &str) -> Result<()>;
    /// Sources per notebook the account's plan allows, when the server says.
    fn source_limit(&mut self) -> Result<Option<usize>> {
        Ok(None)
    }
    fn append_source(&mut self, _: &str, _: &str, _: &str, _: &str) -> Result<()> {
        Err("appending to a source is not supported".into())
    }
}

/// What the RotateCookies endpoint did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rotation {
    Rotated,
    Unchanged,
    /// HTTP status of a refusal; the stored session was not touched.
    Refused(u16),
}

/// Rotates a saved session and then opens NotebookLM with it. Both results are returned:
/// a session can still work when its rotation is refused.
pub fn keep_alive(account: &str, jar: Jar) -> (Result<Rotation>, Result<()>) {
    let mut direct = Direct::new(ORIGIN, account, jar);
    let rotation = direct.rotate_cookies();
    let checked = direct.fetch_bootstrap_once().map(|_| {
        direct.verified_rpc = true;
    });
    (rotation, checked)
}

/// Tells a dead session apart from a network or server problem.
pub fn is_session_error(error: &str) -> bool {
    is_auth_rejection(error)
        || error == "NotebookLM session invalid or account unreadable"
        || error == "NotebookLM account mismatch"
}

/// The server turned the request away at sign-in, so nothing was applied.
fn is_auth_rejection(error: &str) -> bool {
    matches!(
        error,
        "NotebookLM session expired" | "NotebookLM HTTP 401" | "NotebookLM HTTP 403"
    )
}

#[derive(Debug, Clone)]
pub struct Tokens {
    at: String,
    build: String,
    session: String,
}

fn json_string_field(html: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut from = 0;
    while let Some(at) = html[from..].find(&needle) {
        from += at + needle.len();
        let Some(rest) = html[from..].trim_start().strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('"') {
            continue;
        }
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        if let Some(Ok(value)) = values.next() {
            return Some(value);
        }
    }
    None
}

/// Reads the request tokens and refuses a page that belongs to another account.
pub fn parse_bootstrap(html: &str, account: &str) -> Result<Tokens> {
    let scope = html.find("WIZ_global_data").map_or(html, |at| &html[at..]);
    let id = json_string_field(scope, "S06Grb");
    if id.is_none() || id != json_string_field(scope, "W3Yyqf") {
        return Err("NotebookLM session invalid or account unreadable".into());
    }
    if id.as_deref() != Some(account) {
        return Err("NotebookLM account mismatch".into());
    }
    let token = |key| json_string_field(scope, key).ok_or("NotebookLM page tokens missing");
    Ok(Tokens {
        at: token("SNlM0e")?,
        build: token("cfb2h")?,
        session: token("FdrFJe")?,
    })
}

/// Google also refuses a rate-limited call inside an HTTP 200 answer: a frame without
/// a payload that carries a `UserDisplayableError`. Such a call was not executed.
fn is_hidden_limit(text: &str) -> bool {
    text.contains("UserDisplayableError")
        && text
            .lines()
            .filter(|l| l.starts_with("[["))
            .filter_map(|l| serde_json::from_str::<Vec<Value>>(l).ok())
            .flatten()
            .any(|frame| {
                frame[0] == "wrb.fr"
                    && frame[2].is_null()
                    && frame[5].to_string().contains("UserDisplayableError")
            })
}

/// Returns the payload of one `wrb.fr` frame. A rejected call is an error, never empty data.
pub fn parse_response(text: &str, method: &str) -> Result<Value> {
    for line in text.lines().filter(|l| l.starts_with("[[")) {
        let frames: Vec<Value> = serde_json::from_str(line)?;
        for frame in frames {
            if frame[1] != method {
                continue;
            }
            if frame[0] == "er" {
                return Err(format!("{method} rejected by NotebookLM").into());
            }
            if frame[0] != "wrb.fr" {
                continue;
            }
            if let Some(payload) = frame[2].as_str() {
                return Ok(serde_json::from_str(payload)?);
            }
            if !frame[5].is_null() {
                let code = frame[5][0].clone();
                let detail = if frame[5].as_array().is_some_and(|a| a.len() > 1) {
                    format!(" detail={}", frame[5])
                } else {
                    String::new()
                };
                return Err(
                    format!("{method} rejected by NotebookLM (status {code}){detail}").into(),
                );
            }
            return Ok(Value::Null);
        }
    }
    Err(format!("{method}: unrecognized NotebookLM response").into())
}

pub fn parse_notes(raw: &Value) -> Result<Inventory> {
    let unknown = || "unrecognized note list from NotebookLM";
    let mut out = Inventory::default();
    let rows = match raw {
        Value::Null => return Ok(out),
        Value::Array(top) => match top.first() {
            None | Some(Value::Null) => return Ok(out),
            Some(Value::Array(rows)) => rows,
            Some(_) => return Err(unknown().into()),
        },
        _ => return Err(unknown().into()),
    };
    for row in rows {
        // Current rows are `[id, body]`; some arrive wrapped as `[null, body]`.
        let id = row[0]
            .as_str()
            .or_else(|| row[1][0].as_str())
            .ok_or_else(unknown)?
            .to_owned();
        let body = &row[1];
        if body.is_null() && row[2] == 2 {
            out.deleted.push(id);
        } else if let Some(content) = body.as_str() {
            out.live.push(Note {
                id,
                title: String::new(),
                content: content.to_owned(),
            });
        } else {
            out.live.push(Note {
                id,
                title: body[4].as_str().unwrap_or_default().to_owned(),
                content: body[1].as_str().ok_or_else(unknown)?.to_owned(),
            });
        }
    }
    Ok(out)
}

pub fn parse_notebook(raw: &Value, id: &str) -> Result<Notebook> {
    let unknown = |why: &str| format!("unrecognized notebook from NotebookLM ({why})");
    let nb = &raw[0];
    if nb[2] != id {
        return Err(unknown(&format!("id mismatch: got {}", nb[2])).into());
    }
    let mut sources = Vec::new();
    let mut states = HashMap::new();
    let list = match &nb[1] {
        Value::Null => &[][..],
        Value::Array(items) => items.as_slice(),
        other => return Err(unknown(&format!("sources not array: {other}")).into()),
    };
    for source in list {
        let id = source[0][0]
            .as_str()
            .ok_or_else(|| unknown("source id missing"))?
            .to_owned();
        let state = match source[3][1].as_u64() {
            Some(1 | 5) => Some(SourceState::Processing),
            Some(2) => Some(SourceState::Ready),
            Some(3) => Some(SourceState::Failed),
            _ => None,
        };
        if let Some(state) = state {
            states.insert(id.clone(), state);
        }
        sources.push((id, source[1].as_str().unwrap_or_default().to_owned()));
    }
    Ok(Notebook {
        title: nb[0].as_str().unwrap_or_default().to_owned(),
        sources,
        states,
    })
}

fn collect_text(value: &Value, out: &mut String) {
    match value {
        Value::String(s) => {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(s);
        }
        Value::Array(items) => items.iter().for_each(|v| collect_text(v, out)),
        _ => {}
    }
}

pub struct Direct {
    agent: ureq::Agent,
    origin: String,
    account: String,
    jar: Jar,
    tokens: Option<Tokens>,
    request: u64,
    /// Cookie rotations are persisted only after a successful, parsed RPC response.
    verified_rpc: bool,
    last_rotate: Instant,
    retry_waits: [Duration; 4],
    /// The keyring content as last read or written by this process.
    stored: String,
    /// Held while this client may rewrite the saved session.
    _lock: Option<std::fs::File>,
    /// Set after a 429; shared with the parallel connections so that all of them wait.
    pause: Arc<Mutex<Instant>>,
    /// A parallel connection never rotates, re-authenticates, or saves the session.
    worker: bool,
    width: usize,
}

impl Direct {
    pub fn connect(account: &str) -> Result<Self> {
        let lock = crate::keepalive::try_session_lock(account)?
            .ok_or("this Google session is in use by another notebooks process")?;
        let jar = match session::load_cookies(account) {
            Ok(j) => j,
            Err(e) if session::has_master(account) => crate::master_auth::remint(account)
                .map_err(|me| format!("{e}; master re-mint failed: {me}"))?,
            Err(e) => return Err(e),
        };
        let mut direct = Self::new(ORIGIN, account, jar);
        direct._lock = Some(lock);
        if let Err(e) = direct.bootstrap() {
            if is_session_error(&e.to_string()) && session::has_master(account) {
                let fresh = crate::master_auth::remint(account)?;
                direct.stored = fresh.header();
                direct.jar = fresh;
                direct.bootstrap()?;
            } else {
                return Err(e);
            }
        }
        Ok(direct)
    }

    fn new(origin: &str, account: &str, jar: Jar) -> Self {
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(600)))
            .user_agent(USER_AGENT)
            // Keeps one live TLS connection per parallel writer.
            .max_idle_connections(2 * MAX_PARALLEL)
            .max_idle_connections_per_host(MAX_PARALLEL)
            .build()
            .into();
        let stored = jar.header();
        Self {
            stored,
            _lock: None,
            agent,
            origin: origin.to_owned(),
            account: account.to_owned(),
            jar,
            tokens: None,
            request: 100_000,
            verified_rpc: false,
            last_rotate: Instant::now(),
            retry_waits: RETRY_WAITS,
            pause: Arc::new(Mutex::new(Instant::now())),
            worker: false,
            width: std::env::var("NOTEBOOKS_PARALLEL")
                .ok()
                .and_then(|n| n.parse().ok())
                .map_or(DEFAULT_PARALLEL, |n: usize| n.clamp(1, MAX_PARALLEL)),
        }
    }

    /// A second connection with the same session, for one fan-out.
    fn fork(&self, index: usize) -> Self {
        Self {
            agent: self.agent.clone(),
            origin: self.origin.clone(),
            account: self.account.clone(),
            jar: self.jar.clone(),
            tokens: self.tokens.clone(),
            request: self.request + index as u64,
            verified_rpc: false,
            last_rotate: Instant::now(),
            retry_waits: self.retry_waits,
            stored: String::new(),
            _lock: None,
            pause: Arc::clone(&self.pause),
            worker: true,
            width: 1,
        }
    }

    /// Runs `job` for `0..count` on several connections and hands its events to
    /// `on_event` on this thread. After the first failure no new job starts. Returns the
    /// jobs refused at sign-in: nothing was applied, so the caller repeats them on
    /// `self`, which can re-authenticate.
    fn fan_out<E: Send>(
        &mut self,
        count: usize,
        job: impl Fn(&mut Self, usize, &mut dyn FnMut(E) -> Result<()>) -> Result<()> + Sync,
        on_event: &mut dyn FnMut(usize, E) -> Result<()>,
    ) -> Result<Vec<usize>> {
        let width = self.width.min(count);
        let forks: Vec<Self> = (0..width).map(|i| self.fork(i)).collect();
        self.request += 100_000 * (count as u64 * 2 + 1);
        let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
        let mut refused = Vec::new();
        let mut failure: Option<String> = None;
        std::thread::scope(|scope| {
            let (send, events) = mpsc::channel::<(usize, std::result::Result<E, String>)>();
            for mut client in forks {
                let (send, next, stop, job) = (send.clone(), &next, &stop, &job);
                scope.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        let done = job(&mut client, index, &mut |event| {
                            send.send((index, Ok(event)))
                                .map_err(|_| "publication stopped".into())
                        });
                        if let Err(e) = done {
                            let _ = send.send((index, Err(e.to_string())));
                        }
                    }
                });
            }
            drop(send);
            // Drained to the end: every id the server handed out gets recorded.
            for (index, event) in events {
                let error = match event {
                    Ok(event) => on_event(index, event).err().map(|e| e.to_string()),
                    Err(e) if self.origin == ORIGIN && is_auth_rejection(&e) => {
                        // The session needs renewing: leave the rest to `self`.
                        stop.store(true, Ordering::Relaxed);
                        refused.push(index);
                        None
                    }
                    Err(e) => Some(e),
                };
                if let Some(error) = error {
                    stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(error);
                }
            }
        });
        if let Some(error) = failure {
            return Err(error.into());
        }
        // Jobs that no connection took because all of them were refused.
        refused.extend(next.load(Ordering::Relaxed).min(count)..count);
        Ok(refused)
    }

    /// Applies every `Set-Cookie` header and reports whether any cookie changed.
    fn absorb_cookies(&mut self, response: &ureq::http::Response<ureq::Body>) -> bool {
        let mut changed = false;
        for value in response.headers().get_all("set-cookie") {
            if let Ok(value) = value.to_str() {
                changed |= self.jar.apply(value);
            }
        }
        changed
    }

    fn read(&mut self, mut response: ureq::http::Response<ureq::Body>) -> Result<String> {
        self.absorb_cookies(&response);
        let status = response.status();
        if status.is_redirection() {
            return Err("NotebookLM session expired".into());
        }
        if !status.is_success() {
            return Err(format!("NotebookLM HTTP {}", status.as_u16()).into());
        }
        Ok(response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .map_err(|_| "NotebookLM response could not be read")?)
    }

    /// Sends one request, repeating it after 429 and, when `replay` is safe, after a
    /// server error or a lost connection. A timeout is not repeated.
    fn exchange(
        &mut self,
        what: &str,
        replay: bool,
        mut send: impl FnMut(
            &mut Self,
        )
            -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<String> {
        let mut waits = self.retry_waits.into_iter();
        loop {
            let until = *self.pause.lock().unwrap_or_else(PoisonError::into_inner);
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            let mut limited = false;
            let (error, retry_after) = match send(self) {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let retry_after = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.trim().parse().ok())
                        .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER));
                    limited = status == 429;
                    match self.read(response) {
                        Ok(text) if is_hidden_limit(&text) => {
                            limited = true;
                            let error = format!("{what}: rate limited by NotebookLM (HTTP 200)");
                            (error.into(), retry_after)
                        }
                        Ok(text) => return Ok(text),
                        // A failed read of a 2xx answer is a connection lost mid-body.
                        Err(e) if status == 429 || replay && !(300..500).contains(&status) => {
                            (e, retry_after)
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) => {
                    let lost = matches!(
                        e,
                        ureq::Error::Io(_)
                            | ureq::Error::Protocol(_)
                            | ureq::Error::ConnectionFailed
                            | ureq::Error::HostNotFound
                    );
                    let error = format!("{what}: NotebookLM request failed").into();
                    if !(replay && lost) {
                        return Err(error);
                    }
                    (error, None)
                }
            };
            let Some(wait) = waits.next() else {
                return Err(error);
            };
            let wait = retry_after.map_or(wait, |after| after.max(wait));
            if limited {
                let mut until = self.pause.lock().unwrap_or_else(PoisonError::into_inner);
                *until = (*until).max(Instant::now() + wait);
            } else {
                std::thread::sleep(wait);
            }
        }
    }

    /// Refreshes `__Secure-1PSIDTS` via Google's RotateCookies endpoint when on production origin.
    pub fn rotate_cookies(&mut self) -> Result<Rotation> {
        if self.origin != ORIGIN {
            return Ok(Rotation::Unchanged);
        }
        let response = self
            .agent
            .post(ROTATE_URL)
            .header("cookie", self.jar.header())
            .header("content-type", "application/json")
            .send(r#"[000,"-0000000000000000000"]"#)
            .map_err(|_| "RotateCookies request failed")?;
        self.last_rotate = Instant::now();
        // A refused request must never change, let alone persist, the stored session.
        if !response.status().is_success() {
            return Ok(Rotation::Refused(response.status().as_u16()));
        }
        if !self.absorb_cookies(&response) {
            return Ok(Rotation::Unchanged);
        }
        self.verified_rpc = true;
        let header = self.jar.header();
        if session::store_cookies(&self.account, &header).is_ok() {
            self.stored = header;
        }
        Ok(Rotation::Rotated)
    }

    /// After a sign-in rejection: takes a session captured since this run started, else
    /// rotates the one in hand, and reads new page tokens.
    fn reauthenticate(&mut self) -> Result<()> {
        let saved = session::load_cookies(&self.account)?;
        if saved.header() == self.stored {
            self.rotate_cookies()?;
        } else {
            self.stored = saved.header();
            self.jar = saved;
        }
        self.verified_rpc = false;
        let result = self.bootstrap();
        // The cookies are beyond rotation: mint new ones from the master token.
        if result.is_err() && session::has_master(&self.account) {
            let fresh = crate::master_auth::remint(&self.account)?;
            self.stored = fresh.header();
            self.jar = fresh;
            return self.bootstrap();
        }
        result
    }

    fn fetch_bootstrap_once(&mut self) -> Result<Tokens> {
        let html = self.exchange("sign-in page", true, |direct| {
            direct
                .agent
                .get(format!("{}/", direct.origin))
                .header("cookie", direct.jar.header())
                .header("accept", "text/html")
                .call()
        })?;
        parse_bootstrap(&html, &self.account)
    }

    fn bootstrap(&mut self) -> Result<()> {
        match self.fetch_bootstrap_once() {
            Ok(tokens) => {
                self.tokens = Some(tokens);
                Ok(())
            }
            Err(first_err) if self.origin == ORIGIN => {
                if matches!(self.rotate_cookies(), Ok(Rotation::Rotated)) {
                    let tokens = self.fetch_bootstrap_once()?;
                    self.tokens = Some(tokens);
                    Ok(())
                } else {
                    Err(first_err)
                }
            }
            Err(err) => Err(err),
        }
    }

    fn rpc(&mut self, method: &str, args: Value, notebook: Option<&str>) -> Result<Value> {
        match self.rpc_once(method, &args, notebook) {
            Err(e)
                if !self.worker && self.origin == ORIGIN && is_auth_rejection(&e.to_string()) =>
            {
                let tokens = self.tokens.take();
                if self.reauthenticate().is_err() {
                    self.tokens = tokens;
                    return Err(e);
                }
                self.rpc_once(method, &args, notebook)
            }
            result => result,
        }
    }

    fn rpc_once(&mut self, method: &str, args: &Value, notebook: Option<&str>) -> Result<Value> {
        if !self.worker && self.origin == ORIGIN && self.last_rotate.elapsed() >= ROTATE_INTERVAL {
            let _ = self.rotate_cookies();
        }
        let tokens = self.tokens.take().ok_or("NotebookLM session not started")?;
        let path = notebook.map_or_else(|| "/".to_owned(), |id| format!("/notebook/{id}"));
        let envelope = json!([[[method, args.to_string(), null, "generic"]]]).to_string();
        let text = self.exchange(method, !CREATES.contains(&method), |direct| {
            direct.request += 100_000;
            direct
                .agent
                .post(format!("{}{RPC_PATH}", direct.origin))
                .query("rpcids", method)
                .query("source-path", &path)
                .query("rt", "c")
                .query("_reqid", direct.request.to_string())
                .query("bl", &tokens.build)
                .query("f.sid", &tokens.session)
                .header("cookie", direct.jar.header())
                .header("origin", &direct.origin)
                .header("x-same-domain", "1")
                .send_form([("at", tokens.at.as_str()), ("f.req", envelope.as_str())])
        });
        self.tokens = Some(tokens);
        let parsed = parse_response(&text?, method)?;
        self.verified_rpc = true;
        Ok(parsed)
    }
}

fn should_persist_rotated_cookies(origin: &str, changed: bool, verified_rpc: bool) -> bool {
    origin == ORIGIN && changed && verified_rpc
}

impl Drop for Direct {
    fn drop(&mut self) {
        if !self.worker
            && should_persist_rotated_cookies(&self.origin, self.jar.changed, self.verified_rpc)
        {
            // Never replace a known session with rotations from a rejected/failed RPC.
            // A session captured (or removed) while this ran wins over our rotation.
            if session::load_cookies(&self.account).is_ok_and(|s| s.header() == self.stored) {
                let _ = session::store_cookies(&self.account, &self.jar.header());
            }
        }
    }
}

impl Remote for Direct {
    fn write_notes(
        &mut self,
        notebook: &str,
        writes: &[NoteWrite],
        on_event: &mut dyn FnMut(usize, WriteEvent) -> Result<()>,
    ) -> Result<()> {
        let mut created: Vec<Option<String>> = vec![None; writes.len()];
        let refused = self.fan_out(
            writes.len(),
            |client, i, emit| write_note(client, notebook, &writes[i], emit),
            &mut |i, event| {
                if let WriteEvent::Created(id) = &event {
                    created[i] = Some(id.clone());
                }
                on_event(i, event)
            },
        )?;
        for i in refused {
            let write = NoteWrite {
                id: writes[i].id.clone().or_else(|| created[i].take()),
                title: writes[i].title.clone(),
                content: writes[i].content.clone(),
            };
            write_note(self, notebook, &write, &mut |event| on_event(i, event))?;
        }
        Ok(())
    }

    fn add_texts(
        &mut self,
        notebook: &str,
        texts: &[(&str, &str)],
        on_added: &mut dyn FnMut(usize, String) -> Result<()>,
    ) -> Result<()> {
        let refused = self.fan_out(
            texts.len(),
            |client, i, emit| emit(client.add_text(notebook, texts[i].0, texts[i].1)?),
            on_added,
        )?;
        for i in refused {
            on_added(i, self.add_text(notebook, texts[i].0, texts[i].1)?)?;
        }
        Ok(())
    }

    fn notes(&mut self, notebook: &str) -> Result<Inventory> {
        parse_notes(&self.rpc("cFji9", json!([notebook]), Some(notebook))?)
    }

    fn create_note(&mut self, notebook: &str) -> Result<String> {
        // The server ignores title and content here; `update_note` sets both.
        let raw = self.rpc(
            "CYK0Xb",
            json!([notebook, "", [1], null, "New Note"]),
            Some(notebook),
        )?;
        let id = raw[0][0].as_str().or_else(|| raw[0].as_str());
        Ok(id.ok_or("note creation was not confirmed")?.to_owned())
    }

    fn update_note(&mut self, notebook: &str, id: &str, title: &str, content: &str) -> Result<()> {
        self.rpc(
            "cYAfTb",
            json!([notebook, id, [[[content, title, [], 0]]]]),
            Some(notebook),
        )?;
        Ok(())
    }

    fn delete_notes(&mut self, notebook: &str, ids: &[String]) -> Result<()> {
        for chunk in ids.chunks(50) {
            self.rpc("AH0mwd", json!([notebook, null, chunk]), Some(notebook))?;
        }
        Ok(())
    }

    fn notebook(&mut self, notebook: &str) -> Result<Notebook> {
        let raw = self.rpc(
            "rLM1Ne",
            json!([notebook, null, [2], null, 0]),
            Some(notebook),
        )?;
        parse_notebook(&raw, notebook)
    }

    fn add_text(&mut self, notebook: &str, title: &str, body: &str) -> Result<String> {
        let source = json!([
            null,
            [title, body],
            null,
            null,
            null,
            null,
            null,
            null,
            null,
            null,
            1
        ]);
        let raw = self.rpc(
            "izAoDd",
            json!([
                [source],
                notebook,
                [2],
                [1, null, null, null, null, null, null, null, null, null, [1]]
            ]),
            Some(notebook),
        )?;
        Ok(raw[0][0][0][0]
            .as_str()
            .ok_or("text source was not confirmed")?
            .to_owned())
    }

    fn source_text(&mut self, notebook: &str, source: &str) -> Result<String> {
        let raw = self.rpc("hizoJc", json!([[source], [2], [2]]), Some(notebook))?;
        let mut text = String::new();
        collect_text(&raw[3], &mut text);
        Ok(text)
    }

    fn delete_source(&mut self, notebook: &str, source: &str) -> Result<()> {
        self.rpc("tGMBJ", json!([[[source]]]), Some(notebook))?;
        Ok(())
    }

    fn source_limit(&mut self) -> Result<Option<usize>> {
        // GetOrCreateAccount: [0][1] = [_, notebooks, sources, characters, tier].
        let args = json!([
            null,
            [1, null, null, null, null, null, null, null, null, null, [1]]
        ]);
        let value = self.rpc("ZwVcOc", args, None)?;
        Ok(value[0][1][2]
            .as_u64()
            .filter(|n| (1..=1000).contains(n))
            .map(|n| n as usize))
    }

    fn append_source(
        &mut self,
        notebook: &str,
        source: &str,
        header: &str,
        body: &str,
    ) -> Result<()> {
        let args = json!([null, [source], null, [null, [header, body]]]);
        self.rpc("QsNTEd", args, Some(notebook)).map(drop)
    }

    fn notebooks(&mut self) -> Result<Vec<(String, String)>> {
        let raw = self.rpc("wXbhsf", json!([null, 1, null, [2]]), None)?;
        let mut out = Vec::new();
        for row in raw[0].as_array().ok_or("unrecognized notebook list")? {
            out.push((
                row[2]
                    .as_str()
                    .ok_or("unrecognized notebook list")?
                    .to_owned(),
                row[0].as_str().unwrap_or_default().to_owned(),
            ));
        }
        Ok(out)
    }

    fn create_notebook(&mut self, title: &str) -> Result<String> {
        let raw = self.rpc(
            "CCqFvf",
            json!([
                title,
                null,
                null,
                [2],
                [1, null, null, null, null, null, null, null, null, null, [1]]
            ]),
            None,
        )?;
        Ok(raw[2]
            .as_str()
            .ok_or("notebook creation was not confirmed")?
            .to_owned())
    }

    fn delete_notebook(&mut self, notebook: &str) -> Result<()> {
        self.rpc("WWINqb", json!([[notebook], [2]]), None)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    const ACCOUNT: &str = "123456789012345678901";

    #[test]
    fn rotated_cookies_require_a_verified_rpc_before_persistence() {
        assert!(should_persist_rotated_cookies(ORIGIN, true, true));
        assert!(!should_persist_rotated_cookies(ORIGIN, true, false));
        assert!(!should_persist_rotated_cookies(ORIGIN, false, true));
        assert!(!should_persist_rotated_cookies(
            "http://127.0.0.1",
            true,
            true
        ));
    }

    fn frame(method: &str, payload: &Value) -> String {
        let line = json!([[
            "wrb.fr",
            method,
            payload.to_string(),
            null,
            null,
            null,
            "generic"
        ]]);
        format!(")]}}'\n\n123\n{line}\n")
    }

    #[test]
    fn a_rate_limit_inside_http_200_is_recognised() {
        let limit = json!([[[
            "wrb.fr",
            "x",
            null,
            null,
            null,
            [
                8,
                null,
                [["type.googleapis.com/x.UserDisplayableError", []]]
            ]
        ]]]);
        assert!(is_hidden_limit(&format!(")]}}'\n{}", limit[0])));
        let answer = json!([[
            "wrb.fr",
            "x",
            "[\"UserDisplayableError\"]",
            null,
            null,
            null
        ]]);
        assert!(!is_hidden_limit(&answer.to_string()));
    }

    #[test]
    fn rejects_other_accounts_and_server_errors() {
        let page = |id: &str| {
            format!(
                r#"<script>window.WIZ_global_data = {{"S06Grb":"{id}","W3Yyqf":"{id}","SNlM0e":"a\u003d:1","cfb2h":"b","FdrFJe":"-1"}};</script>"#
            )
        };
        assert_eq!(parse_bootstrap(&page(ACCOUNT), ACCOUNT).unwrap().at, "a=:1");
        assert!(parse_bootstrap(&page("999999999999999999999"), ACCOUNT).is_err());
        assert!(parse_bootstrap("<html>sign in</html>", ACCOUNT).is_err());

        let rejected = r#"[["wrb.fr","CYK0Xb",null,null,null,[8],"generic"]]"#;
        assert!(parse_response(rejected, "CYK0Xb").is_err());
        let empty = r#"[["wrb.fr","AH0mwd",null,null,null,null,"generic"]]"#;
        assert_eq!(parse_response(empty, "AH0mwd").unwrap(), Value::Null);
        assert!(parse_response("<html>", "AH0mwd").is_err());
    }

    #[test]
    fn note_rows_separate_live_from_soft_deleted() {
        let raw = json!([
            [
                ["a", ["a", "text", [1], null, "Title"]],
                [null, ["b", "wrapped", [1], null, "B"]],
                ["c", null, 2],
            ],
            [1, 2]
        ]);
        let inventory = parse_notes(&raw).unwrap();
        assert_eq!(inventory.live.len(), 2);
        assert_eq!(inventory.live[1].id, "b");
        assert_eq!(inventory.live[0].content, "text");
        assert_eq!(inventory.deleted, ["c"]);
        // An unknown shape stops instead of looking like an empty notebook.
        assert!(parse_notes(&json!([[["d", null, 3]]])).is_err());
        assert!(parse_notes(&json!(["x"])).is_err());
    }

    #[test]
    fn speaks_batchexecute_over_http() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let page = format!(
                r#"WIZ_global_data={{"S06Grb":"{ACCOUNT}","W3Yyqf":"{ACCOUNT}","SNlM0e":"csrf","cfb2h":"bl","FdrFJe":"sid"}}"#
            );
            let replies = [page, frame("CYK0Xb", &json!([["note-1"]]))];
            let mut seen = Vec::new();
            for reply in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                seen.push(head + &String::from_utf8(body).unwrap());
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nset-cookie: SIDCC=new; Path=/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            seen
        });
        let mut direct = Direct::new(&origin, ACCOUNT, Jar::parse("SID=secret"));
        direct.bootstrap().unwrap();
        assert_eq!(direct.create_note("nb-1").unwrap(), "note-1");
        assert!(direct.verified_rpc);
        let seen = server.join().unwrap();
        assert!(seen[1].contains("rpcids=CYK0Xb"));
        assert!(seen[1].contains("at=csrf") && seen[1].contains("f.req="));
        assert!(seen[1].to_lowercase().contains("sid=secret"));
        assert!(direct.jar.header().contains("SIDCC=new"));
    }

    /// Answers one connection per entry; `None` drops it without a reply.
    fn serve(replies: Vec<Option<(u16, String)>>) -> (Direct, std::thread::JoinHandle<usize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut served = 0;
            for reply in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut line, mut length) = (String::new(), 0);
                while line != "\r\n" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                served += 1;
                if let Some((status, body)) = reply {
                    write!(
                        reader.get_mut(),
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            }
            served
        });
        let mut direct = Direct::new(&origin, ACCOUNT, Jar::parse("SID=secret"));
        direct.retry_waits = [Duration::ZERO; 4];
        direct.tokens = Some(Tokens {
            at: "a".into(),
            build: "b".into(),
            session: "s".into(),
        });
        (direct, server)
    }

    #[test]
    fn notes_are_written_on_parallel_connections() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let busy = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let seen = Arc::clone(&busy);
        // Detached: it serves until the test process ends.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let (mut head, mut line, mut length) = (String::new(), String::new(), 0);
                    while line != "\r\n" {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                            length = v.trim().parse().unwrap();
                        }
                        head.push_str(&line);
                    }
                    reader.read_exact(&mut vec![0; length]).unwrap();
                    let now = seen.0.fetch_add(1, Ordering::SeqCst) + 1;
                    seen.1.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    seen.0.fetch_sub(1, Ordering::SeqCst);
                    let body = if head.contains("rpcids=CYK0Xb") {
                        frame("CYK0Xb", &json!([["note"]]))
                    } else {
                        frame("cYAfTb", &json!([]))
                    };
                    write!(
                        reader.get_mut(),
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                });
            }
        });
        let mut direct = Direct::new(&origin, ACCOUNT, Jar::parse("SID=secret"));
        direct.width = 4;
        direct.tokens = Some(Tokens {
            at: "a".into(),
            build: "b".into(),
            session: "s".into(),
        });
        let writes: Vec<NoteWrite> = (0..12)
            .map(|i| NoteWrite {
                id: None,
                title: i.to_string(),
                content: "c".into(),
            })
            .collect();
        let (mut created, mut saved) = (0, 0);
        direct
            .write_notes("nb", &writes, &mut |_, event| {
                match event {
                    WriteEvent::Created(_) => created += 1,
                    WriteEvent::Saved => saved += 1,
                }
                Ok(())
            })
            .unwrap();
        assert_eq!((created, saved), (12, 12));
        assert!(busy.1.load(Ordering::SeqCst) > 1, "requests overlapped");
    }

    #[test]
    fn retries_reads_after_server_errors_and_creates_only_after_429() {
        let created = || Some((200, frame("CYK0Xb", &json!([["note-1"]]))));
        let busy = |status| Some((status, String::new()));

        let (mut direct, server) = serve(vec![busy(429), created()]);
        assert_eq!(direct.create_note("nb").unwrap(), "note-1");
        assert_eq!(server.join().unwrap(), 2);

        for lost in [busy(503), None] {
            let (mut direct, server) = serve(vec![lost.clone()]);
            assert!(direct.create_note("nb").is_err());
            assert_eq!(server.join().unwrap(), 1);

            let list = Some((200, frame("cFji9", &Value::Null)));
            let (mut direct, server) = serve(vec![lost, list]);
            assert!(direct.notes("nb").unwrap().live.is_empty());
            assert_eq!(server.join().unwrap(), 2);
        }

        // Gives up after four repeats; a client error is never repeated.
        let (mut direct, server) = serve(vec![busy(429); 5]);
        assert!(direct.notes("nb").unwrap_err().to_string().contains("429"));
        assert_eq!(server.join().unwrap(), 5);
        let (mut direct, server) = serve(vec![busy(403)]);
        assert!(direct.notes("nb").is_err());
        assert_eq!(server.join().unwrap(), 1);
    }
}
