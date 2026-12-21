//! Devtools: what a tab's page is made of and what it costs, read from the runtime, and a
//! local editor for its code.
//!
//! Devtools have no authority of their own: they read what the runtime already holds for the
//! tab (the page's projected client source, the transfer log, the symbol cache counts, memory
//! and GPU use against the limits, the diagnostics, what the page printed) and the cookies the
//! profile's jar holds for the page's host (names and attributes; never the value of an
//! `HttpOnly` cookie), and the only thing they change is the
//! page's code, here, through [`crate::tab::BrowserTab::edit_locally`]: never sent, marked
//! "locally modified", gone on reload. An edit cannot ask for capabilities the page's route
//! header did not grant.
//!
//! The drawer's state is one value ([`Devtools`]) moved by one function
//! ([`Devtools::apply`]):
//!
//! ```text
//!   Closed ── toggle ──▶ Open(Viewing) ── edit(module) ──▶ Open(Editing{module, text})
//!     ▲                    ▲   ▲                              │ change text
//!     └──── toggle ────────┘   ├──── applied ─────────────────┤
//!                              ├──── cancel ──────────────────┤
//!                              │                              ▼ rejected(error)
//!                              └──── cancel ── Open(Rejected{module, text, error})
//!                                                (change text → Editing)
//! ```

use rweb_protocol::cookie::{Cookie, CookieDomain, CookieUrl, Expiry, SameSite};
use rweb_runtime::ahead::{AheadEntry, AheadPhase};
use rweb_runtime::bridge::TabId;
use rweb_runtime::console::{ConsoleLine, Stream};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::tab::TabError;
use rweb_runtime::transport::{TransferEvent, TransferKind};
use rweb_runtime::{CacheStats, Diagnostic};

use crate::tab::BrowserTab;

/// The drawer. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Devtools {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open(EditState),
}

/// The code editor's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditState {
    /// The page's source, read-only.
    Viewing,
    /// Editing module `module`.
    Editing {
        /// The module.
        module: String,
        /// The text being edited.
        text: String,
    },
    /// The last apply was refused (the code does not compile, or the page moved on); the text
    /// is kept to fix.
    Rejected {
        /// The module.
        module: String,
        /// The text that was refused.
        text: String,
        /// Why.
        error: String,
    },
}

/// What moves the drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevtoolsEvent {
    /// Show or hide it.
    Toggle,
    /// Start editing `module`, from `text` (its current source).
    Edit {
        /// The module.
        module: String,
        /// Its source.
        text: String,
    },
    /// The text changed.
    Change(String),
    /// The edit was applied to the page.
    Applied,
    /// The edit was refused.
    Rejected(String),
    /// Leave the editor.
    Cancel,
}

impl Devtools {
    /// The transition function: the only place the drawer's state changes.
    pub fn apply(&mut self, event: DevtoolsEvent) {
        use DevtoolsEvent as E;
        use EditState as S;
        let next = match (std::mem::take(self), event) {
            (Self::Closed, E::Toggle) => Self::Open(S::Viewing),
            (Self::Open(_), E::Toggle) => Self::Closed,
            (Self::Open(_), E::Edit { module, text }) => Self::Open(S::Editing { module, text }),
            (
                Self::Open(S::Editing { module, .. } | S::Rejected { module, .. }),
                E::Change(text),
            ) => Self::Open(S::Editing { module, text }),
            (Self::Open(S::Editing { .. }), E::Applied) => Self::Open(S::Viewing),
            (Self::Open(S::Editing { module, text }), E::Rejected(error)) => {
                Self::Open(S::Rejected {
                    module,
                    text,
                    error,
                })
            }
            (Self::Open(_), E::Cancel) => Self::Open(S::Viewing),
            (s, _) => s,
        };
        *self = next;
    }

    /// Whether it is shown.
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    /// The module and text being edited, if any.
    pub fn editing(&self) -> Option<(&str, &str)> {
        match self {
            Self::Open(
                EditState::Editing { module, text } | EditState::Rejected { module, text, .. },
            ) => Some((module, text)),
            _ => None,
        }
    }
}

/// One module of the page's code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleSource {
    /// Its name.
    pub name: String,
    /// Its projected client source: what the browser received and runs.
    pub source: String,
}

