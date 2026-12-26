//! The command line, and where the browser keeps its files.
//!
//! ```text
//! rweb-browser [OPTIONS] [URL]          open a window (at URL)
//! rweb-browser [OPTIONS] --smoke URL    open a window, load URL, draw one frame, print one
//!                                       line, exit
//! rweb-browser [OPTIONS] --smoke URL --smoke URL ...
//!                                       the same for each URL in turn, in one tab
//! ```
//!
//! The smoke line is `ok <url> <state> <ms> first-frame <ms>` (the page's state when the
//! frame was drawn, `ready` for a page that is interactive, the milliseconds from that URL's start to that frame, and to the first
//! frame that showed the page, which is earlier when the server's first frame showed before
//! the page was interactive) or `error <url> <reason>`. With
//! several URLs, each is loaded once the previous one's frame is drawn, and a failure ends the
//! run ([`SmokeRun`]). The exit status is 0 when every line is `ok` and 1 otherwise. With
//! `--smoke-links`, each URL after the first is followed as a link of the page shown instead of
//! typed, after what a pointer resting on the link starts ahead of it ended (its answer
//! fetched, or a connection opened, unless a switch below turns that off); its clock starts at
//! the follow. With `--smoke-click KEY`, once a
//! page's frame is drawn its node keyed `KEY` is clicked, and the line ends with ` click <ms>`:
//! from the click to the frame drawn once the page has nothing left to do.
//!
//! The options set the HTML fallback policy (see `docs/WEBVIEW.md`), one for the process:
//!
//! ```text
//! --web-policy unrestricted|app-shell|zero-trust   the mode (default: unrestricted)
//! --primary-origin ORIGIN     app-shell: the app's own origin, served only as rweb frames
//! --allow-html HOST           app-shell, zero-trust: a host (or *.domain) whose HTML pages a
//!                             web surface shows (repeatable)
//! --rust-only HOST            zero-trust: a host (or *.domain) only ever served as rweb
//!                             frames (repeatable)
//! --rust-origin ORIGIN        an origin known to serve rweb frames from the start
//!                             (repeatable)
//! --unlisted-html block|external
//!                             app-shell, zero-trust: what an unlisted host's HTML page does
//!                             (default: block)
//! --web-ephemeral             web surfaces keep nothing once a sign-in is handed back
//! ```
//!
//! And switches for what is done ahead of a navigation (see `docs/BROWSER.md`):
//!
//! ```text
//! --no-fetch-ahead            never fetch a link's page before it is followed
//! --no-connect-ahead          never open a connection before a navigation needs it
//! --smoke-links               the smoke run follows its later URLs as links (see above)
//! --smoke-click KEY           the smoke run clicks the node keyed KEY of each page (see above)
//! ```
//!
//! The policy is checked as it is parsed ([`WebFallbackPolicy::new`]); a bad one is an error
//! that names what is wrong.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rweb_runtime::cookies::CookieJar;
use rweb_webview::{PolicyError, UnlistedHtml, WebFallbackMode, WebFallbackPolicy};

use crate::web::WebProfile;

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Open a window, at a URL if given.
    Window {
        /// The URL to open first.
        url: Option<String>,
        /// The HTML fallback policy.
        web: WebOptions,
        /// Whether links' pages are fetched ahead (`--no-fetch-ahead` turns it off).
        fetch_ahead: bool,
        /// Whether connections are opened ahead (`--no-connect-ahead` turns it off).
        connect_ahead: bool,
    },
    /// The smoke run.
    Smoke {
        /// The URLs to load, in order, in one tab (at least one).
        urls: Vec<String>,
        /// The HTML fallback policy.
        web: WebOptions,
        /// Whether links' pages are fetched ahead (`--no-fetch-ahead` turns it off).
        fetch_ahead: bool,
        /// Whether connections are opened ahead (`--no-connect-ahead` turns it off).
        connect_ahead: bool,
        /// How the URLs after the first are loaded.
        loads: SmokeLoads,
        /// The key of the node clicked on each page once it is drawn (`--smoke-click`).
        click: Option<String>,
    },
    /// Print the usage.
    Help,
}

/// How a smoke run loads its URLs after the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SmokeLoads {
    /// Typed into the URL bar.
    #[default]
    Typed,
    /// Followed as links of the page shown (`--smoke-links`), each after what a pointer
    /// resting on it starts ahead.
    Links,
}

/// The usage text.
pub const USAGE: &str = "usage: rweb-browser [OPTIONS] [URL]
       rweb-browser [OPTIONS] --smoke URL [--smoke URL ...]
options:
  --web-policy unrestricted|app-shell|zero-trust
  --primary-origin ORIGIN   --allow-html HOST   --rust-only HOST   --rust-origin ORIGIN
  --unlisted-html block|external   --web-ephemeral   --no-fetch-ahead
  --no-connect-ahead
  --smoke-links   --smoke-click KEY";

