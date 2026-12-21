//! What the runtime's files on disk share: partition names, whole writes, temporary files, and
//! the sweep of the layout an older version of the runtime wrote.
//!
//! # The older layout
//!
//! Versions of the runtime that ran pages from their source kept those sources under
//! `<root>/v1/<partition>/<hh>/<hash>` ([`OLD_LAYOUT`]): one file per item, named by the 64
//! lowercase hex digits of its hash, in a directory named by their first two, with the writer's
//! temporary files (`.tmp-*`) beside them. Nothing reads them any more and nothing writes
//! there. [`sweep_old_layout`], run when the runtime is given its cache directory, removes
//! exactly those files, then the directories they leave empty; anything else in the tree (a
//! file of another name, a link, a directory where a file belongs) stays, with the directories
//! that hold it. One sweep looks at no more than [`MAX_SWEPT`] entries, so a large tree goes
//! over several starts, and a sweep that fails part way leaves what the next one finishes.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// The key-derivation context of partition names. Its text is the one the runtime always
/// used, so the module stores it wrote keep their names.
const PARTITION_CONTEXT: &str = "rweb-runtime 2026-12 symbol cache partition v1";

/// The prefix of temporary files.
const TEMP_PREFIX: &str = ".tmp-";

/// How old a temporary file must be before a listing removes it: far longer than any write
/// takes, so another process's write in progress is left alone.
const STALE_TEMP: Duration = Duration::from_secs(60);

/// Makes temporary file names unique within the process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The directory, under the root, of the layout older versions wrote (see the module
/// documentation).
pub const OLD_LAYOUT: &str = "v1";

/// The most entries one [`sweep_old_layout`] looks at.
pub const MAX_SWEPT: usize = 4096;

/// The name of `origin`'s partition directory: 32 hex digits of a BLAKE3 key derivation of the
/// origin's text under a fixed context, which do not show the origin.
pub fn partition_name(origin: &str) -> String {
    let key = blake3::derive_key(PARTITION_CONTEXT, origin.as_bytes());
    key[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes `bytes` whole at `path` with modification time `stamp`: to a temporary file in the
/// same directory, made again if it is gone, then renamed over `path`, so a reader sees the
/// old file, the new one or none, never a part.
pub(crate) fn write_whole(path: &Path, bytes: &[u8], stamp: SystemTime) -> io::Result<()> {
    let Some(sub) = path.parent() else {
        return Err(io::Error::other("a file path has no directory"));
    };
    let temp = sub.join(format!(
        "{TEMP_PREFIX}{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // The directory is gone (removed by hand or by another process): make it again.
            fs::create_dir_all(sub)?;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?
        }
        other => other?,
    };
    let written = file
        .write_all(bytes)
        .and_then(|()| file.set_modified(stamp));
    drop(file);
    let renamed = written.and_then(|()| fs::rename(&temp, path));
    if renamed.is_err() {
        let _ = fs::remove_file(&temp);
    }
    renamed
}

/// Whether `name` is a temporary file's.
pub(crate) fn is_temp(name: &str) -> bool {
    name.starts_with(TEMP_PREFIX)
}

/// Removes the temporary file at `path` if it is older than [`STALE_TEMP`] (what a crash in
/// the middle of a write leaves; another process's write in progress is younger).
pub(crate) fn sweep_temp(path: &Path, now: SystemTime) {
    let stale = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|age| age >= STALE_TEMP);
    if stale {
        let _ = fs::remove_file(path);
    }
}

/// Removes the files of the older layout under `root` (see the module documentation), looking
/// at no more than [`MAX_SWEPT`] entries; returns how many files it removed. Nothing here fails:
/// what cannot be read or removed stays.
pub fn sweep_old_layout(root: &Path) -> usize {
    let mut sweep = Sweep {
        looked: 0,
        removed: 0,
    };
    let top = root.join(OLD_LAYOUT);
    if !is_dir(&top) {
        return 0;
    }
    for partition in entries(&top, &mut sweep) {
        if !(is_hex(&partition.0, 32) && is_dir(&partition.1)) {
            continue;
        }
        for sub in entries(&partition.1, &mut sweep) {
            if !(is_hex(&sub.0, 2) && is_dir(&sub.1)) {
                continue;
            }
            for file in entries(&sub.1, &mut sweep) {
                let ours = is_temp(&file.0) || (is_hex(&file.0, 64) && file.0.starts_with(&sub.0));
                let is_file = fs::symlink_metadata(&file.1).is_ok_and(|m| m.is_file());
                if ours && is_file && fs::remove_file(&file.1).is_ok() {
                    sweep.removed += 1;
                }
            }
            // Only an empty directory goes.
            let _ = fs::remove_dir(&sub.1);
        }
        let _ = fs::remove_dir(&partition.1);
    }
    let _ = fs::remove_dir(&top);
    sweep.removed
}

/// What a sweep did so far.
struct Sweep {
    looked: usize,
    removed: usize,
}

/// The entries of directory `dir` with UTF-8 names, while the sweep may look at more.
fn entries(dir: &Path, sweep: &mut Sweep) -> Vec<(String, std::path::PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in read.flatten() {
        if sweep.looked >= MAX_SWEPT {
            break;
        }
        sweep.looked += 1;
        if let Some(name) = entry.file_name().to_str() {
            out.push((name.to_owned(), entry.path()));
        }
    }
    out
}

/// Whether `path` is a directory (not a link to one).
fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Whether `name` is exactly `len` lowercase hex digits.
fn is_hex(name: &str, len: usize) -> bool {
    name.len() == len
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
