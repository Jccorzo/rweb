//! Payload formats of the structured frames: the route header (with the route manifest), the
//! decompressed code bundle, the guest module announcement, the guest input and the server
//! error. All integers are little-endian; every length is checked against the bytes that
//! remain and against [`FrameLimits`] before anything is allocated for it.

use core::fmt;
use std::collections::BTreeSet;

use crate::caps::{CapabilityMask, UnknownCapabilityBits};
use crate::frame::FrameLimits;
use crate::hash::SymbolHash;

/// Why a frame payload could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayloadError {
    /// The payload ended before a field it announced.
    Truncated,
    /// Bytes were left after the last field.
    TrailingBytes(usize),
    /// A string was not UTF-8.
    NotUtf8,
    /// A count or length was over its limit.
    OverLimit {
        /// What was counted.
        what: &'static str,
        /// The value read.
        found: u64,
        /// The limit it broke.
        limit: u64,
    },
    /// A flag byte or flag field had a bit the protocol does not define.
    ReservedBits(&'static str),
    /// The capability mask had bits this side does not know.
    Capabilities(UnknownCapabilityBits),
    /// A code bundle item whose source does not hash to its declared hash.
    HashMismatch(SymbolHash),
    /// A code bundle listed the same item twice.
    DuplicateItem(SymbolHash),
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("payload ends early"),
            Self::TrailingBytes(n) => write!(f, "{n} unexpected bytes after the payload"),
            Self::NotUtf8 => f.write_str("string is not UTF-8"),
            Self::OverLimit { what, found, limit } => {
                write!(f, "{what} is {found}, over the limit of {limit}")
            }
            Self::ReservedBits(what) => write!(f, "reserved bits set in {what}"),
            Self::Capabilities(e) => e.fmt(f),
            Self::HashMismatch(h) => write!(f, "item {h} does not match its hash"),
            Self::DuplicateItem(h) => write!(f, "item {h} appears twice in the bundle"),
        }
    }
}

impl std::error::Error for PayloadError {}

/// A cursor over untrusted payload bytes.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], PayloadError> {
        if n > self.bytes.len() {
            return Err(PayloadError::Truncated);
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, PayloadError> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, PayloadError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, PayloadError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn hash(&mut self) -> Result<SymbolHash, PayloadError> {
        let b = self.take(32)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(b);
        Ok(SymbolHash::from_bytes(out))
    }

    pub(crate) fn remaining(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn rest_str(&mut self) -> Result<&'a str, PayloadError> {
        let rest = self.take(self.bytes.len())?;
        core::str::from_utf8(rest).map_err(|_| PayloadError::NotUtf8)
    }

    /// A `u32` length then that many UTF-8 bytes, at most `limit` bytes.
    fn string(&mut self, what: &'static str, limit: u32) -> Result<&'a str, PayloadError> {
        let len = self.u32()?;
        check(what, u64::from(len), u64::from(limit))?;
        let bytes = self.take(len as usize)?;
        core::str::from_utf8(bytes).map_err(|_| PayloadError::NotUtf8)
    }

    /// A `u32` count of records of at least `min_size` bytes each, checked against `limit` and
    /// against the bytes left before the caller allocates for it.
    fn count(
        &mut self,
        what: &'static str,
        limit: u32,
        min_size: usize,
    ) -> Result<usize, PayloadError> {
        let count = self.u32()?;
        check(what, u64::from(count), u64::from(limit))?;
        let count = count as usize;
        if count.saturating_mul(min_size) > self.remaining() {
            return Err(PayloadError::Truncated);
        }
        Ok(count)
    }

    pub(crate) fn end(self) -> Result<(), PayloadError> {
        match self.bytes.len() {
            0 => Ok(()),
            n => Err(PayloadError::TrailingBytes(n)),
        }
    }
}

fn check(what: &'static str, found: u64, limit: u64) -> Result<(), PayloadError> {
    if found > limit {
        Err(PayloadError::OverLimit { what, found, limit })
    } else {
        Ok(())
    }
}

fn put_u32(out: &mut Vec<u8>, value: usize) {
    let value = u32::try_from(value).expect("lengths are bounded by the frame size cap");
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

/// The function a route renders: `module` is a module name of the manifest, `function` a
/// function in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EntryPoint {
    /// Module name, as in [`ModuleManifest::name`].
    pub module: String,
    /// Function name inside the module.
    pub function: String,
}

/// One item of a module, in the order the module's source puts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ManifestItem {
    /// The item's hash: `blake3` of its source text.
    pub hash: SymbolHash,
    /// Whether this stream's code bundle carries the item. When not, the client takes it from
    /// its cache, or fetches it from [`symbol_path`](crate::http::symbol_path).
    pub bundled: bool,
}