/// The HTML fallback policy the command line set: valid (checked when parsed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebOptions {
    /// The mode.
    pub mode: WebFallbackMode,
    /// Origins known to serve rweb frames from the start.
    pub rust_origins: Vec<String>,
    /// Whether web surfaces keep nothing once a sign-in is handed back.
    pub ephemeral: bool,
}

impl Default for WebOptions {
    /// [`WebFallbackMode::UnrestrictedPublic`], nothing known, surfaces that keep their
    /// cookies.
    fn default() -> Self {
        Self {
            mode: WebFallbackMode::UnrestrictedPublic,
            rust_origins: Vec::new(),
            ephemeral: false,
        }
    }
}

impl WebOptions {
    /// The process's web profile, over `jar` (the profile's, which the network thread
    /// applies).
    pub fn profile(&self, jar: CookieJar) -> Result<WebProfile, PolicyError> {
        Ok(WebProfile::new(self.mode.clone(), &self.rust_origins, jar)?.ephemeral(self.ephemeral))
    }
}

/// The policy flags as given, before they make a mode.
#[derive(Default)]
struct PolicyFlags {
    mode: Option<String>,
    primary: Option<String>,
    allow_html: Vec<String>,
    rust_only: Vec<String>,
    rust_origins: Vec<String>,
    unlisted: Option<String>,
    ephemeral: bool,
}

impl PolicyFlags {
    fn options(self) -> Result<WebOptions, String> {
        let unlisted = match self.unlisted.as_deref() {
            None | Some("block") => UnlistedHtml::Block,
            Some("external") => UnlistedHtml::OpenExternally,
            Some(other) => {
                return Err(format!(
                    "--unlisted-html is `block` or `external`, not `{other}`"
                ));
            }
        };
        let restricted_only = |what: &str, given: bool| {
            if given {
                Err(format!(
                    "{what} applies to --web-policy app-shell or zero-trust only"
                ))
            } else {
                Ok(())
            }
        };
        let mode = match self.mode.as_deref().unwrap_or("unrestricted") {
            "unrestricted" => {
                restricted_only("--allow-html", !self.allow_html.is_empty())?;
                restricted_only("--unlisted-html", self.unlisted.is_some())?;
                restricted_only("--primary-origin", self.primary.is_some())?;
                restricted_only("--rust-only", !self.rust_only.is_empty())?;
                WebFallbackMode::UnrestrictedPublic
            }
            "app-shell" => {
                if !self.rust_only.is_empty() {
                    return Err("--rust-only applies to --web-policy zero-trust only".into());
                }
                WebFallbackMode::BrandedAppShell {
                    primary_rust_origin: self
                        .primary
                        .ok_or("--web-policy app-shell needs --primary-origin")?,
                    allowed_html_hosts: self.allow_html,
                    unlisted,
                }
            }
            "zero-trust" => {
                if self.primary.is_some() {
                    return Err("--primary-origin applies to --web-policy app-shell only".into());
                }
                WebFallbackMode::EnterpriseZeroTrust {
                    strict_rust_only_hosts: self.rust_only,
                    allowed_html_hosts: self.allow_html,
                    unlisted,
                }
            }
            other => {
                return Err(format!(
                    "--web-policy is `unrestricted`, `app-shell` or `zero-trust`, not `{other}`"
                ));
            }
        };
        WebFallbackPolicy::new(mode.clone(), &self.rust_origins)
            .map_err(|e| format!("the web policy is not valid: {e}"))?;
        Ok(WebOptions {
            mode,
            rust_origins: self.rust_origins,
            ephemeral: self.ephemeral,
        })
    }
}

