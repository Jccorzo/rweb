//! The GPUI element (feature `gpui`): [`DocumentFlow`], an entity that shows a
//! [`Document`] with a [`Flow`] over GPUI's text system.
//!
//! All retained state is in the entity: the flow (document, layouts, scroll anchor, selection,
//! find, the link the keyboard is at), the pointer's drag state ([`DragState`]) and the images the
//! embedder supplied. The element it renders is stateless: each frame it sizes the flow to its
//! bounds, lays out what is visible, paints, and registers the input handlers that call back into
//! the entity.
//!
//! Embedders:
//!
//! - call [`init`] to bind the keys (scrolling, copy, select all, find next/previous, links);
//! - give it documents with [`DocumentFlow::set_document`] (unchanged blocks keep their
//!   layout), and with [`DocumentFlow::append`] the blocks of one that is still arriving;
//! - drive find with [`DocumentFlow::find`] and the `FindNext` / `FindPrevious` / `ClearFind`
//!   actions, and read [`DocumentFlowEvent::FindUpdated`]; or, for a find that goes through more
//!   than this document, with [`DocumentFlow::mark_find`], [`DocumentFlow::find_from_here`] and
//!   [`DocumentFlow::find_to`], which answer their caller and send no event;
//! - handle [`DocumentFlowEvent::LinkClicked`]: the view never navigates by itself, and when what it
//!   shows next is another page, call [`DocumentFlow::leave_link`];
//! - handle [`DocumentFlowEvent::MenuAsked`]: the view draws no menu by itself;
//! - read [`DocumentFlowEvent::LinkHovered`] and [`DocumentFlow::visible_links`] to learn
//!   which links the reader may follow next;
//! - fetch the images of [`DocumentFlow::image_sources`] themselves and hand the pixels over
//!   with [`DocumentFlow::set_images`] (or one at a time, [`DocumentFlow::set_image`]).
//!
//! # Links with the keyboard
//!
//! The view is a stop of Tab. A Tab that comes to it goes on to the first link in view, and with
//! shift to the last, or back to the link that had the ring while that is in view
//! ([`Flow::come_to_link`]). The next ones go from link to link ([`Flow::step_link`]), and Enter follows
//! the one with the ring, once each time it is pressed. A key that does nothing here goes on to
//! whatever else it means: Tab after the last link, and before the first with shift, to the next thing
//! in the window that takes the focus; Enter without a ring to the next find match, and without a query
//! past the view.
//!
//! # Assistive technology
//!
//! The view is a [`Document`](accesskit::Role::Document), called what its embedder calls it
//! ([`DocumentFlow::set_name`]), with the text of each block in view and, after that, the block's links in view. The one with the ring is its active descendant, and a click
//! on one by assistive technology follows it.
//!
//! # Selecting past the edges
//!
//! Dragging a selection past the top or bottom edge scrolls by
//! [`autoscroll_delta`] once per frame while the pointer
//! stays there; each frame requests the next, so the speed is per frame, not per timer.
//!
//! [`TextView`] shows one paragraph or heading outside a document (an interactive page's).

mod text;

pub use text::{HEADING_SCALE, LaidText, TextView, TextViews};

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::accesskit;
use gpui_kit::{
    A11ySubtreeBuilder, Action, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle,
    DispatchPhase, Element, ElementId, EventEmitter, FocusHandle, Focusable, Font, FontId,
    FontStyle, FontWeight, GlobalElementId, GlyphId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding,
    KeyBindingContextPredicate, KeystrokeEvent, LayoutId, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, RenderImage, Rgba,
    ScrollEvent, SharedString, StatefulInteractiveElement as _, Style, Styled as _, Subscription,
    TestSupportExt as _, TextRun, Window, WindowTextSystem, actions, div, fill, point, px, size,
};
use rweb::doc::{DocBlock, Document};

