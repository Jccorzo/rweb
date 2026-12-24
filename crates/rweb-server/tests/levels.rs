//! What a client gets that says which level of the view vocabulary it reads (`docs/PROTOCOL.md`,
//! section 1), seen from HTTP: the rows of a long list as uses of templates when it reads them,
//! plainly when it reads less or says nothing, and the same page either way. That holds for the
//! first frame of every kind of stream, for the page's HTML, and for all that an instance sends as
//! long as it lives. What else a client says it reads changes nothing of that, nor that of it.

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::guest::{PageArgs, PageError, first_frame_for_level};
use rweb::meta::{PageMeta, Runs};
use rweb::prelude::*;
use rweb::scene::wire;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{
    ACCEPT_PLAIN_FRAMES, HEADER_MODE, MEDIA_FRAME, RequestMode, accept_frames, accept_level,
    accept_plain_level,
};
use rweb_protocol::server_page::{
    HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MEDIA_INPUT, PAGE_PATH,
};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::shell::ShellAssets;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord};
use rweb_view::guest::{Input, decode_output, encode_input};
use rweb_view::{
    BatchKind, Event, Limits, NodeId, Op, RowRange, Tree, decode, encode_events, template, vocab,
};
use tokio::sync::oneshot;
use tower::ServiceExt;

mod support;

const HOST: &str = "shop.test";
const ORIGIN: &str = "http://shop.test";

// ---- the page ---------------------------------------------------------------------------------

/// What makes the page of an order go on to other rows by itself, by the order's number. The
/// first page of that order takes it, so the tests ask for orders of their own.
static CALLS: Mutex<BTreeMap<u64, oneshot::Receiver<u32>>> = Mutex::new(BTreeMap::new());

/// Fifty rows of a long list, from the one it was last asked for, or called to.
fn rows_page(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let id: u64 = args.route_param("id")?;
    let first = window.use_keyed_state("first", cx, |_, _| 0);
    if let Some(call) = CALLS.lock().unwrap().remove(&id) {
        let first = first.clone();
        cx.spawn(async move |cx| {
            if let Ok(to) = rweb::watch(call).await {
                first.update(cx, |first, cx| {
                    *first = to;
                    cx.notify();
                });
            }
        })
        .detach();
    }
    let from = *first.read(cx);
    let rows = (from..from + 50).map(|n| {
        row(n).id(format!("row-{n}")).p_2().child(
            paragraph()
                .child(link(format!("/orders/{n}"), format!("Order {n}")))
                .child(" is on its way."),
        )
    });
    Ok(list(5000, 30)
        .id("rows")
        .on_viewport(move |e, _, cx| {
            let to = e.first;
            first.update(cx, |first, cx| {
                *first = to;
                cx.notify();
            });
        })
        .children(rows))
}

/// The example's server with that page in place of an order's actions, all its pages run as `runs`
/// says.
fn server(runs: Runs) -> Server {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == support::ACTIONS)
        .unwrap();
    let bundle = rweb_example_orders::bundle().unwrap();
    let shell = ShellAssets::from_files([("boot.js".to_owned(), b"boot".to_vec())]).unwrap();
    let mut config = ServerConfig::default().with_shell(shell);
    match runs {
        Runs::Server => {
            for page in rweb_example_orders::manifest().pages() {
                if page.first_frame.is_some() {
                    config = config.with_page_runs(page.route, Runs::Server);
                }
            }
        }
        Runs::Guest => config = support::with_guest(config, &bundle),
    }
    let bundle = bundle.with_page(PageMeta {
        first_frame: Some(rows_page),
        ..actions
    });
    Server::new(bundle, config).unwrap()
}

/// The first frame a client that reads `level` gets of the page of order `id`.
fn rendered(id: u64, level: u32) -> Vec<u8> {
    let params = vec![("id".into(), id.to_string())];
    first_frame_for_level(rows_page, params, Vec::new(), level).unwrap()
}

// ---- its clients ------------------------------------------------------------------------------

