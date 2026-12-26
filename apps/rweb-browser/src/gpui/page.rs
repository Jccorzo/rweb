//! An interactive page's [`PageFrame`] as GPUI elements: a walk of its tree, each node drawn
//! as [`crate::page::draw`] says.
//!
//! Every style comes from [`crate::page::BoxStyle`], whose set has no positioning: a page's
//! elements are laid out in the page area's flow and clipped to it, and so are the layers of the
//! dialogs, popovers and menus that are open (`overlay.rs`), so nothing a page draws can
//! reach the browser's chrome above it (the URL bar, the permission prompt, the pills).
//!
//! The controls are the browser's own components. A text input is a GPUI text field
//! (`PageInputs`: one field state per node, kept across frames): what the user types,
//! the caret, the selection and an input method's uncommitted text are the field's, and each
//! committed change goes to the page as [`Action::Edit`]; the field takes what the page wrote
//! only while the frame's controls say it does not have the focus (`PageInputs::sync`). A
//! checkbox, switch or radio group shows its state from the frame's controls
//! ([`PageFrame::shown`]) and sends [`Action::Activate`] or [`Action::Choose`]; a select is the
//! list of its options.
//!
//! A paragraph or heading is one text of the document engine ([`TextView`]): its runs wrap as
//! one flow. A link in it, or a box that is one, is the browser's: a click or Enter follows it
//! as a document's link is followed (`BrowserWindow::follow`), the pointer resting on it
//! fetches it ahead, the right button opens its menu (`about.rs`), and the page is sent nothing. An
//! image has its box from its first frame, and shows in it its pixels or, when it cannot, the text that
//! stands for it.
//!
//! A scroll container is a box around an `Area`, and a long list the rows it holds with empty
//! room between them for the others, so each is at its place among all the list has
//! ([`crate::scroll`]). What the list says of the rows it does not hold is drawn only when
//! nobody answers for them.
//!
//! While find is open every text the page shows ([`PageFrame::shown_texts`]) has the marks of what was
//! found in it, all through one function (`Page::shown_text`).
//!
//! All of it is as large as the texts of the tab are ([`TextSize`]). What the page says of a length is that
//! already ([`crate::page::Draw::at`], which `Page::draw` goes through), and what the browser adds goes
//! through `Page::px` and `Page::line`. The toolkit's controls take most of theirs from the window's rem size,
//! which the element around the page sets (`text_size::Larger`). Of what they say in pixels the room around the
//! text of a field is made to go with the size (`area_room`), and a checkbox gets no smaller than its corners
//! allow (`check_by`).
//!
//! What can be clicked can be reached with Tab, in tree order, and pressed with Enter or
//! Space; disabled controls are skipped.
//!
//! What a page declares for a node's states ([`StateLooks`]) is given to the toolkit, which knows
//! what is under the pointer, pressed and focused: the page is told of none of it. It lies over
//! what the browser itself shows, and the ring around what has the focus stays. What a closed
//! disclosure hides ([`PageFrame::hides`]) is not drawn, so it takes no room, no key and no focus.
//! What a dialog that is open makes inert ([`rweb_view::Controls::is_inert`]) is drawn, behind it, and
//! takes none either.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    IndentInline, Input, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ContentMask, Context, Element, ElementId, Entity,
    EntityInputHandler as _, FocusHandle, Focusable as _, FontWeight, GlobalElementId,
    InspectorElementId, LayoutId, MouseButton, ObjectFit, Pixels, Role, ScrollDelta, ScrollEvent,
    SharedString, Style, StyleRefinement, Subscription, TestSupportExt as _, WeakEntity, Window,
    accesskit, canvas, div, img, point, px, rgba,
};
use rweb_flow::flat::style as text_style;
use rweb_flow::gpui::{TextView, TextViews};
use rweb_flow::units::Lu;
use rweb_view::behaviour::{Shortcut, StateStyle};
use rweb_view::control::takes_clicks;
use rweb_view::overlay::{Overlay, OverlayKind, item, tooltip};
use rweb_view::vocab::{Side, SideAlign, TextAlign};
use rweb_view::{Action, ControlValue, Node, NodeId, Tree};

use super::images::{Look, PageImages};
use super::marks::{Marks, Words};
use super::overlay::{Layer, Overs, Said, SharedTips, Tipped, Told, Where};
use super::scroll::{Area, Around, PageFocus, PageScrolls, to_px};
use super::text_size::{Larger, with_text};
use super::theme::has_the_keyboard_go_to;
use crate::find::PageFind;
use crate::page::{
    BoxStyle, Draw, Flow, Justify, PageFrame, RunLooks, StateLooks, columns, draw, item_mark,
    picture_of, runs,
};
use crate::scroll::{AreaId, Axis};
use crate::text_size::TextSize;

use super::BrowserWindow;

/// The room the toolkit leaves between the caret and the right end of a field.
const CARET_ROOM_PX: f32 = 10.;

/// The lines of a text's tables, quotes and rules, unless their boxes set a color.
const LINE: u32 = 0xd4d4_d8ff;

/// Brings field `$state` in line with what the page gives it. Setting a value emits no change,
/// so nothing goes back to the page. A macro: the two field states share no trait that names
/// these.
macro_rules! sync_state {
    ($state:expr, $given:expr, $window:expr, $cx:expr) => {
        $state.update($cx, |s, cx| {
            if s.presentation().placeholder() != &$given.placeholder {
                s.set_placeholder($given.placeholder.clone(), $window, cx);
            }
            s.set_disabled($given.disabled, cx);
            s.set_readonly($given.read_only, cx);
            if !$given.focused && s.value().as_ref() != $given.value.as_str() {
                s.set_value($given.value.clone(), $window, cx);
            }
        })
    };
}

/// The text field of one text input node.
enum Field {
    /// A single-line input.
    Line(Entity<InputState>),
    /// A multi-line input.
    Lines(Entity<TextareaState>),
}

/// A text input's field, and the node it is of now: what the user does in it goes to that node.
struct Held {
    field: Field,
    /// How large its text was when it was last drawn.
    size: TextSize,
    node: Rc<Cell<NodeId>>,
    /// The caret was in view when the text got another size, and is to be once the field is laid out at that.
    follows: bool,
    /// Where its text was when it was drawn, and where the wheel has it since: of one that is off
    /// ([`Held::turn`]).
    turned: Option<(Pixels, Pixels)>,
    _events: Subscription,
}

impl Held {
    /// The wheel was turned by `delta` over the field, which does not hear of it as its page has it off. Whether
    /// it has more text that way than shows, and keeps the wheel to itself as one that is on does: also where
    /// its text ends.
    fn turn(&mut self, delta: ScrollDelta, cx: &mut App) -> bool {
        let line = match &self.field {
            Field::Line(s) => s.read(cx).line_height(),
            Field::Lines(s) => s.read(cx).line_height(),
        };
        let Some(line) = line else { return false };
        let by = delta.pixel_delta(line);
        let goes_down = by.y.abs() >= by.x.abs();
        // How long the text is, how much of that has room, and where it is.
        let (by, long, view, at) = match &self.field {
            Field::Line(s) if !goes_down => {
                let s = s.read(cx);
                let all = s.range_to_bounds(&(0..s.value().len()));
                let long = all.map_or(px(0.), |all| all.size.width + px(CARET_ROOM_PX));
                (by.x, long, s.input_bounds().size.width, s.scroll_offset().x)
            }
            Field::Lines(s) if goes_down => {
                let s = s.read(cx);
                let long = line * s.display_map().wrap_row_count() as f32;
                (
                    by.y,
                    long,
                    s.input_bounds().size.height,
                    s.scroll_offset().y,
                )
            }
            _ => return false,
        };
        if by == px(0.) || long - view < px(1.) {
            return false;
        }
        // It goes there with the next frame, and the wheel can be turned on before that.
        let since = self.turned.filter(|(was, _)| *was == at);
        let from = since.map_or(at, |(_, to)| to);
        let to = (from + by).clamp(view - long, px(0.));
        self.turned = Some((at, to));
        match &self.field {
            Field::Line(s) => s.update(cx, |s, cx| s.set_scroll_offset(point(to, px(0.)), cx)),
            Field::Lines(s) => s.update(cx, |s, cx| s.set_scroll_offset(point(px(0.), to), cx)),
        }
        true
    }
}

/// A text field that its page has off, as the toolkit draws it. Nothing of it is under the pointer: the toolkit
/// would keep each press over it from all of the window, and such a field is a place on the page as any other, for
/// what is around it to be pressed there and to have the pointer in it.
struct OutOfReach(AnyElement);

impl IntoElement for OutOfReach {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for OutOfReach {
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
    ) {
        let nowhere = ContentMask {
            bounds: Bounds::new(bounds.origin, gpui_kit::Size::default()),
        };
        window.with_content_mask(Some(nowhere), |window| self.0.prepaint(window, cx));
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
        self.0.paint(window, cx);
    }
}

/// The text fields of the page shown, by node, kept across frames so a field keeps its caret,
/// selection and focus while the page changes around it.
#[derive(Default)]
pub(super) struct PageInputs {
    fields: HashMap<NodeId, Held>,
}

/// What the page says of one text input, as [`sync_state`] gives it to its field.
struct Given {
    value: String,
    placeholder: SharedString,
    disabled: bool,
    read_only: bool,
    /// The user's: the field keeps what it holds.
    focused: bool,
    /// The most characters it takes.
    max_length: Option<usize>,
}

impl PageInputs {
    /// Forgets every field: another page shows.
    pub(super) fn clear(&mut self) {
        self.fields.clear();
    }

    /// The page was started again, and `moved` says where each of its controls is now (its node
    /// before, and its node): the fields go along, with the caret, the focus and an input
    /// method's uncommitted text. Those of the other inputs go.
    pub(super) fn follow(&mut self, moved: &[(NodeId, NodeId)]) {
        let mut before = std::mem::take(&mut self.fields);
        for (was, now) in moved {
            if let Some(held) = before.remove(was) {
                held.node.set(*now);
                self.fields.insert(*now, held);
            }
        }
    }

