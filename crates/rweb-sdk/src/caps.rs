//! Capabilities: the only way a page reaches anything outside itself.
//!
//! A page names the capabilities it needs as parameters (`net: OriginHttp`); the browser grants
//! them when it runs the page, prompting the user first for the elevated ones. Code that is not
//! handed a capability cannot use it: there is no global `fetch`, storage or clipboard.
//!
//! The values are opaque. They have no public constructor, no `Default`, no `Clone`, and cannot
//! be deserialized, so neither a page nor a helper it calls can make one up or copy one it was
//! lent. Pass them by reference (`&OriginHttp`) to the helpers that need them. Each value
//! carries the id of its grant, which the runtime checks on every use, so a grant it revokes
//! stops working even in values a page still holds.
//!
//! ```compile_fail
//! // No constructor:
//! let net = rweb::caps::OriginHttp { grant: todo!() };
//! ```
//!
//! ```compile_fail
//! // No `Default`:
//! let net: rweb::caps::OriginHttp = Default::default();
//! ```
//!
//! ```compile_fail
//! // No `Clone`:
//! fn copy(net: &rweb::caps::OriginHttp) -> rweb::caps::OriginHttp { net.clone() }
//! ```
//!
//! ```compile_fail
//! // Not deserializable:
//! let net: rweb::caps::OriginHttp = serde_json::from_str("{}").unwrap();
//! ```
//!
//! What does compile is taking one as a parameter and lending it:
//!
//! ```
//! use rweb::caps::OriginHttp;
//!
//! fn helper(net: &OriginHttp) -> &str {
//!     net.origin()
//! }
//! ```

use core::fmt;

pub use rweb_protocol::caps::{Capability, CapabilityMask};

/// The runtime's identifier of one grant. Checked on every use, so revoking the grant makes
/// every value carrying it inert.
///
/// Grant `0` is never issued by a browser: the server uses it for the values it passes when it
/// runs a page itself to render the page's document, so they authorize nothing anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GrantId(u64);

impl GrantId {
    /// The raw id.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What every capability value holds. Not constructible outside this crate.
struct Grant {
    id: GrantId,
    origin: String,
}

mod sealed {
    use super::GrantId;

    /// Not nameable outside this crate, so neither is the constructor.
    pub trait Sealed {
        fn from_grant(id: GrantId, origin: String) -> Self
        where
            Self: Sized;
    }
}

/// Common accessors of the capability types. Sealed: only this crate's types implement it.
pub trait CapabilityValue: sealed::Sealed {
    /// Which capability the type carries.
    const KIND: Capability;

    /// The grant this value carries.
    fn grant_id(&self) -> GrantId;

