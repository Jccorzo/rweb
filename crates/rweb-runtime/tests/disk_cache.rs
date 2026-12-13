//! The symbol cache on disk: restarts, hostile files, the order of use, the budget, two
//! processes sharing a directory, partitions, and the runtime's cache directory.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rweb_protocol::{CacheDigest, SymbolHash, http};
use rweb_runtime::cache::disk::{DiskStore, LAYOUT};
use rweb_runtime::cache::{CacheStore, StoreRead, SymbolCache};
use rweb_runtime::{CachePersistence, DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

/// A directory of its own under the system's temporary directory, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rweb-disk-cache-{name}-{}-{}",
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

const ORIGIN_B: &str = "http://other.test";

fn item(text: &str) -> (SymbolHash, String) {
    (SymbolHash::of(text.as_bytes()), text.to_owned())
}

/// Items of equal length, so budgets can be counted in items.
fn items(n: usize) -> Vec<(SymbolHash, String)> {
    (0..n)
        .map(|i| item(&format!("fn f{i:03}() {{}}")))
        .collect()
}

fn store(root: &Path, origin: &str) -> DiskStore {
    DiskStore::open(root, origin).unwrap()
}

fn cache(root: &Path, origin: &str, budget: usize) -> SymbolCache {
    SymbolCache::with_store(budget, Box::new(store(root, origin)))
}

/// The item files of a partition, by hash.
fn files(root: &Path, origin: &str) -> Vec<SymbolHash> {
    let mut s = store(root, origin);
    let mut v = s.list();
    v.sort();
    v
}

#[test]
fn items_survive_a_restart() {
    let dir = TempDir::new("restart");
    let all = items(3);
    {
        let mut c = cache(dir.path(), ORIGIN, 1 << 20);
        for (h, s) in &all {
            assert_eq!(c.insert(*h, s), Ok(true));
        }
    }
    let s = store(dir.path(), ORIGIN);
    // The layout: <root>/v1/<partition>/<hh>/<hash>, holding exactly the source.
    let (h0, s0) = &all[0];
    let hex = h0.to_string();
    let expected = dir
        .path()
        .join(LAYOUT)
        .join(DiskStore::partition_name(ORIGIN))
        .join(&hex[..2])
        .join(&hex);
    assert_eq!(s.path_of(h0), expected);
    assert_eq!(fs::read_to_string(&expected).unwrap(), *s0);

    let c = cache(dir.path(), ORIGIN, 1 << 20);
    assert_eq!(c.len(), 3);
    assert_eq!(c.rejected_on_load(), 0);
    let digest = c.digest();
    for (h, _) in &all {
        assert!(c.contains(h));
        assert!(digest.contains(h));
    }
}

#[test]
fn hostile_files_are_misses_and_never_panic() {
    let dir = TempDir::new("hostile");
    let paths = store(dir.path(), ORIGIN);
    let part = paths.dir().to_owned();
    let write = |hash: &SymbolHash, bytes: &[u8]| {
        let path = paths.path_of(hash);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    };

    let (good, good_src) = item("fn good() {}");
    write(&good, good_src.as_bytes());
    // Corrupt: the right length, other bytes.
    let (corrupt, corrupt_src) = item("fn corrupt() {}");
    let corrupt_path = write(&corrupt, corrupt_src.replace('c', "x").as_bytes());
    // Truncated: a prefix of the source.
    let (truncated, truncated_src) = item("fn truncated() { 1 + 2 }");
    let truncated_path = write(&truncated, &truncated_src.as_bytes()[..10]);
    // Misnamed: another item's source under this name.
    let (misnamed, _) = item("fn misnamed() {}");
    let misnamed_path = write(&misnamed, b"fn other() {}");
    // Not UTF-8, though the name is its hash.
    let bad_utf8: &[u8] = &[0x66, 0x6e, 0xff, 0xfe];
    let non_utf8 = SymbolHash::of(bad_utf8);
    let non_utf8_path = write(&non_utf8, bad_utf8);
    // Huge: far over the item limit (sparse, so it takes no space).
    let (huge, _) = item("fn huge() {}");
    let huge_path = write(&huge, b"");
    fs::File::options()
        .write(true)
        .open(&huge_path)
        .unwrap()
        .set_len(8 << 30)
        .unwrap();
    // A directory where a file belongs.
    let (dir_item, dir_src) = item("fn directory() {}");
    let dir_path = paths.path_of(&dir_item);
    fs::create_dir_all(&dir_path).unwrap();
    // Unknown files: ignored and left alone.
    let unknown = [
        part.join("README"),
        part.join(&good.to_string()[..2]).join("notes.txt"),
        part.join("zz").join(good.to_string()),
        part.join("abc"),
    ];
    for path in &unknown {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, good_src.as_bytes()).unwrap();
    }
    // The item in another fan-out directory than its own: not an item.
    let wrong_fan_out = {
        let hex = corrupt.to_string();
        let other = if &hex[..2] == "00" { "01" } else { "00" };
        part.join(other).join(hex)
    };
    fs::create_dir_all(wrong_fan_out.parent().unwrap()).unwrap();
    fs::write(&wrong_fan_out, corrupt_src.as_bytes()).unwrap();

    let mut c = cache(dir.path(), ORIGIN, 1 << 20);
    assert_eq!(c.len(), 1, "only the good item loads");
    assert!(c.contains(&good));
    assert_eq!(c.rejected_on_load(), 5);
    for path in [
        &corrupt_path,
        &truncated_path,
        &misnamed_path,
        &non_utf8_path,
        &huge_path,
    ] {
        assert!(!path.exists(), "{} was not removed", path.display());
    }
    assert!(dir_path.is_dir(), "a directory is left alone");
    for path in unknown.iter().chain([&wrong_fan_out]) {
        assert!(path.exists(), "{} was touched", path.display());
    }
    // The directory in the way keeps the item in memory only.
    assert_eq!(c.insert(dir_item, &dir_src), Ok(true));
    assert!(c.get(&dir_item).is_some());

    // Each read alone, through the store.
    let mut s = store(dir.path(), ORIGIN);
    assert_eq!(s.read(&dir_item), StoreRead::Missing);
    assert_eq!(s.read(&corrupt), StoreRead::Missing, "removed above");
    write(&corrupt, b"fn tampered() {}");
    assert_eq!(s.read(&corrupt), StoreRead::Discarded);
    assert_eq!(s.read(&good), StoreRead::Found(good_src.clone()));
}