use crate::fenwick::{ScrollAlign, ScrollAnchor};
use crate::find::FindOptions;
use crate::flow::{DocumentUpdate, FindSummary, Flow, Painter};
use crate::links::DocLink;
use crate::paragraph::Glyph;
use crate::selection::{AutoscrollParams, DocPos, Granularity, SelectionRange, autoscroll_delta};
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
        /// Clears the selection, and the ring of the link the keyboard is at. Without either the key
        /// goes on to what is around the view.
        ClearSelection,
        /// Goes to the next find match. Without a query the key goes on.
        FindNext,
        /// Goes to the previous find match. Without a query the key goes on.
        FindPrevious,
        /// Clears the find query.
        ClearFind,
        /// Asks for the menu of what the keyboard is at.
        AskMenu,
        /// Goes to the next link. After the last one the key goes on.
        NextLink,
        /// Goes to the previous link. Before the first one the key goes on.
        PreviousLink,
        /// Follows the link the keyboard is at. Without one the key goes on.
        OpenLink,
        /// Follows it beside the page. Without one the key goes on.
        OpenLinkBeside,
    ]
);

/// The key context [`DocumentFlow`] sets.
pub const KEY_CONTEXT: &str = "DocumentFlow";

/// Binds the view's keys in its key context. `secondary` is the command key on macOS and
/// control elsewhere. Those that are bound already are not again: of two for Tab the second would
/// begin again with the first link where the first lets the key go on.
pub fn init(cx: &mut App) {
    let bindings: [(&str, Box<dyn Action>); 23] = [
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
        ("tab", Box::new(NextLink)),
        ("shift-tab", Box::new(PreviousLink)),
        // Of two for one key the later comes first, and the other when that lets the key go on.
        ("enter", Box::new(OpenLink)),
        ("secondary-enter", Box::new(OpenLinkBeside)),
    ];
    let context = KeyBindingContextPredicate::parse(KEY_CONTEXT)
        .ok()
        .map(Rc::new);
    let keymap = cx.key_bindings();
    let is_new = |new: &KeyBinding| {
        let keymap = keymap.borrow();
        let mut there = keymap.bindings_for_action(new.action());
        !there.any(|b| b.keystrokes() == new.keystrokes() && b.predicate() == new.predicate())
    };
    let bindings: Vec<KeyBinding> = bindings
        .into_iter()
        .filter_map(|(keys, action)| {
            // `secondary` resolves against the host OS, so these use `load`.
            KeyBinding::load(keys, action, context.clone(), false, None, cx).ok()
        })
        .filter(is_new)
        .collect();
    cx.bind_keys(bindings);
}