impl Command {
    /// Parses the arguments after the program name.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let all: Vec<String> = args.into_iter().collect();
        if let [h] = all.as_slice()
            && (h == "-h" || h == "--help")
        {
            return Ok(Self::Help);
        }
        let mut args = all.into_iter();
        let mut flags = PolicyFlags::default();
        let mut url = None;
        let mut smoke = Vec::new();
        let mut fetch_ahead = true;
        let mut connect_ahead = true;
        let mut loads = SmokeLoads::Typed;
        let mut click = None;
        while let Some(arg) = args.next() {
            let mut value = |name: &str| {
                args.next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match arg.as_str() {
                "--smoke" => {
                    if url.is_some() {
                        return Err("--smoke takes its URLs after it, and no other".into());
                    }
                    smoke.push(args.next().ok_or("--smoke needs a URL")?);
                }
                "--web-policy" => flags.mode = Some(value("--web-policy")?),
                "--primary-origin" => flags.primary = Some(value("--primary-origin")?),
                "--allow-html" => flags.allow_html.push(value("--allow-html")?),
                "--rust-only" => flags.rust_only.push(value("--rust-only")?),
                "--rust-origin" => flags.rust_origins.push(value("--rust-origin")?),
                "--unlisted-html" => flags.unlisted = Some(value("--unlisted-html")?),
                "--web-ephemeral" => flags.ephemeral = true,
                "--no-fetch-ahead" => fetch_ahead = false,
                "--no-connect-ahead" => connect_ahead = false,
                "--smoke-links" => loads = SmokeLoads::Links,
                "--smoke-click" => click = Some(value("--smoke-click")?),
                a if !a.starts_with('-') && url.is_none() && smoke.is_empty() => {
                    url = Some(arg.clone());
                }
                _ => return Err(format!("unexpected argument: {arg}")),
            }
        }
        let web = flags.options()?;
        Ok(if smoke.is_empty() {
            if loads == SmokeLoads::Links {
                return Err("--smoke-links applies to the smoke run only".into());
            }
            if click.is_some() {
                return Err("--smoke-click applies to the smoke run only".into());
            }
            Self::Window {
                url,
                web,
                fetch_ahead,
                connect_ahead,
            }
        } else {
            Self::Smoke {
                urls: smoke,
                web,
                fetch_ahead,
                connect_ahead,
                loads,
                click,
            }
        })
    }
}

/// How the smoke run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmokeOutcome {
    /// A frame was drawn with the runtime tab in `state`, `elapsed` after the start.
    Drawn {
        /// The runtime tab's state name.
        state: String,
        /// From start to the frame.
        elapsed: Duration,
        /// From start to the first frame that showed the page (at most `elapsed`).
        first_frame: Duration,
        /// From the click ([`SmokeRun::with_click`]) to the frame drawn once the page had
        /// nothing left to do, if one was made.
        click: Option<Duration>,
    },
    /// It failed.
    Failed(String),
}

impl SmokeOutcome {
    /// The one line the smoke run prints.
    pub fn line(&self, url: &str) -> String {
        match self {
            Self::Drawn {
                state,
                elapsed,
                first_frame,
                click,
            } => {
                let mut line = format!(
                    "ok {url} {state} {} first-frame {}",
                    elapsed.as_millis(),
                    first_frame.as_millis()
                );
                if let Some(click) = click {
                    line.push_str(&format!(" click {}", click.as_millis()));
                }
                line
            }
            Self::Failed(reason) => {
                let reason: String = reason
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                format!("error {url} {reason}")
            }
        }
    }

    /// The process's exit status.
    pub fn status(&self) -> i32 {
        match self {
            Self::Drawn { .. } => 0,
            Self::Failed(_) => 1,
        }
    }
}

/// A smoke run over its URLs: which one is loading, since when, and whether its frame is being
/// drawn. [`SmokeRun::settled`] is the only move between loads, and it takes the index of the
/// load it is about, so a report about an earlier load (its guard firing late, say) changes
/// nothing.
#[derive(Debug)]
pub struct SmokeRun {
    urls: Vec<String>,
    loads: SmokeLoads,
    click: Option<String>,
    stage: SmokeStage,
}

/// Where a smoke run stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmokeStage {
    /// URL `index`, a link to follow, is being fetched ahead first: its clock has not started
    /// ([`SmokeRun::begin`] starts it).
    Preparing {
        /// The URL's index.
        index: usize,
    },
    /// URL `index` is loading, since `started`.
    Loading {
        /// The URL's index.
        index: usize,
        /// When its load started.
        started: Instant,
        /// When a frame first showed its page, if one did yet.
        first_frame: Option<Instant>,
    },
    /// URL `index` settled and its frame is being drawn.
    Drawing {
        /// The URL's index.
        index: usize,
        /// When its load started.
        started: Instant,
        /// When a frame first showed its page, if one did yet.
        first_frame: Option<Instant>,
    },
    /// URL `index` was drawn and the run's click was made on it, at `clicked`: once the page
    /// has nothing left to do, a frame is drawn and its line is out.
    Clicking {
        /// The URL's index.
        index: usize,
        /// The runtime tab's state name when the page was drawn.
        state: String,
        /// From the load's start to that frame.
        elapsed: Duration,
        /// From the load's start to the first frame that showed the page.
        first_frame: Duration,
        /// When the click was made.
        clicked: Instant,
    },
    /// Every line is out; the process exits with `status`.
    Finished {
        /// The exit status.
        status: i32,
    },
}

/// One line of a smoke run, and what comes after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmokeLine {
    /// The URL the line is about.
    pub url: String,
    /// How its load ended.
    pub outcome: SmokeOutcome,
    /// What the run does next.
    pub next: SmokeNext,
}

impl SmokeLine {
    /// The text printed for this line.
    pub fn text(&self) -> String {
        self.outcome.line(&self.url)
    }
}

