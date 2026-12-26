//! Long lists: the page holds the rows the browser says it needs, each is drawn at its place
//! among all of them, and what the user reads stays where it is while they come and go.

use std::sync::Arc;

use gpui_kit::{ElementId, InputEvent as _, ScrollEvent, SharedString};
use rweb_browser::text_size::TextSize;
use rweb_fixture_guest::ROWS;
use rweb_view::Element;

use super::*;

/// The fixture's long lists, open at `route`, whoever runs them. For the pages driven by their
/// server, the gate its answers go through, open.
struct Opened {
    h: Harness,
    server: Option<(tokio::runtime::Runtime, Arc<tokio::sync::Semaphore>)>,
    scripted: scripted::Server,
}

async fn open_list(cx: &mut TestAppContext, on: On, route: &str) -> Opened {
    let scripted = scripted::Server::default();
    let (h, origin, server) = match on {
        On::Guest => {
            fixture::serve(&scripted, route, route, CapabilityMask::EMPTY);
            let h = open(cx, Rc::new(scripted.clone()));
            (h, ORIGIN.to_owned(), None)
        }
        On::Server => {
            let app = rweb::manifest! {
                pages: [
                    rweb_fixture_guest::rows,
                    rweb_fixture_guest::boxed,
                    rweb_fixture_guest::folds,
                ],
                server_fns: [],
            };
            let runs = rweb::meta::Runs::Server;
            let config = rweb_server::http::ServerConfig::default()
                .with_page_runs("/rows", runs)
                .with_page_runs("/boxed", runs)
                .with_page_runs("/folds", runs);
            let app = rweb_server::AppBundle::new(app).unwrap();
            let server = rweb_server::http::Server::new(app, config).unwrap();
            let path = rweb_protocol::server_page::PAGE_PATH;
            let (rt, origin, gate) = serve_gated(server.router(), path);
            gate.add_permits(1);
            (open(cx, network()), origin, Some((rt, gate)))
        }
    };
    h.update(cx, |w, cx| w.open_address(&origin, route, cx));
    h.ready(cx).await;
    Opened {
        h,
        server,
        scripted,
    }
}

fn row(index: u32) -> ElementId {
    ElementId::from(SharedString::from(format!("row-{index}")))
}

/// The rows the page's list holds.
fn held(w: &BrowserWindow) -> Vec<u32> {
    keyed(w).into_iter().map(|(index, _)| index).collect()
}

/// The same, each with its key.
fn keyed(w: &BrowserWindow) -> Vec<(u32, SharedString)> {
    let page = w.active().guest_page().expect("a page runs");
    let tree = page.tree();
    let rows = tree
        .walk()
        .filter(|(_, n, _)| n.kind().drawn() == Some(Element::Row));
    rows.filter_map(|(_, n, _)| {
        let key = n.props().key()?.to_owned();
        Some((n.props().row_index()?, key.into()))
    })
    .collect()
}

/// How often the page was asked for rows, and for which last.
fn told(h: &Harness, cx: &mut TestAppContext) -> (u32, u32, u32) {
    let told = h.update(cx, |w, _| button(w, "told"));
    let numbers: Vec<u32> = told
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    (numbers[0], numbers[1], numbers[2])
}

/// The rows drawn in element `area`: which, and where each begins and ends below its top.
fn rows_in(h: &Harness, cx: &mut TestAppContext, area: &'static str) -> Vec<(u32, [Pixels; 2])> {
    let held = h.update(cx, |w, _| keyed(w));
    h.frame(cx, |w, _| {
        let area = match area {
            "page" => w.find("page").bounds(),
            _ => w.within("page").find(area).bounds(),
        };
        let page = w.within("page");
        let rows = held.into_iter().map(|(i, key)| {
            let b = page.find(ElementId::from(key)).bounds();
            (i, [b.top() - area.top(), b.bottom() - area.top()])
        });
        rows.filter(|(_, [top, bottom])| *bottom > px(0.) && *top < area.size.height)
            .collect()
    })
}

