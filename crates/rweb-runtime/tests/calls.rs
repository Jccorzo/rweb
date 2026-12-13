//! Server function calls from page code, through event callbacks and tasks, and the hot upgrade
//! a `409` starts.

mod support;

use std::rc::Rc;

use rweb::rpc::RpcError;
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::{RpcName, http};
use rweb_runtime::tab::{Notice, PageOutput, TabError, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use serde::Serialize;
use support::*;

const MODELS_V1: &str = "\
pub struct Order { pub id: u64, pub customer: String, pub open: bool }";

const MODELS_V2: &str = "\
pub struct Order { pub id: u64, pub customer: String, pub open: bool, pub note: String }";

fn actions(load_schema: &str, cancel_schema: &str) -> String {
    format!(
        "\
use crate::models::Order;
use rweb::prelude::*;
// item
pub async fn load_order(id: u64) -> Result<Order, RpcError> {{
    ::rweb::rpc::call(\"orders::load_order\", {load_schema}u64, true, (id,)).await
}}
// item
pub async fn cancel_order(id: u64) -> Result<Order, RpcError> {{
    ::rweb::rpc::call(\"orders::cancel_order\", {cancel_schema}u64, false, (id,)).await
}}
// item
pub struct Status {{ pub text: String, pub busy: bool, pub count: u32 }}
// item
pub fn actions(id: u64, window: &mut Window, cx: &mut App) -> Div {{
    let state = window.use_keyed_state(\"status\", cx, |_, _| Status {{ text: \"idle\".to_string(), busy: false, count: 0 }});
    let s = state.read(cx);
    let refresh = state.clone();
    let cancel = state.clone();
    div()
        .id(\"root\")
        .child(div().id(\"status\").child(s.text.clone()))
        .child(div().id(\"count\").child(format!(\"{{}}\", s.count)))
        .child(div().id(\"refresh\").child(\"Refresh\").on_click(move |_, _, cx| {{
            let st = refresh.clone();
            cx.spawn(async move |cx| {{
                let text = match load_order(id).await {{
                    Ok(o) => format!(\"loaded {{}} open={{}}\", o.customer, o.open),
                    Err(e) => format!(\"load failed: {{:?}}\", e),
                }};
                st.update(cx, |v, cx| {{
                    v.text = text;
                    v.count += 1;
                    cx.notify();
                }});
            }}).detach();
        }}))
        .child(div().id(\"cancel\").child(\"Cancel\").on_click(move |_, _, cx| {{
            let st = cancel.clone();
            if st.read(cx).busy {{
                return;
            }}
            st.update(cx, |v, _| {{
                v.busy = true;
            }});
            cx.spawn(async move |cx| {{
                let text = match cancel_order(id).await {{
                    Ok(o) => format!(\"cancelled {{}} open={{}}\", o.id, o.open),
                    Err(e) => format!(\"not cancelled: {{:?}}\", e),
                }};
                st.update(cx, |v, cx| {{
                    v.text = text;
                    v.busy = false;
                    cx.notify();
                }});
            }}).detach();
        }}))
}}"
    )
}

// Schema hashes in their header form, each above `i64::MAX` as half of all real ones are: page
// code carries them as `u64` literals.
const S1: &str = "0x8000000000000011";
const S2: &str = "0x8000000000000022";
const S1B: &str = "0xF0000000000000AA";
const S2B: &str = "0xF0000000000000BB";

fn raw(schema: &str) -> u64 {
    schema
        .parse::<rweb_protocol::SchemaHash>()
        .unwrap()
        .as_u64()
}

#[derive(Serialize, Clone)]
struct OrderV1 {
    id: u64,
    customer: String,
    open: bool,
}

#[derive(Serialize, Clone)]
struct OrderV2 {
    id: u64,
    customer: String,
    open: bool,
    note: String,
}

fn page(models: &str, actions_src: &str) -> Vec<u8> {
    PageSpec::page(
        "/orders/{id}/actions",
        ("actions", "actions"),
        &[("models", models), ("actions", actions_src)],
    )
    .props(vec![])
    .encode()
    .all()
}

fn rpc_path(name: &str) -> String {
    RpcName::parse(name).unwrap().rpc_path()
}

fn reply<T: Serialize>(value: &Result<T, RpcError>) -> Answer {
    Answer::full(200, http::MEDIA_RPC, &postcard::to_allocvec(value).unwrap())
}

/// The `409` stream: code only, for the function's stub modules.
fn conflict(name: &str, models: &str, actions_src: &str, schema: &str) -> Answer {
    let mut spec = PageSpec::page(name, ("", ""), &[]);
    let modules = [("models", models), ("actions", actions_src)];
    spec.entry = None;
    spec.modules = &modules;
    spec.flags = StreamFlags::CODE_ONLY;
    let bytes = spec.encode().all();
    Answer::full(409, http::MEDIA_FRAME, &bytes).header(http::HEADER_SCHEMA, schema)
}

fn setup(server: &Server) -> (Runtime, TreeTab) {
    server.answer(
        "/orders/1/actions",
        Answer::frames(&page(MODELS_V1, &actions(S1, S2))),
    );
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/orders/1/actions"));
    assert_eq!(
        t.handle().state_name(),
        "ready",
        "{:?}",
        t.handle().borrow().state()
    );
    let _ = t.render();
    (rt, t)
}

fn root(view: &View<TreeElement>) -> &TreeElement {
    match view {
        View::Page {
            output: PageOutput::Element(e),
            ..
        } => e,
        other => panic!("not an element page: {other:?}"),
    }
}

fn status(t: &mut TreeTab) -> String {
    let view = t.render();
    root(&view).find("status").expect("status").children[0].text()
}

fn click(t: &mut TreeTab, id: &str) {
    let view = t.render();
    t.click(&view, id).unwrap();
}

#[test]
fn both_server_functions_run_from_an_event_callback() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    assert_eq!(status(&mut t), "idle");
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: true,
        })),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    assert!(t.needs_render());
    assert_eq!(status(&mut t), "loaded Ada open=true");
    let req = server.requests.borrow().last().cloned().unwrap();
    assert_eq!(req.header(http::HEADER_SCHEMA), Some(S1));
    assert_eq!(req.body, postcard::to_allocvec(&(1u64,)).unwrap());

    // The write guard: a second click while the first cancel is in flight does nothing.
    let (answer, pipe) = Answer::fed();
    let answer = Answer {
        status: 200,
        headers: vec![("content-type".into(), http::MEDIA_RPC.into())],
        body: answer.body,
    };
    server.answer(&rpc_path("orders::cancel_order"), answer);
    click(&mut t, "cancel");
    click(&mut t, "cancel");
    let mut tasks = Box::pin(t.run_tasks());
    assert!(poll_once(&mut tasks).is_none());
    pipe.push(
        &postcard::to_allocvec(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: false,
        }))
        .unwrap(),
    );
    pipe.close();
    assert_eq!(poll_once(&mut tasks), Some(vec![]));
    drop(tasks);
    assert_eq!(server.requests_to(&rpc_path("orders::cancel_order")), 1);
    assert_eq!(status(&mut t), "cancelled 1 open=false");

    // A server error is the function's `Err`, not a failed task.
    server.answer(
        &rpc_path("orders::load_order"),
        Answer::full(500, "text/plain", b"down"),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    let text = status(&mut t);
    assert!(
        text.starts_with("load failed:") && text.contains("500"),
        "{text}"
    );
}

#[test]
fn a_409_upgrades_the_page_and_repeats_an_idempotent_call() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    // Keyed state exists in v1.
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: true,
        })),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    assert_eq!(status(&mut t), "loaded Ada open=true");

    let v2 = actions(S1B, S2B);
    server.answer(
        &rpc_path("orders::load_order"),
        conflict("orders::load_order", MODELS_V2, &v2, S1B),
    );
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV2 {
            id: 1,
            customer: "Bea".into(),
            open: true,
            note: "fragile".into(),
        })),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    // Repeated with the new schema, decoded with the new type.
    let schemas: Vec<_> = server
        .requests
        .borrow()
        .iter()
        .filter(|r| r.url.ends_with("load_order"))
        .map(|r| r.header(http::HEADER_SCHEMA).unwrap().to_owned())
        .collect();
    assert_eq!(schemas, vec![S1, S1, S1B]);
    assert_eq!(status(&mut t), "loaded Bea open=true");
    // The keyed state lived through the upgrade: the count went on from 1.
    let view = t.render();
    assert_eq!(root(&view).find("count").unwrap().children[0].text(), "2");
    let notices = t.handle().borrow_mut().take_notices();
    assert!(notices.contains(&Notice::Updated), "{notices:?}");
}

