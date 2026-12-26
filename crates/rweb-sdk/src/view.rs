//! A natively compiled interactive page as the view format (`docs/VIEW.md`): the batches a
//! guest module sends, and the server's first frame of the page.
//!
//! [`describe`] turns a [`Div`] into a [`Desc`] with the mapping the runtime uses
//! ([`rweb_view::style::element_props`]), a control with its element and properties; a
//! [`NativeView`] feeds each render to a [`Producer`] (a snapshot first, then patches) and runs
//! handlers by node id. A control's value the reader reports to a handler goes to the producer
//! first ([`Producer::saw`]), so the next render writes from what the user sees. One no handler
//! hears of does not: the page writes over nothing it was not told.
//!
//! A color style is recorded natively as `bg(r, g, b, a)` with float components, a form the
//! mapping does not read, so it is left out.

use std::collections::HashMap;
use std::fmt;

use rweb_view::control::taken;
use rweb_view::style::{Budget, OverBudget, element_props};
use rweb_view::url::{Url, UrlError};
use rweb_view::vocab::{Report as ViewReport, ScrollAxis};
use rweb_view::{
    Content, ControlValue, Desc, DescContent, Element, Event, Length, Limits, NodeId, NodeKind,
    ProduceError, Produced, Producer, Props, RowRange, Tree, decode_events,
};

use crate::ui::{
    AnyElement, App, ChangeEvent, ChangeHandler, ClickEvent, ClickHandler, Div, FieldValue,
    InputEvent, InputHandler, Kind, Report, SubmitEvent, SubmitHandler, ViewportEvent,
    ViewportHandler, Window,
};

/// A node's handlers.
#[derive(Clone, Default)]
pub(crate) struct Handlers {
    click: Option<ClickHandler>,
    input: Option<InputHandler>,
    change: Option<ChangeHandler>,
    submit: Option<SubmitHandler>,
    viewport: Option<ViewportHandler>,
}

impl Handlers {
    fn of(div: &Div) -> Option<Self> {
        let h = Self {
            click: div.handler().cloned(),
            input: div.input_handler().cloned(),
            change: div.change_handler().cloned(),
            submit: div.submit_handler().cloned(),
            viewport: div.viewport_handler().cloned(),
        };
        (h.click.is_some()
            || h.input.is_some()
            || h.change.is_some()
            || h.submit.is_some()
            || h.viewport.is_some())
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
        Kind::Paragraph => Element::Paragraph,
        Kind::Heading => Element::Heading,
        Kind::Strong => Element::Strong,
        Kind::Emphasis => Element::Emphasis,
        Kind::Code => Element::Code,
        Kind::Link => Element::Link,
        Kind::Image => Element::Image,
        Kind::LinkBox => Element::LinkBox,
        Kind::Disclosure => Element::Disclosure,
        Kind::Scroll => Element::Scroll,
        Kind::List => Element::List,
        Kind::Row => Element::Row,
        Kind::ListRest => Element::ListRest,
        Kind::Dialog => Element::Dialog,
        Kind::Popover => Element::Popover,
        Kind::Menu => Element::Menu,
    }
}

