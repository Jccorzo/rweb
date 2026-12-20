//! An element page's renders as the view format: a snapshot, then patches, per page instance;
//! clicks by node id and as event bytes; the bounds on the conversion; and the reader's
//! decisions when a batch cannot be shown.

mod support;

use std::rc::Rc;

use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::TreeTab;
use rweb_runtime::view::{Shown, ViewBatch, ViewReader, describe};
use rweb_runtime::{DefaultEmbedder, Diagnostic, PageId, Runtime, RuntimeLimits};
use rweb_view::style::failure;
use rweb_view::{BatchKind, Desc, Event, Limits, NodeId, Props, Tree, encode_events};
use support::*;

const COUNTER: &str = "\
pub struct Count { pub n: u32 }
// item
pub fn counter(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0 });
    let n = state.read(cx).n;
    let inc = state.clone();
    let anon = state.clone();
    v_flex()
        .id(\"root\")
        .gap_2()
        .child(div().id(\"n\").child(format!(\"{}\", n)))
        .child(div().id(\"inc\").aria_label(\"Add one\").child(\"+1\").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| { v.n += 1; cx.notify(); });
        }))
        .child(div().child(\"+10\").on_click(move |_, _, cx| {
            anon.update(cx, |v, cx| { v.n += 10; cx.notify(); });
        }))
}";

/// A page nested `levels` boxes deep around its text; a click on `deeper` adds 200 levels.
const NESTED: &str = "\
pub struct Depth { pub levels: u32 }
// item
pub fn nested(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"depth\", cx, |_, _| Depth { levels: 1 });
    let levels = state.read(cx).levels;
    let more = state.clone();
    let mut inner = div().child(\"bottom\");
    let mut i = 0;
    while i < levels {
        inner = div().child(inner);
        i += 1;
    }
    div().id(\"root\").child(inner).child(div().id(\"deeper\").child(\"deeper\").on_click(move |_, _, cx| {
        more.update(cx, |v, cx| { v.levels += 200; cx.notify(); });
    }))
}";

/// A page too deep from its first render.
const TOO_DEEP: &str = "\
pub fn deep() -> Div {
    let mut inner = div().child(\"bottom\");
    let mut i = 0;
    while i < 300 {
        inner = div().child(inner);
        i += 1;
    }
    inner
}";

fn page(path: &'static str, entry: (&'static str, &'static str), source: &'static str) -> Answer {
    let modules: &'static [(&'static str, &'static str)] = Box::leak(Box::new([(entry.0, source)]));
    Answer::frames(
        &PageSpec::page(path, entry, modules)
            .props(vec![])
            .encode()
            .all(),
    )
}

fn tab(server: &Server) -> (Runtime, TreeTab) {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let t = rt.open_tree_tab(ORIGIN).unwrap();
    (rt, t)
}

fn counter_tab() -> (Server, Runtime, TreeTab) {
    let server = Server::default();
    server.answer("/c", page("/c", ("pages", "counter"), COUNTER));
    let (rt, t) = tab(&server);
    run(t.handle().navigate("/c"));
    (server, rt, t)
}

/// The page and the batch of an element page's render.
fn batch(view: View<Result<ViewBatch, Diagnostic>>) -> (PageId, Result<ViewBatch, Diagnostic>) {
    match view {
        View::Page {
            page,
            output: PageOutput::Element(b),
            ..
        } => (page, b),
        other => panic!("not an element page: {other:?}"),
    }
}

fn ok(view: View<Result<ViewBatch, Diagnostic>>) -> (PageId, ViewBatch) {
    let (page, b) = batch(view);
    (page, b.expect("a batch"))
}

/// The node with key `key` in `tree`.
fn node(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no `{key}` in\n{}", tree.dump()))
}

fn text_of(tree: &Tree, key: &str) -> String {
    let id = node(tree, key);
    let child = tree.get(id).unwrap().children()[0];
    tree.get(child).unwrap().text().unwrap().to_owned()
}

