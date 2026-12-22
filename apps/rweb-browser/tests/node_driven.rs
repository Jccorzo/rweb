//! A page whose logic runs on its server, written twice: in TypeScript, under Node
//! (`examples/node-pages/src/basket.ts`), and here with the Rust SDK, driven by the Rust server.
//! A browser tab takes both through the same steps (clicks, a list that shrinks and grows, a
//! form with an error, an action refused) and holds the same tree after every one: it knows
//! nothing of who is at the other end. Then the servers are asked, by hand, what no client
//! asks, and answer alike; and against Node alone, an answer is lost, a page expires, and a
//! table is full.
//!
//! These tests need Node and the built package, so they are ignored by default, but for the
//! one that takes the Rust page through the steps. How to run them:
//! `tests/node_pages.rs`, with `--test node_driven`.

mod node;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use node::{NodeServer, block_on};
use rweb::doc::Document;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{
    AppManifest, BoxFuture, LoadError, Loaded, PageMeta, Rendered, RouteParams, Runs, Wants,
};
use rweb::ui::{
    App, Div, Window, button, div, form, h_flex, heading, link, paragraph, strong, text_input,
    v_flex,
};
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::GuestPhase;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::{BrowserTab, Nav, Tasks};
use rweb_protocol::CapabilityMask;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::MEDIA_FRAME;
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH,
};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::guest::{
    GuestEngine, GuestModule as Compiled, NOT_LIVE, STARTED_AGAIN, StopReason, VerifiedModule,
};
use rweb_runtime::native::{NativeConfig, NativeFetcher};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_server::AppBundle;
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::PageLimits;
use rweb_view::control::Action;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::{ControlValue, Event, Field, Limits, NodeId, encode_events};

const BASKET: &str = "/basket";
const REFUSED: &str = "Sign in to empty the basket.";
/// The largest events request either server takes: the largest submit, and room for its records.
const BODY_LIMIT: usize = Limits::DEFAULT.max_submit_bytes + 64;

// ---- the page, with the Rust SDK ----------------------------------------------------------

struct Basket {
    count: u32,
    items: Vec<(u32, String)>,
    next: u32,
    problem: Option<String>,
}

/// The page, as `basket.ts` writes it.
fn basket(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("basket", cx, |_, _| Basket {
        count: 0,
        items: vec![(1, "Apples".into()), (2, "Bread".into())],
        next: 3,
        problem: None,
    });
    let shown = state.read(cx);
    let rows = shown.items.iter().map(|(id, name)| {
        let (state, id) = (state.clone(), *id);
        h_flex()
            .id(format!("item-{id}"))
            .gap_2()
            .child(div().child(name.clone()))
            .child(
                button()
                    .id("remove")
                    .aria_label(format!("Remove {name}"))
                    .child("Remove")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| {
                            s.items.retain(|(item, _)| *item != id);
                            cx.notify();
                        });
                    }),
            )
    });
    let (add_one, add_item, empty) = (state.clone(), state.clone(), state.clone());
    let mut entry = form()
        .id("new-item")
        .gap_2()
        .on_submit(move |e, _, cx| {
            let name = e.text("name").unwrap_or_default().trim().to_owned();
            add_item.update(cx, |s, cx| {
                if name.is_empty() {
                    s.problem = Some("An item needs a name.".into());
                } else if s.items.iter().any(|(_, n)| *n == name) {
                    s.problem = Some(format!("{name} is in the basket already."));
                } else {
                    s.items.push((s.next, name));
                    s.next += 1;
                    s.problem = None;
                }
                cx.notify();
            });
        })
        .child(
            text_input("")
                .id("name")
                .name("name")
                .aria_label("Item")
                .placeholder("What to buy")
                .max_length(40),
        );
    if let Some(problem) = &shown.problem {
        entry = entry.child(div().id("problem").child(problem.clone()));
    }
    Ok(v_flex()
        .id("basket")
        .p_4()
        .gap_2()
        .child(
            div()
                .id("count")
                .child(format!("Clicked {} times", shown.count)),
        )
        .child(
            button()
                .id("add-one")
                .child("Click")
                .on_click(move |_, _, cx| {
                    add_one.update(cx, |s, cx| {
                        s.count += 1;
                        cx.notify();
                    });
                }),
        )
        .child(v_flex().id("items").gap_1().children(rows))
        .child(entry.child(button().id("add-item").submit().child("Add")))
        .child(
            button()
                .id("empty")
                .child("Empty the basket")
                .on_click(move |_, _, cx| {
                    if rweb::request::cookie("session").is_none() {
                        rweb::request::refuse(REFUSED);
                        return;
                    }
                    empty.update(cx, |s, cx| {
                        s.items.clear();
                        cx.notify();
                    });
                }),
        )
        .child(heading(2).id("beside").child("Beside the basket"))
        .child(
            paragraph()
                .id("about")
                .child("It holds ")
                .child(strong(shown.items.len().to_string()))
                .child(" things. Keep ")
                .child(link("/note", "a note").id("to-note"))
                .child(" of what else to buy."),
        ))
}