#[test]
fn a_409_on_a_function_that_is_not_idempotent_is_not_repeated() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    let v2 = actions(S1B, S2B);
    server.answer(
        &rpc_path("orders::cancel_order"),
        conflict("orders::cancel_order", MODELS_V2, &v2, S2B),
    );
    click(&mut t, "cancel");
    assert!(run(t.run_tasks()).is_empty());
    assert_eq!(server.requests_to(&rpc_path("orders::cancel_order")), 1);
    let text = status(&mut t);
    assert!(
        text.starts_with("not cancelled:") && text.contains("SchemaConflict"),
        "{text}"
    );
    let notices = t.handle().borrow_mut().take_notices();
    assert!(
        notices.contains(&Notice::UpdatedNotRetried {
            function: "orders::cancel_order".into()
        }),
        "{notices:?}"
    );
}

#[test]
fn two_calls_in_flight_upgrade_once_and_both_resolve() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    let v2 = actions(S1B, S2B);
    let (a1, p1) = Answer::fed();
    let (a2, p2) = Answer::fed();
    let to409 = |a: Answer| Answer {
        status: 409,
        headers: vec![
            ("content-type".into(), http::MEDIA_FRAME.into()),
            (http::HEADER_SCHEMA.into(), S1B.into()),
        ],
        body: a.body,
    };
    server.answer(&rpc_path("orders::load_order"), to409(a1));
    server.answer(&rpc_path("orders::load_order"), to409(a2));
    for _ in 0..2 {
        server.answer(
            &rpc_path("orders::load_order"),
            reply(&Ok::<_, RpcError>(OrderV2 {
                id: 1,
                customer: "Cy".into(),
                open: true,
                note: String::new(),
            })),
        );
    }
    click(&mut t, "refresh");
    click(&mut t, "refresh");
    let mut tasks = Box::pin(t.run_tasks());
    assert!(poll_once(&mut tasks).is_none());
    let mut stream = PageSpec::page("orders::load_order", ("", ""), &[]);
    let modules = [("models", MODELS_V2), ("actions", v2.as_str())];
    stream.entry = None;
    stream.modules = &modules;
    stream.flags = StreamFlags::CODE_ONLY;
    let bytes = stream.encode().all();
    p1.push(&bytes);
    p1.close();
    p2.push(&bytes);
    p2.close();
    assert_eq!(poll_once(&mut tasks), Some(vec![]));
    drop(tasks);
    let notices = t.handle().borrow_mut().take_notices();
    assert_eq!(
        notices.iter().filter(|n| **n == Notice::Updated).count(),
        1,
        "{notices:?}"
    );
    assert_eq!(status(&mut t), "loaded Cy open=true");
    let view = t.render();
    assert_eq!(root(&view).find("count").unwrap().children[0].text(), "2");
}