#[test]
fn the_first_render_is_a_snapshot_and_later_ones_are_patches() {
    let (_s, _rt, mut t) = counter_tab();
    let mut reader = ViewReader::default();
    let (page, first) = ok(t.render_view());
    assert_eq!((first.kind, first.seq), (BatchKind::Snapshot, 0));
    assert!(matches!(reader.show(page, Ok(&first)), Shown::Drawn(_)));
    assert_eq!(text_of(reader.tree(), "n"), "0");
    // What crossed is bytes, and they build the producer's tree.
    assert_eq!(
        reader.tree().snapshot(),
        t.view_tree().unwrap().1.snapshot()
    );

    // Nothing changed: an empty patch.
    let (_, same) = ok(t.render_view());
    assert_eq!(
        (same.kind, same.seq, same.instance),
        (BatchKind::Patch, 1, first.instance)
    );
    assert!(same.bytes.is_empty());
    assert!(matches!(reader.show(page, Ok(&same)), Shown::Drawn(_)));

    let inc = node(reader.tree(), "inc");
    t.click_node(inc).unwrap();
    let (_, patch) = ok(t.render_view());
    assert_eq!((patch.kind, patch.seq), (BatchKind::Patch, 2));
    let Shown::Drawn(applied) = reader.show(page, Ok(&patch)) else {
        panic!("not drawn")
    };
    // One text changed, and nothing else.
    assert_eq!(applied.ops.len(), 1, "{:?}", applied.ops);
    assert_eq!(text_of(reader.tree(), "n"), "1");
    assert_eq!(node(reader.tree(), "inc"), inc, "the button kept its node");
}

#[test]
fn a_render_of_another_page_instance_is_a_snapshot_never_a_patch() {
    let server = Server::default();
    server.answer("/a", page("/a", ("pages", "counter"), COUNTER));
    server.answer("/b", page("/b", ("pages", "counter"), COUNTER));
    let (_rt, mut t) = tab(&server);
    run(t.handle().navigate("/a"));
    let (a, first) = ok(t.render_view());
    run(t.handle().navigate("/b"));
    let (b, second) = ok(t.render_view());
    assert_ne!(a, b);
    // The same tree, but another page instance: a snapshot from a new producer.
    assert_eq!(second.kind, BatchKind::Snapshot);
    assert_ne!(second.instance, first.instance);
    // Back to the first page (kept by the tab): a new instance again.
    assert!(run(t.handle().back()));
    let (back, third) = ok(t.render_view());
    assert_eq!(back, a);
    assert_eq!(third.kind, BatchKind::Snapshot);
    assert_ne!(third.instance, first.instance);
    assert_ne!(third.instance, second.instance);
}

#[test]
fn a_render_that_is_not_an_element_page_ends_the_producer() {
    let server = Server::default();
    server.answer("/c", page("/c", ("pages", "counter"), COUNTER));
    let doc =
        "use rweb::prelude::*;\n// item\npub fn doc() -> Document { Document::new().title(\"d\") }";
    server.answer("/d", page("/d", ("pages", "doc"), doc));
    let (_rt, mut t) = tab(&server);
    run(t.handle().navigate("/c"));
    let _ = ok(t.render_view());
    run(t.handle().navigate("/d"));
    let view = t.render_view();
    assert!(
        matches!(
            view,
            View::Page {
                output: PageOutput::Document(_),
                ..
            }
        ),
        "{view:?}"
    );
    assert!(t.view_tree().is_none());
    assert!(t.click_node(NodeId::new(1).unwrap()).is_err());
}

#[test]
fn a_node_with_a_handler_is_clickable_without_an_id() {
    let (_s, _rt, mut t) = counter_tab();
    let (_, _) = ok(t.render_view());
    let tree = t.view_tree().unwrap().1.clone();
    let anon = tree
        .walk()
        .find(|(_, n, _)| n.props().clickable() == Some(true) && n.props().key().is_none())
        .map(|(id, _, _)| id)
        .expect("the keyless button is clickable");
    t.click_node(anon).unwrap();
    let _ = ok(t.render_view());
    assert_eq!(text_of(t.view_tree().unwrap().1, "n"), "10");
}