/// Waits until `area` is full of rows, one after another with nothing between them, and returns
/// them as [`rows_in`] does.
async fn full(h: &Harness, cx: &mut TestAppContext, area: &'static str) -> Vec<(u32, [Pixels; 2])> {
    let height = h.frame(cx, |w, _| match area {
        "page" => w.find("page").bounds().size.height,
        _ => w.within("page").find(area).bounds().size.height,
    });
    let mut notes = pin!(cx.notifications(&h.view));
    // In steps, as the guard of `Harness::until_notified`.
    let executor = cx.executor();
    let mut guard = pin!(async move {
        for _ in 0..6 {
            executor.timer(Duration::from_secs(10)).await;
        }
    });
    loop {
        let rows = rows_in(h, cx, area);
        let one_after_another = rows
            .windows(2)
            .all(|r| r[1].0 == r[0].0 + 1 && near(r[0].1[1], r[1].1[0]));
        assert!(one_after_another, "{rows:?}");
        if let (Some(first), Some(last)) = (rows.first(), rows.last())
            && first.1[0] <= px(0.)
            && last.1[1] >= height
        {
            return rows;
        }
        let woke = std::future::poll_fn(|c| {
            if notes.as_mut().poll_next(c).is_ready() {
                return Poll::Ready(true);
            }
            guard.as_mut().poll(c).map(|_| false)
        });
        assert!(woke.await, "deadlock guard: {area} has only {rows:?}");
    }
}

/// Whether what showed is where it was: `left` before and `rows` now are what [`full`] returned.
/// The second row says so, since of the first a hair may show or not.
fn stayed(left: &[(u32, [Pixels; 2])], rows: &[(u32, [Pixels; 2])]) -> bool {
    let (row, [top, _]) = left[1];
    let now = rows.iter().find(|(r, _)| *r == row);
    now.is_some_and(|(_, [at, _])| near(*at, top))
}

/// Where the page is scrolled to, as its history entry keeps it.
fn anchor(h: &Harness, cx: &mut TestAppContext) -> rweb_flow::fenwick::ScrollAnchor {
    h.update(cx, |w, _| w.page_scroll()).expect("a page shows")
}

#[gpui_kit::test]
async fn a_long_list_holds_the_rows_near_the_view_and_draws_them_at_their_places(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        scroll_through_the_rows(cx, on).await;
    }
}