/// An element's own properties on top of its box's: each set only where it says something. A
/// URL is written as [`Url::written`] says, or refused.
fn own_props(div: &Div, mut p: Props) -> Result<Props, RenderError> {
    let c = div.control();
    let kind = div.element();
    if let Some(name) = &c.name {
        p.set_name(name);
    }
    if let Some(v) = &c.value {
        p.set_value(v);
    }
    if matches!(kind, Kind::Checkbox | Kind::Switch | Kind::Disclosure) {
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
    if let Some(text) = &c.url {
        let url = Url::written(text).map_err(|why| RenderError::Url {
            url: text.chars().take(80).collect(),
            why,
        })?;
        match kind {
            Kind::Image => p.set_src(url),
            _ => p.set_href(url),
        }
    }
    if let Some(level) = c.level {
        p.set_heading_level(level);
    }
    if let Some((width, height)) = c.size {
        p.set_image_width(width);
        p.set_image_height(height);
    }
    if let Some(ms) = c.quiet_time {
        p.set_quiet_time(ms);
    }
    if let Some(id) = &c.toggles {
        p.set_toggles(id);
    }
    if c.horizontal {
        p.set_scroll_axis(ScrollAxis::Horizontal);
    }
    if let Some(px) = c.max_height {
        p.set_max_height(Length::whole_px(px));
    }
    if let Some((total, height)) = c.rows {
        p.set_total_rows(total);
        p.set_row_height(height);
    }
    if let Some(index) = c.index {
        p.set_row_index(index);
    }
    if let Some(id) = &c.anchor {
        p.set_anchor(id);
    }
    if let Some(side) = c.side {
        p.set_side(side);
    }
    if let Some(align) = c.side_align {
        p.set_side_align(align);
    }
    if c.must_answer {
        p.set_must_answer(true);
    }
    if c.closes {
        p.set_closes(true);
    }
    Ok(p)
}

/// What any element may declare for the browser to carry out: its looks in its states, the key that
/// activates it, and its tooltip.
fn declared(div: &Div, p: &mut Props) {
    for (state, style) in &div.control().states {
        style.declare(p, *state);
    }
    if let Some(key) = &div.control().shortcut {
        p.set_shortcut(key);
    }
    if let Some(says) = &div.control().tooltip {
        p.set_tooltip(says);
    }
}

/// The [`Desc`] of `root`, bounded by `limits` while it walks: no deeper than
/// `limits.max_depth` levels (a text node counts as one) and no more than `limits.max_nodes`
/// nodes. A URL a page may not use is refused.
pub fn describe(root: &Div, limits: &Limits) -> Result<Desc, RenderError> {
    let mut budget = Budget::new(limits);
    describe_div(root, 1, &mut budget, &mut Found::default())
}

/// What describing a page finds in it besides its [`Desc`].
#[derive(Default)]
struct Found {
    /// The handlers of each node, in document order.
    handlers: Vec<Option<Handlers>>,
    /// What its lists have the producer do.
    shorten_rows: Option<fn(&mut Producer, u32)>,
}

/// An element whose content is text (a text input's value, an option's label, a run, an
/// image's alternative text): one node.
fn has_text(kind: Kind) -> bool {
    element_of(kind).content() == Content::Text
}

/// Whether a click handler on `kind` is one: a box and a button are clicked
/// ([`rweb_view::control::takes_clicks`]), and nothing else is.
fn takes_clicks(kind: Kind) -> bool {
    matches!(kind, Kind::Box | Kind::Button)
}

/// Recurses at most `limits.max_depth` calls deep: the budget refuses a deeper node first.
fn describe_div(
    div: &Div,
    depth: usize,
    budget: &mut Budget,
    found: &mut Found,
) -> Result<Desc, RenderError> {
    budget.node(depth).map_err(RenderError::OverBudget)?;
    found.handlers.push(Handlers::of(div));
    found.shorten_rows = found.shorten_rows.or(div.shorten_rows);
    let mut props = element_props(
        div.kind(),
        div.styles(),
        div.element_id(),
        div.label(),
        div.handler().is_some() && takes_clicks(div.element()),
    );
    declared(div, &mut props);
    if div.element() != Kind::Box {
        let props = own_props(div, props)?;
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
            children.push(describe_child(c, depth, budget, found)?);
        }
        if let Some(rest) = div.rest() {
            children.push(describe_div(&rest, depth + 1, budget, found)?);
        }
        return Ok(Desc {
            kind,
            props,
            content: DescContent::Children(children),
        });
    }
    let mut children = Vec::with_capacity(div.child_elements().len());
    for c in div.child_elements() {
        children.push(describe_child(c, depth, budget, found)?);
    }
    Ok(Desc::boxed(props, children))
}

fn describe_child(
    c: &AnyElement,
    depth: usize,
    budget: &mut Budget,
    found: &mut Found,
) -> Result<Desc, RenderError> {
    Ok(match c {
        AnyElement::Div(d) => describe_div(d, depth + 1, budget, found)?,
        AnyElement::Text(t) => {
            budget.node(depth + 1).map_err(RenderError::OverBudget)?;
            found.handlers.push(None);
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
    /// A link or image has a URL a page may not use.
    Url {
        /// The URL as written (its first characters).
        url: String,
        /// What is wrong with it.
        why: UrlError,
    },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OverBudget(e) => e.fmt(f),
            Self::Produce(e) => write!(f, "the page cannot be drawn: {e}"),
            Self::Url { url, why } => {
                write!(
                    f,
                    "the page cannot be drawn: its URL {url:?} is refused: {why}"
                )
            }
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
    /// The user can do no such thing to the node now ([`taken`]): the page changed since, or
    /// the client is not one of ours.
    NotTaken(NodeId),
    /// The events do not decode.
    Events(rweb_view::Error),
}

impl fmt::Display for ClickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInTree(n) => write!(f, "node {n} is not in the page (it changed since)"),
            Self::NoHandler(n) => write!(f, "node {n} has no click handler"),
            Self::NotTaken(n) => write!(f, "node {n} takes no such event as it is now"),
            Self::Events(e) => write!(f, "the events do not decode: {e}"),
        }
    }
}