#[test]
fn a_missing_partition_is_empty_and_made_again() {
    let dir = TempDir::new("missing");
    let mut s = store(dir.path(), ORIGIN);
    fs::remove_dir_all(dir.path().join(LAYOUT)).unwrap();
    let (a, sa) = item("fn a() {}");
    assert!(s.list().is_empty());
    assert_eq!(s.read(&a), StoreRead::Missing);
    s.remove(&a);
    s.touch(&a, &sa);
    assert_eq!(
        s.read(&a),
        StoreRead::Found(sa.clone()),
        "touch keeps it again"
    );
    fs::remove_dir_all(dir.path().join(LAYOUT)).unwrap();
    s.put(a, &sa);
    assert_eq!(s.read(&a), StoreRead::Found(sa));

    // A root that cannot be a directory: the store cannot open.
    let file = dir.path().join("a-file");
    fs::write(&file, b"").unwrap();
    assert!(DiskStore::open(&file, ORIGIN).is_err());
}

#[test]
fn the_order_of_use_survives_a_restart_and_eviction_removes_files() {
    let dir = TempDir::new("order");
    let all = items(4);
    let one = all[0].1.len();
    let [(a, sa), (b, sb), (c, sc), (d, sd)] = <[_; 4]>::try_from(all).unwrap();
    {
        let mut cache = cache(dir.path(), ORIGIN, 3 * one);
        cache.insert(a, &sa).unwrap();
        cache.insert(b, &sb).unwrap();
        cache.insert(c, &sc).unwrap();
        cache.get(&a);
        // Least recently used first: b, c, a.
        assert_eq!(store(dir.path(), ORIGIN).list(), vec![b, c, a]);
    }
    // A smaller budget: the load evicts the least recently used item, and its file.
    {
        let mut cache = cache(dir.path(), ORIGIN, 2 * one);
        assert!(!cache.contains(&b));
        assert!(cache.contains(&c) && cache.contains(&a));
        assert_eq!(files(dir.path(), ORIGIN), sorted(&[c, a]));
        // Then c is the oldest.
        cache.insert(d, &sd).unwrap();
        assert!(!cache.contains(&c));
        assert_eq!(files(dir.path(), ORIGIN), sorted(&[a, d]));
        // Pinned items stay.
        cache.pin(&[a]);
        cache.insert(b, &sb).unwrap();
        assert!(cache.contains(&a) && !cache.contains(&d));
        assert_eq!(files(dir.path(), ORIGIN), sorted(&[a, b]));
        // What memory pressure trims goes from disk too.
        cache.unpin(&[a]);
        cache.evict_to(one);
        assert_eq!(files(dir.path(), ORIGIN), vec![b]);
    }
}

fn sorted(hashes: &[SymbolHash]) -> Vec<SymbolHash> {
    let mut v = hashes.to_vec();
    v.sort();
    v
}

