//! An interactive page that comes with no guest module (its stream carries only code to
//! interpret, as an older server's did): the browser runs none of it, asks for no code item,
//! holds none, shows the error page with why, does nothing on a click, and loading the page
//! again starts over.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

mod fixture;

use std::rc::Rc;

use rweb_browser::address::Address;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{GuestPhase, GuestStep};
use rweb_browser::tab::{BrowserTab, LoadState, PageView, Producer};
use rweb_protocol::CapabilityMask;
use support::*;

/// The counter's source, as a page an interpreting browser would run.
const COUNTER: &str = r#"use rweb::prelude::*;
pub fn page() -> impl IntoElement {
    let n = signal(0);
    div().id("root").child(div().id("inc").child("Add one").on_click(move |_| n.update(|v| *v += 1)))
}"#;

#[test]
fn a_page_with_only_code_to_interpret_is_not_run_and_a_reload_starts_over() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(
            &PageSpec::page("/counter", ("m", "page"), &[("m", COUNTER)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let runtime = fixture::runtime(&server, Rc::new(BrowserEmbedder::new()));
    let mut tab = BrowserTab::new(runtime);
    let nav = tab.open(Address {
        origin: ORIGIN.into(),
        path: "/counter".into(),
    });
    fixture::drive(&mut tab, nav);

    // Not run: the error page says why, in plain words, and so does the notice line.
    let (step, reason) = tab.guest_failure().expect("a failure");
    assert_eq!(step, GuestStep::Offer);
    assert!(reason.contains("no module"), "{reason}");
    assert_eq!(tab.state_word(), "failed");
    assert_eq!(tab.producer(), Some(Producer::NoModule));
    let state = tab.load_state();
    assert!(
        matches!(
            state,
            LoadState::Failed {
                last_good: false,
                ..
            }
        ),
        "{state:?}"
    );
    match tab.render() {
        PageView::Error(e) => assert!(e.to_string().contains("cannot run here"), "{e}"),
        other => panic!("not the error page: {other:?}"),
    }
    assert!(
        tab.notice().is_some_and(|n| n.contains("cannot run here")),
        "{:?}",
        tab.notice()
    );
    // A click does nothing and waits for nothing.
    assert!(tab.click("inc").is_err());
    assert!(!tab.has_tasks());
    // Only the page was asked for: no code item, no module; and no code is held.
    let urls: Vec<String> = server
        .requests
        .borrow()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(urls, [format!("{ORIGIN}/counter")]);
    let memory = tab.runtime_tab().unwrap().handle().borrow().memory();
    assert_eq!(memory.code + memory.cache, 0, "{memory:?}");

    // The server now offers the page's module: loading it again starts over, and it runs.
    fixture::serve(&server, "/counter", "/counter", CapabilityMask::EMPTY);
    let nav = tab.reload().unwrap();
    fixture::drive(&mut tab, nav);
    assert_eq!(tab.guest_phase(), Some(GuestPhase::Running));
    assert!(tab.notice().is_none(), "{:?}", tab.notice());
    assert!(fixture::click(&mut tab, "inc").is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
}
