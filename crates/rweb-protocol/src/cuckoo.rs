//! The client's cache digest: a fixed 256-byte cuckoo filter of the item hashes it holds, sent
//! in the `X-Rweb-Cache` header so the server can leave those items out of the code it streams.
//!
//! # Layout
//!
//! 32 buckets of 4 slots, each slot a 16-bit fingerprint (0 = empty), stored bucket by bucket,
//! slot by slot, little-endian: 32 × 4 × 2 = 256 bytes. In a header the bytes are unpadded
//! base64url: exactly 342 characters.
//!
//! For an item hash `h` (32 BLAKE3 bytes, already uniformly distributed, so no further hashing
//! and no seed: client and server always agree):
//!
//! ```text
//! fp  = u16::from_le_bytes([h[0], h[1]]), or 1 if that is 0
//! i1  = h[2] & 31
//! i2  = i1 ^ alt(fp)            where alt(fp) = (fp as u32 * 0x9E37_79B1) >> 27  (wrapping)
//! ```
//!
//! An item is "contained" when `fp` is in bucket `i1` or bucket `i2`. Since `i2 ^ alt(fp) ==
//! i1`, an entry can always be moved to its other bucket knowing only its fingerprint, which is
//! what insertion does when both buckets are full (up to [`CacheDigest::MAX_KICKS`] moves, each
//! displacing slot `(fp + kick) % 4`, all deterministic). An insertion that cannot find room is
//! undone completely and reported as [`DigestFull`]; the filter is unchanged.
//!
//! # Errors in both directions
//!
//! There are no false negatives: an inserted item is always contained. There are false
//! positives: an item never inserted is contained when another item's fingerprint sits in one
//! of its two buckets. With `n` items in the 128 slots the rate is about `2 · (n / 32) / 65535`
//! (about 0.01% at 100 items, about 0.015% when full); `false_positive_rate` in this module's
//! tests measures it. The server therefore never trusts the digest alone: the route header
//! lists every item of every module, and a client that lacks one fetches it from its
//! `/_rweb/sym/<hash>` path.
//!
//! The filter holds at most 128 items, typically around 120 before an insertion fails. A client
//! chooses what to put in it (for example the items of the route it is about to load, as the
//! last route header listed them); an item left out only costs its bytes being sent again.

use crate::base64;
use crate::hash::SymbolHash;
use crate::http::HeaderValueError;

const BUCKETS: usize = 32;
const SLOTS: usize = 4;

/// The insertion found no room; the filter was left exactly as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigestFull;

impl core::fmt::Display for DigestFull {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the cache digest is full")
    }
}

impl std::error::Error for DigestFull {}

/// A 256-byte cuckoo filter of item hashes. See the [module docs](self) for the exact layout.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CacheDigest {
    slots: [[u16; SLOTS]; BUCKETS],
}

impl Default for CacheDigest {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for CacheDigest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "CacheDigest({} entries)", self.len())
    }
}

fn fingerprint(hash: &SymbolHash) -> u16 {
    let h = hash.as_bytes();
    u16::from_le_bytes([h[0], h[1]]).max(1)
}

fn first_bucket(hash: &SymbolHash) -> usize {
    usize::from(hash.as_bytes()[2]) & (BUCKETS - 1)
}

fn alt_bucket(bucket: usize, fp: u16) -> usize {
    bucket ^ (u32::from(fp).wrapping_mul(0x9E37_79B1) >> 27) as usize
}

impl CacheDigest {
    /// Size of the byte form.
    pub const BYTES: usize = BUCKETS * SLOTS * 2;
    /// Length of the header form (unpadded base64url of [`Self::BYTES`] bytes).
    pub const HEADER_LEN: usize = base64::encoded_len(Self::BYTES);
    /// Most entries the filter can hold.
    pub const CAPACITY: usize = BUCKETS * SLOTS;
    /// Most entries moved by one insertion before it gives up.
    pub const MAX_KICKS: usize = 64;

    /// An empty filter.
    pub const fn new() -> Self {
        Self {
            slots: [[0; SLOTS]; BUCKETS],
        }
    }

    /// Number of occupied slots.
    pub fn len(&self) -> usize {
        self.slots.iter().flatten().filter(|fp| **fp != 0).count()
    }

    /// Whether no slot is occupied.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the item may be in the set: always true for an inserted item, and true by
    /// accident (a false positive) for a small fraction of others.
    pub fn contains(&self, hash: &SymbolHash) -> bool {
        let fp = fingerprint(hash);
        let i1 = first_bucket(hash);
        self.slots[i1].contains(&fp) || self.slots[alt_bucket(i1, fp)].contains(&fp)
    }

    fn place(&mut self, bucket: usize, fp: u16) -> bool {
        match self.slots[bucket].iter_mut().find(|slot| **slot == 0) {
            Some(slot) => {
                *slot = fp;
                true
            }
            None => false,
        }
    }