    /// Makes a field for each text input of `frame` (of browser tab `tab`, whose texts are of `size`) that has
    /// none, and forgets those of nodes gone. A field takes the value the frame shows only while it does
    /// not have the focus. Which input has it is the frame's controls' to say, as it is for
    /// the page's writes ([`rweb_view::control::decide`]), so the two cannot disagree.
    pub(super) fn sync(
        &mut self,
        frame: &PageFrame,
        tab: u64,
        size: TextSize,
        window: &mut Window,
        cx: &mut Context<BrowserWindow>,
    ) {
        let tree = frame.tree();
        self.fields.retain(|id, held| {
            tree.get(*id).and_then(text_field) == Some(matches!(held.field, Field::Lines(_)))
        });
        for (id, n, _, shown) in rweb_view::behaviour::walk(tree, frame.hidden()) {
            let Draw::Input {
                multi_line,
                placeholder,
                disabled,
                read_only,
                ..
            } = draw(n)
            else {
                continue;
            };
            let given = Given {
                value: match frame.shown(id) {
                    Some(ControlValue::Text(t)) => t,
                    _ => String::new(),
                },
                placeholder: SharedString::from(placeholder.unwrap_or("").to_owned()),
                disabled,
                read_only: read_only || !frame.is_interactive(),
                focused: frame.controls().focus().node() == Some(id),
                max_length: n.props().max_length().and_then(|m| usize::try_from(m).ok()),
            };
            let held = self.fields.entry(id).or_insert_with(|| {
                let node = Rc::new(Cell::new(id));
                let of = node.clone();
                let (field, events) = if multi_line {
                    let state = cx.new(|cx| TextareaState::new(window, cx));
                    let sub = cx.subscribe_in(&state, window, move |this, s, ev, window, cx| {
                        let text = s.read(cx).value().to_string();
                        this.page_input(tab, of.get(), false, ev, text, window, cx);
                    });
                    (Field::Lines(state), sub)
                } else {
                    let state = cx.new(|cx| InputState::new(window, cx));
                    let sub = cx.subscribe_in(&state, window, move |this, s, ev, window, cx| {
                        let text = s.read(cx).value().to_string();
                        this.page_input(tab, of.get(), true, ev, text, window, cx);
                    });
                    (Field::Line(state), sub)
                };
                Held {
                    field,
                    size,
                    node,
                    follows: false,
                    turned: None,
                    _events: events,
                }
            });
            // A field takes an offset over when it is drawn, so one that is hidden waits for that.
            let was = match shown {
                true => std::mem::replace(&mut held.size, size),
                false => size,
            };
            let by = size.factor() / was.factor();
            match &held.field {
                Field::Line(s) => {
                    s.update(cx, |s, cx| {
                        // The field itself takes no character past the bound: the caret and
                        // the undo history stay as they were.
                        let max = given.max_length.unwrap_or(usize::MAX);
                        s.set_validator(move |t, _| t.chars().count() <= max, cx);
                    });
                    sync_state!(s, given, window, cx);
                    let has_focus = s.focus_handle(cx).is_focused(window);
                    if by != 1.0 {
                        let caret = caret_in(s.read(cx)).filter(|_| has_focus);
                        held.follows = caret.is_some();
                        let along = s.read(cx).scroll_offset().x;
                        let along = match caret {
                            Some(caret) => caret - (caret - along) * by,
                            None => along * by,
                        };
                        s.update(cx, |s, cx| s.set_scroll_offset(point(along, px(0.)), cx));
                    } else if std::mem::take(&mut held.follows) {
                        // With more room around it, the field can be less wide than it was.
                        s.update(cx, reveal_caret);
                    }
                }
                Field::Lines(s) => {
                    sync_state!(s, given, window, cx);
                    // The field is scrolled by a number of pixels, and would show other lines at another size.
                    // Where its lines break elsewhere then, that is near the place and not it. One with the
                    // focus has its caret in view by itself.
                    if by != 1.0 && !s.read(cx).focus_handle(cx).is_focused(window) {
                        s.update(cx, |s, cx| s.set_scroll_offset(s.scroll_offset() * by, cx));
                    }
                }
            }
        }
    }

    /// Puts what the page holds for node `id` back in its field, with the caret where the
    /// refused edit began: an edit the page refused (a value past its bounds) does not stay
    /// on screen.
    pub(super) fn revert(
        &self,
        id: NodeId,
        value: &str,
        window: &mut Window,
        cx: &mut Context<BrowserWindow>,
    ) {
        macro_rules! revert {
            ($state:expr) => {
                $state.update(cx, |s, cx| {
                    let caret = common_prefix(s.value().as_ref(), value);
                    s.set_value(value.to_owned(), window, cx);
                    s.set_selected_range(caret..caret, cx);
                })
            };
        }
        match self.fields.get(&id).map(|held| &held.field) {
            Some(Field::Line(s)) => revert!(s),
            Some(Field::Lines(s)) => revert!(s),
            None => {}
        }
    }
}

impl PageInputs {
    /// Gives the field of node `id` the focus. Returns whether it has one.
    pub(super) fn focus(&self, id: NodeId, window: &mut Window, cx: &mut App) -> bool {
        let Some(held) = self.fields.get(&id) else {
            return false;
        };
        let handle = match &held.field {
            Field::Line(s) => s.read(cx).focus_handle(cx),
            Field::Lines(s) => s.read(cx).focus_handle(cx),
        };
        window.focus(&handle, cx);
        true
    }

    /// Whether `handle` is that of a field.
    pub(super) fn has(&self, handle: &FocusHandle, cx: &App) -> bool {
        self.fields.values().any(|held| match &held.field {
            Field::Line(s) => s.read(cx).focus_handle(cx) == *handle,
            Field::Lines(s) => s.read(cx).focus_handle(cx) == *handle,
        })
    }

    /// Whether what has the focus is a field that its page has off.
    pub(super) fn is_in_one_off(&self, window: &Window, cx: &App) -> bool {
        let focused = self.focused(window, cx).and_then(|id| self.fields.get(&id));
        focused.is_some_and(|held| match &held.field {
            Field::Line(s) => s.read(cx).presentation().is_disabled(),
            Field::Lines(s) => s.read(cx).presentation().is_disabled(),
        })
    }

    /// How many there are.
    pub(super) fn count(&self) -> usize {
        self.fields.len()
    }

    /// The field with the focus keeps what an input method is composing in it, as it stands.
    pub(super) fn end_composition(&self, window: &mut Window, cx: &mut App) {
        let focused = self.focused(window, cx).and_then(|id| self.fields.get(&id));
        match focused.map(|held| &held.field) {
            Some(Field::Line(s)) => s.update(cx, |s, cx| s.unmark_text(window, cx)),
            Some(Field::Lines(s)) => s.update(cx, |s, cx| s.unmark_text(window, cx)),
            None => {}
        }
    }

    /// Whether an input method is composing in the field with the focus: then Enter is its own.
    pub(super) fn is_composing(&self, window: &mut Window, cx: &mut App) -> bool {
        let focused = self.focused(window, cx).and_then(|id| self.fields.get(&id));
        match focused.map(|held| &held.field) {
            Some(Field::Line(s)) => super::is_composing(s, window, cx),
            Some(Field::Lines(s)) => super::is_composing(s, window, cx),
            None => false,
        }
    }

    /// The one-line field with the focus.
    #[cfg(feature = "gpui-test")]
    pub(super) fn line_with_focus(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        match &self.fields.get(&self.focused(window, cx)?)?.field {
            Field::Line(s) => Some(s.clone()),
            Field::Lines(_) => None,
        }
    }

    /// The field of node `id`, if that is one of one line.
    #[cfg(feature = "gpui-test")]
    pub(super) fn line_of(&self, id: NodeId) -> Option<Entity<InputState>> {
        match &self.fields.get(&id)?.field {
            Field::Line(s) => Some(s.clone()),
            Field::Lines(_) => None,
        }
    }

    /// The field of node `id`, if that is one of several lines.
    #[cfg(feature = "gpui-test")]
    pub(super) fn lines_of(&self, id: NodeId) -> Option<Entity<TextareaState>> {
        match &self.fields.get(&id)?.field {
            Field::Line(_) => None,
            Field::Lines(s) => Some(s.clone()),
        }
    }

    /// The text input whose field has the focus.
    pub(super) fn focused(&self, window: &Window, cx: &App) -> Option<NodeId> {
        let has_it = |field: &Field| match field {
            Field::Line(s) => s.read(cx).focus_handle(cx).is_focused(window),
            Field::Lines(s) => s.read(cx).focus_handle(cx).is_focused(window),
        };
        let mut fields = self.fields.iter();
        fields
            .find(|(_, held)| has_it(&held.field))
            .map(|(id, _)| *id)
    }
}

/// How many bytes `a` and `b` start with alike, ending between characters.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(a.len().min(b.len()), |((i, _), _)| i)
}

/// How far from the left of a field of one line its caret is, if it is in view.
fn caret_in(field: &InputState) -> Option<Pixels> {
    let (bounds, at) = (field.input_bounds(), field.cursor());
    let caret = field.range_to_bounds(&(at..at))?.left() - bounds.left();
    (caret >= px(0.) && caret <= bounds.size.width).then_some(caret)
}

/// Scrolls a field of one line to its caret, where that is past the right end of it.
fn reveal_caret(field: &mut InputState, cx: &mut Context<InputState>) {
    let (bounds, at) = (field.input_bounds(), field.cursor());
    let Some(caret) = field.range_to_bounds(&(at..at)) else {
        return;
    };
    let past = caret.left() + px(CARET_ROOM_PX) - bounds.right();
    if past > px(0.) {
        let along = field.scroll_offset().x - past;
        field.set_scroll_offset(point(along, px(0.)), cx);
    }
}

/// Whether node `n` is a text input, and whether it holds several lines.
fn text_field(n: &Node) -> Option<bool> {
    match draw(n) {
        Draw::Input { multi_line, .. } => Some(multi_line),
        _ => None,
    }
}

/// Which links are in view: what may be fetched ahead at idle. For an interactive page, those
/// the last frame drew in view, in its order, each once; a link counts when any of it is inside
/// what clips the page. `None` while a document shows: its view knows its own. Cheap to clone:
/// every clone is the same one.
#[derive(Clone)]
pub(super) struct LinksInView(Rc<RefCell<Option<Vec<String>>>>);

impl Default for LinksInView {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Some(Vec::new()))))
    }
}

impl LinksInView {
    /// None: what shows has no links, or a frame is about to note its own.
    pub(super) fn none(&self) {
        *self.0.borrow_mut() = Some(Vec::new());
    }

    /// The document view's.
    pub(super) fn document(&self) {
        *self.0.borrow_mut() = None;
    }

    /// The first `max`; `None` when the document view is to be asked.
    pub(super) fn first(&self, max: usize) -> Option<Vec<String>> {
        let links = self.0.borrow();
        Some(links.as_ref()?.iter().take(max).cloned().collect())
    }

