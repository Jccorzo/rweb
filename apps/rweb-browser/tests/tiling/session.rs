//! The desks and tabs from one run of the browser to the next: a window that starts has what was open when
//! the last one ended, loads what of that shows, and keeps what is open in it.

use std::path::PathBuf;

use rweb_browser::desks::{Described, Desks, NARROW_PX};
use rweb_browser::gpui::{Back, Reload, WRITE_LATER_AFTER};
use rweb_browser::providers::{ProviderId, ProviderRegistry, SecretLookup, vars};
use rweb_browser::session::from_text;
use rweb_browser::session_file::{FILE, SessionFile};
use rweb_browser::tab::Slot;
use rweb_browser::tabs::Holds;
use rweb_browser::tips::Tip;
use rweb_browser::web::{WebProfile, WebSurfaces};
use rweb_browser::window_file::WRITE_AFTER;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_protocol::http::guest_path;
use rweb_runtime::guest::ModuleHash;
use rweb_webview::policy::WebFallbackMode;
use rweb_webview::scripted::ScriptedFactory;
use rweb_webview::surface::Scroll;

use crate::service::{Keys, NoKeys, Service};

use super::asking::{
    ask, click_row, conversation, field_with_focus as question_field, label, launch, said,
    sees_the_caret, shows,
};
use super::bar::{click_on, push, resize};
use super::closed::place_of;
use super::commands::{act, called};
use super::focus::{down, read_on};
use super::menus::{choose, on_pill};
use super::pointer::{drag, pill as pill_at, spot};
use super::quitting::{afterwards, asked, close};
use super::*;

/// Where the pages of these tests are: at an address that a user can type.
pub(super) const SITE: &str = "http://localhost:4000";

/// The data folder of one test's browsers, gone with it.
pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new(test: &str) -> Self {
        let name = format!("rweb-session-{}-{test}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        Self(folder)
    }

    /// With a file that has `text`, as a browser left it.
    pub(super) fn with(self, text: &str) -> Self {
        std::fs::create_dir_all(&self.0).unwrap();
        std::fs::write(self.0.join(FILE), text).unwrap();
        self
    }

    pub(super) fn text(&self) -> Option<String> {
        std::fs::read_to_string(self.0.join(FILE)).ok()
    }

    /// Has the file say `text`, as if a browser had left that.
    pub(super) fn write(&self, text: &str) {
        std::fs::write(self.0.join(FILE), text).unwrap();
    }

    /// What the file says, if there is one.
    fn says(&self) -> Option<Described<Holds>> {
        Some(from_text(self.text()?.as_bytes()).expect("it makes sense"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the browsers of one test are started with, one after another.
pub(super) struct Computer {
    pub(super) folder: Folder,
    server: scripted::Server,
    views: ScriptedFactory,
    services: ProviderRegistry,
    keys: Rc<dyn SecretLookup>,
    pub(super) size: (f32, f32),
    /// The timers of the pages go by the clock the test turns.
    has_clock: bool,
}

impl Computer {
    pub(super) fn new(folder: Folder) -> Self {
        Self {
            folder,
            server: scripted::Server::default(),
            views: ScriptedFactory::new(),
            services: ProviderRegistry::default(),
            keys: Rc::new(NoKeys),
            size: (1000., 700.),
            has_clock: false,
        }
    }

    /// One whose pages have timers, which go by the clock the test turns.
    pub(super) fn with_clock(folder: Folder) -> Self {
        Self {
            has_clock: true,
            ..Self::new(folder)
        }
    }

    /// One that has the AI services of `service`.
    fn asking(folder: Folder, service: &Service) -> Self {
        Self {
            services: service.registry(),
            keys: Rc::new(Keys),
            ..Self::new(folder)
        }
    }

    /// A browser that starts now without an address, as far as its first frame.
    pub(super) fn start(&self, cx: &TestAppContext) -> (TestAppContext, Harness) {
        let cx = cx.new_app();
        cx.executor().allow_parking();
        let opened = SessionFile::open(&self.folder.0);
        assert_eq!(opened.complaint, None);
        let (file, left) = (opened.file.expect("the lock"), opened.left);
        let embedder = Rc::new(BrowserEmbedder::new());
        let mut runtime = fixture::runtime(&self.server, embedder.clone());
        if self.has_clock {
            let executor = cx.executor();
            let start = executor.now();
            let clock = Rc::new(move || executor.now().duration_since(start));
            let own = Rc::into_inner(runtime).expect("nobody else has it yet");
            runtime = Rc::new(own.with_clock(clock).with_fetch_ahead(false));
        }
        let (rt, views) = (runtime.clone(), self.views.clone());
        let (services, keys) = (self.services.clone(), self.keys.clone());
        let bounds = Bounds::new(Point::default(), size(px(self.size.0), px(self.size.1)));
        let (window, view) = cx.update(move |cx| {
            rweb_browser::gpui::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mode = WebFallbackMode::UnrestrictedPublic;
                    let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
                    let web = WebSurfaces::new(Rc::new(profile), embedder.clone());
                    let mut w = BrowserWindow::new(rt, embedder, Rc::new(NoPicker), window, cx)
                        .with_web(web.with_backend(views))
                        .with_services(services, keys)
                        .with_session(file, left, window, cx);
                    w.start(window, cx);
                    w
                })
            });
            opened.expect("the window opens")
        });
        let h = Harness {
            window,
            view,
            runtime,
        };
        (cx, h)
    }

    /// The same, drawn until nothing moves and all is answered that can be.
    pub(super) fn run(&self, cx: &TestAppContext) -> (TestAppContext, Harness) {
        let (mut cx, h) = self.start(cx);
        cx.update_window(h.window, |_, w, _| w.activate_window())
            .expect("the window is open");
        settle(&h, &mut cx);
        (cx, h)
    }

    /// Answers `path` once with `answer`.
    pub(super) fn answers(&self, path: &str, answer: scripted::Answer) {
        self.server.answer_url(&format!("{SITE}{path}"), answer);
    }

    /// Answers `path` once with a document longer than any window.
    pub(super) fn has_long(&self, path: &str) {
        self.answers(path, scripted::Answer::frames(&long_document(path)));
    }

    /// Answers `path` once with the page of the fixture's that is called so.
    pub(super) fn has_page(&self, path: &str, caps: CapabilityMask) {
        self.answers(
            path,
            scripted::Answer::frames(&fixture::page_stream(path, caps)),
        );
        let module = fixture::module();
        let answer = scripted::Answer::full(200, "application/wasm", module);
        self.answers(&guest_path(&ModuleHash::of(module).0), answer);
    }

    /// Answers `path` once with an HTML page.
    fn has_html(&self, path: &str) {
        let page = scripted::Answer::full(200, "text/html", b"<p>a page</p>");
        self.answers(path, page);
    }

    /// The pages that were asked for since this was asked last, in their order: not their code, nor their
    /// pictures.
    fn asked(&self) -> Vec<String> {
        let requests = std::mem::take(&mut *self.server.requests.borrow_mut());
        let paths = requests.iter().map(|r| {
            let path = r.url.strip_prefix(SITE).expect("the site of the tests");
            path.to_owned()
        });
        let code = guest_path(&ModuleHash::of(fixture::module()).0);
        let is_page = |path: &String| *path != code && !path.ends_with(".png");
        paths.filter(is_page).collect()
    }
}

/// The browser quits, and its process ends.
pub(super) fn quit(cx: TestAppContext, h: Harness) {
    cx.quit();
    drop(h);
    cx.run_until_parked();
}

/// Has nobody have the view of the window any more, and says whether it is gone.
fn is_gone(h: Harness, cx: &mut TestAppContext) -> bool {
    struct Nothing;
    impl gpui_kit::Render for Nothing {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }
    let (window, view) = (h.window, h.view.downgrade());
    drop(h);
    cx.update_window(window, |_, w, cx| w.replace_root(cx, |_, _| Nothing))
        .expect("the window is open");
    // What the last frames drew has it too, and what was to be done after them.
    for _ in 0..2 {
        let frame = cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.simulate_next_frame(cx);
        });
        frame.expect("the window is open");
    }
    view.upgrade().is_none()
}

/// The place that `desk` has for the page its tab `n` is at.
pub(super) fn kept_place(on: &Computer, desk: usize, n: usize) -> Option<ScrollAnchor> {
    let mut said = on.folder.says().expect("a file");
    let tab = said.desks.swap_remove(desk).tabs.swap_remove(n);
    let Holds::Page { history, .. } = tab.holds else {
        panic!("{tab:?}")
    };
    let left = history.current().expect("a page").scroll();
    left.map(|left| left.anchor)
}