/// What a smoke run does after a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmokeNext {
    /// Load URL `index`, `url` (its clock started when the line was made; for a link, when it
    /// is followed, once prepared).
    Load {
        /// The URL's index.
        index: usize,
        /// The URL.
        url: String,
    },
    /// The run is over: exit with this status.
    Exit(i32),
}

impl SmokeRun {
    /// A run over `urls`, the first loading since `now`. `None` without a URL.
    pub fn new(urls: Vec<String>, now: Instant) -> Option<Self> {
        if urls.is_empty() {
            return None;
        }
        Some(Self {
            urls,
            loads: SmokeLoads::Typed,
            click: None,
            stage: SmokeStage::Loading {
                index: 0,
                started: now,
                first_frame: None,
            },
        })
    }

    /// The same run, loading its URLs after the first as `loads` says.
    pub fn with_loads(mut self, loads: SmokeLoads) -> Self {
        self.loads = loads;
        self
    }

    /// The same run, clicking the node keyed `key` (if given) of each page once it is drawn.
    pub fn with_click(mut self, key: Option<String>) -> Self {
        self.click = key;
        self
    }

    /// The load whose page is being clicked, and the key of the node to click, if one is.
    pub fn clicking(&self) -> Option<(usize, &str)> {
        match (&self.stage, &self.click) {
            (SmokeStage::Clicking { index, .. }, Some(key)) => Some((*index, key.as_str())),
            _ => None,
        }
    }

    /// How the run loads its URLs after the first.
    pub fn loads(&self) -> SmokeLoads {
        self.loads
    }

    /// The link being prepared (fetched ahead) and its index, if one is.
    pub fn preparing(&self) -> Option<(usize, &str)> {
        match self.stage {
            SmokeStage::Preparing { index } => Some((index, self.urls[index].as_str())),
            _ => None,
        }
    }

    /// Link `index` is prepared: its load starts at `now`. `false` (and nothing changes)
    /// unless `index` is the link being prepared.
    pub fn begin(&mut self, index: usize, now: Instant) -> bool {
        match self.stage {
            SmokeStage::Preparing { index: i } if i == index => {
                self.stage = SmokeStage::Loading {
                    index,
                    started: now,
                    first_frame: None,
                };
                true
            }
            _ => false,
        }
    }

    /// Where the run stands.
    pub fn stage(&self) -> SmokeStage {
        self.stage.clone()
    }

    /// The URL loading now and its index, if one is.
    pub fn loading(&self) -> Option<(usize, &str)> {
        match self.stage {
            SmokeStage::Loading { index, .. } => Some((index, self.urls[index].as_str())),
            _ => None,
        }
    }

    /// Load `index` settled: its frame is drawn next. `false` (and nothing changes) unless
    /// `index` is the load in progress and no frame is being drawn for it yet.
    pub fn begin_drawing(&mut self, index: usize) -> bool {
        match self.stage {
            SmokeStage::Loading {
                index: i,
                started,
                first_frame,
            } if i == index => {
                self.stage = SmokeStage::Drawing {
                    index,
                    started,
                    first_frame,
                };
                true
            }
            _ => false,
        }
    }

    /// Whether a frame showed load `index`'s page already.
    pub fn page_shown_at(&self, index: usize) -> bool {
        matches!(
            self.stage,
            SmokeStage::Loading { index: i, first_frame: Some(_), .. }
                | SmokeStage::Drawing { index: i, first_frame: Some(_), .. }
                if i == index
        )
    }

    /// A frame that shows load `index`'s page was drawn at `now` (the server's first frame,
    /// or the page itself). Only the first counts. `false` (and nothing changes) unless
    /// `index` is the load in progress and no frame showed its page yet.
    pub fn page_drawn(&mut self, index: usize, now: Instant) -> bool {
        match &mut self.stage {
            SmokeStage::Loading {
                index: i,
                first_frame,
                ..
            }
            | SmokeStage::Drawing {
                index: i,
                first_frame,
                ..
            } if *i == index && first_frame.is_none() => {
                *first_frame = Some(now);
                true
            }
            _ => false,
        }
    }

