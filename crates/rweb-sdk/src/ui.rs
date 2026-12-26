//! Interactive elements: the types an interactive page is written against.
//!
//! In the browser an interactive page runs as its guest module: the app's crate compiled to
//! WebAssembly against these same types. Natively and in the guest they are a small retained
//! element tree with keyed state:
//!
//! - [`div`], [`h_flex`] and [`v_flex`] build a [`Div`]: an id, an accessible label, children,
//!   a click handler and style names;
//! - [`form`], [`button`], [`text_input`], [`text_area`], [`checkbox`], [`switch`],
//!   [`radio_group`] and [`select`] build the controls, the same [`Div`] with a value, the
//!   properties of its kind and handlers for what the user does ([`Div::on_input`],
//!   [`Div::on_change`], [`Div::on_submit`]). The browser owns what the user is typing: a
//!   page's value is its answer, written only where the user has not changed it since
//!   (`docs/VIEW.md`, section 14);
//! - [`paragraph`] and [`heading`] hold text: strings and the runs [`strong`], [`emphasis`],
//!   [`code`] and [`link`], which flow and wrap as one text; [`image`] shows an image, and
//!   [`link_box`] is a box that leads somewhere as a whole. A link is declared, not handled:
//!   the browser follows it, and no code of the page runs (`docs/VIEW.md`, section 15);
//! - [`scroll`] is a box whose content scrolls inside it, and [`list`] a list of many rows that
//!   holds only some of them: the browser says which it needs ([`Div::on_viewport`]). Where
//!   anything is scrolled to is the browser's alone (`docs/VIEW.md`, section 16);
//! - what the browser does by itself, with no code of the page and no request, is declared
//!   (`docs/VIEW.md`, section 17): how a node looks while hovered, focused, pressed or disabled
//!   ([`Div::hover`] and the like), a button that shows and hides another node
//!   ([`disclosure`]), how long a text input waits before it reports ([`Div::quiet_time`]),
//!   and the key that activates a node ([`Div::shortcut`]);
//! - [`dialog`], [`popover`] and [`menu`] are shown over the page while the [`disclosure`] that
//!   names them is open. The browser opens, places, walks and closes them, and minds the focus;
//!   the page is told only if it asks (`docs/VIEW.md`, section 18). It shows a [`Div::tooltip`] by
//!   itself too;
//! - [`Window::use_keyed_state`] keeps an [`Entity`] per key across renders;
//! - [`Entity::read`] and [`Entity::update`] reach its value; [`Context::notify`] asks for a
//!   render;
//! - [`App::spawn`] starts an async task; a detached task waits in the app for the embedder,
//!   which takes it with [`App::take_spawned`] and drives it on its own executor.
//!
//! A page has exactly this surface, and nothing else from a UI toolkit: no clipboard and no URL
//! opening, which are capabilities ([`crate::caps`]), and no clock of its own: the browser calls
//! it again after a time ([`crate::timer`]).

use std::any::Any;
use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use rweb_view::Producer;
use rweb_view::vocab::State;
pub use rweb_view::vocab::{Side, SideAlign};

use crate::scene::Color;

pub use rweb_view::behaviour::StateStyle;

/// A future the app keeps for the embedder.
pub type LocalTask = Pin<Box<dyn Future<Output = ()>>>;

/// What an [`App`] and its handles share.
#[doc(hidden)]
#[derive(Default)]
pub struct AppInner {
    spawned: RefCell<Vec<LocalTask>>,
    notified: Cell<bool>,
}

/// The app context a page and its event handlers receive.
#[derive(Default)]
pub struct App {
    inner: Rc<AppInner>,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App")
            .field("spawned", &self.inner.spawned.borrow().len())
            .field("notified", &self.inner.notified.get())
            .finish()
    }
}

impl App {
    /// An app with no tasks.
    pub fn new() -> App {
        App::default()
    }

    /// Starts `f` as a task. It runs once the task is [detached](Task::detach) and the embedder
    /// drives it; dropping the task cancels it.
    pub fn spawn<F>(&self, f: F) -> Task
    where
        F: AsyncFnOnce(&mut AsyncApp) + 'static,
    {
        let mut cx = AsyncApp {
            inner: self.inner.clone(),
        };
        Task {
            future: Some(Box::pin(async move { f(&mut cx).await })),
            app: self.inner.clone(),
        }
    }

    /// The detached tasks waiting to be driven, in the order they were detached.
    pub fn take_spawned(&self) -> Vec<LocalTask> {
        std::mem::take(&mut *self.inner.spawned.borrow_mut())
    }

    /// Whether anything asked for a render since the last call.
    pub fn take_notified(&self) -> bool {
        self.inner.notified.replace(false)
    }
}

/// The app context an async task receives.
pub struct AsyncApp {
    inner: Rc<AppInner>,
}

impl fmt::Debug for AsyncApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AsyncApp")
    }
}

