//! Where the shell shows what it has: the page's content area in the browser
//! (`web::DomMount`), a recording in tests.
//!
//! An interactive page is changed in place, one call per DOM change ([`crate::dom::replay`]):
//! the mount keeps a map from node id to its DOM node, and elements keep their identity (and
//! focus) across renders.

use rweb_view::NodeId;

/// What the shell shows. Until the first [`Mount::set_root`] or [`Mount::show_error`], the
/// server's HTML is the page.
pub trait Mount {
    /// Forgets every node and empties the page's content area: a whole frame follows.
    fn reset(&mut self);

    /// Creates a detached element ([`rweb_view::html::TAG`]) for node `node`, with
    /// [`rweb_view::html::NODE_ATTRIBUTE`] set to its id.
    fn create_element(&mut self, node: NodeId);

    /// Creates a detached text node for node `node`.
    fn create_text(&mut self, node: NodeId, text: &str);

    /// Sets attribute `name` (one of [`rweb_view::html::ATTRIBUTES`]) of node `node`'s element.
    fn set_attribute(&mut self, node: NodeId, name: &'static str, value: &str);

    /// Removes attribute `name` of node `node`'s element.
    fn remove_attribute(&mut self, node: NodeId, name: &'static str);

    /// Sets the text of node `node`'s text node.
    fn set_text(&mut self, node: NodeId, text: &str);

    /// Takes node `child` out of its parent, if it has one, then inserts it among `parent`'s
    /// children before the one at `index` (at the end when `index` is their count).
    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId);

    /// Takes node `node` (and its subtree) out of the DOM.
    fn remove(&mut self, node: NodeId);

    /// Forgets the DOM nodes of `nodes`, which left the page.
    fn forget(&mut self, nodes: &[NodeId]);

    /// Makes node `node` the page's content.
    fn set_root(&mut self, node: NodeId);

    /// Replaces the page's content with an error: an interactive page that was showing can
    /// no longer render.
    fn show_error(&mut self, message: &str);

    /// Shows `notice` above the page's content, which stays (`None` takes it away): a later
    /// failure while an older page still shows, or why the page stays plain HTML.
    fn show_notice(&mut self, notice: Option<&str>);
}
