//! The GPUI element (feature `gpui`): [`DocumentFlow`], an entity that shows a
//! [`Document`] with a [`Flow`] over GPUI's text system.
//!
//! All retained state is in the entity: the flow (document, layouts, scroll anchor, selection,
//! find), the pointer's drag state ([`DragState`]) and the images the embedder supplied. The
//! element it renders is stateless: each frame it sizes the flow to its bounds, lays out what is
//! visible, paints, and registers the input handlers that call back into the entity.
//!
//! Embedders:
//!
//! - call [`init`] once to bind the keys (scrolling, copy, select all, find next/previous);
//! - give it documents with [`DocumentFlow::set_document`] (unchanged blocks keep their
//!   layout), and with [`DocumentFlow::append`] the blocks of one that is still arriving;
//! - drive find with [`DocumentFlow::find`] and the `FindNext` / `FindPrevious` / `ClearFind`
//!   actions, and read [`DocumentFlowEvent::FindUpdated`]; or, for a find that goes through more
//!   than this document, with [`DocumentFlow::mark_find`], [`DocumentFlow::find_from_here`] and
//!   [`DocumentFlow::find_to`], which answer their caller and send no event;
//! - handle [`DocumentFlowEvent::LinkClicked`]: the view never navigates by itself;
//! - handle [`DocumentFlowEvent::MenuAsked`]: the view draws no menu by itself;
//! - read [`DocumentFlowEvent::LinkHovered`] and [`DocumentFlow::visible_links`] to learn
//!   which links the reader may follow next;
//! - fetch the images of [`DocumentFlow::image_sources`] themselves and hand the pixels over
//!   with [`DocumentFlow::set_images`] (or one at a time, [`DocumentFlow::set_image`]).
//!
//! Dragging a selection past the top or bottom edge scrolls by
//! [`autoscroll_delta`] once per frame while the pointer
//! stays there; each frame requests the next, so the speed is per frame, not per timer.
//!
//! [`TextView`] shows one paragraph or heading outside a document (an interactive page's).

mod text;

pub use text::{HEADING_SCALE, TextView, TextViews};

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::accesskit;
use gpui_kit::{
    A11ySubtreeBuilder, Action, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle,
    DispatchPhase, Element, ElementId, EventEmitter, FocusHandle, Focusable, Font, FontId,
    FontStyle, FontWeight, GlobalElementId, GlyphId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding,
    KeyBindingContextPredicate, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, RenderImage, Rgba, ScrollEvent, Style,
    Styled as _, TextRun, Window, WindowTextSystem, actions, div, fill, point, px, size,
};
use rweb::doc::{DocBlock, Document};

use crate::fenwick::ScrollAlign;
use crate::find::FindOptions;
use crate::flow::{DocumentUpdate, FindSummary, Flow, Painter};
use crate::paragraph::Glyph;
use crate::selection::{AutoscrollParams, Granularity, autoscroll_delta};
use crate::shaper::{Direction, FontKey, FontMetrics, ShapedGlyph, Shaper, TextStyle};
use crate::theme::{Color, FontSpec, Theme};
use crate::units::{Lu, Rect};

// --- The shaper ------------------------------------------------------------------------------

/// A [`Shaper`] over a window's text system: GPUI shapes (with its font fallback), and the
/// glyph and font ids are the ones it paints. Glyph positions are rounded to 1/64 px.
pub struct GpuiShaper {
    text: Rc<WindowTextSystem>,
    fonts: Vec<(Font, FontId)>,
    keys: HashMap<FontSpec, FontKey>,
}

impl GpuiShaper {
    /// A shaper over `window`'s text system.
    pub fn new(window: &Window) -> Self {
        Self::from_text_system(window.text_system().clone())
    }

    /// A shaper over a text system outside a window (benches, offscreen layout). GPUI's own
    /// line cache in it only drops old lines when a window finishes a frame, so a long-lived
    /// shaper should be the window's.
    pub fn from_text_system(text: Rc<WindowTextSystem>) -> Self {
        Self {
            text,
            fonts: Vec::new(),
            keys: HashMap::new(),
        }
    }
}

impl core::fmt::Debug for GpuiShaper {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GpuiShaper")
            .field("fonts", &self.fonts.len())
            .finish_non_exhaustive()
    }
}

