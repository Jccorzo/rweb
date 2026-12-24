//! The web surfaces of one window: which are live, which are hibernated, which are visible.
//!
//! A surface is [`SurfaceState::Live`] (a web view exists and keeps its page),
//! [`SurfaceState::Hibernated`] (the web view is gone; its address and scroll offset are kept
//! so it can be made again) or [`SurfaceState::Closed`] (gone for good; no move leaves it).
//! A [`SurfacePool`] holds them, and [`SurfacePool::apply`] is the one function that moves
//! them: it changes the pool and returns the [`Effect`]s a backend must carry out, in order.
//!
//! - **Shown**: up to [`MAX_SHOWN_SURFACES`] surfaces at once, those whose tabs are on the
//!   screen ([`SurfaceMove::SetShown`], or [`SurfaceMove::Show`] for one alone). A move that
//!   would show more, or one that is closed, is refused whole.
//! - **In flight**: a surface whose tab moves on or off the screen
//!   ([`SurfaceMove::SetInFlight`]). A web view is above everything the window draws, so it
//!   hides while the window draws the tab moving; the other surfaces stay as they are. The
//!   mark goes when the tab lands, when others are shown without it, and when the surface
//!   hides or closes.
//! - **Visible** is computed, never stored: a surface is visible when it is live, shown, not in
//!   flight, and no overlay is open over the page area (the count comes in with
//!   [`SurfaceMove::Overlays`]; the window owns it). Each move compares visibility before and
//!   after and emits [`Effect::SetVisible`] for the web views that stay and changed.
//! - **Hibernation**: at most `max_hidden_live` live surfaces (8 by default) are not shown;
//!   past that, the least recently used (shown, opened or navigated) is hibernated. One shown
//!   is never hibernated.
//! - **Waking**: showing or navigating a hibernated surface makes a new web view, with a new
//!   [`SurfaceGeneration`], at the kept address and scroll offset (or at the new address).
//! - **Generations**: what a surface reports ([`SurfaceMove::Committed`],
//!   [`SurfaceMove::Scrolled`]) is applied only when it comes from the current generation;
//!   anything from an older one is [`MoveError::Stale`] and changes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rweb_protocol::url::MAX_URL_BYTES;

use crate::surface::{Scroll, SurfaceGeneration};

/// How many live surfaces may be hidden at once by default.
pub const DEFAULT_MAX_HIDDEN_LIVE: usize = 8;

/// How many surfaces may be shown at once.
pub const MAX_SHOWN_SURFACES: usize = 4;

/// A surface of a [`SurfacePool`]; made only by the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(u64);

impl fmt::Display for SurfaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "surface {}", self.0)
    }
}

/// Where a surface is in its life.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceState {
    /// A web view exists.
    Live {
        /// The generation of that web view.
        generation: SurfaceGeneration,
        /// The page it shows (last reported, or asked for).
        url: String,
        /// The page's scroll offset (last reported).
        scroll: Scroll,
    },
    /// No web view; it is made again, here, when needed.
    Hibernated {
        /// The page it showed.
        url: String,
        /// Where that page was scrolled.
        scroll: Scroll,
    },
    /// Gone for good.
    Closed,
}

/// A move of the pool.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceMove {
    /// A new surface at `url`, live; the only one shown when `show` (its tab is in front), so
    /// it is made visible and never counts as a hidden one.
    Open {
        /// The first page.
        url: String,
        /// Where to scroll it once loaded (zero for the top; a page the history comes back
        /// to is put where it was).
        scroll: Scroll,
        /// Whether it is the one shown.
        show: bool,
    },
    /// A new surface at `url`, live and shown beside those shown already (its tab is one of
    /// several on the screen); it never counts as a hidden one either.
    OpenBeside {
        /// The first page.
        url: String,
        /// Where to scroll it once loaded.
        scroll: Scroll,
        /// Whether its tab is still in flight (see [`SurfaceMove::SetInFlight`]).
        flying: bool,
    },
    /// Its tab became the one shown (any other surface is no longer shown).
    Show(SurfaceId),
    /// Its tab is no longer shown.
    Hide(SurfaceId),
    /// These surfaces are the ones shown, each in its own place, and no other is: at most
    /// [`MAX_SHOWN_SURFACES`], none of them closed.
    SetShown(BTreeSet<SurfaceId>),
    /// Its tab started moving on or off the screen, or landed. It may start before the surface
    /// is shown, so one that flies in is not seen before it lands; one that is not among those
    /// shown next has landed.
    SetInFlight {
        /// The surface.
        id: SurfaceId,
        /// Whether its tab is in flight.
        flying: bool,
    },
    /// The browser sends it to `url` (waking it if hibernated).
    Navigate {
        /// The surface.
        id: SurfaceId,
        /// Where to.
        url: String,
    },
    /// The surface reported that its top frame now shows `url`.
    Committed {
        /// The surface.
        id: SurfaceId,
        /// The web view that reported it.
        generation: SurfaceGeneration,
        /// The page.
        url: String,
    },
    /// The surface reported its page's scroll offset.
    Scrolled {
        /// The surface.
        id: SurfaceId,
        /// The web view that reported it.
        generation: SurfaceGeneration,
        /// The offset.
        scroll: Scroll,
    },
    /// It is no longer needed: its tab closed, or its tab went back to the Rust engine.
    Close(SurfaceId),
    /// The number of overlays open over the page area changed.
    Overlays(usize),
}

/// What a backend does for a move, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Make a web view for `id` with this generation, load `url`, restore `scroll` once
    /// loaded, and show it or not.
    Create {
        /// The surface.
        id: SurfaceId,
        /// The new web view's generation.
        generation: SurfaceGeneration,
        /// The page to load.
        url: String,
        /// Where to scroll it.
        scroll: Scroll,
        /// Whether it starts visible.
        visible: bool,
    },
    /// Send the web view to `url`.
    Navigate {
        /// The surface.
        id: SurfaceId,
        /// Its web view.
        generation: SurfaceGeneration,
        /// Where to.
        url: String,
    },
    /// Show or hide the web view.
    SetVisible {
        /// The surface.
        id: SurfaceId,
        /// Its web view.
        generation: SurfaceGeneration,
        /// Shown or not.
        visible: bool,
    },
    /// Drop the web view; the pool keeps its address and scroll offset.
    Hibernate {
        /// The surface.
        id: SurfaceId,
        /// The web view to drop.
        generation: SurfaceGeneration,
    },
    /// Close the web view for good.
    Destroy {
        /// The surface.
        id: SurfaceId,
        /// The web view to close.
        generation: SurfaceGeneration,
    },
}

