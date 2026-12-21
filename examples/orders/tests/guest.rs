//! The actions page (`/orders/{id}/actions`) run two ways against the example's server over
//! loopback: interpreted from its source, and as a guest page (the example's client build
//! compiled to WebAssembly, on the Wasmtime engine). One test body drives both producers
//! through the same steps and compares what a reader shows after each: the first frame (its
//! bytes too), a click that calls a server function and shows the result, and the same
//! refresh again. Every interactive page's first frame as the server renders it (a frame-only
//! request) is, byte for byte, the guest's first snapshot.

// Only the server and the runtime are used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::path::Path;
use std::rc::Rc;

use rweb::guest::PageInput;
use rweb_guest::WasmtimeEngine;
use rweb_protocol::RpcName;
use rweb_runtime::guest::{GuestPage, GuestPageInfo, GuestState, ModuleHash, VerifiedModule};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::TreeTab;
use rweb_runtime::view::{ViewBatch, ViewReader};
use rweb_runtime::{PageId, Runtime};
use rweb_view::{BatchKind, NodeId, Tree};
use support::{Running, runtime, server};

/// The guest module, built once per test process by the build tool (the same command
/// `cargo run -p rweb-guest-build -- rweb-example-orders-guest` runs).
fn guest_module() -> &'static [u8] {
    static MODULE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    MODULE.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        rweb_guest_build::build("rweb-example-orders-guest", &workspace)
            .unwrap_or_else(|e| panic!("{e}"))
            .bytes
    })
}

/// What a test step needs from a producer: the tree a reader holds, and a click.
trait Producer {
    /// The tree its reader shows now.
    fn tree(&self) -> Tree;
    /// Clicks `node` and waits until the page has nothing left to do.
    async fn click(&mut self, node: NodeId);
}

/// The page interpreted from its source, its batches applied by a reader.
struct Interpreted {
    tab: TreeTab,
    reader: ViewReader,
    page: PageId,
    first: Vec<u8>,
}

impl Interpreted {
    async fn open(rt: &Runtime, origin: &str, path: &str) -> Self {
        let mut tab = rt.open_tree_tab(origin).unwrap();
        tab.handle().navigate(path).await;
        let first = batch(&mut tab);
        assert_eq!(first.kind, BatchKind::Snapshot);
        let page = tab.view_tree().unwrap().0;
        let mut reader = ViewReader::default();
        reader.show(page, Ok(&first));
        Self {
            tab,
            reader,
            page,
            first: first.bytes,
        }
    }
}

fn batch(tab: &mut TreeTab) -> ViewBatch {
    match tab.render_view() {
        View::Page {
            output: PageOutput::Element(Ok(b)),
            banner: None,
            ..
        } => b,
        other => panic!("not a clean element page: {other:?}"),
    }
}

impl Producer for Interpreted {
    fn tree(&self) -> Tree {
        (**self.reader.tree()).clone()
    }

    async fn click(&mut self, node: NodeId) {
        self.tab.click_node(node).unwrap();
        assert!(self.tab.run_tasks().await.is_empty());
        let b = batch(&mut self.tab);
        self.reader.show(self.page, Ok(&b));
    }
}

/// The page as a guest.
struct Guest {
    page: GuestPage,
}

impl Guest {
    async fn open(rt: &Runtime, origin: &str, id: u64) -> Self {
        let bundle = rweb_example_orders::bundle().unwrap();
        let schemas = ["orders::load_order", "orders::cancel_order"]
            .into_iter()
            .map(|n| {
                let schema = bundle.schema(&RpcName::parse(n).unwrap()).unwrap();
                (n.to_owned(), schema.as_u64())
            })
            .collect();
        let input = postcard::to_allocvec(&PageInput {
            props: Vec::new(),
            schemas,
        })
        .unwrap();
        let bytes = guest_module().to_vec();
        let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 16 << 20).unwrap();
        let page = rt
            .open_guest_page(
                origin,
                Rc::new(WasmtimeEngine::new().unwrap()),
                module,
                GuestPageInfo {
                    route: "/orders/{id}/actions".into(),
                    path: format!("/orders/{id}/actions"),
                    params: vec![("id".into(), id.to_string())],
                    capabilities: Vec::new(),
                    input,
                },
            )
            .unwrap();
        page.settle().await;
        assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
        Self { page }
    }
}

impl Producer for Guest {
    fn tree(&self) -> Tree {
        (*self.page.tree()).clone()
    }

    async fn click(&mut self, node: NodeId) {
        assert!(self.page.click(node));
        self.page.settle().await;
        assert_eq!(
            self.page.state(),
            GuestState::Idle,
            "{:?}",
            self.page.banner()
        );
    }
}

