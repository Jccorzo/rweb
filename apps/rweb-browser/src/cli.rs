//! The command line, and where the browser keeps its files.
//!
//! ```text
//! rweb-browser [URL]          open a window (at URL)
//! rweb-browser --smoke URL    open a window, load URL, draw one frame, print one line, exit
//! ```
//!
//! The smoke line is `ok <url> <state> <ms>` (the runtime tab's state when the frame was drawn,
//! and the milliseconds from start to that frame) or `error <url> <reason>`; the exit status is
//! 0 for `ok` and 1 for `error`.

use std::path::PathBuf;
use std::time::Duration;

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Open a window, at a URL if given.
    Window {
        /// The URL to open first.
        url: Option<String>,
    },
    /// The smoke run.
    Smoke {
        /// The URL to load.
        url: String,
    },
    /// Print the usage.
    Help,
}

/// The usage text.
pub const USAGE: &str = "usage: rweb-browser [URL]\n       rweb-browser --smoke URL";

impl Command {
    /// Parses the arguments after the program name.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let args: Vec<String> = args.into_iter().collect();
        match args.as_slice() {
            [] => Ok(Self::Window { url: None }),
            [h] if h == "-h" || h == "--help" => Ok(Self::Help),
            [s, url] if s == "--smoke" => Ok(Self::Smoke { url: url.clone() }),
            [s] if s == "--smoke" => Err("--smoke needs a URL".into()),
            [url] if !url.starts_with('-') => Ok(Self::Window {
                url: Some(url.clone()),
            }),
            _ => Err(format!("unexpected arguments: {}", args.join(" "))),
        }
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
        assert_eq!(Command::parse(args(&[])), Ok(Command::Window { url: None }));
        assert_eq!(
            Command::parse(args(&["localhost:3000"])),
            Ok(Command::Window {
                url: Some("localhost:3000".into())
            })
        );
        assert_eq!(
            Command::parse(args(&["--smoke", "http://127.0.0.1:3000/orders"])),
            Ok(Command::Smoke {
                url: "http://127.0.0.1:3000/orders".into()
            })
        );
        assert_eq!(Command::parse(args(&["--help"])), Ok(Command::Help));
        assert!(Command::parse(args(&["--smoke"])).is_err());
        assert!(Command::parse(args(&["--frobnicate"])).is_err());
        assert!(Command::parse(args(&["a", "b"])).is_err());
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
