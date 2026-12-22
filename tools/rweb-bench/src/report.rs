//! The runs, and the two forms they are reported in: Markdown tables (median, minimum and
//! maximum, then every value) and JSON (every run as measured).

use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use crate::proxy::Counts;
use crate::stats::Summary;

/// Which browser a run timed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Browser {
    /// The rweb browser, through its smoke run.
    Rweb,
    /// Chrome, headless, over the DevTools protocol.
    Chrome,
}

impl Browser {
    /// Its name in reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rweb => "rweb",
            Self::Chrome => "Chrome",
        }
    }
}

/// What a run loaded, and in what state the browser was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Case {
    /// A new process with an empty cache and profile, loading the page.
    Cold,
    /// The same page again, in the same process, right after a cold load.
    WarmSameProcess,
    /// The same page in a second process that keeps the first one's cache and profile.
    WarmNewProcess,
    /// From one page to another in the same tab of a running browser.
    Navigation,
    /// rweb: from one page to another by following a link of the first, without fetching
    /// ahead.
    LinkNavigation,
    /// rweb: the same, the link's page fetched ahead first (as a pointer resting on the link
    /// has it).
    LinkNavigationAhead,
    /// An interactive page loaded cold, then one click on it, answered by a server function.
    Click,
    /// rweb's fetcher over TLS: a page's request on a new connection.
    NewConnection,
    /// rweb's fetcher over TLS: the same on a new connection that resumes the session of an
    /// earlier one.
    ResumedConnection,
    /// rweb's fetcher over TLS: the same on a connection opened ahead of it.
    ConnectionAhead,
}

impl Case {
    /// Every case, in report order.
    pub const ALL: [Case; 10] = [
        Case::Cold,
        Case::WarmSameProcess,
        Case::WarmNewProcess,
        Case::Navigation,
        Case::LinkNavigation,
        Case::LinkNavigationAhead,
        Case::Click,
        Case::NewConnection,
        Case::ResumedConnection,
        Case::ConnectionAhead,
    ];

    /// Its key in JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::WarmSameProcess => "warm_same_process",
            Self::WarmNewProcess => "warm_new_process",
            Self::Navigation => "navigation",
            Self::LinkNavigation => "link_navigation",
            Self::LinkNavigationAhead => "link_navigation_ahead",
            Self::Click => "click",
            Self::NewConnection => "new_connection",
            Self::ResumedConnection => "resumed_connection",
            Self::ConnectionAhead => "connection_ahead",
        }
    }

    /// Its heading in Markdown.
    pub fn title(self) -> &'static str {
        match self {
            Self::Cold => "Cold load",
            Self::WarmSameProcess => "Warm repeat, same process",
            Self::WarmNewProcess => "Warm repeat, new process",
            Self::Navigation => "In-site navigation",
            Self::LinkNavigation => "Link navigation",
            Self::LinkNavigationAhead => "Link navigation, fetched ahead",
            Self::Click => "A click on an interactive page",
            Self::NewConnection => "Over TLS, a new connection",
            Self::ResumedConnection => "Over TLS, a resumed connection",
            Self::ConnectionAhead => "Over TLS, a connection opened ahead",
        }
    }

    /// What it means, for the Markdown.
    pub fn description(self) -> &'static str {
        match self {
            Self::Cold => {
                "A new browser process with an empty cache and profile loads the page \
                 (rweb: `--smoke URL`; Chrome: the URL on its command line)."
            }
            Self::WarmSameProcess => {
                "Right after the cold load, the same process loads the same URL again in the \
                 same tab (rweb: a second `--smoke URL`; Chrome: `Page.navigate`)."
            }
            Self::WarmNewProcess => {
                "A second process on the cold run's cache directory (rweb) or profile \
                 (Chrome) loads the same URL."
            }
            Self::Navigation => {
                "A running browser that has loaded the first page loads the second in the \
                 same tab, by URL (rweb: a second `--smoke URL`; Chrome: `Page.navigate`)."
            }
            Self::LinkNavigation => {
                "rweb only: a running browser that has loaded the first page follows a link \
                 to the second, nothing fetched ahead (`--smoke-links --no-fetch-ahead`)."
            }
            Self::LinkNavigationAhead => {
                "rweb only: the same, the second page's answer fetched ahead first, as a \
                 pointer resting on the link has it (`--smoke-links`). The clock starts at the \
                 follow; the fetch ahead's bytes and connection count with this line."
            }
            Self::Click => {
                "A new process with an empty cache loads the page, then clicks a node of it \
                 (rweb: `--smoke-click KEY`; Chrome, on a page the wasm shell runs: the mouse, \
                 once the page is interactive). The click's clock runs to the frame drawn once \
                 the page has nothing left to do (rweb), or to the last change of the page's \
                 DOM (Chrome). The page runs as its guest module, or is driven by its server \
                 where the row says so."
            }
            Self::NewConnection => {
                "rweb's fetcher only, no browser: the page requested over TLS 1.3 from a \
                 fetcher that has no connection and no session."
            }
            Self::ResumedConnection => {
                "The same on a new connection that resumes the TLS session of an earlier one, \
                 closed by then. The earlier one's bytes and connection count with this line."
            }
            Self::ConnectionAhead => {
                "The same on a connection opened ahead (name, TCP and TLS). The clock starts at \
                 the request; the connection's bytes count with this line."
            }
        }
    }
}

