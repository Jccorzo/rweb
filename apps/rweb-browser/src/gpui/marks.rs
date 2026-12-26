//! The texts of an interactive page as a frame draws them ([`Marks`]). Where each is and where its lines
//! are is noted ([`PageScrolls`]), for the reader is at one of these.
//!
//! What find found is on them: behind each match the colour a document gives it. Marks move nothing on the
//! page. While find is open it is noted too what of each text is ahead of the reader, and where the current
//! match is: by these find knows which match is the first from where the reader is, and what to bring into
//! view.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Point, ShapedGlyph, SharedString, StyledText, TextAlign, TextLayout, Window,
    WrapBoundary, WrappedLineLayout, fill, point, rgba, size,
};
use rweb_flow::Theme;
use rweb_flow::gpui::{LaidText, TextView};
use rweb_flow::text::TextLayout as StyledLayout;
use rweb_flow::units::Lu;
use rweb_view::NodeId;

use super::scroll::{InWidth, PageScrolls, lu, to_px};
use crate::find::PageFind;
use crate::scroll::TextLines;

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

/// What a frame notes of the texts of a page, and marks in them while find is open.
pub(super) struct Marks<'a> {
    find: Option<&'a PageFind>,
    /// Which of the matches each text has: they are next to each other.
    of: HashMap<NodeId, Range<usize>>,
    scrolls: &'a PageScrolls,
}

impl<'a> Marks<'a> {
    pub(super) fn new(find: Option<&'a PageFind>, scrolls: &'a PageScrolls) -> Self {
        let mut of = HashMap::new();
        let mut from = 0;
        let matches = find.map_or(&[][..], PageFind::matches);
        for text in matches.chunk_by(|a, b| a.node == b.node) {
            of.insert(text[0].node, from..from + text.len());
            from += text.len();
        }
        Self { find, of, scrolls }
    }

    /// The text of node `id` with its marks, noted where it is drawn.
    pub(super) fn on(&self, id: NodeId, words: Words) -> AnyElement {
        let of = self.of.get(&id).cloned().unwrap_or_default();
        let current = self.find.and_then(PageFind::current);
        let current = current.filter(|n| of.contains(n)).map(|n| n - of.start);
        let place = self.find.and_then(PageFind::place);
        let place = place.filter(|place| place.node == id);
        let noted = NotedText {
            node: id,
            place: place.map(|place| place.range.clone()),
            scrolls: self.scrolls.clone(),
        };
        let matches = self.find.map_or(&[][..], PageFind::matches);
        let ranges = matches[of].iter().map(|m| m.range.clone());
        match words {
            Words::Plain(text) => {
                let element = StyledText::new(text);
                let marked = Marked {
                    layout: element.layout().clone(),
                    element: element.into_any_element(),
                    ranges: ranges.collect(),
                    current,
                    noted,
                };
                marked.into_any_element()
            }
            Words::Styled(view) => {
                // No text is longer, and a mark past the end of one marks nothing.
                let at = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                let noted = Rc::new(noted);
                let laid = noted.clone();
                view.marks(ranges.map(|r| at(r.start)..at(r.end)), current)
                    .on_laid(move |text, id| {
                        let text = text.clone();
                        laid.laid(id, || Box::new(move |width| Box::new(text.in_width(width))));
                    })
                    .on_placed(move |text, bounds| noted.styled(text, bounds))
                    .into_any_element()
            }
        }
    }
}

/// What is noted of where a text is drawn.
struct NotedText {
    node: NodeId,
    /// The part of it find is at, if it is in this text.
    place: Option<Range<usize>>,
    scrolls: PageScrolls,
}

impl NotedText {
    /// Its box is `id` in the layout this frame asks for, and `lines` answers with its lines in that.
    fn laid(&self, id: LayoutId, lines: impl FnOnce() -> InWidth) {
        self.scrolls.lays(self.node, id, || Some(lines()));
    }