/// What a move did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transition {
    /// The surface [`SurfaceMove::Open`] or [`SurfaceMove::OpenBeside`] made.
    pub opened: Option<SurfaceId>,
    /// What the backend does, in order.
    pub effects: Vec<Effect>,
}

/// Why a move changed nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveError {
    /// The surface is closed.
    Closed(SurfaceId),
    /// The report comes from a web view that is no longer the surface's.
    Stale {
        /// The surface.
        id: SurfaceId,
        /// The generation that reported.
        generation: SurfaceGeneration,
    },
    /// The address is longer than [`MAX_URL_BYTES`].
    UrlTooLong,
    /// More surfaces would be shown at once than may be.
    TooManyShown {
        /// How many would be.
        count: usize,
        /// How many may be.
        max: usize,
    },
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed(id) => write!(f, "{id} is closed"),
            Self::Stale { id, generation } => write!(
                f,
                "a report from web view {} of {id}, which is no longer current",
                generation.get()
            ),
            Self::UrlTooLong => write!(f, "the address is longer than {MAX_URL_BYTES} bytes"),
            Self::TooManyShown { count, max } => write!(
                f,
                "{count} web pages cannot be shown at once: {max} is the most"
            ),
        }
    }
}

impl std::error::Error for MoveError {}

/// A surface the pool holds (a closed one is not held).
#[derive(Clone, Debug)]
enum Held {
    Live {
        generation: SurfaceGeneration,
        url: String,
        scroll: Scroll,
    },
    Hibernated {
        url: String,
        scroll: Scroll,
    },
}

#[derive(Clone, Debug)]
struct Entry {
    held: Held,
    /// When it was last shown, opened or navigated.
    last_used: u64,
}

/// The web surfaces of one window. See the module documentation.
#[derive(Clone, Debug)]
pub struct SurfacePool {
    entries: BTreeMap<SurfaceId, Entry>,
    shown: BTreeSet<SurfaceId>,
    in_flight: BTreeSet<SurfaceId>,
    overlays: usize,
    max_hidden_live: usize,
    next_id: u64,
    next_generation: u64,
    clock: u64,
}

impl Default for SurfacePool {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_HIDDEN_LIVE)
    }
}

