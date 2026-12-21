//! A runtime that never interprets a page's code ([`Runtime::without_interpreter`]): a page
//! that announces its guest module is held for the embedder's guest with the code its stream
//! carries dropped unread (never decompressed, cached, completed from the symbol endpoint or
//! compiled); a page with no module, a module without its input, or a module with no engine to
//! run it fails with the reason, and nothing of its code is fetched or held, in memory or on
//! disk.

mod support;

use std::rc::Rc;

use rweb_protocol::frame::{Compressed, FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::payload::{GuestBytes, GuestInput, GuestModule};
use rweb_protocol::{Frame, FrameEncoder};
use rweb_runtime::guest::{GuestEngine, ModuleHash, StopReason, VerifiedModule};
use rweb_runtime::tab::{NoGuest, TabError, TabState};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::tree::TreeTab;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const PAGES: &str = "\
use rweb::prelude::*;
// item
pub fn about(name: String) -> Document {
    Document::new().title(name)
}
// item
pub fn helper() -> u32 {
    7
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

/// A runtime without an interpreter, with a guest engine when `engine`.
fn runtime(server: &Server, engine: bool) -> Runtime {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .without_interpreter();
    assert!(!rt.interprets());
    if engine {
        rt.with_guest_engine(Rc::new(NoEngine))
    } else {
        rt
    }
}

/// The page's stream, its frames decoded; with `cached`, the second item is left out of the
/// bundle (the client is believed to hold it), so an interpreting client would fetch it.
fn page_frames(cached: bool) -> Vec<Frame> {
    let helper = hash_of(&items_of(PAGES)[1]);
    let held = [helper];
    let spec = PageSpec::page("/about/{name}", ("pages", "about"), &[("pages", PAGES)])
        .props(postcard::to_allocvec(&"Ada".to_owned()).unwrap());
    let spec = if cached { spec.cached(&held) } else { spec };
    let bytes = spec.encode().all();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &bytes[..];
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    frames
}

/// A guest page's stream: the announcement, the page's frames (their code bundle replaced by
/// bytes that are not zstd at all when `garbage_code`), the input unless `!input`, the props.
fn guest_stream(garbage_code: bool, input: bool) -> Vec<u8> {
    let module = b"module".to_vec();
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    enc.push(&Frame::GuestModule(GuestModule {
        module: ModuleHash::of(&module).0,
        size: module.len() as u32,
        contract: rweb_view::guest::CONTRACT,
        level: rweb_view::vocab::LEVEL,
        bytes: GuestBytes::Address,
    }))
    .unwrap();
    let mut frames = page_frames(true);
    let props = frames.pop().expect("the props");
    for f in frames {
        let f = match f {
            Frame::CodeBundle(c) if garbage_code => Frame::CodeBundle(Compressed {
                uncompressed_len: c.uncompressed_len,
                bytes: vec![0xAB; c.bytes.len()],
            }),
            f => f,
        };
        enc.push(&f).unwrap();
    }
    if input {
        enc.push(&Frame::GuestInput(GuestInput {
            input: b"input".to_vec(),
        }))
        .unwrap();
    }
    enc.push(&props).unwrap();
    let mut bytes = enc.take_bytes();
    bytes.extend(enc.finish().unwrap());
    bytes
}

/// A plain page's stream: no module, code to interpret (part of it left out of the bundle).
fn plain_stream() -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    for f in page_frames(true) {
        enc.push(&f).unwrap();
    }
    let mut bytes = enc.take_bytes();
    bytes.extend(enc.finish().unwrap());
    bytes
}

/// Loads `/about/ada`, answered with `stream`, in a new tab of `rt`.
fn load(server: &Server, rt: &Runtime, stream: Vec<u8>) -> TreeTab {
    server.answer("/about/ada", Answer::frames(&stream));
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/about/ada"));
    t
}

/// Nothing of the page's code is held: no compiled page, no module source, no cache item.
fn holds_no_code(t: &TreeTab) {
    let tab = t.handle().borrow();
    let memory = tab.memory();
    assert_eq!((memory.code, memory.cache), (0, 0), "{memory:?}");
    assert_eq!(tab.cache().borrow().len(), 0);
}

#[test]
fn a_page_with_a_module_is_held_and_its_code_is_dropped_unread() {
    let server = Server::default();
    let rt = runtime(&server, true);
    // The code bundle is not even zstd: a runtime that read it would fail the page.
    let t = load(&server, &rt, guest_stream(true, true));
    {
        let tab = t.handle().borrow();
        let TabState::Held { held, .. } = tab.state() else {
            panic!("not held: {:?}", tab.state())
        };
        assert_eq!(held.input, b"input");
    }
    holds_no_code(&t);
    // One request, the page's: the item the bundle left out is never fetched.
    assert_eq!(server.requests.borrow().len(), 1);
}

fn failed_with(t: &TreeTab) -> NoGuest {
    match t.handle().borrow().state() {
        TabState::Failed {
            error: TabError::NoGuest(why),
            ..
        } => *why,
        other => panic!("not a page that cannot run: {other:?}"),
    }
}

#[test]
fn a_page_with_no_module_fails_as_not_offered_and_fetches_none_of_its_code() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(&server, &rt, plain_stream());
    assert_eq!(failed_with(&t), NoGuest::NotOffered);
    assert_eq!(t.handle().state_name(), "failed");
    holds_no_code(&t);
    assert_eq!(server.requests.borrow().len(), 1, "no symbol request");
    let text = TabError::NoGuest(NoGuest::NotOffered).to_string();
    assert!(text.contains("offered no module"), "{text}");
}

#[test]
fn a_module_without_its_input_fails_as_no_input() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(&server, &rt, guest_stream(false, false));
    assert_eq!(failed_with(&t), NoGuest::NoInput);
    holds_no_code(&t);
}

#[test]
fn a_module_with_no_engine_to_run_it_fails_as_no_engine() {
    let server = Server::default();
    let rt = runtime(&server, false);
    let t = load(&server, &rt, guest_stream(false, true));
    assert_eq!(failed_with(&t), NoGuest::NoEngine);
    holds_no_code(&t);
    assert_eq!(server.requests.borrow().len(), 1);
}

#[test]
fn an_interpreting_runtime_still_runs_the_plain_page() {
    // The same stream to a runtime that interprets: the page runs, its left-out item fetched.
    let server = Server::default();
    let helper = &items_of(PAGES)[1];
    server.answer(
        &rweb_protocol::http::symbol_path(&hash_of(helper)),
        Answer::full(200, "text/plain", helper.as_bytes()),
    );
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    assert!(rt.interprets());
    let t = load(&server, &rt, plain_stream());
    assert_eq!(t.handle().state_name(), "ready");
}

#[test]
fn a_cache_directory_keeps_no_symbol_cache_either_way_round() {
    for before in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "rweb-no-interpreter-{}-{before}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let server = Server::default();
        let rt = Runtime::new(
            Rc::new(server.clone()),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        );
        // The cache directory given before or after the interpreter is turned off.
        let rt = if before {
            rt.with_cache_dir(&dir).without_interpreter()
        } else {
            rt.without_interpreter().with_cache_dir(&dir)
        }
        .with_guest_engine(Rc::new(NoEngine));
        let t = load(&server, &rt, guest_stream(false, true));
        holds_no_code(&t);
        assert!(matches!(
            rt.cache_persistence(ORIGIN),
            None | Some(rweb_runtime::CachePersistence::Memory)
        ));
        // Only the module store's directory, if any: no symbol cache partition.
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            entries.iter().all(|e| e == "modules"),
            "{before}: {entries:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