async fn scroll_through_the_rows(cx: &mut TestAppContext, on: On) {
    let page = open_list(cx, on, "/rows").await;
    let h = &page.h;
    // It holds too few for the window: it is asked for more, once.
    h.until(cx, "the first rows", |w, _| held(w).len() > 10)
        .await;
    h.frame(cx, |_, _| ());
    let (times, first, last) = told(h, cx);
    assert_eq!((times, first), (1, 0));
    assert!(last > 20 && last < 80, "{last}");
    h.frame(cx, |w, _| {
        let page = w.within("page");
        assert_eq!(page.find("list").role(), Some(gpui_kit::Role::List));
        assert_eq!(page.find("list").label(), Some("Rows"));
        assert_eq!(page.find(row(3)).role(), Some(gpui_kit::Role::ListItem));
        // There is room for all of them, by what they are said to be high.
        let list = page.find("list").bounds();
        assert!(list.size.height > px(40. * ROWS as f32), "{list:?}");
    });
    // What it says when nobody can ask for the others is not drawn.
    assert!(!says_more(h, cx));
    assert_eq!(anchor(h, cx).block, 0);

    // A place far down: it is asked for once, and the rows are there, one after another.
    wheel(h, cx, 20_000.);
    let rows = full(h, cx, "page").await;
    assert!(rows[0].0 > 400 && rows[0].0 < 550, "{rows:?}");
    let (times, first, last) = told(h, cx);
    assert_eq!(times, 2);
    let holds = h.update(cx, |w, _| held(w));
    assert_eq!(holds, (first..=last).collect::<Vec<_>>());
    assert!(holds.len() < 120, "{}", holds.len());

    // On a little: what it holds is enough, and what is drawn moves by as much.
    wheel(h, cx, 100.);
    let moved = rows_in(h, cx, "page");
    let (fifth, was) = rows[4];
    let now = moved.iter().find(|r| r.0 == fifth).unwrap().1;
    assert_eq!(now[0], was[0] - px(100.));
    assert_eq!(told(h, cx).0, 2);

    // Every row turns out higher: the first one in view stays where it is.
    let before = rows_in(h, cx, "page");
    h.update(cx, |w, cx| {
        let open = w.active().page_node("open").unwrap();
        w.click_page(w.tabs().id(0).unwrap(), open, cx);
    });
    let (top, was) = before[0];
    let mut now = was;
    let mut notes = pin!(cx.notifications(&h.view));
    while near(now[1] - now[0], was[1] - was[0]) {
        std::future::poll_fn(|c| notes.as_mut().poll_next(c)).await;
        let rows = rows_in(h, cx, "page");
        now = rows.iter().find(|r| r.0 == top).unwrap().1;
    }
    assert!(near(now[1] - now[0], was[1] - was[0] + px(30.)));
    assert!(near(now[0], was[0]), "{now:?}, {was:?}");

    // The end, then the beginning.
    h.press(cx, "end", 1);
    h.until(cx, "the last rows", |w, _| held(w).contains(&(ROWS - 1)))
        .await;
    h.press(cx, "end", 1);
    let [_, last, _, bottom] = place(h, cx, "last");
    assert!(near(last, bottom - px(8.)), "{last} of {bottom}");
    h.press(cx, "home", 1);
    h.until(cx, "the first rows", |w, _| held(w).contains(&0))
        .await;
    assert_eq!(anchor(h, cx).block, 0);
    let [top, ..] = place(h, cx, row(0));
    let [_, above, ..] = place(h, cx, "break");
    assert!(near(top, above), "{top}, {above}");
}

/// Whether the page shows what its list says of the rows it does not hold.
fn says_more(h: &Harness, cx: &mut TestAppContext) -> bool {
    h.frame(cx, |w, _| w.within("page").try_find("more").is_some())
}

/// At another size all the rows are as much higher, those too that were never drawn, and the reader is at the
/// line of the row they were at.
#[gpui_kit::test]
async fn a_long_list_at_another_size_has_every_row_at_its_place(cx: &mut TestAppContext) {
    for (on, route, area) in [
        (On::Guest, "/rows", "page"),
        (On::Guest, "/boxed", "around"),
        (On::Server, "/rows", "page"),
    ] {
        let page = open_list(cx, on, route).await;
        let h = &page.h;
        let bounds = |h: &Harness, cx: &mut TestAppContext, id: ElementId| {
            h.frame(cx, |w, _| match area {
                "page" if id == ElementId::from("page") => w.find("page").bounds(),
                _ => w.within("page").find(id).bounds(),
            })
        };
        let over = bounds(h, cx, area.into());
        h.frame(cx, |w, cx| {
            let turned = ScrollEvent {
                position: over.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-20_000.))),
                ..Default::default()
            };
            w.dispatch_event(turned.to_platform_input(), cx);
        });
        let rows = full(h, cx, area).await;
        // How far the words of a row are below the top of what it scrolls in.
        let words = |h: &Harness, cx: &mut TestAppContext, row: u32| {
            let link = SharedString::from(format!("link-{row}"));
            bounds(h, cx, link.into()).top() - bounds(h, cx, area.into()).top()
        };
        let begins: Vec<_> = rows.iter().map(|(n, _)| (*n, words(h, cx, *n))).collect();
        let (reads, y) = *begins.iter().find(|(_, y)| *y >= px(0.)).unwrap();
        let list = bounds(h, cx, "list".into()).size.height;
        let one = bounds(h, cx, row(reads)).size.height;
        let tab = h.update(cx, |w, _| w.tabs().id(0).unwrap());
        for percent in [200, 125, 50, 100] {
            let size = TextSize::of_percent(percent).unwrap();
            h.update(cx, |w, cx| w.set_text_size(tab, size, cx));
            let share = |all: Pixels| all * (f32::from(percent) / 100.);
            // In the first frame, before the page answered for any others.
            assert!(near(words(h, cx, reads), y), "{route} at {percent}");
            let high = bounds(h, cx, row(reads)).size.height;
            assert!(near(high, share(one)), "{route} at {percent}: {high:?}");
            if percent != 100 {
                // Each of the rows it holds may be a part of a pixel off.
                let all = bounds(h, cx, "list".into()).size.height;
                let rows = h.update(cx, |w, _| held(w)).len() as f32;
                let off = (all - share(list)).abs();
                assert!(off <= px(rows), "{route} at {percent}: {all:?} of {list:?}");
            }
            // Then the rows are there that this size needs, which turn out higher than they were thought to
            // be.
            full(h, cx, area).await;
            assert!(near(words(h, cx, reads), y), "{route} at {percent}");
        }
    }
}

