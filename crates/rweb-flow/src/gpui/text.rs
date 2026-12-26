//! [`TextView`]: one text outside a document ([`crate::text`]) as a GPUI element.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Element, ElementId, FontStyle,
    GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Rgba, Style, Window,
    point, px, size,
};

use super::{GpuiPainter, GpuiShaper, lu, to_px};
use crate::text::{StyledText, TextFlow, TextLayout};
use crate::theme::{Color, Theme};
use crate::units::Lu;

/// Lays out the texts of a page ([`TextFlow`] over a window's text system). Cheap to clone:
/// every clone is the same one, and each [`TextView`] of the page has one.
#[derive(Clone)]
pub struct TextViews(Rc<RefCell<TextFlow<GpuiShaper>>>);

impl TextViews {
    /// Over `window`'s text system.
    pub fn new(window: &Window) -> Self {
        Self(Rc::new(RefCell::new(TextFlow::new(GpuiShaper::new(
            window,
        )))))
    }
}

/// A heading's size at each level, relative to the text around it: the sizes of the web's.
pub const HEADING_SCALE: [f32; 6] = [2.0, 1.5, 1.17, 1.0, 0.83, 0.67];
/// The size of code, relative to the text around it.
const CODE_SCALE: f32 = 0.875;

/// What an element laid over a part of a text is, given which of the part's rectangles it
/// covers (0 for the first: a part on two lines has two) and that rectangle's size.
type Over = Box<dyn Fn(usize, gpui_kit::Size<Pixels>) -> AnyElement>;

/// What is told how the text is laid out, and the id its box has in the window's layout.
type OnLaid = Box<dyn Fn(&LaidText, LayoutId)>;

/// What is told how the text is laid out, and where its box is in the window.
type OnPlaced = Box<dyn Fn(&LaidText, Bounds<Pixels>)>;

/// The text of a [`TextView`] as a frame lays it out. Nothing is worked out before it is asked for. Cheap to
/// clone: every clone is the same one.
#[derive(Clone)]
pub struct LaidText {
    views: TextViews,
    text: Rc<StyledText>,
    theme: Rc<Theme>,
}

impl LaidText {
    /// Where its lines are in a box `width` wide.
    pub fn in_width(&self, width: Pixels) -> TextLayout {
        let mut flow = self.views.0.borrow_mut();
        flow.layout(&self.text, &self.theme, Some(lu(width)))
    }
}

/// A paragraph or heading as one element: its text takes the font, size, line height and
/// colour of the element around it, wraps to its width as one flow, and is as high as its
/// lines. An element may be laid over a run (a link's, say), wherever the run's text lands, and
/// parts of the text may be marked, as a document marks what was found in it.
/// The element has no role of its own for assistive technology: the one around it says what it
/// is.
pub struct TextView {
    views: TextViews,
    text: Rc<StyledText>,
    heading: Option<u8>,
    sized: bool,
    over: Vec<(usize, Over)>,
    marks: Vec<Range<u32>>,
    current: Option<usize>,
    on_laid: Option<OnLaid>,
    on_placed: Option<OnPlaced>,
}

impl TextView {
    /// A paragraph, or a heading of level `heading` (1 to 6), of `runs`: each its text and its
    /// [`style`](crate::flat::style) flags.
    pub fn new<'a>(
        views: &TextViews,
        heading: Option<u8>,
        runs: impl IntoIterator<Item = (&'a str, u8)>,
    ) -> Self {
        Self {
            views: views.clone(),
            text: Rc::new(StyledText::new(heading, runs)),
            heading,
            sized: false,
            over: Vec::new(),
            marks: Vec::new(),
            current: None,
            on_laid: None,
            on_placed: None,
        }
    }

    /// A heading at the size of the text around it, not at its level's.
    #[must_use]
    pub fn sized(mut self, sized: bool) -> Self {
        self.sized = sized;
        self
    }

    /// Lays `over` over run `run`'s text: painted under it, and before what is behind the text
    /// for the pointer.
    #[must_use]
    pub fn over(
        mut self,
        run: usize,
        over: impl Fn(usize, gpui_kit::Size<Pixels>) -> AnyElement + 'static,
    ) -> Self {
        self.over.push((run, Box::new(over)));
        self
    }

    /// Marks `ranges` (bytes of the whole text, its runs joined) in the colours of a document's find
    /// matches, the one at `current` as the current match. They begin in the order they are in, and end in
    /// it too: they may overlap, but none lies within another. They are painted behind the text, over the
    /// background of code in it and over what [`TextView::over`] lays, and move nothing. A range that goes
    /// past the text's end marks nothing.
    #[must_use]
    pub fn marks(
        mut self,
        ranges: impl IntoIterator<Item = Range<u32>>,
        current: Option<usize>,
    ) -> Self {
        self.marks = ranges.into_iter().collect();
        self.current = current;
        self
    }