fn load(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: match wants {
                Wants::Props => None,
                Wants::PropsAndRender => Some(Ok(Rendered::Described(Document::describe(&())))),
            },
        })
    })
}

/// The Rust server on a loopback port, stopped when dropped.
struct RustServer {
    rt: tokio::runtime::Runtime,
    addr: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RustServer {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let bundle = AppBundle::new(AppManifest::new().page(PageMeta {
            route: BASKET,
            module_path: module_path!(),
            function: "basket",
            capabilities: CapabilityMask::EMPTY,
            runs: Runs::Server,
            has_loader: false,
            data: None,
            load,
            first_frame: Some(basket),
            build: None,
            file: file!(),
            line: line!(),
        }))
        .expect("the app builds");
        let limits = PageLimits::DEFAULT.with_max_body_bytes(BODY_LIMIT);
        let config = ServerConfig::default().with_page_limits(limits);
        let server = Server::new(bundle, config).expect("the server starts");
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("a loopback port");
        let addr = listener.local_addr().expect("an address").to_string();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        rt.spawn(async move {
            let _ = server
                .serve(listener, async move {
                    let _ = stopped.await;
                })
                .await;
        });
        Self {
            rt,
            addr,
            stop: Some(stop),
        }
    }
}

impl Drop for RustServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

// ---- a tab --------------------------------------------------------------------------------

/// An engine for a browser that runs guests: a page driven by its server never asks it.
struct Untouched;

impl GuestEngine for Untouched {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn Compiled>, StopReason>> {
        panic!("a module was compiled for a page driven by its server")
    }
}

/// The browser's fetcher, on a network that can lose an answer: while `lose` is set, the next
/// answer to an events request leaves the server and never arrives.
struct Losing {
    inner: NativeFetcher,
    lose: Arc<AtomicBool>,
    /// How many events requests went out.
    sent: Arc<AtomicUsize>,
}

impl Fetcher for Losing {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let events = request.url.ends_with(PAGE_PATH);
        let answer = self.inner.fetch(request);
        if !events {
            return answer;
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
        let lose = self.lose.swap(false, Ordering::Relaxed);
        Box::pin(async move {
            let answer = answer.await?;
            if lose {
                return Err(FetchError("the connection failed".into()));
            }
            Ok(answer)
        })
    }
}

struct Tab {
    origin: String,
    cookies: CookieJar,
    lose: Arc<AtomicBool>,
    sent: Arc<AtomicUsize>,
    tab: BrowserTab,
}

impl Tab {
    fn new(addr: &str) -> Self {
        let (lose, sent) = (Arc::<AtomicBool>::default(), Arc::<AtomicUsize>::default());
        let cookies = CookieJar::default();
        let (l, s, c) = (lose.clone(), sent.clone(), cookies.clone());
        let fetcher = ThreadedFetcher::spawn(move || {
            Rc::new(Losing {
                inner: NativeFetcher::new(NativeConfig::default()).with_cookies(c),
                lose: l,
                sent: s,
            })
        })
        .expect("a fetcher");
        let runtime = rweb_browser::runtime(
            Rc::new(fetcher),
            Rc::new(BrowserEmbedder::new()),
            RuntimeLimits::DEFAULT,
            None,
        )
        .with_guest_engine(Rc::new(Untouched));
        Self {
            origin: format!("http://{addr}"),
            cookies,
            lose,
            sent,
            tab: BrowserTab::new(Rc::new(runtime)),
        }
    }

    /// Runs `nav` (and what it continues as) to its end, then what the page still does.
    fn drive(&mut self, nav: Option<Nav>) {
        let mut next = nav;
        while let Some(nav) = next.take() {
            let result = block_on(nav.future);
            next = self.tab.finished(nav.generation, result).next();
            if next.is_none() && self.tab.has_tasks() {
                let tasks = self.tab.tasks();
                next = self.done(tasks);
            }
        }
    }

