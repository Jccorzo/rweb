//! Capabilities: values page code must hold to reach anything outside its sandbox.
//!
//! A capability exists in page code only as a [`CapabilityHandle`], and only the runtime makes
//! one: when a route header asks for the capability, and the embedder allows it for the
//! page's origin ([`Embedder::decide`]); elevated capabilities also need the embedder's
//! explicit [`Embedder::confirm_elevated`]. The value wraps the SDK's own capability type,
//! made with its runtime-only constructor, around a grant in the [`GrantTable`].
//!
//! Grants are per origin and revocable. Every host function that needs a capability takes the
//! value as its receiver and re-checks it at the call ([`GrantTable::check`]): the grant must
//! exist, be active, be of the kind the function needs, and belong to the calling tab's
//! origin. Page code cannot make a handle (it is an opaque host value: a struct literal, a
//! `Default`, a decoded value or a value of a page-declared type of the same name is not
//! one), and a copy of a handle is the same grant, so revoking it reaches every copy.

use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use rweb::caps::__runtime_only::grant;
use rweb::caps::{
    CapabilityValue, ClipboardRead, ClipboardWrite, CrossOriginHttp, FilePickerRead, Navigator,
    OriginHttp, OriginKvStore,
};
use rweb_protocol::Capability;

use crate::transport::LocalFuture;

/// The embedder's decision on a capability for an origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Grant it.
    Allow,
    /// Do not.
    Deny,
}

/// What the runtime asks of the program it runs in: permission decisions, and the services
/// behind the capabilities that are not the runtime's own (the clipboard, the file picker).
/// Every method has a safe default: non-elevated capabilities allowed, elevated ones denied,
/// services unavailable.
pub trait Embedder {
    /// Whether `origin` may have non-elevated capability `cap`, which its page asked for.
    fn decide(&self, origin: &str, cap: Capability) -> Decision {
        let _ = (origin, cap);
        Decision::Allow
    }

    /// Whether `origin` may have elevated capability `cap`: the explicit grant callback (a
    /// prompt, a setting). Asked once per origin; the answer stands until revoked.
    fn confirm_elevated(&self, origin: &str, cap: Capability) -> Decision {
        let _ = (origin, cap);
        Decision::Deny
    }

    /// The clipboard's text.
    fn clipboard_read(&self) -> LocalFuture<Result<String, String>> {
        Box::pin(async { Err("the clipboard is not available".to_owned()) })
    }

    /// Puts `text` on the clipboard.
    fn clipboard_write(&self, text: &str) -> Result<(), String> {
        let _ = text;
        Err("the clipboard is not available".to_owned())
    }

    /// Lets the user pick a file; its name and text, or `None` when they cancel.
    fn pick_file(&self) -> LocalFuture<Result<Option<(String, String)>, String>> {
        Box::pin(async { Err("the file picker is not available".to_owned()) })
    }
}

/// An [`Embedder`] that takes every default.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultEmbedder;

impl Embedder for DefaultEmbedder {}

/// Where a grant is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantState {
    /// Usable.
    Active,
    /// Revoked: every use fails, and it is never active again.
    Revoked,
}

/// One grant: a capability for an origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Its id (never 0, never reused).
    pub id: u64,
    /// The origin it is for.
    pub origin: String,
    /// The capability.
    pub cap: Capability,
    /// Active or revoked.
    pub state: GrantState,
}

/// Why a capability value was refused at a use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapError {
    /// The value is not a capability the runtime made.
    NotACapability(String),
    /// It is a capability of another kind.
    WrongKind {
        /// What the function needs.
        needed: Capability,
        /// What the value is.
        got: Capability,
    },
    /// Its grant was revoked (or never existed).
    Revoked(Capability),
    /// It was granted to another origin.
    OtherOrigin {
        /// The capability.
        cap: Capability,
        /// The origin it was granted to.
        granted_to: String,
    },
    /// The embedder did not allow it.
    Denied(Capability),
}

