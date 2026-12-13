//! Where the shell shows what it has: the page's content area in the browser
//! (`web::DomMount`), a recording in tests.

use crate::dom::DomNode;

/// What the shell shows. Until [`Mount::show_page`] or [`Mount::show_error`] is called, the
/// server's HTML is the page.
pub trait Mount {
    /// Replaces the page's content with `page`.
    fn show_page(&mut self, page: &DomNode);

    /// Replaces the page's content with an error: an interactive page that was showing can
    /// no longer render.
    fn show_error(&mut self, message: &str);

    /// Shows `notice` above the page's content, which stays (`None` takes it away): a later
    /// failure while an older page still shows, or why the page stays plain HTML.
    fn show_notice(&mut self, notice: Option<&str>);
}
