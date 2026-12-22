//! What a page declares and the browser carries out (`docs/VIEW.md`, section 16): what a tree
//! accepts of it, and what a reader makes of it. One test per rule: each fails without its code.

use rweb_view::behaviour::{StateStyle, unusable};
use rweb_view::vocab::State;
use rweb_view::{
    Color, Element, Error, ErrorKind, Limits, NodeId, NodeKind, Op, Prop, PropEntry, Props, Tree,
    encode, html, parse_ops,
};

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn bytes(text: &str) -> Vec<u8> {
    encode(&parse_ops(text).unwrap_or_else(|e| panic!("{e}")))
}

fn page(text: &str) -> Tree {
    let mut t = Tree::new();
    t.apply_snapshot(&bytes(text), &Limits::DEFAULT)
        .unwrap_or_else(|e| panic!("{e}"));
    t
}

/// Applies `patch` to `tree`, which a refusal leaves as it was.
fn patch(tree: &mut Tree, patch: &str, limits: &Limits) -> Result<(), Error> {
    let before = tree.clone();
    let r = tree.apply_patch(&bytes(patch), limits).map(|_| ());
    if r.is_err() {
        assert_eq!(*tree, before, "a refused patch changed the tree");
    }
    r
}

fn refused(tree: &mut Tree, text: &str) -> ErrorKind {
    patch(tree, text, &Limits::DEFAULT)
        .expect_err("refused")
        .kind
}

// ---- state styles ---------------------------------------------------------------------------

const STYLED: &str = r#"
create 1 box
set 1 clickable=true background=#ffffffff hover_background=#eeeeeeff hover_opacity=80 pressed_background=#ccccccff focus_text_color=#0000ffff disabled_opacity=40
root 1
create 2 button fallback=box
set 2 text_color=#111111ff hover_text_color=#22222280 pressed_border_color=#333333ff
insert 1 0 2
create 3 text
text 3 "Go"
insert 2 0 3
create 4 checkbox fallback=box
set 4 name="gift" disabled=true hover_background=#eeeeeeff disabled_background=#f8f8f8ff disabled_text_color=#999999ff
insert 1 1 4
"#;

fn props(t: &Tree, n: u32) -> &Props {
    t.get(id(n)).unwrap().props()
}

#[test]
fn a_later_state_s_style_lies_over_an_earlier_one_s() {
    let t = page(STYLED);
    let kind = NodeKind::Known(Element::Box);
    let color = |c| Some(Color::from_rgba(c));
    let laid = |on: &[State]| StateStyle::laid(kind, props(&t, 1), |s| on.contains(&s));
    assert!(laid(&[]).is_empty());
    assert_eq!(
        laid(&[State::Hover]),
        StateStyle {
            background: color(0xeeee_eeff),
            opacity: Some(80),
            ..StateStyle::default()
        }
    );
    // Pressed is over hover, and what it does not declare stays hover's and the focus's.
    assert_eq!(
        laid(&[State::Pressed, State::Hover, State::Focus]),
        StateStyle {
            background: color(0xcccc_ccff),
            text_color: color(0x0000_ffff),
            opacity: Some(80),
            border_color: None,
        }
    );
}

#[test]
fn what_the_user_cannot_use_is_in_the_disabled_state_and_no_other() {
    let mut t = page(STYLED);
    let laid = |t: &Tree, n: u32| {
        let node = t.get(id(n)).unwrap();
        StateStyle::laid(node.kind(), node.props(), |s| s != State::Disabled)
    };
    // Every other state is said to hold.
    assert_eq!(
        laid(&t, 4),
        StateStyle {
            background: Some(Color::from_rgba(0xf8f8_f8ff)),
            text_color: Some(Color::from_rgba(0x9999_99ff)),
            ..StateStyle::default()
        }
    );
    // A pending button is one, a pending box is not: `pending` says nothing of a box.
    assert!(!laid(&t, 2).is_empty());
    patch(&mut t, "set 2 pending=true", &Limits::DEFAULT).unwrap();
    assert!(laid(&t, 2).is_empty());
    let mut p = Props::new();
    p.set_pending(true);
    assert!(unusable(NodeKind::Known(Element::Button), &p));
    assert!(!unusable(NodeKind::Known(Element::Box), &p));
}

#[test]
fn an_opacity_is_a_percentage() {
    let mut t = page(STYLED);
    for state in State::ALL {
        let prop = state.opacity();
        patch(
            &mut t,
            &format!("set 1 {0}=100\nset 2 {0}=0", prop.name()),
            &Limits::DEFAULT,
        )
        .unwrap();
        assert_eq!(
            refused(&mut t, &format!("set 1 {}=101", prop.name())),
            ErrorKind::OutOfRange {
                prop,
                value: 101,
                min: 0,
                max: 100
            }
        );
    }
}