    fn done(&mut self, tasks: Tasks) -> Option<Nav> {
        let Tasks { tab, future } = tasks;
        let result = block_on(future);
        self.tab.tasks_done(tab, result)
    }

    fn open(&mut self, path: &str) {
        let nav = self.tab.submit(&format!("{}{path}", self.origin));
        self.drive(nav);
    }

    /// The node whose keys, from the page's root on, end with `keys`.
    fn node(&self, keys: &[&str]) -> NodeId {
        let tree = self.tab.guest_page().expect("a page").tree();
        let mut path: Vec<String> = Vec::new();
        let mut found = None;
        for (id, node, depth) in tree.walk() {
            path.truncate(depth - 1);
            path.push(node.props().key().unwrap_or_default().to_owned());
            let named: Vec<&str> = path
                .iter()
                .map(String::as_str)
                .filter(|k| !k.is_empty())
                .collect();
            if named.ends_with(keys) && !path[depth - 1].is_empty() {
                assert!(found.replace(id).is_none(), "two nodes at {keys:?}");
            }
        }
        found.unwrap_or_else(|| panic!("no node at {keys:?} in\n{}", tree.dump()))
    }

    /// The user does `action`; the page's answer has come when this returns.
    fn act(&mut self, action: Action) {
        let tasks = self.tab.act(action).unwrap_or_else(|d| panic!("{d}"));
        let nav = self.done(tasks);
        self.drive(nav);
    }

    fn click(&mut self, keys: &[&str]) {
        let node = self.node(keys);
        self.act(Action::Activate(node));
    }

    fn types(&mut self, keys: &[&str], text: &str) {
        let node = self.node(keys);
        self.act(Action::Edit {
            node,
            text: text.into(),
        });
    }

    fn shown(&self) -> String {
        self.tab.guest_page().expect("a page").tree().dump()
    }

    /// The text of the node at `keys`.
    fn text(&self, keys: &[&str]) -> String {
        let tree = self.tab.guest_page().expect("a page").tree();
        let top = self.node(keys);
        let mut out = String::new();
        let mut within = None;
        for (id, node, depth) in tree.walk() {
            match within {
                Some(d) if depth <= d => break,
                None if id == top => within = Some(depth),
                _ => {}
            }
            if within.is_some() {
                out.push_str(node.text().unwrap_or_default());
            }
        }
        out
    }

    fn sign_in(&self) {
        let url = rweb_protocol::cookie::CookieUrl::parse(&self.origin).expect("a URL");
        self.cookies
            .store(&url, "session=ada")
            .expect("the cookie is kept");
    }
}

/// What a tab shows after a step: the page's tree with its node ids, what its input holds, the
/// notice line and where the page is.
#[derive(Debug, PartialEq)]
struct Seen {
    step: &'static str,
    tree: String,
    input: Option<String>,
    notice: Option<String>,
    phase: Option<GuestPhase>,
}

/// Takes the page at `addr` through every step.
fn steps(addr: &str) -> Vec<Seen> {
    let mut t = Tab::new(addr);
    let mut seen = Vec::new();
    let mut note = |t: &Tab, step| {
        seen.push(Seen {
            step,
            tree: t.shown(),
            input: t.tab.control_text(t.node(&["name"])),
            notice: t.tab.notice().map(str::to_owned),
            phase: t.tab.guest_phase(),
        });
    };
    t.open(BASKET);
    note(&t, "opened");
    t.click(&["add-one"]);
    t.click(&["add-one"]);
    assert_eq!(t.text(&["count"]), "Clicked 2 times");
    note(&t, "clicked twice");
    t.click(&["item-1", "remove"]);
    note(&t, "removed the first item");
    t.click(&["add-item"]);
    assert_eq!(t.text(&["problem"]), "An item needs a name.");
    note(&t, "added nothing");
    t.types(&["name"], "Bread");
    t.click(&["add-item"]);
    assert_eq!(t.text(&["problem"]), "Bread is in the basket already.");
    // What the user typed stays: the page's empty value was written before it.
    note(&t, "added what is there");
    t.types(&["name"], "  Milk ");
    let name = t.node(&["name"]);
    t.act(Action::Focus(name));
    t.act(Action::Enter(name));
    note(&t, "added by Enter");
    t.act(Action::Blur);
    t.types(&["name"], "Eggs");
    t.click(&["add-item"]);
    assert_eq!(t.text(&["items"]), "BreadRemoveMilkRemoveEggsRemove");
    note(&t, "added by the button");
    t.click(&["item-3", "remove"]);
    note(&t, "removed from the middle");
    // Authority: the click's own cookies count.
    t.sign_in();
    t.click(&["empty"]);
    assert_eq!(t.text(&["items"]), "");
    note(&t, "emptied, signed in");
    t.cookies.clear();
    t.click(&["empty"]);
    note(&t, "emptied, signed out");
    seen
}

