//! The rweb desktop browser. See `docs/BROWSER.md`.

#![forbid(unsafe_code)]

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::AppContext as _;
use rweb_browser::cli::{Command, SmokeLoads, SmokeNext, SmokeOutcome, USAGE, cache_dir, data_dir};
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::gpui::{BrowserWindow, PlatformFilePicker, window_options};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::providers::{EnvSecrets, ProviderRegistry};
use rweb_browser::session_file::{Opened, SessionFile};
use rweb_browser::web::WebSurfaces;
use rweb_browser::window_file::{self, WindowFile, complain};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;

/// How long the smoke run waits for each URL's frame.
const SMOKE_GUARD: Duration = Duration::from_secs(60);

fn main() {
    let command = match Command::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let (url, smoke, web, ahead, loads, click) = match command {
        Command::Help => {
            println!("{USAGE}");
            return;
        }
        Command::Window {
            url,
            web,
            fetch_ahead,
            connect_ahead,
        } => {
            let ahead = (fetch_ahead, connect_ahead);
            (url, Vec::new(), web, ahead, SmokeLoads::Typed, None)
        }
        Command::Smoke {
            urls,
            web,
            fetch_ahead,
            connect_ahead,
            loads,
            click,
        } => {
            let ahead = (fetch_ahead, connect_ahead);
            (urls.first().cloned(), urls, web, ahead, loads, click)
        }
    };
    let (fetch_ahead, connect_ahead) = ahead;
    let smoke_run = !smoke.is_empty();
    // The profile's cookies: one jar for the process, in memory, on the system clock.
    let cookies = CookieJar::default();
    // The profile's HTML fallback: one policy, one set of known Rust origins, the same jar.
    let profile = match web.profile(cookies.clone()) {
        Ok(p) => Rc::new(p),
        Err(e) => {
            eprintln!("the web policy is not valid: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    // The searches and AI services, as the environment has them.
    let services = match ProviderRegistry::configured(&|name| std::env::var(name).ok()) {
        Ok(services) => services,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let fetcher = match ThreadedFetcher::native(NativeConfig::default(), cookies.clone()) {
        Ok(f) => f,
        Err(e) => {
            let message = format!("the network thread did not start: {e}");
            match (&url, smoke_run) {
                (Some(u), true) => println!("{}", SmokeOutcome::Failed(message).line(u)),
                _ => eprintln!("{message}"),
            }
            std::process::exit(1);
        }
    };
    // Without its engine the browser cannot run an interactive page: it does not start.
    let engine = match rweb_browser::guest_engine() {
        Ok(engine) => engine,
        Err(e) => {
            let message = format!("the guest engine did not start: {e}");
            match (&url, smoke_run) {
                (Some(u), true) => println!("{}", SmokeOutcome::Failed(message).line(u)),
                _ => eprintln!("{message}"),
            }
            std::process::exit(1);
        }
    };
    // What the window keeps from one run to the next. A smoke run is as a first one, and leaves nothing.
    let file = (!smoke_run).then(data_dir).flatten().map(|folder| {
        let (file, complaint) = WindowFile::open(folder.join(window_file::FILE));
        complain(complaint);
        file
    });
    // The desks and tabs that were open. With an address the browser shows that alone, and what is kept
    // stays as it is for the next start without one.
    let folder = url.is_none().then(data_dir).flatten();
    let session = folder.and_then(|folder| {
        let Opened {
            file,
            left,
            complaint,
        } = SessionFile::open(&folder);
        complain(complaint);
        Some((file?, left))
    });
    gpui_kit::application().run(move |cx| {
        rweb_browser::gpui::init(cx);
        let embedder = Rc::new(BrowserEmbedder::new());
        let runtime = rweb_browser::runtime(
            Rc::new(fetcher),
            embedder.clone(),
            RuntimeLimits::DEFAULT,
            cache_dir(),
        )
        .with_fetch_ahead(fetch_ahead)
        .with_connect_ahead(connect_ahead);
        // One guest engine for the process, shared by every tab: interactive pages run only as
        // guests.
        let runtime = Rc::new(runtime.with_guest_engine(engine));
        let kept = file.as_ref().map(WindowFile::kept).unwrap_or_default();
        let options = window_options(&kept, cx);
        let first = url.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let web = WebSurfaces::new(profile, embedder.clone());
                // On macOS HTML pages show in WebKit views of this window; elsewhere this build
                // has no web view and an HTML page says so.
                #[cfg(target_os = "macos")]
                let (web, native) = {
                    let wake = embedder.clone();
                    let views =
                        rweb_webview::os::MacWebViews::new().on_pending(move || wake.wake());
                    (web.with_backend(views.clone()), views)
                };
                let mut w =
                    BrowserWindow::new(runtime, embedder, Rc::new(PlatformFilePicker), window, cx)
                        .with_cookies(cookies)
                        .with_web(web)
                        .with_services(services, Rc::new(EnvSecrets));
                #[cfg(target_os = "macos")]
                {
                    w = w.with_native_web_views(Rc::new(native), window, cx);
                }
                if let Some(file) = file {
                    w = w.with_file(file, window, cx);
                }
                if !smoke_run {
                    w = w.with_site_icons();
                }
                if let Some((file, left)) = session {
                    w = w.with_session(file, left, window, cx);
                }
                match (&first, smoke_run) {
                    (Some(_), true) => {
                        let report: rweb_browser::gpui::SmokeReport = Box::new(|line| {
                            println!("{}", line.text());
                            if let SmokeNext::Exit(status) = line.next {
                                std::process::exit(status);
                            }
                        });
                        w.smoke(smoke, loads, click, SMOKE_GUARD, report, cx)
                    }
                    (Some(u), false) => w.submit(u, cx),
                    (None, _) => w.start(window, cx),
                }
                w
            })
        });
        if let Err(e) = opened {
            match (&url, smoke_run) {
                (Some(u), true) => {
                    println!(
                        "{}",
                        SmokeOutcome::Failed(format!("the window did not open: {e}")).line(u)
                    );
                    std::process::exit(1);
                }
                _ => {
                    eprintln!("the window did not open: {e}");
                    cx.quit();
                }
            }
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
