//! An element page's output as the view format (`docs/VIEW.md`): what crosses from the page's
//! renders to whatever draws them.
//!
//! The producing side is [`crate::tree::TreeTab::render_view`]: each render of an element page
//! is turned into a [`rweb_view::Desc`] ([`describe`]) and fed to a [`rweb_view::Producer`] that
//! lives as long as the page instance, giving a [`ViewBatch`]: a snapshot first, then patches.
//! The drawing side is a [`ViewReader`]: it keeps the retained [`rweb_view::Tree`] those
//! batches build and decides what is shown when a batch cannot be (it lives in crate
//! `rweb-host`, which guest pages and the wasm shell share, and is re-exported here). Only
//! bytes cross between them (the batch's encoding one way, events the other), exactly as they
//! will from another process.

use std::rc::Rc;

use rweb_view::style::{Budget, element_props, failure};
use rweb_view::{Desc, Limits};

pub use rweb_host::view::{Shown, ViewBatch, ViewReader};

use crate::diag::Diagnostic;
use crate::tree::{TreeBackend, TreeElement};

/// A click handler of the tree backend, kept by node id for the tree last produced.
pub(crate) type Handler = Rc<hot_ui::HotClosure<TreeBackend>>;

/// The [`Desc`] of `root`, an element page's render: `div`, `h_flex` and `v_flex` become boxes
/// ([`element_props`]), text becomes text, a failure in place becomes an alert box
/// ([`failure`]), and empty elements are left out. A root that is empty is an empty box.
///
/// Bounded while it walks ([`Budget`]): a tree deeper than `limits.max_depth` levels (a text
/// node counts as one) or with more than `limits.max_nodes` nodes is a diagnostic, never a
/// partial tree.
pub fn describe(root: &TreeElement, limits: &Limits) -> Result<Desc, Diagnostic> {
    describe_with_handlers(root, limits).map(|(desc, _)| desc)
}

/// [`describe`], with each node's click handler in document order (the order of
/// [`Tree::walk`] over the tree the description builds).
pub(crate) fn describe_with_handlers(
    root: &TreeElement,
    limits: &Limits,
) -> Result<(Desc, Vec<Option<Handler>>), Diagnostic> {
    let mut budget = Budget::new(limits);
    let mut handlers = Vec::new();
    let desc = match element(root, 1, &mut budget, &mut handlers)? {
        Some(desc) => desc,
        None => {
            budget.node(1).map_err(over)?;
            handlers.push(None);
            Desc::boxed(rweb_view::Props::new(), Vec::new())
        }
    };
    Ok((desc, handlers))
}

fn over(e: rweb_view::style::OverBudget) -> Diagnostic {
    Diagnostic::general("view", e.to_string())
}

/// The description of `el` at `depth`, or `None` for an empty element. Recurses at most
/// `limits.max_depth` calls deep: the budget refuses a deeper node before descending.
fn element(
    el: &TreeElement,
    depth: usize,
    budget: &mut Budget,
    handlers: &mut Vec<Option<Handler>>,
) -> Result<Option<Desc>, Diagnostic> {
    Ok(Some(match el {
        TreeElement::Empty => return Ok(None),
        TreeElement::Text(t) => {
            budget.node(depth).map_err(over)?;
            handlers.push(None);
            Desc::text(t.clone())
        }
        TreeElement::Error(m) => {
            budget.node(depth).map_err(over)?;
            budget.node(depth + 1).map_err(over)?;
            handlers.extend([None, None]);
            failure(m.clone())
        }
        TreeElement::Node(n) => {
            budget.node(depth).map_err(over)?;
            handlers.push(n.on_click.clone());
            let mut children = Vec::with_capacity(n.children.len());
            for c in &n.children {
                if let Some(d) = element(c, depth + 1, budget, handlers)? {
                    children.push(d);
                }
            }
            Desc::boxed(
                element_props(
                    n.kind,
                    &n.styles,
                    n.id.as_deref(),
                    n.label.as_deref(),
                    n.on_click.is_some(),
                ),
                children,
            )
        }
    }))
}