fn check(seen: &[Seen]) {
    let last = seen.last().expect("steps");
    assert!(
        matches!(&last.phase, Some(GuestPhase::Stopped(reason)) if reason.to_string().contains(REFUSED)),
        "{last:?}"
    );
    for s in &seen[..seen.len() - 1] {
        assert_eq!(s.phase, Some(GuestPhase::Running), "{}", s.step);
        assert_eq!(s.notice, None, "{}", s.step);
    }
}

#[test]
fn the_steps_through_the_rust_server() {
    check(&steps(&RustServer::start().addr));
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_page_node_drives_is_the_page_rust_drives() {
    let from_rust = steps(&RustServer::start().addr);
    let from_node = steps(&NodeServer::start(&[]).addr);
    assert_eq!(from_node.len(), from_rust.len());
    for (node, rust) in from_node.iter().zip(&from_rust) {
        assert_eq!(node.tree, rust.tree, "the tree after: {}", rust.step);
        assert_eq!(node, rust);
    }
    check(&from_node);
}

// ---- by hand ------------------------------------------------------------------------------

/// A page loaded by hand, and its token.
struct ByHand<'a> {
    rt: &'a tokio::runtime::Runtime,
    addr: &'a str,
    token: String,
}

/// An answer: its status, and what it says. The bodies of failures are the server's own words,
/// so they are not compared.
#[derive(Clone, Debug, PartialEq)]
enum Said {
    Status(u16),
    /// An answer of the exchange: how many outputs, and its last record without a message.
    Exchange {
        outputs: usize,
        end: End,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Quiet,
    Busy,
    Ended(u32),
}

const QUIET: Said = Said::Exchange {
    outputs: 0,
    end: End::Quiet,
};
const ONE: Said = Said::Exchange {
    outputs: 1,
    end: End::Quiet,
};
const BROKEN: Said = Said::Exchange {
    outputs: 0,
    end: End::Ended(ended::BROKEN),
};

type Headers = Vec<(&'static str, String)>;

async fn exchange(
    addr: &str,
    method: &str,
    path: &str,
    headers: Headers,
    body: Vec<u8>,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connects");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp))
        .await
        .expect("a handshake");
    tokio::spawn(conn);
    let mut req = hyper::Request::builder().method(method).uri(path);
    for (k, v) in &headers {
        req = req.header(*k, v);
    }
    let res = sender
        .send_request(req.body(Full::new(Bytes::from(body))).expect("a request"))
        .await
        .expect("an answer");
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().expect("text").to_owned()))
        .collect();
    let body = res.into_body().collect().await.expect("a body").to_bytes();
    (status, headers, body.to_vec())
}

impl<'a> ByHand<'a> {
    fn load(rt: &'a tokio::runtime::Runtime, addr: &'a str) -> Self {
        let headers = vec![
            ("host", addr.to_owned()),
            ("accept", MEDIA_FRAME.to_owned()),
        ];
        let (status, _, body) = rt.block_on(exchange(addr, "GET", BASKET, headers, Vec::new()));
        assert_eq!(status, 200);
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = body.as_slice();
        let mut token = None;
        while let Some(f) = dec.feed(&mut input).expect("a valid stream") {
            if let Frame::ServerPage(p) = f {
                assert!(!p.busy);
                token = Some(p.token.as_str().to_owned());
            }
        }
        dec.finish().expect("a whole stream");
        Self {
            rt,
            addr,
            token: token.expect("the page's token"),
        }
    }

