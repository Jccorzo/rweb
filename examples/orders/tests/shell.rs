//! The wasm shell's files through the example's router: immutable caching keyed by the set's
//! hash, entity tags, content types, the module script in pages only when a shell is
//! configured, and `404` for every path that is not one of its files.

use axum::body::Body;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Request, StatusCode};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::shell::ShellAssets;
use tower::ServiceExt;

const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

struct Reply {
    status: StatusCode,
    headers: hyper::HeaderMap,
    body: Bytes,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

fn shell() -> ShellAssets {
    ShellAssets::from_files([
        (
            "boot.js".to_owned(),
            b"import init from './rweb_wasm_shell.js'; init();".to_vec(),
        ),
        (
            "rweb_wasm_shell.js".to_owned(),
            b"export default async function init() {}".to_vec(),
        ),
        (
            "rweb_wasm_shell_bg.wasm".to_owned(),
            b"\0asm\x01\0\0\0".to_vec(),
        ),
    ])
    .unwrap()
}

fn server(shell: Option<ShellAssets>) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap_or_else(|e| panic!("{e}"));
    let mut config = ServerConfig::default();
    if let Some(s) = shell {
        config = config.with_shell(s);
    }
    Server::new(bundle, config)
}

async fn call(server: &Server, req: Request<Body>) -> Reply {
    let res = server.router().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes(),
    }
}

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn the_files_are_immutable_with_tags_and_types() {
    let shell = shell();
    let server = server(Some(shell.clone()));
    for (name, media) in [
        ("boot.js", "text/javascript; charset=utf-8"),
        ("rweb_wasm_shell.js", "text/javascript; charset=utf-8"),
        ("rweb_wasm_shell_bg.wasm", "application/wasm"),
    ] {
        let path = shell.path(name);
        assert!(path.starts_with(&format!("/_rweb/shell/{}/", shell.hash())));
        let r = call(&server, get(&path)).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        assert_eq!(r.header("content-type"), Some(media));
        assert_eq!(
            r.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        let file = shell.files().iter().find(|f| f.name() == name).unwrap();
        assert_eq!(&r.body[..], &file.bytes()[..]);
        let etag = r.header("etag").unwrap().to_owned();
        assert_eq!(etag, file.etag());

        // A cache that has it revalidates for free.
        for tags in [etag.clone(), format!("\"other\", {etag}"), "*".to_owned()] {
            let req = Request::get(&path)
                .header("if-none-match", tags)
                .body(Body::empty())
                .unwrap();
            let r = call(&server, req).await;
            assert_eq!(r.status, StatusCode::NOT_MODIFIED);
            assert!(r.body.is_empty());
            assert_eq!(r.header("etag"), Some(etag.as_str()));
            assert_eq!(
                r.header("cache-control"),
                Some("public, max-age=31536000, immutable")
            );
        }
        let req = Request::get(&path)
            .header("if-none-match", "\"other\"")
            .body(Body::empty())
            .unwrap();
        assert_eq!(call(&server, req).await.status, StatusCode::OK);

        let head = Request::head(&path).body(Body::empty()).unwrap();
        let r = call(&server, head).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.header("content-type"), Some(media));
    }
    let post = Request::post(shell.path("boot.js"))
        .body(Body::empty())
        .unwrap();
    let r = call(&server, post).await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(r.header("allow"), Some("GET, HEAD"));
}

#[tokio::test]
async fn unknown_hashes_names_and_hostile_paths_are_404() {
    let shell = shell();
    let with = server(Some(shell.clone()));
    let without = server(None);
    let hash = shell.hash();
    let other = "0".repeat(64);
    for path in [
        format!("/_rweb/shell/{other}/boot.js"),
        format!("/_rweb/shell/{}/boot.js", hash.to_uppercase()),
        format!("/_rweb/shell/{hash}/missing.js"),
        format!("/_rweb/shell/{hash}/boot.js/"),
        format!("/_rweb/shell/{hash}/boot.js/x"),
        format!("/_rweb/shell/{hash}/./boot.js"),
        format!("/_rweb/shell/{hash}/../{hash}/boot.js"),
        format!("/_rweb/shell/{hash}/%62oot.js"),
        format!("/_rweb/shell/{hash}//boot.js"),
        format!("/_rweb/shell/{hash}/"),
        format!("/_rweb/shell/{hash}"),
        "/_rweb/shell/".to_owned(),
        "/_rweb/shell".to_owned(),
        format!("/_rweb/shell/{hash}/..%2f..%2fCargo.toml"),
    ] {
        let r = call(&with, get(&path)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(r.header("cache-control"), None, "{path}");
    }
    // A server without a shell serves none of it.
    let r = call(&without, get(&shell.path("boot.js"))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_load_the_shell_only_when_one_is_configured() {
    let shell = shell();
    let with = server(Some(shell.clone()));
    let without = server(None);
    let page = |accept: &str| {
        Request::get("/orders/1")
            .header("accept", accept)
            .body(Body::empty())
            .unwrap()
    };
    let r = call(&with, page(BROWSER)).await;
    assert_eq!(r.status, StatusCode::OK);
    let html = r.text();
    let script = format!(
        "<script type=\"module\" src=\"/_rweb/shell/{}/boot.js\"></script>",
        shell.hash()
    );
    assert!(html.contains(&script), "{html}");
    assert!(html.contains(&format!(
        "<link rel=\"preload\" href=\"/_rweb/shell/{}/rweb_wasm_shell_bg.wasm\" as=\"fetch\" type=\"application/wasm\" crossorigin>",
        shell.hash()
    )));
    // The script loads after the head; the page's content and boot data are in the HTML.
    assert!(html.find(&script).unwrap() < html.find("<main>").unwrap());
    assert!(html.contains("<main>\n<article>\n"));
    assert!(html.contains("id=\"rweb-boot\""));

    let r = call(&without, page(BROWSER)).await;
    assert!(!r.text().contains("/_rweb/shell/"));
    assert_eq!(r.text().matches("<script").count(), 1, "the boot data only");

    // Error pages have no boot data and load no shell.
    let r = call(
        &with,
        Request::get("/nope")
            .header("accept", BROWSER)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(!r.text().contains("<script"));

    // Markdown is untouched.
    let r = call(&with, page("text/markdown")).await;
    assert!(!r.text().contains("_rweb"));
}