    /// The origin the grant is for: the page's own origin, or for [`CrossOriginHttp`] the
    /// other origin it may reach (`https://api.example.com`).
    fn origin(&self) -> &str;
}

macro_rules! capability {
    ($(#[$doc:meta])* $name:ident => $kind:ident) => {
        $(#[$doc])*
        pub struct $name {
            grant: Grant,
        }

        impl sealed::Sealed for $name {
            fn from_grant(id: GrantId, origin: String) -> Self {
                Self {
                    grant: Grant { id, origin },
                }
            }
        }

        impl CapabilityValue for $name {
            const KIND: Capability = Capability::$kind;

            fn grant_id(&self) -> GrantId {
                self.grant.id
            }

            fn origin(&self) -> &str {
                &self.grant.origin
            }
        }

        impl $name {
            /// The grant this value carries.
            pub fn grant_id(&self) -> GrantId {
                self.grant.id
            }

            /// The origin the grant is for.
            pub fn origin(&self) -> &str {
                &self.grant.origin
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("grant", &self.grant.id)
                    .field("origin", &self.grant.origin)
                    .finish()
            }
        }
    };
}

capability! {
    /// HTTP requests to the page's own origin.
    OriginHttp => OriginHttp
}
capability! {
    /// The origin's own key-value store.
    OriginKvStore => OriginKvStore
}
capability! {
    /// Navigating this tab: `go(target)` takes a path on the page's origin (absolute or
    /// relative to the page) or an `https://` URL (`http://` only to this machine).
    Navigator => Navigator
}
capability! {
    /// Reading the clipboard. Elevated: the browser asks the user first.
    ClipboardRead => ClipboardRead
}
capability! {
    /// Writing the clipboard. Elevated: the browser asks the user first.
    ClipboardWrite => ClipboardWrite
}
capability! {
    /// Reading files the user picks. Elevated: the browser asks the user first.
    FilePickerRead => FilePickerRead
}
capability! {
    /// HTTP `GET`s to other origins over `https://` (`http://` only to this machine).
    /// Elevated: at the first request to each other origin the browser asks the user, and the
    /// request waits for the answer.
    CrossOriginHttp => CrossOriginHttp
}

// ---- what the values do ----------------------------------------------------------------------
//
// In a guest page (`docs/GUEST.md`) each method is a request to the browser, which checks the
// grant at the use, as it does for an interpreted page. Elsewhere (natively, outside a guest)
// a method answers an error: the browser is the only place a capability works.

use rweb_view::guest::{Command, Response};
use rweb_view::vocab::Outcome;

use crate::guest::{failure, request};

fn text(r: Response) -> Result<String, String> {
    match r.known_outcome() {
        Some(Outcome::Ok) => {
            String::from_utf8(r.body).map_err(|_| "the answer is not UTF-8".into())
        }
        _ => Err(failure(&r)),
    }
}

fn unit(r: Response) -> Result<(), String> {
    match r.known_outcome() {
        Some(Outcome::Ok) => Ok(()),
        _ => Err(failure(&r)),
    }
}

/// `0` (none), or `1` then what follows.
fn maybe(r: Response) -> Result<Option<Vec<u8>>, String> {
    match r.known_outcome() {
        Some(Outcome::Ok) => match r.body.split_first() {
            Some((0, [])) => Ok(None),
            Some((1, rest)) => Ok(Some(rest.to_vec())),
            _ => Err("the answer is malformed".into()),
        },
        _ => Err(failure(&r)),
    }
}

fn utf8(bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|_| "the answer is not UTF-8".into())
}

impl OriginHttp {
    /// `GET`s `path` on the page's own origin: the body of a `200`, as text.
    pub async fn get(&self, path: &str) -> Result<String, String> {
        text(request(Command::OriginGet { path: path.into() }).await)
    }
}

impl CrossOriginHttp {
    /// `GET`s `url` on another origin, once the user allowed that origin: the body of a `200`,
    /// as text. No cookies are sent or kept.
    pub async fn get(&self, url: &str) -> Result<String, String> {
        text(request(Command::CrossOriginGet { url: url.into() }).await)
    }
}

impl OriginKvStore {
    /// The value of `key` in the origin's store, if any.
    pub async fn get(&self, key: &str) -> Result<Option<String>, String> {
        maybe(request(Command::StoreGet { key: key.into() }).await)?
            .map(utf8)
            .transpose()
    }

    /// Sets `key` to `value` in the origin's store.
    pub async fn set(&self, key: &str, value: &str) -> Result<(), String> {
        unit(
            request(Command::StoreSet {
                key: key.into(),
                value: value.into(),
            })
            .await,
        )
    }

    /// Removes `key` from the origin's store.
    pub async fn remove(&self, key: &str) -> Result<(), String> {
        unit(request(Command::StoreRemove { key: key.into() }).await)
    }
}

impl Navigator {
    /// Asks the browser to navigate the tab to `target`: a path on the page's origin or an
    /// `https://` URL.
    pub async fn go(&self, target: &str) -> Result<(), String> {
        unit(
            request(Command::Navigate {
                target: target.into(),
            })
            .await,
        )
    }
}

impl ClipboardRead {
    /// The clipboard's text, once the user allowed it.
    pub async fn read(&self) -> Result<String, String> {
        text(request(Command::ClipboardRead).await)
    }
}

impl ClipboardWrite {
    /// Puts `text` on the clipboard, once the user allowed it.
    pub async fn write(&self, text: &str) -> Result<(), String> {
        unit(request(Command::ClipboardWrite { text: text.into() }).await)
    }
}

impl FilePickerRead {
    /// Lets the user pick a file: its name and text, or `None` when they cancelled.
    pub async fn pick(&self) -> Result<Option<(String, String)>, String> {
        let Some(rest) = maybe(request(Command::PickFile).await)? else {
            return Ok(None);
        };
        let (name, text) =
            rweb_view::guest::split_string(&rest).map_err(|_| "the answer is malformed")?;
        Ok(Some((name, utf8(text.to_vec())?)))
    }
}

/// For the browser runtime only: creates capability values for grants it has made.
///
/// Nothing else should call this. It is public because the runtime is another crate; it is
/// not a way around the capability model, because interpreted pages run on the bytecode VM and can
/// only call what the runtime registers for them, and this function is never registered. A
/// page compiled to WebAssembly could call it, and gains nothing: the browser checks each of
/// its requests against the grants it made itself (`docs/GUEST.md`), not against values the
/// page holds.
#[doc(hidden)]
pub mod __runtime_only {
    use super::{CapabilityValue, GrantId, sealed::Sealed};

    /// Wraps a grant the runtime has made and recorded under `id`.
    pub fn grant<C: CapabilityValue>(id: u64, origin: impl Into<String>) -> C {
        <C as Sealed>::from_grant(GrantId(id), origin.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check<C: CapabilityValue>() {
        let name = core::any::type_name::<C>();
        assert_eq!(
            name.rsplit("::").next(),
            Some(C::KIND.type_name()),
            "the SDK type and the protocol's type name must agree, or `#[page]` will not see it"
        );
        let value: C = __runtime_only::grant(7, "https://example.com");
        assert_eq!(value.grant_id().get(), 7);
        assert_eq!(value.origin(), "https://example.com");
    }

    #[test]
    fn type_names_match_the_protocol() {
        check::<OriginHttp>();
        check::<OriginKvStore>();
        check::<Navigator>();
        check::<ClipboardRead>();
        check::<ClipboardWrite>();
        check::<FilePickerRead>();
        check::<CrossOriginHttp>();
        assert_eq!(
            Capability::ALL.len(),
            7,
            "a new capability needs an SDK type"
        );
    }
}
