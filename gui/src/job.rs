//! One CLI command at a time, with its output streamed into the window. Every command is
//! journaled, so stopping it is safe.

use eframe::egui;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};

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

pub struct Job {
    pub title: String,
    pub lines: Vec<String>,
    /// `None` while running.
    pub success: Option<bool>,
    child: Child,
    output: Receiver<String>,
}

impl Job {
    pub fn start(title: &str, args: &[&str], ctx: &egui::Context) -> Result<Self, String> {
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
        Ok(Self {
            title: title.to_owned(),
            lines: Vec::new(),
            success: None,
            child,
            output,
        })
    }

    pub fn running(&self) -> bool {
        self.success.is_none()
    }

    /// Collects output. Returns `true` once, when the command has just finished.
    pub fn poll(&mut self) -> bool {
        // Read the exit status first: then the drain below cannot miss a final line
        // of a finished process, except one still in flight in a reader thread.
        let status = match self.success {
            None => self.child.try_wait().ok().flatten(),
            Some(_) => None,
        };
        let finished = status.is_some();
        if finished {
            // Both pipes are closed, so this ends as soon as the readers are done.
            while let Ok(line) = self
                .output
                .recv_timeout(std::time::Duration::from_millis(100))
            {
                self.lines.push(line);
            }
        }
        self.lines.extend(self.output.try_iter());
        if self.lines.len() > KEEP_LINES {
            self.lines.drain(..self.lines.len() - KEEP_LINES);
        }
        if let Some(status) = status {
            self.success = Some(status.success());
        }
        finished
    }

    pub fn stop(&mut self) {
        if self.running() {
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
