//! The server build of the fixture app: functions run as written, and the manifest carries
//! working loaders and RPC handlers.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use rweb::caps::Capability;
use rweb::data::DataKind;
use rweb::doc::{DocBlock, InlineSpan};
use rweb::meta::{AppManifest, HandlerError, LoadError, ManifestError, Rendered, Wants};
use rweb::rpc::DecodeLimits;
use rweb::rpc::RpcError;
use rweb_fixture_server::{Order, manifest, orders};

/// Polls a future that completes without waiting on anything.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..1000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("the future did not complete");
}

#[test]
fn server_functions_run_their_own_body() {
    assert_eq!(
        block_on(orders::load_order(7)),
        Ok(Order {
            id: 7,
            note: "order 7".into()
        })
    );
    assert_eq!(block_on(orders::rename(1, "x".into())).unwrap().note, "X");
}

#[test]
fn manifest_lists_everything_with_names_and_flags() {
    let m = manifest();
    m.validate().unwrap();
    let routes: Vec<&str> = m.pages().iter().map(|p| p.route).collect();
    assert_eq!(routes, ["/", "/users/{name}", "/orders/{id}"]);
    let names: Vec<String> = m
        .server_fns()
        .iter()
        .map(|f| f.rpc_name().unwrap().to_string())
        .collect();
    assert_eq!(names, ["orders::load_order", "orders::rename"]);
    assert!(m.server_fns()[0].idempotent);
    assert!(!m.server_fns()[1].idempotent);
    assert_eq!(
        m.server_fns()[0].rpc_name().unwrap().rpc_path(),
        "/_rweb/rpc/orders/load_order"
    );

    let order_page = &m.pages()[2];
    assert_eq!(order_page.function, "order_page");
    assert_eq!(
        order_page.capabilities.iter().collect::<Vec<_>>(),
        [Capability::OriginHttp, Capability::OriginKvStore]
    );
    assert_eq!(
        m.pages()[1].capabilities.iter().collect::<Vec<_>>(),
        [Capability::Navigator]
    );
    assert!(!m.pages()[0].has_loader);
    assert!(order_page.has_loader);
    assert_eq!(
        m.pages()[0].data,
        Some(DataKind::Document),
        "home returns a Document"
    );
    assert_eq!(
        m.pages()[1].data,
        Some(DataKind::Document),
        "user takes a capability, not a context"
    );
    assert_eq!(
        order_page.data, None,
        "order_page takes the window and app contexts"
    );
    assert!(order_page.file.ends_with("app.rs"));
}

#[test]
fn page_loader_parses_route_parameters_and_encodes_props() {
    let m = manifest();
    let page = &m.pages()[2];
    let pattern = page.pattern().unwrap();

    let loaded = block_on((page.load)(
        pattern.matches("/orders/42").unwrap(),
        Wants::Props,
    ))
    .unwrap();
    let props: Order = postcard::from_bytes(&loaded.props).unwrap();
    assert_eq!(props.id, 42);
    assert_eq!(loaded.rendered, None, "not asked for");

    let bad = block_on((page.load)(
        pattern.matches("/orders/forty-two").unwrap(),
        Wants::Props,
    ));
    assert!(matches!(bad, Err(LoadError::BadParam { ref name, .. }) if name == "id"));
    assert_eq!(bad.unwrap_err().status(), 404);

    let failed = block_on((page.load)(
        pattern.matches("/orders/0").unwrap(),
        Wants::Props,
    ));
    assert!(
        matches!(failed, Err(LoadError::Loader { status: 404, ref message }) if message.contains("no order 0")),
        "a loader's RpcError::Server 4xx is its status"
    );
}

#[test]
fn documents_come_from_the_same_load() {
    let m = manifest();
    // The order page takes contexts: its props are described.
    let page = &m.pages()[2];
    let loaded = block_on((page.load)(
        page.pattern().unwrap().matches("/orders/7").unwrap(),
        Wants::PropsAndRender,
    ))
    .unwrap();
    let props: Order = postcard::from_bytes(&loaded.props).unwrap();
    let Some(Ok(Rendered::Described(document))) = loaded.rendered else {
        panic!("expected the props described, got {:?}", loaded.rendered)
    };
    let DocBlock::Table(table) = &document.blocks[0] else {
        panic!("expected the props table, got {document:?}")
    };
    assert_eq!(
        table.rows[0][1],
        vec![InlineSpan::text(props.id.to_string())]
    );
    assert_eq!(table.rows[1][1], vec![InlineSpan::text(props.note)]);

    // The user page renders its own document, with its route parameter.
    let user = &m.pages()[1];
    let loaded = block_on((user.load)(
        user.pattern().unwrap().matches("/users/ada").unwrap(),
        Wants::PropsAndRender,
    ))
    .unwrap();
    assert!(loaded.props.is_empty(), "no loader: the props are `()`");
    let Some(Ok(Rendered::Document(document))) = loaded.rendered else {
        panic!(
            "expected the page's own document, got {:?}",
            loaded.rendered
        )
    };
    assert_eq!(document.blocks, [DocBlock::heading(1, "ada")]);
}

#[test]
fn rpc_handler_decodes_runs_and_encodes() {
    let m = manifest();
    let handler = m.server_fns()[1].handler;
    let body = postcard::to_allocvec(&(5u64, "note".to_string())).unwrap();
    let out = block_on(handler(body, DecodeLimits::DEFAULT)).unwrap();
    let result: Result<Order, RpcError> = postcard::from_bytes(&out).unwrap();
    assert_eq!(
        result,
        Ok(Order {
            id: 5,
            note: "NOTE".into()
        })
    );

    let bad = block_on(handler(vec![0xff], DecodeLimits::DEFAULT));
    assert!(matches!(bad, Err(HandlerError::Decode(_))));
    let body = postcard::to_allocvec(&(5u64, "note".to_string())).unwrap();
    let limited = block_on(handler(body, DecodeLimits::DEFAULT.with_max_values(1)));
    assert!(matches!(limited, Err(HandlerError::Decode(ref m)) if m.contains("too many values")));
}

#[test]
fn manifest_refuses_duplicates() {
    let m = manifest();
    let twice = AppManifest::new().page(m.pages()[0]).page(m.pages()[0]);
    assert_eq!(
        twice.validate(),
        Err(ManifestError::DuplicateRoute("/".into()))
    );
    let twice = AppManifest::new()
        .server_fn(m.server_fns()[0])
        .server_fn(m.server_fns()[0]);
    assert_eq!(
        twice.validate(),
        Err(ManifestError::DuplicateServerFn(
            "orders::load_order".into()
        ))
    );
}