#[gpui_kit::test]
async fn a_page_that_stopped_shows_the_rows_it_holds_and_says_that_there_are_more(
    cx: &mut TestAppContext,
) {
    let page = open_list(cx, On::Guest, "/rows").await;
    let h = &page.h;
    wheel(h, cx, 20_010.);
    let left = full(h, cx, "page").await;
    assert!(!says_more(h, cx));

    h.update(cx, |w, cx| {
        let breaks = w.active().page_node("break").unwrap();
        w.click_page(w.tabs().id(0).unwrap(), breaks, cx);
    });
    h.until(cx, "the page to stop", |w, _| {
        matches!(
            w.active().guest_phase(),
            Some(rweb_browser::guest::GuestPhase::Stopped(_))
        )
    })
    .await;
    // What the user reads is where it was below the banner that says so, and there is no room for
    // others.
    let mut rows = full(h, cx, "page").await;
    let banner = h.frame(cx, |w, _| w.find("page-banner").bounds().size.height);
    // It is the browser's, and in the page area: it goes with the size of the text there.
    let tab = h.update(cx, |w, _| w.tabs().id(0).unwrap());
    for (percent, high) in [(50, banner / 2.), (100, banner)] {
        let size = TextSize::of_percent(percent).unwrap();
        h.update(cx, |w, cx| w.set_text_size(tab, size, cx));
        let now = h.frame(cx, |w, _| w.find("page-banner").bounds().size.height);
        assert!(near(now, high), "{percent}: {now:?}");
    }
    for (_, at) in &mut rows {
        *at = at.map(|y| y - banner);
    }
    assert!(stayed(&left, &rows), "{left:?}, {rows:?}");
    assert!(says_more(h, cx));
    let holds = h.update(cx, |w, _| held(w)).len();
    let height = h.frame(cx, |w, _| {
        w.within("page").find("list").bounds().size.height
    });
    assert!(height < px(100. * holds as f32), "{height}");
    // Scrolled on, nobody is asked for more.
    h.press(cx, "end", 1);
    h.frame(cx, |_, _| ());
    assert_eq!(h.update(cx, |w, _| held(w)).len(), holds);
}

