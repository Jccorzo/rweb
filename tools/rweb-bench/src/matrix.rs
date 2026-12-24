//! The runs: every page at every round-trip time, each case in each browser, interleaved so
//! the machine's drift over a long run falls on both browsers alike.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::chrome::{Chrome, Timing};
use crate::connect::{self, TlsFront};
use crate::error::{Error, Result};
use crate::process::TempDir;
use crate::proxy::{Counts, Delay, DelayProxy};
use crate::report::{Browser, Case, Metric, Sample};
use crate::rweb::{SmokeLine, Smoked, smoke};

/// What to run.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Runs per case.
    pub runs: usize,
    /// Round-trip times, in milliseconds.
    pub rtts: Vec<u64>,
    /// Pages (paths).
    pub pages: Vec<String>,
    /// The in-site navigation, from one path to another.
    pub nav: Option<(String, String)>,
    /// The pages clicked, each with the key of the node to click (in Chrome only when the
    /// server serves the wasm shell).
    pub clicks: Vec<(String, String)>,
    /// The page requested over TLS on each kind of connection (rweb's fetcher only).
    pub connect: Option<String>,
    /// The rweb browser binary, unless rweb is left out.
    pub rweb: Option<PathBuf>,
    /// The Chrome binary, unless Chrome is left out.
    pub chrome: Option<PathBuf>,
    /// How long one browser process may take.
    pub guard: Duration,
}

/// What the runs found.
pub struct Outcome {
    /// Every run.
    pub samples: Vec<Sample>,
    /// Chrome's product and version, if it ran.
    pub chrome_version: Option<String>,
}

/// The servers under test.
#[derive(Clone, Copy, Debug)]
pub struct Servers {
    /// The example, its interactive pages run as guests, by its modules.
    pub main: SocketAddr,
    /// The same example driving its interactive pages itself, for the clicked pages (`None`:
    /// those rows are left out).
    pub driving: Option<SocketAddr>,
    /// Whether they serve the wasm shell, without which Chrome shows an interactive page and
    /// takes no click.
    pub shell: bool,
}

