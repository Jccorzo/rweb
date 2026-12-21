//! The server's first frame of a guest page, as the runtime tab passes it on: kept for an
//! embedder that runs guests (with the page's id, which the held page keeps), resolved for
//! the navigation that brought it only, and left alone by a tab that runs no guests.

mod support;

use std::rc::Rc;

use rweb_protocol::frame::{Compressed, FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::payload::{GuestBytes, GuestInput, GuestModule};
use rweb_protocol::{Frame, FrameEncoder};
use rweb_runtime::guest::{GuestEngine, StopReason, VerifiedModule};
use rweb_runtime::tab::TabState;
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::tree::TreeTab;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const PAGES: &str = "\
use rweb::prelude::*;
pub fn about(name: String) -> Document {
    Document::new().title(name)
}";

/// An engine that is never asked for anything: the runtime tab only holds pages for it.
struct NoEngine;

impl GuestEngine for NoEngine {
    fn compile(
        &self,
        _: VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn rweb_runtime::guest::GuestModule>, StopReason>> {
        unreachable!("the tab never compiles a module")
    }
}

fn runtime(server: &Server, guests: bool) -> Runtime {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    if guests {
        rt.with_guest_engine(Rc::new(NoEngine))
    } else {
        rt
    }
}

/// The frame bytes the server sends: some snapshot batch (the tab does not read them).
const FRAME: &[u8] = b"a view snapshot";

/// A guest page's stream: the announcement, header and code; then the first frame (when
/// `frame`), the module's input and the props, as a separate chunk.
fn guest_stream(frame: bool) -> (Vec<u8>, Vec<u8>) {
    let page = PageSpec::page("/about/{name}", ("pages", "about"), &[("pages", PAGES)])
        .props(postcard::to_allocvec(&"Ada".to_owned()).unwrap())
        .encode();
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    enc.push(&Frame::GuestModule(GuestModule {
        module: [7; 32],
        size: 8,
        contract: rweb_view::guest::CONTRACT,
        level: rweb_view::vocab::LEVEL,
        bytes: GuestBytes::Address,
    }))
    .unwrap();
    // The page's own header and code, through this stream's encoder.
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let (mut bytes, mut frames) = ([&page.head[..], &page.code[..]].concat(), Vec::new());
    let mut input = &bytes[..];
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    for f in &frames {
        enc.push(f).unwrap();
    }
    bytes = enc.take_bytes();
    let head = bytes;
    if frame {
        enc.push(&Frame::FirstFrame(Compressed {
            uncompressed_len: FRAME.len() as u32,
            bytes: zstd::encode_all(FRAME, 3).unwrap(),
        }))
        .unwrap();
    }
    enc.push(&Frame::GuestInput(GuestInput {
        input: b"input".to_vec(),
    }))
    .unwrap();
    let mut rest = enc.take_bytes();
    rest.extend_from_slice(&page.props);
    (head, rest)
}

fn held(t: &TreeTab) -> Option<(rweb_runtime::PageId, Option<rweb_runtime::tab::FirstFrame>)> {
    match t.handle().borrow().state() {
        TabState::Held { page, held, .. } => Some((*page, held.frame.clone())),
        _ => None,
    }
}

#[test]
fn the_first_frame_is_kept_for_the_guest_with_the_id_the_held_page_keeps() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/about/ada", answer);
    let rt = runtime(&server, true);
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    let h = t.handle().clone();
    let mut nav = Box::pin(t.handle().navigate("/about/ada"));
    let h2 = h.clone();
    let mut frame = Box::pin(async move { h2.first_frame().await });
    assert!(poll_once(&mut nav).is_none());
    assert!(poll_once(&mut frame).is_none());

    let (head, rest) = guest_stream(true);
    pipe.push(&head);
    assert!(poll_once(&mut nav).is_none());
    // Announced, no frame yet: it waits.
    assert!(h.borrow().announced_module().is_some());
    assert!(poll_once(&mut frame).is_none());
    assert!(h.borrow().first_frame().is_none());

    pipe.push(&rest);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    let shown = poll_once(&mut frame).unwrap().expect("the frame");
    assert_eq!(&*shown.bytes, FRAME);
    let (page, kept) = held(&t).expect("held for the guest");
    assert_eq!(page, shown.page, "the frame and the page are one");
    assert_eq!(kept, Some(shown.clone()));
    // Asked again once held: the held page's frame.
    assert_eq!(run(h.first_frame()), Some(shown));
}

#[test]
fn a_held_page_without_a_frame_resolves_none() {
    let server = Server::default();
    let (head, rest) = guest_stream(false);
    let mut all = head;
    all.extend_from_slice(&rest);
    server.answer("/about/ada", Answer::frames(&all));
    let rt = runtime(&server, true);
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/about/ada"));
    assert_eq!(held(&t).map(|(_, f)| f), Some(None));
    assert_eq!(run(t.handle().first_frame()), None);
}

#[test]
fn an_overtaken_navigation_s_frame_resolves_none_and_never_a_newer_one_s() {
    let server = Server::default();
    let (slow, slow_pipe) = Answer::fed();
    let (fast, fast_pipe) = Answer::fed();
    server.answer("/about/ada", slow);
    server.answer("/about/bo", fast);
    let rt = runtime(&server, true);
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    let h = t.handle().clone();
    let (h1, h2) = (h.clone(), h.clone());
    let mut first = Box::pin(async move { h1.navigate("/about/ada").await });
    assert!(poll_once(&mut first).is_none());
    let mut first_frame = Box::pin(async move { h2.first_frame().await });
    assert!(poll_once(&mut first_frame).is_none());
    let (head, rest) = guest_stream(true);
    slow_pipe.push(&head);
    assert!(poll_once(&mut first).is_none());

    // A newer navigation, whose frame arrives: the first one's watcher is not about it.
    let h3 = h.clone();
    let mut second = Box::pin(async move { h3.navigate("/about/bo").await });
    assert!(poll_once(&mut second).is_none());
    fast_pipe.push(&head);
    assert!(poll_once(&mut second).is_none());
    assert_eq!(poll_once(&mut first_frame), Some(None));
    fast_pipe.push(&rest);
    fast_pipe.close();
    assert!(poll_once(&mut second).is_some());
    let newer = held(&t)
        .and_then(|(_, f)| f)
        .expect("the newer page's frame");

    // The older stream ends late: its frame lands nowhere.
    slow_pipe.push(&rest);
    slow_pipe.close();
    assert!(poll_once(&mut first).is_some());
    assert_eq!(held(&t).and_then(|(_, f)| f), Some(newer));
}

#[test]
fn a_tab_that_runs_no_guests_ignores_the_frame_and_loads_as_before() {
    let server = Server::default();
    let (head, rest) = guest_stream(true);
    let mut all = head;
    all.extend_from_slice(&rest);
    server.answer("/about/ada", Answer::frames(&all));
    let rt = runtime(&server, false);
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/about/ada"));
    assert_eq!(t.handle().state_name(), "ready");
    assert!(t.handle().borrow().first_frame().is_none());
    assert_eq!(run(t.handle().first_frame()), None);
}
