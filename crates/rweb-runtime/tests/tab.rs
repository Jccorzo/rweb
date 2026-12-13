//! Tabs: loading, the navigation generation, history, failures and memory bounds, against a
//! scripted server.

mod support;

use std::rc::Rc;

use rweb::doc::{Alignment, DocBlock, Document, InlineSpan, TableBlock};
use rweb_protocol::http;
use rweb_runtime::tab::{PageOutput, TabError, TabState, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, MemoryLimits, Runtime, RuntimeLimits};
use serde::Serialize;
use support::*;

const MODELS: &str = "\
pub struct Order { pub id: u64, pub customer: String, pub lines: Vec<Line> }
// item
pub struct Line { pub sku: String, pub qty: u32, pub cents: u64 }
// item
impl Order {
    pub fn total(&self) -> u64 {
        let mut t = 0;
        for l in &self.lines {
            t += l.cents * l.qty as u64;
        }
        t
    }
}
// item
pub fn money(c: u64) -> String {
    format!(\"${}.{:02}\", c / 100, c % 100)
}";

const PAGES: &str = "\
use crate::models::{Order, money};
use rweb::prelude::*;
// item
pub fn detail(order: &Order) -> Document {
    let mut t = TableBlock::new([\"Item\", \"Qty\"]).align([Alignment::Left, Alignment::Right]);
    for l in &order.lines {
        t = t.row([l.sku.clone(), format!(\"{}\", l.qty)]);
    }
    Document::new()
        .title(format!(\"Order #{}\", order.id))
        .block(DocBlock::heading(1, format!(\"Order #{}\", order.id)))
        .block(DocBlock::paragraph([InlineSpan::text(\"For \"), InlineSpan::strong(order.customer.clone())]))
        .block(t.into())
        .block(DocBlock::text(format!(\"Total: {}\", money(order.total()))))
}
// item
pub fn about(name: String) -> Document {
    Document::new().title(name)
}";

#[derive(Serialize)]
struct Order {
    id: u64,
    customer: String,
    lines: Vec<Line>,
}

#[derive(Serialize)]
struct Line {
    sku: String,
    qty: u32,
    cents: u64,
}

fn order(id: u64) -> Order {
    Order {
        id,
        customer: format!("Customer {id}"),
        lines: vec![
            Line {
                sku: "pen".into(),
                qty: 2,
                cents: 150,
            },
            Line {
                sku: "ink".into(),
                qty: 1,
                cents: 999,
            },
        ],
    }
}

fn expected(o: &Order) -> Document {
    let mut t = TableBlock::new(["Item", "Qty"]).align([Alignment::Left, Alignment::Right]);
    for l in &o.lines {
        t = t.row([l.sku.clone(), format!("{}", l.qty)]);
    }
    let total: u64 = o.lines.iter().map(|l| l.cents * l.qty as u64).sum();
    Document::new()
        .title(format!("Order #{}", o.id))
        .block(DocBlock::heading(1, format!("Order #{}", o.id)))
        .block(DocBlock::paragraph([
            InlineSpan::text("For "),
            InlineSpan::strong(o.customer.clone()),
        ]))
        .block(t.into())
        .block(DocBlock::text(format!(
            "Total: ${}.{:02}",
            total / 100,
            total % 100
        )))
}

fn detail_bytes(id: u64) -> PageBytes {
    PageSpec::page(
        "/orders/{id}",
        ("pages", "detail"),
        &[("models", MODELS), ("pages", PAGES)],
    )
    .props(postcard::to_allocvec(&order(id)).unwrap())
    .encode()
}

fn runtime(server: &Server, limits: RuntimeLimits) -> Runtime {
    Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits)
}

fn tab(rt: &Runtime) -> TreeTab {
    rt.open_tree_tab(ORIGIN).unwrap()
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
fn a_document_page_reaches_the_embedder_as_the_sdk_value() {
    let server = Server::default();
    server.answer("/orders/7", Answer::frames(&detail_bytes(7).all()));
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/7"));
    assert_eq!(t.handle().state_name(), "ready");
    let view = t.render();
    assert_eq!(document(&view), &expected(&order(7)));
    assert_eq!(t.handle().state_name(), "ready");
    let req = &server.requests.borrow()[0];
    assert_eq!(req.header("accept"), Some(http::MEDIA_FRAME));
    assert_eq!(req.header(http::HEADER_MODE), Some("full"));
    assert_eq!(
        req.header(http::HEADER_CACHE).map(str::len),
        Some(rweb_protocol::CacheDigest::HEADER_LEN)
    );
}

#[test]
fn the_code_compiles_before_the_props_arrive() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/orders/7", answer);
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let t = tab(&rt);
    let bytes = detail_bytes(7);
    let mut nav = Box::pin(t.handle().navigate("/orders/7"));
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(t.handle().state_name(), "fetching");
    pipe.push(&bytes.head);
    pipe.push(&bytes.code);
    assert!(poll_once(&mut nav).is_none());
    // The props have not been sent: the code is compiled and waits for them.
    assert_eq!(t.handle().state_name(), "awaiting-props");
    pipe.push(&bytes.props);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(t.handle().state_name(), "ready");
}

#[test]
fn a_late_response_of_an_older_navigation_is_dropped() {
    let server = Server::default();
    let (slow, pipe) = Answer::fed();
    server.answer("/orders/1", slow);
    server.answer("/orders/2", Answer::frames(&detail_bytes(2).all()));
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    let h = t.handle().clone();
    let mut first = Box::pin(async move { h.navigate("/orders/1").await });
    assert!(poll_once(&mut first).is_none());
    run(t.handle().navigate("/orders/2"));
    assert_eq!(t.handle().state_name(), "ready");
    // The first response arrives late, whole.
    pipe.push(&detail_bytes(1).all());
    pipe.close();
    assert!(poll_once(&mut first).is_some());
    let view = t.render();
    assert_eq!(document(&view).title.as_deref(), Some("Order #2"));
    let (history, cursor) = {
        let tab = t.handle().borrow();
        let (h, c) = tab.history();
        (h.to_vec(), c)
    };
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].path, "/orders/2");
    assert_eq!(cursor, Some(0));
}

fn failure(t: &TreeTab) -> Option<TabError> {
    match t.handle().borrow().state() {
        TabState::Failed { error, .. } => Some(error.clone()),
        _ => None,
    }
}

#[test]
fn an_answer_that_is_not_the_tabs_fails_typed_and_can_be_withdrawn() {
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&detail_bytes(1).all()));
    server.answer(
        "/login",
        Answer::full(200, "text/html; charset=utf-8", b"<form>"),
    );
    server.answer(
        "/away",
        Answer::full(302, "text/plain", b"").header("location", "https://idp.test/a"),
    );
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let t = tab(&rt);
    // Nothing to withdraw yet.
    assert!(!t.handle().withdraw());
    run(t.handle().navigate("/orders/1"));
    run(t.handle().navigate("/login"));
    assert_eq!(
        failure(&t),
        Some(TabError::NotFrames {
            url: format!("{ORIGIN}/login"),
            content_type: "text/html; charset=utf-8".into(),
        })
    );
    assert!(t.handle().withdraw());
    assert_eq!(t.handle().state_name(), "ready");
    assert_eq!(t.handle().borrow().history().0.len(), 1);
    run(t.handle().navigate("/away"));
    assert_eq!(
        failure(&t),
        Some(TabError::Redirected {
            url: format!("{ORIGIN}/away"),
            status: 302,
            location: "https://idp.test/a".into(),
        })
    );
    assert!(t.handle().withdraw());
    // Any other failure stays.
    server.answer("/gone", Answer::full(404, "text/plain", b""));
    run(t.handle().navigate("/gone"));
    assert!(!t.handle().withdraw());
    assert_eq!(t.handle().state_name(), "failed");
}

#[test]
fn back_forward_reload_and_cancel() {
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&detail_bytes(1).all()));
    server.answer("/orders/2", Answer::frames(&detail_bytes(2).all()));
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/1"));
    run(t.handle().navigate("/orders/2"));
    assert!(run(t.handle().back()));
    // The page was kept: no request.
    assert_eq!(server.requests_to("/orders/1"), 1);
    assert_eq!(document(&t.render()).title.as_deref(), Some("Order #1"));
    assert!(!run(t.handle().back()));
    assert!(run(t.handle().forward()));
    assert_eq!(document(&t.render()).title.as_deref(), Some("Order #2"));
    assert!(!run(t.handle().forward()));

    server.answer("/orders/2", Answer::frames(&detail_bytes(2).all()));
    run(t.handle().reload());
    assert_eq!(server.requests_to("/orders/2"), 2);
    assert_eq!(t.handle().borrow().history().0.len(), 2);

    let (slow, pipe) = Answer::fed();
    server.answer("/orders/3", slow);
    let h = t.handle().clone();
    let mut nav = Box::pin(async move { h.navigate("/orders/3").await });
    assert!(poll_once(&mut nav).is_none());
    t.handle().cancel();
    assert_eq!(t.handle().state_name(), "ready");
    pipe.push(&detail_bytes(3).all());
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(document(&t.render()).title.as_deref(), Some("Order #2"));
}

#[test]
fn a_failed_load_keeps_the_last_good_page_with_a_banner() {
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&detail_bytes(1).all()));
    let broken = "pub fn detail(order: &Order) -> Document { let x = ; }";
    server.answer(
        "/broken",
        Answer::frames(
            &PageSpec::page("/broken", ("pages", "detail"), &[("pages", broken)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    server.answer("/gone", Answer::full(500, "text/plain", b"down"));
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);

    // A first load that fails is an error page.
    run(t.handle().navigate("/gone"));
    assert!(matches!(t.render(), View::Error(TabError::Load(_))));

    run(t.handle().navigate("/orders/1"));
    assert_eq!(document(&t.render()).title.as_deref(), Some("Order #1"));

    run(t.handle().navigate("/broken"));
    assert_eq!(t.handle().state_name(), "failed");
    match t.render() {
        View::Page {
            output: PageOutput::Document(d),
            banner: Some(TabError::Compile(ds)),
            ..
        } => {
            assert_eq!(d.title.as_deref(), Some("Order #1"));
            assert_eq!(ds[0].file, "pages.rs");
            assert_eq!(ds[0].line, 1);
        }
        other => panic!("expected the last good page with a banner, got {other:?}"),
    }

    // A server error after the code: the page fails, the code stays cached.
    let spec = PageSpec::page(
        "/orders/{id}",
        ("pages", "detail"),
        &[("models", MODELS), ("pages", PAGES)],
    )
    .error(404, "there is no order 9");
    server.answer("/orders/9", Answer::frames(&spec.encode().all()));
    run(t.handle().navigate("/orders/9"));
    match t.render() {
        View::Page {
            banner: Some(TabError::Server { status: 404, .. }),
            ..
        } => {}
        other => panic!("expected a banner for the server error, got {other:?}"),
    }
    // Verified items are cached whether or not they compile: the two modules and the broken one.
    let cached = t.handle().borrow().cache().borrow().len();
    assert_eq!(cached, items_of(MODELS).len() + items_of(PAGES).len() + 1);
}

#[test]
fn a_render_failure_shows_the_last_good_page() {
    let failing = "pub fn boom(n: u64) -> Document { let v: Vec<u64> = Vec::new(); Document::new().title(format!(\"{}\", v[n as usize])) }";
    let server = Server::default();
    server.answer("/orders/1", Answer::frames(&detail_bytes(1).all()));
    server.answer(
        "/boom/3",
        Answer::frames(
            &PageSpec::page("/boom/{n}", ("p", "boom"), &[("p", failing)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/1"));
    t.render();
    run(t.handle().navigate("/boom/3"));
    assert_eq!(
        t.handle().state_name(),
        "ready",
        "{:?}",
        t.handle().borrow().state()
    );
    match t.render() {
        View::Page {
            output: PageOutput::Document(d),
            banner: Some(TabError::Render(diag)),
            ..
        } => {
            assert_eq!(d.title.as_deref(), Some("Order #1"));
            assert_eq!(diag.file, "p.rs");
            assert!(diag.line > 0);
        }
        other => panic!("expected the last good page with a banner, got {other:?}"),
    }
    assert_eq!(t.handle().state_name(), "failed");
}

#[test]
fn items_the_cache_lacks_come_from_the_symbol_endpoint_and_are_verified() {
    let server = Server::default();
    // The digest claimed the models module: the stream does not bundle it.
    let claimed: Vec<_> = items_of(MODELS).iter().map(|i| hash_of(i)).collect();
    let spec = PageSpec::page(
        "/orders/{id}",
        ("pages", "detail"),
        &[("models", MODELS), ("pages", PAGES)],
    )
    .cached(&claimed)
    .props(postcard::to_allocvec(&order(4)).unwrap());
    server.answer("/orders/4", Answer::frames(&spec.encode().all()));
    for item in items_of(MODELS) {
        server.answer(
            &http::symbol_path(&hash_of(&item)),
            Answer::full(200, http::MEDIA_SYMBOL, item.as_bytes()),
        );
    }
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/4"));
    assert_eq!(document(&t.render()), &expected(&order(4)));
    // Where the items came from, for the developer tools.
    let stats = {
        let tab = t.handle().borrow();
        tab.page(tab.state().shown().unwrap()).unwrap().cache
    };
    assert_eq!(stats.fetched, items_of(MODELS).len());
    assert_eq!(stats.bundled, items_of(PAGES).len());
    assert_eq!((stats.hits, stats.hit_bytes), (0, 0));

    // Again in the same tab: every item is in the cache now.
    server.answer("/orders/4", Answer::frames(&spec.encode().all()));
    run(t.handle().navigate("/orders/4"));
    assert_eq!(document(&t.render()), &expected(&order(4)));
    let stats = {
        let tab = t.handle().borrow();
        tab.page(tab.state().shown().unwrap()).unwrap().cache
    };
    assert_eq!(stats.hits, items_of(MODELS).len());
    assert_eq!(stats.bundled, items_of(PAGES).len());
    assert_eq!(stats.fetched, 0);
    assert_eq!(
        stats.hit_bytes,
        items_of(MODELS).iter().map(String::len).sum::<usize>()
    );

    // A server that sends the wrong source for a hash: the load fails, nothing is cached.
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    server.answer("/orders/4", Answer::frames(&spec.encode().all()));
    let first = &items_of(MODELS)[0];
    server.answer(
        &http::symbol_path(&hash_of(first)),
        Answer::full(200, http::MEDIA_SYMBOL, b"pub struct Evil;"),
    );
    run(t.handle().navigate("/orders/4"));
    assert!(matches!(t.render(), View::Error(TabError::Load(_))));
    let cache = t.handle().borrow().cache().clone();
    assert!(!cache.borrow().contains(&hash_of(first)));
    assert!(!cache.borrow().contains(&hash_of("pub struct Evil;")));
}

#[test]
fn soft_memory_pressure_trims_history_and_hard_pressure_fails_the_page() {
    let server = Server::default();
    for id in 1..=3 {
        server.answer(
            &format!("/orders/{id}"),
            Answer::frames(&detail_bytes(id).all()),
        );
    }
    // Measure one page, then set the soft bound under two pages' worth.
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let t = tab(&rt);
    run(t.handle().navigate("/orders/1"));
    let one = t.handle().borrow().memory();
    let page_bytes = one.code + one.props;
    let cache_bytes = one.cache;

    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(
        cache_bytes + page_bytes + page_bytes / 2,
        cache_bytes + 3 * page_bytes,
    ));
    let rt = runtime(&server, limits);
    let mut t = tab(&rt);
    for id in 1..=3 {
        server.answer(
            &format!("/orders/{id}"),
            Answer::frames(&detail_bytes(id).all()),
        );
    }
    run(t.handle().navigate("/orders/1"));
    run(t.handle().navigate("/orders/2"));
    assert!(t.handle().borrow().trim_count() >= 1);
    let kept: Vec<_> = t
        .handle()
        .borrow()
        .history()
        .0
        .iter()
        .map(|e| e.page.is_some())
        .collect();
    assert_eq!(
        kept,
        vec![false, true],
        "the older page's code and props were dropped"
    );
    // Back loads the trimmed page again.
    server.answer("/orders/1", Answer::frames(&detail_bytes(1).all()));
    assert!(run(t.handle().back()));
    // Once for the measurement, once in this tab, and once more for back.
    assert_eq!(server.requests_to("/orders/1"), 3);
    assert_eq!(
        t.handle().state_name(),
        "ready",
        "{:?}",
        t.handle().borrow().state()
    );
    assert_eq!(document(&t.render()).title.as_deref(), Some("Order #1"));

    // A hard bound below one page: the page cannot stay.
    let limits =
        RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(page_bytes / 4, page_bytes / 2));
    let rt = runtime(&server, limits);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/3"));
    assert!(matches!(
        t.render(),
        View::Error(TabError::OutOfMemory { .. })
    ));
    assert!(matches!(
        t.handle().borrow().state(),
        TabState::Failed { .. }
    ));
    assert!(t.handle().borrow().page_ids().is_empty());
}

#[test]
fn route_values_hold_their_type_s_whole_range_and_nothing_more() {
    let server = Server::default();
    let source = "\
use rweb::prelude::*;
// item
pub fn number(id: u64, small: u8) -> Document {
    Document::new().title(format!(\"{} {} {}\", id, id - 1, small))
}";
    let modules = [("n", source)];
    let rt = runtime(&server, RuntimeLimits::DEFAULT);
    let mut t = tab(&rt);
    for path in ["/n/18446744073709551615/255", "/n/18446744073709551615/256"] {
        server.answer(
            path,
            Answer::frames(
                &PageSpec::page("/n/{id}/{small}", ("n", "number"), &modules)
                    .props(vec![])
                    .encode()
                    .all(),
            ),
        );
    }
    run(t.handle().navigate("/n/18446744073709551615/255"));
    assert_eq!(
        document(&t.render()).title.as_deref(),
        Some("18446744073709551615 18446744073709551614 255")
    );
    run(t.handle().navigate("/n/18446744073709551615/256"));
    match t.render() {
        View::Page {
            banner: Some(TabError::Props(d)),
            ..
        }
        | View::Error(TabError::Props(d)) => {
            assert!(d.message.contains("`256` does not fit in a `u8`"), "{d}")
        }
        other => panic!("expected a route value error, got {other:?}"),
    }
}
