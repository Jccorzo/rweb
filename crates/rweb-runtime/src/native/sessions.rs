//! The TLS sessions a fetcher keeps in memory, so that a later connection to an origin resumes
//! one instead of negotiating in full.
//!
//! What a server leaves for resumption (a TLS 1.3 ticket, a TLS 1.2 session) names the user to
//! that server at the next connection, as a cookie would. So it is kept as a cookie is:
//!
//! - **By origin**, the pool's own key: a [`Partition`] is one origin's view of the store, and
//!   a connection gets no other. Requests without credentials get none at all (their TLS
//!   setup neither offers nor keeps a session).
//! - **Until its site's data is cleared**: [`SessionMove::Forget`] drops a host's entries, and
//!   nothing a connection opened before that brings is kept after it.
//! - **For a while**: [`session_lifetime`](NativeLimits::session_lifetime) from when the
//!   server's certificate was checked, by the pool's clock, evaluated whenever the store is
//!   used. A resumed connection rests on the check of the one that made the session, so what it
//!   leaves in turn counts from that same check: resuming again and again does not put the next
//!   one off.
//! - **Within bounds**: entries for one origin, entries in all and bytes in all; past one, the
//!   oldest goes first.
//!
//! The store is one list, oldest first, changed and read only in [`Sessions::apply`].

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use rustls::NamedGroup;
use rustls::client::{
    ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls13ClientSessionValue,
};
use rustls::pki_types::ServerName;
use tokio::time::Instant;

use super::{NativeLimits, Origin};

/// The largest entry kept, in bytes: a server that hands out more is negotiated with in full
/// each time, and cannot push the others out with a few of them.
const MAX_ENTRY_BYTES: usize = 32 * 1024;

/// What a handshake left behind for the next one.
enum Held {
    /// A TLS 1.3 ticket, offered at most once.
    Ticket(Tls13ClientSessionValue),
    /// The TLS 1.2 session, offered until the server or rustls drops it.
    Session(Tls12ClientSessionValue),
    /// The key exchange group the server chose, so the next handshake starts with it.
    Group(NamedGroup),
}

/// One entry of the store.
struct Entry {
    origin: Origin,
    held: Held,
    /// What it counts for against the byte bound.
    bytes: usize,
    /// When the server's certificate was checked, by the pool's clock: in the full handshake
    /// it goes back to.
    checked: Instant,
}

/// The entries, oldest first. [`Sessions::apply`] is the only place they are changed or read.
#[derive(Default)]
struct Sessions {
    entries: VecDeque<Entry>,
    /// How many times something was forgotten: what a connection made before the last time
    /// brings is refused.
    forgotten: u64,
}