    /// The document engine draws it as `text` at `bounds`.
    fn styled(&self, text: &LaidText, bounds: Bounds<Pixels>) {
        let text = StyledLines {
            of: text,
            width: bounds.size.width,
            laid: OnceCell::new(),
        };
        self.scrolls.text(self.node, bounds, &text);
        let place = self.place.as_ref().and_then(|place| {
            let end = u32::try_from(place.end).ok()?;
            let rects = text.laid().rects(place.start as u32..end);
            rects.first().copied()
        });
        if let Some(at) = place {
            let at = Bounds::new(
                point(to_px(at.x), to_px(at.y)),
                size(to_px(at.w), to_px(at.h)),
            );
            self.scrolls.find_at(at + bounds.origin);
        }
    }

    /// The toolkit draws `text` at `bounds`.
    fn plain(&self, bounds: Bounds<Pixels>, text: &PlainLines<'_>) {
        self.scrolls.text(self.node, bounds, text);
        let place = self.place.as_ref();
        if let Some(at) = place.and_then(|place| text.lines().begins(place)) {
            self.scrolls.find_at(at);
        }
    }
}

/// The lines of a text of the document engine. They are worked out when they are asked for: of most texts
/// of a page nobody does, for these are out of view.
struct StyledLines<'a> {
    of: &'a LaidText,
    width: Pixels,
    laid: OnceCell<StyledLayout>,
}

impl StyledLines<'_> {
    fn laid(&self) -> &StyledLayout {
        self.laid.get_or_init(|| self.of.in_width(self.width))
    }
}

impl TextLines for StyledLines<'_> {
    fn first_from(&self, y: Lu) -> Option<(usize, Lu)> {
        self.laid().first_from(y)
    }

    fn line_with(&self, byte: usize) -> Option<Range<Lu>> {
        TextLines::line_with(self.laid(), byte)
    }
}

/// The same of a text the toolkit draws.
struct PlainLines<'a> {
    layout: &'a TextLayout,
    align: TextAlign,
}

impl PlainLines<'_> {
    /// They are laid out, and it is known where.
    fn lines(&self) -> Lines {
        Lines::new(self.layout, self.layout.bounds(), self.align)
    }
}

impl TextLines for PlainLines<'_> {
    fn first_from(&self, y: Lu) -> Option<(usize, Lu)> {
        self.lines().first_from(y)
    }

    fn line_with(&self, byte: usize) -> Option<Range<Lu>> {
        self.lines().line_with(byte)
    }
}

/// A text without styles of its own, and its marks behind it. The toolkit lays it out as it does one
/// without marks. As backgrounds of parts of the text they would have it laid out in parts, and the
/// letters at both sides of an edge could come to stand in other places.
struct Marked {
    element: AnyElement,
    layout: TextLayout,
    ranges: Vec<Range<usize>>,
    current: Option<usize>,
    noted: NotedText,
}

impl Marked {
    fn plain(&self, window: &Window) -> PlainLines<'_> {
        PlainLines {
            layout: &self.layout,
            align: window.text_style().text_align,
        }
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
        let laid = self.element.request_layout(window, cx);
        self.noted.laid(laid, || {
            let (layout, align) = (self.layout.clone(), window.text_style().text_align);
            Box::new(move |width| {
                let bounds = Bounds::new(Point::default(), size(width, Pixels::ZERO));
                Box::new(Lines::new(&layout, bounds, align))
            })
        });
        (laid, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.prepaint(window, cx);
        self.noted.plain(bounds, &self.plain(window));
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
        if !self.ranges.is_empty() {
            let seen = window.content_mask().bounds;
            let lines = self.plain(window).lines();
            let marks = lines.marks(seen.top()..seen.bottom(), &self.ranges, self.current);
            let colors = Theme::default().colors;
            // The current one is seen whole, also where others overlap it.
            for (marks, color) in marks.iter().zip([colors.find_match, colors.find_current]) {
                for at in marks {
                    window.paint_quad(fill(*at, rgba(color.0)));
                }
            }
        }
        self.element.paint(window, cx);
    }
}

/// The lines the toolkit laid a text out on, and where they are in the window.
///
/// Where a part of a text is, is said by its glyphs: each covers the bytes from its own to that of the
/// next one in the text, which it is drawn before or after. So it comes right where a text is read from
/// right to left, and where one glyph is several letters. What is asked of a frame is about the lines in
/// view, however long the text is; only of one broken into lines are all glyphs looked through once where
/// those in view do not say it ([`Seen::starts`]).
struct Lines {
    /// Those the text has of its own, each broken where it is too long.
    laid: Vec<Arc<WrappedLineLayout>>,
    bounds: Bounds<Pixels>,
    height: Pixels,
    align: TextAlign,
}