/// The items one module is made of, in source order. Because the cache digest has false
/// positives, the client is always told every item it needs, cached or not.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleManifest {
    /// Module name, as the engine knows it (`orders`, `pages::orders`).
    pub name: String,
    /// Items in order; the module's source is their sources joined in this order.
    pub items: Vec<ManifestItem>,
}

/// An item of a module manifest that the client has nowhere: not in its cache and not in the
/// stream. It must be fetched from its symbol path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingItems(pub Vec<SymbolHash>);

impl fmt::Display for MissingItems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} item(s) missing", self.0.len())
    }
}

impl std::error::Error for MissingItems {}

impl ModuleManifest {
    /// The module's source: every item's source, in manifest order, each followed by `\n`.
    /// `source_of` looks an item up in whatever the client holds (its cache plus the bundle).
    /// Fails with every hash it could not find, in manifest order without repeats.
    pub fn assemble<'s>(
        &self,
        mut source_of: impl FnMut(&SymbolHash) -> Option<&'s str>,
    ) -> Result<String, MissingItems> {
        let mut out = String::new();
        let mut missing = Vec::new();
        for item in &self.items {
            match source_of(&item.hash) {
                Some(src) => {
                    out.push_str(src);
                    out.push('\n');
                }
                None if !missing.contains(&item.hash) => missing.push(item.hash),
                None => {}
            }
        }
        if missing.is_empty() {
            Ok(out)
        } else {
            Err(MissingItems(missing))
        }
    }
}

/// The payload of a `ROUTE_HEADER` frame.
///
/// ```text
/// u32 len, UTF-8           target: the route pattern (or, in an RPC conflict response, the
///                          server function's name)
/// u8                       0 = no entry point, 1 = entry point follows
///   u32 len, UTF-8         entry module
///   u32 len, UTF-8         entry function
/// u32                      capability mask (unknown bits are an error)
/// u32                      module count
///   u32 len, UTF-8         module name
///   u32                    item count
///     [u8; 32]             item hash
///     u8                   item flags: bit 0 = bundled, other bits must be 0
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RouteHeader {
    /// The route pattern the request matched (`/orders/{id}`), or the server function's name
    /// in a conflict response.
    pub target: String,
    /// The function to render, if the stream is for a page.
    pub entry: Option<EntryPoint>,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
    /// Every module the route needs, each with its full item list.
    pub modules: Vec<ModuleManifest>,
}

impl RouteHeader {
    /// Whether any item is marked as bundled: then a code frame must follow.
    pub fn bundles_code(&self) -> bool {
        self.modules
            .iter()
            .flat_map(|m| &m.items)
            .any(|item| item.bundled)
    }

    /// The set of items marked as bundled.
    pub fn bundled(&self) -> BTreeSet<SymbolHash> {
        self.modules
            .iter()
            .flat_map(|m| &m.items)
            .filter(|item| item.bundled)
            .map(|item| item.hash)
            .collect()
    }

    /// Checks that a code bundle carries exactly the items this header marks as bundled.
    pub fn check_bundle(&self, bundle: &CodeBundle) -> Result<(), BundleMismatch> {
        let announced = self.bundled();
        let carried: BTreeSet<SymbolHash> = bundle.items.iter().map(|i| i.hash).collect();
        if announced == carried {
            return Ok(());
        }
        Err(BundleMismatch {
            missing: announced.difference(&carried).copied().collect(),
            unannounced: carried.difference(&announced).copied().collect(),
        })
    }