#[gpui_kit::test]
async fn while_rows_are_on_their_way_there_is_empty_room_and_only_the_last_place_is_asked_for(
    cx: &mut TestAppContext,
) {
    let page = open_list(cx, On::Server, "/rows").await;
    let h = &page.h;
    let (_, gate) = page.server.as_ref().unwrap();
    h.until(cx, "the first rows", |w, _| held(w).len() > 10)
        .await;
    let before = told(h, cx).0;
    let holds = h.update(cx, |w, _| held(w));

    // The server's answers are held.
    let held_back = gate.acquire().await.unwrap();
    wheel(h, cx, 8_000.);
    cx.run_until_parked();
    assert_eq!(rows_in(h, cx, "page"), [], "nothing at a wrong place");
    for _ in 0..3 {
        wheel(h, cx, 6_000.);
        assert_eq!(rows_in(h, cx, "page"), []);
    }
    assert_eq!(
        h.update(cx, |w, _| held(w)),
        holds,
        "the page knows of nothing yet"
    );
    let place = anchor(h, cx);
    assert!(place.block > 0);

    // They come: of the places passed only the first, asked for at once, and the last are.
    drop(held_back);
    let rows = full(h, cx, "page").await;
    assert_eq!(told(h, cx).0, before + 2);
    // Neither answer moved the view.
    assert_eq!(anchor(h, cx), place);
    assert_eq!(rows[0].0 as usize + 1, place.block);
    assert!(near(rows[0].1[0], -px(place.offset.to_px())));
}

#[gpui_kit::test]
async fn a_long_list_in_a_container_scrolls_there_and_holds_what_the_container_needs(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        scroll_the_rows_in_a_container(cx, on).await;
    }
}

async fn scroll_the_rows_in_a_container(cx: &mut TestAppContext, on: On) {
    let page = open_list(cx, on, "/boxed").await;
    let h = &page.h;
    let turn = |cx: &mut TestAppContext, down: f32| {
        h.frame(cx, |w, cx| {
            let by = ScrollDelta::Pixels(point(px(0.), px(-down)));
            w.within("page").scroll("around", by, cx);
        });
        h.frame(cx, |_, _| ());
    };
    full(h, cx, "around").await;
    for down in [1_000., 10_000., 20_000., -7_000.] {
        turn(cx, down);
        let rows = full(h, cx, "around").await;
        let holds = h.update(cx, |w, _| held(w));
        // Three heights of the container on both sides of it, at the most.
        assert!(holds.len() < 60, "{} rows for {}", holds.len(), rows.len());
    }
    assert_eq!(anchor(h, cx).block, 0, "the page is where it was");
    assert_eq!(anchor(h, cx).offset.floor_px(), 0);
}

#[gpui_kit::test]
async fn a_list_a_disclosure_hides_asks_for_rows_while_it_shows(cx: &mut TestAppContext) {
    for on in On::BOTH {
        open_and_close_the_list(cx, on).await;
    }
}

async fn open_and_close_the_list(cx: &mut TestAppContext, on: On) {
    const HOVERED: u32 = 0xddee_ffff;
    let page = open_list(cx, on, "/folds").await;
    let h = &page.h;
    let turn = |cx: &mut TestAppContext, down: f32| {
        h.frame(cx, |w, cx| {
            let by = ScrollDelta::Pixels(point(px(0.), px(-down)));
            w.within("page").scroll("around", by, cx);
        });
        h.frame(cx, |_, _| ());
    };
    let has_no_work = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        h.update(cx, |w, _| !w.active().guest_page().unwrap().has_work())
    };
    let is_open = |cx: &mut TestAppContext, id: &str| {
        let open = rweb_view::ControlValue::Checked(true);
        h.update(cx, |w, _| shown(w, id) == Some(open))
    };

    // Closed, it needs no rows wherever the container is.
    for down in [500., -500.] {
        turn(cx, down);
        assert!(has_no_work(cx));
    }
    assert_eq!(told(h, cx).0, 0);

    // Open, it does as any other. A row looks as the page says, and what is open in one takes its
    // room.
    h.click(cx, "open");
    turn(cx, 10_000.);
    let rows = full(h, cx, "around").await;
    assert!(told(h, cx).0 > 0);
    let (row, [top, bottom]) = rows[2];
    let id = SharedString::from(format!("open-{row}"));
    h.click(cx, ElementId::from(id.clone()));
    assert!(is_open(cx, &id));
    let more = full(h, cx, "around").await;
    let (_, [_, below]) = *more.iter().find(|(r, _)| *r == row).unwrap();
    assert!(near(below, bottom + px(100.)), "{top} to {below}");
    let key: &'static str = format!("row-{row}").leak();
    h.frame(cx, |w, cx| w.within("page").hover(key, cx));
    h.frame(cx, |w, _| assert!(has_background(w, key, HOVERED)));

    // The row goes and comes back, with nothing open in it.
    for down in [10_000., -10_000.] {
        turn(cx, down);
        full(h, cx, "around").await;
    }
    assert!(h.update(cx, |w, _| held(w)).contains(&row));
    assert!(!is_open(cx, &id));

    // Closed again: the container shows what is below the list, and nothing is asked for.
    assert!(has_no_work(cx));
    let before = told(h, cx);
    h.press(cx, "o", 1);
    assert!(!is_open(cx, "open"));
    for down in [-10_000., 700., 10_000.] {
        turn(cx, down);
        assert!(has_no_work(cx));
    }
    assert_eq!(told(h, cx), before);
}

