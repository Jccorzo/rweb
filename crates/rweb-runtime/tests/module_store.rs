//! Guest module bytes on disk: what a read checks (and removes), the bound and the order of
//! use, partitions, and the files a crash leaves.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rweb_runtime::cache::modules::{LAYOUT, ModuleStore, StoredModule};
use rweb_runtime::guest::{ModuleHash, VerifiedModule};

/// A directory of its own under the system's temporary directory, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rweb-module-store-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const A: &str = "http://a.test";
const B: &str = "http://b.test";
const MAX: usize = 1 << 20;

/// A verified module of `len` bytes, different for each `seed`.
fn module(seed: u8, len: usize) -> VerifiedModule {
    let bytes: Vec<u8> = (0..len).map(|i| seed.wrapping_add(i as u8)).collect();
    VerifiedModule::verify(ModuleHash::of(&bytes), bytes, MAX).unwrap()
}

fn found(read: StoredModule) -> VerifiedModule {
    match read {
        StoredModule::Found(m) => m,
        other => panic!("not found: {other:?}"),
    }
}

/// Sets the modification time of `path` to `secs` after the epoch.
fn age(path: &Path, secs: u64) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn a_module_kept_is_read_back_by_its_hash_in_its_own_origin_only() {
    let dir = TempDir::new("read");
    let m = module(1, 1000);
    let mut store = ModuleStore::open(dir.path(), MAX).unwrap();
    assert!(store.dir().starts_with(dir.path().join(LAYOUT)));
    store.put(A, &m);
    let path = store.path_of(A, &m.hash());
    assert_eq!(fs::read(&path).unwrap(), m.bytes().as_ref());
    // The partition does not show the origin.
    assert!(!path.to_string_lossy().contains("a.test"));

    // Another store over the directory (a new process) reads it back.
    let mut again = ModuleStore::open(dir.path(), MAX).unwrap();
    let read = found(again.read(A, m.hash(), 1000));
    assert_eq!(read.bytes(), m.bytes());
    // Another origin never reads it.
    assert!(matches!(
        again.read(B, m.hash(), 1000),
        StoredModule::Missing
    ));
    // Nor does another hash.
    assert!(matches!(
        again.read(A, module(2, 10).hash(), 1000),
        StoredModule::Missing
    ));
}

#[test]
fn a_file_that_fails_the_fetchs_check_is_removed_and_a_miss() {
    let dir = TempDir::new("hostile");
    let mut store = ModuleStore::open(dir.path(), MAX).unwrap();

    // Corrupt: one byte changed.
    let corrupt = module(3, 100);
    store.put(A, &corrupt);
    let path = store.path_of(A, &corrupt.hash());
    let mut bytes = fs::read(&path).unwrap();
    bytes[10] ^= 0xFF;
    fs::write(&path, bytes).unwrap();
    assert!(matches!(
        store.read(A, corrupt.hash(), 100),
        StoredModule::Discarded(ref why) if why.contains("hash")
    ));
    assert!(!path.exists());

    // Truncated.
    let truncated = module(4, 100);
    store.put(A, &truncated);
    let path = store.path_of(A, &truncated.hash());
    fs::write(&path, &truncated.bytes()[..50]).unwrap();
    assert!(matches!(
        store.read(A, truncated.hash(), 100),
        StoredModule::Discarded(_)
    ));
    assert!(!path.exists());

    // Larger than the caller takes (the announced size): never read.
    let large = module(5, 100);
    store.put(A, &large);
    let path = store.path_of(A, &large.hash());
    assert!(matches!(
        store.read(A, large.hash(), 99),
        StoredModule::Discarded(ref why) if why.contains("100 bytes")
    ));
    assert!(!path.exists());

    // A directory where the file belongs: a miss, left alone.
    let dir_module = module(6, 100);
    let path = store.path_of(A, &dir_module.hash());
    fs::create_dir_all(&path).unwrap();
    assert!(matches!(
        store.read(A, dir_module.hash(), 100),
        StoredModule::Missing
    ));
    assert!(path.is_dir());
}