impl AsyncApp {
    /// Starts another task, as [`App::spawn`] does.
    pub fn spawn<F>(&self, f: F) -> Task
    where
        F: AsyncFnOnce(&mut AsyncApp) + 'static,
    {
        App {
            inner: self.inner.clone(),
        }
        .spawn(f)
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::App {}
    impl Sealed for super::AsyncApp {}
    impl<T> Sealed for super::Context<'_, T> {}
}

/// A context an [`Entity`] can be updated through: [`App`], [`AsyncApp`] or [`Context`].
pub trait AppContext: sealed::Sealed {
    #[doc(hidden)]
    fn app_inner(&self) -> &Rc<AppInner>;
}

impl AppContext for App {
    fn app_inner(&self) -> &Rc<AppInner> {
        &self.inner
    }
}

impl AppContext for AsyncApp {
    fn app_inner(&self) -> &Rc<AppInner> {
        &self.inner
    }
}

impl<T> AppContext for Context<'_, T> {
    fn app_inner(&self) -> &Rc<AppInner> {
        self.inner
    }
}

/// What an [`Entity::update`] closure receives besides the value.
pub struct Context<'a, T> {
    inner: &'a Rc<AppInner>,
    _entity: PhantomData<fn(&mut T)>,
}

impl<T> fmt::Debug for Context<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Context")
    }
}

impl<T> Context<'_, T> {
    /// Asks for a render.
    pub fn notify(&mut self) {
        self.inner.notified.set(true);
    }

    /// Starts a task, as [`App::spawn`] does.
    pub fn spawn<F>(&self, f: F) -> Task
    where
        F: AsyncFnOnce(&mut AsyncApp) + 'static,
    {
        App {
            inner: self.inner.clone(),
        }
        .spawn(f)
    }
}

/// A started task. [`detach`](Task::detach) it to let it run; dropping it cancels it.
#[must_use = "a task that is not detached is cancelled when dropped"]
pub struct Task {
    future: Option<LocalTask>,
    app: Rc<AppInner>,
}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Task")
    }
}

impl Task {
    /// Lets the task run on its own.
    pub fn detach(mut self) {
        if let Some(future) = self.future.take() {
            self.app.spawned.borrow_mut().push(future);
        }
    }
}

/// A value kept across renders, shared by the handlers that hold it.
pub struct Entity<T> {
    value: Rc<RefCell<T>>,
}

impl<T> Clone for Entity<T> {
    fn clone(&self) -> Self {
        Entity {
            value: self.value.clone(),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for Entity<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Entity")
            .field(&*self.value.borrow())
            .finish()
    }
}

impl<T: 'static> Entity<T> {
    /// The value.
    pub fn read<'a>(&'a self, _cx: &'a App) -> Ref<'a, T> {
        self.value.borrow()
    }

    /// Changes the value; `f` also receives a [`Context`] to [notify](Context::notify) through.
    pub fn update<C: AppContext, R>(
        &self,
        cx: &mut C,
        f: impl FnOnce(&mut T, &mut Context<'_, T>) -> R,
    ) -> R {
        let mut context = Context {
            inner: cx.app_inner(),
            _entity: PhantomData,
        };
        f(&mut self.value.borrow_mut(), &mut context)
    }
}

/// The window a page renders into: it keeps the page's keyed state.
#[derive(Default)]
pub struct Window {
    keyed: HashMap<String, Rc<dyn Any>>,
}

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Window")
            .field("keyed", &self.keyed.len())
            .finish()
    }
}

impl Window {
    /// A window with no state.
    pub fn new() -> Window {
        Window::default()
    }

    /// The state kept under `key`, made with `init` on first use (or when the kept value has
    /// another type).
    pub fn use_keyed_state<T: 'static>(
        &mut self,
        key: impl Into<String>,
        cx: &mut App,
        init: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> Entity<T> {
        let key = key.into();
        if let Some(kept) = self.keyed.get(&key)
            && let Ok(value) = kept.clone().downcast::<RefCell<T>>()
        {
            return Entity { value };
        }
        let value = Rc::new(RefCell::new(init(self, cx)));
        self.keyed.insert(key, value.clone());
        Entity { value }
    }
}

/// The event a click handler receives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickEvent;

pub(crate) type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// What an input handler receives: a text input's value as the user left it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    /// The value.
    pub value: String,
}

/// What a change handler receives: a checkbox's or switch's new state, or the option the user
/// chose in a radio group or select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeEvent {
    /// A checkbox or switch, on or off.
    Checked(bool),
    /// A radio group or select: the chosen option's value.
    Chosen(Option<String>),
}

/// What a submit handler receives: every named control of the form, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubmitEvent {
    /// Each control's name and state.
    pub fields: Vec<(String, FieldValue)>,
}

/// One control's state in a [`SubmitEvent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
    /// A text input's text.
    Text(String),
    /// A checkbox or switch.
    Checked(bool),
    /// A radio group or select.
    Chosen(Option<String>),
}

impl SubmitEvent {
    fn get(&self, name: &str) -> Option<&FieldValue> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// The text of text input `name`.
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            FieldValue::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Whether checkbox or switch `name` is on.
    pub fn checked(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            FieldValue::Checked(c) => Some(*c),
            _ => None,
        }
    }

    /// The option chosen in radio group or select `name`.
    pub fn chosen(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            FieldValue::Chosen(c) => c.as_deref(),
            _ => None,
        }
    }
}

/// What a viewport handler receives: the rows a [`list`] should hold for what the user sees of
/// it, and some around them. A page keeps it as its state, and holds those rows at its next
/// render ([`ViewportEvent::rows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewportEvent {
    /// The first row, counted from 0.
    pub first: u32,
    /// The last row (it is one of them).
    pub last: u32,
}

