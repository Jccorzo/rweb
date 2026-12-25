//! An interactive page that comes with no guest module, from a server that does not say it
//! drives it: the browser asks for nothing more and runs nothing. With a first frame, the page
//! is that frame, not interactive, and the notice line says why; with none, the error page says
//! it. A click does nothing, and loading the page again starts over.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

mod fixture;

use std::rc::Rc;

use rweb::guest::{PageArgs, PageError, first_frame};
use rweb::ui::{App, Div, Window, div, v_flex};
use rweb_browser::address::Address;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{FramePhase, GuestPhase, GuestStep};
use rweb_browser::tab::{BrowserTab, LoadState, PageOutput, PageView, Producer};
use rweb_browser::trouble::Trouble;
use rweb_protocol::CapabilityMask;
use rweb_runtime::tab::{NoGuest, TabError};
use support::*;

/// The page as its server drew it: a button.
fn drawn(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(v_flex().child(div().id("inc").child("As it was sent")))
}

#[test]
fn a_page_with_a_first_frame_and_nothing_to_run_it_shows_the_frame_not_interactive() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(
            &GuestSpec::page("/counter")
                .without_module()
                .without_input()
                .frame(&first_frame(drawn, Vec::new(), Vec::new()).unwrap())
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

    assert_eq!(tab.frame_phase(), Some(FramePhase::Inert));
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner,
            ..
        } => {
            assert!(root.text().contains("As it was sent"), "{}", root.text());
            let banner = banner.map(|b| b.to_string()).unwrap_or_default();
            assert!(banner.contains("not interactive"), "{banner}");
        }
        other => panic!("not the page's frame: {other:?}"),
    }
    let notice = tab.notice().unwrap_or_default().to_owned();
    assert!(notice.contains("does not respond to input"), "{notice}");
    assert_eq!(tab.producer(), Some(Producer::NoModule));
    // A click does nothing and waits for nothing; only the page was asked for.
    assert!(tab.click("inc").is_err());
    assert!(!tab.has_tasks());
    assert_eq!(server.requests.borrow().len(), 1);

    // The server now offers the page's module: loading it again starts over, and it runs.
    fixture::serve(&server, "/counter", "/counter", CapabilityMask::EMPTY);
    let nav = tab.reload().unwrap();
    fixture::drive(&mut tab, nav);
    assert_eq!(tab.guest_phase(), Some(GuestPhase::Running));
    assert!(tab.notice().is_none(), "{:?}", tab.notice());
}

#[test]
fn a_page_with_no_module_is_not_run_and_a_reload_starts_over() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(
            &GuestSpec::page("/counter")
                .without_module()
                .without_input()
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
        PageView::Error(e) => {
            assert_eq!(e, TabError::NoGuest(NoGuest::NotOffered));
            let says = Trouble::failed(tab.asked().unwrap(), &e);
            assert_eq!(
                says.spoken(),
                "This page cannot run here. app.test sent nothing that this browser can run."
            );
        }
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
    // Only the page was asked for, and nothing of it is held.
    let urls: Vec<String> = server
        .requests
        .borrow()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(urls, [format!("{ORIGIN}/counter")]);
    let memory = tab.runtime_tab().unwrap().borrow().memory();
    assert_eq!(memory.total(), 0, "{memory:?}");

    // The server now offers the page's module: loading it again starts over, and it runs.
    fixture::serve(&server, "/counter", "/counter", CapabilityMask::EMPTY);
    let nav = tab.reload().unwrap();
    fixture::drive(&mut tab, nav);
    assert_eq!(tab.guest_phase(), Some(GuestPhase::Running));
    assert!(tab.notice().is_none(), "{:?}", tab.notice());
    assert!(fixture::click(&mut tab, "inc").is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
}
