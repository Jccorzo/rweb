//! What a page's logic finds when it runs only after its first frame was shown: the user's side of
//! the frame before it is carried over, and the producer goes on from what it sent, its templates
//! included (`docs/VIEW.md`, section 20).

use std::cell::{Cell, RefCell};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use rweb_host::guest::{
    Begun, CallFailed, CallOutput, Export, GuestDriver, GuestHost, GuestInstance, GuestLimits,
    GuestModule, GuestPageInfo, GuestSetup, GuestState, InstanceLimits, StopReason,
};
use rweb_host::view::{Shown, ViewBatch, ViewReader};
use rweb_host::{LocalFuture, PageId};
use rweb_view::guest::{Input, Logs, Output, Request, decode_input};
use rweb_view::vocab::Report;
use rweb_view::{
    Action, Applied, BatchKind, ControlValue, Controls, Desc, DescContent, Element, Event, Limits,
    NodeId, NodeKind, Op, Producer, Props, RowRange, Tree, decode, decode_events, template,
};

// ---- the page --------------------------------------------------------------------------------

fn known(element: Element, content: DescContent, set: impl Fn(&mut Props)) -> Desc {
    let mut props = Props::new();
    set(&mut props);
    Desc {
        kind: NodeKind::Known(element),
        props,
        content,
    }
}

/// A note, and a list of 1,000 rows alike, which holds `rows`.
fn page(rows: std::ops::Range<u32>) -> Desc {
    let row = |index: u32| {
        let said = vec![Desc::text(format!("Order {index}")), Desc::text("sent")];
        known(Element::Row, DescContent::Children(said), |p| {
            p.set_row_index(index);
        })
    };
    let mut held: Vec<Desc> = rows.map(row).collect();
    held.push(known(
        Element::ListRest,
        DescContent::Children(vec![]),
        |_| {},
    ));
    let list = known(Element::List, DescContent::Children(held), |p| {
        p.set_key("rows");
        p.set_total_rows(1000);
        p.set_row_height(20);
    });
    let note = known(Element::TextInput, DescContent::Text("".into()), |p| {
        p.set_key("note");
        p.set_report(Report::Edit);
    });
    Desc::boxed(Props::new(), vec![note, list])
}

fn keyed(tree: &Tree, key: &str) -> NodeId {
    let found = tree.walk().find(|(_, n, _)| n.props().key() == Some(key));
    found.unwrap().0
}

/// The page as it was shown before its logic ran, and what the user typed in its note.
fn shown_before(rows: std::ops::Range<u32>) -> (Tree, Controls) {
    let bytes = Producer::new(Limits::DEFAULT)
        .render(&page(rows))
        .unwrap()
        .encode();
    let (mut tree, mut controls) = (Tree::new(), Controls::waiting());
    let limits = Limits::DEFAULT;
    controls
        .apply(&mut tree, BatchKind::Snapshot, &bytes, &limits)
        .unwrap();
    let node = keyed(&tree, "note");
    controls.act(&tree, Action::Focus(node), &limits).unwrap();
    let text = "Ring twice".to_owned();
    controls
        .act(&tree, Action::Edit { node, text }, &limits)
        .unwrap();
    (tree, controls)
}

fn uses(batch: &[u8]) -> usize {
    let ops = decode(batch, &Limits::DEFAULT).unwrap();
    let is_use = |op: &&Op| matches!(op, Op::UseTemplate(_));
    ops.iter().filter(is_use).count()
}

// ---- the reader ------------------------------------------------------------------------------

#[test]
fn the_next_patch_applies_to_the_frame_that_was_taken_over() {
    let mut producer = Producer::for_level(Limits::DEFAULT, template::LEVEL);
    let mut reader = ViewReader::default();
    let mut show = |reader: &mut ViewReader, seq, rows, new| {
        let sent = producer.render(&page(rows)).unwrap();
        let batch = ViewBatch {
            instance: 1,
            seq,
            kind: sent.kind,
            bytes: sent.encode(),
        };
        assert_eq!(uses(&batch.bytes), new, "each new row is a use");
        let shown = reader.show(PageId(1), Ok(&batch));
        assert!(matches!(shown, Shown::Drawn(_)), "{shown:?}");
        assert_eq!(&**reader.tree(), producer.tree());
    };
    show(&mut reader, 0, 0..10, 10);

    let (_, controls) = shown_before(0..10);
    let shown = reader.tree().clone();
    reader.carry_over(controls).unwrap();
    assert!(Rc::ptr_eq(&shown, reader.tree()), "it shows what it showed");
    let note = keyed(&shown, "note");
    let typed = ControlValue::Text("Ring twice".into());
    assert_eq!(reader.controls().shown(&shown, note), Some(typed.clone()));
    assert_eq!(reader.takeover().len(), 1);

    show(&mut reader, 1, 5..15, 5);
    let now = reader.controls().shown(reader.tree(), note);
    assert_eq!(now, Some(typed));
}

#[test]
fn controls_that_cannot_be_carried_over_change_nothing() {
    let mut producer = Producer::new(Limits::DEFAULT);
    let sent = producer.render(&page(0..3)).unwrap();
    let mut reader = ViewReader::default();
    let batch = ViewBatch {
        instance: 1,
        seq: 0,
        kind: sent.kind,
        bytes: sent.encode(),
    };
    reader.show(PageId(1), Ok(&batch));
    let shown = reader.tree().clone();
    // Fewer nodes than it shows.
    reader.set_limits(Limits {
        max_nodes: 3,
        ..Limits::DEFAULT
    });
    let (_, controls) = shown_before(0..3);
    assert!(reader.carry_over(controls).is_err());
    assert!(Rc::ptr_eq(&shown, reader.tree()));
    let note = keyed(&shown, "note");
    let empty = Some(ControlValue::Text(String::new()));
    assert_eq!(reader.controls().shown(&shown, note), empty);
}

