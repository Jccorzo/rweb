//! Fetching a page ahead of a navigation the user may start: when the pointer rests on a link
//! of the page shown, say, its embedder asks [`crate::tab::TabHandle::fetch_ahead`], and the
//! tab fetches the frame-only answer of the link's target (`X-Rweb-Mode: frame`, marked
//! `X-Rweb-Purpose: ahead`): the route header and the page's first frame, or a document or
//! scene page's data. Nothing else is ever fetched ahead: no module, no page input, no server
//! function, nothing with a body, nothing on another origin.
//!
//! What comes back is held, and nothing of it shows, runs or is stored, until the user follows
//! the link: the embedder takes it then ([`crate::tab::TabHandle::take_ahead`]), draws it at
//! once, and the real load takes the page over (see `docs/RUNTIME.md`). A held answer is never
//! authority: it lives in memory only, belongs to its tab and to the page shown when it was
//! asked for (leaving that page, closing the tab or running out of memory drops it), and
//! nothing but following a link of that page uses it (a reload never does).
//!
//! # One state per target
//!
//! Every target a tab fetched ahead has one entry, keyed by the tab and the target's path, and
//! the entries move only in `AheadStore::apply`:
//!
//! ```text
//!   (none) ──Start──▶ Fetching
//!   Fetching ──Arrived──▶ Held            (over a bound: Dropped)
//!   Fetching ──Declined──▶ Declined       (the server said no: any answer but a 200 stream)
//!   Fetching ──Failed──▶ Dropped          (no answer, a bad stream, nothing to hold)
//!   Held ──Take──▶ Used                   (the user followed the link)
//!   Held ──(lifetime over, or a newer one over a bound, or memory)──▶ Dropped
//!   Used | Dropped | Declined ──(the refetch interval over)──▶ (none)
//!   any ──Left──▶ (none)                  (the tab left its page, or closed)
//! ```
//!
//! An answer carries the tab's generation from when it was asked for; one that arrives after
//! the tab left the page (its generation moved on) lands nowhere. Time is read from the
//! runtime's clock ([`crate::Runtime::with_clock`]) whenever the store is used, so a held
//! answer past its lifetime is never handed out; a runtime without a clock fetches nothing
//! ahead.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use rweb::data::PageData;

use crate::context::TabId;

/// The bounds of fetching ahead. All of them always hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AheadLimits {
    /// Fetches ahead in flight for one tab.
    pub max_in_flight_per_tab: usize,
    /// Fetches ahead in flight for every tab together.
    pub max_in_flight: usize,
    /// Answers one tab holds.
    pub max_held_per_tab: usize,
    /// Answers every tab together holds.
    pub max_held: usize,
    /// Bytes of the answers one tab holds (their decompressed frames).
    pub max_held_bytes_per_tab: usize,
    /// Bytes of the answers every tab together holds.
    pub max_held_bytes: usize,
    /// How long an answer is held before it is dropped.
    pub lifetime: Duration,
    /// How long after a fetch ahead of a target ended (used, dropped or declined) before the
    /// same target is fetched ahead again.
    pub refetch_after: Duration,
    /// Entries the store keeps in all, finished ones included (the oldest finished go first).
    pub max_entries: usize,
}

impl AheadLimits {
    /// The defaults: 2 fetches in flight per tab and 6 in all; 8 answers held per tab and 32
    /// in all, within 1 MiB per tab and 4 MiB in all; held for 30 s; the same target fetched
    /// again no sooner than 10 s after; 256 entries.
    pub const DEFAULT: Self = Self {
        max_in_flight_per_tab: 2,
        max_in_flight: 6,
        max_held_per_tab: 8,
        max_held: 32,
        max_held_bytes_per_tab: 1024 * 1024,
        max_held_bytes: 4 * 1024 * 1024,
        lifetime: Duration::from_secs(30),
        refetch_after: Duration::from_secs(10),
        max_entries: 256,
    };

    /// With different in-flight bounds (per tab, in all).
    #[must_use]
    pub const fn with_in_flight(mut self, per_tab: usize, all: usize) -> Self {
        self.max_in_flight_per_tab = per_tab;
        self.max_in_flight = all;
        self
    }