/// A clock reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Metric {
    /// rweb: process launch to its smoke line, by this tool's clock.
    LaunchToLine,
    /// rweb: the milliseconds its smoke line prints (to the interactive page's frame).
    Printed,
    /// rweb: the milliseconds its smoke line prints to the first frame that showed the page.
    FirstFrame,
    /// rweb: the milliseconds its smoke line prints from its click to the drawn answer.
    Click,
    /// rweb's fetcher: from the request to the answer's last byte.
    Answer,
    /// Chrome: process launch to first contentful paint (this tool's launch time against
    /// the page's `timeOrigin` plus its FCP, on the system clock).
    LaunchToFcp,
    /// Chrome: response start, from navigation start.
    ResponseStart,
    /// Chrome: first contentful paint, from navigation start.
    Fcp,
    /// Chrome: largest contentful paint, from navigation start.
    Lcp,
    /// Chrome: `DOMContentLoaded` (event start), from navigation start.
    Dcl,
    /// Chrome, a page the wasm shell runs: the `rweb-interactive` mark the shell sets once
    /// the guest drew its first frame and takes clicks, from navigation start.
    Interactive,
    /// Chrome, a page the wasm shell runs: from a click to the last change it made to the
    /// page's DOM.
    Patched,
}

impl Metric {
    /// Its key in JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::LaunchToLine => "launch_to_line_ms",
            Self::Printed => "printed_ms",
            Self::FirstFrame => "first_frame_ms",
            Self::Click => "click_ms",
            Self::Answer => "answer_ms",
            Self::LaunchToFcp => "launch_to_fcp_ms",
            Self::ResponseStart => "response_start_ms",
            Self::Fcp => "fcp_ms",
            Self::Lcp => "lcp_ms",
            Self::Dcl => "dcl_ms",
            Self::Interactive => "interactive_ms",
            Self::Patched => "click_to_dom_ms",
        }
    }

    /// Its column label in Markdown.
    pub fn label(self) -> &'static str {
        match self {
            Self::LaunchToLine => "launch to line",
            Self::Printed => "printed",
            Self::FirstFrame => "first frame",
            Self::Click => "click to drawn answer",
            Self::Answer => "request to last byte",
            Self::LaunchToFcp => "launch to FCP",
            Self::ResponseStart => "response start",
            Self::Fcp => "FCP",
            Self::Lcp => "LCP",
            Self::Dcl => "DCL",
            Self::Interactive => "interactive",
            Self::Patched => "click to patched DOM",
        }
    }
}