    /// The payload bytes.
    ///
    /// # Panics
    ///
    /// If a string or list is longer than `u32::MAX`, which no frame can carry anyway.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_str(&mut out, &self.target);
        match &self.entry {
            None => out.push(0),
            Some(entry) => {
                out.push(1);
                put_str(&mut out, &entry.module);
                put_str(&mut out, &entry.function);
            }
        }
        out.extend_from_slice(&self.capabilities.bits().to_le_bytes());
        put_u32(&mut out, self.modules.len());
        for module in &self.modules {
            put_str(&mut out, &module.name);
            put_u32(&mut out, module.items.len());
            for item in &module.items {
                out.extend_from_slice(item.hash.as_bytes());
                out.push(u8::from(item.bundled));
            }
        }
        out
    }

    /// Reads the payload under `limits` (`max_name_bytes` for every string, `max_modules`,
    /// `max_items` for the items of all modules together).
    pub fn decode(bytes: &[u8], limits: &FrameLimits) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let target = r
            .string("route target length", limits.max_name_bytes)?
            .to_owned();
        let entry = match r.u8()? {
            0 => None,
            1 => Some(EntryPoint {
                module: r
                    .string("entry module length", limits.max_name_bytes)?
                    .to_owned(),
                function: r
                    .string("entry function length", limits.max_name_bytes)?
                    .to_owned(),
            }),
            _ => return Err(PayloadError::ReservedBits("the entry point flag")),
        };
        let capabilities =
            CapabilityMask::from_bits(r.u32()?).map_err(PayloadError::Capabilities)?;
        let module_count = r.count("module count", limits.max_modules, 8)?;
        let mut modules = Vec::with_capacity(module_count);
        let mut items_total: u64 = 0;
        for _ in 0..module_count {
            let name = r
                .string("module name length", limits.max_name_bytes)?
                .to_owned();
            let item_count = r.count("item count", limits.max_items, 33)?;
            items_total += item_count as u64;
            check("total item count", items_total, u64::from(limits.max_items))?;
            let mut items = Vec::with_capacity(item_count);
            for _ in 0..item_count {
                let hash = r.hash()?;
                let bundled = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(PayloadError::ReservedBits("item flags")),
                };
                items.push(ManifestItem { hash, bundled });
            }
            modules.push(ModuleManifest { name, items });
        }
        r.end()?;
        Ok(Self {
            target,
            entry,
            capabilities,
            modules,
        })
    }
}

/// A code bundle that does not carry what the route header announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleMismatch {
    /// Announced as bundled but absent.
    pub missing: Vec<SymbolHash>,
    /// Carried but not announced.
    pub unannounced: Vec<SymbolHash>,
}

impl fmt::Display for BundleMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "code bundle does not match the route header: {} missing, {} unannounced",
            self.missing.len(),
            self.unannounced.len()
        )
    }
}

impl std::error::Error for BundleMismatch {}

/// One item of a code bundle.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BundleItem {
    /// `blake3` of `source`.
    pub hash: SymbolHash,
    /// The item's source text.
    pub source: String,
}

impl BundleItem {
    /// An item with its hash computed from its source.
    pub fn new(source: impl Into<String>) -> Self {
        let source = source.into();
        Self {
            hash: SymbolHash::of(source.as_bytes()),
            source,
        }
    }
}

/// The decompressed payload of a `CODE_BUNDLE_ZSTD` or `DEFERRED_CODE_ZSTD` frame.
///
/// ```text
/// u32                count
///   [u8; 32]         item hash (must equal blake3 of the source; checked)
///   u32 len, UTF-8   item source
/// ```
///
/// Compression is the transport's concern (zstd in the frame kinds' names): this crate reads
/// and writes the bytes before compression and after decompression. A decompressor must stop
/// at the frame's declared uncompressed length.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CodeBundle {
    /// The items, in any order.
    pub items: Vec<BundleItem>,
}

