//! A [`CacheStore`] on disk: one directory per origin, one file per item, named by its hash.
//!
//! # Layout
//!
//! ```text
//! <root>/v1/<partition>/<hh>/<hash>
//! ```
//!
//! `<root>` is the directory the embedder passes (a browser passes its platform cache
//! directory, `~/Library/Caches/rweb/symbols` say). `v1` names this layout: a later layout uses
//! another name and never reads these files. `<partition>` is the origin's partition (below).
//! `<hash>` is the item's hash in 64 lowercase hex digits and `<hh>` its first two, so no
//! directory holds more than a few hundred files. A file holds exactly the item's UTF-8 source.
//! Anything else in these directories is ignored, apart from the store's own temporary files
//! (`.tmp-*`): listing the partition (when a cache loads it) removes those a minute old or
//! more, what a crash in the middle of a write leaves.
//!
//! # Reads, writes and two processes
//!
//! A file is written whole: to a temporary file in the same directory, then renamed over its
//! name, so a reader sees the old file, the new one or none, never a part. Every read checks
//! the size against the store's limit before reading, reads at most that much, and checks that
//! the bytes are UTF-8 and hash to the file's name; a file that fails (corrupt, truncated,
//! too large, misnamed) is a miss and is removed. A directory or a link where a file belongs
//! is a miss and left alone. Nothing here panics or returns an error to the cache: an I/O
//! failure is a miss, or an item kept in memory only.
//!
//! Two browser processes may share the directory. Two writers of one item write the same bytes,
//! so whichever rename lands last changes nothing. A file another process removed is a miss
//! (and an item this process still uses is written again at its next use, see
//! [`CacheStore::touch`]). There is no other shared file, so nothing needs a lock and no update
//! can be lost.
//!
//! # The order of use and the budget
//!
//! The order of last use lives in each file's modification time: [`CacheStore::put`] writes it
//! and [`CacheStore::touch`] sets it on every use of the item, from one clock (the system
//! clock, made strictly increasing by a microsecond within a store, and never earlier than the
//! newest file it found when it opened). [`CacheStore::list`] returns the items oldest first
//! (ties by hash), and [`SymbolCache::with_store`](super::SymbolCache::with_store) loads them in
//! that order, so the cache's order in memory is the order on disk. On a file system that keeps
//! coarser times than a microsecond, items used within one tick of it come back in hash order.
//!
//! The store decides nothing: the cache's least-recently-used eviction is the only policy, and
//! the store removes what it evicts. Each process keeps at most the budget in memory; two
//! processes over one partition may leave up to their sum on disk, and the next cache opened
//! over the partition loads it oldest first and evicts down to the budget as it loads, by the
//! same decision, removing the files.
//!
//! # Partitions and the digest
//!
//! Each origin's cache loads and writes only its own partition, so the cache digest a page
//! request to origin A carries is built from A's items alone: A cannot learn from it whether
//! the user visited B, even when B's pages share items with A's. The price is that an item both
//! use is fetched and stored once per origin. The partition's name is a BLAKE3 key derivation
//! of the origin under a fixed context, so the directory names do not show which origins the
//! user visited.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rweb_protocol::SymbolHash;

use super::{CacheStore, StoreRead};

/// The layout's directory under the root.
pub const LAYOUT: &str = "v1";

/// The key-derivation context of partition names.
const PARTITION_CONTEXT: &str = "rweb-runtime 2026-12 symbol cache partition v1";

/// The prefix of the store's temporary files.
const TEMP_PREFIX: &str = ".tmp-";

/// How old a temporary file must be before a store opening the partition removes it: far
/// longer than any write takes, so another process's write in progress is left alone.
const STALE_TEMP: Duration = Duration::from_secs(60);

/// The step that keeps a store's stamps strictly increasing.
const STAMP_STEP: Duration = Duration::from_micros(1);

/// Makes temporary file names unique within the process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A [`CacheStore`] in one origin's partition of a directory. See the module documentation.
#[derive(Debug)]
pub struct DiskStore {
    dir: PathBuf,
    max_item_bytes: u64,
    last_stamp: SystemTime,
}

impl DiskStore {
    /// The store of `origin` under `root`: the partition directory is created if it is
    /// missing. Fails if it cannot be created or read; nothing else about the directory's
    /// contents makes it fail. Items are limited to 1 MiB until
    /// [`DiskStore::with_max_item_bytes`].
    pub fn open(root: impl AsRef<Path>, origin: &str) -> io::Result<Self> {
        let dir = root
            .as_ref()
            .join(LAYOUT)
            .join(Self::partition_name(origin));
        fs::create_dir_all(&dir)?;
        fs::read_dir(&dir)?;
        Ok(Self {
            dir,
            max_item_bytes: 1 << 20,
            last_stamp: SystemTime::UNIX_EPOCH,
        })
    }

    /// The same store, treating a file larger than `bytes` as a miss (the runtime passes the
    /// cache's budget: the cache refuses anything larger).
    pub fn with_max_item_bytes(mut self, bytes: usize) -> Self {
        self.max_item_bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self
    }

