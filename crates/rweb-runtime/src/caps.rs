//! Capabilities: what a page must be granted to reach anything outside its sandbox, and the
//! one state machine that decides whether a use of one is allowed.
//!
//! # Tokens
//!
//! A capability exists only as a [`CapabilityHandle`] (a token), and only the runtime mints
//! one: when a page's route header asks for the capability. The token wraps the SDK's own
//! capability type, made with its runtime-only constructor, around a grant in the
//! [`GrantTable`]. It never leaves the host: a guest names the capability a request uses by its
//! kind, and the runtime uses the token it minted for that page (a request for one the page
//! was not granted stops the guest, see [`crate::guest`]). A copy of a token is the same grant.
//!
//! # Grants
//!
//! Every token has one grant, made for one page load in one tab. A grant's life is one
//! [`GrantState`], and [`GrantTable`] is the only place it changes:
//!
//! ```text
//!   ordinary capability:  minted ── Embedder::decide ──▶ Granted(Ambient)   (or no token)
//!
//!   elevated capability:  minted ──▶ NotAsked ── a use, or the page's load ──▶ Pending(prompt)
//!                            │                                                    │ the user answers
//!     session grant or       └─▶ Granted(Session/Policy) / Denied                 ▼
//!     embedder policy                                     Granted(Page) / Granted(Session) / Denied
//!                                                         (prompt dropped: back to NotAsked)
//!
//!   any ── the user revokes it, the tab closes or leaves the origin ──▶ Revoked  (final)
//! ```
//!
//! - **Elevated** capabilities (`ClipboardRead`, `ClipboardWrite`, `FilePickerRead`,
//!   `CrossOriginHttp`) need the user's consent. The runtime decides *that* one is needed; the
//!   embedder shows the prompt ([`GrantTable::visible`]) and reports the answer
//!   ([`crate::Runtime::answer_prompt`]). A prompt names the origin and exactly what is asked
//!   ([`Ask`]). For `ClipboardRead`, `ClipboardWrite` and `FilePickerRead` the prompt is raised
//!   when the page loads; `CrossOriginHttp` is a right to *ask*, per other origin, at its first
//!   use (`net.get("https://api.example.com/..")` asks for `https://api.example.com`), so each
//!   other origin has its own grant under the token's.
//! - **Granted for this page** lasts as long as the token's page; **for this origin for the
//!   session** is remembered for the origin until the browser quits or the user revokes it, and
//!   later page loads of the origin start granted. **Denied** holds for the page.
//! - **At the moment of use** every capability method re-checks ([`GrantTable::check_use`]):
//!   the token must be one the runtime minted, of the kind the method needs, for the calling
//!   tab and origin, and its grant must be granted; a revoked grant stays revoked, so a token
//!   minted earlier stops working the moment its grant is revoked. An async use of an
//!   undecided grant waits for the user's answer; the one synchronous use
//!   (`ClipboardWrite.write`) answers that the user is being asked.
//! - **Prompts queue**: a second request while one is shown waits behind it (at most
//!   [`MAX_PROMPTS_PER_TAB`] per tab; more are refused), never replacing the visible one. A
//!   prompt belongs to the page that raised it: when its tab shows another page, closes or
//!   leaves the origin, the prompt is dropped (the generation guard), and an answer to a
//!   dropped prompt is ignored.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use rweb::caps::__runtime_only::grant;
use rweb::caps::{
    CapabilityValue, ClipboardRead, ClipboardWrite, CrossOriginHttp, FilePickerRead, Navigator,
    OriginHttp, OriginKvStore,
};
use rweb_protocol::Capability;

use crate::context::{PageId, TabId};
use crate::transport::LocalFuture;

/// The most prompts one tab may have waiting at once; further requests are refused.
pub const MAX_PROMPTS_PER_TAB: usize = 4;

/// The embedder's decision on an ordinary capability for an origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Grant it.
    Allow,
    /// Do not.
    Deny,
}

/// The embedder's standing answer for an elevated request, before any prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Allow without asking (a setting, a test).
    Allow,
    /// Refuse without asking.
    Deny,
    /// Ask the user: the request becomes a prompt.
    Ask,
}

