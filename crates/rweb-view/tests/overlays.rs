//! Dialogs, popovers and menus (`docs/VIEW.md`, section 18): what a tree accepts of them, which
//! are open, where the focus is, what a key does and where a popover goes. One test per rule: each
//! fails without its code.

use rweb_view::behaviour::Keystroke;
use rweb_view::overlay::{
    ItemKind, Overlay, OverlayError, OverlayKey, OverlayKind, Rect, item, place, tooltip,
};
use rweb_view::url::Url;
use rweb_view::vocab::{Report, Side, SideAlign};
use rweb_view::{
    Action, BatchKind, ControlError, ControlValue, Controls, Desc, DescContent, Element, ErrorKind,
    Event, Focus, Limits, NodeId, NodeKind, Op, Producer, Prop, Props, Tree, Value, decode, encode,
    html,
};

// ---- a page and its user --------------------------------------------------------------------

fn el(element: Element, key: &str, more: &[(Prop, Value)], children: Vec<Desc>) -> Desc {
    let mut props = Props::new();
    props.set_key(key);
    for (prop, v) in more {
        props.set(*prop, v.clone()).unwrap();
    }
    Desc {
        kind: NodeKind::Known(element),
        props,
        content: DescContent::Children(children),
    }
}

fn on(prop: Prop) -> (Prop, Value) {
    (prop, Value::Bool(true))
}

fn text(prop: Prop, v: &str) -> (Prop, Value) {
    (prop, Value::String(v.to_owned()))
}

fn button(key: &str, more: &[(Prop, Value)]) -> Desc {
    let more = [&[on(Prop::Clickable)], more].concat();
    el(Element::Button, key, &more, vec![Desc::text(key)])
}

/// A disclosure `key` that toggles `target`, and tells the page.
fn opens(key: &str, target: &str) -> Desc {
    let report = (Prop::Report, Value::Report(Report::Edit));
    let more = [text(Prop::Toggles, target), report];
    el(Element::Disclosure, key, &more, vec![Desc::text(key)])
}

/// `desc` as the page writes it when it has it open.
fn open(mut desc: Desc) -> Desc {
    desc.props.set_checked(true);
    desc
}

fn input(key: &str) -> Desc {
    let mut d = el(Element::TextInput, key, &[], vec![]);
    d.props.set_report(Report::Done);
    d.content = DescContent::Text(String::new());
    d
}

fn boxed(key: &str, children: Vec<Desc>) -> Desc {
    el(Element::Box, key, &[], children)
}

/// A page with one of each: a dialog that asks, with a popover of its own; a menu with an item of
/// each kind, one of them a menu and one a dialog; and a popover beside another node than what
/// opens it.
fn shop() -> Vec<Desc> {
    vec![
        opens("cancel", "ask"),
        el(
            Element::Dialog,
            "ask",
            &[],
            vec![
                Desc::text("Cancel the order?"),
                input("why"),
                opens("more", "policy"),
                el(
                    Element::Popover,
                    "policy",
                    &[],
                    vec![button("read", &[on(Prop::Closes)])],
                ),
                button("yes", &[on(Prop::Closes)]),
                button("wait", &[]),
            ],
        ),
        opens("actions", "menu"),
        el(
            Element::Menu,
            "menu",
            &[],
            vec![
                button("edit", &[]),
                button("archive", &[(Prop::Disabled, Value::Bool(true))]),
                boxed(
                    "group",
                    vec![el(Element::Checkbox, "pin", &[], vec![Desc::text("Pin")])],
                ),
                opens("share", "ways"),
                opens("delete", "sure"),
            ],
        ),
        el(
            Element::Menu,
            "ways",
            &[(Prop::Side, Value::Side(Side::Right))],
            vec![button("mail", &[]), button("link", &[])],
        ),
        el(
            Element::Dialog,
            "sure",
            &[on(Prop::MustAnswer)],
            vec![button("ok", &[on(Prop::Closes)])],
        ),
        opens("hint", "tip"),
        input("code"),
        el(
            Element::Popover,
            "tip",
            &[text(Prop::Anchor, "code")],
            vec![button("got it", &[])],
        ),
        button("outside", &[]),
    ]
}

struct Page {
    producer: Producer,
    tree: Tree,
    controls: Controls,
}

impl Page {
    fn new(children: Vec<Desc>) -> Self {
        let mut page = Self {
            producer: Producer::new(Limits::DEFAULT),
            tree: Tree::new(),
            controls: Controls::new(),
        };
        page.draw(children);
        page
    }

    fn draw(&mut self, children: Vec<Desc>) {
        let made = self.producer.render(&boxed("page", children)).unwrap();
        self.controls
            .apply_ops(&mut self.tree, made.kind, &made.ops, &Limits::DEFAULT)
            .unwrap();
    }

    /// The page takes what it was told of control `key` last.
    fn hears(&mut self, key: &str) {
        let id = self.id(key);
        let control = self.controls.get(id).unwrap();
        let (edits, value) = (control.edits(), control.value().clone());
        assert!(self.producer.saw(id, edits, &value).unwrap());
    }

    fn id(&self, key: &str) -> NodeId {
        let found = |(id, n, _): (NodeId, &rweb_view::Node, usize)| {
            (n.props().key() == Some(key)).then_some(id)
        };
        self.tree
            .walk()
            .find_map(found)
            .unwrap_or_else(|| panic!("no node `{key}`"))
    }

    fn key(&self, id: NodeId) -> &str {
        self.tree
            .get(id)
            .and_then(|n| n.props().key())
            .unwrap_or("")
    }

    fn try_act(&mut self, action: Action) -> Result<Vec<String>, ControlError> {
        let events = self.controls.act(&self.tree, action, &Limits::DEFAULT)?;
        Ok(events.iter().map(|e| self.said(e)).collect())
    }

    /// What the page hears of `action`, each event as `click yes` or `cancel on 1`.
    fn act(&mut self, action: Action) -> Vec<String> {
        self.try_act(action).unwrap_or_else(|e| panic!("{e}"))
    }

