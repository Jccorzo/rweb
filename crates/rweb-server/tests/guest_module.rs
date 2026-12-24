//! The server's guest module: loading it at startup (every refusal), the server that does not
//! start while an interactive page has no module serving it, the `GUEST_MODULE` and
//! `GUEST_INPUT` frames in the frame streams of the pages it serves (and only those), the module
//! endpoint (as it is, and zstd-compressed to a client that takes that), and
//! the HTML of the pages it serves: the only pages that load the wasm shell, with boot data
//! that names the guest.
//!
//! The module here is a minimal WebAssembly binary holding only a self-description: the
//! server reads the bytes and that section, never compiles them.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::meta::Runs;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::{MEDIA_FRAME, RpcName, guest_path};
use rweb_server::AppBundle;
use rweb_server::guest::{GuestModule, GuestModuleError, MAX_GUEST_MODULE_BYTES};
use rweb_server::http::{GUEST_BUILD_COMMAND, Server, ServerConfig, StartError};
use rweb_server::shell::ShellAssets;
use rweb_view::guest::section::{Description, NAME};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";
const DELIVERY: &str = "/orders/{id}/delivery";
const ABOUT: &str = "/orders/{id}/about";
const ITEMS: &str = "/orders/{id}/items";
const SHIPPING: &str = "/orders/{id}/shipping";
const ARCHIVE: &str = "/archive";

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

/// A WebAssembly 1.0 preamble, then a custom section named `name` holding `payload`.
fn module_with_section(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut section = Vec::new();
    leb(&mut section, name.len());
    section.extend_from_slice(name.as_bytes());
    section.extend_from_slice(payload);
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    m.push(0);
    leb(&mut m, section.len());
    m.extend_from_slice(&section);
    m
}