/// What an elevated request asks for: a capability, and for `CrossOriginHttp` the other
/// origin it would reach.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ask {
    /// The capability.
    pub cap: Capability,
    /// For `CrossOriginHttp`: the origin (`https://api.example.com`).
    pub target: Option<String>,
}

impl fmt::Display for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.cap, &self.target) {
            (Capability::ClipboardRead, _) => f.write_str("read your clipboard"),
            (Capability::ClipboardWrite, _) => f.write_str("write to your clipboard"),
            (Capability::FilePickerRead, _) => f.write_str("read files you pick"),
            (Capability::CrossOriginHttp, Some(t)) => write!(f, "send requests to {t}"),
            (Capability::CrossOriginHttp, None) => f.write_str("send requests to other sites"),
            (Capability::OriginHttp, _) => f.write_str("send requests to its own site"),
            (Capability::OriginKvStore, _) => f.write_str("keep data on this device"),
            (Capability::Navigator, _) => f.write_str("open other pages"),
        }
    }
}

/// The user's answer to a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Allow for the page that asked.
    AllowPage,
    /// Allow for the origin until the browser quits.
    AllowSession,
    /// Refuse.
    Deny,
}

/// A prompt's id (never reused).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PromptId(pub u64);

/// A question for the user, in the order asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// Its id: what the answer names.
    pub id: PromptId,
    /// The tab whose page asked.
    pub tab: TabId,
    /// The page's origin.
    pub origin: String,
    /// What it asks for.
    pub ask: Ask,
    grant: u64,
}

impl fmt::Display for Prompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} wants to {}", self.origin, self.ask)
    }
}

/// Why a grant is granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GrantScope {
    /// An ordinary capability the embedder allows (or a `CrossOriginHttp` token's right to
    /// ask per origin).
    Ambient,
    /// The embedder's [`Policy::Allow`].
    Policy,
    /// The user allowed it for this page.
    Page,
    /// The user allowed it for the origin for this session.
    Session,
}

/// Where a grant is in its life. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantState {
    /// Elevated and not asked yet.
    NotAsked,
    /// The user is being asked.
    Pending(PromptId),
    /// Usable.
    Granted(GrantScope),
    /// The user (or the embedder's policy) said no, for this page.
    Denied,
    /// Revoked: every use fails, and it is never usable again.
    Revoked,
}

/// One grant: a capability for a page load in a tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Its id (never 0, never reused).
    pub id: u64,
    /// The origin it is for.
    pub origin: String,
    /// The tab it was minted in.
    pub tab: TabId,
    /// The page it was minted for.
    pub page: Option<PageId>,
    /// The capability.
    pub cap: Capability,
    /// For a per-origin grant under a `CrossOriginHttp` token: the other origin.
    pub target: Option<String>,
    /// For a per-origin grant: the token's grant.
    pub parent: Option<u64>,
    /// Its state.
    pub state: GrantState,
}

impl Grant {
    /// What it asks for.
    pub fn ask(&self) -> Ask {
        Ask {
            cap: self.cap,
            target: self.target.clone(),
        }
    }
}

/// Why a capability use was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapError {
    /// The value is not a capability the runtime minted.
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
    /// It was minted in another tab.
    OtherTab(Capability),
    /// The embedder or the user did not allow it.
    Denied(Capability),
    /// The user has not answered yet (a synchronous use cannot wait).
    Pending(Capability),
    /// The prompt was dropped before an answer (the page was left).
    Dismissed(Capability),
    /// Too many requests are waiting for the user in this tab.
    TooManyPrompts,
    /// The request itself is malformed (a URL that is not an allowed origin, say).
    BadRequest(String),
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
            Self::OtherTab(c) => write!(f, "this `{c}` capability belongs to another tab"),
            Self::Denied(c) => write!(f, "the `{c}` capability was not granted"),
            Self::Pending(c) => write!(
                f,
                "the user has not answered the `{c}` permission prompt yet"
            ),
            Self::Dismissed(c) => write!(f, "the `{c}` permission prompt closed without an answer"),
            Self::TooManyPrompts => f.write_str("too many permission requests are waiting"),
            Self::BadRequest(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CapError {}

/// What the check at a use decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Use {
    /// Go ahead.
    Allowed,
    /// Wait for the user's answer to this prompt (of this grant), then check again.
    Wait {
        /// The prompt.
        prompt: PromptId,
        /// The grant it decides.
        grant: u64,
    },
    /// Refused.
    Refused(CapError),
}