impl ViewportEvent {
    /// The first `rows` rows (at least one): what a list may hold before the browser said
    /// what it needs.
    pub fn start(rows: u32) -> Self {
        Self {
            first: 0,
            last: rows.saturating_sub(1),
        }
    }

    /// The rows to hold of a list that has `total`: the list may have changed since the browser
    /// asked, and a row past its end cannot be drawn.
    pub fn rows(&self, total: u32) -> std::ops::Range<u32> {
        let end = self.last.saturating_add(1).min(total);
        self.first.min(end)..end
    }
}

pub(crate) type ViewportHandler = Rc<dyn Fn(&ViewportEvent, &mut Window, &mut App)>;
pub(crate) type InputHandler = Rc<dyn Fn(&InputEvent, &mut Window, &mut App)>;
pub(crate) type ChangeHandler = Rc<dyn Fn(&ChangeEvent, &mut Window, &mut App)>;
pub(crate) type SubmitHandler = Rc<dyn Fn(&SubmitEvent, &mut Window, &mut App)>;

/// When a text input tells its page what the user typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Report {
    /// Only with its form's submit.
    #[default]
    Submit,
    /// When the user is done: the focus leaves it, or Enter.
    Done,
    /// At each edit.
    Edit,
}

/// What element a [`Div`] is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A box.
    #[default]
    Box,
    /// A form.
    Form,
    /// A button.
    Button,
    /// A single-line text input.
    TextInput,
    /// A multi-line text input.
    TextArea,
    /// A checkbox.
    Checkbox,
    /// A switch.
    Switch,
    /// A group of radio choices.
    RadioGroup,
    /// A select.
    Select,
    /// An option of a radio group or select.
    Option,
    /// A paragraph.
    Paragraph,
    /// A heading.
    Heading,
    /// A run of strong text.
    Strong,
    /// A run of emphasized text.
    Emphasis,
    /// A run of code.
    Code,
    /// A run of text that is a link.
    Link,
    /// An image.
    Image,
    /// A box that is a link.
    LinkBox,
    /// A button that shows and hides another node.
    Disclosure,
    /// A box whose content scrolls inside it.
    Scroll,
    /// A list that holds some of its rows.
    List,
    /// A row of a list.
    Row,
    /// What a list says of the rows it does not hold.
    ListRest,
    /// What is shown over the page, and answered before the rest of it is used.
    Dialog,
    /// What is shown over the page beside a node.
    Popover,
    /// A popover of items, walked with the keys.
    Menu,
}

impl Kind {
    /// Whether its children are runs of one text.
    pub(crate) fn holds_runs(self) -> bool {
        matches!(self, Kind::Paragraph | Kind::Heading)
    }
}

/// The properties of an element besides its box's: a control's, a text's, an image's, and what
/// any element declares for the browser to carry out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlProps {
    pub(crate) name: Option<String>,
    /// A text input's text, an option's label, a run's text or an image's alternative text.
    pub(crate) text: String,
    /// A list's chosen option, or an option's value.
    pub(crate) value: Option<String>,
    pub(crate) checked: bool,
    pub(crate) disabled: bool,
    pub(crate) read_only: bool,
    pub(crate) required: bool,
    pub(crate) placeholder: Option<String>,
    pub(crate) max_length: Option<u32>,
    pub(crate) pending: bool,
    pub(crate) submits: bool,
    pub(crate) report: Report,
    /// Where a link leads, or an image's bytes are, as written.
    pub(crate) url: Option<String>,
    /// A heading's level.
    pub(crate) level: Option<u32>,
    /// An image's width and height, in pixels.
    pub(crate) size: Option<(u32, u32)>,
    /// A text input's quiet time, in milliseconds.
    pub(crate) quiet_time: Option<u32>,
    /// The id of the node a disclosure shows and hides.
    pub(crate) toggles: Option<String>,
    /// What any element, a box too, declares of its look in a state.
    pub(crate) states: Vec<(State, StateStyle)>,
    /// The key that activates any element that takes a press, a box too.
    pub(crate) shortcut: Option<String>,
    /// What the browser shows beside any element that takes a press, a box too.
    pub(crate) tooltip: Option<String>,
    /// A scroll container scrolls from side to side.
    pub(crate) horizontal: bool,
    /// The most a scroll container is high, in pixels.
    pub(crate) max_height: Option<u16>,
    /// How many rows a list has, and about how high one is, in pixels.
    pub(crate) rows: Option<(u32, u32)>,
    /// Which of its list's rows a row is.
    pub(crate) index: Option<u32>,
    /// Where a list's other rows are, and what that link says.
    pub(crate) more: Option<(String, String)>,
    /// The id of the node a popover or menu is beside, where of it, and along it.
    pub(crate) anchor: Option<String>,
    pub(crate) side: Option<Side>,
    pub(crate) side_align: Option<SideAlign>,
    /// A dialog that Escape does not close.
    pub(crate) must_answer: bool,
    /// A button that closes the dialog, popover or menu it is in.
    pub(crate) closes: bool,
}