    /// Tells `on_laid` of the text while a frame asks for its layout, before anything of that is worked out:
    /// how it is laid out, and by which id the window's layout says where its box is. So who decides how far
    /// something is scrolled, once all of it is laid out, can go by a line of a text in it.
    #[must_use]
    pub fn on_laid(mut self, on_laid: impl Fn(&LaidText, LayoutId) + 'static) -> Self {
        self.on_laid = Some(Box::new(on_laid));
        self
    }

    /// Tells `on_placed` where the text is, with each frame before anything is painted: how it is laid
    /// out, and where its box is in the window. So who scrolls to a part of it knows where that is.
    #[must_use]
    pub fn on_placed(mut self, on_placed: impl Fn(&LaidText, Bounds<Pixels>) + 'static) -> Self {
        self.on_placed = Some(Box::new(on_placed));
        self
    }

    fn laid(&self, theme: &Rc<Theme>) -> LaidText {
        LaidText {
            views: self.views.clone(),
            text: self.text.clone(),
            theme: theme.clone(),
        }
    }

    /// The theme its text is laid out with: a document's, at the size and in the font and
    /// colour of the text around it. The tab stops and the lines under links are at that size too.
    fn theme(&self, window: &Window) -> Theme {
        let s = window.text_style();
        let rem = window.rem_size();
        let around = f32::from(s.font_size.to_pixels(rem));
        let of_document = Theme::default();
        let mut theme = of_document.scaled(Lu::px(around).0, of_document.body_size.0);
        let level = self.heading.map(|l| usize::from(l.clamp(1, 6)) - 1);
        let scale = match level {
            Some(l) if !self.sized => HEADING_SCALE[l],
            _ => 1.0,
        };
        theme.body_font.family = s.font_family.to_string();
        theme.body_font.weight = s.font_weight.0.clamp(100.0, 900.0) as u16;
        theme.body_font.italic = s.font_style != FontStyle::Normal;
        theme.code_size = Lu::px(around * CODE_SCALE);
        theme.heading_sizes = [Lu::px(around * scale); 6];
        // As a share of the text's size it is a whole number of pixels, as that of the toolkit's own texts
        // beside it is. As a length it is not rounded so: an embedder can have it go with the size.
        let line = f32::from(match s.line_height {
            DefiniteLength::Absolute(line) => line.to_pixels(rem),
            DefiniteLength::Fraction(_) => s.line_height_in_pixels(rem),
        });
        theme.line_height_percent =
            (line * 100.0 / around.max(1.0)).round().clamp(1.0, 1000.0) as u16;
        theme.colors.text = color(s.color);
        theme.colors.code = theme.colors.text;
        theme
    }
}

fn color(c: Hsla) -> Color {
    let c = Rgba::from(c);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::rgba(byte(c.r), byte(c.g), byte(c.b), byte(c.a))
}

impl IntoElement for TextView {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for TextView {
    type RequestLayoutState = Rc<Theme>;
    type PrepaintState = Vec<AnyElement>;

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
        _cx: &mut App,
    ) -> (LayoutId, Rc<Theme>) {
        let theme = Rc::new(self.theme(window));
        let (views, text, used) = (self.views.clone(), self.text.clone(), theme.clone());
        let id = window.request_measured_layout(Style::default(), move |known, available, _, _| {
            let mut flow = views.0.borrow_mut();
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MaxContent => None,
                AvailableSpace::MinContent => {
                    Some(to_px(flow.layout(&text, &used, None).min_width().ceil_px()))
                }
            });
            let l = flow.layout(&text, &used, width.map(lu));
            // Whole pixels, as lines are broken at them: laid out again at this width, the
            // lines are the same.
            size(
                known.width.unwrap_or(to_px(l.width().ceil_px())),
                to_px(l.height()),
            )
        });
        if let Some(on_laid) = &self.on_laid {
            on_laid(&self.laid(&theme), id);
        }
        (id, theme)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        theme: &mut Rc<Theme>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let laid = self.laid(theme);
        if let Some(on_placed) = &self.on_placed {
            on_placed(&laid, bounds);
        }
        if self.over.is_empty() {
            return Vec::new();
        }
        let l = laid.in_width(bounds.size.width);
        let mut out = Vec::new();
        for (run, over) in &self.over {
            for (i, r) in l.rects(self.text.run(*run)).into_iter().enumerate() {
                let s = size(to_px(r.w), to_px(r.h));
                let mut el = over(i, s);
                el.prepaint_as_root(
                    bounds.origin + point(to_px(r.x), to_px(r.y)),
                    s.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                out.push(el);
            }
        }
        out
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        theme: &mut Rc<Theme>,
        over: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for el in over {
            el.paint(window, cx);
        }
        let width = lu(bounds.size.width.max(px(1.)));
        let l = self
            .views
            .0
            .borrow_mut()
            .layout(&self.text, theme, Some(width));
        // What is out of view is not worked out, however long the text is.
        let seen = window.content_mask().bounds;
        let view = lu(seen.top() - bounds.top())..lu(seen.bottom() - bounds.top());
        let mut painter = GpuiPainter {
            window,
            origin: bounds.origin,
            images: &HashMap::new(),
        };
        l.paint(&self.marks, self.current, &theme.colors, view, &mut painter);
    }
}