#[gpui_kit::test]
async fn a_page_whose_list_is_closed_is_at_no_row_of_it(cx: &mut TestAppContext) {
    let page = open_list(cx, On::Guest, "/closed").await;
    let h = &page.h;
    h.press(cx, "o", 1);
    wheel(h, cx, 4_000.);
    full(h, cx, "page").await;
    assert!(anchor(h, cx).block > 50);
    // The page is shorter than that without it: it is at its end, and in no row.
    h.press(cx, "o", 1);
    h.frame(cx, |w, _| {
        assert!(w.within("page").try_find("list").is_none());
    });
    let at = anchor(h, cx);
    assert_eq!(at.block, 0);
    assert!(at.offset.floor_px() > 0);
    wheel(h, cx, 100.);
    assert_eq!(anchor(h, cx), at);
}

#[gpui_kit::test]
async fn a_page_gone_back_to_shows_the_row_it_was_left_at(cx: &mut TestAppContext) {
    let page = open_list(cx, On::Guest, "/rows").await;
    let h = &page.h;
    h.until(cx, "the first rows", |w, _| held(w).len() > 10)
        .await;
    wheel(h, cx, 9_000.);
    full(h, cx, "page").await;
    wheel(h, cx, 9_000.);
    let left = full(h, cx, "page").await;

    let scripted = &page.scripted;
    scripted.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    fixture::serve_page(scripted, "/rows", "/rows", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    // It begins with its first rows again, and is asked for those of the place.
    let rows = full(h, cx, "page").await;
    assert!(stayed(&left, &rows), "{left:?}, {rows:?}");
}

#[gpui_kit::test]
async fn an_order_far_down_the_example_s_archive_is_opened_and_come_back_to(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        open_an_order_of_the_archive(cx, on).await;
    }
}

async fn open_an_order_of_the_archive(cx: &mut TestAppContext, on: On) {
    use rweb_example_orders::archive::ARCHIVED;
    let (_rt, origin, _gate) = serve_gated_example(on, "/no/such/address");
    let h = open(cx, network());
    h.update(cx, |w, cx| w.submit(&format!("{origin}/archive"), cx));
    h.ready(cx).await;
    wheel(&h, cx, 300_000.);
    let left = full(&h, cx, "page").await;
    assert!(left[0].0 > 5_000 && left[0].0 < 8_000, "{left:?}");
    assert!(h.update(cx, |w, _| held(w)).len() < 120);

    let number = ARCHIVED - left[3].0;
    h.frame(cx, |w, cx| {
        let link = ElementId::from(SharedString::from(format!("order-{number}")));
        w.within("page").click(link, cx);
    });
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), format!("Archived order #{number}"));
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    let rows = full(&h, cx, "page").await;
    assert!(stayed(&left, &rows), "{left:?}, {rows:?}");
}