/// What the runtime asks of the program it runs in: permission policy, the prompts' visibility,
/// and the services behind the capabilities that are not the runtime's own (the clipboard, the
/// file picker). Every method has a safe default: ordinary capabilities allowed, elevated
/// ones denied without asking, services unavailable.
pub trait Embedder {
    /// Whether `origin` may have ordinary capability `cap`, which its page asked for.
    fn decide(&self, origin: &str, cap: Capability) -> Decision {
        let _ = (origin, cap);
        Decision::Allow
    }

    /// The standing answer for an elevated request from `origin`: allow, deny, or ask the
    /// user with a prompt.
    fn elevated_policy(&self, origin: &str, ask: &Ask) -> Policy {
        let _ = (origin, ask);
        Policy::Deny
    }

    /// The prompts changed (one was queued, answered or dropped): show
    /// [`GrantTable::visible`]. Called after the runtime's borrow of the table ended.
    fn prompts_changed(&self) {}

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

/// Every grant and prompt of a runtime: the only place grants are made, decided, revoked and
/// checked. See the module documentation.
#[derive(Debug, Default)]
pub struct GrantTable {
    next: u64,
    grants: BTreeMap<u64, Grant>,
    session: BTreeSet<(String, Ask)>,
    prompts: VecDeque<Prompt>,
    next_prompt: u64,
    changed: bool,
    waiters: Vec<Waker>,
}

impl GrantTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    fn insert(&mut self, mut g: Grant) -> u64 {
        self.next += 1;
        g.id = self.next;
        self.grants.insert(g.id, g);
        self.next
    }

    /// The first state of a new elevated grant for `ask`: a session grant, the embedder's
    /// policy, or not asked.
    fn initial(&self, embedder: &dyn Embedder, origin: &str, ask: &Ask) -> GrantState {
        if self.session.contains(&(origin.to_owned(), ask.clone())) {
            return GrantState::Granted(GrantScope::Session);
        }
        match embedder.elevated_policy(origin, ask) {
            Policy::Allow => GrantState::Granted(GrantScope::Policy),
            Policy::Deny => GrantState::Denied,
            Policy::Ask => GrantState::NotAsked,
        }
    }

    /// Mints the grant behind a new token of `cap` for `page` in `tab` on `origin`. An ordinary
    /// capability the embedder refuses gets no grant ([`CapError::Denied`]); an elevated one
    /// always gets one (its state says whether it can be used). For `ClipboardRead`,
    /// `ClipboardWrite` and `FilePickerRead`, an undecided grant raises its prompt now.
    pub fn mint(
        &mut self,
        embedder: &dyn Embedder,
        origin: &str,
        tab: TabId,
        page: Option<PageId>,
        cap: Capability,
    ) -> Result<u64, CapError> {
        let state = if !cap.is_elevated() || cap == Capability::CrossOriginHttp {
            if !cap.is_elevated() && embedder.decide(origin, cap) != Decision::Allow {
                return Err(CapError::Denied(cap));
            }
            GrantState::Granted(GrantScope::Ambient)
        } else {
            self.initial(embedder, origin, &Ask { cap, target: None })
        };
        let id = self.insert(Grant {
            id: 0,
            origin: origin.to_owned(),
            tab,
            page,
            cap,
            target: None,
            parent: None,
            state,
        });
        if state == GrantState::NotAsked {
            // Raised with the page: the user answers while the page shows. Over the per-tab
            // bound the grant stays not asked, and its first use asks again.
            let _ = self.raise(id);
        }
        Ok(id)
    }