/// Draws until all that can be answered was, and is drawn.
pub(super) fn settle(h: &Harness, cx: &mut TestAppContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        rest(h, cx);
    }
}

/// Turns the clock.
pub(super) fn pass(cx: &mut TestAppContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

fn desks(h: &Harness, cx: &mut TestAppContext) -> Desks {
    h.update(cx, |w, _| w.tabs().desks().clone())
}

/// The desks, with each tab as its place.
fn stage_of(h: &Harness, cx: &mut TestAppContext) -> Described<()> {
    desks(h, cx).described().pick(|_| Some(()))
}

/// The tabs of all desks, in order.
pub(super) fn all_tabs(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().ids().collect())
}

/// Opens `path` in the active tab, and waits until it is there.
pub(super) async fn visit(h: &Harness, cx: &mut TestAppContext, path: &str) -> TabKey {
    h.update(cx, |w, cx| w.submit(&format!("{SITE}{path}"), cx));
    let tab = active(h, cx);
    comes(h, cx, tab).await;
    tab
}

/// Waits until the page of `tab` is there, and is drawn where it stays.
pub(super) async fn comes(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    h.until(cx, "the page", |w, _| {
        let state = w.tabs().tab(tab).unwrap().load_state();
        assert!(!matches!(state, LoadState::Failed { .. }), "{state:?}");
        matches!(state, LoadState::Ready { .. })
    })
    .await;
    rest(h, cx);
}

fn waits(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().waits())
}

fn path(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    let address = h.update(cx, |w, _| w.tabs().tab(tab).unwrap().address().cloned());
    address.expect("an address").path
}

/// What the pill of `tab` says it is.
fn titled(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    drawn(h, cx);
    let label = h.frame(cx, |w, _| pill(w, tab).label().map(str::to_owned));
    label.expect("a label")
}

pub(super) fn at(block: usize, px: i32) -> ScrollAnchor {
    ScrollAnchor {
        block,
        offset: Lu::whole_px(px.into()),
    }
}