/// A box: children, an id, a label, a click handler and styles; or a control, with its
/// properties and handlers.
#[derive(Clone, Default)]
pub struct Div {
    kind: &'static str,
    element: Kind,
    id: Option<String>,
    label: Option<String>,
    styles: Vec<String>,
    children: Vec<AnyElement>,
    on_click: Option<ClickHandler>,
    control: Box<ControlProps>,
    on_input: Option<InputHandler>,
    on_change: Option<ChangeHandler>,
    on_submit: Option<SubmitHandler>,
    on_viewport: Option<ViewportHandler>,
    /// What a list has the producer of its page's batches do, at the reader's level
    /// ([`Producer::shorten_rows`]). It comes with the list, so the module of pages that have none
    /// does not hold it.
    pub(crate) shorten_rows: Option<fn(&mut Producer, u32)>,
}

impl fmt::Debug for Div {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Div")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("label", &self.label)
            .field("styles", &self.styles)
            .field("children", &self.children)
            .field("on_click", &self.on_click.is_some())
            .field("element", &self.element)
            .field("control", &self.control)
            .finish_non_exhaustive()
    }
}

/// A box.
pub fn div() -> Div {
    Div {
        kind: "div",
        ..Div::default()
    }
}

/// A box laying out its children in a row.
pub fn h_flex() -> Div {
    Div {
        kind: "h_flex",
        ..Div::default()
    }
}

/// A box laying out its children in a column.
pub fn v_flex() -> Div {
    Div {
        kind: "v_flex",
        ..Div::default()
    }
}

fn control(element: Kind, kind: &'static str) -> Div {
    Div {
        kind,
        element,
        ..Div::default()
    }
}

/// A form: its named controls are submitted together ([`Div::on_submit`]), by a submitting
/// button ([`Div::submit`]) or Enter in a single-line input. It lays out its children in a
/// column.
pub fn form() -> Div {
    control(Kind::Form, "v_flex")
}

/// A button: clicked ([`Div::on_click`]), or submitting its form ([`Div::submit`]). Its
/// children are its label.
pub fn button() -> Div {
    control(Kind::Button, "div")
}

/// A single-line text input, holding `value`.
pub fn text_input(value: impl Into<String>) -> Div {
    let mut d = control(Kind::TextInput, "div");
    d.control.text = value.into();
    d
}

/// A multi-line text input, holding `value`.
pub fn text_area(value: impl Into<String>) -> Div {
    let mut d = control(Kind::TextArea, "div");
    d.control.text = value.into();
    d
}

/// A checkbox, on when `checked`. Its children are its label.
pub fn checkbox(checked: bool) -> Div {
    let mut d = control(Kind::Checkbox, "h_flex");
    d.control.checked = checked;
    d
}

/// A switch, on when `checked`. Its children are its label.
pub fn switch(checked: bool) -> Div {
    let mut d = control(Kind::Switch, "h_flex");
    d.control.checked = checked;
    d
}

/// A group of radio choices ([`Div::option`]), with `chosen` chosen.
pub fn radio_group(chosen: Option<&str>) -> Div {
    let mut d = control(Kind::RadioGroup, "v_flex");
    d.control.value = chosen.map(str::to_owned);
    d
}

/// A select of options ([`Div::option`]), with `chosen` chosen (the first when `None`).
pub fn select(chosen: Option<&str>) -> Div {
    let mut d = control(Kind::Select, "div");
    d.control.value = chosen.map(str::to_owned);
    d
}

/// A paragraph. Its children are strings and runs ([`strong`], [`emphasis`], [`code`],
/// [`link`]), which flow and wrap as one text; nothing else may be inside it. The box's gap
/// around it is the space before and after it.
pub fn paragraph() -> Div {
    control(Kind::Paragraph, "div")
}

/// A heading of `level` (1 to 6; a page with another one is not drawn). Its children are
/// strings and runs, as a [`paragraph`]'s.
pub fn heading(level: u32) -> Div {
    let mut d = control(Kind::Heading, "div");
    d.control.level = Some(level);
    d
}

fn run(element: Kind, text: impl Into<String>) -> Div {
    let mut d = control(element, "div");
    d.control.text = text.into();
    d
}

/// A run of strong text, in a [`paragraph`] or [`heading`].
pub fn strong(text: impl Into<String>) -> Div {
    run(Kind::Strong, text)
}

/// A run of emphasized text, in a [`paragraph`] or [`heading`].
pub fn emphasis(text: impl Into<String>) -> Div {
    run(Kind::Emphasis, text)
}

/// A run of code, in a [`paragraph`] or [`heading`].
pub fn code(text: impl Into<String>) -> Div {
    run(Kind::Code, text)
}

/// A run of text that leads to `href`, in a [`paragraph`] or [`heading`]. The browser follows
/// it as it follows a document's link; no code of the page runs, and a click handler on it is
/// never called. `href` is relative, or an `http`, `https` or `mailto` URL (what a URL cannot
/// hold is encoded); a page with any other is not drawn.
pub fn link(href: impl Into<String>, text: impl Into<String>) -> Div {
    let mut d = run(Kind::Link, text);
    d.control.url = Some(href.into());
    d
}

/// A box that leads, as a whole, to `href`: a card. See [`link`]. Nothing the user acts on (a
/// control, a button, another link, a box with a click handler) may be inside it.
pub fn link_box(href: impl Into<String>) -> Div {
    let mut d = control(Kind::LinkBox, "div");
    d.control.url = Some(href.into());
    d
}