impl CodeBundle {
    /// The uncompressed payload bytes.
    ///
    /// # Panics
    ///
    /// If an item or the item list is longer than `u32::MAX`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.items.len());
        for item in &self.items {
            out.extend_from_slice(item.hash.as_bytes());
            put_str(&mut out, &item.source);
        }
        out
    }

    /// Reads uncompressed payload bytes, checking every hash and refusing duplicates. At most
    /// `limits.max_items` items.
    pub fn decode(bytes: &[u8], limits: &FrameLimits) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let count = r.count("bundle item count", limits.max_items, 36)?;
        let mut items = Vec::with_capacity(count);
        let mut seen = BTreeSet::new();
        for _ in 0..count {
            let hash = r.hash()?;
            let source = r.string("item source length", u32::MAX)?;
            if !hash.verifies(source.as_bytes()) {
                return Err(PayloadError::HashMismatch(hash));
            }
            if !seen.insert(hash) {
                return Err(PayloadError::DuplicateItem(hash));
            }
            items.push(BundleItem {
                hash,
                source: source.to_owned(),
            });
        }
        r.end()?;
        Ok(Self { items })
    }

    /// The source of an item in the bundle.
    pub fn source_of(&self, hash: &SymbolHash) -> Option<&str> {
        self.items
            .iter()
            .find(|i| i.hash == *hash)
            .map(|i| i.source.as_str())
    }
}

/// The payload of a `GUEST_MODULE` frame: a guest module (`docs/GUEST.md`) the client may run
/// for this page instead of its code. It is the stream's first frame, so a client can fetch
/// and compile the module while the rest of the stream arrives; the input to start it with
/// comes later, in [`GuestInput`].
///
/// ```text
/// [u8; 32]  module: the BLAKE3 hash of the module's bytes (served at /_rweb/guest/<hex>)
/// u32 LE    size: the module's length in bytes
/// u32 LE    contract: the guest contract level the module speaks
/// u32 LE    level: the view vocabulary level the module needs
/// u32 LE    flags (optional): bit 0 set = the module's bytes follow in this stream
///           (`GUEST_BYTES_ZSTD`); other bits are written 0 and ignored when read
/// ...       later versions may append fields; a reader ignores bytes after the last it knows
/// ```
///
/// The flags are written only when a bit is set, so an announcement whose bytes do not follow
/// is the 44 bytes it always was.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuestModule {
    /// The BLAKE3 hash of the module's bytes.
    pub module: [u8; 32],
    /// The module's length in bytes.
    pub size: u32,
    /// The guest contract level the module speaks.
    pub contract: u32,
    /// The view vocabulary level the module needs.
    pub level: u32,
    /// Where the client finds the module's bytes.
    pub bytes: GuestBytes,
}

/// Where a client finds the bytes of a module a `GUEST_MODULE` frame announces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GuestBytes {
    /// At its address (`/_rweb/guest/<hash>`), or among those the client kept: the stream
    /// does not carry them.
    #[default]
    Address,
    /// In this stream: its last frame is a `GUEST_BYTES_ZSTD` holding them, after the props.
    Stream,
}

impl GuestModule {
    /// The payload's length without its flags.
    pub const LEN: usize = 32 + 12;

    /// Flags bit 0: the module's bytes follow in this stream.
    const BYTES_FOLLOW: u32 = 1;

    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN + 4);
        out.extend_from_slice(&self.module);
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.contract.to_le_bytes());
        out.extend_from_slice(&self.level.to_le_bytes());
        if self.bytes == GuestBytes::Stream {
            out.extend_from_slice(&Self::BYTES_FOLLOW.to_le_bytes());
        }
        out
    }

    /// Reads the payload; without flags (fewer than 4 bytes after the level) the bytes are at
    /// the module's address, and bytes after the flags are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let mut module = [0u8; 32];
        module.copy_from_slice(r.take(32)?);
        let size = r.u32()?;
        let contract = r.u32()?;
        let level = r.u32()?;
        let flags = r.u32().unwrap_or(0);
        Ok(Self {
            module,
            size,
            contract,
            level,
            bytes: if flags & Self::BYTES_FOLLOW != 0 {
                GuestBytes::Stream
            } else {
                GuestBytes::Address
            },
        })
    }
}

/// The payload of a `GUEST_INPUT` frame: the input the module a `GUEST_MODULE` frame announced
/// starts this page with (the start record's `input` field), right before the props.
///
/// ```text
/// u32 LE    input length, then the input bytes, opaque to the client
/// ...       later versions may append fields; a reader ignores bytes after the input
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuestInput {
    /// The page's input bytes.
    pub input: Vec<u8>,
}