/// The text of a tab at `path`, a page that was scrolled to paragraph `block`.
pub(super) fn tab_at(path: &str, block: usize) -> String {
    format!(r#"{{"pages":[{{"address":"{SITE}{path}","block":{block},"offset":320}}]}}"#)
}

/// The tab `tab` of a file, whose page calls itself `title`.
fn with_title(tab: String, title: &str) -> String {
    let fields = tab.strip_prefix('{').expect("a tab");
    format!(r#"{{"at":0,"title":"{title}",{fields}"#)
}

/// The text of a file with one desk that has `tabs`, of which those before `docked` are squares, the first
/// one active.
pub(super) fn one_desk(tabs: &[String], docked: usize) -> String {
    let desk = desk_of(tabs, docked);
    format!(r#"{{"version":1,"front":0,"desks":[{desk}]}}"#)
}

fn desk_of(tabs: &[String], docked: usize) -> String {
    let squares = (0..docked).map(|at| at.to_string());
    let stage =
        squares.reduce(|a, b| format!(r#"{{"split":"row","ratio":0.5,"first":{a},"second":{b}}}"#));
    let stage = stage.map(|stage| format!(r#","stage":{stage}"#));
    let stage = stage.unwrap_or_default();
    format!(r#"{{"active":0{stage},"tabs":[{}]}}"#, tabs.join(","))
}

#[gpui_kit::test]
async fn the_next_window_begins_as_the_last_one_ended(test: &mut TestAppContext) {
    let service = Service::start();
    let on = Computer::asking(Folder::new("round"), &service);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    assert!(h.update(cx, |w, _| w.composer_open()), "a first start");
    leave_composer(&h, cx);

    // A document that is read, with a page before it and one after it.
    for path in ["/first", "/read", "/after", "/read"] {
        on.has_long(path);
    }
    let read = visit(&h, cx, "/first").await;
    visit(&h, cx, "/read").await;
    let scroll = |h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: i32| {
        let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
        view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(by.into()), cx));
        drawn(h, cx);
    };
    scroll(&h, cx, read, 3000);
    visit(&h, cx, "/after").await;
    scroll(&h, cx, read, 700);
    h.press(cx, "secondary-[", 1);
    comes(&h, cx, read).await;
    scroll(&h, cx, read, 500);
    // An interactive page beside it, and one in the bar that is locked. The first leaves that out.
    stage(&h, cx, StageMove::Open { beside: None });
    on.has_page("/tall", CapabilityMask::EMPTY);
    let tall = visit(&h, cx, "/tall").await;
    read_on(&h, cx, tall, 900.);
    stage(&h, cx, StageMove::Open { beside: None });
    on.has_long("/locked");
    let locked = visit(&h, cx, "/locked").await;
    stage(&h, cx, StageMove::ToggleLock(locked));
    let mutes = StageMove::ToggleContext {
        reader: read,
        square: tall,
    };
    stage(&h, cx, mutes);
    stage(&h, cx, StageMove::DockToBar(locked));
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    stage(&h, cx, resize);
    // On another desk an HTML page, and a conversation.
    stage(&h, cx, StageMove::SwitchDesk(1));
    on.has_html("/html");
    h.update(cx, |w, cx| w.submit(&format!("{SITE}/html"), cx));
    h.until(cx, "the web view", |w, _| {
        matches!(w.active().slot(), Slot::Web(_))
    })
    .await;
    let view = on.views.last().unwrap();
    view.run_pending();
    view.set_title("Tides of the week");
    let offset = Scroll { x: 0., y: 812.5 };
    view.scroll_to(offset);
    settle(&h, cx);
    let answer = service.answers(200);
    launch(&h, cx, "When is\nhigh tide?", &[ProviderId::Local]);
    let talk = active(&h, cx);
    answer.send(&format!(
        "{}{}",
        crate::service::chat("At noon."),
        crate::service::CHAT_END
    ));
    shows(&h, cx, talk, "At noon.").await;
    stage(&h, cx, StageMove::SwitchDesk(0));
    stage(&h, cx, StageMove::Focus(tall));

    let read_at = place_of(&h, cx, read);
    assert!(read_at.block > 40, "{read_at:?}");
    let (was, asked) = (stage_of(&h, cx), service.asked().len());
    let titles: Vec<String> = all_tabs(&h, cx)
        .into_iter()
        .map(|tab| h.update(cx, |w, _| w.tabs().tab(tab).unwrap().title()))
        .collect();
    on.asked();
    quit(now, h);

    // The next one: it is the same stage, and asks for what shows.
    for path in ["/read", "/locked"] {
        on.has_long(path);
    }
    on.has_page("/tall", CapabilityMask::EMPTY);
    on.has_html("/html");
    let mut views = on.views.surfaces().len();
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    assert!(!h.update(cx, |w, _| w.composer_open()));
    assert_eq!(stage_of(&h, cx), was);
    let tabs = all_tabs(&h, cx);
    let [read, tall, locked, html, talk, ..] = tabs[..] else {
        panic!("{tabs:?}")
    };
    for tab in [read, tall] {
        comes(&h, cx, tab).await;
    }
    assert_eq!(on.asked(), ["/read", "/tall"]);
    assert_eq!(place_of(&h, cx, read), read_at);
    assert_eq!(down(&h, cx, tall), 900);
    assert_eq!(active(&h, cx), tall);
    for (tab, was) in tabs.iter().zip(&titles) {
        let title = h.update(cx, |w, _| w.tabs().tab(*tab).unwrap().title());
        assert_eq!(title, *was);
    }
    assert!(desks(&h, cx).is_locked(locked) && waits(&h, cx, locked) && waits(&h, cx, html));

    // The others when they show, once.
    click_on(&h, cx, ("pill", locked));
    comes(&h, cx, locked).await;
    assert_eq!(on.asked(), ["/locked"]);
    stage(&h, cx, StageMove::SwitchDesk(1));
    h.until(cx, "the web view", |w, _| {
        matches!(w.tabs().tab(html).unwrap().slot(), Slot::Web(_))
    })
    .await;
    assert_eq!(on.asked(), ["/html"]);
    views += 1;
    assert_eq!(on.views.surfaces().len(), views);
    let config = on.views.last().unwrap().config();
    assert_eq!(config.scroll, offset);
    // The conversation has its question, and nobody was asked anything.
    assert_eq!(said(&h, cx, talk), "");
    assert_eq!(service.asked().len(), asked);
    stage(&h, cx, StageMove::SwitchDesk(0));
    settle(&h, cx);
    assert_eq!(on.asked(), [""; 0], "each was asked for once");

    // Back and forward go where they went. Its lines are others while it has all of the stage.
    stage(&h, cx, StageMove::Solo(read));
    let read_at = ScrollAnchor {
        block: read_at.block,
        ..place_of(&h, cx, read)
    };
    for path in ["/first", "/after"] {
        on.has_long(path);
    }
    for (keys, to) in [
        ("secondary-[", "/first"),
        ("secondary-]", "/read"),
        ("secondary-]", "/after"),
    ] {
        h.press(cx, keys, 1);
        comes(&h, cx, read).await;
        assert_eq!(path(&h, cx, read), to);
        if to == "/read" {
            assert_eq!(place_of(&h, cx, read), read_at);
        }
    }
    // The page it began at was still there to go forward to.
    assert_eq!(on.asked(), ["/first", "/after"]);
    quit(now, h);
}

/// A way to have tab `waits` on screen: it is in the bar beside `front`, or on the next desk.
type Comes = fn(&Harness, &mut TestAppContext, front: TabKey, waits: TabKey);

const WAYS: [(&str, Comes); 11] = [
    ("a click on its pill", |h, cx, _, waits| {
        click_on(h, cx, ("pill", waits));
    }),
    ("a drag", |h, cx, front, waits| {
        let from = pill_at(h, cx, waits);
        let square = in_square(h, cx, front, |s, _| s.find("page").bounds());
        drag(h, cx, from, spot(square, 0.9, 0.5));
        assert_eq!(desks(h, cx).on_screen(), [front, waits]);
    }),
    ("the key for one in the bar", |h, cx, front, waits| {
        h.press(cx, "secondary-shift-d", 1);
        assert_eq!(desks(h, cx).on_screen(), [front, waits]);
    }),
    ("its menu", |h, cx, front, waits| {
        on_pill(h, cx, waits);
        choose(h, cx, "Show Beside");
        assert_eq!(desks(h, cx).on_screen(), [front, waits]);
    }),
    ("all side by side", |h, cx, front, waits| {
        act(h, cx, (called("Show Tabs Side by Side").action)());
        assert_eq!(desks(h, cx).on_screen(), [front, waits]);
    }),
    ("the other one closed", |h, cx, front, _| {
        stage(h, cx, StageMove::Close(front));
    }),
    ("the other one put in the bar", |h, cx, front, waits| {
        stage(h, cx, StageMove::DockToBar(front));
        stage(h, cx, StageMove::Solo(waits));
    }),
    ("find, with nothing on the stage", |h, cx, front, waits| {
        // The next in the bar is the active one then, and a command for a page brings it.
        stage(h, cx, StageMove::DockToBar(front));
        stage(h, cx, StageMove::Close(front));
        assert_eq!(active(h, cx), waits);
        h.press(cx, "secondary-f", 1);
        h.press(cx, "escape", 1);
    }),
    ("another desk that it is taken to", |h, cx, _, waits| {
        let to = StageMove::MoveToDesk {
            tab: waits,
            desk: 2,
        };
        stage(h, cx, to);
        assert!(self::waits(h, cx, waits));
        stage(h, cx, StageMove::SwitchDesk(2));
        stage(h, cx, StageMove::Solo(waits));
    }),
    ("alone, and back", |h, cx, front, waits| {
        stage(h, cx, StageMove::Solo(waits));
        stage(h, cx, StageMove::Solo(front));
        stage(h, cx, StageMove::Spread);
    }),
    ("a move while nothing moves", |h, cx, _, waits| {
        cx.update(|cx| cx.set_reduce_motion(true));
        stage(h, cx, StageMove::Solo(waits));
    }),
];

#[gpui_kit::test]
async fn a_tab_that_waits_loads_once_whatever_brings_it_on_screen(test: &mut TestAppContext) {
    for (n, (what, way)) in WAYS.into_iter().enumerate() {
        let left = one_desk(&[tab_at("/front", 0), tab_at("/waits", 40)], 1);
        let on = Computer::new(Folder::new(&format!("comes-{n}")).with(&left));
        on.has_long("/front");
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let [front, waits] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        assert_eq!(titled(&h, cx, waits), "waits · localhost:4000");
        pass(cx, WRITE_AFTER * 10);
        drawn(&h, cx);
        assert_eq!(on.asked(), ["/front"], "{what}");
        assert!(self::waits(&h, cx, waits), "{what}");

        on.has_long("/waits");
        way(&h, cx, front, waits);
        comes(&h, cx, waits).await;
        rest(&h, cx);
        assert!(desks(&h, cx).is_on_screen(waits), "{what}");
        assert_eq!(place_of(&h, cx, waits), at(40, 5), "{what}");
        // And it stays what it is, wherever it goes. The only tab of a desk would not leave the stage.
        stage(&h, cx, StageMove::Open { beside: None });
        for mv in [
            StageMove::DockToBar(waits),
            StageMove::Solo(waits),
            StageMove::AddDesk,
            StageMove::SwitchDesk(0),
        ] {
            stage(&h, cx, mv);
        }
        settle(&h, cx);
        assert_eq!(on.asked(), ["/waits"], "{what}");
        assert_eq!(place_of(&h, cx, waits), at(40, 5), "{what}");
        quit(now, h);
    }
}

#[gpui_kit::test]
async fn a_narrow_window_loads_the_square_it_shows(test: &mut TestAppContext) {
    let tabs = ["/one", "/two", "/three"].map(|path| tab_at(path, 7));
    let left = one_desk(&tabs, 3);
    let on = Computer {
        size: (NARROW_PX, 600.),
        ..Computer::new(Folder::new("narrow").with(&left))
    };
    on.has_long("/one");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [one, two, three] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, one).await;
    assert_eq!(on.asked(), ["/one"]);
    assert_eq!(desks(&h, cx).on_screen(), [one]);
    assert_eq!(desks(&h, cx).current().squares(), [one, two, three]);
    // The next one, by a click on its pill.
    on.has_long("/two");
    click_on(&h, cx, ("pill", two));
    comes(&h, cx, two).await;
    assert_eq!(on.asked(), ["/two"]);
    // All three where there is room for them.
    on.has_long("/three");
    resize(&h, cx, 1400., 900.);
    comes(&h, cx, three).await;
    settle(&h, cx);
    assert_eq!(desks(&h, cx).on_screen(), [one, two, three]);
    assert_eq!(on.asked(), ["/three"]);
    assert_eq!(place_of(&h, cx, three), at(7, 5));
    // Their lines are others there, and what is read is the same.
    for tab in [one, two] {
        assert_eq!(place_of(&h, cx, tab).block, 7);
    }
    quit(now, h);
}

/// Nothing is there for a moment that is gone in the next one.
#[gpui_kit::test]
async fn the_first_frame_has_the_tabs_and_the_active_one_the_keyboard(test: &mut TestAppContext) {
    let tabs = [tab_at("/one", 0), tab_at("/two", 0), tab_at("/docked", 0)];
    let left = one_desk(&tabs, 2).replace(r#""active":0"#, r#""active":1"#);
    let on = Computer::new(Folder::new("first-frame").with(&left));
    let (answer, two) = scripted::Answer::fed();
    on.answers("/two", answer);
    on.has_page("/draft", CapabilityMask::EMPTY);
    on.has_long("/one");
    let (mut now, h) = on.start(test);
    let cx = &mut now;
    let seen = |h: &Harness, cx: &mut TestAppContext| {
        let tabs = all_tabs(h, cx);
        // As it is drawn already, and not once more.
        let (pills, squares, overlay) = cx
            .update_window(h.window, |_, w, _| {
                let there = |w: &gpui_kit::Window, kind: &'static str| {
                    let is_there = |tab: &&TabKey| w.try_find((kind, **tab)).is_some();
                    tabs.iter().filter(is_there).count()
                };
                let overlay = w.try_find("composer").is_some();
                (there(w, "pill"), there(w, "square"), overlay)
            })
            .unwrap();
        (tabs.len(), pills, squares, overlay)
    };
    assert_eq!(seen(&h, cx), (3, 3, 2, false));
    assert!(!h.update(cx, |w, cx| w.composer_open() || w.is_moving(cx)));
    let [_, tab, _] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    assert_eq!(active(&h, cx), tab);
    let has_it = h.frame(cx, |w, _| w.find(("square", tab)).focused());
    assert_eq!(has_it, Some(true), "it is on its way");
    two.push(&long_document("/two"));
    two.close();
    comes(&h, cx, tab).await;
    // What scrolls a document does so at once.
    h.press(cx, "pagedown", 1);
    drawn(&h, cx);
    assert!(place_of(&h, cx, tab).block > 3);
    quit(now, h);
}

#[gpui_kit::test]
fn a_window_that_had_nothing_begins_as_a_first_one(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("nothing"));
    for text in [
        None,
        Some(r#"{"version":1,"front":0,"desks":[{"active":0,"stage":0,"tabs":[{}]}]}"#),
        Some(r#"{"version":1,"front":0,"desks":[]}"#),
    ] {
        if let Some(text) = text {
            let _ = std::fs::create_dir_all(&on.folder.0);
            std::fs::write(on.folder.0.join(FILE), text).unwrap();
        }
        let (mut now, h) = on.start(test);
        assert!(h.update(&mut now, |w, _| w.composer_open()), "{text:?}");
        settle(&h, &mut now);
        h.types(&mut now, "x");
        assert_eq!(super::composer::typed(&h, &mut now), "x");
        // Nothing of that is kept, and what is there is not written again.
        quit(now, h);
        assert_eq!(on.folder.text().as_deref(), text);
    }
    // Another desk has something: that is where it was opened, and this one is empty.
    let desks = [desk_of(&["{}".into()], 1), desk_of(&[tab_at("/a", 0)], 1)].join(",");
    let text = format!(r#"{{"version":1,"front":0,"desks":[{desks}]}}"#);
    std::fs::write(on.folder.0.join(FILE), text).unwrap();
    let (mut now, h) = on.start(test);
    assert!(h.update(&mut now, |w, _| w.composer_open()));
    assert_eq!(on.asked(), [""; 0]);
    quit(now, h);
}

#[gpui_kit::test]
async fn what_changed_is_written_two_seconds_after_the_first_change(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("two-seconds"));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    pass(cx, WRITE_AFTER * 10);
    assert_eq!(on.folder.says(), None, "nothing changed");

    on.has_long("/read");
    h.update(cx, |w, cx| w.submit(&format!("{SITE}/read"), cx));
    drawn(&h, cx);
    let part = WRITE_AFTER / 4;
    // It is scrolled on and on: the file is written all the same, with what is there by then.
    let step = |h: &Harness, cx: &mut TestAppContext| {
        let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
        view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(200), cx));
        drawn(h, cx);
        view.read_with(cx, |d, _| d.flow().anchor())
    };
    for n in 1..=3 {
        pass(cx, part);
        step(&h, cx);
        assert_eq!(on.folder.text(), None, "{n}");
    }
    pass(cx, part - Duration::from_millis(1));
    let was = step(&h, cx);
    assert_eq!(on.folder.text(), None);
    pass(cx, Duration::from_millis(1));
    assert_eq!(kept_place(&on, 0, 0), Some(was));
    // What changed since is a change of its own.
    let mut last = was;
    for _ in 0..3 {
        last = step(&h, cx);
        pass(cx, part);
        assert_eq!(kept_place(&on, 0, 0), Some(was));
    }
    pass(cx, part);
    assert_eq!(kept_place(&on, 0, 0), Some(last));
    assert_ne!(last, was);
    // What no frame showed by then is among it.
    step(&h, cx);
    let tab = active(&h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    pass(cx, part);
    let unseen = h.update(cx, |_, cx| {
        view.update(cx, |d, _| {
            d.flow_mut().scroll_by(Lu::whole_px(700));
            d.flow().anchor()
        })
    });
    pass(cx, part * 3);
    assert_eq!(kept_place(&on, 0, 0), Some(unseen));

    // Nothing changes: nothing is written, though the file is another one now.
    std::fs::write(on.folder.0.join(FILE), "touched").unwrap();
    drawn(&h, cx);
    pass(cx, WRITE_AFTER * 10);
    assert_eq!(on.folder.text().as_deref(), Some("touched"));
    // The browser quits: that is written again, for the file is not the one it wrote.
    quit(now, h);
    assert_eq!(kept_place(&on, 0, 0), Some(unseen));
}

/// To begin with what is left changes nothing of it: not the file, however it was written.
#[gpui_kit::test]
async fn a_window_that_only_begins_leaves_the_file_as_it_is(test: &mut TestAppContext) {
    let left = one_desk(&[tab_at("/a", 12), tab_at("/b", 3)], 1).replace(',', ", ");
    let on = Computer::new(Folder::new("begins").with(&left));
    let (mut now, h) = on.start(test);
    drawn(&h, &mut now);
    pass(&mut now, WRITE_AFTER * 10);
    quit(now, h);
    assert_eq!(on.folder.text(), Some(left));
}

#[gpui_kit::test]
async fn what_no_frame_showed_is_written_when_the_browser_ends(test: &mut TestAppContext) {
    for by_window in [false, true] {
        let on = Computer::new(Folder::new(&format!("ends-{by_window}")));
        on.has_long("/read");
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        leave_composer(&h, cx);
        let tab = visit(&h, cx, "/read").await;
        pass(cx, WRITE_AFTER);
        let was = on.folder.text();
        assert!(was.is_some());
        stage(&h, cx, StageMove::Open { beside: None });
        // Nothing asks for a frame for this.
        let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
        let place = view.update(cx, |d, _| {
            d.flow_mut().scroll_by(Lu::whole_px(3000));
            d.flow().anchor()
        });
        assert_eq!(on.folder.text(), was);
        if by_window {
            assert!(close(&h, cx));
            // It looked at itself for the last time: the browser quits for that, and it is not there then.
            assert!(is_gone(h, cx));
            now.quit();
            now.run_until_parked();
        } else {
            drop(view);
            quit(now, h);
        }
        assert_eq!(on.folder.says().unwrap().desks[0].tabs.len(), 2);
        assert_eq!(kept_place(&on, 0, 0), Some(place), "{by_window}");
    }
}

/// What the window drew last is of the page before.
#[gpui_kit::test]
async fn a_page_has_no_place_that_is_of_another_one(test: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};
    let on = Computer::new(Folder::new("another"));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    let read = async |h: &Harness, cx: &mut TestAppContext| {
        on.has_long("/read");
        let tab = visit(h, cx, "/read").await;
        let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
        view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(3000), cx));
        drawn(h, cx);
    };
    // A scene, which is scrolled nowhere, in the place of a document.
    read(&h, cx).await;
    let camera = Camera3d::perspective(45.0).orbit(OrbitControls::default());
    let scene = PageData::Scene(Box::new(Scene3dDesc::new(camera)));
    let scene = scripted::data_page("/scene", &scene);
    on.answers("/scene", scripted::Answer::frames(&scene));
    visit(&h, cx, "/scene").await;
    pass(cx, WRITE_AFTER);
    assert_eq!(kept_place(&on, 0, 0), None);
    // A page of another site, which came while the tab was in the bar: nothing of that load was drawn.
    stage(&h, cx, StageMove::OpenGroup(1));
    read(&h, cx).await;
    let tab = active(&h, cx);
    pass(cx, WRITE_AFTER);
    assert!(kept_place(&on, 0, 1).unwrap().block > 40);
    let there = "http://localhost:4001/there";
    let (page, body) = scripted::Answer::fed();
    on.server.answer_url(there, page);
    h.update(cx, |w, cx| {
        w.submit(there, cx);
        w.apply_stage(StageMove::DockToBar(tab), cx).unwrap();
    });
    settle(&h, cx);
    body.push(&long_document("/there"));
    body.close();
    settle(&h, cx);
    h.update(cx, |w, _| {
        let state = w.tabs().tab(tab).unwrap().load_state();
        assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
    });
    quit(now, h);
    assert_eq!(kept_place(&on, 0, 1), None);
    let said = on.folder.text().unwrap();
    assert!(said.contains(there), "{said}");
}

#[gpui_kit::test]
async fn a_tab_that_waits_goes_where_a_command_has_it_go(test: &mut TestAppContext) {
    let pages = ["/before", "/here"]
        .map(|path| format!(r#"{{"address":"{SITE}{path}","block":40,"offset":320}}"#));
    let tab = format!(r#"{{"at":1,"pages":[{}]}}"#, pages.join(","));
    for (what, action, to) in [
        (
            "reload",
            Box::new(Reload) as Box<dyn gpui_kit::Action>,
            "/here",
        ),
        ("back", Box::new(Back), "/before"),
    ] {
        // Nothing is on the stage: the active tab is in the bar, and another one beside it.
        let left = one_desk(&[tab.clone(), tab_at("/other", 0)], 0);
        let on = Computer::new(Folder::new(what).with(&left));
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let [waits, _] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        assert!(self::waits(&h, cx, waits) && !desks(&h, cx).is_on_screen(waits));
        assert!(!h.update(cx, |w, _| w.composer_open()));
        on.has_long(to);
        act(&h, cx, action);
        comes(&h, cx, waits).await;
        assert!(desks(&h, cx).is_on_screen(waits));
        assert_eq!(on.asked(), [to], "{what}");
        assert_eq!(place_of(&h, cx, waits), at(40, 5), "{what}");
        quit(now, h);
    }
}

/// The computer is not on the network yet when the browser starts.
#[gpui_kit::test]
async fn a_page_that_did_not_come_is_where_it_was_left_once_it_does(test: &mut TestAppContext) {
    let left = one_desk(&[tab_at("/read", 40)], 1);
    let on = Computer::new(Folder::new("offline").with(&left));
    for times in 0..2 {
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let [tab] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        h.until(cx, "the failure", |w, _| {
            matches!(w.active().load_state(), LoadState::Failed { .. })
        })
        .await;
        assert!(on.asked().contains(&"/read".to_owned()));
        if times == 1 {
            on.has_long("/read");
            drawn(&h, cx);
            h.frame(cx, |w, cx| w.click("page-retry", cx));
            comes(&h, cx, tab).await;
            assert_eq!(place_of(&h, cx, tab), at(40, 5));
        }
        quit(now, h);
        let mut said = from_text(left.as_bytes()).unwrap();
        if times == 1 {
            // It came, and says what it is called.
            let Holds::Page { title, .. } = &mut said.desks[0].tabs[0].holds else {
                panic!()
            };
            *title = Some("Long".to_owned());
        }
        let kept = on.folder.says().expect("the file");
        assert_eq!(kept.desks[0], said.desks[0], "nothing of it is lost");
    }
}

#[gpui_kit::test]
async fn a_tab_that_is_closed_while_it_waits_is_had_again(test: &mut TestAppContext) {
    let waits = with_title(tab_at("/waits", 40), "Tides of the week");
    let left = one_desk(&[tab_at("/front", 0), waits], 1);
    let on = Computer::new(Folder::new("closed").with(&left));
    on.has_long("/front");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [_, waits] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    let title = || Some("Tides of the week".to_owned());
    assert_eq!(titled(&h, cx, waits), title().unwrap());
    stage(&h, cx, StageMove::Close(waits));
    pass(cx, WRITE_AFTER);
    assert_eq!(on.folder.says().unwrap().len(), 1);
    assert_eq!(on.asked(), ["/front"]);
    // Its site does not answer: it is called as it was, also in the file.
    h.press(cx, "secondary-shift-t", 1);
    settle(&h, cx);
    let back = active(&h, cx);
    let state = h.update(cx, |w, _| w.active().load_state());
    assert!(matches!(state, LoadState::Failed { .. }), "{state:?}");
    assert_eq!(on.asked(), ["/waits"]);
    assert_eq!(titled(&h, cx, back), title().unwrap());
    pass(cx, WRITE_AFTER);
    let kept = |on: &Computer| {
        let said = on.folder.says().unwrap();
        let titles = said.tabs().map(|tab| match &tab.holds {
            Holds::Page { title, .. } => title.clone(),
            _ => None,
        });
        titles.collect::<Vec<_>>()
    };
    assert!(kept(&on).contains(&title()), "{:?}", kept(&on));
    // It comes, and calls itself something else.
    on.has_long("/waits");
    h.frame(cx, |w, cx| w.click("page-retry", cx));
    comes(&h, cx, back).await;
    assert_eq!(on.asked(), ["/waits"]);
    assert_eq!(place_of(&h, cx, back), at(40, 5));
    quit(now, h);
    assert_eq!(
        kept(&on),
        [Some("Long".to_owned()), Some("Long".to_owned())]
    );
}

/// A search is a service: it is asked for what the user asks it for, and not because the browser starts.
#[gpui_kit::test]
async fn a_search_is_not_asked_again_by_a_start(test: &mut TestAppContext) {
    let search = |name: &str| match name {
        vars::SEARCH_URL => Some(format!("{SITE}/find?q={{q}}")),
        _ => None,
    };
    let results = |title: &str| with_title(tab_at("/find?q=tide", 40), title);
    // The results for a passage of the first tab, of a search that is not there any more.
    let gone = tab_at("/gone?of=tide", 7).replace(r#""offset""#, r#""text_of":[0],"offset""#);
    let [found, docked] = ["Tides, found", "Tides, once more"].map(results);
    let left = one_desk(&[tab_at("/read", 0), found, gone, docked], 3);
    let on = Computer {
        services: ProviderRegistry::configured(&search).unwrap(),
        // It shows one square, and then all of them.
        size: (440., 700.),
        ..Computer::new(Folder::new("search").with(&left))
    };
    on.has_long("/read");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, results, gone, docked] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    resize(&h, cx, 1400., 900.);
    settle(&h, cx);
    pass(cx, WRITE_AFTER * 10);
    assert_eq!(on.asked(), ["/read"]);
    for tab in [results, gone] {
        assert!(waits(&h, cx, tab) && desks(&h, cx).is_on_screen(tab));
    }
    assert_eq!(titled(&h, cx, results), "Tides, found");
    // What a tab is called has its address to be read, also before its page is there.
    let tip = super::tips::rests_on(&h, cx, Tip::Pill(results));
    let address = tip.address.expect("where it is");
    assert_eq!((&*tip.says, &*address[1]), ("Tides, found", "/find?q=tide"));
    // It says so, and the user loads it, where they left it. The second click of a double click is no press.
    let says = "This search was not repeated. localhost:4000 is asked again when you load it.";
    assert_eq!(label(&h, cx, results, "page-error").as_deref(), Some(says));
    assert_eq!(
        label(&h, cx, results, "page-retry").as_deref(),
        Some("Load")
    );
    on.has_long("/find?q=tide");
    click_row(&h, cx, results, "page-retry");
    comes(&h, cx, results).await;
    assert_eq!(on.asked(), ["/find?q=tide"]);
    assert_eq!(place_of(&h, cx, results), at(40, 5));
    // One that the user brings there loads as any other.
    on.has_long("/find?q=tide");
    click_on(&h, cx, ("pill", docked));
    comes(&h, cx, docked).await;
    assert_eq!(on.asked(), ["/find?q=tide"]);
    // The other one is as it was left, however often the browser starts.
    quit(now, h);
    let kept = on.folder.text().unwrap();
    assert!(kept.contains("/gone?of=tide") && kept.contains(r#""text_of":[0]"#));
}

/// It is asked when the user asks to see that very tab, and not when it only comes back with its desk or its
/// stage, or for a tab that went.
#[gpui_kit::test]
async fn a_search_waits_until_the_user_asks_for_it(test: &mut TestAppContext) {
    let search = |name: &str| match name {
        vars::SEARCH_URL => Some(format!("{SITE}/find?q={{q}}")),
        _ => None,
    };
    // An article that the results for a passage of the first tab led on to, and a search whose site has its
    // results elsewhere.
    let article = tab_at("/article", 7).replace(r#""offset""#, r#""led_from":[0],"offset""#);
    let landed = tab_at("/landed", 7).replace(r#""offset""#, r#""search":"asked","offset""#);
    let tabs = [
        tab_at("/read", 0),
        tab_at("/find?q=tide", 0),
        article,
        landed,
    ];
    let left = one_desk(&tabs, 3);
    let on = Computer {
        services: ProviderRegistry::configured(&search).unwrap(),
        ..Computer::new(Folder::new("asks").with(&left))
    };
    on.has_long("/read");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, results, article, landed] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    assert_eq!(on.asked(), ["/read"]);
    let says = |cx: &mut TestAppContext, tab| label(&h, cx, tab, "page-error").unwrap();
    assert!(says(cx, results).starts_with("This search was not repeated. "));
    let of_article = "This page was not loaded. A search led to it. localhost:4000 is asked for it when \
                      you load it.";
    assert_eq!(says(cx, article), of_article);
    // Its header has a badge as any other, and what opens with that does not say that it was asked for.
    push(&h, cx, results, "engine-badge");
    let about = "No page yet\nIt was open before, and is loaded when you ask for it.";
    assert_eq!(super::bar::about(&h, cx).0, about);
    h.press(cx, "escape", 1);

    // To another desk and back, one alone and then all of them, and the page beside them closed.
    for mv in [
        StageMove::SwitchDesk(1),
        StageMove::SwitchDesk(0),
        StageMove::Solo(read),
        StageMove::Spread,
        StageMove::Resized(500.),
        StageMove::Resized(1400.),
        StageMove::Close(read),
    ] {
        stage(&h, cx, mv);
        settle(&h, cx);
    }
    assert!(desks(&h, cx).is_on_screen(results) && desks(&h, cx).is_on_screen(article));
    // With the last square goes what was on the stage, and the next in the bar has it.
    on.has_long("/landed");
    stage(&h, cx, StageMove::Solo(landed));
    comes(&h, cx, landed).await;
    assert_eq!(on.asked(), ["/landed"], "that one the user asked for");
    stage(&h, cx, StageMove::Close(landed));
    settle(&h, cx);
    assert_eq!(on.asked(), [""; 0]);
    for tab in [results, article] {
        assert!(waits(&h, cx, tab));
    }
    // One that is asked for is loaded, by whatever that is.
    stage(&h, cx, StageMove::DockToBar(results));
    on.has_long("/find?q=tide");
    let drop = StageMove::PullToStage {
        tab: results,
        drop: None,
        ratio: None,
    };
    stage(&h, cx, drop);
    comes(&h, cx, results).await;
    assert_eq!(on.asked(), ["/find?q=tide"]);
    quit(now, h);
}

/// What the user searched for is not asked again by a start, though the site led to another address with it.
#[gpui_kit::test]
async fn a_search_that_led_elsewhere_waits_too(test: &mut TestAppContext) {
    let search = |name: &str| match name {
        vars::SEARCH_URL => Some(format!("{SITE}/find?q={{q}}")),
        _ => None,
    };
    let on = Computer {
        services: ProviderRegistry::configured(&search).unwrap(),
        ..Computer::new(Folder::new("led"))
    };
    let there = "http://localhost:4001/landed?for=tide";
    let moved = scripted::Answer::full(302, "text/plain", b"");
    on.answers("/find?q=tide", moved.header("location", there));
    let page = scripted::Answer::frames(&long_document("/landed?for=tide"));
    on.server.answer_url(there, page);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    h.update(cx, |w, cx| w.submit(&format!("{SITE}/find?q=tide"), cx));
    let tab = active(&h, cx);
    comes(&h, cx, tab).await;
    h.until(cx, "the address it led to", |w, _| {
        w.active()
            .address()
            .is_some_and(|at| at.path == "/landed?for=tide")
    })
    .await;
    let asked = || std::mem::take(&mut *on.server.requests.borrow_mut()).len();
    assert_eq!(asked(), 2);
    quit(now, h);

    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let tab = active(&h, cx);
    assert!(waits(&h, cx, tab) && desks(&h, cx).is_on_screen(tab));
    assert_eq!(asked(), 0);
    quit(now, h);
}

/// What says below a conversation which squares go with a question calls them as the bar does.
#[gpui_kit::test]
async fn a_page_that_does_not_come_is_called_the_same_below_a_conversation(
    test: &mut TestAppContext,
) {
    let service = Service::start();
    let talk = r#"{"service":"local","question":"Why?"}"#.to_owned();
    let left = one_desk(
        &[
            talk,
            with_title(tab_at("/far/away", 0), "Tides of the week"),
        ],
        2,
    );
    let on = Computer::asking(Folder::new("called").with(&left), &service);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [talk, page] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    settle(&h, cx);
    assert_eq!(titled(&h, cx, page), "Tides of the week");
    let chips = h.update(cx, |w, _| w.tabs().chips(talk, &[]));
    let chip = (chips[0].title.as_str(), chips[0].host.as_deref());
    assert_eq!(chip, ("Tides of the week", Some("localhost:4000")));
    quit(now, h);
}

#[gpui_kit::test]
async fn find_searches_a_tab_as_it_comes(test: &mut TestAppContext) {
    let left = one_desk(&[tab_at("/front", 0), tab_at("/waits", 40)], 1);
    let on = Computer::new(Folder::new("find").with(&left));
    on.has_long("/front");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [front, waits] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, front).await;
    h.press(cx, "secondary-f", 1);
    h.types(cx, "number 41.");
    pass(cx, TYPING_RESTS);
    drawn(&h, cx);
    let found = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let found = h.update(cx, |w, _| w.tabs().found_in(tab));
        found.map(|found| found.matches)
    };
    assert_eq!(
        (found(&h, cx, front), found(&h, cx, waits)),
        (Some(1), None)
    );
    let (answer, body) = scripted::Answer::fed();
    on.answers("/waits", answer);
    stage(&h, cx, StageMove::Spread);
    assert!(super::gestures::finds(&h, cx) && desks(&h, cx).is_on_screen(waits));
    assert_eq!(found(&h, cx, front), Some(1));
    body.push(&long_document("/waits"));
    body.close();
    comes(&h, cx, waits).await;
    settle(&h, cx);
    assert_eq!(found(&h, cx, waits), Some(1));
    // It is read where it was, and the keyboard is in the row of find still.
    assert_eq!(place_of(&h, cx, waits), at(40, 5));
    assert_eq!(super::find::query(&h, cx).as_deref(), Some("number 41."));
    quit(now, h);
}

#[gpui_kit::test]
async fn a_locked_tab_is_locked_before_anything_of_it_loads(test: &mut TestAppContext) {
    let locked = tab_at("/links", 0).replacen('{', r#"{"locked":true,"#, 1);
    let left = one_desk(&[locked, tab_at("/other", 0)], 2);
    let on = Computer::new(Folder::new("locked").with(&left));
    let (answer, body) = scripted::Answer::fed();
    on.answers("/links", answer);
    on.has_long("/other");
    let (mut now, h) = on.start(test);
    let cx = &mut now;
    let [locked, other] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    assert!(desks(&h, cx).is_locked(locked) && !desks(&h, cx).is_locked(other));
    settle(&h, cx);
    let on_pill = h.frame(cx, |w, _| {
        let pill = w.within(("pill", locked));
        pill.try_find("pill-lock").is_some()
    });
    assert!(on_pill && label(&h, cx, locked, "lock").unwrap().starts_with("Unlock"));
    // What a link in it opens beside it is locked too, before it loads.
    body.push(&fixture::page_stream("/links", CapabilityMask::EMPTY));
    body.close();
    on.has_page("/never", CapabilityMask::EMPTY);
    comes(&h, cx, locked).await;
    on.asked();
    let (answer, _body) = scripted::Answer::fed();
    on.answers("/b", answer);
    let at = place(&h, cx, locked, "next").center();
    mouse(&h, cx, at, MouseButton::Middle, true);
    mouse(&h, cx, at, MouseButton::Middle, false);
    settle(&h, cx);
    let opened = all_tabs(&h, cx);
    let opened = opened
        .into_iter()
        .find(|tab| ![locked, other].contains(tab));
    let opened = opened.expect("a tab for the link");
    assert!(desks(&h, cx).is_locked(opened));
    assert!(on.asked().contains(&"/b".to_owned()));
    let was = stage_of(&h, cx);
    quit(now, h);
    let (mut now, h) = on.start(test);
    assert_eq!(stage_of(&h, &mut now), was);
    quit(now, h);
}

#[gpui_kit::test]
async fn several_pages_come_at_once_and_one_asks_in_its_square(test: &mut TestAppContext) {
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    let left = one_desk(&["/tall", "/clipboard", "/draft"].map(|p| tab_at(p, 0)), 3);
    let on = Computer {
        size: (1600., 900.),
        ..Computer::new(Folder::new("several").with(&left))
    };
    on.has_page("/tall", CapabilityMask::EMPTY);
    on.has_page("/clipboard", clipboard);
    on.has_page("/draft", CapabilityMask::EMPTY);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let tabs = all_tabs(&h, cx);
    for tab in &tabs {
        comes(&h, cx, *tab).await;
    }
    let mut asked = on.asked();
    asked.sort();
    assert_eq!(asked, ["/clipboard", "/draft", "/tall"]);
    for (tab, asks) in tabs
        .iter()
        .zip([None, Some("wants to read your clipboard"), None])
    {
        let prompt = label(&h, cx, *tab, "prompt");
        match asks {
            Some(asks) => assert!(prompt.unwrap().ends_with(asks)),
            None => assert_eq!(prompt, None),
        }
    }
    // The first is the active one, and what the other asks for did not take the keyboard from it.
    assert_eq!(active(&h, cx), tabs[0]);
    quit(now, h);
}

#[gpui_kit::test]
async fn an_html_page_waits_with_its_title_and_comes_where_it_was(test: &mut TestAppContext) {
    let html = format!(
        r#"{{"title":"Tides of the week","at":0,"pages":[{{"address":"{SITE}/html","x":0.0,"y":812.5}}]}}"#
    );
    let left = one_desk(&[tab_at("/front", 0), html], 1);
    let on = Computer::new(Folder::new("html").with(&left));
    on.has_long("/front");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [_, html] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    assert_eq!(titled(&h, cx, html), "Tides of the week");
    assert!(on.views.surfaces().is_empty());
    on.has_html("/html");
    stage(&h, cx, StageMove::Spread);
    h.until(cx, "the web view", |w, _| {
        matches!(w.tabs().tab(html).unwrap().slot(), Slot::Web(_))
    })
    .await;
    settle(&h, cx);
    let view = on.views.last().unwrap();
    assert_eq!(view.config().scroll, Scroll { x: 0., y: 812.5 });
    view.run_pending();
    settle(&h, cx);
    assert!(view.is_visible());
    // What it calls itself now, and where it is read, is what the next one has.
    view.set_title("Tides of today");
    view.scroll_to(Scroll { x: 0., y: 40. });
    settle(&h, cx);
    assert_eq!(titled(&h, cx, html), "Tides of today");
    pass(cx, WRITE_AFTER);
    let text = on.folder.text().unwrap();
    assert!(
        text.contains(r#""title":"Tides of today""#) && text.contains(r#""y":40.0"#),
        "{text}"
    );
    // A title that a page changes by itself, over and over, has the file written far less often.
    let part = Duration::from_secs(1);
    let mut ticks = 0;
    let mut tick = |cx: &mut TestAppContext| {
        ticks += 1;
        view.set_title(&format!("Tides {ticks}"));
        settle(&h, cx);
        pass(cx, part);
    };
    while on.folder.text().as_ref() == Some(&text) {
        tick(cx);
    }
    let written = on.folder.text().unwrap();
    assert!(written.contains(r#""title":"Tides 15""#), "{written}");
    // With something else that is new it is written as soon as that is.
    tick(cx);
    view.scroll_to(Scroll { x: 0., y: 60. });
    tick(cx);
    assert_eq!(on.folder.text().as_ref(), Some(&written));
    tick(cx);
    let written = on.folder.text().unwrap();
    assert!(written.contains(r#""title":"Tides 18""#) && written.contains(r#""y":60.0"#));
    view.scroll_to(Scroll { x: 0., y: 40. });
    view.set_title("Tides of today");
    settle(&h, cx);
    stage(&h, cx, StageMove::Solo(html));
    quit(now, h);
    // It is on screen at once in the next one, under nothing.
    on.has_html("/html");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    h.until(cx, "the web view", |w, _| {
        matches!(w.active().slot(), Slot::Web(_))
    })
    .await;
    settle(&h, cx);
    let view = on.views.last().unwrap();
    view.run_pending();
    settle(&h, cx);
    assert!(view.is_visible());
    assert_eq!(on.views.surfaces().len(), 2);
    quit(now, h);
}

#[gpui_kit::test]
async fn a_conversation_has_its_question_and_asks_nobody_before_enter(test: &mut TestAppContext) {
    let service = Service::start();
    // What was asked on two lines, with a square beside it whose text went along.
    let talk = r#"{"service":"local","question":"When is\nhigh tide?"}"#.to_owned();
    let left = one_desk(&[talk, tab_at("/read", 0)], 2);
    let on = Computer::asking(Folder::new("talk").with(&left), &service);
    on.has_long("/read");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [talk, read] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    assert_eq!(titled(&h, cx, talk), "When is high tide?");
    let field = question_field(&h, cx);
    // The field has room for its lines.
    let question = "When is\nhigh tide?";
    let end = question.len();
    assert_eq!(
        in_field(&h, cx, &field),
        (question.to_owned(), None, end..end)
    );
    assert_eq!(said(&h, cx, talk), "");
    pass(cx, WRITE_AFTER);
    drawn(&h, cx);
    assert_eq!(service.asked().len(), 0);
    // It is typed for: the footer says who gets it.
    let goes = label(&h, cx, talk, "question-goes").expect("the line of what goes");
    assert!(goes.contains("Local"), "{goes}");

    let answer = service.answers(200);
    ask(&h, cx, " And low tide?");
    answer.send(&crate::service::chat("At noon."));
    shows(&h, cx, talk, "At noon.").await;
    let asked = service.asked();
    assert_eq!(asked.len(), 1);
    let body = asked[0].body.to_string();
    assert!(
        body.contains(r"When is\nhigh tide? And low tide?"),
        "{body}"
    );
    let field = question_field(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "", "it was taken");
    h.update(cx, |w, _| {
        assert_eq!(conversation(w, talk).earlier_question(), None);
    });
    pass(cx, WRITE_AFTER);
    let text = on.folder.text().unwrap();
    assert!(
        text.contains(r"When is\nhigh tide? And low tide?") && !text.contains("noon"),
        "{text}"
    );
    quit(now, h);

    // In a tab in the bar as well, whose field nobody saw yet.
    let left = r#"{"service":"local","question":"Why?"}"#.to_owned();
    let left = one_desk(&[tab_at("/read", 0), left], 1);
    std::fs::write(on.folder.0.join(FILE), left).unwrap();
    on.has_long("/read");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [_, talk] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    click_on(&h, cx, ("pill", talk));
    let field = question_field(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "Why?");
    // What the user makes of it is not what is kept, before it is asked.
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);
    pass(cx, WRITE_AFTER);
    quit(now, h);
    assert!(on.folder.text().unwrap().contains(r#""question":"Why?""#));
    assert_eq!(service.asked().len(), 1);
}

/// Whatever a file says was asked: the user reads what is sent.
#[gpui_kit::test]
async fn the_field_shows_what_would_be_asked_with_the_caret_in_sight(test: &mut TestAppContext) {
    let service = Service::start();
    let talk = |question: &str| format!(r#"{{"service":"local","question":"{question}"}}"#);
    // One that turns its words round, and one that is longer than its field.
    // And after a lone return a field would not show what is sent.
    let turned = r"Is it safe to \u202eton\u202c open\nthis file?\rAnd that one?";
    let long = "Where is it that the parcel went? ".repeat(20);
    let left = one_desk(&[talk(turned), talk(&long)], 2);
    let on = Computer::asking(Folder::new("shown").with(&left), &service);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [turned, long] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    let field = question_field(&h, cx);
    let shown = "Is it safe to ton open\nthis file?\nAnd that one?";
    assert_eq!(in_field(&h, cx, &field).0, shown);
    let answer = service.answers(200);
    h.press(cx, "enter", 1);
    answer.send(&crate::service::chat("Yes."));
    shows(&h, cx, turned, "Yes.").await;
    let asked = service.asked().pop().expect("it was asked").body;
    assert_eq!(asked["messages"][0]["content"], shown);

    stage(&h, cx, StageMove::Focus(long));
    assert!(sees_the_caret(&h, cx));
    quit(now, h);
}

#[gpui_kit::test]
async fn a_file_that_cannot_be_written_changes_nothing_for_the_window(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("refused"));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    // What was its folder is a file.
    std::fs::remove_dir_all(&on.folder.0).unwrap();
    std::fs::write(&on.folder.0, "").unwrap();
    on.has_long("/a");
    let tab = visit(&h, cx, "/a").await;
    pass(cx, WRITE_AFTER);
    // The next change tries again, as soon as another one would.
    std::fs::remove_file(&on.folder.0).unwrap();
    stage(&h, cx, StageMove::ToggleLock(tab));
    pass(cx, WRITE_AFTER);
    assert_eq!(on.folder.says().unwrap().len(), 1);
    quit(now, h);
}

/// The disk was full for a while, and the user leaves the window as it is.
#[gpui_kit::test]
async fn what_could_not_be_written_is_tried_again_by_itself(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("again"));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    on.has_long("/a");
    visit(&h, cx, "/a").await;
    std::fs::remove_dir_all(&on.folder.0).unwrap();
    std::fs::write(&on.folder.0, "").unwrap();
    pass(cx, WRITE_AFTER);
    // More than once, if it must.
    pass(cx, WRITE_LATER_AFTER);
    pass(cx, WRITE_LATER_AFTER - Duration::from_millis(1));
    std::fs::remove_file(&on.folder.0).unwrap();
    std::fs::create_dir(&on.folder.0).unwrap();
    cx.run_until_parked();
    assert_eq!(on.folder.text(), None, "not all the time");
    pass(cx, Duration::from_millis(1));
    assert_eq!(on.folder.says().expect("it is written").len(), 1);
    // That was it.
    on.folder.write("touched");
    pass(cx, WRITE_LATER_AFTER * 10);
    assert_eq!(on.folder.text().as_deref(), Some("touched"));
    quit(now, h);
}

/// What it says below the question is of the disk as it is then, also for what changed a moment ago.
#[gpui_kit::test]
async fn what_is_open_is_written_as_the_question_comes_up(test: &mut TestAppContext) {
    let left = one_desk(&[tab_at("/a", 0), tab_at("/b", 0)], 1);
    let on = Computer::new(Folder::new("asks").with(&left));
    on.has_long("/a");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [a, b] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, a).await;
    let blocks = |is_blocked: bool| {
        let _ = std::fs::remove_dir_all(&on.folder.0);
        let _ = std::fs::remove_file(&on.folder.0);
        match is_blocked {
            true => std::fs::write(&on.folder.0, "").unwrap(),
            false => std::fs::create_dir(&on.folder.0).unwrap(),
        }
    };
    let says = |h: &Harness, cx: &mut TestAppContext| {
        // As the window has it, with no other reason for a frame.
        cx.run_until_parked();
        let there = cx.update_window(h.window, |_, w, _| {
            w.find("quit").description().map(str::to_owned)
        });
        there.unwrap().expect("it says something")
    };
    let is_locked = |on: &Computer, tab: usize| on.folder.says().unwrap().desks[0].tabs[tab].locked;
    const AGAIN: &str = "They open again the next time you start rweb.";
    const FAILING: &str = "They may not open again: what is open could not be saved.";

    // No time passes in all of this. By its command, and with the window.
    blocks(false);
    stage(&h, cx, StageMove::ToggleLock(a));
    assert_eq!(on.folder.text(), None);
    h.press(cx, "secondary-q", 1);
    assert_eq!(says(&h, cx), AGAIN);
    assert!(is_locked(&on, 0) && !is_locked(&on, 1));
    h.press(cx, "escape", 1);
    blocks(true);
    stage(&h, cx, StageMove::ToggleLock(b));
    assert!(!close(&h, cx));
    assert_eq!(says(&h, cx), FAILING);
    h.press(cx, "escape", 1);
    // There is room again, and the user asks again.
    blocks(false);
    h.press(cx, "secondary-q", 1);
    assert_eq!(says(&h, cx), AGAIN);
    assert!(is_locked(&on, 0) && is_locked(&on, 1));
    // While it asks, what changes is written as it always is.
    stage(&h, cx, StageMove::ToggleLock(b));
    h.press(cx, "secondary-q", 1);
    pass(cx, WRITE_AFTER);
    assert!(!is_locked(&on, 1));
    quit(now, h);
}

#[gpui_kit::test]
async fn the_question_says_whether_the_tabs_open_again(test: &mut TestAppContext) {
    const AGAIN: &str = "They open again the next time you start rweb.";
    let service = Service::start();
    let left = one_desk(&[tab_at("/read", 40), tab_at("/waits", 7)], 1);
    let on = Computer::asking(Folder::new("question").with(&left), &service);
    // Its page is on its way while it is asked, and comes.
    let (answer, body) = scripted::Answer::fed();
    on.answers("/read", answer);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, waits] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    let says = |h: &Harness, cx: &mut TestAppContext| afterwards(h, cx).expect("it is asked");
    h.press(cx, "secondary-q", 1);
    let question = "Quit and close 2 tabs?";
    assert_eq!(
        asked(&h, cx).as_deref(),
        Some(question),
        "one that waits is one"
    );
    assert_eq!(says(&h, cx), AGAIN);
    body.push(&long_document("/read"));
    body.close();
    comes(&h, cx, read).await;
    assert_eq!(
        (asked(&h, cx).as_deref(), says(&h, cx).as_str()),
        (Some(question), AGAIN)
    );
    assert_eq!(place_of(&h, cx, read), at(40, 5));
    h.press(cx, "escape", 1);

    // A conversation, with an answer.
    let answer = service.answers(200);
    launch(&h, cx, "Why?", &[ProviderId::Local]);
    answer.send(&crate::service::chat("At noon."));
    let talk = active(&h, cx);
    shows(&h, cx, talk, "At noon.").await;
    h.press(cx, "secondary-q", 1);
    assert_eq!(
        says(&h, cx),
        format!("{AGAIN} 1 conversation loses its answers.")
    );
    // Then it is told of the page beside it. When that is locked nothing of it is kept.
    h.press(cx, "escape", 1);
    let answer = service.answers(200);
    ask(&h, cx, "And now?");
    answer.send(&crate::service::chat("Later."));
    shows(&h, cx, talk, "Later.").await;
    h.press(cx, "secondary-q", 1);
    assert_eq!(
        says(&h, cx),
        format!("{AGAIN} 1 conversation loses its answers.")
    );
    stage(&h, cx, StageMove::ToggleLock(read));
    assert_eq!(
        says(&h, cx),
        "Only 2 of them open again the next time you start rweb. 1 conversation is closed for good: it was \
         told of a locked tab."
    );
    stage(&h, cx, StageMove::ToggleLock(read));

    // It cannot be written any more, which is found while the question is there.
    std::fs::remove_dir_all(&on.folder.0).unwrap();
    std::fs::write(&on.folder.0, "").unwrap();
    pass(cx, WRITE_AFTER);
    let failing = "They may not open again: what is open could not be saved.";
    // By itself, with no other reason for a frame.
    let there = cx.update_window(h.window, |_, w, _| {
        w.find("quit").description().map(str::to_owned)
    });
    assert_eq!(there.unwrap().as_deref(), Some(failing));
    // And written again.
    std::fs::remove_file(&on.folder.0).unwrap();
    stage(&h, cx, StageMove::Close(talk));
    assert_eq!(says(&h, cx), failing, "not yet");
    pass(cx, WRITE_AFTER);
    assert_eq!(says(&h, cx), AGAIN);
    // By the tabs there are now.
    stage(&h, cx, StageMove::Close(waits));
    assert_eq!(says(&h, cx), "It opens again the next time you start rweb.");
    stage(&h, cx, StageMove::Close(read));
    assert_eq!(asked(&h, cx).as_deref(), Some("Quit rweb?"));
    assert_eq!(afterwards(&h, cx), None);
    quit(now, h);
}

/// The smallest a window can be. Its bar is at the top there, whatever edge the user has for it.
#[gpui_kit::test]
fn the_question_has_room_in_the_smallest_window(test: &mut TestAppContext) {
    let tabs = ["/a", "/b", "/c"].map(|path| tab_at(path, 0));
    let on = Computer {
        size: (440., 300.),
        ..Computer::new(Folder::new("small").with(&one_desk(&tabs, 1)))
    };
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    h.press(cx, "secondary-q", 1);
    drawn(&h, cx);
    let all = Bounds::new(Point::default(), size(px(440.), px(300.)));
    let ids = ["quit", "quit-after", "quit-cancel", "quit-now"];
    let [panel, after, cancel, leave] = ids.map(|id| h.frame(cx, |w, _| w.find(id).bounds()));
    assert!(all.contains(&panel.origin) && all.contains(&panel.bottom_right()));
    for part in [after, cancel, leave] {
        assert!(panel.contains(&part.origin) && panel.contains(&part.bottom_right()));
    }
    assert!(after.bottom() < cancel.top());
    quit(now, h);
}