/// What clients say in `Accept`, each with the level it reads (0 when it says none that counts).
fn accepts() -> Vec<(String, u32)> {
    let templates = template::LEVEL;
    vec![
        (MEDIA_FRAME.into(), 0),
        (ACCEPT_PLAIN_FRAMES.into(), 0),
        (accept_level(templates - 1), templates - 1),
        (accept_plain_level(templates - 1), templates - 1),
        (format!("{MEDIA_FRAME};level=seven"), 0),
        (accept_level(templates), templates),
        (accept_plain_level(templates), templates),
        (accept_level(templates + 1), templates + 1),
        // Which form of a scene it reads is no level.
        (accept_frames(templates - 1, templates), templates - 1),
        (accept_frames(templates, wire::FORMAT_VERSION), templates),
    ]
}

fn get(accept: &str, path: &str) -> axum::http::request::Builder {
    Request::get(path)
        .header(header::ACCEPT, accept)
        .header(header::HOST, HOST)
}

async fn body(server: &Server, req: Request<Body>) -> Vec<u8> {
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.into_body().collect().await.unwrap().to_bytes().to_vec()
}

/// The first frame of the stream `bytes`, and the page it names, if its server runs it.
fn read(bytes: &[u8]) -> (Vec<u8>, Option<String>) {
    let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
    let (mut input, mut first, mut page) = (bytes, None, None);
    while let Some(frame) = decoder.feed(&mut input).unwrap() {
        match frame {
            Frame::FirstFrame(c) => {
                first = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).ok();
            }
            Frame::FirstFramePlain(raw) => first = Some(raw),
            Frame::ServerPage(p) => page = Some(p.token.as_str().to_owned()),
            _ => {}
        }
    }
    decoder.finish().unwrap();
    (first.expect("a first frame"), page)
}

/// How many templates the batch `bytes` declares, how many uses it makes, and how many nodes one
/// by one.
fn counts(bytes: &[u8]) -> (usize, usize, usize) {
    let ops = decode(bytes, &Limits::DEFAULT).unwrap();
    let count = |f: fn(&Op) -> bool| ops.iter().filter(|op| f(op)).count();
    (
        count(|op| matches!(op, Op::Template { .. })),
        count(|op| matches!(op, Op::UseTemplate(_))),
        count(|op| matches!(op, Op::Create { .. })),
    )
}

/// A client of a page its server runs: what it got of it, batch by batch.
struct Client<'a> {
    server: &'a Server,
    token: String,
    tree: Tree,
    /// Of each batch its kind, its bytes and what the tree is after it.
    got: Vec<(BatchKind, Vec<u8>, String)>,
}

impl<'a> Client<'a> {
    async fn load(server: &'a Server, accept: &str, id: u64) -> Self {
        let req = get(accept, &format!("/orders/{id}/actions"));
        let (first, token) = read(&body(server, req.body(Body::empty()).unwrap()).await);
        let mut client = Self {
            server,
            token: token.expect("its server runs it"),
            tree: Tree::new(),
            got: Vec::new(),
        };
        client.take(BatchKind::Snapshot, first);
        client
    }

    fn take(&mut self, kind: BatchKind, batch: Vec<u8>) {
        match kind {
            BatchKind::Snapshot => self.tree.apply_snapshot(&batch, &Limits::DEFAULT),
            BatchKind::Patch => self.tree.apply_patch(&batch, &Limits::DEFAULT),
        }
        .unwrap();
        self.got.push((kind, batch, self.tree.dump()));
    }

    /// Sends a request of the page, with `accept` if a client said it here again, and takes the one
    /// batch of its answer.
    async fn ask(&mut self, headers: &[(&str, &str)], input: Vec<u8>) {
        let mut req = Request::post(PAGE_PATH)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(HEADER_PAGE, &self.token);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let answer = body(self.server, req.body(Body::from(input)).unwrap()).await;
        let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
        reader.feed(&answer).unwrap();
        let mut batches = 0;
        while let Some(record) = reader.next_record().unwrap() {
            if let AnswerRecord::Output(bytes) = record
                && let Some((kind, batch)) = decode_output(&bytes, 64).unwrap().batch
            {
                self.take(kind, batch);
                batches += 1;
            }
        }
        assert_eq!(batches, 1);
    }

