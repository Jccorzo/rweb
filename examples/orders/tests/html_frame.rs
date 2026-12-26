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
use support::{Running, order_guest, runtime, server, with_modules};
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
    let id = path.split('/').nth(2).map_or(0, |id| id.parse().unwrap());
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

/// The page about an order is text, a picture and links as HTML has them, exactly what the shell
/// builds from the page's first render: with no script it reads the same and its links lead
/// where they say.
#[tokio::test]
async fn the_page_about_an_order_is_text_links_and_a_picture_with_no_script() {
    let server = server();
    let path = "/orders/1/about";
    let page = html(&server, path).await;
    let main = main_of(&page);
    assert_eq!(main, rweb_view::html::tree(&guest_tree(path).await));
    assert!(!page.contains("<script"), "{page}");
    // Its text, with each run in its element, in one paragraph.
    let words = &main[main.find("data-rweb-id=\"words\"").unwrap()..];
    let words = &words[..words.find("</p>").unwrap()];
    let mut text = String::new();
    let mut rest = &words[words.find('>').unwrap() + 1..];
    while let Some((before, after)) = rest.split_once('<') {
        text.push_str(before);
        let (tag, after) = after.split_once('>').unwrap();
        if let Some(name) = tag.split(' ').next().filter(|t| !t.starts_with('/')) {
            text.push_str(&format!("[{name}]"));
        }
        rest = after;
    }
    text.push_str(rest);
    assert_eq!(
        text,
        "This order was packed by hand and is on its way to the river depot. \
         [strong]Keep the box: a return is [em]free of charge while the label, [code]RW-0001, \
         can be read. The [a]handbook on packing and returns says how, and [a]the carrier where \
         it is now."
    );
    assert!(
        main.contains("<h1 ") && main.contains(">Order #1</h1>"),
        "{main}"
    );
    // The start tag that has `part`.
    let tag = |part: &str| {
        let at = main
            .find(part)
            .unwrap_or_else(|| panic!("no {part} in {main}"));
        let from = main[..at].rfind('<').unwrap();
        &main[from..from + main[from..].find('>').unwrap()]
    };
    for (id, href) in [
        ("handbook", "/handbook"),
        ("carrier", "https://carrier.example/"),
        ("order", "/orders/1"),
        ("card", "/orders/1/delivery"),
    ] {
        let a = tag(&format!("data-rweb-id=\"{id}\""));
        assert!(a.starts_with("<a "), "{a}");
        assert!(a.contains(&format!(" href=\"{href}\"")), "{a}");
    }
    let img = tag("data-rweb-id=\"picture\"");
    for attr in [
        "<img ",
        " src=\"/images/parcel.png\"",
        " alt=\"A cardboard parcel, taped along its middle\"",
        " width=\"240\"",
        " height=\"150\"",
    ] {
        assert!(img.contains(attr), "{attr}: {img}");
    }
    // The picture is served beside the page.
    let req = Request::get("/images/parcel.png")
        .body(Body::empty())
        .unwrap();
    let res = rweb_example_orders::router(&server)
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    let png = res.into_body().collect().await.unwrap().to_bytes();
    assert!(png.starts_with(b"\x89PNG"));
}

/// The site has an icon of its own, where every browser asks for one.
#[tokio::test]
async fn the_site_has_an_icon() {
    let req = Request::get("/favicon.ico").body(Body::empty()).unwrap();
    let res = rweb_example_orders::router(&server())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/x-icon");
    // A browser asks for it once a day at most.
    assert_eq!(res.headers()["cache-control"], "public, max-age=86400");
    let ico = res.into_body().collect().await.unwrap().to_bytes();
    assert!(ico.len() < 4096, "{}", ico.len());
    // One of 16 pixels a side and one of 32, each where the directory says, and nothing else.
    assert!(ico.starts_with(&[0, 0, 1, 0, 2, 0]));
    let mut at = 6 + 2 * 16;
    for (entry, side) in ico[6..].as_chunks::<16>().0.iter().zip([16u8, 32]) {
        assert_eq!(entry[..2], [side; 2]);
        let number = |i: usize| u32::from_le_bytes(entry[i..i + 4].try_into().unwrap()) as usize;
        assert_eq!(number(12), at);
        at += number(8);
    }
    assert_eq!(at, ico.len());
}

/// The archive with no script is its first rows, how many there are in all, and a way to the
/// others: it does not look as if they were all, and every order can be reached.
#[tokio::test]
async fn the_archive_with_no_script_says_what_it_leaves_out_and_leads_there() {
    use rweb_example_orders::archive::{ARCHIVED, FIRST_ROWS, PER_PAGE};
    let server = server();
    let page = html(&server, "/archive").await;
    let main = main_of(&page);
    assert_eq!(main, rweb_view::html::tree(&guest_tree("/archive").await));
    assert!(!page.contains("<script"), "{page}");
    // What it says of the others is an item of the list too, with no place among them.
    let rows = main.matches("aria-posinset=\"").count();
    assert_eq!(rows, FIRST_ROWS as usize);
    assert_eq!(main.matches("role=\"listitem\"").count(), rows + 1);
    let size = format!("aria-setsize=\"{ARCHIVED}\"");
    assert_eq!(main.matches(&size).count(), FIRST_ROWS as usize);
    let said = format!("{ARCHIVED} in all. Not all of them are shown here.");
    let rest = main.find(&said).expect("it says so");
    assert!(rest > main.rfind("aria-posinset=\"").unwrap(), "after them");
    let more = "href=\"/archive/pages/1\"";
    assert!(main[rest..].contains(more), "{main}");
    // Nothing leaves room for what nobody will draw.
    assert!(!main.contains("margin-top"), "{main}");

    // Page by page, every order, each once.
    let mut path = "/archive/pages/1".to_owned();
    let mut next = ARCHIVED;
    loop {
        let page = html(&server, &path).await;
        for _ in 0..PER_PAGE {
            assert!(
                page.contains(&format!("href=\"/archive/{next}\"")),
                "{path}"
            );
            next -= 1;
        }
        let Some(at) = page.find("<a href=\"/archive/pages/") else {
            break;
        };
        let href = &page[at + "<a href=\"".len()..];
        path = href[..href.find('"').unwrap()].to_owned();
    }
    assert_eq!(next, 0);
    let order = html(&server, "/archive/9").await;
    assert!(order.contains("Archived order #9") && order.contains("returned"));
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
    let config = with_modules(ServerConfig::default(), &bundle);
    let without = Server::new(bundle, config).unwrap();
    let before = html(&without, "/orders/1/actions").await;
    assert!(before.contains("<main>\n<article>\n"), "{before}");
    for render in [panicking as rweb::guest::RenderFn, failing] {
        let page = PageMeta {
            first_frame: Some(render),
            ..actions_page()
        };
        let bundle = rweb_example_orders::bundle().unwrap().with_page(page);
        let config = with_modules(ServerConfig::default(), &bundle);
        let server = Server::new(bundle, config).unwrap();
        for _ in 0..2 {
            assert_eq!(html(&server, "/orders/1/actions").await, before);
        }
    }
}