    /// The headers of request `seq`, those in `more` in place of its own (an empty one is left out).
    fn headers(&self, seq: &str, more: &[(&'static str, &str)]) -> Headers {
        let mut headers: Headers = vec![
            ("host", self.addr.to_owned()),
            ("origin", format!("http://{}", self.addr)),
            ("content-type", MEDIA_INPUT.to_owned()),
            (HEADER_PAGE, self.token.clone()),
            (HEADER_SEQ, seq.to_owned()),
        ];
        for (k, v) in more {
            headers.retain(|(name, _)| name != k);
            headers.push((k, (*v).to_owned()));
        }
        headers.retain(|(_, v)| !v.is_empty());
        headers
    }

    /// The status, headers and body of the answer.
    fn raw(
        &self,
        method: &str,
        headers: Headers,
        body: &[u8],
    ) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let body = body.to_vec();
        self.rt
            .block_on(exchange(self.addr, method, PAGE_PATH, headers, body))
    }

    fn send(&self, method: &str, headers: Headers, body: &[u8]) -> Said {
        let (status, headers, body) = self.raw(method, headers, body);
        if status != 200 {
            return Said::Status(status);
        }
        assert!(headers.contains(&("content-type".into(), MEDIA_OUTPUT.into())));
        assert!(headers.contains(&("cache-control".into(), "no-store".into())));
        let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
        reader.feed(&body).expect("an answer");
        let mut outputs = 0;
        let end = loop {
            match reader.next_record().expect("an answer").expect("its end") {
                AnswerRecord::Output(_) => outputs += 1,
                AnswerRecord::End { busy: false } => break End::Quiet,
                AnswerRecord::End { busy: true } => break End::Busy,
                AnswerRecord::Ended { kind, .. } => break End::Ended(kind),
            }
        };
        assert!(reader.next_record().expect("nothing more").is_none());
        Said::Exchange { outputs, end }
    }

    fn post(&self, seq: &str, more: &[(&'static str, &str)], body: &[u8]) -> Said {
        self.send("POST", self.headers(seq, more), body)
    }
}

/// `events { click 4 }`: the button that counts.
const CLICK: &[u8] = &[4, 3, 1, 1, 4];

/// What a server answers to requests no client sends, each on a page of its own where it ends
/// one. After all of them it still serves the page it began with.
fn hostile(rt: &tokio::runtime::Runtime, addr: &str) -> Vec<(&'static str, Said)> {
    let page = ByHand::load(rt, addr);
    let mut said = Vec::new();
    // One byte over: a server has read all of it when it knows, so it closes no connection on a
    // client that still writes, which could lose the answer.
    let too_large = vec![0; BODY_LIMIT + 1];
    assert_eq!(page.post("1", &[], CLICK), ONE);
    let other = [("host", "other.test"), ("origin", "http://other.test")];
    let mut on = |what, answer| said.push((what, answer));
    on("GET", page.send("GET", page.headers("2", &[]), &[]));
    on("no token", page.post("2", &[(HEADER_PAGE, "")], CLICK));
    on(
        "a token that is none",
        page.post("2", &[(HEADER_PAGE, "a b")], CLICK),
    );
    on(
        "a token too long",
        page.post("2", &[(HEADER_PAGE, &"a".repeat(129))], CLICK),
    );
    on("no origin", page.post("2", &[("origin", "")], CLICK));
    on(
        "another origin",
        page.post("2", &[("origin", "http://evil.test")], CLICK),
    );
    on(
        "an opaque origin",
        page.post("2", &[("origin", "null")], CLICK),
    );
    on(
        "another site",
        page.post("2", &[("sec-fetch-site", "cross-site")], CLICK),
    );
    on(
        "the same site",
        page.post("2", &[("sec-fetch-site", "same-site")], CLICK),
    );
    on("the token at another host", page.post("2", &other, CLICK));
    on("no number", page.post("2", &[(HEADER_SEQ, "")], CLICK));
    on("the number 0", page.post("0", &[], CLICK));
    on("a number with a zero", page.post("02", &[], CLICK));
    on("a number with a sign", page.post("+2", &[], CLICK));
    on("a number too large", page.post("4294967296", &[], CLICK));
    on("no type", page.post("2", &[("content-type", "")], CLICK));
    on(
        "another type",
        page.post("2", &[("content-type", "text/plain")], CLICK),
    );
    on(
        "a token of nobody",
        page.post("2", &[(HEADER_PAGE, &"A".repeat(43))], CLICK),
    );
    // A body over the limit is no answer about a page nobody has.
    on(
        "a large body for nobody",
        page.post("2", &[(HEADER_PAGE, &"A".repeat(43))], &too_large),
    );

    let broken = |name: &'static str, seq: &str, body: &[u8]| {
        let p = ByHand::load(rt, addr);
        assert_eq!(p.post("1", &[], CLICK), ONE);
        let answer = p.post(seq, &[], body);
        // It is gone if the answer says so, whatever it is asked next.
        let next = p.post("2", &[], CLICK);
        let over = matches!(
            answer,
            Said::Exchange {
                end: End::Ended(_),
                ..
            }
        );
        assert_eq!(
            over,
            next == Said::Status(410),
            "{name}: {answer:?}, {next:?}"
        );
        (name, answer)
    };
    said.push(broken("a number skipped", "3", CLICK));
    said.push(broken("a body over the limit", "2", &too_large));
    said.push(broken("a record cut short", "2", &[4, 9, 1]));
    said.push(broken("a record of no kind", "2", &[10, 0]));
    said.push(broken("a start", "2", &[2, 0]));
    said.push(broken("an event of no kind", "2", &[4, 3, 2, 1, 4]));
    said.push(broken("a click on node 0", "2", &[4, 3, 1, 1, 0]));

    let mut on = |what, answer| said.push((what, answer));
    // Nothing of all that was the page's: its next request is its second.
    on(
        "a click on a node that is not there",
        page.post("2", &[], &[4, 4, 1, 2, 0xe7, 7]),
    );
    on("a click on text", page.post("3", &[], &[4, 3, 1, 1, 3]));
    on(
        "an event it may not know",
        page.post("4", &[], &[4, 5, 0xe9, 7, 2, 4, 1]),
    );
    on("a record it may not know", page.post("5", &[], &[9, 1, 7]));
    on(
        "an answer to nothing it asked",
        page.post("6", &[], &[6, 2, 1, 0]),
    );
    on("nothing", page.post("7", &[], &[]));
    on("the last number again", page.post("7", &[], CLICK));
    on("an older number", page.post("6", &[], CLICK));
    on("a resync", page.post("8", &[], &[8, 0]));
    let leave = |more: &[(&'static str, &str)]| {
        let mut headers = page.headers("", more);
        headers.retain(|(k, _)| *k != "content-type");
        headers
    };
    on(
        "a leave from elsewhere",
        page.send(
            "POST",
            leave(&[(HEADER_LEAVE, "1"), ("origin", "http://evil.test")]),
            &[],
        ),
    );
    on(
        "a leave at another host",
        page.send(
            "POST",
            leave(&[(HEADER_LEAVE, "1"), other[0], other[1]]),
            &[],
        ),
    );
    on("still there", page.post("9", &[], CLICK));
    on(
        "a click on nothing, then a click",
        page.post("10", &[], &[4, 7, 1, 2, 0xe7, 7, 1, 1, 4]),
    );
    on(
        "a leave",
        page.send("POST", leave(&[(HEADER_LEAVE, "1")]), &[]),
    );
    on(
        "a leave again",
        page.send("POST", leave(&[(HEADER_LEAVE, "1")]), &[]),
    );
    said
}

/// What the protocol says of each (`docs/PROTOCOL.md`, section 11).
const SAYS: &[(&str, Said)] = &[
    ("GET", Said::Status(405)),
    ("no token", Said::Status(403)),
    ("a token that is none", Said::Status(403)),
    ("a token too long", Said::Status(403)),
    ("no origin", Said::Status(403)),
    ("another origin", Said::Status(403)),
    ("an opaque origin", Said::Status(403)),
    ("another site", Said::Status(403)),
    ("the same site", Said::Status(403)),
    ("the token at another host", Said::Status(403)),
    ("no number", Said::Status(400)),
    ("the number 0", Said::Status(400)),
    ("a number with a zero", Said::Status(400)),
    ("a number with a sign", Said::Status(400)),
    ("a number too large", Said::Status(400)),
    ("no type", Said::Status(415)),
    ("another type", Said::Status(415)),
    ("a token of nobody", Said::Status(410)),
    ("a large body for nobody", Said::Status(410)),
    ("a number skipped", BROKEN),
    ("a body over the limit", BROKEN),
    ("a record cut short", BROKEN),
    ("a record of no kind", BROKEN),
    ("a start", BROKEN),
    ("an event of no kind", BROKEN),
    ("a click on node 0", BROKEN),
    ("a click on a node that is not there", QUIET),
    ("a click on text", QUIET),
    ("an event it may not know", QUIET),
    ("a record it may not know", QUIET),
    ("an answer to nothing it asked", QUIET),
    ("nothing", QUIET),
    ("the last number again", ONE),
    ("an older number", Said::Status(409)),
    ("a resync", ONE),
    ("a leave from elsewhere", Said::Status(403)),
    ("a leave at another host", Said::Status(403)),
    ("still there", ONE),
    ("a click on nothing, then a click", ONE),
    ("a leave", Said::Status(204)),
    ("a leave again", Said::Status(410)),
];

/// What the Rust server is not held to here: its SDK may pass over an `events` record it cannot
/// read, and over the events that follow one whose node is gone.
const NOT_OF_RUST: &[&str] = &[
    "an event of no kind",
    "a click on node 0",
    "a click on nothing, then a click",
];

/// Every answer that is not what the protocol says, but for those in `except`.
fn unlike(said: &[(&'static str, Said)], except: &[&str]) -> Vec<String> {
    assert_eq!(said.len(), SAYS.len());
    said.iter()
        .zip(SAYS)
        .inspect(|((what, _), (name, _))| assert_eq!(what, name))
        .filter(|((what, said), (_, says))| said != says && !except.contains(what))
        .map(|((what, said), (_, says))| {
            format!("{what}: {said:?}, where the protocol says {says:?}")
        })
        .collect()
}

#[test]
fn the_rust_server_answers_a_hostile_client_as_the_protocol_says() {
    let rust = RustServer::start();
    assert_eq!(
        unlike(&hostile(&rust.rt, &rust.addr), NOT_OF_RUST),
        Vec::<String>::new()
    );
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn the_node_server_answers_a_hostile_client_as_the_protocol_says() {
    let rt = tokio::runtime::Runtime::new().expect("a runtime");
    let node = NodeServer::start(&[]);
    assert_eq!(unlike(&hostile(&rt, &node.addr), &[]), Vec::<String>::new());
    // It serves on.
    let mut t = Tab::new(&node.addr);
    t.open(BASKET);
    t.click(&["add-one"]);
    assert_eq!(t.text(&["count"]), "Clicked 1 times");
}

/// The bytes of the page's answers to one series of requests, made by hand: what the user does
/// in each, by the node ids of the page's first frame and of what its patches add. Left out
/// are the answers to several events at once, which a server may draw one by one or together:
/// the snapshot at the end shows what they came to.
fn answers(rt: &tokio::runtime::Runtime, addr: &str) -> Vec<(u32, Vec<u8>)> {
    let node = |n| NodeId::new(n).expect("a node");
    let click = |n| Event::Click { node: node(n) };
    let submit = |edits, text: &str| Event::Submit {
        node: node(17),
        fields: vec![Field {
            node: node(18),
            name: "name".into(),
            edits,
            value: ControlValue::Text(text.into()),
        }],
    };
    let page = ByHand::load(rt, addr);
    let requests = [
        (1, vec![click(4)]),
        (2, vec![click(4), click(4)]),
        (3, vec![click(10)]),
        (4, vec![submit(0, "")]),
        (5, vec![submit(3, "Milk")]),
        (6, vec![submit(3, "Milk"), click(4)]),
        (7, vec![submit(5, "Eggs"), submit(9, "Salt"), click(15)]),
        (8, vec![]),
        // The last one again: a snapshot.
        (8, vec![]),
    ];
    let mut answers = Vec::new();
    for (number, events) in &requests {
        let mut body = Vec::new();
        if !events.is_empty() {
            let events = encode_events(events);
            body.extend([4, u8::try_from(events.len()).expect("a short record")]);
            body.extend(events);
        }
        let headers = page.headers(&number.to_string(), &[]);
        let (status, _, answer) = page.raw("POST", headers, &body);
        assert_eq!(status, 200, "request {number}");
        if events.len() < 2 {
            answers.push((*number, answer));
        }
    }
    answers
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn both_servers_answer_the_same_requests_with_the_same_bytes() {
    let rust = RustServer::start();
    let from_rust = answers(&rust.rt, &rust.addr);
    let node = NodeServer::start(&[]);
    let from_node = answers(&rust.rt, &node.addr);
    assert_eq!(from_node, from_rust);
    assert_eq!(from_rust.len(), 6);
}

/// What an ordinary browser and an agent get of the page.
#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn both_servers_answer_the_same_html_and_markdown() {
    let rust = RustServer::start();
    let node = NodeServer::start(&[]);
    for (method, path, accept) in [
        ("GET", BASKET, "text/html"),
        ("GET", BASKET, "text/markdown"),
        ("GET", BASKET, "image/png"),
        ("GET", "/basket/", "text/html"),
        ("HEAD", BASKET, "text/html"),
        ("HEAD", BASKET, MEDIA_FRAME),
        ("POST", BASKET, "text/html"),
    ] {
        let ask = |addr: &str| {
            // One `Host` for both: the page's HTML may name it.
            let headers = vec![("host", "shop.test".into()), ("accept", accept.into())];
            let (status, headers, body) =
                rust.rt
                    .block_on(exchange(addr, method, path, headers, Vec::new()));
            let mut about: Vec<_> = headers
                .into_iter()
                .filter(|(k, _)| ["content-type", "vary", "allow"].contains(&k.as_str()))
                .collect();
            about.sort();
            (status, about, String::from_utf8(body).expect("UTF-8"))
        };
        assert_eq!(ask(&node.addr), ask(&rust.addr), "{method} {path} {accept}");
    }
}

// ---- against Node alone -------------------------------------------------------------------

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn an_answer_node_sent_that_is_lost_is_asked_for_again_and_nothing_is_done_twice() {
    let node = NodeServer::start(&[]);
    let mut t = Tab::new(&node.addr);
    t.open(BASKET);
    t.click(&["add-one"]);
    assert_eq!(t.sent.load(Ordering::Relaxed), 1);
    t.lose.store(true, Ordering::Relaxed);
    t.click(&["add-one"]);
    assert_eq!(t.sent.load(Ordering::Relaxed), 3, "sent again, once");
    assert_eq!(t.text(&["count"]), "Clicked 2 times");
    assert_eq!(t.tab.notice(), None);
    t.click(&["add-one"]);
    assert_eq!(t.text(&["count"]), "Clicked 3 times");
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_page_that_expired_in_node_is_loaded_again_once() {
    let node = NodeServer::start(&[("RWEB_IDLE_MS", "0")]);
    let mut t = Tab::new(&node.addr);
    t.open(BASKET);
    t.click(&["add-one"]);
    // Gone before the click came: the page starts over, and says so.
    assert_eq!(t.tab.notice(), Some(STARTED_AGAIN));
    assert_eq!(t.text(&["count"]), "Clicked 0 times");
    assert_eq!(t.tab.guest_phase(), Some(GuestPhase::Running));
    t.click(&["add-one"]);
    assert_eq!(t.tab.notice(), Some(NOT_LIVE));
    assert!(matches!(t.tab.guest_phase(), Some(GuestPhase::Stopped(_))));
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_full_table_in_node_lets_the_page_idle_for_the_longest_go() {
    let node = NodeServer::start(&[("RWEB_MAX_PAGES", "1")]);
    let (mut first, mut second) = (Tab::new(&node.addr), Tab::new(&node.addr));
    first.open(BASKET);
    first.click(&["add-one"]);
    second.open(BASKET);
    second.click(&["add-one"]);
    assert_eq!(second.text(&["count"]), "Clicked 1 times");
    first.click(&["add-one"]);
    assert_eq!(first.tab.notice(), Some(STARTED_AGAIN));
    assert_eq!(first.text(&["count"]), "Clicked 0 times");

    // No room for anyone: the load says so.
    let node = NodeServer::start(&[("RWEB_MAX_PAGES", "0")]);
    let mut none = Tab::new(&node.addr);
    none.open(BASKET);
    let state = format!("{:?}", none.tab.load_state());
    assert!(state.contains("503"), "{state}");
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_page_node_drives_keeps_a_note_in_the_browser_and_sends_it_elsewhere() {
    let node = NodeServer::start(&[]);
    let mut t = Tab::new(&node.addr);
    t.open("/note");
    // Its own first work: the store was asked once the page was open.
    assert_eq!(t.text(&["said"]), "Nothing kept yet.");
    t.types(&["note"], "Buy milk");
    let field = t.node(&["note"]);
    t.act(Action::Focus(field));
    t.act(Action::Blur);
    assert_eq!(t.text(&["said"]), "Kept in this browser.");
    let nav = t.tab.reload();
    t.drive(nav);
    assert_eq!(t.text(&["said"]), "Your note, as you left it.");
    let field = t.node(&["note"]);
    assert_eq!(t.tab.control_text(field).as_deref(), Some("Buy milk"));
    t.click(&["forget"]);
    assert_eq!(t.text(&["said"]), "Nothing kept.");
    t.click(&["to-basket"]);
    assert_eq!(t.text(&["count"]), "Clicked 0 times");
}