/// One run: one load in one browser.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    /// The browser.
    pub browser: Browser,
    /// The case.
    pub case: Case,
    /// The page's path (for a navigation, `FROM -> TO`).
    pub page: String,
    /// The round-trip time the proxy added.
    pub rtt_ms: u64,
    /// The run's number, from 1.
    pub run: usize,
    /// What was measured, in milliseconds.
    pub metrics: Vec<(Metric, f64)>,
    /// What went through the proxy during the load.
    pub transfer: Counts,
    /// Facts about the load (state, HTTP version, content type, ...).
    pub detail: Vec<(&'static str, String)>,
    /// Why the run failed, if it did (its metrics are then empty).
    pub error: Option<String>,
}

impl Sample {
    /// The run as JSON.
    pub fn json(&self) -> Value {
        let metrics: Map<String, Value> = self
            .metrics
            .iter()
            .map(|(m, v)| (m.key().to_owned(), json!(v)))
            .collect();
        let detail: Map<String, Value> = self
            .detail
            .iter()
            .map(|(k, v)| ((*k).to_owned(), json!(v)))
            .collect();
        json!({
            "browser": self.browser.name(),
            "case": self.case.key(),
            "page": self.page,
            "rtt_ms": self.rtt_ms,
            "run": self.run,
            "metrics": metrics,
            "transfer": {
                "connections": self.transfer.connections,
                "bytes_up": self.transfer.bytes_up,
                "bytes_down": self.transfer.bytes_down,
                "first_lines": self.transfer.first_lines,
            },
            "detail": detail,
            "error": self.error,
        })
    }
}

/// A row of a case's table: one page at one round-trip time.
fn rows(samples: &[&Sample]) -> Vec<(String, u64)> {
    let mut pages: Vec<&str> = Vec::new();
    let mut rtts: Vec<u64> = Vec::new();
    for s in samples {
        if !pages.contains(&s.page.as_str()) {
            pages.push(&s.page);
        }
        if !rtts.contains(&s.rtt_ms) {
            rtts.push(s.rtt_ms);
        }
    }
    rtts.sort_unstable();
    pages
        .iter()
        .flat_map(|p| rtts.iter().map(move |r| ((*p).to_owned(), *r)))
        .collect()
}

/// The columns of a case's table: every (browser, metric) its runs measured, in order.
fn columns(samples: &[&Sample]) -> Vec<(Browser, Metric)> {
    let mut cols: Vec<(Browser, Metric)> = samples
        .iter()
        .flat_map(|s| s.metrics.iter().map(|(m, _)| (s.browser, *m)))
        .collect();
    cols.sort();
    cols.dedup();
    cols
}

fn browsers(samples: &[&Sample]) -> Vec<Browser> {
    let mut b: Vec<Browser> = samples.iter().map(|s| s.browser).collect();
    b.sort();
    b.dedup();
    b
}

/// A value in milliseconds as reported.
fn ms(v: f64) -> String {
    format!("{v:.1}")
}

/// A summary as one cell: `median (min–max)`.
pub fn cell(s: Option<&Summary>) -> String {
    match s {
        Some(s) => format!("{} ({}–{})", ms(s.median), ms(s.min), ms(s.max)),
        None => "–".to_owned(),
    }
}

fn values(samples: &[&Sample], page: &str, rtt: u64, browser: Browser, metric: Metric) -> Vec<f64> {
    samples
        .iter()
        .filter(|s| s.page == page && s.rtt_ms == rtt && s.browser == browser)
        .flat_map(|s| {
            s.metrics
                .iter()
                .filter(|(m, _)| *m == metric)
                .map(|(_, v)| *v)
        })
        .collect()
}