    /// The name of `origin`'s partition directory: 32 hex digits of a BLAKE3 key derivation of
    /// the origin's text under a fixed context, which do not show the origin.
    pub fn partition_name(origin: &str) -> String {
        let key = blake3::derive_key(PARTITION_CONTEXT, origin.as_bytes());
        key[..16].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The partition directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the item `hash` lives.
    pub fn path_of(&self, hash: &SymbolHash) -> PathBuf {
        let name = hash.to_string();
        self.dir.join(&name[..2]).join(name)
    }

    /// The next modification time to write: now, but strictly after the last one.
    fn stamp(&mut self) -> SystemTime {
        let now = SystemTime::now();
        let floor = self.last_stamp + STAMP_STEP;
        self.last_stamp = if now >= floor { now } else { floor };
        self.last_stamp
    }

    /// Removes a file that failed a check, if it is still a file.
    fn discard(path: &Path) {
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            let _ = fs::remove_file(path);
        }
    }

    /// Writes `source` whole under `hash`'s name with modification time `stamp`.
    fn write(&self, hash: &SymbolHash, source: &str, stamp: SystemTime) -> io::Result<()> {
        write_whole(&self.path_of(hash), source.as_bytes(), stamp)
    }

    /// Removes this store's temporary files in `sub` that are older than [`STALE_TEMP`].
    fn sweep_temp(path: &Path, now: SystemTime) {
        sweep_temp(path, now);
    }
}

/// Writes `bytes` whole at `path` with modification time `stamp`: to a temporary file
/// ([`TEMP_PREFIX`]) in the same directory, made again if it is gone, then renamed over
/// `path`, so a reader sees the old file, the new one or none, never a part.
pub(crate) fn write_whole(path: &Path, bytes: &[u8], stamp: SystemTime) -> io::Result<()> {
    let Some(sub) = path.parent() else {
        return Err(io::Error::other("an item path has no directory"));
    };
    let temp = sub.join(format!(
        "{TEMP_PREFIX}{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // The partition or its subdirectory is gone (removed by hand or by another
            // process): make it again.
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

/// Whether `name` is a store's temporary file's.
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

/// `name` as an item hash, if it is exactly the 64 lowercase hex digits of one.
fn hash_named(name: &str) -> Option<SymbolHash> {
    let hash: SymbolHash = name.parse().ok()?;
    (hash.to_string() == name).then_some(hash)
}

/// Whether `name` is a fan-out directory's: two lowercase hex digits.
fn is_fan_out(name: &str) -> bool {
    name.len() == 2
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl CacheStore for DiskStore {
    fn list(&mut self) -> Vec<SymbolHash> {
        let now = SystemTime::now();
        let mut found: Vec<(SystemTime, SymbolHash)> = Vec::new();
        let Ok(subs) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        for sub in subs.flatten() {
            let sub_name = sub.file_name();
            let Some(sub_name) = sub_name.to_str() else {
                continue;
            };
            if !is_fan_out(sub_name) || !sub.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(files) = fs::read_dir(sub.path()) else {
                continue;
            };
            for file in files.flatten() {
                let name = file.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if name.starts_with(TEMP_PREFIX) {
                    Self::sweep_temp(&file.path(), now);
                    continue;
                }
                let Some(hash) = hash_named(name).filter(|_| name.starts_with(sub_name)) else {
                    continue;
                };
                let Ok(meta) = fs::symlink_metadata(file.path()) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                found.push((modified, hash));
            }
        }
        found.sort_unstable();
        if let Some((newest, _)) = found.last() {
            self.last_stamp = self.last_stamp.max(*newest);
        }
        found.into_iter().map(|(_, h)| h).collect()
    }

    fn read(&mut self, hash: &SymbolHash) -> StoreRead {
        let path = self.path_of(hash);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return StoreRead::Missing;
        };
        if !meta.is_file() {
            // A directory or a link where the file belongs: not ours to remove.
            return StoreRead::Missing;
        }
        if meta.len() > self.max_item_bytes {
            Self::discard(&path);
            return StoreRead::Discarded;
        }
        let Ok(file) = File::open(&path) else {
            return StoreRead::Missing;
        };
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        // The file may have been replaced since the check: never read past the limit.
        if file
            .take(self.max_item_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            return StoreRead::Missing;
        }
        let verified = u64::try_from(bytes.len()).is_ok_and(|n| n <= self.max_item_bytes)
            && hash.verifies(&bytes);
        match String::from_utf8(bytes) {
            Ok(source) if verified => StoreRead::Found(source),
            _ => {
                Self::discard(&path);
                StoreRead::Discarded
            }
        }
    }

    fn put(&mut self, hash: SymbolHash, source: &str) {
        let stamp = self.stamp();
        // A failed write leaves the item in memory only: a miss at the next start.
        let _ = self.write(&hash, source, stamp);
    }

    fn remove(&mut self, hash: &SymbolHash) {
        let path = self.path_of(hash);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            let _ = fs::remove_file(path);
        }
    }

    fn touch(&mut self, hash: &SymbolHash, source: &str) {
        let stamp = self.stamp();
        let path = self.path_of(hash);
        match OpenOptions::new().write(true).open(&path) {
            Ok(file) => {
                let _ = file.set_modified(stamp);
            }
            // Another process evicted it, or the partition was cleared: keep it again.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = self.write(hash, source, stamp);
            }
            Err(_) => {}
        }
    }
}
