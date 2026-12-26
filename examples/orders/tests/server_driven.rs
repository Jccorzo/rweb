//! The interactive pages from their one source, run in either place: as the example's guest
//! modules in the client, and driven by their server (their logic on the server, their events
//! sent up). One test body drives both over loopback, and every step shows the same frame:
//! the clicks of the actions page, and the delivery form as a user fills it in, types on while
//! its save waits, and saves it; an order's items, where most of what the user does is carried
//! out from what the page declared, with no call and no request; and its shipping, whose menu and
//! dialog are too, and whose timers call it. The page of an order's parcel runs on the server only,
//! and changes there. The transfer log of the server-driven one shows no module announced, asked
//! for or received; a submit whose answer is lost is saved once.

// Only part of it is used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use rweb::meta::Runs;
use rweb_example_orders::db::{self, LockedRow, delivery_row};
use rweb_example_orders::models::Step;
use rweb_example_orders::orders::{QUIET, SAID, TICK};
use rweb_protocol::server_page::PAGE_PATH;
use rweb_runtime::guest::{GuestPage, GuestState};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::transport::{
    FetchError, FetchErrorKind, Fetcher, LocalFuture, Request, Response, TransferKind,
};
use rweb_server::http::ServerConfig;
use rweb_view::behaviour::Keystroke;
use rweb_view::overlay::OverlayKey;
use rweb_view::{Action, ControlValue};
use support::{
    On, Running, Untouched, actions_guest, guest_click, guest_text, keyed, page_in, page_on,
    runtime, server_driven, server_with,
};

const ACTIONS: &str = "/orders/{id}/actions";
const DELIVERY: &str = "/orders/{id}/delivery";
const ITEMS: &str = "/orders/{id}/items";
const PARCEL: &str = "/orders/{id}/parcel";
const SHIPPING: &str = "/orders/{id}/shipping";

/// The steps every producer takes: a click, or none (the page as it started).
const STEPS: [Option<&str>; 5] = [
    None,
    Some("refresh"),
    // Order 2 is shipped: the server function refuses to cancel it.
    Some("cancel"),
    Some("refresh"),
    Some("cancel"),
];

/// The one test body: takes every step on `page`; the frame and the status text after each.
async fn frames(page: &GuestPage) -> Vec<(String, Vec<u8>)> {
    let mut frames = Vec::new();
    for step in STEPS {
        if let Some(key) = step {
            guest_click(page, keyed(&page.tree(), key)).await;
        }
        assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
        frames.push((guest_text(page, "status"), page.tree().snapshot()));
    }
    frames
}

#[tokio::test]
async fn one_source_shows_the_same_frames_as_a_guest_and_driven_by_its_server() {
    let guest_run = Running::start(server_with(ServerConfig::default())).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let guest = actions_guest(&rt, &guest_run.origin(), 2).await;
    let as_guest = frames(&guest).await;

    let config = ServerConfig::default().with_page_runs(ACTIONS, Runs::Server);
    let server_run = Running::start(server_with(config)).await;
    let rt = runtime(Rc::new(NativeFetcher::default())).with_guest_engine(Rc::new(Untouched));
    let (page, load) = server_driven(&rt, &server_run.origin(), ACTIONS, 2).await;
    let on_server = frames(&page).await;

    // The steps did something: each click changed what the page says.
    let said: Vec<&str> = as_guest.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(said[0], "Order #2");
    assert!(said.windows(2).all(|w| w[0] != w[1]), "{said:?}");
    for (step, (a, b)) in STEPS.iter().zip(as_guest.iter().zip(&on_server)) {
        assert_eq!(a.0, b.0, "after {step:?}");
        assert_eq!(a.1, b.1, "after {step:?}: the frames differ");
    }

    // No page code: the page's stream carried none, and nothing asked for any.
    let exchanges = page.context().stats.log();
    for e in load.iter().chain(&exchanges) {
        match &e.kind {
            TransferKind::Request { url } | TransferKind::Answer { url, .. } => {
                assert!(!url.contains("/_rweb/guest"), "{url}");
                assert!(!url.contains("/_rweb/rpc"), "{url}");
            }
            TransferKind::Frame { kind, .. } => {
                assert!(!kind.contains("guest"), "the stream carried a {kind} frame");
            }
            _ => {}
        }
    }
    // One events request per click, and nothing else.
    let asked: Vec<&str> = exchanges
        .iter()
        .filter_map(|e| match &e.kind {
            TransferKind::Request { url } => Some(url.as_str()),
            _ => None,
        })
        .collect();
    let url = format!("{}{PAGE_PATH}", server_run.origin());
    assert_eq!(asked, vec![url.as_str(); STEPS.iter().flatten().count()]);
}