    /// With different bounds on held answers (per tab, in all).
    #[must_use]
    pub const fn with_held(mut self, per_tab: usize, all: usize) -> Self {
        self.max_held_per_tab = per_tab;
        self.max_held = all;
        self
    }

    /// With different bounds on held bytes (per tab, in all).
    #[must_use]
    pub const fn with_held_bytes(mut self, per_tab: usize, all: usize) -> Self {
        self.max_held_bytes_per_tab = per_tab;
        self.max_held_bytes = all;
        self
    }

    /// With a different lifetime.
    #[must_use]
    pub const fn with_lifetime(mut self, d: Duration) -> Self {
        self.lifetime = d;
        self
    }

    /// With a different refetch interval.
    #[must_use]
    pub const fn with_refetch_after(mut self, d: Duration) -> Self {
        self.refetch_after = d;
        self
    }

    /// With a different bound on entries.
    #[must_use]
    pub const fn with_max_entries(mut self, n: usize) -> Self {
        self.max_entries = n;
        self
    }
}

impl Default for AheadLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What a held answer shows.
#[derive(Clone, Debug, PartialEq)]
pub enum HeldPage {
    /// An interactive page's first frame, rendered by the server: the bytes of a view snapshot
    /// batch (as [`crate::tab::FirstFrame`] carries them).
    Frame(Rc<[u8]>),
    /// A document or scene page's data.
    Data(Rc<PageData>),
}

/// An answer fetched ahead and held.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    /// The target's path (with its query), on the tab's origin.
    pub path: String,
    /// What it shows.
    pub page: HeldPage,
    /// Its size: the frame's decompressed bytes.
    pub bytes: usize,
}

/// Why an entry was dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropReason {
    /// The request failed, or its answer was not a frame-only stream with a frame to hold
    /// (why).
    Failed(String),
    /// The answer alone is larger than a bound on held bytes.
    TooLarge,
    /// Held past [`AheadLimits::lifetime`].
    Expired,
    /// A newer answer needed its place under a bound on held answers.
    Displaced,
    /// The tab was over its memory budget.
    Memory,
    /// The fetch was abandoned before it ended (its embedder dropped it).
    Abandoned,
}

impl fmt::Display for DropReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(why) => write!(f, "failed: {why}"),
            Self::TooLarge => f.write_str("too large to hold"),
            Self::Expired => f.write_str("held too long"),
            Self::Displaced => f.write_str("displaced by a newer one"),
            Self::Memory => f.write_str("the tab needed the memory"),
            Self::Abandoned => f.write_str("abandoned"),
        }
    }
}

/// How a target fetched ahead stands, for devtools and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AheadPhase {
    /// Its request is in flight.
    Fetching,
    /// Its answer is held, this big.
    Held {
        /// The answer's bytes.
        bytes: usize,
    },
    /// The user followed the link and its answer was drawn.
    Used,
    /// It was dropped.
    Dropped(DropReason),
    /// The server declined it.
    Declined,
}

impl AheadPhase {
    /// Its name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Fetching => "fetching",
            Self::Held { .. } => "held",
            Self::Used => "used",
            Self::Dropped(_) => "dropped",
            Self::Declined => "declined",
        }
    }
}

/// One target of a tab, as [`crate::tab::TabHandle::ahead`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AheadEntry {
    /// The target's path.
    pub path: String,
    /// How it stands.
    pub phase: AheadPhase,
}

/// Why a target is not fetched ahead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotFetched {
    /// Fetching ahead is off ([`crate::Runtime::with_fetch_ahead`]).
    Off,
    /// The runtime has no clock to bound what it holds by.
    NoClock,
    /// The tab is hidden (its embedder says so: the runtime does not know).
    Hidden,
    /// The link does not resolve (why).
    BadLink(String),
    /// The link leaves the tab's origin.
    OtherOrigin,
    /// The tab shows no page, or is loading one.
    NotShowing,
    /// The link is to the page shown.
    CurrentPage,
    /// It is in flight already.
    InFlight,
    /// Its answer is held already.
    AlreadyHeld,
    /// It was fetched ahead too recently ([`AheadLimits::refetch_after`]).
    TooSoon,
    /// Too many fetches ahead are in flight, for the tab or in all.
    Busy,
}

