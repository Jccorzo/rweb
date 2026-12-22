//! An interactive page asked for as HTML: its body is its first frame, written as the view
//! format's HTML definition says, which is what the wasm shell builds from the page's first
//! render; the head is as before. A page whose first render fails, and every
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
use rweb_server::http::{Server, ServerConfig};
use support::{Running, order_guest, runtime, server, with_module};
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

/// The tree the page's guest builds from its first render, as the shell gets it.
async fn guest_tree(path: &str) -> rweb_view::Tree {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let id: u64 = path.split('/').nth(2).unwrap().parse().unwrap();
    let route = path.replace(&format!("/{id}/"), "/{id}/");
    let page = order_guest(&rt, &running.origin(), &route, id).await;
    rweb_view::Tree::clone(&page.tree())
}

#[tokio::test]
async fn the_interactive_page_s_html_is_its_first_frame() {
    let server = server();
    for path in ["/orders/1/actions", "/orders/2/actions"] {
        let page = html(&server, path).await;
        let tree = guest_tree(path).await;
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
        // The head is as before; with no shell, the page loads nothing and carries no boot
        // data.
        assert!(page.contains("<title>"), "{page}");
        assert!(!page.contains("<script"), "{page}");
    }
    // Document pages are the semantic HTML they were.
    for path in ["/orders", "/orders/1", "/handbook", "/showroom"] {
        assert!(
            html(&server, path).await.contains("<main>\n<article>\n"),
            "{path}"
        );
    }
}

/// The form page's HTML is the form, made of the browser's own controls, exactly what the shell
/// builds from the page's first render; with no script it shows, and sends nothing.
#[tokio::test]
async fn the_form_page_s_html_is_the_real_form() {
    let server = server();
    let path = "/orders/1/delivery";
    let page = html(&server, path).await;
    assert_eq!(
        main_of(&page),
        rweb_view::html::tree(&guest_tree(path).await)
    );
    // Each control is the element a browser has for it, found by its name.
    let start_of = |name: &str| {
        let at = page
            .find(&format!(" name=\"{name}\""))
            .unwrap_or_else(|| panic!("no {name} in {page}"));
        let from = page[..at].rfind('<').unwrap();
        &page[from..from + page[from..].find('>').unwrap()]
    };
    let recipient = start_of("recipient");
    assert!(recipient.starts_with("<input "), "{recipient}");
    for attr in [
        "type=\"text\"",
        "maxlength=\"80\"",
        "placeholder=\"Who receives it\"",
        "aria-label=\"Recipient\"",
        " required",
    ] {
        assert!(recipient.contains(attr), "{attr}: {recipient}");
    }
    assert!(start_of("note").starts_with("<textarea "), "{page}");
    assert!(start_of("gift").contains("type=\"checkbox\""), "{page}");
    assert_eq!(page.matches("type=\"radio\"").count(), 3, "{page}");
    assert!(page.contains("<form "), "{page}");
    assert!(page.contains("<button "), "{page}");
    // No address to submit to: nothing is sent without the page's code.
    assert!(
        !page.contains("action=") && !page.contains("<script"),
        "{page}"
    );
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
    let bundle = rweb_example_orders::bundle().unwrap().with_page(without);
    let config = with_module(ServerConfig::default(), &bundle);
    let without = Server::new(bundle, config).unwrap();
    let before = html(&without, "/orders/1/actions").await;
    assert!(before.contains("<main>\n<article>\n"), "{before}");
    for render in [panicking as rweb::guest::RenderFn, failing] {
        let page = PageMeta {
            first_frame: Some(render),
            ..actions_page()
        };
        let bundle = rweb_example_orders::bundle().unwrap().with_page(page);
        let config = with_module(ServerConfig::default(), &bundle);
        let server = Server::new(bundle, config).unwrap();
        for _ in 0..2 {
            assert_eq!(html(&server, "/orders/1/actions").await, before);
        }
    }
}