    /// Asks for the rows from `first` on, in the request numbered `seq`.
    async fn rows_from(&mut self, seq: &str, accept: &str, first: u32) {
        let node: NodeId = self.tree.root().unwrap();
        let last = first + 49;
        let event = Event::Viewport {
            node,
            rows: RowRange { first, last },
        };
        let input = encode_input(&[Input::Events(encode_events(&[event]))]);
        let headers = [
            (header::CONTENT_TYPE.as_str(), MEDIA_INPUT),
            (header::ACCEPT.as_str(), accept),
            (HEADER_SEQ, seq),
        ];
        self.ask(&headers, input).await;
    }
}

// ---- what they get ----------------------------------------------------------------------------

#[tokio::test]
async fn an_instance_sends_what_its_client_reads_for_as_long_as_it_lives() {
    let server = server(Runs::Server);
    let mut plain: Option<Vec<(BatchKind, Vec<u8>, String)>> = None;
    for (id, (accept, level)) in (1..).zip(accepts()) {
        let (call, called) = oneshot::channel();
        CALLS.lock().unwrap().insert(id, called);
        let mut client = Client::load(&server, &accept, id).await;
        assert_eq!(client.got[0].1, rendered(id, level), "{accept}");
        // What an events request says it accepts is nothing to the page: here it is always what
        // the client did not say when it loaded it.
        let other = match level {
            0..template::LEVEL => accept_plain_level(template::LEVEL),
            _ => MEDIA_FRAME.to_owned(),
        };
        client.rows_from("1", &other, 10).await;
        client.rows_from("2", &other, 1000).await;
        // The answer was lost, and is asked for again: a snapshot.
        client.rows_from("2", &other, 1000).await;
        client.rows_from("3", &other, 1005).await;
        // The page changes by itself, and a held request brings it.
        call.send(1025).unwrap();
        client
            .ask(&[(HEADER_WAIT, "3"), (HEADER_TAKEN, "1")], Vec::new())
            .await;

        use BatchKind::{Patch, Snapshot};
        let kinds: Vec<_> = client.got.iter().map(|(kind, ..)| *kind).collect();
        assert_eq!(kinds, [Snapshot, Patch, Patch, Snapshot, Patch, Patch]);
        let sent: Vec<_> = client
            .got
            .iter()
            .map(|(_, batch, _)| counts(batch))
            .collect();
        if level < template::LEVEL {
            // Of each row four nodes; the list, and what stands for its other rows.
            let nodes = [204, 40, 200, 204, 20, 80];
            assert_eq!(sent, nodes.map(|n| (0, 0, n)), "{accept}");
            assert_eq!(*plain.get_or_insert_with(|| client.got.clone()), client.got);
        } else {
            let sent_as = [
                (1, 50, 4),
                (0, 10, 0),
                (0, 50, 0),
                (1, 50, 4),
                (0, 5, 0),
                (0, 20, 0),
            ];
            assert_eq!(sent, sent_as, "{accept}");
        }
        // Batch by batch the same page as every other client's.
        let same = plain
            .as_ref()
            .expect("the first of them reads no templates");
        for ((_, batch, tree), (_, plain, same)) in client.got.iter().zip(same) {
            assert_eq!(tree, same, "{accept}");
            assert!(batch.len() <= plain.len());
        }
    }
}

