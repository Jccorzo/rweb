//! A natively compiled interactive page as the view format (`docs/VIEW.md`): the batches a
//! guest module sends, and the server's first frame of the page.
//!
//! [`describe`] turns a [`Div`] into a [`Desc`] with the mapping the runtime uses
//! ([`rweb_view::style::element_props`]), a control with its element and properties; a
//! [`NativeView`] feeds each render to a [`Producer`] (a snapshot first, then patches) and runs
//! handlers by node id. A control's value the reader reports goes to the producer first
//! ([`Producer::saw`]), so the next render writes from what the user sees.
//!
//! A color style is recorded natively as `bg(r, g, b, a)` with float components, a form the
//! mapping does not read, so it is left out.

use std::collections::HashMap;
use std::fmt;

use rweb_view::style::{Budget, OverBudget, element_props};
use rweb_view::vocab::Report as ViewReport;
use rweb_view::{
    ControlValue, Desc, DescContent, Element, Event, Limits, NodeId, NodeKind, ProduceError,
    Produced, Producer, Props, Tree, decode_events,
};

use crate::ui::{
    AnyElement, App, ChangeEvent, ChangeHandler, ClickEvent, ClickHandler, Div, FieldValue,
    InputEvent, InputHandler, Kind, Report, SubmitEvent, SubmitHandler, Window,
};

/// A node's handlers.
#[derive(Clone, Default)]
pub(crate) struct Handlers {
    click: Option<ClickHandler>,
    input: Option<InputHandler>,
    change: Option<ChangeHandler>,
    submit: Option<SubmitHandler>,
}

impl Handlers {
    fn of(div: &Div) -> Option<Self> {
        let h = Self {
            click: div.handler().cloned(),
            input: div.input_handler().cloned(),
            change: div.change_handler().cloned(),
            submit: div.submit_handler().cloned(),
        };
        (h.click.is_some() || h.input.is_some() || h.change.is_some() || h.submit.is_some())
            .then_some(h)
    }
}

/// The view element of `kind`.
fn element_of(kind: Kind) -> Element {
    match kind {
        Kind::Box => Element::Box,
        Kind::Form => Element::Form,
        Kind::Button => Element::Button,
        Kind::TextInput => Element::TextInput,
        Kind::TextArea => Element::TextArea,
        Kind::Checkbox => Element::Checkbox,
        Kind::Switch => Element::Switch,
        Kind::RadioGroup => Element::RadioGroup,
        Kind::Select => Element::Select,
        Kind::Option => Element::Option,
    }
}

/// A control's properties on top of its box's: each set only where it says something.
fn control_props(div: &Div, mut p: Props) -> Props {
    let c = div.control();
    let kind = div.element();
    if let Some(name) = &c.name {
        p.set_name(name);
    }
    if let Some(v) = &c.value {
        p.set_value(v);
    }
    if matches!(kind, Kind::Checkbox | Kind::Switch) {
        p.set_checked(c.checked);
    }
    if c.disabled {
        p.set_disabled(true);
    }
    if c.read_only {
        p.set_read_only(true);
    }
    if c.required {
        p.set_required(true);
    }
    if let Some(ph) = &c.placeholder {
        p.set_placeholder(ph);
    }
    if let Some(n) = c.max_length {
        p.set_max_length(n);
    }
    if c.pending {
        p.set_pending(true);
    }
    if c.submits {
        p.set_submits(true);
    }
    match c.report {
        Report::Submit => {}
        Report::Done => p.set_report(ViewReport::Done),
        Report::Edit => p.set_report(ViewReport::Edit),
    }
    p
}

/// The [`Desc`] of `root`, bounded by `limits` while it walks: no deeper than
/// `limits.max_depth` levels (a text node counts as one) and no more than `limits.max_nodes`
/// nodes.
pub fn describe(root: &Div, limits: &Limits) -> Result<Desc, OverBudget> {
    let mut budget = Budget::new(limits);
    let mut handlers = Vec::new();
    describe_div(root, 1, &mut budget, &mut handlers)
}

/// A control whose content is text (a text input's value, an option's label): one node.
fn has_text(kind: Kind) -> bool {
    matches!(kind, Kind::TextInput | Kind::TextArea | Kind::Option)
}