// ---- the driver ------------------------------------------------------------------------------

/// A page whose logic is the test's: it shows the rows it was asked for, and notes each batch it
/// sent, what it was told, and how often it was asked for the whole page.
struct Logic {
    producer: RefCell<Producer>,
    rows: RefCell<std::ops::Range<u32>>,
    sent: Rc<RefCell<Vec<(BatchKind, usize)>>>,
    heard: Rc<RefCell<Vec<Event>>>,
    resyncs: Rc<Cell<usize>>,
}

struct Module(RefCell<Option<Logic>>);

impl GuestModule for Module {
    fn instantiate(
        &self,
        _: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        let logic = Rc::new(self.0.take().expect("one instance"));
        Box::pin(std::future::ready(Ok(logic as Rc<dyn GuestInstance>)))
    }
}

impl GuestInstance for Logic {
    fn call(&self, _: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>> {
        for record in decode_input(&input).unwrap() {
            match record {
                Input::Start(start) => {
                    let level = start.level.unwrap();
                    self.producer
                        .replace(Producer::for_level(Limits::DEFAULT, level));
                }
                Input::Events(bytes) => {
                    for event in decode_events(&bytes, &Limits::DEFAULT).unwrap() {
                        if let Event::Viewport { rows, .. } = event {
                            self.rows.replace(rows.first..rows.last + 1);
                        }
                        self.heard.borrow_mut().push(event);
                    }
                }
                Input::Resync => {
                    self.resyncs.set(self.resyncs.get() + 1);
                    self.producer.borrow_mut().resync();
                }
                other => panic!("not expected: {other:?}"),
            }
        }
        let rows = self.rows.borrow().clone();
        let sent = self.producer.borrow_mut().render(&page(rows)).unwrap();
        let mut output = Output {
            batch: None,
            requests: Vec::new(),
        };
        if !sent.ops.is_empty() {
            let bytes = sent.encode();
            self.sent.borrow_mut().push((sent.kind, uses(&bytes)));
            output.batch = Some((sent.kind, bytes));
        }
        Box::pin(std::future::ready(Ok(CallOutput {
            code: 0,
            output: output.encode(),
        })))
    }
}

/// Notes the kind of each batch that was drawn.
#[derive(Default)]
struct Host(RefCell<Vec<BatchKind>>);

impl GuestHost for Host {
    fn begin(&self, _: Request) -> Begun {
        unreachable!("the page asks for nothing")
    }

    fn log(&self, _: Logs) {}

    fn drawn(&self, _: &Tree, _: &Controls, _: &Applied, kind: BatchKind) {
        self.0.borrow_mut().push(kind);
    }
}

/// Drives `work`, which has all it waits for, to its end.
fn run(work: impl Future<Output = ()>) {
    let work = pin!(work);
    let done = work.poll(&mut Context::from_waker(Waker::noop()));
    assert!(matches!(done, Poll::Ready(())), "it waits for something");
}

#[test]
fn a_page_taken_over_after_its_first_frame_scrolls_with_one_patch() {
    let (sent, heard) = (Rc::default(), Rc::default());
    let resyncs = Rc::<Cell<usize>>::default();
    let logic = Logic {
        producer: RefCell::new(Producer::new(Limits::DEFAULT)),
        rows: RefCell::new(0..10),
        sent: Rc::clone(&sent),
        heard: Rc::clone(&heard),
        resyncs: resyncs.clone(),
    };
    let setup = GuestSetup {
        page: PageId(1),
        origin: "http://site.test".into(),
        info: GuestPageInfo::default(),
        granted: Vec::new(),
        limits: GuestLimits::DEFAULT,
        max_input_bytes: 1 << 20,
    };
    let host = Rc::new(Host::default());
    let module = Rc::new(Module(RefCell::new(Some(logic))));
    let driver = GuestDriver::compiled(module, setup, host.clone());
    run(driver.start());
    assert_eq!(driver.calls(), 1);

    let (_, controls) = shown_before(0..10);
    assert!(driver.carry_over(controls));
    run(driver.settle());
    assert_eq!(driver.calls(), 2, "what the user typed");
    let note = keyed(&driver.tree(), "note");
    let typed = Some(ControlValue::Text("Ring twice".into()));
    assert_eq!(driver.shown(note), typed);
    assert!(
        matches!(&heard.borrow()[..], [Event::Value { node, .. }] if *node == note),
        "{heard:?}"
    );

    let (list, rows) = (
        keyed(&driver.tree(), "rows"),
        RowRange { first: 5, last: 14 },
    );
    assert!(driver.viewport(list, rows));
    run(driver.settle());
    assert_eq!(driver.state(), GuestState::Idle);
    assert_eq!(driver.banner(), None);
    assert_eq!((driver.calls(), resyncs.get()), (3, 0));
    let expected = [(BatchKind::Snapshot, 10), (BatchKind::Patch, 5)];
    assert_eq!(*sent.borrow(), expected);
    assert_eq!(*host.0.borrow(), expected.map(|(kind, _)| kind));
    assert_eq!(Desc::of_tree(&driver.tree()), Some(page(5..15)));
    assert_eq!(driver.shown(note), typed);
}