    /// Load `index` ended at `now`: drawn with the runtime tab in a state (`Ok(state)`), or
    /// failed (`Err(reason)`). Returns its line, and moves to the next URL (loading since
    /// `now`) or to the end: after the last URL, or at the first failure. `None` (and nothing
    /// changes) when `index` is not the load in progress, or the run is over. A run that
    /// clicks ([`SmokeRun::with_click`]) moves from the drawn page to
    /// [`SmokeStage::Clicking`] first (`None`, with [`SmokeRun::clicking`] saying what to
    /// click), and settles again once the page answered.
    pub fn settled(
        &mut self,
        index: usize,
        result: Result<String, String>,
        now: Instant,
    ) -> Option<SmokeLine> {
        let outcome = match (&self.stage, result) {
            (
                SmokeStage::Loading {
                    index: i,
                    started,
                    first_frame,
                }
                | SmokeStage::Drawing {
                    index: i,
                    started,
                    first_frame,
                },
                Ok(state),
            ) if *i == index => {
                let elapsed = now.saturating_duration_since(*started);
                // The frame drawn now shows the page, if none did before.
                let first_frame = first_frame
                    .unwrap_or(now)
                    .min(now)
                    .saturating_duration_since(*started);
                if self.click.is_some() {
                    self.stage = SmokeStage::Clicking {
                        index,
                        state,
                        elapsed,
                        first_frame,
                        clicked: now,
                    };
                    return None;
                }
                SmokeOutcome::Drawn {
                    state,
                    elapsed,
                    first_frame,
                    click: None,
                }
            }
            (
                SmokeStage::Clicking {
                    index: i,
                    elapsed,
                    first_frame,
                    clicked,
                    ..
                },
                Ok(state),
            ) if *i == index => SmokeOutcome::Drawn {
                state,
                elapsed: *elapsed,
                first_frame: *first_frame,
                click: Some(now.saturating_duration_since(*clicked)),
            },
            (
                SmokeStage::Loading { index: i, .. }
                | SmokeStage::Drawing { index: i, .. }
                | SmokeStage::Clicking { index: i, .. },
                Err(reason),
            ) if *i == index => SmokeOutcome::Failed(reason),
            _ => return None,
        };
        let next_index = index + 1;
        let next = match (&outcome, self.urls.get(next_index)) {
            (SmokeOutcome::Drawn { .. }, Some(url)) => {
                self.stage = match self.loads {
                    SmokeLoads::Typed => SmokeStage::Loading {
                        index: next_index,
                        started: now,
                        first_frame: None,
                    },
                    SmokeLoads::Links => SmokeStage::Preparing { index: next_index },
                };
                SmokeNext::Load {
                    index: next_index,
                    url: url.clone(),
                }
            }
            (outcome, _) => {
                let status = outcome.status();
                self.stage = SmokeStage::Finished { status };
                SmokeNext::Exit(status)
            }
        };
        Some(SmokeLine {
            url: self.urls[index].clone(),
            outcome,
            next,
        })
    }
}

/// Where the runtime keeps the guest modules it fetched: `<platform cache dir>/rweb`
/// (`~/Library/Caches/rweb` on macOS, `$XDG_CACHE_HOME/rweb` or `~/.cache/rweb` elsewhere on
/// Unix, `%LOCALAPPDATA%\rweb` on Windows). `None` when the platform says nothing (no home).
pub fn cache_dir() -> Option<PathBuf> {
    cache_dir_from(&|k| std::env::var_os(k))
}

fn cache_dir_from(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    dir_from(env, "Caches", "LOCALAPPDATA", "XDG_CACHE_HOME", ".cache")
}

/// Where the browser keeps what is the user's: `<platform data dir>/rweb`
/// (`~/Library/Application Support/rweb` on macOS, `$XDG_DATA_HOME/rweb` or `~/.local/share/rweb`
/// elsewhere on Unix, `%APPDATA%\rweb` on Windows). `None` when the platform says nothing (no home).
pub fn data_dir() -> Option<PathBuf> {
    data_dir_from(&|k| std::env::var_os(k))
}

fn data_dir_from(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let (mac, unix) = ("Application Support", ".local/share");
    dir_from(env, mac, "APPDATA", "XDG_DATA_HOME", unix)
}

