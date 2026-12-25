//! Devtools: what a tab's page is and what it costs, read from the runtime.
//!
//! Devtools have no authority of their own and change nothing: they read what the runtime
//! already holds for the tab (what produces the page and where its module came from, the
//! transfer log, memory and GPU use against the limits, the diagnostics, what the page
//! printed, what was fetched ahead) and the cookies the profile's jar holds for the page's
//! host (names and attributes; never the value of an `HttpOnly` cookie). A page's code is not
//! there to show: the browser holds none (an interactive page runs as its guest module). Of a
//! conversation with an AI service they show what the service or the system said when no whole
//! answer came, which is said nowhere else.
//!
//! The drawer's state is one value ([`Devtools`]) moved by one function
//! ([`Devtools::apply`]):
//!
//! ```text
//!   Closed ── toggle ──▶ Open ── toggle ──▶ Closed
//! ```

use rweb_protocol::cookie::{Cookie, CookieDomain, CookieUrl, Expiry, SameSite};
use rweb_runtime::Diagnostic;
use rweb_runtime::TabId;
use rweb_runtime::ahead::{AheadEntry, AheadPhase};
use rweb_runtime::console::{ConsoleLine, Stream};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::guest::ModuleHash;
use rweb_runtime::module_state::ModuleState;
use rweb_runtime::transport::{TransferEvent, TransferKind};

use crate::ai::{AiConversation, AiExchange, shortened};
use crate::tab::BrowserTab;

/// The longest line on why a question has no whole answer, in bytes.
const MAX_FAILURE_BYTES: usize = 1024;

/// The drawer. See the module documentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Devtools {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open,
}

/// What moves the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevtoolsEvent {
    /// Show or hide it.
    Toggle,
}

impl Devtools {
    /// The transition function: the only place the drawer's state changes.
    pub fn apply(&mut self, event: DevtoolsEvent) {
        *self = match (*self, event) {
            (Self::Closed, DevtoolsEvent::Toggle) => Self::Open,
            (Self::Open, DevtoolsEvent::Toggle) => Self::Closed,
        };
    }

    /// Whether it is shown.
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }
}

/// What devtools show for a tab, read at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The runtime tab.
    pub tab: Option<TabId>,
    /// The page's origin and path.
    pub page: Option<String>,
    /// Requests and frames, oldest first.
    pub transfers: Vec<TransferEvent>,
    /// Bytes received in all.
    pub bytes_received: u64,
    /// CPU-side bytes the tab holds, and the soft and hard bounds.
    pub memory: (usize, usize, usize),
    /// GPU bytes the tab holds, the origin's whole use, and its budget.
    pub gpu: (u64, u64, u64),
    /// The page's error, if the tab is failed or showing a banner. Of a conversation, why its last
    /// question has no whole answer: `api.example.com: the service answered 429: Slow down`.
    pub error: Option<String>,
    /// Diagnostics from events and tasks.
    pub diagnostics: Vec<Diagnostic>,
    /// What page code printed, oldest first (the tab's console, bounded in bytes).
    pub console: Vec<ConsoleLine>,
    /// Lines the console dropped to stay within its bound.
    pub console_dropped: u64,
    /// The cookies that go to the page's host (see [`Snapshot::with_cookies`]).
    pub cookies: Vec<CookieRow>,
    /// Which engine shows the page (`rust` or `web`), if one does.
    pub engine: Option<&'static str>,
    /// What produces a Rust page: its data, or its guest module and how that stands (see
    /// [`crate::tab::Producer`]).
    pub producer: Option<String>,
    /// The guest modules of the page's origin the runtime knows, whichever tab asked for them,
    /// and how each stands: the one asked for last first.
    pub modules: Vec<(ModuleHash, ModuleState)>,
    /// How the server's first frame of the page stands, if one came (see `crate::guest`).
    pub first_frame: Option<String>,
    /// How many of the server's first frames what took over replaced, in the tab's life.
    pub frames_replaced: u64,
    /// The HTML fallback policy's mode.
    pub policy: &'static str,
    /// How many origins are known to serve rweb frames.
    pub known_origins: usize,
    /// Whether the runtime fetches links' answers ahead (the browser's switch).
    pub fetch_ahead: bool,
    /// Whether the runtime opens connections ahead (the browser's switch).
    pub connect_ahead: bool,
    /// What the tab fetched ahead from the page shown, oldest first.
    pub ahead: Vec<AheadEntry>,
}

/// One cookie as devtools show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieRow {
    /// Its name.
    pub name: String,
    /// Its value; `None` for an `HttpOnly` cookie, whose value devtools never show.
    pub value: Option<String>,
    /// `Domain=…`, or host-only.
    pub domain: CookieDomain,
    /// Its path.
    pub path: String,
    /// Whether it goes only on secure requests.
    pub secure: bool,
    /// Whether it is `HttpOnly`.
    pub http_only: bool,
    /// Its `SameSite` rule.
    pub same_site: SameSite,
    /// When it expires.
    pub expiry: Expiry,
}

