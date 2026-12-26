//! What the window draws for interactive pages, from the tree their guests' view batches
//! build: every style, ids, labels and handlers, a click's change, a refused batch and a first
//! frame past a bound, written down node by node. The pages are `tests/fixture-guest`'s.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

mod fixture;

use std::rc::Rc;

use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::page::{BoxStyle, Draw, Flow, Justify, PageFrame, draw};
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, PageView};
use rweb_protocol::{Capability, CapabilityMask};
use rweb_view::{NodeId, Tree};
use support::*;

fn style_line(s: &BoxStyle) -> String {
    let mut out = Vec::new();
    match s.flow {
        Flow::Block => {}
        Flow::Row => out.push("flow=row".to_owned()),
        Flow::Column => out.push("flow=column".to_owned()),
    }
    if s.padding != [0.0; 4] {
        let [t, r, b, l] = s.padding;
        out.push(format!("pad={t},{r},{b},{l}"));
    }
    if s.gap > 0.0 {
        out.push(format!("gap={}", s.gap));
    }
    for (on, name) in [
        (s.grow, "grow"),
        (s.full_width, "full_w"),
        (s.full_height, "full_h"),
        (s.center_items, "center"),
    ] {
        if on {
            out.push(name.to_owned());
        }
    }
    match s.justify {
        Some(Justify::Between) => out.push("justify=between".into()),
        Some(Justify::Center) => out.push("justify=center".into()),
        None => {}
    }
    if let Some(t) = s.text_px {
        out.push(format!("text={t}"));
    }
    if s.bold {
        out.push("bold".into());
    }
    if s.border_width > 0.0 {
        out.push(format!("border={}", s.border_width));
    }
    if s.radius > 0.0 {
        out.push(format!("radius={}", s.radius));
    }
    if s.pointer {
        out.push("pointer".into());
    }
    for (c, name) in [
        (s.background, "bg"),
        (s.text_color, "fg"),
        (s.border_color, "bc"),
    ] {
        if let Some(c) = c {
            out.push(format!("{name}=#{c:08x}"));
        }
    }
    out.join(" ")
}

fn dump(tree: &Tree, id: NodeId, depth: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    let Some(n) = tree.get(id) else { return };
    match draw(n) {
        Draw::Text(t) => out.push(format!("{pad}text {t:?}")),
        Draw::Children => {
            out.push(format!("{pad}children"));
        }
        Draw::Box(style) => {
            let p = n.props();
            out.push(format!(
                "{pad}box key={} label={} click={} [{}]",
                p.key().unwrap_or("-"),
                p.label().unwrap_or("-"),
                p.clickable() == Some(true),
                style_line(&style)
            ));
        }
        // The fixture's pages here have no controls.
        control => out.push(format!("{pad}{control:?}")),
    }
    for &c in n.children() {
        dump(tree, c, depth + 1, out);
    }
}

fn lines(frame: &PageFrame) -> String {
    let mut out = Vec::new();
    if let Some(root) = frame.tree().root() {
        dump(frame.tree(), root, 0, &mut out);
    }
    out.join("\n")
}

fn frame(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner: None,
            ..
        } => lines(&root),
        other => panic!("not a clean element page: {other:?}"),
    }
}

/// Opens the fixture's page of route `route` at `path` in a new tab and runs it until its
/// guest has drawn.
fn open(server: &Server, path: &str, route: &str, caps: CapabilityMask) -> BrowserTab {
    fixture::serve(server, path, route, caps);
    let mut tab = BrowserTab::new(fixture::runtime(server, Rc::new(BrowserEmbedder::new())));
    let nav = tab.open(rweb_browser::address::Address {
        origin: ORIGIN.into(),
        path: path.into(),
    });
    fixture::drive(&mut tab, nav);
    tab
}

#[test]
fn a_counter_draws_its_boxes_and_a_click_changes_its_text() {
    let server = Server::default();
    let mut t = open(&server, "/counter", "/counter", CapabilityMask::EMPTY);
    let before = "\
box key=root label=- click=false [flow=column gap=8]
  box key=n label=- click=false []
    text \"0\"
  box key=note label=- click=false []
    text \"idle\"
  box key=inc label=Add one click=true [pointer]
    text \"+1\"";
    assert_eq!(frame(&mut t), before);
    assert!(fixture::click(&mut t, "inc").is_none());
    assert_eq!(frame(&mut t), before.replace("\"0\"", "\"1\""));
    assert!(matches!(t.load_state(), LoadState::Ready { .. }));
}

