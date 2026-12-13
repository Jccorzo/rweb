//! A client build of the fixture app: server functions are calls through the installed
//! transport, which receives the right name, schema, flag and bytes.

use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use rweb::protocol::hash::SchemaHash;
use rweb::protocol::http::RpcName;
use rweb::rpc::{__runtime_only_set_transport, RpcError, RpcFuture, RpcRequest, RpcTransport};
use rweb_fixture_client::{Order, home, orders};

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

/// Knows the schema of `orders::load_order` only, records requests, answers with `reply`.
struct Mock {
    requests: RefCell<Vec<RpcRequest>>,
    reply: Result<Vec<u8>, RpcError>,
}

impl RpcTransport for Mock {
    fn schema_of(&self, name: &RpcName) -> Option<SchemaHash> {
        (name.as_str() == "orders::load_order").then_some(SchemaHash::from_u64(0xABC))
    }

    fn send(&self, request: RpcRequest) -> RpcFuture {
        self.requests.borrow_mut().push(request);
        let reply = self.reply.clone();
        Box::pin(async move { reply })
    }
}

fn install(reply: Result<Vec<u8>, RpcError>) -> Rc<Mock> {
    let mock = Rc::new(Mock {
        requests: RefCell::new(Vec::new()),
        reply,
    });
    __runtime_only_set_transport(Some(mock.clone()));
    mock
}

fn order(id: u64) -> Order {
    Order {
        id,
        note: "from the server".into(),
    }
}

#[test]
fn without_a_transport_the_call_fails_cleanly() {
    __runtime_only_set_transport(None);
    assert_eq!(block_on(orders::load_order(1)), Err(RpcError::NoTransport));
}

#[test]
fn stub_sends_name_schema_flag_and_arguments() {
    let ok: Result<Order, RpcError> = Ok(order(42));
    let mock = install(Ok(postcard::to_allocvec(&ok).unwrap()));
    assert_eq!(block_on(orders::load_order(42)), Ok(order(42)));
    let requests = mock.requests.borrow();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.name.as_str(), "orders::load_order");
    assert_eq!(request.name.rpc_path(), "/_rweb/rpc/orders/load_order");
    assert_eq!(request.schema, SchemaHash::from_u64(0xABC));
    assert!(request.idempotent);
    assert_eq!(request.body, postcard::to_allocvec(&(42u64,)).unwrap());
}

#[test]
fn the_server_bodies_are_not_in_the_client_build() {
    // The real `load_order` refuses id 0; the stub just forwards it.
    let ok: Result<Order, RpcError> = Ok(order(0));
    install(Ok(postcard::to_allocvec(&ok).unwrap()));
    assert_eq!(block_on(orders::load_order(0)), Ok(order(0)));
}

#[test]
fn unknown_schema_and_transport_errors_reach_the_caller() {
    let mock = install(Err(RpcError::Transport("offline".into())));
    assert_eq!(
        block_on(orders::rename(1, "x".into())),
        Err(RpcError::UnknownSchema("orders::rename".into()))
    );
    assert!(
        mock.requests.borrow().is_empty(),
        "nothing is sent without a schema"
    );
    assert_eq!(
        block_on(orders::load_order(1)),
        Err(RpcError::Transport("offline".into()))
    );
}

#[test]
fn undecodable_replies_are_codec_errors() {
    install(Ok(vec![0xff, 0xff]));
    assert!(matches!(
        block_on(orders::load_order(3)),
        Err(RpcError::Codec(_))
    ));
}

#[test]
fn projected_calls_carry_their_own_schema() {
    let ok: Result<Order, RpcError> = Ok(order(7));
    let mock = install(Ok(postcard::to_allocvec(&ok).unwrap()));
    let result: Result<Order, RpcError> = block_on(rweb::rpc::call(
        "orders::rename",
        "0x8F2A19C04411B002",
        false,
        (7u64, "n".to_string()),
    ));
    assert_eq!(result, Ok(order(7)));
    let request = &mock.requests.borrow()[0];
    assert_eq!(request.schema, SchemaHash::from_u64(0x8F2A_19C0_4411_B002));
    assert!(!request.idempotent);
    let bad: Result<Order, RpcError> = block_on(rweb::rpc::call(
        "not a name",
        "0x0000000000000001",
        false,
        (),
    ));
    assert_eq!(bad, Err(RpcError::InvalidName("not a name".into())));
    let bad: Result<Order, RpcError> = block_on(rweb::rpc::call("a", "1234", false, ()));
    assert_eq!(bad, Err(RpcError::InvalidSchema("1234".into())));
}

#[test]
fn pages_are_plain_functions_in_the_client_build() {
    assert_eq!(home().blocks.len(), 1);
}