    /// Queues the prompt of not-asked grant `id`.
    fn raise(&mut self, id: u64) -> Result<PromptId, CapError> {
        let Some(g) = self.grants.get(&id) else {
            return Err(CapError::TooManyPrompts);
        };
        let waiting = self.prompts.iter().filter(|p| p.tab == g.tab).count();
        if waiting >= MAX_PROMPTS_PER_TAB {
            return Err(CapError::TooManyPrompts);
        }
        self.next_prompt += 1;
        let prompt = PromptId(self.next_prompt);
        self.prompts.push_back(Prompt {
            id: prompt,
            tab: g.tab,
            origin: g.origin.clone(),
            ask: g.ask(),
            grant: id,
        });
        if let Some(g) = self.grants.get_mut(&id) {
            g.state = GrantState::Pending(prompt);
        }
        self.touch();
        Ok(prompt)
    }

    fn touch(&mut self) {
        self.changed = true;
        for w in self.waiters.drain(..) {
            w.wake();
        }
    }

    /// Whether prompts changed since the last call (the runtime then tells the embedder).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The identity checks of a token: minted by the runtime, of kind `needed`, for `origin`
    /// and `tab`, not revoked. The grant's decision is not checked (see
    /// [`GrantTable::check_use`]).
    pub fn check_token(
        &self,
        handle: &CapabilityHandle,
        needed: Capability,
        origin: &str,
        tab: TabId,
    ) -> Result<&Grant, CapError> {
        let got = handle.capability();
        if got != needed {
            return Err(CapError::WrongKind { needed, got });
        }
        let Some(grant) = self.grants.get(&handle.grant_id()) else {
            return Err(CapError::Revoked(got));
        };
        if grant.cap != got || grant.parent.is_some() {
            return Err(CapError::NotACapability(format!("a `{got}`")));
        }
        if grant.origin != handle.origin() || grant.origin != origin {
            return Err(CapError::OtherOrigin {
                cap: got,
                granted_to: grant.origin.clone(),
            });
        }
        if grant.tab != tab {
            return Err(CapError::OtherTab(got));
        }
        if grant.state == GrantState::Revoked {
            return Err(CapError::Revoked(got));
        }
        Ok(grant)
    }

    /// The check when a page's function is called with a token: for an ordinary capability the
    /// token must be usable now (a revoked one fails the render); an elevated one only needs to
    /// be a token of this tab and origin, revoked or not (each use is checked, and answers
    /// `Err` once revoked).
    pub fn check(
        &self,
        handle: &CapabilityHandle,
        needed: Capability,
        origin: &str,
        tab: TabId,
    ) -> Result<(), CapError> {
        match self.check_token(handle, needed, origin, tab) {
            // The page renders without an elevated capability the user took back; its uses
            // answer `Err`.
            Err(CapError::Revoked(_)) if needed.is_elevated() => Ok(()),
            Err(e) => Err(e),
            Ok(g) => match (needed.is_elevated(), g.state) {
                (true, _) | (false, GrantState::Granted(_)) => Ok(()),
                (false, _) => Err(CapError::Denied(needed)),
            },
        }
    }

    /// The check at every use of a capability method. `target` is the other origin a
    /// `CrossOriginHttp` use reaches. An undecided elevated grant raises its prompt (once) and
    /// answers [`Use::Wait`].
    pub fn check_use(
        &mut self,
        embedder: &dyn Embedder,
        handle: &CapabilityHandle,
        needed: Capability,
        origin: &str,
        tab: TabId,
        target: Option<&str>,
    ) -> Use {
        let token = match self.check_token(handle, needed, origin, tab) {
            Ok(g) => g.clone(),
            Err(e) => return Use::Refused(e),
        };
        let id = if needed == Capability::CrossOriginHttp {
            let Some(target) = target else {
                return Use::Refused(CapError::BadRequest(
                    "a cross-origin request needs a target origin".into(),
                ));
            };
            let existing = self
                .grants
                .values()
                .find(|g| g.parent == Some(token.id) && g.target.as_deref() == Some(target))
                .map(|g| g.id);
            match existing {
                Some(id) => id,
                None => {
                    let ask = Ask {
                        cap: needed,
                        target: Some(target.to_owned()),
                    };
                    let state = self.initial(embedder, origin, &ask);
                    self.insert(Grant {
                        id: 0,
                        origin: origin.to_owned(),
                        tab,
                        page: token.page,
                        cap: needed,
                        target: Some(target.to_owned()),
                        parent: Some(token.id),
                        state,
                    })
                }
            }
        } else {
            token.id
        };
        let state = self.grants[&id].state;
        match state {
            GrantState::Granted(_) => Use::Allowed,
            GrantState::Denied => Use::Refused(CapError::Denied(needed)),
            GrantState::Revoked => Use::Refused(CapError::Revoked(needed)),
            GrantState::Pending(prompt) => Use::Wait { prompt, grant: id },
            GrantState::NotAsked => match self.raise(id) {
                Ok(prompt) => Use::Wait { prompt, grant: id },
                Err(e) => Use::Refused(e),
            },
        }
    }

