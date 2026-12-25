//! The rows a producer sends to a reader that knows templates: which of them share one, when it is
//! declared, and that the reader gets what it would have got without.

use rweb_view::url::Url;
use rweb_view::{
    Applied, Attach, BatchKind, ControlValue, Desc, DescContent, Element, Limits, NodeId, NodeKind,
    Op, ProduceError, Produced, Producer, Props, Template, TemplateId, TemplateUse, Tree, template,
};

fn known(element: Element, props: Props, children: Vec<Desc>) -> Desc {
    Desc {
        kind: NodeKind::Known(element),
        props,
        content: DescContent::Children(children),
    }
}

/// An order as a page lists it: which row it is, what it says, and where it leads.
#[derive(Clone, Copy)]
struct Order {
    row: u32,
    state: &'static str,
    /// Why it came back: a paragraph more in its row.
    why: Option<&'static str>,
}

fn order(row: u32) -> Order {
    Order {
        row,
        state: "sent",
        why: None,
    }
}

fn row_of(order: &Order) -> Desc {
    let (mut row, mut link, mut inside) = (Props::new(), Props::new(), Props::new());
    row.set_row_index(order.row);
    link.set_href(Url::new(format!("/orders/{}", order.row)).unwrap());
    inside.set_label("an order");
    let mut words = vec![
        Desc::text(format!("Order {}", order.row)),
        Desc::text(order.state),
    ];
    words.extend(order.why.map(Desc::text));
    let inside = known(Element::Box, inside, words);
    known(
        Element::Row,
        row,
        vec![known(Element::LinkBox, link, vec![inside])],
    )
}

/// A list of 1,000 rows that holds `rows`.
fn list(rows: impl IntoIterator<Item = Desc>) -> Desc {
    let mut children: Vec<Desc> = rows.into_iter().collect();
    children.push(known(Element::ListRest, Props::new(), vec![]));
    let mut p = Props::new();
    p.set_total_rows(1000);
    p.set_row_height(20);
    known(Element::List, p, children)
}

fn orders(rows: impl IntoIterator<Item = Order>) -> Desc {
    list(rows.into_iter().map(|o| row_of(&o)))
}

/// A producer, the one for a reader without templates beside it, and the reader of each.
struct Pair {
    producer: Producer,
    plain: Producer,
    reader: Tree,
    limits: Limits,
}

impl Pair {
    fn new() -> Self {
        Self::within(Limits::DEFAULT)
    }

    fn within(limits: Limits) -> Self {
        Self {
            producer: Producer::for_level(limits, template::LEVEL),
            plain: Producer::new(limits),
            reader: Tree::new(),
            limits,
        }
    }

    /// Renders `page`, which the reader takes: what it writes out is the batch of the producer that
    /// sends plain rows, and that is no smaller.
    fn render(&mut self, page: &Desc) -> Vec<Op> {
        let sent = self.producer.render(page).unwrap();
        let plain = self.plain.render(page).unwrap();
        assert_eq!(sent.kind, plain.kind);
        assert_eq!(self.read(&sent).ops, plain.ops);
        assert!(sent.encode().len() <= plain.encode().len());
        assert_eq!(&self.reader, self.producer.tree());
        assert_eq!(self.producer.tree(), self.plain.tree());
        assert_eq!(Desc::of_tree(&self.reader).as_ref(), Some(page));
        sent.ops
    }

    fn read(&mut self, sent: &Produced) -> Applied {
        let (bytes, limits) = (sent.encode(), &self.limits);
        match sent.kind {
            BatchKind::Snapshot => self.reader.apply_snapshot(&bytes, limits),
            BatchKind::Patch => self.reader.apply_patch(&bytes, limits),
        }
        .unwrap()
    }
}

fn lines(ops: &[Op]) -> Vec<String> {
    ops.iter().map(ToString::to_string).collect()
}