/// The Markdown report: for each case a table of medians with minimum and maximum, a table
/// of what went through the proxy, and every value.
pub fn markdown(samples: &[Sample]) -> String {
    let mut out = String::new();
    for case in Case::ALL {
        let of_case: Vec<&Sample> = samples.iter().filter(|s| s.case == case).collect();
        if of_case.is_empty() {
            continue;
        }
        let rows = rows(&of_case);
        let cols = columns(&of_case);
        let browsers = browsers(&of_case);
        let _ = writeln!(out, "### {}\n\n{}\n", case.title(), case.description());
        out.push_str("Milliseconds, median (min–max).\n\n| Page | RTT |");
        for (b, m) in &cols {
            let _ = write!(out, " {} {} |", b.name(), m.label());
        }
        out.push_str(" runs ok/failed |\n|---|---:|");
        for _ in &cols {
            out.push_str("---:|");
        }
        out.push_str("---|\n");
        for (page, rtt) in &rows {
            let _ = write!(out, "| `{page}` | {rtt} |");
            for (b, m) in &cols {
                let v = values(&of_case, page, *rtt, *b, *m);
                let _ = write!(out, " {} |", cell(Summary::of(&v).as_ref()));
            }
            let counts: Vec<String> = browsers
                .iter()
                .map(|b| {
                    let runs = of_case
                        .iter()
                        .filter(|s| &s.page == page && s.rtt_ms == *rtt && s.browser == *b);
                    let (ok, failed) = runs.fold((0, 0), |(ok, failed), s| {
                        if s.error.is_some() {
                            (ok, failed + 1)
                        } else {
                            (ok + 1, failed)
                        }
                    });
                    format!("{} {ok}/{failed}", b.name())
                })
                .collect();
            let _ = writeln!(out, " {} |", counts.join(", "));
        }
        out.push_str("\nThrough the proxy per load, median: connections opened, bytes up, bytes down.\n\n| Page | RTT |");
        for b in &browsers {
            let _ = write!(out, " {0} conns | {0} up | {0} down |", b.name());
        }
        out.push_str("\n|---|---:|");
        for _ in &browsers {
            out.push_str("---:|---:|---:|");
        }
        out.push('\n');
        for (page, rtt) in &rows {
            let _ = write!(out, "| `{page}` | {rtt} |");
            for b in &browsers {
                let ok: Vec<&&Sample> = of_case
                    .iter()
                    .filter(|s| {
                        &s.page == page && s.rtt_ms == *rtt && s.browser == *b && s.error.is_none()
                    })
                    .collect();
                let median = |f: &dyn Fn(&Counts) -> u64| {
                    let v: Vec<f64> = ok.iter().map(|s| f(&s.transfer) as f64).collect();
                    Summary::of(&v).map_or("–".to_owned(), |s| format!("{}", s.median))
                };
                let _ = write!(
                    out,
                    " {} | {} | {} |",
                    median(&|c| c.connections),
                    median(&|c| c.bytes_up),
                    median(&|c| c.bytes_down)
                );
            }
            out.push('\n');
        }
        out.push_str("\nEvery value, in run order:\n\n");
        for (page, rtt) in &rows {
            for (b, m) in &cols {
                let v = values(&of_case, page, *rtt, *b, *m);
                if v.is_empty() {
                    continue;
                }
                let list: Vec<String> = v.into_iter().map(ms).collect();
                let _ = writeln!(
                    out,
                    "- `{page}`, {rtt} ms, {} {}: {}",
                    b.name(),
                    m.label(),
                    list.join(", ")
                );
            }
        }
        let failures: Vec<&&Sample> = of_case.iter().filter(|s| s.error.is_some()).collect();
        if !failures.is_empty() {
            out.push_str("\nFailed runs:\n\n");
            for s in failures {
                let _ = writeln!(
                    out,
                    "- `{}`, {} ms, {} run {}: {}",
                    s.page,
                    s.rtt_ms,
                    s.browser.name(),
                    s.run,
                    s.error.as_deref().unwrap_or_default()
                );
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        browser: Browser,
        page: &str,
        rtt: u64,
        run: usize,
        metrics: &[(Metric, f64)],
    ) -> Sample {
        Sample {
            browser,
            case: Case::Cold,
            page: page.into(),
            rtt_ms: rtt,
            run,
            metrics: metrics.to_vec(),
            transfer: Counts {
                connections: 2,
                bytes_up: 300,
                bytes_down: 4000 + run as u64,
                first_lines: vec!["GET /orders HTTP/1.1".into()],
            },
            detail: vec![("state", "ready".into())],
            error: None,
        }
    }

    #[test]
    fn cells() {
        let s = Summary::of(&[1.0, 2.34, 9.0]).unwrap();
        assert_eq!(cell(Some(&s)), "2.3 (1.0–9.0)");
        assert_eq!(cell(None), "–");
    }

    #[test]
    fn the_markdown_has_a_row_per_page_and_rtt_and_a_column_per_clock() {
        let mut runs = vec![
            sample(
                Browser::Rweb,
                "/orders",
                40,
                1,
                &[(Metric::LaunchToLine, 300.0), (Metric::Printed, 90.0)],
            ),
            sample(
                Browser::Rweb,
                "/orders",
                40,
                2,
                &[(Metric::LaunchToLine, 310.0), (Metric::Printed, 100.0)],
            ),
            sample(Browser::Chrome, "/orders", 40, 1, &[(Metric::Fcp, 120.0)]),
            sample(
                Browser::Rweb,
                "/orders",
                0,
                1,
                &[(Metric::LaunchToLine, 200.0), (Metric::Printed, 10.0)],
            ),
        ];
        let mut failed = sample(Browser::Chrome, "/orders", 0, 1, &[]);
        failed.error = Some("did not load".into());
        runs.push(failed);
        let md = markdown(&runs);
        let expected_head = "### Cold load\n\n";
        assert!(md.starts_with(expected_head), "{md}");
        assert!(
            md.contains(
                "| Page | RTT | rweb launch to line | rweb printed | Chrome FCP | runs ok/failed |"
            ),
            "{md}"
        );
        // Rows by page, then RTT ascending.
        let zero = md.find("| `/orders` | 0 |").unwrap();
        let forty = md.find("| `/orders` | 40 |").unwrap();
        assert!(zero < forty);
        assert!(md.contains("| `/orders` | 40 | 305.0 (300.0–310.0) | 95.0 (90.0–100.0) | 120.0 (120.0–120.0) | rweb 2/0, Chrome 1/0 |"), "{md}");
        assert!(md.contains("| `/orders` | 0 | 200.0 (200.0–200.0) | 10.0 (10.0–10.0) | – | rweb 1/0, Chrome 0/1 |"), "{md}");
        assert!(
            md.contains("| `/orders` | 40 | 2 | 300 | 4001.5 | 2 | 300 | 4001 |"),
            "{md}"
        );
        assert!(
            md.contains("- `/orders`, 40 ms, rweb printed: 90.0, 100.0\n"),
            "{md}"
        );
        assert!(
            md.contains("- `/orders`, 0 ms, Chrome run 1: did not load\n"),
            "{md}"
        );
        // Cases without runs are left out.
        assert!(!md.contains("Warm repeat"));
    }

    #[test]
    fn a_run_as_json() {
        let s = sample(Browser::Rweb, "/orders", 40, 3, &[(Metric::Printed, 12.0)]);
        let v = s.json();
        assert_eq!(v["browser"], "rweb");
        assert_eq!(v["case"], "cold");
        assert_eq!(v["rtt_ms"], 40);
        assert_eq!(v["run"], 3);
        assert_eq!(v["metrics"]["printed_ms"], 12.0);
        assert_eq!(v["transfer"]["connections"], 2);
        assert_eq!(v["transfer"]["first_lines"][0], "GET /orders HTTP/1.1");
        assert_eq!(v["detail"]["state"], "ready");
        assert_eq!(v["error"], Value::Null);
    }
}
