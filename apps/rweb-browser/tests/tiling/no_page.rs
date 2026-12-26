//! What a square says while it has no page: that it waits for one, that the user stopped it, or why there
//! is none; the buttons that go with that; and what is drawn while nothing happens but the time passes.

use std::pin::Pin;
use std::task::{Context as TaskContext, Waker};

use gpui_kit::{Role, ScrollDelta, point};
use rweb_browser::trouble::{PIECE, Wait};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::payload::ServerError;
use rweb_protocol::{Frame, FrameEncoder};
use rweb_runtime::transport::{FetchError, FetchErrorKind, Request, Response};

use super::*;

/// Another origin than the scripted pages', so that nothing of the page before shows on the way there.
const ELSEWHERE: &str = "http://localhost:4000";

/// A window with one empty tab, over a scripted server and on a clock the test turns.
fn clocked(cx: &mut TestAppContext) -> (scripted::Server, Harness, TabKey) {
    let server = scripted::Server::default();
    let h = open_clocked(cx, Rc::new(server.clone()));
    let tab = active(&h, cx);
    (server, h, tab)
}

/// The active tab goes to `/slow` on `origin`, whose answer, its head too, the returned pipe holds back.
fn waits(
    h: &Harness,
    cx: &mut TestAppContext,
    server: &scripted::Server,
    origin: &str,
) -> scripted::Pipe {
    let (answer, pipe) = scripted::Answer::awaited();
    server.answer_url(&format!("{origin}/slow"), answer);
    h.update(cx, |w, cx| w.open_address(origin, "/slow", cx));
    cx.run_until_parked();
    pipe
}

/// The active tab shows the document `/a`.
async fn shows_a(h: &Harness, cx: &mut TestAppContext, server: &scripted::Server) {
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    go(h, cx, "/a");
    h.ready(cx).await;
    drawn(h, cx);
}

/// Lets `ms` pass while nothing else happens, and says how often the window asked to be drawn.
pub(super) fn pass(h: &Harness, cx: &mut TestAppContext, ms: u64) -> usize {
    drawn(h, cx);
    cx.run_until_parked();
    let mut asked = cx.notifications(&h.view);
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
    let mut task = TaskContext::from_waker(Waker::noop());
    let mut times = 0;
    while let Poll::Ready(Some(())) = Pin::new(&mut asked).poll_next(&mut task) {
        times += 1;
    }
    times
}

