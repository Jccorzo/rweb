//! The archive's rows on their way to a client that reads templates and to one that does not
//! (`docs/VIEW.md`, section 20), from the page's one source, as the example's guest module and
//! driven by its server. One test body scrolls it for all four over loopback, and every step shows
//! the same page. What each was sent is taken down as it came, and is all that differs: uses of
//! templates for the one, every node of every row for the other.

// Only part of it is used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use rweb_example_orders::archive::{ARCHIVED, Archived, FIRST_ROWS};
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::{accept_level, asked_level};
use rweb_protocol::server_page::PAGE_PATH;
use rweb_runtime::guest::{
    CallFailed, CallOutput, Export, GuestEngine, GuestInstance, GuestModule, GuestPage, GuestState,
    InstanceLimits, StopReason, VerifiedModule,
};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::transport::{Body, FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_server::http::ServerConfig;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord};
use rweb_view::guest::section::{self, Description};
use rweb_view::guest::{Input, decode_input, decode_output, encode_input};
use rweb_view::{Action, Controls, Element, Limits, NodeId, Op, RowRange, decode, template, vocab};
use support::{
    On, Running, keyed, order_guest_in, orders_module, runtime, server_driven, server_with,
};

const ARCHIVE: &str = "/archive";

// ---- a client of a level, and what it was sent ------------------------------------------------

/// The batches a client was sent, as they came.
type Sent = Rc<RefCell<Vec<Vec<u8>>>>;

/// Takes down the batch in one output of a page.
fn take_down(sent: &Sent, output: &[u8]) {
    if let Some((_, batch)) = decode_output(output, 64).unwrap().batch {
        sent.borrow_mut().push(batch);
    }
}

/// What a guest runs in, for a host that reads the view vocabulary up to `level`: the same, but for
/// the level in its start record.
struct Levelled<T: ?Sized> {
    inner: Rc<T>,
    level: u32,
    sent: Sent,
}

impl GuestEngine for Levelled<dyn GuestEngine> {
    fn compile(
        &self,
        module: VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        let (compiled, level, sent) = (self.inner.compile(module), self.level, self.sent.clone());
        Box::pin(async move {
            let inner = compiled.await?;
            Ok(Rc::new(Levelled { inner, level, sent }) as Rc<dyn GuestModule>)
        })
    }
}

impl GuestModule for Levelled<dyn GuestModule> {
    fn instantiate(
        &self,
        limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        let (made, level, sent) = (
            self.inner.instantiate(limits),
            self.level,
            self.sent.clone(),
        );
        Box::pin(async move {
            let inner = made.await?;
            Ok(Rc::new(Levelled { inner, level, sent }) as Rc<dyn GuestInstance>)
        })
    }
}

impl GuestInstance for Levelled<dyn GuestInstance> {
    fn call(
        &self,
        export: Export,
        mut input: Vec<u8>,
    ) -> LocalFuture<Result<CallOutput, CallFailed>> {
        if export == Export::Start {
            let mut records = decode_input(&input).unwrap();
            let Some(Input::Start(start)) = records.first_mut() else {
                panic!("a guest starts with its start record")
            };
            assert_eq!(start.level.replace(self.level), Some(vocab::LEVEL));
            input = encode_input(&records);
        }
        let (answer, sent) = (self.inner.call(export, input), self.sent.clone());
        Box::pin(async move {
            let answer = answer.await;
            if let Ok(out) = &answer {
                take_down(&sent, &out.output);
            }
            answer
        })
    }
}

/// The network of a client that reads the view vocabulary up to `level`: the same, but for what it
/// says when it asks for a page.
struct Asks {
    inner: NativeFetcher,
    level: u32,
    sent: Sent,
}