#[test]
fn every_style_is_drawn() {
    let server = Server::default();
    let mut t = open(&server, "/styled", "/styled", CapabilityMask::EMPTY);
    // A handler makes the box without an id clickable too.
    assert_eq!(
        frame(&mut t),
        "\
box key=root label=- click=false [flow=column pad=16,16,16,16 gap=16 full_w full_h]
  box key=bar label=- click=false [flow=row pad=4,8,4,8 gap=4 center justify=between border=1 radius=6]
    box key=- label=- click=false [text=18 bold]
      text \"Title\"
    box key=- label=- click=false [text=14]
      text \"sub\"
  box key=- label=- click=false [flow=column gap=8 grow full_w center justify=center]
    box key=- label=- click=false [pad=4,4,4,4 text=20]
      text \"big\"
    box key=- label=- click=false [flow=row pad=8,8,8,8 full_h]
      text \"row\"
    box key=- label=- click=false [flow=column]
      text \"col\"
  box key=- label=- click=true [pointer]
    text \"no id\"
  box key=empty label=- click=false []
  box key=- label=- click=false [flow=column pad=16,8,16,8 gap=8 full_w full_h center justify=between text=20 bold radius=6]"
    );
}

#[test]
fn labels_follow_state_and_text_is_never_markup() {
    let server = Server::default();
    let mut t = open(
        &server,
        "/labels",
        "/labels",
        CapabilityMask::EMPTY.with(Capability::Navigator),
    );
    assert_eq!(
        frame(&mut t),
        "\
box key=root label=- click=false []
  box key=status label=idle click=false []
    text \"idle\"
  box key=go label=- click=true []
    text \"<b>go</b>\""
    );
}

#[test]
fn a_refused_batch_keeps_the_last_good_frame_with_a_banner() {
    let server = Server::default();
    let mut t = open(&server, "/grow", "/grow", CapabilityMask::EMPTY);
    t.set_view_limits(rweb_view::Limits {
        max_text_bytes: 3,
        ..rweb_view::Limits::DEFAULT
    });
    let good = frame(&mut t);
    assert!(good.contains("text \"1\""), "{good}");
    assert!(fixture::click(&mut t, "inc").is_none());
    for _ in 0..2 {
        // The patch is refused and the guest stops: what shows does not change.
        match t.render() {
            PageView::Page {
                output: PageOutput::Element(root),
                banner: Some(banner),
                ..
            } => {
                assert_eq!(lines(&root), good);
                assert!(banner.to_string().contains("cannot be drawn"), "{banner}");
                // The browser says so in its own words.
                let strip = t.strip(Some(&banner)).expect("a row below the header");
                assert!(strip.says.contains("does not respond"), "{strip:?}");
                // It came all the same.
                assert_eq!(t.label().map(|label| label.says()), Some("dev http"));
            }
            other => panic!("not the last good frame with a banner: {other:?}"),
        }
        assert!(matches!(
            t.load_state(),
            LoadState::Failed {
                last_good: true,
                ..
            }
        ));
    }
    // Also while the notice line has something else to say.
    let PageView::Page { banner, .. } = t.render() else {
        panic!("the frame is gone");
    };
    t.set_notice("The site was updated; the page was loaded again.".into());
    assert!(t.strip(banner.as_ref()).is_some());
    // A stopped guest takes no more clicks.
    let e = t.click("inc").unwrap_err();
    assert!(e.message.contains("stopped"), "{e}");
}

#[test]
fn a_page_past_a_bound_on_its_first_frame_shows_the_error_page() {
    let server = Server::default();
    let mut t = open(&server, "/deep", "/deep", CapabilityMask::EMPTY);
    // The guest's view refuses the frame, so it never starts: with no frame drawn, the error
    // page says so.
    match t.render() {
        PageView::Error(e) => {
            assert!(e.to_string().contains("could not be started"), "{e}");
        }
        other => panic!("not the error page: {other:?}"),
    }
    assert!(matches!(
        t.load_state(),
        LoadState::Failed {
            last_good: false,
            ..
        }
    ));
    let e = t.click("anything").unwrap_err();
    assert!(e.message.contains("has not rendered"), "{e}");
}