#[test]
fn the_styles_of_states_in_a_tree_are_bounded_exactly() {
    let mut t = page(STYLED);
    let limits = Limits {
        max_state_styles: 11,
        ..Limits::DEFAULT
    };
    // The page has ten. One more fits; what is set again, cleared or removed is not counted
    // twice.
    patch(
        &mut t,
        "set 2 hover_text_color=#444444ff focus_opacity=90",
        &limits,
    )
    .unwrap();
    let more = "set 4 focus_opacity=90";
    assert_eq!(
        patch(&mut t, more, &limits).unwrap_err().kind,
        ErrorKind::TooManyStateStyles {
            styles: 12,
            limit: 11
        }
    );
    patch(&mut t, &format!("clear 1 hover_opacity\n{more}"), &limits).unwrap();
    assert!(patch(&mut t, "set 1 hover_opacity=90", &limits).is_err());
    patch(&mut t, "remove 2\nset 1 hover_opacity=90", &limits).unwrap();
}

#[test]
fn a_state_s_style_is_css_for_the_platform_s_own_state() {
    let t = page(STYLED);
    let out = html::tree(&t);
    assert_eq!(
        out,
        "<div data-rweb-node=\"1\" class=\"rweb-box\" style=\"background-color:#ffffff;\
         --rweb-hover-background:#eeeeee;--rweb-hover-opacity:80%;\
         --rweb-pressed-background:#cccccc;--rweb-focus-text-color:#0000ff;\
         --rweb-disabled-opacity:40%;\" role=\"button\" tabindex=\"0\">\
         <button data-rweb-node=\"2\" class=\"rweb-button\" style=\"color:#111111;\
         --rweb-hover-text-color:#22222280;--rweb-pressed-border-color:#333333;\" \
         type=\"button\">Go</button>\
         <label data-rweb-node=\"4\" class=\"rweb-check\" style=\"\
         --rweb-hover-background:#eeeeee;--rweb-disabled-background:#f8f8f8;\
         --rweb-disabled-text-color:#999999;\"><input type=\"checkbox\" name=\"gift\" disabled>\
         </label></div>"
    );
    // One rule for each style of each state, in the order they are laid over each other.
    let sheet = html::stylesheet();
    let rules: Vec<&str> = sheet.lines().filter(|l| l.contains("--rweb-")).collect();
    assert_eq!(rules.len(), State::ALL.len() * 4);
    let mut lines = rules.iter();
    for (state, when) in [
        (State::Hover, ":hover"),
        (State::Focus, ":focus-visible"),
        (State::Pressed, ":active"),
        (State::Disabled, ":disabled"),
    ] {
        for style in ["background", "text-color", "border-color", "opacity"] {
            let rule = lines.next().unwrap();
            let var = format!("--rweb-{}-{style}", state.name());
            assert!(rule.contains(&format!("[style*=\"{var}:\"]")), "{rule}");
            assert!(rule.contains(when), "{rule}");
            assert!(rule.contains(&format!("var({var})")), "{rule}");
        }
    }
    // Nothing in it can end the element that holds it.
    assert!(!sheet.contains('<'));
}

/// The operations that build `tree`, as a reader of a level before the behaviours reads them:
/// each element and property it does not know with a tag no level knows, which it skips as its
/// rules say.
fn as_older(tree: &Tree) -> Tree {
    let ops: Vec<Op> = tree
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Set { id, props } => Op::Set {
                id,
                props: {
                    let mut out: Vec<PropEntry> = props
                        .into_iter()
                        .map(|p| match p {
                            PropEntry::Value(prop, v) if prop.level() == 5 => PropEntry::Raw {
                                tag: prop.tag() + 1000,
                                payload: payload(prop, &v),
                            },
                            p => p,
                        })
                        .collect();
                    out.sort_by_key(PropEntry::tag);
                    out
                },
            },
            op => op,
        })
        .collect();
    let mut older = Tree::new();
    older
        .apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    older
}

/// The payload of property `prop` holding `v`: what follows its tag and length.
fn payload(prop: Prop, v: &rweb_view::Value) -> Vec<u8> {
    let ops = [Op::Set {
        id: id(1),
        props: vec![PropEntry::Value(prop, v.clone())],
    }];
    // Tag, length, id, property tag, property length: one byte each at these sizes.
    encode(&ops)[5..].to_vec()
}

#[test]
fn a_reader_that_does_not_know_state_styles_shows_the_page_without_them() {
    let older = as_older(&page(STYLED));
    assert_eq!(
        html::tree(&older),
        "<div data-rweb-node=\"1\" class=\"rweb-box\" style=\"background-color:#ffffff;\" \
         role=\"button\" tabindex=\"0\">\
         <button data-rweb-node=\"2\" class=\"rweb-button\" style=\"color:#111111;\" \
         type=\"button\">Go</button>\
         <label data-rweb-node=\"4\" class=\"rweb-check\"><input type=\"checkbox\" name=\"gift\" \
         disabled></label></div>"
    );
}