#[test]
fn an_upgrade_that_does_not_compile_leaves_the_old_code_live() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    let broken = actions(S1B, S2B).replace("pub struct Status {", "pub struct Status { oops");
    server.answer(
        &rpc_path("orders::load_order"),
        conflict("orders::load_order", MODELS_V2, &broken, S1B),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    assert_eq!(server.requests_to(&rpc_path("orders::load_order")), 1);
    let view = t.render();
    match &view {
        View::Page {
            output: PageOutput::Element(e),
            banner: Some(TabError::Compile(ds)),
            ..
        } => {
            assert!(e.find("refresh").is_some(), "the old page still renders");
            assert_eq!(ds[0].file, "actions.rs");
        }
        other => panic!("expected the old page with a banner, got {other:?}"),
    }
    assert!(status(&mut t).contains("SchemaConflict"));
    // The old code still works.
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Old".into(),
            open: true,
        })),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    assert_eq!(status(&mut t), "loaded Old open=true");
}

/// Applies `edits` to the v2 page source.
fn edited(edits: &[(&str, &str)]) -> String {
    let mut src = actions(S1B, S2B);
    for (from, to) in edits {
        assert!(src.contains(from), "{from}");
        src = src.replace(from, to);
    }
    src
}

const STRUCT: &str = "pub struct Status { pub text: String, pub busy: bool, pub count: u32 }";
const INIT: &str = "Status { text: \"idle\".to_string(), busy: false, count: 0 }";
const SHOW: &str = "format!(\"{}\", s.count)";
const BUMP: &str = "v.count += 1;";

/// Loads once (count 1), then a cancel gets a `409` with `v2` (not repeated); returns the tab
/// after the upgrade.
fn upgrade_state_to(v2: &str) -> TreeTab {
    let server = Server::default();
    // The tab holds what it shares with the runtime; the runtime value can go.
    let (_rt, mut t) = setup(&server);
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: true,
        })),
    );
    click(&mut t, "refresh");
    assert!(run(t.run_tasks()).is_empty());
    server.answer(
        &rpc_path("orders::cancel_order"),
        conflict("orders::cancel_order", MODELS_V2, v2, S2B),
    );
    click(&mut t, "cancel");
    assert!(run(t.run_tasks()).is_empty());
    t
}

