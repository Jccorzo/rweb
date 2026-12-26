//! Who owns a control's value (`docs/VIEW.md`, section 14): the user's state against the
//! producer's writes, decided in one place ([`Controls`]), and what the user's actions send.

use rweb_view::control::{focusable, submitter, taken};
use rweb_view::vocab::Report;
use rweb_view::{
    Action, BatchKind, ControlError, ControlValue, Controls, Desc, DescContent, Element, ErrorKind,
    Event, Field, Focus, Left, Limits, NodeId, NodeKind, Op, Producer, Prop, Props, RowRange, Tree,
    Value, Write, decode_events, encode, encode_events, parse_ops,
};

fn props(entries: &[(Prop, Value)]) -> Props {
    let mut p = Props::new();
    for (k, v) in entries {
        p.set(*k, v.clone()).unwrap();
    }
    p
}

fn s(v: &str) -> Value {
    Value::String(v.to_owned())
}

fn el(element: Element, entries: &[(Prop, Value)], children: Vec<Desc>) -> Desc {
    Desc {
        kind: NodeKind::Known(element),
        props: props(entries),
        content: DescContent::Children(children),
    }
}

fn texted(element: Element, entries: &[(Prop, Value)], text: &str) -> Desc {
    Desc {
        kind: NodeKind::Known(element),
        props: props(entries),
        content: DescContent::Text(text.to_owned()),
    }
}

/// The order form: a name (`report` as given), a note, a checkbox, a radio group, a select, and
/// a submitting button.
fn form(name: &str, report: Report, pending: bool, extra: Vec<Desc>) -> Desc {
    let mut children = vec![
        texted(
            Element::TextInput,
            &[
                (Prop::Key, s("name")),
                (Prop::Name, s("name")),
                (Prop::Report, Value::Report(report)),
            ],
            name,
        ),
        texted(
            Element::TextArea,
            &[(Prop::Key, s("note")), (Prop::Name, s("note"))],
            "",
        ),
        el(
            Element::Checkbox,
            &[(Prop::Key, s("gift")), (Prop::Name, s("gift"))],
            vec![Desc::text("Gift wrap")],
        ),
        el(
            Element::RadioGroup,
            &[(Prop::Key, s("size")), (Prop::Name, s("size"))],
            vec![
                texted(Element::Option, &[(Prop::Value, s("s"))], "Small"),
                texted(Element::Option, &[(Prop::Value, s("l"))], "Large"),
            ],
        ),
        el(
            Element::Select,
            &[(Prop::Key, s("colour")), (Prop::Name, s("colour"))],
            vec![
                texted(Element::Option, &[(Prop::Value, s("red"))], "Red"),
                texted(Element::Option, &[(Prop::Value, s("blue"))], "Blue"),
            ],
        ),
        el(
            Element::Button,
            &[
                (Prop::Key, s("send")),
                (Prop::Submits, Value::Bool(true)),
                (Prop::Pending, Value::Bool(pending)),
            ],
            vec![Desc::text("Send")],
        ),
    ];
    children.extend(extra);
    el(Element::Form, &[(Prop::Key, s("order"))], children)
}

/// A producer and a reader that applies every batch through [`Controls::apply`].
struct Page {
    producer: Producer,
    tree: Tree,
    controls: Controls,
    limits: Limits,
}

impl Page {
    fn new(desc: &Desc) -> Self {
        let mut page = Self {
            producer: Producer::new(Limits::DEFAULT),
            tree: Tree::new(),
            controls: Controls::new(),
            limits: Limits::DEFAULT,
        };
        page.render(desc);
        page
    }

    /// Renders `desc` and applies the batch, returning what became of the writes.
    fn render(&mut self, desc: &Desc) -> Vec<(NodeId, Write)> {
        let out = self.producer.render(desc).unwrap();
        let applied = self
            .controls
            .apply(&mut self.tree, out.kind, &out.encode(), &self.limits)
            .unwrap();
        applied.writes
    }

    fn id(&self, key: &str) -> NodeId {
        self.tree
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(key))
            .map(|(id, _, _)| id)
            .unwrap()
    }

    fn act(&mut self, action: Action) -> Result<Vec<Event>, ControlError> {
        self.controls.act(&self.tree, action, &self.limits)
    }

    fn text(&self, key: &str) -> String {
        let c = self.controls.get(self.id(key)).unwrap();
        c.value().text().unwrap().to_owned()
    }

    fn edits(&self, key: &str) -> u32 {
        self.controls.get(self.id(key)).unwrap().edits()
    }

    /// The producer takes every value the events carry, as a page does on delivery.
    fn deliver(&mut self, events: &[Event]) {
        // Through the wire, as a page gets them.
        let events = decode_events(&encode_events(events), &self.limits).unwrap();
        for e in events {
            match e {
                Event::Value { node, edits, value } => {
                    self.producer
                        .saw(node, edits, &ControlValue::Text(value))
                        .unwrap();
                }
                Event::Change { node, edits, value } => {
                    self.producer.saw(node, edits, &value).unwrap();
                }
                Event::Submit { fields, .. } => {
                    for f in fields {
                        self.producer.saw(f.node, f.edits, &f.value).unwrap();
                    }
                }
                _ => {}
            }
        }
    }
}

fn edit(page: &mut Page, key: &str, text: &str) -> Vec<Event> {
    let node = page.id(key);
    page.act(Action::Edit {
        node,
        text: text.to_owned(),
    })
    .unwrap()
}

#[test]
fn a_description_s_edit_count_is_never_written() {
    let described = |edits: u32| {
        texted(
            Element::TextInput,
            &[(Prop::Edits, Value::Count(edits))],
            "a",
        )
    };
    let mut producer = Producer::new(Limits::DEFAULT);
    let lines = |ops: &[Op]| ops.iter().map(Op::to_string).collect::<Vec<_>>();
    assert_eq!(
        lines(&producer.render(&described(3)).unwrap().ops),
        [
            "create 1 text_input fallback=text",
            "text 1 \"a\"",
            "root 1"
        ]
    );
    assert!(producer.render(&described(4)).unwrap().ops.is_empty());
}

#[test]
fn creating_a_control_sets_its_value_with_no_edits() {
    let page = Page::new(&form("Ada", Report::Submit, false, Vec::new()));
    assert_eq!(page.text("name"), "Ada");
    assert_eq!(page.edits("name"), 0);
    let gift = page.controls.get(page.id("gift")).unwrap();
    assert_eq!(gift.value(), &ControlValue::Checked(false));
    // A select with no value shows its first option; a radio group with none chooses none.
    assert_eq!(
        page.controls.shown(&page.tree, page.id("colour")),
        Some(ControlValue::Chosen(Some("red".to_owned())))
    );
    assert_eq!(
        page.controls.shown(&page.tree, page.id("size")),
        Some(ControlValue::Chosen(None))
    );
}

