//! The sign-in round trip in a real browser window, with the operating system's web view
//! (WebKit, on macOS): what the headless tests show with a scripted surface, shown here with
//! the real one. It opens one small window on the screen, drives the browser through its
//! model and the window's own APIs (never synthetic keyboard or mouse events of the
//! operating system), prints each check, closes everything and exits non-zero on the first
//! failure.
//!
//! 1. One server: `/dashboard` sends the Rust engine to an HTML sign-in page, which the web
//!    view shows (the engine, committed address and title are checked, in the model and in
//!    AppKit); its own script moves it on to `/auth/callback`, which is handed back to the
//!    Rust engine; the Rust page names the signed-in user.
//! 2. On the way: the page area's overlay (the engine popover) hides the web view; a new tab
//!    hides it and closing that tab shows it again; a shortcut reaches the browser while the
//!    web view has the keyboard focus (through GPUI's key dispatch and through the
//!    application menu); the web view follows a window resize.
//! 3. Two origins: the app's cookies never reach the provider, the provider's never enter the
//!    Rust jar, and they are in the web view's own store.
//! 4. Two HTML pages in two squares show side by side, each over its own page area; a shortcut
//!    goes to the square of the one with the keyboard focus. Closing a tab that shows an HTML
//!    page closes its web view.
//!
//! Run it on macOS with `RWEB_WINDOW_TEST=1 cargo test -p rweb-browser --features gpui
//! --test os_webview_window` (screenshots go to `$RWEB_EVIDENCE_DIR` when it is set). Without
//! the variable, or on another platform, it prints why it did nothing and passes.

mod sites;

