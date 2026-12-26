//! The icon a site gives its pages, as the pill of a tab has it.

use gpui_kit::AnyElement;

use super::BrowserWindow;
use crate::web::TabKey;

impl BrowserWindow {
    /// The icon of the site whose page tab `id` shows, as large as its place in a pill, once it was asked for
    /// and could be read. Nobody asks for one yet: a pill has the first letter of the host there.
    pub(super) fn site_icon(&self, _id: TabKey) -> Option<AnyElement> {
        None
    }
}