/// A move of the store.
enum SessionMove<'a> {
    /// Keep what a handshake with `origin` left, for a connection made when `forgotten` was
    /// the store's. `checked` is that of the session it offered, if it offered one.
    Keep {
        origin: &'a Origin,
        held: Held,
        checked: Option<Instant>,
        forgotten: u64,
    },
    /// Take the origin's newest ticket: it is gone from the store.
    TakeTicket(&'a Origin),
    /// Read the origin's TLS 1.2 session.
    ReadSession(&'a Origin),
    /// Drop the origin's TLS 1.2 session.
    DropSession(&'a Origin),
    /// Read the group the origin chose.
    ReadGroup(&'a Origin),
    /// The data of this host was cleared (of every host, for `None`).
    Forget(Option<&'a str>),
}

impl Sessions {
    /// The one place the store changes, and is read. `now` is the pool's clock. What is over
    /// its lifetime by then goes first. What it hands out comes with when the certificate was
    /// checked.
    fn apply(
        &mut self,
        mv: SessionMove<'_>,
        now: Instant,
        limits: &NativeLimits,
    ) -> Option<(Held, Instant)> {
        self.entries
            .retain(|e| now.duration_since(e.checked) < limits.session_lifetime);
        match mv {
            SessionMove::Keep {
                origin,
                held,
                checked,
                forgotten,
            } => {
                let bytes = size(&held);
                if forgotten != self.forgotten || bytes > MAX_ENTRY_BYTES {
                    return None;
                }
                let most = match held {
                    Held::Ticket(_) => limits.max_sessions_per_origin,
                    Held::Session(_) | Held::Group(_) => limits.max_sessions_per_origin.min(1),
                };
                let kind = std::mem::discriminant(&held);
                self.entries.push_back(Entry {
                    origin: origin.clone(),
                    held,
                    bytes,
                    checked: checked.unwrap_or(now),
                });
                let like =
                    |e: &Entry| e.origin == *origin && std::mem::discriminant(&e.held) == kind;
                while self.entries.iter().filter(|e| like(e)).count() > most {
                    let oldest = self.entries.iter().position(like)?;
                    self.entries.remove(oldest);
                }
                while self.entries.len() > limits.max_sessions
                    || self.bytes() > limits.max_session_bytes
                {
                    self.entries.pop_front()?;
                }
                None
            }
            SessionMove::TakeTicket(origin) => {
                let newest = self
                    .entries
                    .iter()
                    .rposition(|e| e.origin == *origin && matches!(e.held, Held::Ticket(_)))?;
                let taken = self.entries.remove(newest)?;
                Some((taken.held, taken.checked))
            }
            SessionMove::ReadSession(origin) => self.read(origin, |held| match held {
                Held::Session(s) => Some(Held::Session(s.clone())),
                _ => None,
            }),
            SessionMove::ReadGroup(origin) => self.read(origin, |held| match held {
                Held::Group(g) => Some(Held::Group(*g)),
                _ => None,
            }),
            SessionMove::DropSession(origin) => {
                self.entries
                    .retain(|e| e.origin != *origin || !matches!(e.held, Held::Session(_)));
                None
            }
            SessionMove::Forget(host) => {
                self.entries
                    .retain(|e| host.is_some_and(|host| !e.origin.has_host(host)));
                self.forgotten += 1;
                None
            }
        }
    }

    fn read(
        &self,
        origin: &Origin,
        pick: impl Fn(&Held) -> Option<Held>,
    ) -> Option<(Held, Instant)> {
        self.entries
            .iter()
            .filter(|e| e.origin == *origin)
            .find_map(|e| Some((pick(&e.held)?, e.checked)))
    }

    fn bytes(&self) -> usize {
        self.entries.iter().map(|e| e.bytes).sum()
    }
}

/// What `held` counts for: its own size, and the ticket and the certificates it holds.
///
/// rustls gives no access to those, but it prints them, in hexadecimal, in the values' `Debug`
/// forms (never the secret): two characters for each byte. The characters are counted, not
/// kept.
fn size(held: &Held) -> usize {
    struct Characters(usize);
    impl fmt::Write for Characters {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 = self.0.saturating_add(s.len());
            Ok(())
        }
    }
    let mut printed = Characters(0);
    // Counting never fails.
    let _ = match held {
        Held::Ticket(t) => write!(printed, "{t:?}"),
        Held::Session(s) => write!(printed, "{s:?}"),
        Held::Group(_) => Ok(()),
    };
    std::mem::size_of::<Entry>() + printed.0.div_ceil(2)
}

/// How many TLS sessions a [`NativeFetcher`](super::NativeFetcher) keeps
/// ([`NativeFetcher::sessions`](super::NativeFetcher::sessions)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionCounts {
    /// Tickets and TLS 1.2 sessions a later connection may resume.
    pub sessions: usize,
    /// The bytes they and what is kept with them count for.
    pub bytes: usize,
}

/// The store, shared by a fetcher's clones and connections.
#[derive(Clone, Default)]
pub(super) struct SessionStore(Arc<Mutex<Sessions>>);

impl SessionStore {
    /// The origin's own part of the store, for one connection to it.
    pub(super) fn resumption(
        &self,
        origin: &Origin,
        offers: Offers,
        limits: &NativeLimits,
    ) -> Resumption {
        Resumption::store(Arc::new(Partition {
            forgotten: self.lock().forgotten,
            store: self.clone(),
            origin: origin.clone(),
            offers,
            offered: OnceLock::new(),
            limits: *limits,
        }))
    }

    /// Forgets `host`'s entries (every entry, for `None`).
    pub(super) fn forget(&self, host: Option<&str>, limits: &NativeLimits) {
        self.apply(SessionMove::Forget(host), limits);
    }

    /// How many it holds now.
    pub(super) fn counts(&self) -> SessionCounts {
        let sessions = self.lock();
        SessionCounts {
            sessions: sessions
                .entries
                .iter()
                .filter(|e| !matches!(e.held, Held::Group(_)))
                .count(),
            bytes: sessions.bytes(),
        }
    }

    fn apply(&self, mv: SessionMove<'_>, limits: &NativeLimits) -> Option<(Held, Instant)> {
        self.lock().apply(mv, Instant::now(), limits)
    }

    fn lock(&self) -> MutexGuard<'_, Sessions> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether a connection offers the origin the sessions kept for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Offers {
    /// It does: it carries a request that says who the user is anyway.
    Sessions,
    /// It keeps what the server leaves but offers nothing: it is opened ahead of a request
    /// the user may never make, and a session would say who they are.
    Nothing,
}

/// One origin's part of the store, as rustls uses it for one connection.
struct Partition {
    store: SessionStore,
    origin: Origin,
    offers: Offers,
    /// When the certificate was checked for the session this connection offered. The server
    /// may have refused it and been checked anew: then what it leaves is only kept shorter.
    offered: OnceLock<Instant>,
    /// The store's count when the connection was made.
    forgotten: u64,
    limits: NativeLimits,
}

impl fmt::Debug for Partition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Partition").finish_non_exhaustive()
    }
}