    /// An element, as large as the one it is put in, that notes link `href` when it is in view.
    fn note(&self, href: &str) -> impl IntoElement + use<> {
        let (links, href) = (self.0.clone(), href.to_owned());
        canvas(
            move |bounds, window, _| {
                let seen = bounds.intersect(&window.content_mask().bounds);
                if seen.is_empty() {
                    return;
                }
                if let Some(links) = links.borrow_mut().as_mut()
                    && !links.contains(&href)
                {
                    links.push(href);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// The sources of the images in `tree`, in its order.
pub(super) fn image_sources(tree: &Tree) -> Vec<&str> {
    tree.walk().filter_map(|(_, n, _)| picture_of(n)).collect()
}

/// What the window keeps for a page across its frames, which each frame draws with.
#[derive(Clone, Copy)]
pub(super) struct Drawn<'a> {
    /// How large its texts are, and all of it with them.
    pub(super) size: TextSize,
    /// Its text inputs' fields.
    pub(super) inputs: &'a PageInputs,
    /// Its images.
    pub(super) images: &'a PageImages,
    /// What lays out its texts.
    pub(super) texts: &'a TextViews,
    /// Its links in view, which the frame notes.
    pub(super) links: &'a LinksInView,
    /// Where it is scrolled to, and what the frame notes for it.
    pub(super) scrolls: &'a PageScrolls,
    /// The focus of its elements.
    pub(super) focus: &'a PageFocus,
    /// The node with the focus.
    pub(super) focused: Option<NodeId>,
    /// Whether the browser shows which one it is: the keyboard gave it the focus.
    pub(super) focus_shows: bool,
    /// What the frame notes of the dialogs, popovers and menus that are open.
    pub(super) overs: &'a Overs,
    /// What says which tooltip shows, which hears of the pointer.
    pub(super) tips: &'a SharedTips,
    /// The node whose tooltip shows, if it has one.
    pub(super) tip: Option<NodeId>,
    /// What find found in it, and where it is in that, while find is open.
    pub(super) found: Option<&'a PageFind>,
}

/// A page's elements.
pub(super) struct Elements {
    /// The page itself.
    pub(super) page: AnyElement,
    /// What is over it, the last on top: each as large as what it is put in.
    pub(super) layers: Vec<AnyElement>,
}

/// The GPUI element for `frame` of browser tab `tab`, drawn with `drawn`; what the user does
/// with a control or a clickable box goes to [`BrowserWindow::click_page`] or
/// [`BrowserWindow::act_page`] with its node, and a link is followed by the window.
pub(super) fn element(
    frame: &PageFrame,
    drawn: Drawn<'_>,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> Elements {
    let tree = frame.tree();
    let mut out = Vec::new();
    drawn.links.none();
    drawn.overs.begin();
    let controls = frame.controls();
    let open: Vec<(NodeId, Overlay)> = controls
        .open_overlays()
        .filter_map(|id| Some((id, tree.overlay(id)?)))
        .collect();
    let page = Page {
        frame,
        drawn,
        tab,
        cx,
        modal: controls.modal(tree),
        noted: open
            .iter()
            .filter(|(_, o)| o.kind != OverlayKind::Dialog)
            .flat_map(|(_, o)| [o.anchor, o.opener])
            .collect(),
        marks: Marks::new(drawn.found, drawn.scrolls),
        in_named: Cell::new(false),
    };
    if let Some(root) = tree.root() {
        page.node(tree, root, &mut out);
    }
    let layers = open
        .iter()
        .filter_map(|(id, overlay)| page.layer(tree, *id, *overlay))
        .chain(drawn.tip.and_then(|id| page.tip(id)))
        .collect();
    let content = match out.len() {
        1 => out.pop().unwrap_or_else(|| div().into_any_element()),
        _ => div().children(out).into_any_element(),
    };
    Elements {
        page: match page.modal {
            None => content,
            // Assistive technology finds only the dialog.
            Some(_) => Told {
                element: div().id("rweb-inert").w_full().child(content),
                said: Said::Hidden,
            }
            .into_any_element(),
        },
        layers,
    }
}

struct Page<'a> {
    frame: &'a PageFrame,
    drawn: Drawn<'a>,
    tab: u64,
    cx: &'a Context<'a, BrowserWindow>,
    /// The dialog that is open, the last one.
    modal: Option<NodeId>,
    /// What the popovers and menus that are open are beside, and what opened them.
    noted: BTreeSet<NodeId>,
    /// What notes and marks its texts.
    marks: Marks<'a>,
    /// Whether what is drawn is in a control that is called what is in it.
    in_named: Cell<bool>,
}

impl Page<'_> {
    /// What node `n` draws at the size of the tab's texts.
    fn draw<'n>(&self, n: &'n Node) -> Draw<'n> {
        draw(n).at(self.drawn.size)
    }

    /// `length` pixels of the browser's own in the page, at that size.
    fn px(&self, length: f32) -> Pixels {
        px(self.drawn.size.length(length))
    }

    /// A line `width` pixels thick of the browser's own, at that size.
    fn line(&self, width: f32) -> Pixels {
        px(self.drawn.size.line(width))
    }

    /// Draws node `id` into `out`. Recurses once per level of the tree, which the tree's
    /// limits keep within [`rweb_view::Limits::max_depth`].
    fn node(&self, tree: &Tree, id: NodeId, out: &mut Vec<AnyElement>) {
        let from = out.len();
        self.node_itself(tree, id, out);
        // A node with a box is one element.
        let says = tree.get(id).and_then(|n| tooltip(n.kind(), n.props()));
        if (says.is_some() || self.noted.contains(&id))
            && out.len() == from + 1
            && let Some(mut element) = out.pop()
        {
            if says.is_some() {
                element = Tipped {
                    node: id,
                    overs: self.drawn.overs.clone(),
                    tips: self.drawn.tips.clone(),
                    around: self.around(),
                    element,
                }
                .into_any_element();
            }
            out.push(self.noted(id, element));
        }
    }

    /// `element`, which draws node `id`: its place is noted when something is beside it.
    fn noted(&self, id: NodeId, element: AnyElement) -> AnyElement {
        if self.noted.contains(&id) {
            self.drawn.overs.noted(id, element)
        } else {
            element
        }
    }

    /// The text field `field` of text input `id`, which has a menu of its own: the right button opens none
    /// of the page there. That menu is of its text alone, which has the focus once it was pressed. On the
    /// rim about the text the page's opens. The left button has the caret in it wherever it is pressed.
    /// It is a function of its own for the stack, as those that draw the blocks of a text.
    /// One that the page has `off` is no more than what is drawn there ([`OutOfReach`]), but that the wheel goes
    /// through its text.
    fn with_own_menu(&self, id: NodeId, off: bool, field: AnyElement) -> gpui_kit::Div {
        let tab = self.tab;
        if off {
            let turned = self.cx.listener(move |w, event: &ScrollEvent, _, cx| {
                let ui = w.ui.get_mut(&tab);
                let held = ui.and_then(|ui| ui.inputs.fields.get_mut(&id));
                if held.is_some_and(|held| held.turn(event.delta, cx)) {
                    cx.stop_propagation();
                }
            });
            let place = div().flex_1().min_w_0().on_scroll(turned);
            return place.child(OutOfReach(field));
        }
        let pressed = self.cx.listener(move |w, _, window, cx| {
            let inputs = w.ui.get(&tab).map(|ui| &ui.inputs);
            if inputs.and_then(|inputs| inputs.focused(window, cx)) == Some(id) {
                w.right_pressed_on(tab, None);
            }
        });
        let written_in = self.cx.listener(move |w, event, window, cx| {
            let held = w.ui.get(&tab).and_then(|ui| ui.inputs.fields.get(&id));
            match held.map(|held| &held.field) {
                Some(Field::Line(line)) => {
                    has_the_keyboard_go_to(line)(event, window, cx);
                }
                Some(Field::Lines(lines)) => {
                    has_the_keyboard_go_to(lines)(event, window, cx);
                }
                None => {}
            }
        });
        div()
            .flex_1()
            .min_w_0()
            .on_mouse_down(MouseButton::Right, pressed)
            .on_mouse_down(MouseButton::Left, written_in)
            .child(field)
    }

    /// The text of node `id`, which the page shows. Each that [`PageFrame::shown_texts`] tells of is
    /// drawn through here and no other text is, so what is counted is what is marked, and what the reader can
    /// be at.
    fn shown_text(&self, id: NodeId, words: Words) -> AnyElement {
        self.marks.on(id, words)
    }

    /// Text `id` that is in no paragraph, which says `text`.
    fn plain_text(&self, id: NodeId, text: &str) -> AnyElement {
        let says = (!self.in_named.get()).then_some(text).and_then(read_out);
        let text = self.shown_text(id, Words::plain(text));
        PlainText { id, says, text }.into_any_element()
    }

    /// What `draw` draws in a control that is called what is in it: assistive technology is told of that once.
    fn in_named(&self, draw: impl FnOnce(&mut Vec<AnyElement>)) -> Vec<AnyElement> {
        let was = self.in_named.replace(true);
        let mut kids = Vec::new();
        draw(&mut kids);
        self.in_named.set(was);
        kids
    }

    /// What control `n`, node `id`, is called: its label, or what it holds, of which each says its own label or
    /// its text.
    fn named(&self, tree: &Tree, n: &Node, id: NodeId) -> Option<SharedString> {
        if let Some(label) = n.props().label().and_then(read_out) {
            return Some(label);
        }
        let mut words = Vec::new();
        let mut left = vec![id];
        while let Some(id) = left.pop() {
            let Some(n) = tree.get(id).filter(|_| !self.frame.hides(id)) else {
                continue;
            };
            let label = n.props().label().filter(|label| !label.trim().is_empty());
            words.extend(label.or(n.text()).filter(|says| !says.trim().is_empty()));
            if label.is_none() {
                left.extend(n.children().iter().rev());
            }
        }
        (!words.is_empty()).then(|| SharedString::from(words.join(" ")))
    }

    fn around(&self) -> Around {
        Around {
            scrolls: self.drawn.scrolls.clone(),
            window: self.cx.weak_entity(),
            tab: self.tab,
        }
    }

