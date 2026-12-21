//! Guest module bytes on disk, so a new process starts a guest page without fetching its
//! module again: one directory per origin, one file per module, named by its hash.
//!
//! # Layout
//!
//! ```text
//! <root>/modules/v1/<partition>/<hash>
//! ```
//!
//! `<root>` is the directory the symbol caches use ([`super::disk`]): a browser passes its
//! platform cache directory. `modules/v1` names this layout. `<partition>` is the origin's
//! partition, named as the symbol cache names it ([`super::disk::DiskStore::partition_name`]),
//! so the directory names do not show which origins the user visited, and a module one origin
//! uses is never read for another (whether it was stored says the user visited that origin).
//! `<hash>` is the module's BLAKE3 hash in 64 lowercase hex digits. A file holds exactly the
//! module's bytes. Anything else in these directories is ignored, apart from the store's own
//! temporary files (`.tmp-*`): listing the store (when a module is written) removes those a
//! minute old or more.
//!
//! # What is kept, and what a read checks
//!
//! Only bytes that verified against their hash ([`VerifiedModule`]) are written, and only
//! after the fetch that brought them verified them. Compiled code is never written: a module
//! read back is compiled again, by the same engine and the same checks as a fetched one.
//!
//! A read is the fetch's check again: the file's size is checked against the most the caller
//! takes (the announced size, at most the module limit) before reading, at most that much is
//! read, and the bytes go through [`VerifiedModule::verify`], the check a fetched module
//! passes. A file that fails it (corrupt, truncated, too large) is removed and the read is a
//! miss: the caller fetches the module. A directory or a link where a file belongs is a miss
//! and left alone. Nothing here panics or returns an error: an I/O failure is a miss, or a
//! module that is not kept.
//!
//! # Writes, the bound and two processes
//!
//! A file is written whole (a temporary file in the same directory, then renamed), so a
//! reader sees the old file, the new one or none. The order of use lives in each file's
//! modification time: a write sets it and so does every read that verified. The store keeps
//! at most a total size across every origin: after a write it lists the files and removes the
//! least recently used (oldest modification time first, ties by path) until the total fits. A
//! module larger than the bound alone is not written. Two processes may share the directory:
//! two writers of one module write the same bytes, and a file another process removed is a
//! miss.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::guest::{ModuleHash, VerifiedModule};

use super::disk::{DiskStore, is_temp, sweep_temp, write_whole};

/// The layout's directory under the root.
pub const LAYOUT: &str = "modules/v1";

/// The most files a listing looks at: the bound's work is bounded too. Files past it are
/// neither counted nor removed.
pub const MAX_LISTED: usize = 4096;

/// What [`ModuleStore::read`] found.
#[derive(Clone, Debug)]
pub enum StoredModule {
    /// The module, verified against its hash as a fetched one is.
    Found(VerifiedModule),
    /// No module is kept under the hash.
    Missing,
    /// A file was kept under the hash, failed the check, and was removed.
    Discarded(String),
}

/// Guest module bytes on disk under one root. See the module documentation.
#[derive(Debug)]
pub struct ModuleStore {
    dir: PathBuf,
    max_total: u64,
}

impl ModuleStore {
    /// The store under `root` ([`LAYOUT`] in it, created if it is missing), keeping at most
    /// `max_total` bytes. Fails if the directory cannot be created or read.
    pub fn open(root: impl AsRef<Path>, max_total: usize) -> io::Result<Self> {
        let dir = root.as_ref().join(LAYOUT);
        fs::create_dir_all(&dir)?;
        fs::read_dir(&dir)?;
        Ok(Self {
            dir,
            max_total: u64::try_from(max_total).unwrap_or(u64::MAX),
        })
    }

    /// The layout's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the module `hash` of `origin` lives.
    pub fn path_of(&self, origin: &str, hash: &ModuleHash) -> PathBuf {
        self.dir
            .join(DiskStore::partition_name(origin))
            .join(hash.to_string())
    }