impl std::error::Error for ClickError {}

/// A natively compiled page's renders as view batches, and its click handlers by node id for
/// the tree last produced.
pub struct NativeView {
    producer: Producer,
    /// The vocabulary level of its reader.
    level: u32,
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
    /// A view whose first render is a snapshot, produced within `limits`, for a reader of any
    /// vocabulary level.
    pub fn new(limits: Limits) -> Self {
        Self::for_level(limits, 0)
    }

    /// [`NativeView::new`] for a reader that knows the vocabulary up to `level`: its batches are
    /// shorter where that reader takes a shorter form ([`Producer::for_level`]), and the same
    /// otherwise.
    pub fn for_level(limits: Limits, level: u32) -> Self {
        Self {
            producer: Producer::new(limits),
            level,
            handlers: HashMap::new(),
            limits,
        }
    }

    /// The batch for a render of `root`: a snapshot first, then patches. On error nothing
    /// changes.
    pub fn render(&mut self, root: &Div) -> Result<Produced, RenderError> {
        let mut budget = Budget::new(&self.limits);
        let mut found = Found::default();
        let desc = describe_div(root, 1, &mut budget, &mut found)?;
        if let Some(shorten_rows) = found.shorten_rows {
            shorten_rows(&mut self.producer, self.level);
        }
        let produced = self.producer.render(&desc).map_err(RenderError::Produce)?;
        self.handlers = self
            .producer
            .tree()
            .walk()
            .zip(found.handlers)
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

    /// Runs the click handler of node `node`. A node not in the tree last produced, one
    /// without a handler, or a button that is disabled or pending in it, runs nothing.
    pub fn click(&self, node: NodeId, window: &mut Window, cx: &mut App) -> Result<(), ClickError> {
        let tree = self.producer.tree();
        match self.handlers.get(&node).and_then(|h| h.click.as_ref()) {
            Some(_) if taken(tree, Event::Click { node }).is_none() => {
                Err(ClickError::NotTaken(node))
            }
            Some(h) => {
                h(&ClickEvent, window, cx);
                Ok(())
            }
            None if tree.get(node).is_some() => Err(ClickError::NoHandler(node)),
            None => Err(ClickError::NotInTree(node)),
        }
    }

    /// Runs the events in `bytes` in order: a click goes to [`NativeView::click`]; a value,
    /// change or submit whose node has an input, change or submit handler first gives the
    /// producer the state it carries ([`Producer::saw`]), then runs it; a viewport runs its
    /// list's handler; a timer's wakes what waits for it ([`crate::timer`]). A report no handler
    /// hears of changes nothing: what the user did there stays the reader's alone. An event this
    /// version does not know is ignored. Bytes that
    /// do not decode run nothing. An event the view does not take as it is now ([`taken`]) runs
    /// nothing, changes nothing and takes nothing after it along: it raced a render, and what the
    /// user did next still counts. The first such error is returned once all have run. A value
    /// past a bound ([`ClickError::Events`]) ends it.
    pub fn dispatch_events(
        &mut self,
        bytes: &[u8],
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), ClickError> {
        let mut first = Ok(());
        for event in self.decode(bytes)? {
            match self.dispatch(event, window, cx) {
                Err(e @ ClickError::Events(_)) => return Err(e),
                ran => first = first.and(ran),
            }
        }
        first
    }

    /// The events in `bytes`.
    pub(crate) fn decode(&self, bytes: &[u8]) -> Result<Vec<Event>, ClickError> {
        decode_events(bytes, &self.limits).map_err(ClickError::Events)
    }

    /// Runs one event of [`NativeView::dispatch_events`].
    pub(crate) fn dispatch(
        &mut self,
        event: Event,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), ClickError> {
        if let Event::Click { node } = event {
            return self.click(node, window, cx);
        }
        let Some(node) = event.node() else {
            if let Event::Timer { timer } = event {
                crate::timer::came(timer);
            }
            return Ok(());
        };
        if matches!(event, Event::Unknown { .. }) {
            return Ok(());
        }
        let tree = self.producer.tree();
        if tree.get(node).is_none() {
            return Err(ClickError::NotInTree(node));
        }
        match taken(tree, event).ok_or(ClickError::NotTaken(node))? {
            Event::Click { .. } | Event::Timer { .. } | Event::Unknown { .. } => {}
            Event::Value { node, edits, value } => {
                if let Some(h) = self.handler(node, |h| h.input.clone()) {
                    let seen = ControlValue::Text(value.clone());
                    self.saw(node, edits, &seen)?;
                    h(&InputEvent { value }, window, cx);
                }
            }
            Event::Change { node, edits, value } => {
                if let Some(h) = self.handler(node, |h| h.change.clone()) {
                    self.saw(node, edits, &value)?;
                    let change = match value {
                        ControlValue::Checked(c) => ChangeEvent::Checked(c),
                        ControlValue::Chosen(c) => ChangeEvent::Chosen(c),
                        ControlValue::Text(_) => return Ok(()),
                    };
                    h(&change, window, cx);
                }
            }
            Event::Submit { node, fields } => {
                if let Some(h) = self.handler(node, |h| h.submit.clone()) {
                    for f in &fields {
                        self.saw(f.node, f.edits, &f.value)?;
                    }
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
            Event::Viewport { node, rows } => {
                if let Some(h) = self.handler(node, |h| h.viewport.clone()) {
                    let RowRange { first, last } = rows;
                    h(&ViewportEvent { first, last }, window, cx);
                }
            }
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
            Err(RenderError::OverBudget(OverBudget::TooDeep { limit: 128 }))
        );
        let mut v = NativeView::new(Limits::DEFAULT);
        assert!(matches!(v.render(&d), Err(RenderError::OverBudget(_))));
        let wide = div().children((0..20_001).map(|i| format!("{i}")));
        assert_eq!(
            describe(&wide, &Limits::DEFAULT),
            Err(RenderError::OverBudget(OverBudget::TooManyNodes {
                limit: 20_000
            }))
        );
    }

    #[test]
    fn text_links_and_images_are_described_as_their_elements() {
        use crate::ui::{code, emphasis, heading, image, link, link_box, paragraph, strong};
        let page = v_flex()
            .child(heading(2).child("Order ").child("7"))
            .child(
                paragraph()
                    .id("about")
                    .child("It is ")
                    .child(strong("paid"))
                    .child(emphasis(" and sent"))
                    .child(code("A-7"))
                    .child(link("/caf\u{e9}", "back")),
            )
            .child(image("/chair.png", 320, 200, "A chair"))
            .child(
                link_box("https://shop.test/")
                    .on_click(|_, _, _| panic!("a link sends no click"))
                    .p_2()
                    .child("More"),
            );
        assert_eq!(
            page.find("about").unwrap().text(),
            "It is paid and sentA-7back"
        );
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&page).unwrap();
        let padding: String = ["top", "right", "bottom", "left"]
            .map(|s| format!(" padding_{s}=8px"))
            .concat();
        assert_eq!(
            v.tree().dump(),
            format!(
                "1 box flow=column\n\
                 \x20 2 heading fallback=box heading_level=2\n\
                 \x20   3 text \"Order 7\"\n\
                 \x20 4 paragraph fallback=box key=\"about\"\n\
                 \x20   5 text \"It is \"\n\
                 \x20   6 strong fallback=text \"paid\"\n\
                 \x20   7 emphasis fallback=text \" and sent\"\n\
                 \x20   8 code fallback=text \"A-7\"\n\
                 \x20   9 link fallback=text href=\"/caf%C3%A9\" \"back\"\n\
                 \x20 10 image fallback=text src=\"/chair.png\" image_width=320 image_height=200 \"A chair\"\n\
                 \x20 11 link_box fallback=box{padding} href=\"https://shop.test/\"\n\
                 \x20   12 text \"More\"\n"
            )
        );
        // What a reader would refuse is an error of the render, which names it.
        let with = |d: Div| NativeView::new(Limits::DEFAULT).render(&d).map(|_| ());
        for bad in [
            paragraph().child(link("java\tscript:alert(1)", "x")),
            div().child(link_box("data:text/html,x")),
            image("file:///etc/passwd", 1, 1, ""),
        ] {
            assert!(matches!(
                with(bad),
                Err(RenderError::Url {
                    why: UrlError::Scheme,
                    ..
                })
            ));
        }
        for bad in [heading(7), heading(0), div().child(strong("x"))] {
            assert!(matches!(with(bad), Err(RenderError::Produce(_))));
        }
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

    #[test]
    fn what_no_handler_hears_of_stays_the_users() {
        use crate::ui::{button, checkbox, form, radio_group, select, switch, text_input};
        let options = |d: Div| d.option("s", "Small").option("l", "Large");
        let page = |n: u32| {
            v_flex()
                .child(format!("{n}"))
                .child(checkbox(false).id("box"))
                .child(switch(true).id("switch"))
                .child(options(radio_group(None)).id("radio"))
                .child(options(select(Some("s"))).id("select"))
                .child(text_input("").id("text").report(Report::Edit))
                .child(
                    form()
                        .id("form")
                        .child(text_input("").id("name").name("name"))
                        .child(button().submit()),
                )
        };
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&page(0)).unwrap();
        let before = v.tree().clone();
        let id = |k: &str| {
            before
                .walk()
                .find(|(_, n, _)| n.props().key() == Some(k))
                .map(|(id, _, _)| id)
                .unwrap()
        };
        let change = |k: &str, value| Event::Change {
            node: id(k),
            edits: 1,
            value,
        };
        let events = [
            change("box", ControlValue::Checked(true)),
            change("switch", ControlValue::Checked(false)),
            change("radio", ControlValue::Chosen(Some("l".to_owned()))),
            change("select", ControlValue::Chosen(Some("l".to_owned()))),
            Event::Value {
                node: id("text"),
                edits: 1,
                value: "typed".to_owned(),
            },
            Event::Submit {
                node: id("form"),
                fields: vec![rweb_view::Field {
                    node: id("name"),
                    name: "name".to_owned(),
                    edits: 1,
                    value: ControlValue::Text("Ada".to_owned()),
                }],
            },
        ];
        let (w, cx) = (&mut Window::new(), &mut App::new());
        v.dispatch_events(&rweb_view::encode_events(&events), w, cx)
            .unwrap();
        // The page draws something else: a write to a control, based on the count it was told,
        // would take back what the user did.
        let patch = v.render(&page(1)).unwrap();
        let text = before
            .root()
            .and_then(|r| before.get(r))
            .unwrap()
            .children()[0];
        assert_eq!(
            patch.ops,
            [rweb_view::Op::Text {
                id: text,
                text: "1".to_owned()
            }]
        );
    }

    #[test]
    fn what_the_browser_carries_out_is_declared_and_its_handlers_run_when_told() {
        use crate::ui::{button, disclosure, rgb, rgba, text_input};
        use std::time::Duration;
        let heard = Rc::new(Cell::new(None));
        let page = |open: bool| {
            let heard = heard.clone();
            div()
                .hover(|s| s.bg(rgb(0xeeeeee)))
                .on_click(|_, _, _| {})
                .shortcut("k")
                .child(
                    button()
                        .shortcut("secondary-enter")
                        .hover(|s| s.bg(rgba(0x11223344)).opacity(90))
                        .pressed(|s| s.text_color(rgb(0x000000)))
                        .focus(|s| s.border_color(rgb(0x0000ff)))
                        .when_disabled(|s| s.opacity(40)),
                )
                .child(
                    disclosure("more", open)
                        .id("toggle")
                        .report(Report::Edit)
                        .on_click(|_, _, _| panic!("a disclosure sends no click"))
                        .on_change(move |e, _, _| {
                            heard.set(Some(*e == ChangeEvent::Checked(false)))
                        }),
                )
                .child(
                    text_input("")
                        .id("more")
                        .report(Report::Edit)
                        .quiet_time(Duration::from_millis(300)),
                )
        };
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&page(true)).unwrap();
        assert_eq!(
            v.tree().dump(),
            "1 box role=button clickable=true hover_background=#eeeeeeff shortcut=\"k\"\n\
             \x20 2 button fallback=box hover_background=#11223344 hover_opacity=90 \
             pressed_text_color=#000000ff focus_border_color=#0000ffff disabled_opacity=40 \
             shortcut=\"secondary-enter\"\n\
             \x20 3 disclosure fallback=box key=\"toggle\" checked=true report=edit \
             toggles=\"more\"\n\
             \x20 4 text_input fallback=text key=\"more\" report=edit quiet_time=300 \"\"\n"
        );
        let toggle = NodeId::new(3).unwrap();
        let change = Event::Change {
            node: toggle,
            edits: 1,
            value: ControlValue::Checked(false),
        };
        v.dispatch_events(
            &rweb_view::encode_events(&[change]),
            &mut Window::new(),
            &mut App::new(),
        )
        .unwrap();
        assert_eq!(heard.get(), Some(true));
        // The page answers what it was told, and nothing else.
        let patch = v.render(&page(false)).unwrap();
        assert_eq!(patch.ops.len(), 1, "{:?}", patch.ops);
        // What a reader would refuse is an error of the render, which names it.
        for bad in [
            button().shortcut("secondary-t"),
            button().shortcut("ctrl-k"),
            button().hover(|s| s.opacity(101)),
            disclosure("nothing", true),
            text_input("").quiet_time(Duration::from_secs(11)),
            text_input("").quiet_time(Duration::MAX),
        ] {
            assert!(matches!(
                NativeView::new(Limits::DEFAULT).render(&bad),
                Err(RenderError::Produce(_))
            ));
        }
    }

    #[test]
    fn what_shows_over_the_page_is_declared_with_what_opens_and_closes_it() {
        use crate::ui::{Side, SideAlign, button, dialog, disclosure, menu, popover};
        let never = |_: &ClickEvent, _: &mut Window, _: &mut App| panic!("it sends no click");
        let closed = Rc::new(Cell::new(0));
        let told = closed.clone();
        let page = div()
            .child(disclosure("sure", false))
            .child(disclosure("more", true).id("opener"))
            .child(disclosure("hint", false))
            .child(
                dialog()
                    .id("sure")
                    .aria_label("Sure?")
                    .must_answer()
                    .on_click(never)
                    .child(button().closes().tooltip("As it was")),
            )
            .child(
                menu()
                    .id("more")
                    .side(Side::Right)
                    .side_align(SideAlign::End)
                    .child(
                        button()
                            .id("item")
                            .closes()
                            .on_click(move |_, _, _| told.set(told.get() + 1)),
                    ),
            )
            .child(popover().id("hint").anchor("opener").on_click(never));
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&page).unwrap();
        assert_eq!(
            v.tree().dump(),
            "1 box\n\
             \x20 2 disclosure fallback=box checked=false toggles=\"sure\"\n\
             \x20 3 disclosure fallback=box key=\"opener\" checked=true toggles=\"more\"\n\
             \x20 4 disclosure fallback=box checked=false toggles=\"hint\"\n\
             \x20 5 dialog fallback=box key=\"sure\" label=\"Sure?\" flow=column must_answer=true\n\
             \x20   6 button fallback=box closes=true tooltip=\"As it was\"\n\
             \x20 7 menu fallback=box key=\"more\" flow=column side=right side_align=end\n\
             \x20   8 button fallback=box key=\"item\" role=button clickable=true closes=true\n\
             \x20 9 popover fallback=box key=\"hint\" flow=column anchor=\"opener\"\n"
        );
        // The button that closes and has a handler tells the page; the closing itself is the
        // browser's.
        let node = NodeId::new(8).unwrap();
        let click = rweb_view::encode_events(&[Event::Click { node }]);
        v.dispatch_events(&click, &mut Window::new(), &mut App::new())
            .unwrap();
        assert_eq!(closed.get(), 1);
        // What a reader would refuse is an error of the render.
        for bad in [
            div().child(dialog().id("alone")),
            div()
                .child(disclosure("p", false))
                .child(popover().id("p").anchor("nowhere")),
            div()
                .child(disclosure("p", false))
                .child(popover().id("p").anchor("p")),
        ] {
            let said = NativeView::new(Limits::DEFAULT).render(&bad);
            assert!(matches!(said, Err(RenderError::Produce(_))), "{said:?}");
        }
    }