/// How many templates `ops` declare, how many uses they make, and how many nodes one by one.
fn counts(ops: &[Op]) -> (usize, usize, usize) {
    let count = |f: fn(&Op) -> bool| ops.iter().filter(|op| f(op)).count();
    (
        count(|op| matches!(op, Op::Template { .. })),
        count(|op| matches!(op, Op::UseTemplate(_))),
        count(|op| matches!(op, Op::Create { .. })),
    )
}

/// The node of each row `producer` sent, by the row's index.
fn row_node(producer: &Producer, index: u32) -> NodeId {
    let tree = producer.tree();
    let is = |id: &NodeId| tree.get(*id).unwrap().props().row_index() == Some(index);
    let list = tree.get(tree.root().unwrap()).unwrap();
    list.children().iter().copied().find(is).unwrap()
}

#[test]
fn what_rows_share_is_said_once() {
    let mut pair = Pair::new();
    let first = pair.render(&orders([7, 8, 9].map(order)));
    assert_eq!(
        lines(&first),
        [
            "template 1 3 0:row fallback=box row_index=$1 1:link_box fallback=box href=$2 \
             2:box label=\"an order\" 3:text $3 3:text \"sent\"",
            "create 1 list fallback=box",
            "set 1 total_rows=1000 row_height=20",
            "root 1",
            "use_template 1 2 1 0 7 url:\"/orders/7\" \"Order 7\"",
            "use_template 1 7 1 1 8 url:\"/orders/8\" \"Order 8\"",
            "use_template 1 12 1 2 9 url:\"/orders/9\" \"Order 9\"",
            "create 17 list_rest fallback=box",
            "insert 1 3 17",
        ]
    );
    // The reader has it for the rows that come later: one of them is enough.
    let scrolled = pair.render(&orders([8, 9, 10].map(order)));
    assert_eq!(
        lines(&scrolled),
        [
            "remove 2",
            "use_template 1 18 1 2 10 url:\"/orders/10\" \"Order 10\"",
        ]
    );
}

#[test]
fn a_reader_below_the_level_of_templates_gets_none() {
    let pages = [0, 5, 20].map(|from| orders((from..from + 10).map(order)));
    let sent = |mut producer: Producer| -> Vec<Produced> {
        let mut sent: Vec<Produced> = pages
            .iter()
            .map(|page| producer.render(page).unwrap())
            .collect();
        producer.resync();
        sent.push(producer.render(&pages[0]).unwrap());
        sent
    };
    let templates = |sent: &[Produced]| -> Vec<usize> {
        let of = |op: &&Op| matches!(op, Op::Template { .. } | Op::UseTemplate(_));
        sent.iter()
            .map(|p| p.ops.iter().filter(of).count())
            .collect()
    };
    let plain = sent(Producer::new(Limits::DEFAULT));
    assert_eq!(templates(&plain), [0; 4]);
    for level in 0..template::LEVEL {
        assert_eq!(sent(Producer::for_level(Limits::DEFAULT, level)), plain);
    }
    for level in [template::LEVEL, template::LEVEL + 1, u32::MAX] {
        let shorter = sent(Producer::for_level(Limits::DEFAULT, level));
        assert_eq!(templates(&shorter), [11, 5, 10, 11], "level {level}");
    }
}

#[test]
fn a_producer_told_the_level_of_its_reader_later_shortens_the_rows_from_then_on() {
    let page = |from: u32| orders((from..from + 10).map(order));
    let mut pair = Pair::new();
    pair.producer = Producer::new(Limits::DEFAULT);
    for level in 0..template::LEVEL {
        pair.producer.shorten_rows(level);
    }
    let (templates, uses, _) = counts(&pair.render(&page(0)));
    assert_eq!((templates, uses), (0, 0));
    pair.producer.shorten_rows(template::LEVEL);
    assert_eq!(counts(&pair.render(&page(10))), (1, 10, 0));
    // It is never turned off, and told again it still knows what it declared.
    for level in [0, template::LEVEL] {
        pair.producer.shorten_rows(level);
        let from = 20 + 10 * level;
        assert_eq!(counts(&pair.render(&page(from))), (0, 10, 0));
    }
}