fn gpui_font(spec: &FontSpec) -> Font {
    let mut f = gpui_kit::font(spec.family.clone());
    f.weight = FontWeight(f32::from(spec.weight));
    f.style = if spec.italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    };
    f
}

fn to_px(l: Lu) -> Pixels {
    px(l.to_px())
}

fn lu(p: Pixels) -> Lu {
    Lu::px(f32::from(p))
}

impl Shaper for GpuiShaper {
    fn name(&self) -> &'static str {
        "gpui"
    }

    fn resolve_font(&mut self, spec: &FontSpec) -> FontKey {
        if let Some(k) = self.keys.get(spec) {
            return *k;
        }
        let font = gpui_font(spec);
        let id = self.text.resolve_font(&font);
        let key = FontKey(self.fonts.len() as u32);
        self.fonts.push((font, id));
        self.keys.insert(spec.clone(), key);
        key
    }

    fn metrics(&mut self, font: FontKey, size: Lu) -> FontMetrics {
        let Some((_, id)) = self.fonts.get(font.0 as usize) else {
            return FontMetrics {
                ascent: size.scale(4, 5),
                descent: size.scale(1, 5),
                line_gap: Lu::ZERO,
            };
        };
        let ascent = lu(self.text.ascent(*id, to_px(size)));
        let descent = lu(self.text.descent(*id, to_px(size)));
        FontMetrics {
            ascent: ascent.max(Lu::ZERO),
            descent: if descent < Lu::ZERO {
                -descent
            } else {
                descent
            },
            line_gap: Lu::ZERO,
        }
    }

    fn shape_run(
        &mut self,
        text: &str,
        style: TextStyle,
        _direction: Direction,
        out: &mut Vec<ShapedGlyph>,
    ) {
        let Some((font, _)) = self.fonts.get(style.font.0 as usize) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        // GPUI shapes a line at a time and resolves direction itself; the text never holds a
        // line break here (the paragraph splits at them).
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = self.text.layout_line(text, to_px(style.size), &[run], None);
        let mut glyphs: Vec<(Pixels, Pixels, u32, usize, u32, bool)> = Vec::new();
        for r in &layout.runs {
            for g in &r.glyphs {
                glyphs.push((
                    g.position.x,
                    g.position.y,
                    r.font_id.0 as u32,
                    g.index,
                    g.id.0,
                    g.is_emoji,
                ));
            }
        }
        glyphs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
        for (i, &(x, y, font, index, id, emoji)) in glyphs.iter().enumerate() {
            let next = glyphs.get(i + 1).map_or(layout.width, |g| g.0);
            out.push(ShapedGlyph {
                id,
                font,
                cluster: index as u32,
                advance: lu(next) - lu(x),
                x_offset: Lu::ZERO,
                y_offset: -lu(y),
                emoji,
            });
        }
    }
}

// --- The entity --------------------------------------------------------------------------------

actions!(
    document_flow,
    [
        /// Scrolls up one line.
        ScrollLineUp,
        /// Scrolls down one line.
        ScrollLineDown,
        /// Scrolls up one page.
        ScrollPageUp,
        /// Scrolls down one page.
        ScrollPageDown,
        /// Scrolls to the top.
        ScrollToTop,
        /// Scrolls to the bottom.
        ScrollToBottom,
        /// Copies the selection as plain text.
        Copy,
        /// Copies the selection as Markdown.
        CopyMarkdown,
        /// Selects the whole document.
        SelectAll,
        /// Clears the selection. Without one it goes on to what is around the view.
        ClearSelection,
        /// Goes to the next find match.
        FindNext,
        /// Goes to the previous find match.
        FindPrevious,
        /// Clears the find query.
        ClearFind,
        /// Asks for the menu of what the keyboard is at.
        AskMenu,
    ]
);

/// The key context [`DocumentFlow`] sets.
pub const KEY_CONTEXT: &str = "DocumentFlow";