    fn said(&self, event: &Event) -> String {
        match event {
            Event::Click { node } => format!("click {}", self.key(*node)),
            Event::Change { node, edits, value } => {
                let on = if value.checked() == Some(true) {
                    "on"
                } else {
                    "off"
                };
                format!("{} {on} {edits}", self.key(*node))
            }
            Event::Value { node, value, .. } => format!("{} = {value}", self.key(*node)),
            other => format!("{other:?}"),
        }
    }

    fn toggle(&mut self, key: &str) -> Vec<String> {
        self.act(Action::Toggle(self.id(key)))
    }

    fn activate(&mut self, key: &str) -> Vec<String> {
        self.act(Action::Activate(self.id(key)))
    }

    fn focus(&mut self, key: &str) {
        self.act(Action::Focus(self.id(key)));
    }

    /// What `key` pressed does; `None` when no overlay takes it.
    fn press_key(&mut self, key: &str) -> Option<Vec<String>> {
        let key = OverlayKey::named(key).expect("a key of an overlay");
        let action = self.controls.overlay_key(&self.tree, key)?;
        Some(self.act(action))
    }

    /// The overlays that are open, the last opened last.
    fn open(&self) -> Vec<&str> {
        self.controls.open_overlays().map(|o| self.key(o)).collect()
    }

    fn focused(&self) -> &str {
        self.controls.focus().node().map_or("", |n| self.key(n))
    }

    fn order(&self) -> Vec<&str> {
        let order = self.controls.focus_order(&self.tree);
        order.into_iter().map(|n| self.key(n)).collect()
    }
}

// ---- open and closed ------------------------------------------------------------------------

#[test]
fn a_dialog_opens_and_closes_through_its_disclosure_and_takes_the_focus_and_gives_it_back() {
    let mut page = Page::new(shop());
    assert_eq!(page.open(), [""; 0]);
    page.focus("cancel");
    assert_eq!(page.toggle("cancel"), ["cancel on 1"]);
    assert_eq!(page.open(), ["ask"]);
    assert!(page.controls.is_shown(&page.tree, page.id("yes")));
    // To the first node in it that can have it.
    assert_eq!(page.focused(), "why");
    assert_eq!(
        page.press_key("escape"),
        Some(vec!["cancel off 2".to_owned()])
    );
    assert_eq!(page.open(), [""; 0]);
    assert_eq!(page.focused(), "cancel");
    // A page that does not ask hears nothing: no round trip is needed for any of it.
    let mut silent = shop();
    silent[0].props.remove(Prop::Report);
    page.draw(silent);
    assert_eq!(page.toggle("cancel"), [""; 0]);
    assert_eq!(page.act(Action::Dismiss(page.id("ask"))), [""; 0]);
    assert_eq!(page.controls.get(page.id("cancel")).unwrap().edits(), 4);
}

#[test]
fn nothing_outside_the_dialog_that_is_open_can_be_used() {
    let mut page = Page::new(shop());
    page.toggle("cancel");
    assert_eq!(page.order(), ["why", "more", "yes", "wait"]);
    let outside = page.id("outside");
    assert!(page.controls.is_inert(&page.tree, outside));
    assert!(page.controls.is_inert(&page.tree, page.id("page")));
    assert!(!page.controls.is_inert(&page.tree, page.id("ask")));
    let code = page.id("code");
    for action in [
        Action::Focus(outside),
        Action::Activate(outside),
        Action::Toggle(page.id("hint")),
        Action::Enter(code),
        Action::Edit {
            node: code,
            text: "x".into(),
        },
    ] {
        let node = match &action {
            Action::Edit { node, .. } | Action::Toggle(node) => *node,
            Action::Focus(node) | Action::Activate(node) | Action::Enter(node) => *node,
            _ => unreachable!(),
        };
        assert_eq!(page.try_act(action), Err(ControlError::Inert(node)));
    }
    // A press on what is behind it does nothing to it either.
    assert_eq!(page.act(Action::Press(Some(outside))), [""; 0]);
    assert_eq!(page.open(), ["ask"]);
    // Nor does one in the dialog close a popover the page has open behind it.
    let mut both = shop();
    for i in [0, 6] {
        both[i].props.set_checked(true);
    }
    let mut page = Page::new(both);
    assert_eq!(page.open(), ["ask", "tip"]);
    assert_eq!(page.act(Action::Press(Some(page.id("yes")))), [""; 0]);
    assert_eq!(page.open(), ["ask", "tip"]);
}

#[test]
fn of_two_dialogs_only_the_last_that_opened_can_be_used() {
    let mut page = Page::new(vec![
        opens("first", "one"),
        el(
            Element::Dialog,
            "one",
            &[],
            vec![button("no", &[]), opens("second", "two")],
        ),
        el(Element::Dialog, "two", &[], vec![button("yes", &[])]),
    ]);
    page.toggle("first");
    page.focus("second");
    page.toggle("second");
    assert_eq!(
        (page.open(), page.order()),
        (vec!["one", "two"], vec!["yes"])
    );
    assert_eq!(page.controls.modal(&page.tree), Some(page.id("two")));
    let (no, yes) = (page.id("no"), page.id("yes"));
    assert!(page.controls.is_inert(&page.tree, no));
    assert!(!page.controls.can_focus(&page.tree, no));
    assert!(page.controls.can_focus(&page.tree, yes));
    assert_eq!(
        page.try_act(Action::Activate(no)),
        Err(ControlError::Inert(no))
    );
    // Escape closes them one by one, and the focus goes back the way it came.
    page.press_key("escape");
    assert_eq!((page.open(), page.focused()), (vec!["one"], "second"));
    assert!(page.controls.can_focus(&page.tree, no));
    page.press_key("escape");
    assert_eq!((page.open(), page.focused()), (vec![], "first"));
}

#[test]
fn an_input_the_focus_leaves_with_a_dialog_says_what_was_typed_first() {
    let mut page = Page::new(shop());
    let edit = |page: &Page, key: &str, text: &str| Action::Edit {
        node: page.id(key),
        text: text.to_owned(),
    };
    // One that is closed with the input in it.
    page.toggle("cancel");
    assert_eq!(page.act(edit(&page, "why", "late")), [""; 0]);
    let closed = page.press_key("escape").unwrap();
    assert_eq!(closed, ["why = late", "cancel off 2"]);
    // One that opens over it, by a key the page binds.
    page.focus("code");
    page.act(edit(&page, "code", "7"));
    assert_eq!(page.toggle("cancel"), ["code = 7", "cancel on 3"]);
}

