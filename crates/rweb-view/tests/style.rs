//! Today's box kinds and style methods as properties: every style name the runtime documents,
//! the order rules and the color forms the browser applies to the same record.

use std::collections::BTreeSet;
use std::path::PathBuf;

use rweb_view::style::{Budget, OverBudget, box_props, color, element_props, failure};
use rweb_view::vocab::{Align, Cursor, Flow, Justify, Role};
use rweb_view::{Color, Desc, Length, Limits, Props};

fn px(v: u16) -> Length {
    Length::whole_px(v)
}

fn padding(p: &mut Props, [t, r, b, l]: [u16; 4]) {
    if t > 0 {
        p.set_padding_top(px(t));
    }
    if r > 0 {
        p.set_padding_right(px(r));
    }
    if b > 0 {
        p.set_padding_bottom(px(b));
    }
    if l > 0 {
        p.set_padding_left(px(l));
    }
}

/// Every style method and what it sets on a plain `div`.
fn table() -> Vec<(&'static str, Props)> {
    let with = |f: &dyn Fn(&mut Props)| {
        let mut p = Props::new();
        f(&mut p);
        p
    };
    vec![
        ("p_1", with(&|p| padding(p, [4; 4]))),
        ("p_2", with(&|p| padding(p, [8; 4]))),
        ("p_4", with(&|p| padding(p, [16; 4]))),
        ("px_2", with(&|p| padding(p, [0, 8, 0, 8]))),
        ("py_1", with(&|p| padding(p, [4, 0, 4, 0]))),
        ("gap_1", with(&|p| p.set_gap(px(4)))),
        ("gap_2", with(&|p| p.set_gap(px(8)))),
        ("gap_4", with(&|p| p.set_gap(px(16)))),
        ("flex", with(&|p| p.set_flow(Flow::Row))),
        ("flex_col", with(&|p| p.set_flow(Flow::Column))),
        ("flex_row", with(&|p| p.set_flow(Flow::Row))),
        ("flex_1", with(&|p| p.set_grow(true))),
        (
            "size_full",
            with(&|p| {
                p.set_full_width(true);
                p.set_full_height(true);
            }),
        ),
        ("w_full", with(&|p| p.set_full_width(true))),
        ("h_full", with(&|p| p.set_full_height(true))),
        ("items_center", with(&|p| p.set_align(Align::Center))),
        (
            "justify_between",
            with(&|p| p.set_justify(Justify::Between)),
        ),
        ("justify_center", with(&|p| p.set_justify(Justify::Center))),
        ("text_sm", with(&|p| p.set_text_size(px(14)))),
        ("text_lg", with(&|p| p.set_text_size(px(18)))),
        ("text_xl", with(&|p| p.set_text_size(px(20)))),
        ("font_bold", with(&|p| p.set_bold(true))),
        ("border_1", with(&|p| p.set_border_width(px(1)))),
        ("rounded_md", with(&|p| p.set_corner_radius(px(6)))),
        ("cursor_pointer", with(&|p| p.set_cursor(Cursor::Pointer))),
        (
            "bg(#ff0000)",
            with(&|p| p.set_background(Color::from_rgba(0xff00_00ff))),
        ),
        (
            "text_color(#abc)",
            with(&|p| p.set_text_color(Color::from_rgba(0xaabb_ccff))),
        ),
        (
            "border_color(3355443)",
            with(&|p| p.set_border_color(Color::from_rgba(0x3333_33ff))),
        ),
    ]
}

/// The style method names `docs/RUNTIME.md` lists for the element surface.
fn documented() -> BTreeSet<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/RUNTIME.md");
    let text = std::fs::read_to_string(&path).unwrap();
    let start = text
        .find("the style methods `")
        .expect("docs/RUNTIME.md lists the style methods")
        + "the style methods `".len();
    let fixed_end = start + text[start..].find('`').unwrap();
    let colors_start = fixed_end + 1 + text[fixed_end + 1..].find('`').unwrap() + 1;
    let colors_end = colors_start + text[colors_start..].find('`').unwrap();
    text[start..fixed_end]
        .split_whitespace()
        .chain(text[colors_start..colors_end].split_whitespace())
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_documented_style_method_maps_to_its_properties() {
    let table = table();
    let names: BTreeSet<String> = table
        .iter()
        .map(|(call, _)| call.split('(').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        names,
        documented(),
        "the table covers exactly the documented methods"
    );
    for (call, expected) in &table {
        assert_eq!(&box_props("div", &[call]), expected, "{call}");
    }
}

#[test]
fn the_box_kinds_set_flow_and_alignment() {
    let mut h = Props::new();
    h.set_flow(Flow::Row);
    h.set_align(Align::Center);
    assert_eq!(box_props::<&str>("h_flex", &[]), h);
    let mut v = Props::new();
    v.set_flow(Flow::Column);
    assert_eq!(box_props::<&str>("v_flex", &[]), v);
    assert_eq!(box_props::<&str>("div", &[]), Props::new());
    assert_eq!(box_props::<&str>("anything", &[]), Props::new(), "as a div");
}