/// One of the lines the text has of its own, as far as it is seen.
struct Seen<'a> {
    of: &'a WrappedLineLayout,
    /// The byte of the text it begins with.
    from: usize,
    top: Pixels,
    /// Which of its parts.
    parts: Range<usize>,
}

/// One line as it is seen.
struct Line<'a> {
    of: &'a WrappedLineLayout,
    /// Which of the parts of that it is.
    part: usize,
    /// The byte of the text that begins with.
    from: usize,
    top: Pixels,
}

impl TextLines for Lines {
    fn first_from(&self, y: Lu) -> Option<(usize, Lu)> {
        let (byte, y) = self.first_below(self.bounds.top() + to_px(y))?;
        Some((byte, lu(y - self.bounds.top())))
    }

    fn line_with(&self, byte: usize) -> Option<Range<Lu>> {
        let seen = self.part_with(byte)?;
        let line = seen.lines(self.height).next()?;
        let top = lu(line.top - self.bounds.top());
        Some(top..top + lu(self.height))
    }
}

impl Lines {
    /// Those of a text that is laid out as `layout`, at `bounds`.
    fn new(layout: &TextLayout, bounds: Bounds<Pixels>, align: TextAlign) -> Self {
        Self {
            laid: layout.line_layouts().into_iter().collect(),
            bounds,
            height: layout.line_height(),
            align,
        }
    }

    /// Those with something between the heights `view` of the window.
    fn between(&self, view: Range<Pixels>) -> impl Iterator<Item = Seen<'_>> {
        let (mut top, mut from) = (self.bounds.top(), 0);
        self.laid.iter().map(move |of| {
            let (first, line) = (top, from);
            let parts = of.wrap_boundaries.len() + 1;
            top += self.height * parts;
            from += of.len() + 1;
            let part = |y: Pixels| ((y - first) / self.height).max(0.);
            Seen {
                of,
                from: line,
                top: first,
                parts: part(view.start) as usize..(part(view.end).ceil() as usize).min(parts),
            }
        })
    }

    /// The first line that begins at height `y` of the window or below: its first byte, and where it begins.
    fn first_below(&self, y: Pixels) -> Option<(usize, Pixels)> {
        let seen = self.between(y..Pixels::MAX);
        let mut lines = seen.flat_map(|seen| seen.lines(self.height));
        let line = lines.find(|line| line.top >= y)?;
        let first = line.glyphs().map(|g| g.index).min();
        Some((line.from + first.unwrap_or(0), line.top))
    }

    /// The part with byte `byte` of the text, alone.
    fn part_with(&self, byte: usize) -> Option<Seen<'_>> {
        let (mut top, mut from) = (self.bounds.top(), 0);
        for of in &self.laid {
            if byte > from + of.len() {
                top += self.height * (of.wrap_boundaries.len() + 1);
                from += of.len() + 1;
                continue;
            }
            // The glyph with the letter is the last in the text that is not after it.
            let runs = of.runs().iter().enumerate();
            let glyphs = runs.flat_map(|(run_ix, run)| {
                let glyphs = run.glyphs.iter().enumerate();
                glyphs.map(move |(glyph_ix, g)| (WrapBoundary { run_ix, glyph_ix }, g.index))
            });
            let before = glyphs.filter(|(_, index)| from + index <= byte);
            // An empty line has none.
            let at = before.max_by_key(|(_, index)| *index);
            let part = at.map_or(0, |(at, _)| {
                of.wrap_boundaries.partition_point(|b| *b <= at)
            });
            return Some(Seen {
                of,
                from,
                top,
                parts: part..part + 1,
            });
        }
        None
    }

    /// Where `range` of the text begins: its first letter, or what it is a part of.
    fn begins(&self, range: &Range<usize>) -> Option<Bounds<Pixels>> {
        let seen = self.part_with(range.start)?;
        let starts = seen.starts();
        let is_in = |glyph: Range<usize>| glyph.start < range.end && range.start < glyph.end;
        let line = seen.lines(self.height).next()?;
        let first = line.covered(self, &starts, is_in).into_iter().next();
        first.map(|x| self.on(&line, x))
    }

    /// Where `ranges` are between the heights `view` of the window: the others, and the one at `current`.
    /// They are in the order of the text, so those of a line are found by one walk over its glyphs.
    fn marks(
        &self,
        view: Range<Pixels>,
        ranges: &[Range<usize>],
        current: Option<usize>,
    ) -> [Vec<Bounds<Pixels>>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        for seen in self.between(view) {
            let starts = seen.starts();
            for line in seen.lines(self.height) {
                for (of_current, out) in [false, true].into_iter().zip(&mut out) {
                    let covered = line.covered(self, &starts, |glyph| {
                        let first = ranges.partition_point(|r| r.end <= glyph.start);
                        let mut met = (ranges[first..].iter().enumerate())
                            .take_while(|(_, r)| r.start < glyph.end);
                        met.any(|(n, _)| (Some(first + n) == current) == of_current)
                    });
                    out.extend(covered.into_iter().map(|x| self.on(&line, x)));
                }
            }
        }
        out
    }

    fn on(&self, line: &Line<'_>, x: Range<Pixels>) -> Bounds<Pixels> {
        Bounds::new(point(x.start, line.top), size(x.end - x.start, self.height))
    }
}