impl SurfacePool {
    /// An empty pool that keeps at most `max_hidden_live` live surfaces hidden.
    pub fn new(max_hidden_live: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            shown: BTreeSet::new(),
            in_flight: BTreeSet::new(),
            overlays: 0,
            max_hidden_live,
            next_id: 0,
            next_generation: 0,
            clock: 0,
        }
    }

    /// Where `id` is in its life.
    pub fn state(&self, id: SurfaceId) -> SurfaceState {
        match self.entries.get(&id).map(|e| &e.held) {
            Some(Held::Live {
                generation,
                url,
                scroll,
            }) => SurfaceState::Live {
                generation: *generation,
                url: url.clone(),
                scroll: *scroll,
            },
            Some(Held::Hibernated { url, scroll }) => SurfaceState::Hibernated {
                url: url.clone(),
                scroll: *scroll,
            },
            None => SurfaceState::Closed,
        }
    }

    /// The generation of `id`'s web view, if it is live.
    pub fn generation(&self, id: SurfaceId) -> Option<SurfaceGeneration> {
        match self.entries.get(&id).map(|e| &e.held) {
            Some(Held::Live { generation, .. }) => Some(*generation),
            _ => None,
        }
    }

    /// Whether `id` is visible: live, its tab shown and not in flight, and no overlay open.
    pub fn is_visible(&self, id: SurfaceId) -> bool {
        self.overlays == 0
            && self.shown.contains(&id)
            && !self.in_flight.contains(&id)
            && self.generation(id).is_some()
    }

    /// The surface whose tab is shown, when it is the only one (see
    /// [`SurfacePool::all_shown`]).
    pub fn shown(&self) -> Option<SurfaceId> {
        match self.shown.len() {
            1 => self.shown.first().copied(),
            _ => None,
        }
    }

    /// Every surface whose tab is shown, visible or not.
    pub fn all_shown(&self) -> &BTreeSet<SurfaceId> {
        &self.shown
    }

    /// How many live surfaces are not shown.
    pub fn hidden_live(&self) -> usize {
        self.entries
            .iter()
            .filter(|(id, e)| matches!(e.held, Held::Live { .. }) && !self.shown.contains(id))
            .count()
    }

    /// Applies `mv`: the one place surfaces change state. See the module documentation.
    pub fn apply(&mut self, mv: SurfaceMove) -> Result<Transition, MoveError> {
        let before = self.visibility();
        let mut transition = Transition::default();
        let effects = &mut transition.effects;
        match mv {
            SurfaceMove::Open { url, scroll, show } => {
                check_url(&url)?;
                let id = self.open(url, scroll, effects);
                transition.opened = Some(id);
                if show {
                    self.set_shown(BTreeSet::from([id]));
                }
            }
            SurfaceMove::OpenBeside {
                url,
                scroll,
                flying,
            } => {
                check_url(&url)?;
                check_shown(self.shown.len() + 1)?;
                let id = self.open(url, scroll, effects);
                transition.opened = Some(id);
                self.shown.insert(id);
                if flying {
                    self.in_flight.insert(id);
                }
            }
            SurfaceMove::Show(id) => self.show(BTreeSet::from([id]), effects)?,
            SurfaceMove::SetShown(ids) => self.show(ids, effects)?,
            SurfaceMove::Hide(id) => {
                self.held(id)?;
                self.shown.remove(&id);
                self.in_flight.remove(&id);
            }
            SurfaceMove::SetInFlight { id, flying } => {
                self.held(id)?;
                if flying {
                    self.in_flight.insert(id);
                } else {
                    self.in_flight.remove(&id);
                }
            }
            SurfaceMove::Navigate { id, url } => {
                check_url(&url)?;
                self.held(id)?;
                self.touch(id);
                match self.held_mut(id)? {
                    Held::Live {
                        generation,
                        url: current,
                        scroll,
                    } => {
                        current.clone_from(&url);
                        *scroll = Scroll::default();
                        effects.push(Effect::Navigate {
                            id,
                            generation: *generation,
                            url,
                        });
                    }
                    Held::Hibernated { .. } => self.wake(id, Some(url), effects),
                }
            }
            SurfaceMove::Committed {
                id,
                generation,
                url,
            } => {
                check_url(&url)?;
                let (current, scroll) = self.live_of(id, generation)?;
                if *current != url {
                    *current = url;
                    *scroll = Scroll::default();
                }
            }
            SurfaceMove::Scrolled {
                id,
                generation,
                scroll,
            } => {
                *self.live_of(id, generation)?.1 = scroll;
            }
            SurfaceMove::Close(id) => {
                let entry = self.entries.remove(&id).ok_or(MoveError::Closed(id))?;
                self.shown.remove(&id);
                self.in_flight.remove(&id);
                if let Held::Live { generation, .. } = entry.held {
                    effects.push(Effect::Destroy { id, generation });
                }
            }
            SurfaceMove::Overlays(n) => self.overlays = n,
        }
        self.hibernate_beyond_cap(effects);
        // A web view made by this move starts as it should be, and one dropped by it is not
        // hidden first; the others change as needed: hidden ones first, so one that goes never
        // shows over one that comes.
        for effect in effects.iter_mut() {
            if let Effect::Create { id, visible, .. } = effect {
                *visible = self.is_visible(*id);
            }
        }
        let after = self.visibility();
        let (before, after) = (&before, &after);
        let changed = |want: bool| {
            after
                .iter()
                .filter(move |(id, (generation, visible))| {
                    *visible == want
                        && before
                            .get(id)
                            .is_some_and(|(g, v)| g == generation && v != visible)
                })
                .map(|(id, (generation, visible))| Effect::SetVisible {
                    id: *id,
                    generation: *generation,
                    visible: *visible,
                })
                .collect::<Vec<_>>()
        };
        let hide = changed(false);
        let show = changed(true);
        transition.effects = hide
            .into_iter()
            .chain(std::mem::take(&mut transition.effects))
            .chain(show)
            .collect();
        Ok(transition)
    }

    /// A new live surface, not shown.
    fn open(&mut self, url: String, scroll: Scroll, effects: &mut Vec<Effect>) -> SurfaceId {
        let id = SurfaceId(self.next_id);
        self.next_id += 1;
        let generation = self.new_generation();
        let last_used = self.tick();
        effects.push(create(id, generation, url.clone(), scroll));
        self.entries.insert(
            id,
            Entry {
                held: Held::Live {
                    generation,
                    url,
                    scroll,
                },
                last_used,
            },
        );
        id
    }

    /// Shows `ids` and no other, waking those that sleep; nothing changes when one is closed
    /// or they are too many.
    fn show(
        &mut self,
        ids: BTreeSet<SurfaceId>,
        effects: &mut Vec<Effect>,
    ) -> Result<(), MoveError> {
        check_shown(ids.len())?;
        for id in &ids {
            self.held(*id)?;
        }
        for id in &ids {
            self.touch(*id);
            self.wake(*id, None, effects);
        }
        self.set_shown(ids);
        Ok(())
    }

    /// `ids` are the ones shown now. Any other has nowhere to land: its flight is over.
    fn set_shown(&mut self, ids: BTreeSet<SurfaceId>) {
        self.in_flight.retain(|id| ids.contains(id));
        self.shown = ids;
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn new_generation(&mut self) -> SurfaceGeneration {
        self.next_generation += 1;
        SurfaceGeneration::new(self.next_generation)
    }

    fn touch(&mut self, id: SurfaceId) {
        let now = self.tick();
        if let Some(e) = self.entries.get_mut(&id) {
            e.last_used = now;
        }
    }

    fn held(&self, id: SurfaceId) -> Result<&Held, MoveError> {
        self.entries
            .get(&id)
            .map(|e| &e.held)
            .ok_or(MoveError::Closed(id))
    }

    fn held_mut(&mut self, id: SurfaceId) -> Result<&mut Held, MoveError> {
        self.entries
            .get_mut(&id)
            .map(|e| &mut e.held)
            .ok_or(MoveError::Closed(id))
    }

    /// The address and scroll offset of `id`'s live web view of `generation`.
    fn live_of(
        &mut self,
        id: SurfaceId,
        generation: SurfaceGeneration,
    ) -> Result<(&mut String, &mut Scroll), MoveError> {
        match self.held_mut(id)? {
            Held::Live {
                generation: g,
                url,
                scroll,
            } if *g == generation => Ok((url, scroll)),
            _ => Err(MoveError::Stale { id, generation }),
        }
    }

    /// Makes a hibernated `id` live again, at `url` (scrolled to the top) or where it was.
    fn wake(&mut self, id: SurfaceId, url: Option<String>, effects: &mut Vec<Effect>) {
        let Some(Held::Hibernated {
            url: kept,
            scroll: kept_scroll,
        }) = self.entries.get(&id).map(|e| e.held.clone())
        else {
            return;
        };
        let (url, scroll) = match url {
            Some(url) => (url, Scroll::default()),
            None => (kept, kept_scroll),
        };
        let generation = self.new_generation();
        effects.push(create(id, generation, url.clone(), scroll));
        if let Some(e) = self.entries.get_mut(&id) {
            e.held = Held::Live {
                generation,
                url,
                scroll,
            };
        }
    }

    /// Hibernates the least recently used hidden live surfaces until at most
    /// `max_hidden_live` remain. One made by this same move is simply not made.
    fn hibernate_beyond_cap(&mut self, effects: &mut Vec<Effect>) {
        while self.hidden_live() > self.max_hidden_live {
            let Some(victim) = self
                .entries
                .iter()
                .filter(|(id, e)| matches!(e.held, Held::Live { .. }) && !self.shown.contains(id))
                .min_by_key(|(id, e)| (e.last_used, **id))
                .map(|(id, _)| *id)
            else {
                return;
            };
            let Some(entry) = self.entries.get_mut(&victim) else {
                return;
            };
            let Held::Live {
                generation,
                url,
                scroll,
            } = entry.held.clone()
            else {
                return;
            };
            entry.held = Held::Hibernated { url, scroll };
            let made_now = effects
                .iter()
                .position(|e| matches!(e, Effect::Create { id, .. } if *id == victim));
            match made_now {
                Some(i) => {
                    effects.remove(i);
                }
                None => effects.push(Effect::Hibernate {
                    id: victim,
                    generation,
                }),
            }
        }
    }

    /// Each live surface's generation and visibility.
    fn visibility(&self) -> BTreeMap<SurfaceId, (SurfaceGeneration, bool)> {
        self.entries
            .iter()
            .filter_map(|(id, e)| match e.held {
                Held::Live { generation, .. } => Some((*id, (generation, self.is_visible(*id)))),
                Held::Hibernated { .. } => None,
            })
            .collect()
    }
}

fn create(id: SurfaceId, generation: SurfaceGeneration, url: String, scroll: Scroll) -> Effect {
    Effect::Create {
        id,
        generation,
        url,
        scroll,
        visible: false,
    }
}

fn check_url(url: &str) -> Result<(), MoveError> {
    if url.len() > MAX_URL_BYTES {
        Err(MoveError::UrlTooLong)
    } else {
        Ok(())
    }
}