    fn node_itself(&self, tree: &Tree, id: NodeId, out: &mut Vec<AnyElement>) {
        let Some(n) = tree.get(id) else { return };
        if self.frame.hides(id) {
            return;
        }
        let looks = StateLooks::of(n);
        let children = |out: &mut Vec<AnyElement>| {
            for &c in n.children() {
                self.node(tree, c, out);
            }
        };
        // It calls itself for each level of a page, and the page says how many there are. A stack that is
        // full ends the browser, with nothing left to say why. So every kind that takes more than a few
        // words is drawn by a function of its own, whose room is not held while the levels below are drawn.
        match self.draw(n) {
            Draw::Runs(style, heading) => {
                let d = self.text(tree, n, id, &style, heading);
                out.push(in_states(d, &looks, false).into_any_element());
            }
            Draw::Link { style, href } => {
                let kids = self.in_named(children);
                out.push(self.link_box(tree, n, id, &style, href, kids));
            }
            Draw::Image {
                style,
                src,
                size,
                alt,
            } => out.push(self.image(n, id, &style, src, size, alt)),
            Draw::Text(t) => out.push(self.plain_text(id, t)),
            Draw::Picture { style, src, alt } => out.push(self.picture(n, id, &style, src, alt)),
            Draw::Code(style, code) => out.push(self.code_block(n, id, &style, code)),
            Draw::Items { style, start } => out.push(self.items(tree, n, id, &style, start)),
            Draw::Item(style) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(self.page_box(tree, n, id, &style, kids));
            }
            Draw::Quote(style) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(self.quote(n, id, &style, kids));
            }
            Draw::Table(style) => out.push(self.table(tree, n, id, &style)),
            Draw::Rule(style) => out.push(self.rule(n, id, &style)),
            // Drawn by their table; neither can be anywhere else in a tree.
            Draw::TableRow { .. } | Draw::Cell { .. } => children(out),
            Draw::Children => children(out),
            Draw::Box(style) => {
                let kids = match item(tree, id) {
                    Some(_) => self.in_named(children),
                    None => {
                        let mut kids = Vec::with_capacity(n.children().len());
                        children(&mut kids);
                        kids
                    }
                };
                out.push(self.page_box(tree, n, id, &style, kids));
            }
            Draw::Button {
                style,
                disabled,
                pending,
            } => {
                let kids = self.in_named(children);
                out.push(self.button_box(tree, n, id, &style, (disabled, pending), kids));
            }
            Draw::Disclosure { style, disabled } => {
                let kids = self.in_named(children);
                out.push(self.disclosure(tree, n, id, &style, disabled, kids));
            }
            Draw::Input {
                style,
                required,
                disabled,
                read_only,
                ..
            } => {
                let read_only = read_only || !self.frame.is_interactive();
                out.push(self.input(n, id, &style, required, (disabled, read_only)));
            }
            Draw::Check {
                style,
                switch,
                disabled,
            } => {
                let kids = self.in_named(children);
                out.push(self.check(tree, n, id, &style, (switch, disabled), kids));
            }
            Draw::List {
                style,
                select,
                disabled,
            } => out.push(self.list(tree, n, id, &style, (select, disabled))),
            Draw::Scroll {
                style,
                content,
                axis,
                max_height,
            } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(self.scroll(n, id, (&style, &content), axis, max_height, kids));
            }
            Draw::Rows(style) => out.push(self.rows(tree, n, id, &style)),
            Draw::Row(style, index) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(self.row(tree, n, id, &style, index, kids));
            }
            Draw::Rest(style) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(self.page_box(tree, n, id, &style, kids));
            }
            // Drawn over the page, by its layer.
            Draw::Over { .. } => {}
            // Drawn by their list; an option elsewhere cannot be in a tree.
            Draw::Option { label, .. } => out.push(
                div()
                    .child(self.shown_text(id, Words::plain(label)))
                    .into_any_element(),
            ),
        }
    }

    /// Link `id` that is a box around `kids`.
    fn link_box(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        href: &str,
        kids: Vec<AnyElement>,
    ) -> AnyElement {
        let name = self.named(tree, n, id);
        let d = self
            .styled(style)
            .relative()
            .id(element_id(n, id))
            .test_support()
            .children(kids);
        let d = in_states(
            self.focus(n, id).on(keyed(d, n), true),
            &StateLooks::of(n),
            false,
        );
        self.link(tree, id, href, name).on(d).into_any_element()
    }

    /// Image `id`: its box, and in it its pixels, or the text that stands for it.
    fn image(
        &self,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        src: &str,
        (width, height): (f32, f32),
        alt: &str,
    ) -> AnyElement {
        let name = n.props().label().unwrap_or(alt);
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .flex_none()
            .w(px(width))
            .max_w_full()
            .h(px(height))
            .overflow_hidden();
        if !name.is_empty() {
            d = d
                .role(Role::Image)
                .aria_label(SharedString::from(name.to_owned()));
        }
        let d = in_states(d, &StateLooks::of(n), false);
        let d = match self.drawn.images.look(src) {
            Look::Coming => d,
            Look::Pixels(image) => d.child(
                img(image)
                    .object_fit(ObjectFit::Contain)
                    .size_full()
                    .id("rweb-pixels")
                    .test_support(),
            ),
            Look::Alt => d.child(
                div()
                    .id("rweb-alt")
                    .test_support()
                    .child(SharedString::from(alt.to_owned())),
            ),
        };
        self.drawn.scrolls.picture(id, d).into_any_element()
    }

    /// Button `id`, which holds `kids`. While it is `pending` it says so, and takes no click.
    fn button_box(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        (disabled, pending): (bool, bool),
        kids: Vec<AnyElement>,
    ) -> AnyElement {
        let mut d = self.button(tree, n, id, style, disabled || pending, kids);
        if pending {
            // Busy: shown so, and it takes no click.
            d = d.child(div().pl(self.px(6.)).child("…"));
        }
        d.into_any_element()
    }

    /// The button of disclosure `id`, which says whether what it opens is open.
    fn disclosure(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        disabled: bool,
        kids: Vec<AnyElement>,
    ) -> AnyElement {
        let open = self.frame.shown(id) == Some(ControlValue::Checked(true));
        let d = self.button(tree, n, id, style, disabled, kids);
        d.aria_expanded(open).into_any_element()
    }

    /// Text input `id`: its field, and a mark when it has to be filled in.
    fn input(
        &self,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        required: bool,
        (disabled, read_only): (bool, bool),
    ) -> AnyElement {
        let looks = StateLooks::of(n);
        // What assistive technology calls it: the mark beside it says the same.
        let name = n.props().label().map(|label| {
            SharedString::from(if required {
                format!("{label}, required")
            } else {
                label.to_owned()
            })
        });
        let held = self.drawn.inputs.fields.get(&id);
        let field: AnyElement = match held.map(|held| &held.field) {
            Some(Field::Line(s)) => {
                // Its height is the toolkit's, which goes with the size of the text. The text is in the
                // middle of it all the same, and takes a press on all of that. The room beside that the
                // toolkit says in pixels.
                let beside = Size::Medium.input_px() * self.drawn.size.factor();
                let line = Input::new(s).px(beside).py_0();
                // It says so at each drawing, whatever the field held before.
                let line = line.disabled(disabled).readonly(read_only);
                match name {
                    Some(name) => line.aria_label(name).into_any_element(),
                    None => line.into_any_element(),
                }
            }
            Some(Field::Lines(s)) => {
                let (like, [beside, above]) = area_room(self.drawn.size);
                let t = Textarea::new(s)
                    .with_size(like)
                    .text_sm()
                    .px(beside)
                    .py(above)
                    .h(self.px(72.))
                    .disabled(disabled)
                    .readonly(read_only);
                let t = match name {
                    Some(name) => t.aria_label(name),
                    None => t,
                };
                // Tab leaves the field, as it leaves any control: the text field's
                // own answer is to type one.
                div()
                    .capture_action(|_: &IndentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    })
                    .capture_action(|_: &OutdentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    })
                    .child(t)
                    .into_any_element()
            }
            // Not made yet (the frame before the fields are synced): its text.
            None => div()
                .child(SharedString::from(n.text().unwrap_or("").to_owned()))
                .into_any_element(),
        };
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .flex()
            .flex_row()
            .gap(self.px(4.))
            .child(self.with_own_menu(id, disabled, field));
        if required {
            d = d.child(div().text_color(rgba(crate::page::ALERT_TEXT)).child("*"));
        }
        // The focus is the field's in it, and a text input always shows it.
        let focused = self.frame.controls().focus().node() == Some(id);
        let d = lay_if(self.focus(n, id).noted(d), focused, &looks.focus);
        in_states(d, &looks, false).into_any_element()
    }

    /// Checkbox or `switch` `id`, with `kids` beside its mark.
    fn check(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        (switch, disabled): (bool, bool),
        kids: Vec<AnyElement>,
    ) -> AnyElement {
        let (tab, cx) = (self.tab, self.cx);
        let looks = StateLooks::of(n);
        let checked = matches!(self.frame.shown(id), Some(ControlValue::Checked(true)));
        let name = self.named(tree, n, id);
        if item(tree, id).is_some() {
            return self.check_item(n, (id, name), style, checked, disabled, kids);
        }
        let mark = ElementId::NamedInteger("rweb-check".into(), u64::from(id.get()));
        // The mark takes the focus and the keys; a click on it is not also one on the
        // row around it.
        let flip = cx.listener(move |this, _: &bool, _, cx| {
            cx.stop_propagation();
            this.click_page(tab, id, cx);
        });
        let mark: AnyElement = if switch {
            Switch::new(mark)
                .with_size(switch_size(self.drawn.size))
                .checked(checked)
                .disabled(disabled)
                .when_some(name, |mark, name| mark.accessibility_label(name))
                .on_click(flip)
                .into_any_element()
        } else {
            let mark = Checkbox::new(mark)
                .checked(checked)
                .disabled(disabled)
                .when_some(name, |mark, name| mark.accessibility_label(name))
                .on_click(flip);
            let larger = Larger {
                by: check_by(self.drawn.size),
                element: mark.into_any_element(),
            };
            larger.into_any_element()
        };
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .flex()
            .flex_row()
            .items_center()
            .gap(self.px(6.))
            .child(self.focus(n, id).around(mark))
            .children(kids);
        if !disabled {
            d = d
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
        }
        let d = lay_if(d, self.focus_shows_in(tree, id), &looks.focus);
        in_states(d, &looks, false).into_any_element()
    }

    /// The options of list `id`: rows to choose one of when it is a `select`, else radio buttons.
    fn list(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        (select, disabled): (bool, bool),
    ) -> AnyElement {
        let (tab, cx) = (self.tab, self.cx);
        let looks = StateLooks::of(n);
        let chosen = match self.frame.shown(id) {
            Some(ControlValue::Chosen(c)) => c,
            _ => None,
        };
        let mut rows = Vec::with_capacity(n.children().len());
        for &c in n.children() {
            let Some(o) = tree.get(c) else { continue };
            let Draw::Option {
                label,
                value,
                disabled: off,
            } = draw(o)
            else {
                continue;
            };
            let on = chosen.as_deref() == Some(value);
            let off = off || disabled;
            let words = self.shown_text(c, Words::plain(label));
            let label = SharedString::from(label.to_owned());
            let mut row = div()
                .id(ElementId::NamedInteger(
                    "rweb-option".into(),
                    u64::from(c.get()),
                ))
                .test_support()
                .flex()
                .flex_row()
                .items_center()
                .gap(self.px(6.))
                .px(self.px(6.))
                .py(self.px(2.));
            let choose =
                move |this: &mut BrowserWindow, value: &str, cx: &mut Context<BrowserWindow>| {
                    let action = Action::Choose {
                        node: id,
                        value: value.to_owned(),
                    };
                    this.act_page(tab, action, cx);
                };
            row = if select {
                let row = row
                    .role(Role::ListBoxOption)
                    .aria_label(label)
                    .aria_selected(on)
                    .child(words);
                let row = if on { row.bg(rgba(0xd6e4_ffff)) } else { row };
                if off {
                    row
                } else {
                    self.focus(o, c).on(row, true)
                }
            } else {
                let mark = ElementId::NamedInteger("rweb-radio".into(), u64::from(c.get()));
                let mut mark = Radio::new(mark)
                    .checked(on)
                    .disabled(off)
                    .accessibility_label(label);
                if !off {
                    let value = value.to_owned();
                    mark = mark.on_click(cx.listener(move |this, _: &bool, _, cx| {
                        cx.stop_propagation();
                        choose(this, &value, cx);
                    }));
                }
                row.child(self.focus(o, c).around(mark)).child(words)
            };
            if off {
                row = row.opacity(0.55);
            } else {
                let value = value.to_owned();
                row = row
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| choose(this, &value, cx)));
            }
            rows.push(row.into_any_element());
        }
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .role(if select {
                Role::ListBox
            } else {
                Role::RadioGroup
            })
            .flex()
            .flex_col();
        if select {
            d = d
                .border(self.line(1.))
                .rounded(self.px(4.))
                .border_color(rgba(0x8a8a_8aff));
        }
        if let Some(label) = n.props().label() {
            d = d.aria_label(SharedString::from(label.to_owned()));
        }
        let shows = select && self.focus_shows_in(tree, id);
        let d = lay_if(d.children(rows), shows, &looks.focus);
        in_states(d, &looks, false).into_any_element()
    }
}