impl CookieRow {
    /// The row for `cookie`.
    pub fn of(cookie: &Cookie) -> Self {
        Self {
            name: cookie.name().to_owned(),
            value: (!cookie.is_http_only()).then(|| cookie.value().to_owned()),
            domain: cookie.domain().clone(),
            path: cookie.path().to_owned(),
            secure: cookie.is_secure(),
            http_only: cookie.is_http_only(),
            same_site: cookie.same_site(),
            expiry: cookie.expiry(),
        }
    }

    /// `name=value  host-only  path=/  Secure  HttpOnly  SameSite=Lax  session`, the value
    /// of an `HttpOnly` cookie left out.
    pub fn line(&self) -> String {
        let mut parts = vec![match &self.value {
            Some(v) => format!("{}={v}", self.name),
            None => format!("{} (value hidden)", self.name),
        }];
        parts.push(match &self.domain {
            CookieDomain::HostOnly => "host-only".to_owned(),
            CookieDomain::Domain(d) => format!("Domain={d}"),
        });
        parts.push(format!("path={}", self.path));
        if self.secure {
            parts.push("Secure".to_owned());
        }
        if self.http_only {
            parts.push("HttpOnly".to_owned());
        }
        parts.push(format!("SameSite={}", self.same_site.as_str()));
        parts.push(match self.expiry {
            Expiry::Session => "session".to_owned(),
            Expiry::At(at) => format!("until {}", utc_text(at)),
        });
        parts.join("  ")
    }
}

