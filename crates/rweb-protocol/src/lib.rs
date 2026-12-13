//! The rweb wire protocol.
//!
//! Everything a browser and a server must agree on byte for byte lives here, once:
//!
//! - [`frame`]: the streaming frame format (`application/x-rweb-frame`), with an incremental
//!   decoder that treats its input as hostile and an encoder that follows the same order rules;
//! - [`payload`]: the route header (with the route manifest), the code bundle and the server
//!   error carried in frames;
//! - [`hash`]: item hashes ([`SymbolHash`]) and schema hashes ([`SchemaHash`]);
//! - [`cuckoo`]: the 256-byte cache digest a client sends so the server can skip items it has;
//! - [`caps`]: the capabilities a page can ask for, as a stable bitset;
//! - [`cookie`]: HTTP cookies (RFC 6265): the cookie record, `Set-Cookie` parsing with the
//!   storage rules, request matching with `SameSite`, and the `Cookie` header;
//! - [`http`]: header names and values, media types and negotiation, status codes and the
//!   `/_rweb/` URL paths;
//! - [`route`]: route patterns such as `/orders/{id}`;
//! - [`url`]: absolute `http(s)` URLs: the one parser for origins, hosts and paths, loopback
//!   hosts, and "same site" as far as it can be told without a public suffix list;
//! - [`schema`], [`page`] and [`server`] (feature `syntax`, on by default): the schema hash
//!   of a server function, and the rules for page and server function signatures and their
//!   attributes, computed from parsed source.
//!
//! The byte-level description, enough to write a second implementation, is `docs/PROTOCOL.md`
//! in the repository.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod base64;
pub mod caps;
pub mod cookie;
pub mod cuckoo;
pub mod frame;
pub mod hash;
pub mod http;
#[cfg(feature = "syntax")]
pub mod manifest;
#[cfg(feature = "syntax")]
pub mod page;
pub mod payload;
pub mod route;
#[cfg(feature = "syntax")]
pub mod schema;
#[cfg(feature = "syntax")]
pub mod server;
pub mod url;

pub use caps::{Capability, CapabilityMask};
pub use cuckoo::CacheDigest;
pub use frame::{Frame, FrameDecoder, FrameEncoder, FrameError, FrameKind, FrameLimits};
pub use hash::{SchemaHash, SymbolHash};
pub use http::RpcName;
pub use route::RoutePattern;
