//! Lossless space saving. Byte-identical raw snapshots become hard links to one copy:
//! every path keeps its content, and nothing else in the archive is touched.
//!
//! Safe because raw copies are only ever replaced by rename (`write_atomic`), never
//! modified in place.

use crate::{files, model::Result, model::sha256_file, store::Store};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Default, PartialEq)]
pub struct Cleaned {
    pub linked: usize,
    pub bytes: u64,
    /// Abandoned partial downloads older than a day.
    pub partials: usize,
}

/// `(size, device)` → files; only equal sizes on one file system can be linked.
fn by_size(dir: &Path, out: &mut HashMap<(u64, u64), Vec<PathBuf>>) -> Result<()> {
    if !dir.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?; // does not follow symlinks
        if meta.is_dir() {
            by_size(&entry.path(), out)?;
        } else if meta.is_file() && meta.len() > 0 {
            out.entry((meta.len(), meta.dev()))
                .or_default()
                .push(entry.path());
        }
    }
    Ok(())
}

/// Takes the open store, so no sync can write while files are being linked.
pub fn duplicates(store: &Store) -> Result<Cleaned> {
    let mut cleaned = Cleaned {
        partials: files::cleanup_stale_incoming(&store.root, Duration::from_secs(24 * 3600))?,
        ..Default::default()
    };
    let mut sizes = HashMap::new();
    by_size(&store.root.join(".data/raw"), &mut sizes)?;
    for ((size, _), mut paths) in sizes {
        if paths.len() < 2 {
            continue;
        }
        paths.sort();
        let mut first: HashMap<String, (PathBuf, u64)> = HashMap::new();
        for path in paths {
            let inode = fs::metadata(&path)?.ino();
            let digest = sha256_file(&path)?;
            let Some((original, kept)) = first.get(&digest) else {
                first.insert(digest, (path, inode));
                continue;
            };
            if *kept == inode {
                continue;
            }
            // Link beside the target, then rename over it: never a moment without the file.
            let mut temp = path.clone().into_os_string();
            temp.push(".link-tmp");
            let _ = fs::remove_file(&temp);
            fs::hard_link(original, &temp)?;
            fs::rename(&temp, &path)?;
            cleaned.linked += 1;
            cleaned.bytes += size;
        }
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_raw_copies_share_storage_and_keep_their_content() {
        let root = std::env::temp_dir().join(format!("nb-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Store::setup(&root).unwrap();
        let raw = root.join(".data/raw/codex-local");
        fs::create_dir_all(&raw).unwrap();
        for (name, body) in [("a", "same"), ("b", "same"), ("c", "diff")] {
            fs::write(raw.join(name), body).unwrap();
        }
        let first = duplicates(&store).unwrap();
        assert_eq!((first.linked, first.bytes), (1, 4));
        let inode = |name: &str| fs::metadata(raw.join(name)).unwrap().ino();
        assert_eq!(inode("a"), inode("b"));
        assert_ne!(inode("a"), inode("c"));
        assert_eq!(fs::read_to_string(raw.join("b")).unwrap(), "same");
        assert_eq!(duplicates(&store).unwrap(), Cleaned::default());
        fs::remove_dir_all(root).unwrap();
    }
}