/// What the view tells its embedder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentFlowEvent {
    /// A link was clicked (pressed and released without dragging), or followed with the keyboard or by
    /// assistive technology. The view does not navigate.
    LinkClicked {
        /// The link's target, as written in the document.
        href: String,
        /// The user wants it beside this page and not in its place: it was clicked with the middle
        /// button, or with the secondary key held (command on macOS, control elsewhere), or Enter was
        /// pressed with that.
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
        /// Where it is to open, in the window: at the pointer; for the key, at the lower left corner of
        /// the link the keyboard is at, else below the line the selection was extended to, or at the
        /// top of the text in view without a selection.
        position: Point<Pixels>,
        /// The target of the link under the pointer, or for the key of the one the keyboard is at, as
        /// written in the document.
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
        /// The place in the text that was pressed: a drag selects from there, also when the text was laid
        /// out anew meanwhile.
        pos: DocPos,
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

/// A place the view is held to.
#[derive(Clone)]
struct ShownAt {
    place: ScrollAnchor,
    /// The theme the view had that place in.
    of: Theme,
    /// Where the view is for that.
    now: ScrollAnchor,
    /// By what it was found, where that was in another theme than its own.
    by: Option<FoundBy>,
}

/// How wide and high the view is, which document it shows, and how high that is.
type FoundBy = (Lu, Lu, u64, Lu);

/// The document view. See the module documentation.
pub struct DocumentFlow {
    flow: Flow<GpuiShaper>,
    focus: FocusHandle,
    /// What it is called to assistive technology.
    name: SharedString,
    drag: DragState,
    /// The link under the pointer, as last sent in [`DocumentFlowEvent::LinkHovered`].
    hovered: Option<String>,
    images: HashMap<String, Arc<RenderImage>>,
    /// The sources of the document's images, each once, in its order.
    sources: Vec<String>,
    autoscroll: AutoscrollParams,
    /// Where in the window the view was last drawn.
    origin: Point<Pixels>,
    /// The place the view was shown at last ([`DocumentFlow::show_at`]). It counts while the view is where that
    /// brought it ([`DocumentFlow::held`]).
    shown_at: Option<ShownAt>,
    /// A link was followed with a key that has not gone up since. While it is held it comes again and
    /// again, and not every system says so: it follows no other link until it is pressed anew.
    followed: bool,
    _subscriptions: [Subscription; 3],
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
        let focus = cx.focus_handle().tab_stop(true);
        let subscriptions = [
            cx.observe_keystrokes(Self::key_done),
            cx.on_focus(&focus, window, |this, _, _| this.flow.come_back()),
            // That the key goes up is told to what has the focus then.
            cx.on_blur(&focus, window, |this, _, _| this.followed = false),
        ];
        Self {
            flow: Flow::new(GpuiShaper::new(window), theme),
            focus,
            name: "Document".into(),
            drag: DragState::Idle,
            hovered: None,
            images: HashMap::new(),
            sources: Vec::new(),
            autoscroll: AutoscrollParams::default(),
            origin: Point::default(),
            shown_at: None,
            followed: false,
            _subscriptions: subscriptions,
        }
    }

    /// Has assistive technology call the view `name`, for "Document" says nothing of what is in it.
    pub fn set_name(&mut self, name: impl Into<SharedString>, cx: &mut Context<Self>) {
        let name = name.into();
        if self.name != name {
            self.name = name;
            cx.notify();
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

    /// Changes the theme, for other colours or another size of the text ([`Theme::scaled`]): the reader
    /// stays where they are, with all they do in the document ([`Flow::set_theme`]), and a view that is held to
    /// a place ([`DocumentFlow::show_at`]) goes on to that. The theme there is already asks for no frame, so an
    /// embedder may say with every one which it is to be.
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if theme != *self.flow.theme() {
            let is_held = self.held().is_some();
            self.flow.set_theme(theme);
            self.shown_at = self.shown_at.take().filter(|_| is_held);
            self.find_place(true);
            cx.notify();
        }
    }

    /// Shows `doc`; unchanged blocks keep their layout. A no-op for the same document.
    pub fn set_document(&mut self, doc: Document, cx: &mut Context<Self>) -> DocumentUpdate {
        let had_selection = self.flow.selection().range().is_some();
        let had = self.flow.block_count();
        let update = self.flow.set_document(doc);
        if update.replaced.is_empty() && update.inserted == 0 {
            return update;
        }
        if update.replaced == (0..had) {
            // It is another document, and the place was of the one before.
            self.shown_at = None;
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

    /// Where the link the keyboard is at leads, as written in the document, for an embedder that shows
    /// it. The view notifies when it goes to another.
    pub fn keyboard_link_target(&self) -> Option<&str> {
        self.flow.keyboard_link_target()
    }

    /// Takes the keyboard to the next link, or to the one before ([`Flow::step_link`]). `false` when
    /// there is none that way, and then it is at none.
    pub fn step_link(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let was = self.flow.keyboard_link().is_some();
        let found = self.flow.step_link(forward);
        if was || found {
            cx.notify();
        }
        found
    }

    /// The keyboard is at no link any more.
    pub fn leave_link(&mut self, cx: &mut Context<Self>) {
        if self.flow.leave_link() {
            cx.notify();
        }
    }

    /// Follows the link the keyboard is at, beside the page if `split`. It stays at that link, for the
    /// page may stay. The key goes on when there is none, and does nothing more while it is held.
    fn open_link(&mut self, split: bool, cx: &mut Context<Self>) {
        let Some(href) = self.flow.keyboard_link_target().map(str::to_owned) else {
            return cx.propagate();
        };
        if !self.followed {
            cx.emit(DocumentFlowEvent::LinkClicked { href, split });
        }
    }

    /// A key was pressed in a window, and what it does is done. One that followed a link here is down from
    /// now on. A Tab that brought the focus here goes on to a link ([`Flow::come_to_link`]); to one that
    /// went from link to link that does nothing, for its link is in view.
    fn key_done(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let action = event.action.as_ref();
        let Some(action) = action.filter(|_| self.focus.is_focused(window)) else {
            return;
        };
        let was = |other: &dyn Action| action.partial_eq(other);
        if was(&OpenLink) || was(&OpenLinkBeside) {
            self.followed = true;
        }
        let key = &event.keystroke;
        let shift = key.modifiers.shift;
        let only_shift = Modifiers {
            shift,
            ..Default::default()
        };
        if key.key == "tab" && key.modifiers == only_shift {
            self.flow.come_to_link(!shift);
            cx.notify();
        }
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

    /// Scrolls so that `anchor`, a place the view had before in the theme `of`, is at its top again. In another
    /// theme the reader is at the line they were at then ([`Flow::show_at`]).
    ///
    /// It may not be found at once. The view is not as wide yet as it was, so that the lines are others and
    /// the place is even past the end of its block. Or there is too little below it, in a document that is
    /// still arriving. So the view is held to that place: whenever something changed it is found again from
    /// `anchor`, as near as it can be, and not from where the frame before had it. That ends when the reader
    /// scrolls, when the embedder says so ([`DocumentFlow::stay`]), with another document, and, while the view
    /// is only near the place, when the reader goes to a link or a match or presses in the text: nothing moves
    /// away under their hand. A view at its top is held to nothing: it stays there by itself.
    pub fn show_at(&mut self, anchor: ScrollAnchor, of: Theme, cx: &mut Context<Self>) {
        self.shown_at = Some(ShownAt {
            place: anchor,
            of,
            now: anchor,
            by: None,
        });
        self.find_place(true);
        self.shown_at = (self.shown_at.take()).filter(|_| anchor != ScrollAnchor::default());
        cx.notify();
    }

    /// Where the reader is, for an embedder that keeps it, and the theme that is a place in: the place the view
    /// was shown at ([`DocumentFlow::show_at`]) for as long as it is held to that, however near it is, and
    /// else what is at the top of the view.
    pub fn place(&self) -> (ScrollAnchor, &Theme) {
        match self.held() {
            Some(shown) => (shown.place, &shown.of),
            None => (self.flow.anchor(), self.flow.theme()),
        }
    }

    /// Whether the view is held to a place, and is only near that yet.
    pub fn is_on_its_way(&self) -> bool {
        self.held().is_some_and(|shown| !self.is_there(shown))
    }

    /// The reader goes on from what is at the top of the view now, as if they had scrolled there: in another
    /// width that line stays at the top.
    pub fn stay(&mut self) {
        self.shown_at = None;
    }

    /// The place the view is held to.
    fn held(&self) -> Option<&ShownAt> {
        let shown = self.shown_at.as_ref()?;
        let is_in_use = self.drag != DragState::Idle
            || self.flow.keyboard_link().is_some()
            || self.flow.finder().current().is_some();
        let is_held = shown.now == self.flow.anchor() && (!is_in_use || self.is_there(shown));
        is_held.then_some(shown)
    }

    fn is_there(&self, shown: &ShownAt) -> bool {
        self.flow.is_shown_at(shown.place, &shown.of)
    }

    /// By what a place is found.
    fn found_by(&self) -> FoundBy {
        let flow = &self.flow;
        (
            flow.viewport_width(),
            flow.viewport_height(),
            flow.document_generation(),
            flow.content_height(),
        )
    }

    /// Has the view at the place it is held to, as near as it can be. In another theme than that is of all is
    /// laid out twice to find it, so that is done only for what `is_new`, and where it can be somewhere else.
    fn find_place(&mut self, is_new: bool) {
        let Some(shown) = self.shown_at.take() else {
            return;
        };
        // In another width it may be another line, also where the lines of the view are the same ones.
        let is_known = || {
            let (now, by) = (self.found_by(), shown.by);
            by == Some(now) || by.is_some_and(|by| by.0 == now.0) && self.is_there(&shown)
        };
        if is_new || shown.of == *self.flow.theme() || !is_known() {
            self.flow.show_at(shown.place, &shown.of);
        }
        self.shown_at = Some(ShownAt {
            now: self.flow.anchor(),
            ..shown
        });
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
                pos: hit.pos,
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
            DragState::PressedLink { pos, origin, .. } => {
                let d = local - *origin;
                if f32::from(d.x).abs() < DRAG_SLOP && f32::from(d.y).abs() < DRAG_SLOP {
                    return;
                }
                self.flow.begin_selection(*pos, Granularity::Character);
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
        let link = self.flow.keyboard_link().cloned();
        let line = match &link {
            Some(link) => {
                let [from, to] =
                    [link.range.start, link.range.end].map(|at| DocPos::new(link.block, at));
                self.flow.range_rects(SelectionRange::new(from, to)).pop()
            }
            None => {
                let focus = self.flow.selection().range().map(|r| r.focus);
                focus.and_then(|at| self.flow.line_rect(at))
            }
        };
        // Below that, or at the edge of the view it is beyond.
        let y = line.map_or(Lu::ZERO, |line| line.bottom() - self.flow.scroll_offset());
        let y = y.clamp(Lu::ZERO, self.flow.viewport_height());
        let x = self.flow.column_x() + line.map_or(Lu::ZERO, |line| line.x);
        let position = self.origin + point(to_px(x), to_px(y));
        let link = link.and_then(|link| self.flow.index().link_target(&link).map(str::to_owned));
        cx.emit(DocumentFlowEvent::MenuAsked { position, link });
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
        let told = Rc::<RefCell<Told>>::default();
        let of_frame = told.clone();
        div()
            // Its id and role make what has the focus a node for assistive technology, which it must be
            // to have an active descendant.
            .id("document-flow")
            .test_support()
            .role(accesskit::Role::Document)
            .aria_label(self.name.clone())
            .a11y_synthetic_children(move |builder| of_frame.borrow_mut().push(builder))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .capture_key_up(cx.listener(|this, _, _, _| this.followed = false))
            // macOS does not tell that a key goes up while command is held.
            .on_modifiers_changed(cx.listener(|this, _, _, _| this.followed = false))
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
                let selected = this.flow.selection().non_empty().is_some();
                if !this.flow.leave_link() && !selected {
                    // The key is for whoever is around the view.
                    cx.propagate();
                    return;
                }
                if selected {
                    this.flow.clear_selection();
                    cx.emit(DocumentFlowEvent::SelectionChanged);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| {
                if this.flow.finder().query().is_none() {
                    return cx.propagate();
                }
                this.find_next(cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| {
                if this.flow.finder().query().is_none() {
                    return cx.propagate();
                }
                this.find_previous(cx);
            }))
            .on_action(cx.listener(|this, _: &ClearFind, _, cx| this.clear_find(cx)))
            .on_action(cx.listener(|this, _: &AskMenu, _, cx| this.ask_menu(cx)))
            .on_action(cx.listener(|this, _: &NextLink, _, cx| {
                if !this.step_link(true, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &PreviousLink, _, cx| {
                if !this.step_link(false, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &OpenLink, _, cx| this.open_link(false, cx)))
            .on_action(cx.listener(|this, _: &OpenLinkBeside, _, cx| this.open_link(true, cx)))
            .child(FlowElement {
                view: cx.entity(),
                told,
            })
    }
}

// --- Assistive technology ------------------------------------------------------------------------

/// A node of what assistive technology is told of a document.
struct ToldNode {
    /// Its block, and the byte its text begins at if it is a link.
    key: (usize, Option<u32>),
    node: accesskit::Node,
    /// Where it leads, if it is a link.
    href: Option<String>,
    /// The keyboard is at it.
    current: bool,
}

/// What assistive technology is told of `flow`: the text of each block in view, one node each, so
/// screen readers can read what is on screen, and after it the block's links in view.
fn nodes<S: Shaper>(flow: &Flow<S>) -> Vec<ToldNode> {
    let mut links = flow.links_in_view().into_iter().peekable();
    let mut out = Vec::new();
    for (block, text) in flow.visible_text() {
        if !text.is_empty() {
            let mut node = accesskit::Node::new(accesskit::Role::Paragraph);
            node.set_label(text);
            out.push(ToldNode {
                key: (block, None),
                node,
                href: None,
                current: false,
            });
        }
        while let Some(link) = links.next_if(|link| link.block == block) {
            out.push(link_node(flow, &link));
        }
    }
    out
}

fn link_node<S: Shaper>(flow: &Flow<S>, link: &DocLink) -> ToldNode {
    let href = flow.index().link_target(link).unwrap_or_default();
    let mut node = accesskit::Node::new(accesskit::Role::Link);
    node.set_label(flow.index().link_text(link));
    node.set_url(href);
    node.add_action(accesskit::Action::Click);
    ToldNode {
        key: (link.block, Some(link.range.start)),
        node,
        href: Some(href.to_owned()),
        current: flow.keyboard_link() == Some(link),
    }
}

/// What assistive technology is told of the document in one frame. Nothing while there is none.
#[derive(Default)]
struct Told {
    /// Of what is in view, once that is laid out.
    nodes: Vec<ToldNode>,
    /// The links told, by the ids their nodes were given, and where each leads.
    links: Vec<(accesskit::NodeId, String)>,
}

impl Told {
    /// Puts the nodes in the tree of the frame, below that of the view.
    fn push(&mut self, builder: &mut A11ySubtreeBuilder) {
        for ToldNode {
            key,
            node,
            href,
            current,
        } in self.nodes.drain(..)
        {
            let id = builder.synthetic_node_id(key);
            builder.push_child(id, node);
            if current {
                // It counts while the view has the focus.
                builder.parent_node().set_active_descendant(id);
            }
            self.links.extend(href.map(|href| (id, href)));
        }
    }
}

// --- The element -------------------------------------------------------------------------------

struct FlowElement {
    view: gpui_kit::Entity<DocumentFlow>,
    /// What the element around it tells assistive technology.
    told: Rc<RefCell<Told>>,
}

impl IntoElement for FlowElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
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
    type PrepaintState = Hitbox;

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
    ) -> Hitbox {
        let keep_scrolling = self.view.update(cx, |this, _| {
            this.origin = bounds.origin;
            let is_held = this.held().is_some();
            this.flow
                .set_viewport(lu(bounds.size.width), lu(bounds.size.height));
            this.shown_at = this.shown_at.take().filter(|_| is_held);
            this.find_place(false);
            let scrolled = this.autoscroll_tick();
            this.flow.prepare();
            let (now, by) = (this.flow.anchor(), Some(this.found_by()));
            let shown = this.shown_at.take().filter(|_| !scrolled);
            this.shown_at = shown.map(|shown| ShownAt { now, by, ..shown });
            scrolled
        });
        if keep_scrolling {
            window.request_animation_frame();
        }
        if window.is_a11y_active() {
            self.told.borrow_mut().nodes = nodes(&self.view.read(cx).flow);
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        pre: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = bounds.origin;
        // The pointer's cursor: a hand over links, an I-beam over the rest.
        let hovered_link = pre.is_hovered(window).then(|| {
            let local = window.mouse_position() - origin;
            self.view.update(cx, |this, _| {
                this.flow
                    .hit_test(lu(local.x), lu(local.y))
                    .is_some_and(|h| h.link.is_some())
            })
        });
        match hovered_link {
            Some(true) => window.set_cursor_style(CursorStyle::PointingHand, pre),
            Some(false) => window.set_cursor_style(CursorStyle::IBeam, pre),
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
            let focus = view.focus.is_focused(painter.window);
            view.flow.paint(&mut painter, focus);
        });
        for (id, href) in self.told.borrow_mut().links.drain(..) {
            let view = self.view.clone();
            window.on_a11y_action(id, accesskit::Action::Click, move |_, _, cx| {
                let (href, split) = (href.clone(), false);
                view.update(cx, |_, cx| {
                    cx.emit(DocumentFlowEvent::LinkClicked { href, split });
                });
            });
        }

        let view = self.view.clone();
        let hitbox = pre.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            view.update(cx, |this, cx| this.leave_link(cx));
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
        let hitbox = pre.clone();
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
        let hitbox = pre.clone();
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
        let hitbox = pre.clone();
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
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use rweb::doc::{InlineSpan, ListBlock};

    use super::*;
    use crate::testing::harfrust_shaper;

    /// The nodes only: a window of the toolkit's tests never has assistive technology connected, so no
    /// test sees them in its tree, which of them is the active descendant there, or a click on one.
    #[test]
    fn assistive_technology_is_told_of_the_links_in_view() {
        use accesskit::Role;
        let link = |href: &str, text: &str| InlineSpan::link(href, text);
        let bold = InlineSpan::Link {
            href: "/bold".into(),
            spans: vec![InlineSpan::text("a "), InlineSpan::strong("bold one")],
        };
        let item = DocBlock::paragraph([link("/item", "an item")]);
        let mut doc = Document::new()
            .block(DocBlock::paragraph([
                link("/one", "one"),
                InlineSpan::text(" and "),
                bold,
            ]))
            .block(DocBlock::Rule)
            .block(ListBlock::bulleted(["plain"]).item([item]).into());
        for _ in 0..60 {
            doc = doc.block(DocBlock::text("filler"));
        }
        doc = doc.block(DocBlock::paragraph([link("/far", "far")]));
        let mut flow = Flow::new(harfrust_shaper(), Theme::default());
        flow.set_viewport(Lu::whole_px(600), Lu::whole_px(150));
        flow.set_document(doc);
        flow.prepare();
        // Each text as before, and after it its links: what they say, where they lead, and that they
        // can be clicked. That of the one the keyboard is at is the one that is current.
        type Said = (Role, String, Option<String>, bool, bool);
        let told = |flow: &Flow<_>| -> Vec<Said> {
            let click = accesskit::Action::Click;
            let said = nodes(flow).into_iter().map(|n| {
                assert_eq!(n.node.url(), n.href.as_deref());
                let label = n.node.label().unwrap_or_default().to_owned();
                let clicks = n.node.supports_action(click);
                (n.node.role(), label, n.href, clicks, n.current)
            });
            said.collect()
        };
        let text = |text: &str| (Role::Paragraph, text.to_owned(), None, false, false);
        let link = |text: &str, href: &str, current| {
            (
                Role::Link,
                text.to_owned(),
                Some(href.to_owned()),
                true,
                current,
            )
        };
        let expected = |at: usize| {
            [
                text("one and a bold one"),
                link("one", "/one", at == 1),
                link("a bold one", "/bold", at == 2),
                text("plain\nan item"),
                link("an item", "/item", at == 3),
            ]
        };
        assert_eq!(told(&flow)[..5], expected(0));
        assert!(told(&flow)[5..].iter().all(|said| *said == text("filler")));
        for at in 1..4 {
            assert!(flow.step_link(true));
            assert_eq!(told(&flow)[..5], expected(at));
        }
        // No two have the same key, for they would have the same id.
        let keys = nodes(&flow).into_iter().map(|n| n.key);
        let keys: std::collections::HashSet<_> = keys.collect();
        assert_eq!(keys.len(), told(&flow).len());
        // Of a block that is in view in part, the links that are.
        flow.scroll_to(Lu::whole_px(24));
        flow.prepare();
        assert_eq!(told(&flow)[0], text("one and a bold one"));
        assert_eq!(told(&flow)[1], text("plain\nan item"));
        assert!(flow.step_link(true));
        flow.prepare();
        let last = told(&flow).pop();
        assert_eq!(last, Some(link("far", "/far", true)));
    }
}