/// A link of a page: what makes an element it, wherever it is drawn. The window follows it, as
/// it follows a document's; the page is told of nothing.
struct Link {
    window: WeakEntity<BrowserWindow>,
    tab: u64,
    node: NodeId,
    /// It is an item of a menu.
    item: bool,
    href: Rc<str>,
    name: Option<SharedString>,
    links: LinksInView,
}

impl Link {
    /// `d` as the link: followed with a click or Enter, noted while in view, and a link to
    /// assistive technology.
    fn on<E>(&self, d: E) -> E
    where
        E: StatefulInteractiveElement + ParentElement + Styled,
    {
        let d = self.pointer(d).role(if self.item {
            Role::MenuItem
        } else {
            Role::Link
        });
        let d = match &self.name {
            Some(name) => d.aria_label(name.clone()),
            None => d,
        };
        d.child(self.links.note(&self.href))
    }

    /// `d` as a part of the link under the pointer: a click follows it, beside its square when the
    /// secondary key is held or it is the middle button's, and resting on it fetches it ahead.
    fn pointer<E>(&self, d: E) -> E
    where
        E: StatefulInteractiveElement + ParentElement + Styled,
    {
        let (tab, node) = (self.tab, self.node);
        let (window, href) = (self.window.clone(), self.href.clone());
        let follow = move |split: bool, cx: &mut App| {
            // A clickable box around it is not clicked.
            cx.stop_propagation();
            let _ = window.update(cx, |w, cx| w.page_link_clicked(tab, node, &href, split, cx));
        };
        let beside = follow.clone();
        let (hovered, rests_on) = (self.window.clone(), self.href.clone());
        let (asked, about) = (self.window.clone(), self.href.clone());
        d.cursor_pointer()
            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                let _ = asked.update(cx, |w, _| w.right_pressed_on(tab, Some(&about)));
            })
            .on_click(move |event, _, cx| follow(event.modifiers().secondary(cx), cx))
            .on_aux_click(move |event, _, cx| {
                if event.is_middle_click() {
                    beside(true, cx);
                }
            })
            .on_hover(move |over, _, cx| {
                let _ = hovered.update(cx, |w, cx| {
                    w.page_link_hovered(tab, &rests_on, *over, cx);
                });
            })
    }
}