impl GuestInput {
    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + self.input.len());
        put_u32(&mut out, self.input.len());
        out.extend_from_slice(&self.input);
        out
    }

    /// Reads the payload (bounded by the frame it came in); bytes after the input are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let len = r.u32()? as usize;
        let input = r.take(len)?.to_vec();
        Ok(Self { input })
    }
}

/// The payload of a `SERVER_ERROR` frame: `u16` HTTP-like status, then the rest of the payload
/// is a UTF-8 message. Nothing may follow this frame in the stream.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerError {
    /// Status, with HTTP meanings (`500` the server failed, `404` the data is gone, ...).
    pub status: u16,
    /// A message for the developer console. Not shown to users as is.
    pub message: String,
}

impl ServerError {
    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + self.message.len());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(self.message.as_bytes());
        out
    }

    /// Reads the payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let status = r.u16()?;
        let message = r.rest_str()?.to_owned();
        Ok(Self { status, message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Capability;

    #[test]
    fn guest_frames_round_trip_and_ignore_later_fields() {
        let g = GuestModule {
            module: [7; 32],
            size: 1234,
            contract: 1,
            level: 2,
            bytes: GuestBytes::Address,
        };
        let mut bytes = g.encode();
        assert_eq!(bytes.len(), GuestModule::LEN);
        assert_eq!(GuestModule::decode(&bytes).unwrap(), g);
        // Too few bytes for the flags: there are none.
        bytes.extend_from_slice(b"lat");
        assert_eq!(GuestModule::decode(&bytes).unwrap(), g);
        assert_eq!(
            GuestModule::decode(&bytes[..40]).unwrap_err(),
            PayloadError::Truncated
        );

        // Bytes that follow: the flags are written, and read back; other bits are ignored.
        let streamed = GuestModule {
            bytes: GuestBytes::Stream,
            ..g.clone()
        };
        let mut bytes = streamed.encode();
        assert_eq!(bytes.len(), GuestModule::LEN + 4);
        assert_eq!(&bytes[..GuestModule::LEN], &g.encode()[..]);
        assert_eq!(&bytes[GuestModule::LEN..], &1u32.to_le_bytes());
        assert_eq!(GuestModule::decode(&bytes).unwrap(), streamed);
        bytes.extend_from_slice(b"later");
        assert_eq!(GuestModule::decode(&bytes).unwrap(), streamed);
        let mut other_bits = g.encode();
        other_bits.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        assert_eq!(GuestModule::decode(&other_bits).unwrap(), g);

        let i = GuestInput {
            input: vec![1, 2, 3],
        };
        let mut bytes = i.encode();
        assert_eq!(bytes.len(), 4 + 3);
        assert_eq!(GuestInput::decode(&bytes).unwrap(), i);
        bytes.extend_from_slice(b"later");
        assert_eq!(GuestInput::decode(&bytes).unwrap(), i);
        let mut long = i.encode();
        long[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            GuestInput::decode(&long).unwrap_err(),
            PayloadError::Truncated
        );
    }

    fn header() -> RouteHeader {
        RouteHeader {
            target: "/orders/{id}".into(),
            entry: Some(EntryPoint {
                module: "orders".into(),
                function: "order_page".into(),
            }),
            capabilities: CapabilityMask::EMPTY.with(Capability::OriginHttp),
            modules: vec![ModuleManifest {
                name: "orders".into(),
                items: vec![
                    ManifestItem {
                        hash: SymbolHash::of(b"struct Order;"),
                        bundled: true,
                    },
                    ManifestItem {
                        hash: SymbolHash::of(b"fn order_page() {}"),
                        bundled: false,
                    },
                ],
            }],
        }
    }

    #[test]
    fn route_header_round_trip_and_layout() {
        let h = header();
        let bytes = h.encode();
        let target = 4 + 12;
        let entry = 1 + (4 + 6) + (4 + 10);
        let caps = 4;
        let module = 4 + (4 + 6) + 4 + 2 * 33;
        let expected_len = target + entry + caps + module;
        assert_eq!(bytes.len(), expected_len);
        assert_eq!(&bytes[..4], &12u32.to_le_bytes());
        assert_eq!(
            RouteHeader::decode(&bytes, &FrameLimits::DEFAULT).unwrap(),
            h
        );
        assert!(h.bundles_code());
    }

    #[test]
    fn route_header_rejects_bad_input() {
        let bytes = header().encode();
        let limits = FrameLimits::DEFAULT;
        for cut in 0..bytes.len() {
            assert!(
                RouteHeader::decode(&bytes[..cut], &limits).is_err(),
                "cut at {cut}"
            );
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(
            RouteHeader::decode(&extra, &limits),
            Err(PayloadError::TrailingBytes(1))
        );
        let mut flags = bytes.clone();
        let last = flags.len() - 1;
        flags[last] = 2;
        assert_eq!(
            RouteHeader::decode(&flags, &limits),
            Err(PayloadError::ReservedBits("item flags"))
        );
        let tight = FrameLimits::DEFAULT.with_max_items(1);
        assert!(matches!(
            RouteHeader::decode(&bytes, &tight),
            Err(PayloadError::OverLimit { .. })
        ));
        // A count that claims more records than bytes remain is refused before allocating.
        let mut huge = Vec::new();
        put_str(&mut huge, "/");
        huge.push(0);
        huge.extend_from_slice(&0u32.to_le_bytes());
        huge.extend_from_slice(&1000u32.to_le_bytes());
        assert_eq!(
            RouteHeader::decode(&huge, &limits),
            Err(PayloadError::Truncated)
        );
    }

    #[test]
    fn bundle_round_trip_and_checks() {
        let bundle = CodeBundle {
            items: vec![BundleItem::new("struct Order;")],
        };
        let bytes = bundle.encode();
        let back = CodeBundle::decode(&bytes, &FrameLimits::DEFAULT).unwrap();
        assert_eq!(back, bundle);
        header().check_bundle(&back).unwrap();

        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] = b'!';
        assert!(matches!(
            CodeBundle::decode(&tampered, &FrameLimits::DEFAULT),
            Err(PayloadError::HashMismatch(_))
        ));

        let twice = CodeBundle {
            items: vec![BundleItem::new("a"), BundleItem::new("a")],
        };
        assert!(matches!(
            CodeBundle::decode(&twice.encode(), &FrameLimits::DEFAULT),
            Err(PayloadError::DuplicateItem(_))
        ));

        let wrong = CodeBundle {
            items: vec![BundleItem::new("fn other() {}")],
        };
        let mismatch = header().check_bundle(&wrong).unwrap_err();
        assert_eq!(mismatch.missing, [SymbolHash::of(b"struct Order;")]);
        assert_eq!(mismatch.unannounced, [SymbolHash::of(b"fn other() {}")]);
    }

    #[test]
    fn assemble_in_manifest_order_and_report_misses() {
        let h = header();
        let module = &h.modules[0];
        let all = |hash: &SymbolHash| {
            [&b"struct Order;"[..], b"fn order_page() {}"]
                .into_iter()
                .find(|src| SymbolHash::of(src) == *hash)
                .map(|src| core::str::from_utf8(src).unwrap())
        };
        assert_eq!(
            module.assemble(all).unwrap(),
            "struct Order;\nfn order_page() {}\n"
        );
        let only_first = |hash: &SymbolHash| {
            (*hash == SymbolHash::of(b"struct Order;")).then_some("struct Order;")
        };
        assert_eq!(
            module.assemble(only_first),
            Err(MissingItems(vec![SymbolHash::of(b"fn order_page() {}")]))
        );
    }

    #[test]
    fn server_error_round_trip() {
        let e = ServerError {
            status: 503,
            message: "database unavailable".into(),
        };
        assert_eq!(ServerError::decode(&e.encode()).unwrap(), e);
        assert_eq!(ServerError::decode(&[1]), Err(PayloadError::Truncated));
        assert_eq!(
            ServerError::decode(&[0, 0, 0xff]),
            Err(PayloadError::NotUtf8)
        );
    }
}