/// The browser's network, for one that says it reads the view vocabulary up to `level`.
struct Reads {
    network: Rc<dyn Fetcher>,
    level: u32,
}

impl Fetcher for Reads {
    fn fetch(
        &self,
        mut request: rweb_runtime::transport::Request,
    ) -> LocalFuture<Result<rweb_runtime::transport::Response, rweb_runtime::transport::FetchError>>
    {
        use rweb_protocol::http::{MEDIA_FRAME, accept_level};
        for (name, value) in &mut request.headers {
            if name == "accept" && value.starts_with(MEDIA_FRAME) {
                *value = accept_level(self.level);
            }
        }
        self.network.fetch(request)
    }
}

/// What is drawn of a row: which, where, and the words of its link.
type Drawn = (u32, [Pixels; 2], String);

/// The archive, run `on`, in a browser that says it reads the view vocabulary up to `level`: what
/// it draws a little down, where new rows came, and far down; and how many bytes its first frame
/// took.
async fn the_archive_in(cx: &mut TestAppContext, on: On, level: u32) -> ([Vec<Drawn>; 3], usize) {
    use rweb_example_orders::archive::ARCHIVED;
    use rweb_runtime::transport::TransferKind;
    let (_rt, origin, _gate) = serve_gated_example(on, "/no/such/address");
    let network = network();
    let h = open(cx, Rc::new(Reads { network, level }));
    h.update(cx, |w, cx| w.submit(&format!("{origin}/archive"), cx));
    h.ready(cx).await;
    let mut drawn = Vec::new();
    for down in [300., 900., 300_000.] {
        wheel(&h, cx, down);
        let rows = full(&h, cx, "page").await;
        drawn.push(h.frame(cx, |w, _| {
            let page = w.within("page");
            let words = |row| {
                let link = SharedString::from(format!("order-{}", ARCHIVED - row));
                let link = page.find(ElementId::from(link));
                link.label().unwrap_or_default().to_owned()
            };
            let rows = rows.iter().map(|(row, at)| (*row, *at, words(*row)));
            rows.collect()
        }));
    }
    let tab = h.update(cx, |w, _| {
        let page = w.active().guest_page().expect("a page runs");
        assert_eq!(page.banner(), None);
        rweb_browser::devtools::Snapshot::of(w.active())
    });
    assert_eq!(tab.frames_replaced, 0, "the first frame was the page's own");
    let first = tab.transfers.iter().find_map(|e| match e.kind {
        TransferKind::Frame {
            kind: "first frame",
            bytes,
        } => Some(bytes),
        _ => None,
    });
    let drawn = drawn.try_into().expect("three places");
    (drawn, first.expect("the server sent it"))
}

#[gpui_kit::test]
async fn a_list_is_drawn_alike_whether_its_rows_come_as_templates_or_not(cx: &mut TestAppContext) {
    use rweb_view::template;
    for on in On::BOTH {
        // Of the page that is a guest it is the server's first frame that has none: the guest's own
        // has, and takes that one over as the same page.
        let (plain, bytes) = the_archive_in(cx, on, template::LEVEL - 1).await;
        let (drawn, fewer) = the_archive_in(cx, on, template::LEVEL).await;
        assert!(
            fewer < bytes,
            "{on:?}: the rows came as {fewer} and {bytes} bytes"
        );
        assert_eq!(drawn, plain, "{on:?}");
        for rows in &drawn {
            assert!(rows.len() > 10, "{on:?}: {rows:?}");
            for (row, _, words) in rows {
                let number = rweb_example_orders::archive::ARCHIVED - row;
                assert_eq!(*words, format!("Order #{number}"), "{on:?}");
            }
        }
        let far = drawn[2][0].0;
        assert!(far > 5_000 && far < 8_000, "{on:?}: {far}");
    }
}