/// Binds the view's keys in its key context. `secondary` is the command key on macOS and
/// control elsewhere.
pub fn init(cx: &mut App) {
    let bindings: [(&str, Box<dyn Action>); 19] = [
        ("up", Box::new(ScrollLineUp)),
        ("down", Box::new(ScrollLineDown)),
        ("pageup", Box::new(ScrollPageUp)),
        ("pagedown", Box::new(ScrollPageDown)),
        ("space", Box::new(ScrollPageDown)),
        ("shift-space", Box::new(ScrollPageUp)),
        ("home", Box::new(ScrollToTop)),
        ("end", Box::new(ScrollToBottom)),
        ("secondary-up", Box::new(ScrollToTop)),
        ("secondary-down", Box::new(ScrollToBottom)),
        ("secondary-c", Box::new(Copy)),
        ("secondary-shift-c", Box::new(CopyMarkdown)),
        ("secondary-a", Box::new(SelectAll)),
        ("escape", Box::new(ClearSelection)),
        ("secondary-g", Box::new(FindNext)),
        ("enter", Box::new(FindNext)),
        ("secondary-shift-g", Box::new(FindPrevious)),
        ("shift-enter", Box::new(FindPrevious)),
        ("shift-f10", Box::new(AskMenu)),
    ];
    let context = KeyBindingContextPredicate::parse(KEY_CONTEXT)
        .ok()
        .map(Rc::new);
    let bindings: Vec<KeyBinding> = bindings
        .into_iter()
        .filter_map(|(keys, action)| {
            // `secondary` resolves against the host OS, so these use `load`.
            KeyBinding::load(keys, action, context.clone(), false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
}

/// What the view tells its embedder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentFlowEvent {
    /// A link was clicked (pressed and released without dragging). The view does not
    /// navigate.
    LinkClicked {
        /// The link's target, as written in the document.
        href: String,
        /// The user wants it beside this page and not in its place: it was clicked with the middle
        /// button, or with the secondary key held (command on macOS, control elsewhere).
        split: bool,
    },
    /// The pointer came to rest on a link (`Some`), or left the links (`None`): sent when it
    /// changes, while no button is held.
    LinkHovered {
        /// The link's target, as written in the document.
        href: Option<String>,
    },
    /// The user asked for a menu: with the right button, or with a key while the view has the focus.
    /// The view draws none, and what is selected stays as it is.
    MenuAsked {
        /// Where it is to open, in the window: at the pointer; for the key, below the line the
        /// selection was extended to, or at the top of the text in view without a selection.
        position: Point<Pixels>,
        /// The link under the pointer, as written in the document.
        link: Option<String>,
    },
    /// The selection changed.
    SelectionChanged,
    /// The find results or the current match changed.
    FindUpdated(FindSummary),
}

/// The pointer's state.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DragState {
    /// No button held.
    #[default]
    Idle,
    /// Pressed on a link: a release here is a click, a drag starts a selection.
    PressedLink {
        /// The link.
        href: String,
        /// Where it was pressed (view coordinates).
        origin: Point<Pixels>,
    },
    /// Pressed on a link with the middle button: a release on that link is a click, and one
    /// elsewhere is nothing. It selects nothing.
    PressedMiddle {
        /// The link.
        href: String,
    },
    /// Selecting: the pointer's last position (view coordinates), which also drives
    /// autoscroll when it is near or past an edge.
    Selecting {
        /// Where the pointer is.
        pointer: Point<Pixels>,
    },
}

/// The document view. See the module documentation.
pub struct DocumentFlow {
    flow: Flow<GpuiShaper>,
    focus: FocusHandle,
    drag: DragState,
    /// The link under the pointer, as last sent in [`DocumentFlowEvent::LinkHovered`].
    hovered: Option<String>,
    images: HashMap<String, Arc<RenderImage>>,
    /// The sources of the document's images, each once, in its order.
    sources: Vec<String>,
    autoscroll: AutoscrollParams,
    /// Where in the window the view was last drawn.
    origin: Point<Pixels>,
}

impl EventEmitter<DocumentFlowEvent> for DocumentFlow {}

impl Focusable for DocumentFlow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// How far the pointer may move before a press on a link becomes a drag.
const DRAG_SLOP: f32 = 4.0;

impl DocumentFlow {
    /// An empty view with the default theme, shaping with `window`'s text system.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_theme(Theme::default(), window, cx)
    }

    /// An empty view with `theme`.
    pub fn with_theme(theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            flow: Flow::new(GpuiShaper::new(window), theme),
            focus: cx.focus_handle(),
            drag: DragState::Idle,
            hovered: None,
            images: HashMap::new(),
            sources: Vec::new(),
            autoscroll: AutoscrollParams::default(),
            origin: Point::default(),
        }
    }

    /// The flow (layout, selection and find state).
    pub fn flow(&self) -> &Flow<GpuiShaper> {
        &self.flow
    }

    /// The flow, mutably; call `cx.notify()` after changing what is shown.
    pub fn flow_mut(&mut self) -> &mut Flow<GpuiShaper> {
        &mut self.flow
    }

    /// The pointer's state.
    pub fn drag_state(&self) -> &DragState {
        &self.drag
    }

    /// Changes the theme.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.flow.set_theme(theme);
        cx.notify();
    }

    /// Shows `doc`; unchanged blocks keep their layout. A no-op for the same document.
    pub fn set_document(&mut self, doc: Document, cx: &mut Context<Self>) -> DocumentUpdate {
        let had_selection = self.flow.selection().range().is_some();
        let update = self.flow.set_document(doc);
        if update.replaced.is_empty() && update.inserted == 0 {
            return update;
        }
        self.drag = DragState::Idle;
        self.sources = self.flow.index().image_sources();
        if had_selection && self.flow.selection().range().is_none() {
            cx.emit(DocumentFlowEvent::SelectionChanged);
        }
        if self.flow.finder().query().is_some() {
            cx.emit(DocumentFlowEvent::FindUpdated(self.flow.find_summary()));
        }
        cx.notify();
        update
    }

    /// Shows `blocks` after the ones there are, for a document that is still arriving: what the
    /// user has scrolled to, selected and found stays, a selection being dragged included
    /// ([`Flow::append`]).
    pub fn append(&mut self, blocks: Vec<DocBlock>, cx: &mut Context<Self>) {
        if blocks.is_empty() {
            return;
        }
        let from = self.flow.block_count();
        self.flow.append(blocks);
        self.flow.index().add_image_sources(from, &mut self.sources);
        if self.flow.finder().query().is_some() {
            cx.emit(DocumentFlowEvent::FindUpdated(self.flow.find_summary()));
        }
        cx.notify();
    }

    /// The document shown.
    pub fn document(&self) -> &Document {
        self.flow.document()
    }

    /// Supplies the pixels of the image at `src` (painted at their size in logical pixels,
    /// scaled down to the column).
    pub fn set_image(&mut self, src: &str, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        let s = image.size(0);
        self.flow.set_image_size(
            src,
            Lu::whole_px(i64::from(s.width.0)),
            Lu::whole_px(i64::from(s.height.0)),
        );
        self.images.insert(src.to_owned(), image);
        cx.notify();
    }

    /// Where the document's images are, each once, in its order (for an embedder that loads
    /// them).
    pub fn image_sources(&self) -> &[String] {
        &self.sources
    }

    /// Whether the pixels of image `src` are here.
    pub fn has_image(&self, src: &str) -> bool {
        self.images.contains_key(src)
    }

    /// The pixels the embedder has now, by source: each new one is supplied as
    /// [`DocumentFlow::set_image`] supplies it, and the pixels of any other are let go (its
    /// image is a placeholder again, of the size it had).
    pub fn set_images<'a>(
        &mut self,
        images: impl IntoIterator<Item = (&'a str, &'a Arc<RenderImage>)>,
        cx: &mut Context<Self>,
    ) {
        let mut before = std::mem::take(&mut self.images);
        for (src, image) in images {
            match before.remove(src) {
                Some(had) if had == *image => {
                    self.images.insert(src.to_owned(), had);
                }
                _ => self.set_image(src, image.clone(), cx),
            }
        }
        if !before.is_empty() {
            cx.notify();
        }
    }

    /// Searches for `query` and goes to the first match from where the reader is ([`Flow::find`]).
    pub fn find(
        &mut self,
        query: &str,
        options: FindOptions,
        cx: &mut Context<Self>,
    ) -> FindSummary {
        let s = self.flow.find(query, options);
        cx.emit(DocumentFlowEvent::FindUpdated(s));
        cx.notify();
        s
    }

    /// Goes to the next match ([`Flow::find_next`]).
    pub fn find_next(&mut self, cx: &mut Context<Self>) -> FindSummary {
        let s = self.flow.find_next();
        cx.emit(DocumentFlowEvent::FindUpdated(s));
        cx.notify();
        s
    }

    /// Goes to the previous match ([`Flow::find_previous`]).
    pub fn find_previous(&mut self, cx: &mut Context<Self>) -> FindSummary {
        let s = self.flow.find_previous();
        cx.emit(DocumentFlowEvent::FindUpdated(s));
        cx.notify();
        s
    }

    /// Marks the matches of `query` and nothing more ([`Flow::mark_find`]): the reader stays where
    /// they are. No event is sent.
    pub fn mark_find(
        &mut self,
        query: &str,
        options: FindOptions,
        cx: &mut Context<Self>,
    ) -> FindSummary {
        self.find_unsent(cx, |flow| flow.mark_find(query, options))
    }

    /// Goes to the first match from where the reader is ([`Flow::find_from_here`]). No event is sent.
    pub fn find_from_here(&mut self, cx: &mut Context<Self>) -> FindSummary {
        self.find_unsent(cx, Flow::find_from_here)
    }

    /// Goes to match `to`; with `None` no match is the current one ([`Flow::find_to`]). No event is
    /// sent.
    pub fn find_to(&mut self, to: Option<usize>, cx: &mut Context<Self>) -> FindSummary {
        self.find_unsent(cx, |flow| flow.find_to(to))
    }

    /// Lets `find` move the find of a caller that knows what came of it, so no event is sent.
    /// Notifies when it changed the matches, the current one or the place.
    fn find_unsent(
        &mut self,
        cx: &mut Context<Self>,
        find: impl FnOnce(&mut Flow<GpuiShaper>) -> FindSummary,
    ) -> FindSummary {
        let shown = |flow: &Flow<GpuiShaper>| {
            let finder = flow.finder();
            (finder.generation(), finder.current(), flow.anchor())
        };
        let before = shown(&self.flow);
        let summary = find(&mut self.flow);
        if shown(&self.flow) != before {
            cx.notify();
        }
        summary
    }

    /// Clears the query.
    pub fn clear_find(&mut self, cx: &mut Context<Self>) {
        self.flow.clear_find();
        cx.emit(DocumentFlowEvent::FindUpdated(FindSummary::default()));
        cx.notify();
    }

    /// The selection as plain text.
    pub fn selected_text(&self) -> String {
        self.flow.selected_text()
    }

    /// The words selected: the same without the descriptions of images
    /// ([`Flow::selected_passage`]).
    pub fn selected_passage(&self) -> String {
        self.flow.selected_passage()
    }

    /// Puts the selection on the clipboard as plain text (nothing when nothing is selected).
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.flow.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Puts the selection on the clipboard as Markdown.
    pub fn copy_markdown(&mut self, cx: &mut Context<Self>) {
        let text = self.flow.selected_markdown();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Selects everything.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.flow.select_all();
        cx.emit(DocumentFlowEvent::SelectionChanged);
        cx.notify();
    }

    /// Scrolls by `dy` (positive moves the content up).
    pub fn scroll_by(&mut self, dy: Lu, cx: &mut Context<Self>) {
        self.flow.scroll_by(dy);
        cx.notify();
    }

    fn page(&self) -> Lu {
        (self.flow.viewport_height() - self.flow.line_step() * 2).max(self.flow.line_step())
    }

    fn mouse_down(&mut self, local: Point<Pixels>, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(hit) = self.flow.hit_test(lu(local.x), lu(local.y)) else {
            return;
        };
        let granularity = Granularity::from_clicks(ev.click_count);
        if ev.modifiers.shift && self.flow.selection().range().is_some() {
            self.flow.extend_selection(hit.pos);
            self.drag = DragState::Selecting { pointer: local };
        } else if let (Some(href), Granularity::Character) = (hit.link, granularity) {
            self.drag = DragState::PressedLink {
                href,
                origin: local,
            };
            self.flow.clear_selection();
        } else {
            self.flow.begin_selection(hit.pos, granularity);
            self.drag = DragState::Selecting { pointer: local };
        }
        cx.emit(DocumentFlowEvent::SelectionChanged);
        cx.notify();
    }

    fn mouse_drag(&mut self, local: Point<Pixels>, cx: &mut Context<Self>) {
        match &self.drag {
            DragState::Idle | DragState::PressedMiddle { .. } => return,
            DragState::PressedLink { origin, .. } => {
                let d = local - *origin;
                if f32::from(d.x).abs() < DRAG_SLOP && f32::from(d.y).abs() < DRAG_SLOP {
                    return;
                }
                let origin = *origin;
                if let Some(hit) = self.flow.hit_test(lu(origin.x), lu(origin.y)) {
                    self.flow.begin_selection(hit.pos, Granularity::Character);
                }
            }
            DragState::Selecting { .. } => {}
        }
        self.drag = DragState::Selecting { pointer: local };
        if let Some(hit) = self.flow.hit_test(lu(local.x), lu(local.y)) {
            self.flow.extend_selection(hit.pos);
        }
        cx.emit(DocumentFlowEvent::SelectionChanged);
        cx.notify();
    }

    /// The link at `local`.
    fn link_at(&mut self, local: Point<Pixels>) -> Option<String> {
        self.flow.hit_test(lu(local.x), lu(local.y))?.link
    }

    /// The right button was pressed at `local`. While another one is at work it is nothing.
    fn right_down(&mut self, local: Point<Pixels>, cx: &mut Context<Self>) {
        if self.drag == DragState::Idle {
            let link = self.link_at(local);
            let position = self.origin + local;
            cx.emit(DocumentFlowEvent::MenuAsked { position, link });
        }
    }

    /// The user asked for a menu with the keyboard.
    fn ask_menu(&mut self, cx: &mut Context<Self>) {
        let focus = self.flow.selection().range().map(|r| r.focus);
        let line = focus.and_then(|at| self.flow.line_rect(at));
        // Below the line, or at the edge of the view it is beyond.
        let y = line.map_or(Lu::ZERO, |line| line.bottom() - self.flow.scroll_offset());
        let y = y.clamp(Lu::ZERO, self.flow.viewport_height());
        let x = self.flow.column_x() + line.map_or(Lu::ZERO, |line| line.x);
        let position = self.origin + point(to_px(x), to_px(y));
        cx.emit(DocumentFlowEvent::MenuAsked {
            position,
            link: None,
        });
    }

    /// The middle button was pressed at `local`. While the left one is at work it is nothing.
    fn middle_down(&mut self, local: Point<Pixels>, cx: &mut Context<Self>) {
        if matches!(self.drag, DragState::Idle | DragState::PressedMiddle { .. }) {
            let pressed = self.link_at(local);
            self.drag = pressed.map_or(DragState::Idle, |href| DragState::PressedMiddle { href });
            cx.notify();
        }
    }

    /// The middle button was released, at `local` if that is on the view.
    fn middle_up(&mut self, local: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let DragState::PressedMiddle { href } = &mut self.drag else {
            return;
        };
        let href = core::mem::take(href);
        self.drag = DragState::Idle;
        if local.and_then(|l| self.link_at(l)).as_ref() == Some(&href) {
            cx.emit(DocumentFlowEvent::LinkClicked { href, split: true });
        }
        cx.notify();
    }

    /// The pointer moved to `local` with no button held: tells the embedder when the link
    /// under it changes.
    fn mouse_hover(&mut self, local: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let href = local.and_then(|l| self.link_at(l));
        if href != self.hovered {
            self.hovered = href.clone();
            cx.emit(DocumentFlowEvent::LinkHovered { href });
        }
    }

    /// Ends what the pointer is doing, as if its button had been released where no release counts:
    /// the selection stays as it is, no link is followed, and nothing scrolls by itself any more.
    /// For an embedder that stops drawing the view while a button is held: the release is heard
    /// only while the view is drawn.
    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag != DragState::Idle {
            self.drag = DragState::Idle;
            cx.notify();
        }
    }

    /// The targets of the links in view, each once, in document order, at most `max`.
    pub fn visible_links(&self, max: usize) -> Vec<String> {
        self.flow.visible_links(max)
    }

    /// The left button was released, with the secondary key held if `split`.
    fn mouse_up(&mut self, split: bool, cx: &mut Context<Self>) {
        if let DragState::PressedLink { href, .. } = core::mem::take(&mut self.drag) {
            cx.emit(DocumentFlowEvent::LinkClicked { href, split });
        }
        cx.notify();
    }

    /// One frame of drag autoscroll; whether to keep requesting frames.
    fn autoscroll_tick(&mut self) -> bool {
        let DragState::Selecting { pointer } = self.drag else {
            return false;
        };
        let dy = autoscroll_delta(
            lu(pointer.y),
            self.flow.viewport_height(),
            1,
            self.autoscroll,
        );
        if dy == Lu::ZERO {
            return false;
        }
        let before = self.flow.scroll_offset();
        self.flow.scroll_by(dy);
        if let Some(hit) = self.flow.hit_test(lu(pointer.x), lu(pointer.y)) {
            self.flow.extend_selection(hit.pos);
        }
        self.flow.scroll_offset() != before
    }
}