#[test]
fn a_focused_input_is_never_overwritten_and_an_unfocused_current_one_is() {
    let mut page = Page::new(&form("Ada", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    let events = edit(&mut page, "name", "Ada L");
    page.deliver(&events);
    // The producer knows the user's count and writes a value of its own: the input has the
    // focus, so the write is dropped.
    let writes = page.render(&form("ADA L", Report::Edit, false, Vec::new()));
    assert!(writes.contains(&(name, Write::Focused)), "{writes:?}");
    assert_eq!(page.text("name"), "Ada L");
    // Unfocused, the same write with the current count applies.
    page.act(Action::Blur).unwrap();
    let writes = page.render(&form("ADA L.", Report::Edit, false, Vec::new()));
    assert!(writes.contains(&(name, Write::Applied)), "{writes:?}");
    assert_eq!(page.text("name"), "ADA L.");
    assert_eq!(page.edits("name"), 1, "a write is not an edit");
}

#[test]
fn a_write_based_on_an_older_count_is_dropped_and_the_rest_of_its_batch_applies() {
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    let first = edit(&mut page, "name", "A");
    page.act(Action::Blur).unwrap();
    // The producer saw one edit; the user made a second before the answer arrived.
    page.deliver(&first);
    edit(&mut page, "name", "Ab");
    let extra = vec![texted(Element::Text, &[], "hello")];
    let writes = page.render(&form("A!", Report::Edit, false, extra));
    assert!(writes.contains(&(name, Write::Stale)), "{writes:?}");
    assert_eq!(page.text("name"), "Ab", "the user's text stays");
    assert_eq!(page.edits("name"), 2);
    // The rest of the batch applied.
    assert!(page.tree.walk().any(|(_, n, _)| n.text() == Some("hello")));
}

#[test]
fn typing_while_slow_answers_arrive_never_loses_duplicates_or_reorders_characters() {
    // The answer to each keystroke is held, and released only after the user typed more:
    // every released write is based on an older count and is dropped, so what the user typed
    // is exactly what the input holds.
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    let typed = "slow typist";
    let mut held: Vec<Vec<Event>> = Vec::new();
    let mut text = String::new();
    for c in typed.chars() {
        text.push(c);
        held.push(edit(&mut page, "name", &text));
        if held.len() > 2 {
            // An answer to an old keystroke arrives: the page echoes it, upper-cased.
            let late = held.remove(0);
            page.deliver(&late);
            let Event::Value { value, .. } = &late[0] else {
                panic!("{late:?}")
            };
            let writes = page.render(&form(
                &value.to_uppercase(),
                Report::Edit,
                false,
                Vec::new(),
            ));
            assert!(
                writes
                    .iter()
                    .all(|(n, w)| *n != name || *w != Write::Applied),
                "{writes:?}"
            );
            assert_eq!(page.text("name"), text);
        }
    }
    // Unfocused, the last answer (to the last keystroke) is the producer's to write.
    page.act(Action::Blur).unwrap();
    for late in held {
        page.deliver(&late);
    }
    let writes = page.render(&form(typed, Report::Edit, false, Vec::new()));
    assert!(writes.contains(&(name, Write::Applied)), "{writes:?}");
    assert_eq!(page.text("name"), typed);
    assert_eq!(page.edits("name"), typed.chars().count() as u32);
}

#[test]
fn composition_text_is_not_reported_and_survives_a_write() {
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    let typed = edit(&mut page, "name", "ka");
    page.deliver(&typed);
    page.act(Action::Compose {
        node: name,
        active: true,
    })
    .unwrap();
    assert_eq!(page.controls.focus(), Focus::Composing(name));
    // What the input method holds is not an edit and is not reported.
    assert_eq!(edit(&mut page, "name", "kaか"), []);
    assert_eq!(page.edits("name"), 1);
    // A write with the current count is dropped: the input has the focus.
    let writes = page.render(&form("KA", Report::Edit, false, Vec::new()));
    assert!(writes.contains(&(name, Write::Focused)), "{writes:?}");
    assert_eq!(page.text("name"), "ka");
    // The committed text is an edit, reported once.
    page.act(Action::Compose {
        node: name,
        active: false,
    })
    .unwrap();
    let events = edit(&mut page, "name", "kaか");
    assert_eq!(
        events,
        [Event::Value {
            node: name,
            edits: 2,
            value: "kaか".to_owned()
        }]
    );
}

#[test]
fn report_modes_send_exactly_what_they_say() {
    // Each edit.
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    assert_eq!(edit(&mut page, "name", "a").len(), 1);
    assert_eq!(edit(&mut page, "name", "ab").len(), 1);
    assert_eq!(edit(&mut page, "name", "ab"), [], "no change, no edit");
    assert_eq!(page.act(Action::Blur).unwrap(), []);

    // When done: nothing while typing; once when the focus leaves, or at Enter.
    let mut page = Page::new(&form("", Report::Done, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    assert_eq!(edit(&mut page, "name", "a"), []);
    assert_eq!(edit(&mut page, "name", "ab"), []);
    let note = page.id("note");
    assert_eq!(
        page.act(Action::Focus(note)).unwrap(),
        [Event::Value {
            node: name,
            edits: 2,
            value: "ab".to_owned()
        }]
    );
    page.act(Action::Focus(name)).unwrap();
    assert_eq!(page.act(Action::Blur).unwrap(), [], "unchanged since");
    page.act(Action::Focus(name)).unwrap();
    edit(&mut page, "name", "abc");
    let events = page.act(Action::Enter(name)).unwrap();
    assert_eq!(
        events[0],
        Event::Value {
            node: name,
            edits: 3,
            value: "abc".to_owned()
        }
    );
    assert!(matches!(events[1], Event::Submit { .. }), "{events:?}");

    // Only with the submit: no value event, ever.
    let mut page = Page::new(&form("", Report::Submit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    assert_eq!(edit(&mut page, "name", "a"), []);
    assert_eq!(page.act(Action::Blur).unwrap(), []);
    assert_eq!(page.controls.takeover(&page.tree), []);
}

#[test]
fn a_submit_carries_every_named_control_in_tree_order() {
    let mut page = Page::new(&form("Ada", Report::Submit, false, Vec::new()));
    let (name, note, gift, size, colour) = (
        page.id("name"),
        page.id("note"),
        page.id("gift"),
        page.id("size"),
        page.id("colour"),
    );
    edit(&mut page, "note", "ring twice");
    assert!(matches!(
        &page.act(Action::Toggle(gift)).unwrap()[..],
        [Event::Change {
            value: ControlValue::Checked(true),
            edits: 1,
            ..
        }]
    ));
    page.act(Action::Choose {
        node: size,
        value: "l".to_owned(),
    })
    .unwrap();
    assert_eq!(
        page.act(Action::Choose {
            node: size,
            value: "xl".to_owned(),
        }),
        Err(ControlError::NoSuchOption(size))
    );
    let events = page.act(Action::Activate(page.id("send"))).unwrap();
    let field = |node, n: &str, edits, value| Field {
        node,
        name: n.to_owned(),
        edits,
        value,
    };
    assert_eq!(
        events,
        [Event::Submit {
            node: page.id("order"),
            fields: vec![
                field(name, "name", 0, ControlValue::Text("Ada".to_owned())),
                field(note, "note", 1, ControlValue::Text("ring twice".to_owned())),
                field(gift, "gift", 1, ControlValue::Checked(true)),
                field(size, "size", 1, ControlValue::Chosen(Some("l".to_owned()))),
                field(
                    colour,
                    "colour",
                    0,
                    ControlValue::Chosen(Some("red".to_owned()))
                ),
            ],
        }]
    );
}

#[test]
fn a_pending_or_disabled_button_does_not_submit_and_enter_does_only_with_one_that_can() {
    let mut page = Page::new(&form("Ada", Report::Submit, true, Vec::new()));
    let send = page.id("send");
    let name = page.id("name");
    assert_eq!(
        page.act(Action::Activate(send)),
        Err(ControlError::Pending(send))
    );
    assert_eq!(submitter(&page.tree, name), None);
    assert_eq!(page.act(Action::Enter(name)).unwrap(), []);
    // The server answered: the button is not pending, and Enter submits.
    page.render(&form("Ada", Report::Submit, false, Vec::new()));
    assert_eq!(submitter(&page.tree, name), Some(send));
    let events = page.act(Action::Enter(name)).unwrap();
    assert!(matches!(&events[..], [Event::Submit { .. }]), "{events:?}");
    // Enter in a multi-line input is a line break, not a submit.
    assert_eq!(page.act(Action::Enter(page.id("note"))).unwrap(), []);
    // Disabled.
    let mut desc = form("Ada", Report::Submit, false, Vec::new());
    if let DescContent::Children(c) = &mut desc.content {
        c[5].props.set(Prop::Disabled, Value::Bool(true)).unwrap();
    }
    page.render(&desc);
    assert_eq!(
        page.act(Action::Activate(send)),
        Err(ControlError::Disabled(send))
    );
    assert_eq!(page.act(Action::Enter(name)).unwrap(), []);
    // Disabled controls take no focus and no edits; the focus order skips them.
    assert!(!page.controls.focus_order(&page.tree).contains(&send));
    assert_eq!(
        page.act(Action::Focus(send)),
        Err(ControlError::NotFocusable(send))
    );
}

#[test]
fn what_the_user_types_is_bounded_with_an_error_never_cut() {
    let mut desc = form("", Report::Submit, false, Vec::new());
    if let DescContent::Children(c) = &mut desc.content {
        c[0].props.set(Prop::MaxLength, Value::Count(3)).unwrap();
    }
    let mut page = Page::new(&desc);
    let name = page.id("name");
    assert_eq!(edit(&mut page, "name", "été"), []);
    assert_eq!(
        page.act(Action::Edit {
            node: name,
            text: "abcd".to_owned()
        }),
        Err(ControlError::TooManyChars { chars: 4, limit: 3 })
    );
    assert_eq!(
        page.act(Action::Edit {
            node: name,
            text: "a\nb".to_owned()
        }),
        Err(ControlError::LineBreak(name))
    );
    assert_eq!(page.text("name"), "été");
    assert_eq!(page.edits("name"), 1);
    page.limits.max_input_bytes = 4;
    let note = page.id("note");
    assert_eq!(
        page.act(Action::Edit {
            node: note,
            text: "abcde".to_owned()
        }),
        Err(ControlError::TooLong { bytes: 5, limit: 4 })
    );
    page.limits.max_submit_bytes = 8;
    assert!(matches!(
        page.act(Action::Activate(page.id("send"))),
        Err(ControlError::SubmitTooLarge { limit: 8, .. })
    ));
}

#[test]
fn enter_with_a_submit_the_page_cannot_take_changes_nothing() {
    let mut page = Page::new(&form("", Report::Done, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    assert_eq!(edit(&mut page, "name", "Ada"), []);
    page.limits.max_submit_bytes = 8;
    let before = page.controls.clone();
    assert!(matches!(
        page.act(Action::Enter(name)),
        Err(ControlError::SubmitTooLarge { limit: 8, .. })
    ));
    assert_eq!(page.controls, before, "an action refused changed something");
    // So the value is still due when the user is done with the input.
    assert_eq!(
        page.act(Action::Blur).unwrap(),
        [Event::Value {
            node: name,
            edits: 1,
            value: "Ada".to_owned()
        }]
    );
}

#[test]
fn text_typed_before_takeover_is_kept_and_reported_once() {
    // The reader shows the server's frame and the user types into it before the page's own
    // logic runs; then the page's first output arrives, built without knowing.
    let desc = form("", Report::Done, false, Vec::new());
    let mut server = Producer::new(Limits::DEFAULT);
    let frame = server.render(&desc).unwrap().encode();
    let limits = Limits::DEFAULT;
    let mut tree = Tree::new();
    let mut controls = Controls::waiting();
    controls
        .apply(&mut tree, BatchKind::Snapshot, &frame, &limits)
        .unwrap();
    let key = |k: &str| {
        tree.walk()
            .find(|(_, n, _)| n.props().key() == Some(k))
            .map(|(id, _, _)| id)
            .unwrap()
    };
    let (name, note, gift, send) = (key("name"), key("note"), key("gift"), key("send"));
    controls.act(&tree, Action::Focus(name), &limits).unwrap();
    let edit = |c: &mut Controls, node, t: &str| {
        c.act(
            &tree,
            Action::Edit {
                node,
                text: t.to_owned(),
            },
            &limits,
        )
    };
    assert_eq!(edit(&mut controls, name, "typed"), Ok(Vec::new()));
    // Nothing is sent while no page runs, and a submit waits for one.
    assert_eq!(
        controls.act(&tree, Action::Focus(note), &limits),
        Ok(Vec::new())
    );
    assert_eq!(
        controls.act(&tree, Action::Toggle(gift), &limits),
        Ok(Vec::new())
    );
    assert_eq!(
        controls.act(&tree, Action::Activate(send), &limits),
        Err(ControlError::NotRunning(send))
    );
    // The page's first output does not overwrite it.
    let mut page = Producer::new(Limits::DEFAULT);
    let first = page.render(&desc).unwrap();
    let applied = controls
        .apply(&mut tree, first.kind, &first.encode(), &limits)
        .unwrap();
    assert!(
        applied.writes.contains(&(name, Write::Stale)),
        "{:?}",
        applied.writes
    );
    assert_eq!(controls.get(name).unwrap().value().text(), Some("typed"));
    // Reported once, as the page takes over: the input that reports when done, and the
    // checkbox; not the note, which reports only with a submit.
    let reports = controls.takeover(&tree);
    assert_eq!(
        reports,
        [
            Event::Value {
                node: name,
                edits: 1,
                value: "typed".to_owned()
            },
            Event::Change {
                node: gift,
                edits: 1,
                value: ControlValue::Checked(true)
            },
        ]
    );
    assert_eq!(controls.takeover(&tree), [], "once");
    assert!(matches!(
        &controls
            .act(&tree, Action::Activate(send), &limits)
            .unwrap()[..],
        [Event::Submit { .. }]
    ));
}

#[test]
fn hostile_batches_are_refused_whole() {
    let mut page = Page::new(&form("Ada", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    page.act(Action::Focus(name)).unwrap();
    let events = edit(&mut page, "name", "Ada!");
    page.deliver(&events);
    page.render(&form("Ada!", Report::Edit, false, Vec::new()));
    let before = (page.tree.clone(), page.controls.clone());
    let refuse = |page: &mut Page, ops: &str| {
        let ops = parse_ops(ops).unwrap();
        let bytes = rweb_view::encode(&ops);
        let e = page
            .controls
            .apply(&mut page.tree, BatchKind::Patch, &bytes, &page.limits)
            .unwrap_err();
        e.kind
    };
    let n = name.get();
    let note = page.id("note").get();
    let colour = page.id("colour").get();
    // A count going backwards.
    assert!(matches!(
        refuse(&mut page, &format!("text {note} \"x\"\nset {n} edits=0")),
        ErrorKind::EditsBackwards {
            edits: 0,
            before: 1,
            ..
        }
    ));
    // A new control whose value is based on edits nobody made.
    let order = page.id("order");
    assert!(matches!(
        refuse(
            &mut page,
            &format!("create 900 checkbox fallback=box\nset 900 edits=1\ninsert {order} 0 900")
        ),
        ErrorKind::EditsAhead { user: 0, .. }
    ));
    // A snapshot that forgets the count written before.
    let bytes = page.producer.tree().snapshot_ops();
    let forgot: Vec<Op> = bytes
        .into_iter()
        .map(|op| match op {
            Op::Set { id, props } => Op::Set {
                id,
                props: props
                    .into_iter()
                    .filter(|p| p.tag() != Prop::Edits.tag())
                    .collect(),
            },
            op => op,
        })
        .collect();
    let refused = page
        .controls
        .apply_ops(&mut page.tree, BatchKind::Snapshot, &forgot, &page.limits)
        .unwrap_err();
    assert!(matches!(
        refused.kind,
        ErrorKind::EditsBackwards {
            edits: 0,
            before: 1,
            ..
        }
    ));
    // A count the producer cannot have seen.
    assert!(matches!(
        refuse(&mut page, &format!("set {n} edits=7")),
        ErrorKind::EditsAhead {
            edits: 7,
            user: 1,
            ..
        }
    ));
    // A value over the limit.
    page.limits.max_input_bytes = 4;
    assert!(matches!(
        refuse(&mut page, &format!("text {note} \"abcde\"")),
        ErrorKind::InputTooLong { bytes: 5, limit: 4 }
    ));
    // A control named twice in a form.
    assert!(matches!(
        refuse(&mut page, &format!("set {note} name=\"name\"")),
        ErrorKind::DuplicateName { .. }
    ));
    // An option list over the limit.
    page.limits.max_options = 2;
    assert!(matches!(
        refuse(
            &mut page,
            &format!("create 900 option fallback=text\nset 900 value=\"x\"\ninsert {colour} 0 900")
        ),
        ErrorKind::TooManyOptions { limit: 2, .. }
    ));
    page.limits.max_form_controls = 4;
    assert!(matches!(
        refuse(
            &mut page,
            &format!(
                "create 900 text_input fallback=text\nset 900 name=\"more\"\ninsert {order} 0 900"
            )
        ),
        ErrorKind::TooManyControls { limit: 4, .. }
    ));
    assert_eq!((page.tree.clone(), page.controls.clone()), before);
    // Backwards within one batch, though neither count is lower than one written before it.
    edit(&mut page, "name", "Ada?");
    assert!(matches!(
        refuse(&mut page, &format!("set {n} edits=2\nset {n} edits=1")),
        ErrorKind::EditsBackwards {
            edits: 1,
            before: 2,
            ..
        }
    ));
}

#[test]
fn the_edit_count_never_goes_down() {
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let name = page.id("name");
    let mut last = 0;
    for (i, t) in ["a", "ab", "a", "", "z"].iter().enumerate() {
        let events = edit(&mut page, "name", t);
        page.deliver(&events);
        page.render(&form(t, Report::Edit, false, Vec::new()));
        // A resync snapshot keeps the count with the node.
        if i == 2 {
            page.producer.resync();
            page.render(&form(t, Report::Edit, false, Vec::new()));
        }
        let now = page.edits("name");
        assert!(now > last, "{now} after {last}");
        last = now;
    }
    assert_eq!(page.controls.get(name).unwrap().edits(), 5);
}

#[test]
fn an_older_reader_draws_each_new_element_as_its_fallback() {
    // A reader of an earlier level knows none of the controls: it sees each as an element it
    // does not know, with the fallback the producer declared, and draws that.
    let switch = el(
        Element::Switch,
        &[(Prop::Name, s("fast"))],
        vec![Desc::text("Fast")],
    );
    let page = Page::new(&form("Ada", Report::Submit, false, vec![switch]));
    let ops: Vec<Op> = page
        .tree
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if element >= Element::Form.tag() => Op::Create {
                id,
                element: element + 1000,
                fallback,
            },
            op => op,
        })
        .collect();
    let mut older = Tree::new();
    older.apply_snapshot_ops(&ops, &Limits::DEFAULT).unwrap();
    for e in Element::ALL {
        let Some(fallback) = e.fallback().filter(|_| e.level() == Element::Form.level()) else {
            continue;
        };
        let new = page
            .tree
            .walk()
            .filter(|(_, n, _)| n.kind() == NodeKind::Known(e))
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>();
        assert!(!new.is_empty(), "{e:?} is on the page");
        for id in new {
            let n = older.get(id).unwrap();
            assert_eq!(n.kind().drawn(), Some(fallback), "{e:?}");
            assert_eq!(n.text(), page.tree.get(id).unwrap().text(), "{e:?}");
        }
    }
}

#[test]
fn control_events_are_bounded_when_read() {
    let node = NodeId::new(3).unwrap();
    let value = |v: &str| Event::Value {
        node,
        edits: 1,
        value: v.to_owned(),
    };
    let limits = Limits {
        max_input_bytes: 4,
        max_submit_bytes: 16,
        max_form_controls: 1,
        ..Limits::DEFAULT
    };
    assert!(decode_events(&encode_events(&[value("abcd")]), &limits).is_ok());
    assert_eq!(
        decode_events(&encode_events(&[value("abcde")]), &limits)
            .unwrap_err()
            .kind,
        ErrorKind::InputTooLong { bytes: 5, limit: 4 }
    );
    let field = |n: &str| Field {
        node,
        name: n.to_owned(),
        edits: 0,
        value: ControlValue::Checked(false),
    };
    let submit = |fields| Event::Submit { node, fields };
    assert!(decode_events(&encode_events(&[submit(vec![field("a")])]), &limits).is_ok());
    assert!(matches!(
        decode_events(
            &encode_events(&[submit(vec![field("a"), field("b")])]),
            &limits
        )
        .unwrap_err()
        .kind,
        ErrorKind::TooManyControls { limit: 1, .. }
    ));
    assert!(matches!(
        decode_events(
            &encode_events(&[submit(vec![field("a long name, past the size")])]),
            &limits
        )
        .unwrap_err()
        .kind,
        ErrorKind::SubmitTooLarge { limit: 16, .. }
    ));
    // change 3, 1 edit, a state byte that is none of the states.
    assert_eq!(
        decode_events(&[0x05, 0x03, 0x03, 0x01, 0x09], &limits)
            .unwrap_err()
            .kind,
        ErrorKind::BadState
    );
}

#[test]
fn a_reader_that_joins_a_page_starts_at_the_counts_its_snapshot_carries() {
    let mut page = Page::new(&form("", Report::Edit, false, Vec::new()));
    let events = edit(&mut page, "name", "Ada");
    page.deliver(&events);
    page.render(&form("Ada", Report::Edit, false, Vec::new()));
    let (mut tree, mut controls) = (Tree::new(), Controls::new());
    controls
        .apply(
            &mut tree,
            BatchKind::Snapshot,
            &page.producer.tree().snapshot(),
            &page.limits,
        )
        .unwrap();
    let name = page.id("name");
    let joined = controls.get(name).unwrap();
    assert_eq!((joined.edits(), joined.value().text()), (1, Some("Ada")));
    let events = controls
        .act(
            &tree,
            Action::Edit {
                node: name,
                text: "Ada L".to_owned(),
            },
            &page.limits,
        )
        .unwrap();
    assert!(
        matches!(&events[..], [Event::Value { edits: 2, .. }]),
        "{events:?}"
    );
}

// ---- a page started again -------------------------------------------------------------------

/// A page holding `parts`, whose nodes are numbered after `before` others: the same page made
/// again draws the same things under other numbers.
fn numbered(before: usize, parts: Vec<Desc>) -> Page {
    let mut children: Vec<Desc> = (0..before).map(|_| Desc::text("news")).collect();
    children.extend(parts);
    Page::new(&el(Element::Box, &[], children))
}

/// The page `old` started again: `fresh`, its controls those the restart gives.
fn restart(old: Page, mut fresh: Page) -> (Page, Vec<(NodeId, NodeId)>, Vec<Left>) {
    let controls = old.controls.clone().without_page();
    let made = controls.restarted(&old.tree, &fresh.tree);
    // The same from what the user entered alone, as another document has it: all but the focus,
    // and the text of an input that has it.
    if let Some(entered) = controls.entered(&old.tree) {
        let mut again = Controls::restarted_from(&entered, &fresh.tree, &Limits::DEFAULT).unwrap();
        assert_eq!(again.left, made.left);
        let state = |c: &Controls| -> Vec<_> {
            let state = c.iter().map(|(n, c)| (n, c.value().clone(), c.edits()));
            state.collect()
        };
        assert_eq!(state(&again.controls), state(&made.controls));
        assert_eq!(again.controls.takeover(&fresh.tree), {
            let mut controls = made.controls.clone();
            controls.takeover(&fresh.tree)
        });
    } else {
        assert!(controls.iter().all(|(_, c)| c.edits() == 0));
    }
    fresh.controls = made.controls;
    (fresh, made.moved, made.left)
}

fn chosen(v: &str) -> ControlValue {
    ControlValue::Chosen(Some(v.to_owned()))
}

#[test]
fn a_page_started_again_keeps_what_the_user_entered_by_name_and_hears_of_it() {
    let order = |name: &str| vec![form(name, Report::Edit, false, Vec::new())];
    let mut old = numbered(0, order(""));
    for text in ["A", "Ad", "Ada"] {
        let events = edit(&mut old, "name", text);
        old.deliver(&events);
    }
    for action in [
        Action::Toggle(old.id("gift")),
        Action::Choose {
            node: old.id("size"),
            value: "l".to_owned(),
        },
    ] {
        let events = old.act(action).unwrap();
        old.deliver(&events);
    }
    let before = [old.id("name"), old.id("gift"), old.id("size")];
    let (mut page, moved, left) = restart(old, numbered(3, order("from the page")));
    assert_eq!(left, []);
    let name = page.id("name");
    assert_ne!(name, before[0], "the nodes are numbered anew");
    assert!(moved.contains(&(before[0], name)), "{moved:?}");
    assert_eq!(moved.len(), 5, "every control has its partner");
    assert_eq!((page.text("name"), page.edits("name")), ("Ada".into(), 3));
    let shown = |p: &Page, key: &str| p.controls.shown(&p.tree, p.id(key)).unwrap();
    assert_eq!(shown(&page, "gift"), ControlValue::Checked(true));
    assert_eq!(shown(&page, "size"), chosen("l"));
    // What the user did not touch is as the fresh page says.
    assert_eq!((page.text("note"), page.edits("note")), ("".into(), 0));
    // The page's logic takes over and hears of each, with the count that goes on.
    let events = page.controls.takeover(&page.tree);
    let (gift, size) = (page.id("gift"), page.id("size"));
    assert_eq!(
        events,
        [
            Event::Value {
                node: name,
                edits: 3,
                value: "Ada".to_owned()
            },
            Event::Change {
                node: gift,
                edits: 1,
                value: ControlValue::Checked(true)
            },
            Event::Change {
                node: size,
                edits: 1,
                value: chosen("l")
            },
        ]
    );
    page.deliver(&events);
    // A write by a page that heard them lands.
    let mut parts: Vec<Desc> = (0..3).map(|_| Desc::text("news")).collect();
    parts.extend(order("ADA"));
    let writes = page.render(&el(Element::Box, &[], parts));
    assert!(writes.contains(&(name, Write::Applied)), "{writes:?}");
    assert_eq!(page.text("name"), "ADA");
}

#[test]
fn a_page_started_again_does_not_overwrite_the_focused_input_nor_take_its_focus() {
    let order = |name: &str| vec![form(name, Report::Submit, false, Vec::new())];
    let mut old = numbered(0, order("Ada"));
    let name = old.id("name");
    old.act(Action::Focus(name)).unwrap();
    old.act(Action::Compose {
        node: name,
        active: true,
    })
    .unwrap();
    let (mut page, _, left) = restart(old, numbered(2, order("someone else")));
    assert_eq!(left, []);
    let name = page.id("name");
    assert_eq!(page.controls.focus(), Focus::Composing(name));
    assert_eq!((page.text("name"), page.edits("name")), ("Ada".into(), 0));
    // The focus leaves: the page's next write is one like any other.
    page.act(Action::Blur).unwrap();
    assert!(page.controls.takeover(&page.tree).is_empty());
}

#[test]
fn a_kept_control_counts_above_what_the_fresh_page_says() {
    let order = |name: &str| vec![form(name, Report::Edit, false, Vec::new())];
    let mut old = numbered(0, order(""));
    edit(&mut old, "name", "Ada");
    // The fresh frame is of a page that says it saw four edits already.
    let mut fresh = numbered(1, order("four edits in"));
    let name = fresh.id("name");
    let seen = ControlValue::Text("four edits in".to_owned());
    fresh.producer.saw(name, 4, &seen).unwrap();
    let snapshot = fresh.producer.tree().snapshot();
    fresh.controls = Controls::new();
    fresh.tree = Tree::new();
    fresh
        .controls
        .apply(
            &mut fresh.tree,
            BatchKind::Snapshot,
            &snapshot,
            &Limits::DEFAULT,
        )
        .unwrap();
    let (mut page, _, _) = restart(old, fresh);
    assert_eq!((page.text("name"), page.edits("name")), ("Ada".into(), 5));
    let events = page.controls.takeover(&page.tree);
    assert!(matches!(&events[..], [Event::Value { edits: 5, .. }]));
}

#[test]
fn what_has_no_sure_place_in_a_page_started_again_is_handed_back() {
    let field =
        |element, name: &str| texted(element, &[(Prop::Name, s(name)), (Prop::Key, s(name))], "");
    let in_form = |key: &str, children| el(Element::Form, &[(Prop::Key, s(key))], children);
    let input = Element::TextInput;
    let sizes = |values: &[&str]| {
        let options = values
            .iter()
            .map(|v| texted(Element::Option, &[(Prop::Value, s(v))], v));
        el(
            Element::Select,
            &[(Prop::Name, s("size")), (Prop::Key, s("size"))],
            options.collect(),
        )
    };
    let mut old = numbered(
        0,
        vec![
            in_form("a", vec![field(input, "kept"), field(input, "renamed")]),
            in_form("b", vec![field(input, "moved")]),
            field(input, "another kind"),
            field(input, "twice"),
            sizes(&["s", "l"]),
            field(input, "emptied"),
            field(input, "untouched"),
        ],
    );
    for key in ["kept", "renamed", "moved", "another kind", "twice"] {
        edit(&mut old, key, key);
    }
    edit(&mut old, "emptied", "gone");
    edit(&mut old, "emptied", "");
    let size = old.id("size");
    old.act(Action::Choose {
        node: size,
        value: "l".to_owned(),
    })
    .unwrap();
    let (page, _, left) = restart(
        old,
        numbered(
            1,
            vec![
                in_form("a", vec![field(input, "kept"), field(input, "new name")]),
                in_form("c", vec![field(input, "moved")]),
                field(Element::TextArea, "another kind"),
                // Which of the two it was, nothing says.
                field(input, "twice"),
                field(input, "twice"),
                sizes(&["s", "m"]),
            ],
        ),
    );
    let text = |t: &str| Left {
        label: Some(t.to_owned()),
        value: ControlValue::Text(t.to_owned()),
    };
    assert_eq!(
        left,
        [
            text("renamed"),
            text("moved"),
            text("another kind"),
            text("twice"),
            Left {
                label: Some("size".to_owned()),
                value: chosen("l"),
            },
        ]
    );
    // And every control but the one with a place is as the page wrote it.
    for (id, c) in page.controls.iter() {
        let kept = id == page.id("kept");
        assert_eq!(c.edits(), u32::from(kept), "{id}");
    }
    assert_eq!(page.text("kept"), "kept");
}

#[test]
fn what_the_user_entered_is_kept_without_the_page() {
    let mut page = numbered(
        2,
        vec![form("from the page", Report::Edit, false, Vec::new())],
    );
    assert_eq!(page.controls.entered(&page.tree), None, "nothing entered");
    edit(&mut page, "note", "ring twice");
    let size = page.id("size");
    page.act(Action::Choose {
        node: size,
        value: "l".to_owned(),
    })
    .unwrap();
    let entered = page.controls.entered(&page.tree).unwrap();
    let mut kept = Tree::new();
    kept.apply_snapshot(&entered, &Limits::DEFAULT).unwrap();
    // Two controls, in their form: not the page's text, nor what it wrote in a control the user
    // did not touch.
    assert_eq!(
        kept.dump(),
        "\
1 box
  2 form fallback=box key=\"order\"
    3 text_area fallback=text key=\"note\" name=\"note\" edits=1 \"ring twice\"
    4 radio_group fallback=box key=\"size\" name=\"size\" value=\"l\" edits=1
      5 option fallback=text value=\"l\" \"\"
"
    );
    // Read back for a page that has none of it, all of it is left over.
    let made = Controls::restarted_from(&entered, &Tree::new(), &Limits::DEFAULT).unwrap();
    let said: Vec<_> = made.left.iter().map(|l| l.label.as_deref()).collect();
    assert_eq!(said, [Some("note"), Some("size")]);
    // Whoever keeps it may hand back anything.
    assert!(Controls::restarted_from(b"not a snapshot", &page.tree, &Limits::DEFAULT).is_err());
}

#[test]
fn a_control_that_could_be_either_of_two_is_still_unsure_when_only_one_was_changed() {
    let twice = |key: &str| texted(Element::TextInput, &[(Prop::Key, s(key))], "");
    let pair = |key| {
        el(
            Element::Box,
            &[],
            vec![
                el(Element::Box, &[], vec![twice(key)]),
                el(Element::Box, &[], vec![twice(key)]),
            ],
        )
    };
    let mut old = numbered(0, vec![pair("line")]);
    let first = old.id("line");
    let limits = old.limits;
    old.controls
        .act(
            &old.tree,
            Action::Edit {
                node: first,
                text: "which".to_owned(),
            },
            &limits,
        )
        .unwrap();
    // The page that comes has one of them.
    let (page, _, left) = restart(old, numbered(1, vec![twice("line")]));
    assert_eq!(left.len(), 1);
    assert_eq!(page.text("line"), "");
}

#[test]
fn the_user_goes_on_while_a_page_is_started_again() {
    let order = || vec![form("", Report::Edit, false, Vec::new())];
    let mut page = numbered(0, order());
    let events = edit(&mut page, "name", "a");
    page.deliver(&events);
    page.controls = page.controls.clone().without_page();
    assert!(edit(&mut page, "name", "ab").is_empty(), "nothing hears it");
    let send = page.id("send");
    assert_eq!(
        page.act(Action::Activate(send)),
        Err(ControlError::NotRunning(send))
    );
    let (mut page, _, _) = restart(page, numbered(1, order()));
    let events = page.controls.takeover(&page.tree);
    assert!(matches!(&events[..], [Event::Value { edits: 2, value, .. }] if value == "ab"));
}

/// The tree of a page with one of everything a late or false event can name.
fn takes_all_kinds() -> Tree {
    let on = Value::Bool(true);
    let key = |k: &str| (Prop::Key, s(k));
    let click = (Prop::Clickable, on.clone());
    let send = (Prop::Submits, on.clone());
    let off = (Prop::Disabled, on.clone());
    let busy = (Prop::Pending, on.clone());
    let button = |props: &[(Prop, Value)]| el(Element::Button, props, vec![Desc::text("Go")]);
    let input = |props: &[(Prop, Value)], text: &str| texted(Element::TextInput, props, text);
    let named = |n: &str| (Prop::Name, s(n));
    let page = el(
        Element::Box,
        &[key("all")],
        vec![
            button(&[key("go"), click.clone()]),
            button(&[key("off"), click.clone(), off.clone()]),
            button(&[key("busy"), click.clone(), busy.clone()]),
            el(Element::Box, &[key("box"), click], vec![Desc::text("x")]),
            input(&[key("ro"), (Prop::ReadOnly, on.clone())], ""),
            input(&[key("dead"), off.clone()], ""),
            el(
                Element::Form,
                &[key("shut")],
                vec![
                    button(&[send.clone(), off.clone()]),
                    button(&[send.clone(), busy]),
                ],
            ),
            el(
                Element::Form,
                &[key("form")],
                vec![
                    input(
                        &[
                            key("name"),
                            named("name"),
                            (Prop::MaxLength, Value::Count(3)),
                        ],
                        "Ada",
                    ),
                    input(&[key("unnamed")], ""),
                    texted(Element::TextArea, &[key("note"), named("note")], "a\nb"),
                    el(
                        Element::Checkbox,
                        &[key("gift"), named("gift"), (Prop::Checked, on)],
                        vec![],
                    ),
                    el(
                        Element::Select,
                        &[key("size"), named("size"), (Prop::Value, s("s"))],
                        vec![
                            texted(Element::Option, &[(Prop::Value, s("s"))], "S"),
                            texted(Element::Option, &[(Prop::Value, s("l")), off], "L"),
                            texted(Element::Option, &[], "None"),
                        ],
                    ),
                    button(&[send]),
                ],
            ),
        ],
    );
    let mut p = Producer::new(Limits::DEFAULT);
    p.render(&page).unwrap();
    // The page heard of two edits of the name.
    let name = node_of(p.tree(), "name");
    p.saw(name, 2, &ControlValue::Text("Ada".to_owned()))
        .unwrap();
    p.tree().clone()
}

fn node_of(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap()
}

fn text(t: &str) -> ControlValue {
    ControlValue::Text(t.to_owned())
}

#[test]
fn a_box_and_a_button_are_clicked_and_nothing_else_is() {
    let mut tree = Tree::new();
    let ops = "create 1 box
         create 2 box
         create 3 button fallback=box
         create 4 ?2000 fallback=box
         create 5 form fallback=box
         create 6 paragraph fallback=box
         create 7 scroll fallback=box
         create 8 image fallback=text
         set 8 src=\"/a.png\" image_width=1 image_height=1
         create 9 list fallback=box
         set 9 total_rows=0 row_height=20
         create 10 text
         create 11 radio_group fallback=box
         create 12 ?2001
         insert 1 0 2
         insert 1 1 3
         insert 1 2 4
         insert 1 3 5
         insert 1 4 6
         insert 1 5 7
         insert 1 6 8
         insert 1 7 9
         insert 1 8 10
         insert 1 9 11
         insert 1 10 12
         root 1";
    let clickable: String = (2..=12)
        .map(|n| format!("\nset {n} clickable=true"))
        .collect();
    let batch = encode(&parse_ops(&format!("{ops}{clickable}")).unwrap());
    tree.apply_snapshot(&batch, &Limits::DEFAULT).unwrap();
    let id = |n: u32| NodeId::new(n).unwrap();
    let mut controls = Controls::new();
    for n in 2..=12 {
        let click = Event::Click { node: id(n) };
        // A box, a button, and what is drawn as one.
        let clicked = n <= 4;
        let sent = controls.act(&tree, Action::Activate(id(n)), &Limits::DEFAULT);
        let expected: Vec<Event> = clicked.then_some(click.clone()).into_iter().collect();
        assert_eq!(sent, Ok(expected), "node {n}");
        assert_eq!(taken(&tree, click.clone()), clicked.then_some(click));
        let early = Controls::waiting().act(&tree, Action::Activate(id(n)), &Limits::DEFAULT);
        assert_eq!(early.is_err(), clicked, "node {n}: {early:?}");
        // The radio group takes the focus as the control it is.
        assert_eq!(focusable(&tree, id(n)), clicked || n == 11, "node {n}");
    }
}

#[test]
fn a_page_takes_only_what_the_user_can_do_to_it_now() {
    let tree = takes_all_kinds();
    let id = |k: &str| node_of(&tree, k);
    let click = |k: &str| Event::Click { node: id(k) };
    let value = |k: &str, edits: u32, t: &str| Event::Value {
        node: id(k),
        edits,
        value: t.to_owned(),
    };
    let change = |k: &str, value: ControlValue| Event::Change {
        node: id(k),
        edits: 1,
        value,
    };
    let submit = |k: &str| Event::Submit {
        node: id(k),
        fields: vec![],
    };
    for event in [
        click("go"),
        click("box"),
        value("name", 3, "Bo"),
        // The count last heard of, with another text: the page wrote over it, the user kept it.
        value("name", 2, "Bo"),
        // Characters, not bytes.
        value("name", 3, "\u{e9}\u{e9}\u{e9}"),
        value("note", 1, "two\nlines"),
        change("gift", ControlValue::Checked(false)),
        change("size", chosen("s")),
        change("size", chosen("")),
        change("size", ControlValue::Chosen(None)),
    ] {
        assert_eq!(taken(&tree, event.clone()), Some(event));
    }
    for event in [
        Event::Click {
            node: NodeId::new(999).unwrap(),
        },
        click("all"),
        click("off"),
        click("busy"),
        click("name"),
        value("ro", 1, "x"),
        value("dead", 1, "x"),
        value("name", 1, "Bo"),
        value("name", 3, "four"),
        value("name", 3, "a\n"),
        value("name", 3, "a\r"),
        value("gift", 1, "x"),
        value("box", 1, "x"),
        change("gift", text("x")),
        change("gift", chosen("s")),
        change("note", text("x")),
        change("size", ControlValue::Checked(true)),
        change("size", chosen("l")),
        change("size", chosen("xl")),
        submit("shut"),
        submit("all"),
        Event::Unknown {
            tag: 99,
            node: id("go"),
            payload: vec![],
        },
    ] {
        assert_eq!(taken(&tree, event.clone()), None, "{event:?}");
    }
}

#[test]
fn a_submit_is_taken_with_every_named_control_the_form_has_and_no_other() {
    let tree = takes_all_kinds();
    let id = |k: &str| node_of(&tree, k);
    let field = |k: &str, name: &str, edits: u32, value: ControlValue| Field {
        node: id(k),
        name: name.to_owned(),
        edits,
        value,
    };
    let take = |fields: Vec<Field>| {
        let form = id("form");
        match taken(&tree, Event::Submit { node: form, fields }) {
            Some(Event::Submit { node, fields }) if node == form => fields,
            other => panic!("{other:?}"),
        }
    };
    let held = [
        field("name", "name", 2, text("Ada")),
        field("note", "note", 0, text("a\nb")),
        field("gift", "gift", 0, ControlValue::Checked(true)),
        field("size", "size", 0, chosen("s")),
    ];
    // What a reader sends, in the order of the tree whatever its own is.
    let sent = [
        field("name", "name", 2, text("Bo")),
        field("note", "note", 4, text("")),
        field("gift", "gift", 1, ControlValue::Checked(false)),
        // Chosen before the page disabled it: a submit says what the control shows.
        field("size", "size", 1, chosen("l")),
    ];
    assert_eq!(take(sent.to_vec()), sent);
    assert_eq!(take(sent.iter().rev().cloned().collect()), sent);
    // Nothing it says: what the page has.
    assert_eq!(take(vec![]), held);
    // An older count, what a control cannot be in, a name of its own, a control with no name,
    // one of no form and no control at all.
    assert_eq!(
        take(vec![
            field("name", "name", 1, text("Bo")),
            field("note", "note", 1, ControlValue::Checked(true)),
            field("gift", "admin", 1, ControlValue::Checked(false)),
            field("size", "size", 1, chosen("xl")),
            field("unnamed", "admin", 1, text("yes")),
            field("ro", "ro", 1, text("yes")),
            field("go", "go", 1, text("yes")),
        ]),
        [
            held[0].clone(),
            held[1].clone(),
            field("gift", "gift", 1, ControlValue::Checked(false)),
            held[3].clone(),
        ]
    );
    assert_eq!(take(vec![field("name", "name", 3, text("four"))]), held);
    // A control said more than once: the last is what counts, also when it cannot be.
    let last = |value: ControlValue| {
        let first = field("name", "name", 3, text("Bo"));
        let between = field("gift", "gift", 0, ControlValue::Checked(true));
        take(vec![first, between, field("name", "name", 2, value)])
    };
    assert_eq!(last(text("Cy"))[0], field("name", "name", 2, text("Cy")));
    assert_eq!(last(text("four")), held);
}

#[test]
fn a_page_takes_the_change_of_a_disclosure_it_asked_to_hear_of_and_of_no_other() {
    let toggle = |name: &str, more: &[(Prop, Value)]| {
        let mut props = vec![
            (Prop::Key, s(name)),
            (Prop::Name, s(name)),
            (Prop::Toggles, s(&format!("{name}-more"))),
        ];
        props.extend_from_slice(more);
        el(Element::Disclosure, &props, vec![])
    };
    let more = |name: &str| el(Element::Box, &[(Prop::Key, s(name))], vec![]);
    let edit = (Prop::Report, Value::Report(Report::Edit));
    let done = (Prop::Report, Value::Report(Report::Done));
    let page = el(
        Element::Form,
        &[(Prop::Key, s("form"))],
        vec![
            toggle("asks", std::slice::from_ref(&edit)),
            toggle("done", &[done]),
            toggle("silent", &[]),
            toggle("off", &[edit, (Prop::Disabled, Value::Bool(true))]),
            more("asks-more"),
            more("done-more"),
            more("silent-more"),
            more("off-more"),
            el(
                Element::Button,
                &[(Prop::Submits, Value::Bool(true))],
                vec![],
            ),
        ],
    );
    let mut p = Producer::new(Limits::DEFAULT);
    p.render(&page).unwrap();
    let asks = node_of(p.tree(), "asks");
    p.saw(asks, 2, &ControlValue::Checked(true)).unwrap();
    let tree = p.tree();
    let change = |k: &str, edits: u32, value: ControlValue| Event::Change {
        node: node_of(tree, k),
        edits,
        value,
    };
    for event in [
        change("asks", 3, ControlValue::Checked(false)),
        change("asks", 2, ControlValue::Checked(false)),
        change("done", 1, ControlValue::Checked(true)),
    ] {
        assert_eq!(taken(tree, event.clone()), Some(event));
    }
    for event in [
        change("asks", 1, ControlValue::Checked(false)),
        change("asks", 3, chosen("asks")),
        change("asks", 3, text("true")),
        change("silent", 1, ControlValue::Checked(true)),
        change("off", 1, ControlValue::Checked(true)),
        Event::Click { node: asks },
    ] {
        assert_eq!(taken(tree, event.clone()), None, "{event:?}");
    }
    // What is open is no answer to a form, whatever a reader says.
    let form = node_of(tree, "form");
    let fields = vec![Field {
        node: asks,
        name: "asks".to_owned(),
        edits: 3,
        value: ControlValue::Checked(false),
    }];
    assert_eq!(
        taken(tree, Event::Submit { node: form, fields }),
        Some(Event::Submit {
            node: form,
            fields: vec![]
        })
    );
}

#[test]
fn a_question_for_rows_is_taken_when_the_list_has_them() {
    let list = |total: u32| {
        el(
            Element::List,
            &[
                (Prop::Key, s("orders")),
                (Prop::TotalRows, Value::Count(total)),
                (Prop::RowHeight, Value::Count(20)),
            ],
            vec![el(
                Element::ListRest,
                &[],
                vec![Desc::text("There are more.")],
            )],
        )
    };
    let page = |total| {
        el(
            Element::Box,
            // Said of what is no list, it means nothing.
            &[
                (Prop::Key, s("page")),
                (Prop::TotalRows, Value::Count(5000)),
            ],
            vec![
                el(
                    Element::Scroll,
                    &[(Prop::Key, s("area"))],
                    vec![Desc::text("Notes")],
                ),
                list(total),
            ],
        )
    };
    let mut drawn = Page::new(&page(5000));
    let ask = |node, first, last| Event::Viewport {
        node,
        rows: RowRange { first, last },
    };
    let orders = drawn.id("orders");
    let most = Limits::DEFAULT.max_list_rows as u32;
    for event in [
        ask(orders, 0, 0),
        ask(orders, 40, 60),
        ask(orders, 4999, 4999),
        ask(orders, 7, 6 + most),
    ] {
        assert_eq!(taken(&drawn.tree, event.clone()), Some(event));
    }
    for event in [
        ask(NodeId::new(999).unwrap(), 0, 1),
        ask(drawn.id("page"), 0, 1),
        ask(drawn.id("area"), 0, 1),
        // From a later row to an earlier, past the end, and more than a list holds at once.
        ask(orders, 7, 6),
        ask(orders, 4999, 5000),
        ask(orders, 5000, 5001),
        ask(orders, u32::MAX, u32::MAX),
        ask(orders, 7, 7 + most),
        ask(orders, 0, u32::MAX),
    ] {
        assert_eq!(taken(&drawn.tree, event.clone()), None, "{event:?}");
    }
    // The list got shorter after its reader asked: it is asked again for what it has.
    drawn.render(&page(50));
    assert_eq!(taken(&drawn.tree, ask(orders, 40, 60)), None);
    let now = ask(orders, 40, 49);
    assert_eq!(taken(&drawn.tree, now.clone()), Some(now));
    drawn.render(&page(0));
    assert_eq!(taken(&drawn.tree, ask(orders, 0, 0)), None);
}