#[test]
fn a_key_a_page_binds_activates_nothing_outside_the_dialog_that_is_open() {
    let mut shop = shop();
    shop.last_mut().unwrap().props.set_shortcut("k");
    let mut page = Page::new(shop);
    let stroke = Keystroke {
        key: "k",
        ..Keystroke::default()
    };
    assert_eq!(
        page.controls.shortcut(&page.tree, &stroke),
        Some(page.id("outside"))
    );
    page.toggle("cancel");
    page.focus("yes");
    assert_eq!(page.controls.shortcut(&page.tree, &stroke), None);
}

#[test]
fn a_button_that_closes_does_so_after_what_else_it_does() {
    let mut page = Page::new(shop());
    page.toggle("cancel");
    assert_eq!(page.activate("wait"), ["click wait"]);
    assert_eq!(page.open(), ["ask"]);
    assert_eq!(page.activate("yes"), ["click yes", "cancel off 2"]);
    assert_eq!((page.open(), page.focused()), (vec![], "cancel"));
    // The overlay it is in, not those around it.
    page.toggle("cancel");
    page.toggle("more");
    assert_eq!(page.open(), ["ask", "policy"]);
    assert_eq!(page.activate("read"), ["click read", "more off 2"]);
    assert_eq!(page.open(), ["ask"]);
    // Outside any it means nothing.
    let mut page = Page::new(vec![button("go", &[on(Prop::Closes)])]);
    assert_eq!(page.activate("go"), ["click go"]);
}

#[test]
fn a_form_in_a_dialog_is_sent_and_then_the_dialog_closes_with_enter_too() {
    let mut send = button("send", &[on(Prop::Submits), on(Prop::Closes)]);
    send.props.remove(Prop::Clickable);
    let form = |name: Desc| el(Element::Form, "form", &[], vec![name, send.clone()]);
    let mut name = input("name");
    name.props.set_name("name");
    let page = |name| {
        let dialog = el(Element::Dialog, "ask", &[], vec![form(name)]);
        Page::new(vec![opens("open", "ask"), dialog])
    };
    let mut page1 = page(name.clone());
    page1.toggle("open");
    let sent = page1.act(Action::Enter(page1.id("name")));
    assert!(sent[0].starts_with("Submit"), "{sent:?}");
    assert_eq!(sent[1..], ["open off 2"]);
    assert_eq!(page1.open(), [""; 0]);
    let mut page2 = page(name.clone());
    page2.toggle("open");
    assert_eq!(page2.activate("send").len(), 2);
    // Enter in what submits nothing closes nothing.
    let mut note = name;
    note.kind = NodeKind::Known(Element::TextArea);
    let mut page3 = page(note);
    page3.toggle("open");
    assert_eq!(page3.act(Action::Enter(page3.id("name"))), [""; 0]);
    assert_eq!(page3.open(), ["ask"]);
}

#[test]
fn a_dialog_that_must_be_answered_is_not_closed_by_escape() {
    let mut page = Page::new(shop());
    page.toggle("actions");
    page.activate("delete");
    assert_eq!(page.open(), ["sure"]);
    let sure = page.id("sure");
    assert_eq!(page.press_key("escape"), None);
    assert_eq!(
        page.try_act(Action::Dismiss(sure)),
        Err(ControlError::MustAnswer(sure))
    );
    assert_eq!(page.activate("ok"), ["click ok", "delete off 2"]);
    assert_eq!(
        page.try_act(Action::Dismiss(sure)),
        Err(ControlError::NotOpen(sure))
    );
}

#[test]
fn a_press_outside_a_popover_closes_it_and_one_on_what_opened_it_does_not_open_it_again() {
    let mut page = Page::new(shop());
    page.focus("hint");
    page.toggle("hint");
    // The focus stays: a popover is not in the way of the page.
    assert_eq!((page.open(), page.focused()), (vec!["tip"], "hint"));
    assert!(page.order().contains(&"outside"));
    let inside = page.id("got it");
    assert_eq!(page.act(Action::Press(Some(inside))), [""; 0]);
    // On its own disclosure (here its label): what follows closes it.
    let label = page.tree.get(page.id("hint")).unwrap().children()[0];
    assert_eq!(page.act(Action::Press(Some(label))), [""; 0]);
    assert_eq!(page.toggle("hint"), ["hint off 2"]);
    page.toggle("hint");
    let outside = page.id("outside");
    assert_eq!(page.act(Action::Press(Some(outside))), ["hint off 4"]);
    page.toggle("hint");
    assert_eq!(page.act(Action::Press(None)), ["hint off 6"]);
    assert_eq!((page.open(), page.focused()), (vec![], "hint"));
}

#[test]
fn one_popover_at_a_time_but_for_those_it_is_opened_from() {
    let mut page = Page::new(shop());
    page.toggle("hint");
    assert_eq!(page.toggle("actions"), ["hint off 2", "actions on 1"]);
    assert_eq!(page.open(), ["menu"]);
    page.toggle("share");
    assert_eq!(page.open(), ["menu", "ways"]);
    // One the page opened with it stays until the user opens another.
    let mut both = shop();
    for i in [2, 6] {
        both[i].props.set_checked(true);
    }
    let mut page = Page::new(both);
    assert_eq!(page.open(), ["menu", "tip"]);
    page.toggle("cancel");
    assert_eq!(page.open(), ["ask"]);
}

#[test]
fn a_popover_goes_with_what_it_is_beside() {
    let place = |field: Desc| {
        vec![
            opens("fold", "part"),
            boxed("part", vec![field]),
            opens("hint", "tip"),
            el(
                Element::Popover,
                "tip",
                &[text(Prop::Anchor, "code")],
                vec![],
            ),
        ]
    };
    let mut shown = place(input("code"));
    shown[0].props.set_checked(true);
    let mut page = Page::new(shown.clone());
    page.toggle("hint");
    // The user hides its anchor: it closes, and the page is told as of any closing.
    assert_eq!(page.toggle("fold"), ["fold off 1", "hint off 2"]);
    let hint = page.id("hint");
    assert_eq!(
        page.try_act(Action::Toggle(hint)),
        Err(ControlError::NoAnchor(hint))
    );
    assert_eq!(page.controls.get(hint).unwrap().edits(), 2);
    // The page hides it: it closes too, and no edit of the user's is made up.
    page.toggle("fold");
    page.toggle("hint");
    assert_eq!(page.open(), ["tip"]);
    page.hears("fold");
    page.draw(place(input("code")));
    assert_eq!(page.open(), [""; 0]);
    let control = page.controls.get(hint).unwrap();
    assert_eq!(
        (control.edits(), control.value()),
        (3, &ControlValue::Checked(false))
    );
}