impl Page<'_> {
    /// Whether the focus is in the part of control `id` that takes it (a checkbox's mark, a
    /// select's row), and shows.
    fn focus_shows_in(&self, tree: &Tree, id: NodeId) -> bool {
        self.drawn.focus_shows
            && self.drawn.focused.is_some_and(|f| {
                f == id
                    || tree.get(f).is_some_and(|n| {
                        matches!(draw(n), Draw::Option { .. }) && n.parent() == Some(id)
                    })
            })
    }

    /// Checkbox or switch `id`, called `name`, as an item of a menu around `kids`: one row, with a mark while
    /// it is on.
    fn check_item(
        &self,
        n: &Node,
        (id, name): (NodeId, Option<SharedString>),
        style: &BoxStyle,
        on: bool,
        disabled: bool,
        kids: Vec<AnyElement>,
    ) -> AnyElement {
        let tab = self.tab;
        let d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .role(Role::MenuItemCheckBox)
            .when_some(name, |d, name| d.aria_label(name))
            .aria_toggled(on.into())
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .w(self.px(20.))
                    .child(if on { "✓" } else { "" }),
            )
            .children(kids);
        let d = in_states(
            self.focus(n, id).on(keyed(d, n), !disabled),
            &StateLooks::of(n),
            false,
        );
        if disabled {
            return d.opacity(0.55).into_any_element();
        }
        d.cursor_pointer()
            .on_click(
                self.cx
                    .listener(move |this, _, _, cx| this.click_page(tab, id, cx)),
            )
            .into_any_element()
    }

    /// The tooltip of node `id`, over the page.
    fn tip(&self, id: NodeId) -> Option<AnyElement> {
        let says = tooltip_of(self.frame, id)?;
        let d = div()
            .id("rweb-tooltip")
            .test_support()
            .role(Role::Tooltip)
            .aria_label(SharedString::from(says.to_owned()))
            .flex_none()
            .max_w(self.px(320.))
            .my(self.px(4.))
            .px(self.px(8.))
            .py(self.px(4.))
            .rounded(self.px(4.))
            .bg(rgba(0x1818_1bff))
            .text_color(rgba(0xffff_ffff))
            .child(SharedString::from(says.to_owned()));
        let size = self.drawn.size;
        let d = with_text(d, size.length(13.), size);
        let overs = self.drawn.overs.clone();
        // Its margin is part of it, so it is a little off its node.
        let d = div().max_w_full().child(d);
        Some(Layer::tip(id, overs, self.around(), d).into_any_element())
    }

    /// Dialog, popover or menu `id`, which is open, over the page.
    fn layer(&self, tree: &Tree, id: NodeId, overlay: Overlay) -> Option<AnyElement> {
        let n = tree.get(id)?;
        let Draw::Over {
            kind,
            style,
            content,
        } = self.draw(n)
        else {
            return None;
        };
        let mut kids = Vec::with_capacity(n.children().len());
        for &c in n.children() {
            self.node(tree, c, &mut kids);
        }
        let around = self.around();
        let content = self.styled(&content).flex_none().w_full().children(kids);
        let mut d = self
            .styled(&style)
            .id(element_id(n, id))
            .test_support()
            .flex_none()
            .max_w_full()
            .max_h_full()
            .overflow_hidden()
            .shadow(vec![
                BoxShadow::new(px(0.), self.px(2.), rgba(0x0000_0040).into())
                    .blur_radius(self.px(12.)),
            ])
            .child(Area::new(
                AreaId::Node(id),
                Axis::Vertical,
                around.clone(),
                content,
            ));
        if style.background.is_none() {
            d = d.bg(rgba(0xffff_ffff));
        }
        if style.text_color.is_none() {
            d = d.text_color(rgba(0x1818_1bff));
        }
        if let Some(label) = n.props().label() {
            d = d.aria_label(SharedString::from(label.to_owned()));
        }
        let d = in_states(d, &StateLooks::of(n), false);
        // It has the focus when nothing in it can: no key goes to it, and it looks no different.
        let focus = self.focus(n, id);
        let d = match &focus.handle {
            Some(handle) => focus.noted(d.track_focus(&handle.clone().tab_stop(false))),
            None => d,
        };
        let (at, d) = match kind {
            OverlayKind::Dialog => {
                let element = d.role(Role::Dialog);
                let said = Said::Modal;
                (Where::Middle, Told { element, said }.into_any_element())
            }
            OverlayKind::Popover | OverlayKind::Menu => {
                let p = n.props();
                let beside = Where::Beside {
                    anchor: overlay.anchor,
                    side: p.side().unwrap_or(Side::Bottom),
                    align: p.side_align().unwrap_or(SideAlign::Start),
                };
                let role = match kind {
                    OverlayKind::Menu => Role::Menu,
                    _ => Role::Group,
                };
                (beside, d.role(role).into_any_element())
            }
        };
        let overs = self.drawn.overs.clone();
        Some(Layer::new(id, at, overs, around, d).into_any_element())
    }

    /// Node `id` as a button around `kids`; one that is `inert` takes no click.
    fn button(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        inert: bool,
        kids: Vec<AnyElement>,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
        let tab = self.tab;
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .role(match item(tree, id) {
                Some(_) => Role::MenuItem,
                None => Role::Button,
            })
            .when_some(self.named(tree, n, id), |d, name| d.aria_label(name))
            .px(self.px(10.))
            .py(self.px(4.))
            .border(self.line(1.))
            .rounded(self.px(4.))
            .border_color(rgba(0x8a8a_8aff))
            .children(kids);
        if style.background.is_none() {
            d = d.bg(rgba(0xf0f0_f0ff));
        }
        // Still focusable while busy, so the focus is there when it is done.
        let d = self.focus(n, id).on(keyed(d, n), !inert);
        let looks = StateLooks::of(n);
        // A button whose page gave it a background keeps it.
        let darkens = !inert && style.background.is_none();
        if inert {
            return in_states(d.opacity(0.55), &looks, darkens);
        }
        in_states(d, &looks, darkens).cursor_pointer().on_click(
            self.cx
                .listener(move |this, _, _, cx| this.click_page(tab, id, cx)),
        )
    }

    fn link(&self, tree: &Tree, id: NodeId, href: &str, name: Option<SharedString>) -> Link {
        Link {
            window: self.cx.weak_entity(),
            tab: self.tab,
            node: id,
            item: item(tree, id).is_some(),
            href: Rc::from(href),
            name,
            links: self.drawn.links.clone(),
        }
    }

    /// Paragraph or heading `id`: its runs as one text, with each link's box over its words.
    fn text(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        heading: Option<u8>,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
        let runs = runs(tree, id);
        let mut view = TextView::new(
            self.drawn.texts,
            heading,
            runs.iter().map(|r| {
                let looks = tree.get(r.node).map(RunLooks::of).unwrap_or_default();
                let style = [
                    (looks.strong, text_style::STRONG),
                    (looks.emphasis, text_style::EMPHASIS),
                    (looks.code, text_style::CODE),
                    (looks.struck, text_style::STRIKE),
                    (looks.link, text_style::LINK),
                ]
                .iter()
                .filter(|(on, _)| *on)
                .fold(0, |all, (_, style)| all | style);
                (r.text.as_str(), style)
            }),
        )
        // A size of its own is the text's, whatever the level.
        .sized(style.text_px.is_some());
        for (i, r) in runs.iter().enumerate() {
            let (Some(href), Some(link)) = (r.href, tree.get(r.node)) else {
                continue;
            };
            let label = link.props().label().and_then(read_out);
            let name = label.or_else(|| read_out(&r.text));
            let (key, node) = (element_id(link, r.node), r.node);
            let (link, focus) = (self.link(tree, node, href, name), self.focus(link, node));
            view = view.over(i, move |part, size| {
                let d = div().relative().w(size.width).h(size.height);
                if part == 0 {
                    let d = d.id(key.clone()).test_support();
                    link.on(focus.on(d, true)).into_any_element()
                } else {
                    // The rest of a link on several lines: the pointer's, not another link.
                    let part = SharedString::from(format!("rweb-link-{node}-{part}"));
                    link.pointer(d.id(part).test_support()).into_any_element()
                }
            });
        }
        let name: String = runs.iter().map(|r| r.text.as_str()).collect();
        let d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .aria_label(match n.props().label() {
                Some(label) => SharedString::from(label.to_owned()),
                None => SharedString::from(name),
            });
        match heading {
            Some(level) => d.role(Role::Heading).aria_level(usize::from(level)),
            None => d.role(Role::Paragraph),
        }
        .child(self.shown_text(id, Words::Styled(view)))
    }

    /// Picture `id`: its pixels, or its text as long as they are not there.
    fn picture(
        &self,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        src: Option<&str>,
        alt: &str,
    ) -> AnyElement {
        let name = n.props().label().unwrap_or(alt);
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .max_w_full();
        if !name.is_empty() {
            d = d
                .role(Role::Image)
                .aria_label(SharedString::from(name.to_owned()));
        }
        let d = in_states(d, &StateLooks::of(n), false);
        match src.map(|src| self.drawn.images.look(src)) {
            Some(Look::Pixels(image)) => {
                // As wide as it is by itself, and as high as that makes it.
                let wide = self.px(image.size(0).width.0 as f32);
                let image = img(image).w(wide).max_w_full();
                let d = d.child(image.id("rweb-pixels").test_support());
                self.drawn.scrolls.picture(id, d).into_any_element()
            }
            // Its room is not known: its text has it until its bytes are there. That of a picture that
            // has no bytes to come is a text of the page.
            look @ (Some(Look::Coming | Look::Alt) | None) => {
                let alt = Words::plain(alt);
                let alt = match look {
                    Some(_) => alt.element(),
                    None => self.shown_text(id, alt),
                };
                d.child(div().id("rweb-alt").test_support().child(alt))
                    .into_any_element()
            }
        }
    }

    /// Code block `id`, its text as it is written.
    fn code_block(&self, n: &Node, id: NodeId, style: &BoxStyle, code: &str) -> AnyElement {
        let view = TextView::new(self.drawn.texts, None, [(code, text_style::CODE)]);
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .role(Role::Code)
            .aria_label(SharedString::from(
                n.props().label().unwrap_or(code).to_owned(),
            ))
            .px(self.px(10.))
            .py(self.px(8.))
            .rounded(self.px(4.));
        if style.background.is_none() {
            d = d.bg(rgba(0xf4f4_f5ff));
        }
        let words = self.shown_text(id, Words::Styled(view));
        in_states(d.child(words), &StateLooks::of(n), false).into_any_element()
    }

    /// Item list `id`, counted from `start` or with bullets.
    fn items(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        start: Option<u32>,
    ) -> AnyElement {
        let mut items = Vec::with_capacity(n.children().len());
        let mut index = 0;
        for &c in n.children() {
            if self.frame.hides(c) {
                continue;
            }
            let mut item = Vec::with_capacity(1);
            self.node(tree, c, &mut item);
            if !tree
                .get(c)
                .is_some_and(|c| matches!(draw(c), Draw::Item(_)))
            {
                items.extend(item);
                continue;
            }
            let mark = SharedString::from(item_mark(start, index));
            index += 1;
            items.push(self.marked(c, mark, item));
        }
        let d = self
            .block(n, id, style, Role::List)
            .pl(self.px(10.))
            .children(items);
        in_states(d, &StateLooks::of(n), false).into_any_element()
    }

    /// Quote `id` around `kids`.
    fn quote(&self, n: &Node, id: NodeId, style: &BoxStyle, kids: Vec<AnyElement>) -> AnyElement {
        let mut d = self
            .block(n, id, style, Role::Blockquote)
            .border_l(self.line(3.))
            .pl(self.px(12.))
            .children(kids);
        if style.border_color.is_none() {
            d = d.border_color(rgba(LINE));
        }
        in_states(d, &StateLooks::of(n), false).into_any_element()
    }

    /// Table `id`, as wide as its longest row.
    fn table(&self, tree: &Tree, n: &Node, id: NodeId, style: &BoxStyle) -> AnyElement {
        let columns = columns(tree, n);
        let mut rows = Vec::with_capacity(n.children().len());
        for &c in n.children() {
            if self.frame.hides(c) {
                continue;
            }
            match tree.get(c).map(|row| (row, self.draw(row))) {
                Some((row, Draw::TableRow { style, header })) => {
                    let row = self.table_row(tree, row, c, &style, header, columns);
                    rows.push(self.noted(c, row));
                }
                _ => self.node(tree, c, &mut rows),
            }
        }
        let d = self
            .block(n, id, style, Role::Table)
            .border(self.line(1.))
            .border_color(rgba(LINE))
            .children(rows);
        in_states(d, &StateLooks::of(n), false).into_any_element()
    }

    /// Rule `id`: a line across.
    fn rule(&self, n: &Node, id: NodeId, style: &BoxStyle) -> AnyElement {
        let mut d = self
            .block(n, id, style, Role::Splitter)
            .my(self.px(12.))
            .h(self.line(1.));
        if style.background.is_none() {
            d = d.bg(rgba(LINE));
        }
        in_states(d, &StateLooks::of(n), false).into_any_element()
    }

    /// Block `id` of a text, a `role` to assistive technology.
    fn block(
        &self,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        role: Role,
    ) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement + use<> {
        let mut d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .role(role);
        if let Some(label) = n.props().label() {
            d = d.aria_label(SharedString::from(label.to_owned()));
        }
        d
    }

    /// Row `id` of a table of `columns` columns, each as wide as the others: a row with fewer
    /// cells ends with empty ones.
    fn table_row(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        header: bool,
        columns: usize,
    ) -> AnyElement {
        let mut row = self
            .block(n, id, style, Role::Row)
            .flex()
            .flex_row()
            .border_b(self.line(1.))
            .border_color(rgba(LINE));
        if header {
            row = row.font_weight(FontWeight::BOLD);
            if style.background.is_none() {
                row = row.bg(rgba(0xf4f4_f5ff));
            }
        }
        let room = |d: gpui_kit::Div| d.flex_1().min_w_0().px(self.px(8.)).py(self.px(4.));
        let mut drawn = 0;
        for &c in n.children() {
            if self.frame.hides(c) {
                continue;
            }
            let Some(cell) = tree.get(c) else { continue };
            drawn += 1;
            let mut kids = Vec::with_capacity(cell.children().len());
            for &k in cell.children() {
                self.node(tree, k, &mut kids);
            }
            let mut d = room(div());
            if let Draw::Cell { align, .. } = draw(cell) {
                d = match align {
                    TextAlign::Left => d,
                    TextAlign::Center => d.flex().flex_col().items_center(),
                    TextAlign::Right => d.flex().flex_col().items_end(),
                };
            }
            let role = if header {
                Role::ColumnHeader
            } else {
                Role::Cell
            };
            let of = BoxStyle::of(cell.props()).at(self.drawn.size);
            let inside = self.block(cell, c, &of, role).children(kids);
            let inside = in_states(inside, &StateLooks::of(cell), false).into_any_element();
            row = row.child(d.child(self.noted(c, inside)));
        }
        for _ in drawn..columns {
            row = row.child(room(div()));
        }
        in_states(row, &StateLooks::of(n), false).into_any_element()
    }

    /// Box `id` of style `s` around `children`.
    fn page_box(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        s: &BoxStyle,
        children: Vec<AnyElement>,
    ) -> AnyElement {
        let tab = self.tab;
        let d = self.styled(s);
        let p = n.props();
        let clickable = takes_clicks(n);
        let is_item = item(tree, id).is_some();
        let label = match is_item {
            true => self.named(tree, n, id),
            false => p.label().map(|label| SharedString::from(label.to_owned())),
        };
        let looks = StateLooks::of(n);
        // A box with an id is findable by it; a box without one gets its node as its GPUI id
        // only when it needs one (for a label, a click or a state).
        let element_id = match p.key() {
            Some(key) => ElementId::Name(SharedString::from(key.to_owned())),
            None if clickable || label.is_some() || !looks.is_empty() => {
                ElementId::Integer(u64::from(id.get()))
            }
            None => return d.children(children).into_any_element(),
        };
        let mut d = d.id(element_id).test_support().children(children);
        if let Some(label) = label {
            d = d.aria_label(label);
        }
        d = in_states(d, &looks, false);
        if is_item {
            d = d.role(Role::MenuItem);
        }
        if clickable {
            d = self.focus(n, id).on(keyed(d, n), true).on_click(
                self.cx
                    .listener(move |this, _, _, cx| this.click_page(tab, id, cx)),
            );
        }
        d.into_any_element()
    }

    /// Scroll container `id`: its box, and in it `children`, laid out as `content` says, seen
    /// through the room there is.
    #[allow(clippy::too_many_arguments)]
    fn scroll(
        &self,
        n: &Node,
        id: NodeId,
        (style, content): (&BoxStyle, &BoxStyle),
        axis: Axis,
        max_height: Option<f32>,
        children: Vec<AnyElement>,
    ) -> AnyElement {
        let content = self.styled(content).flex_none();
        let content = match axis {
            Axis::Vertical => content.w_full().children(children),
            // Each as wide as it asks to be, and all as high as the highest.
            Axis::Horizontal => content.children(
                children
                    .into_iter()
                    .map(|c| div().flex().flex_none().child(c)),
            ),
        };
        let around = Around {
            scrolls: self.drawn.scrolls.clone(),
            window: self.cx.weak_entity(),
            tab: self.tab,
        };
        let d = self
            .styled(style)
            .id(element_id(n, id))
            .test_support()
            .overflow_hidden()
            .child(Area::new(AreaId::Node(id), axis, around, content));
        let mut d = in_states(d, &StateLooks::of(n), false);
        if let Some(most) = max_height {
            d = d.max_h(px(most));
        }
        if let Some(label) = n.props().label() {
            d = d
                .role(Role::Group)
                .aria_label(SharedString::from(label.to_owned()));
        }
        // The keys scroll what has the focus: a container with nothing in it to have it takes it
        // itself, once there is more in it than shows.
        let stop = self.drawn.scrolls.overflows(id) && !takes_focus_inside(self.frame, n);
        self.focus(n, id).on(d, stop).into_any_element()
    }

    /// Long list `id`: the rows it holds, each at its place, with empty room for the others.
    fn rows(&self, tree: &Tree, n: &Node, id: NodeId, style: &BoxStyle) -> AnyElement {
        let scrolls = self.drawn.scrolls;
        let mut rooms = scrolls.rooms(id).into_iter();
        // The page is asked for the rows it does not hold, or they are said to be missing.
        let asks = rooms.len() > 0;
        let mut kids = Vec::with_capacity(n.children().len() * 2 + 1);
        let mut room = |kids: &mut Vec<AnyElement>| {
            if let Some(room) = rooms.next().filter(|r| *r > Lu::ZERO) {
                kids.push(div().flex_none().h(to_px(room)).into_any_element());
            }
        };
        for &c in n.children() {
            match tree.get(c).map(draw) {
                Some(Draw::Row(..)) => room(&mut kids),
                Some(Draw::Rest(_)) if asks => continue,
                _ => {}
            }
            self.node(tree, c, &mut kids);
        }
        room(&mut kids);
        let d = self
            .styled(style)
            .flex_none()
            .id(element_id(n, id))
            .test_support()
            .role(Role::List)
            .children(kids);
        let mut d = in_states(d, &StateLooks::of(n), false);
        if let Some(label) = n.props().label() {
            d = d.aria_label(SharedString::from(label.to_owned()));
        }
        scrolls
            .list(id, Lu::px(style.border_width), d)
            .into_any_element()
    }

    /// Row `index` of a long list, node `id`, around `children`.
    fn row(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        index: u32,
        children: Vec<AnyElement>,
    ) -> AnyElement {
        let d = self
            .styled(style)
            .flex_none()
            .id(element_id(n, id))
            .test_support()
            .role(Role::ListItem)
            .map(|d| at_place(d, index))
            .children(children);
        let mut d = in_states(d, &StateLooks::of(n), false);
        if let Some(label) = n.props().label() {
            d = d.aria_label(SharedString::from(label.to_owned()));
        }
        let Some(list) = n.parent() else {
            return d.into_any_element();
        };
        if let Some(total) = tree.get(list).and_then(|l| l.props().total_rows()) {
            d = d.aria_size_of_set(total as usize);
        }
        self.drawn.scrolls.row(list, index, d).into_any_element()
    }

    /// Item `id` of a list: its mark, then what is in it.
    fn marked(&self, id: NodeId, mark: SharedString, item: Vec<AnyElement>) -> AnyElement {
        div()
            .id(ElementId::NamedInteger(
                "rweb-item".into(),
                u64::from(id.get()),
            ))
            .role(Role::ListItem)
            .flex()
            .flex_row()
            .gap(self.px(8.))
            .child(div().flex_none().min_w(self.px(14.)).child(mark))
            .child(div().flex_1().min_w_0().children(item))
            .into_any_element()
    }

    /// A box of style `s`, whose lengths are at the size of the tab's texts.
    fn styled(&self, s: &BoxStyle) -> gpui_kit::Div {
        styled(div(), s, self.drawn.size)
    }

    /// The focus of node `id`, which is `n`.
    fn focus(&self, n: &Node, id: NodeId) -> NodeFocus {
        let page = self.frame;
        let inert = self.modal.is_some() && page.controls().is_inert(page.tree(), id);
        NodeFocus {
            node: id,
            size: self.drawn.size,
            looks: StateLooks::of(n).focus,
            handle: self.drawn.focus.get(id).filter(|_| !inert).cloned(),
            has_it: (self.drawn.focused == Some(id)).then(|| self.drawn.scrolls.clone()),
        }
    }
}

