//! Pages that run on the server, seen from HTTP: the stream of such a page (the route header,
//! its first frame and the frame naming its instance; no module), the events exchange (applied
//! once, in order; a retry answered with a snapshot; a number ahead ends the instance; an older
//! one changes nothing), the table's bound and expiry by an injected clock, the answer's time
//! bound, authority on every request (no token, another site or another origin get nothing; a
//! function refusing the user later ends the page), and a body over its limit.

use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{PageMeta, Runs};
use rweb::prelude::*;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{
    ACCEPT_PLAIN_FRAMES, HEADER_MODE, HEADER_SCHEMA, MEDIA_FRAME, MEDIA_RPC, RequestMode,
};
use rweb_protocol::payload::ServerPage;
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, STATUS_OLD_SEQ,
    STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_server::AppBundle;
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::{ManualClock, PageLimits};
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::guest::{Input, decode_output, encode_input};
use rweb_view::{BatchKind, ControlValue, Event, Field, Limits, NodeId, Tree, encode_events};
use tokio::sync::mpsc::UnboundedSender;
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";
const DELIVERY: &str = "/orders/{id}/delivery";
const ABOUT: &str = "/orders/{id}/about";
const ITEMS: &str = "/orders/{id}/items";
const SHIPPING: &str = "/orders/{id}/shipping";
const ARCHIVE: &str = "/archive";
const HOST: &str = "shop.test";
const ORIGIN: &str = "http://shop.test";

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

/// Both of the example's interactive pages run on the server, so it needs no guest module.
fn config() -> ServerConfig {
    ServerConfig::default()
        .with_page_runs(ACTIONS, Runs::Server)
        .with_page_runs(DELIVERY, Runs::Server)
        .with_page_runs(ABOUT, Runs::Server)
        .with_page_runs(ITEMS, Runs::Server)
        .with_page_runs(SHIPPING, Runs::Server)
        .with_page_runs(ARCHIVE, Runs::Server)
}

fn server_with(bundle: AppBundle, config: ServerConfig) -> Server {
    Server::new(bundle, config).unwrap()
}

/// A loaded page that runs on the server: its token and its tree as the client has it.
struct Loaded {
    token: String,
    busy: bool,
    tree: Tree,
    kinds: Vec<FrameKind>,
}

async fn frames_of(server: &Server, req: Request<Body>) -> Vec<Frame> {
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &bytes[..];
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    frames
}

/// Loads `path` from `host` (with `cookie`, if any).
async fn load_from(server: &Server, path: &str, host: &str, cookie: Option<&str>) -> Loaded {
    let mut req = Request::get(path)
        .header(header::ACCEPT, MEDIA_FRAME)
        .header(header::HOST, host);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let frames = frames_of(server, req.body(Body::empty()).unwrap()).await;
    let kinds = frames.iter().map(Frame::kind).collect();
    let mut tree = Tree::new();
    let mut token = None;
    let mut busy = false;
    for f in &frames {
        match f {
            Frame::FirstFrame(c) => {
                let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
                tree.apply_snapshot(&raw, &Limits::DEFAULT).unwrap();
            }
            Frame::ServerPage(ServerPage { token: t, busy: b }) => {
                token = Some(t.as_str().to_owned());
                busy = *b;
            }
            Frame::ServerError(e) => panic!("{e:?}"),
            _ => {}
        }
    }
    Loaded {
        token: token.unwrap_or_else(|| panic!("no token in {kinds:?}")),
        busy,
        tree,
        kinds,
    }
}

async fn load(server: &Server, path: &str) -> Loaded {
    load_from(server, path, HOST, None).await
}

fn node(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no `{key}` in\n{}", tree.dump()))
}

fn text(tree: &Tree, key: &str) -> String {
    let mut out = String::new();
    let mut stack = vec![node(tree, key)];
    while let Some(id) = stack.pop() {
        let n = tree.get(id).unwrap();
        out.push_str(n.text().unwrap_or_default());
        stack.extend(n.children().iter().rev());
    }
    out
}

fn click(tree: &Tree, key: &str) -> Vec<u8> {
    let target = node(tree, key);
    encode_input(&[Input::Events(encode_events(&[Event::Click {
        node: target,
    }]))])
}

/// An events request as a page of `origin` makes it.
fn events_request(token: Option<&str>, seq: u64) -> axum::http::request::Builder {
    let mut req = Request::post(PAGE_PATH)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, MEDIA_INPUT)
        .header(HEADER_SEQ, seq.to_string());
    if let Some(t) = token {
        req = req.header(HEADER_PAGE, t);
    }
    req
}

/// An answer: its status, and its records when it is one.
struct Answer {
    status: StatusCode,
    records: Vec<AnswerRecord>,
}

impl Answer {
    /// Applies its outputs to `tree`; the batch kinds, in order.
    fn apply(&self, tree: &mut Tree) -> Vec<BatchKind> {
        let mut kinds = Vec::new();
        for r in &self.records {
            if let AnswerRecord::Output(bytes) = r {
                let out = decode_output(bytes, 64).unwrap();
                if let Some((kind, batch)) = out.batch {
                    match kind {
                        BatchKind::Snapshot => {
                            *tree = Tree::new();
                            tree.apply_snapshot(&batch, &Limits::DEFAULT).unwrap();
                        }
                        BatchKind::Patch => {
                            tree.apply_patch(&batch, &Limits::DEFAULT).unwrap();
                        }
                    }
                    kinds.push(kind);
                }
            }
        }
        kinds
    }