/// The browser's folder in the one of the platform that is `mac` in the user's library on macOS, that
/// variable `windows` names on Windows, and elsewhere variable `xdg`, else `unix` in the user's home.
fn dir_from(
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    mac: &str,
    windows: &str,
    xdg: &str,
    unix: &str,
) -> Option<PathBuf> {
    let nonempty = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        nonempty("HOME").map(|h| h.join("Library").join(mac))
    } else if cfg!(windows) {
        nonempty(windows)
    } else {
        nonempty(xdg)
            .filter(|p| p.is_absolute())
            .or_else(|| nonempty("HOME").map(|h| h.join(unix)))
    };
    base.filter(|p| p.is_absolute()).map(|b| b.join("rweb"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn commands() {
        let window = |url: Option<&str>| Command::Window {
            url: url.map(str::to_owned),
            web: WebOptions::default(),
            fetch_ahead: true,
            connect_ahead: true,
        };
        assert_eq!(Command::parse(args(&[])), Ok(window(None)));
        assert_eq!(
            Command::parse(args(&["localhost:3000"])),
            Ok(window(Some("localhost:3000")))
        );
        assert_eq!(
            Command::parse(args(&["--smoke", "http://127.0.0.1:3000/orders"])),
            Ok(Command::Smoke {
                urls: vec!["http://127.0.0.1:3000/orders".into()],
                web: WebOptions::default(),
                fetch_ahead: true,
                connect_ahead: true,
                loads: SmokeLoads::Typed,
                click: None,
            })
        );
        // Repeated, in order.
        assert_eq!(
            Command::parse(args(&[
                "--smoke", "h/a", "--smoke", "h/b", "--smoke", "h/a"
            ])),
            Ok(Command::Smoke {
                urls: vec!["h/a".into(), "h/b".into(), "h/a".into()],
                web: WebOptions::default(),
                fetch_ahead: true,
                connect_ahead: true,
                loads: SmokeLoads::Typed,
                click: None,
            })
        );
        // There is no switch to run pages interpreted.
        assert!(Command::parse(args(&["--interpreted", "--smoke", "h/a"])).is_err());
        // Fetching ahead switched off; later URLs followed as links.
        assert_eq!(
            Command::parse(args(&[
                "--no-fetch-ahead",
                "--smoke-links",
                "--smoke",
                "h/a"
            ])),
            Ok(Command::Smoke {
                urls: vec!["h/a".into()],
                web: WebOptions::default(),
                fetch_ahead: false,
                connect_ahead: true,
                loads: SmokeLoads::Links,
                click: None,
            })
        );
        assert!(matches!(
            Command::parse(args(&["h/a", "--no-fetch-ahead"])),
            Ok(Command::Window {
                fetch_ahead: false,
                ..
            })
        ));
        assert!(matches!(
            Command::parse(args(&["--no-connect-ahead", "h/a"])),
            Ok(Command::Window {
                fetch_ahead: true,
                connect_ahead: false,
                ..
            })
        ));
        assert!(Command::parse(args(&["h/a", "--smoke-links"])).is_err());
        assert!(matches!(
            Command::parse(args(&["--smoke-click", "refresh", "--smoke", "h/a"])),
            Ok(Command::Smoke { click: Some(key), .. }) if key == "refresh"
        ));
        assert!(Command::parse(args(&["h/a", "--smoke-click", "refresh"])).is_err());
        assert!(Command::parse(args(&["h/a", "--interpreted"])).is_err());
        assert_eq!(Command::parse(args(&["--help"])), Ok(Command::Help));
        assert!(Command::parse(args(&["--smoke"])).is_err());
        assert!(Command::parse(args(&["--smoke", "a", "--smoke"])).is_err());
        assert!(Command::parse(args(&["--smoke", "a", "b"])).is_err());
        assert!(Command::parse(args(&["a", "--smoke", "b"])).is_err());
        assert!(Command::parse(args(&["--frobnicate"])).is_err());
        assert!(Command::parse(args(&["a", "b"])).is_err());
    }

    #[test]
    fn the_web_policy_flags_make_a_checked_policy() {
        let web = |a: &[&str]| match Command::parse(args(a)) {
            Ok(Command::Window { web, .. } | Command::Smoke { web, .. }) => Ok(web),
            Ok(Command::Help) => Err("help".to_owned()),
            Err(e) => Err(e),
        };
        let shell = web(&[
            "--web-policy",
            "app-shell",
            "--primary-origin",
            "https://app.example",
            "--allow-html",
            "accounts.idp.example",
            "--allow-html",
            "*.pay.example",
            "--unlisted-html",
            "external",
            "--web-ephemeral",
            "https://app.example/",
        ])
        .unwrap();
        assert_eq!(
            shell.mode,
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin: "https://app.example".into(),
                allowed_html_hosts: vec!["accounts.idp.example".into(), "*.pay.example".into()],
                unlisted: UnlistedHtml::OpenExternally,
            }
        );
        assert!(shell.ephemeral);
        let zero = web(&[
            "--smoke",
            "https://reports.example/",
            "--web-policy",
            "zero-trust",
            "--rust-only",
            "*.corp.internal",
            "--rust-origin",
            "https://reports.example",
        ])
        .unwrap();
        assert!(matches!(
            zero.mode,
            WebFallbackMode::EnterpriseZeroTrust {
                unlisted: UnlistedHtml::Block,
                ..
            }
        ));
        assert_eq!(zero.rust_origins, ["https://reports.example"]);
        let profile = zero.profile(CookieJar::default()).unwrap();
        assert_eq!(profile.mode_name(), "EnterpriseZeroTrust");
        assert_eq!(profile.known_origins(), 1);

        // Each mistake is named.
        for (bad, says) in [
            (&["--web-policy", "open"][..], "not `open`"),
            (&["--web-policy", "app-shell"][..], "needs --primary-origin"),
            (
                &["--allow-html", "a.example"][..],
                "app-shell or zero-trust only",
            ),
            (&["--web-policy"][..], "needs a value"),
            (
                &[
                    "--web-policy",
                    "app-shell",
                    "--primary-origin",
                    "http://app.example",
                ][..],
                "not valid",
            ),
            (
                &["--web-policy", "zero-trust", "--allow-html", "*"][..],
                "not valid",
            ),
            (
                &["--unlisted-html", "maybe", "--web-policy", "zero-trust"][..],
                "not `maybe`",
            ),
            (&["--rust-origin", "ftp://x"][..], "not valid"),
        ] {
            let e = web(bad).unwrap_err();
            assert!(e.contains(says), "{bad:?}: {e}");
        }
    }

    #[test]
    fn smoke_lines() {
        let ok = SmokeOutcome::Drawn {
            state: "ready".into(),
            elapsed: Duration::from_millis(412),
            first_frame: Duration::from_millis(97),
            click: None,
        };
        assert_eq!(
            ok.line("http://h/orders"),
            "ok http://h/orders ready 412 first-frame 97"
        );
        assert_eq!(ok.status(), 0);
        let err = SmokeOutcome::Failed("no route\nfor /x".into());
        assert_eq!(err.line("u"), "error u no route for /x");
        assert_eq!(err.status(), 1);
    }

    #[test]
    fn a_smoke_run_times_each_url_from_its_own_start_and_ends_after_the_last() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut run = SmokeRun::new(vec!["u/a".into(), "u/b".into()], t0).unwrap();
        assert_eq!(run.loading(), Some((0, "u/a")));
        assert!(run.begin_drawing(0));
        // Settling again while the frame is drawn is not a second draw.
        assert!(!run.begin_drawing(0));
        let first = run.settled(0, Ok("ready".into()), t0 + ms(30)).unwrap();
        // No earlier frame showed the page: the first frame is this one.
        assert_eq!(first.text(), "ok u/a ready 30 first-frame 30");
        assert_eq!(
            first.next,
            SmokeNext::Load {
                index: 1,
                url: "u/b".into()
            }
        );
        assert_eq!(run.loading(), Some((1, "u/b")));
        // The second URL's clock starts when the first line is made. Its page shows (the
        // server's first frame) before it is ready; only the first such frame counts.
        assert!(run.page_drawn(1, t0 + ms(34)));
        assert!(!run.page_drawn(1, t0 + ms(36)));
        assert!(!run.page_drawn(0, t0 + ms(36)));
        assert!(run.begin_drawing(1));
        let second = run.settled(1, Ok("ready".into()), t0 + ms(42)).unwrap();
        assert_eq!(second.text(), "ok u/b ready 12 first-frame 4");
        assert_eq!(second.next, SmokeNext::Exit(0));
        assert_eq!(run.stage(), SmokeStage::Finished { status: 0 });
        // Nothing moves a finished run.
        assert_eq!(run.settled(1, Err("late".into()), t0 + ms(50)), None);
        assert!(!run.begin_drawing(1));
        assert!(!run.page_drawn(1, t0 + ms(50)));
        assert!(SmokeRun::new(Vec::new(), t0).is_none());
    }

    #[test]
    fn a_link_s_clock_starts_when_it_is_followed_not_while_it_is_prepared() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut run = SmokeRun::new(vec!["u/a".into(), "u/b".into()], t0)
            .unwrap()
            .with_loads(SmokeLoads::Links);
        // The first URL is typed as always.
        assert_eq!(run.loading(), Some((0, "u/a")));
        assert_eq!(run.preparing(), None);
        run.settled(0, Ok("ready".into()), t0 + ms(30)).unwrap();
        assert_eq!(run.preparing(), Some((1, "u/b")));
        assert_eq!(run.loading(), None);
        // Nothing about the link counts before it is followed.
        assert!(!run.page_drawn(1, t0 + ms(31)));
        assert!(!run.begin_drawing(1));
        assert!(!run.begin(0, t0 + ms(40)));
        assert!(run.begin(1, t0 + ms(40)));
        assert!(!run.begin(1, t0 + ms(41)));
        assert_eq!(run.loading(), Some((1, "u/b")));
        let line = run.settled(1, Ok("ready".into()), t0 + ms(45)).unwrap();
        assert_eq!(line.text(), "ok u/b ready 5 first-frame 5");
        assert_eq!(line.next, SmokeNext::Exit(0));
    }

    #[test]
    fn a_run_that_clicks_times_the_click_after_the_page_is_drawn() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut run = SmokeRun::new(vec!["u/a".into(), "u/b".into()], t0)
            .unwrap()
            .with_click(Some("refresh".into()));
        assert_eq!(run.clicking(), None);
        assert!(run.begin_drawing(0));
        // Drawn: no line yet, the click is made now.
        assert_eq!(run.settled(0, Ok("ready".into()), t0 + ms(30)), None);
        assert_eq!(run.clicking(), Some((0, "refresh")));
        assert_eq!(run.loading(), None);
        let line = run.settled(0, Ok("ready".into()), t0 + ms(75)).unwrap();
        assert_eq!(line.text(), "ok u/a ready 30 first-frame 30 click 45");
        assert!(matches!(line.next, SmokeNext::Load { index: 1, .. }));
        // The next page is clicked too; one with no such node, say, fails there.
        assert_eq!(run.settled(1, Ok("ready".into()), t0 + ms(80)), None);
        let line = run.settled(1, Err("no node".into()), t0 + ms(81)).unwrap();
        assert_eq!(line.text(), "error u/b no node");
        assert_eq!(line.next, SmokeNext::Exit(1));
    }

    #[test]
    fn a_report_about_an_earlier_load_changes_nothing() {
        let t0 = Instant::now();
        let mut run = SmokeRun::new(vec!["u/a".into(), "u/b".into()], t0).unwrap();
        run.settled(0, Ok("ready".into()), t0).unwrap();
        // The first load's guard fires while the second loads.
        assert_eq!(run.settled(0, Err("no frame after 60s".into()), t0), None);
        assert!(!run.begin_drawing(0));
        assert_eq!(run.loading(), Some((1, "u/b")));
    }

    #[test]
    fn a_failure_ends_the_run_with_status_one() {
        let t0 = Instant::now();
        let mut run = SmokeRun::new(vec!["u/a".into(), "u/b".into(), "u/c".into()], t0).unwrap();
        run.settled(0, Ok("ready".into()), t0).unwrap();
        // The guard fires before the frame: no draw is begun.
        let line = run.settled(1, Err("no frame after 60s: fetching".into()), t0);
        let line = line.unwrap();
        assert_eq!(line.text(), "error u/b no frame after 60s: fetching");
        assert_eq!(line.next, SmokeNext::Exit(1));
        assert_eq!(run.stage(), SmokeStage::Finished { status: 1 });
        assert_eq!(run.loading(), None);
    }

    #[test]
    fn cache_dirs() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| std::ffi::OsString::from(*v))
            }
        };
        assert_eq!(cache_dir_from(&env(&[])), None);
        assert_eq!(cache_dir_from(&env(&[("HOME", "relative")])), None);
        if cfg!(target_os = "macos") {
            assert_eq!(
                cache_dir_from(&env(&[("HOME", "/Users/a")])),
                Some(PathBuf::from("/Users/a/Library/Caches/rweb"))
            );
        } else if cfg!(unix) {
            assert_eq!(
                cache_dir_from(&env(&[("HOME", "/home/a")])),
                Some(PathBuf::from("/home/a/.cache/rweb"))
            );
            assert_eq!(
                cache_dir_from(&env(&[("HOME", "/home/a"), ("XDG_CACHE_HOME", "/c")])),
                Some(PathBuf::from("/c/rweb"))
            );
        }
    }

    #[test]
    fn data_dirs() {
        let dir = |pairs: &'static [(&'static str, &'static str)]| {
            data_dir_from(&move |k: &str| {
                let mut pairs = pairs.iter();
                let value = pairs.find(|(n, _)| *n == k).map(|(_, v)| *v);
                value.map(std::ffi::OsString::from)
            })
        };
        assert_eq!(dir(&[]), None);
        assert_eq!(dir(&[("HOME", "relative")]), None);
        assert_eq!(dir(&[("HOME", ""), ("XDG_DATA_HOME", "")]), None);
        assert_eq!(dir(&[("APPDATA", "relative")]), None);
        if cfg!(target_os = "macos") {
            assert_eq!(
                dir(&[("HOME", "/Users/a"), ("XDG_DATA_HOME", "/d")]),
                Some(PathBuf::from("/Users/a/Library/Application Support/rweb"))
            );
        } else if cfg!(windows) {
            assert_eq!(
                dir(&[("APPDATA", r"C:\Users\a\AppData\Roaming")]),
                Some(PathBuf::from(r"C:\Users\a\AppData\Roaming\rweb"))
            );
        } else {
            let at_home = Some(PathBuf::from("/home/a/.local/share/rweb"));
            assert_eq!(dir(&[("HOME", "/home/a")]), at_home);
            for not_absolute in ["", "relative"] {
                let not_absolute: &'static str = not_absolute;
                let env = move |k: &str| match k {
                    "HOME" => Some("/home/a".into()),
                    "XDG_DATA_HOME" => Some(not_absolute.into()),
                    _ => None,
                };
                assert_eq!(data_dir_from(&env), at_home, "{not_absolute:?}");
            }
            let given = &[("HOME", "/home/a"), ("XDG_DATA_HOME", "/d")];
            assert_eq!(dir(given), Some(PathBuf::from("/d/rweb")));
        }
    }
}