// ---- the delivery form ----------------------------------------------------------------------

/// What a step of the form showed: its name, the page's own frame, and what each control
/// showed the user.
type Shown = (&'static str, Vec<u8>, Vec<ControlValue>);

const CONTROLS: [&str; 4] = ["recipient", "note", "gift", "window"];

fn act(page: &GuestPage, key: &str, action: impl FnOnce(rweb_view::NodeId) -> Action) -> bool {
    let node = keyed(&page.tree(), key);
    page.driver().act(action(node)).unwrap()
}

fn types(page: &GuestPage, key: &str, text: &str) {
    act(page, key, Action::Focus);
    let text = text.to_owned();
    assert!(act(page, key, |node| Action::Edit { node, text }));
}

fn shows(page: &GuestPage, key: &str) -> ControlValue {
    page.driver().shown(keyed(&page.tree(), key)).unwrap()
}

/// Drives `page` until its outcome says `text`, with work still to do. Fails after a guard of
/// 30 s, if it never says anything.
async fn says(page: &GuestPage, mut settling: Pin<&mut impl Future<Output = ()>>, text: &str) {
    let said = std::future::poll_fn(|cx| {
        assert!(settling.as_mut().poll(cx).is_pending(), "nothing waited");
        match guest_text(page, "outcome").as_str() {
            "" => Poll::Pending,
            said => {
                assert_eq!(said, text);
                Poll::Ready(())
            }
        }
    });
    let guard = tokio::time::timeout(Duration::from_secs(30), said).await;
    guard.expect("deadlock guard: waited 30 s");
}

/// The one test body: the form as a user fills it in and saves it, and what it showed at each
/// step. `row` is the order's row in the store: its save waits while the test holds it.
async fn filled_and_saved(page: &GuestPage, row: &LockedRow) -> Vec<Shown> {
    let mut steps: Vec<Shown> = Vec::new();
    let mut step = |name| {
        assert!(page.banner().is_none(), "{name}: {:?}", page.banner());
        let controls = CONTROLS.map(|key| shows(page, key)).to_vec();
        steps.push((name, page.tree().snapshot(), controls));
    };
    step("the form as it starts");
    types(page, "recipient", "Ada");
    page.settle().await;
    step("a recipient, reported when its field is left");
    types(page, "note", "Ring");
    page.settle().await;
    step("a note, reported with the submit");
    guest_click(page, keyed(&page.tree(), "gift")).await;
    step("gift wrap");
    let evening = "evening".to_owned();
    act(page, "window", |node| Action::Choose {
        node,
        value: evening,
    });
    page.settle().await;
    step("a delivery window");

    // Submitted, and the save waits: the page says so, and the user types on.
    let held = row.lock().await;
    assert!(page.click(keyed(&page.tree(), "save")));
    let mut settling = std::pin::pin!(page.settle());
    says(page, settling.as_mut(), "Saving…").await;
    step("the save waits");
    assert!(
        !page.click(keyed(&page.tree(), "save")),
        "the button is busy"
    );
    types(page, "note", "Ring twice");
    types(page, "recipient", "Ada Lovelace");
    act(page, "recipient", |_| Action::Blur);
    drop(held);
    settling.await;
    step("saved, after more was typed");
    assert_eq!(guest_text(page, "outcome"), "Saved.");

    assert_eq!(note_of(row).await, "Ring");

    // What was typed since goes with the next submit.
    guest_click(page, keyed(&page.tree(), "save")).await;
    step("saved again");
    assert_eq!(note_of(row).await, "Ring twice");
    steps
}

/// The note the store keeps for the courier.
async fn note_of(row: &LockedRow) -> String {
    let row = row.lock().await;
    row.details
        .as_ref()
        .map(|d| d.note.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn the_form_shows_the_same_frames_as_a_guest_and_driven_by_its_server() {
    let mut shown = Vec::new();
    for on in On::BOTH {
        let running = Running::start(server_with(on.config(ServerConfig::default()))).await;
        let network = Rc::new(NativeFetcher::default());
        let page = page_on(on, network, &running.origin(), DELIVERY, 1).await;
        shown.push(filled_and_saved(&page, &delivery_row(1)).await);
    }
    let (as_guest, on_server) = (&shown[0], &shown[1]);
    assert_eq!(as_guest.len(), on_server.len());
    for (a, b) in as_guest.iter().zip(on_server) {
        assert_eq!(a.2, b.2, "after {}: what the user sees differs", a.0);
        assert_eq!(a.1, b.1, "after {}: the frames differ", a.0);
    }
    // Nothing typed was lost or taken back.
    let last = &as_guest.last().unwrap().2;
    let text = |t: &str| ControlValue::Text(t.to_owned());
    assert_eq!(last[..2], [text("Ada Lovelace"), text("Ring twice")]);
}

/// A fetcher that loses the answer to an events request when the test says so: its server took
/// the request, and the client hears nothing of it.
struct Loses {
    inner: NativeFetcher,
    next: Rc<Cell<bool>>,
}

impl Fetcher for Loses {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let lose = request.url.ends_with(PAGE_PATH) && self.next.take();
        let answer = self.inner.fetch(request);
        Box::pin(async move {
            match answer.await {
                Ok(_) if lose => Err(FetchError::new(
                    FetchErrorKind::Other,
                    "the connection was reset",
                )),
                answer => answer,
            }
        })
    }
}

#[tokio::test]
async fn a_submit_whose_answer_is_lost_is_saved_once() {
    let config = On::Server.config(ServerConfig::default());
    let running = Running::start(server_with(config)).await;
    let lose = Rc::new(Cell::new(false));
    let network = Rc::new(Loses {
        inner: NativeFetcher::default(),
        next: lose.clone(),
    });
    let page = page_on(On::Server, network, &running.origin(), DELIVERY, 42).await;
    types(&page, "recipient", "Barbara");
    let morning = "morning".to_owned();
    act(&page, "window", |node| Action::Choose {
        node,
        value: morning,
    });
    page.settle().await;

    // The answer is lost while the save waits; the request goes again, and what it shows is the
    // page as it is now, with the save still under way.
    let row = delivery_row(42);
    let held = row.lock().await;
    let before = requests(&page);
    lose.set(true);
    assert!(page.click(keyed(&page.tree(), "save")));
    let mut settling = std::pin::pin!(page.settle());
    says(&page, settling.as_mut(), "Saving…").await;
    assert_eq!(requests(&page), before + 2, "asked for once more");
    drop(held);
    settling.await;
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
    assert_eq!(guest_text(&page, "outcome"), "Saved.");
    assert_eq!(row.lock().await.saves, 1, "saved once");
    let barbara = ControlValue::Text("Barbara".to_owned());
    assert_eq!(shows(&page, "recipient"), barbara);
}

/// The requests `page` made.
fn requests(page: &GuestPage) -> usize {
    let log = page.context().stats.log();
    log.iter()
        .filter(|e| matches!(e.kind, TransferKind::Request { .. }))
        .count()
}

// ---- what the browser carries out by itself --------------------------------------------------

/// A page and the clock its runtime reads, turned by hand.
struct Clocked {
    page: GuestPage,
    now: Rc<Cell<Duration>>,
}

impl Clocked {
    /// The key a press of `key` clicks a node of, if any.
    fn key(&self, key: &str, secondary: bool) -> Option<String> {
        let stroke = Keystroke {
            key,
            secondary,
            ..Keystroke::default()
        };
        let tree = self.page.tree();
        let node = self.page.driver().controls().shortcut(&tree, &stroke)?;
        tree.get(node)?.props().key().map(str::to_owned)
    }

    /// Whether the node of `key` is hidden.
    fn hides(&self, key: &str) -> bool {
        let tree = self.page.tree();
        let hidden = self.page.driver().controls().hidden(&tree);
        hidden.contains(&keyed(&tree, key))
    }

    /// The page's code was called this often, and this many requests were made for it.
    fn asked(&self) -> (u64, usize) {
        (self.page.driver().calls(), requests(&self.page))
    }
}

/// The one test body: an order's items as a user finds and packs them.
async fn found_and_packed(p: &Clocked) -> Steps {
    let page = &p.page;
    let start = p.asked();
    let mut steps = Vec::new();
    let mut step = |name| {
        assert!(page.banner().is_none(), "{name}: {:?}", page.banner());
        steps.push((name, page.tree().snapshot(), p.asked().0 - start.0));
    };
    step("the page as it starts");
    assert!(p.hides("returns"));
    assert!(page.click(keyed(&page.tree(), "more")));
    assert!(!page.driver().has_work(), "nothing to tell");
    assert!(!p.hides("returns"));
    assert_eq!(p.asked(), start);
    step("the words on returns shown");

    // Each letter puts the report off, and one is sent once the user paused.
    let find = keyed(&page.tree(), "find");
    page.driver().act(Action::Focus(find)).unwrap();
    let mut at = Duration::ZERO;
    for text in ["c", "cu", "cup"] {
        at += QUIET / 2;
        p.now.set(at);
        let text = text.to_owned();
        page.driver()
            .act(Action::Edit { node: find, text })
            .unwrap();
        assert!(!page.driver().tick());
        assert_eq!(page.driver().next_due(), Some(QUIET));
    }
    assert_eq!(p.asked(), start);
    step("typed, not told");
    p.now.set(at + QUIET);
    assert!(page.driver().tick(), "the user paused");
    page.settle().await;
    step("told once");
    assert_eq!(guest_text(page, "looked"), "Looked 1 times.");
    assert_eq!(guest_text(page, "found"), "Blue cupRed cup");

    // A letter is text where the user types, and a button's key anywhere else.
    assert_eq!(p.key("p", false), None);
    page.driver().act(Action::Blur).unwrap();
    let pack = p.key("p", false).expect("the page bound it");
    assert_eq!(pack, "pack");
    guest_click(page, keyed(&page.tree(), &pack)).await;
    step("one packed, by its key");
    assert_eq!(guest_text(page, "packed"), "Packed 1 of 5.");
    page.driver().act(Action::Focus(find)).unwrap();
    let all = p.key("Enter", true).expect("a key that types nothing");
    assert_eq!(all, "pack-all");
    guest_click(page, keyed(&page.tree(), &all)).await;
    step("all packed, by theirs");
    assert_eq!(guest_text(page, "packed"), "Packed 5 of 5.");
    // Both buttons are disabled now, and so are their keys.
    page.driver().act(Action::Blur).unwrap();
    assert_eq!((p.key("p", false), p.key("Enter", true)), (None, None));
    assert!(!p.hides("returns"), "as the user left it");
    steps
}

/// What each step of a page showed: its name, the page's own frame, and how often its code was
/// called by then.
type Steps = Vec<(&'static str, Vec<u8>, u64)>;

/// Runs `body` on order 1's page at `route` in either place, which show the same frames after the
/// same calls: the steps they both took.
async fn alike(route: &str, body: impl AsyncFn(&Clocked) -> Steps) -> Steps {
    let mut shown = Vec::new();
    for on in On::BOTH {
        let running = Running::start(server_with(on.config(ServerConfig::default()))).await;
        let now = Rc::new(Cell::new(Duration::ZERO));
        let clock = now.clone();
        let rt =
            runtime(Rc::new(NativeFetcher::default())).with_clock(Rc::new(move || clock.get()));
        let page = page_in(on, rt, &running.origin(), route, 1).await;
        shown.push(body(&Clocked { page, now }).await);
    }
    let (as_guest, on_server) = (&shown[0], &shown[1]);
    assert_eq!(as_guest.len(), on_server.len());
    for (a, b) in as_guest.iter().zip(on_server) {
        assert_eq!(a.1, b.1, "after {}: the frames differ", a.0);
        assert_eq!(a.2, b.2, "after {}: the calls differ", a.0);
    }
    shown.swap_remove(0)
}

#[tokio::test]
async fn what_a_page_declares_is_carried_out_alike_as_a_guest_and_driven_by_its_server() {
    let steps = alike(ITEMS, found_and_packed).await;
    assert_eq!(steps.last().unwrap().2, 3, "one look, two buttons");
}

// ---- what a page shows over itself, and its timers ------------------------------------------

impl Clocked {
    /// The user presses `key`, which does something in what is open.
    fn press(&self, key: &str) {
        let tree = self.page.tree();
        let key = OverlayKey::named(key).expect("a key that may do something");
        let action = self.page.driver().controls().overlay_key(&tree, key);
        let action = action.expect("it does something");
        self.page.driver().act(action).unwrap();
    }

    /// The user activates what has the focus.
    fn activate(&self) {
        let node = self.page.driver().controls().focus().node();
        assert!(self.page.click(node.expect("something has the focus")));
    }

    /// The keys of what is open, in the order it was opened, and of what has the focus.
    fn over(&self) -> (Vec<String>, String) {
        let tree = self.page.tree();
        let key = |id| tree.get(id).unwrap().props().key().unwrap().to_owned();
        let controls = self.page.driver().controls();
        let open = controls.open_overlays().map(key).collect();
        let focus = controls.focus().node();
        (open, focus.map(key).unwrap_or_default())
    }

    /// `time` passes, and what is due by then is done.
    async fn passes(&self, time: Duration) {
        self.now.set(self.now.get() + time);
        self.page.driver().tick();
        self.page.settle().await;
    }
}

/// The one test body: a parcel held, sent back after a question, and followed for a while.
async fn held_and_sent_back(p: &Clocked) -> Steps {
    let page = &p.page;
    let start = p.asked();
    let mut steps = Vec::new();
    let mut step = |name| {
        assert!(page.banner().is_none(), "{name}: {:?}", page.banner());
        steps.push((name, page.tree().snapshot(), p.asked().0 - start.0));
    };
    let over = |open: &[&str], focus: &str| {
        let open = open.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(p.over(), (open, focus.to_owned()));
    };
    let node = |key: &str| keyed(&page.tree(), key);
    step("the page as it starts");

    // The menu is walked with the keys, and an item of it asks a question over the page. None of it
    // is the page's to hear of.
    page.driver().act(Action::Focus(node("more"))).unwrap();
    p.activate();
    over(&["choices"], "hold");
    p.press("End");
    over(&["choices"], "order");
    p.press("s");
    over(&["choices"], "return");
    p.activate();
    over(&["sure"], "keep");
    // The rest of the page waits for the answer.
    assert!(!page.click(node("follow")));
    p.press("Escape");
    over(&[], "more");
    // The button that says no does the same.
    p.activate();
    p.press("ArrowDown");
    p.activate();
    over(&["sure"], "keep");
    p.activate();
    over(&[], "more");
    assert!(!page.driver().has_work(), "nothing to tell");
    assert_eq!(p.asked(), start);
    step("asked, and answered with no");

    // An item that does something is a click like any other.
    p.activate();
    p.activate();
    page.settle().await;
    over(&[], "more");
    assert_eq!(guest_text(page, "place"), "It is held at the river depot.");
    assert_eq!(guest_text(page, "said"), "The depot keeps it for a week.");
    step("held");

    // What it says goes by itself, that long after the last of it.
    p.passes(SAID / 2).await;
    page.driver().act(Action::Focus(node("more"))).unwrap();
    p.activate();
    p.press("ArrowDown");
    p.activate();
    guest_click(page, node("back")).await;
    over(&[], "more");
    assert_eq!(guest_text(page, "place"), "It is on its way back.");
    step("sent back");
    p.passes(SAID / 2).await;
    assert_eq!(guest_text(page, "said"), "The carrier knows.");
    assert_eq!(page.driver().next_due(), Some(SAID / 2));
    p.passes(SAID / 2).await;
    assert_eq!(guest_text(page, "said"), "");
    assert_eq!(page.driver().next_due(), None);
    step("said and gone");

    // The seconds count while the page is in front, and one more for all that passed when it was
    // not.
    guest_click(page, node("follow")).await;
    for _ in 0..2 {
        p.passes(TICK).await;
    }
    assert_eq!(guest_text(page, "followed"), "Followed for 2 s.");
    page.driver().set_shown(false);
    let before = p.asked();
    p.passes(TICK * 30).await;
    assert_eq!(page.driver().next_due(), None);
    assert_eq!(p.asked(), before);
    page.driver().set_shown(true);
    p.passes(Duration::ZERO).await;
    assert_eq!(guest_text(page, "followed"), "Followed for 3 s.");
    step("followed, and left for a while");
    guest_click(page, node("follow")).await;
    assert_eq!(page.driver().next_due(), None);
    assert_eq!(guest_text(page, "follow"), "Follow it");
    step("not followed any more");
    steps
}

#[tokio::test]
async fn what_shows_over_a_page_and_its_timers_are_alike_as_a_guest_and_driven_by_its_server() {
    let steps = alike(SHIPPING, held_and_sent_back).await;
    assert_eq!(steps[1].2, 0, "the dialog and the menu are the browser's");
    assert_eq!(steps[0].1, steps[1].1, "the page's own view did not change");
}

// ---- an order's parcel ----------------------------------------------------------------------

/// Waits for what `page` draws by itself until it says that its parcel is at `step`.
async fn comes_to(page: &GuestPage, step: Step) {
    while guest_text(page, "step") != step.says() {
        assert!(page.watches(), "{:?}", page.banner());
        page.listen().await;
        page.settle().await;
    }
}

#[tokio::test]
async fn a_parcel_that_moves_on_does_so_on_every_page_that_shows_it() {
    // No page is declared to run here but this one, which says so itself.
    let running = Running::start(server_with(ServerConfig::default())).await;
    let rt = runtime(Rc::new(NativeFetcher::default())).with_guest_engine(Rc::new(Untouched));
    let (page, _) = server_driven(&rt, &running.origin(), PARCEL, 901).await;
    let (other, _) = server_driven(&rt, &running.origin(), PARCEL, 901).await;
    for p in [&page, &other] {
        assert_eq!(guest_text(p, "step"), Step::Waiting.says());
        assert!(!p.has_work(), "it waits, and does nothing");
    }
    assert_eq!(db::move_parcel(901), Some(Step::Packed));
    comes_to(&page, Step::Packed).await;
    comes_to(&other, Step::Packed).await;

    // The clock of the example moves the parcels somebody looks at.
    assert_eq!(db::parcel(902), Some(Step::Waiting));
    db::move_watched_parcels();
    assert_eq!(db::parcel(901), Some(Step::Sent));
    assert_eq!(db::parcel(902), Some(Step::Waiting));

    // A click on one page shows on both, and after the last step neither waits for more.
    comes_to(&page, Step::Sent).await;
    guest_click(&page, keyed(&page.tree(), "move")).await;
    assert_eq!(guest_text(&page, "step"), Step::Delivered.says());
    comes_to(&other, Step::Delivered).await;
    other.listen().await;
    assert!(!page.watches() && !other.watches());
    assert_eq!(page.tree().snapshot(), other.tree().snapshot());
    assert!(!page.click(keyed(&page.tree(), "move")), "it is there");
    assert_eq!(db::move_parcel(901), Some(Step::Delivered));
    assert_eq!(db::move_parcel(1000), None);
}