#[test]
fn a_popover_goes_with_what_opened_it_too() {
    let mut page = Page::new(vec![
        open(opens("fold", "part")),
        boxed("part", vec![opens("hint", "tip")]),
        input("code"),
        el(
            Element::Popover,
            "tip",
            &[text(Prop::Anchor, "code")],
            vec![],
        ),
    ]);
    page.toggle("hint");
    assert_eq!(page.open(), ["tip"]);
    // Its anchor is still there; nothing could close it.
    assert_eq!(page.toggle("fold"), ["fold off 1", "hint off 2"]);
    assert_eq!(page.open(), [""; 0]);
}

#[test]
fn as_many_are_open_as_may_be_and_no_more() {
    let limit = Limits::DEFAULT.max_open_overlays;
    let nested = |count: usize, page_opens: bool| {
        let mut inner = vec![button("end", &[])];
        for i in (0..count).rev() {
            let mut by = opens(&format!("open {i}"), &format!("dialog {i}"));
            if page_opens {
                by = open(by);
            }
            inner = vec![by, el(Element::Dialog, &format!("dialog {i}"), &[], inner)];
        }
        boxed("page", inner)
    };
    let made = nested(limit + 1, false);
    let DescContent::Children(children) = made.content.clone() else {
        panic!()
    };
    let mut page = Page::new(children);
    for i in 0..limit {
        page.toggle(&format!("open {i}"));
    }
    let over = page.id(&format!("open {limit}"));
    assert_eq!(
        page.try_act(Action::Toggle(over)),
        Err(ControlError::TooManyOpen(over))
    );
    assert_eq!(page.open().len(), limit);
    // A page opens no more itself, in a snapshot or a patch.
    let mut producer = Producer::new(Limits::DEFAULT);
    producer.render(&nested(limit, true)).unwrap();
    let error = Producer::new(Limits::DEFAULT)
        .render(&nested(limit + 1, true))
        .unwrap_err();
    let too_many = ErrorKind::TooManyOpen {
        open: limit + 1,
        limit,
    };
    assert!(error.to_string().contains(&too_many.to_string()), "{error}");
    let mut tree = page.tree.clone();
    let open = |id| Op::Set {
        id,
        props: vec![rweb_view::PropEntry::Value(
            Prop::Checked,
            Value::Bool(true),
        )],
    };
    let ops: Vec<Op> = tree.toggles().map(|(d, _)| open(d)).collect();
    let error = tree
        .apply_patch(&encode(&ops), &Limits::DEFAULT)
        .unwrap_err();
    assert_eq!(error.kind, too_many);
}

// ---- the page's side ------------------------------------------------------------------------

#[test]
fn a_page_opens_and_closes_one_under_the_rule_of_every_write() {
    let mut page = Page::new(shop());
    page.focus("outside");
    let mut asks = shop();
    asks[0].props.set_checked(true);
    page.draw(asks);
    assert_eq!((page.open(), page.focused()), (vec!["ask"], "why"));
    page.draw(shop());
    // Back to what had the focus, not to a disclosure nobody pressed.
    assert_eq!((page.open(), page.focused()), (vec![], "outside"));
    // The user closed it since: a write that did not see it changes nothing.
    let mut asks = shop();
    asks[0].props.set_checked(true);
    page.draw(asks.clone());
    page.press_key("escape");
    asks[0].props.set_checked(false);
    page.draw(asks.clone());
    asks[0].props.set_checked(true);
    page.draw(asks.clone());
    assert_eq!(page.open(), [""; 0]);
    asks[0].props.set_checked(false);
    page.draw(asks.clone());
    page.hears("cancel");
    asks[0].props.set_checked(true);
    page.draw(asks);
    assert_eq!(page.open(), ["ask"]);
}

#[test]
fn a_dialog_the_page_takes_away_gives_the_focus_back() {
    let mut page = Page::new(shop());
    page.focus("outside");
    let with = |more: Vec<Desc>| [vec![button("outside", &[])], more].concat();
    let mut page2 = Page::new(with(vec![]));
    page2.focus("outside");
    let dialog = el(Element::Dialog, "ask", &[], vec![button("yes", &[])]);
    page2.draw(with(vec![open(opens("by", "ask")), dialog]));
    assert_eq!(page2.focused(), "yes");
    page2.draw(with(vec![]));
    assert_eq!((page2.open(), page2.focused()), (vec![], "outside"));
}

#[test]
fn a_dialog_nobody_can_reach_is_not_open() {
    // In what is hidden, a dialog would take the page away and show nothing.
    let dialog = el(Element::Dialog, "ask", &[], vec![button("yes", &[])]);
    let page = |fold: Desc| {
        vec![
            fold,
            boxed("part", vec![dialog.clone()]),
            open(opens("by", "ask")),
        ]
    };
    let mut made = Page::new(page(opens("fold", "part")));
    assert_eq!(made.open(), [""; 0]);
    assert!(!made.controls.is_inert(&made.tree, made.id("fold")));
    let mut other = Page::new(page(open(opens("fold", "part"))));
    assert_eq!(other.open(), ["ask"]);
    other.draw(page(opens("fold", "part")));
    assert_eq!(other.open(), [""; 0]);
    made.toggle("fold");
}