/// What assistive technology is told of element `id` in the page area of `tab`, if it is there.
fn told(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> Option<String> {
    in_square(h, cx, tab, |s, _| {
        let found = s.within("page").try_find(id)?;
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// What the page area of `tab` says while there is no page yet.
fn says(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    told(h, cx, tab, "page-blank").expect("no page yet")
}

/// Clicks button `id` of the header of `tab`, as a user does.
fn push(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    in_square(h, cx, tab, |s, cx| s.within("header").click(id, cx));
    drawn(h, cx);
}

/// Which of the buttons that go with a page that is not there are there.
fn buttons(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<&'static str> {
    let mut ids = vec!["page-stop", "page-retry", "page-back", "page-details"];
    ids.retain(|id| told(h, cx, tab, id).is_some());
    ids
}

/// Where the piece on the header of `tab` begins, as a share of the line, and how much of the line it is.
fn piece(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (f32, f32) {
    in_square(h, cx, tab, |s, _| {
        let line = s.find("url-progress").bounds();
        let piece = s.find("url-progress-piece").bounds();
        let share = |x: Pixels| x / line.size.width;
        (share(piece.left() - line.left()), share(piece.size.width))
    })
}

/// Asserts that the piece is where it is `ms` after the load began.
fn assert_piece(h: &Harness, cx: &mut TestAppContext, tab: TabKey, ms: u64) {
    let since = Duration::from_millis(ms);
    let answered = false;
    let want = Wait { since, answered }.piece_at();
    let (at, share) = piece(h, cx, tab);
    let near = |a: f32, b: f32| (a - b).abs() < 0.005;
    assert!(near(at, want) && near(share, PIECE), "{ms}: {at} {share}");
}

/// Presses Tab until button `id` in the page area of `tab` has the focus.
fn tab_to(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    for _ in 0..60 {
        if focused(h, cx, tab, id) {
            return;
        }
        h.press(cx, "tab", 1);
    }
    panic!("Tab does not come to {id}");
}

/// A page that its server fails with `status` and says `message` of.
fn refusal(path: &str, status: u16, message: &str) -> scripted::Answer {
    let page = scripted::GuestSpec::page(path).without_module();
    scripted::Answer::frames(&page.error(status, message).encode().all())
}

/// `status` in the place of a page, with what the server says of it.
pub(super) fn no_such_page(status: u16, message: &str) -> scripted::Answer {
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    let message = message.to_owned();
    enc.push(&Frame::ServerError(ServerError { status, message }))
        .unwrap();
    let mut answer = scripted::Answer::frames(&enc.finish().unwrap());
    answer.status = status;
    answer
}

async fn fails(h: &Harness, cx: &mut TestAppContext, what: &str) {
    h.until(cx, what, |w, _| {
        matches!(
            w.active().load_state(),
            LoadState::Failed { .. } | LoadState::Crashed { .. } | LoadState::Blocked { .. }
        )
    })
    .await;
    drawn(h, cx);
}

#[gpui_kit::test]
async fn a_square_says_what_it_waits_for_and_offers_to_stop(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    // An empty tab waits for nothing: there is a button for what is to be there.
    assert_eq!(says(&h, cx, tab), "");
    let compose = told(&h, cx, tab, "blank-compose");
    assert_eq!(compose.as_deref(), Some("Search, ask or open an address"));
    assert_eq!(pass(&h, cx, 60_000), 0);
    let pipe = waits(&h, cx, &server, ORIGIN);
    assert_eq!(says(&h, cx, tab), "");
    pass(&h, cx, 900);
    assert_eq!(says(&h, cx, tab), "");
    pass(&h, cx, 100);
    in_square(&h, cx, tab, |s, _| {
        let page = s.find("page").bounds();
        let said = s.within("page").find("page-blank");
        assert_eq!(said.label(), Some("Connecting to app.test…"));
        assert_eq!(said.role(), Some(Role::Status));
        assert_eq!(said.bounds(), page);
    });
    pass(&h, cx, 8_900);
    assert_eq!(says(&h, cx, tab), "Connecting to app.test…");
    assert!(buttons(&h, cx, tab).is_empty());
    pass(&h, cx, 100);
    assert_eq!(says(&h, cx, tab), "app.test has not answered yet.");
    in_square(&h, cx, tab, |s, _| {
        let page = s.find("page").bounds();
        let stop = s.within("page").find("page-stop");
        assert_eq!(stop.label(), Some("Stop"));
        assert_eq!(stop.role(), Some(Role::Button));
        // In the middle, below the words.
        let off = stop.bounds().center().x - page.center().x;
        assert!(off.abs() < px(1.), "{off:?}");
        let below = stop.bounds().top() - page.center().y;
        assert!(below >= px(0.) && below < px(40.), "{below:?}");
    });
    // The server answers, then something of the page comes, and then the rest.
    let page = rweb::doc::Document::new().title("Slow");
    let parts = scripted::content_parts("/slow", &page, &[]);
    for part in [b"", &parts[0][..]] {
        pipe.push(part);
        cx.run_until_parked();
        assert_eq!(says(&h, cx, tab), "Loading…");
        assert!(buttons(&h, cx, tab).is_empty());
        assert_eq!(pass(&h, cx, 60_000), 0, "it says nothing more");
    }
    for part in &parts[1..] {
        pipe.push(part);
    }
    pipe.close();
    h.ready(cx).await;
    assert!(told(&h, cx, tab, "page-blank").is_none());

    // What came within the first second is not announced either.
    let pipe = waits(&h, cx, &server, ELSEWHERE);
    pipe.push(&parts[0]);
    cx.run_until_parked();
    pass(&h, cx, 900);
    assert_eq!(says(&h, cx, tab), "");
    assert_eq!(pass(&h, cx, 100), 1);
    assert_eq!(says(&h, cx, tab), "Loading…");
}

#[gpui_kit::test]
async fn a_page_that_stays_says_nothing_of_the_one_that_is_awaited(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    shows_a(&h, cx, &server).await;
    let _pipe = waits(&h, cx, &server, ORIGIN);
    pass(&h, cx, 11_000);
    assert!(told(&h, cx, tab, "page-blank").is_none());
    assert_eq!(h.document_title(cx), "A");
    // Stopped, it is the page as it was.
    push(&h, cx, tab, "stop");
    assert!(told(&h, cx, tab, "page-error").is_none());
    assert_eq!(h.document_title(cx), "A");
    assert!(buttons(&h, cx, tab).is_empty());
}

#[gpui_kit::test]
async fn a_piece_runs_along_the_line_while_nothing_came_back(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    shows_a(&h, cx, &server).await;
    let pipe = waits(&h, cx, &server, ORIGIN);
    assert_piece(&h, cx, tab, 0);
    // About ten times a second, and with no frame between two steps.
    assert_eq!(pass(&h, cx, 1000), 10);
    assert_piece(&h, cx, tab, 1000);
    assert_eq!(pass(&h, cx, 60), 0);
    assert_piece(&h, cx, tab, 1000);
    // The frames that were drawn meanwhile put off nothing.
    assert_eq!(pass(&h, cx, 40), 1);
    assert_piece(&h, cx, tab, 1100);
    // Out at the end, and in at the beginning.
    pass(&h, cx, 500);
    assert!(piece(&h, cx, tab).0 < 0.);
    assert_piece(&h, cx, tab, 1600);

    // It is not seen while the user types an address.
    h.press(cx, "secondary-l", 1);
    assert!(h.update(cx, |w, _| w.active().typing().is_text()));
    assert_eq!(pass(&h, cx, 1000), 0);
    h.press(cx, "escape", 1);
    assert_piece(&h, cx, tab, 2600);

    // With less motion it stands, and nothing is drawn for it.
    cx.update(|cx| cx.set_reduce_motion(true));
    assert_eq!(pass(&h, cx, 60_000), 0);
    assert_piece(&h, cx, tab, 0);
    cx.update(|cx| cx.set_reduce_motion(false));
    assert_eq!(pass(&h, cx, 1000), 10);

    // Something came back, if only the head of an answer: from now on it is known how far it has come.
    let parts = scripted::content_parts("/slow", &rweb::doc::Document::new(), &[]);
    for (part, more_than) in [(&b""[..], PIECE), (&parts[0], 0.49)] {
        pipe.push(part);
        cx.run_until_parked();
        let (at, share) = piece(&h, cx, tab);
        assert!(at == 0. && share > more_than, "{at} {share}");
        assert_eq!(pass(&h, cx, 60_000), 0);
    }
}

/// What the page area says of a failure in each frame that is drawn until the active tab has loaded.
async fn alerts_until_ready(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<String> {
    let mut said = Vec::new();
    let mut notes = std::pin::pin!(cx.notifications(&h.view));
    loop {
        let now = h.frame(cx, |w, _| {
            let mut square = w.within(("square", tab));
            let error = square.within("page").try_find("page-error");
            error.and_then(|e| e.label().map(str::to_owned))
        });
        said.extend(now);
        if h.update(cx, |w, _| {
            matches!(w.active().load_state(), LoadState::Ready { .. })
        }) {
            return said;
        }
        std::future::poll_fn(|c| notes.as_mut().poll_next(c)).await;
    }
}

/// A redirect to another site goes on with the load: nothing of it is a failure, and from then on it is
/// the other site that is waited for, in the page area as in the header.
#[gpui_kit::test]
async fn a_load_that_is_sent_to_another_site_waits_for_that(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    let to = format!("{ELSEWHERE}/o");
    let moved = || {
        let moved = scripted::Answer::full(302, "text/plain", b"").header("location", &to);
        server.answer("/moved", moved);
    };
    moved();
    server.answer_url(&to, scripted::Answer::frames(&doc_bytes("/o", "O")));
    go(&h, cx, "/moved");
    let said = alerts_until_ready(&h, cx, tab).await;
    assert_eq!(h.document_title(cx), "O");
    assert_eq!(said, [""; 0]);

    moved();
    let (answer, pipe) = scripted::Answer::awaited();
    server.answer_url(&to, answer);
    go(&h, cx, "/moved");
    cx.run_until_parked();
    pass(&h, cx, 1_000);
    assert_eq!(says(&h, cx, tab), "Connecting to localhost:4000…");
    assert_eq!(pass(&h, cx, 1_000), 10, "the piece runs");
    pass(&h, cx, 8_000);
    assert_eq!(says(&h, cx, tab), "localhost:4000 has not answered yet.");
    assert_eq!(buttons(&h, cx, tab), ["page-stop"]);
    // What the header says is what one goes on from there.
    h.press(cx, "secondary-l", 1);
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, to);
    h.press(cx, "escape", 1);
    pipe.push(b"");
    cx.run_until_parked();
    assert_eq!(says(&h, cx, tab), "Loading…");
    // And what was stopped is the load of that.
    h.update(cx, |w, cx| w.stop(cx));
    let stopped = told(&h, cx, tab, "page-error").expect("what was stopped");
    assert!(stopped.contains("localhost:4000/o"), "{stopped}");
}

#[gpui_kit::test]
async fn a_load_with_less_motion_is_drawn_only_when_its_words_change(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    cx.update(|cx| cx.set_reduce_motion(true));
    let _pipe = waits(&h, cx, &server, ORIGIN);
    let times = [900, 100, 8_900, 100, 60_000].map(|ms| pass(&h, cx, ms));
    assert_eq!(times, [0, 1, 0, 1, 0]);
    assert_eq!(says(&h, cx, tab), "app.test has not answered yet.");

    // Nor is one that ended, whatever was to be said next.
    let _pipe = waits(&h, cx, &server, ELSEWHERE);
    assert_eq!(pass(&h, cx, 2_000), 1);
    push(&h, cx, tab, "stop");
    cx.update(|cx| cx.set_reduce_motion(false));
    assert_eq!(pass(&h, cx, 60_000), 0);
}

#[gpui_kit::test]
async fn a_tab_in_the_bar_waits_without_a_timer(cx: &mut TestAppContext) {
    let (server, h, one) = clocked(cx);
    shows_a(&h, cx, &server).await;
    stage(&h, cx, StageMove::Open { beside: None });
    let two = active(&h, cx);
    let _pipe = waits(&h, cx, &server, ORIGIN);
    assert_eq!(pass(&h, cx, 500), 5);
    // The one beside it does not wait, and is not said to.
    assert!(told(&h, cx, one, "page-blank").is_none());
    in_square(&h, cx, one, |s, _| {
        assert!(s.try_find("url-progress").is_none())
    });

    stage(&h, cx, StageMove::DockToBar(two));
    // Its pill may have moved something: that is over.
    pass(&h, cx, 1_000);
    assert_eq!(pass(&h, cx, 60_000), 0);
    let back = StageMove::PullToStage {
        tab: two,
        drop: Some((one, DropAction::Split(SplitSide::Right))),
        ratio: None,
    };
    stage(&h, cx, back);
    assert_eq!(says(&h, cx, two), "app.test has not answered yet.");
    pass(&h, cx, 1_000);
    assert_eq!(pass(&h, cx, 1_000), 10);

    // Its button stops it, and not the square that is the active one.
    let slow_too = waits_beside(&h, cx, &server, one);
    let stop = place(&h, cx, two, "page-stop").center();
    click_while_active_goes_to(&h, cx, stop, one);
    assert_eq!(
        told(&h, cx, two, "page-error").as_deref(),
        Some("You stopped this page. app.test/slow was not loaded.")
    );
    let state = h.update(cx, |w, _| w.tabs().tab(one).unwrap().load_state());
    assert!(matches!(state, LoadState::Loading { .. }), "{state:?}");
    drop(slow_too);
}

/// Tab `tab` goes to a page elsewhere whose answer does not come.
fn waits_beside(
    h: &Harness,
    cx: &mut TestAppContext,
    server: &scripted::Server,
    tab: TabKey,
) -> scripted::Pipe {
    stage(h, cx, StageMove::Focus(tab));
    waits(h, cx, server, ELSEWHERE)
}

#[gpui_kit::test]
async fn a_stopped_page_can_be_tried_again_or_left(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    // The first page of a tab: there is nowhere to go back to.
    let _pipe = waits(&h, cx, &server, ORIGIN);
    push(&h, cx, tab, "stop");
    assert_eq!(buttons(&h, cx, tab), ["page-retry"]);
    in_square(&h, cx, tab, |s, _| {
        let page = s.within("page");
        let error = page.find("page-error");
        let says = "You stopped this page. app.test/slow was not loaded.";
        assert_eq!(error.label(), Some(says));
        let again = page.find("page-retry");
        assert_eq!(again.label(), Some("Try again"));
        assert_eq!(again.role(), Some(Role::Button));
    });
    let slow = scripted::Answer::frames(&doc_bytes("/slow", "Slow"));
    server.answer("/slow", slow);
    click(&h, cx, tab, "page-retry");
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Slow");

    // With the keyboard, and with somewhere to go back to.
    let _pipe = waits(&h, cx, &server, ELSEWHERE);
    pass(&h, cx, 10_000);
    tab_to(&h, cx, tab, "page-stop");
    h.press(cx, "enter", 1);
    let says = "You stopped this page. localhost:4000/slow was not loaded.";
    assert_eq!(told(&h, cx, tab, "page-error").as_deref(), Some(says));
    assert_eq!(buttons(&h, cx, tab), ["page-retry", "page-back"]);
    tab_to(&h, cx, tab, "page-back");
    server.answer(
        "/slow",
        scripted::Answer::frames(&doc_bytes("/slow", "Slow")),
    );
    h.press(cx, "enter", 1);
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Slow");
    // The keys are the page's and the browser's again.
    h.press(cx, "secondary-]", 1);
    let state = h.update(cx, |w, _| w.active().load_state());
    assert!(matches!(state, LoadState::Failed { .. }), "{state:?}");
}

#[gpui_kit::test]
async fn the_text_of_an_error_is_closed_until_it_is_asked_for(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    let text = |h: &Harness, cx: &mut TestAppContext| told(h, cx, tab, "page-details-text");
    let line = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let line = s.within("page").find("page-details");
            assert_eq!(line.label(), Some("Details"));
            line.expanded()
        })
    };
    server.answer("/x", refusal("/x", 500, "out of paper"));
    go(&h, cx, "/x");
    fails(&h, cx, "the failure").await;
    assert_eq!(buttons(&h, cx, tab), ["page-retry", "page-details"]);
    assert_eq!(
        told(&h, cx, tab, "page-error").as_deref(),
        Some("This site has a problem. Something went wrong at app.test.")
    );
    assert_eq!(
        told(&h, cx, tab, "page-server").as_deref(),
        Some("The server says: “out of paper”")
    );
    let roles = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let page = s.within("page");
            [
                "page-error",
                "page-server",
                "page-details",
                "page-details-text",
            ]
            .map(|id| page.try_find(id).and_then(|e| e.role()))
        })
    };
    let [alert, line_of_text, button] = [Role::Alert, Role::Paragraph, Role::Button].map(Some);
    assert_eq!(roles(&h, cx), [alert, line_of_text, button, None]);
    assert_eq!((line(&h, cx), text(&h, cx)), (Some(false), None));
    let raw = Some("the server failed (500): out of paper".to_owned());
    click(&h, cx, tab, "page-details");
    assert_eq!((line(&h, cx), text(&h, cx)), (Some(true), raw.clone()));
    assert_eq!(roles(&h, cx)[3], line_of_text);
    click(&h, cx, tab, "page-details");
    assert_eq!((line(&h, cx), text(&h, cx)), (Some(false), None));
    tab_to(&h, cx, tab, "page-details");
    for (key, open) in [("enter", true), ("space", false), ("space", true)] {
        h.press(cx, key, 1);
        assert_eq!(line(&h, cx), Some(open), "{key}");
        assert_eq!(text(&h, cx).is_some(), open, "{key}");
    }
    // The same error of another load is a new one.
    server.answer("/x", refusal("/x", 500, "out of paper"));
    click(&h, cx, tab, "page-retry");
    fails(&h, cx, "the failure again").await;
    assert_eq!(server.requests_to("/x"), 2);
    assert_eq!((line(&h, cx), text(&h, cx)), (Some(false), None));
    // A square has its own.
    click(&h, cx, tab, "page-details");
    stage(&h, cx, StageMove::Open { beside: None });
    let two = active(&h, cx);
    server.answer("/y", refusal("/y", 500, "out of ink"));
    go(&h, cx, "/y");
    fails(&h, cx, "the failure beside it").await;
    assert_eq!(text(&h, cx), raw);
    assert_eq!(told(&h, cx, two, "page-details-text"), None);
}