fn main() {
    if std::env::var_os("RWEB_WINDOW_TEST").is_none() {
        println!("os_webview_window: skipped (set RWEB_WINDOW_TEST=1 to open the window)");
        return;
    }
    #[cfg(target_os = "macos")]
    mac::run();
    #[cfg(not(target_os = "macos"))]
    println!("os_webview_window: skipped (the web view backend is built on macOS only)");
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use gpui_kit::{
        AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Entity, Keystroke, Subscription,
        WindowBounds, WindowOptions, px, size,
    };
    use rweb_browser::desks::StageMove;
    use rweb_browser::embedder::BrowserEmbedder;
    use rweb_browser::gpui::{BrowserWindow, NativeWebViews, PlatformFilePicker};
    use rweb_browser::history::Engine;
    use rweb_browser::net::ThreadedFetcher;
    use rweb_browser::tab::PageOutput;
    use rweb_browser::tab::{LoadState, PageView, Slot};
    use rweb_browser::urlbar::{Badge, EngineBadge};
    use rweb_browser::web::{WebProfile, WebSurfaces};
    use rweb_runtime::RuntimeLimits;
    use rweb_runtime::cookies::CookieJar;
    use rweb_runtime::native::NativeConfig;
    use rweb_webview::os::{MacSurfaceRef, MacWebViews, NativeState, perform_menu_item};
    use rweb_webview::surface::SurfaceBounds;
    use rweb_webview::{SurfaceId, WebFallbackMode};

    use super::sites::{self, Reply, Seen, Site};

    /// A deadlock guard: the run as a whole never takes this long unless something hangs.
    const GUARD: Duration = Duration::from_secs(120);

    /// The app's routes, as in the headless test: `/dashboard` (the signed-in Rust page, or a
    /// redirect to `sign_in`), `/auth/callback` (sets the session) and `/` (sets a `Lax` and a
    /// `Strict` cookie of the app's own).
    fn app_routes(app: &Site, sign_in: String, session: &'static str) {
        app.answer(
            "/",
            Reply::frames(sites::document("/", "App", &[]))
                .set_cookie("app_lax=1; SameSite=Lax; Path=/")
                .set_cookie("app_strict=1; SameSite=Strict; Path=/"),
        );
        app.route("/dashboard", move |seen| {
            if seen.has_cookie(session) {
                Reply::frames(sites::signed_in_page("/dashboard", "alice"))
            } else {
                Reply::redirect(302, &sign_in)
            }
        });
        app.route("/auth/callback", move |seen| {
            if seen.target.ends_with("?code=ok") {
                Reply::redirect(302, "/dashboard")
                    .set_cookie(&format!("{session}=alice; HttpOnly; SameSite=Lax; Path=/"))
            } else {
                Reply::not_found()
            }
        });
    }

    /// A gate the sign-in page's script asks until it says `go`.
    fn gate(site: &Site, path: &str) -> Arc<AtomicBool> {
        let open = Arc::new(AtomicBool::new(false));
        let o = open.clone();
        site.route(path, move |_| {
            Reply::text(if o.load(Ordering::SeqCst) {
                "go"
            } else {
                "wait"
            })
        });
        open
    }

    struct Sites {
        app: Site,
        app_gate: Arc<AtomicBool>,
        app2: Site,
        provider: Site,
        provider_gate: Arc<AtomicBool>,
    }

    fn sites() -> Sites {
        // 1. One server: the sign-in page is the app's own.
        let app = Site::start("127.0.0.1");
        app_routes(&app, "/signin".into(), "session");
        app.answer(
            "/signin",
            Reply::html_moving_on_by_script(
                "Sign in",
                "Sign in to the app",
                "/auth/callback?code=ok",
                "/signin/continue",
            ),
        );
        let app_gate = gate(&app, "/signin/continue");
        // 2. Two origins: the app on 127.0.0.1, the provider on localhost.
        let app2 = Site::start("127.0.0.1");
        let provider = Site::start("localhost");
        // Both apps are on 127.0.0.1, and cookies do not tell ports apart: the second app's
        // session has a name of its own.
        app_routes(&app2, "/login".into(), "session2");
        app2.answer(
            "/login",
            Reply::redirect(302, &provider.url("/authorize?client=app")),
        );
        provider.answer(
            "/authorize",
            Reply::html_moving_on_by_script(
                "Provider sign-in",
                "Sign in with the provider",
                &app2.url("/auth/callback?code=ok"),
                "/authorize/continue",
            )
            .set_cookie("prov=1; Path=/")
            .set_cookie("prov_strict=1; SameSite=Strict; Path=/"),
        );
        let provider_gate = gate(&provider, "/authorize/continue");
        provider.answer(
            "/about",
            Reply::html("<!doctype html><title>About</title><p>An HTML page.</p>"),
        );
        provider.answer(
            "/terms",
            Reply::html("<!doctype html><title>Terms</title><p>Another HTML page.</p>"),
        );
        Sites {
            app,
            app_gate,
            app2,
            provider,
            provider_gate,
        }
    }

    /// The window under test and what the checks read.
    struct Run {
        handle: AnyWindowHandle,
        window: Entity<BrowserWindow>,
        views: MacWebViews,
        jar: CookieJar,
        profile: Rc<WebProfile>,
        changed: Rc<tokio::sync::Notify>,
        waiting: Rc<RefCell<String>>,
        evidence: Option<PathBuf>,
        checks: usize,
        _observe: Subscription,
    }

    impl Run {
        fn check(&mut self, ok: bool, what: &str) -> Result<(), String> {
            if ok {
                self.checks += 1;
                println!("ok   {what}");
                Ok(())
            } else {
                Err(what.to_owned())
            }
        }

        /// Waits, frame by frame and on every change of the window's state, until `pred`
        /// holds. Only the guard bounds it.
        async fn until(
            &self,
            cx: &mut AsyncApp,
            what: &str,
            pred: impl Fn(&BrowserWindow, &App) -> bool,
        ) -> Result<(), String> {
            loop {
                let window = self.window.clone();
                let (done, state) = cx.update(|cx| {
                    let w = window.read(cx);
                    (pred(w, cx), describe(w))
                });
                if done {
                    return Ok(());
                }
                *self.waiting.borrow_mut() = format!("{what} (now: {state})");
                let changed = self.changed.clone();
                cx.update_window(self.handle, |_, window, _| {
                    window.on_next_frame(move |_, _| changed.notify_one());
                    window.refresh();
                })
                .map_err(|e| format!("the window went: {e}"))?;
                self.changed.notified().await;
            }
        }

        /// Waits for the window to draw a frame (after what changed was drawn).
        async fn next_frame(&self, cx: &mut AsyncApp) -> Result<(), String> {
            for _ in 0..2 {
                let (tx, rx) = tokio::sync::oneshot::channel();
                cx.update_window(self.handle, |_, window, _| {
                    window.on_next_frame(move |_, _| {
                        let _ = tx.send(());
                    });
                    window.refresh();
                })
                .map_err(|e| format!("the window went: {e}"))?;
                rx.await.map_err(|_| "no frame came".to_owned())?;
            }
            Ok(())
        }

        fn with_window<R>(
            &self,
            cx: &mut AsyncApp,
            f: impl FnOnce(
                &mut BrowserWindow,
                &mut gpui_kit::Window,
                &mut gpui_kit::Context<BrowserWindow>,
            ) -> R,
        ) -> Result<R, String> {
            let entity = self.window.clone();
            cx.update_window(self.handle, |_, window, cx| {
                entity.update(cx, |w, cx| f(w, window, cx))
            })
            .map_err(|e| format!("the window went: {e}"))
        }

        fn keystroke(&self, cx: &mut AsyncApp, keys: &'static str) -> Result<bool, String> {
            let ks = Keystroke::parse(keys).map_err(|e| e.to_string())?;
            cx.update_window(self.handle, |_, window, cx| {
                window.dispatch_keystroke(ks, cx)
            })
            .map_err(|e| format!("the window went: {e}"))
        }

        fn surfaces(&self) -> Vec<MacSurfaceRef> {
            self.views.surfaces()
        }

        fn only_surface(&self) -> Result<MacSurfaceRef, String> {
            let all = self.surfaces();
            match all.as_slice() {
                [one] => Ok(one.clone()),
                other => Err(format!("expected one web view, found {}", other.len())),
            }
        }

        fn screenshot(&self, window_number: isize, name: &str) {
            let Some(dir) = &self.evidence else { return };
            let path = dir.join(name);
            let status = std::process::Command::new("screencapture")
                .args(["-x", "-o", "-l", &window_number.to_string()])
                .arg(&path)
                .status();
            match status {
                Ok(s) if s.success() => println!("shot {}", path.display()),
                other => println!("shot {} not taken: {other:?}", path.display()),
            }
        }
    }

    /// The window's state in a line, for the guard's message.
    fn describe(w: &BrowserWindow) -> String {
        let titles: Vec<String> = w.tabs().all().iter().map(|t| t.title()).collect();
        format!(
            "tabs {titles:?}, active {}, {}, overlays {}",
            w.tabs().active_index(),
            w.active().load_state().label(),
            w.overlays()
        )
    }

    fn active_surface(w: &BrowserWindow) -> Option<SurfaceId> {
        match w.active().slot() {
            Slot::Web(s) => Some(s.surface),
            _ => None,
        }
    }

    fn active_title(w: &BrowserWindow) -> String {
        w.active().title()
    }

    /// A Rust page shows at `path` of the active tab.
    fn rust_page_at(w: &BrowserWindow, path: &str) -> bool {
        ready(w)
            && w.active().engine() == Some(Engine::Rust)
            && w.active().address().is_some_and(|a| a.path == path)
    }

    /// The title of the document the active tab's Rust page shows.
    fn document_title(w: &mut BrowserWindow) -> Option<String> {
        match w.active_mut().render() {
            PageView::Page {
                output: PageOutput::Document(d),
                ..
            } => d.title,
            _ => None,
        }
    }

    fn ready(w: &BrowserWindow) -> bool {
        matches!(w.active().load_state(), LoadState::Ready { .. })
    }

    /// Whether the web view sits exactly over the page area, as AppKit says (wry sizes it in
    /// whole logical pixels).
    fn over_page_area(native: &NativeState, area: SurfaceBounds) -> bool {
        let f = native.frame;
        (f.x - area.x).abs() <= 1.0
            && (f.y - area.y).abs() <= 1.0
            && (f.width - area.width).abs() <= 1.0
            && (f.height - area.height).abs() <= 1.0
    }

    async fn scenario(run: &mut Run, s: &Sites, cx: &mut AsyncApp) -> Result<(), String> {
        // --- 1. The Rust page sends the Rust engine to an HTML sign-in page. ---------------
        let dashboard = s.app.url("/dashboard");
        run.with_window(cx, |w, _, cx| w.submit(&dashboard, cx))?;
        run.until(cx, "the sign-in page shown in the web view", |w, _| {
            ready(w) && active_title(w) == "Sign in"
        })
        .await?;
        let views = run.views.clone();
        run.until(cx, "the web view built, shown and placed", move |w, _| {
            let area = w.tabs().web().bounds();
            views
                .surfaces()
                .first()
                .and_then(MacSurfaceRef::native_state)
                .is_some_and(|n| !n.hidden && area.is_some_and(|a| over_page_area(&n, a)))
        })
        .await?;
        let (engine, badge, address, _, visible, area) = cx.update(|cx| {
            let w = run.window.read(cx);
            let surface = active_surface(w);
            (
                w.active().engine(),
                w.active().badge(),
                w.active().address().map(|a| a.url()),
                surface,
                surface.is_some_and(|id| w.tabs().web().is_visible(id)),
                w.tabs().web().bounds(),
            )
        });
        run.check(
            engine == Some(Engine::Web),
            "the sign-in page's engine is the web view",
        )?;
        run.check(
            badge == Some(Badge::Engine(EngineBadge::Html)),
            "the URL bar's badge says HTML",
        )?;
        run.check(
            address.as_deref() == Some(s.app.url("/signin").as_str()),
            "the committed address is the sign-in page's",
        )?;
        run.check(visible, "the model shows the tab's web surface")?;
        let web_view = run.only_surface()?;
        let native = web_view.native_state().ok_or("no native state")?;
        run.check(
            web_view.state_name() == "built" && !native.hidden,
            "AppKit: one WebKit view, built and not hidden",
        )?;
        let area = area.ok_or("the page area was never reported")?;
        let viewport = run.with_window(cx, |_, window, _| window.viewport_size())?;
        run.check(
            area.y > 0.0
                && area.width > 0.0
                && area.height > 0.0
                && area.x + area.width <= f64::from(viewport.width) + 0.5
                && area.y + area.height <= f64::from(viewport.height) + 0.5,
            &format!(
                "the page area is below the chrome and inside the window ({area:?} in {viewport:?})"
            ),
        )?;
        run.check(
            over_page_area(&native, area),
            &format!(
                "AppKit: the web view sits over the page area ({:?} on {:?})",
                native.frame, area
            ),
        )?;
        run.until(cx, "the sign-in page's script asking its gate", |_, _| {
            !s.app.seen_at("/signin/continue").is_empty()
        })
        .await?;
        run.check(
            !s.app_gate.load(Ordering::SeqCst)
                && s.app
                    .seen_at("/signin/continue")
                    .iter()
                    .all(|r| !r.by_rust_engine())
                && !s.app.seen_at("/signin/continue").is_empty(),
            "the page's script runs in the web view (it asks the gate)",
        )?;
        let window_number = native.window_number;
        run.until(cx, "the sign-in page drawing frames", |_, _| {
            s.app
                .seen()
                .iter()
                .any(|r| r.target == "/signin/continue?painted")
        })
        .await?;
        run.check(true, "the sign-in page draws frames in the web view")?;
        run.next_frame(cx).await?;
        run.screenshot(window_number, "1-html-sign-in.png");

        // --- 2a. The engine popover is an overlay: the web view hides under it. -----------
        run.with_window(cx, |w, _, cx| w.toggle_engine_info(cx))?;
        let hidden = web_view.native_state().is_some_and(|n| n.hidden);
        let (open, overlays, line) = cx.update(|cx| {
            let w = run.window.read(cx);
            (
                w.engine_info_open(),
                w.overlays(),
                rweb_browser::devtools::Snapshot::of(w.active()).engine_line(),
            )
        });
        run.check(
            open && overlays == 1 && hidden,
            "the engine popover hides the web view",
        )?;
        run.check(
            line.contains("engine: web") && line.contains("policy: UnrestrictedPublic"),
            &format!("the popover names the engine and policy ({line})"),
        )?;
        run.next_frame(cx).await?;
        run.screenshot(window_number, "2-engine-popover.png");
        run.with_window(cx, |w, _, cx| w.toggle_engine_info(cx))?;
        run.check(
            web_view.native_state().is_some_and(|n| !n.hidden),
            "closing the popover shows the web view again",
        )?;

        // --- 2b. Shortcuts while the web view has the keyboard focus. ---------------------
        web_view.focus().map_err(|e| e.to_string())?;
        run.check(
            web_view.native_state().is_some_and(|n| n.focused) && run.views.has_focus(),
            "AppKit: the web view has the keyboard focus",
        )?;
        let composer =
            |cx: &mut AsyncApp, run: &Run| cx.update(|cx| run.window.read(cx).composer_open());
        // (i) GPUI's key dispatch: command-T. A key that a page may bind is left to the web view.
        run.check(
            !run.keystroke(cx, "cmd-k")? && !composer(cx, run) && run.views.has_focus(),
            "cmd-k is left to the web view",
        )?;
        run.check(
            run.keystroke(cx, "cmd-t")?,
            "cmd-t is handled by the browser",
        )?;
        run.check(
            composer(cx, run),
            "cmd-t opened the composer while the web view had focus",
        )?;
        run.check(
            web_view.native_state().is_some_and(|n| n.hidden),
            "the composer hides the web view",
        )?;
        run.check(
            !run.views.has_focus(),
            "a hidden web view keeps no keyboard focus",
        )?;
        // Back to the web page: closing the composer shows it again.
        run.check(
            run.keystroke(cx, "escape")?,
            "escape is handled by the browser",
        )?;
        run.check(!composer(cx, run), "escape closed the composer")?;
        run.check(
            web_view.native_state().is_some_and(|n| !n.hidden),
            "the web page shows its web view again",
        )?;
        // (ii) GPUI's focus left in the URL bar, then the web view takes the keyboard focus
        // (as a click in the page does): the key still goes to the browser.
        run.with_window(cx, |w, window, cx| w.focus_url(window, cx))?;
        web_view.focus().map_err(|e| e.to_string())?;
        run.check(
            run.views.has_focus(),
            "the web view has the focus, GPUI's is in the URL bar",
        )?;
        run.keystroke(cx, "cmd-t")?;
        run.until(cx, "cmd-t from the URL bar's stale focus", |w, _| {
            w.composer_open()
        })
        .await?;
        run.check(
            true,
            "cmd-t opened the composer with GPUI's focus left in the URL bar",
        )?;
        run.next_frame(cx).await?;
        run.screenshot(window_number, "2-composer.png");
        run.keystroke(cx, "escape")?;
        run.until(cx, "back to the page", |w, _| !w.composer_open())
            .await?;
        // (iii) The application menu, with the web view as AppKit's first responder.
        web_view.focus().map_err(|e| e.to_string())?;
        run.check(run.views.has_focus(), "the web view has the focus again")?;
        let chosen = perform_menu_item("File", "New Tab");
        run.check(chosen, "File > New Tab is in the application menu")?;
        run.until(cx, "File > New Tab", |w, _| w.tabs().len() == 2)
            .await?;
        run.check(
            true,
            "File > New Tab opened a tab while the web view had focus",
        )?;
        run.with_window(cx, |w, window, cx| {
            let i = w.tabs().active_index();
            w.close_tab(i, window, cx)
        })?;
        run.until(cx, "back to the web page", |w, _| w.tabs().len() == 1)
            .await?;

        // --- 2c. The web view follows a window resize. ------------------------------------
        let before = run.with_window(cx, |w, _, _| w.tabs().web().bounds())?;
        cx.update_window(run.handle, |_, window, _| {
            window.resize(size(px(760.), px(560.)));
        })
        .map_err(|e| e.to_string())?;
        let views = run.views.clone();
        run.until(cx, "the web view at the resized page area", move |w, _| {
            // The page area spans the new width, and the web view sits on it.
            let area = w.tabs().web().bounds();
            area.is_some_and(|a| (a.width - 760.0).abs() <= 0.5)
                && views
                    .surfaces()
                    .first()
                    .and_then(MacSurfaceRef::native_state)
                    .is_some_and(|n| area.is_some_and(|a| over_page_area(&n, a)))
        })
        .await?;
        let after = run.with_window(cx, |w, _, _| w.tabs().web().bounds())?;
        let frame = web_view.native_state().map(|n| n.frame);
        run.check(
            after.is_some_and(|a| a.height > before.map_or(0.0, |b| b.height)),
            &format!(
                "the web view followed the window's resize: page area {before:?} to {after:?}, \
                 AppKit frame {frame:?}"
            ),
        )?;

        // --- 1 (end). The page's script moves on; the callback is handed back. -------------
        s.app_gate.store(true, Ordering::SeqCst);
        run.until(cx, "the Rust page after the hand-back", |w, _| {
            rust_page_at(w, "/dashboard")
        })
        .await?;
        let title = run.with_window(cx, |w, _, _| document_title(w))?;
        run.check(
            title.as_deref() == Some("Signed in as alice"),
            &format!("handed back: the Rust page at /dashboard is titled {title:?}"),
        )?;
        let badge = cx.update(|cx| run.window.read(cx).active().badge());
        run.check(
            badge == Some(Badge::Engine(EngineBadge::Rust)),
            "the URL bar's badge says Rust",
        )?;
        run.check(
            web_view.state_name() == "closed" && run.surfaces().is_empty(),
            "the sign-in page's web view is closed",
        )?;
        let callback = s.app.seen_at("/auth/callback");
        run.check(
            callback.len() == 1 && callback[0].by_rust_engine(),
            "the Rust engine, not the web view, asked for the callback",
        )?;
        let session = run.jar.cookies_for_host("127.0.0.1");
        run.check(
            session
                .iter()
                .any(|c| c.name() == "session" && c.is_http_only()),
            "the session cookie is in the profile's jar",
        )?;
        run.next_frame(cx).await?;
        run.screenshot(window_number, "3-rust-page-after-hand-back.png");

        // --- 3. Two origins. ------------------------------------------------------------------
        let app2 = s.app2.url("/");
        run.with_window(cx, |w, _, cx| w.submit(&app2, cx))?;
        run.until(cx, "the second app's Rust page", |w, _| {
            rust_page_at(w, "/")
        })
        .await?;
        let dashboard2 = s.app2.url("/dashboard");
        run.with_window(cx, |w, _, cx| w.submit(&dashboard2, cx))?;
        run.until(cx, "the provider's sign-in page", |w, _| {
            ready(w) && active_title(w) == "Provider sign-in"
        })
        .await?;
        let provider_view = run.only_surface()?;
        run.until(cx, "the provider's page asking its gate", |_, _| {
            !s.provider.seen_at("/authorize/continue").is_empty()
        })
        .await?;
        let id = cx
            .update(|cx| active_surface(run.window.read(cx)))
            .ok_or("no web surface")?;
        let store = cx
            .update(|cx| {
                run.window
                    .read(cx)
                    .tabs()
                    .web()
                    .with_surface(id, |s| s.cookies())
            })
            .ok_or("the web view went")?
            .map_err(|e| e.to_string())?;
        let mut names: Vec<String> = store.iter().map(|c| c.name.clone()).collect();
        names.sort();
        run.check(
            names == ["prov", "prov_strict"],
            &format!("the web view's own store holds the provider's cookies ({names:?})"),
        )?;
        s.provider_gate.store(true, Ordering::SeqCst);
        run.until(
            cx,
            "the second app's Rust page after the hand-back",
            |w, _| rust_page_at(w, "/dashboard"),
        )
        .await?;
        let title = run.with_window(cx, |w, _, _| document_title(w))?;
        run.check(
            title.as_deref() == Some("Signed in as alice"),
            &format!("handed back: the second app's Rust page is titled {title:?}"),
        )?;
        run.check(
            provider_view.state_name() == "closed",
            "the provider's web view is closed",
        )?;
        let leaked: Vec<Seen> = s
            .provider
            .seen()
            .into_iter()
            .filter(|r| {
                ["app_lax", "app_strict", "session", "session2"]
                    .iter()
                    .any(|n| r.has_cookie(n))
            })
            .collect();
        run.check(
            leaked.is_empty(),
            "none of the app's cookies reached the provider",
        )?;
        run.check(
            run.jar.cookies_for_host("localhost").is_empty(),
            "none of the provider's cookies entered the Rust jar",
        )?;
        // Unlike the headless surface, a real page makes requests of its own: its script's
        // same-site requests to its gate carry the provider's Strict cookie, as they should.
        let strict: Vec<String> = s
            .app2
            .seen()
            .iter()
            .chain(s.provider.seen().iter())
            .filter(|r| r.has_cookie("prov_strict"))
            .map(|r| r.path().to_owned())
            .collect();
        run.check(
            strict.iter().all(|p| p == "/authorize/continue"),
            "the provider's Strict cookie went only with its page's own same-site requests",
        )?;
        let callback = &s.app2.seen_at("/auth/callback")[0];
        run.check(
            callback.by_rust_engine()
                && callback.has_cookie("app_lax")
                && !callback.has_cookie("app_strict"),
            "the callback went out from the Rust engine as a cross-site navigation",
        )?;
        run.check(
            run.profile.known_origins() >= 2,
            "both apps are known Rust origins",
        )?;

        // --- 4. Two web views side by side; closing a tab closes its own. -----------------
        run.with_window(cx, |w, window, cx| w.new_tab(window, cx))?;
        run.until(cx, "a new tab", |w, _| w.tabs().len() == 2)
            .await?;
        let about = s.provider.url("/about");
        run.with_window(cx, |w, _, cx| w.submit(&about, cx))?;
        run.until(cx, "the HTML page in the new tab", |w, _| {
            ready(w) && active_title(w) == "About"
        })
        .await?;
        let views = run.views.clone();
        run.until(cx, "its web view shown", move |_, _| {
            views
                .surfaces()
                .first()
                .and_then(MacSurfaceRef::native_state)
                .is_some_and(|n| !n.hidden)
        })
        .await?;
        let about_view = run.only_surface()?;
        let active = |cx: &mut AsyncApp, run: &Run| {
            cx.update(|cx| run.window.read(cx).tabs().desks().current().active())
        };
        let about_tab = active(cx, run);
        run.with_window(cx, |w, _, cx| {
            w.apply_stage(StageMove::Open { beside: None }, cx)
        })?
        .map_err(|e| format!("no second square: {e:?}"))?;
        let terms = s.provider.url("/terms");
        run.with_window(cx, |w, _, cx| w.submit(&terms, cx))?;
        run.until(cx, "the HTML page in the second square", |w, _| {
            ready(w) && active_title(w) == "Terms"
        })
        .await?;
        let views = run.views.clone();
        run.until(cx, "both web views side by side", move |w, _| {
            let area = w.tabs().web().bounds();
            let natives: Option<Vec<NativeState>> =
                (views.surfaces().iter().map(MacSurfaceRef::native_state)).collect();
            let (Some(area), Some([left, right])) = (area, natives.as_deref()) else {
                return false;
            };
            // The second is the active one, whose page area is the window's; the first is as high
            // and ends before it.
            let (l, r) = (left.frame, right.frame);
            !left.hidden
                && !right.hidden
                && over_page_area(right, area)
                && l.x + l.width <= r.x
                && (l.y - r.y).abs() <= 1.0
                && (l.height - r.height).abs() <= 1.0
        })
        .await?;
        run.check(
            run.surfaces().len() == 2,
            "AppKit: two web views side by side, each in its own square",
        )?;
        run.next_frame(cx).await?;
        run.screenshot(window_number, "4-two-web-views.png");
        let terms_tab = active(cx, run);
        about_view.focus().map_err(|e| e.to_string())?;
        run.keystroke(cx, "cmd-w")?;
        run.until(cx, "the first square closed", |w, _| w.tabs().len() == 2)
            .await?;
        run.check(
            about_tab != terms_tab
                && active(cx, run) == terms_tab
                && about_view.state_name() == "closed",
            "the shortcut went to the square whose web view had the keyboard focus",
        )?;
        let terms_view = run.only_surface()?;
        run.check(
            terms_view.native_state().is_some_and(|n| !n.hidden),
            "the other web view still shows",
        )?;
        run.keystroke(cx, "cmd-w")?;
        run.until(cx, "the tab closed", |w, _| w.tabs().len() == 1)
            .await?;
        run.check(
            terms_view.state_name() == "closed" && run.surfaces().is_empty(),
            "closing the tab closed its web view",
        )?;
        Ok(())
    }

    pub fn run() {
        let s = sites();
        let evidence = std::env::var_os("RWEB_EVIDENCE_DIR").map(PathBuf::from);
        gpui_kit::application().run(move |cx| {
            rweb_browser::gpui::init(cx);
            let embedder = Rc::new(BrowserEmbedder::new());
            let jar = CookieJar::default();
            let fetcher = ThreadedFetcher::native(NativeConfig::default(), jar.clone())
                .expect("the network thread");
            let runtime = Rc::new(rweb_browser::runtime(
                Rc::new(fetcher),
                embedder.clone(),
                RuntimeLimits::DEFAULT,
                None,
            ));
            // The first app is known from the start; the second becomes known when it serves
            // frames. Ephemeral: each web view's store is its own and is not kept.
            let profile = Rc::new(
                WebProfile::new(
                    WebFallbackMode::UnrestrictedPublic,
                    [s.app.origin.as_str()],
                    jar.clone(),
                )
                .expect("the policy")
                .ephemeral(true),
            );
            let wake = embedder.clone();
            let views = MacWebViews::new().on_pending(move || wake.wake());
            let web =
                WebSurfaces::new(profile.clone(), embedder.clone()).with_backend(views.clone());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(520.)),
                    cx,
                ))),
                ..Default::default()
            };
            let native: Rc<dyn NativeWebViews> = Rc::new(views.clone());
            let (handle, window) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    BrowserWindow::new(runtime, embedder, Rc::new(PlatformFilePicker), window, cx)
                        .with_cookies(jar.clone())
                        .with_web(web)
                        .with_native_web_views(native, window, cx)
                })
            })
            .expect("the window opens");
            cx.activate(true);
            let changed = Rc::new(tokio::sync::Notify::new());
            let c = changed.clone();
            let observe = cx.observe(&window, move |_, _| c.notify_one());
            let waiting = Rc::new(RefCell::new(String::from("the start")));
            let mut run = Run {
                handle,
                window,
                views,
                jar,
                profile,
                changed,
                waiting: waiting.clone(),
                evidence,
                checks: 0,
                _observe: observe,
            };
            // The deadlock guard.
            cx.spawn(async move |cx| {
                cx.background_executor().timer(GUARD).await;
                println!(
                    "FAIL deadlock guard: after {GUARD:?} still waiting for {}",
                    waiting.borrow()
                );
                std::process::exit(1);
            })
            .detach();
            cx.spawn(async move |cx| {
                let result = scenario(&mut run, &s, cx).await;
                let checks = run.checks;
                // Close everything: the window (its tabs, surfaces and web views), then the
                // sites, then the process.
                let _ = cx.update_window(run.handle, |_, window, _| window.remove_window());
                drop(run);
                drop(s);
                match result {
                    Ok(()) => {
                        println!("os_webview_window: {checks} checks passed");
                        std::process::exit(0);
                    }
                    Err(what) => {
                        println!("FAIL {what}");
                        println!("os_webview_window: failed after {checks} checks");
                        std::process::exit(1);
                    }
                }
            })
            .detach();
        });
    }
}
