//! Which source files changed since the last successful sync, and a small thread pool.
//!
//! The table is only a cache: dropping it, or `NOTEBOOKS_FULL_SYNC=1`, reads everything again.

use crate::model::Result;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS sync_file(
    path BLOB PRIMARY KEY, stamp TEXT NOT NULL, raw TEXT NOT NULL, thread TEXT
) WITHOUT ROWID";

/// Identifies one version of a file. The app version is part of it, so a newer parser
/// reads every file once more. `None` when the file cannot be inspected.
fn stamp(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    Some(format!(
        "{}:{}:{}.{}:{}.{}:{}",
        env!("CARGO_PKG_VERSION"),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
        m.ino()
    ))
}

/// One source file as it was found by this run.
#[derive(Clone)]
pub struct Source {
    pub path: PathBuf,
    /// Taken before the file is read, so a write during the read is noticed next time.
    stamp: Option<String>,
}

struct Entry {
    stamp: String,
    raw: String,
    thread: Option<String>,
}

pub struct Cache {
    entries: HashMap<Vec<u8>, Entry>,
}

impl Cache {
    pub fn load(db: &Connection) -> Result<Self> {
        db.execute_batch(SCHEMA)?;
        let mut entries = HashMap::new();
        if env::var_os("NOTEBOOKS_FULL_SYNC").as_deref() != Some(OsStr::new("1")) {
            let mut query = db.prepare("SELECT path,stamp,raw,thread FROM sync_file")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let entry = Entry {
                    stamp: row.get(1)?,
                    raw: row.get(2)?,
                    thread: row.get(3)?,
                };
                entries.insert(row.get(0)?, entry);
            }
        }
        Ok(Self { entries })
    }

    pub fn source(path: PathBuf) -> Source {
        let stamp = stamp(&path);
        Source { path, stamp }
    }

    /// Something that is not a file of its own, such as one session of a database.
    pub fn keyed(key: String, stamp: &str) -> Source {
        Source {
            path: key.into(),
            stamp: Some(format!("{}:{stamp}", env!("CARGO_PKG_VERSION"))),
        }
    }

    /// The thread this file held last time, whether or not it changed since.
    pub fn thread(&self, source: &Source) -> Option<&str> {
        let entry = self.entries.get(source.path.as_os_str().as_bytes())?;
        entry.thread.as_deref()
    }

    /// Unchanged since it was saved. With `raw_dir`, the raw copy must still be complete.
    pub fn unchanged(&self, source: &Source, raw_dir: Option<&Path>) -> bool {
        let Some(entry) = self.entries.get(source.path.as_os_str().as_bytes()) else {
            return false;
        };
        source.stamp.as_deref() == Some(entry.stamp.as_str())
            && raw_dir.is_none_or(|dir| {
                let size = |path: &Path| fs::metadata(path).ok().map(|m| m.len());
                size(&dir.join(&entry.raw)) == size(&source.path)
            })
    }

    /// Records a file whose content is now in the archive.
    pub fn remember(
        db: &Connection,
        source: &Source,
        raw: &str,
        thread: Option<&str>,
    ) -> Result<()> {
        let Some(stamp) = &source.stamp else {
            return Ok(());
        };
        db.prepare_cached(
            "INSERT INTO sync_file VALUES(?1,?2,?3,?4) ON CONFLICT(path) DO UPDATE
             SET stamp=?2, raw=?3, thread=?4",
        )?
        .execute(params![
            source.path.as_os_str().as_bytes(),
            stamp,
            raw,
            thread
        ])?;
        Ok(())
    }
}

/// `items.map(work)` on a few threads, results in input order.
pub fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8)
        .min(items.len());
    if threads < 2 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            return out;
                        };
                        out.push((index, work(item)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| match w.join() {
                Ok(out) => out,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_keeps_input_order() {
        let items: Vec<usize> = (0..1000).collect();
        let doubled: Vec<usize> = items.iter().map(|n| n * 2).collect();
        assert_eq!(parallel(&items, |n| n * 2), doubled);
        assert!(parallel(&[0u8; 0], |n| *n).is_empty());
    }
}