    /// Polls the wait for prompt `prompt` of grant `grant`: ready once it is answered,
    /// dropped or revoked.
    pub fn poll_answer(
        &mut self,
        prompt: PromptId,
        grant: u64,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), CapError>> {
        let Some(g) = self.grants.get(&grant) else {
            return Poll::Ready(Err(CapError::TooManyPrompts));
        };
        let cap = g.cap;
        Poll::Ready(match g.state {
            GrantState::Pending(p) if p == prompt => {
                self.waiters.push(cx.waker().clone());
                return Poll::Pending;
            }
            GrantState::Granted(_) => Ok(()),
            GrantState::Denied => Err(CapError::Denied(cap)),
            GrantState::Revoked => Err(CapError::Revoked(cap)),
            GrantState::NotAsked | GrantState::Pending(_) => Err(CapError::Dismissed(cap)),
        })
    }

    /// Records the user's answer to `prompt`. Returns `false` (and changes nothing) when the
    /// prompt is no longer waiting: answered already, or dropped because its page was left.
    pub fn answer(&mut self, prompt: PromptId, answer: Answer) -> bool {
        let Some(i) = self.prompts.iter().position(|p| p.id == prompt) else {
            return false;
        };
        let Some(p) = self.prompts.remove(i) else {
            return false;
        };
        let state = match answer {
            Answer::AllowPage => GrantState::Granted(GrantScope::Page),
            Answer::AllowSession => GrantState::Granted(GrantScope::Session),
            Answer::Deny => GrantState::Denied,
        };
        if let Some(g) = self.grants.get_mut(&p.grant)
            && g.state == GrantState::Pending(prompt)
        {
            g.state = state;
        }
        if answer == Answer::AllowSession {
            // Remembered for the origin; other pages of it waiting for the same thing are
            // answered with it.
            let key = (p.origin.clone(), p.ask.clone());
            self.session.insert(key);
            let same: Vec<u64> = self
                .grants
                .values()
                .filter(|g| {
                    g.origin == p.origin
                        && g.ask() == p.ask
                        && matches!(g.state, GrantState::NotAsked | GrantState::Pending(_))
                })
                .map(|g| g.id)
                .collect();
            for id in same {
                if let Some(g) = self.grants.get_mut(&id) {
                    g.state = GrantState::Granted(GrantScope::Session);
                }
                self.prompts.retain(|q| q.grant != id);
            }
        }
        self.touch();
        true
    }

    /// Moves every grant `pick` selects to `Revoked` and drops its prompts; returns whether any
    /// was not revoked yet.
    fn revoke_where(&mut self, pick: impl Fn(&Grant) -> bool) -> bool {
        let ids: Vec<u64> = self
            .grants
            .values()
            .filter(|g| g.state != GrantState::Revoked && pick(g))
            .map(|g| g.id)
            .collect();
        // Per-origin grants under a revoked token go with it.
        let children: Vec<u64> = self
            .grants
            .values()
            .filter(|g| g.parent.is_some_and(|p| ids.contains(&p)))
            .map(|g| g.id)
            .collect();
        for id in ids.iter().chain(&children) {
            if let Some(g) = self.grants.get_mut(id) {
                g.state = GrantState::Revoked;
            }
        }
        let before = self.prompts.len();
        let grants = &self.grants;
        self.prompts.retain(|p| {
            grants
                .get(&p.grant)
                .is_some_and(|g| g.state != GrantState::Revoked)
        });
        if !ids.is_empty() || before != self.prompts.len() {
            self.touch();
        }
        !ids.is_empty()
    }