fn count_text(t: &mut TreeTab) -> String {
    let view = t.render();
    root(&view).find("count").unwrap().children[0].text()
}

#[test]
fn keyed_state_gains_a_field_with_its_default() {
    let v2 = edited(&[
        (
            STRUCT,
            "pub struct Status { pub text: String, pub busy: bool, pub count: u32, pub note: String }",
        ),
        (
            INIT,
            "Status { text: \"idle\".to_string(), busy: false, count: 0, note: \"new\".to_string() }",
        ),
        (SHOW, "format!(\"{}|{}|\", s.count, s.note)"),
    ]);
    let mut t = upgrade_state_to(&v2);
    assert_eq!(count_text(&mut t), "1||");
    assert!(status(&mut t).starts_with("not cancelled:"));
    let notices = t.handle().borrow_mut().take_notices();
    assert!(
        !notices.iter().any(|n| matches!(n, Notice::StateReset(_))),
        "{notices:?}"
    );
}

#[test]
fn keyed_state_loses_a_field() {
    let v2 = edited(&[
        (
            STRUCT,
            "pub struct Status { pub text: String, pub busy: bool }",
        ),
        (INIT, "Status { text: \"idle\".to_string(), busy: false }"),
        (SHOW, "\"gone\".to_string()"),
        (BUMP, ""),
    ]);
    let mut t = upgrade_state_to(&v2);
    assert_eq!(count_text(&mut t), "gone");
    assert!(
        status(&mut t).starts_with("not cancelled:"),
        "the text survived"
    );
    let notices = t.handle().borrow_mut().take_notices();
    assert!(
        !notices.iter().any(|n| matches!(n, Notice::StateReset(_))),
        "{notices:?}"
    );
}