#[test]
fn a_snapshot_starts_again_with_no_template() {
    let mut pair = Pair::new();
    pair.render(&orders((0..10).map(order)));
    let page = orders((5..15).map(order));
    assert_eq!(counts(&pair.render(&page)), (0, 5, 0));
    for _ in 0..2 {
        pair.producer.resync();
        pair.plain.resync();
        // A reader that starts from nothing takes it.
        pair.reader = Tree::new();
        let again = pair.render(&page);
        assert_eq!(counts(&again), (1, 10, 2));
        assert_eq!(pair.reader.templates().count(), 1);
        // And what follows uses what that snapshot declared.
        let next = pair.render(&orders((6..16).map(order)));
        assert_eq!(counts(&next), (0, 1, 0));
        pair.render(&page);
    }
}

#[test]
fn rows_that_are_not_alike_share_no_template() {
    let returned = |row| Order {
        why: Some("The box was crushed."),
        ..order(row)
    };
    // One row in three has a paragraph more: two kinds of rows, each with a template.
    let every = |rows: std::ops::Range<u32>| {
        orders(rows.map(|row| match row % 3 {
            0 => returned(row),
            _ => order(row),
        }))
    };
    let mut pair = Pair::new();
    let first = pair.render(&every(0..12));
    assert_eq!(counts(&first), (2, 12, 2));
    let names: Vec<_> = pair.reader.templates().map(|(id, _)| id.get()).collect();
    assert_eq!(names, [1, 2]);
    assert_eq!(counts(&pair.render(&every(3..15))), (0, 3, 0));

    // A row that is like no other goes as it is, wherever it is among them.
    for odd in [0, 5, 9] {
        let page = orders((0..10).map(|row| match row == odd {
            true => returned(row),
            false => order(row),
        }));
        let mut pair = Pair::new();
        // The list, what stands for its other rows, and the six nodes of that row.
        assert_eq!(counts(&pair.render(&page)), (1, 9, 8));
    }

    // Each of these differs from the others in what it is made of, not in a value.
    let row = |props: fn(&mut Props), inside: Desc| {
        let mut p = Props::new();
        props(&mut p);
        known(Element::Row, p, vec![inside])
    };
    let long = "a text that is long enough for a template to pay in two rows";
    let page = list([
        row(|p| p.set_row_index(0), Desc::text(long)),
        row(
            |p| p.set_row_index(1),
            Desc::boxed(Props::new(), vec![Desc::text(long)]),
        ),
        row(
            |p| {
                p.set_row_index(2);
                p.set_label("labelled");
            },
            Desc::text(long),
        ),
        row(
            |p| {
                p.set_row_index(3);
                p.set_key("named");
            },
            Desc::text(long),
        ),
    ]);
    let mut pair = Pair::new();
    assert_eq!(counts(&pair.render(&page)), (0, 0, 11));
}

