//! The GPUI binding in a headless window: a document page comes out as the same value as on
//! every backend, and an interactive page renders, takes a click and calls a server function
//! from a task on GPUI's executor. Runs with `cargo +stable test --features gpui-test`.

#![cfg(feature = "gpui-test")]

mod support;

use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, AppContext as _, Bounds, Context, Entity, IntoElement,
    ParentElement as _, Point, Render, Styled as _, TestAppContext, Window, WindowBounds,
    WindowOptions, div, px, size,
};
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::rpc::RpcError;
use rweb_protocol::{RpcName, http};
use rweb_runtime::gpui::GpuiBackend;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabHandle};
use support::*;

const DOC_PAGE: &str = "\
pub fn page() -> Document {
    Document::new()
        .title(\"Hello\")
        .block(DocBlock::heading(1, \"Hello\"))
        .block(DocBlock::paragraph([InlineSpan::text(\"from \"), InlineSpan::strong(\"GPUI\")]))
}";

const UI_PAGE: &str = "\
pub async fn bump(n: u64) -> Result<u64, RpcError> {
    ::rweb::rpc::call(\"m::bump\", \"0x0000000000000001\", true, (n,)).await
}
pub struct Count { pub n: u64, pub text: String }
pub fn page(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0, text: \"start\".to_string() });
    let s = state.read(cx);
    let label = format!(\"{} {}\", s.n, s.text);
    let h = state.clone();
    div()
        .id(\"root\")
        .test_support()
        .aria_label(label)
        .child(div().id(\"go\").test_support().aria_label(\"go\").child(\"Go\").on_click(move |_, _, cx| {
            let st = h.clone();
            cx.spawn(async move |cx| {
                let r = bump(1).await;
                st.update(cx, |v, cx| {
                    match r {
                        Ok(n) => v.n = n,
                        Err(e) => v.text = format!(\"{:?}\", e),
                    }
                    cx.notify();
                });
            }).detach();
        }))
}";

/// Shows one tab's page; documents are kept for the test to read.
struct Harness {
    tab: TabHandle<GpuiBackend>,
    documents: Vec<Document>,
    errors: Vec<String>,
}

impl Render for Harness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: View<AnyElement> = self.tab.borrow_mut().render(Some(window), cx);
        match view {
            View::Page {
                output: PageOutput::Element(el),
                banner: None,
                ..
            } => div().size_full().child(el),
            View::Page {
                output: PageOutput::Document(d),
                banner: None,
                ..
            } => {
                self.documents.push(d);
                div()
            }
            View::Page {
                banner: Some(e), ..
            }
            | View::Error(e) => {
                self.errors.push(e.to_string());
                div()
            }
            View::Page { .. } | View::Blank => {
                self.errors.push("nothing to show".to_owned());
                div()
            }
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    server: &Server,
    path: &str,
) -> (AnyWindowHandle, Entity<Harness>) {
    cx.executor().allow_parking();
    let server = server.clone();
    let path = path.to_owned();
    cx.update(move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(600.), px(400.)),
            })),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let rt = Runtime::new(
                Rc::new(server),
                Rc::new(DefaultEmbedder),
                RuntimeLimits::DEFAULT,
            );
            let tab = rt.open_gpui_tab(ORIGIN, window, cx).unwrap();
            run(tab.navigate(&path));
            cx.new(|_| Harness {
                tab,
                documents: Vec::new(),
                errors: Vec::new(),
            })
        })
        .expect("the window opens")
    })
}

#[gpui_kit::test]
fn a_document_page_is_the_sdk_value(cx: &mut TestAppContext) {
    let server = Server::default();
    server.answer(
        "/doc",
        Answer::frames(
            &PageSpec::page("/doc", ("m", "page"), &[("m", DOC_PAGE)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let (window, harness) = open(cx, &server, "/doc");
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let (docs, errors) = harness.read_with(cx, |h, _| (h.documents.clone(), h.errors.clone()));
    assert!(errors.is_empty(), "{errors:?}");
    let expected = Document::new()
        .title("Hello")
        .block(DocBlock::heading(1, "Hello"))
        .block(DocBlock::paragraph([
            InlineSpan::text("from "),
            InlineSpan::strong("GPUI"),
        ]));
    assert_eq!(docs.last(), Some(&expected));
}

#[gpui_kit::test]
fn an_interactive_page_calls_a_server_function_from_a_click(cx: &mut TestAppContext) {
    let server = Server::default();
    server.answer(
        "/ui",
        Answer::frames(
            &PageSpec::page("/ui", ("m", "page"), &[("m", UI_PAGE)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    server.answer(
        &RpcName::parse("m::bump").unwrap().rpc_path(),
        Answer::full(
            200,
            http::MEDIA_RPC,
            &postcard::to_allocvec(&Ok::<u64, RpcError>(41)).unwrap(),
        ),
    );
    let (window, harness) = open(cx, &server, "/ui");
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let errors = harness.read_with(cx, |h, _| h.errors.clone());
    assert!(errors.is_empty(), "{errors:?}");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("root").label(), Some("0 start"));
        window.click("go", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let label = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("root").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(label.as_deref(), Some("41 start"));
    assert_eq!(
        server.requests_to(&RpcName::parse("m::bump").unwrap().rpc_path()),
        1
    );
    let errors = harness.read_with(cx, |h, _| h.errors.clone());
    assert!(errors.is_empty(), "{errors:?}");
}
