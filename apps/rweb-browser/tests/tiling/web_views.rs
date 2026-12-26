//! HTML pages in several squares: where their web views are, and which one a key is for.

use rweb_browser::tab::Slot;
use rweb_browser::web::{WebProfile, WebSurfaces};
use rweb_webview::policy::WebFallbackMode;
use rweb_webview::scripted::{Call, ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::{SurfaceBounds, SurfaceGeneration};

use super::*;

/// A window over `fetcher` that shows HTML pages, and what makes its web views.
pub(super) fn html_window(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
) -> (Harness, ScriptedFactory) {
    let factory = ScriptedFactory::new();
    let h = html_window_by(cx, fetcher, factory.clone());
    (h, factory)
}

/// The same with the web views that `factory` makes.
fn html_window_by(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    factory: ScriptedFactory,
) -> Harness {
    open_made(
        cx,
        fetcher,
        RuntimeLimits::DEFAULT,
        |rt| rt,
        move |w, embedder| {
            let mode = WebFallbackMode::UnrestrictedPublic;
            let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
            w.with_web(WebSurfaces::new(Rc::new(profile), embedder).with_backend(factory))
        },
    )
}

/// A window with an HTML page in each of two squares, the second one active; and their web views.
pub(super) async fn html_squares(
    cx: &mut TestAppContext,
) -> (Harness, [(TabKey, ScriptedSurface); 2]) {
    html_squares_of(cx, &scripted::Server::default()).await
}

/// [`html_squares`], their pages those of `server`.
pub(super) async fn html_squares_of(
    cx: &mut TestAppContext,
    server: &scripted::Server,
) -> (Harness, [(TabKey, ScriptedSurface); 2]) {
    html_tabs(cx, server).await
}

/// The same with `N` squares, the last one active.
pub(super) async fn html_tabs<const N: usize>(
    cx: &mut TestAppContext,
    server: &scripted::Server,
) -> (Harness, [(TabKey, ScriptedSurface); N]) {
    html_tabs_by(cx, server, ScriptedFactory::new()).await
}

/// The same with the web views that `factory` makes.
pub(super) async fn html_tabs_by<const N: usize>(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    factory: ScriptedFactory,
) -> (Harness, [(TabKey, ScriptedSurface); N]) {
    let h = html_window_by(cx, Rc::new(server.clone()), factory.clone());
    let mut open = Vec::new();
    for path in (1..=N).map(|n| format!("/{n}")) {
        if !open.is_empty() {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        server.answer_url(
            &format!("http://localhost:4000{path}"),
            scripted::Answer::full(200, "text/html", b"<p>a page</p>"),
        );
        h.update(cx, |w, cx| w.submit(&format!("localhost:4000{path}"), cx));
        h.until(cx, "the web view", |w, _| {
            matches!(w.active().slot(), Slot::Web(_))
        })
        .await;
        let surface = factory.last().unwrap();
        surface.run_pending();
        cx.run_until_parked();
        open.push((active(&h, cx), surface));
    }
    drawn(&h, cx);
    (h, open.try_into().unwrap())
}

#[gpui_kit::test]
async fn each_web_view_sits_on_its_own_square(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let sits = |h: &Harness, cx: &mut TestAppContext, tab, view: &ScriptedSurface| {
        assert!(view.is_visible());
        in_square(h, cx, tab, |s, _| {
            let (page, url) = (s.find("page").bounds(), s.find("url").bounds());
            assert!(url.bottom() <= page.top());
            let f = |p: Pixels| f64::from(f32::from(p));
            let page = SurfaceBounds {
                x: f(page.left()),
                y: f(page.top()),
                width: f(page.size.width),
                height: f(page.size.height),
            };
            assert_eq!(view.bounds(), page);
        });
        view.bounds()
    };
    let [(one, first), (two, second)] = &views;
    let left = sits(&h, cx, *one, first);
    let right = sits(&h, cx, *two, second);
    assert!(left.x + left.width <= right.x);
    // Whichever is active, and as they are resized.
    stage(&h, cx, StageMove::Focus(*one));
    assert_eq!(sits(&h, cx, *one, first), left);
    assert_eq!(sits(&h, cx, *two, second), right);
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    stage(&h, cx, resize);
    assert!(sits(&h, cx, *one, first).width < left.width);
    assert!(sits(&h, cx, *two, second).width > right.width);
    // The page area of the window is that of the active square.
    let area = h.update(cx, |w, _| w.tabs().web().bounds());
    assert_eq!(area, Some(first.bounds()));
    stage(&h, cx, StageMove::DockToBar(*one));
    assert!(!first.is_visible());
    let wide = sits(&h, cx, *two, second);
    assert!(wide.width > right.width * 1.9);
}

/// Web views one of which has the keyboard focus.
#[derive(Default)]
pub(super) struct Focused {
    pub(super) generation: Cell<Option<SurfaceGeneration>>,
    pub(super) edits: RefCell<Vec<String>>,
}

impl NativeWebViews for Focused {
    fn attach(&self, _: &gpui_kit::Window) -> usize {
        0
    }
    fn has_focus(&self) -> bool {
        self.generation.get().is_some()
    }
    fn focused(&self) -> Option<SurfaceGeneration> {
        self.generation.get()
    }
    fn release_focus(&self) {
        self.generation.set(None);
    }
    fn edit(&self, command: &str) -> bool {
        self.edits.borrow_mut().push(command.to_owned());
        true
    }
}

/// Has the window use such web views, and says which has the focus.
pub(super) fn native(h: &Harness, cx: &mut TestAppContext) -> Rc<Focused> {
    let native = Rc::new(Focused::default());
    let given: Rc<dyn NativeWebViews> = native.clone();
    let view = h.view.clone();
    cx.update_window(h.window, |_, window, cx| {
        view.update(cx, |w, cx| w.set_native_web_views(given, window, cx))
    })
    .unwrap();
    native
}

/// What the web view of `tab` is known by.
pub(super) fn generation(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
) -> Option<SurfaceGeneration> {
    h.update(cx, |w, _| {
        let Slot::Web(page) = w.tabs().tab(tab).unwrap().slot() else {
            panic!("an HTML page")
        };
        w.tabs().web().generation(page.surface)
    })
}

#[gpui_kit::test]
async fn a_shortcut_goes_to_the_square_whose_web_view_has_the_keyboard(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    let native = native(&h, cx);
    let (first, second) = (generation(&h, cx, one), generation(&h, cx, two));
    assert!(first.is_some() && second.is_some() && first != second);
    let typing = |h: &Harness, cx: &mut TestAppContext, tab| {
        h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
    };
    assert_eq!(active(&h, cx), two);

    // The user clicked in the first, which the window is not told of.
    native.generation.set(first);
    h.press(cx, "secondary-l", 1);
    assert_eq!(active(&h, cx), one);
    assert!(typing(&h, cx, one) && !typing(&h, cx, two));

    // While its address is being typed, in the other: an edit key goes on to that web view.
    drawn(&h, cx);
    native.generation.set(second);
    h.press(cx, "secondary-c", 1);
    cx.run_until_parked();
    assert_eq!(active(&h, cx), two);
    assert_eq!(*native.edits.borrow(), ["Copy"]);

    // The pointer over what the window draws tells it too, and takes nothing from the web view.
    native.generation.set(first);
    let bar = h.frame(cx, |w, _| w.find("new-tab").bounds()).center();
    h.frame(cx, |w, cx| {
        let to = MouseMoveEvent {
            position: bar,
            ..Default::default()
        };
        w.dispatch_event(to.to_platform_input(), cx);
    });
    assert_eq!(active(&h, cx), one);
    drawn(&h, cx);
    assert_eq!(native.generation.get(), first);
    // A press there does.
    mouse(&h, cx, bar, MouseButton::Right, true);
    assert_eq!(native.generation.get(), None);
}

/// A native view lies over all the window draws, so one that is where its square was before would hide
/// its neighbour until the next frame.
#[gpui_kit::test]
async fn a_web_view_that_comes_on_the_screen_shows_in_its_place(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    // Alone it is as wide as the window, and it comes back to half of it.
    stage(&h, cx, StageMove::Solo(*one));
    let wide = first.bounds();
    stage(&h, cx, StageMove::Solo(*two));
    let back = StageMove::PullToStage {
        tab: *one,
        drop: Some((*two, DropAction::Split(SplitSide::Right))),
        ratio: None,
    };
    first.take_calls();
    h.update(cx, |w, cx| {
        w.apply_stage(back, cx).unwrap();
        assert!(!first.is_visible(), "it was not placed yet");
        assert!(second.is_visible(), "the other stays");
    });
    rest(&h, cx);
    assert!(first.is_visible() && first.bounds().width < wide.width / 1.9);
    let calls = first.take_calls();
    let shown = calls.iter().position(|c| *c == Call::SetVisible(true));
    let placed = calls
        .iter()
        .position(|c| *c == Call::SetBounds(first.bounds()));
    assert!(placed.is_some() && placed < shown, "{calls:?}");

    // One tab after another has the place of that one at once, also if it changed meanwhile.
    stage(&h, cx, StageMove::Solo(*one));
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.toggle_devtools(w, cx))
    });
    drawn(&h, cx);
    let less = first.bounds();
    assert!(less.height < wide.height);
    h.update(cx, |w, cx| {
        w.apply_stage(StageMove::Solo(*two), cx).unwrap();
        assert!(second.is_visible() && !first.is_visible());
        assert_eq!(second.bounds(), less);
    });
}

#[gpui_kit::test]
async fn a_web_view_in_the_bar_gives_the_keyboard_up(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    let native = native(&h, cx);
    let second = generation(&h, cx, two);
    stage(&h, cx, StageMove::Close(one));
    native.generation.set(second);
    empty_stage(&h, cx, two);
    assert_eq!(native.generation.get(), None);
}

#[gpui_kit::test]
async fn a_web_view_the_user_clicked_in_is_known_as_soon_as_it_says_something(
    cx: &mut TestAppContext,
) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, _)] = views;
    let native = native(&h, cx);
    assert_eq!(active(&h, cx), two);
    native.generation.set(generation(&h, cx, one));
    first.set_title("Clicked");
    cx.run_until_parked();
    assert_eq!(active(&h, cx), one);
    assert!(native.generation.get().is_some(), "and keeps the keyboard");
}