    fn last(&self) -> &AnswerRecord {
        self.records
            .last()
            .expect("an answer ends with a last record")
    }
}

async fn send(server: &Server, req: Request<Body>) -> Answer {
    let res = server.router().oneshot(req).await.unwrap();
    let status = res.status();
    if status != StatusCode::OK {
        return Answer {
            status,
            records: Vec::new(),
        };
    }
    assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_OUTPUT);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        records: records(&bytes),
    }
}

fn records(bytes: &[u8]) -> Vec<AnswerRecord> {
    let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
    reader.feed(bytes).unwrap();
    let mut out = Vec::new();
    while let Some(r) = reader.next_record().unwrap() {
        out.push(r);
    }
    assert!(reader.is_over(), "the answer ended without its last record");
    out
}

async fn events(server: &Server, token: &str, seq: u64, body: Vec<u8>) -> Answer {
    let req = events_request(Some(token), seq)
        .body(Body::from(body))
        .unwrap();
    send(server, req).await
}

fn ended_kind(answer: &Answer) -> u32 {
    match answer.last() {
        AnswerRecord::Ended { kind, .. } => *kind,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_page_that_runs_on_the_server_streams_its_frame_and_token_and_no_module() {
    // A server-driven page needs no module: the server starts without one.
    let server = server_with(bundle(), config());
    assert_eq!(server.runs(ACTIONS), Some(Runs::Server));
    let page = load(&server, "/orders/1/actions").await;
    assert_eq!(
        page.kinds,
        [
            FrameKind::RouteHeader,
            FrameKind::FirstFrame,
            FrameKind::ServerPage
        ]
    );
    assert!(!page.busy);
    assert_eq!(page.token.len(), 43);
    assert_eq!(text(&page.tree, "status"), "Order #1");
    assert_eq!(server.live_pages().await, 1);
    // Each load is its own instance, with its own token.
    let other = load(&server, "/orders/1/actions").await;
    assert_ne!(other.token, page.token);
    assert_eq!(server.live_pages().await, 2);
}

#[tokio::test]
async fn no_cache_keeps_the_stream_that_carries_a_token() {
    let server = server_with(bundle(), config());
    let kept = async |method: &str, path: &str, mode: RequestMode| {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ACCEPT, MEDIA_FRAME)
            .header(header::HOST, HOST)
            .header(HEADER_MODE, mode.as_str());
        let res = server.router().oneshot(req.body(Body::empty()).unwrap());
        let res = res.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.headers().get(header::CACHE_CONTROL).cloned()
    };
    let no_store = Some("no-store".parse().unwrap());
    // A `HEAD` says what the `GET` would.
    for method in ["GET", "HEAD"] {
        let page = "/orders/1/actions";
        assert_eq!(kept(method, page, RequestMode::Full).await, no_store);
        // Its frame alone, and a page of data, carry no token.
        assert_eq!(kept(method, page, RequestMode::FrameOnly).await, None);
        assert_eq!(kept(method, "/orders/1", RequestMode::Full).await, None);
    }
}

#[tokio::test]
async fn without_the_override_the_page_still_needs_its_module() {
    let Err(e) = Server::new(bundle(), ServerConfig::default()) else {
        panic!("a guest page without its module")
    };
    assert!(e.to_string().contains(ACTIONS), "{e}");
}

#[tokio::test]
async fn events_are_applied_once_each_in_order_and_answered_with_their_patches() {
    let server = server_with(bundle(), config());
    // Order 42 is open, and no other test here cancels it.
    let mut page = load(&server, "/orders/42/actions").await;
    let answer = events(&server, &page.token, 1, click(&page.tree, "refresh")).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.apply(&mut page.tree), [BatchKind::Patch]);
    assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
    assert!(
        text(&page.tree, "status").contains("for"),
        "{}",
        page.tree.dump()
    );

    let answer = events(&server, &page.token, 2, click(&page.tree, "cancel")).await;
    answer.apply(&mut page.tree);
    assert_eq!(text(&page.tree, "status"), "Order #42 cancelled");
}

#[tokio::test]
async fn a_retry_is_answered_with_a_snapshot_and_its_events_are_not_applied_again() {
    let server = server_with(bundle(), config());
    // Order 3 is open, and no other test here cancels it.
    let mut page = load(&server, "/orders/3/actions").await;
    let cancel = click(&page.tree, "cancel");
    // The first answer is lost: the client never reads it.
    let lost = events(&server, &page.token, 1, cancel.clone()).await;
    assert_eq!(lost.status, StatusCode::OK);
    // The retry, numbered the same, is a snapshot of the page as it is now: cancelled once
    // (applied again it would say the order could not be cancelled).
    let retry = events(&server, &page.token, 1, cancel).await;
    assert_eq!(retry.apply(&mut page.tree), [BatchKind::Snapshot]);
    assert_eq!(retry.last(), &AnswerRecord::End { busy: false });
    assert_eq!(text(&page.tree, "status"), "Order #3 cancelled");
    // The next number goes on from there.
    let next = events(&server, &page.token, 2, click(&page.tree, "refresh")).await;
    next.apply(&mut page.tree);
    assert!(text(&page.tree, "status").contains("for"));
}

