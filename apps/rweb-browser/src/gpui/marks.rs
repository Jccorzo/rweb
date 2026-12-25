//! What find found in an interactive page, on the page's texts ([`Marks`]): behind each match the
//! colour a document gives it. Marks move nothing on the page. While find is open each text is noted
//! too where it is drawn, and so is the current match ([`PageScrolls`]): by these find knows which
//! match is the first from where the reader is, and what to bring into view.

use std::collections::HashMap;
use std::ops::Range;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, SharedString, StyledText, TextLayout, Window, fill, point, rgba, size,
};
use rweb_flow::Theme;
use rweb_flow::gpui::TextView;
use rweb_view::NodeId;

use super::scroll::PageScrolls;
use crate::find::PageMatch;

/// A text of a page, as it is drawn without marks.
pub(super) enum Words {
    /// One without styles of its own: the toolkit draws it.
    Plain(SharedString),
    /// A paragraph, a heading or code: the document engine does.
    Styled(TextView),
}

impl Words {
    pub(super) fn plain(text: &str) -> Self {
        Self::Plain(SharedString::from(text.to_owned()))
    }

    pub(super) fn element(self) -> AnyElement {
        match self {
            Self::Plain(text) => text.into_any_element(),
            Self::Styled(view) => view.into_any_element(),
        }
    }
}

/// What a frame marks in the texts of a page, while find is open.
pub(super) struct Marks<'a> {
    matches: &'a [PageMatch],
    /// Which of them is the current one.
    current: Option<usize>,
    /// Which of them each text has: they are next to each other.
    of: HashMap<NodeId, Range<usize>>,
    scrolls: &'a PageScrolls,
}

impl<'a> Marks<'a> {
    pub(super) fn new(
        matches: &'a [PageMatch],
        current: Option<usize>,
        scrolls: &'a PageScrolls,
    ) -> Self {
        let mut of = HashMap::new();
        let mut from = 0;
        for text in matches.chunk_by(|a, b| a.node == b.node) {
            of.insert(text[0].node, from..from + text.len());
            from += text.len();
        }
        Self {
            matches,
            current,
            of,
            scrolls,
        }
    }

    /// The text of node `id` with its marks, noted where it is drawn.
    pub(super) fn on(&self, id: NodeId, words: Words) -> AnyElement {
        let of = self.of.get(&id).cloned().unwrap_or_default();
        let current = self.current.filter(|n| of.contains(n));
        let current = current.map(|n| n - of.start);
        let ranges = self.matches[of].iter().map(|m| m.range.clone());
        let element = match words {
            words if ranges.len() == 0 => words.element(),
            Words::Plain(text) => {
                let ranges = ranges.collect();
                Marked::new(text, ranges, current, self.scrolls.clone()).into_any_element()
            }
            Words::Styled(view) => {
                // No text is longer, and a mark past the end of one marks nothing.
                let at = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                let scrolls = self.scrolls.clone();
                view.marks(ranges.map(|r| at(r.start)..at(r.end)), current)
                    .on_current(move |bounds, _, _| scrolls.current_at(bounds))
                    .into_any_element()
            }
        };
        self.scrolls.text(id, element).into_any_element()
    }
}

/// A text without styles of its own, and its marks behind it. The toolkit lays it out as it does one
/// without marks. As backgrounds of parts of the text they would have it laid out in parts, and the
/// letters at both sides of an edge could come to stand in other places.
struct Marked {
    text: SharedString,
    element: AnyElement,
    layout: TextLayout,
    ranges: Vec<Range<usize>>,
    current: Option<usize>,
    scrolls: PageScrolls,
}

impl Marked {
    fn new(
        text: SharedString,
        ranges: Vec<Range<usize>>,
        current: Option<usize>,
        scrolls: PageScrolls,
    ) -> Self {
        let element = StyledText::new(text.clone());
        Self {
            text,
            layout: element.layout().clone(),
            element: element.into_any_element(),
            ranges,
            current,
            scrolls,
        }
    }

    /// Where `range` of the text is in the window, once it is laid out there: a rectangle for each
    /// line it is on.
    fn rects(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let place = |index| self.layout.position_for_index(index);
        let (left, line) = (self.layout.bounds().left(), self.layout.line_height());
        let mut out = Vec::new();
        let mut from = range.start;
        while from < range.end {
            let first = self.text.get(from..).and_then(|rest| rest.chars().next());
            let Some(next) = first.map(|c| from + c.len_utf8()) else {
                break;
            };
            let (Some(begins), Some(goes_on), Some(end)) =
                (place(from), place(next), place(range.end))
            else {
                break;
            };
            // Where a line ends and the next begins is one place in the text, and it is told as the
            // end: a letter is on the line where it ends itself.
            let y = goes_on.y;
            let x = if begins.y == y { begins.x } else { left };
            let to = if end.y == y {
                from = range.end;
                end.x
            } else {
                let far = point(Pixels::MAX, y + line / 2.);
                let last = self
                    .layout
                    .index_for_position(far)
                    .unwrap_or_else(|end| end);
                from = last.max(next);
                place(last).map_or(x, |end| end.x)
            };
            if to > x {
                out.push(Bounds::new(point(x, y), size(to - x, line)));
            }
        }
        out
    }
}

impl IntoElement for Marked {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Marked {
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
        (self.element.request_layout(window, cx), ())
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
        self.element.prepaint(window, cx);
        let current = self.current.and_then(|n| self.ranges.get(n));
        if let Some(at) = current.and_then(|range| self.rects(range).first().copied()) {
            self.scrolls.current_at(at);
        }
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
        let colors = Theme::default().colors;
        for (n, range) in self.ranges.iter().enumerate() {
            let color = match self.current == Some(n) {
                true => colors.find_current,
                false => colors.find_match,
            };
            for at in self.rects(range) {
                window.paint_quad(fill(at, rgba(color.0)));
            }
        }
        self.element.paint(window, cx);
    }
}
