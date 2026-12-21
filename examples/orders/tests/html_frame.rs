//! An interactive page asked for as HTML: its body is its first frame, written as the view
//! format's HTML definition says, which is what the wasm shell builds from the page's first
//! render; the head and the boot data are as before. A page whose first render fails, and every
//! document page, is the HTML it always was.

#[allow(dead_code)]
mod support;

use std::rc::Rc;

use axum::body::Body;
use http_body_util::BodyExt;
use hyper::{Request, StatusCode};
use rweb::guest::{PageArgs, PageError};
use rweb::meta::PageMeta;
use rweb::ui::{App, Div, Window};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::view::{ViewBatch, ViewReader};
use rweb_server::http::{Server, ServerConfig};
use rweb_view::BatchKind;
use support::{Running, runtime, server};
use tower::ServiceExt;

const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

async fn html(server: &Server, path: &str) -> String {
    let req = Request::get(path)
        .header("accept", BROWSER)
        .body(Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{path}");
    let body = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(body.to_vec()).unwrap()
}

/// What `<main>` holds.
fn main_of(html: &str) -> &str {
    let start = html.find("<main>\n").unwrap() + "<main>\n".len();
    let end = html.rfind("\n</main>").unwrap();
    &html[start..end]
}

/// The tree the interpreted page builds from its first render, as the shell gets it.
async fn interpreted_tree(path: &str) -> rweb_view::Tree {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    t.handle().navigate(path).await;
    let first: ViewBatch = match t.render_view() {
        View::Page {
            output: PageOutput::Element(Ok(b)),
            banner: None,
            ..
        } => b,
        other => panic!("not a clean element page: {other:?}"),
    };
    assert_eq!(first.kind, BatchKind::Snapshot);
    let page = t.view_tree().unwrap().0;
    let mut reader = ViewReader::default();
    reader.show(page, Ok(&first));
    rweb_view::Tree::clone(reader.tree())
}

#[tokio::test]
async fn the_interactive_page_s_html_is_its_first_frame() {
    let server = server();
    for path in ["/orders/1/actions", "/orders/2/actions"] {
        let page = html(&server, path).await;
        let tree = interpreted_tree(path).await;
        // The body is the page's first frame, exactly what the shell builds from it.
        assert_eq!(main_of(&page), rweb_view::html::tree(&tree), "{path}");
        assert!(!page.contains("<article>"), "{path}: {page}");
        // Its text and structure: the buttons with their ids, roles and node ids.
        let root = tree.root().unwrap();
        assert!(
            main_of(&page).starts_with(&format!(
                "<div data-rweb-node=\"{root}\" class=\"rweb-box\""
            )),
            "{page}"
        );
        for (_, node, _) in tree.walk() {
            if let Some(text) = node.text() {
                assert!(
                    page.contains(&rweb_view::html::escape_text(text)),
                    "{path}: {text}"
                );
            }
        }
        for id in ["status", "refresh", "cancel"] {
            assert!(
                page.contains(&format!("data-rweb-id=\"{id}\"")),
                "{path}: {id}"
            );
        }
        assert!(page.contains("role=\"button\" tabindex=\"0\""), "{page}");
        // The head and the boot data are as before.
        assert!(page.contains("<title>"), "{page}");
        assert!(page.contains("id=\"rweb-boot\""), "{page}");
        assert!(
            page.find("</main>").unwrap() < page.find("id=\"rweb-boot\"").unwrap(),
            "{page}"
        );
    }
    // Document pages are the semantic HTML they were.
    for path in ["/orders", "/orders/1", "/handbook", "/showroom"] {
        assert!(
            html(&server, path).await.contains("<main>\n<article>\n"),
            "{path}"
        );
    }
}

fn actions_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap()
}

fn panicking(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    panic!("the first render panicked")
}

fn failing(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Err(PageError::MissingParam("nope".into()))
}

#[tokio::test]
async fn a_page_whose_first_render_fails_is_the_html_it_was() {
    // Today's HTML: the page without a first frame at all.
    let without = PageMeta {
        first_frame: None,
        ..actions_page()
    };
    let without = Server::new(
        rweb_example_orders::bundle().unwrap().with_page(without),
        ServerConfig::default(),
    );
    let before = html(&without, "/orders/1/actions").await;
    assert!(before.contains("<main>\n<article>\n"), "{before}");
    for render in [panicking as rweb::guest::RenderFn, failing] {
        let page = PageMeta {
            first_frame: Some(render),
            ..actions_page()
        };
        let server = Server::new(
            rweb_example_orders::bundle().unwrap().with_page(page),
            ServerConfig::default(),
        );
        for _ in 0..2 {
            assert_eq!(html(&server, "/orders/1/actions").await, before);
        }
    }
}