/// The node whose `key` property is `key`.
fn node(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no `{key}` in\n{}", tree.dump()))
}

/// The steps, on one producer: the trees after each.
async fn steps(p: &mut impl Producer) -> Vec<Tree> {
    let mut trees = vec![p.tree()];
    let refresh = node(&p.tree(), "refresh");
    p.click(refresh).await;
    trees.push(p.tree());
    p.click(refresh).await;
    trees.push(p.tree());
    trees
}

#[tokio::test]
async fn the_actions_page_shows_the_same_interpreted_and_as_a_guest() {
    let running = Running::start(server()).await;
    let origin = running.origin();
    let rt = runtime(Rc::new(NativeFetcher::default()));

    let mut interpreted = Interpreted::open(&rt, &origin, "/orders/1/actions").await;
    let mut guest = Guest::open(&rt, &origin, 1).await;

    // The first frame, byte for byte: the guest's snapshot built the tree whose one encoding
    // is the interpreted page's first batch.
    assert_eq!(interpreted.reader.tree().snapshot(), interpreted.first);
    assert_eq!(
        guest.tree().snapshot(),
        interpreted.first,
        "the first frames differ:\nguest\n{}\ninterpreted\n{}",
        guest.tree().dump(),
        interpreted.tree().dump()
    );

    let a = steps(&mut interpreted).await;
    let b = steps(&mut guest).await;
    for (i, (a, b)) in a.iter().zip(&b).enumerate() {
        assert_eq!(
            a.snapshot(),
            b.snapshot(),
            "step {i} differs:\ninterpreted\n{}\nguest\n{}",
            a.dump(),
            b.dump()
        );
    }
    // The server function ran and its result is shown.
    assert!(b[1].dump().contains("Ada"), "{}", b[1].dump());
    // The start, then per click one call with the click and one with the server's answer.
    assert_eq!(guest.page.calls(), 5);
    assert_eq!(guest.page.in_flight(), 0);
}

#[test]
fn the_guest_module_holds_no_server_secret() {
    // The client build leaves the server's code out, so its constants are not in the module.
    let bytes = guest_module();
    let secret = b"rk_live_7Hq2M9vXc4";
    assert!(
        !bytes.windows(secret.len()).any(|w| w == secret),
        "the receipt key reached the guest module"
    );
}

/// The server's first frame of `path`, asked for alone (`X-Rweb-Mode: frame`), decompressed.
async fn server_frame(server: &rweb_server::http::Server, path: &str) -> Option<Vec<u8>> {
    use http_body_util::BodyExt;
    use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
    use tower::ServiceExt;
    let req = axum::http::Request::get(path)
        .header("accept", rweb_protocol::http::MEDIA_FRAME)
        .header("x-rweb-mode", "frame")
        .body(axum::body::Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200, "{path}");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &bytes[..];
    let mut frame = None;
    while let Some(f) = dec.feed(&mut input).unwrap() {
        match f {
            Frame::FirstFrame(c) => {
                frame = Some(zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap())
            }
            // A document or scene page's frame is its value.
            Frame::RouteHeader(_) | Frame::Document(_) | Frame::Scene(_) => {}
            other => panic!("{path}: a frame-only stream carried {other:?}"),
        }
    }
    dec.finish().unwrap();
    frame
}

#[tokio::test]
async fn every_interactive_page_s_server_frame_is_its_guest_s_first_snapshot() {
    let running = Running::start(server()).await;
    let origin = running.origin();
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let server = server();
    // The interactive pages, and a path of each to compare at. A new interactive page fails
    // here until it is added.
    let covered = [(
        "/orders/{id}/actions",
        ["/orders/1/actions", "/orders/2/actions"],
    )];
    let interactive: Vec<&str> = rweb_example_orders::manifest()
        .pages()
        .iter()
        .filter(|p| p.first_frame.is_some())
        .map(|p| p.route)
        .collect();
    assert_eq!(
        interactive,
        covered.iter().map(|(r, _)| *r).collect::<Vec<_>>()
    );
    for (_, paths) in covered {
        for path in paths {
            let id: u64 = path.split('/').nth(2).unwrap().parse().unwrap();
            let frame = server_frame(&server, path).await.expect("a first frame");
            let guest = Guest::open(&rt, &origin, id).await;
            assert_eq!(
                frame,
                guest.tree().snapshot(),
                "{path}: the server's frame is not the guest's first snapshot:\nguest\n{}",
                guest.tree().dump()
            );
        }
    }
    // Document pages have no first frame (their frame is the document).
    assert_eq!(server_frame(&server, "/orders/1").await, None);
}
