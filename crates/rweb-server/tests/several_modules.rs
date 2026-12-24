//! An app whose interactive pages are split over several guest modules: each page is announced,
//! preloaded, streamed and called with its own module, each module is served at its own address
//! with its own compressed form, a page whose module a deployment left alone keeps working, and
//! the server does not start when a page is in two modules, in none, or in one built from other
//! source.
//!
//! The modules here are minimal WebAssembly binaries holding only a self-description: the
//! server reads the bytes and that section, never compiles them.

mod support;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::meta::{PageMeta, Runs};
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::{
    HEADER_GUESTS, HEADER_SCHEMA, HeldGuests, MEDIA_FRAME, MEDIA_RPC, RpcName, guest_path,
};
use rweb_protocol::payload::GuestBytes;
use rweb_server::AppBundle;
use rweb_server::build::schema_hash;
use rweb_server::guest::GuestModule;
use rweb_server::http::{GUEST_BUILD_COMMAND, Server, ServerConfig, StartError};
use rweb_server::shell::ShellAssets;
use support::{
    ABOUT, ACTIONS, ARCHIVE, DELIVERY, ITEMS, SHIPPING, app_build, describing, describing_build,
    describing_level, padded,
};
use tower::ServiceExt;

/// The pages one module serves, and one of them as a request asks for it.
const ORDER: [&str; 3] = [ACTIONS, DELIVERY, ABOUT];
const ORDER_PAGE: &str = "/orders/1/actions";
/// The pages the other serves, and one of them.
const REST: [&str; 3] = [ITEMS, SHIPPING, ARCHIVE];
const REST_PAGE: &str = "/orders/1/items";

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

fn module(bytes: Vec<u8>) -> GuestModule {
    GuestModule::from_bytes(bytes, &bundle()).unwrap()
}

/// The two modules, both of the example's build.
fn two() -> [GuestModule; 2] {
    [module(describing(&ORDER)), module(describing(&REST))]
}