/// `2027-06-09 10:18:14 UTC` for seconds since the Unix epoch.
fn utc_text(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    // Days to a civil date (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Why the last question of `conversation` has no whole answer, when its request failed: which service was
/// asked, and what it or the system said, on one line. The key was taken out of that when it came
/// ([`crate::ai::AnswerStream`]).
fn failure(conversation: &AiConversation) -> Option<String> {
    let AiExchange::Failed { error, .. } = conversation.exchange() else {
        return None;
    };
    let host = conversation.service().endpoint.authority();
    Some(shortened(&format!("{host}: {error}"), MAX_FAILURE_BYTES))
}

impl Snapshot {
    /// What devtools show for `tab` now.
    pub fn of(tab: &BrowserTab) -> Self {
        let profile = tab.web().profile();
        let engine = tab.engine().map(|e| e.label());
        let producer = tab.producer().map(|p| p.describe());
        let first_frame = tab.frame_phase().map(|p| p.describe());
        let frames_replaced = tab.frames_replaced();
        let policy = profile.mode_name();
        let known_origins = profile.known_origins();
        let fetch_ahead = tab.runtime().fetch_ahead();
        let connect_ahead = tab.runtime().connects_ahead();
        let ahead = tab.ahead();
        let Some(t) = tab.runtime_tab() else {
            return Self {
                error: tab.conversation().and_then(failure),
                diagnostics: tab.diagnostics().to_vec(),
                engine,
                producer,
                first_frame,
                frames_replaced,
                policy,
                known_origins,
                fetch_ahead,
                connect_ahead,
                ahead,
                ..Self::default()
            };
        };
        let h = t;
        let ctx = h.context();
        let limits = tab.runtime().limits();
        let instance = h.borrow();
        let path = instance.shown_path().map(str::to_owned);
        let memory = instance.memory();
        let ledger = tab.runtime().gpu_ledger(&ctx.origin);
        let ledger = ledger.borrow();
        // The page's transfers: its load's, then what the page that runs made itself (its
        // requests, or its exchanges with the server that drives it), by time.
        let own = tab.guest_page().map(|g| g.context().clone());
        let mut transfers = ctx.stats.log();
        let mut bytes_received = ctx.stats.bytes_received();
        if let Some(own) = &own {
            transfers.extend(own.stats.log());
            transfers.sort_by_key(|e| e.at);
            bytes_received += own.stats.bytes_received();
        }
        // The page's console: a running guest's log lines.
        let page_ctx = own.unwrap_or_else(|| ctx.clone());
        let console = page_ctx.console.borrow();
        let error = match instance.state() {
            rweb_runtime::TabState::Failed { error, .. } => Some(error.to_string()),
            _ => None,
        };
        Self {
            tab: Some(ctx.tab),
            page: path.map(|path| format!("{}{path}", ctx.origin)),
            transfers,
            bytes_received,
            memory: (
                memory.total(),
                limits.memory.soft_bytes,
                limits.memory.hard_bytes,
            ),
            gpu: (
                ledger.owner_bytes(ctx.gpu.owner()),
                ledger.used(),
                ledger.budget(),
            ),
            error,
            diagnostics: tab.diagnostics().to_vec(),
            console: console.lines().cloned().collect(),
            console_dropped: console.dropped(),
            cookies: Vec::new(),
            engine,
            producer,
            modules: tab.runtime().module_states(&ctx.origin),
            first_frame,
            frames_replaced,
            policy,
            known_origins,
            fetch_ahead,
            connect_ahead,
            ahead,
        }
    }

    /// The engine line: which engine shows the page, the policy's mode, and how many origins
    /// are known to serve rweb frames.
    pub fn engine_line(&self) -> String {
        format!(
            "engine: {} · policy: {} · known Rust origins: {}",
            self.engine.unwrap_or("none"),
            self.policy,
            self.known_origins
        )
    }

    /// The producer line: what produces the page (`page: drawn from the server's data …`,
    /// `page: guest module … (running)`), or `None` without a Rust page.
    pub fn producer_line(&self) -> Option<String> {
        self.producer.as_ref().map(|p| format!("page: {p}"))
    }

    /// One line per guest module of the page's origin: `module <hash>: ready`, or why it is not
    /// (`module <hash>: failed (…)`).
    pub fn module_lines(&self) -> Vec<String> {
        self.modules
            .iter()
            .map(|(hash, state)| match state {
                ModuleState::Failed(why) => format!("module {hash}: failed ({why})"),
                state => format!("module {hash}: {}", state.name()),
            })
            .collect()
    }

    /// The first frame line: how the server's first frame of the page stands, and how many
    /// such frames were replaced in this tab (`None` when neither has anything to say).
    pub fn first_frame_line(&self) -> Option<String> {
        if self.first_frame.is_none() && self.frames_replaced == 0 {
            return None;
        }
        let phase = self.first_frame.as_deref().unwrap_or("none for this page");
        Some(format!(
            "server first frame: {phase} · replaced in this tab: {}",
            self.frames_replaced
        ))
    }

    /// The lines on what is done ahead: `connect ahead: off` when it is, then `fetch ahead:
    /// off`, or one line per target the tab fetched ahead from the page shown (`fetched ahead:
    /// /orders/2  held  1.2 KB`), or `fetch ahead: nothing held`. Nothing fetched ahead is in
    /// the transfer log: these lines are where it shows.
    pub fn ahead_lines(&self) -> Vec<String> {
        let mut lines = self.fetch_ahead_lines();
        if !self.connect_ahead {
            lines.insert(0, "connect ahead: off".to_owned());
        }
        lines
    }

    fn fetch_ahead_lines(&self) -> Vec<String> {
        if !self.fetch_ahead {
            return vec!["fetch ahead: off".to_owned()];
        }
        if self.ahead.is_empty() {
            return vec!["fetch ahead: nothing held".to_owned()];
        }
        self.ahead
            .iter()
            .map(|e| match &e.phase {
                AheadPhase::Held { bytes } => format!(
                    "fetched ahead: {}  held  {}",
                    e.path,
                    bytes_text(*bytes as u64)
                ),
                AheadPhase::Dropped(why) => {
                    format!("fetched ahead: {}  dropped ({why})", e.path)
                }
                phase => format!("fetched ahead: {}  {}", e.path, phase.name()),
            })
            .collect()
    }

    /// The same snapshot listing the cookies `jar` holds that go to the page's host, on some
    /// request (none without a page). Reading them does not count as using them.
    pub fn with_cookies(mut self, jar: &CookieJar) -> Self {
        let host = self
            .page
            .as_deref()
            .and_then(|page| CookieUrl::parse(page).ok());
        self.cookies = match host {
            Some(url) => jar
                .cookies_for_host(url.host())
                .iter()
                .map(CookieRow::of)
                .collect(),
            None => Vec::new(),
        };
        self
    }

    /// The cookies as lines (see [`CookieRow::line`]), or one line saying there are none.
    pub fn cookie_lines(&self) -> Vec<String> {
        if self.cookies.is_empty() {
            return vec!["(no cookies)".to_owned()];
        }
        self.cookies.iter().map(CookieRow::line).collect()
    }

    /// The console as lines: `out  text` and `err  text`, a print's trailing newline dropped,
    /// after a line that counts the dropped ones when there are any.
    pub fn console_lines(&self) -> Vec<String> {
        let dropped = (self.console_dropped > 0)
            .then(|| format!("({} earlier lines dropped)", self.console_dropped));
        dropped
            .into_iter()
            .chain(self.console.iter().map(|l| {
                let stream = match l.stream {
                    Stream::Stdout => "out",
                    Stream::Stderr => "err",
                };
                format!("{stream}  {}", l.text.strip_suffix('\n').unwrap_or(&l.text))
            }))
            .collect()
    }

    /// The transfer log as lines: `+12.3 ms  request  http://…`, `+12.8 ms  answer  200  reused
    /// connection` and `+12.9 ms  code  4.1 KB`, times from the first entry.
    pub fn transfer_lines(&self) -> Vec<String> {
        let start = self.transfers.iter().find_map(|e| e.at);
        self.transfers
            .iter()
            .map(|e| {
                let at = match (e.at, start) {
                    (Some(at), Some(s)) => {
                        format!("+{:.1} ms", at.saturating_sub(s).as_secs_f64() * 1000.0)
                    }
                    _ => "-".to_owned(),
                };
                match &e.kind {
                    TransferKind::Request { url } => format!("{at}  request  {url}"),
                    TransferKind::Answer { status, reused, .. } => match reused {
                        Some(true) => format!("{at}  answer  {status}  reused connection"),
                        Some(false) => format!("{at}  answer  {status}  new connection"),
                        None => format!("{at}  answer  {status}"),
                    },
                    TransferKind::Frame { kind, bytes } => {
                        format!("{at}  {kind}  {}", bytes_text(*bytes as u64))
                    }
                    TransferKind::Exchange { up, down } => format!(
                        "{at}  events  {} up, {} down",
                        bytes_text(*up as u64),
                        bytes_text(*down as u64)
                    ),
                    TransferKind::Module { from, bytes } => {
                        format!(
                            "{at}  module  {}  {}",
                            from.name(),
                            bytes_text(*bytes as u64)
                        )
                    }
                }
            })
            .collect()
    }
}

/// `512 B`, `4.1 KB`, `2.0 MB`.
pub fn bytes_text(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_drawer_moves_only_as_drawn() {
        let mut d = Devtools::default();
        assert!(!d.is_open());
        d.apply(DevtoolsEvent::Toggle);
        assert_eq!(d, Devtools::Open);
        d.apply(DevtoolsEvent::Toggle);
        assert_eq!(d, Devtools::Closed);
    }

    #[test]
    fn transfer_lines_and_sizes() {
        let s = Snapshot {
            transfers: vec![
                TransferEvent {
                    at: Some(Duration::from_millis(100)),
                    kind: TransferKind::Request {
                        url: "http://127.0.0.1:1/orders".into(),
                    },
                },
                TransferEvent {
                    at: Some(Duration::from_micros(110_000)),
                    kind: TransferKind::Answer {
                        url: "http://127.0.0.1:1/orders".into(),
                        status: 200,
                        reused: Some(true),
                    },
                },
                TransferEvent {
                    at: Some(Duration::from_micros(112_300)),
                    kind: TransferKind::Frame {
                        kind: "first frame",
                        bytes: 4200,
                    },
                },
                TransferEvent {
                    at: None,
                    kind: TransferKind::Frame {
                        kind: "guest input",
                        bytes: 12,
                    },
                },
            ],
            ..Snapshot::default()
        };
        assert_eq!(
            s.transfer_lines(),
            [
                "+0.0 ms  request  http://127.0.0.1:1/orders",
                "+10.0 ms  answer  200  reused connection",
                "+12.3 ms  first frame  4.1 KB",
                "-  guest input  12 B"
            ]
        );
        assert_eq!(bytes_text(3 * 1_048_576), "3.0 MB");
    }

    #[test]
    fn cookies_list_the_page_host_and_never_an_http_only_value() {
        let now = 1_800_000_000;
        let jar = CookieJar::new(std::sync::Arc::new(move || now));
        let from = CookieUrl::parse("https://shop.example/a").unwrap();
        jar.store(&from, "session=s3cret; HttpOnly; SameSite=Strict; Path=/")
            .unwrap();
        jar.store(&from, "theme=dark; Domain=shop.example; Max-Age=60")
            .unwrap();
        jar.store(&CookieUrl::parse("https://other.example/").unwrap(), "x=1")
            .unwrap();
        let s = Snapshot {
            page: Some("https://shop.example/a/b".into()),
            ..Snapshot::default()
        }
        .with_cookies(&jar);
        assert_eq!(
            s.cookie_lines(),
            [
                "session (value hidden)  host-only  path=/  HttpOnly  SameSite=Strict  session",
                "theme=dark  Domain=shop.example  path=/  SameSite=Lax  \
                 until 2027-01-15 08:01:00 UTC",
            ]
        );
        assert!(!format!("{s:?}").contains("s3cret"));
        // Without a page there is no host to list.
        assert_eq!(
            Snapshot::default().with_cookies(&jar).cookie_lines(),
            ["(no cookies)"]
        );
        assert_eq!(utc_text(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_text(951_825_600), "2000-02-29 12:00:00 UTC");
    }
}