/// Recurses at most `limits.max_depth` calls deep: the budget refuses a deeper node first.
fn describe_div(
    div: &Div,
    depth: usize,
    budget: &mut Budget,
    handlers: &mut Vec<Option<Handlers>>,
) -> Result<Desc, OverBudget> {
    budget.node(depth)?;
    handlers.push(Handlers::of(div));
    let props = element_props(
        div.kind(),
        div.styles(),
        div.element_id(),
        div.label(),
        div.handler().is_some(),
    );
    if div.element() != Kind::Box {
        let props = control_props(div, props);
        let kind = NodeKind::Known(element_of(div.element()));
        if has_text(div.element()) {
            return Ok(Desc {
                kind,
                props,
                content: DescContent::Text(div.value_text().to_owned()),
            });
        }
        let mut children = Vec::with_capacity(div.child_elements().len());
        for c in div.child_elements() {
            children.push(describe_child(c, depth, budget, handlers)?);
        }
        return Ok(Desc {
            kind,
            props,
            content: DescContent::Children(children),
        });
    }
    let mut children = Vec::with_capacity(div.child_elements().len());
    for c in div.child_elements() {
        children.push(describe_child(c, depth, budget, handlers)?);
    }
    Ok(Desc::boxed(props, children))
}

fn describe_child(
    c: &AnyElement,
    depth: usize,
    budget: &mut Budget,
    handlers: &mut Vec<Option<Handlers>>,
) -> Result<Desc, OverBudget> {
    Ok(match c {
        AnyElement::Div(d) => describe_div(d, depth + 1, budget, handlers)?,
        AnyElement::Text(t) => {
            budget.node(depth + 1)?;
            handlers.push(None);
            Desc::text(t.clone())
        }
    })
}

/// Why a render could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// The page is past a bound of the limits.
    OverBudget(OverBudget),
    /// The producer refused it.
    Produce(ProduceError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OverBudget(e) => e.fmt(f),
            Self::Produce(e) => write!(f, "the page cannot be drawn: {e}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Why a click ran nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClickError {
    /// The node is not in the tree last produced (the click raced a render).
    NotInTree(NodeId),
    /// The node has no click handler.
    NoHandler(NodeId),
    /// The events do not decode.
    Events(rweb_view::Error),
}

impl fmt::Display for ClickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInTree(n) => write!(f, "node {n} is not in the page (it changed since)"),
            Self::NoHandler(n) => write!(f, "node {n} has no click handler"),
            Self::Events(e) => write!(f, "the events do not decode: {e}"),
        }
    }
}

impl std::error::Error for ClickError {}

/// A natively compiled page's renders as view batches, and its click handlers by node id for
/// the tree last produced.
pub struct NativeView {
    producer: Producer,
    handlers: HashMap<NodeId, Handlers>,
    limits: Limits,
}

impl fmt::Debug for NativeView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeView")
            .field("tree", self.producer.tree())
            .field("handlers", &self.handlers.len())
            .finish()
    }
}

impl NativeView {
    /// A view whose first render is a snapshot, produced within `limits`.
    pub fn new(limits: Limits) -> Self {
        Self {
            producer: Producer::new(limits),
            handlers: HashMap::new(),
            limits,
        }
    }

    /// The batch for a render of `root`: a snapshot first, then patches. On error nothing
    /// changes.
    pub fn render(&mut self, root: &Div) -> Result<Produced, RenderError> {
        let mut budget = Budget::new(&self.limits);
        let mut handlers = Vec::new();
        let desc =
            describe_div(root, 1, &mut budget, &mut handlers).map_err(RenderError::OverBudget)?;
        let produced = self.producer.render(&desc).map_err(RenderError::Produce)?;
        self.handlers = self
            .producer
            .tree()
            .walk()
            .zip(handlers)
            .filter_map(|((id, _, _), h)| h.map(|h| (id, h)))
            .collect();
        Ok(produced)
    }

    /// The tree the batches built: what a reader that applied every one holds.
    pub fn tree(&self) -> &Tree {
        self.producer.tree()
    }

    /// The next render is a snapshot of the whole tree (its reader refused a batch); nodes
    /// that stay keep their ids ([`Producer::resync`]).
    pub fn resync(&mut self) {
        self.producer.resync();
    }

    /// Runs the click handler of node `node`. A node not in the tree last produced, or one
    /// without a handler, runs nothing.
    pub fn click(&self, node: NodeId, window: &mut Window, cx: &mut App) -> Result<(), ClickError> {
        match self.handlers.get(&node).and_then(|h| h.click.as_ref()) {
            Some(h) => {
                h(&ClickEvent, window, cx);
                Ok(())
            }
            None if self.producer.tree().get(node).is_some() => Err(ClickError::NoHandler(node)),
            None => Err(ClickError::NotInTree(node)),
        }
    }