    #[test]
    fn an_event_the_view_does_not_take_runs_nothing_and_the_ones_after_it_count() {
        use crate::ui::{button, form, link_box, text_input};
        let ran = Rc::new(std::cell::RefCell::new(Vec::new()));
        let did = |what: &'static str| {
            let ran = ran.clone();
            move || ran.borrow_mut().push(what.to_owned())
        };
        let click = |id: &'static str| {
            let did = did(id);
            button().id(id).on_click(move |_, _, _| did())
        };
        let (typed, sent, followed) = (did("typed"), ran.clone(), did("followed"));
        let page = v_flex()
            .child(click("off").disabled(true))
            .child(click("busy").pending(true))
            .child(click("go"))
            .child(
                link_box("/")
                    .id("link")
                    .on_click(move |_, _, _| followed())
                    .child("Home"),
            )
            .child(
                text_input("")
                    .id("dead")
                    .disabled(true)
                    .on_input(move |_, _, _| typed()),
            )
            .child(
                form()
                    .id("form")
                    .on_submit(move |e, _, _| {
                        sent.borrow_mut().push(format!(
                            "{:?} {:?}",
                            e.text("name"),
                            e.text("admin")
                        ));
                    })
                    .child(text_input("Ada").id("name").name("name").max_length(4))
                    .child(button().id("send").submit()),
            )
            .child(
                form()
                    .id("shut")
                    .on_submit({
                        let did = did("shut");
                        move |_, _, _| did()
                    })
                    .child(button().submit().pending(true)),
            );
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&page).unwrap();
        let id = |v: &NativeView, k: &str| {
            v.tree()
                .walk()
                .find(|(_, n, _)| n.props().key() == Some(k))
                .map(|(id, _, _)| id)
                .unwrap()
        };
        let (w, cx) = (&mut Window::new(), &mut App::new());
        for k in ["off", "busy"] {
            let node = id(&v, k);
            assert_eq!(v.click(node, w, cx), Err(ClickError::NotTaken(node)));
        }
        let click = |k: &str| Event::Click { node: id(&v, k) };
        let field = |name: &str, value: &str| rweb_view::Field {
            node: id(&v, "name"),
            name: name.to_owned(),
            edits: 1,
            value: ControlValue::Text(value.to_owned()),
        };
        let submit = |k: &str, fields| Event::Submit {
            node: id(&v, k),
            fields,
        };
        let events = rweb_view::encode_events(&[
            click("off"),
            click("busy"),
            click("link"),
            Event::Value {
                node: id(&v, "dead"),
                edits: 1,
                value: "x".to_owned(),
            },
            submit("shut", vec![]),
            submit("form", vec![field("admin", "longer")]),
            submit("form", vec![field("admin", "Bo")]),
            click("go"),
        ]);
        let first = id(&v, "off");
        assert_eq!(
            v.dispatch_events(&events, w, cx),
            Err(ClickError::NotTaken(first))
        );
        assert_eq!(
            *ran.borrow(),
            ["Some(\"Ada\") None", "Some(\"Bo\") None", "go"]
        );
        // What the user could not have done is not in the tree either.
        let dead = id(&v, "dead");
        assert_eq!(v.tree().get(dead).unwrap().props().edits(), None);
    }

    /// A list of `total` rows holding what `needs` says, which its handler changes.
    fn long_list(total: u32, needs: Rc<Cell<ViewportEvent>>) -> Div {
        use crate::ui::{list, row, scroll};
        let set = needs.clone();
        v_flex()
            .child(scroll().max_height(200).child("notes"))
            .child(scroll().horizontal().gap_1().child("photos"))
            .child(
                list(total, 20)
                    .id("orders")
                    .more("/orders?page=2", "More orders")
                    .children(
                        needs
                            .get()
                            .rows(total)
                            .map(|i| row(i).child(format!("{i}"))),
                    )
                    .on_viewport(move |e, _, _| set.set(*e)),
            )
    }

    #[test]
    fn a_page_that_gets_its_list_late_sends_its_rows_as_one_told_of_them_at_once() {
        use rweb_view::{Op, template};
        let limits = Limits::DEFAULT;
        let list = long_list(100, Rc::new(Cell::new(ViewportEvent::start(20))));
        for level in [0, template::LEVEL - 1, template::LEVEL] {
            let mut page = NativeView::for_level(limits, level);
            let mut told = Producer::for_level(limits, level);
            for drawn in [v_flex().child("Loading"), list.clone(), v_flex()] {
                let sent = page.render(&drawn).unwrap();
                let desc = describe(&drawn, &limits).unwrap();
                assert_eq!(sent, told.render(&desc).unwrap(), "level {level}");
                let templates = sent
                    .ops
                    .iter()
                    .any(|op| matches!(op, Op::Template { .. } | Op::UseTemplate(_)));
                let rows = drawn.child_elements().len() > 1;
                assert_eq!(templates, rows && level == template::LEVEL, "level {level}");
            }
        }
    }

    #[test]
    fn a_list_holds_the_rows_asked_for_and_says_it_has_more() {
        use crate::ui::{list, list_rest, row};
        let needs = Rc::new(Cell::new(ViewportEvent::start(2)));
        let mut v = NativeView::new(Limits::DEFAULT);
        v.render(&long_list(100, needs.clone())).unwrap();
        assert_eq!(
            v.tree().dump(),
            "1 box flow=column\n\
             \x20 2 scroll fallback=box max_height=200px\n\
             \x20   3 text \"notes\"\n\
             \x20 4 scroll fallback=box gap=4px scroll_axis=horizontal\n\
             \x20   5 text \"photos\"\n\
             \x20 6 list fallback=box key=\"orders\" total_rows=100 row_height=20\n\
             \x20   7 row fallback=box row_index=0\n\
             \x20     8 text \"0\"\n\
             \x20   9 row fallback=box row_index=1\n\
             \x20     10 text \"1\"\n\
             \x20   11 list_rest fallback=box\n\
             \x20     12 paragraph fallback=box\n\
             \x20       13 text \"100 in all. Not all of them are shown here. \"\n\
             \x20       14 link fallback=text href=\"/orders?page=2\" \"More orders\"\n"
        );
        // The browser needs others: the page's next render holds them, and the rows it goes
        // on holding, and what it says of the rest, are not sent again.
        let (w, cx) = (&mut Window::new(), &mut App::new());
        let asks = |node: u32, first, last| {
            rweb_view::encode_events(&[Event::Viewport {
                node: NodeId::new(node).unwrap(),
                rows: RowRange { first, last },
            }])
        };
        v.dispatch_events(&asks(6, 1, 2), w, cx).unwrap();
        assert_eq!(needs.get(), ViewportEvent { first: 1, last: 2 });
        let patch = v.render(&long_list(100, needs.clone())).unwrap();
        let text = patch.ops.iter().map(|op| format!("{op}\n"));
        assert_eq!(
            text.collect::<String>(),
            "remove 7\ncreate 15 row fallback=box\nset 15 row_index=2\ninsert 6 1 15\n\
             create 16 text\ntext 16 \"2\"\ninsert 15 0 16\n"
        );
        // A list that got shorter in between is asked again by who draws it: rows it does not
        // have run nothing, and neither do those of a node that is no list, or is gone. What
        // comes after them counts.
        v.render(&long_list(50, needs.clone())).unwrap();
        let late = [
            asks(6, 40, 50),
            asks(2, 0, 1),
            asks(99, 5, 6),
            asks(6, 48, 49),
        ];
        assert_eq!(
            v.dispatch_events(&late.concat(), w, cx),
            Err(ClickError::NotTaken(NodeId::new(6).unwrap()))
        );
        let told = ViewportEvent {
            first: 48,
            last: 49,
        };
        assert_eq!(needs.get(), told);
        // What the page kept of a longer list is no more than what it has now.
        assert_eq!(told.rows(49), 48..49);
        assert_eq!(told.rows(2), 2..2);
        assert_eq!(ViewportEvent::start(0).rows(9), 0..1);
        // One of a list without a handler runs nothing, and is no error.
        v.render(&list(9, 20).child(row(0))).unwrap();
        let list_id = v.tree().root().unwrap();
        v.dispatch_events(&asks(list_id.get(), 5, 6), w, cx)
            .unwrap();

        // Holding every row, a list says nothing more; the page's own words are the ones said.
        let of = |d: Div| {
            let mut v = NativeView::new(Limits::DEFAULT);
            v.render(&d).map(|_| v.tree().dump())
        };
        assert_eq!(of(list(1, 20).child(row(0))).unwrap().lines().count(), 2);
        let own = list(5, 20).child(row(4)).child(list_rest().child("4 more"));
        assert!(of(own).unwrap().ends_with("4 text \"4 more\"\n"));
        // What a reader would refuse is an error of the render.
        for bad in [
            list(2, 20).child(row(2)),
            list(3, 20).child(row(1)).child(row(1)),
            list(3, 20).child("not a row"),
            list(3, 0),
            div().child(row(0)),
        ] {
            assert!(matches!(of(bad), Err(RenderError::Produce(_))));
        }
    }
}