#[test]
fn a_page_started_again_keeps_its_dialog_open_with_the_focus_in_it() {
    let mut page = Page::new(shop());
    page.toggle("cancel");
    page.focus("yes");
    let fresh = Page::new(shop());
    let restarted = page
        .controls
        .clone()
        .without_page()
        .restarted(&page.tree, &fresh.tree);
    let open: Vec<NodeId> = restarted.controls.open_overlays().collect();
    assert_eq!(open, [fresh.id("ask")]);
    assert_eq!(restarted.controls.focus(), Focus::On(fresh.id("why")));
    // And where only bytes go from one to the other.
    let entered = page.controls.entered(&page.tree).unwrap();
    let from = Controls::restarted_from(&entered, &fresh.tree, &Limits::DEFAULT).unwrap();
    assert!(from.controls.is_open(fresh.id("ask")));
}

#[test]
fn one_opens_and_closes_before_the_page_runs() {
    let mut page = Page::new(vec![]);
    page.controls = Controls::waiting();
    let shop = Producer::new(Limits::DEFAULT)
        .render(&boxed("page", shop()))
        .unwrap();
    page.tree = Tree::new();
    page.controls
        .apply_ops(
            &mut page.tree,
            BatchKind::Snapshot,
            &shop.ops,
            &Limits::DEFAULT,
        )
        .unwrap();
    assert_eq!(page.toggle("cancel"), [""; 0]);
    assert_eq!(page.open(), ["ask"]);
    // What it is asked to do waits; closing alone does not.
    let yes = page.id("yes");
    assert_eq!(
        page.try_act(Action::Activate(yes)),
        Err(ControlError::NotRunning(yes))
    );
    assert_eq!(page.open(), ["ask"]);
    page.press_key("escape");
    assert_eq!(page.open(), [""; 0]);
    let mut plain = button("no", &[on(Prop::Closes)]);
    plain.props.remove(Prop::Clickable);
    let dialog = el(Element::Dialog, "ask", &[], vec![plain]);
    let made = Page::new(vec![opens("by", "ask"), dialog]);
    let mut page = Page {
        controls: Controls::waiting(),
        tree: Tree::new(),
        ..made
    };
    let bytes = made.tree.snapshot();
    page.controls
        .apply(
            &mut page.tree,
            BatchKind::Snapshot,
            &bytes,
            &Limits::DEFAULT,
        )
        .unwrap();
    page.toggle("by");
    assert_eq!(page.activate("no"), [""; 0]);
    assert_eq!(page.open(), [""; 0]);
}

#[test]
fn what_the_user_did_before_the_page_ran_is_done_whatever_opened_since() {
    let shop = Page::new(shop());
    let mut page = Page {
        controls: Controls::waiting(),
        tree: Tree::new(),
        ..shop
    };
    let bytes = shop.tree.snapshot();
    let limits = Limits::DEFAULT;
    let mut tree = Tree::new();
    page.controls
        .apply(&mut tree, BatchKind::Snapshot, &bytes, &limits)
        .unwrap();
    page.tree = tree;
    let outside = page.id("outside");
    let waits = Err(ControlError::NotRunning(outside));
    assert_eq!(page.try_act(Action::Activate(outside)), waits);
    page.toggle("cancel");
    // With the dialog open it is nothing the user can press, now or later.
    let inert = Err(ControlError::Inert(outside));
    assert_eq!(page.try_act(Action::Activate(outside)), inert);
    page.controls.takeover(&page.tree);
    assert_eq!(page.try_act(Action::Activate(outside)), inert);
    let late = Action::Activate(outside);
    let events = page.controls.act_late(&page.tree, late, &limits).unwrap();
    assert!(matches!(events[..], [Event::Click { node }] if node == outside));
    assert_eq!(page.open(), ["ask"]);
}

#[test]
fn a_reader_is_told_when_the_focus_went_where_the_user_did_not_put_it() {
    let mut page = Page::new(shop());
    let mut last = page.controls.focus_moves();
    let mut moved = |page: &Page| {
        let now = page.controls.focus_moves();
        std::mem::replace(&mut last, now) != now
    };
    page.focus("outside");
    page.toggle("hint");
    assert!(!moved(&page), "a popover leaves the focus");
    page.toggle("cancel");
    assert!(moved(&page) && page.focused() == "why");
    page.focus("yes");
    assert!(!moved(&page), "the user moved it");
    page.press_key("escape");
    assert!(moved(&page) && page.focused() == "cancel");
    let mut asks = shop();
    asks[0].props.set_checked(true);
    page.hears("cancel");
    page.draw(asks);
    assert!(moved(&page) && page.focused() == "why");
}

#[test]
fn what_the_browser_does_by_itself_is_told_from_what_the_page_does() {
    let page = Page::new(shop());
    let is = |action: Action| action.is_the_browsers(&page.tree);
    let id = |key: &str| page.id(key);
    for own in [
        Action::Toggle(id("cancel")),
        Action::Activate(id("cancel")),
        Action::Focus(id("yes")),
        Action::Blur,
        Action::Press(None),
        Action::Dismiss(id("ask")),
    ] {
        assert!(is(own.clone()), "{own:?}");
    }
    for pages in [
        // It closes, and the page hears of the click.
        Action::Activate(id("yes")),
        Action::Toggle(id("pin")),
        Action::Focus(id("why")),
        Action::Enter(id("why")),
    ] {
        assert!(!is(pages.clone()), "{pages:?}");
    }
}

// ---- a menu ---------------------------------------------------------------------------------

#[test]
fn a_menu_is_walked_with_the_keys_round_its_ends() {
    let mut page = Page::new(shop());
    page.toggle("actions");
    // The first that can be used: the next is disabled, and no key stops there.
    assert_eq!(page.focused(), "edit");
    let mut at = |key: &str| {
        page.press_key(key);
        page.focused().to_owned()
    };
    for (key, to) in [
        ("down", "pin"),
        ("ArrowDown", "share"),
        ("down", "delete"),
        ("down", "edit"),
        ("up", "delete"),
        ("home", "edit"),
        ("end", "delete"),
        ("p", "pin"),
        ("E", "edit"),
        ("d", "delete"),
        ("s", "share"),
        ("z", "share"),
    ] {
        assert_eq!(at(key), to, "after {key}");
    }
    assert_eq!(OverlayKey::named(" "), None, "space activates");
    assert_eq!(OverlayKey::named("enter"), None);
}