/// Panics when it is asked for anything.
struct Falls;

impl Fetcher for Falls {
    fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
        panic!("the fetcher fell over");
    }
}

#[gpui_kit::test]
async fn trying_again_is_offered_only_where_it_can_help(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    server.answer("/gone", refusal("/gone", 404, "no such order"));
    server.answer("/nothing-here", no_such_page(404, "not found"));
    for origin in [ORIGIN, ELSEWHERE] {
        let html = scripted::Answer::full(200, "text/html", b"<p>hello</p>");
        server.answer_url(&format!("{origin}/html"), html);
    }
    server.answer("/down", scripted::Answer::full(500, "text/plain", b"down"));
    for (origin, path, says, server_says, again) in [
        (
            ORIGIN,
            "/gone",
            "This page does not exist. app.test has nothing at /gone",
            Some("The server says: “no such order”"),
            false,
        ),
        (
            ORIGIN,
            "/nothing-here",
            "This page does not exist. app.test has nothing at /nothing-here",
            Some("The server says: “not found”"),
            false,
        ),
        (
            ORIGIN,
            "/html",
            "This page was not opened. Its address begins with http and not https, so the connection would \
             not be protected.",
            None,
            false,
        ),
        (
            ELSEWHERE,
            "/html",
            "This page cannot be shown here. This browser has nothing to show HTML pages with.",
            None,
            false,
        ),
        (
            ORIGIN,
            "/down",
            "This site has a problem. Something went wrong at app.test.",
            None,
            true,
        ),
    ] {
        h.update(cx, |w, cx| w.open_address(origin, path, cx));
        cx.run_until_parked();
        h.until(cx, path, |w, _| {
            let state = w.active().load_state();
            !matches!(state, LoadState::Loading { .. })
        })
        .await;
        assert_eq!(told(&h, cx, tab, "page-error").as_deref(), Some(says));
        let server = told(&h, cx, tab, "page-server");
        assert_eq!(server.as_deref(), server_says, "{path}");
        let has = buttons(&h, cx, tab);
        // There is a history, and nobody stopped anything.
        assert_eq!(has.contains(&"page-retry"), again, "{path}");
        assert!(!has.contains(&"page-back") && has.contains(&"page-details"));
    }

    let h = open(cx, Rc::new(Falls));
    let tab = active(&h, cx);
    go(&h, cx, "/x");
    fails(&h, cx, "the crash").await;
    assert_eq!(
        told(&h, cx, tab, "page-error").as_deref(),
        Some("This page crashed. It was closed. Your other pages go on.")
    );
    assert_eq!(buttons(&h, cx, tab), ["page-retry", "page-details"]);
}