#[test]
fn the_bound_drops_the_least_recently_used_first_and_a_read_is_a_use() {
    let dir = TempDir::new("bound");
    // Room for three modules of 1000 bytes.
    let mut store = ModuleStore::open(dir.path(), 3000).unwrap();
    let (a, b, c, d) = (
        module(10, 1000),
        module(11, 1000),
        module(12, 1000),
        module(13, 1000),
    );
    store.put(A, &a);
    store.put(B, &b);
    store.put(A, &c);
    assert_eq!(store.total_bytes(), 3000);
    age(&store.path_of(A, &a.hash()), 1000);
    age(&store.path_of(B, &b.hash()), 2000);
    age(&store.path_of(A, &c.hash()), 3000);
    // Reading `a` makes it the most recently used: `b` (another origin's) is the oldest now.
    found(store.read(A, a.hash(), 1000));
    store.put(A, &d);
    assert_eq!(store.total_bytes(), 3000);
    assert!(!store.path_of(B, &b.hash()).exists());
    for m in [&a, &c, &d] {
        assert!(store.path_of(A, &m.hash()).exists());
    }
    // B's partition, now empty, is gone too.
    assert!(!store.path_of(B, &b.hash()).parent().unwrap().exists());

    // A module larger than the bound alone is not kept, and drops nothing.
    let huge = module(14, 3001);
    store.put(A, &huge);
    assert!(!store.path_of(A, &huge.hash()).exists());
    assert_eq!(store.total_bytes(), 3000);
}

#[test]
fn a_crashs_temporary_files_go_and_other_files_stay() {
    let dir = TempDir::new("temp");
    let mut store = ModuleStore::open(dir.path(), 1000).unwrap();
    let m = module(20, 500);
    store.put(A, &m);
    let partition = store.path_of(A, &m.hash()).parent().unwrap().to_path_buf();
    let stale = partition.join(".tmp-1-1");
    let fresh = partition.join(".tmp-1-2");
    let other = partition.join("notes.txt");
    for f in [&stale, &fresh, &other] {
        fs::write(f, vec![0u8; 800]).unwrap();
    }
    age(&stale, 1000);
    // A write lists the store: the stale temporary file goes, the fresh one (another process's
    // write in progress) stays, and neither counts; nor does a file the store did not write.
    store.put(A, &module(21, 400));
    assert!(!stale.exists());
    assert!(fresh.exists());
    assert!(other.exists());
    assert_eq!(store.total_bytes(), 900);
}

#[test]
fn what_is_held_is_listed_per_origin_newest_first_by_name_only() {
    let dir = TempDir::new("held");
    let mut store = ModuleStore::open(dir.path(), MAX).unwrap();
    assert!(store.held(A, 16).is_empty(), "nothing kept, no partition");
    let (a, b, c) = (module(20, 100), module(21, 100), module(22, 100));
    store.put(A, &a);
    store.put(A, &b);
    store.put(B, &c);
    age(&store.path_of(A, &a.hash()), 2000);
    age(&store.path_of(A, &b.hash()), 1000);
    assert_eq!(store.held(A, 16), vec![a.hash(), b.hash()]);
    assert_eq!(store.held(A, 1), vec![a.hash()], "at most as many as asked");
    assert_eq!(store.held(B, 16), vec![c.hash()], "each origin its own");
    // Names that are not the store's own (temporary files, other names, upper case, a
    // directory) are not listed.
    let partition = store.path_of(A, &a.hash()).parent().unwrap().to_path_buf();
    fs::write(partition.join(".tmp-1"), b"x").unwrap();
    fs::write(partition.join("notes"), b"x").unwrap();
    fs::write(partition.join(c.hash().to_string().to_uppercase()), b"x").unwrap();
    fs::create_dir(partition.join(module(23, 1).hash().to_string())).unwrap();
    assert_eq!(store.held(A, 16), vec![a.hash(), b.hash()]);
    // Listed by name only: a file that is corrupt is listed, and a read then removes it.
    fs::write(store.path_of(A, &b.hash()), b"corrupt").unwrap();
    assert!(store.held(A, 16).contains(&b.hash()));
    assert!(matches!(
        store.read(A, b.hash(), 100),
        StoredModule::Discarded(_)
    ));
    assert_eq!(store.held(A, 16), vec![a.hash()]);
}