#[test]
fn a_click_on_a_node_not_in_the_tree_or_without_a_handler_runs_nothing() {
    let (_s, _rt, mut t) = counter_tab();
    let _ = ok(t.render_view());
    let tree = t.view_tree().unwrap().1.clone();
    let n = node(&tree, "n");
    let e = t.click_node(n).unwrap_err();
    assert!(e.message.contains("no click handler"), "{e}");
    let gone = NodeId::new(999).unwrap();
    let e = t.click_node(gone).unwrap_err();
    assert!(e.message.contains("not in the page"), "{e}");
    assert!(!t.needs_render(), "nothing ran");
    let _ = ok(t.render_view());
    assert_eq!(text_of(t.view_tree().unwrap().1, "n"), "0");
}

#[test]
fn events_arrive_as_bytes() {
    let (_s, _rt, mut t) = counter_tab();
    let _ = ok(t.render_view());
    let inc = node(t.view_tree().unwrap().1, "inc");
    let bytes = encode_events(&[
        Event::Click { node: inc },
        Event::Unknown {
            tag: 99,
            node: inc,
            payload: vec![1, 2],
        },
        Event::Click { node: inc },
    ]);
    t.dispatch_events(&bytes).unwrap();
    let _ = ok(t.render_view());
    assert_eq!(text_of(t.view_tree().unwrap().1, "n"), "2");
    let e = t.dispatch_events(&[0x02, 0x01]).unwrap_err();
    assert!(e.message.contains("do not decode"), "{e}");
}

#[test]
fn clicks_by_author_id_resolve_to_their_node() {
    let (_s, _rt, mut t) = counter_tab();
    let view = t.render();
    t.click(&view, "inc").unwrap();
    let view = t.render();
    assert!(view_text(&view).contains('1'));
    let e = t.click(&view, "nope").unwrap_err();
    assert!(e.message.contains("no element has id `nope`"), "{e}");
    let e = t.click(&view, "n").unwrap_err();
    assert!(e.message.contains("`n` has no click handler"), "{e}");
}

fn view_text(view: &View<rweb_runtime::tree::TreeElement>) -> String {
    match view {
        View::Page {
            output: PageOutput::Element(e),
            ..
        } => e.text(),
        _ => String::new(),
    }
}

#[test]
fn a_page_past_a_bound_keeps_its_last_frame_or_shows_no_frame() {
    let server = Server::default();
    server.answer("/n", page("/n", ("pages", "nested"), NESTED));
    server.answer("/deep", page("/deep", ("pages", "deep"), TOO_DEEP));
    let (_rt, mut t) = tab(&server);
    let mut reader = ViewReader::default();

    // Too deep from the first render: no frame at all.
    run(t.handle().navigate("/deep"));
    let (deep, produced) = batch(t.render_view());
    let e = produced.as_ref().unwrap_err();
    assert!(e.message.contains("nested deeper than 128 levels"), "{e}");
    let Shown::Failed { refused, .. } = reader.show(deep, produced.as_ref()) else {
        panic!("a first frame past a bound shows no frame")
    };
    assert!(!refused);

    // A page that goes past the bound later keeps the frame it had.
    run(t.handle().navigate("/n"));
    let (page, first) = ok(t.render_view());
    assert!(matches!(reader.show(page, Ok(&first)), Shown::Drawn(_)));
    let before = reader.tree().snapshot();
    let deeper = node(reader.tree(), "deeper");
    t.click_node(deeper).unwrap();
    let (_, produced) = batch(t.render_view());
    assert!(produced.is_err());
    let Shown::Kept { refused, .. } = reader.show(page, produced.as_ref()) else {
        panic!("the last frame stays")
    };
    assert!(!refused);
    assert_eq!(reader.tree().snapshot(), before);
    // The producer did not move: its next batch still follows the reader.
    let (_, still) = batch(t.render_view());
    assert!(still.is_err());
    assert_eq!(t.view_tree().unwrap().1.snapshot(), before);
}

