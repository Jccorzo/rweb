//! Where the shell shows the page: its content area in the browser (`web::DomMount`), a
//! recording in tests.
//!
//! The page is changed in place, one call per DOM change ([`crate::dom::replay`]): the mount
//! keeps a map from node id to its DOM node, and elements keep their identity (and focus)
//! across batches. The first frame is not built but taken over ([`Mount::adopt`]): the server
//! wrote it into the HTML, and the mount binds each node id to the DOM node already there.

use rweb_view::html::Inner;
use rweb_view::overlay::OverlayKind;
use rweb_view::{ControlKind, ControlValue, Tree};

use crate::lists::Layout;
use crate::overlays::Stage;

/// What the shell shows. Until [`Mount::adopt`] or a replayed snapshot, the server's HTML is
/// the page. What a list measures in it and leaves room for is its [`Layout`], and what is open
/// over it its [`Stage`].
pub trait Mount: Layout + Stage {
    /// Takes over the DOM the server wrote for `tree` in the page's content area: binds every
    /// node id of `tree` to the DOM node already there for it ([`crate::dom::adoption`] decides),
    /// and makes the empty texts HTML cannot carry ([`crate::dom::fill`]); nothing else changes.
    /// Returns `false`, binding nothing, when the DOM is not what `tree` is written as (texts
    /// the HTML parser merged, a node a script changed).
    fn adopt(&mut self, tree: &Tree) -> bool;

    /// Forgets every node and empties the page's content area: a whole frame follows.
    fn reset(&mut self);

    /// Creates a detached element `tag` (one of [`rweb_view::html::shape`]'s) for node `node`,
    /// with [`rweb_view::html::NODE_ATTRIBUTE`] set to its id. It is the node's element from
    /// now on, also where the node had another ([`Mount::remove`]d first).
    fn create_element(&mut self, node: rweb_view::NodeId, tag: &'static str);

    /// Gives node `node`'s element its lead element ([`rweb_view::html::LEAD_TAG`], its first
    /// child, with no node id), made if it has none, with exactly `attrs` (in
    /// [`rweb_view::html::LEAD_ATTRIBUTES`] order).
    fn set_lead(&mut self, node: rweb_view::NodeId, attrs: &[(&'static str, String)]);

    /// Gives node `node`'s element its inner element (one of [`rweb_view::html::shape`]'s, its
    /// only child, with no node id), made if it has none, with exactly the attributes `inner`
    /// has (of [`rweb_view::html::INNER_ATTRIBUTES`]). What [`Mount::insert`] and
    /// [`Mount::set_text`] put in the element goes into it.
    fn set_inner(&mut self, node: rweb_view::NodeId, inner: &Inner);

    /// Whether node `node` has an element, and it is a `tag`.
    fn is_a(&self, node: rweb_view::NodeId, tag: &str) -> bool;

    /// Creates a detached text node for node `node`.
    fn create_text(&mut self, node: rweb_view::NodeId, text: &str);

    /// Sets attribute `name` (one of [`rweb_view::html::ATTRIBUTES`]) of node `node`'s element.
    fn set_attribute(&mut self, node: rweb_view::NodeId, name: &'static str, value: &str);

    /// Removes attribute `name` of node `node`'s element.
    fn remove_attribute(&mut self, node: rweb_view::NodeId, name: &'static str);

    /// Sets the text of node `node`'s text node, or of the text inside node `node`'s element
    /// (after its lead or in its inner element, made if it has none): a multi-line input's, an
    /// option's or a code block's text.
    fn set_text(&mut self, node: rweb_view::NodeId, text: &str);

    /// Sets the live state of control `node`'s element, the one the user sees and changes:
    /// a text input's `value`, a checkbox's or switch's lead's `checked`, a select's `value`,
    /// the `checked` of each radio choice of a group. Never its attributes.
    fn set_value(&mut self, node: rweb_view::NodeId, value: &ControlValue);

    /// The live state of control `node`'s element, as [`Mount::set_value`] sets it: what the
    /// user typed or chose there (before the shell started, too). `None` when the node has no
    /// such element.
    fn value(&self, node: rweb_view::NodeId, kind: ControlKind) -> Option<ControlValue>;

    /// Shows how disclosure `node` stands: its element says whether node `target`'s is shown
    /// (`aria-expanded`) and that it controls it (`aria-controls`, with an `id` on that one), and
    /// `target`'s element is `hidden` unless `open`. When what it opens is `over` the page, a dialog
    /// or a menu, it says so too (`aria-haspopup`). Live state, as [`Mount::set_value`]'s: none of
    /// these is an attribute the page or its HTML writes.
    fn set_disclosed(
        &mut self,
        node: rweb_view::NodeId,
        target: rweb_view::NodeId,
        open: bool,
        over: Option<OverlayKind>,
    );

    /// Shows node `target`, if it is still there: no disclosure toggles it any more.
    fn clear_disclosed(&mut self, target: rweb_view::NodeId);

    /// The node whose element has the keyboard focus, if one of the page's has it.
    fn focused(&self) -> Option<rweb_view::NodeId>;

    /// Takes node `child` out of its parent, if it has one, then inserts it among `parent`'s
    /// children before the one at `index` (at the end when `index` is their count).
    fn insert(&mut self, parent: rweb_view::NodeId, index: usize, child: rweb_view::NodeId);

    /// Takes node `node` (and its subtree) out of the DOM.
    fn remove(&mut self, node: rweb_view::NodeId);

    /// Forgets the DOM nodes of `nodes`, which left the page.
    fn forget(&mut self, nodes: &[rweb_view::NodeId]);

    /// Makes node `node` the page's content.
    fn set_root(&mut self, node: rweb_view::NodeId);

    /// Shows `notice` above the page's content, which stays (`None` takes it away): why the
    /// guest stopped, or why its last batch could not be drawn.
    fn show_notice(&mut self, notice: Option<&str>);
}