/// The image at `src`, `width` by `height` pixels: its box has that size before its bytes
/// arrive, and shows `alt`, the text that stands for it, if they do not. `alt` is empty for an
/// image that only decorates. `src` is a URL as [`link`]'s; a browser loads it from the page's
/// own origin.
pub fn image(src: impl Into<String>, width: u32, height: u32, alt: impl Into<String>) -> Div {
    let mut d = run(Kind::Image, alt);
    d.control.url = Some(src.into());
    d.control.size = Some((width, height));
    d
}

/// A button that shows and hides the element with id `toggles`, shown at first when `open`: the
/// browser does it, and the page is told only when it asks ([`Div::report`] with
/// [`Report::Edit`], then [`Div::on_change`]). Its children are its label. What it toggles is
/// elsewhere in the page, not around it; a browser that does not know disclosures shows it.
pub fn disclosure(toggles: impl Into<String>, open: bool) -> Div {
    let mut d = control(Kind::Disclosure, "div");
    d.control.toggles = Some(toggles.into());
    d.control.checked = open;
    d
}

/// The opaque color `0xRRGGBB`, for a [`StateStyle`].
pub fn rgb(hex: u32) -> rweb_view::Color {
    rgba(hex << 8 | 0xff)
}

/// The color `0xRRGGBBAA`, for a [`StateStyle`].
pub fn rgba(hex: u32) -> rweb_view::Color {
    rweb_view::Color::from_rgba(hex)
}

/// A box whose content scrolls inside it: up and down once it is higher than
/// [`Div::max_height`], or from side to side ([`Div::horizontal`]). The browser scrolls it, and
/// the page is not told.
pub fn scroll() -> Div {
    control(Kind::Scroll, "div")
}

/// A list of `total` rows, each about `row_height` pixels high, that holds only some of them:
/// its children are [`row`]s, in order. It scrolls with the page, or with the [`scroll`] box it
/// is in; the browser leaves room for the rows it does not hold, and asks for those it needs
/// ([`Div::on_viewport`]).
///
/// Its rows are one below the other, whatever its style says; the room around and between
/// them is theirs. Where only the rows it holds can be shown (without scripts, or in a browser
/// that does not know lists), it says so after them: how many it has in all, and
/// [`Div::more`]'s link, or what the page put in a [`list_rest`].
pub fn list(total: u32, row_height: u32) -> Div {
    let mut d = control(Kind::List, "div");
    d.control.rows = Some((total, row_height));
    d.shorten_rows = Some(Producer::shorten_rows);
    d
}

/// Row `index` of a [`list`], counted from 0: a box. One with an id is the same row at another
/// index; without one, a row is the row at its index.
pub fn row(index: u32) -> Div {
    let mut d = control(Kind::Row, "div");
    d.control.index = Some(index);
    d
}

/// What a [`list`] says, after its rows, where only those it holds are shown: in place of the
/// text a list writes itself.
pub fn list_rest() -> Div {
    control(Kind::ListRest, "div")
}

/// A dialog: shown over the page, in its middle, while the [`disclosure`] that names its id is
/// open, and nothing else of the page can be used meanwhile. The focus goes to the first thing in
/// it that takes it, stays inside, and goes back when the dialog closes: with Escape, unless it
/// must be answered ([`Div::must_answer`]), with a button that closes it ([`Div::closes`]), or
/// when the page renders the disclosure closed. Name it: [`Div::aria_label`].
///
/// A browser that does not know dialogs shows it where it is in the page, as whatever else a
/// disclosure shows and hides.
pub fn dialog() -> Div {
    control(Kind::Dialog, "v_flex")
}

/// A popover: shown over the page beside what opens it, or its [`Div::anchor`], while the
/// [`disclosure`] that names its id is open. The browser places it ([`Div::side`]), and closes it
/// on Escape, on a press outside it, and when what it is beside goes out of sight. The page can
/// be used meanwhile, and the focus stays where it is. Otherwise as a [`dialog`].
pub fn popover() -> Div {
    control(Kind::Popover, "v_flex")
}

/// A menu: a [`popover`] whose children the focus goes to and the arrows, Home, End and first
/// letters walk: buttons, links, checkboxes, and disclosures that open a dialog or one menu more.
/// Activating one closes it.
pub fn menu() -> Div {
    control(Kind::Menu, "v_flex")
}

macro_rules! styles {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` style.")]
            pub fn $name(mut self) -> Div {
                self.styles.push(stringify!($name).to_owned());
                self
            }
        )*
    };
}

macro_rules! color_styles {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` style, with a color.")]
            pub fn $name(mut self, color: Color) -> Div {
                self.styles.push(format!(
                    "{}({}, {}, {}, {})",
                    stringify!($name),
                    color.r,
                    color.g,
                    color.b,
                    color.a
                ));
                self
            }
        )*
    };
}

impl Div {
    /// Names the box, for handlers and for finding it.
    pub fn id(mut self, id: impl Into<String>) -> Div {
        self.id = Some(id.into());
        self
    }

    /// Its accessible label.
    pub fn aria_label(mut self, label: impl Into<String>) -> Div {
        self.label = Some(label.into());
        self
    }