    /// Runs the events in `bytes` in order: a click goes to [`NativeView::click`]; a value,
    /// change or submit first gives the producer the state it carries ([`Producer::saw`]),
    /// then runs the node's input, change or submit handler, if it has one; an event this
    /// version does not know is ignored. Bytes that do not decode run nothing. A click that
    /// runs nothing takes nothing after it along: its node is gone because it raced a render,
    /// and what the user did next still counts. The first such error is returned once all have
    /// run. A value past a bound ([`ClickError::Events`]) ends it.
    pub fn dispatch_events(
        &mut self,
        bytes: &[u8],
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), ClickError> {
        let mut first = Ok(());
        for event in decode_events(bytes, &self.limits).map_err(ClickError::Events)? {
            match self.dispatch(event, window, cx) {
                Err(e @ ClickError::Events(_)) => return Err(e),
                ran => first = first.and(ran),
            }
        }
        first
    }

    /// Runs one event of [`NativeView::dispatch_events`].
    fn dispatch(
        &mut self,
        event: Event,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), ClickError> {
        match event {
            Event::Click { node } => self.click(node, window, cx)?,
            Event::Value { node, edits, value } => {
                let value = ControlValue::Text(value);
                self.saw(node, edits, &value)?;
                if let (Some(h), ControlValue::Text(value)) =
                    (self.handler(node, |h| h.input.clone()), value)
                {
                    h(&InputEvent { value }, window, cx);
                }
            }
            Event::Change { node, edits, value } => {
                self.saw(node, edits, &value)?;
                if let Some(h) = self.handler(node, |h| h.change.clone()) {
                    let change = match value {
                        ControlValue::Checked(c) => ChangeEvent::Checked(c),
                        ControlValue::Chosen(c) => ChangeEvent::Chosen(c),
                        ControlValue::Text(_) => return Ok(()),
                    };
                    h(&change, window, cx);
                }
            }
            Event::Submit { node, fields } => {
                for f in &fields {
                    self.saw(f.node, f.edits, &f.value)?;
                }
                if let Some(h) = self.handler(node, |h| h.submit.clone()) {
                    let fields = fields
                        .into_iter()
                        .map(|f| {
                            let v = match f.value {
                                ControlValue::Text(t) => FieldValue::Text(t),
                                ControlValue::Checked(c) => FieldValue::Checked(c),
                                ControlValue::Chosen(c) => FieldValue::Chosen(c),
                            };
                            (f.name, v)
                        })
                        .collect();
                    h(&SubmitEvent { fields }, window, cx);
                }
            }
            Event::Unknown { .. } => {}
        }
        Ok(())
    }

    fn saw(&mut self, node: NodeId, edits: u32, value: &ControlValue) -> Result<(), ClickError> {
        self.producer
            .saw(node, edits, value)
            .map(|_| ())
            .map_err(|e| match e {
                ProduceError::Refused(e) => ClickError::Events(e),
                _ => ClickError::NotInTree(node),
            })
    }

