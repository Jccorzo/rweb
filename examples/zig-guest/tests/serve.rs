//! The Zig module served by the rweb server like any guest: the server takes it at startup
//! (reading only its self-description), streams it for its page, serves its bytes, and the
//! page's HTML loads the wasm shell with boot data naming it, though the page has no first
//! frame (it has no Rust body to render one from).

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::MEDIA_FRAME;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig, StartError};
use rweb_server::shell::ShellAssets;
use tower::ServiceExt;

fn module_bytes() -> Vec<u8> {
    std::fs::read(rweb_example_zig_guest::MODULE).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; it is built with `{}`",
            rweb_example_zig_guest::MODULE,
            rweb_example_zig_guest::BUILD_COMMAND
        )
    })
}

fn module() -> GuestModule {
    GuestModule::from_bytes(module_bytes(), &rweb_example_zig_guest::bundle().unwrap()).unwrap()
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

fn server(config: ServerConfig) -> Server {
    Server::new(rweb_example_zig_guest::bundle().unwrap(), config).unwrap()
}

async fn get(server: &Server, path: &str, accept: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::get(path)
        .header(header::ACCEPT, accept)
        .body(Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    let status = res.status();
    (
        status,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[test]
fn the_server_reads_the_module_s_description_and_will_not_start_without_it() {
    let module = module();
    let d = module.description();
    assert_eq!(d.contract, rweb_view::guest::CONTRACT);
    assert_eq!(d.level, Some(2));
    assert_eq!(d.routes, [rweb_example_zig_guest::ROUTE]);
    // It is not built from this crate's Rust source, and does not say it is.
    assert_eq!(d.build, None);
    let refused = Server::new(
        rweb_example_zig_guest::bundle().unwrap(),
        ServerConfig::default(),
    );
    assert!(
        matches!(refused, Err(StartError::UnservedPages { .. })),
        "{:?}",
        refused.err()
    );
}

#[tokio::test]
async fn the_page_s_stream_carries_the_module_and_its_input_and_no_first_frame() {
    let module = module();
    let server = server(ServerConfig::default().with_guest(module.clone()));
    let (status, body) = get(&server, rweb_example_zig_guest::ROUTE, MEDIA_FRAME).await;
    assert_eq!(status, StatusCode::OK);
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &body[..];
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    assert!(
        !frames.iter().any(|f| matches!(f, Frame::FirstFrame(_))),
        "{frames:?}"
    );
    let Some(Frame::GuestModule(m)) = frames.iter().find(|f| matches!(f, Frame::GuestModule(_)))
    else {
        panic!("no module in {frames:?}")
    };
    assert_eq!(&m.module, module.hash());
    assert_eq!(m.level, 2);
    let Some(Frame::GuestInput(i)) = frames.iter().find(|f| matches!(f, Frame::GuestInput(_)))
    else {
        panic!("no input in {frames:?}")
    };
    // A page without a loader or server functions: no props, no schemas.
    let input: rweb::guest::PageInput = postcard::from_bytes(&i.input).unwrap();
    assert!(input.props.is_empty() && input.schemas.is_empty());

    // The module's own address serves exactly the committed bytes.
    let (status, bytes) = get(&server, &module.url_path(), "application/wasm").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, module_bytes());
}

#[tokio::test]
async fn the_page_s_html_loads_the_shell_with_boot_data_and_no_frame() {
    let module = module();
    let shell = shell();
    let server = server(
        ServerConfig::default()
            .with_guest(module.clone())
            .with_shell(shell.clone()),
    );
    let (status, body) = get(&server, rweb_example_zig_guest::ROUTE, "text/html").await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(
        html.contains(&format!("/_rweb/shell/{}/boot.js", shell.hash())),
        "{html}"
    );
    let start = html.find("id=\"rweb-boot\">").expect("boot data") + 15;
    let end = html[start..].find("</script>").unwrap() + start;
    let boot: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
    assert_eq!(boot["route"], rweb_example_zig_guest::ROUTE);
    let store = rweb_protocol::CapabilityMask::EMPTY.with(rweb_protocol::Capability::OriginKvStore);
    assert_eq!(boot["capabilities"], store.bits());
    assert!(boot.get("frame").is_none(), "{boot}");
    assert_eq!(boot["guest"]["module"], module.hash_hex());
    assert_eq!(boot["guest"]["size"], module.bytes().len());
    assert_eq!(boot["guest"]["level"], 2);

    // Without a shell the page is its document, and no script.
    let without = server_without_shell(module);
    let (_, body) = get(&without, rweb_example_zig_guest::ROUTE, "text/html").await;
    let html = String::from_utf8(body).unwrap();
    assert!(!html.contains("<script"), "{html}");
}

fn server_without_shell(module: GuestModule) -> Server {
    server(ServerConfig::default().with_guest(module))
}
