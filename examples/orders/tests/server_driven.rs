//! The actions page from its one source, run in either place: as the example's guest module in
//! the client, and driven by its server (its logic on the server, its events sent up). One
//! test body drives both over loopback, and every step shows the same frame. The transfer log
//! of the server-driven one shows no module announced, asked for or received.

// Only part of it is used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::rc::Rc;

use rweb::meta::Runs;
use rweb_protocol::server_page::PAGE_PATH;
use rweb_runtime::Runtime;
use rweb_runtime::guest::{
    GuestEngine, GuestModule, GuestPage, GuestPageInfo, GuestState, StopReason, VerifiedModule,
};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::server_page::ServerPageStart;
use rweb_runtime::tab::{HeldRuns, TabState};
use rweb_runtime::transport::{LocalFuture, TransferEvent, TransferKind};
use rweb_server::http::ServerConfig;
use support::{Running, actions_guest, guest_click, guest_text, keyed, runtime, server_with};

const ACTIONS: &str = "/orders/{id}/actions";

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

/// An engine for a client that runs guests, which a page driven by its server never asks.
struct Untouched;

impl GuestEngine for Untouched {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        panic!("a module was compiled for a page driven by its server")
    }
}

/// Loads order `id`'s actions page in a tab, as the browser does, and opens it as its stream
/// says: driven by its server. Also what the tab's load transferred.
async fn server_driven(rt: &Runtime, origin: &str, id: u64) -> (GuestPage, Vec<TransferEvent>) {
    let t = rt.open_tab(origin).unwrap();
    t.navigate(&format!("/orders/{id}/actions")).await;
    let log = t.context().stats.log();
    let page = open(rt, origin, t.borrow().state());
    page.settle().await;
    (page, log)
}

/// The page a tab in `state` holds, driven by its server.
fn open(rt: &Runtime, origin: &str, state: &TabState) -> GuestPage {
    let TabState::Held { held, .. } = state else {
        panic!("not held: {state:?}")
    };
    let HeldRuns::Server(server) = &held.runs else {
        panic!("not driven by its server: {:?}", held.runs)
    };
    rt.open_server_page(
        origin,
        GuestPageInfo {
            route: held.header.target.clone(),
            path: held.path.clone(),
            params: held.route.clone(),
            capabilities: held.header.capabilities.iter().collect(),
            input: Vec::new(),
        },
        ServerPageStart {
            token: server.token.clone(),
            frame: held.frame.as_ref().unwrap().bytes.to_vec(),
            busy: server.busy,
        },
    )
    .unwrap()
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
    let (page, load) = server_driven(&rt, &server_run.origin(), 2).await;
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