impl Fetcher for Asks {
    fn fetch(&self, mut request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let events = request.url.ends_with(PAGE_PATH);
        for (name, value) in &mut request.headers {
            if name == "accept" {
                assert!(!events, "said once, with the page");
                assert_eq!(asked_level(Some(value)), Some(vocab::LEVEL));
                *value = accept_level(self.level);
            }
        }
        let (answer, sent) = (self.inner.fetch(request), self.sent.clone());
        Box::pin(async move {
            let mut answer = answer.await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = rweb_runtime::transport::next_chunk(&mut answer.body).await {
                bytes.extend(chunk?);
            }
            if events {
                let mut reader = AnswerReader::new(AnswerLimits::DEFAULT);
                reader.feed(&bytes).unwrap();
                while let Some(record) = reader.next_record().unwrap() {
                    if let AnswerRecord::Output(output) = record {
                        take_down(&sent, &output);
                    }
                }
            } else {
                let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
                let mut input = &bytes[..];
                while let Some(frame) = decoder.feed(&mut input).unwrap() {
                    if let Frame::FirstFrame(c) = frame {
                        let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize);
                        sent.borrow_mut().push(raw.unwrap());
                    }
                }
            }
            answer.body = Box::pin(Whole(Some(bytes))) as Body;
            Ok(answer)
        })
    }
}

/// A body that came whole.
struct Whole(Option<Vec<u8>>);

impl futures_core::Stream for Whole {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.take().map(Ok))
    }
}

// ---- the page --------------------------------------------------------------------------------