#[test]
fn a_letter_goes_on_to_the_next_item_that_is_called_so() {
    let mut page = Page::new(vec![
        opens("more", "menu"),
        el(
            Element::Menu,
            "menu",
            &[],
            vec![
                button("move", &[]),
                button("x", &[text(Prop::Label, "Mark as read")]),
                button("mail", &[]),
            ],
        ),
    ]);
    page.toggle("more");
    let mut at = |key: &str| {
        page.press_key(key);
        page.focused().to_owned()
    };
    // Called by its label, whatever its text says; and round the end.
    for (key, to) in [("m", "x"), ("m", "mail"), ("m", "move"), ("x", "move")] {
        assert_eq!(at(key), to, "after {key}");
    }
}

#[test]
fn what_is_an_item_of_a_menu_is_one_in_a_menu_alone() {
    let page = Page::new(shop());
    let is = |key: &str| item(&page.tree, page.id(key));
    for key in ["edit", "archive", "share", "delete", "mail"] {
        assert_eq!(is(key), Some(ItemKind::Plain), "{key}");
    }
    assert_eq!(is("pin"), Some(ItemKind::Checked));
    for key in ["menu", "group", "actions", "outside", "yes", "read"] {
        assert_eq!(is(key), None, "{key}");
    }
}

#[test]
fn an_item_that_is_activated_closes_the_menu() {
    let mut page = Page::new(shop());
    page.focus("actions");
    page.toggle("actions");
    assert_eq!(page.activate("edit"), ["click edit", "actions off 2"]);
    assert_eq!((page.open(), page.focused()), (vec![], "actions"));
    page.toggle("actions");
    assert_eq!(page.activate("pin"), ["pin on 1", "actions off 4"]);
    page.toggle("actions");
    // The menu goes and the dialog stays; closed, it gives the focus to what opened the menu.
    assert_eq!(page.activate("delete"), ["delete on 1", "actions off 6"]);
    assert_eq!((page.open(), page.focused()), (vec!["sure"], "ok"));
    page.activate("ok");
    assert_eq!((page.open(), page.focused()), (vec![], "actions"));
}

#[test]
fn a_menu_opens_another_to_its_right_and_no_deeper() {
    let mut page = Page::new(shop());
    page.toggle("actions");
    page.press_key("s");
    assert_eq!(page.press_key("right"), Some(vec!["share on 1".to_owned()]));
    assert_eq!(
        (page.open(), page.focused()),
        (vec!["menu", "ways"], "mail")
    );
    assert_eq!(page.press_key("left"), Some(vec!["share off 2".to_owned()]));
    assert_eq!((page.open(), page.focused()), (vec!["menu"], "share"));
    // To the left of the first there is nothing, nor to the right of what opens none.
    assert_eq!(page.press_key("left"), None);
    for item in ["edit", "delete"] {
        page.focus(item);
        assert_eq!(page.press_key("right"), None, "{item}");
    }
    page.press_key("s");
    page.press_key("right");
    // An item of the second closes both.
    assert_eq!(
        page.activate("mail"),
        ["click mail", "share off 4", "actions off 2"]
    );
    assert_eq!((page.open(), page.focused()), (vec![], "actions"));
    // As does Tab, from either.
    page.toggle("actions");
    page.press_key("s");
    page.press_key("right");
    page.press_key("tab");
    assert_eq!((page.open(), page.focused()), (vec![], "actions"));
}

#[test]
fn no_key_of_a_menu_does_anything_outside_one() {
    let mut page = Page::new(shop());
    page.focus("hint");
    for key in ["down", "home", "x", "tab", "escape"] {
        assert_eq!(page.press_key(key), None, "{key}");
    }
    page.toggle("hint");
    for key in ["down", "home", "x", "tab"] {
        assert_eq!(page.press_key(key), None, "{key} in a popover");
    }
    assert!(page.press_key("escape").is_some());
}

// ---- what a tree accepts --------------------------------------------------------------------

fn refused(children: Vec<Desc>) -> String {
    let made = Producer::new(Limits::DEFAULT).render(&boxed("page", children));
    made.expect_err("refused").to_string()
}

#[test]
fn an_overlay_is_one_it_can_be_or_the_batch_is_refused() {
    let popover = |more: &[(Prop, Value)], inside| {
        vec![
            opens("by", "tip"),
            el(Element::Popover, "tip", more, inside),
        ]
    };
    let beside = |key: &str| vec![text(Prop::Anchor, key)];
    let cases: Vec<(Vec<Desc>, OverlayError)> = vec![
        (
            vec![el(Element::Dialog, "ask", &[], vec![])],
            OverlayError::Untoggled,
        ),
        (
            vec![el(Element::Menu, "acts", &[], vec![])],
            OverlayError::Untoggled,
        ),
        (
            popover(&beside("nobody"), vec![]),
            OverlayError::AnchorMissing,
        ),
        (
            [
                popover(&beside("two"), vec![]),
                vec![boxed("two", vec![]), boxed("two", vec![])],
            ]
            .concat(),
            OverlayError::AnchorAmbiguous,
        ),
        (popover(&beside("tip"), vec![]), OverlayError::AnchorInside),
        (
            popover(&beside("in"), vec![boxed("in", vec![])]),
            OverlayError::AnchorInside,
        ),
        (
            vec![
                opens("open", "ask"),
                el(Element::Dialog, "ask", &[], vec![opens("by", "tip")]),
                el(Element::Popover, "tip", &[], vec![]),
            ],
            OverlayError::Apart,
        ),
        (
            vec![
                opens("open", "ask"),
                opens("by", "tip"),
                el(
                    Element::Dialog,
                    "ask",
                    &[],
                    vec![el(Element::Popover, "tip", &[], vec![])],
                ),
            ],
            OverlayError::Apart,
        ),
        (
            vec![
                opens("one", "a"),
                el(Element::Menu, "a", &[], vec![opens("two", "b")]),
                el(Element::Menu, "b", &[], vec![opens("three", "c")]),
                el(Element::Menu, "c", &[], vec![]),
            ],
            OverlayError::TooDeep,
        ),
    ];
    for (children, why) in cases {
        let error = refused(children);
        assert!(error.contains(&why.to_string()), "{why:?}: {error}");
    }
    // An anchor without a box: a text with a key.
    let mut words = Desc::text("words");
    words.props.set_key("words");
    let error = refused([popover(&beside("words"), vec![]), vec![words]].concat());
    assert!(
        error.contains(&OverlayError::AnchorNoBox.to_string()),
        "{error}"
    );
}