impl<'a> Seen<'a> {
    /// The parts seen, where a line is `height` high.
    fn lines(&self, height: Pixels) -> impl Iterator<Item = Line<'a>> + use<'a> {
        let (of, from, top) = (self.of, self.from, self.top);
        self.parts.clone().map(move |part| Line {
            of,
            part,
            from,
            top: top + height * part,
        })
    }

    /// The bytes that glyphs begin with, in the order of the text: those of the parts seen, and of each the
    /// next one in the text, up to which it covers that.
    fn starts(&self) -> Vec<usize> {
        if self.parts.is_empty() {
            return Vec::new();
        }
        // What a glyph covers can end with one on the line before or after.
        let last = self.of.wrap_boundaries.len();
        let around = self.parts.start.saturating_sub(1)..=self.parts.end.min(last);
        let line = |part| Line {
            of: self.of,
            part,
            from: self.from,
            top: self.top,
        };
        let glyphs = around.flat_map(|part| line(part).glyphs());
        let mut starts: Vec<usize> = glyphs.map(|g| g.index).collect();
        // Letters of one byte that are read from left to right follow each other, up to a line that is not in
        // view or to the end of the text: then these are all. Else it can end with one on any line, for a
        // text that is read both ways is broken in the order it is seen in.
        let ends = |at: &usize| self.parts.end <= last || at + 1 == self.of.len();
        let follow =
            starts.last().is_some_and(ends) && starts.windows(2).all(|two| two[1] == two[0] + 1);
        if let (Some(from), Some(to)) = (starts.iter().min(), starts.iter().max())
            && last > 0
            && !follow
        {
            let (from, to, mut next) = (*from, *to, None::<usize>);
            starts.clear();
            for glyph in self.of.runs().iter().flat_map(|run| &run.glyphs) {
                match glyph.index {
                    at if at > to => next = Some(next.map_or(at, |next| next.min(at))),
                    at if at >= from => starts.push(at),
                    _ => {}
                }
            }
            starts.extend(next);
        }
        starts.sort_unstable();
        starts
    }
}

impl<'a> Line<'a> {
    /// The glyph it begins with, if another line of the same text is before it.
    fn first(&self) -> Option<WrapBoundary> {
        let before = self.part.checked_sub(1)?;
        self.of.wrap_boundaries.get(before).copied()
    }

    /// The glyph the next line begins with, if that is of the same text.
    fn next(&self) -> Option<WrapBoundary> {
        self.of.wrap_boundaries.get(self.part).copied()
    }

