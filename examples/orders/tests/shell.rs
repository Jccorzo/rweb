//! The wasm shell's files through the example's router: immutable caching keyed by the set's
//! hash, entity tags, content types, only the interactive pages loading it (those its guest
//! modules run), and `404` for every path that is not one of its files.

// The guest modules; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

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
    let config = support::with_modules(config, &bundle);
    Server::new(bundle, config).unwrap()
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
async fn only_the_pages_its_guest_modules_run_load_the_shell() {
    let shell = shell();
    let with = server(Some(shell.clone()));
    let page = |path: &str, accept: &str| {
        Request::get(path)
            .header("accept", accept)
            .body(Body::empty())
            .unwrap()
    };
    // A document page: the HTML is the page, with no script.
    let r = call(&with, page("/orders/1", BROWSER)).await;
    assert_eq!(r.status, StatusCode::OK);
    let html = r.text();
    assert!(!html.contains("/_rweb/shell/"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    // An interactive page loads the shell, which runs its guest: the module that has the page, and
    // not the other (`crates/rweb-server/tests/guest_module.rs` has what else it carries).
    let modules = support::example_modules()
        .map(|m| rweb_protocol::http::guest_path(&rweb_runtime::guest::ModuleHash::of(&m).0));
    for (path, own, other) in [
        ("/orders/1/actions", &modules[0], &modules[1]),
        ("/orders/1/delivery", &modules[1], &modules[0]),
    ] {
        let r = call(&with, page(path, BROWSER)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(r.text().contains(&shell.path("boot.js")), "{}", r.text());
        assert!(r.text().contains(own), "{path}: {}", r.text());
        assert!(!r.text().contains(other), "{path}: {}", r.text());
    }
    // Error pages load nothing.
    let r = call(&with, page("/nope", BROWSER)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(!r.text().contains("<script"));
    // Markdown is untouched.
    let r = call(&with, page("/orders/1", "text/markdown")).await;
    assert!(!r.text().contains("_rweb"));
}