#[tokio::test]
async fn an_older_number_changes_nothing_and_one_ahead_ends_the_page() {
    let server = server_with(bundle(), config());
    let page = load(&server, "/orders/1/actions").await;
    let refresh = click(&page.tree, "refresh");
    for seq in 1..=2 {
        assert_eq!(
            events(&server, &page.token, seq, refresh.clone())
                .await
                .status,
            StatusCode::OK
        );
    }
    let old = events(&server, &page.token, 1, refresh.clone()).await;
    assert_eq!(old.status.as_u16(), STATUS_OLD_SEQ);
    // Skipping 3 ends the instance, saying why; its token is unknown from then on.
    let ahead = events(&server, &page.token, 4, refresh.clone()).await;
    assert_eq!(ended_kind(&ahead), ended::BROKEN);
    assert_eq!(server.live_pages().await, 0);
    let after = events(&server, &page.token, 3, refresh).await;
    assert_eq!(after.status.as_u16(), STATUS_UNKNOWN_PAGE);
}

#[tokio::test]
async fn a_start_record_or_undecodable_events_end_the_page() {
    let server = server_with(bundle(), config());
    for body in [
        encode_input(&[Input::Start(rweb_view::guest::Start {
            contract: rweb_view::guest::CONTRACT,
            level: None,
            origin: None,
            route: None,
            path: None,
            params: None,
            grants: None,
            input: None,
        })]),
        vec![0xff; 9],
    ] {
        let page = load(&server, "/orders/1/actions").await;
        let answer = events(&server, &page.token, 1, body).await;
        assert_eq!(ended_kind(&answer), ended::BROKEN);
    }
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn an_event_that_raced_the_page_takes_nothing_after_it_along() {
    // A client may put what the user did in one record: a click on a node that is gone by now,
    // then one on a node that is there.
    let server = server_with(bundle(), config());
    let mut page = load(&server, "/orders/1/actions").await;
    let clicks =
        [NodeId::new(9999).unwrap(), node(&page.tree, "refresh")].map(|node| Event::Click { node });
    let body = encode_input(&[Input::Events(encode_events(&clicks))]);
    let answer = events(&server, &page.token, 1, body).await;
    assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
    answer.apply(&mut page.tree);
    assert!(text(&page.tree, "status").contains("Ada"));
}

#[tokio::test]
async fn an_events_request_without_its_token_or_from_another_site_gets_nothing() {
    let server = server_with(bundle(), config());
    let mut page = load(&server, "/orders/4/actions").await;
    let body = click(&page.tree, "refresh");
    let refused = |r: Answer| assert_eq!(r.status.as_u16(), STATUS_REFUSED);

    // No token.
    refused(
        send(
            &server,
            events_request(None, 1)
                .body(Body::from(body.clone()))
                .unwrap(),
        )
        .await,
    );
    // Another origin.
    let mut req = events_request(Some(&page.token), 1);
    req.headers_mut()
        .unwrap()
        .insert(header::ORIGIN, "http://evil.test".parse().unwrap());
    refused(send(&server, req.body(Body::from(body.clone())).unwrap()).await);
    // No origin at all.
    let mut req = events_request(Some(&page.token), 1);
    req.headers_mut().unwrap().remove(header::ORIGIN);
    refused(send(&server, req.body(Body::from(body.clone())).unwrap()).await);
    // A cross-site fetch, whatever its Origin says.
    let req = events_request(Some(&page.token), 1).header("sec-fetch-site", "cross-site");
    refused(send(&server, req.body(Body::from(body.clone())).unwrap()).await);
    // A token from another site: its own origin, but not the page's.
    let req = Request::post(PAGE_PATH)
        .header(header::HOST, "other.test")
        .header(header::ORIGIN, "http://other.test")
        .header(header::CONTENT_TYPE, MEDIA_INPUT)
        .header(HEADER_SEQ, "1")
        .header(HEADER_PAGE, page.token.as_str());
    refused(send(&server, req.body(Body::from(body.clone())).unwrap()).await);
    // A token that is not one.
    refused(events(&server, "not a token", 1, body.clone()).await);

    // None of them was applied: number 1 is still the next one (a patch, not a retry's
    // snapshot).
    let answer = events(&server, &page.token, 1, body).await;
    assert_eq!(answer.apply(&mut page.tree), [BatchKind::Patch]);
    assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
}

#[tokio::test]
async fn a_header_sent_twice_is_not_one() {
    let server = server_with(bundle(), config());
    let mut page = load(&server, "/orders/1/actions").await;
    let body = click(&page.tree, "refresh");
    for (name, status) in [
        (HEADER_PAGE, 403),
        ("origin", 403),
        ("host", 403),
        ("sec-fetch-site", 403),
        (HEADER_SEQ, 400),
        ("content-type", 415),
    ] {
        let mut req = events_request(Some(&page.token), 1).header("sec-fetch-site", "same-origin");
        let headers = req.headers_mut().unwrap();
        let value = headers[name].clone();
        headers.append(name, value);
        let answer = send(&server, req.body(Body::from(body.clone())).unwrap()).await;
        assert_eq!(answer.status, status, "{name}");
    }
    let answer = events(&server, &page.token, 1, body).await;
    assert_eq!(answer.apply(&mut page.tree), [BatchKind::Patch]);
}

#[tokio::test]
async fn the_table_is_bounded_and_the_oldest_idle_page_goes_first() {
    let limits = PageLimits::DEFAULT.with_max_instances(2);
    // Who has been idle longest is told by the clock, which moves on between the steps.
    let clock = ManualClock::new();
    let tick = || clock.advance(Duration::from_secs(1));
    let config = config().with_page_clock(clock.clone());
    let server = server_with(bundle(), config.with_page_limits(limits));
    let first = load(&server, "/orders/1/actions").await;
    tick();
    let second = load(&server, "/orders/2/actions").await;
    tick();
    // The first is used: the second is now the oldest idle.
    let refresh = click(&first.tree, "refresh");
    assert_eq!(
        events(&server, &first.token, 1, refresh.clone())
            .await
            .status,
        StatusCode::OK
    );
    let third = load(&server, "/orders/1/actions").await;
    assert_eq!(server.live_pages().await, 2);
    let gone = events(&server, &second.token, 1, click(&second.tree, "refresh")).await;
    assert_eq!(gone.status.as_u16(), STATUS_UNKNOWN_PAGE);
    for (page, seq) in [(&first, 2), (&third, 1)] {
        assert_eq!(
            events(&server, &page.token, seq, refresh.clone())
                .await
                .status,
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn an_idle_page_expires_by_the_injected_clock_at_lookup_and_by_the_sweep() {
    let clock = ManualClock::new();
    let limits = PageLimits::DEFAULT
        .with_idle_expiry(Duration::from_secs(60))
        .with_sweep_every(Duration::from_secs(30));
    let server = server_with(
        bundle(),
        config()
            .with_page_limits(limits)
            .with_page_clock(clock.clone()),
    );
    let page = load(&server, "/orders/1/actions").await;
    let refresh = click(&page.tree, "refresh");
    clock.advance(Duration::from_secs(59));
    // Not yet: and the request makes it idle from now.
    assert_eq!(
        events(&server, &page.token, 1, refresh.clone())
            .await
            .status,
        StatusCode::OK
    );
    clock.advance(Duration::from_secs(59));
    assert_eq!(server.live_pages().await, 1);
    clock.advance(Duration::from_secs(1));
    let expired = events(&server, &page.token, 2, refresh).await;
    assert_eq!(expired.status.as_u16(), STATUS_UNKNOWN_PAGE);

    // The sweep ends the ones nobody asks for.
    let _a = load(&server, "/orders/1/actions").await;
    let _b = load(&server, "/orders/2/actions").await;
    assert_eq!(server.live_pages().await, 2);
    clock.advance(Duration::from_secs(61));
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn leaving_ends_the_page() {
    let server = server_with(bundle(), config());
    let page = load(&server, "/orders/1/actions").await;
    let leave = |token: &str| {
        Request::post(PAGE_PATH)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(HEADER_PAGE, token)
            .header(HEADER_LEAVE, "1")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        send(&server, leave(&page.token)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(server.live_pages().await, 0);
    assert_eq!(
        send(&server, leave(&page.token)).await.status.as_u16(),
        STATUS_UNKNOWN_PAGE
    );
}

/// A server none of whose pages it drives knows no token, and says so as any other: a client
/// that asks after a page of the server's last run loads it again.
#[tokio::test]
async fn a_server_that_drives_no_page_checks_a_request_and_knows_no_token() {
    let mut manifest = rweb::meta::AppManifest::new();
    for page in rweb_example_orders::manifest().pages() {
        if page.data.is_some() {
            manifest = manifest.page(*page);
        }
    }
    let limits = PageLimits::DEFAULT.with_max_body_bytes(64);
    let server = server_with(
        AppBundle::new(manifest).unwrap(),
        ServerConfig::default().with_page_limits(limits),
    );
    let token = "A".repeat(43);
    let request = |name: &str, value: Option<&str>, body: Body| {
        let mut req = events_request(Some(&token), 1);
        let headers = req.headers_mut().unwrap();
        let name: header::HeaderName = name.parse().unwrap();
        match value {
            Some(v) => headers.insert(name, v.parse().unwrap()),
            None => headers.remove(name),
        };
        req.body(body).unwrap()
    };
    for (name, value, status) in [
        (HEADER_PAGE, None, 403),
        ("origin", Some("http://evil.test"), 403),
        (HEADER_LEAVE, Some("yes"), 400),
        (HEADER_SEQ, None, 400),
        ("content-type", Some("text/plain"), 415),
        (HEADER_LEAVE, Some("1"), 410),
        ("cookie", Some("session=ok"), 410),
    ] {
        let answer = send(&server, request(name, value, Body::empty())).await;
        assert_eq!(answer.status, status, "{name}: {value:?}");
    }
    let cut = request("cookie", None, Body::new(CutShort(Some(vec![4]))));
    assert_eq!(send(&server, cut).await.status, 400);
    let large = request("cookie", None, Body::from(vec![0; 65]));
    assert_eq!(send(&server, large).await.status, 410);
    let get = Request::get(PAGE_PATH).body(Body::empty()).unwrap();
    assert_eq!(send(&server, get).await.status, 405);
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn a_body_over_its_limit_ends_the_page() {
    let limits = PageLimits::DEFAULT.with_max_body_bytes(64);
    let server = server_with(bundle(), config().with_page_limits(limits));
    let page = load(&server, "/orders/1/actions").await;
    let answer = events(&server, &page.token, 1, vec![0; 65]).await;
    assert_eq!(ended_kind(&answer), ended::BROKEN);
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn a_submit_of_the_largest_size_is_taken_and_one_over_it_ends_the_page() {
    let server = server_with(bundle(), config());
    // A form's largest submit: its text areas full, the last one with what is left.
    let largest = |page: &Loaded, bytes: usize| {
        let form = node(&page.tree, "delivery");
        let fields = |last: usize| {
            let full = Limits::DEFAULT.max_input_bytes;
            let mut lens = vec![full; Limits::DEFAULT.max_submit_bytes / full - 1];
            lens.push(last);
            let field = |len| Field {
                node: node(&page.tree, "note"),
                name: "note".to_owned(),
                edits: 1,
                value: ControlValue::Text("x".repeat(len)),
            };
            Event::Submit {
                node: form,
                fields: lens.into_iter().map(field).collect(),
            }
        };
        let probe = 1 << 15;
        let last = probe + bytes - fields(probe).payload_len();
        let submit = fields(last);
        assert_eq!(submit.payload_len(), bytes);
        encode_input(&[Input::Events(encode_events(&[submit]))])
    };
    let limit = Limits::DEFAULT.max_submit_bytes;
    let page = load(&server, "/orders/1/delivery").await;
    let body = largest(&page, limit);
    assert!(body.len() > limit && body.len() <= Limits::DEFAULT.max_events_bytes());
    let answer = events(&server, &page.token, 1, body).await;
    assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
    let answer = events(&server, &page.token, 2, largest(&page, limit + 1)).await;
    assert_eq!(ended_kind(&answer), ended::BROKEN);
}

// ---- pages of the tests' own ----------------------------------------------------------------

struct Shown {
    text: String,
}

/// A function that needs a signed-in user: it refuses one without the session cookie.
async fn guarded() -> Result<&'static str, String> {
    if rweb::request::cookie("session").as_deref() == Some("ok") {
        Ok("done")
    } else {
        rweb::request::refuse("you are signed out");
        Err("refused".into())
    }
}

/// Calls [`guarded`], and shows what it said in `state`.
fn call_guarded(state: Entity<Shown>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let text = match guarded().await {
            Ok(t) => t.to_owned(),
            Err(e) => e,
        };
        state.update(cx, |s, cx| {
            s.text = text;
            cx.notify();
        });
    })
    .detach();
}

/// The actions page's route, drawn differently: `act` calls [`guarded`], and so does a submit
/// of `form`; `work` starts work that never ends; `headers` shows what the page sees of the request; `panic` panics.
fn guarded_page(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("shown", cx, |_, _| Shown {
        text: "ready".into(),
    });
    let shown = state.read(cx).text.clone();
    let act = state.clone();
    let submit = state.clone();
    let headers = state.clone();
    Ok(v_flex()
        .id("root")
        .child(div().id("status").child(shown))
        .child(
            div()
                .id("act")
                .child("Act")
                .on_click(move |_, _, cx| call_guarded(act.clone(), cx)),
        )
        .child(
            form()
                .id("form")
                .on_submit(move |_, _, cx| call_guarded(submit.clone(), cx))
                .child(text_input("").id("name").name("name"))
                .child(button().submit().child("Send")),
        )
        .child(
            div()
                .id("panic")
                .child("Panic")
                .on_click(|_, _, _| panic!("the page panicked at db.internal")),
        )
        .child(
            div()
                .id("headers")
                .child("Headers")
                .on_click(move |_, _, cx| {
                    let token = rweb::request::header(HEADER_PAGE);
                    let host = rweb::request::header("host");
                    headers.update(cx, |s, cx| {
                        s.text = format!("{token:?} {host:?}");
                        cx.notify();
                    });
                }),
        )
        .child(div().id("work").child("Work").on_click(|_, _, cx| {
            cx.spawn(async move |_| std::future::pending::<()>().await)
                .detach();
        })))
}

fn guarded_bundle() -> AppBundle {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap();
    bundle().with_page(PageMeta {
        first_frame: Some(guarded_page),
        ..actions
    })
}

#[tokio::test]
async fn a_function_refusing_the_user_on_a_later_request_ends_the_page() {
    let server = server_with(guarded_bundle(), config());
    let mut page = load_from(&server, "/orders/1/actions", HOST, Some("session=ok")).await;
    let act = click(&page.tree, "act");
    let with_cookie = |seq: u64, cookie: Option<&str>| {
        let mut req = events_request(Some(&page.token), seq);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        req.body(Body::from(act.clone())).unwrap()
    };
    let answer = send(&server, with_cookie(1, Some("session=ok"))).await;
    answer.apply(&mut page.tree);
    assert_eq!(text(&page.tree, "status"), "done");
    // Signed out since: the same function, called while handling this request, refuses.
    let answer = send(&server, with_cookie(2, None)).await;
    let AnswerRecord::Ended { kind, message } = answer.last() else {
        panic!("{:?}", answer.records)
    };
    assert_eq!(*kind, ended::REFUSED);
    assert_eq!(message, "you are signed out");
    assert_eq!(server.live_pages().await, 0);
}

/// The input records of a submit of form `form` of `tree`, its text input `key` showing `text`
/// after one edit.
fn submit(tree: &Tree, form: &str, fields: &[(&str, ControlValue)]) -> Vec<u8> {
    let field = |(key, value): &(&str, ControlValue)| Field {
        node: node(tree, key),
        name: (*key).to_owned(),
        edits: 1,
        value: value.clone(),
    };
    let submit = Event::Submit {
        node: node(tree, form),
        fields: fields.iter().map(field).collect(),
    };
    encode_input(&[Input::Events(encode_events(&[submit]))])
}

#[tokio::test]
async fn a_function_refusing_the_user_on_the_submit_ends_the_page() {
    let server = server_with(guarded_bundle(), config());
    // Signed in when the page was loaded, signed out by the time the form is sent.
    let page = load_from(&server, "/orders/1/actions", HOST, Some("session=ok")).await;
    let ada = ControlValue::Text("Ada".to_owned());
    let body = submit(&page.tree, "form", &[("name", ada)]);
    let answer = events(&server, &page.token, 1, body.clone()).await;
    let AnswerRecord::Ended { kind, message } = answer.last() else {
        panic!("{:?}", answer.records)
    };
    assert_eq!(*kind, ended::REFUSED);
    assert_eq!(message, "you are signed out");
    assert_eq!(server.live_pages().await, 0);
    // Signing in again does not bring that page back: the client loads it anew.
    let answer = events(&server, &page.token, 2, body).await;
    assert_eq!(answer.status, STATUS_UNKNOWN_PAGE);
}

#[tokio::test]
async fn a_submit_sent_again_runs_its_server_function_once() {
    let server = server_with(bundle(), config());
    // Order 1 stays open, and no other test here saves its delivery.
    let row = rweb_example_orders::db::delivery_row(1);
    let mut page = load(&server, "/orders/1/delivery").await;
    let body = submit(
        &page.tree,
        "delivery",
        &[
            ("recipient", ControlValue::Text("Ada".to_owned())),
            ("window", ControlValue::Chosen(Some("morning".to_owned()))),
        ],
    );
    let lost = events(&server, &page.token, 1, body.clone()).await;
    assert_eq!(lost.last(), &AnswerRecord::End { busy: false });
    assert_eq!(row.lock().await.saves, 1);
    // The client never heard the answer: it sends the same request, and gets the page as it is.
    for _ in 0..2 {
        let again = events(&server, &page.token, 1, body.clone()).await;
        again.apply(&mut page.tree);
        assert_eq!(text(&page.tree, "outcome"), "Saved.");
        assert_eq!(row.lock().await.saves, 1, "saved once");
    }
    let again = events(&server, &page.token, 2, body).await;
    again.apply(&mut page.tree);
    assert_eq!(row.lock().await.saves, 2, "a second submit is one more");
}

#[tokio::test]
async fn an_answer_ends_at_its_time_bound_while_work_goes_on() {
    let clock = ManualClock::new();
    let limits = PageLimits::DEFAULT.with_answer_bound(Duration::from_secs(3));
    let server = server_with(
        guarded_bundle(),
        config()
            .with_page_limits(limits)
            .with_page_clock(clock.clone()),
    );
    let page = load(&server, "/orders/1/actions").await;
    let req = events_request(Some(&page.token), 1)
        .body(Body::from(click(&page.tree, "work")))
        .unwrap();
    // The answer is open (its status is in) while the work goes on.
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let reading = tokio::spawn(async move { res.into_body().collect().await.unwrap().to_bytes() });
    clock.advance(Duration::from_secs(3));
    let records = records(&reading.await.unwrap());
    assert_eq!(records.last(), Some(&AnswerRecord::End { busy: true }));
    assert_eq!(server.live_pages().await, 1);
}

/// The server's log: the lines of every test here.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Log;

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = String::new();
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                line.push_str(&format!("{field}={value:?} "));
            },
        );
        LOG.lock().unwrap().push(line);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Has the server's log kept from here on: the first test to ask sets it up, and any other waits
/// until it has.
fn keep_the_log() {
    static KEPT: std::sync::Once = std::sync::Once::new();
    KEPT.call_once(|| tracing::subscriber::set_global_default(Log).unwrap());
}

/// Whether a line of the server's log holds `text`.
fn logged(text: &str) -> bool {
    LOG.lock().unwrap().iter().any(|l| l.contains(text))
}

/// A tree no page may draw, naming what only its server should know.
fn undrawn(n: u32) -> Div {
    let url = format!("javascript:db.internal/{n}");
    v_flex().child(paragraph().child(link(&url, "Read on")))
}

fn undrawn_at_its_start(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(undrawn(1))
}

fn undrawn_once_clicked(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("clicked", cx, |_, _| false);
    if *state.read(cx) {
        return Ok(undrawn(2));
    }
    Ok(div().id("click").child("Click").on_click(move |_, _, cx| {
        state.update(cx, |clicked, cx| {
            *clicked = true;
            cx.notify();
        });
    }))
}

#[tokio::test]
async fn a_client_hears_that_a_page_failed_and_the_log_hears_why() {
    keep_the_log();
    const FAILED: &str = "the page failed on its server";
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap();
    let server = |page| {
        let bundle = bundle().with_page(PageMeta {
            first_frame: Some(page),
            ..actions
        });
        server_with(bundle, config())
    };

    // While it starts: in place of its first frame.
    let req = Request::get("/orders/1/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header(header::HOST, HOST)
        .body(Body::empty())
        .unwrap();
    let frames = frames_of(&server(undrawn_at_its_start), req).await;
    let [Frame::RouteHeader(_), Frame::ServerError(e)] = &frames[..] else {
        panic!("{frames:?}")
    };
    assert_eq!((e.status, e.message.as_str()), (500, FAILED));
    assert!(logged("db.internal/1"));

    // While it handles an event: in the answer.
    let server = server(undrawn_once_clicked);
    let page = load(&server, "/orders/1/actions").await;
    let answer = events(&server, &page.token, 1, click(&page.tree, "click")).await;
    let failed = AnswerRecord::Ended {
        kind: ended::FAILED,
        message: FAILED.into(),
    };
    assert_eq!(answer.records, [failed]);
    assert!(logged("db.internal/2"));
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn a_page_that_panics_ends_alone_and_says_nothing_of_why() {
    keep_the_log();
    let server = server_with(guarded_bundle(), config());
    let bad = load(&server, "/orders/1/actions").await;
    let good = load(&server, "/orders/1/actions").await;
    let answer = events(&server, &bad.token, 1, click(&bad.tree, "panic")).await;
    let AnswerRecord::Ended { kind, message } = answer.last() else {
        panic!("{:?}", answer.records)
    };
    assert_eq!(*kind, ended::FAILED);
    assert_eq!(message, "the page failed on its server");
    assert!(logged("the page panicked at db.internal"));
    // The other page, on the same thread, goes on.
    let answer = events(&server, &good.token, 1, encode_input(&[Input::Resync])).await;
    assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
    assert_eq!(server.live_pages().await, 1);
}

/// The stream of the page at `path`, not read yet: in plain frames that a content coding
/// compresses, or as a client gets it that asks for neither.
async fn stream(server: &Server, path: &str, coded: bool) -> Body {
    let accept = if coded {
        ACCEPT_PLAIN_FRAMES
    } else {
        MEDIA_FRAME
    };
    let mut req = Request::get(path)
        .header(header::ACCEPT, accept)
        .header(header::HOST, HOST);
    if coded {
        req = req.header(header::ACCEPT_ENCODING, "zstd");
    }
    let req = req.body(Body::empty()).unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(res.headers().contains_key(header::CONTENT_ENCODING), coded);
    res.into_body()
}

/// Reads the page's stream `body` up to the frame that names its instance, not to its end.
async fn named(body: &mut Body, coded: bool) -> String {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    loop {
        let mut part = body.frame().await.unwrap().unwrap().into_data().unwrap();
        if coded {
            part = zstd::decode_all(&part[..]).unwrap().into();
        }
        let mut input = &part[..];
        while let Some(f) = dec.feed(&mut input).unwrap() {
            if let Frame::ServerPage(ServerPage { token, .. }) = f {
                return token.as_str().to_owned();
            }
        }
    }
}

#[tokio::test]
async fn a_page_is_its_client_s_once_the_frame_that_names_it_was_taken() {
    for coded in [false, true] {
        let server = server_with(bundle(), config());
        let mut body = stream(&server, "/orders/1/actions", coded).await;
        // Nothing comes after that frame, so a client may stop reading there.
        let token = named(&mut body, coded).await;
        drop(body);
        assert_eq!(server.live_pages().await, 1);
        let answer = events(&server, &token, 1, Vec::new()).await;
        assert_eq!(answer.last(), &AnswerRecord::End { busy: false });
    }
}

/// Where [`slow_page`] waits while it starts: it says that it is there, then waits to go on.
static STARTING: Mutex<Option<(UnboundedSender<()>, Receiver<()>)>> = Mutex::new(None);

fn slow_page(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let gate = STARTING.lock().unwrap().take();
    if let Some((there, go_on)) = gate {
        there.send(()).unwrap();
        go_on.recv().unwrap();
    }
    guarded_page(args, window, cx)
}

#[tokio::test]
async fn a_page_whose_client_left_before_its_name_was_sent_is_not_kept() {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap();
    let bundle = bundle().with_page(PageMeta {
        first_frame: Some(slow_page),
        ..actions
    });
    let server = server_with(bundle, config());
    // Gone while the page starts, or when it has started and nothing of it was sent.
    for (started_first, coded) in [(false, false), (true, false), (false, true), (true, true)] {
        let (there, mut started) = tokio::sync::mpsc::unbounded_channel();
        let (go_on, gate) = std::sync::mpsc::channel();
        *STARTING.lock().unwrap() = Some((there, gate));
        let mut body = stream(&server, "/orders/1/actions", coded).await;
        // Read for as long as there is something, until the page starts.
        loop {
            tokio::select! {
                biased;
                _ = started.recv() => break,
                part = body.frame() => assert!(part.unwrap().is_ok()),
            }
        }
        if started_first {
            go_on.send(()).unwrap();
            // The table does one thing after another: this one after the page started.
            assert_eq!(server.live_pages().await, 1);
            drop(body);
        } else {
            drop(body);
            go_on.send(()).unwrap();
        }
        // The load is dropped by this test's own runtime, once it gets a turn: each look gives it
        // one, and is a round trip through the table.
        let mut looks = 0;
        while server.live_pages().await != 0 {
            looks += 1;
            assert!(looks < 1_000, "kept; started first: {started_first}");
            tokio::task::yield_now().await;
        }
    }
}

/// A body whose connection breaks after its first bytes.
struct CutShort(Option<Vec<u8>>);

impl axum::body::HttpBody for CutShort {
    type Data = bytes::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<bytes::Bytes>, Self::Error>>> {
        std::task::Poll::Ready(Some(match self.0.take() {
            Some(b) => Ok(http_body::Frame::data(b.into())),
            None => Err(std::io::ErrorKind::ConnectionReset.into()),
        }))
    }
}

#[tokio::test]
async fn a_body_cut_short_is_not_applied_and_its_retry_is() {
    let server = server_with(bundle(), config());
    let mut page = load(&server, "/orders/2/actions").await;
    let body = click(&page.tree, "refresh");
    let cut = Body::new(CutShort(Some(body[..2].to_vec())));
    let answer = send(
        &server,
        events_request(Some(&page.token), 1).body(cut).unwrap(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    let answer = events(&server, &page.token, 1, body).await;
    assert_eq!(answer.apply(&mut page.tree), [BatchKind::Patch]);
}

#[tokio::test]
async fn a_page_s_code_sees_the_request_but_not_the_token() {
    let server = server_with(guarded_bundle(), config());
    let mut page = load(&server, "/orders/1/actions").await;
    let answer = events(&server, &page.token, 1, click(&page.tree, "headers")).await;
    answer.apply(&mut page.tree);
    assert_eq!(text(&page.tree, "status"), format!("None Some({HOST:?})"));
}

/// A loader that needs a signed-in user.
fn guarded_load(
    params: rweb_protocol::route::RouteParams,
    wants: rweb::meta::Wants,
) -> rweb::meta::BoxFuture<Result<rweb::meta::Loaded, rweb::meta::LoadError>> {
    Box::pin(async move {
        let _ = guarded().await;
        let list = rweb_example_orders::manifest()
            .pages()
            .iter()
            .find(|p| p.function == "order_actions")
            .copied()
            .unwrap();
        (list.load)(params, wants).await
    })
}

#[tokio::test]
async fn a_loader_refusing_the_user_makes_no_page() {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap();
    let bundle = bundle().with_page(PageMeta {
        load: guarded_load,
        ..actions
    });
    let server = server_with(bundle, config());
    let req = Request::get("/orders/1/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header(header::HOST, HOST)
        .body(Body::empty())
        .unwrap();
    let frames = frames_of(&server, req).await;
    assert!(
        matches!(
            &frames[..],
            [Frame::RouteHeader(_), Frame::ServerError(e)]
                if e.status == 403 && e.message == "you are signed out"
        ),
        "{frames:?}"
    );
    assert_eq!(server.live_pages().await, 0);
    // The page's other forms, which make no instance, refuse too.
    let frame_only = Request::get("/orders/1/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header(HEADER_MODE, RequestMode::FrameOnly.as_str())
        .body(Body::empty())
        .unwrap();
    let frames = frames_of(&server, frame_only).await;
    assert!(
        matches!(&frames[..], [Frame::RouteHeader(_), Frame::ServerError(e)] if e.status == 403),
        "{frames:?}"
    );
    let html = Request::get("/orders/1/actions")
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&server, html).await.status, StatusCode::FORBIDDEN);
    let page = load_from(&server, "/orders/1/actions", HOST, Some("session=ok")).await;
    assert_eq!(text(&page.tree, "status"), "Order #1");
}

#[tokio::test]
async fn a_function_called_over_http_refusing_the_user_is_a_403() {
    let mut manifest = rweb::meta::AppManifest::new();
    for page in rweb_example_orders::manifest().pages() {
        manifest = manifest.page(*page);
    }
    let refresh = rweb_example_orders::manifest().server_fns()[0];
    manifest = manifest.server_fn(rweb::meta::ServerFnMeta {
        handler: |_, _| {
            Box::pin(async {
                let _ = guarded().await;
                Ok(Vec::new())
            })
        },
        ..refresh
    });
    let server = server_with(AppBundle::new(manifest).unwrap(), config());
    let name = refresh.rpc_name().unwrap();
    let call = |cookie: &str| {
        Request::post(name.rpc_path())
            .header(HEADER_SCHEMA, server.schema(&name).unwrap().to_string())
            .header(header::CONTENT_TYPE, MEDIA_RPC)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    };
    let status = async |req: Request<Body>| server.router().oneshot(req).await.unwrap().status();
    assert_eq!(status(call("session=ok")).await, StatusCode::OK);
    assert_eq!(status(call("session=old")).await, StatusCode::FORBIDDEN);
}