    /// Adds a child. Strings one after the other in a paragraph or heading are one run.
    pub fn child(mut self, child: impl IntoElement) -> Div {
        self.push(child.into_any_element());
        self
    }

    /// Adds children, as [`Div::child`] does each.
    pub fn children<E: IntoElement>(mut self, children: impl IntoIterator<Item = E>) -> Div {
        for c in children {
            self.push(c.into_any_element());
        }
        self
    }

    fn push(&mut self, child: AnyElement) {
        if let AnyElement::Text(more) = &child
            && self.element.holds_runs()
            && let Some(AnyElement::Text(text)) = self.children.last_mut()
        {
            text.push_str(more);
            return;
        }
        self.children.push(child);
    }

    /// Names the control within its form: what its submit calls it.
    pub fn name(mut self, name: impl Into<String>) -> Div {
        self.control.name = Some(name.into());
        self
    }

    /// Adds an option with `value`, shown as `label`, to a radio group or select.
    pub fn option(mut self, value: impl Into<String>, label: impl Into<String>) -> Div {
        let mut o = control(Kind::Option, "div");
        o.control.value = Some(value.into());
        o.control.text = label.into();
        self.children.push(AnyElement::Div(o));
        self
    }

    /// The control does not take the focus or input, and a button does not click.
    pub fn disabled(mut self, disabled: bool) -> Div {
        self.control.disabled = disabled;
        self
    }

    /// The text input cannot be changed, only read and selected.
    pub fn read_only(mut self, read_only: bool) -> Div {
        self.control.read_only = read_only;
        self
    }

    /// The control must be filled in before its form is submitted (shown, not checked:
    /// the page checks what it gets).
    pub fn required(mut self) -> Div {
        self.control.required = true;
        self
    }

    /// The text a text input shows while it is empty.
    pub fn placeholder(mut self, text: impl Into<String>) -> Div {
        self.control.placeholder = Some(text.into());
        self
    }

    /// The most characters the user can type into a text input.
    pub fn max_length(mut self, chars: u32) -> Div {
        self.control.max_length = Some(chars);
        self
    }

    /// The button is busy: shown so, and not clickable.
    pub fn pending(mut self, pending: bool) -> Div {
        self.control.pending = pending;
        self
    }

    /// The button submits its form.
    pub fn submit(mut self) -> Div {
        self.control.submits = true;
        self
    }

    /// When the text input reports what the user typed to [`Div::on_input`]; or, with
    /// [`Report::Edit`], that a [`disclosure`] reports to [`Div::on_change`].
    pub fn report(mut self, report: Report) -> Div {
        self.control.report = report;
        self
    }

    /// A text input that reports each edit ([`Report::Edit`]) reports once the user has not typed
    /// for `time`, and at once when they leave the input, press Enter or submit: the browser
    /// waits, not the page. At most [`rweb_view::vocab::MAX_QUIET_TIME`] milliseconds; a page
    /// with a longer one is not drawn.
    pub fn quiet_time(mut self, time: Duration) -> Div {
        self.control.quiet_time = Some(u32::try_from(time.as_millis()).unwrap_or(u32::MAX));
        self
    }

    /// The dialog is answered with what is in it: Escape does not close it, and the page says
    /// how it can be left. The browser's own ways out of the page stay.
    pub fn must_answer(mut self) -> Div {
        self.control.must_answer = true;
        self
    }

    /// The button closes the [`dialog`], [`popover`] or [`menu`] it is in when it is activated,
    /// whatever else it does ([`Div::on_click`], [`Div::submit`]). One that does nothing else
    /// tells the page nothing.
    pub fn closes(mut self) -> Div {
        self.control.closes = true;
        self
    }

    /// The id of the element a [`popover`] or [`menu`] is beside, when that is not the
    /// [`disclosure`] that opens it.
    pub fn anchor(mut self, id: impl Into<String>) -> Div {
        self.control.anchor = Some(id.into());
        self
    }

    /// Which side of its anchor a [`popover`] or [`menu`] is on, where there is room: below it
    /// otherwise.
    pub fn side(mut self, side: Side) -> Div {
        self.control.side = Some(side);
        self
    }

    /// Where along that side a [`popover`] or [`menu`] is: at its start otherwise.
    pub fn side_align(mut self, align: SideAlign) -> Div {
        self.control.side_align = Some(align);
        self
    }

    /// How its look differs while the pointer is over it, such as
    /// `.hover(|s| s.bg(rgb(0xeeeeee)))`. The browser applies it, and the page is not told.
    pub fn hover(self, style: impl FnOnce(StateStyle) -> StateStyle) -> Div {
        self.look(State::Hover, style)
    }

    /// How its look differs while the pointer is pressed on it.
    pub fn pressed(self, style: impl FnOnce(StateStyle) -> StateStyle) -> Div {
        self.look(State::Pressed, style)
    }

    /// How its look differs while it has the keyboard focus, where the browser shows the focus.
    pub fn focus(self, style: impl FnOnce(StateStyle) -> StateStyle) -> Div {
        self.look(State::Focus, style)
    }

    /// How its look differs while the user cannot use it: a control or button that is disabled,
    /// or a button that is pending. It is in no other state then.
    pub fn when_disabled(self, style: impl FnOnce(StateStyle) -> StateStyle) -> Div {
        self.look(State::Disabled, style)
    }

