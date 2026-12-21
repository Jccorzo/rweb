//! The symbol cache: item sources by hash, verified before they get in.
//!
//! Every item a page's modules are made of is addressed by the BLAKE3 hash of its source
//! ([`SymbolHash`]). The cache keeps verified sources within a byte budget, evicts the least
//! recently used unpinned item when an insert goes over it, and builds the cache digest a page
//! request carries from what it holds. [`SymbolCache::insert`] is the only way in: it checks the
//! hash against the source first, so a wrong hash from the network or from a persisted store
//! never gets into the cache, and never into the digest.
//!
//! The cache decides eviction alone, in memory. A [`CacheStore`] only keeps what that decision
//! needs across runs: the items, and the order they were last used in ([`CacheStore::touch`] on
//! every use). A cache over a store loads the items least recently used first, so its order in
//! memory is the order on the store, and trims back to its budget as it loads; whatever it
//! evicts, then or later, it removes from the store. [`disk::DiskStore`] keeps items on disk.
//!
//! [`modules::ModuleStore`] keeps guest module bytes on disk beside them, by hash, and
//! [`kept::ModuleKeep`] holds the modules a runtime has, in memory and over that store.

#[cfg(not(target_arch = "wasm32"))]
pub mod disk;
pub mod kept;
#[cfg(not(target_arch = "wasm32"))]
pub mod modules;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;

use rweb_protocol::{CacheDigest, SymbolHash};

/// Where a cache keeps its items between runs. The runtime treats what a store returns as
/// untrusted: every item is verified again on load. A store never decides what to keep: the
/// cache tells it what to [`put`](CacheStore::put) and what to [`remove`](CacheStore::remove).
pub trait CacheStore {
    /// The hashes of every item the store holds, least recently used first (by
    /// [`CacheStore::touch`] and [`CacheStore::put`]); a store that keeps no order may list
    /// them in any order.
    fn list(&mut self) -> Vec<SymbolHash>;
    /// The source kept under `hash`.
    fn read(&mut self, hash: &SymbolHash) -> StoreRead;
    /// Keeps `source` under `hash` (already verified), as the most recently used item.
    fn put(&mut self, hash: SymbolHash, source: &str);
    /// Forgets `hash`.
    fn remove(&mut self, hash: &SymbolHash);
    /// Records that `hash` (whose verified source is `source`) was just used, so a later
    /// [`CacheStore::list`] puts it last. A store that lost the item keeps it again. The
    /// default does nothing: a store without an order.
    fn touch(&mut self, hash: &SymbolHash, source: &str) {
        let _ = (hash, source);
    }
}

/// What [`CacheStore::read`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreRead {
    /// The source kept under the hash (the cache verifies it again).
    Found(String),
    /// Nothing is kept under the hash (any more).
    Missing,
    /// What was kept failed the store's own checks and was dropped.
    Discarded,
}

/// A [`CacheStore`] in memory: what a tab's cache survives is the store value's life. It keeps
/// no order of use: [`CacheStore::list`] is in hash order.
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    items: BTreeMap<SymbolHash, String>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many items it holds.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether it holds no item.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Puts `source` under `hash` without any check: for tests of what the cache does with a
    /// store that lies.
    pub fn put_unchecked(&mut self, hash: SymbolHash, source: impl Into<String>) {
        self.items.insert(hash, source.into());
    }
}

impl CacheStore for MemoryStore {
    fn list(&mut self) -> Vec<SymbolHash> {
        self.items.keys().copied().collect()
    }

    fn read(&mut self, hash: &SymbolHash) -> StoreRead {
        match self.items.get(hash) {
            Some(source) => StoreRead::Found(source.clone()),
            None => StoreRead::Missing,
        }
    }

    fn put(&mut self, hash: SymbolHash, source: &str) {
        self.items.insert(hash, source.to_owned());
    }

    fn remove(&mut self, hash: &SymbolHash) {
        self.items.remove(hash);
    }
}