    /// The module `hash` of `origin`, if a file for it is kept and passes the fetch's check
    /// with at most `max_bytes` bytes. A file that fails is removed.
    pub fn read(&mut self, origin: &str, hash: ModuleHash, max_bytes: usize) -> StoredModule {
        let path = self.path_of(origin, &hash);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return StoredModule::Missing;
        };
        if !meta.is_file() {
            // A directory or a link where the file belongs: not ours to remove.
            return StoredModule::Missing;
        }
        let max = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        if meta.len() > max {
            discard(&path);
            return StoredModule::Discarded(format!(
                "the kept module is {} bytes, more than the {max_bytes} it may be",
                meta.len()
            ));
        }
        let Ok(file) = File::open(&path) else {
            return StoredModule::Missing;
        };
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        // The file may have been replaced since the check: never read past the limit.
        if file
            .take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            return StoredModule::Missing;
        }
        match VerifiedModule::verify(hash, bytes, max_bytes) {
            Ok(module) => {
                touch(&path);
                StoredModule::Found(module)
            }
            Err(reason) => {
                discard(&path);
                StoredModule::Discarded(reason.to_string())
            }
        }
    }

    /// Keeps `module` for `origin` as the most recently used, then removes the least recently
    /// used files until the total fits the bound. A module larger than the bound alone, and a
    /// write that fails, leave nothing.
    pub fn put(&mut self, origin: &str, module: &VerifiedModule) {
        let size = u64::try_from(module.bytes().len()).unwrap_or(u64::MAX);
        if size > self.max_total {
            return;
        }
        let path = self.path_of(origin, &module.hash());
        if write_whole(&path, module.bytes(), SystemTime::now()).is_ok() {
            self.trim(&path);
        }
    }

    /// The hashes of the modules kept for `origin`, the most recently used first, at most
    /// `max` of them (of at most [`MAX_LISTED`] files looked at). Only the names are read, not
    /// the bytes: a module listed here may still fail [`ModuleStore::read`]'s check, and is then
    /// a miss.
    pub fn held(&self, origin: &str, max: usize) -> Vec<ModuleHash> {
        let Ok(files) = fs::read_dir(self.dir.join(DiskStore::partition_name(origin))) else {
            return Vec::new();
        };
        let mut found: Vec<(SystemTime, ModuleHash)> = files
            .flatten()
            .take(MAX_LISTED)
            .filter_map(|file| {
                let name = file.file_name();
                let name = name.to_str()?;
                // Only names as the store writes them (lowercase), as a listing counts them.
                let hash = ModuleHash::parse(name).filter(|h| h.to_string() == name)?;
                let meta = fs::symlink_metadata(file.path()).ok()?;
                meta.is_file().then(|| {
                    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    (modified, hash)
                })
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.cmp(&b.1.0)));
        found.into_iter().take(max).map(|(_, hash)| hash).collect()
    }

    /// The bytes the store holds (of at most [`MAX_LISTED`] files).
    pub fn total_bytes(&self) -> u64 {
        self.list().iter().map(|f| f.size).sum()
    }

    /// Removes the least recently used files until the total fits, never `keep` (just written).
    fn trim(&self, keep: &Path) {
        let mut files = self.list();
        let mut total: u64 = files.iter().map(|f| f.size).sum();
        if total <= self.max_total {
            return;
        }
        files.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.path.cmp(&b.path))
        });
        for file in files {
            if total <= self.max_total {
                break;
            }
            if file.path == keep {
                continue;
            }
            if fs::remove_file(&file.path).is_ok() {
                total = total.saturating_sub(file.size);
                if let Some(partition) = file.path.parent() {
                    // Only an empty directory goes.
                    let _ = fs::remove_dir(partition);
                }
            }
        }
    }

    /// The module files of every partition (at most [`MAX_LISTED`]), removing stale temporary
    /// files on the way.
    fn list(&self) -> Vec<Listed> {
        let now = SystemTime::now();
        let mut found = Vec::new();
        let Ok(partitions) = fs::read_dir(&self.dir) else {
            return found;
        };
        for partition in partitions.flatten() {
            if !partition.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(files) = fs::read_dir(partition.path()) else {
                continue;
            };
            for file in files.flatten() {
                if found.len() >= MAX_LISTED {
                    return found;
                }
                let name = file.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if is_temp(name) {
                    sweep_temp(&file.path(), now);
                    continue;
                }
                if !ModuleHash::parse(name).is_some_and(|h| h.to_string() == name) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(file.path()) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                found.push(Listed {
                    path: file.path(),
                    size: meta.len(),
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
        }
        found
    }
}

/// A module file a listing found.
struct Listed {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

/// Removes a file that failed the check, if it is still a file.
fn discard(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        let _ = fs::remove_file(path);
    }
}

/// Marks the file at `path` as just used.
fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}