#[test]
fn two_processes_share_a_partition() {
    let dir = TempDir::new("two");
    let all = items(4);
    let one = all[0].1.len();
    let (x, sx) = all[0].clone();
    let (y, sy) = all[1].clone();
    // Two caches over one partition, as two browser processes have.
    let mut first = cache(dir.path(), ORIGIN, 2 * one);
    let mut second = cache(dir.path(), ORIGIN, 2 * one);

    // Both write the same item: one file, intact.
    first.insert(x, &sx).unwrap();
    second.insert(x, &sx).unwrap();
    assert_eq!(files(dir.path(), ORIGIN), vec![x]);
    assert_eq!(
        store(dir.path(), ORIGIN).read(&x),
        StoreRead::Found(sx.clone())
    );

    // The second evicts it; the first still uses it, and its next use keeps it again.
    second.evict_to(0);
    assert!(files(dir.path(), ORIGIN).is_empty());
    assert!(first.get(&x).is_some());
    assert_eq!(files(dir.path(), ORIGIN), vec![x]);

    // A file another process removed is a miss when this one loads.
    let mut s = store(dir.path(), ORIGIN);
    let listed = s.list();
    first.evict_to(0);
    for h in listed {
        assert_eq!(s.read(&h), StoreRead::Missing);
    }

    // A write in progress (another process's fresh temporary file) is never read or removed;
    // one a crash left an hour ago is removed when the partition is listed.
    first.insert(y, &sy).unwrap();
    let fan_out = store(dir.path(), ORIGIN)
        .path_of(&y)
        .parent()
        .unwrap()
        .to_owned();
    let fresh = fan_out.join(".tmp-99999-0");
    let stale = fan_out.join(".tmp-99999-1");
    fs::write(&fresh, &sy.as_bytes()[..3]).unwrap();
    fs::write(&stale, &sy.as_bytes()[..3]).unwrap();
    fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    let c = cache(dir.path(), ORIGIN, 2 * one);
    assert_eq!(c.len(), 1);
    assert!(c.contains(&y));
    assert!(fresh.exists());
    assert!(!stale.exists());
}

#[test]
fn each_process_keeps_the_budget_and_the_next_start_trims_the_partition() {
    let dir = TempDir::new("budget");
    let all = items(4);
    let one = all[0].1.len();
    let mut first = cache(dir.path(), ORIGIN, 2 * one);
    let mut second = cache(dir.path(), ORIGIN, 2 * one);
    // Interleaved: first, second, first, second.
    first.insert(all[0].0, &all[0].1).unwrap();
    second.insert(all[1].0, &all[1].1).unwrap();
    first.insert(all[2].0, &all[2].1).unwrap();
    second.insert(all[3].0, &all[3].1).unwrap();
    assert_eq!(first.bytes(), 2 * one);
    assert_eq!(second.bytes(), 2 * one);
    // Together they left twice the budget on disk.
    assert_eq!(files(dir.path(), ORIGIN).len(), 4);
    drop((first, second));

    // The next start keeps the two most recently used and removes the rest.
    let next = cache(dir.path(), ORIGIN, 2 * one);
    assert_eq!(next.len(), 2);
    assert!(next.contains(&all[2].0) && next.contains(&all[3].0));
    assert_eq!(files(dir.path(), ORIGIN), sorted(&[all[2].0, all[3].0]));
}

