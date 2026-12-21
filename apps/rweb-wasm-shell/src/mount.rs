//! Where the shell shows the page: its content area in the browser (`web::DomMount`), a
//! recording in tests.
//!
//! The page is changed in place, one call per DOM change ([`crate::dom::replay`]): the mount
//! keeps a map from node id to its DOM node, and elements keep their identity (and focus)
//! across batches. The first frame is not built but taken over ([`Mount::adopt`]): the server
//! wrote it into the HTML, and the mount binds each node id to the DOM node already there.

use rweb_view::Tree;

/// What the shell shows. Until [`Mount::adopt`] or a replayed snapshot, the server's HTML is
/// the page.
pub trait Mount {
    /// Takes over the DOM the server wrote for `tree` in the page's content area: binds every
    /// node id of `tree` to the DOM node already there for it, changing nothing
    /// ([`crate::dom::adoption`] decides). Returns `false`, binding nothing, when the DOM is not
    /// what `tree` is written as (texts the HTML parser merged or dropped, a node a script
    /// changed).
    fn adopt(&mut self, tree: &Tree) -> bool;

    /// Forgets every node and empties the page's content area: a whole frame follows.
    fn reset(&mut self);

    /// Creates a detached element ([`rweb_view::html::TAG`]) for node `node`, with
    /// [`rweb_view::html::NODE_ATTRIBUTE`] set to its id.
    fn create_element(&mut self, node: rweb_view::NodeId);

    /// Creates a detached text node for node `node`.
    fn create_text(&mut self, node: rweb_view::NodeId, text: &str);

    /// Sets attribute `name` (one of [`rweb_view::html::ATTRIBUTES`]) of node `node`'s element.
    fn set_attribute(&mut self, node: rweb_view::NodeId, name: &'static str, value: &str);

    /// Removes attribute `name` of node `node`'s element.
    fn remove_attribute(&mut self, node: rweb_view::NodeId, name: &'static str);

    /// Sets the text of node `node`'s text node.
    fn set_text(&mut self, node: rweb_view::NodeId, text: &str);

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