/// Makes the store of an origin's cache: given the origin, a store, or why there is none (the
/// runtime then keeps that origin's cache in memory and shows the reason). See
/// [`Runtime::with_cache_stores`](crate::Runtime::with_cache_stores).
pub type StoreFactory = Box<dyn Fn(&str) -> Result<Box<dyn CacheStore>, String>>;

/// Where the code items of one navigation came from, counted once per distinct item: the
/// numbers a developer tool shows for a load.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Items the origin's cache already held.
    pub hits: usize,
    /// Items the page stream bundled.
    pub bundled: usize,
    /// Items fetched one by one from the symbol endpoint.
    pub fetched: usize,
    /// Source bytes of the items the cache held (what the network did not carry).
    pub hit_bytes: usize,
}

impl CacheStats {
    /// Items that came over the network: bundled or fetched.
    pub fn misses(&self) -> usize {
        self.bundled + self.fetched
    }
}

/// Why an item was not cached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheError {
    /// The source does not hash to the hash it came with.
    HashMismatch {
        /// The hash it was offered under.
        claimed: SymbolHash,
    },
    /// The item alone is larger than the cache's whole budget.
    TooLarge {
        /// The item's hash.
        hash: SymbolHash,
        /// Its size in bytes.
        bytes: usize,
    },
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashMismatch { claimed } => {
                write!(f, "the source sent for item {claimed} does not hash to it")
            }
            Self::TooLarge { hash, bytes } => {
                write!(
                    f,
                    "item {hash} ({bytes} bytes) is larger than the cache budget"
                )
            }
        }
    }
}

impl std::error::Error for CacheError {}

struct Entry {
    source: Rc<str>,
    last_use: u64,
    pins: u32,
}

/// Verified item sources within a byte budget. See the module documentation.
pub struct SymbolCache {
    entries: HashMap<SymbolHash, Entry>,
    bytes: usize,
    budget: usize,
    tick: u64,
    store: Box<dyn CacheStore>,
    rejected_on_load: usize,
}

impl fmt::Debug for SymbolCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SymbolCache")
            .field("items", &self.entries.len())
            .field("bytes", &self.bytes)
            .field("budget", &self.budget)
            .finish()
    }
}

impl SymbolCache {
    /// An empty cache of `budget` bytes, kept in memory only.
    pub fn new(budget: usize) -> Self {
        Self::with_store(budget, Box::new(MemoryStore::new()))
    }

    /// A cache of `budget` bytes over `store`, loaded from it least recently used first, one
    /// item at a time. Items whose source does not hash to their hash are dropped from the
    /// store; items past the budget are evicted (and removed from the store) as the load goes,
    /// least recently used first, by the same decision as every later eviction.
    pub fn with_store(budget: usize, mut store: Box<dyn CacheStore>) -> Self {
        let order = store.list();
        let mut cache = Self {
            entries: HashMap::new(),
            bytes: 0,
            budget,
            tick: 0,
            store,
            rejected_on_load: 0,
        };
        for hash in order {
            match cache.store.read(&hash) {
                StoreRead::Found(source) => {
                    // Already on the store: not written again.
                    if cache.admit(hash, &source, false).is_err() {
                        cache.store.remove(&hash);
                        cache.rejected_on_load += 1;
                    }
                }
                StoreRead::Missing => {}
                StoreRead::Discarded => cache.rejected_on_load += 1,
            }
        }
        cache
    }

    /// How many stored items failed verification (the store's or the cache's) when the cache
    /// was loaded.
    pub fn rejected_on_load(&self) -> usize {
        self.rejected_on_load
    }

    /// The only way in: caches `source` under `hash` after checking that `source` hashes to
    /// it, evicting least recently used unpinned items to stay within the budget. Returns
    /// whether the item is new.
    pub fn insert(&mut self, hash: SymbolHash, source: &str) -> Result<bool, CacheError> {
        self.admit(hash, source, true)
    }

