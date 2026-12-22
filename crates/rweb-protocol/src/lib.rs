//! The rweb wire protocol.
//!
//! Everything a browser and a server must agree on byte for byte lives here, once:
//!
//! - [`frame`]: the streaming frame format (`application/x-rweb-frame`), with an incremental
//!   decoder that treats its input as hostile and an encoder that follows the same order rules;
//! - [`payload`]: the route header, the guest module announcement, the guest input and the
//!   server error carried in frames;
//! - [`hash`]: the schema hash of a server function ([`SchemaHash`]);
//! - [`base64`]: the base64 the HTML representation carries a page's first frame and input in;
//! - [`caps`]: the capabilities a page can ask for, as a stable bitset;
//! - [`cookie`]: HTTP cookies (RFC 6265): the cookie record, `Set-Cookie` parsing with the
//!   storage rules, request matching with `SameSite`, and the `Cookie` header;
//! - [`http`]: header names and values, media types and negotiation, status codes and the
//!   `/_rweb/` URL paths;
//! - [`route`]: route patterns such as `/orders/{id}`;
//! - [`server_page`]: what a server-driven page's events exchange names: its path, headers,
//!   media types, statuses and the page token;
//! - [`url`]: absolute `http(s)` URLs: the one parser for origins, hosts and paths, loopback
//!   hosts, and "same site" as far as it can be told without a public suffix list;
//! - [`manifest`], [`page`] and [`server`] (feature `syntax`, on by default): the app
//!   manifest, and the rules for page and server function signatures and their attributes,
//!   checked on parsed source by the SDK's macros.
//!
//! The byte-level description, enough to write a second implementation, is `docs/PROTOCOL.md`
//! in the repository.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod base64;
pub mod caps;
pub mod cookie;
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
pub mod server;
pub mod server_page;
pub mod url;

pub use caps::{Capability, CapabilityMask};
pub use frame::{Frame, FrameDecoder, FrameEncoder, FrameError, FrameKind, FrameLimits};
pub use hash::SchemaHash;
pub use http::RpcName;
pub use route::RoutePattern;