fn check_shown(count: usize) -> Result<(), MoveError> {
    if count > MAX_SHOWN_SURFACES {
        Err(MoveError::TooManyShown {
            count,
            max: MAX_SHOWN_SURFACES,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(pool: &mut SurfacePool, url: &str) -> (SurfaceId, Vec<Effect>) {
        let t = pool
            .apply(SurfaceMove::Open {
                url: url.into(),
                scroll: Scroll::default(),
                show: false,
            })
            .unwrap();
        (t.opened.unwrap(), t.effects)
    }

    fn effects(pool: &mut SurfacePool, mv: SurfaceMove) -> Vec<Effect> {
        pool.apply(mv).unwrap().effects
    }

    fn generation(pool: &SurfacePool, id: SurfaceId) -> SurfaceGeneration {
        pool.generation(id).unwrap()
    }

    fn visible(id: SurfaceId, generation: SurfaceGeneration, visible: bool) -> Effect {
        Effect::SetVisible {
            id,
            generation,
            visible,
        }
    }

    const AT: Scroll = Scroll { x: 0.0, y: 640.0 };

    #[test]
    fn a_surface_opens_where_its_page_was_scrolled() {
        let mut pool = SurfacePool::default();
        let scroll = Scroll { x: 0.0, y: 640.0 };
        let t = pool
            .apply(SurfaceMove::Open {
                url: "https://a.test/doc".into(),
                scroll,
                show: false,
            })
            .unwrap();
        let id = t.opened.unwrap();
        assert!(matches!(
            &t.effects[..],
            [Effect::Create { scroll: s, visible: false, .. }] if *s == scroll
        ));
        assert!(matches!(
            pool.state(id),
            SurfaceState::Live { scroll: s, .. } if s == scroll
        ));
    }

    #[test]
    fn a_surface_opened_shown_is_made_visible_and_pushes_no_hidden_one_out() {
        let mut pool = SurfacePool::new(1);
        let (a, _) = open(&mut pool, "https://a.test/");
        pool.apply(SurfaceMove::Show(a)).unwrap();
        let (b, _) = open(&mut pool, "https://b.test/");
        pool.apply(SurfaceMove::Show(b)).unwrap();
        // `a` is the one hidden surface the cap keeps. A surface opened shown takes the
        // place of `b`, which is then the one hidden: `a` sleeps, not before.
        let t = pool
            .apply(SurfaceMove::Open {
                url: "https://c.test/".into(),
                scroll: Scroll::default(),
                show: true,
            })
            .unwrap();
        let c = t.opened.unwrap();
        assert!(pool.is_visible(c));
        assert!(matches!(
            t.effects
                .iter()
                .find(|e| matches!(e, Effect::Create { .. })),
            Some(Effect::Create { visible: true, .. })
        ));
        assert!(matches!(pool.state(a), SurfaceState::Hibernated { .. }));
        assert!(matches!(pool.state(b), SurfaceState::Live { .. }));
        assert!(!pool.is_visible(b));
    }

    #[test]
    fn open_show_hide_and_close() {
        let mut pool = SurfacePool::default();
        let (a, made) = open(&mut pool, "https://a.test/");
        let g = generation(&pool, a);
        assert_eq!(
            made,
            [Effect::Create {
                id: a,
                generation: g,
                url: "https://a.test/".into(),
                scroll: Scroll::default(),
                visible: false,
            }]
        );
        assert!(!pool.is_visible(a));
        assert_eq!(pool.hidden_live(), 1);

        assert_eq!(
            effects(&mut pool, SurfaceMove::Show(a)),
            [visible(a, g, true)]
        );
        assert!(pool.is_visible(a));
        assert_eq!(pool.shown(), Some(a));
        assert_eq!(pool.hidden_live(), 0);
        assert_eq!(
            effects(&mut pool, SurfaceMove::Show(a)),
            [],
            "already shown"
        );

        assert_eq!(
            effects(&mut pool, SurfaceMove::Hide(a)),
            [visible(a, g, false)]
        );
        assert_eq!(pool.shown(), None);
        assert_eq!(
            effects(&mut pool, SurfaceMove::Hide(a)),
            [],
            "already hidden"
        );

        effects(&mut pool, SurfaceMove::Show(a));
        assert_eq!(
            effects(&mut pool, SurfaceMove::Close(a)),
            [Effect::Destroy {
                id: a,
                generation: g
            }]
        );
        assert_eq!(pool.state(a), SurfaceState::Closed);
        assert_eq!(pool.shown(), None);
        assert!(!pool.is_visible(a));
    }

    #[test]
    fn switching_tabs_hides_the_old_surface_before_showing_the_new_one() {
        let mut pool = SurfacePool::default();
        let (a, _) = open(&mut pool, "https://a.test/");
        let (b, _) = open(&mut pool, "https://b.test/");
        let (ga, gb) = (generation(&pool, a), generation(&pool, b));
        assert_ne!(ga, gb);
        effects(&mut pool, SurfaceMove::Show(a));
        assert_eq!(
            effects(&mut pool, SurfaceMove::Show(b)),
            [visible(a, ga, false), visible(b, gb, true)]
        );
        assert!(!pool.is_visible(a) && pool.is_visible(b));
        // Hiding a surface that is not shown changes nothing.
        assert_eq!(effects(&mut pool, SurfaceMove::Hide(a)), []);
        assert_eq!(pool.shown(), Some(b));
    }

    #[test]
    fn overlays_hide_the_shown_surface_until_the_last_one_closes() {
        let mut pool = SurfacePool::default();
        let (a, _) = open(&mut pool, "https://a.test/");
        let g = generation(&pool, a);
        effects(&mut pool, SurfaceMove::Show(a));
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(1)),
            [visible(a, g, false)]
        );
        assert_eq!(effects(&mut pool, SurfaceMove::Overlays(2)), []);
        assert_eq!(effects(&mut pool, SurfaceMove::Overlays(1)), []);
        assert!(!pool.is_visible(a));
        assert_eq!(pool.shown(), Some(a), "still the one shown");
        assert_eq!(pool.hidden_live(), 0, "and not counted as hidden");
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(0)),
            [visible(a, g, true)]
        );
        // Showing a tab under an overlay keeps it hidden.
        effects(&mut pool, SurfaceMove::Overlays(1));
        let (b, _) = open(&mut pool, "https://b.test/");
        assert_eq!(effects(&mut pool, SurfaceMove::Show(b)), []);
        assert!(!pool.is_visible(b));
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(0)),
            [visible(b, generation(&pool, b), true)]
        );
    }

    #[test]
    fn hidden_live_surfaces_beyond_the_cap_hibernate_least_recently_used_first() {
        let mut pool = SurfacePool::new(2);
        let (a, _) = open(&mut pool, "https://a.test/");
        let (b, _) = open(&mut pool, "https://b.test/");
        effects(&mut pool, SurfaceMove::Show(a));
        let (c, _) = open(&mut pool, "https://c.test/");
        assert_eq!(pool.hidden_live(), 2);
        let gb = generation(&pool, b);
        // A third hidden one: b, used least recently, goes.
        let (d, made) = open(&mut pool, "https://d.test/");
        assert_eq!(
            made,
            [
                Effect::Create {
                    id: d,
                    generation: generation(&pool, d),
                    url: "https://d.test/".into(),
                    scroll: Scroll::default(),
                    visible: false,
                },
                Effect::Hibernate {
                    id: b,
                    generation: gb
                },
            ]
        );
        assert!(matches!(pool.state(b), SurfaceState::Hibernated { .. }));
        assert_eq!(pool.hidden_live(), 2);
        // Showing c and then a again leaves d the least recently used of the hidden ones.
        effects(&mut pool, SurfaceMove::Show(c));
        effects(&mut pool, SurfaceMove::Show(a));
        let (ga, gd) = (generation(&pool, a), generation(&pool, d));
        let woke = effects(&mut pool, SurfaceMove::Show(b));
        let gb = generation(&pool, b);
        assert_ne!(gb, ga);
        assert_eq!(
            woke,
            [
                visible(a, ga, false),
                Effect::Create {
                    id: b,
                    generation: gb,
                    url: "https://b.test/".into(),
                    scroll: Scroll::default(),
                    visible: true,
                },
                Effect::Hibernate {
                    id: d,
                    generation: gd
                },
            ]
        );
        assert!(matches!(pool.state(c), SurfaceState::Live { .. }));
        assert!(pool.is_visible(b));
        // The one shown is never hibernated, however long ago it was used.
        let mut pool = SurfacePool::new(0);
        let (a, _) = open(&mut pool, "https://a.test/");
        effects(&mut pool, SurfaceMove::Show(a));
        for i in 0..3 {
            let (_, made) = open(&mut pool, &format!("https://n{i}.test/"));
            assert_eq!(made, [], "made and hibernated at once: not made");
        }
        assert!(pool.is_visible(a));
        assert_eq!(pool.hidden_live(), 0);
        assert_eq!(
            SurfacePool::default().max_hidden_live,
            DEFAULT_MAX_HIDDEN_LIVE
        );
    }

    #[test]
    fn a_hibernated_surface_wakes_where_it_was_with_a_new_generation() {
        let mut pool = SurfacePool::new(0);
        let (a, _) = open(&mut pool, "https://a.test/");
        let (b, _) = open(&mut pool, "https://b.test/");
        effects(&mut pool, SurfaceMove::Show(a));
        let old = generation(&pool, a);
        effects(
            &mut pool,
            SurfaceMove::Committed {
                id: a,
                generation: old,
                url: "https://a.test/page".into(),
            },
        );
        effects(
            &mut pool,
            SurfaceMove::Scrolled {
                id: a,
                generation: old,
                scroll: AT,
            },
        );
        let away = effects(&mut pool, SurfaceMove::Show(b));
        assert!(
            away.contains(&Effect::Hibernate {
                id: a,
                generation: old
            }),
            "{away:?}"
        );
        assert_eq!(
            pool.state(a),
            SurfaceState::Hibernated {
                url: "https://a.test/page".into(),
                scroll: AT
            }
        );
        let back = effects(&mut pool, SurfaceMove::Show(a));
        let new = generation(&pool, a);
        assert_ne!(new, old);
        assert!(back.contains(&Effect::Create {
            id: a,
            generation: new,
            url: "https://a.test/page".into(),
            scroll: AT,
            visible: true,
        }));
        // What the old web view reports late changes nothing.
        for late in [
            SurfaceMove::Committed {
                id: a,
                generation: old,
                url: "https://a.test/late".into(),
            },
            SurfaceMove::Scrolled {
                id: a,
                generation: old,
                scroll: Scroll::default(),
            },
        ] {
            assert_eq!(
                pool.apply(late),
                Err(MoveError::Stale {
                    id: a,
                    generation: old
                })
            );
        }
        assert!(
            matches!(pool.state(a), SurfaceState::Live { ref url, .. } if url == "https://a.test/page")
        );
        // Reloading the same page keeps the offset; another page starts at the top.
        effects(
            &mut pool,
            SurfaceMove::Committed {
                id: a,
                generation: new,
                url: "https://a.test/page".into(),
            },
        );
        assert!(matches!(pool.state(a), SurfaceState::Live { scroll, .. } if scroll == AT));
        effects(
            &mut pool,
            SurfaceMove::Committed {
                id: a,
                generation: new,
                url: "https://a.test/next".into(),
            },
        );
        assert!(
            matches!(pool.state(a), SurfaceState::Live { scroll, .. } if scroll == Scroll::default())
        );
    }

    #[test]
    fn navigating_wakes_a_hibernated_surface_at_the_new_address() {
        let mut pool = SurfacePool::new(0);
        let (a, _) = open(&mut pool, "https://a.test/");
        let (b, _) = open(&mut pool, "https://b.test/");
        effects(&mut pool, SurfaceMove::Show(a));
        let ga = generation(&pool, a);
        assert_eq!(
            effects(
                &mut pool,
                SurfaceMove::Navigate {
                    id: a,
                    url: "https://a.test/2".into()
                }
            ),
            [Effect::Navigate {
                id: a,
                generation: ga,
                url: "https://a.test/2".into()
            }],
            "a live one just navigates"
        );
        assert!(matches!(pool.state(b), SurfaceState::Hibernated { .. }));
        effects(&mut pool, SurfaceMove::Show(b));
        // a is hibernated now; navigating it while hidden wakes it, then the cap of zero
        // hibernates it again at once, at the new address.
        let made = effects(
            &mut pool,
            SurfaceMove::Navigate {
                id: a,
                url: "https://a.test/3".into(),
            },
        );
        assert_eq!(made, []);
        assert_eq!(
            pool.state(a),
            SurfaceState::Hibernated {
                url: "https://a.test/3".into(),
                scroll: Scroll::default()
            }
        );
        // With room, it wakes and stays live, and the least recently used hidden one goes.
        let mut pool = SurfacePool::new(1);
        let (a, _) = open(&mut pool, "https://a.test/");
        effects(&mut pool, SurfaceMove::Show(a));
        let (b, _) = open(&mut pool, "https://b.test/");
        effects(&mut pool, SurfaceMove::Show(b));
        let (c, _) = open(&mut pool, "https://c.test/");
        effects(&mut pool, SurfaceMove::Show(c));
        assert!(matches!(pool.state(a), SurfaceState::Hibernated { .. }));
        let gb = generation(&pool, b);
        let woke = effects(
            &mut pool,
            SurfaceMove::Navigate {
                id: a,
                url: "https://a.test/x".into(),
            },
        );
        let ga = generation(&pool, a);
        assert_eq!(
            woke,
            [
                Effect::Create {
                    id: a,
                    generation: ga,
                    url: "https://a.test/x".into(),
                    scroll: Scroll::default(),
                    visible: false
                },
                Effect::Hibernate {
                    id: b,
                    generation: gb
                },
            ]
        );
    }

    #[test]
    fn no_move_leaves_closed() {
        let mut pool = SurfacePool::default();
        let (a, _) = open(&mut pool, "https://a.test/");
        let g = generation(&pool, a);
        effects(&mut pool, SurfaceMove::Close(a));
        for mv in [
            SurfaceMove::Show(a),
            SurfaceMove::Hide(a),
            SurfaceMove::Navigate {
                id: a,
                url: "https://a.test/".into(),
            },
            SurfaceMove::Committed {
                id: a,
                generation: g,
                url: "https://a.test/".into(),
            },
            SurfaceMove::Scrolled {
                id: a,
                generation: g,
                scroll: AT,
            },
            SurfaceMove::Close(a),
        ] {
            assert_eq!(pool.apply(mv.clone()), Err(MoveError::Closed(a)), "{mv:?}");
            assert_eq!(pool.state(a), SurfaceState::Closed);
        }
        // Closing a hibernated surface has no web view to close.
        let mut pool = SurfacePool::new(0);
        let (a, _) = open(&mut pool, "https://a.test/");
        assert!(matches!(pool.state(a), SurfaceState::Hibernated { .. }));
        assert_eq!(effects(&mut pool, SurfaceMove::Close(a)), []);
        assert_eq!(pool.state(a), SurfaceState::Closed);
        assert!(!MoveError::Closed(a).to_string().is_empty());
    }

    #[test]
    fn addresses_are_bounded() {
        let mut pool = SurfacePool::default();
        let long = format!("https://a.test/{}", "a".repeat(MAX_URL_BYTES));
        assert_eq!(
            pool.apply(SurfaceMove::Open {
                url: long.clone(),
                scroll: Scroll::default(),
                show: false,
            }),
            Err(MoveError::UrlTooLong)
        );
        let (a, _) = open(&mut pool, "https://a.test/");
        let g = generation(&pool, a);
        assert_eq!(
            pool.apply(SurfaceMove::Navigate {
                id: a,
                url: long.clone()
            }),
            Err(MoveError::UrlTooLong)
        );
        assert_eq!(
            pool.apply(SurfaceMove::Committed {
                id: a,
                generation: g,
                url: long
            }),
            Err(MoveError::UrlTooLong)
        );
        assert!(
            matches!(pool.state(a), SurfaceState::Live { ref url, .. } if url == "https://a.test/")
        );
    }

    fn set(ids: &[SurfaceId]) -> BTreeSet<SurfaceId> {
        ids.iter().copied().collect()
    }

    /// `n` surfaces, opened in order and none shown.
    fn opened(pool: &mut SurfacePool, n: usize) -> Vec<SurfaceId> {
        (0..n)
            .map(|i| open(pool, &format!("https://s{i}.test/")).0)
            .collect()
    }

    fn fly(pool: &mut SurfacePool, id: SurfaceId, flying: bool) -> Vec<Effect> {
        effects(pool, SurfaceMove::SetInFlight { id, flying })
    }

    #[test]
    fn several_surfaces_are_shown_at_once_and_only_what_changed_moves() {
        let mut pool = SurfacePool::default();
        let ids = opened(&mut pool, 3);
        let g: Vec<_> = ids.iter().map(|id| generation(&pool, *id)).collect();
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        assert_eq!(
            effects(&mut pool, SurfaceMove::SetShown(set(&[c, a]))),
            [visible(a, g[0], true), visible(c, g[2], true)],
            "in the order of their ids"
        );
        assert_eq!(pool.all_shown(), &set(&[a, c]));
        assert_eq!(pool.shown(), None, "no one surface is the one shown");
        assert_eq!(pool.hidden_live(), 1);
        // `a` stays as it is; the one that goes hides before the one that comes shows, though
        // its id is the larger.
        assert_eq!(
            effects(&mut pool, SurfaceMove::SetShown(set(&[a, b]))),
            [visible(c, g[2], false), visible(b, g[1], true)]
        );
        assert_eq!(
            effects(&mut pool, SurfaceMove::SetShown(set(&[a, b]))),
            [],
            "the same ones"
        );
        // One alone, or one less, goes through the same set.
        assert_eq!(
            effects(&mut pool, SurfaceMove::Hide(a)),
            [visible(a, g[0], false)]
        );
        assert_eq!(pool.shown(), Some(b));
        effects(&mut pool, SurfaceMove::SetShown(set(&[a, b])));
        assert_eq!(
            effects(&mut pool, SurfaceMove::Show(c)),
            [
                visible(a, g[0], false),
                visible(b, g[1], false),
                visible(c, g[2], true)
            ]
        );
        effects(&mut pool, SurfaceMove::SetShown(set(&[a, b])));
        effects(&mut pool, SurfaceMove::Close(a));
        assert_eq!(pool.all_shown(), &set(&[b]));
        assert_eq!(
            effects(&mut pool, SurfaceMove::SetShown(BTreeSet::new())),
            [visible(b, g[1], false)]
        );
    }

    #[test]
    fn more_shown_surfaces_than_may_be_are_refused_whole() {
        // Two are shown; the last opened sleeps, and is among those asked for.
        let mut pool = SurfacePool::new(3);
        let ids = opened(&mut pool, MAX_SHOWN_SURFACES + 1);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[1..3])));
        effects(&mut pool, SurfaceMove::Show(ids[0]));
        assert!(matches!(
            pool.state(ids[3]),
            SurfaceState::Hibernated { .. }
        ));
        let (shown, visible) = (pool.all_shown().clone(), pool.visibility());
        let refused = MoveError::TooManyShown {
            count: MAX_SHOWN_SURFACES + 1,
            max: MAX_SHOWN_SURFACES,
        };
        assert_eq!(
            pool.apply(SurfaceMove::SetShown(set(&ids))),
            Err(refused.clone())
        );
        assert_eq!(pool.all_shown(), &shown);
        assert_eq!(pool.visibility(), visible, "none woke, showed or hid");
        assert!(refused.to_string().contains('5') && refused.to_string().contains('4'));
        // As many as may be are shown; one more cannot open beside them.
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[1..])));
        let visible = pool.visibility();
        let beside = SurfaceMove::OpenBeside {
            url: "https://more.test/".into(),
            scroll: Scroll::default(),
            flying: false,
        };
        assert_eq!(pool.apply(beside), Err(refused));
        assert_eq!(pool.visibility(), visible);
        assert_eq!(pool.all_shown().len(), MAX_SHOWN_SURFACES);
    }

    #[test]
    fn a_closed_surface_among_those_to_show_changes_nothing() {
        let mut pool = SurfacePool::new(1);
        let ids = opened(&mut pool, 4);
        effects(&mut pool, SurfaceMove::Show(ids[2]));
        effects(&mut pool, SurfaceMove::Close(ids[1]));
        assert!(matches!(
            pool.state(ids[0]),
            SurfaceState::Hibernated { .. }
        ));
        let visible = pool.visibility();
        assert_eq!(
            pool.apply(SurfaceMove::SetShown(set(&ids))),
            Err(MoveError::Closed(ids[1]))
        );
        assert_eq!(pool.all_shown(), &set(&[ids[2]]));
        assert_eq!(pool.visibility(), visible, "the first one still sleeps");
    }

    #[test]
    fn hibernated_surfaces_wake_together_when_they_are_shown() {
        let mut pool = SurfacePool::new(0);
        let ids = opened(&mut pool, 3);
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        effects(&mut pool, SurfaceMove::Show(b));
        let gb = generation(&pool, b);
        let woke = effects(&mut pool, SurfaceMove::SetShown(set(&[c, a])));
        let (ga, gc) = (generation(&pool, a), generation(&pool, c));
        assert!(ga > gb && gc > ga, "web views of their own");
        let made = |id, generation, url: &str| Effect::Create {
            id,
            generation,
            url: url.into(),
            scroll: Scroll::default(),
            visible: true,
        };
        assert_eq!(
            woke,
            [
                made(a, ga, "https://s0.test/"),
                made(c, gc, "https://s2.test/"),
                Effect::Hibernate {
                    id: b,
                    generation: gb
                },
            ]
        );
        assert!(pool.is_visible(a) && pool.is_visible(c));
        // Under an overlay, or in flight, one is made but not visible yet.
        effects(&mut pool, SurfaceMove::SetShown(BTreeSet::new()));
        fly(&mut pool, a, true);
        let woke = effects(&mut pool, SurfaceMove::SetShown(set(&[a, b])));
        let starts: Vec<_> = woke
            .iter()
            .filter_map(|e| match e {
                Effect::Create { id, visible, .. } => Some((*id, *visible)),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [(a, false), (b, true)]);
    }

    #[test]
    fn a_surface_in_flight_hides_alone_and_shows_when_it_lands() {
        let mut pool = SurfacePool::default();
        let ids = opened(&mut pool, 3);
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        let (ga, gc) = (generation(&pool, a), generation(&pool, c));
        effects(&mut pool, SurfaceMove::SetShown(set(&[a, b])));
        assert_eq!(fly(&mut pool, a, true), [visible(a, ga, false)]);
        assert_eq!(fly(&mut pool, a, true), [], "in flight already");
        assert!(!pool.is_visible(a) && pool.is_visible(b));
        assert_eq!(pool.all_shown(), &set(&[a, b]), "still shown");
        assert_eq!(pool.hidden_live(), 1, "and not counted as hidden");
        assert_eq!(fly(&mut pool, a, false), [visible(a, ga, true)]);
        assert_eq!(fly(&mut pool, a, false), [], "landed already");
        // One that takes off before it is shown is not seen before it lands.
        assert_eq!(fly(&mut pool, c, true), []);
        assert_eq!(
            effects(&mut pool, SurfaceMove::SetShown(set(&[a, b, c]))),
            []
        );
        assert_eq!(fly(&mut pool, c, false), [visible(c, gc, true)]);
    }

    #[test]
    fn a_flight_ends_when_its_surface_is_no_longer_shown() {
        // However it leaves, it is visible as soon as it is shown again.
        for leave in [
            SurfaceMove::SetShown(set(&[SurfaceId(1)])),
            SurfaceMove::Show(SurfaceId(1)),
            SurfaceMove::Hide(SurfaceId(0)),
        ] {
            let mut pool = SurfacePool::default();
            let ids = opened(&mut pool, 2);
            let g = generation(&pool, ids[0]);
            effects(&mut pool, SurfaceMove::SetShown(set(&ids)));
            fly(&mut pool, ids[0], true);
            assert_eq!(effects(&mut pool, leave.clone()), [], "{leave:?}");
            assert_eq!(
                effects(&mut pool, SurfaceMove::SetShown(set(&ids))),
                [visible(ids[0], g, true)],
                "{leave:?}"
            );
        }
        // So is the flight of one that others are shown without, before it ever was.
        for others in [
            SurfaceMove::Show(SurfaceId(1)),
            SurfaceMove::Open {
                url: "https://new.test/".into(),
                scroll: Scroll::default(),
                show: true,
            },
        ] {
            let mut pool = SurfacePool::default();
            let ids = opened(&mut pool, 2);
            fly(&mut pool, ids[0], true);
            effects(&mut pool, others.clone());
            effects(&mut pool, SurfaceMove::SetShown(set(&ids)));
            assert!(pool.is_visible(ids[0]), "{others:?}");
        }
        // The flight of one that stays shown goes on.
        let mut pool = SurfacePool::default();
        let ids = opened(&mut pool, 3);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids)));
        fly(&mut pool, ids[0], true);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[..2])));
        assert!(!pool.is_visible(ids[0]) && pool.is_visible(ids[1]));
        // Closing one in flight leaves no mark, and one closed cannot take off.
        effects(&mut pool, SurfaceMove::Close(ids[0]));
        assert!(pool.in_flight.is_empty());
        for flying in [true, false] {
            let mv = SurfaceMove::SetInFlight { id: ids[0], flying };
            assert_eq!(pool.apply(mv), Err(MoveError::Closed(ids[0])));
        }
        assert!(pool.in_flight.is_empty());
    }

    #[test]
    fn overlays_hide_every_shown_surface_and_give_back_those_not_in_flight() {
        let mut pool = SurfacePool::default();
        let ids = opened(&mut pool, 4);
        let g: Vec<_> = ids.iter().map(|id| generation(&pool, *id)).collect();
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[..3])));
        fly(&mut pool, ids[1], true);
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(1)),
            [visible(ids[0], g[0], false), visible(ids[2], g[2], false)]
        );
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(0)),
            [visible(ids[0], g[0], true), visible(ids[2], g[2], true)]
        );
        // One that lands under an overlay shows once the overlay closes, not before.
        effects(&mut pool, SurfaceMove::Overlays(1));
        assert_eq!(fly(&mut pool, ids[1], false), []);
        assert_eq!(
            effects(&mut pool, SurfaceMove::Overlays(0)),
            [
                visible(ids[0], g[0], true),
                visible(ids[1], g[1], true),
                visible(ids[2], g[2], true)
            ]
        );
    }

    #[test]
    fn no_shown_surface_is_hibernated_however_long_ago_it_was_used() {
        let mut pool = SurfacePool::new(1);
        let ids = opened(&mut pool, MAX_SHOWN_SURFACES);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids)));
        // In flight and under an overlay they are still shown.
        fly(&mut pool, ids[0], true);
        effects(&mut pool, SurfaceMove::Overlays(1));
        let shown: Vec<_> = ids.iter().map(|id| generation(&pool, *id)).collect();
        for i in 0..3 {
            open(&mut pool, &format!("https://n{i}.test/"));
            assert_eq!(pool.hidden_live(), 1);
        }
        let now: Vec<_> = ids.iter().map(|id| generation(&pool, *id)).collect();
        assert_eq!(now, shown, "the same web views");
        // Those that leave are hidden ones: the least recently used beyond the cap sleep. The
        // three were shown together after the third was used again.
        let mut pool = SurfacePool::new(1);
        let ids = opened(&mut pool, 4);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[..3])));
        effects(
            &mut pool,
            SurfaceMove::Navigate {
                id: ids[0],
                url: "https://s0.test/2".into(),
            },
        );
        let g: Vec<_> = ids[..3].iter().map(|id| generation(&pool, *id)).collect();
        let gone = effects(&mut pool, SurfaceMove::Show(ids[3]));
        let slept: Vec<_> = gone
            .iter()
            .filter(|e| matches!(e, Effect::Hibernate { .. }))
            .cloned()
            .collect();
        let sleep = |i: usize| Effect::Hibernate {
            id: ids[i],
            generation: g[i],
        };
        assert_eq!(slept, [sleep(1), sleep(2)], "the first was used since");
        assert!(matches!(pool.state(ids[0]), SurfaceState::Live { .. }));
    }

    #[test]
    fn a_surface_opened_beside_others_hides_and_hibernates_none() {
        let mut pool = SurfacePool::new(1);
        let ids = opened(&mut pool, 3);
        effects(&mut pool, SurfaceMove::SetShown(set(&ids[..2])));
        let beside = |flying| SurfaceMove::OpenBeside {
            url: "https://new.test/".into(),
            scroll: AT,
            flying,
        };
        let t = pool.apply(beside(false)).unwrap();
        let new = t.opened.unwrap();
        assert_eq!(
            t.effects,
            [Effect::Create {
                id: new,
                generation: generation(&pool, new),
                url: "https://new.test/".into(),
                scroll: AT,
                visible: true,
            }]
        );
        assert_eq!(pool.all_shown(), &set(&[ids[0], ids[1], new]));
        // One whose tab is still in flight is not seen before it lands.
        let t = pool.apply(beside(true)).unwrap();
        let flying = t.opened.unwrap();
        assert!(matches!(
            t.effects[..],
            [Effect::Create { visible: false, .. }]
        ));
        let g = generation(&pool, flying);
        assert_eq!(fly(&mut pool, flying, false), [visible(flying, g, true)]);
        let long = SurfaceMove::OpenBeside {
            url: format!("https://a.test/{}", "a".repeat(MAX_URL_BYTES)),
            scroll: AT,
            flying: false,
        };
        assert_eq!(
            SurfacePool::default().apply(long),
            Err(MoveError::UrlTooLong)
        );
    }

    /// Carrying out the effects of any moves gives what the pool says: which web views there
    /// are, and which of them are visible.
    #[test]
    fn the_effects_of_any_moves_give_what_the_pool_says() {
        for seed in 1..=64u64 {
            let mut state = seed;
            let mut pick = |n: usize| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                usize::try_from(state >> 33).unwrap() % n
            };
            let mut pool = SurfacePool::new(pick(3));
            let mut ids = opened(&mut pool, 6);
            let mut views = pool.visibility();
            for step in 0..200 {
                let id = ids[pick(ids.len())];
                let url = || format!("https://step{step}.test/");
                let scroll = Scroll::default();
                let mv = match pick(9) {
                    0 => SurfaceMove::Open {
                        url: url(),
                        scroll,
                        show: pick(2) == 0,
                    },
                    1 => SurfaceMove::OpenBeside {
                        url: url(),
                        scroll,
                        flying: pick(2) == 0,
                    },
                    2 => SurfaceMove::Show(id),
                    3 => SurfaceMove::Hide(id),
                    4 => SurfaceMove::Navigate { id, url: url() },
                    5 => SurfaceMove::Close(id),
                    6 => SurfaceMove::Overlays(pick(2)),
                    7 => SurfaceMove::SetInFlight {
                        id,
                        flying: pick(2) == 0,
                    },
                    _ => {
                        let n = pick(MAX_SHOWN_SURFACES + 2);
                        SurfaceMove::SetShown((0..n).map(|_| ids[pick(ids.len())]).collect())
                    }
                };
                match pool.apply(mv.clone()) {
                    Ok(t) => {
                        ids.extend(t.opened);
                        for e in t.effects {
                            match e {
                                Effect::Create {
                                    id,
                                    generation,
                                    visible,
                                    ..
                                } => {
                                    let old = views.insert(id, (generation, visible));
                                    assert_eq!(old, None, "one web view each: {mv:?}");
                                }
                                Effect::SetVisible {
                                    id,
                                    generation,
                                    visible,
                                } => {
                                    let old = views.insert(id, (generation, visible));
                                    assert_eq!(old, Some((generation, !visible)), "{mv:?}");
                                }
                                Effect::Hibernate { id, generation }
                                | Effect::Destroy { id, generation } => {
                                    let old = views.remove(&id);
                                    assert_eq!(old.map(|(g, _)| g), Some(generation), "{mv:?}");
                                }
                                Effect::Navigate { id, .. } => {
                                    assert!(views.contains_key(&id), "{mv:?}");
                                }
                            }
                        }
                    }
                    Err(_) => assert_eq!(pool.visibility(), views, "{mv:?} changed something"),
                }
                assert_eq!(pool.visibility(), views, "seed {seed}, {mv:?}");
                assert!(pool.all_shown().len() <= MAX_SHOWN_SURFACES);
                assert!(pool.all_shown().iter().all(|id| views.contains_key(id)));
                assert!(pool.in_flight.iter().all(|id| pool.held(*id).is_ok()));
                assert!(pool.hidden_live() <= pool.max_hidden_live);
            }
        }
    }
}