fn leb(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// The build identity of the example's pages, as the example's guest module carries it.
fn app_build() -> Option<Vec<u8>> {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .and_then(|p| p.build)
        .map(|b| b.as_bytes().to_vec())
}

/// A module of the example's build serving `routes`.
fn describing(routes: &[&str]) -> Vec<u8> {
    describing_build(routes, app_build())
}

/// A module serving `routes` that carries the build identity `build`.
fn describing_build(routes: &[&str], build: Option<Vec<u8>>) -> Vec<u8> {
    let d = Description {
        contract: rweb_view::guest::CONTRACT,
        // What the SDK writes in a module, and not the level this server's own vocabulary has.
        level: Some(rweb_view::vocab::NEEDED_LEVEL),
        routes: routes.iter().map(|r| (*r).to_owned()).collect(),
        build,
    };
    module_with_section(NAME, &d.encode())
}

fn loaded() -> GuestModule {
    GuestModule::from_bytes(
        describing(&[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING]),
        &bundle(),
    )
    .unwrap()
}

async fn send(server: &Server, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let res = server.router().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

async fn frames_of(server: &Server, path: &str) -> Vec<u8> {
    let req = Request::get(path)
        .header(header::ACCEPT, MEDIA_FRAME)
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(server, req).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    body
}

fn decode(bytes: &[u8]) -> Vec<Frame> {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    frames
}

/// What the loader of the page at `path` produces.
async fn loaded_props(path: &str) -> Vec<u8> {
    let manifest = rweb_example_orders::manifest();
    let (page, params) = manifest
        .pages()
        .iter()
        .find_map(|p| p.pattern().unwrap().matches(path).map(|m| (p, m)))
        .unwrap();
    (page.load)(params, rweb::meta::Wants::Props)
        .await
        .unwrap()
        .props
}

#[tokio::test]
async fn the_page_it_serves_announces_the_module_first_and_its_input_last() {
    let module = loaded();
    let server = Server::new(bundle(), ServerConfig::default().with_guest(module.clone())).unwrap();
    let frames = decode(&frames_of(&server, "/orders/1/actions").await);
    let kinds: Vec<u8> = frames.iter().map(|f| f.kind().as_u8()).collect();
    // The page's first frame (`tests/first_frame.rs`) goes right before the input.
    assert_eq!(kinds, [0x40, 0x01, 0x42, 0x41]);
    let (Frame::GuestModule(g), Frame::GuestInput(i)) = (&frames[0], &frames[3]) else {
        panic!("expected the module first and the input last: {frames:?}")
    };
    assert_eq!(&g.module, module.hash());
    assert_eq!(g.size as usize, module.bytes().len());
    assert_eq!(g.contract, rweb_view::guest::CONTRACT);
    assert_eq!(g.level, rweb_view::vocab::NEEDED_LEVEL);
    let input: rweb::guest::PageInput = postcard::from_bytes(&i.input).unwrap();
    assert_eq!(
        input.props,
        loaded_props("/orders/1/actions").await,
        "what the loader produced"
    );
    let schema = |name: &str| {
        server
            .schema(&RpcName::parse(name).unwrap())
            .unwrap()
            .as_u64()
    };
    let mut schemas = input.schemas.clone();
    schemas.sort();
    assert_eq!(
        schemas,
        [
            (
                "orders::cancel_order".to_owned(),
                schema("orders::cancel_order")
            ),
            (
                "orders::load_order".to_owned(),
                schema("orders::load_order")
            ),
            (
                "orders::save_delivery".to_owned(),
                schema("orders::save_delivery")
            ),
        ],
        "every server function, with its schema hash"
    );
}

#[tokio::test]
async fn other_pages_and_frame_only_streams_are_not_announced() {
    let server = Server::new(bundle(), ServerConfig::default().with_guest(loaded())).unwrap();
    for path in ["/orders", "/orders/1"] {
        let frames = decode(&frames_of(&server, path).await);
        assert!(
            !frames
                .iter()
                .any(|f| matches!(f, Frame::GuestModule(_) | Frame::GuestInput(_))),
            "{path}: {frames:?}"
        );
    }
    let req = Request::get("/orders/1/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header("x-rweb-mode", "frame")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(&server, req).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !decode(&body)
            .iter()
            .any(|f| matches!(f, Frame::GuestModule(_) | Frame::GuestInput(_)))
    );
}

#[test]
fn a_server_with_an_interactive_page_and_no_module_serving_it_does_not_start() {
    // No module at all: the one interactive page is named, with the command that builds one.
    let e = Server::new(bundle(), ServerConfig::default()).unwrap_err();
    assert_eq!(
        e,
        StartError::UnservedPages {
            routes: vec![
                ARCHIVE.to_owned(),
                ABOUT.to_owned(),
                ACTIONS.to_owned(),
                DELIVERY.to_owned(),
                ITEMS.to_owned(),
                SHIPPING.to_owned()
            ],
            has_module: false
        }
    );
    let text = e.to_string();
    assert!(text.contains(ACTIONS), "{text}");
    assert!(text.contains(GUEST_BUILD_COMMAND), "{text}");
    assert!(text.contains("with_guest"), "{text}");
    // A module that does not list a page that became interactive since it was built.
    let detail = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_detail")
        .unwrap();
    let grown = bundle().with_page(rweb::meta::PageMeta {
        data: None,
        ..detail
    });
    let module = GuestModule::from_bytes(
        describing(&[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING]),
        &grown,
    )
    .unwrap();
    let e = Server::new(grown, ServerConfig::default().with_guest(module)).unwrap_err();
    assert_eq!(
        e,
        StartError::UnservedPages {
            routes: vec!["/orders/{id}".to_owned()],
            has_module: true
        }
    );
    assert!(e.to_string().contains("build it again"), "{e}");
    // Every interactive page served: it starts.
    assert!(Server::new(bundle(), ServerConfig::default().with_guest(loaded())).is_ok());
}

#[test]
fn a_server_given_a_module_built_from_other_source_does_not_start() {
    let app = rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .unwrap()
        .build
        .expect("the example's pages carry a build identity");
    let start = |build: Option<Vec<u8>>| {
        let module = GuestModule::from_bytes(
            describing_build(&[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING], build),
            &bundle(),
        )
        .unwrap();
        Server::new(bundle(), ServerConfig::default().with_guest(module))
    };
    // The same identity: it starts.
    assert!(start(Some(app.as_bytes().to_vec())).is_ok());
    // Another identity (a module built from another version of the app's source).
    let mut other = app.as_bytes().to_vec();
    other[0] ^= 1;
    let e = start(Some(other.clone())).unwrap_err();
    assert_eq!(
        e,
        StartError::OtherSource {
            routes: vec![
                ARCHIVE.to_owned(),
                ABOUT.to_owned(),
                ACTIONS.to_owned(),
                DELIVERY.to_owned(),
                ITEMS.to_owned(),
                SHIPPING.to_owned()
            ],
            app,
            module: Some(other.clone()),
        }
    );
    let text = e.to_string();
    assert!(text.contains("built from other source"), "{text}");
    assert!(text.contains(ACTIONS), "{text}");
    assert!(text.contains(GUEST_BUILD_COMMAND), "{text}");
    assert!(text.contains(&app.to_string()), "{text}");
    let short: String = other[..8].iter().map(|b| format!("{b:02x}")).collect();
    assert!(text.contains(&short), "{text}");
    // An identity of another length is another identity too.
    assert!(matches!(
        start(Some(app.as_bytes()[..16].to_vec())).unwrap_err(),
        StartError::OtherSource { .. }
    ));
    // No identity at all (a module that does not say which build it belongs to).
    let e = start(None).unwrap_err();
    assert_eq!(
        e,
        StartError::OtherSource {
            routes: vec![
                ARCHIVE.to_owned(),
                ABOUT.to_owned(),
                ACTIONS.to_owned(),
                DELIVERY.to_owned(),
                ITEMS.to_owned(),
                SHIPPING.to_owned()
            ],
            app,
            module: None,
        }
    );
    let text = e.to_string();
    assert!(text.contains("says no build"), "{text}");
    assert!(text.contains(GUEST_BUILD_COMMAND), "{text}");
}

#[test]
fn the_start_up_checks_are_for_the_pages_that_run_as_guests() {
    let driving = || {
        ServerConfig::default()
            .with_page_runs(ACTIONS, Runs::Server)
            .with_page_runs(DELIVERY, Runs::Server)
            .with_page_runs(ABOUT, Runs::Server)
            .with_page_runs(ITEMS, Runs::Server)
            .with_page_runs(SHIPPING, Runs::Server)
            .with_page_runs(ARCHIVE, Runs::Server)
    };
    let other = || Some(vec![1; 32]);
    let module = |routes: &[&str], app: &AppBundle| {
        GuestModule::from_bytes(describing_build(routes, other()), app).unwrap()
    };
    // A page driven by its server needs no module at all.
    assert!(Server::new(bundle(), driving()).is_ok());
    // One source, either place: a module from other source is refused where the page runs as a
    // guest, and is nothing to the page where the server runs it.
    let as_guest = ServerConfig::default().with_guest(module(
        &[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING],
        &bundle(),
    ));
    assert!(matches!(
        Server::new(bundle(), as_guest).unwrap_err(),
        StartError::OtherSource { routes, .. } if routes == [ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING]
    ));
    let by_server = driving().with_guest(module(
        &[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING],
        &bundle(),
    ));
    assert!(Server::new(bundle(), by_server).is_ok());
    // An app with a page in each place: only the guest's is checked, and named.
    let detail = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == "/orders/{id}")
        .unwrap();
    let two = || {
        bundle().with_page(rweb::meta::PageMeta {
            data: None,
            ..detail
        })
    };
    assert!(matches!(
        Server::new(two(), driving()).unwrap_err(),
        StartError::UnservedPages { routes, .. } if routes == ["/orders/{id}"]
    ));
    let both = driving().with_guest(module(&[ACTIONS, "/orders/{id}"], &two()));
    assert!(matches!(
        Server::new(two(), both).unwrap_err(),
        StartError::OtherSource { routes, .. } if routes == ["/orders/{id}"]
    ));
}

#[test]
fn a_server_whose_pages_carry_no_build_identity_accepts_any_module() {
    let page = |route| {
        *rweb_example_orders::manifest()
            .pages()
            .iter()
            .find(|p| p.route == route)
            .unwrap()
    };
    let pages = [ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING].map(page);
    let without = || {
        pages.into_iter().fold(bundle(), |b, page| {
            b.with_page(rweb::meta::PageMeta {
                build: None,
                ..page
            })
        })
    };
    for build in [None, Some(vec![1; 32]), app_build()] {
        let module = GuestModule::from_bytes(
            describing_build(&[ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING], build),
            &without(),
        )
        .unwrap();
        assert!(Server::new(without(), ServerConfig::default().with_guest(module)).is_ok());
    }
}

#[tokio::test]
async fn the_module_endpoint_is_immutable_and_exact() {
    let module = loaded();
    let server = Server::new(bundle(), ServerConfig::default().with_guest(module.clone())).unwrap();
    let path = guest_path(module.hash());
    let (status, headers, body) =
        send(&server, Request::get(&path).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, module.bytes().to_vec());
    assert_eq!(headers["content-type"], "application/wasm");
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(headers["etag"], format!("\"{}\"", module.hash_hex()));
    assert_eq!(headers["x-content-type-options"], "nosniff");

    let (status, headers, body) =
        send(&server, Request::head(&path).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["etag"], format!("\"{}\"", module.hash_hex()));
    assert!(body.is_empty());

    let conditional = Request::get(&path)
        .header(header::IF_NONE_MATCH, module.etag())
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&server, conditional).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );

    for wrong in [
        path.to_uppercase()
            .replace("/_RWEB/GUEST/", "/_rweb/guest/"),
        format!("{path}/"),
        guest_path(&[0; 32]),
        "/_rweb/guest/".to_owned(),
    ] {
        let (status, _, _) = send(&server, Request::get(&wrong).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
    }
    let (status, headers, _) =
        send(&server, Request::post(&path).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "GET, HEAD");
}