#[test]
fn the_conversion_counts_text_as_a_level_and_failures_as_two_nodes() {
    use rweb_runtime::tree::{TreeElement, TreeNode};
    fn boxed(children: Vec<TreeElement>) -> TreeElement {
        TreeElement::Node(Rc::new(TreeNode {
            kind: "div",
            id: None,
            label: None,
            styles: Vec::new(),
            children,
            on_click: None,
        }))
    }
    let limits = Limits {
        max_depth: 3,
        max_nodes: 4,
        ..Limits::default()
    };
    // Two boxes and a text: three levels.
    let ok = boxed(vec![boxed(vec![TreeElement::Text("t".into())])]);
    assert!(describe(&ok, &limits).is_ok());
    let deep = boxed(vec![ok.clone()]);
    let e = describe(&deep, &limits).unwrap_err();
    assert!(e.message.contains("deeper than 3"), "{e}");
    // A failure in place is an alert box and its text.
    let d = describe(&boxed(vec![TreeElement::Error("boom".into())]), &limits).unwrap();
    assert_eq!(d, Desc::boxed(Props::new(), vec![failure("boom")]));
    let wide = boxed(vec![
        TreeElement::Error("a".into()),
        TreeElement::Error("b".into()),
    ]);
    let e = describe(&wide, &limits).unwrap_err();
    assert!(e.message.contains("more than 4 nodes"), "{e}");
    // Empty elements are left out; an empty root is an empty box.
    assert_eq!(
        describe(&boxed(vec![TreeElement::Empty]), &limits).unwrap(),
        Desc::boxed(Props::new(), vec![])
    );
    assert_eq!(
        describe(&TreeElement::Empty, &limits).unwrap(),
        Desc::boxed(Props::new(), vec![])
    );
    assert_eq!(
        describe(&TreeElement::Text("hi".into()), &limits).unwrap(),
        Desc::text("hi")
    );
}

#[test]
fn a_reader_refuses_a_patch_out_of_order_or_past_its_limits_and_the_producer_restarts() {
    let (_s, _rt, mut t) = counter_tab();
    let mut reader = ViewReader::default();
    let (page, first) = ok(t.render_view());
    assert!(matches!(reader.show(page, Ok(&first)), Shown::Drawn(_)));
    let inc = node(reader.tree(), "inc");

    // A patch the reader did not see the one before of: refused, the frame stays.
    t.click_node(inc).unwrap();
    let (_, skipped) = ok(t.render_view());
    t.click_node(inc).unwrap();
    let (_, next) = ok(t.render_view());
    let before = reader.tree().snapshot();
    let Shown::Kept { refused, error } = reader.show(page, Ok(&next)) else {
        panic!("kept")
    };
    assert!(refused, "{error}");
    assert_eq!(reader.tree().snapshot(), before);
    drop(skipped);

    // The producer starts over: a snapshot the reader takes.
    t.restart_view();
    let (_, again) = ok(t.render_view());
    assert_eq!((again.kind, again.seq), (BatchKind::Snapshot, 0));
    assert_ne!(again.instance, first.instance);
    assert!(matches!(reader.show(page, Ok(&again)), Shown::Drawn(_)));
    assert_eq!(text_of(reader.tree(), "n"), "2");
    // The restarted snapshot's ids are new: the old ones are not reused.
    assert_ne!(node(reader.tree(), "inc"), inc);
    assert!(
        t.click_node(inc).is_err(),
        "a click on the old node raced the restart"
    );

    // A reader with a tighter text bound refuses a patch: the tree is unchanged.
    let mut strict = ViewReader::new(Limits {
        max_text_bytes: 3,
        ..Limits::default()
    });
    assert!(matches!(strict.show(page, Ok(&again)), Shown::Drawn(_)));
    let ten = strict
        .tree()
        .walk()
        .find(|(_, n, _)| n.props().clickable() == Some(true) && n.props().key().is_none())
        .map(|(id, _, _)| id)
        .unwrap();
    for _ in 0..100 {
        t.click_node(ten).unwrap();
    }
    let (_, two_digits) = ok(t.render_view());
    let kept = strict.tree().snapshot();
    assert!(matches!(
        strict.show(page, Ok(&two_digits)),
        Shown::Kept { refused: true, .. }
    ));
    assert_eq!(strict.tree().snapshot(), kept);

    // A snapshot of another page it refuses leaves no frame.
    t.restart_view();
    let (_, snapshot) = ok(t.render_view());
    let other = PageId(page.0 + 100);
    let mut tiny = ViewReader::new(Limits {
        max_nodes: 2,
        ..Limits::default()
    });
    assert!(matches!(
        tiny.show(other, Ok(&snapshot)),
        Shown::Failed { refused: true, .. }
    ));
    assert!(tiny.tree().is_empty() && tiny.page().is_none());
}