    fn glyph(&self, at: WrapBoundary) -> &'a ShapedGlyph {
        &self.of.runs()[at.run_ix].glyphs[at.glyph_ix]
    }

    /// Its glyphs, in the toolkit's order: from the left, or all from the right, as some systems have a
    /// text that is read from right to left.
    fn glyphs(&self) -> impl DoubleEndedIterator<Item = &'a ShapedGlyph> + use<'a> {
        let (first, next) = (self.first(), self.next());
        let all = self.of.runs();
        let runs = first.map_or(0, |b| b.run_ix)..next.map_or(all.len(), |b| b.run_ix + 1);
        runs.flat_map(move |run_ix| {
            let glyphs = &all[run_ix].glyphs;
            let on = |b: &WrapBoundary| b.run_ix == run_ix;
            let from = first.filter(on).map_or(0, |b| b.glyph_ix);
            let to = next.filter(on).map_or(glyphs.len(), |b| b.glyph_ix);
            glyphs[from..to].iter()
        })
    }

    /// From where to where in the window it has glyphs that `wanted` says it of, which is asked with the
    /// bytes of the text a glyph covers: up to the next of those `starts` ([`Seen::starts`]). From the left,
    /// and those next to each other as one.
    fn covered(
        &self,
        lines: &Lines,
        starts: &[usize],
        wanted: impl Fn(Range<usize>) -> bool,
    ) -> Vec<Range<Pixels>> {
        let mut glyphs: Vec<&ShapedGlyph> = self.glyphs().collect();
        let before = self.part.checked_sub(1).and_then(|part| {
            let line = Line { part, ..*self };
            line.glyphs().next_back()
        });
        let after = self.next().map(|at| self.glyph(at));
        // Without the breaks, for a line can have one glyph.
        let mut all = self.of.runs().iter().flat_map(|run| &run.glyphs);
        let ends = all.next().zip(all.next_back());
        let turned = ends.is_some_and(|(first, last)| last.position.x < first.position.x);
        if turned {
            glyphs.reverse();
        }
        let whole = self.of.unwrapped_layout.width;
        let x = |g: Option<&ShapedGlyph>| g.map(|g| g.position.x);
        let edge = x(if turned { before } else { after }).unwrap_or(whole);
        let first = self.first().map(|at| self.glyph(at));
        let (left, right) = (x(first).unwrap_or_default(), x(after).unwrap_or(whole));
        let free = lines.bounds.size.width - (right - left);
        let left = lines.bounds.left() - left
            + match lines.align {
                TextAlign::Left => Pixels::ZERO,
                TextAlign::Center => free / 2.,
                TextAlign::Right => free,
            };
        let mut out: Vec<Range<Pixels>> = Vec::new();
        for (n, glyph) in glyphs.iter().enumerate() {
            let next = starts.partition_point(|start| *start <= glyph.index);
            let end = starts.get(next).copied().unwrap_or(self.of.len());
            if !wanted(self.from + glyph.index..self.from + end) {
                continue;
            }
            let from = left + glyph.position.x;
            let to = left + x(glyphs.get(n + 1).copied()).unwrap_or(edge);
            match out.last_mut() {
                Some(last) if from <= last.end => last.end = to.max(last.end),
                _ => out.push(from..to),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{FontId, GlyphId, LineLayout, ShapedRun, px};

    use super::*;

    /// A line of the text's own with these glyphs, each 10 pixels wide and beginning at that byte, and
    /// broken before those at `breaks`.
    fn line(len: usize, glyphs: &[usize], breaks: &[usize]) -> Arc<WrappedLineLayout> {
        let glyph = |(n, index): (usize, &usize)| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(10. * n as f32), px(0.)),
            index: *index,
            is_emoji: false,
        };
        // In two runs, as a text in two fonts is.
        let all: Vec<ShapedGlyph> = glyphs.iter().enumerate().map(glyph).collect();
        let (first, second) = all.split_at(glyphs.len() / 2);
        let runs = [first, second].map(|glyphs| ShapedRun {
            font_id: FontId(0),
            glyphs: glyphs.to_vec(),
        });
        let at = |n: &usize| match n.checked_sub(first.len()) {
            None => WrapBoundary {
                run_ix: 0,
                glyph_ix: *n,
            },
            Some(glyph_ix) => WrapBoundary {
                run_ix: 1,
                glyph_ix,
            },
        };
        Arc::new(WrappedLineLayout {
            unwrapped_layout: Arc::new(LineLayout {
                width: px(10. * glyphs.len() as f32),
                runs: runs.into(),
                len,
                ..Default::default()
            }),
            wrap_boundaries: breaks.iter().map(at).collect(),
            wrap_width: None,
        })
    }

    /// These lines, 20 pixels high each, in the window from (100, 1000) on, where there is room for 100
    /// pixels.
    fn lines(laid: Vec<Arc<WrappedLineLayout>>, align: TextAlign) -> Lines {
        let count: usize = laid.iter().map(|l| l.wrap_boundaries.len() + 1).sum();
        Lines {
            laid,
            bounds: Bounds::new(
                point(px(100.), px(1000.)),
                size(px(100.), px(20. * count as f32)),
            ),
            height: px(20.),
            align,
        }
    }

    /// Where a rectangle begins and ends, and which line it is on.
    fn at(b: &Bounds<Pixels>) -> (f32, f32, f32) {
        let line = (b.top() - px(1000.)) / px(20.);
        assert_eq!(b.size.height, px(20.));
        (b.left().into(), b.right().into(), line)
    }

    const ALL: Range<Pixels> = Pixels::ZERO..Pixels::MAX;

    #[test]
    fn a_glyph_covers_the_letters_up_to_the_next_one_in_the_text() {
        // `ab`, three letters from right to left of two bytes each, `fi` in one glyph, and an `x`.
        let of = lines(
            vec![line(11, &[0, 1, 6, 4, 2, 8, 10], &[])],
            TextAlign::Left,
        );
        let marked = |range: Range<usize>| {
            let [others, current] = of.marks(ALL, std::slice::from_ref(&range), Some(0));
            assert_eq!(others, []);
            assert_eq!(of.begins(&range), current.first().copied(), "{range:?}");
            current
                .iter()
                .map(|b| (at(b).0, at(b).1))
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(1..2), [(110., 120.)]);
        assert_eq!(marked(2..4), [(140., 150.)]);
        assert_eq!(marked(2..6), [(130., 150.)]);
        assert_eq!(marked(6..8), [(120., 130.)]);
        // Over where the direction turns it is in two parts.
        assert_eq!(marked(1..4), [(110., 120.), (140., 150.)]);
        // Either letter of the two in one glyph.
        assert_eq!(marked(8..9), [(150., 160.)]);
        assert_eq!(marked(9..10), [(150., 160.)]);
        assert_eq!(marked(9..11), [(150., 170.)]);
        // Past the end of the text there is nothing.
        assert_eq!(of.marks(ALL, &[20..21, 30..31], None), [vec![], vec![]]);
        assert_eq!(of.begins(&(20..21)), None);
    }

    #[test]
    fn a_match_is_on_every_line_it_goes_over() {
        // Eight letters on three lines, an empty line, and two letters more.
        let laid = || {
            vec![
                line(8, &[0, 1, 2, 3, 4, 5, 6, 7], &[3, 6]),
                line(0, &[], &[]),
                line(2, &[0, 1], &[]),
            ]
        };
        let of = lines(laid(), TextAlign::Left);
        let marks = |of: &Lines, view: Range<Pixels>, ranges: &[Range<usize>], current| {
            let [others, current] = of.marks(view, ranges, current);
            [others, current].map(|marks| marks.iter().map(at).collect::<Vec<_>>())
        };
        let whole = [(120., 130., 0.), (100., 130., 1.), (100., 110., 2.)];
        assert_eq!(
            marks(&of, ALL, &[2..7, 90..91], Some(0)),
            [vec![], whole.to_vec()]
        );
        assert_eq!(of.begins(&(2..7)).map(|b| at(&b)), Some(whole[0]));
        assert_eq!(of.begins(&(6..7)).map(|b| at(&b)), Some(whole[2]));
        let last = (110., 120., 4.);
        assert_eq!(of.begins(&(11..12)).map(|b| at(&b)), Some(last));
        // Those that overlap are one, but for the current one.
        let two = [1..3, 2..4, 11..12];
        let expected = [vec![(110., 130., 0.), (100., 110., 1.), last], vec![]];
        assert_eq!(marks(&of, ALL, &two, None), expected);
        let expected = [
            vec![(110., 130., 0.), last],
            vec![(120., 130., 0.), (100., 110., 1.)],
        ];
        assert_eq!(marks(&of, ALL, &two, Some(1)), expected);
        // What one line ends with covers nothing of the next one.
        let expected = [vec![(100., 110., 2.), last], vec![]];
        assert_eq!(marks(&of, ALL, &[6..7, 11..12], None), expected);
        // Read from right to left, what comes after a letter in the text is on the line before.
        let turned = lines(vec![line(8, &[6, 4, 2, 0], &[2])], TextAlign::Left);
        let expected = [vec![(100., 110., 1.)], vec![(110., 120., 0.)]];
        assert_eq!(marks(&turned, ALL, &[2..4, 4..6], Some(1)), expected);
        assert_eq!(
            turned.begins(&(4..6)).map(|b| at(&b)),
            Some((110., 120., 0.))
        );
        assert_eq!(
            turned.begins(&(2..6)).map(|b| at(&b)),
            Some((100., 110., 1.))
        );
        // Or has its glyphs from the right, the third of them an accent on the second.
        let from_right = |breaks: &[usize]| {
            let mut line = line(8, &[0, 2, 4, 6], breaks);
            let of = Arc::get_mut(&mut line).unwrap();
            let of = Arc::get_mut(&mut of.unwrapped_layout).unwrap();
            let glyphs = of.runs.iter_mut().flat_map(|run| &mut run.glyphs);
            for (glyph, x) in glyphs.zip([30., 20., 20., 0.]) {
                glyph.position.x = px(x);
            }
            lines(vec![line], TextAlign::Left)
        };
        let expected = [vec![(130., 140., 0.)], vec![(120., 130., 0.)]];
        assert_eq!(
            marks(&from_right(&[]), ALL, &[0..2, 2..6], Some(1)),
            expected
        );
        let expected = [vec![(130., 140., 0.)], vec![(100., 120., 1.)]];
        assert_eq!(
            marks(&from_right(&[3]), ALL, &[0..2, 6..8], Some(1)),
            expected
        );
        // Each line is where the text is aligned to.
        let center = lines(laid(), TextAlign::Center);
        assert_eq!(
            center.begins(&(0..1)).map(|b| at(&b)),
            Some((135., 145., 0.))
        );
        let right = lines(laid(), TextAlign::Right);
        assert_eq!(
            right.begins(&(7..8)).map(|b| at(&b)),
            Some((190., 200., 2.))
        );
    }

    /// Where the direction of a text turns, what comes next in it can be on any of the lines it is broken
    /// into, in view or not: they are broken in the order they are seen in.
    #[test]
    fn a_match_from_right_to_left_marks_nothing_of_the_words_before_it() {
        let marks = |len: usize, glyphs: &[usize], breaks: &[usize], range: Range<usize>| {
            let of = lines(vec![line(len, glyphs, breaks)], TextAlign::Left);
            let ranges = std::slice::from_ref(&range);
            let in_view = |view: Range<f32>| {
                let [others, _] = of.marks(px(view.start)..px(view.end), ranges, None);
                others
            };
            // Each line has the same marks when it is all there is in view.
            let all = in_view(0.0..10_000.);
            let one = |n| in_view(1001. + 20. * n as f32..1019. + 20. * n as f32);
            assert_eq!((0..=breaks.len()).flat_map(one).collect::<Vec<_>>(), all);
            assert_eq!(of.begins(&range), all.first().copied(), "{range:?}");
            all.iter().map(at).collect::<Vec<_>>()
        };
        // `ab `, a word of three letters at 3, 5 and 7, a space at 9, a word at 10, 12 and 14, and ` c`.
        let words = [0, 1, 2, 14, 12, 10, 9, 7, 5, 3, 16, 17];
        // The first word is on the second line, and the last one on the first.
        assert_eq!(marks(18, &words, &[7], 3..9), [(100., 130., 1.)]);
        assert_eq!(marks(18, &words, &[7], 10..16), [(130., 160., 0.)]);
        assert_eq!(marks(18, &words, &[7], 2..3), [(120., 130., 0.)]);
        assert_eq!(marks(18, &words, &[7], 16..17), [(130., 140., 1.)]);
        // The next letter is two lines further on, and two lines back.
        assert_eq!(marks(18, &words, &[3, 7], 3..4), [(120., 130., 2.)]);
        assert_eq!(marks(18, &words, &[3, 7], 2..3), [(120., 130., 0.)]);
        assert_eq!(marks(18, &words, &[3, 7, 10], 14..16), [(100., 110., 1.)]);
        assert_eq!(marks(18, &words, &[3, 7, 10], 16..17), [(100., 110., 3.)]);
        // `ab` before two letters in a text from right to left: the last line is its beginning.
        assert_eq!(marks(6, &[4, 2, 0, 1], &[2, 3], 4..6), [(100., 110., 0.)]);
        assert_eq!(marks(6, &[4, 2, 0, 1], &[2, 3], 1..2), [(100., 110., 2.)]);
    }

    /// Nothing is worked out for the lines out of view, however many there are.
    #[test]
    fn only_the_lines_in_view_are_marked() {
        // Lines of ten letters, each of them a match, broken after the fifth.
        let letters: Vec<usize> = (0..10).collect();
        let laid = (0..1000).map(|_| line(10, &letters, &[5])).collect();
        let of = lines(laid, TextAlign::Left);
        let ranges: Vec<Range<usize>> = (0..11_000).map(|n| n..n + 1).collect();
        let count = |view: Range<f32>| {
            let view = px(view.start)..px(view.end);
            of.marks(view, &ranges, Some(1)).map(|marks| marks.len())
        };
        assert_eq!(count(0.0..1000.), [0, 0], "above it");
        assert_eq!(count(50_000.0..60_000.), [0, 0], "below it");
        // The current one splits the first of three lines, of which two are in view in part.
        assert_eq!(count(1010.0..1050.), [4, 1]);
        assert_eq!(count(9_000.0..9_100.), [5, 0]);
    }

    /// A line is known by the byte it begins with, wherever that is seen on it, and by each other one on it.
    #[test]
    fn a_line_is_found_by_its_height_and_by_a_letter_on_it() {
        let letters: Vec<usize> = (0..10).collect();
        let laid = (0..1000).map(|_| line(10, &letters, &[5])).collect();
        let of = lines(laid, TextAlign::Left);
        // The first line that begins at a height or below.
        let below = |y: f32| of.first_below(px(y)).map(|(byte, y)| (byte, f32::from(y)));
        assert_eq!(below(1000.), Some((0, 1000.)));
        assert_eq!(below(1001.), Some((5, 1020.)));
        assert_eq!(below(1040.), Some((11, 1040.)));
        assert_eq!(below(40_980.), Some((999 * 11 + 5, 40_980.)));
        assert_eq!(below(40_981.), None);
        // The same from the top of the text on, and back.
        let whole = |n: i64| Lu::whole_px(20 * n);
        let whole_line = |n: i64| Some(whole(n)..whole(n + 1));
        assert_eq!(of.first_from(whole(1)), Some((5, whole(1))));
        for (byte, line) in [
            (0, 0),
            (4, 0),
            (5, 1),
            (9, 1),
            (11, 2),
            (999 * 11 + 7, 1999),
        ] {
            assert_eq!(of.line_with(byte), whole_line(line), "{byte}");
        }
        assert_eq!(of.line_with(11_000), None);
        // An empty line, and lines that are read from right to left: the first letter is on the last of them.
        let turned = line(8, &[6, 4, 2, 0], &[2]);
        let of = lines(vec![line(0, &[], &[]), turned], TextAlign::Left);
        for (byte, line) in [(0, 0), (1, 2), (3, 2), (5, 1), (7, 1)] {
            assert_eq!(of.line_with(byte), whole_line(line), "{byte}");
        }
        for n in 0..3 {
            let (byte, y) = of.first_from(whole(n)).unwrap();
            assert_eq!((of.line_with(byte), y), (whole_line(n), whole(n)));
        }
    }
}
