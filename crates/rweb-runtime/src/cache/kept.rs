//! The guest modules a runtime holds, per origin: in memory, and on disk where it keeps them
//! ([`super::modules::ModuleStore`]).
//!
//! Only verified bytes get in ([`VerifiedModule`]): a module fetched from its address, read
//! back from disk, or carried in a page's stream, each after the check a fetch makes. Memory
//! holds the most recently used modules up to [`MAX_MEMORY_MODULES`] and
//! [`MAX_MEMORY_BYTES`], least recently used out first; the disk store has its own bound.
//!
//! What it holds for an origin is what a page request of that origin lists
//! (`X-Rweb-Guests`, [`HeldGuests`]): memory's first, then the disk's, each most recently used
//! first, at most [`HeldGuests::MAX_MODULES`]. A server leaves the bytes of a listed module out
//! of the page's stream; a listed module that is then not found (the disk's file failed its
//! check, or was removed by another process) is fetched from its address, as without the list.

use std::collections::VecDeque;

use rweb_protocol::http::HeldGuests;

use crate::guest::{ModuleFrom, ModuleHash, VerifiedModule};

/// The most modules memory holds, of every origin together.
pub const MAX_MEMORY_MODULES: usize = 16;

/// The most bytes memory holds, of every origin together: 32 MiB.
pub const MAX_MEMORY_BYTES: usize = 32 * 1024 * 1024;

/// The guest modules a runtime holds. See the module documentation.
#[derive(Debug, Default)]
pub struct ModuleKeep {
    /// Most recently used last.
    memory: VecDeque<(String, VerifiedModule)>,
    #[cfg(not(target_arch = "wasm32"))]
    disk: Option<super::modules::ModuleStore>,
}

impl ModuleKeep {
    /// Holding nothing, in memory only.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, keeping modules on disk in `store` too.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_disk(&mut self, store: Option<super::modules::ModuleStore>) {
        self.disk = store;
    }

    /// The disk store, if modules are kept on disk.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn disk(&self) -> Option<&super::modules::ModuleStore> {
        self.disk.as_ref()
    }

    /// The module `hash` of `origin`, if it is held with at most `max_bytes` bytes, and where
    /// it was: memory first, then disk (whose file passes the fetch's check, or is removed).
    /// A module found is the most recently used, and one read from disk is held in memory
    /// too.
    pub fn get(
        &mut self,
        origin: &str,
        hash: ModuleHash,
        max_bytes: usize,
    ) -> Option<(VerifiedModule, ModuleFrom)> {
        if let Some(i) = self
            .memory
            .iter()
            .position(|(o, m)| o == origin && m.hash() == hash)
        {
            let entry = self.memory.remove(i)?;
            let module = entry.1.clone();
            self.memory.push_back(entry);
            if module.bytes().len() <= max_bytes {
                return Some((module, ModuleFrom::Memory));
            }
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = &mut self.disk
            && let super::modules::StoredModule::Found(module) = store.read(origin, hash, max_bytes)
        {
            self.remember(origin, &module);
            return Some((module, ModuleFrom::Disk));
        }
        None
    }

    /// Holds `module` of `origin` as the most recently used: in memory, and on disk where
    /// modules are kept there.
    pub fn keep(&mut self, origin: &str, module: &VerifiedModule) {
        self.remember(origin, module);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = &mut self.disk {
            store.put(origin, module);
        }
    }

    /// What a page request of `origin` lists: see the module documentation.
    pub fn held(&self, origin: &str) -> HeldGuests {
        let mut held = HeldGuests::new();
        for (_, module) in self.memory.iter().rev().filter(|(o, _)| o == origin) {
            held.push(&module.hash().0);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(store) = &self.disk
            && held.len() < HeldGuests::MAX_MODULES
        {
            for hash in store.held(origin, HeldGuests::MAX_MODULES) {
                held.push(&hash.0);
            }
        }
        held
    }

    /// How many modules memory holds, and their bytes.
    pub fn in_memory(&self) -> (usize, usize) {
        (self.memory.len(), self.memory_bytes())
    }

    fn memory_bytes(&self) -> usize {
        self.memory.iter().map(|(_, m)| m.bytes().len()).sum()
    }

    /// Holds `module` in memory as the most recently used, then lets the least recently used
    /// go until memory fits its bounds. A module larger than the byte bound alone is not held.
    fn remember(&mut self, origin: &str, module: &VerifiedModule) {
        self.memory
            .retain(|(o, m)| !(o == origin && m.hash() == module.hash()));
        if module.bytes().len() > MAX_MEMORY_BYTES {
            return;
        }
        self.memory.push_back((origin.to_owned(), module.clone()));
        while self.memory.len() > MAX_MEMORY_MODULES || self.memory_bytes() > MAX_MEMORY_BYTES {
            self.memory.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(n: u8, len: usize) -> VerifiedModule {
        let bytes = vec![n; len];
        VerifiedModule::verify(ModuleHash::of(&bytes), bytes, usize::MAX).unwrap()
    }

    #[test]
    fn memory_holds_per_origin_lists_newest_first_and_lets_the_oldest_go() {
        let mut keep = ModuleKeep::new();
        let (a, b) = (module(1, 10), module(2, 10));
        assert!(keep.get("https://a", a.hash(), 100).is_none());
        keep.keep("https://a", &a);
        keep.keep("https://a", &b);
        // Another origin's module is not this one's.
        assert!(keep.get("https://b", a.hash(), 100).is_none());
        assert!(keep.held("https://b").is_empty());
        let held = keep.held("https://a");
        assert_eq!(
            held.to_header(),
            {
                let mut h = HeldGuests::new();
                h.push(&b.hash().0);
                h.push(&a.hash().0);
                h
            }
            .to_header()
        );
        let (got, from) = keep.get("https://a", a.hash(), 100).unwrap();
        assert_eq!((got.hash(), from), (a.hash(), ModuleFrom::Memory));
        // Over the caller's bound: not handed out.
        assert!(keep.get("https://a", a.hash(), 5).is_none());

        for n in 0..MAX_MEMORY_MODULES as u8 {
            keep.keep("https://a", &module(10 + n, 4));
        }
        assert_eq!(keep.in_memory().0, MAX_MEMORY_MODULES);
        assert!(
            keep.get("https://a", a.hash(), 100).is_none(),
            "the oldest went"
        );
        assert_eq!(keep.held("https://a").len(), HeldGuests::MAX_MODULES);
    }
}