/// The level of the view vocabulary the page at `path` is announced to need, in its stream and in
/// its HTML.
async fn needed(server: &Server, path: &str) -> [u64; 2] {
    let stream = announced(&frames(server, path, None).await).level;
    let req = Request::get(path).header(header::ACCEPT, "text/html");
    let (status, _, html) = send(server, req.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(html).unwrap();
    let (_, boot) = html.split_once("id=\"rweb-boot\">").expect("boot data");
    let (boot, _) = boot.split_once("</script>").unwrap();
    let boot: serde_json::Value = serde_json::from_str(boot).unwrap();
    [stream.into(), boot["guest"]["level"].as_u64().unwrap()]
}

/// The files of a shell, of which the HTML of an interactive page loads the first.
fn shell() -> ShellAssets {
    ShellAssets::from_files([
        ("boot.js".to_owned(), b"import './glue.js';".to_vec()),
        ("glue.js".to_owned(), b"export {}".to_vec()),
        ("glue_bg.wasm".to_owned(), b"\0asm\x01\0\0\0".to_vec()),
    ])
    .unwrap()
}

fn start(guests: impl IntoIterator<Item = GuestModule>) -> Result<Server, StartError> {
    Server::new(bundle(), ServerConfig::default().with_guests(guests))
}

async fn send(server: &Server, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = server.router().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

/// The frames of the stream of the page at `path`, for a client that says it holds `held`
/// (`None`: that says nothing).
async fn frames(server: &Server, path: &str, held: Option<&[&GuestModule]>) -> Vec<Frame> {
    let mut req = Request::get(path).header(header::ACCEPT, MEDIA_FRAME);
    if let Some(held) = held {
        let mut list = HeldGuests::new();
        for m in held {
            list.push(m.hash());
        }
        req = req.header(HEADER_GUESTS, list.to_header());
    }
    let (status, _, body) = send(server, req.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &body[..];
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    frames
}

fn announced(frames: &[Frame]) -> &rweb_protocol::payload::GuestModule {
    match &frames[0] {
        Frame::GuestModule(g) => g,
        other => panic!("not an announcement: {other:?}"),
    }
}

/// The schema hashes in the page's input.
fn schemas(frames: &[Frame]) -> Vec<(String, u64)> {
    let input = frames.iter().find_map(|f| match f {
        Frame::GuestInput(i) => Some(&i.input),
        _ => None,
    });
    postcard::from_bytes::<rweb::guest::PageInput>(input.unwrap())
        .unwrap()
        .schemas
}

/// Calls `load_order` with `schema`: the status, and the hash the answer names.
async fn call(server: &Server, schema: &str) -> (StatusCode, String) {
    let name = load_order();
    let req = Request::post(name.rpc_path())
        .header("content-type", MEDIA_RPC)
        .header(HEADER_SCHEMA, schema)
        .body(Body::from(postcard::to_allocvec(&(2u64,)).unwrap()))
        .unwrap();
    let (status, headers, _) = send(server, req).await;
    let named = headers[HEADER_SCHEMA].to_str().unwrap().to_owned();
    (status, named)
}

fn load_order() -> RpcName {
    RpcName::parse("orders::load_order").unwrap()
}

/// The hash the page at `path` calls `load_order` with, as its own stream says.
async fn schema_of(server: &Server, path: &str) -> String {
    let frames = frames(server, path, None).await;
    let of_page = schemas(&frames);
    let (_, hash) = of_page
        .iter()
        .find(|(n, _)| n == "orders::load_order")
        .unwrap();
    rweb_protocol::hash::SchemaHash::from_u64(*hash).to_string()
}

#[tokio::test]
async fn each_page_is_announced_with_the_module_that_lists_it() {
    let [order, rest] = two();
    // Whichever way round they are given.
    for guests in [[order.clone(), rest.clone()], [rest.clone(), order.clone()]] {
        let server = start(guests).unwrap();
        for (path, module) in [
            (ORDER_PAGE, &order),
            ("/orders/1/delivery", &order),
            ("/orders/1/about", &order),
            (REST_PAGE, &rest),
            ("/orders/1/shipping", &rest),
            ("/archive", &rest),
        ] {
            let frames = frames(&server, path, None).await;
            let g = announced(&frames);
            assert_eq!(&g.module, module.hash(), "{path}");
            assert_eq!(g.size as usize, module.bytes().len(), "{path}");
            // Each server function is called with the hash of the page's own module.
            for (name, schema) in schemas(&frames) {
                let name = RpcName::parse(&name).unwrap();
                assert_eq!(
                    schema,
                    schema_hash(&name, Some(module.hash())).as_u64(),
                    "{path}: {name}"
                );
            }
        }
        // A document page has none.
        assert!(
            !frames(&server, "/orders/1", None)
                .await
                .iter()
                .any(|f| matches!(f, Frame::GuestModule(_)))
        );
    }
    // One at a time is the same as all at once.
    let config = ServerConfig::default()
        .with_guest(order.clone())
        .with_guest(rest.clone());
    assert_eq!(config.guests, [order, rest]);
    assert!(Server::new(bundle(), config).is_ok());
}

#[tokio::test]
async fn each_page_needs_what_its_own_module_needs() {
    // Modules are built again one by one, so they may need different levels.
    let needing = |routes: &[&str], level| module(describing_level(routes, app_build(), level));
    let (order, rest) = (needing(&ORDER, 3), needing(&REST, 7));
    for guests in [[order.clone(), rest.clone()], [rest, order]] {
        let config = ServerConfig::default().with_guests(guests);
        let server = Server::new(bundle(), config.with_shell(shell())).unwrap();
        assert_eq!(needed(&server, ORDER_PAGE).await, [3, 3]);
        assert_eq!(needed(&server, REST_PAGE).await, [7, 7]);
    }
}

#[tokio::test]
async fn each_module_has_its_own_address_tag_and_compressed_form() {
    let [order, rest] = two();
    let server = start([order.clone(), rest.clone()]).unwrap();
    for module in [&order, &rest] {
        let get = |encoding: &str| {
            Request::get(guest_path(module.hash()))
                .header(header::ACCEPT_ENCODING, encoding)
                .body(Body::empty())
                .unwrap()
        };
        let (status, headers, body) = send(&server, get("gzip")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, module.bytes().to_vec());
        assert_eq!(headers["etag"], module.etag());
        let (status, headers, body) = send(&server, get("zstd")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-encoding"], "zstd");
        assert_eq!(headers["etag"], format!("\"{}.zst\"", module.hash_hex()));
        assert_eq!(
            zstd::decode_all(&body[..]).unwrap(),
            module.bytes().to_vec()
        );
    }
    let missing = Request::get(guest_path(&[7; 32]))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&server, missing).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_page_s_html_preloads_and_starts_its_own_module() {
    let [order, rest] = two();
    let server = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guests([order.clone(), rest.clone()])
            .with_shell(shell()),
    )
    .unwrap();
    for (path, module, other) in [(ORDER_PAGE, &order, &rest), (REST_PAGE, &rest, &order)] {
        let req = Request::get(path)
            .header(header::ACCEPT, "text/html")
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = send(&server, req).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let html = String::from_utf8(body).unwrap();
        assert!(
            html.contains(&format!(
                "<link rel=\"preload\" href=\"{}\"",
                guest_path(module.hash())
            )),
            "{path}: {html}"
        );
        assert!(
            html.contains(&format!("\"module\":\"{}\"", module.hash_hex())),
            "{path}: {html}"
        );
        assert!(!html.contains(other.hash_hex()), "{path}: {html}");
    }
}

#[tokio::test]
async fn a_stream_carries_the_bytes_of_its_page_s_module() {
    let [order, rest] = two();
    let server = start([order.clone(), rest.clone()]).unwrap();
    for (path, module, other) in [(ORDER_PAGE, &order, &rest), (REST_PAGE, &rest, &order)] {
        // A client that holds neither, and one that holds the other pages' module only.
        for held in [&[][..], &[other][..]] {
            let frames = frames(&server, path, Some(held)).await;
            assert_eq!(announced(&frames).bytes, GuestBytes::Stream, "{path}");
            let Some(Frame::GuestBytes(sent)) = frames.last() else {
                panic!("{path}: {frames:?}")
            };
            assert_eq!(
                zstd::decode_all(&sent.bytes[..]).unwrap(),
                module.bytes().to_vec(),
                "{path}"
            );
        }
        // One that holds the page's module gets no bytes.
        let frames = frames(&server, path, Some(&[module])).await;
        assert_eq!(announced(&frames).bytes, GuestBytes::Address, "{path}");
        assert!(!frames.iter().any(|f| matches!(f, Frame::GuestBytes(_))));
    }
    assert_eq!(server.modules_in_stream(), 4);
}

#[tokio::test]
async fn the_bound_on_a_module_in_a_stream_is_for_each_module() {
    let small = module(describing(&ORDER));
    let large = module(padded(describing(&REST), 64 * 1024));
    let size = |m: &GuestModule| {
        Server::new(
            bundle(),
            ServerConfig::default()
                .with_page_runs(ACTIONS, Runs::Server)
                .with_page_runs(DELIVERY, Runs::Server)
                .with_page_runs(ABOUT, Runs::Server)
                .with_page_runs(ITEMS, Runs::Server)
                .with_page_runs(SHIPPING, Runs::Server)
                .with_page_runs(ARCHIVE, Runs::Server)
                .with_guest(m.clone()),
        )
        .unwrap()
        .module_in_stream_size()
        .unwrap()
    };
    assert!(size(&small) < size(&large));
    let server = Server::new(
        bundle(),
        ServerConfig::default()
            .with_guests([small.clone(), large.clone()])
            .with_module_in_stream_limit(size(&large) - 1),
    )
    .unwrap();
    // Of several, the size said is the largest one's.
    assert_eq!(server.module_in_stream_size(), Some(size(&large)));
    let to_order = frames(&server, ORDER_PAGE, Some(&[])).await;
    assert_eq!(announced(&to_order).bytes, GuestBytes::Stream);
    let to_rest = frames(&server, REST_PAGE, Some(&[])).await;
    assert_eq!(announced(&to_rest).bytes, GuestBytes::Address);
}

#[tokio::test]
async fn a_page_calls_with_the_hash_of_its_own_module() {
    let [order, rest] = two();
    let server = start([order.clone(), rest.clone()]).unwrap();
    let name = load_order();
    let of = |route: &str| server.page_schema(route, &name).map(|s| s.to_string());
    let of_order = schema_of(&server, ORDER_PAGE).await;
    let of_rest = schema_of(&server, REST_PAGE).await;
    assert_ne!(of_order, of_rest);
    assert_eq!(of(ACTIONS), Some(of_order.clone()));
    assert_eq!(of(ABOUT), Some(of_order.clone()));
    assert_eq!(of(ITEMS), Some(of_rest.clone()));
    assert_eq!(of("/orders/{id}"), None, "a document page calls nothing");
    assert_eq!(of("/nowhere"), None);
    let unknown = RpcName::parse("orders::nothing").unwrap();
    assert_eq!(server.page_schema(ACTIONS, &unknown), None);
    assert_eq!(server.schema(&unknown), None);
    // Both are answered, and each answer names the caller's own.
    for hash in [&of_order, &of_rest] {
        assert_eq!(call(&server, hash).await, (StatusCode::OK, hash.clone()));
    }
    // Any other is stale, whichever hash it is: a server's without a module included. The
    // answer names the first module's.
    let bare = schema_hash(&name, None).to_string();
    let gone = schema_hash(&name, Some(&[7; 32])).to_string();
    for hash in [&bare, &gone] {
        assert_eq!(
            call(&server, hash).await,
            (StatusCode::CONFLICT, of_order.clone())
        );
    }
    assert_eq!(server.schema(&name).unwrap().to_string(), of_order);
}

#[tokio::test]
async fn a_deployment_that_leaves_a_page_s_module_alone_leaves_the_page_working() {
    let [order, rest] = two();
    let first = start([order.clone(), rest.clone()]).unwrap();
    let of_order = schema_of(&first, ORDER_PAGE).await;
    let of_rest = schema_of(&first, REST_PAGE).await;
    // The next deployment changes the other pages' module only.
    let changed = module(padded(describing(&REST), 8));
    let second = start([order, changed.clone()]).unwrap();
    // A page loaded before it, of the module that stayed: its calls are answered.
    assert_eq!(call(&second, &of_order).await.0, StatusCode::OK);
    assert_eq!(schema_of(&second, ORDER_PAGE).await, of_order);
    // One of the module that changed is stale, and loads again with the new module's hash.
    assert_eq!(call(&second, &of_rest).await.0, StatusCode::CONFLICT);
    let reloaded = schema_of(&second, REST_PAGE).await;
    assert_eq!(
        reloaded,
        schema_hash(&load_order(), Some(changed.hash())).to_string()
    );
    assert_eq!(call(&second, &reloaded).await.0, StatusCode::OK);
}

#[test]
fn a_page_in_two_modules_does_not_start() {
    let order = module(describing(&ORDER));
    // Its other pages, and one of the first module's.
    let overlapping = module(describing(&[ITEMS, SHIPPING, ARCHIVE, ABOUT]));
    let e = start([order.clone(), overlapping.clone()]).unwrap_err();
    let hash = |m: &GuestModule| m.hash_hex().to_owned();
    assert_eq!(
        e,
        StartError::DuplicatePages {
            pages: vec![(ABOUT.to_owned(), vec![hash(&order), hash(&overlapping)])]
        }
    );
    let text = e.to_string();
    for part in [
        ABOUT,
        order.hash_hex(),
        overlapping.hash_hex(),
        GUEST_BUILD_COMMAND,
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains(ACTIONS), "{text}");
    // Every such page is named, each with its own modules.
    let archive = module(describing(&[ARCHIVE]));
    let e = start([order.clone(), overlapping.clone(), archive.clone()]).unwrap_err();
    assert_eq!(
        e,
        StartError::DuplicatePages {
            pages: vec![
                (ARCHIVE.to_owned(), vec![hash(&overlapping), hash(&archive)]),
                (ABOUT.to_owned(), vec![hash(&order), hash(&overlapping)]),
            ]
        }
    );
    // The same module twice is every page of it twice.
    let [order, rest] = two();
    let e = start([order.clone(), rest, order]).unwrap_err();
    assert!(
        matches!(&e, StartError::DuplicatePages { pages } if pages.len() == ORDER.len()),
        "{e:?}"
    );
}

#[test]
fn a_page_in_none_of_the_modules_does_not_start() {
    let order = module(describing(&ORDER));
    let some = module(describing(&[ITEMS, ARCHIVE]));
    let e = start([order, some]).unwrap_err();
    assert_eq!(
        e,
        StartError::UnservedPages {
            routes: vec![SHIPPING.to_owned()],
            has_module: true
        }
    );
    let text = e.to_string();
    assert!(text.contains(SHIPPING), "{text}");
    assert!(text.contains(GUEST_BUILD_COMMAND), "{text}");
}

#[test]
fn a_module_built_from_other_source_is_refused_for_the_pages_it_serves() {
    let app = rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .unwrap()
        .build
        .unwrap();
    let built = |routes: &[&str], build: Option<Vec<u8>>| module(describing_build(routes, build));
    let named = |routes: &[&str]| routes.iter().map(|r| (*r).to_owned()).collect::<Vec<_>>();
    let old = vec![1; 32];
    // Only one of them: its pages are named, and no other's.
    let e = start([built(&ORDER, app_build()), built(&REST, Some(old.clone()))]).unwrap_err();
    assert_eq!(
        e,
        StartError::OtherSource {
            // In the app's order.
            routes: named(&[ARCHIVE, ITEMS, SHIPPING]),
            app,
            module: Some(old.clone()),
        }
    );
    let text = e.to_string();
    for part in [
        ARCHIVE,
        ITEMS,
        SHIPPING,
        "0101010101010101",
        GUEST_BUILD_COMMAND,
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains(ACTIONS), "{text}");
    // Both from the same other source: the pages of both.
    let e = start([
        built(&ORDER, Some(old.clone())),
        built(&REST, Some(old.clone())),
    ])
    .unwrap_err();
    assert!(
        matches!(&e, StartError::OtherSource { routes, .. }
            if *routes == [ARCHIVE, ABOUT, ACTIONS, DELIVERY, ITEMS, SHIPPING]),
        "{e:?}"
    );
    // Each from another: the pages of the first one, in the app's order, that is wrong.
    let e = start([built(&ORDER, None), built(&REST, Some(old.clone()))]).unwrap_err();
    assert_eq!(
        e,
        StartError::OtherSource {
            routes: named(&[ARCHIVE, ITEMS, SHIPPING]),
            app,
            module: Some(old),
        }
    );
}

#[test]
fn a_page_that_runs_on_the_server_is_checked_against_no_module() {
    // It is in all three modules, one of them from other source; the server runs it itself.
    let order = module(describing(&ORDER));
    let rest = module(describing(&[ITEMS, SHIPPING, ARCHIVE, ABOUT]));
    let other = module(describing_build(&[ABOUT], Some(vec![1; 32])));
    let config = ServerConfig::default()
        .with_guests([order, rest, other])
        .with_page_runs(ABOUT, Runs::Server);
    let server = Server::new(bundle(), config).unwrap();
    assert_eq!(server.page_schema(ABOUT, &load_order()), None);
    assert!(server.page_schema(ACTIONS, &load_order()).is_some());
}

#[tokio::test]
async fn a_module_that_runs_no_page_has_no_current_hash() {
    let name = load_order();
    let hash = |m: &GuestModule| schema_hash(&name, Some(m.hash())).to_string();
    let order = module(describing(&ORDER));
    // From other source, which nothing refuses: the server runs all of its pages itself.
    let old = module(describing_build(&REST, Some(vec![1; 32])));
    let driven = |config: ServerConfig, routes: &[&str]| {
        routes
            .iter()
            .fold(config, |c, r| c.with_page_runs(*r, Runs::Server))
    };
    for guests in [[order.clone(), old.clone()], [old.clone(), order.clone()]] {
        let config = driven(ServerConfig::default().with_guests(guests), &REST);
        let server = Server::new(bundle(), config).unwrap();
        // A page of it that was loaded before the deployment, whose types may be others.
        assert_eq!(
            call(&server, &hash(&old)).await,
            (StatusCode::CONFLICT, hash(&order))
        );
        assert_eq!(
            call(&server, &hash(&order)).await,
            (StatusCode::OK, hash(&order))
        );
        assert_eq!(server.schema(&name).unwrap().to_string(), hash(&order));
        // Its bytes are still there for a page that loads now.
        let get = Request::get(guest_path(old.hash()))
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&server, get).await.0, StatusCode::OK);
    }
    // When no module runs a page, the hash is the one of a server without a module.
    let bare = schema_hash(&name, None).to_string();
    let config = driven(ServerConfig::default().with_guest(old.clone()), &ORDER);
    let server = Server::new(bundle(), driven(config, &REST)).unwrap();
    assert_eq!(
        call(&server, &hash(&old)).await,
        (StatusCode::CONFLICT, bare.clone())
    );
    assert_eq!(call(&server, &bare).await, (StatusCode::OK, bare.clone()));
}

#[test]
fn what_is_missing_is_said_before_what_is_there_twice_and_that_before_other_source() {
    let old = || Some(vec![1; 32]);
    let detail = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == "/orders/{id}")
        .unwrap();
    let grown = || {
        bundle().with_page(PageMeta {
            data: None,
            ..detail
        })
    };
    let twice = [
        module(describing_build(&ORDER, old())),
        module(describing_build(&[ITEMS, SHIPPING, ARCHIVE, ABOUT], old())),
    ];
    let start = |app: AppBundle, guests: [GuestModule; 2]| {
        Server::new(app, ServerConfig::default().with_guests(guests)).unwrap_err()
    };
    assert!(matches!(
        start(grown(), twice.clone()),
        StartError::UnservedPages { routes, has_module: true } if routes == ["/orders/{id}"]
    ));
    assert!(matches!(
        start(bundle(), twice),
        StartError::DuplicatePages { pages } if pages.len() == 1
    ));
    let once = [
        module(describing_build(&ORDER, old())),
        module(describing_build(&REST, old())),
    ];
    assert!(matches!(
        start(bundle(), once),
        StartError::OtherSource { .. }
    ));
}
