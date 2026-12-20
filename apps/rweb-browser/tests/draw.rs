//! What the window draws for interactive pages, from the tree their view batches build: every
//! style, ids, labels and handlers, a hostile style call, a click's change, written down node
//! by node.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

use std::rc::Rc;

use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::page::{BoxStyle, Draw, Flow, Justify, PageFrame, draw};
use rweb_browser::tab::{BrowserTab, LoadState, PageView};
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::tab::PageOutput;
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

fn tab(server: &Server) -> BrowserTab {
    let runtime = Rc::new(rweb_browser::runtime(
        Rc::new(server.clone()),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    ));
    BrowserTab::new(runtime)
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

fn open(
    server: &Server,
    path: &'static str,
    source: &'static str,
    caps: CapabilityMask,
) -> BrowserTab {
    let modules: &'static [(&'static str, &'static str)] = Box::leak(Box::new([("m", source)]));
    server.answer(
        path,
        Answer::frames(
            &PageSpec::page(path, ("m", "f"), modules)
                .caps(caps)
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let mut tab = tab(server);
    let nav = tab.open(rweb_browser::address::Address {
        origin: ORIGIN.into(),
        path: path.into(),
    });
    let result = run(nav.future);
    assert!(tab.finished(nav.generation, result).taken());
    tab
}

const COUNTER: &str = "\
pub struct Count { pub n: u32, pub note: String }
// item
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0, note: \"idle\".to_string() });
    let s = state.read(cx);
    let inc = state.clone();
    v_flex()
        .id(\"root\")
        .gap_2()
        .child(div().id(\"n\").child(format!(\"{}\", s.n)))
        .child(div().id(\"note\").child(s.note.clone()))
        .child(div().id(\"inc\").aria_label(\"Add one\").cursor_pointer().child(\"+1\").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| { v.n += 1; cx.notify(); });
        }))
}";

const STYLED: &str = "\
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    v_flex()
        .id(\"root\")
        .size_full()
        .p_4()
        .gap_4()
        .bg(\"#ffffff\")
        .child(h_flex().id(\"bar\").gap_1().px_2().py_1().justify_between().border_1().border_color(\"#abc\").rounded_md()
            .child(div().font_bold().text_lg().child(\"Title\"))
            .child(div().text_sm().text_color(\"#11223344\").child(\"sub\")))
        .child(div().flex().flex_col().gap_2().flex_1().w_full().items_center().justify_center()
            .child(div().p_1().text_xl().text_color(3355443).child(\"big\"))
            .child(div().h_full().flex_row().p_2().bg(\"red;position:fixed\").child(\"hostile\"))
            .child(div().flex_col().flex().bg(\"#f00\").bg(\"#zzz\").child(\"col\")))
        .child(div().cursor_pointer().child(\"no id\").on_click(|_, _, _| {}))
        .child(div().id(\"empty\"))
        .child(h_flex().gap_2().p_4().px_2().bg(\"#FF0000\").text_color(3355443).border_color(\"#abc\")
            .flex().flex_col().text_xl().font_bold().rounded_md().justify_between().size_full())
}";

const CAPS: &str = "\
pub struct Status { pub text: String }
// item
pub fn f(c: Navigator, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"status\", cx, |_, _| Status { text: \"idle\".to_string() });
    div().id(\"root\")
        .child(div().id(\"status\").aria_label(state.read(cx).text.clone()).child(state.read(cx).text.clone()))
        .child(div().id(\"go\").child(\"<b>go</b>\").on_click(move |_, _, cx| {
            let _ = c.go(\"/x\");
        }))
}";

#[test]
fn a_counter_draws_its_boxes_and_a_click_changes_its_text() {
    let server = Server::default();
    let mut t = open(&server, "/counter", COUNTER, CapabilityMask::EMPTY);
    let before = "\
box key=root label=- click=false [flow=column gap=8]
  box key=n label=- click=false []
    text \"0\"
  box key=note label=- click=false []
    text \"idle\"
  box key=inc label=Add one click=true [pointer]
    text \"+1\"";
    assert_eq!(frame(&mut t), before);
    let tasks = t.click("inc").unwrap();
    assert!(run(tasks.future).is_ok());
    assert_eq!(frame(&mut t), before.replace("\"0\"", "\"1\""));
    assert!(matches!(t.load_state(), LoadState::Ready { .. }));
}

#[test]
fn every_style_is_drawn_and_a_hostile_call_is_left_out() {
    let server = Server::default();
    let mut t = open(&server, "/styled", STYLED, CapabilityMask::EMPTY);
    // A handler makes the box without an id clickable too.
    assert_eq!(
        frame(&mut t),
        "\
box key=root label=- click=false [flow=column pad=16,16,16,16 gap=16 full_w full_h bg=#ffffffff]
  box key=bar label=- click=false [flow=row pad=4,8,4,8 gap=4 center justify=between border=1 radius=6 bc=#aabbccff]
    box key=- label=- click=false [text=18 bold]
      text \"Title\"
    box key=- label=- click=false [text=14 fg=#11223344]
      text \"sub\"
  box key=- label=- click=false [flow=column gap=8 grow full_w center justify=center]
    box key=- label=- click=false [pad=4,4,4,4 text=20 fg=#333333ff]
      text \"big\"
    box key=- label=- click=false [flow=row pad=8,8,8,8 full_h]
      text \"hostile\"
    box key=- label=- click=false [flow=column bg=#ff0000ff]
      text \"col\"
  box key=- label=- click=true [pointer]
    text \"no id\"
  box key=empty label=- click=false []
  box key=- label=- click=false [flow=column pad=16,8,16,8 gap=8 full_w full_h center justify=between text=20 bold radius=6 bg=#ff0000ff fg=#333333ff bc=#aabbccff]"
    );
}

#[test]
fn labels_follow_state_and_text_is_never_markup() {
    let server = Server::default();
    let mut t = open(
        &server,
        "/caps",
        CAPS,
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

/// A counter whose number grows by a thousand a click: past a text bound of three bytes after
/// the first.
const GROWING: &str = "\
pub struct Count { pub n: u32 }
// item
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 1 });
    let n = state.read(cx).n;
    let inc = state.clone();
    div()
        .id(\"root\")
        .child(div().id(\"n\").child(format!(\"{}\", n)))
        .child(div().id(\"inc\").child(\"+\").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| { v.n += 1000; cx.notify(); });
        }))
}";

/// A page nested deeper than the format allows from its first render.
const TOO_DEEP: &str = "\
pub fn f() -> Div {
    let mut inner = div().child(\"bottom\");
    let mut i = 0;
    while i < 300 {
        inner = div().child(inner);
        i += 1;
    }
    inner
}";

#[test]
fn a_refused_batch_keeps_the_last_good_frame_with_a_banner() {
    let server = Server::default();
    let mut t = open(&server, "/grow", GROWING, CapabilityMask::EMPTY);
    t.set_view_limits(rweb_view::Limits {
        max_text_bytes: 3,
        ..rweb_view::Limits::DEFAULT
    });
    let good = frame(&mut t);
    assert!(good.contains("text \"1\""), "{good}");
    let tasks = t.click("inc").unwrap();
    assert!(run(tasks.future).is_ok());
    for _ in 0..2 {
        // The patch is refused, then the whole frame the producer starts over with: neither
        // changes what shows.
        match t.render() {
            PageView::Page {
                output: PageOutput::Element(root),
                banner: Some(banner),
                ..
            } => {
                assert_eq!(lines(&root), good);
                assert!(banner.to_string().contains("cannot be drawn"), "{banner}");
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
    // A click still reaches the page through the frame that shows.
    assert!(t.click("inc").is_ok());
}

#[test]
fn a_page_past_a_bound_on_its_first_frame_shows_the_error_page() {
    let server = Server::default();
    let mut t = open(&server, "/deep", TOO_DEEP, CapabilityMask::EMPTY);
    match t.render() {
        PageView::Error(e) => {
            assert!(
                e.to_string().contains("nested deeper than 128 levels"),
                "{e}"
            );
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