#[tokio::test]
async fn the_first_frame_of_every_stream_is_what_its_client_reads() {
    for runs in [Runs::Guest, Runs::Server] {
        let server = server(runs);
        for (accept, level) in accepts() {
            for mode in [RequestMode::Full, RequestMode::FrameOnly] {
                let req = get(&accept, "/orders/70/actions").header(HEADER_MODE, mode.as_str());
                let bytes = body(&server, req.body(Body::empty()).unwrap()).await;
                let (first, page) = read(&bytes);
                let expected = if level < template::LEVEL {
                    rendered(70, 0)
                } else {
                    rendered(70, template::LEVEL)
                };
                assert!(first == expected, "{runs:?} {accept} {mode:?}");
                let named = runs == Runs::Server && mode == RequestMode::Full;
                assert_eq!(page.is_some(), named);
            }
        }
    }
    assert_eq!(counts(&rendered(70, 0)), (0, 0, 204));
    assert_eq!(counts(&rendered(70, template::LEVEL)), (1, 50, 4));
}

#[tokio::test]
async fn a_page_s_html_is_the_same_whatever_its_client_reads() {
    let html_first = format!("text/html, {};q=0.5", accept_plain_level(template::LEVEL));
    for runs in [Runs::Guest, Runs::Server] {
        let server = server(runs);
        let mut pages = Vec::new();
        for accept in ["text/html", "text/html;level=7", &html_first] {
            let req = get(accept, "/orders/7/actions").body(Body::empty());
            pages.push(String::from_utf8(body(&server, req.unwrap()).await).unwrap());
        }
        assert!(pages.iter().all(|page| *page == pages[0]));
        // The frame it is written from, which the shell starts from, is in its boot data.
        let (_, boot) = pages[0].split_once("id=\"rweb-boot\">").unwrap();
        let (boot, _) = boot.split_once("</script>").unwrap();
        let boot: serde_json::Value = serde_json::from_str(boot).unwrap();
        let frame = rweb_protocol::base64::decode(boot["frame"].as_str().unwrap()).unwrap();
        assert_eq!(frame, rendered(70, 0));
        let mut tree = Tree::new();
        tree.apply_snapshot(&frame, &Limits::DEFAULT).unwrap();
        assert!(pages[0].contains(&rweb_view::html::tree(&tree)));
    }
}

#[tokio::test]
async fn a_client_that_reads_every_newer_form_gets_each_page_in_its_own() {
    let server = server(Runs::Guest);
    let compressed = accept_frames(vocab::LEVEL, wire::FORMAT_VERSION);
    let plain = format!("{compressed};frames=plain");
    let kinds = async |accept: &str, path: &str| {
        let bytes = body(&server, get(accept, path).body(Body::empty()).unwrap()).await;
        let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
        let (mut input, mut kinds) = (&bytes[..], Vec::new());
        while let Some(frame) = decoder.feed(&mut input).unwrap() {
            kinds.push(frame.kind());
        }
        (kinds, bytes)
    };
    for (accept, first_frame, content, scene) in [
        (
            &compressed,
            FrameKind::FirstFrame,
            FrameKind::Content,
            FrameKind::SceneDesc,
        ),
        (
            &plain,
            FrameKind::FirstFramePlain,
            FrameKind::ContentPlain,
            FrameKind::SceneDescPlain,
        ),
    ] {
        let (frames, bytes) = kinds(accept, "/orders/7/actions").await;
        assert!(frames.contains(&first_frame), "{accept}: {frames:?}");
        assert_eq!(counts(&read(&bytes).0), (1, 50, 4), "{accept}");
        let (frames, _) = kinds(accept, "/handbook").await;
        assert_eq!(frames[1], content, "{accept}");
        let (frames, _) = kinds(accept, "/showroom").await;
        assert_eq!(frames[1..], [scene], "{accept}");
    }
}

#[tokio::test]
async fn a_page_with_no_list_is_the_same_bytes_from_the_level_of_texts_on() {
    let server = server(Runs::Guest);
    for path in ["/handbook", "/orders/1", "/orders/1/about", "/showroom"] {
        let sent = async |level| {
            let req = get(&accept_level(level), path).body(Body::empty());
            body(&server, req.unwrap()).await
        };
        assert!(
            sent(template::LEVEL).await == sent(template::LEVEL - 1).await,
            "{path}"
        );
    }
}