    /// Revokes `origin`'s grants of `cap` in every tab, with the session grant: for
    /// `CrossOriginHttp`, the tokens themselves (no more asking) and every per-origin grant.
    /// Returns whether one was in force.
    pub fn revoke(&mut self, origin: &str, cap: Capability) -> bool {
        self.session.retain(|(o, a)| !(o == origin && a.cap == cap));
        self.revoke_where(|g| g.origin == origin && g.cap == cap)
    }

    /// Revokes what `ask` names for `origin` (for `CrossOriginHttp` with a target, only that
    /// other origin), with its session grant: what the browser's grant pills do.
    pub fn revoke_ask(&mut self, origin: &str, ask: &Ask) -> bool {
        if ask.target.is_none() {
            return self.revoke(origin, ask.cap);
        }
        self.session.retain(|(o, a)| !(o == origin && a == ask));
        self.revoke_where(|g| g.origin == origin && g.ask() == *ask)
    }

    /// Revokes every grant of `origin`, and its session grants.
    pub fn revoke_origin(&mut self, origin: &str) {
        self.session.retain(|(o, _)| o != origin);
        self.revoke_where(|g| g.origin == origin);
    }

    /// Tab `tab` closed or left its origin: its grants are revoked and its prompts dropped.
    pub fn tab_closed(&mut self, tab: TabId) {
        self.revoke_where(|g| g.tab == tab);
    }

    /// Tab `tab` now shows `page`: prompts other pages of the tab raised are dropped (their
    /// grants go back to not asked, so their pages ask again if the user goes back to them).
    pub fn tab_shows(&mut self, tab: TabId, page: Option<PageId>) {
        let dropped: Vec<Prompt> = self
            .prompts
            .iter()
            .filter(|p| p.tab == tab && self.grants.get(&p.grant).and_then(|g| g.page) != page)
            .cloned()
            .collect();
        if dropped.is_empty() {
            return;
        }
        for p in &dropped {
            if let Some(g) = self.grants.get_mut(&p.grant)
                && g.state == GrantState::Pending(p.id)
            {
                g.state = GrantState::NotAsked;
            }
        }
        self.prompts
            .retain(|p| !dropped.iter().any(|d| d.id == p.id));
        self.touch();
    }

    /// The prompt the user should see now: the oldest waiting one.
    pub fn visible(&self) -> Option<&Prompt> {
        self.prompts.front()
    }

    /// The oldest waiting prompt of `tab` (a browser shows the prompts of the tab in front).
    pub fn visible_for(&self, tab: TabId) -> Option<&Prompt> {
        self.prompts.iter().find(|p| p.tab == tab)
    }

    /// Every waiting prompt, oldest first.
    pub fn prompts(&self) -> impl Iterator<Item = &Prompt> {
        self.prompts.iter()
    }

    /// What `origin` holds that the user granted, as `tab` sees it: its session grants and the
    /// grants for the pages of `tab`, each once. What a browser shows as revocable pills.
    pub fn granted(&self, origin: &str, tab: TabId) -> Vec<(Ask, GrantScope)> {
        let mut out: BTreeMap<Ask, GrantScope> = BTreeMap::new();
        for (o, a) in &self.session {
            if o == origin {
                out.insert(a.clone(), GrantScope::Session);
            }
        }
        for g in self.grants.values() {
            if g.origin == origin
                && g.tab == tab
                && let GrantState::Granted(scope @ (GrantScope::Page | GrantScope::Policy)) =
                    g.state
            {
                out.entry(g.ask()).or_insert(scope);
            }
        }
        out.into_iter().collect()
    }

    /// The grant `id`.
    pub fn get(&self, id: u64) -> Option<&Grant> {
        self.grants.get(&id)
    }