impl fmt::Display for CapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotACapability(what) => {
                write!(f, "{what} is not a capability the runtime granted")
            }
            Self::WrongKind { needed, got } => write!(f, "this needs `{needed}`, not `{got}`"),
            Self::Revoked(c) => write!(f, "the `{c}` capability was revoked"),
            Self::OtherOrigin { cap, granted_to } => {
                write!(
                    f,
                    "this `{cap}` capability was granted to {granted_to}, not this page"
                )
            }
            Self::Denied(c) => write!(f, "the `{c}` capability was not granted"),
        }
    }
}

impl std::error::Error for CapError {}

/// Every grant the runtime made. The only place grants are made, revoked and checked.
#[derive(Debug, Default)]
pub struct GrantTable {
    next: u64,
    grants: BTreeMap<u64, Grant>,
}

impl GrantTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// The active grant of `cap` for `origin`, asking `embedder` when there is none.
    pub fn obtain(
        &mut self,
        embedder: &dyn Embedder,
        origin: &str,
        cap: Capability,
    ) -> Result<u64, CapError> {
        if let Some(g) = self
            .grants
            .values()
            .find(|g| g.origin == origin && g.cap == cap && g.state == GrantState::Active)
        {
            return Ok(g.id);
        }
        let decision = if cap.is_elevated() {
            embedder.confirm_elevated(origin, cap)
        } else {
            embedder.decide(origin, cap)
        };
        if decision != Decision::Allow {
            return Err(CapError::Denied(cap));
        }
        self.next += 1;
        let id = self.next;
        self.grants.insert(
            id,
            Grant {
                id,
                origin: origin.to_owned(),
                cap,
                state: GrantState::Active,
            },
        );
        Ok(id)
    }

    /// Revokes `origin`'s grant of `cap`, if any. Returns whether one was active.
    pub fn revoke(&mut self, origin: &str, cap: Capability) -> bool {
        let mut any = false;
        for g in self.grants.values_mut() {
            if g.origin == origin && g.cap == cap && g.state == GrantState::Active {
                g.state = GrantState::Revoked;
                any = true;
            }
        }
        any
    }

    /// Revokes every grant of `origin`.
    pub fn revoke_origin(&mut self, origin: &str) {
        for g in self.grants.values_mut() {
            if g.origin == origin {
                g.state = GrantState::Revoked;
            }
        }
    }

    /// The grant `id`.
    pub fn get(&self, id: u64) -> Option<&Grant> {
        self.grants.get(&id)
    }

    /// Every grant, by id.
    pub fn iter(&self) -> impl Iterator<Item = &Grant> {
        self.grants.values()
    }

    /// The check at every use: `handle` must be an active grant of `needed` for `origin`.
    pub fn check(
        &self,
        handle: &CapabilityHandle,
        needed: Capability,
        origin: &str,
    ) -> Result<(), CapError> {
        let got = handle.capability();
        if got != needed {
            return Err(CapError::WrongKind { needed, got });
        }
        let Some(grant) = self.grants.get(&handle.grant_id()) else {
            return Err(CapError::Revoked(got));
        };
        if grant.state != GrantState::Active || grant.cap != got {
            return Err(CapError::Revoked(got));
        }
        if grant.origin != handle.origin() || grant.origin != origin {
            return Err(CapError::OtherOrigin {
                cap: got,
                granted_to: grant.origin.clone(),
            });
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Held {
    OriginHttp(OriginHttp),
    OriginKvStore(OriginKvStore),
    Navigator(Navigator),
    ClipboardRead(ClipboardRead),
    ClipboardWrite(ClipboardWrite),
    FilePickerRead(FilePickerRead),
    CrossOriginHttp(CrossOriginHttp),
}

/// A capability as page code holds it: the SDK's capability value, made by the runtime, as an
/// opaque host value. See the module documentation.
#[derive(Clone, Debug)]
pub struct CapabilityHandle(Rc<Held>);

impl CapabilityHandle {
    /// The handle of grant `id` of `cap` for `origin`. Only the runtime calls this, with an id
    /// from [`GrantTable::obtain`].
    pub(crate) fn new(cap: Capability, id: u64, origin: &str) -> Self {
        let held = match cap {
            Capability::OriginHttp => Held::OriginHttp(grant(id, origin)),
            Capability::OriginKvStore => Held::OriginKvStore(grant(id, origin)),
            Capability::Navigator => Held::Navigator(grant(id, origin)),
            Capability::ClipboardRead => Held::ClipboardRead(grant(id, origin)),
            Capability::ClipboardWrite => Held::ClipboardWrite(grant(id, origin)),
            Capability::FilePickerRead => Held::FilePickerRead(grant(id, origin)),
            Capability::CrossOriginHttp => Held::CrossOriginHttp(grant(id, origin)),
        };
        Self(Rc::new(held))
    }

    fn value(&self) -> &dyn CapabilityValueDyn {
        match &*self.0 {
            Held::OriginHttp(c) => c,
            Held::OriginKvStore(c) => c,
            Held::Navigator(c) => c,
            Held::ClipboardRead(c) => c,
            Held::ClipboardWrite(c) => c,
            Held::FilePickerRead(c) => c,
            Held::CrossOriginHttp(c) => c,
        }
    }

    /// The capability.
    pub fn capability(&self) -> Capability {
        self.value().kind()
    }

    /// The grant id.
    pub fn grant_id(&self) -> u64 {
        self.value().id()
    }

    /// The origin it was made for.
    pub fn origin(&self) -> &str {
        self.value().origin_str()
    }
}

trait CapabilityValueDyn {
    fn kind(&self) -> Capability;
    fn id(&self) -> u64;
    fn origin_str(&self) -> &str;
}

impl<C: CapabilityValue> CapabilityValueDyn for C {
    fn kind(&self) -> Capability {
        C::KIND
    }
    fn id(&self) -> u64 {
        self.grant_id().get()
    }
    fn origin_str(&self) -> &str {
        CapabilityValue::origin(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AllowAll;
    impl Embedder for AllowAll {
        fn confirm_elevated(&self, _: &str, _: Capability) -> Decision {
            Decision::Allow
        }
    }

    #[test]
    fn elevated_capabilities_need_the_explicit_callback() {
        let mut t = GrantTable::new();
        assert!(
            t.obtain(&DefaultEmbedder, "http://a", Capability::OriginHttp)
                .is_ok()
        );
        assert_eq!(
            t.obtain(&DefaultEmbedder, "http://a", Capability::ClipboardRead),
            Err(CapError::Denied(Capability::ClipboardRead))
        );
        assert!(
            t.obtain(&AllowAll, "http://a", Capability::ClipboardRead)
                .is_ok()
        );
    }

    #[test]
    fn checks_kind_origin_and_revocation_at_each_use() {
        let mut t = GrantTable::new();
        let id = t
            .obtain(&DefaultEmbedder, "http://a", Capability::OriginHttp)
            .unwrap();
        let h = CapabilityHandle::new(Capability::OriginHttp, id, "http://a");
        assert_eq!(t.check(&h, Capability::OriginHttp, "http://a"), Ok(()));
        assert!(matches!(
            t.check(&h, Capability::OriginKvStore, "http://a"),
            Err(CapError::WrongKind { .. })
        ));
        assert!(matches!(
            t.check(&h, Capability::OriginHttp, "http://b"),
            Err(CapError::OtherOrigin { .. })
        ));
        let copy = h.clone();
        assert!(t.revoke("http://a", Capability::OriginHttp));
        assert_eq!(
            t.check(&copy, Capability::OriginHttp, "http://a"),
            Err(CapError::Revoked(Capability::OriginHttp))
        );
        let again = t
            .obtain(&DefaultEmbedder, "http://a", Capability::OriginHttp)
            .unwrap();
        assert_ne!(again, id, "a revoked grant never comes back");
        assert!(t.check(&copy, Capability::OriginHttp, "http://a").is_err());
    }
}