/// Runs the matrix against `servers`, keeping profiles under `tmp`, saying what
/// it is doing through `progress`.
pub fn run(
    settings: &Settings,
    servers: Servers,
    tmp: &TempDir,
    progress: &mut dyn FnMut(&str),
) -> Result<Outcome> {
    let server = servers.main;
    let mut out = Outcome {
        samples: Vec::new(),
        chrome_version: None,
    };
    warm_up(settings, server, tmp, &mut out.chrome_version, progress)?;
    let front = match (&settings.connect, &settings.rweb) {
        (Some(page), Some(_)) => Some((page, TlsFront::start(server)?)),
        _ => None,
    };
    for &rtt in &settings.rtts {
        let proxy = DelayProxy::start(server, Delay::new(Duration::from_millis(rtt)))?;
        let base = format!("http://{}", proxy.addr());
        let driving = servers
            .driving
            .map(|addr| DelayProxy::start(addr, Delay::new(Duration::from_millis(rtt))))
            .transpose()?;
        let tls = front
            .as_ref()
            .map(|(_, f)| DelayProxy::start(f.addr(), Delay::new(Duration::from_millis(rtt))))
            .transpose()?;
        for run in 1..=settings.runs {
            let ctx = Ctx {
                proxy: &proxy,
                base: &base,
                rtt,
                run,
                tmp,
                guard: settings.guard,
            };
            for page in &settings.pages {
                if let Some(bin) = &settings.rweb {
                    progress(&format!("rtt {rtt} ms, run {run}: rweb {page}"));
                    out.samples.extend(ctx.rweb_page(bin, page)?);
                }
                if let Some(bin) = &settings.chrome {
                    progress(&format!("rtt {rtt} ms, run {run}: Chrome {page}"));
                    out.samples.extend(ctx.chrome_page(
                        bin,
                        page,
                        page,
                        &mut out.chrome_version,
                    )?);
                }
            }
            if let Some((from, to)) = &settings.nav {
                if let Some(bin) = &settings.rweb {
                    progress(&format!("rtt {rtt} ms, run {run}: rweb {from} -> {to}"));
                    out.samples.extend(ctx.rweb_nav(bin, from, to)?);
                }
                if let Some(bin) = &settings.chrome {
                    progress(&format!("rtt {rtt} ms, run {run}: Chrome {from} -> {to}"));
                    out.samples.push(ctx.chrome_nav(bin, from, to)?);
                }
            }
            for (page, key) in &settings.clicks {
                let driven = driving.as_ref().map(|proxy| {
                    let base = format!("http://{}", proxy.addr());
                    (proxy, base, format!("{page} (driven by its server)"))
                });
                let driven = driven.as_ref().map(|(proxy, base, row)| {
                    let ctx = Ctx { proxy, base, ..ctx };
                    (ctx, row)
                });
                let rows = std::iter::once((&ctx, page)).chain(driven.iter().map(|(c, r)| (c, *r)));
                for (ctx, row) in rows {
                    if let Some(bin) = &settings.rweb {
                        progress(&format!("rtt {rtt} ms, run {run}: rweb click on {row}"));
                        out.samples.push(ctx.rweb_click(bin, page, key, row)?);
                    }
                    if let Some(bin) = settings.chrome.as_ref().filter(|_| servers.shell) {
                        progress(&format!("rtt {rtt} ms, run {run}: Chrome click on {row}"));
                        out.samples.push(ctx.chrome_click(bin, page, key, row)?);
                    }
                }
                // Its loads as a guest are the pages' above.
                if let (Some((ctx, row)), Some(bin)) = (&driven, &settings.chrome)
                    && servers.shell
                {
                    progress(&format!("rtt {rtt} ms, run {run}: Chrome {row}"));
                    out.samples
                        .extend(ctx.chrome_page(bin, page, row, &mut out.chrome_version)?);
                }
            }
            if let (Some((page, front)), Some(proxy)) = (&front, &tls) {
                progress(&format!("rtt {rtt} ms, run {run}: over TLS {page}"));
                let ctx = Ctx { proxy, ..ctx };
                out.samples.extend(ctx.connections(front, page));
            }
        }
    }
    Ok(out)
}

/// One untimed launch of each browser against the server directly, so the first timed run
/// does not pay the system's first launch of a fresh binary (code signature checks, loading
/// it from disk). Chrome's version is read then.
fn warm_up(
    settings: &Settings,
    server: SocketAddr,
    tmp: &TempDir,
    version: &mut Option<String>,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let Some(page) = settings.pages.first() else {
        return Ok(());
    };
    let url = format!("http://{server}{page}");
    if let Some(bin) = &settings.rweb {
        progress("warming up: rweb");
        let home = tmp.child("rweb-home")?;
        let smoked = smoke(
            bin,
            &home,
            std::slice::from_ref(&url),
            &[],
            settings.guard,
            &Counts::default,
        )?;
        let refused = smoked.seen.iter().find_map(|s| match &s.line {
            SmokeLine::Error { reason, .. } => Some(reason.clone()),
            SmokeLine::Ok { .. } => None,
        });
        if let Some(failure) = smoked.failure.or(refused) {
            return Err(Error::new(format!(
                "the rweb browser's first run failed: {failure}"
            )));
        }
    }
    if let Some(bin) = &settings.chrome {
        progress("warming up: Chrome");
        let profile = tmp.child("chrome-profile")?;
        let mut chrome = Chrome::launch(bin, &profile, &url, settings.guard)
            .map_err(|e| Error::new(format!("Chrome's first run failed: {e}")))?;
        *version = chrome.version().ok();
        let loaded = chrome.wait_loaded(&url, None, settings.guard);
        chrome.close();
        loaded.map_err(|e| Error::new(format!("Chrome's first run failed: {e}")))?;
    }
    Ok(())
}