/// What devtools show for a tab, read at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The runtime tab.
    pub tab: Option<TabId>,
    /// The page's origin and path.
    pub page: Option<String>,
    /// Its modules.
    pub modules: Vec<ModuleSource>,
    /// Whether it runs code edited here.
    pub locally_modified: bool,
    /// Requests and frames, oldest first.
    pub transfers: Vec<TransferEvent>,
    /// Bytes received in all.
    pub bytes_received: u64,
    /// Where the page's code items came from when it loaded.
    pub cache: CacheStats,
    /// CPU-side bytes the tab holds, and the soft and hard bounds.
    pub memory: (usize, usize, usize),
    /// GPU bytes the tab holds, the origin's whole use, and its budget.
    pub gpu: (u64, u64, u64),
    /// The page's error, if the tab is failed or showing a banner.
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
    /// What produces a Rust page: its interpreted code, or its guest module and how that
    /// stands (see [`crate::tab::Producer`]).
    pub producer: Option<String>,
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
        let ahead = tab.ahead();
        let Some(t) = tab.runtime_tab() else {
            return Self {
                diagnostics: tab.diagnostics().to_vec(),
                engine,
                producer,
                first_frame,
                frames_replaced,
                policy,
                known_origins,
                fetch_ahead,
                ahead,
                ..Self::default()
            };
        };
        let h = t.handle();
        let ctx = h.context();
        let limits = tab.runtime().limits();
        let instance = h.borrow();
        let page = instance.current_page().and_then(|p| instance.page(p));
        // A page drawn from data has no code: its path, and nothing to list.
        let drawn = instance.current_page().and_then(|p| instance.data_page(p));
        let memory = instance.memory();
        let ledger = tab.runtime().gpu_ledger(&ctx.origin);
        let ledger = ledger.borrow();
        // The page's console: a running guest's log lines, or what interpreted code printed.
        let page_ctx = tab.page_context().unwrap_or_else(|| ctx.clone());
        let console = page_ctx.console.borrow();
        let error = match instance.state() {
            rweb_runtime::TabState::Failed { error, .. } => Some(error.to_string()),
            _ => None,
        };
        Self {
            tab: Some(ctx.tab),
            page: page
                .map(|p| &p.path)
                .or(drawn.map(|d| &d.path))
                .map(|path| format!("{}{path}", ctx.origin)),
            modules: page
                .map(|p| {
                    p.program
                        .modules
                        .iter()
                        .map(|m| ModuleSource {
                            name: m.name.clone(),
                            source: m.source.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            locally_modified: page.is_some_and(|p| p.locally_modified),
            transfers: ctx.stats.log(),
            bytes_received: ctx.stats.bytes_received(),
            cache: page.map(|p| p.cache).unwrap_or_default(),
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
            first_frame,
            frames_replaced,
            policy,
            known_origins,
            fetch_ahead,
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

    /// The producer line: what produces the page (`page: interpreted`, `page: guest module
    /// … (running)`), or `None` without a Rust page.
    pub fn producer_line(&self) -> Option<String> {
        self.producer.as_ref().map(|p| format!("page: {p}"))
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

    /// The fetch ahead lines: `fetch ahead: off`, or one line per target the tab fetched ahead
    /// from the page shown (`fetched ahead: /orders/2  held  1.2 KB`), or `fetch ahead: nothing
    /// held`. Nothing fetched ahead is in the transfer log: these lines are where it shows.
    pub fn ahead_lines(&self) -> Vec<String> {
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

/// The text a refused edit shows.
pub fn edit_error(e: &TabError) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_drawer_moves_only_as_drawn() {
        let mut d = Devtools::default();
        d.apply(DevtoolsEvent::Change("x".into()));
        assert_eq!(d, Devtools::Closed);
        d.apply(DevtoolsEvent::Toggle);
        assert_eq!(d, Devtools::Open(EditState::Viewing));
        d.apply(DevtoolsEvent::Applied);
        assert_eq!(d, Devtools::Open(EditState::Viewing), "nothing to apply");
        d.apply(DevtoolsEvent::Edit {
            module: "m".into(),
            text: "a".into(),
        });
        d.apply(DevtoolsEvent::Change("b".into()));
        assert_eq!(d.editing(), Some(("m", "b")));
        d.apply(DevtoolsEvent::Rejected("does not compile".into()));
        assert_eq!(
            d,
            Devtools::Open(EditState::Rejected {
                module: "m".into(),
                text: "b".into(),
                error: "does not compile".into()
            })
        );
        assert_eq!(d.editing(), Some(("m", "b")), "the text is kept to fix");
        d.apply(DevtoolsEvent::Change("c".into()));
        d.apply(DevtoolsEvent::Applied);
        assert_eq!(d, Devtools::Open(EditState::Viewing));
        d.apply(DevtoolsEvent::Edit {
            module: "m".into(),
            text: "a".into(),
        });
        d.apply(DevtoolsEvent::Cancel);
        assert_eq!(d, Devtools::Open(EditState::Viewing));
        d.apply(DevtoolsEvent::Toggle);
        assert!(!d.is_open());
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
                        kind: "code",
                        bytes: 4200,
                    },
                },
                TransferEvent {
                    at: None,
                    kind: TransferKind::Frame {
                        kind: "props",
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
                "+12.3 ms  code  4.1 KB",
                "-  props  12 B"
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