#[test]
fn a_template_is_declared_only_if_it_pays() {
    // Rows of one node each, with a number of texts that differ in all of them: the more there
    // are, the less there is to share.
    let row = |index: u32, texts: usize| {
        let mut p = Props::new();
        p.set_row_index(index);
        let set: [fn(&mut Props, String); 5] = [
            |p, text| p.set_key(text),
            |p, text| p.set_label(text),
            |p, text| p.set_name(text),
            |p, text| p.set_tooltip(text),
            |p, text| p.set_value(text),
        ];
        for (set, name) in std::iter::zip(set, 'a'..).take(texts) {
            set(&mut p, format!("{name}{index}"));
        }
        known(Element::Row, p, vec![])
    };
    let bytes = |ops: &[Op]| ops.iter().map(Op::encoded_len).sum::<usize>();
    let mut gains = Vec::new();
    for rows in 1..4 {
        for texts in 0..=5 {
            let page = list((0..rows).map(|index| row(index, texts)));
            let sent = Pair::new().render(&page);
            // What it would take with a template, whether or not there is one.
            let of = &page.children()[..rows as usize];
            let shared = Template::of(of, &Limits::DEFAULT).unwrap();
            let mut with: Vec<Op> = (0..)
                .zip(of)
                .map(|(index, row)| {
                    TemplateUse {
                        template: TemplateId::new(1).unwrap(),
                        first: NodeId::new(2 + index).unwrap(),
                        attach: Attach::Under {
                            parent: NodeId::new(1).unwrap(),
                            index,
                        },
                        values: shared.values(row, &Limits::DEFAULT).unwrap(),
                    }
                    .into()
                })
                .collect();
            with.push(Op::Template {
                id: TemplateId::new(1).unwrap(),
                template: shared,
            });
            let plain = Producer::new(Limits::DEFAULT).render(&page).unwrap().ops;
            let is_row = |op: &&Op| match op {
                Op::Create { id, .. } | Op::Set { id, .. } | Op::Insert { child: id, .. } => {
                    (2..2 + rows).contains(&id.get())
                }
                _ => false,
            };
            let gain = plain
                .iter()
                .filter(is_row)
                .map(Op::encoded_len)
                .sum::<usize>() as i64
                - bytes(&with) as i64;
            if gain > 0 && rows > 1 {
                assert_eq!(counts(&sent), (1, rows as usize, 2), "{rows} {texts}");
                assert_eq!((bytes(&plain) - bytes(&sent)) as i64, gain);
            } else {
                assert_eq!(sent, plain, "{rows} {texts}");
            }
            gains.push(gain.signum());
        }
    }
    // Some would take more, some as much, and some less.
    for sign in [-1, 0, 1] {
        assert!(gains[6..].contains(&sign), "{gains:?}");
    }
}

#[test]
fn what_differed_once_has_a_hole_from_then_on() {
    let mut pair = Pair::new();
    let in_state = |from: u32, states: &[&'static str]| {
        orders((from..).zip(states).map(|(row, state)| Order {
            state,
            ..order(row)
        }))
    };
    pair.render(&in_state(0, &["sent"; 6]));
    // The word that was the same in all rows is another in these. A template for them has a hole
    // there, and stays beside the one the reader has.
    let packed = pair.render(&in_state(6, &["packed", "packed", "packed", "sent"]));
    assert_eq!(counts(&packed), (1, 4, 0));
    assert_eq!(
        packed[0].to_string(),
        "template 2 4 0:row fallback=box row_index=$1 1:link_box fallback=box href=$2 \
         2:box label=\"an order\" 3:text $3 3:text $4"
    );
    let which = |ops: &[Op]| -> Vec<u32> {
        ops.iter()
            .filter_map(|op| match op {
                Op::UseTemplate(u) => Some(u.template.get()),
                _ => None,
            })
            .collect()
    };
    // Each row by the one that says the most of it.
    assert_eq!(which(&packed), [2, 2, 2, 1]);
    let later = pair.render(&in_state(10, &["lost", "sent", "packed", "sent"]));
    assert_eq!(counts(&later), (0, 4, 0));
    assert_eq!(which(&later), [2, 1, 2, 1]);
}

