//! The command line, and where the browser keeps its files.
//!
//! ```text
//! rweb-browser [OPTIONS] [URL]          open a window (at URL)
//! rweb-browser [OPTIONS] --smoke URL    open a window, load URL, draw one frame, print one
//!                                       line, exit
//! ```
//!
//! The smoke line is `ok <url> <state> <ms>` (the runtime tab's state when the frame was drawn,
//! and the milliseconds from start to that frame) or `error <url> <reason>`; the exit status is
//! 0 for `ok` and 1 for `error`.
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
//! The policy is checked as it is parsed ([`WebFallbackPolicy::new`]); a bad one is an error
//! that names what is wrong.

use std::path::PathBuf;
use std::time::Duration;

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
    },
    /// The smoke run.
    Smoke {
        /// The URL to load.
        url: String,
        /// The HTML fallback policy.
        web: WebOptions,
    },
    /// Print the usage.
    Help,
}

/// The usage text.
pub const USAGE: &str = "usage: rweb-browser [OPTIONS] [URL]
       rweb-browser [OPTIONS] --smoke URL
options:
  --web-policy unrestricted|app-shell|zero-trust
  --primary-origin ORIGIN   --allow-html HOST   --rust-only HOST   --rust-origin ORIGIN
  --unlisted-html block|external   --web-ephemeral";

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
        let mut smoke = false;
        while let Some(arg) = args.next() {
            let mut value = |name: &str| {
                args.next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match arg.as_str() {
                "--smoke" => {
                    if smoke || url.is_some() {
                        return Err("--smoke takes one URL, and no other".into());
                    }
                    smoke = true;
                    url = Some(args.next().ok_or("--smoke needs a URL")?);
                }
                "--web-policy" => flags.mode = Some(value("--web-policy")?),
                "--primary-origin" => flags.primary = Some(value("--primary-origin")?),
                "--allow-html" => flags.allow_html.push(value("--allow-html")?),
                "--rust-only" => flags.rust_only.push(value("--rust-only")?),
                "--rust-origin" => flags.rust_origins.push(value("--rust-origin")?),
                "--unlisted-html" => flags.unlisted = Some(value("--unlisted-html")?),
                "--web-ephemeral" => flags.ephemeral = true,
                a if !a.starts_with('-') && url.is_none() => url = Some(arg.clone()),
                _ => return Err(format!("unexpected argument: {arg}")),
            }
        }
        let web = flags.options()?;
        Ok(match (smoke, url) {
            (true, Some(url)) => Self::Smoke { url, web },
            (_, url) => Self::Window { url, web },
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
    },
    /// It failed.
    Failed(String),
}

impl SmokeOutcome {
    /// The one line the smoke run prints.
    pub fn line(&self, url: &str) -> String {
        match self {
            Self::Drawn { state, elapsed } => {
                format!("ok {url} {state} {}", elapsed.as_millis())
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

/// Where the runtime keeps each origin's symbol cache: `<platform cache dir>/rweb`
/// (`~/Library/Caches/rweb` on macOS, `$XDG_CACHE_HOME/rweb` or `~/.cache/rweb` elsewhere on
/// Unix, `%LOCALAPPDATA%\rweb` on Windows). `None` when the platform says nothing (no home).
pub fn cache_dir() -> Option<PathBuf> {
    cache_dir_from(&|k| std::env::var_os(k))
}

fn cache_dir_from(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let nonempty = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        nonempty("HOME").map(|h| h.join("Library").join("Caches"))
    } else if cfg!(windows) {
        nonempty("LOCALAPPDATA")
    } else {
        nonempty("XDG_CACHE_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| nonempty("HOME").map(|h| h.join(".cache")))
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
        };
        assert_eq!(Command::parse(args(&[])), Ok(window(None)));
        assert_eq!(
            Command::parse(args(&["localhost:3000"])),
            Ok(window(Some("localhost:3000")))
        );
        assert_eq!(
            Command::parse(args(&["--smoke", "http://127.0.0.1:3000/orders"])),
            Ok(Command::Smoke {
                url: "http://127.0.0.1:3000/orders".into(),
                web: WebOptions::default(),
            })
        );
        assert_eq!(Command::parse(args(&["--help"])), Ok(Command::Help));
        assert!(Command::parse(args(&["--smoke"])).is_err());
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
        };
        assert_eq!(ok.line("http://h/orders"), "ok http://h/orders ready 412");
        assert_eq!(ok.status(), 0);
        let err = SmokeOutcome::Failed("no route\nfor /x".into());
        assert_eq!(err.line("u"), "error u no route for /x");
        assert_eq!(err.status(), 1);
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
}