impl fmt::Display for NotFetched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("fetching ahead is off"),
            Self::NoClock => f.write_str("the runtime has no clock"),
            Self::Hidden => f.write_str("the tab is hidden"),
            Self::BadLink(why) => write!(f, "the link does not resolve: {why}"),
            Self::OtherOrigin => f.write_str("the link leaves the page's origin"),
            Self::NotShowing => f.write_str("the tab shows no page"),
            Self::CurrentPage => f.write_str("the link is to the page shown"),
            Self::InFlight => f.write_str("it is in flight"),
            Self::AlreadyHeld => f.write_str("it is held"),
            Self::TooSoon => f.write_str("it was fetched ahead too recently"),
            Self::Busy => f.write_str("too many fetches ahead are in flight"),
        }
    }
}

impl std::error::Error for NotFetched {}

/// The claim a fetch in flight holds on its entry: whatever it brings back lands only if the
/// entry is still this one and its tab has not left the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub(crate) tab: TabId,
    pub(crate) path: String,
    generation: u64,
    seq: u64,
}

enum State {
    Fetching,
    Held(Rc<Held>),
    Used,
    Dropped(DropReason),
    Declined,
}

struct Entry {
    state: State,
    /// When it entered its state (the runtime's clock).
    since: Duration,
    /// Its order of creation: older first.
    seq: u64,
}

/// A move of the store (see the module documentation).
pub(crate) enum AheadMove {
    /// Tab `tab` (at generation `generation`) asks to fetch `path` ahead.
    Start {
        tab: TabId,
        path: String,
        generation: u64,
    },
    /// The fetch of `ticket` brought back `held`.
    Arrived { ticket: Ticket, held: Held },
    /// The server declined the fetch of `ticket`.
    Declined(Ticket),
    /// The fetch of `ticket` ended without an answer to hold.
    Failed { ticket: Ticket, reason: DropReason },
    /// Tab `tab` (at generation `generation`) follows a link to `path`: its held answer, if
    /// any.
    Take {
        tab: TabId,
        path: String,
        generation: u64,
    },
    /// Tab `tab` left its page, or closed: its entries go.
    Left(TabId),
    /// Tab `tab` needs `bytes` back: its held answers are dropped, oldest first, until it got
    /// them (or holds none).
    Trim { tab: TabId, bytes: usize },
    /// Fetching ahead was turned off: every entry goes.
    Clear,
}

/// What [`AheadStore::apply`] gives back.
pub(crate) enum AheadOutcome {
    /// The move applied, or changed nothing.
    Done,
    /// A fetch may start, with this claim.
    Started(Ticket),
    /// It may not.
    Refused(NotFetched),
    /// A held answer, for the link followed.
    Taken(Rc<Held>),
}

/// Every tab's targets fetched ahead: see the module documentation.
#[derive(Default)]
pub(crate) struct AheadStore {
    entries: BTreeMap<(TabId, String), Entry>,
    /// Each tab's generation: moved on by every [`AheadMove::Left`].
    generations: HashMap<TabId, u64>,
    next_seq: u64,
}