#[test]
fn keyed_state_of_an_incompatible_type_is_reset_with_a_diagnostic() {
    let v2 = edited(&[
        (
            STRUCT,
            "pub struct Status { pub text: String, pub busy: bool, pub count: Vec<String> }",
        ),
        (
            INIT,
            "Status { text: \"idle\".to_string(), busy: false, count: Vec::new() }",
        ),
        (SHOW, "format!(\"{} items\", s.count.len())"),
        (BUMP, "v.count.push(\"x\".to_string());"),
    ]);
    let mut t = upgrade_state_to(&v2);
    assert_eq!(count_text(&mut t), "0 items");
    assert_eq!(status(&mut t), "idle", "reset to the initializer");
    let notices = t.handle().borrow_mut().take_notices();
    let reset = notices
        .iter()
        .find_map(|n| match n {
            Notice::StateReset(d) => Some(d.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no reset notice: {notices:?}"));
    assert_eq!(reset.file, "actions.rs");
    assert!(reset.message.contains("status"), "{reset}");
}

#[test]
fn compiled_client_code_calls_through_the_runtime_transport() {
    use rweb_runtime::transport::ServerRpc;
    let server = Server::default();
    let name = RpcName::parse("orders::load_order").unwrap();
    let schema: rweb_protocol::SchemaHash = S1.parse().unwrap();
    let rpc = Rc::new(
        ServerRpc::new(Rc::new(server.clone()), ORIGIN, RuntimeLimits::DEFAULT)
            .with_schema(&name, schema),
    );
    let previous = ServerRpc::install(rpc.clone());
    server.answer(
        &rpc_path("orders::load_order"),
        reply(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: true,
        })),
    );
    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Order {
        id: u64,
        customer: String,
        open: bool,
    }
    let got: Result<Order, RpcError> = run(rweb::rpc::call(
        "orders::load_order",
        raw(S1),
        true,
        (1u64,),
    ));
    assert_eq!(
        got,
        Ok(Order {
            id: 1,
            customer: "Ada".into(),
            open: true
        })
    );
    let req = server.requests.borrow().last().cloned().unwrap();
    assert_eq!(req.header(http::HEADER_SCHEMA), Some(S1));

    // A conflict is an error for compiled code, and teaches the transport the new schema.
    server.answer(
        &rpc_path("orders::load_order"),
        conflict("orders::load_order", MODELS_V2, &actions(S1B, S2B), S1B),
    );
    let got: Result<Order, RpcError> = run(rweb::rpc::call(
        "orders::load_order",
        raw(S1),
        true,
        (1u64,),
    ));
    let current: rweb_protocol::SchemaHash = S1B.parse().unwrap();
    assert_eq!(
        got,
        Err(RpcError::SchemaConflict {
            current: Some(current)
        })
    );
    use rweb::rpc::RpcTransport as _;
    assert_eq!(rpc.schema_of(&name), Some(current));
    rweb::rpc::__runtime_only_set_transport(previous);
}

#[test]
fn detached_tasks_leave_the_tab_free_while_they_wait() {
    let server = Server::default();
    let (_rt, mut t) = setup(&server);
    let (answer, pipe) = Answer::fed();
    let answer = Answer {
        status: 200,
        headers: vec![("content-type".into(), http::MEDIA_RPC.into())],
        body: answer.body,
    };
    server.answer(&rpc_path("orders::cancel_order"), answer);
    click(&mut t, "cancel");
    assert_eq!(t.queued_tasks(), 1);
    let mut tasks = t.tasks_detached();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(t.queued_tasks(), 0);
    // While the call waits, the tab renders and takes clicks (the busy guard holds).
    assert_eq!(status(&mut t), "idle");
    click(&mut t, "cancel");
    assert_eq!(t.queued_tasks(), 0);
    pipe.push(
        &postcard::to_allocvec(&Ok::<_, RpcError>(OrderV1 {
            id: 1,
            customer: "Ada".into(),
            open: false,
        }))
        .unwrap(),
    );
    pipe.close();
    assert_eq!(poll_once(&mut tasks), Some(vec![]));
    assert!(t.needs_render());
    assert_eq!(status(&mut t), "cancelled 1 open=false");
    assert_eq!(t.live_tasks(), 0);
}

const SHOP: &str = "\
use crate::models::*;
use super::models::order::Order as Placed;
use rweb::prelude::*;
// item
pub async fn load_all(id: u64) -> Result<Vec<Placed>, RpcError> {
    ::rweb::rpc::call(\"shop::load_all\", 0x1000000000000001u64, true, (id,)).await
}
// item
pub async fn load_one(id: u64) -> Result<models::order::Order, RpcError> {
    ::rweb::rpc::call(\"shop::load_one\", 0x1000000000000002u64, true, (id,)).await
}
// item
pub struct Shown { pub text: String }
// item
pub fn shop(order: &Order, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"shown\", cx, |_, _| Shown { text: \"idle\".to_string() });
    let text = state.read(cx).text.clone();
    let id = order.id;
    div()
        .id(\"root\")
        .child(div().id(\"props\").child(format!(\"{} {}\", order.id, order.customer)))
        .child(div().id(\"status\").child(text))
        .child(div().id(\"load\").on_click(move |_, _, cx| {
            let st = state.clone();
            cx.spawn(async move |cx| {
                let all = load_all(id).await.unwrap();
                let one = load_one(id).await.unwrap();
                let text = format!(\"{} {} {}\", all.len(), all[1].customer, one.open);
                st.update(cx, |v, cx| { v.text = text; cx.notify(); });
            }).detach();
        }))
}";

/// Types in props and in server function results are named as page code names them: through a
/// glob of a module that re-exports a nested module's type, a renamed `super::` import, and a
/// path through a nested module. The engine resolves each where it is written.
#[test]
fn types_resolve_through_globs_re_exports_renames_and_nested_modules() {
    let server = Server::default();
    let props = postcard::to_allocvec(&OrderV1 {
        id: 7,
        customer: "Ada".into(),
        open: true,
    })
    .unwrap();
    let modules = [
        (
            "models::order",
            "pub struct Order { pub id: u64, pub customer: String, pub open: bool }",
        ),
        ("models", "pub use self::order::Order;"),
        ("shop", SHOP),
    ];
    server.answer(
        "/shop",
        Answer::frames(
            &PageSpec::page("/shop", ("shop", "shop"), &modules)
                .props(props)
                .encode()
                .all(),
        ),
    );
    let order = |id: u64, customer: &str, open: bool| OrderV1 {
        id,
        customer: customer.into(),
        open,
    };
    server.answer(
        &rpc_path("shop::load_all"),
        reply(&Ok::<_, RpcError>(vec![
            order(7, "Ada", true),
            order(8, "Grace", false),
        ])),
    );
    server.answer(
        &rpc_path("shop::load_one"),
        reply(&Ok::<_, RpcError>(order(7, "Ada", false))),
    );
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/shop"));
    let view = t.render();
    assert_eq!(root(&view).find("props").expect("props").text(), "7 Ada");
    click(&mut t, "load");
    assert!(run(t.run_tasks()).is_empty());
    assert_eq!(status(&mut t), "2 Grace false");
}
