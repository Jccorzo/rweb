//! Starting a page from props the embedder already has (a wasm shell's boot data): only the
//! code is requested, and the load goes through the same states and navigation guard as any
//! other.

mod support;

use std::rc::Rc;

use rweb::doc::{DocBlock, Document};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::http;
use rweb_runtime::tab::{PageOutput, TabError, TabState, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use serde::Serialize;
use support::*;

const PAGES: &str = "\
use rweb::prelude::*;
// item
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Order { pub id: u64, pub customer: String }
// item
pub fn detail(order: &Order) -> Document {
    Document::new()
        .title(format!(\"Order #{}\", order.id))
        .block(DocBlock::text(order.customer.clone()))
}";

#[derive(Serialize)]
struct Order {
    id: u64,
    customer: String,
}

fn props(id: u64) -> Vec<u8> {
    postcard::to_allocvec(&Order {
        id,
        customer: format!("Customer {id}"),
    })
    .unwrap()
}

fn spec() -> PageSpec<'static> {
    PageSpec::page("/orders/{id}", ("pages", "detail"), &[("pages", PAGES)])
}

/// The answer to `X-Rweb-Mode: code`: route header and code, no props.
fn code_only() -> Vec<u8> {
    PageSpec {
        flags: StreamFlags::CODE_ONLY,
        ..spec()
    }
    .encode()
    .all()
}

fn tab(server: &Server) -> (Runtime, TreeTab) {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    (rt, t)
}

fn document(view: &View<TreeElement>) -> &Document {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            ..
        } => d,
        other => panic!("not a document page: {other:?}"),
    }
}

#[test]
fn a_code_only_stream_and_inline_props_render_the_page() {
    let server = Server::default();
    server.answer("/orders/7", Answer::frames(&code_only()));
    let (_rt, mut t) = tab(&server);
    run(t.handle().open_with_props("/orders/7", props(7)));
    assert_eq!(t.handle().state_name(), "ready");
    let view = t.render();
    assert_eq!(
        document(&view),
        &Document::new()
            .title("Order #7")
            .block(DocBlock::text("Customer 7"))
    );
    let requests = server.requests.borrow();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("accept"), Some(http::MEDIA_FRAME));
    assert_eq!(requests[0].header(http::HEADER_MODE), Some("code"));
    let (history, cursor) = {
        let tab = t.handle().borrow();
        let (h, c) = tab.history();
        (h.to_vec(), c)
    };
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].path, "/orders/7");
    assert_eq!(cursor, Some(0));
}

#[test]
fn the_load_passes_through_the_same_states() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/orders/7", answer);
    let (_rt, t) = tab(&server);
    let h = t.handle().clone();
    let mut open = Box::pin(async move { h.open_with_props("/orders/7", props(7)).await });
    assert!(poll_once(&mut open).is_none());
    assert_eq!(t.handle().state_name(), "fetching");
    let bytes = PageSpec {
        flags: StreamFlags::CODE_ONLY,
        ..spec()
    }
    .encode();
    pipe.push(&bytes.head);
    pipe.push(&bytes.code);
    assert!(poll_once(&mut open).is_none());
    // Compiled; the props are applied when the stream ends.
    assert_eq!(t.handle().state_name(), "awaiting-props");
    pipe.close();
    assert!(poll_once(&mut open).is_some());
    assert_eq!(t.handle().state_name(), "ready");
}

#[test]
fn props_that_do_not_decode_are_a_props_error() {
    let server = Server::default();
    server.answer("/orders/7", Answer::frames(&code_only()));
    let (_rt, mut t) = tab(&server);
    // A length prefix far past the end of the bytes.
    run(t
        .handle()
        .open_with_props("/orders/7", vec![7, 0xff, 0xff, 0xff, 0x0f]));
    assert!(matches!(
        t.handle().borrow().state(),
        TabState::Failed {
            error: TabError::Props(_),
            last_good: None
        }
    ));
    assert!(matches!(t.render(), View::Error(TabError::Props(_))));
}

#[test]
fn props_in_the_answer_to_a_code_only_request_are_refused() {
    let server = Server::default();
    // A server that ignored the mode and sent the full stream.
    server.answer(
        "/orders/7",
        Answer::frames(&spec().props(props(8)).encode().all()),
    );
    let (_rt, t) = tab(&server);
    run(t.handle().open_with_props("/orders/7", props(7)));
    assert!(matches!(
        t.handle().borrow().state(),
        TabState::Failed {
            error: TabError::Load(_),
            ..
        }
    ));
}

#[test]
fn a_newer_navigation_drops_it() {
    let server = Server::default();
    let (slow, pipe) = Answer::fed();
    server.answer("/orders/1", slow);
    server.answer(
        "/orders/2",
        Answer::frames(&spec().props(props(2)).encode().all()),
    );
    let (_rt, mut t) = tab(&server);
    let h = t.handle().clone();
    let mut open = Box::pin(async move { h.open_with_props("/orders/1", props(1)).await });
    assert!(poll_once(&mut open).is_none());
    run(t.handle().navigate("/orders/2"));
    assert_eq!(t.handle().state_name(), "ready");
    // The code for the first page arrives late, whole.
    pipe.push(&code_only());
    pipe.close();
    assert!(poll_once(&mut open).is_some());
    assert_eq!(t.handle().state_name(), "ready");
    let view = t.render();
    assert_eq!(document(&view).title.as_deref(), Some("Order #2"));
    let tab = t.handle().borrow();
    let (history, _) = tab.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].path, "/orders/2");
}
