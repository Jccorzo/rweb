//! What a page declares and the browser carries out (`docs/VIEW.md`, section 17): what a tree
//! accepts of it, and what a reader makes of it. One test per rule: each fails without its code.

use std::collections::BTreeSet;
use std::time::Duration;

use rweb_view::behaviour::{
    KeyOwner, Keystroke, Shortcut, ShortcutError, StateStyle, ToggleError, unusable,
};
use rweb_view::vocab::{MAX_QUIET_TIME, RESERVED_KEYS, SHORTCUT_KEYS, State, TYPED_SHORTCUT_KEYS};
use rweb_view::{
    Action, BatchKind, Color, ControlError, ControlValue, Controls, Element, Error, ErrorKind,
    Event, Focus, Limits, NodeId, NodeKind, Op, Phase, Prop, PropEntry, Props, Tree, Write, encode,
    html, parse_ops,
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
    // What the pointer does lies over what the focus does: a toolkit's own order, and CSS's here.
    let mut both = Props::new();
    both.set_focus_background(Color::from_rgba(0x1111_11ff));
    both.set_hover_background(Color::from_rgba(0x2222_22ff));
    assert_eq!(
        StateStyle::laid(kind, &both, |s| s != State::Pressed).background,
        color(0x2222_22ff)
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
        (State::Focus, ":focus-visible"),
        (State::Hover, ":hover"),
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

// ---- disclosures ----------------------------------------------------------------------------

/// An open disclosure (2) of a panel (4) that holds a text input (6) and another disclosure (7),
/// closed, of a note (9); and a button (11).
const DISCLOSED: &str = r#"
create 1 box
set 1 flow=column
root 1
create 2 disclosure fallback=box
set 2 checked=true toggles="panel"
insert 1 0 2
create 3 text
text 3 "Details"
insert 2 0 3
create 4 box
set 4 key="panel"
insert 1 1 4
create 5 text
text 5 "Sent on Monday"
insert 4 0 5
create 6 text_input fallback=text
set 6 name="note" report=done
insert 4 1 6
create 7 disclosure fallback=box
set 7 toggles="more"
insert 4 2 7
create 8 text
text 8 "More"
insert 7 0 8
create 9 paragraph fallback=box
set 9 key="more"
insert 4 3 9
create 10 text
text 10 "By road"
insert 9 0 10
create 11 button fallback=box
set 11 clickable=true
insert 1 2 11
"#;

/// A page as a reader holds it: its tree and its controls.
struct Page {
    tree: Tree,
    controls: Controls,
}

impl Page {
    fn of(text: &str) -> Self {
        Self::with(text, Controls::new())
    }

    fn with(text: &str, controls: Controls) -> Self {
        let mut p = Self {
            tree: Tree::new(),
            controls,
        };
        p.apply(BatchKind::Snapshot, text).unwrap();
        p
    }

    fn apply(&mut self, kind: BatchKind, text: &str) -> Result<Vec<(NodeId, Write)>, Error> {
        self.controls
            .apply(&mut self.tree, kind, &bytes(text), &Limits::DEFAULT)
            .map(|a| a.writes)
    }

    fn patch(&mut self, text: &str) -> Result<Vec<(NodeId, Write)>, Error> {
        self.apply(BatchKind::Patch, text)
    }

    fn act(&mut self, action: Action) -> Result<Vec<Event>, ControlError> {
        self.controls.act(&self.tree, action, &Limits::DEFAULT)
    }

    fn hidden(&self) -> Vec<u32> {
        let hidden = self.controls.hidden(&self.tree);
        hidden.into_iter().map(NodeId::get).collect()
    }

    fn focus_order(&self) -> Vec<u32> {
        let order = self.controls.focus_order(&self.tree);
        order.into_iter().map(NodeId::get).collect()
    }

    fn edits(&self, n: u32) -> u32 {
        self.controls.get(id(n)).unwrap().edits()
    }
}

#[test]
fn a_disclosure_shows_and_hides_what_it_names_and_the_page_hears_nothing() {
    let mut p = Page::of(DISCLOSED);
    assert_eq!(p.tree.toggled(id(2)), Some(id(4)));
    assert_eq!(p.tree.toggled(id(7)), Some(id(9)));
    // 7 is closed, as its page wrote (or did not write) it.
    assert_eq!(p.hidden(), [9]);
    assert_eq!(p.act(Action::Activate(id(2))), Ok(vec![]));
    assert_eq!(p.hidden(), [4, 9]);
    assert_eq!(p.edits(2), 1);
    // What is in a hidden node is hidden with it, whatever its own disclosure says.
    assert_eq!(p.act(Action::Toggle(id(7))), Ok(vec![]));
    assert_eq!(p.hidden(), [4]);
    assert!(!p.controls.is_shown(&p.tree, id(10)));
    assert_eq!(p.act(Action::Activate(id(2))), Ok(vec![]));
    assert_eq!(p.hidden(), []);
    assert_eq!(p.edits(2), 2);
}

#[test]
fn a_page_that_asks_hears_each_change_with_its_count() {
    let mut p = Page::of(DISCLOSED);
    p.patch("set 2 report=edit").unwrap();
    for (edits, open) in [(1, false), (2, true)] {
        assert_eq!(
            p.act(Action::Activate(id(2))),
            Ok(vec![Event::Change {
                node: id(2),
                edits,
                value: ControlValue::Checked(open)
            }])
        );
    }
}

#[test]
fn a_disabled_disclosure_does_nothing() {
    let mut p = Page::of(DISCLOSED);
    p.patch("set 2 disabled=true").unwrap();
    assert_eq!(
        p.act(Action::Activate(id(2))),
        Err(ControlError::Disabled(id(2)))
    );
    assert_eq!(p.hidden(), [9]);
    assert!(!p.controls.can_focus(&p.tree, id(2)));
}

#[test]
fn a_page_s_write_to_a_disclosure_is_decided_as_any_control_s() {
    let mut p = Page::of(DISCLOSED);
    // Based on what the user has (nothing): applied.
    assert_eq!(
        p.patch("set 7 checked=true"),
        Ok(vec![(id(7), Write::Applied)])
    );
    assert_eq!(p.hidden(), []);
    // The user closed it since: dropped, whatever the page wrote.
    p.act(Action::Activate(id(7))).unwrap();
    assert_eq!(
        p.patch("set 7 checked=true"),
        Ok(vec![(id(7), Write::Stale)])
    );
    assert_eq!(p.hidden(), [9]);
    // Based on the user's change: applied. The focus on it does not keep the page out.
    p.act(Action::Focus(id(7))).unwrap();
    assert_eq!(
        p.patch("set 7 checked=true edits=1"),
        Ok(vec![(id(7), Write::Applied)])
    );
    assert_eq!(p.hidden(), []);
    assert_eq!(
        p.patch("set 7 checked=false edits=2").unwrap_err().kind,
        ErrorKind::EditsAhead {
            node: id(7),
            edits: 2,
            user: 1
        }
    );
}

#[test]
fn the_focus_is_never_in_what_is_hidden() {
    let mut p = Page::of(DISCLOSED);
    assert_eq!(p.focus_order(), [2, 6, 7, 11]);
    p.act(Action::Focus(id(6))).unwrap();
    p.act(Action::Edit {
        node: id(6),
        text: "gate".to_owned(),
    })
    .unwrap();
    // The user closes the panel with the pointer: they are done with the input in it.
    assert_eq!(
        p.act(Action::Activate(id(2))),
        Ok(vec![Event::Value {
            node: id(6),
            edits: 1,
            value: "gate".to_owned()
        }])
    );
    assert_eq!(p.controls.focus(), Focus::None);
    assert_eq!(p.focus_order(), [2, 11]);
    assert_eq!(
        p.act(Action::Focus(id(6))),
        Err(ControlError::NotFocusable(id(6)))
    );
    // The same when the page closes it.
    p.act(Action::Activate(id(2))).unwrap();
    p.act(Action::Focus(id(6))).unwrap();
    p.patch("set 2 checked=false edits=2").unwrap();
    assert_eq!(p.controls.focus(), Focus::None);
}

#[test]
fn a_disclosure_works_before_the_page_runs_and_is_reported_once_if_asked() {
    for (report, told) in [("submit", false), ("edit", true)] {
        let mut p = Page::with(
            &DISCLOSED.replace(
                "set 2 checked=true",
                &format!("set 2 checked=true report={report}"),
            ),
            Controls::waiting(),
        );
        assert_eq!(p.act(Action::Activate(id(2))), Ok(vec![]));
        assert_eq!(p.hidden(), [4, 9]);
        assert_eq!(p.controls.phase(), Phase::Waiting);
        let tree = p.tree.clone();
        let events = p.controls.takeover(&tree);
        let change = Event::Change {
            node: id(2),
            edits: 1,
            value: ControlValue::Checked(false),
        };
        assert_eq!(events, if told { vec![change] } else { vec![] });
        assert_eq!(p.controls.takeover(&tree), []);
        assert_eq!(p.hidden(), [4, 9]);
    }
}

#[test]
fn a_page_started_again_keeps_what_is_open_and_loses_nothing_by_it() {
    let mut p = Page::of(DISCLOSED);
    p.act(Action::Activate(id(2))).unwrap();
    p.act(Action::Activate(id(7))).unwrap();
    // The fresh page numbers its nodes anew, and has no `more`.
    let fresh = page(
        "create 21 box
         root 21
         create 22 disclosure fallback=box
         set 22 checked=true toggles=\"panel\"
         insert 21 0 22
         create 23 box
         set 23 key=\"panel\"
         insert 21 1 23",
    );
    let again = p.controls.restarted(&p.tree, &fresh);
    assert_eq!(again.moved, [(id(2), id(22))]);
    let hidden: Vec<u32> = again
        .controls
        .hidden(&fresh)
        .into_iter()
        .map(NodeId::get)
        .collect();
    assert_eq!(hidden, [23]);
    // A disclosure that went is nothing the user entered.
    assert_eq!(again.left, []);
    // The same where the page and its controls could not be kept.
    let entered = p.controls.entered(&p.tree).unwrap();
    let apart = Controls::restarted_from(&entered, &fresh, &Limits::DEFAULT).unwrap();
    assert_eq!(apart.controls, again.controls);
    assert_eq!(apart.left, []);
}

#[test]
fn what_is_open_is_written_down_with_what_the_user_entered_and_is_none_of_it() {
    let mut p = Page::of(
        "create 1 box
         root 1
         create 2 disclosure fallback=box
         set 2 key=\"more\" toggles=\"panel\"
         insert 1 0 2
         create 3 box
         set 3 key=\"panel\"
         insert 1 1 3
         create 4 text fallback=text
         text 4 \"Of the page\"
         insert 3 0 4
         create 5 disclosure fallback=box
         set 5 toggles=\"note\"
         insert 1 2 5
         create 6 text_input fallback=text
         set 6 key=\"note\" name=\"note\"
         insert 1 3 6
         create 7 disclosure fallback=box
         set 7 toggles=\"order\"
         insert 1 4 7
         create 8 form fallback=box
         set 8 key=\"order\"
         insert 1 5 8
         create 9 checkbox fallback=box
         set 9 key=\"gift\"
         insert 8 0 9",
    );
    assert_eq!(p.controls.entered(&p.tree), None);
    p.act(Action::Toggle(id(2))).unwrap();
    let written = |p: &Page| {
        let entered = p.controls.entered(&p.tree).unwrap();
        let mut kept = Tree::new();
        kept.apply_snapshot(&entered, &Limits::DEFAULT).unwrap();
        kept.dump()
    };
    assert_eq!(
        written(&p),
        "\
1 box
  2 disclosure fallback=box key=\"more\" checked=true edits=1 toggles=\"panel\"
  3 box key=\"panel\"
"
    );
    assert!(!p.controls.has_entries(), "it is how the page looks");
    // What it toggles may be there for its own sake.
    p.act(Action::Toggle(id(5))).unwrap();
    p.act(Action::Toggle(id(7))).unwrap();
    assert!(!p.controls.has_entries());
    p.act(Action::Focus(id(6))).unwrap();
    p.act(Action::Edit {
        node: id(6),
        text: "Ring twice".to_owned(),
    })
    .unwrap();
    assert!(p.controls.has_entries());
    p.act(Action::Toggle(id(9))).unwrap();
    assert_eq!(
        written(&p),
        "\
1 box
  2 disclosure fallback=box key=\"more\" checked=true edits=1 toggles=\"panel\"
  3 disclosure fallback=box checked=true edits=1 toggles=\"note\"
  4 text_input fallback=text key=\"note\" name=\"note\" edits=1 \"Ring twice\"
  5 disclosure fallback=box checked=true edits=1 toggles=\"order\"
  6 form fallback=box key=\"order\"
    7 checkbox fallback=box key=\"gift\" checked=true edits=1
  8 box key=\"panel\"
"
    );
}

#[test]
fn a_disclosure_is_no_control_of_a_form() {
    let mut p = Page::of(
        "create 1 form fallback=box
         root 1
         create 2 disclosure fallback=box
         set 2 name=\"note\" toggles=\"panel\"
         insert 1 0 2
         create 3 text_input fallback=text
         set 3 key=\"panel\" name=\"note\"
         insert 1 1 3",
    );
    let tree = p.tree.clone();
    let submit = p.controls.submit(&tree, id(1), &Limits::DEFAULT).unwrap();
    let Event::Submit { fields, .. } = submit else {
        panic!("{submit:?}");
    };
    // The input is there though it is hidden, and the disclosure's name is no name of a control.
    let nodes: Vec<NodeId> = fields.iter().map(|f| f.node).collect();
    assert_eq!(nodes, [id(3)]);
    // Hidden itself, it is not in the order of the focus.
    assert_eq!(p.focus_order(), [2]);
}

#[test]
fn a_disclosure_names_one_node_it_can_hide_or_the_batch_is_refused() {
    let bad = |t: &mut Tree, text: &str| match refused(t, text) {
        ErrorKind::BadToggle { node, why } => (node.get(), why),
        e => panic!("{text}: {e:?}"),
    };
    let mut t = page(DISCLOSED);
    use ToggleError::{Ambiguous, Around, Missing, NoBox, Shared};
    for (text, node, why) in [
        ("set 7 toggles=\"gone\"", 7, Missing),
        // What it names goes, or gives up its key, or shares it.
        ("remove 9", 7, Missing),
        ("clear 9 key", 7, Missing),
        ("set 4 key=\"else\"", 2, Missing),
        ("set 11 key=\"more\"", 7, Ambiguous),
        (
            "create 12 box\nset 12 key=\"panel\"\ninsert 1 3 12",
            2,
            Ambiguous,
        ),
        // A text, a run of text and an option have no box.
        ("clear 9 key\nset 10 key=\"more\"", 7, NoBox),
        (
            "clear 9 key\ncreate 12 strong fallback=text\nset 12 key=\"more\"\ninsert 9 1 12",
            7,
            NoBox,
        ),
        // Itself, and what is around it, also when it moves there.
        ("clear 9 key\nset 7 key=\"more\"", 7, Around),
        ("set 7 toggles=\"panel\"\nset 2 toggles=\"more\"", 7, Around),
        ("insert 4 0 2", 2, Around),
        ("set 7 toggles=\"panel\"\ninsert 1 0 7", 2, Shared),
    ] {
        assert_eq!(bad(&mut t, text), (node, why), "{text}");
    }
    // A disclosure without a name of a node is one that lacks a property.
    assert_eq!(
        refused(&mut t, "clear 7 toggles"),
        ErrorKind::MissingProperty {
            node: id(7),
            prop: Prop::Toggles
        }
    );
    // What it toggles may change place, and a patch may give the key to another node.
    patch(&mut t, "insert 1 0 9", &Limits::DEFAULT).unwrap();
    patch(&mut t, "clear 9 key\nset 11 key=\"more\"", &Limits::DEFAULT).unwrap();
    assert_eq!(t.toggled(id(7)), Some(id(11)));
    patch(&mut t, "remove 7", &Limits::DEFAULT).unwrap();
    assert_eq!(t.toggles().collect::<Vec<_>>(), [(id(2), id(4))]);
}

#[test]
fn disclosures_that_toggle_around_each_other_do_not_go_round() {
    // 3, in A, hides B; 5, in B, hides A. Both are closed.
    let mut p = Page::of(
        "create 1 box
         root 1
         create 2 box
         set 2 key=\"a\"
         insert 1 0 2
         create 3 disclosure fallback=box
         set 3 toggles=\"b\"
         insert 2 0 3
         create 4 box
         set 4 key=\"b\"
         insert 1 1 4
         create 5 disclosure fallback=box
         set 5 toggles=\"a\"
         insert 4 0 5",
    );
    assert_eq!(p.hidden(), [2, 4]);
    assert_eq!(p.focus_order(), []);
    // Only the page can show one again.
    p.patch("set 3 checked=true").unwrap();
    assert_eq!(p.hidden(), [2]);
    assert_eq!(p.focus_order(), [5]);
}

#[test]
fn a_disclosure_is_where_a_button_may_be() {
    let mut t = page(DISCLOSED);
    for text in [
        // In a label, and around what the user acts on.
        "insert 11 0 7",
        "insert 7 0 11",
        "insert 7 0 6",
        "insert 2 0 7",
        // In a link.
        "create 12 link_box fallback=box\nset 12 href=\"/\"\ninsert 1 0 12\ninsert 12 0 7",
        // A link in it.
        "create 12 link_box fallback=box\nset 12 href=\"/\"\ninsert 7 0 12",
    ] {
        assert!(
            matches!(refused(&mut t, text), ErrorKind::Misplaced(_)),
            "{text}"
        );
    }
}

#[test]
fn disclosures_in_a_tree_are_bounded_exactly() {
    let mut t = page(DISCLOSED);
    let limits = Limits {
        max_disclosures: 2,
        ..Limits::DEFAULT
    };
    let more = "create 12 disclosure fallback=box\nset 12 toggles=\"last\"\ninsert 1 0 12\nset 11 key=\"last\"";
    assert_eq!(
        patch(&mut t, more, &limits).unwrap_err().kind,
        ErrorKind::TooManyDisclosures {
            disclosures: 3,
            limit: 2
        }
    );
    patch(&mut t, &format!("remove 7\n{more}"), &limits).unwrap();
}

#[test]
fn a_disclosure_is_a_button_and_its_html_hides_nothing() {
    let mut t = page(DISCLOSED);
    patch(
        &mut t,
        "remove 4\nset 11 key=\"panel\" disabled=true\nset 2 checked=false disabled=true",
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(
        html::tree(&t),
        "<div data-rweb-node=\"1\" class=\"rweb-box\" \
         style=\"display:flex;flex-direction:column;\">\
         <button data-rweb-node=\"2\" class=\"rweb-disclosure\" type=\"button\" disabled>\
         Details</button>\
         <button data-rweb-node=\"11\" class=\"rweb-button\" data-rweb-id=\"panel\" \
         type=\"button\" disabled></button></div>"
    );
}

// ---- what scrolls ---------------------------------------------------------------------------

/// Three closed disclosures, of a scroll container (10), of the long list in it (20) and of that
/// one's first row (21), which has a button (22). Its next row (23) has a disclosure (24) of a box
/// beside it (25) with another button (26).
const SCROLLED: &str = r#"
create 1 box
root 1
create 2 disclosure fallback=box
set 2 toggles="area"
insert 1 0 2
create 3 disclosure fallback=box
set 3 toggles="rows"
insert 1 1 3
create 4 disclosure fallback=box
set 4 toggles="first"
insert 1 2 4
create 10 scroll fallback=box
set 10 key="area"
insert 1 3 10
create 20 list fallback=box
set 20 key="rows" total_rows=100 row_height=20
insert 10 0 20
create 21 row fallback=box
set 21 key="first" row_index=0
insert 20 0 21
create 22 button fallback=box
insert 21 0 22
create 23 row fallback=box
set 23 row_index=1
insert 20 1 23
create 24 disclosure fallback=box
set 24 toggles="more"
insert 23 0 24
create 25 box
set 25 key="more"
insert 23 1 25
create 26 button fallback=box
insert 25 0 26
create 29 list_rest fallback=box
insert 20 2 29
"#;

#[test]
fn a_disclosure_shows_and_hides_a_container_a_list_and_a_row() {
    let mut p = Page::of(SCROLLED);
    assert_eq!(p.hidden(), [10, 20, 21, 25]);
    // A container is not in the order of the focus itself: whether it takes it follows from how
    // much of it shows, which nothing here knows.
    assert_eq!(p.focus_order(), [2, 3, 4]);
    for (disclosure, hidden, focus) in [
        (2, &[20, 21, 25][..], &[2, 3, 4][..]),
        (3, &[21, 25], &[2, 3, 4, 24]),
        (24, &[21], &[2, 3, 4, 24, 26]),
        (4, &[], &[2, 3, 4, 22, 24, 26]),
        (2, &[10], &[2, 3, 4]),
    ] {
        p.act(Action::Activate(id(disclosure))).unwrap();
        assert_eq!(p.hidden(), hidden, "{disclosure}");
        assert_eq!(p.focus_order(), focus, "{disclosure}");
    }
    assert!(!p.controls.is_shown(&p.tree, id(20)));
}

#[test]
fn a_disclosure_comes_and_goes_with_the_row_that_has_what_it_toggles() {
    let mut p = Page::of(SCROLLED);
    p.act(Action::Activate(id(24))).unwrap();
    // One outside the row is left with nothing to toggle.
    assert_eq!(
        p.patch("remove 21").unwrap_err().kind,
        ErrorKind::BadToggle {
            node: id(4),
            why: ToggleError::Missing
        }
    );
    p.patch("remove 23").unwrap();
    assert_eq!(p.hidden(), [10, 20, 21]);
    // The row comes back, as its page writes it: it is another node, that nobody opened.
    p.patch(
        "create 33 row fallback=box
         set 33 row_index=1
         insert 20 1 33
         create 34 disclosure fallback=box
         set 34 toggles=\"more\"
         insert 33 0 34
         create 35 box
         set 35 key=\"more\"
         insert 33 1 35",
    )
    .unwrap();
    assert_eq!(p.hidden(), [10, 20, 21, 35]);
}

#[test]
fn what_is_open_among_what_scrolls_stays_when_the_page_is_started_again() {
    let mut p = Page::of(SCROLLED);
    for disclosure in [2, 3, 4, 24] {
        p.act(Action::Activate(id(disclosure))).unwrap();
    }
    // Rows and lists come from the page: what is open among them is nothing the user entered.
    assert!(!p.controls.has_entries());
    let entered = p.controls.entered(&p.tree).unwrap();
    // The fresh page holds the first row alone.
    let mut fresh = page(SCROLLED);
    patch(&mut fresh, "remove 23", &Limits::DEFAULT).unwrap();
    let again = p.controls.restarted(&p.tree, &fresh);
    assert_eq!(again.controls.hidden(&fresh), BTreeSet::new());
    let apart = Controls::restarted_from(&entered, &fresh, &Limits::DEFAULT).unwrap();
    assert_eq!(apart.controls, again.controls);
    assert_eq!((again.left, apart.left), (vec![], vec![]));
}

#[test]
fn what_scrolls_has_the_styles_of_states_as_any_box() {
    let mut t = page(SCROLLED);
    for n in [10, 20, 21, 29] {
        let styled = format!("set {n} hover_background=#eeeeeeff focus_opacity=90");
        patch(&mut t, &styled, &Limits::DEFAULT).unwrap();
        let node = t.get(id(n)).unwrap();
        let hovered = StateStyle::laid(node.kind(), node.props(), |s| s == State::Hover);
        assert_eq!(hovered.background, Some(Color::from_rgba(0xeeee_eeff)));
        let out = html::tree(&t);
        let (_, tag) = out
            .split_once(&format!("<div data-rweb-node=\"{n}\""))
            .unwrap();
        let (tag, _) = tag.split_once('>').unwrap();
        let css = "--rweb-hover-background:#eeeeee;--rweb-focus-opacity:90%;";
        assert!(tag.contains(css), "{tag}");
    }
}

// ---- the quiet time of a text input ---------------------------------------------------------

/// A form of a text input that waits for a quiet time (2), one that does not (3), a button (4), a
/// disabled one (5), one that submits (6), a checkbox (7), and an open disclosure (8) of a box (9)
/// with another input that waits (10).
const TYPED: &str = r#"
create 1 form fallback=box
set 1 key="search"
root 1
create 2 text_input fallback=text
set 2 name="q" report=edit quiet_time=300
insert 1 0 2
create 3 text_input fallback=text
set 3 name="r" report=edit
insert 1 1 3
create 4 button fallback=box
set 4 clickable=true
insert 1 2 4
create 5 button fallback=box
set 5 clickable=true disabled=true
insert 1 3 5
create 6 button fallback=box
set 6 submits=true
insert 1 4 6
create 7 checkbox fallback=box
insert 1 5 7
create 8 disclosure fallback=box
set 8 checked=true toggles="more"
insert 1 6 8
create 9 box
set 9 key="more"
insert 1 7 9
create 10 text_input fallback=text
set 10 report=edit quiet_time=300
insert 9 0 10
"#;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

impl Page {
    /// The reader's clock says `at`, in milliseconds: the text reported then.
    fn tick(&mut self, at: u64) -> Vec<(u32, u32, String)> {
        let events = self.controls.tick(&self.tree, ms(at));
        events.into_iter().map(value).collect()
    }

    /// The user types `text` in input `n`.
    fn types(&mut self, n: u32, text: &str) -> Vec<(u32, u32, String)> {
        let text = text.to_owned();
        let events = self.act(Action::Edit { node: id(n), text }).unwrap();
        events.into_iter().map(value).collect()
    }

    fn next(&self) -> Option<Duration> {
        self.controls.next_report(&self.tree)
    }

    /// The page, at time 0, the user having typed `"ab"` in input `n`, which waits.
    fn typed_in(n: u32) -> Self {
        let mut p = Self::of(TYPED);
        assert_eq!(p.tick(0), []);
        p.act(Action::Focus(id(n))).unwrap();
        assert_eq!(p.types(n, "ab"), []);
        p
    }
}

/// A value report's node, count and text.
fn value(event: Event) -> (u32, u32, String) {
    match event {
        Event::Value { node, edits, value } => (node.get(), edits, value),
        other => panic!("no report of a value: {other:?}"),
    }
}

fn typed(n: u32, edits: u32, text: &str) -> (u32, u32, String) {
    (n, edits, text.to_owned())
}

#[test]
fn a_report_waits_until_the_user_has_not_typed_for_the_quiet_time_and_goes_once() {
    let mut p = Page::typed_in(2);
    assert_eq!(p.next(), Some(ms(300)));
    assert_eq!(p.tick(299), []);
    // Typing again starts it again.
    assert_eq!(p.types(2, "abc"), []);
    assert_eq!(p.next(), Some(ms(599)));
    assert_eq!(p.tick(598), []);
    // A clock that goes back is the one it was.
    assert_eq!(p.tick(10), []);
    assert_eq!(p.types(2, "abcd"), []);
    assert_eq!(p.next(), Some(ms(898)));
    assert_eq!(p.tick(898), [typed(2, 3, "abcd")]);
    assert_eq!(p.next(), None);
    assert_eq!(p.tick(5000), []);
    assert_eq!(p.act(Action::Blur), Ok(vec![]));
}

#[test]
fn what_the_page_hears_next_comes_after_the_report_that_waits() {
    let reported = Event::Value {
        node: id(2),
        edits: 1,
        value: "ab".into(),
    };
    for (action, kind) in [
        (Action::Blur, None),
        (Action::Focus(id(3)), None),
        (Action::Enter(id(2)), Some("submit")),
        (Action::Activate(id(6)), Some("submit")),
        (Action::Activate(id(4)), Some("click")),
        (Action::Toggle(id(7)), Some("change")),
    ] {
        let mut p = Page::typed_in(2);
        let events = p.act(action.clone()).unwrap();
        assert_eq!(events[0], reported, "{action:?}");
        let rest: Vec<&str> = events[1..]
            .iter()
            .map(|e| match e {
                Event::Submit { .. } => "submit",
                Event::Click { .. } => "click",
                Event::Change { .. } => "change",
                _ => "another",
            })
            .collect();
        assert_eq!(rest, Vec::from_iter(kind), "{action:?}");
        // It went: nothing waits, and nothing goes twice.
        assert_eq!(p.next(), None, "{action:?}");
        assert_eq!(p.tick(1000), [], "{action:?}");
    }
    // Enter where no button submits is still the end of typing.
    let mut p = Page::typed_in(2);
    p.patch("remove 6").unwrap();
    assert_eq!(p.act(Action::Enter(id(2))), Ok(vec![reported]));
}

#[test]
fn what_the_page_does_not_hear_leaves_the_report_waiting() {
    let mut p = Page::typed_in(2);
    // Opened and closed without the page, and what the page refuses.
    assert_eq!(p.act(Action::Toggle(id(8))), Ok(vec![]));
    let disabled = p.act(Action::Activate(id(5)));
    assert_eq!(disabled, Err(ControlError::Disabled(id(5))));
    assert_eq!(p.act(Action::Focus(id(2))), Ok(vec![]));
    assert_eq!(p.next(), Some(ms(300)));
    // A disclosure that hides the input ends the typing in it.
    let mut p = Page::typed_in(10);
    let events = p.act(Action::Toggle(id(8))).unwrap();
    assert_eq!(
        Vec::from_iter(events.into_iter().map(value)),
        [typed(10, 1, "ab")]
    );
    assert_eq!(p.next(), None);
}

#[test]
fn nothing_is_reported_while_an_input_method_composes() {
    let mut p = Page::typed_in(2);
    let compose = |active| Action::Compose {
        node: id(2),
        active,
    };
    p.act(compose(true)).unwrap();
    assert_eq!(p.next(), None);
    assert_eq!(p.tick(400), []);
    // It ended without a text: what waited is due.
    p.act(compose(false)).unwrap();
    assert_eq!(p.tick(400), [typed(2, 1, "ab")]);
}

#[test]
fn a_report_that_waits_follows_what_the_page_declares_now() {
    // The quiet time is gone, or the input can no longer have the focus: nobody waits for it.
    for change in [
        "clear 2 quiet_time",
        "set 2 disabled=true",
        "set 2 quiet_time=0",
    ] {
        let mut p = Page::typed_in(2);
        p.patch(change).unwrap();
        assert_eq!(p.next(), Some(ms(0)), "{change}");
        assert_eq!(p.tick(1), [typed(2, 1, "ab")], "{change}");
    }
    // Typing on then is one report, the newest.
    let mut p = Page::typed_in(2);
    p.patch("clear 2 quiet_time").unwrap();
    assert_eq!(p.types(2, "abc"), [typed(2, 2, "abc")]);
    // Another input under the same id is one nobody typed in.
    let mut p = Page::typed_in(2);
    p.apply(
        BatchKind::Snapshot,
        "create 2 text_area fallback=text\nset 2 report=edit quiet_time=300\nroot 2",
    )
    .unwrap();
    assert_eq!(p.next(), None);
    // A longer one counts from the same edit.
    let mut p = Page::typed_in(2);
    p.patch("set 2 quiet_time=1000").unwrap();
    assert_eq!(p.next(), Some(ms(1000)));
    // It reports another way, or is gone.
    for (change, on_blur) in [
        ("set 2 report=done", vec![typed(2, 1, "ab")]),
        ("clear 2 report", vec![]),
        ("remove 2", vec![]),
    ] {
        let mut p = Page::typed_in(2);
        p.patch(change).unwrap();
        assert_eq!(p.next(), None, "{change}");
        assert_eq!(p.tick(1000), [], "{change}");
        let left = p.act(Action::Blur).unwrap();
        assert_eq!(
            Vec::from_iter(left.into_iter().map(value)),
            on_blur,
            "{change}"
        );
        assert_eq!(p.next(), None, "{change}");
    }
    // What the page writes meanwhile saw none of it, and is dropped.
    let mut p = Page::typed_in(2);
    assert_eq!(p.patch("text 2 \"page\"").unwrap(), [(id(2), Write::Stale)]);
    assert_eq!(p.tick(300), [typed(2, 1, "ab")]);
}

#[test]
fn an_input_nobody_waits_for_reports_at_once() {
    // No quiet time, not the one the user is in, and a reader that never said what time it is.
    let mut p = Page::of(TYPED);
    p.tick(0);
    p.act(Action::Focus(id(3))).unwrap();
    assert_eq!(p.types(3, "a"), [typed(3, 1, "a")]);
    assert_eq!(p.types(2, "a"), [typed(2, 1, "a")]);
    let mut p = Page::of(TYPED);
    p.act(Action::Focus(id(2))).unwrap();
    assert_eq!(p.types(2, "a"), [typed(2, 1, "a")]);
}

#[test]
fn what_was_typed_before_the_page_runs_does_not_wait() {
    let mut p = Page::with(TYPED, Controls::waiting());
    p.tick(0);
    p.act(Action::Focus(id(2))).unwrap();
    assert_eq!(p.types(2, "a"), []);
    assert_eq!(p.next(), None);
    let due = p.controls.takeover(&p.tree);
    assert_eq!(
        Vec::from_iter(due.into_iter().map(value)),
        [typed(2, 1, "a")]
    );
    // From then on it does; and a page that is gone is told nothing, the one after it all.
    assert_eq!(p.types(2, "ab"), []);
    p.controls = p.controls.clone().without_page();
    assert_eq!((p.next(), p.tick(1000)), (None, vec![]));
    let due = p.controls.takeover(&p.tree);
    assert_eq!(
        Vec::from_iter(due.into_iter().map(value)),
        [typed(2, 2, "ab")]
    );
}

#[test]
fn a_quiet_time_is_bounded() {
    let mut t = page(TYPED);
    let max = MAX_QUIET_TIME;
    patch(&mut t, &format!("set 2 quiet_time={max}"), &Limits::DEFAULT).unwrap();
    assert_eq!(
        refused(&mut t, &format!("set 2 quiet_time={}", max + 1)),
        ErrorKind::OutOfRange {
            prop: Prop::QuietTime,
            value: max + 1,
            min: 0,
            max
        }
    );
}

// ---- keys -----------------------------------------------------------------------------------

/// Nodes of each kind a key may activate, and some it may not. `k` is bound by a disabled button
/// (2), a hidden one (4) and two the user can use (5, 6).
const KEYED: &str = r#"
create 1 box
set 1 shortcut="x"
root 1
create 2 button fallback=box
set 2 clickable=true disabled=true shortcut="k"
insert 1 0 2
create 3 box
set 3 key="more"
insert 1 1 3
create 4 button fallback=box
set 4 clickable=true shortcut="k"
insert 3 0 4
create 5 button fallback=box
set 5 clickable=true shortcut="k"
insert 1 2 5
create 6 box
set 6 clickable=true shortcut="k"
insert 1 3 6
create 7 disclosure fallback=box
set 7 toggles="more" shortcut="?"
insert 1 4 7
create 8 checkbox fallback=box
set 8 shortcut="secondary-shift-k"
insert 1 5 8
create 9 link_box fallback=box
set 9 href="/a" shortcut="shift-a"
insert 1 6 9
create 10 text_input fallback=text
set 10 shortcut="f"
insert 1 7 10
create 11 select fallback=box
set 11 shortcut="f"
insert 1 8 11
create 12 button fallback=box
set 12 clickable=true shortcut="secondary-enter"
insert 1 9 12
"#;

/// A key pressed with the modifiers of `held`: `^` secondary, `+` shift, `*` any other.
fn stroke<'a>(held: &str, key: &'a str) -> Keystroke<'a> {
    Keystroke {
        key,
        secondary: held.contains('^'),
        shift: held.contains('+'),
        other: held.contains('*'),
    }
}

impl Page {
    /// The node a key activates now.
    fn key(&self, held: &str, key: &str) -> Option<u32> {
        self.controls
            .shortcut(&self.tree, &stroke(held, key))
            .map(NodeId::get)
    }
}

#[test]
fn a_page_may_bind_no_key_somebody_else_does_something_with() {
    let mut t = page(KEYED);
    let mut set = |chord: &str| {
        patch(
            &mut t,
            &format!("set 5 shortcut={chord:?}"),
            &Limits::DEFAULT,
        )
        .map_err(|e| e.kind)
    };
    for (chord, owner) in RESERVED_KEYS {
        assert_eq!(
            set(chord),
            Err(ErrorKind::BadShortcut {
                why: ShortcutError::Reserved(owner)
            }),
            "{chord}"
        );
    }
    // The browser scrolls with these.
    for chord in [
        "up",
        "down",
        "pageup",
        "pagedown",
        "space",
        "shift-space",
        "home",
        "end",
        "secondary-up",
        "secondary-down",
    ] {
        let owner = RESERVED_KEYS.iter().find(|(c, _)| *c == chord);
        assert_eq!(owner, Some(&(chord, KeyOwner::Page)));
    }
    // Every other key of the lists may be bound, in each of its forms.
    let mut free = 0;
    for held in ["", "shift-", "secondary-", "secondary-shift-"] {
        let typed: &[&str] = if held.contains("shift-") {
            &[]
        } else {
            &TYPED_SHORTCUT_KEYS
        };
        for key in SHORTCUT_KEYS.iter().chain(typed) {
            let chord = format!("{held}{key}");
            if !RESERVED_KEYS.iter().any(|(c, _)| *c == chord) {
                assert_eq!(set(&chord), Ok(()), "{chord}");
                free += 1;
            }
        }
    }
    assert!(free > 0);
    for bad in [
        "",
        "-",
        "secondary-",
        "shift-",
        "k-",
        " k",
        "K",
        "kk",
        "f1",
        "alt-k",
        "ctrl-k",
        "cmd-k",
        "shift-secondary-k",
        "secondary-secondary-k",
        "shift-shift-k",
        "shift-1",
        "secondary-shift-/",
        "secondary-T",
        "é",
    ] {
        assert_eq!(
            set(bad),
            Err(ErrorKind::BadShortcut {
                why: ShortcutError::Malformed
            }),
            "{bad:?}"
        );
    }
}

#[test]
fn a_key_is_its_modifiers_and_what_it_types() {
    let is =
        |chord: &str, held: &str, key: &str| Shortcut::parse(chord).unwrap().is(&stroke(held, key));
    for (chord, held, key) in [
        ("k", "", "k"),
        // Caps lock types the letter in upper case, and shift says so itself.
        ("k", "", "K"),
        ("shift-k", "+", "K"),
        ("secondary-k", "^", "k"),
        ("secondary-shift-k", "^+", "K"),
        ("secondary-enter", "^", "Enter"),
        // Which keys type a character depends on the keyboard.
        ("?", "+", "?"),
        ("?", "", "?"),
        ("1", "+", "1"),
        ("secondary-/", "^+", "/"),
    ] {
        assert!(is(chord, held, key), "{chord} is {held}{key}");
        assert!(!is(chord, &format!("{held}*"), key), "{chord} with another");
    }
    for (chord, held, key) in [
        ("k", "", "j"),
        ("k", "+", "K"),
        ("k", "^", "k"),
        ("shift-k", "", "k"),
        ("secondary-k", "", "k"),
        ("secondary-k", "^+", "K"),
        ("secondary-shift-k", "^", "k"),
        ("/", "^", "/"),
        ("k", "", "kk"),
        ("k", "", ""),
    ] {
        assert!(!is(chord, held, key), "{chord} is not {held}{key}");
    }
}

#[test]
fn a_key_activates_the_first_node_that_binds_it_and_the_user_can_use() {
    let mut p = Page::of(KEYED);
    // Not what is disabled, nor what is hidden.
    assert_eq!(p.key("", "k"), Some(5));
    p.act(Action::Toggle(id(7))).unwrap();
    assert_eq!(p.key("", "k"), Some(4));
    p.act(Action::Toggle(id(7))).unwrap();
    p.patch("set 5 pending=true").unwrap();
    assert_eq!(p.key("", "k"), Some(6));
    p.patch("set 6 clickable=false").unwrap();
    assert_eq!(p.key("", "k"), None);
    // Of each kind that takes a press, and of no other.
    assert_eq!(p.key("+", "?"), Some(7));
    assert_eq!(p.key("^+", "K"), Some(8));
    assert_eq!(p.key("+", "A"), Some(9));
    assert_eq!(p.key("^", "Enter"), Some(12));
    assert_eq!(p.key("", "f"), None);
    assert_eq!(p.key("", "x"), None);
    assert_eq!(p.key("", "z"), None);
    // The page takes it away.
    p.patch("clear 12 shortcut").unwrap();
    assert_eq!(p.key("^", "Enter"), None);
}

#[test]
fn a_key_that_types_activates_nothing_where_the_user_types() {
    let mut p = Page::of(KEYED);
    for (focused, types) in [(10, true), (11, true), (5, false), (8, false)] {
        p.act(Action::Focus(id(focused))).unwrap();
        assert_eq!(p.key("", "k").is_none(), types, "{focused}");
        assert_eq!(p.key("+", "?").is_none(), types, "{focused}");
        assert_eq!(p.key("^", "Enter"), Some(12), "{focused}");
        assert_eq!(p.key("^+", "K"), Some(8), "{focused}");
    }
    p.act(Action::Focus(id(10))).unwrap();
    let node = id(10);
    p.act(Action::Compose { node, active: true }).unwrap();
    assert_eq!(p.key("^", "Enter"), None);
    p.act(Action::Compose {
        node,
        active: false,
    })
    .unwrap();
    assert_eq!(p.key("^", "Enter"), Some(12));
}

#[test]
fn the_keys_of_a_tree_are_bounded_exactly() {
    let mut t = page(KEYED);
    let limits = Limits {
        max_shortcuts: 11,
        ..Limits::DEFAULT
    };
    // Setting a key it has already is no other key.
    patch(&mut t, "set 5 shortcut=\"j\"", &limits).unwrap();
    assert_eq!(
        patch(&mut t, "set 3 shortcut=\"j\"", &limits)
            .unwrap_err()
            .kind,
        ErrorKind::TooManyShortcuts {
            shortcuts: 12,
            limit: 11
        }
    );
    patch(&mut t, "clear 5 shortcut\nset 3 shortcut=\"j\"", &limits).unwrap();
    patch(&mut t, "remove 12\nset 5 shortcut=\"j\"", &limits).unwrap();
}

#[test]
fn a_key_is_said_where_the_page_is_read_aloud() {
    let t = page(KEYED);
    let html = html::tree(&t);
    let said = |n: u32| {
        let at = html.find(&format!("data-rweb-node=\"{n}\"")).unwrap();
        // The element's own tag, and an input's that starts it.
        let end = html[at..].find("</").map_or(html.len(), |e| at + e);
        let own = &html[at..end];
        let next = own[1..].find("data-rweb-node").map_or(own.len(), |e| e + 1);
        let own = &own[..next];
        own.split("aria-keyshortcuts=\"")
            .nth(1)
            .map(|v| v.split('"').next().unwrap().to_owned())
    };
    assert_eq!(said(5).as_deref(), Some("K"));
    assert_eq!(said(6).as_deref(), Some("K"));
    assert_eq!(said(7).as_deref(), Some("?"));
    assert_eq!(
        said(8).as_deref(),
        Some("Control+Shift+K Meta+Shift+K"),
        "{html}"
    );
    assert_eq!(said(9).as_deref(), Some("Shift+A"));
    assert_eq!(said(12).as_deref(), Some("Control+Enter Meta+Enter"));
    // What no key activates says none.
    for n in [1, 10, 11] {
        assert_eq!(said(n), None, "{n}");
    }
    assert!(!html.contains("accesskey"));
}

// ---- a reader of an earlier level -----------------------------------------------------------

/// The operations that build `tree`, as a reader of a level before the behaviours reads them:
/// each element and property it does not know with a tag no level knows, which it skips as its
/// rules say.
fn as_older(tree: &Tree) -> Tree {
    let ops: Vec<Op> = tree
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if element >= Element::Disclosure.tag() => Op::Create {
                id,
                element: element + 1000,
                fallback,
            },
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

#[test]
fn a_reader_that_does_not_know_a_disclosure_shows_its_label_and_what_it_toggles() {
    let older = as_older(&page(DISCLOSED));
    assert_eq!(
        html::tree(&older),
        "<div data-rweb-node=\"1\" class=\"rweb-box\" \
         style=\"display:flex;flex-direction:column;\">\
         <div data-rweb-node=\"2\" class=\"rweb-box\">Details</div>\
         <div data-rweb-node=\"4\" class=\"rweb-box\" data-rweb-id=\"panel\">Sent on Monday\
         <input data-rweb-node=\"6\" class=\"rweb-input\" type=\"text\" name=\"note\" value=\"\">\
         <div data-rweb-node=\"7\" class=\"rweb-box\">More</div>\
         <p data-rweb-node=\"9\" class=\"rweb-text\" style=\"margin:0;\" \
         data-rweb-id=\"more\">By road</p></div>\
         <button data-rweb-node=\"11\" class=\"rweb-button\" type=\"button\"></button></div>"
    );
    assert_eq!(older.toggles().count(), 0);
}

#[test]
fn a_reader_that_does_not_know_a_quiet_time_reports_each_edit() {
    let mut p = Page::typed_in(2);
    p.tree = as_older(&p.tree);
    p.controls = Controls::new();
    let snapshot = p.tree.snapshot();
    let mut tree = Tree::new();
    p.controls
        .apply(&mut tree, BatchKind::Snapshot, &snapshot, &Limits::DEFAULT)
        .unwrap();
    p.tick(0);
    p.act(Action::Focus(id(2))).unwrap();
    assert_eq!(p.types(2, "a"), [typed(2, 1, "a")]);
}

#[test]
fn a_reader_that_does_not_know_a_key_does_nothing_on_it() {
    let mut p = Page::of(KEYED);
    p.tree = as_older(&p.tree);
    assert_eq!(p.key("", "k"), None);
    assert!(!html::tree(&p.tree).contains("aria-keyshortcuts"));
    // The button is there, and does what it does.
    assert_eq!(
        p.act(Action::Activate(id(5))),
        Ok(vec![Event::Click { node: id(5) }])
    );
}