#[tokio::test]
async fn the_module_goes_compressed_to_a_client_that_takes_zstd() {
    let module = loaded();
    let server = Server::new(bundle(), ServerConfig::default().with_guest(module.clone())).unwrap();
    let path = guest_path(module.hash());
    let zstd_etag = format!("\"{}.zst\"", module.hash_hex());
    let get = |encoding: Option<&str>| {
        let mut req = Request::get(&path);
        if let Some(e) = encoding {
            req = req.header(header::ACCEPT_ENCODING, e);
        }
        req.body(Body::empty()).unwrap()
    };
    for accepts in [
        "gzip, deflate, br, zstd",
        "ZSTD",
        "br;q=1, zstd;q=0.5",
        "*",
        "gzip, *;q=0.1",
    ] {
        let (status, headers, body) = send(&server, get(Some(accepts))).await;
        assert_eq!(status, StatusCode::OK, "{accepts}");
        assert_eq!(headers["content-encoding"], "zstd", "{accepts}");
        assert_eq!(headers["content-type"], "application/wasm");
        assert_eq!(headers["vary"], "accept-encoding");
        assert_eq!(headers["etag"], zstd_etag);
        let decoded = zstd::stream::decode_all(body.as_slice()).unwrap();
        assert_eq!(decoded, module.bytes().to_vec(), "{accepts}");
    }
    for accepts in [
        None,
        Some("gzip, br"),
        Some("zstd;q=0"),
        Some("zstd;q=0.000, gzip"),
        Some("*;q=0"),
    ] {
        let (status, headers, body) = send(&server, get(accepts)).await;
        assert_eq!(status, StatusCode::OK, "{accepts:?}");
        assert!(headers.get("content-encoding").is_none(), "{accepts:?}");
        assert_eq!(headers["vary"], "accept-encoding");
        assert_eq!(headers["etag"], module.etag());
        assert_eq!(body, module.bytes().to_vec(), "{accepts:?}");
    }
    // Each form answers `304` to its own tag only.
    let conditional = |accepts: &str, etag: &str| {
        Request::get(&path)
            .header(header::ACCEPT_ENCODING, accepts)
            .header(header::IF_NONE_MATCH, etag)
            .body(Body::empty())
            .unwrap()
    };
    let (status, _, _) = send(&server, conditional("zstd", &zstd_etag)).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    let (status, _, _) = send(&server, conditional("zstd", module.etag())).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&server, conditional("gzip", &zstd_etag)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn the_shell_s_files_go_compressed_to_a_client_that_takes_zstd() {
    // A file zstd makes smaller, and one it does not (a few bytes).
    let glue = "export function f() { return 1; }\n"
        .repeat(200)
        .into_bytes();
    let shell = ShellAssets::from_files([
        ("boot.js".to_owned(), b"import './glue.js';".to_vec()),
        ("glue.js".to_owned(), glue.clone()),
        ("glue_bg.wasm".to_owned(), b"\0asm".to_vec()),
    ])
    .unwrap();
    let server = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guest(loaded())
            .with_shell(shell.clone()),
    )
    .unwrap();
    let file = |name: &str| shell.files().iter().find(|f| f.name() == name).unwrap();
    let get = |name: &str, encoding: Option<&str>, tag: Option<&str>| {
        let mut req = Request::get(shell.path(name));
        if let Some(e) = encoding {
            req = req.header(header::ACCEPT_ENCODING, e);
        }
        if let Some(t) = tag {
            req = req.header(header::IF_NONE_MATCH, t);
        }
        req.body(Body::empty()).unwrap()
    };
    let glue_etag = file("glue.js").etag().to_owned();
    let zstd_etag = format!("\"{}.zst\"", glue_etag.trim_matches('"'));
    for accepts in ["gzip, deflate, br, zstd", "ZSTD", "*", "gzip, *;q=0.1"] {
        let (status, headers, body) = send(&server, get("glue.js", Some(accepts), None)).await;
        assert_eq!(status, StatusCode::OK, "{accepts}");
        assert_eq!(headers["content-encoding"], "zstd", "{accepts}");
        assert_eq!(headers["content-type"], "text/javascript; charset=utf-8");
        assert_eq!(headers["vary"], "accept-encoding");
        assert_eq!(headers["etag"], zstd_etag);
        assert_eq!(
            headers["cache-control"],
            "public, max-age=31536000, immutable"
        );
        assert!(body.len() < glue.len());
        assert_eq!(zstd::stream::decode_all(body.as_slice()).unwrap(), glue);
    }
    for accepts in [None, Some("gzip, br"), Some("zstd;q=0"), Some("*;q=0")] {
        let (status, headers, body) = send(&server, get("glue.js", accepts, None)).await;
        assert_eq!(status, StatusCode::OK, "{accepts:?}");
        assert!(headers.get("content-encoding").is_none(), "{accepts:?}");
        assert_eq!(headers["vary"], "accept-encoding");
        assert_eq!(headers["etag"], glue_etag);
        assert_eq!(body, glue, "{accepts:?}");
    }
    // Each form answers `304` to its own tag only.
    for (accepts, tag, status) in [
        ("zstd", zstd_etag.as_str(), StatusCode::NOT_MODIFIED),
        ("zstd", glue_etag.as_str(), StatusCode::OK),
        ("gzip", zstd_etag.as_str(), StatusCode::OK),
        ("gzip", glue_etag.as_str(), StatusCode::NOT_MODIFIED),
    ] {
        let (got, _, _) = send(&server, get("glue.js", Some(accepts), Some(tag))).await;
        assert_eq!(got, status, "{accepts} {tag}");
    }
    // A file zstd does not make smaller goes as it is, to every client.
    let (status, headers, body) = send(&server, get("glue_bg.wasm", Some("zstd"), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-encoding").is_none());
    assert_eq!(headers["etag"], file("glue_bg.wasm").etag());
    assert_eq!(headers["vary"], "accept-encoding");
    assert_eq!(body, b"\0asm");
}

/// A shell of the files the build tool writes; their bytes do not matter here.
fn shell() -> ShellAssets {
    ShellAssets::from_files([
        (
            "boot.js".to_owned(),
            b"import './rweb_wasm_shell.js';".to_vec(),
        ),
        ("rweb_wasm_shell.js".to_owned(), b"export {}".to_vec()),
        (
            "rweb_wasm_shell_bg.wasm".to_owned(),
            b"\0asm\x01\0\0\0".to_vec(),
        ),
    ])
    .unwrap()
}

async fn html_of(server: &Server, path: &str) -> String {
    let req = Request::get(path)
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap();
    let (status, _, body) = send(server, req).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    String::from_utf8(body).unwrap()
}

#[tokio::test]
async fn only_interactive_pages_load_the_shell_and_their_boot_data_says_what_runs_them() {
    let module = loaded();
    let shell = shell();
    let server = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guest(module.clone())
            .with_shell(shell.clone()),
    )
    .unwrap();
    let html = html_of(&server, "/orders/1/actions").await;
    let head = &html[..html.find("</head>").unwrap()];
    let module_preload = format!(
        "<link rel=\"preload\" href=\"{}\" as=\"fetch\" type=\"application/wasm\" crossorigin>",
        guest_path(module.hash())
    );
    assert!(head.contains(&module_preload), "{head}");
    assert!(
        head.contains(&format!(
            "<script type=\"module\" src=\"/_rweb/shell/{}/boot.js\"></script>",
            shell.hash()
        )),
        "{head}"
    );
    assert_eq!(html.matches("<script").count(), 2, "{html}");
    // The boot data, in exactly this shape.
    let open = "<script type=\"application/json\" id=\"rweb-boot\">";
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    let boot: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
    let keys = |v: &serde_json::Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(keys(&boot), ["capabilities", "frame", "guest", "route"]);
    assert_eq!(
        keys(&boot["guest"]),
        ["contract", "input", "level", "module", "size"]
    );
    assert_eq!(boot["route"], ACTIONS);
    assert_eq!(boot["capabilities"], 0);
    assert_eq!(boot["guest"]["module"], module.hash_hex());
    assert_eq!(boot["guest"]["size"], module.bytes().len());
    assert_eq!(boot["guest"]["contract"], rweb_view::guest::CONTRACT);
    assert_eq!(boot["guest"]["level"], rweb_view::vocab::NEEDED_LEVEL);
    // The frame is the first frame's snapshot bytes, which `<main>` was written from; the
    // input is what the stream's `GUEST_INPUT` carries.
    let b64 = |v: &serde_json::Value| rweb_protocol::base64::decode(v.as_str().unwrap()).unwrap();
    let frame = b64(&boot["frame"]);
    let mut tree = rweb_view::Tree::new();
    tree.apply_snapshot(&frame, &rweb_view::Limits::DEFAULT)
        .unwrap();
    let main_start = html.find("<main>\n").unwrap() + 7;
    let main_end = html.rfind("\n</main>").unwrap();
    assert_eq!(&html[main_start..main_end], rweb_view::html::tree(&tree));
    let frames = decode(&frames_of(&server, "/orders/1/actions").await);
    let (Frame::FirstFrame(first), Frame::GuestInput(input)) = (&frames[2], &frames[3]) else {
        panic!("{frames:?}")
    };
    let streamed = zstd::bulk::decompress(&first.bytes, first.uncompressed_len as usize).unwrap();
    assert_eq!(frame, streamed, "the same frame as the stream's");
    assert_eq!(b64(&boot["guest"]["input"]), input.input);

    // The same page run by the server, which has the same module and shell: its first frame and
    // the shell, no module, and boot data saying the server runs it. The HTML starts no
    // instance and names none: most of its readers never run it.
    let driving = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guest(module.clone())
            .with_shell(shell.clone())
            .with_page_runs(ACTIONS, Runs::Server),
    )
    .unwrap();
    let html = html_of(&driving, "/orders/1/actions").await;
    assert!(html.contains(&rweb_view::html::tree(&tree)), "{html}");
    assert!(
        html.contains(&format!(
            "<script type=\"module\" src=\"/_rweb/shell/{}/boot.js\"></script>",
            shell.hash()
        )),
        "{html}"
    );
    assert!(!html.contains("/_rweb/guest/"), "{html}");
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    let boot: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
    assert_eq!(keys(&boot), ["capabilities", "frame", "route", "runs"]);
    assert_eq!(boot["runs"], "server");
    assert_eq!(b64(&boot["frame"]), frame);
    assert_eq!(driving.live_pages().await, 0, "HTML starts no instance");

    // Without a shell it is its first frame and nothing else.
    let bare = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guest(module.clone())
            .with_page_runs(ACTIONS, Runs::Server),
    )
    .unwrap();
    let html = html_of(&bare, "/orders/1/actions").await;
    assert!(html.contains(&rweb_view::html::tree(&tree)), "{html}");
    for shell_s in ["<script", "preload", "/_rweb/", "rweb-boot"] {
        assert!(!html.contains(shell_s), "{shell_s}: {html}");
    }

    // A document page, a scene, an error page: no script, no boot data.
    for (path, status) in [
        ("/orders", StatusCode::OK),
        ("/orders/1", StatusCode::OK),
        ("/showroom", StatusCode::OK),
        ("/orders/nope/missing", StatusCode::NOT_FOUND),
    ] {
        let req = Request::get(path)
            .header(header::ACCEPT, "text/html")
            .body(Body::empty())
            .unwrap();
        let (got, _, body) = send(&server, req).await;
        assert_eq!(got, status, "{path}");
        let html = String::from_utf8(body).unwrap();
        assert!(!html.contains("<script"), "{path}: {html}");
        assert!(!html.contains("/_rweb/"), "{path}: {html}");
    }
    // The interactive page without a shell: its first frame, no script.
    let without_shell =
        Server::new(bundle(), ServerConfig::default().with_guest(module.clone())).unwrap();
    let html = html_of(&without_shell, "/orders/1/actions").await;
    assert!(html.contains("<main>\n<div data-rweb-node="), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("/_rweb/"), "{html}");
}