impl fmt::Debug for AheadStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AheadStore")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl AheadStore {
    /// Tab `tab`'s generation.
    pub(crate) fn generation(&self, tab: TabId) -> u64 {
        self.generations.get(&tab).copied().unwrap_or(0)
    }

    /// The one place an entry moves, at `now` on the runtime's clock.
    pub(crate) fn apply(
        &mut self,
        mv: AheadMove,
        now: Duration,
        limits: &AheadLimits,
    ) -> AheadOutcome {
        self.sweep(now, limits);
        match mv {
            AheadMove::Start {
                tab,
                path,
                generation,
            } => {
                if generation != self.generation(tab) {
                    return AheadOutcome::Refused(NotFetched::NotShowing);
                }
                let key = (tab, path);
                if let Some(e) = self.entries.get(&key) {
                    return AheadOutcome::Refused(match e.state {
                        State::Fetching => NotFetched::InFlight,
                        State::Held(_) => NotFetched::AlreadyHeld,
                        State::Used | State::Dropped(_) | State::Declined => NotFetched::TooSoon,
                    });
                }
                let in_flight = |t: Option<TabId>| {
                    self.entries
                        .iter()
                        .filter(|((owner, _), e)| {
                            matches!(e.state, State::Fetching) && t.is_none_or(|t| t == *owner)
                        })
                        .count()
                };
                if in_flight(Some(tab)) >= limits.max_in_flight_per_tab
                    || in_flight(None) >= limits.max_in_flight
                {
                    return AheadOutcome::Refused(NotFetched::Busy);
                }
                if self.entries.len() >= limits.max_entries && !self.forget_oldest_finished() {
                    return AheadOutcome::Refused(NotFetched::Busy);
                }
                self.next_seq += 1;
                let seq = self.next_seq;
                let ticket = Ticket {
                    tab,
                    path: key.1.clone(),
                    generation,
                    seq,
                };
                self.entries.insert(
                    key,
                    Entry {
                        state: State::Fetching,
                        since: now,
                        seq,
                    },
                );
                AheadOutcome::Started(ticket)
            }
            AheadMove::Arrived { ticket, held } => {
                let Some(e) = self.claimed(&ticket) else {
                    return AheadOutcome::Done;
                };
                if held.bytes > limits.max_held_bytes_per_tab || held.bytes > limits.max_held_bytes
                {
                    *e = Entry {
                        state: State::Dropped(DropReason::TooLarge),
                        since: now,
                        seq: e.seq,
                    };
                    return AheadOutcome::Done;
                }
                *e = Entry {
                    state: State::Held(Rc::new(held)),
                    since: now,
                    seq: e.seq,
                };
                self.keep_within(ticket.tab, now, limits);
                AheadOutcome::Done
            }
            AheadMove::Declined(ticket) => {
                if let Some(e) = self.claimed(&ticket) {
                    e.state = State::Declined;
                    e.since = now;
                }
                AheadOutcome::Done
            }
            AheadMove::Failed { ticket, reason } => {
                if let Some(e) = self.claimed(&ticket) {
                    e.state = State::Dropped(reason);
                    e.since = now;
                }
                AheadOutcome::Done
            }
            AheadMove::Take {
                tab,
                path,
                generation,
            } => {
                if generation != self.generation(tab) {
                    return AheadOutcome::Done;
                }
                let Some(e) = self.entries.get_mut(&(tab, path)) else {
                    return AheadOutcome::Done;
                };
                let State::Held(held) = &e.state else {
                    return AheadOutcome::Done;
                };
                let held = held.clone();
                e.state = State::Used;
                e.since = now;
                AheadOutcome::Taken(held)
            }
            AheadMove::Left(tab) => {
                *self.generations.entry(tab).or_insert(0) += 1;
                self.entries.retain(|(owner, _), _| *owner != tab);
                AheadOutcome::Done
            }
            AheadMove::Trim { tab, bytes } => {
                let mut freed = 0;
                while freed < bytes {
                    let Some(oldest) = self.oldest_held(|owner| owner == tab) else {
                        break;
                    };
                    freed += self.drop_held(&oldest, DropReason::Memory, now);
                }
                AheadOutcome::Done
            }
            AheadMove::Clear => {
                for (tab, _) in std::mem::take(&mut self.entries).into_keys() {
                    *self.generations.entry(tab).or_insert(0) += 1;
                }
                AheadOutcome::Done
            }
        }
    }

    /// The entry `ticket` claims, if it still stands as the ticket left it.
    fn claimed(&mut self, ticket: &Ticket) -> Option<&mut Entry> {
        if ticket.generation != self.generation(ticket.tab) {
            return None;
        }
        self.entries
            .get_mut(&(ticket.tab, ticket.path.clone()))
            .filter(|e| e.seq == ticket.seq && matches!(e.state, State::Fetching))
    }

    /// Ends what time ended: held answers past their lifetime are dropped, and finished
    /// entries past the refetch interval go.
    fn sweep(&mut self, now: Duration, limits: &AheadLimits) {
        let mut gone = Vec::new();
        for (key, e) in &mut self.entries {
            let age = now.saturating_sub(e.since);
            match e.state {
                State::Held(_) if age >= limits.lifetime => {
                    e.state = State::Dropped(DropReason::Expired);
                    e.since = now;
                }
                State::Used | State::Dropped(_) | State::Declined
                    if age >= limits.refetch_after =>
                {
                    gone.push(key.clone());
                }
                _ => {}
            }
        }
        for key in gone {
            self.entries.remove(&key);
        }
    }

    /// Drops held answers, oldest first, until `tab` and every tab together are within the
    /// bounds on held answers and bytes.
    fn keep_within(&mut self, tab: TabId, now: Duration, limits: &AheadLimits) {
        loop {
            let (count, bytes) = self.held(Some(tab));
            if count <= limits.max_held_per_tab && bytes <= limits.max_held_bytes_per_tab {
                break;
            }
            let Some(oldest) = self.oldest_held(|owner| owner == tab) else {
                break;
            };
            self.drop_held(&oldest, DropReason::Displaced, now);
        }
        loop {
            let (count, bytes) = self.held(None);
            if count <= limits.max_held && bytes <= limits.max_held_bytes {
                break;
            }
            let Some(oldest) = self.oldest_held(|_| true) else {
                break;
            };
            self.drop_held(&oldest, DropReason::Displaced, now);
        }
    }

    /// The oldest held answer of a tab `of` accepts.
    fn oldest_held(&self, of: impl Fn(TabId) -> bool) -> Option<(TabId, String)> {
        self.entries
            .iter()
            .filter(|((owner, _), e)| of(*owner) && matches!(e.state, State::Held(_)))
            .min_by_key(|(_, e)| (e.since, e.seq))
            .map(|(key, _)| key.clone())
    }

    /// Drops the held answer at `key`: its bytes.
    fn drop_held(&mut self, key: &(TabId, String), why: DropReason, now: Duration) -> usize {
        let Some(e) = self.entries.get_mut(key) else {
            return 0;
        };
        let bytes = match &e.state {
            State::Held(h) => h.bytes,
            _ => return 0,
        };
        e.state = State::Dropped(why);
        e.since = now;
        bytes
    }

    /// Forgets the oldest finished entry (used, dropped or declined), if there is one.
    fn forget_oldest_finished(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|(_, e)| matches!(e.state, State::Used | State::Dropped(_) | State::Declined))
            .min_by_key(|(_, e)| (e.since, e.seq))
            .map(|(key, _)| key.clone());
        oldest.is_some_and(|key| self.entries.remove(&key).is_some())
    }

    /// How many answers are held, and their bytes: by `tab`, or by every tab.
    pub(crate) fn held(&self, tab: Option<TabId>) -> (usize, usize) {
        self.entries
            .iter()
            .filter(|((owner, _), _)| tab.is_none_or(|t| t == *owner))
            .filter_map(|(_, e)| match &e.state {
                State::Held(h) => Some(h.bytes),
                _ => None,
            })
            .fold((0, 0), |(n, b), bytes| (n + 1, b + bytes))
    }

    /// Tab `tab`'s entries, as they stand at `now`, oldest first.
    pub(crate) fn entries(
        &mut self,
        tab: TabId,
        now: Duration,
        limits: &AheadLimits,
    ) -> Vec<AheadEntry> {
        self.sweep(now, limits);
        let mut out: Vec<(u64, AheadEntry)> = self
            .entries
            .iter()
            .filter(|((owner, _), _)| *owner == tab)
            .map(|((_, path), e)| {
                let phase = match &e.state {
                    State::Fetching => AheadPhase::Fetching,
                    State::Held(h) => AheadPhase::Held { bytes: h.bytes },
                    State::Used => AheadPhase::Used,
                    State::Dropped(why) => AheadPhase::Dropped(why.clone()),
                    State::Declined => AheadPhase::Declined,
                };
                (
                    e.seq,
                    AheadEntry {
                        path: path.clone(),
                        phase,
                    },
                )
            })
            .collect();
        out.sort_by_key(|(seq, _)| *seq);
        out.into_iter().map(|(_, e)| e).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: TabId = TabId(1);
    const U: TabId = TabId(2);

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn start(store: &mut AheadStore, tab: TabId, path: &str, now: Duration) -> Ticket {
        let generation = store.generation(tab);
        match store.apply(
            AheadMove::Start {
                tab,
                path: path.into(),
                generation,
            },
            now,
            &AheadLimits::DEFAULT,
        ) {
            AheadOutcome::Started(t) => t,
            AheadOutcome::Refused(why) => panic!("{path}: {why}"),
            _ => panic!("{path}"),
        }
    }

    fn refused(store: &mut AheadStore, tab: TabId, path: &str, now: Duration) -> NotFetched {
        let generation = store.generation(tab);
        match store.apply(
            AheadMove::Start {
                tab,
                path: path.into(),
                generation,
            },
            now,
            &AheadLimits::DEFAULT,
        ) {
            AheadOutcome::Refused(why) => why,
            _ => panic!("{path} started"),
        }
    }

    fn held(path: &str, bytes: usize) -> Held {
        Held {
            path: path.into(),
            page: HeldPage::Frame(vec![0; bytes].into()),
            bytes,
        }
    }

    fn arrive(store: &mut AheadStore, ticket: Ticket, bytes: usize, now: Duration) {
        let path = ticket.path.clone();
        store.apply(
            AheadMove::Arrived {
                ticket,
                held: held(&path, bytes),
            },
            now,
            &AheadLimits::DEFAULT,
        );
    }

    fn take(store: &mut AheadStore, tab: TabId, path: &str, now: Duration) -> Option<Rc<Held>> {
        let generation = store.generation(tab);
        match store.apply(
            AheadMove::Take {
                tab,
                path: path.into(),
                generation,
            },
            now,
            &AheadLimits::DEFAULT,
        ) {
            AheadOutcome::Taken(h) => Some(h),
            _ => None,
        }
    }

    fn phases(store: &mut AheadStore, tab: TabId, now: Duration) -> Vec<(String, &'static str)> {
        store
            .entries(tab, now, &AheadLimits::DEFAULT)
            .into_iter()
            .map(|e| (e.path, e.phase.name()))
            .collect()
    }

    #[test]
    fn a_target_is_fetched_held_and_used_once() {
        let mut store = AheadStore::default();
        let ticket = start(&mut store, T, "/a", s(0));
        assert_eq!(refused(&mut store, T, "/a", s(0)), NotFetched::InFlight);
        arrive(&mut store, ticket, 10, s(1));
        assert_eq!(refused(&mut store, T, "/a", s(1)), NotFetched::AlreadyHeld);
        assert_eq!(store.held(Some(T)), (1, 10));
        assert_eq!(take(&mut store, U, "/a", s(2)), None, "another tab's");
        assert_eq!(take(&mut store, T, "/a", s(2)).unwrap().bytes, 10);
        assert_eq!(take(&mut store, T, "/a", s(2)), None, "used once");
        assert_eq!(phases(&mut store, T, s(2)), [("/a".into(), "used")]);
        // Not fetched again until the refetch interval is over.
        assert_eq!(refused(&mut store, T, "/a", s(5)), NotFetched::TooSoon);
        start(&mut store, T, "/a", s(12));
    }

    #[test]
    fn a_late_answer_lands_nowhere() {
        let mut store = AheadStore::default();
        let ticket = start(&mut store, T, "/a", s(0));
        store.apply(AheadMove::Left(T), s(1), &AheadLimits::DEFAULT);
        arrive(&mut store, ticket.clone(), 10, s(2));
        assert_eq!(store.held(None), (0, 0));
        assert!(phases(&mut store, T, s(2)).is_empty());
        // Nor on a newer entry for the same target.
        let newer = start(&mut store, T, "/a", s(3));
        arrive(&mut store, ticket, 10, s(3));
        assert_eq!(phases(&mut store, T, s(3)), [("/a".into(), "fetching")]);
        arrive(&mut store, newer, 10, s(4));
        assert_eq!(store.held(Some(T)), (1, 10));
    }

    #[test]
    fn every_limit_holds_and_the_oldest_goes_first() {
        let limits = AheadLimits::DEFAULT;
        let mut store = AheadStore::default();
        // In flight: per tab, then in all.
        let a = start(&mut store, T, "/a", s(0));
        let b = start(&mut store, T, "/b", s(0));
        assert_eq!(refused(&mut store, T, "/c", s(0)), NotFetched::Busy);
        let others: Vec<Ticket> = (0..4)
            .map(|i| start(&mut store, TabId(10 + i / 2), &format!("/o{i}"), s(0)))
            .collect();
        assert_eq!(refused(&mut store, U, "/u", s(0)), NotFetched::Busy);
        arrive(&mut store, a, 10, s(1));
        arrive(&mut store, b, 10, s(2));
        for t in others {
            store.apply(
                AheadMove::Failed {
                    ticket: t,
                    reason: DropReason::Failed("no".into()),
                },
                s(2),
                &limits,
            );
        }
        // Held per tab by count: the ninth displaces the oldest.
        for i in 0..7 {
            let t = start(&mut store, T, &format!("/h{i}"), s(3));
            arrive(&mut store, t, 10, s(3 + i));
        }
        assert_eq!(store.held(Some(T)).0, 8);
        assert!(
            take(&mut store, T, "/a", s(10)).is_none(),
            "the oldest went"
        );
        assert!(take(&mut store, T, "/b", s(10)).is_some());
        // Held per tab by bytes: a big one displaces old ones; one too big alone is dropped.
        let big = start(&mut store, T, "/big", s(11));
        arrive(&mut store, big, limits.max_held_bytes_per_tab - 15, s(11));
        assert_eq!(store.held(Some(T)), (2, limits.max_held_bytes_per_tab - 5));
        let huge = start(&mut store, T, "/huge", s(12));
        arrive(&mut store, huge, limits.max_held_bytes_per_tab + 1, s(12));
        assert!(phases(&mut store, T, s(12)).contains(&("/huge".into(), "dropped")));
        // Lifetime: dropped once held past it, never handed out.
        assert!(take(&mut store, T, "/big", s(11 + 30)).is_none());
        assert_eq!(store.held(None), (0, 0));
    }

    #[test]
    fn the_total_bounds_hold_across_tabs() {
        let limits = AheadLimits::DEFAULT
            .with_held(8, 3)
            .with_held_bytes(100, 25);
        let mut store = AheadStore::default();
        for (i, tab) in [T, U, TabId(3), TabId(4)].into_iter().enumerate() {
            let generation = store.generation(tab);
            let AheadOutcome::Started(t) = store.apply(
                AheadMove::Start {
                    tab,
                    path: "/p".into(),
                    generation,
                },
                s(i as u64),
                &limits,
            ) else {
                panic!()
            };
            store.apply(
                AheadMove::Arrived {
                    ticket: t,
                    held: held("/p", 10),
                },
                s(i as u64),
                &limits,
            );
        }
        // Bytes (25) allow two: the two oldest went.
        assert_eq!(store.held(None), (2, 20));
        assert_eq!(store.held(Some(T)), (0, 0));
        assert_eq!(store.held(Some(TabId(4))), (1, 10));
    }

    #[test]
    fn memory_trims_held_answers_oldest_first() {
        let mut store = AheadStore::default();
        for (i, p) in ["/a", "/b", "/c"].into_iter().enumerate() {
            let t = start(&mut store, T, p, s(i as u64));
            arrive(&mut store, t, 10, s(i as u64));
            // Two in flight at most: each ends before the next.
        }
        store.apply(
            AheadMove::Trim { tab: T, bytes: 15 },
            s(3),
            &AheadLimits::DEFAULT,
        );
        assert_eq!(
            phases(&mut store, T, s(3)),
            [
                ("/a".into(), "dropped"),
                ("/b".into(), "dropped"),
                ("/c".into(), "held")
            ]
        );
    }

    #[test]
    fn finished_entries_are_bounded() {
        let limits = AheadLimits::DEFAULT.with_max_entries(2);
        let mut store = AheadStore::default();
        let mut go = |path: &str, now| {
            let generation = store.generation(T);
            store.apply(
                AheadMove::Start {
                    tab: T,
                    path: path.into(),
                    generation,
                },
                now,
                &limits,
            )
        };
        let AheadOutcome::Started(a) = go("/a", s(0)) else {
            panic!()
        };
        let AheadOutcome::Started(_b) = go("/b", s(0)) else {
            panic!()
        };
        // Both in flight: nothing to forget.
        assert!(matches!(
            go("/c", s(0)),
            AheadOutcome::Refused(NotFetched::Busy)
        ));
        store.apply(AheadMove::Declined(a), s(1), &limits);
        let mut go = |path: &str, now| {
            let generation = store.generation(T);
            store.apply(
                AheadMove::Start {
                    tab: T,
                    path: path.into(),
                    generation,
                },
                now,
                &limits,
            )
        };
        assert!(matches!(go("/c", s(1)), AheadOutcome::Started(_)));
    }
}