#[test]
fn a_menu_holds_items_and_nothing_the_arrow_keys_move_in() {
    let menu = |inside: Desc| {
        vec![
            opens("by", "acts"),
            el(
                Element::Menu,
                "acts",
                &[],
                vec![boxed("group", vec![inside])],
            ),
            boxed("part", vec![]),
            opens("tips", "tip"),
        ]
    };
    let select = el(Element::Select, "size", &[], vec![]);
    let nested = el(Element::Dialog, "tip", &[], vec![]);
    for inside in [input("name"), select, nested, opens("fold", "part")] {
        let error = refused(
            menu(inside.clone())
                .into_iter()
                .chain(
                    (inside.props.key() != Some("tip"))
                        .then(|| el(Element::Popover, "tip", &[], vec![])),
                )
                .collect(),
        );
        assert!(
            error.contains("no item of one"),
            "{:?}: {error}",
            inside.kind
        );
    }
}

#[test]
fn an_overlay_is_in_no_button_and_no_link() {
    for around in [Element::Button, Element::Checkbox, Element::LinkBox] {
        let dialog = el(Element::Dialog, "ask", &[], vec![]);
        let mut holder = el(around, "holder", &[], vec![dialog]);
        if around == Element::LinkBox {
            holder.props.set_href(Url::new("/x").unwrap());
        }
        let error = refused(vec![opens("by", "ask"), holder]);
        assert!(error.contains("may not be"), "{around:?}: {error}");
    }
}

#[test]
fn what_an_overlay_is_follows_the_batches() {
    let mut page = Page::new(shop());
    let (menu, by) = (page.id("menu"), page.id("actions"));
    let is = |page: &Page| page.tree.overlay(menu);
    let kind = OverlayKind::Menu;
    assert_eq!(
        is(&page),
        Some(Overlay {
            kind,
            opener: by,
            anchor: by
        })
    );
    assert_eq!(page.tree.overlay(by), None);
    let mut moved = shop();
    moved[3].props.set_anchor("code");
    page.draw(moved);
    let code = page.id("code");
    assert_eq!(
        is(&page),
        Some(Overlay {
            kind,
            opener: by,
            anchor: code
        })
    );
    page.draw(vec![]);
    assert_eq!(page.tree.overlays().count(), 0);
}

#[test]
fn an_overlay_in_a_row_or_a_scroll_container_is_one_like_any_other() {
    let row = |more: Vec<Desc>| {
        let mut row = el(Element::Row, "row", &[], more);
        row.props.set_row_index(0);
        let mut list = el(Element::List, "list", &[], vec![row]);
        list.props.set_total_rows(1);
        list.props.set_row_height(20);
        list
    };
    let menu = vec![
        opens("by", "acts"),
        el(Element::Menu, "acts", &[], vec![button("edit", &[])]),
    ];
    let mut page = Page::new(vec![
        el(Element::Scroll, "area", &[], vec![row(menu)]),
        button("outside", &[]),
    ]);
    page.toggle("by");
    assert_eq!((page.open(), page.focused()), (vec!["acts"], "edit"));
    // The row goes, and the menu with it: nothing is left open.
    page.draw(vec![
        el(Element::Scroll, "area", &[], vec![row(vec![])]),
        button("outside", &[]),
    ]);
    assert_eq!((page.open(), page.focused()), (vec![], ""));
}

// ---- where a popover goes -------------------------------------------------------------------

#[test]
fn a_popover_is_beside_its_anchor_on_the_side_with_room_and_never_outside_the_page() {
    let area = (400.0, 300.0);
    let anchor = |x, y| Rect {
        x,
        y,
        width: 80.0,
        height: 20.0,
    };
    let size = (120.0, 60.0);
    use {Side as S, SideAlign as A};
    for (at, side, align, to) in [
        ((100.0, 100.0), S::Bottom, A::Start, (100.0, 120.0)),
        ((100.0, 100.0), S::Bottom, A::Center, (80.0, 120.0)),
        ((100.0, 100.0), S::Bottom, A::End, (60.0, 120.0)),
        ((100.0, 100.0), S::Top, A::Start, (100.0, 40.0)),
        ((100.0, 100.0), S::Right, A::Start, (180.0, 100.0)),
        ((100.0, 100.0), S::Right, A::Center, (180.0, 80.0)),
        ((200.0, 100.0), S::Left, A::End, (80.0, 60.0)),
        // No room on its side, and more on the other.
        ((100.0, 260.0), S::Bottom, A::Start, (100.0, 200.0)),
        ((100.0, 30.0), S::Top, A::Start, (100.0, 50.0)),
        ((300.0, 100.0), S::Right, A::Start, (180.0, 100.0)),
        ((40.0, 100.0), S::Left, A::Start, (120.0, 100.0)),
        // Moved in along the side.
        ((350.0, 100.0), S::Bottom, A::Start, (280.0, 120.0)),
        ((0.0, 100.0), S::Bottom, A::End, (0.0, 120.0)),
        ((100.0, 290.0), S::Right, A::Start, (180.0, 240.0)),
    ] {
        assert_eq!(
            place(anchor(at.0, at.1), size, area, side, align),
            to,
            "{at:?} {side:?}"
        );
    }
    // As much room before as after is no reason to go to the other side.
    let middle = Rect {
        x: 0.0,
        y: 140.0,
        width: 10.0,
        height: 20.0,
    };
    assert_eq!(
        place(middle, (10.0, 200.0), area, S::Bottom, A::Start),
        (0.0, 100.0)
    );
    // Larger than the page: its start shows.
    assert_eq!(
        place(
            anchor(100.0, 100.0),
            (900.0, 900.0),
            area,
            S::Bottom,
            A::End
        ),
        (0.0, 0.0)
    );
    assert!(anchor(100.0, 100.0).shows_in(area));
    for (x, y) in [(-90.0, 0.0), (0.0, -30.0), (410.0, 0.0), (0.0, 310.0)] {
        assert!(!anchor(x, y).shows_in(area), "{x} {y}");
    }
}

// ---- HTML and older readers -----------------------------------------------------------------