/// How a node of the page may hold the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Holds {
    /// Its own element does: another in it may too, and then this one does not.
    Itself,
    /// Its element or one in it, which is no other node's.
    Within,
    /// Its own element does, so that the keys scroll it.
    ToScroll,
}

/// Whether node `n` takes the focus, and how. Text inputs do too: which has it is their
/// fields' to say ([`PageInputs::focused`]).
pub(super) fn holds_focus(n: &Node) -> Option<Holds> {
    match draw(n) {
        Draw::Box(_) if takes_clicks(n) => Some(Holds::Itself),
        Draw::Link { .. }
        | Draw::Button { .. }
        | Draw::Disclosure { .. }
        | Draw::Check { .. }
        | Draw::Option { .. } => Some(Holds::Within),
        Draw::Text(_) if crate::page::link(n).is_some() => Some(Holds::Within),
        Draw::Scroll { .. } => Some(Holds::ToScroll),
        Draw::Over { kind, .. } if kind != OverlayKind::Popover => Some(Holds::Itself),
        _ => None,
    }
}

/// `d` as the row of a list at `index`, the first of which is 0. So it is told, and each platform counts from
/// the number its own programs begin with.
fn at_place<E: StatefulInteractiveElement>(d: E, index: u32) -> E {
    d.aria_position_in_set(index as usize)
}

/// A text of a page that is in no paragraph, in a box of its own.
struct PlainText {
    id: NodeId,
    /// What assistive technology reads there. Nothing where what it is in is called that.
    says: Option<SharedString>,
    text: AnyElement,
}

impl IntoElement for PlainText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PlainText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        // Only what has one is there for assistive technology.
        self.says.as_ref()?;
        Some(ElementId::NamedInteger(
            "rweb-text".into(),
            u64::from(self.id.get()),
        ))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<Role> {
        self.says.as_ref().map(|_| Role::Label)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        if let Some(says) = &self.says {
            node.set_value(says.to_string());
        }
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let text = self.text.request_layout(window, cx);
        (window.request_layout(Style::default(), [text], cx), ())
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
        self.text.prepaint(window, cx);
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
        self.text.paint(window, cx);
    }
}

/// What the tooltip of node `id` of `page` says, if the node is there for the user to point at.
pub(super) fn tooltip_of(page: &PageFrame, id: NodeId) -> Option<&str> {
    let (tree, controls) = (page.tree(), page.controls());
    let n = tree.get(id)?;
    let says = tooltip(n.kind(), n.props())?;
    (controls.is_shown(tree, id) && !controls.is_inert(tree, id)).then_some(says)
}

/// The nodes of `page` that Tab goes through while its dialog `modal` is open, in order: those in it
/// and in what is over it that take the focus.
pub(super) fn stops(page: &PageFrame, modal: NodeId, scrolls: &PageScrolls) -> Vec<NodeId> {
    let tree = page.tree();
    let shown = rweb_view::behaviour::walk(tree, page.hidden()).filter(|(.., shown)| *shown);
    shown
        .filter(|(id, n, ..)| {
            *id != modal
                && !page.controls().is_inert(tree, *id)
                && match draw(n) {
                    Draw::Scroll { .. } => scrolls.overflows(*id) && !takes_focus_inside(page, n),
                    // The options of a list that is disabled are too.
                    Draw::Option { .. } => {
                        let list = n.parent().and_then(|list| tree.get(list));
                        takes_it(n)
                            && !matches!(list.map(draw), Some(Draw::List { disabled: true, .. }))
                    }
                    _ => takes_it(n),
                }
        })
        .map(|(id, ..)| id)
        .collect()
}

/// Whether node `n`, which is shown, can be reached with Tab, a scroll container aside.
fn takes_it(n: &Node) -> bool {
    match draw(n) {
        Draw::Input { disabled, .. }
        | Draw::Disclosure { disabled, .. }
        | Draw::Check { disabled, .. }
        | Draw::Option { disabled, .. } => !disabled,
        Draw::Button {
            disabled, pending, ..
        } => !(disabled || pending),
        // It may have nothing to scroll; and what is over the page has the focus only when nothing
        // in it can.
        Draw::Scroll { .. } | Draw::Over { .. } => false,
        _ => holds_focus(n).is_some(),
    }
}

/// Whether something in `n`, a node of `page`, can be reached with Tab.
fn takes_focus_inside(page: &PageFrame, n: &Node) -> bool {
    let mut inside: Vec<NodeId> = n.children().to_vec();
    while let Some(id) = inside.pop() {
        let Some(n) = page.tree().get(id).filter(|_| !page.hides(id)) else {
            continue;
        };
        // What is over the page is not in what is around it.
        if matches!(
            draw(n),
            Draw::List { disabled: true, .. } | Draw::Over { .. }
        ) {
            continue;
        }
        if takes_it(n) {
            return true;
        }
        inside.extend(n.children());
    }
    false
}