/// The scripted server, for all but some requests: those do not get there.
#[derive(Clone, Default)]
struct Unreached {
    server: scripted::Server,
    why: Rc<RefCell<Vec<(&'static str, FetchErrorKind)>>>,
}

impl Fetcher for Unreached {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let why = self.why.borrow();
        match why.iter().find(|(url, _)| *url == request.url) {
            Some((url, kind)) => {
                let error = FetchError::new(*kind, format!("no answer from {url}"));
                Box::pin(std::future::ready(Err(error)))
            }
            None => self.server.fetch(request),
        }
    }
}

#[gpui_kit::test]
async fn a_request_that_failed_says_what_there_is_to_do(cx: &mut TestAppContext) {
    let net = Unreached::default();
    *net.why.borrow_mut() = vec![
        ("http://localhost:4000/x", FetchErrorKind::Refused),
        ("https://shop.test:8443/x", FetchErrorKind::NameUnknown),
        ("https://bank.test/x", FetchErrorKind::Certificate),
    ];
    // What is said is said of the host that was asked, not of the one that sent the user there.
    let moved =
        scripted::Answer::full(302, "text/plain", b"").header("location", "https://bank.test/x");
    net.server.answer("/pay", moved);
    let h = open_clocked(cx, Rc::new(net.clone()));
    let tab = active(&h, cx);
    for (origin, path, says, at, again) in [
        (
            ORIGIN,
            "/pay",
            "The connection to bank.test is not secure. The site could not prove that it is bank.test. \
             Nothing was sent to it.",
            "https://bank.test/x",
            false,
        ),
        (
            "https://shop.test:8443",
            "/x",
            "There is no site called shop.test. Check the spelling, and that you are online.",
            "https://shop.test:8443/x",
            true,
        ),
        (
            ELSEWHERE,
            "/x",
            "localhost:4000 is not answering. Nothing is running at this address. Check the address, or \
             start the server.",
            "http://localhost:4000/x",
            true,
        ),
    ] {
        h.update(cx, |w, cx| w.open_address(origin, path, cx));
        cx.run_until_parked();
        fails(&h, cx, says).await;
        assert_eq!(told(&h, cx, tab, "page-error").as_deref(), Some(says));
        let has = buttons(&h, cx, tab);
        assert_eq!(has.contains(&"page-retry"), again, "{says}");
        click(&h, cx, tab, "page-details");
        let raw = told(&h, cx, tab, "page-details-text").unwrap();
        assert!(raw.ends_with(&format!("no answer from {at}")), "{raw}");
    }

    // The server was started.
    net.why.borrow_mut().clear();
    let page = scripted::Answer::frames(&doc_bytes("/x", "Here"));
    net.server.answer_url("http://localhost:4000/x", page);
    click(&h, cx, tab, "page-retry");
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Here");
}