#[test]
fn a_tooltip_is_one_on_what_the_user_presses_and_a_title_in_html() {
    let says = || text(Prop::Tooltip, "What it \"does\"");
    let link = (Prop::Href, Value::Url(Url::new("/orders").unwrap()));
    let mut field = input("name");
    field.props.set_tooltip("What it does");
    let page = Page::new(vec![
        button("send", &[says()]),
        button("wait", &[says(), on(Prop::Disabled)]),
        el(Element::Checkbox, "pin", &[says()], vec![]),
        el(Element::Switch, "dark", &[says()], vec![]),
        el(Element::LinkBox, "card", &[says(), link], vec![]),
        el(Element::Box, "row", &[says(), on(Prop::Clickable)], vec![]),
        // These take no press, and one says nothing.
        el(Element::Box, "plain", &[says()], vec![]),
        field,
        el(Element::Select, "size", &[says()], vec![]),
        button("mute", &[text(Prop::Tooltip, "")]),
    ]);
    let (mut with, mut without) = (Vec::new(), Vec::new());
    for (id, n, _) in page.tree.walk().skip(1) {
        let shape = html::shape(&page.tree, id);
        let attrs = shape.iter().flat_map(|s| s.attrs.iter());
        let title = attrs.filter(|(name, _)| *name == "title").map(|(_, v)| v);
        let title: Vec<&String> = title.collect();
        let says = tooltip(n.kind(), n.props());
        assert_eq!(title.first().map(|t| t.as_str()), says, "{:?}", n.kind());
        if let (Some(lead), Some(_)) = (shape.and_then(|s| s.lead), says) {
            assert!(lead.iter().any(|(name, _)| *name == "title"));
        }
        let Some(key) = n.props().key() else { continue };
        match says {
            Some(_) => with.push(key),
            None => without.push(key),
        }
    }
    assert_eq!(with, ["send", "wait", "pin", "dark", "card", "row"]);
    assert_eq!(without, ["plain", "name", "size", "mute"]);
    let written = html::tree(&page.tree);
    assert!(
        written.contains("title=\"What it &quot;does&quot;\""),
        "{written}"
    );
}

#[test]
fn without_a_script_every_overlay_is_in_the_page_and_can_be_read() {
    let page = Page::new(shop());
    let html = html::tree(&page.tree);
    assert!(html.contains("<dialog "), "{html}");
    for tag in ["ask", "sure"] {
        let at = html.find(&format!("data-rweb-id=\"{tag}\"")).unwrap();
        let rest = &html[at..];
        assert!(rest[..rest.find('>').unwrap()].ends_with(" open"), "{rest}");
    }
    assert!(html.contains("class=\"rweb-menu\""), "{html}");
    assert!(html.contains("class=\"rweb-popover\""), "{html}");
    // Nothing is said that only a script makes true.
    for claim in [
        "popover=",
        "aria-modal",
        "role=\"menu",
        "aria-haspopup",
        "hidden",
    ] {
        assert!(!html.contains(claim), "{claim}: {html}");
    }
}

/// `tree` as a reader of the vocabulary before takes it: each new element the box it falls back to,
/// and no property it does not know.
fn as_older(tree: &Tree) -> Tree {
    let new = [Element::Dialog, Element::Popover, Element::Menu];
    let ops: Vec<Op> = decode(&tree.snapshot(), &Limits::DEFAULT)
        .unwrap()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if new.iter().any(|e| e.tag() == element) => {
                assert_eq!(fallback, Element::Box.tag());
                Op::Create {
                    id,
                    element: 1000 + element,
                    fallback,
                }
            }
            Op::Set { id, props } => Op::Set {
                id,
                props: props
                    .into_iter()
                    .filter(|p| p.tag() < Prop::Anchor.tag())
                    .collect(),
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

#[test]
fn a_reader_that_knows_none_of_them_shows_and_hides_a_box_where_it_is() {
    let page = Page::new(shop());
    let mut older = Page {
        tree: as_older(&page.tree),
        ..page
    };
    let bytes = older.tree.snapshot();
    older.controls = Controls::new();
    older
        .controls
        .apply(
            &mut older.tree,
            BatchKind::Snapshot,
            &bytes,
            &Limits::DEFAULT,
        )
        .unwrap();
    assert_eq!(older.tree.overlays().count(), 0);
    let yes = older.id("yes");
    assert!(!older.controls.is_shown(&older.tree, yes));
    assert_eq!(older.toggle("cancel"), ["cancel on 1"]);
    assert!(older.controls.is_shown(&older.tree, yes));
    // The page goes on to be used, and every button in it does what it says.
    assert_eq!(older.activate("outside"), ["click outside"]);
    assert_eq!(older.activate("yes"), ["click yes"]);
    assert_eq!(older.toggle("cancel"), ["cancel off 2"]);
}

#[test]
fn the_focus_goes_through_what_is_shown_and_can_be_used_in_every_state_of_the_overlays() {
    const OPENERS: [&str; 6] = ["cancel", "more", "actions", "share", "delete", "hint"];
    fn write(children: &mut [Desc], open: &[bool]) {
        for d in children {
            let at = OPENERS.iter().position(|o| d.props.key() == Some(o));
            if let Some(at) = at {
                d.props.set(Prop::Checked, Value::Bool(open[at])).unwrap();
            }
            if let DescContent::Children(within) = &mut d.content {
                write(within, open);
            }
        }
    }
    let states = 1 << OPENERS.len();
    for state in 0..states {
        // From each state to one that has every other overlay open, and from there back.
        let mut page = Page::new(shop());
        for state in [state, !state, state] {
            let open: Vec<bool> = (0..OPENERS.len()).map(|i| state >> i & 1 == 1).collect();
            let mut children = shop();
            write(&mut children, &open);
            page.draw(children);
            let Page { tree, controls, .. } = &page;
            let expected: Vec<&str> = tree
                .walk()
                .map(|(id, ..)| id)
                .filter(|id| tree.overlay(*id).is_none() && controls.can_focus(tree, *id))
                .map(|id| page.key(id))
                .collect();
            assert_eq!(page.order(), expected, "{state:b}");
            let focused = controls.focus().node();
            assert!(focused.is_none_or(|n| controls.can_focus(tree, n)));
        }
    }
}