#[test]
fn later_calls_win_with_the_browsers_order_rules() {
    let flow = |kind: &str, calls: &[&str]| box_props(kind, calls).flow();
    assert_eq!(
        flow("div", &["flex_col", "flex"]),
        Some(Flow::Column),
        "flex keeps a column"
    );
    assert_eq!(flow("div", &["flex", "flex_col"]), Some(Flow::Column));
    assert_eq!(flow("div", &["flex_col", "flex_row"]), Some(Flow::Row));
    assert_eq!(flow("v_flex", &["flex"]), Some(Flow::Column));
    assert_eq!(flow("h_flex", &["flex_col"]), Some(Flow::Column));
    assert_eq!(
        box_props("h_flex", &["flex_col"]).align(),
        Some(Align::Center)
    );

    let p = box_props("h_flex", &["gap_2", "p_4", "px_2"]);
    let mut expected = Props::new();
    expected.set_flow(Flow::Row);
    expected.set_align(Align::Center);
    expected.set_gap(px(8));
    padding(&mut expected, [16, 8, 16, 8]);
    assert_eq!(p, expected);
    let p = box_props("div", &["px_2", "p_4"]);
    assert_eq!(p.padding_left(), Some(px(16)));

    let p = box_props(
        "div",
        &[
            "bg(#FF0000)",
            "text_color(3355443)",
            "border_color(#abc)",
            "flex",
            "flex_col",
            "text_xl",
            "font_bold",
            "rounded_md",
            "justify_between",
            "size_full",
        ],
    );
    assert_eq!(p.background(), Some(Color::from_rgba(0xff00_00ff)));
    assert_eq!(p.text_color(), Some(Color::from_rgba(0x3333_33ff)));
    assert_eq!(p.border_color(), Some(Color::from_rgba(0xaabb_ccff)));
    assert_eq!(p.flow(), Some(Flow::Column));
    assert_eq!(p.text_size(), Some(px(20)));
    assert_eq!(p.bold(), Some(true));
    assert_eq!(p.corner_radius(), Some(px(6)));
    assert_eq!(p.justify(), Some(Justify::Between));
    assert_eq!((p.full_width(), p.full_height()), (Some(true), Some(true)));
    assert_eq!(
        box_props("div", &["bg(#ff0000)", "bg(nope)"]).background(),
        Some(Color::from_rgba(0xff00_00ff)),
        "a malformed color keeps the earlier one"
    );
    assert_eq!(
        box_props("div", &["text_sm", "text_lg"]).text_size(),
        Some(px(18))
    );
}

#[test]
fn malformed_and_unknown_calls_are_left_out() {
    for hostile in [
        "bg(red;position:fixed)",
        "bg(#12345)",
        "bg(#ggg)",
        "bg(16777216)",
        "bg(-1)",
        "bg(url(javascript:1))",
        "bg",
        "p_2(1)",
        "position:fixed",
        "unknown",
        "bg(#+1f)",
        "text_color(#fff\"onload=\")",
    ] {
        assert_eq!(box_props("div", &[hostile]), Props::new(), "{hostile}");
    }
}

#[test]
fn colors_are_read_in_the_browsers_forms() {
    assert_eq!(color("#11223344"), Some(0x1122_3344));
    assert_eq!(color("#abc"), Some(0xaabb_ccff));
    assert_eq!(color(" #FF0000 "), Some(0xff00_00ff));
    assert_eq!(color("16777215"), Some(0xffff_ffff));
    assert_eq!(color("16777216"), None);
    assert_eq!(color("#"), None);
    assert_eq!(color("0x336699"), None);
}

#[test]
fn an_element_carries_its_key_label_and_handler() {
    let mut expected = box_props("h_flex", &["gap_2"]);
    expected.set_key("go");
    expected.set_label("Go now");
    expected.set_clickable(true);
    expected.set_role(Role::Button);
    assert_eq!(
        element_props("h_flex", &["gap_2"], Some("go"), Some("Go now"), true),
        expected
    );
    // A handler makes a node clickable with or without a key; no handler, no role.
    let p = element_props::<&str>("div", &[], None, None, true);
    assert_eq!(
        (p.clickable(), p.role(), p.key()),
        (Some(true), Some(Role::Button), None)
    );
    let p = element_props::<&str>("div", &[], Some("status"), None, false);
    assert_eq!((p.clickable(), p.role()), (None, None));
    assert_eq!(p.key(), Some("status"));
}

#[test]
fn a_failure_is_an_alert_box_with_its_text() {
    let mut p = Props::new();
    p.set_role(Role::Alert);
    assert_eq!(failure("boom"), Desc::boxed(p, vec![Desc::text("boom")]));
}

#[test]
fn the_budget_counts_levels_and_nodes_exactly() {
    let limits = Limits {
        max_depth: 3,
        max_nodes: 4,
        ..Limits::default()
    };
    let mut b = Budget::new(&limits);
    assert_eq!(b.node(1), Ok(()));
    assert_eq!(b.node(3), Ok(()), "the bound is exact");
    assert_eq!(b.node(4), Err(OverBudget::TooDeep { limit: 3 }));
    assert_eq!(b.node(2), Ok(()));
    assert_eq!(b.node(2), Ok(()));
    assert_eq!(b.nodes(), 4);
    assert_eq!(b.node(2), Err(OverBudget::TooManyNodes { limit: 4 }));
    assert_eq!(
        OverBudget::TooDeep { limit: 128 }.to_string(),
        "the page is nested deeper than 128 levels"
    );
    assert_eq!(
        OverBudget::TooManyNodes { limit: 20_000 }.to_string(),
        "the page has more than 20000 nodes"
    );
}