/// What a step showed: its name, the page's tree, its HTML, the node with the focus, and how often
/// the page's code was called by then.
type Steps = Vec<(&'static str, Vec<u8>, String, Option<NodeId>, u64)>;

/// The one test body: the archive as a user scrolls through it.
async fn scrolled(page: &GuestPage) -> Steps {
    let mut steps = Vec::new();
    let mut step = |name, rows: std::ops::Range<u32>| {
        assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
        let tree = page.tree();
        let held: Vec<u32> = tree
            .walk()
            .filter_map(|(_, n, _)| n.props().row_index())
            .collect();
        assert_eq!(held, rows.clone().collect::<Vec<_>>(), "{name}");
        // Each says what its order is, also one that is drawn at a place another had.
        let html = rweb_view::html::tree(&tree);
        for order in rows.map(Archived::at) {
            assert!(html.contains(&format!(">Order #{}</a>", order.number)));
            assert!(html.contains(&order.customer));
        }
        let focus = page.driver().focus().node();
        steps.push((name, tree.snapshot(), html, focus, page.calls()));
    };
    step("as it starts", 0..FIRST_ROWS);

    let list = keyed(&page.tree(), "orders");
    let link = keyed(&page.tree(), &format!("order-{}", ARCHIVED - 25));
    page.driver().act(Action::Focus(link)).unwrap();
    step("a link in a row has the focus", 0..FIRST_ROWS);

    let scroll = async |first, last| {
        assert!(page.driver().viewport(list, RowRange { first, last }));
        page.settle().await;
    };
    scroll(0, 59).await;
    step("ten rows more", 0..60);
    scroll(20, 79).await;
    step("and twenty, the first ones gone", 20..80);
    assert_eq!(page.driver().focus().node(), Some(link));
    scroll(6_000, 6_059).await;
    step("far down", 6_000..6_060);
    assert_eq!(page.driver().focus().node(), None);
    scroll(5_990, 6_049).await;
    step("a little up", 5_990..6_050);
    scroll(6_049, 6_049).await;
    step("one row", 6_049..6_050);
    scroll(ARCHIVED - 10, ARCHIVED - 1).await;
    step("the last ones", ARCHIVED - 10..ARCHIVED);
    scroll(0, FIRST_ROWS - 1).await;
    step("the first ones again", 0..FIRST_ROWS);
    steps
}

/// The archive, run `on`, scrolled by a client that reads the view vocabulary up to `level`: what
/// it showed, and what it was sent.
async fn seen(on: On, level: u32) -> (Steps, Vec<Vec<u8>>) {
    seen_after(on, level, |_| {}).await
}

/// The same, once `first` was done with the page's first frame.
async fn seen_after(on: On, level: u32, first: impl Fn(&GuestPage)) -> (Steps, Vec<Vec<u8>>) {
    let running = Running::start(server_with(on.config(ServerConfig::default()))).await;
    let origin = running.origin();
    let sent = Sent::default();
    let page = match on {
        On::Guest => {
            let inner = Rc::new(rweb_guest::WasmtimeEngine::with_time_held().unwrap());
            let engine: Rc<Levelled<dyn GuestEngine>> = Rc::new(Levelled {
                inner,
                level,
                sent: sent.clone(),
            });
            let rt = runtime(Rc::new(NativeFetcher::default()));
            order_guest_in(&rt, engine, &origin, ARCHIVE, 0).await
        }
        On::Server => {
            let rt = runtime(Rc::new(Asks {
                inner: NativeFetcher::default(),
                level,
                sent: sent.clone(),
            }))
            .with_guest_engine(Rc::new(support::Untouched));
            server_driven(&rt, &origin, ARCHIVE, 0).await.0
        }
    };
    first(&page);
    let steps = scrolled(&page).await;
    (steps, sent.take())
}

/// How many templates the batch `bytes` declares, how many uses it makes, and how many rows it
/// holds node by node.
fn counts(bytes: &[u8]) -> (usize, usize, usize) {
    let ops = decode(bytes, &Limits::DEFAULT).unwrap();
    let count = |f: fn(&Op) -> bool| ops.iter().filter(|op| f(op)).count();
    (
        count(|op| matches!(op, Op::Template { .. })),
        count(|op| matches!(op, Op::UseTemplate(_))),
        count(|op| matches!(op, Op::Create { element, .. } if *element == Element::Row.tag())),
    )
}

#[tokio::test]
async fn the_archive_is_the_same_page_to_a_client_that_reads_templates_and_to_one_that_does_not() {
    // The oldest client the module says it runs in is one that knows no templates.
    let module = orders_module();
    let payload = section::find(&module).unwrap().unwrap();
    let needed = Description::decode(payload).unwrap().level.unwrap();
    assert!(needed < template::LEVEL, "{needed}");
    let (plain_steps, plain) = seen(On::Guest, needed).await;
    let (steps, short) = seen(On::Guest, template::LEVEL).await;
    assert_eq!(steps, plain_steps);
    for (level, as_guest) in [(needed, &plain), (template::LEVEL, &short)] {
        let (steps, sent) = seen(On::Server, level).await;
        assert_eq!(steps, plain_steps, "driven by its server at level {level}");
        assert!(sent == *as_guest, "at level {level} the bytes differ");
    }

    // One batch at the start and one each time it was scrolled, with the rows that were not there.
    let rows = [50, 10, 20, 60, 10, 0, 10, 50];
    let sent = |batches: &[Vec<u8>]| batches.iter().map(|b| counts(b)).collect::<Vec<_>>();
    assert_eq!(sent(&plain), rows.map(|n| (0, 0, n)));
    // An order some of which came back says so in a paragraph more, so there are two kinds of rows,
    // and the first batch has all the templates it takes.
    let mut as_uses = rows.map(|n| (0, n, 0));
    as_uses[0].0 = 2;
    assert_eq!(sent(&short), as_uses);
    for (short, plain) in short.iter().zip(&plain) {
        assert!(short.len() <= plain.len());
    }
}

#[tokio::test]
async fn a_page_that_takes_over_a_frame_shown_before_it_ran_scrolls_as_any_other() {
    for on in [On::Guest, On::Server] {
        let usual = seen(on, template::LEVEL).await;
        // What the user did on that frame is carried over to the page's own.
        let taken_over = seen_after(on, template::LEVEL, |page| {
            assert!(page.driver().carry_over(Controls::waiting()));
        })
        .await;
        assert_eq!(taken_over.0, usual.0, "{on:?}");
        assert!(taken_over.1 == usual.1, "{on:?}: the bytes differ");
    }
}