/// One run's surroundings.
struct Ctx<'a> {
    proxy: &'a DelayProxy,
    base: &'a str,
    rtt: u64,
    run: usize,
    tmp: &'a TempDir,
    guard: Duration,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl Ctx<'_> {
    fn sample(&self, browser: Browser, case: Case, page: &str) -> Sample {
        Sample {
            browser,
            case,
            page: page.to_owned(),
            rtt_ms: self.rtt,
            run: self.run,
            metrics: Vec::new(),
            transfer: Counts::default(),
            detail: Vec::new(),
            error: None,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn rweb_smoke(&self, bin: &Path, home: &Path, urls: &[String]) -> Result<(Counts, Smoked)> {
        self.rweb_smoke_with(bin, home, urls, &[])
    }

    fn rweb_smoke_with(
        &self,
        bin: &Path,
        home: &Path,
        urls: &[String],
        flags: &[&str],
    ) -> Result<(Counts, Smoked)> {
        let before = self.proxy.counts();
        let smoked = smoke(bin, home, urls, flags, self.guard, &|| self.proxy.counts())?;
        Ok((before, smoked))
    }

    /// Fills `sample` from line `index` of `smoked` (counting the proxy from `before`, or from
    /// the previous line); `launch` adds the tool's launch-to-line clock. The counts are cut
    /// when the tool read each line, while the browser goes on to its next URL at once, so a
    /// connection opened for the next URL may fall into this line's counts.
    fn rweb_line(
        mut sample: Sample,
        smoked: &Smoked,
        index: usize,
        before: &Counts,
        launch: bool,
    ) -> Sample {
        let Some(seen) = smoked.seen.get(index) else {
            sample.error = Some(
                smoked
                    .failure
                    .clone()
                    .unwrap_or_else(|| "an earlier line failed".to_owned()),
            );
            return sample;
        };
        let (from, at_previous) = match index.checked_sub(1).and_then(|i| smoked.seen.get(i)) {
            Some(prev) => (&prev.counts, Some(prev.at)),
            None => (before, None),
        };
        sample.transfer = seen.counts.since(from);
        match &seen.line {
            SmokeLine::Ok {
                state,
                ms: printed,
                first_frame,
                click,
                ..
            } => {
                if launch {
                    sample
                        .metrics
                        .push((Metric::LaunchToLine, ms(seen.at - smoked.spawned)));
                }
                sample.metrics.push((Metric::Printed, *printed as f64));
                if let Some(first) = first_frame {
                    sample.metrics.push((Metric::FirstFrame, *first as f64));
                }
                if let Some(click) = click {
                    sample.metrics.push((Metric::Click, *click as f64));
                }
                sample.detail.push(("state", state.clone()));
                if let Some(at) = at_previous {
                    sample.detail.push((
                        "tool_ms_since_previous_line",
                        format!("{:.1}", ms(seen.at - at)),
                    ));
                }
            }
            SmokeLine::Error { reason, .. } => sample.error = Some(reason.clone()),
        }
        sample
    }

    /// Cold and warm in one process, then warm in a second process on the same cache.
    fn rweb_page(&self, bin: &Path, page: &str) -> Result<Vec<Sample>> {
        let home = self.tmp.child("rweb-home")?;
        let url = self.url(page);
        let (before, smoked) = self.rweb_smoke(bin, &home, &[url.clone(), url.clone()])?;
        let cold = Self::rweb_line(
            self.sample(Browser::Rweb, Case::Cold, page),
            &smoked,
            0,
            &before,
            true,
        );
        let warm = Self::rweb_line(
            self.sample(Browser::Rweb, Case::WarmSameProcess, page),
            &smoked,
            1,
            &before,
            false,
        );
        let (before, again) = self.rweb_smoke(bin, &home, std::slice::from_ref(&url))?;
        let second = Self::rweb_line(
            self.sample(Browser::Rweb, Case::WarmNewProcess, page),
            &again,
            0,
            &before,
            true,
        );
        Ok(vec![cold, warm, second])
    }

    /// `page` loaded cold, then its node `key` clicked, reported as `row`.
    fn rweb_click(&self, bin: &Path, page: &str, key: &str, row: &str) -> Result<Sample> {
        let home = self.tmp.child("rweb-home")?;
        let (before, smoked) =
            self.rweb_smoke_with(bin, &home, &[self.url(page)], &["--smoke-click", key])?;
        Ok(Self::rweb_line(
            self.sample(Browser::Rweb, Case::Click, row),
            &smoked,
            0,
            &before,
            false,
        ))
    }

    /// `page` requested over TLS on each kind of connection.
    fn connections(&self, front: &TlsFront, page: &str) -> Vec<Sample> {
        let one = |case| {
            let mut sample = self.sample(Browser::Rweb, case, page);
            let before = self.proxy.counts();
            match connect::load(front, self.proxy.addr(), page, case, self.guard) {
                Ok(took) => sample.metrics.push((Metric::Answer, ms(took))),
                Err(e) => sample.error = Some(e.to_string()),
            }
            sample.transfer = self.proxy.counts().since(&before);
            sample
        };
        connect::CASES.into_iter().map(one).collect()
    }

    /// The navigation three ways: the second URL typed, followed as a link, and followed as a
    /// link after its answer was fetched ahead.
    fn rweb_nav(&self, bin: &Path, from: &str, to: &str) -> Result<Vec<Sample>> {
        let page = format!("{from} -> {to}");
        let urls = [self.url(from), self.url(to)];
        let mut out = Vec::new();
        for (case, flags) in [
            (Case::Navigation, &[][..]),
            (
                Case::LinkNavigation,
                &["--smoke-links", "--no-fetch-ahead"][..],
            ),
            (Case::LinkNavigationAhead, &["--smoke-links"][..]),
        ] {
            let home = self.tmp.child("rweb-home")?;
            let (before, smoked) = self.rweb_smoke_with(bin, &home, &urls, flags)?;
            out.push(Self::rweb_line(
                self.sample(Browser::Rweb, case, &page),
                &smoked,
                1,
                &before,
                false,
            ));
        }
        Ok(out)
    }

    /// Fills `sample` from Chrome's timings `t`; `launch` adds launch to FCP.
    fn chrome_timing(
        mut sample: Sample,
        t: &Timing,
        launch_epoch_ms: Option<f64>,
        transfer: Counts,
    ) -> Sample {
        sample.transfer = transfer;
        if let (Some(spawned), Some(fcp)) = (launch_epoch_ms, t.fcp) {
            sample
                .metrics
                .push((Metric::LaunchToFcp, t.time_origin + fcp - spawned));
        }
        for (m, v) in [
            (Metric::ResponseStart, t.response_start),
            (Metric::Fcp, t.fcp),
            (Metric::Lcp, t.lcp),
            (Metric::Dcl, t.dcl),
            (Metric::Interactive, t.interactive),
        ] {
            if let Some(v) = v {
                sample.metrics.push((m, v));
            }
        }
        sample.detail.push(("http", t.protocol.clone()));
        sample.detail.push(("content_type", t.content_type.clone()));
        sample.detail.push(("navigation_type", t.nav_type.clone()));
        if let Some(size) = t.transfer_size {
            sample.detail.push(("transfer_size", format!("{size}")));
        }
        if t.shell && t.interactive.is_none() {
            sample
                .detail
                .push(("shell", "never interactive".to_owned()));
        }
        if t.fcp.is_none() {
            sample
                .detail
                .push(("paint", "no contentful paint".to_owned()));
        } else if t.lcp.is_none() {
            sample
                .detail
                .push(("paint", "no largest contentful paint".to_owned()));
        }
        sample
    }

    /// Launches Chrome on `profile` at `url` and waits for the load: the running Chrome and
    /// the page's timings.
    fn chrome_load(&self, bin: &Path, profile: &Path, url: &str) -> Result<(Chrome, Timing)> {
        let mut chrome = Chrome::launch(bin, profile, url, self.guard)?;
        let t = chrome.wait_loaded(url, None, self.guard)?;
        Ok((chrome, t))
    }

    /// `page` cold, then warm in the same process, then warm in a second process on the
    /// profile, reported as `row`.
    fn chrome_page(
        &self,
        bin: &Path,
        page: &str,
        row: &str,
        version: &mut Option<String>,
    ) -> Result<Vec<Sample>> {
        let profile = self.tmp.child("chrome-profile")?;
        let url = self.url(page);
        let mut cold = self.sample(Browser::Chrome, Case::Cold, row);
        let mut warm = self.sample(Browser::Chrome, Case::WarmSameProcess, row);
        let before = self.proxy.counts();
        match self.chrome_load(bin, &profile, &url) {
            Ok((mut chrome, t)) => {
                let after = self.proxy.counts();
                if version.is_none() {
                    *version = chrome.version().ok();
                }
                cold = Self::chrome_timing(
                    cold,
                    &t,
                    Some(chrome.spawned_epoch_ms),
                    after.since(&before),
                );
                let again = chrome
                    .navigate(&url)
                    .and_then(|()| chrome.wait_loaded(&url, Some(t.time_origin), self.guard));
                match again {
                    Ok(t2) => {
                        let later = self.proxy.counts();
                        warm = Self::chrome_timing(warm, &t2, None, later.since(&after));
                    }
                    Err(e) => warm.error = Some(e.to_string()),
                }
                chrome.close();
            }
            Err(e) => {
                cold.error = Some(e.to_string());
                warm.error = Some("the cold run failed".to_owned());
            }
        }
        let mut second = self.sample(Browser::Chrome, Case::WarmNewProcess, row);
        let before = self.proxy.counts();
        match self.chrome_load(bin, &profile, &url) {
            Ok((chrome, t)) => {
                let after = self.proxy.counts();
                second = Self::chrome_timing(
                    second,
                    &t,
                    Some(chrome.spawned_epoch_ms),
                    after.since(&before),
                );
                chrome.close();
            }
            Err(e) => second.error = Some(e.to_string()),
        }
        Ok(vec![cold, warm, second])
    }

    /// `page` loaded cold, then its node `key` clicked once the page is interactive, reported
    /// as `row`. The load's bytes count with the click's.
    fn chrome_click(&self, bin: &Path, page: &str, key: &str, row: &str) -> Result<Sample> {
        let profile = self.tmp.child("chrome-profile")?;
        let mut sample = self.sample(Browser::Chrome, Case::Click, row);
        let before = self.proxy.counts();
        let clicked =
            self.chrome_load(bin, &profile, &self.url(page))
                .and_then(|(mut chrome, t)| {
                    let took = match t.interactive {
                        Some(_) => {
                            chrome.click_to_dom(key, Duration::from_millis(self.rtt), self.guard)
                        }
                        None => Err(Error::new("the page was never interactive")),
                    };
                    chrome.close();
                    took
                });
        sample.transfer = self.proxy.counts().since(&before);
        match clicked {
            Ok(took) => sample.metrics.push((Metric::Patched, ms(took))),
            Err(e) => sample.error = Some(e.to_string()),
        }
        Ok(sample)
    }

    fn chrome_nav(&self, bin: &Path, from: &str, to: &str) -> Result<Sample> {
        let profile = self.tmp.child("chrome-profile")?;
        let mut sample = self.sample(
            Browser::Chrome,
            Case::Navigation,
            &format!("{from} -> {to}"),
        );
        let (from_url, to_url) = (self.url(from), self.url(to));
        let outcome = self
            .chrome_load(bin, &profile, &from_url)
            .and_then(|(mut chrome, t)| {
                let before = self.proxy.counts();
                let second = chrome
                    .navigate(&to_url)
                    .and_then(|()| chrome.wait_loaded(&to_url, Some(t.time_origin), self.guard));
                let after = self.proxy.counts();
                chrome.close();
                second.map(|t2| (t2, after.since(&before)))
            });
        match outcome {
            Ok((t, transfer)) => sample = Self::chrome_timing(sample, &t, None, transfer),
            Err(e) => sample.error = Some(e.to_string()),
        }
        Ok(sample)
    }
}

/// Checks that `binary` exists before a long run starts.
pub fn exists(what: &str, binary: &Path) -> Result<()> {
    if binary.is_file() {
        Ok(())
    } else {
        Err(Error::new(format!(
            "{what} not found at {}",
            binary.display()
        )))
    }
}