impl Partition {
    fn apply(&self, mv: SessionMove<'_>) -> Option<Held> {
        Some(self.store.apply(mv, &self.limits)?.0)
    }

    /// The session `mv` finds, to offer on this connection.
    fn offer(&self, mv: SessionMove<'_>) -> Option<Held> {
        if self.offers == Offers::Nothing {
            return None;
        }
        let (held, checked) = self.store.apply(mv, &self.limits)?;
        self.offered.get_or_init(|| checked);
        Some(held)
    }

    fn keep(&self, held: Held) {
        self.apply(SessionMove::Keep {
            origin: &self.origin,
            held,
            checked: self.offered.get().copied(),
            forgotten: self.forgotten,
        });
    }
}

/// The server's name is the origin's host: the partition says more than it does.
impl ClientSessionStore for Partition {
    fn set_kx_hint(&self, _: ServerName<'static>, group: NamedGroup) {
        self.keep(Held::Group(group));
    }

    fn kx_hint(&self, _: &ServerName<'_>) -> Option<NamedGroup> {
        match self.apply(SessionMove::ReadGroup(&self.origin)) {
            Some(Held::Group(group)) => Some(group),
            _ => None,
        }
    }

    fn set_tls12_session(&self, _: ServerName<'static>, session: Tls12ClientSessionValue) {
        self.keep(Held::Session(session));
    }

    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        match self.offer(SessionMove::ReadSession(&self.origin)) {
            Some(Held::Session(session)) => Some(session),
            _ => None,
        }
    }

    fn remove_tls12_session(&self, _: &ServerName<'static>) {
        self.apply(SessionMove::DropSession(&self.origin));
    }

    fn insert_tls13_ticket(&self, _: ServerName<'static>, ticket: Tls13ClientSessionValue) {
        self.keep(Held::Ticket(ticket));
    }

    fn take_tls13_ticket(&self, _: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        match self.offer(SessionMove::TakeTicket(&self.origin)) {
            Some(Held::Ticket(ticket)) => Some(ticket),
            _ => None,
        }
    }
}