    /// [`SymbolCache::insert`], writing a new item to the store only if `persist`.
    fn admit(&mut self, hash: SymbolHash, source: &str, persist: bool) -> Result<bool, CacheError> {
        if !hash.verifies(source.as_bytes()) {
            return Err(CacheError::HashMismatch { claimed: hash });
        }
        self.tick += 1;
        if let Some(e) = self.entries.get_mut(&hash) {
            e.last_use = self.tick;
            self.store.touch(&hash, &e.source);
            return Ok(false);
        }
        if source.len() > self.budget {
            return Err(CacheError::TooLarge {
                hash,
                bytes: source.len(),
            });
        }
        self.bytes += source.len();
        self.entries.insert(
            hash,
            Entry {
                source: Rc::from(source),
                last_use: self.tick,
                pins: 0,
            },
        );
        if persist {
            self.store.put(hash, source);
        }
        self.evict_to(self.budget);
        Ok(true)
    }

    /// The source of `hash`, marking it used (in memory and on the store).
    pub fn get(&mut self, hash: &SymbolHash) -> Option<Rc<str>> {
        self.tick += 1;
        let e = self.entries.get_mut(hash)?;
        e.last_use = self.tick;
        self.store.touch(hash, &e.source);
        Some(e.source.clone())
    }

    /// Whether the cache holds `hash`.
    pub fn contains(&self, hash: &SymbolHash) -> bool {
        self.entries.contains_key(hash)
    }

    /// Keeps `hashes` from eviction until as many [`SymbolCache::unpin`] calls: the items of a
    /// page that is live.
    pub fn pin(&mut self, hashes: &[SymbolHash]) {
        for h in hashes {
            if let Some(e) = self.entries.get_mut(h) {
                e.pins += 1;
            }
        }
    }

    /// Undoes one [`SymbolCache::pin`] of `hashes`.
    pub fn unpin(&mut self, hashes: &[SymbolHash]) {
        for h in hashes {
            if let Some(e) = self.entries.get_mut(h) {
                e.pins = e.pins.saturating_sub(1);
            }
        }
    }

