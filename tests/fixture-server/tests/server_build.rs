//! The server build of the fixture app: functions run as written, and the manifest carries
//! working loaders and RPC handlers.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use rweb::caps::Capability;
use rweb::meta::{AppManifest, LoadError, ManifestError};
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
    assert!(m.pages()[0].loader.is_none());
    assert!(order_page.file.ends_with("app.rs"));
}

#[test]
fn page_loader_parses_route_parameters_and_encodes_props() {
    let m = manifest();
    let page = &m.pages()[2];
    let loader = page.loader.unwrap();
    let pattern = page.pattern().unwrap();

    let bytes = block_on(loader(pattern.matches("/orders/42").unwrap())).unwrap();
    let props: Order = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(props.id, 42);

    let bad = block_on(loader(pattern.matches("/orders/forty-two").unwrap()));
    assert!(matches!(bad, Err(LoadError::BadParam { ref name, .. }) if name == "id"));

    let failed = block_on(loader(pattern.matches("/orders/0").unwrap()));
    assert!(matches!(failed, Err(LoadError::Loader(ref m)) if m.contains("no order 0")));
}

#[test]
fn rpc_handler_decodes_runs_and_encodes() {
    let m = manifest();
    let handler = m.server_fns()[1].handler;
    let body = postcard::to_allocvec(&(5u64, "note".to_string())).unwrap();
    let out = block_on(handler(body)).unwrap();
    let result: Result<Order, RpcError> = postcard::from_bytes(&out).unwrap();
    assert_eq!(
        result,
        Ok(Order {
            id: 5,
            note: "NOTE".into()
        })
    );

    let bad = block_on(handler(vec![0xff]));
    assert!(matches!(bad, Err(RpcError::Codec(_))));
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