#[gpui_kit::test]
async fn a_square_that_is_active_again_has_the_focus_where_it_was_in_what_is_said(
    cx: &mut TestAppContext,
) {
    let (server, h, one) = clocked(cx);
    shows_a(&h, cx, &server).await;
    stage(&h, cx, StageMove::Open { beside: None });
    let two = active(&h, cx);
    server.answer("/y", refusal("/y", 500, "out of paper"));
    go(&h, cx, "/y");
    fails(&h, cx, "the failure").await;
    for id in ["page-retry", "page-details"] {
        tab_to(&h, cx, two, id);
        stage(&h, cx, StageMove::Focus(one));
        assert!(!focused(&h, cx, two, id), "{id}");
        stage(&h, cx, StageMove::Focus(two));
        assert!(focused(&h, cx, two, id), "{id}");
        dock_and_pull(&h, cx, two, one);
        assert!(focused(&h, cx, two, id), "{id}");
    }

    // One that is not there any more does not get it, nor what stands for it before it is there.
    let _pipe = waits(&h, cx, &server, ELSEWHERE);
    pass(&h, cx, 10_000);
    tab_to(&h, cx, two, "page-stop");
    stage(&h, cx, StageMove::Focus(one));
    let _pipe = waits_beside(&h, cx, &server, two);
    stage(&h, cx, StageMove::Focus(one));
    stage(&h, cx, StageMove::Focus(two));
    assert_eq!(says(&h, cx, two), "");
    pass(&h, cx, 10_000);
    assert_eq!(buttons(&h, cx, two), ["page-stop"]);
    assert!(!focused(&h, cx, two, "page-stop"));
}