#[test]
fn a_module_the_server_cannot_offer_is_refused_at_startup() {
    let b = bundle();
    let refused = |bytes: Vec<u8>| GuestModule::from_bytes(bytes, &b).unwrap_err();
    assert_eq!(refused(Vec::new()), GuestModuleError::Empty);
    assert_eq!(
        refused(vec![0; MAX_GUEST_MODULE_BYTES + 1]),
        GuestModuleError::TooLarge {
            size: MAX_GUEST_MODULE_BYTES + 1
        }
    );
    assert!(matches!(
        refused(b"not wasm".to_vec()),
        GuestModuleError::NotWasm(_)
    ));
    assert_eq!(
        refused(module_with_section("name", b"")),
        GuestModuleError::NoDescription
    );
    assert!(matches!(
        refused(module_with_section(NAME, &[0x01, 0x04])),
        GuestModuleError::BadDescription(_)
    ));
    let with = |contract: u32, level: Option<u32>, routes: &[&str]| {
        module_with_section(
            NAME,
            &Description {
                contract,
                level,
                routes: routes.iter().map(|r| (*r).to_owned()).collect(),
                build: app_build(),
            }
            .encode(),
        )
    };
    let level = Some(rweb_view::vocab::LEVEL);
    let contract = rweb_view::guest::CONTRACT;
    assert_eq!(
        refused(with(contract + 1, level, &[ACTIONS])),
        GuestModuleError::Contract {
            module: contract + 1,
            server: contract
        }
    );
    assert_eq!(
        refused(with(contract, None, &[ACTIONS])),
        GuestModuleError::NoLevel
    );
    assert_eq!(
        refused(with(contract, level, &[])),
        GuestModuleError::NoRoutes
    );
    assert_eq!(
        refused(with(contract, level, &[ACTIONS, ACTIONS])),
        GuestModuleError::DuplicateRoute(ACTIONS.into())
    );
    assert_eq!(
        refused(with(contract, level, &[ACTIONS, "/nowhere"])),
        GuestModuleError::UnknownRoute("/nowhere".into())
    );
    assert_eq!(
        refused(with(contract, level, &["/orders/{id}"])),
        GuestModuleError::DocumentPage("/orders/{id}".into())
    );
    let missing = std::env::temp_dir().join("rweb-no-such-guest-module.wasm");
    assert!(matches!(
        GuestModule::from_path(&missing, &b),
        Err(GuestModuleError::Read { .. })
    ));
    // Every refusal says what is wrong in words.
    for e in [GuestModuleError::NoDescription, GuestModuleError::NoLevel] {
        assert!(!e.to_string().is_empty());
    }
}