    fn look(mut self, state: State, style: impl FnOnce(StateStyle) -> StateStyle) -> Div {
        self.control
            .states
            .push((state, style(StateStyle::default())));
        self
    }

    /// The key that does what a click on it does, while the page has the focus: `secondary-`
    /// (command on macOS, control elsewhere) and `shift-`, in that order, before a letter,
    /// `enter`, or (without `shift-`) a digit, `/` or `?`, such as `"secondary-enter"`. In a
    /// text input only one with `secondary-` works. A page that binds one of
    /// [`rweb_view::vocab::RESERVED_KEYS`] is not drawn.
    pub fn shortcut(mut self, key: impl Into<String>) -> Div {
        self.control.shortcut = Some(key.into());
        self
    }

    /// A few words on what it does, shown beside it once the pointer rests on it, or while it has the
    /// keyboard focus and the browser shows it. On a button, a [`disclosure`], a [`link_box`], a box
    /// with a click handler, a checkbox or a switch; any other element says nothing with it. No
    /// place for what the user has to know: a reader of an older browser does not see it.
    pub fn tooltip(mut self, says: impl Into<String>) -> Div {
        self.control.tooltip = Some(says.into());
        self
    }

    /// Calls `handler` with a text input's value, as [`Div::report`] says.
    pub fn on_input(
        mut self,
        handler: impl Fn(&InputEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.on_input = Some(Rc::new(handler));
        self
    }

    /// Calls `handler` when the user changes a checkbox, switch, radio group or select, or opens or
    /// closes a [`disclosure`] that reports it.
    pub fn on_change(
        mut self,
        handler: impl Fn(&ChangeEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.on_change = Some(Rc::new(handler));
        self
    }

    /// Calls `handler` when the user submits the form.
    pub fn on_submit(
        mut self,
        handler: impl Fn(&SubmitEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.on_submit = Some(Rc::new(handler));
        self
    }

    /// The scroll box scrolls from side to side: its children are in a row, each as wide as it
    /// asks to be.
    pub fn horizontal(mut self) -> Div {
        self.control.horizontal = true;
        self
    }

    /// The most the scroll box is high, in pixels: what is longer scrolls.
    pub fn max_height(mut self, pixels: u16) -> Div {
        self.control.max_height = Some(pixels);
        self
    }

    /// Where the list's other rows can be read, for a reader that shows only those it holds:
    /// a link, as [`link`] makes one.
    pub fn more(mut self, href: impl Into<String>, text: impl Into<String>) -> Div {
        self.control.more = Some((href.into(), text.into()));
        self
    }

    /// Calls `handler` when the list needs other rows than it holds, because the user scrolled.
    pub fn on_viewport(
        mut self,
        handler: impl Fn(&ViewportEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.on_viewport = Some(Rc::new(handler));
        self
    }

    /// What element it is.
    pub fn element(&self) -> Kind {
        self.element
    }

    /// A text input's text, an option's label, a run's text or an image's alternative text.
    pub fn value_text(&self) -> &str {
        &self.control.text
    }

    pub(crate) fn control(&self) -> &ControlProps {
        &self.control
    }

    pub(crate) fn input_handler(&self) -> Option<&InputHandler> {
        self.on_input.as_ref()
    }

    pub(crate) fn change_handler(&self) -> Option<&ChangeHandler> {
        self.on_change.as_ref()
    }

    pub(crate) fn submit_handler(&self) -> Option<&SubmitHandler> {
        self.on_submit.as_ref()
    }

    pub(crate) fn viewport_handler(&self) -> Option<&ViewportHandler> {
        self.on_viewport.as_ref()
    }

    /// What the list says itself of the rows it does not hold: `None` when it holds them all,
    /// or the page says it. It does not change with the rows it holds.
    pub(crate) fn rest(&self) -> Option<Div> {
        let (total, _) = self.control.rows?;
        let of = |kind| {
            let children = self.children.iter();
            children
                .filter(|c| matches!(c, AnyElement::Div(d) if d.element == kind))
                .count()
        };
        if of(Kind::ListRest) > 0 || of(Kind::Row) >= total as usize {
            return None;
        }
        let mut says =
            paragraph().child(format!("{total} in all. Not all of them are shown here."));
        if let Some((href, text)) = &self.control.more {
            says = says.child(" ").child(link(href, text));
        }
        Some(list_rest().child(says))
    }

    /// Calls `handler` when the box or button is clicked. Nothing else is: a form is submitted, a
    /// control changed, a link followed, and a handler of clicks on one of them never runs.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.on_click = Some(Rc::new(handler));
        self
    }

    styles!(
        p_1,
        p_2,
        p_4,
        px_2,
        py_1,
        gap_1,
        gap_2,
        gap_4,
        flex,
        flex_col,
        flex_row,
        flex_1,
        size_full,
        w_full,
        h_full,
        items_center,
        justify_between,
        justify_center,
        text_sm,
        text_lg,
        text_xl,
        font_bold,
        border_1,
        rounded_md,
        cursor_pointer,
    );
    color_styles!(bg, text_color, border_color);

    /// `div`, `h_flex` or `v_flex`.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// Its id.
    pub fn element_id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Its accessible label.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Its style names, in order (`bg(r, g, b, a)` for a color style).
    pub fn styles(&self) -> &[String] {
        &self.styles
    }

    /// Its children.
    pub fn child_elements(&self) -> &[AnyElement] {
        &self.children
    }

    /// The box with id `id`: this one or a descendant.
    pub fn find(&self, id: &str) -> Option<&Div> {
        if self.id.as_deref() == Some(id) {
            return Some(self);
        }
        self.children.iter().find_map(|c| match c {
            AnyElement::Div(d) => d.find(id),
            AnyElement::Text(_) => None,
        })
    }

    /// Its text: its children's, joined; a run's own.
    pub fn text(&self) -> String {
        if matches!(
            self.element,
            Kind::Strong | Kind::Emphasis | Kind::Code | Kind::Link
        ) {
            return self.control.text.clone();
        }
        self.children
            .iter()
            .map(|c| match c {
                AnyElement::Div(d) => d.text(),
                AnyElement::Text(t) => t.clone(),
            })
            .collect()
    }

    /// Its click handler.
    pub(crate) fn handler(&self) -> Option<&ClickHandler> {
        self.on_click.as_ref()
    }

    /// Runs its click handler; whether it had one.
    pub fn click(&self, window: &mut Window, cx: &mut App) -> bool {
        match &self.on_click {
            Some(handler) => {
                handler(&ClickEvent, window, cx);
                true
            }
            None => false,
        }
    }
}

/// An element of any kind.
#[derive(Clone, Debug)]
pub enum AnyElement {
    /// A box.
    Div(Div),
    /// Text.
    Text(String),
}

/// What [`Div::child`] accepts.
pub trait IntoElement {
    /// The element.
    fn into_any_element(self) -> AnyElement;
}

impl IntoElement for Div {
    fn into_any_element(self) -> AnyElement {
        AnyElement::Div(self)
    }
}

impl IntoElement for AnyElement {
    fn into_any_element(self) -> AnyElement {
        self
    }
}

impl IntoElement for String {
    fn into_any_element(self) -> AnyElement {
        AnyElement::Text(self)
    }
}

impl IntoElement for &str {
    fn into_any_element(self) -> AnyElement {
        AnyElement::Text(self.to_owned())
    }
}

impl IntoElement for &String {
    fn into_any_element(self) -> AnyElement {
        AnyElement::Text(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context as TaskContext, Poll, Waker};

    struct Counter {
        clicks: u32,
        text: String,
    }

    fn page(window: &mut Window, cx: &mut App) -> Div {
        let state = window.use_keyed_state("counter", cx, |_, _| Counter {
            clicks: 0,
            text: "idle".to_string(),
        });
        let s = state.read(cx);
        let click = state.clone();
        v_flex()
            .id("root")
            .gap_2()
            .child(div().id("count").child(format!("{}", s.clicks)))
            .child(div().id("text").child(s.text.clone()))
            .child(
                div()
                    .id("go")
                    .bg(Color::rgb(1.0, 0.0, 0.0))
                    .child("Go")
                    .on_click(move |_, _, cx| {
                        click.update(cx, |v, cx| {
                            v.clicks += 1;
                            cx.notify();
                        });
                        let later = click.clone();
                        cx.spawn(async move |cx| {
                            later.update(cx, |v, cx| {
                                v.text = "done".to_string();
                                cx.notify();
                            });
                        })
                        .detach();
                        // Not detached: cancelled.
                        let _ = cx.spawn(async move |_| unreachable!());
                    }),
            )
    }

    #[test]
    fn keyed_state_handlers_and_tasks() {
        let mut window = Window::new();
        let mut cx = App::new();
        let root = page(&mut window, &mut cx);
        assert_eq!(root.kind(), "v_flex");
        assert_eq!(root.styles(), ["gap_2"]);
        assert_eq!(root.find("go").unwrap().styles(), ["bg(1, 0, 0, 1)"]);
        assert_eq!(root.find("count").unwrap().text(), "0");
        assert!(root.find("go").unwrap().click(&mut window, &mut cx));
        assert!(!root.find("count").unwrap().click(&mut window, &mut cx));
        assert!(cx.take_notified());
        assert!(!cx.take_notified());
        let root = page(&mut window, &mut cx);
        assert_eq!(root.find("count").unwrap().text(), "1");
        assert_eq!(root.find("text").unwrap().text(), "idle");

        let tasks = cx.take_spawned();
        assert_eq!(tasks.len(), 1);
        let mut waker_cx = TaskContext::from_waker(Waker::noop());
        for mut task in tasks {
            assert_eq!(task.as_mut().poll(&mut waker_cx), Poll::Ready(()));
        }
        assert!(cx.take_notified());
        let root = page(&mut window, &mut cx);
        assert_eq!(root.find("text").unwrap().text(), "done");
    }

    #[test]
    fn a_key_reused_with_another_type_starts_over() {
        let mut window = Window::new();
        let mut cx = App::new();
        let a = window.use_keyed_state("k", &mut cx, |_, _| 5u32);
        a.update(&mut cx, |v, _| *v += 1);
        let b = window.use_keyed_state("k", &mut cx, |_, _| 5u32);
        assert_eq!(*b.read(&cx), 6);
        let c = window.use_keyed_state("k", &mut cx, |_, _| "text".to_string());
        assert_eq!(*c.read(&cx), "text");
    }
}