/// Nothing the browser says in the place of a page is out of reach in the smallest square, with the
/// pointer or the keyboard.
#[gpui_kit::test]
async fn what_stands_for_a_page_can_be_read_and_used_in_the_smallest_square(
    cx: &mut TestAppContext,
) {
    let (server, h, one) = clocked(cx);
    shows_a(&h, cx, &server).await;
    stage(&h, cx, StageMove::Open { beside: None });
    let tab = active(&h, cx);
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.82,
    };
    stage(&h, cx, resize);
    cx.simulate_window_resize(h.window, size(px(1000.), px(180.)));
    cx.run_until_parked();
    // Whether element `id` is all in the page area; and how far the page area goes.
    let inside = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        in_square(h, cx, tab, |s, _| {
            let page = s.find("page").bounds();
            assert!(page.size.width < px(200.) && page.size.height < px(100.));
            let found = s.within("page").find(id).bounds();
            assert!(found.left() >= page.left() && found.right() <= page.right());
            found.top() >= page.top() && found.bottom() <= page.bottom()
        })
    };
    let said = "Nothing is printed here any more. ".repeat(20);
    server.answer("/x", refusal("/x", 500, &said));
    go(&h, cx, "/x");
    fails(&h, cx, "the failure").await;
    let from_top = |h: &Harness, cx: &mut TestAppContext| place(h, cx, tab, "page-server").top();
    let at_top = from_top(&h, cx);
    assert!(!inside(&h, cx, "page-retry") && !inside(&h, cx, "page-details"));
    for id in ["page-retry", "page-details"] {
        tab_to(&h, cx, tab, id);
        assert!(inside(&h, cx, id), "{id}");
    }
    h.press(cx, "space", 1);
    let text = |h: &Harness, cx: &mut TestAppContext| {
        let (text, page) = in_square(h, cx, tab, |s, _| {
            let page = s.find("page").bounds();
            (s.within("page").find("page-details-text").bounds(), page)
        });
        (text.top() - page.top(), page.bottom() - text.bottom())
    };
    assert!(text(&h, cx).1 < px(-100.), "it is long");
    // The keys that scroll a page scroll it, but for the one that presses the button.
    h.press(cx, "end", 1);
    assert!(text(&h, cx).1 >= px(0.));
    // The focus that comes back to a button does not take the reader back to it.
    stage(&h, cx, StageMove::Focus(one));
    stage(&h, cx, StageMove::Focus(tab));
    assert!(focused(&h, cx, tab, "page-details"));
    assert!(text(&h, cx).1 >= px(0.));
    h.press(cx, "home", 1);
    assert!(text(&h, cx).0 > px(100.));
    let was = text(&h, cx).0;
    h.press(cx, "pagedown", 1);
    let page = was - text(&h, cx).0;
    assert!(page > px(20.) && page < px(100.), "{page:?}");
    h.press(cx, "up", 1);
    assert_eq!(was - text(&h, cx).0, page - px(24.));
    // They are the address field's while the user types in it, also those that mean nothing there.
    let was = text(&h, cx).0;
    h.press(cx, "secondary-l", 1);
    for key in ["pagedown", "end", "down"] {
        h.press(cx, key, 1);
    }
    assert_eq!(text(&h, cx).0, was);
    h.press(cx, "escape", 1);
    // So does the wheel.
    in_square(&h, cx, tab, |s, cx| {
        let by = ScrollDelta::Pixels(point(px(0.), px(-5_000.)));
        s.within("page").scroll("page-error", by, cx);
    });
    assert!(text(&h, cx).1 >= px(0.));

    // What is said of the next load begins at its top.
    server.answer("/x", refusal("/x", 500, &said));
    h.press(cx, "secondary-r", 1);
    fails(&h, cx, "the failure again").await;
    assert_eq!(server.requests_to("/x"), 2);
    assert_eq!(from_top(&h, cx), at_top);
    let _pipe = waits(&h, cx, &server, ELSEWHERE);
    pass(&h, cx, 10_000);
    tab_to(&h, cx, tab, "page-stop");
    assert!(inside(&h, cx, "page-stop"));
    h.press(cx, "enter", 1);
    tab_to(&h, cx, tab, "page-back");
    assert!(inside(&h, cx, "page-back"));
}

