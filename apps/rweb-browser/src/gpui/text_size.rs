//! How large the texts of a tab are, in the window ([`crate::text_size`]): what its commands do, and the
//! button in a header that says it and undoes it.
//!
//! What draws the page area of a tab asks [`BrowserWindow::text_size`], with every frame. Everything in the
//! window that changes the size goes through [`BrowserWindow::set_text_size`].
//!
//! An interactive page, and what the browser itself says in the page area, is drawn with every length of it
//! as much larger ([`TextSize::length`]), and in an element that has the toolkit's own be so too
//! ([`Larger`]).
//!
//! The document view, which draws documents and conversations, takes the size as another theme
//! ([`TabUi::size_document`]): it keeps the reader at the line they are at, and all they do there.

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Window, phi, px,
};

use super::theme::{chrome_button, of_document};
use super::{BrowserWindow, TabUi};
use crate::tab::BrowserTab;
use crate::text_size::{TextSize, TextStep};
use crate::tips::Tip;
use crate::web::TabKey;

impl BrowserWindow {
    /// How large the texts of tab `id` are, on whatever desk it is: what is drawn in its page area is as large
    /// as that, and nothing of the browser's around it is.
    pub fn text_size(&self, id: TabKey) -> TextSize {
        let tab = self.tabs.tab(id);
        tab.map(BrowserTab::text_size).unwrap_or_default()
    }

    /// Has the texts of tab `id` be `size` large from now on, whatever page it shows. When they were not,
    /// they are so with the next frame, whichever and however many sizes it had since the last one.
    pub fn set_text_size(&mut self, id: TabKey, size: TextSize, cx: &mut Context<Self>) {
        let tab = self.tabs.tab_mut(id);
        if tab.is_some_and(|tab| tab.set_text_size(size)) {
            cx.notify();
        }
    }

    /// What `step` makes of the size of the active tab's texts: `None` while nothing would come of it, which is
    /// also where its page does not follow the size. By this its command is offered, and does what it does.
    pub(super) fn text_size_after(&self, step: TextStep) -> Option<TextSize> {
        let tab = self.tabs.active();
        let after = step.from(tab.text_size());
        after.filter(|_| tab.follows_text_size())
    }

    /// Does `step` with the texts of the active tab, as the user has it.
    pub(super) fn step_text_size(
        &mut self,
        step: TextStep,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(size) = self.text_size_after(step) {
            self.choose_text_size(self.active_id(), size, window, cx);
        }
    }

    /// The user has the texts of tab `id` be `size` large. The button that says how large they are goes where
    /// that is as usual, whichever way it was done.
    fn choose_text_size(
        &mut self,
        id: TabKey,
        size: TextSize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let button = self.ui.get(&id).filter(|_| size.is_normal());
        if let Some(button) = button.map(|ui| ui.size_focus.clone()) {
            self.goes_with(&button, window);
        }
        self.set_text_size(id, size, cx);
    }

    /// What says in the header of tab `id` how large its texts are, and has them as large as usual again
    /// ([`said_size`]).
    pub(super) fn text_size_button(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let size = said_size(tab)?;
        let focus = self.ui.get(&id)?.size_focus.clone();
        let focus = focus.tab_index(self.stop_in_header(id));
        let colors = self.colors();
        let button = chrome_button("text-size", size.to_string(), size.undoing(), colors)
            .track_focus(&focus)
            .px(px(5.))
            .py_0()
            .text_size(px(11.))
            .border_color(colors.line)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose_text_size(id, TextSize::NORMAL, window, cx);
            }));
        let button = self.tipped(Tip::TextSize(id), button);
        let button = InSight(button.into_any_element());
        Some(button.into_any_element())
    }
}

/// How large the texts of `tab` are, where its header says it: not while that is as usual, nor for a page that
/// does not follow the size.
pub(super) fn said_size(tab: &BrowserTab) -> Option<TextSize> {
    let size = tab.text_size();
    (!size.is_normal() && tab.follows_text_size()).then_some(size)
}

impl TabUi {
    /// Has the texts of the document view be `size` large, whatever it shows.
    pub(super) fn size_document(&mut self, size: TextSize, cx: &mut App) {
        if self.document_size == size {
            return;
        }
        self.document_size = size;
        let talk = &mut self.talk;
        self.document.update(cx, |d, cx| {
            let was = d.flow().anchor();
            d.set_theme(of_document(size), cx);
            // That was no step of the reader's: they are followed on in a conversation as they were.
            if let Some(talk) = talk {
                talk.laid_out_anew(was, d.flow().anchor());
            }
        });
    }
}

/// `d` with text that is `text` pixels large in the window, in a page whose texts are of `size`. Its lines
/// are as high as the toolkit has them at 100 percent, which is a whole number of pixels, and as much
/// higher as the text is larger. The toolkit's own would be rounded anew at each size: the lines of a long
/// text would not be where the rest of the page is.
pub(super) fn with_text<E: Styled>(d: E, text: f32, size: TextSize) -> E {
    let by_itself = px(text / size.factor());
    let line = phi().to_pixels(by_itself.into(), px(0.)).round();
    d.text_size(px(text)).line_height(line * size.factor())
}

/// An element that is `by` so much larger than what is around it: the toolkit's components in it, which take
/// their lengths from the window's rem size.
pub(super) struct Larger {
    pub(super) by: f32,
    pub(super) element: AnyElement,
}

impl Larger {
    /// Does `f` for the element in it.
    fn within<R>(
        &mut self,
        window: &mut Window,
        f: impl FnOnce(&mut AnyElement, &mut Window) -> R,
    ) -> R {
        let rem = window.rem_size() * self.by;
        window.with_rem_size(Some(rem), |window| f(&mut self.element, window))
    }
}

impl IntoElement for Larger {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Larger {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let laid = self.within(window, |element, window| element.request_layout(window, cx));
        (laid, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.within(window, |element, window| {
            element.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.within(window, |element, window| element.paint(window, cx));
    }
}

/// An element that is there only where it is in sight. One that a row has no room for wraps out of it: to who
/// goes through the window with Tab, or cannot see it, that would be a button nobody finds.
struct InSight(AnyElement);

impl IntoElement for InSight {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for InSight {
    type RequestLayoutState = ();
    /// Whether it is.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let is_in_sight = window.content_mask().bounds.intersects(&bounds);
        if is_in_sight {
            self.0.prepaint(window, cx);
        }
        is_in_sight
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        is_in_sight: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *is_in_sight {
            self.0.paint(window, cx);
        }
    }
}