#[test]
fn one_row_gets_a_template_only_beside_those_the_reader_has() {
    let with = |rows: &[(u32, &'static str)]| {
        orders(rows.iter().map(|(row, state)| Order {
            state,
            ..order(*row)
        }))
    };
    // A row that no other is like goes as it is, however much a template would say of it.
    let mut pair = Pair::new();
    assert_eq!(counts(&pair.render(&with(&[(0, "sent")]))), (0, 0, 7));
    // And so does the next one, by itself in its batch: what it is like was not sent as a use.
    let two = [(0, "sent"), (1, "sent")];
    assert_eq!(counts(&pair.render(&with(&two))), (0, 0, 5));
    let four = [two.as_slice(), &[(2, "sent"), (3, "sent")]].concat();
    assert_eq!(counts(&pair.render(&with(&four))), (1, 2, 0));
    // Now one row that differs from what is the same in those is enough for another.
    let five = [four.as_slice(), &[(4, "lost")]].concat();
    assert_eq!(counts(&pair.render(&with(&five))), (1, 1, 0));
    let six = [five.as_slice(), &[(5, "packed")]].concat();
    assert_eq!(counts(&pair.render(&with(&six))), (0, 1, 0));
}

#[test]
fn a_row_that_was_a_use_is_changed_moved_and_removed_like_any_other() {
    let mut pair = Pair::new();
    let named = |orders: &[(&str, &'static str)]| {
        list((0..).zip(orders).map(|(row, (name, state))| {
            let mut desc = row_of(&Order {
                state,
                ..order(row)
            });
            desc.props.set_key(*name);
            desc
        }))
    };
    let first = pair.render(&named(&[("a", "sent"), ("b", "sent"), ("c", "sent")]));
    assert_eq!(counts(&first), (1, 3, 2));
    // Which row it is, its name, where it leads and its first text are its own. One other thing
    // changes in one row: the word is a node of the use, the eleventh of the list's.
    let changed = pair.render(&named(&[("a", "sent"), ("b", "lost"), ("c", "sent")]));
    assert_eq!(lines(&changed), ["text 11 \"lost\""]);
    // The last row goes first: it is moved, and says what is another now.
    let moved = pair.render(&named(&[("c", "sent"), ("a", "sent"), ("b", "lost")]));
    assert_eq!(moved[0].to_string(), "insert 1 0 12");
    assert_eq!(counts(&moved), (0, 0, 0));
    assert_eq!(row_node(&pair.producer, 0).get(), 12);
    // One goes, and another comes where it was, with ids of its own.
    let changed = pair.render(&named(&[("c", "sent"), ("d", "sent"), ("b", "lost")]));
    assert_eq!(
        lines(&changed),
        [
            "remove 2",
            "use_template 1 18 1 1 \"d\" 1 url:\"/orders/1\" \"Order 1\"",
        ]
    );
    // And it can become another kind of row: that is more nodes in it.
    let mut page = named(&[("c", "sent"), ("d", "sent"), ("b", "lost")]);
    let DescContent::Children(rows) = &mut page.content else {
        unreachable!()
    };
    let DescContent::Children(inside) = &mut rows[1].content else {
        unreachable!()
    };
    inside.push(Desc::text("and more"));
    assert_eq!(
        lines(&pair.render(&page)),
        ["create 23 text", "text 23 \"and more\"", "insert 18 1 23"]
    );
}

#[test]
fn rows_past_a_bound_on_templates_go_plainly() {
    let limits = |f: &dyn Fn(&mut Limits)| {
        let mut limits = Limits::DEFAULT;
        f(&mut limits);
        limits
    };
    let returned = |row| Order {
        why: Some("The box was crushed."),
        ..order(row)
    };
    let page = orders((0..8).map(|row| match row % 2 {
        0 => returned(row),
        _ => order(row),
    }));
    let sent = |f: &dyn Fn(&mut Limits)| counts(&Pair::within(limits(f)).render(&page));
    // Four rows of six nodes and four of five, and two nodes beside them.
    assert_eq!(sent(&|_| {}), (2, 8, 2));
    // The kind that comes first gets the one template there may be.
    assert_eq!(sent(&|l| l.max_templates = 1), (1, 4, 22));
    assert_eq!(sent(&|l| l.max_templates = 0), (0, 0, 46));
    assert_eq!(sent(&|l| l.max_template_nodes = 6), (2, 8, 2));
    assert_eq!(sent(&|l| l.max_template_nodes = 5), (1, 4, 26));
    assert_eq!(sent(&|l| l.max_template_nodes = 4), (0, 0, 46));
    assert_eq!(sent(&|l| l.max_template_holes = 3), (2, 8, 2));
    assert_eq!(sent(&|l| l.max_template_holes = 2), (0, 0, 46));
    assert_eq!(sent(&|l| l.max_template_bytes = 20), (0, 0, 46));
    // "/orders/1" is nine bytes long, and the words the same in all of a kind fill no hole.
    let of_long_words = orders((0..8).map(|row| Order {
        state: "somewhere on its way",
        ..order(row)
    }));
    let within = |bytes| limits(&|l| l.max_hole_bytes = bytes);
    let sent = |bytes, page: &Desc| counts(&Pair::within(within(bytes)).render(page));
    assert_eq!(sent(20, &of_long_words), (1, 8, 2));
    assert_eq!(sent(19, &of_long_words), (0, 0, 42));
}

#[test]
fn one_long_row_does_not_keep_the_others_from_a_template() {
    let long = "w".repeat(Limits::DEFAULT.max_hole_bytes + 1);
    let text = |index: u32, text: &str| {
        let mut p = Props::new();
        p.set_row_index(index);
        known(Element::Row, p, vec![Desc::text(text)])
    };
    let page = list((0..5).map(|i| text(i, if i == 2 { &long } else { "short" })));
    assert_eq!(counts(&Pair::new().render(&page)), (1, 4, 4));
    // One byte less, and it fills a hole.
    let page = list((0..5).map(|i| text(i, if i == 2 { &long[1..] } else { "short" })));
    assert_eq!(counts(&Pair::new().render(&page)), (1, 5, 2));
    // The same for a value of a property.
    let labelled = |index: u32| {
        let mut row = text(index, "short");
        row.props
            .set_label(if index == 2 { "nine more" } else { "some" });
        row
    };
    let page = list((0..5).map(labelled));
    let within = |max_hole_bytes| {
        let limits = Limits {
            max_hole_bytes,
            ..Limits::DEFAULT
        };
        counts(&Pair::within(limits).render(&page))
    };
    assert_eq!(within(9), (1, 5, 2));
    assert_eq!(within(8), (1, 4, 4));
}

#[test]
fn the_rows_of_a_list_in_a_row_are_looked_at_too() {
    let inner = |row: u32, held: std::ops::Range<u32>| {
        let mut p = Props::new();
        p.set_row_index(row);
        known(Element::Row, p, vec![orders(held.map(order))])
    };
    // One row that no other is like, with a list of rows that are.
    let mut pair = Pair::new();
    let sent = pair.render(&list([inner(0, 0..6)]));
    assert_eq!(counts(&sent), (1, 6, 5));
    // Two rows alike in all that they hold are uses as a whole.
    let mut pair = Pair::new();
    let sent = pair.render(&list([inner(0, 0..2), inner(1, 2..4)]));
    assert_eq!(counts(&sent), (1, 2, 2));
    // Of two that are not, the rows in both share one, with that of a list beside it.
    let mut pair = Pair::new();
    let sent = pair.render(&list([inner(0, 0..2), inner(1, 2..5), row_of(&order(2))]));
    assert_eq!(counts(&sent), (1, 5, 13));
    let sent = pair.render(&list([inner(0, 1..4), inner(1, 2..5), row_of(&order(2))]));
    assert_eq!(counts(&sent), (0, 2, 0));
}

#[test]
fn kinds_of_rows_get_their_templates_in_the_order_of_the_first_of_each() {
    let row = |index: u32, label: &str, children| {
        let mut p = Props::new();
        p.set_row_index(index);
        if !label.is_empty() {
            p.set_label(label);
        }
        known(Element::Row, p, children)
    };
    let flat = |index, words: &str| row(index, "", vec![Desc::text(words)]);
    let deep = |index, words: &str| {
        let inside = known(Element::Box, Props::new(), vec![Desc::text(words)]);
        row(index, "", vec![inside])
    };
    let alike = |index, words| row(index, "", vec![list([flat(0, words), flat(1, words)])]);
    let first = "the same in the first of these";
    let words = "the same in the rows of both lists";
    let flat_first = [
        flat(0, words),
        flat(1, words),
        deep(2, words),
        deep(3, words),
    ];
    let deep_first = [
        deep(0, words),
        deep(1, words),
        flat(2, words),
        flat(3, words),
    ];
    // To two rows alike come one more like those, one that is not, and one that differs from the
    // first in too many places for a template. The rows in the last two are looked at from the
    // first on.
    for (both, nodes) in [(flat_first, [2, 3]), (deep_first, [3, 2])] {
        let mut rows = vec![alike(0, first), alike(1, first)];
        let mut pair = Pair::within(Limits {
            max_template_holes: 2,
            ..Limits::DEFAULT
        });
        assert_eq!(counts(&pair.render(&list(rows.clone()))), (1, 2, 2));
        rows.push(alike(2, first));
        rows.push(row(3, "another", vec![list(both)]));
        rows.push(alike(4, words));
        let sent = pair.render(&list(rows));
        assert_eq!(counts(&sent), (2, 7, 6));
        let declared = sent.iter().filter_map(|op| match op {
            Op::Template { template, .. } => Some(template.nodes().len()),
            _ => None,
        });
        assert_eq!(declared.collect::<Vec<_>>(), nodes);
    }
}

#[test]
fn a_refused_render_declares_nothing() {
    let mut pair = Pair::new();
    let mut page = orders([1, 2, 3].map(order));
    let DescContent::Children(rows) = &mut page.content else {
        unreachable!()
    };
    // Twice the same row: no reader takes it.
    rows.push(row_of(&order(3)));
    assert!(matches!(
        pair.producer.render(&page),
        Err(ProduceError::Refused(_))
    ));
    assert_eq!(counts(&pair.render(&orders([1, 2].map(order)))), (1, 2, 2));
    let refused = orders([1, 2, 5, 5, 6].map(order));
    assert!(pair.producer.render(&refused).is_err());
    let sent = pair.render(&orders([1, 2, 5].map(order)));
    assert_eq!(counts(&sent), (0, 1, 0));
}

#[test]
fn a_control_in_a_row_is_sent_again_with_what_the_user_did() {
    let input = |index: u32, text: &str| {
        let (mut row, mut p) = (Props::new(), Props::new());
        row.set_row_index(index);
        p.set_label("How many");
        let input = Desc {
            kind: NodeKind::Known(Element::TextInput),
            props: p,
            content: DescContent::Text(text.into()),
        };
        known(Element::Row, row, vec![input])
    };
    let page = |second: &str| list([input(0, "1"), input(1, second), input(2, "1")]);
    let mut pair = Pair::new();
    assert_eq!(counts(&pair.render(&page("1"))), (1, 3, 2));
    // The user typed in the second. The rows are sent again: that one says after how many edits,
    // which is a property that the others do not have.
    let control = pair
        .producer
        .tree()
        .get(row_node(&pair.producer, 1))
        .unwrap();
    let control = control.children()[0];
    let typed = ControlValue::Text("7".into());
    for producer in [&mut pair.producer, &mut pair.plain] {
        assert_eq!(producer.saw(control, 3, &typed), Ok(true));
        producer.resync();
    }
    let sent = pair.producer.render(&page("7")).unwrap();
    let plain = pair.plain.render(&page("7")).unwrap();
    assert_eq!(counts(&sent.ops), (1, 2, 4));
    assert_eq!(pair.read(&sent).ops, plain.ops);
    let edits = pair.reader.get(control).unwrap().props().edits();
    assert_eq!(edits, Some(3));
}