/// Checks that all that is in the page area of `tab` is twice as large with texts twice as large, where
/// there is twice the room, and that the header is as it was.
fn assert_goes_with_the_size(h: &Harness, cx: &mut TestAppContext, tab: TabKey, what: &str) {
    use super::larger_pages::places;
    let of = |h: &Harness, cx: &mut TestAppContext, id| {
        in_square(h, cx, tab, |s, _| s.find(id).bounds().size)
    };
    super::bar::resize(h, cx, 900., 600.);
    let (page, header) = (of(h, cx, "page"), of(h, cx, "header"));
    let by_itself = places(h, cx, tab);
    let (wide, high) = (f32::from(page.width), f32::from(page.height));
    super::bar::resize(h, cx, 900. + wide, 600. + high);
    super::larger::set(h, cx, tab, 200);
    assert_eq!(of(h, cx, "page"), page + page);
    assert_eq!(of(h, cx, "header").height, header.height);
    let larger = places(h, cx, tab);
    assert!(by_itself.len() > 1, "{what}");
    assert!(by_itself.keys().eq(larger.keys()), "{what}");
    for (path, was) in &by_itself {
        let is = larger[path];
        let sides = [
            (was.left(), is.left()),
            (was.top(), is.top()),
            (was.right(), is.right()),
            (was.bottom(), is.bottom()),
        ];
        // The lines of a text are a whole number of pixels high at each size, and the one around a button
        // is a pixel thick.
        let near = sides
            .iter()
            .all(|(was, is)| (*was * 2. - *is).abs() <= px(4.));
        assert!(near, "{what}, {path}: {was:?} {is:?}");
    }
    super::larger::set(h, cx, tab, 100);
}