    /// Evicts least recently used unpinned items until at most `target` bytes remain (or only
    /// pinned items do). Returns the bytes freed.
    pub fn evict_to(&mut self, target: usize) -> usize {
        let before = self.bytes;
        if self.bytes <= target {
            return 0;
        }
        let mut order: Vec<(u64, SymbolHash)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.pins == 0)
            .map(|(h, e)| (e.last_use, *h))
            .collect();
        order.sort_unstable();
        for (_, hash) in order {
            if self.bytes <= target {
                break;
            }
            if let Some(e) = self.entries.remove(&hash) {
                self.bytes -= e.source.len();
                self.store.remove(&hash);
            }
        }
        before - self.bytes
    }

    /// Bytes of item sources held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The byte budget.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// How many items are held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no item is held.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The cache digest of what the cache holds: most recently used items first, until the
    /// filter is full (items left out are only sent again, never wrongly skipped).
    pub fn digest(&self) -> CacheDigest {
        let mut order: Vec<(u64, &SymbolHash)> =
            self.entries.iter().map(|(h, e)| (e.last_use, h)).collect();
        order.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        let mut digest = CacheDigest::new();
        for (_, hash) in order {
            if digest.insert(hash).is_err() {
                break;
            }
        }
        digest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str) -> (SymbolHash, String) {
        (SymbolHash::of(text.as_bytes()), text.to_owned())
    }

    #[test]
    fn a_wrong_hash_never_gets_in() {
        let mut cache = SymbolCache::new(1024);
        let (h, _) = item("fn a() {}");
        let err = cache.insert(h, "fn b() {}").unwrap_err();
        assert_eq!(err, CacheError::HashMismatch { claimed: h });
        assert!(!cache.contains(&h));
        assert!(!cache.digest().contains(&h));
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn eviction_drops_the_least_recently_used_unpinned_item() {
        let (a, sa) = item("fn a() { 1 }");
        let (b, sb) = item("fn b() { 2 }");
        let (c, sc) = item("fn c() { 3 }");
        let mut cache = SymbolCache::new(sa.len() + sb.len());
        cache.insert(a, &sa).unwrap();
        cache.insert(b, &sb).unwrap();
        cache.get(&a);
        cache.insert(c, &sc).unwrap();
        assert!(cache.contains(&a));
        assert!(!cache.contains(&b), "b was used least recently");
        assert!(cache.contains(&c));

        cache.pin(&[a]);
        cache.insert(b, &sb).unwrap();
        assert!(cache.contains(&a), "a is pinned");
        assert!(!cache.contains(&c));
        cache.unpin(&[a]);
        assert_eq!(cache.evict_to(0), sa.len() + sb.len());
        assert!(cache.is_empty());
    }

    #[test]
    fn a_lying_store_is_verified_on_load() {
        let (a, sa) = item("fn a() {}");
        let (b, _) = item("fn b() {}");
        let mut store = MemoryStore::new();
        store.put_unchecked(a, sa.clone());
        store.put_unchecked(b, "fn evil() {}");
        let cache = SymbolCache::with_store(1024, Box::new(store));
        assert!(cache.contains(&a));
        assert!(!cache.contains(&b));
        assert_eq!(cache.rejected_on_load(), 1);
    }

    #[test]
    fn the_digest_is_built_from_the_contents() {
        let mut cache = SymbolCache::new(1 << 20);
        let items: Vec<_> = (0..10).map(|i| item(&format!("fn f{i}() {{}}"))).collect();
        for (h, s) in &items {
            cache.insert(*h, s).unwrap();
        }
        let digest = cache.digest();
        assert!(items.iter().all(|(h, _)| digest.contains(h)));
        assert_eq!(digest.len(), 10);
    }

    /// A store that lists its items in a given order and records what the cache asks of it.
    struct Recording {
        items: Vec<(SymbolHash, String)>,
        log: Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl CacheStore for Recording {
        fn list(&mut self) -> Vec<SymbolHash> {
            self.items.iter().map(|(h, _)| *h).collect()
        }
        fn read(&mut self, hash: &SymbolHash) -> StoreRead {
            match self.items.iter().find(|(h, _)| h == hash) {
                Some((_, s)) => StoreRead::Found(s.clone()),
                None => StoreRead::Missing,
            }
        }
        fn put(&mut self, hash: SymbolHash, source: &str) {
            self.log.borrow_mut().push(format!("put {source}"));
            self.items.push((hash, source.to_owned()));
        }
        fn remove(&mut self, hash: &SymbolHash) {
            let source = self.read(hash);
            self.log.borrow_mut().push(format!("remove {source:?}"));
            self.items.retain(|(h, _)| h != hash);
        }
        fn touch(&mut self, _hash: &SymbolHash, source: &str) {
            self.log.borrow_mut().push(format!("touch {source}"));
        }
    }

    #[test]
    fn the_store_keeps_the_order_and_the_cache_decides() {
        let (a, sa) = item("fn a() { 1 }");
        let (b, sb) = item("fn b() { 2 }");
        let (c, sc) = item("fn c() { 3 }");
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        // Listed least recently used first: b, then a.
        let store = Recording {
            items: vec![(b, sb.clone()), (a, sa.clone())],
            log: log.clone(),
        };
        let mut cache = SymbolCache::with_store(sa.len() + sb.len(), Box::new(store));
        assert!(log.borrow().is_empty(), "loading writes nothing back");
        cache.get(&a);
        cache.insert(a, &sa).unwrap();
        cache.insert(c, &sc).unwrap();
        // b was listed first and not used since: it goes.
        assert!(!cache.contains(&b));
        assert_eq!(
            *log.borrow(),
            vec![
                "touch fn a() { 1 }".to_owned(),
                "touch fn a() { 1 }".to_owned(),
                "put fn c() { 3 }".to_owned(),
                format!("remove {:?}", StoreRead::Found(sb.clone())),
            ]
        );
    }

    #[test]
    fn an_item_larger_than_the_budget_is_refused() {
        let (a, sa) = item("fn a() { 12345678 }");
        let mut cache = SymbolCache::new(4);
        assert!(matches!(
            cache.insert(a, &sa),
            Err(CacheError::TooLarge { .. })
        ));
        assert!(cache.is_empty());
    }
}
