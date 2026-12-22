//! The interactive pages from their one source, run in either place: as the example's guest
//! module in the client, and driven by their server (their logic on the server, their events
//! sent up). One test body drives both over loopback, and every step shows the same frame:
//! the clicks of the actions page, and the delivery form as a user fills it in, types on while
//! its save waits, and saves it. The transfer log of the server-driven one shows no module
//! announced, asked for or received; a submit whose answer is lost is saved once.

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
use rweb_example_orders::db::{LockedRow, delivery_row};
use rweb_protocol::server_page::PAGE_PATH;
use rweb_runtime::guest::{GuestPage, GuestState};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response, TransferKind};
use rweb_server::http::ServerConfig;
use rweb_view::{Action, ControlValue};
use support::{
    On, Running, Untouched, actions_guest, guest_click, guest_text, keyed, page_on, runtime,
    server_driven, server_with,
};

const ACTIONS: &str = "/orders/{id}/actions";
const DELIVERY: &str = "/orders/{id}/delivery";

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
                Ok(_) if lose => Err(FetchError("the connection was reset".to_owned())),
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