    fn handler<H>(&self, node: NodeId, pick: impl Fn(&Handlers) -> Option<H>) -> Option<H> {
        self.handlers.get(&node).and_then(pick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Color;
    use crate::ui::{div, h_flex, v_flex};
    use rweb_view::BatchKind;
    use rweb_view::vocab::Role;
    use std::cell::Cell;
    use std::rc::Rc;

    fn page(n: u32, clicks: Rc<Cell<u32>>) -> Div {
        let c = clicks.clone();
        v_flex()
            .id("root")
            .gap_2()
            .child(div().id("n").child(format!("{n}")))
            .child(
                h_flex()
                    .aria_label("Add")
                    .bg(Color::rgb(1.0, 0.0, 0.0))
                    .child("+")
                    .on_click(move |_, _, _| c.set(c.get() + 1)),
            )
    }

    #[test]
    fn a_page_is_described_with_the_shared_mapping() {
        let d = describe(&page(0, Rc::default()), &Limits::DEFAULT).unwrap();
        assert_eq!(
            d.props,
            element_props("v_flex", &["gap_2"], Some("root"), None, false)
        );
        let rweb_view::DescContent::Children(children) = &d.content else {
            panic!("a box")
        };
        let button = &children[1];
        // The float color form is not read: the call is left out.
        assert_eq!(
            button.props,
            element_props::<&str>("h_flex", &[], None, Some("Add"), true)
        );
        assert_eq!(button.props.role(), Some(Role::Button));
    }

    #[test]
    fn renders_are_a_snapshot_then_patches_and_clicks_go_by_node() {
        let clicks = Rc::new(Cell::new(0));
        let mut v = NativeView::new(Limits::DEFAULT);
        assert_eq!(
            v.render(&page(0, clicks.clone())).unwrap().kind,
            BatchKind::Snapshot
        );
        let button = v
            .tree()
            .walk()
            .find(|(_, n, _)| n.props().clickable() == Some(true))
            .map(|(id, _, _)| id)
            .unwrap();
        let (mut w, mut cx) = (Window::new(), App::new());
        v.click(button, &mut w, &mut cx).unwrap();
        v.dispatch_events(
            &rweb_view::encode_events(&[Event::Click { node: button }]),
            &mut w,
            &mut cx,
        )
        .unwrap();
        assert_eq!(clicks.get(), 2);
        let root = v.tree().root().unwrap();
        assert_eq!(
            v.click(root, &mut w, &mut cx),
            Err(ClickError::NoHandler(root))
        );
        let gone = NodeId::new(99).unwrap();
        assert_eq!(
            v.click(gone, &mut w, &mut cx),
            Err(ClickError::NotInTree(gone))
        );
        assert_eq!(clicks.get(), 2);
        let patch = v.render(&page(2, clicks.clone())).unwrap();
        assert_eq!(patch.kind, BatchKind::Patch);
        assert_eq!(patch.ops.len(), 1);
        v.resync();
        assert_eq!(
            v.render(&page(2, clicks)).unwrap().kind,
            BatchKind::Snapshot
        );
    }

    #[test]
    fn the_description_is_bounded() {
        let mut d = div().child("bottom");
        for _ in 0..200 {
            d = div().child(d);
        }
        assert_eq!(
            describe(&d, &Limits::DEFAULT),
            Err(OverBudget::TooDeep { limit: 128 })
        );
        let mut v = NativeView::new(Limits::DEFAULT);
        assert!(matches!(v.render(&d), Err(RenderError::OverBudget(_))));
        let wide = div().children((0..20_001).map(|i| format!("{i}")));
        assert_eq!(
            describe(&wide, &Limits::DEFAULT),
            Err(OverBudget::TooManyNodes { limit: 20_000 })
        );
    }

    fn order_form(name: &str, pending: bool, got: Rc<std::cell::RefCell<Vec<String>>>) -> Div {
        use crate::ui::{button, checkbox, form, select, text_input};
        let (a, b) = (got.clone(), got);
        form()
            .id("order")
            .on_submit(move |e, _, _| {
                a.borrow_mut().push(format!(
                    "submit {:?} {:?}",
                    e.text("name"),
                    e.chosen("size")
                ));
            })
            .child(
                text_input(name)
                    .id("name")
                    .name("name")
                    .report(Report::Edit)
                    .on_input(move |e, _, _| b.borrow_mut().push(format!("input {}", e.value))),
            )
            .child(checkbox(false).name("gift").child("Gift wrap"))
            .child(
                select(None)
                    .name("size")
                    .option("s", "Small")
                    .option("l", "Large"),
            )
            .child(button().id("send").submit().pending(pending).child("Send"))
    }

    #[test]
    fn controls_are_described_and_their_events_reach_the_producer_first() {
        let got = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&order_form("", false, got.clone())).unwrap();
        let find = |v: &NativeView, k: &str| {
            v.tree()
                .walk()
                .find(|(_, n, _)| n.props().key() == Some(k))
                .map(|(id, n, _)| (id, n.kind()))
                .unwrap()
        };
        let (name, kind) = find(&v, "name");
        assert_eq!(kind, NodeKind::Known(Element::TextInput));
        let (form, _) = find(&v, "order");
        let (w, cx) = (&mut Window::new(), &mut App::new());
        v.dispatch_events(
            &rweb_view::encode_events(&[Event::Value {
                node: name,
                edits: 2,
                value: "Ad".to_owned(),
            }]),
            w,
            cx,
        )
        .unwrap();
        // The page keeps what the user typed: the render writes nothing to the input but the
        // count the reader's next write check needs.
        let patch = v.render(&order_form("Ad", false, got.clone())).unwrap();
        assert!(
            patch.ops.iter().all(
                |op| !matches!(op, rweb_view::Op::Text { id, text } if *id == name && text != "Ad")
            ),
            "{:?}",
            patch.ops
        );
        assert_eq!(v.tree().get(name).unwrap().props().edits(), Some(2));
        v.dispatch_events(
            &rweb_view::encode_events(&[Event::Submit {
                node: form,
                fields: vec![rweb_view::Field {
                    node: name,
                    name: "name".to_owned(),
                    edits: 2,
                    value: ControlValue::Text("Ad".to_owned()),
                }],
            }]),
            w,
            cx,
        )
        .unwrap();
        assert_eq!(*got.borrow(), ["input Ad", "submit Some(\"Ad\") None"]);
        let (send, _) = find(&v, "send");
        assert_eq!(v.tree().get(send).unwrap().props().submits(), Some(true));
    }
}