    /// Every grant, by id.
    pub fn iter(&self) -> impl Iterator<Item = &Grant> {
        self.grants.values()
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

/// A capability as the runtime holds it for a page: the SDK's capability value, made by the
/// runtime. See the module documentation.
#[derive(Clone, Debug)]
pub struct CapabilityHandle(Rc<Held>);

impl CapabilityHandle {
    /// The token of grant `id` of `cap` for `origin`. Only the runtime calls this, with an id
    /// from [`GrantTable::mint`].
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

    struct Asking;
    impl Embedder for Asking {
        fn elevated_policy(&self, _: &str, _: &Ask) -> Policy {
            Policy::Ask
        }
    }

    const A: &str = "http://a";
    const T1: TabId = TabId(1);
    const T2: TabId = TabId(2);
    const P1: Option<PageId> = Some(PageId(1));
    const P2: Option<PageId> = Some(PageId(2));

    fn token(t: &GrantTable, id: u64) -> CapabilityHandle {
        let g = t.get(id).unwrap();
        CapabilityHandle::new(g.cap, id, &g.origin)
    }

    #[test]
    fn ordinary_capabilities_follow_the_embedder_and_die_when_revoked() {
        let mut t = GrantTable::new();
        let id = t
            .mint(&DefaultEmbedder, A, T1, P1, Capability::OriginHttp)
            .unwrap();
        let h = token(&t, id);
        assert_eq!(t.check(&h, Capability::OriginHttp, A, T1), Ok(()));
        assert!(matches!(
            t.check(&h, Capability::OriginKvStore, A, T1),
            Err(CapError::WrongKind { .. })
        ));
        assert!(matches!(
            t.check(&h, Capability::OriginHttp, "http://b", T1),
            Err(CapError::OtherOrigin { .. })
        ));
        assert_eq!(
            t.check(&h, Capability::OriginHttp, A, T2),
            Err(CapError::OtherTab(Capability::OriginHttp))
        );
        let copy = h.clone();
        assert!(t.revoke(A, Capability::OriginHttp));
        assert_eq!(
            t.check(&copy, Capability::OriginHttp, A, T1),
            Err(CapError::Revoked(Capability::OriginHttp))
        );
        let again = t
            .mint(&DefaultEmbedder, A, T1, P1, Capability::OriginHttp)
            .unwrap();
        assert_ne!(again, id, "a revoked grant never comes back");
        assert!(t.check(&copy, Capability::OriginHttp, A, T1).is_err());
    }

    #[test]
    fn elevated_capabilities_are_denied_by_default_and_prompt_when_asked_to() {
        let mut t = GrantTable::new();
        let id = t
            .mint(&DefaultEmbedder, A, T1, P1, Capability::ClipboardRead)
            .unwrap();
        assert_eq!(t.get(id).unwrap().state, GrantState::Denied);
        assert!(t.visible().is_none());

        let id = t
            .mint(&Asking, A, T1, P1, Capability::ClipboardRead)
            .unwrap();
        let shown = t.visible().unwrap().clone();
        assert_eq!(shown.to_string(), "http://a wants to read your clipboard");
        assert_eq!(t.get(id).unwrap().state, GrantState::Pending(shown.id));
        let h = token(&t, id);
        assert_eq!(
            t.check_use(&Asking, &h, Capability::ClipboardRead, A, T1, None),
            Use::Wait {
                prompt: shown.id,
                grant: id
            }
        );
        // A second request queues behind the first, which stays visible.
        let id2 = t
            .mint(&Asking, A, T1, P1, Capability::FilePickerRead)
            .unwrap();
        assert_eq!(t.visible().unwrap().id, shown.id);
        assert!(t.answer(shown.id, Answer::AllowPage));
        assert!(!t.answer(shown.id, Answer::Deny), "answered once");
        assert_eq!(
            t.check_use(&Asking, &h, Capability::ClipboardRead, A, T1, None),
            Use::Allowed
        );
        let second = t.visible().unwrap().clone();
        assert_eq!(t.get(id2).unwrap().state, GrantState::Pending(second.id));
        assert!(t.answer(second.id, Answer::Deny));
        assert_eq!(
            t.check_use(
                &Asking,
                &token(&t, id2),
                Capability::FilePickerRead,
                A,
                T1,
                None
            ),
            Use::Refused(CapError::Denied(Capability::FilePickerRead))
        );
        assert_eq!(
            t.granted(A, T1),
            vec![(
                Ask {
                    cap: Capability::ClipboardRead,
                    target: None
                },
                GrantScope::Page
            )]
        );
    }

    #[test]
    fn a_session_grant_carries_to_later_pages_until_revoked() {
        let mut t = GrantTable::new();
        let id = t
            .mint(&Asking, A, T1, P1, Capability::ClipboardWrite)
            .unwrap();
        let p = t.visible().unwrap().id;
        assert!(t.answer(p, Answer::AllowSession));
        let later = t
            .mint(&Asking, A, T2, P2, Capability::ClipboardWrite)
            .unwrap();
        assert_eq!(
            t.get(later).unwrap().state,
            GrantState::Granted(GrantScope::Session)
        );
        assert!(t.visible().is_none());
        let ask = Ask {
            cap: Capability::ClipboardWrite,
            target: None,
        };
        assert!(t.revoke_ask(A, &ask));
        for g in [id, later] {
            assert_eq!(t.get(g).unwrap().state, GrantState::Revoked);
        }
        let fresh = t
            .mint(&Asking, A, T2, P2, Capability::ClipboardWrite)
            .unwrap();
        assert!(matches!(
            t.get(fresh).unwrap().state,
            GrantState::Pending(_)
        ));
    }

    #[test]
    fn cross_origin_requests_ask_per_origin() {
        let mut t = GrantTable::new();
        let id = t
            .mint(&Asking, A, T1, P1, Capability::CrossOriginHttp)
            .unwrap();
        assert!(t.visible().is_none(), "nothing to ask before a use");
        let h = token(&t, id);
        let Use::Wait { prompt, .. } = t.check_use(
            &Asking,
            &h,
            Capability::CrossOriginHttp,
            A,
            T1,
            Some("https://api.test"),
        ) else {
            panic!("expected a prompt")
        };
        assert_eq!(
            t.visible().unwrap().to_string(),
            "http://a wants to send requests to https://api.test"
        );
        assert!(t.answer(prompt, Answer::AllowPage));
        let other = t.check_use(
            &Asking,
            &h,
            Capability::CrossOriginHttp,
            A,
            T1,
            Some("https://other.test"),
        );
        assert!(matches!(other, Use::Wait { .. }), "{other:?}");
        assert_eq!(
            t.check_use(
                &Asking,
                &h,
                Capability::CrossOriginHttp,
                A,
                T1,
                Some("https://api.test")
            ),
            Use::Allowed
        );
        // Revoking one other origin leaves the token able to ask for others.
        assert!(t.revoke_ask(
            A,
            &Ask {
                cap: Capability::CrossOriginHttp,
                target: Some("https://api.test".into())
            }
        ));
        assert_eq!(
            t.check_use(
                &Asking,
                &h,
                Capability::CrossOriginHttp,
                A,
                T1,
                Some("https://api.test")
            ),
            Use::Refused(CapError::Revoked(Capability::CrossOriginHttp))
        );
    }

    #[test]
    fn prompts_of_a_page_the_tab_left_are_dropped_and_their_answers_ignored() {
        let mut t = GrantTable::new();
        let id = t
            .mint(&Asking, A, T1, P1, Capability::ClipboardRead)
            .unwrap();
        let p = t.visible().unwrap().id;
        assert!(t.take_changed());
        t.tab_shows(T1, P1);
        assert!(!t.take_changed(), "still the same page");
        t.tab_shows(T1, P2);
        assert!(t.take_changed());
        assert!(t.visible().is_none());
        assert_eq!(t.get(id).unwrap().state, GrantState::NotAsked);
        assert!(
            !t.answer(p, Answer::AllowSession),
            "a stale answer is ignored"
        );
        assert_eq!(t.get(id).unwrap().state, GrantState::NotAsked);
        // The per-tab bound.
        for _ in 0..MAX_PROMPTS_PER_TAB {
            t.mint(&Asking, A, T1, P2, Capability::ClipboardRead)
                .unwrap();
        }
        let over = t
            .mint(&Asking, A, T1, P2, Capability::ClipboardRead)
            .unwrap();
        assert_eq!(t.get(over).unwrap().state, GrantState::NotAsked);
        assert_eq!(
            t.check_use(
                &Asking,
                &token(&t, over),
                Capability::ClipboardRead,
                A,
                T1,
                None
            ),
            Use::Refused(CapError::TooManyPrompts)
        );
        t.tab_closed(T1);
        assert!(t.visible().is_none());
        assert!(t.iter().all(|g| g.state == GrantState::Revoked));
    }
}