#[gpui_kit::test]
async fn what_is_said_is_as_large_as_a_page_there_would_be(cx: &mut TestAppContext) {
    let (server, h, tab) = clocked(cx);
    assert_goes_with_the_size(&h, cx, tab, "an empty tab");
    let _pipe = waits(&h, cx, &server, ORIGIN);
    pass(&h, cx, 10_000);
    assert_eq!(buttons(&h, cx, tab), ["page-stop"]);
    assert_goes_with_the_size(&h, cx, tab, "a load that waits");
    click(&h, cx, tab, "page-stop");
    assert_eq!(buttons(&h, cx, tab), ["page-retry"]);
    assert_goes_with_the_size(&h, cx, tab, "one that was stopped");
    server.answer("/x", refusal("/x", 500, "out of paper"));
    go(&h, cx, "/x");
    fails(&h, cx, "the failure").await;
    click(&h, cx, tab, "page-details");
    assert!(told(&h, cx, tab, "page-details-text").is_some());
    assert_goes_with_the_size(&h, cx, tab, "one that failed");
    // Behind a menu of the browser's no web view is seen, and what stands in its place is.
    let (h, [(tab, _)]) = super::web_views::html_tabs(cx, &server).await;
    assert!(draws(&h, cx, tab, "page-web-title"));
    assert_goes_with_the_size(&h, cx, tab, "the place of a web view");
}