impl Render for DocumentFlow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &ScrollLineUp, _, cx| {
                let s = this.flow.line_step();
                this.scroll_by(-s, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollLineDown, _, cx| {
                let s = this.flow.line_step();
                this.scroll_by(s, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollPageUp, _, cx| {
                let s = this.page();
                this.scroll_by(-s, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollPageDown, _, cx| {
                let s = this.page();
                this.scroll_by(s, cx);
            }))
            .on_action(cx.listener(|this, _: &ScrollToTop, _, cx| {
                this.flow.scroll_to(Lu::ZERO);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                let n = this.flow.block_count();
                if n > 0 {
                    let h = this.flow.virtualizer().tree().height(n - 1);
                    this.flow.reveal(n - 1, Lu::ZERO, h, ScrollAlign::Top);
                    let max = this.flow.virtualizer().max_scroll();
                    this.flow.scroll_to(max);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &CopyMarkdown, _, cx| this.copy_markdown(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| {
                if this.flow.selection().non_empty().is_none() {
                    // The key is for whoever is around the view.
                    cx.propagate();
                    return;
                }
                this.flow.clear_selection();
                cx.emit(DocumentFlowEvent::SelectionChanged);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| {
                this.find_next(cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| {
                this.find_previous(cx);
            }))
            .on_action(cx.listener(|this, _: &ClearFind, _, cx| this.clear_find(cx)))
            .on_action(cx.listener(|this, _: &AskMenu, _, cx| this.ask_menu(cx)))
            .child(FlowElement { view: cx.entity() })
    }
}

// --- The element -------------------------------------------------------------------------------

struct FlowElement {
    view: gpui_kit::Entity<DocumentFlow>,
}

impl IntoElement for FlowElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// What prepaint hands paint.
struct Prepainted {
    hitbox: Hitbox,
    a11y: Vec<(usize, String)>,
}

fn hsla(c: Color) -> Hsla {
    let [r, g, b, a] = c.bytes();
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    }
    .into()
}

struct GpuiPainter<'a> {
    window: &'a mut Window,
    origin: Point<Pixels>,
    images: &'a HashMap<String, Arc<RenderImage>>,
}

impl GpuiPainter<'_> {
    fn bounds(&self, r: Rect) -> Bounds<Pixels> {
        Bounds::new(
            self.origin + point(to_px(r.x), to_px(r.y)),
            size(to_px(r.w), to_px(r.h)),
        )
    }
}

impl Painter for GpuiPainter<'_> {
    fn quad(&mut self, rect: Rect, color: Color) {
        let b = self.bounds(rect);
        self.window.paint_quad(fill(b, hsla(color)));
    }

    fn glyph(&mut self, x: Lu, baseline: Lu, glyph: &Glyph, size: Lu, color: Color) {
        let origin = self.origin + point(to_px(x), to_px(baseline));
        let font = FontId(glyph.font as usize);
        let id = GlyphId(glyph.id);
        // A glyph that cannot be rasterized is skipped; the rest of the text still paints.
        let _ = if glyph.is_emoji() {
            self.window.paint_emoji(origin, font, id, to_px(size))
        } else {
            self.window
                .paint_glyph(origin, font, id, to_px(size), hsla(color))
        };
    }

    fn image(&mut self, rect: Rect, src: &str) {
        if let Some(img) = self.images.get(src) {
            let b = self.bounds(rect);
            let _ = self
                .window
                .paint_image(b, b, Default::default(), img.clone(), 0, false);
        }
    }
}

impl Element for FlowElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("document-flow".into()))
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
        let mut style = Style::default();
        style.size.width = gpui_kit::relative(1.).into();
        style.size.height = gpui_kit::relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let keep_scrolling = self.view.update(cx, |this, _| {
            this.origin = bounds.origin;
            this.flow
                .set_viewport(lu(bounds.size.width), lu(bounds.size.height));
            let more = this.autoscroll_tick();
            this.flow.prepare();
            more
        });
        if keep_scrolling {
            window.request_animation_frame();
        }
        let a11y = self
            .view
            .read(cx)
            .flow
            .visible_text()
            .into_iter()
            .map(|(b, t)| (b, t.to_owned()))
            .collect();
        Prepainted {
            hitbox: window.insert_hitbox(bounds, HitboxBehavior::Normal),
            a11y,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        pre: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = bounds.origin;
        // The pointer's cursor: a hand over links, an I-beam over the rest.
        let hovered_link = pre.hitbox.is_hovered(window).then(|| {
            let local = window.mouse_position() - origin;
            self.view.update(cx, |this, _| {
                this.flow
                    .hit_test(lu(local.x), lu(local.y))
                    .is_some_and(|h| h.link.is_some())
            })
        });
        match hovered_link {
            Some(true) => window.set_cursor_style(CursorStyle::PointingHand, &pre.hitbox),
            Some(false) => window.set_cursor_style(CursorStyle::IBeam, &pre.hitbox),
            None => {}
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let view = self.view.read(cx);
            window.paint_quad(fill(bounds, hsla(view.flow.theme().colors.background)));
            let mut painter = GpuiPainter {
                window,
                origin,
                images: &view.images,
            };
            view.flow.paint(&mut painter);
        });

        let view = self.view.clone();
        let hitbox = pre.hitbox.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            if ev.button == MouseButton::Middle {
                view.update(cx, |this, cx| this.middle_down(ev.position - origin, cx));
            }
            if ev.button == MouseButton::Right {
                view.update(cx, |this, cx| this.right_down(ev.position - origin, cx));
            }
            if ev.button != MouseButton::Left {
                return;
            }
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            window.capture_pointer(hitbox.id);
            view.update(cx, |this, cx| this.mouse_down(ev.position - origin, ev, cx));
            cx.stop_propagation();
        });
        let view = self.view.clone();
        let hitbox = pre.hitbox.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if ev.pressed_button.is_none() {
                let local = hitbox.is_hovered(window).then(|| ev.position - origin);
                view.update(cx, |this, cx| this.mouse_hover(local, cx));
                return;
            }
            if ev.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let dragging = !matches!(view.read(cx).drag, DragState::Idle);
            if dragging {
                // The entity notifies, so the next frame runs and, past an edge, autoscrolls.
                view.update(cx, |this, cx| this.mouse_drag(ev.position - origin, cx));
            }
        });
        let view = self.view.clone();
        let hitbox = pre.hitbox.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if ev.button == MouseButton::Middle {
                let local = hitbox.is_hovered(window).then(|| ev.position - origin);
                view.update(cx, |this, cx| this.middle_up(local, cx));
            }
            let idle = matches!(
                view.read(cx).drag,
                DragState::Idle | DragState::PressedMiddle { .. }
            );
            if ev.button == MouseButton::Left && !idle {
                window.release_pointer();
                let split = ev.modifiers.secondary(cx);
                view.update(cx, |this, cx| this.mouse_up(split, cx));
            }
        });
        let view = self.view.clone();
        let hitbox = pre.hitbox.clone();
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            view.update(cx, |this, cx| {
                let line = to_px(this.flow.line_step());
                let d = ev.delta.pixel_delta(line);
                this.scroll_by(-lu(d.y), cx);
            });
            cx.stop_propagation();
        });
    }

    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(accesskit::Role::Document)
    }

    fn a11y_synthetic_children(&mut self, pre: &mut Prepainted, builder: &mut A11ySubtreeBuilder) {
        // The visible blocks' text, one node per block, so screen readers can read what is
        // on screen.
        for (block, text) in &pre.a11y {
            if text.is_empty() {
                continue;
            }
            let id = builder.synthetic_node_id(block);
            let mut node = accesskit::Node::new(accesskit::Role::Paragraph);
            node.set_label(text.as_str());
            builder.push_child(id, node);
        }
    }
}