    /// Adds an item. Returns `Ok(false)` when it was already contained (inserted before, or a
    /// false positive: either way the server will treat it as cached, which is what the client
    /// wants), `Ok(true)` when it was added, and [`DigestFull`] (filter unchanged) when there
    /// was no room.
    pub fn insert(&mut self, hash: &SymbolHash) -> Result<bool, DigestFull> {
        if self.contains(hash) {
            return Ok(false);
        }
        let mut fp = fingerprint(hash);
        let i1 = first_bucket(hash);
        if self.place(i1, fp) || self.place(alt_bucket(i1, fp), fp) {
            return Ok(true);
        }
        // Both buckets are full: displace entries along a deterministic path, remembering each
        // write so a failed insertion can be undone.
        let mut undo: Vec<(usize, usize, u16)> = Vec::with_capacity(Self::MAX_KICKS);
        let mut bucket = if fp & 1 == 0 { i1 } else { alt_bucket(i1, fp) };
        for kick in 0..Self::MAX_KICKS {
            let slot = (usize::from(fp) + kick) % SLOTS;
            let evicted = self.slots[bucket][slot];
            undo.push((bucket, slot, evicted));
            self.slots[bucket][slot] = fp;
            fp = evicted;
            bucket = alt_bucket(bucket, fp);
            if self.place(bucket, fp) {
                return Ok(true);
            }
        }
        for (bucket, slot, previous) in undo.into_iter().rev() {
            self.slots[bucket][slot] = previous;
        }
        Err(DigestFull)
    }

    /// The 256-byte form.
    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut out = [0u8; Self::BYTES];
        let (pairs, _) = out.as_chunks_mut::<2>();
        for (pair, fp) in pairs.iter_mut().zip(self.slots.iter().flatten()) {
            *pair = fp.to_le_bytes();
        }
        out
    }

    /// Reads the 256-byte form. Every byte string is a valid filter.
    pub fn from_bytes(bytes: &[u8; Self::BYTES]) -> Self {
        let mut digest = Self::new();
        let (pairs, _) = bytes.as_chunks::<2>();
        for (fp, pair) in digest.slots.iter_mut().flatten().zip(pairs) {
            *fp = u16::from_le_bytes(*pair);
        }
        digest
    }

    /// The header form: exactly [`Self::HEADER_LEN`] characters of unpadded base64url.
    pub fn to_header(&self) -> String {
        base64::encode(&self.to_bytes())
    }

    /// Reads the header form, refusing anything that is not exactly the canonical encoding of
    /// 256 bytes.
    pub fn from_header(value: &str) -> Result<Self, HeaderValueError> {
        let mut bytes = [0u8; Self::BYTES];
        base64::decode_exact(value.trim(), &mut bytes).ok_or(HeaderValueError::Cache)?;
        Ok(Self::from_bytes(&bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(i: u64) -> SymbolHash {
        SymbolHash::of(format!("item {i}").as_bytes())
    }

    fn probe(i: u64) -> SymbolHash {
        SymbolHash::of(format!("probe {i}").as_bytes())
    }

    #[test]
    fn sizes() {
        assert_eq!(CacheDigest::BYTES, 256);
        assert_eq!(CacheDigest::HEADER_LEN, 342);
        assert_eq!(CacheDigest::new().to_header().len(), 342);
    }

    #[test]
    fn alternate_bucket_is_an_involution() {
        for fp in 1..=u16::MAX {
            for bucket in 0..BUCKETS {
                let other = alt_bucket(bucket, fp);
                assert!(other < BUCKETS);
                assert_eq!(alt_bucket(other, fp), bucket);
            }
        }
    }

    #[test]
    fn inserted_items_are_contained_and_survive_the_header() {
        let mut digest = CacheDigest::new();
        for i in 0..100 {
            digest.insert(&item(i)).unwrap();
        }
        let header = digest.to_header();
        assert_eq!(header.len(), CacheDigest::HEADER_LEN);
        let back = CacheDigest::from_header(&header).unwrap();
        assert_eq!(back, digest);
        for i in 0..100 {
            assert!(back.contains(&item(i)));
        }
        assert!(CacheDigest::from_header(&header[1..]).is_err());
        assert!(CacheDigest::from_header(&format!("{header}=")).is_err());
    }

    #[test]
    fn a_full_filter_refuses_without_changing() {
        let mut digest = CacheDigest::new();
        let mut inserted = Vec::new();
        let mut i = 0;
        let refused = loop {
            let hash = item(i);
            match digest.insert(&hash) {
                Ok(true) => inserted.push(hash),
                Ok(false) => {}
                Err(DigestFull) => break hash,
            }
            i += 1;
        };
        println!(
            "cache digest: {} items inserted before the first refusal ({} slots)",
            inserted.len(),
            CacheDigest::CAPACITY
        );
        assert!(inserted.len() >= 96, "load factor below 75%");
        let before = digest.clone();
        assert_eq!(digest.insert(&refused), Err(DigestFull));
        assert_eq!(digest, before, "a refused insertion changes nothing");
        assert!(inserted.iter().all(|h| digest.contains(h)));
    }

    #[test]
    fn false_positive_rate() {
        for n in [50u64, 100] {
            let mut digest = CacheDigest::new();
            for i in 0..n {
                digest.insert(&item(i)).unwrap();
            }
            let probes = 200_000u64;
            let hits = (0..probes).filter(|j| digest.contains(&probe(*j))).count();
            let rate = hits as f64 / probes as f64;
            println!(
                "cache digest false positives with {n} items: {hits}/{probes} = {:.4}%",
                rate * 100.0
            );
            // Expected about 0.005% (50) and 0.01% (100); this bound only catches a broken
            // filter, not noise.
            assert!(rate < 0.005);
        }
    }
}