/// The focus of one node: its handle, and what notes where it is drawn while it has it.
#[derive(Clone)]
struct NodeFocus {
    node: NodeId,
    size: TextSize,
    /// What the page declares of the node while it has the focus and the browser shows it.
    looks: StateStyle,
    handle: Option<FocusHandle>,
    has_it: Option<PageScrolls>,
}

impl NodeFocus {
    /// `d` taking the focus, with Tab too when `stop` is set, and drawn so when the keyboard
    /// gave it: with the browser's ring, and what the page declares over it.
    fn on<E>(&self, d: E, stop: bool) -> E
    where
        E: InteractiveElement + ParentElement + Styled,
    {
        let Some(handle) = &self.handle else { return d };
        let handle = handle.clone().tab_index(0).tab_stop(stop);
        let (looks, size) = (self.looks, self.size);
        let d = d.track_focus(&handle);
        self.noted(d.focus_visible(move |s| lay(focus_ring(s, size), &looks)))
    }

    /// A box around `mark`, which takes the focus by itself.
    fn around(&self, mark: impl IntoElement) -> gpui_kit::Div {
        let d = div().child(mark);
        self.noted(match &self.handle {
            Some(handle) => d.track_focus(&handle.clone().tab_stop(false)),
            None => d,
        })
    }

    /// `d` noting where it is drawn while it has the focus.
    fn noted<E: ParentElement + Styled>(&self, d: E) -> E {
        match &self.has_it {
            Some(scrolls) => d.relative().child(scrolls.focused(self.node)),
            None => d,
        }
    }
}

/// How an element the keyboard moved the focus to is drawn. A page can give it another
/// background, and has no style that takes the ring away.
fn focus_ring(s: StyleRefinement, size: TextSize) -> StyleRefinement {
    let ring = BoxShadow::new(px(0.), px(0.), rgba(0x2f6f_ebff).into());
    let ring = ring.spread_radius(px(size.line(2.)));
    s.bg(rgba(0xdbe9_ffff)).shadow(vec![ring])
}

/// By how much a checkbox is larger than the page around it with texts of `size`. Its corners are as round at
/// each size, so one that is much smaller than usual would be a circle, as a radio button is.
fn check_by(size: TextSize) -> f32 {
    const LEAST: f32 = 0.8;
    (LEAST / size.factor()).max(1.0)
}

/// How the toolkit's field of several lines has the room around its text go with texts of `size`: which of the
/// toolkit's sizes it is to have, and how much room it is given besides, at its sides and above and below. The
/// toolkit says that room in pixels for each of these, so of those that have no more than is wanted it is the
/// largest.
fn area_room(size: TextSize) -> (Size, [Pixels; 2]) {
    let has = |like: Size| [like.input_px(), like.input_py()];
    let wanted = has(Size::Medium).map(|room| room * size.factor());
    let is_no_more = |like: &Size| {
        has(*like)
            .iter()
            .zip(&wanted)
            .all(|(has, most)| has <= most)
    };
    let mut all = [Size::Large, Size::Medium, Size::Small].into_iter();
    let like = all.find(is_no_more).unwrap_or(Size::XSmall);
    let [beside, above] = has(like);
    (like, [wanted[0] - beside, wanted[1] - above])
}

/// Which of the sizes the toolkit's switch has is the nearest to a usual one with texts of `size`: it has
/// three and none between them, in pixels.
fn switch_size(size: TextSize) -> Size {
    match size.percent() {
        ..90 => Size::Small,
        90..=110 => Size::Medium,
        _ => Size::Large,
    }
}

/// `d` as it looks under the pointer and pressed, and while the user cannot use it: what the page
/// declares (`looks`), and under it, when it `darkens`, what the browser shows of a button of its
/// own look. How it looks with the focus is [`NodeFocus::on`]'s. The toolkit lays them in the
/// vocabulary's order.
fn in_states<E>(d: E, looks: &StateLooks, darkens: bool) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    let StateLooks {
        always,
        hover,
        pressed,
        ..
    } = *looks;
    let mut d = lay(d, &always);
    if darkens || !hover.is_empty() {
        d = d.hover(move |s| {
            let s = if darkens { s.bg(rgba(0xe2e2_e2ff)) } else { s };
            lay(s, &hover)
        });
    }
    // What is pressed is under the pointer too: the page's background for that stays.
    let darkens = darkens && hover.background.is_none();
    if darkens || !pressed.is_empty() {
        d = d.active(move |s| {
            let s = if darkens { s.bg(rgba(0xd0d0_d0ff)) } else { s };
            lay(s, &pressed)
        });
    }
    d
}

/// `d` with style `s` of a state laid over its own.
fn lay<E: Styled>(mut d: E, s: &StateStyle) -> E {
    if let Some(c) = s.background {
        d = d.bg(rgba(c.rgba()));
    }
    if let Some(c) = s.text_color {
        d = d.text_color(rgba(c.rgba()));
    }
    if let Some(c) = s.border_color {
        d = d.border_color(rgba(c.rgba()));
    }
    if let Some(percent) = s.opacity {
        d = d.opacity(percent as f32 / 100.0);
    }
    d
}

/// [`lay`], while the state holds.
fn lay_if<E: Styled>(d: E, holds: bool, s: &StateStyle) -> E {
    if holds { lay(d, s) } else { d }
}

/// `d`, which the user activates, saying the key that does it, and its tooltip, to assistive
/// technology.
fn keyed<E: StatefulInteractiveElement>(d: E, n: &Node) -> E {
    let d = match tooltip(n.kind(), n.props()) {
        Some(says) => d.aria_description(SharedString::from(says.to_owned())),
        None => d,
    };
    let key = n.props().shortcut().and_then(|s| Shortcut::parse(s).ok());
    let secondary = if cfg!(target_os = "macos") {
        "Meta"
    } else {
        "Control"
    };
    match key {
        Some(key) => d.aria_keyshortcuts(SharedString::from(key.aria(secondary))),
        None => d,
    }
}

/// The GPUI id of node `id`'s element: its author's id, or its node.
fn element_id(n: &Node, id: NodeId) -> ElementId {
    match n.props().key() {
        Some(key) => ElementId::Name(SharedString::from(key.to_owned())),
        None => ElementId::Integer(u64::from(id.get())),
    }
}

/// `d` with box style `s`, which is that of a page whose texts are of `size`.
fn styled(mut d: gpui_kit::Div, s: &BoxStyle, size: TextSize) -> gpui_kit::Div {
    match s.flow {
        Flow::Block => {}
        Flow::Row => d = d.flex().flex_row(),
        Flow::Column => d = d.flex().flex_col(),
    }
    let [t, r, b, l] = s.padding;
    d = d.pt(px(t)).pr(px(r)).pb(px(b)).pl(px(l));
    if s.gap > 0.0 {
        d = d.gap(px(s.gap));
    }
    if s.grow {
        d = d.flex_1();
    }
    if s.full_width {
        d = d.w_full();
    }
    if s.full_height {
        d = d.h_full();
    }
    if s.center_items {
        d = d.items_center();
    }
    match s.justify {
        Some(Justify::Between) => d = d.justify_between(),
        Some(Justify::Center) => d = d.justify_center(),
        None => {}
    }
    if let Some(text) = s.text_px {
        d = with_text(d, text, size);
    }
    if s.bold {
        d = d.font_weight(FontWeight::BOLD);
    }
    if s.border_width > 0.0 {
        d = d.border(px(s.border_width));
    }
    if s.radius > 0.0 {
        d = d.rounded(px(s.radius));
    }
    if s.pointer {
        d = d.cursor_pointer();
    }
    if let Some(c) = s.background {
        d = d.bg(rgba(c));
    }
    if let Some(c) = s.text_color {
        d = d.text_color(rgba(c));
    }
    if let Some(c) = s.border_color {
        d = d.border_color(rgba(c));
    }
    d
}

/// What assistive technology reads of a `text` that is in no paragraph: nothing while there is nothing in it.
fn read_out(text: &str) -> Option<SharedString> {
    (!text.trim().is_empty()).then(|| SharedString::from(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text that is in no paragraph is one more thing to assistive technology.
    #[test]
    fn a_text_in_no_paragraph_is_read() {
        let of = |says: Option<&str>| PlainText {
            id: NodeId::new(7).unwrap(),
            says: says.map(|says| SharedString::from(says.to_owned())),
            text: div().into_any_element(),
        };
        let text = of(Some("12 orders"));
        assert!(text.id().is_some());
        assert_eq!(text.a11y_role(), Some(Role::Label));
        let mut node = accesskit::Node::new(Role::Label);
        text.write_a11y_info(&mut node);
        assert_eq!(node.value(), Some("12 orders"));
        // One that says nothing yet is nothing.
        assert_eq!(
            [" 12 ", " ", ""].map(|says| read_out(says).is_some()),
            [true, false, false]
        );
        // In a button that is called so there is no other thing.
        let text = of(None);
        assert_eq!((text.id(), text.a11y_role()), (None, None));
    }

    #[test]
    fn the_first_row_of_a_list_is_not_told_as_its_second() {
        let row = at_place(div().id("row").role(Role::ListItem), 0);
        let mut node = accesskit::Node::new(Role::ListItem);
        row.write_a11y_info(&mut node);
        assert_eq!(node.position_in_set(), Some(0));
    }

    /// What the toolkit says in pixels, and what nobody can see in a test of the window: a ring is a shadow.
    #[test]
    fn a_ring_and_what_the_toolkit_has_in_pixels_go_with_the_size() {
        let at = |percent| TextSize::of_percent(percent).unwrap();
        let ring = |percent| {
            let style = focus_ring(StyleRefinement::default(), at(percent));
            style.box_shadow.unwrap()[0].spread_radius
        };
        assert_eq!([50, 100, 175].map(ring), [px(1.), px(2.), px(3.5)]);
        assert_eq!(
            [50, 80, 100, 200].map(|percent| check_by(at(percent))),
            [1.6, 1., 1., 1.]
        );
        for size in TextSize::all() {
            let (like, [beside, above]) = area_room(size);
            let room = [like.input_px() + beside, like.input_py() + above];
            assert_eq!(room, [px(10.) * size.factor(), px(8.) * size.factor()]);
            assert!(beside >= px(0.) && above >= px(0.), "{size}");
        }
        assert_eq!(area_room(TextSize::NORMAL), (Size::Medium, [px(0.); 2]));
        let switches = [50, 80, 90, 110, 125, 200].map(|percent| switch_size(at(percent)));
        let (small, medium, large) = (Size::Small, Size::Medium, Size::Large);
        assert_eq!(switches, [small, small, medium, medium, large, large]);
    }
}
