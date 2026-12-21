//! A natively compiled interactive page as the view format (`docs/VIEW.md`): the same batches
//! a runtime produces when it runs the page's source interpreted, and what a guest module
//! sends.
//!
//! [`describe`] turns a [`Div`] into a [`Desc`] with the mapping the runtime uses
//! ([`rweb_view::style::element_props`]); a [`NativeView`] feeds each render to a
//! [`Producer`] (a snapshot first, then patches) and runs click handlers by node id.
//!
//! A color style is recorded natively as `bg(r, g, b, a)` with float components, a form the
//! mapping does not read, so it is left out; the interpreted page leaves out the same call.

use std::collections::HashMap;
use std::fmt;

use rweb_view::style::{Budget, OverBudget, element_props};
use rweb_view::{
    Desc, Event, Limits, NodeId, ProduceError, Produced, Producer, Tree, decode_events,
};

use crate::ui::{AnyElement, App, ClickEvent, ClickHandler, Div, Window};

/// The [`Desc`] of `root`, bounded by `limits` while it walks: no deeper than
/// `limits.max_depth` levels (a text node counts as one) and no more than `limits.max_nodes`
/// nodes.
pub fn describe(root: &Div, limits: &Limits) -> Result<Desc, OverBudget> {
    let mut budget = Budget::new(limits);
    let mut handlers = Vec::new();
    describe_div(root, 1, &mut budget, &mut handlers)
}

/// Recurses at most `limits.max_depth` calls deep: the budget refuses a deeper node first.
fn describe_div(
    div: &Div,
    depth: usize,
    budget: &mut Budget,
    handlers: &mut Vec<Option<ClickHandler>>,
) -> Result<Desc, OverBudget> {
    budget.node(depth)?;
    handlers.push(div.handler().cloned());
    let mut children = Vec::with_capacity(div.child_elements().len());
    for c in div.child_elements() {
        children.push(match c {
            AnyElement::Div(d) => describe_div(d, depth + 1, budget, handlers)?,
            AnyElement::Text(t) => {
                budget.node(depth + 1)?;
                handlers.push(None);
                Desc::text(t.clone())
            }
        });
    }
    Ok(Desc::boxed(
        element_props(
            div.kind(),
            div.styles(),
            div.element_id(),
            div.label(),
            div.handler().is_some(),
        ),
        children,
    ))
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
    handlers: HashMap<NodeId, ClickHandler>,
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
        match self.handlers.get(&node) {
            Some(h) => {
                h(&ClickEvent, window, cx);
                Ok(())
            }
            None if self.producer.tree().get(node).is_some() => Err(ClickError::NoHandler(node)),
            None => Err(ClickError::NotInTree(node)),
        }
    }

    /// Runs the events in `bytes` in order: a click goes to [`NativeView::click`], an event
    /// this version does not know is ignored. Stops at the first that fails.
    pub fn dispatch_events(
        &self,
        bytes: &[u8],
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), ClickError> {
        for event in decode_events(bytes, &self.limits).map_err(ClickError::Events)? {
            match event {
                Event::Click { node } => self.click(node, window, cx)?,
                Event::Unknown { .. } => {}
            }
        }
        Ok(())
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
        // The float color form is not read: as interpreted, the call is left out.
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
}