#[test]
fn origins_are_partitioned() {
    let dir = TempDir::new("partition");
    let rt = Runtime::new(
        Rc::new(Server::default()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_cache_dir(dir.path());
    let (shared, shared_src) = item("fn shared() {}");
    let (only_b, only_b_src) = item("fn only_b() {}");
    {
        let b = rt.cache(ORIGIN_B);
        let mut b = b.borrow_mut();
        b.insert(shared, &shared_src).unwrap();
        b.insert(only_b, &only_b_src).unwrap();
    }
    let a = rt.cache(ORIGIN);
    // A's digest is built from A's items only, though B holds them.
    let digest = a.borrow().digest();
    assert!(!digest.contains(&shared) && !digest.contains(&only_b));
    assert!(a.borrow().is_empty());
    assert!(files(dir.path(), ORIGIN).is_empty());
    // A caches the shared item again, in its own partition.
    a.borrow_mut().insert(shared, &shared_src).unwrap();
    assert_eq!(files(dir.path(), ORIGIN), vec![shared]);
    assert_eq!(files(dir.path(), ORIGIN_B), sorted(&[shared, only_b]));

    // Partition names do not show the origin.
    let names: Vec<String> = fs::read_dir(dir.path().join(LAYOUT))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    for name in &names {
        assert_eq!(name.len(), 32);
        assert!(name.bytes().all(|b| b.is_ascii_hexdigit()));
        for text in ["app", "other", "test", "http"] {
            assert!(!name.contains(text), "{name} shows {text}");
        }
    }
    assert_ne!(
        DiskStore::partition_name(ORIGIN),
        DiskStore::partition_name(ORIGIN_B)
    );
    assert_eq!(
        rt.cache_persistence(ORIGIN),
        Some(CachePersistence::Persistent)
    );
}

const MODELS: &str = "\
pub struct Order { pub id: u64, pub customer: String }
// item
pub fn label(o: &Order) -> String {
    format!(\"Order #{} for {}\", o.id, o.customer)
}";

const PAGES: &str = "\
use crate::models::{Order, label};
use rweb::prelude::*;
// item
pub fn detail(order: &Order) -> Document {
    Document::new().title(label(order))
}";

#[derive(serde::Serialize)]
struct Order {
    id: u64,
    customer: String,
}

fn page_bytes(id: u64, cached: &[SymbolHash]) -> Vec<u8> {
    PageSpec::page(
        "/orders/{id}",
        ("pages", "detail"),
        &[("models", MODELS), ("pages", PAGES)],
    )
    .cached(cached)
    .props(
        postcard::to_allocvec(&Order {
            id,
            customer: "Ada".into(),
        })
        .unwrap(),
    )
    .encode()
    .all()
}

fn all_hashes() -> Vec<SymbolHash> {
    items_of(MODELS)
        .iter()
        .chain(&items_of(PAGES))
        .map(|i| hash_of(i))
        .collect()
}

fn shown_stats(t: &rweb_runtime::tree::TreeTab) -> rweb_runtime::CacheStats {
    let tab = t.handle().borrow();
    let id = tab.state().shown().expect("a page is shown");
    tab.page(id).unwrap().cache
}

#[test]
fn a_new_runtime_over_the_cache_dir_claims_the_items_and_gets_no_code() {
    let dir = TempDir::new("runtime");
    let hashes = all_hashes();

    // The first run: everything is bundled.
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&page_bytes(1, &[])));
    {
        let rt = Runtime::new(
            Rc::new(server.clone()),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        )
        .with_cache_dir(dir.path());
        let mut t = rt.open_tree_tab(ORIGIN).unwrap();
        run(t.handle().navigate("/orders/1"));
        t.render();
        assert_eq!(t.handle().state_name(), "ready");
        let stats = shown_stats(&t);
        assert_eq!(
            (stats.hits, stats.bundled, stats.fetched),
            (0, hashes.len(), 0)
        );
    }

    // The next run, as after a restart: the request claims every item, the stream bundles
    // none, and nothing is fetched.
    let server = Server::default();
    server.answer("/orders/2", Answer::frames(&page_bytes(2, &hashes)));
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_cache_dir(dir.path());
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/orders/2"));
    t.render();
    assert_eq!(
        t.handle().state_name(),
        "ready",
        "{:?}",
        t.handle().borrow().state()
    );
    let requests = server.requests.borrow();
    assert_eq!(requests.len(), 1, "no symbol fetches");
    let digest = CacheDigest::from_header(requests[0].header(http::HEADER_CACHE).unwrap()).unwrap();
    for h in &hashes {
        assert!(digest.contains(h), "the digest does not claim {h}");
    }
    let stats = shown_stats(&t);
    assert_eq!(stats.hits, hashes.len());
    assert_eq!(stats.misses(), 0);
    assert_eq!(
        stats.hit_bytes,
        items_of(MODELS)
            .iter()
            .chain(&items_of(PAGES))
            .map(String::len)
            .sum::<usize>()
    );
    assert_eq!(
        rt.cache_persistence(ORIGIN),
        Some(CachePersistence::Persistent)
    );
}

#[test]
fn an_unusable_cache_dir_falls_back_to_memory_with_a_reason() {
    let dir = TempDir::new("fallback");
    let file = dir.path().join("not-a-directory");
    fs::write(&file, b"").unwrap();
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&page_bytes(1, &[])));
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_cache_dir(&file);
    assert_eq!(rt.cache_persistence(ORIGIN), None, "made at first use");
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/orders/1"));
    t.render();
    assert_eq!(t.handle().state_name(), "ready");
    match rt.cache_persistence(ORIGIN) {
        Some(CachePersistence::Unavailable(reason)) => {
            assert!(reason.contains("not-a-directory"), "{reason}");
        }
        other => panic!("expected the reason, got {other:?}"),
    }
    assert_eq!(
        t.handle().borrow().cache().borrow().len(),
        all_hashes().len()
    );

    // Without a directory, memory; a cache the embedder set, supplied.
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    rt.cache(ORIGIN);
    assert_eq!(rt.cache_persistence(ORIGIN), Some(CachePersistence::Memory));
    rt.set_cache(ORIGIN_B, SymbolCache::new(1024));
    assert_eq!(
        rt.cache_persistence(ORIGIN_B),
        Some(CachePersistence::Supplied)
    );
}
