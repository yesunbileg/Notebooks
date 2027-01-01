//! One CLI task at a time, possibly of several commands, with its output streamed into the
//! window. Every command is journaled, so stopping it is safe.

use eframe::egui;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

const KEEP_LINES: usize = 2000;

/// The CLI next to this program, else the one on `PATH`.
pub fn cli_path() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("notebooks"));
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|dir| dir.join("notebooks"));
    beside.into_iter().chain(on_path).find(|p| p.is_file())
}

fn forward(stream: impl Read + Send + 'static, lines: Sender<String>, ctx: egui::Context) {
    std::thread::spawn(move || {
        for line in BufReader::new(stream).split(b'\n') {
            let Ok(line) = line else { break };
            if lines
                .send(String::from_utf8_lossy(&line).into_owned())
                .is_err()
            {
                break;
            }
            ctx.request_repaint();
        }
    });
}

fn spawn(args: &[String], ctx: &egui::Context) -> Result<(Child, Receiver<String>), String> {
    let cli = cli_path().ok_or("`notebooks` програм олдсонгүй")?;
    let mut child = Command::new(cli)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (send, output) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        forward(out, send.clone(), ctx.clone());
    }
    if let Some(err) = child.stderr.take() {
        forward(err, send, ctx.clone());
    }
    Ok((child, output))
}

pub struct Job {
    pub title: String,
    pub lines: Vec<String>,
    pub success: Option<bool>,
    /// Commands still to run after the current one succeeds.
    queue: VecDeque<Vec<String>>,
    child: Child,
    output: Receiver<String>,
}

impl Job {
    pub fn start(
        title: &str,
        steps: Vec<Vec<String>>,
        ctx: &egui::Context,
    ) -> Result<Self, String> {
        let mut queue = VecDeque::from(steps);
        let first = queue.pop_front().ok_or("no command")?;
        let (child, output) = spawn(&first, ctx)?;
        Ok(Self {
            title: title.to_owned(),
            lines: Vec::new(),
            success: None,
            queue,
            child,
            output,
        })
    }

    pub fn running(&self) -> bool {
        self.success.is_none()
    }

    /// Collects output. Returns `true` once, when the whole task has just finished.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        // Read the exit status first: then the drain below cannot miss a final line
        // of a finished process, except one still in flight in a reader thread.
        let status = match self.success {
            None => self.child.try_wait().ok().flatten(),
            Some(_) => None,
        };
        if status.is_some() {
            // Both pipes are closed, so this ends as soon as the readers are done.
            while let Ok(line) = self.output.recv_timeout(Duration::from_millis(100)) {
                self.lines.push(line);
            }
        }
        self.lines.extend(self.output.try_iter());
        if self.lines.len() > KEEP_LINES {
            self.lines.drain(..self.lines.len() - KEEP_LINES);
        }
        let Some(status) = status else { return false };
        if status.success()
            && let Some(next) = self.queue.pop_front()
        {
            match spawn(&next, ctx) {
                Ok((child, output)) => {
                    self.child = child;
                    self.output = output;
                    return false;
                }
                Err(e) => {
                    self.lines.push(e);
                    self.success = Some(false);
                    return true;
                }
            }
        }
        self.success = Some(status.success());
        true
    }

    pub fn stop(&mut self) {
        if self.running() {
            self.queue.clear();
            let _ = self.child.kill();
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
        let _ = self.child.wait();
    }
}
