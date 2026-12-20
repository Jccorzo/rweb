//! A headless backend: elements are a plain tree a test (or a non-GPUI embedder) can read.
//!
//! [`TreeBackend`] implements the element surface page code uses in the GPUI style (`div()`,
//! `h_flex()`, `v_flex()`, `.id(..)`, `.child(..)`, `.on_click(..)`, `.aria_label(..)` and a
//! fixed set of style methods recorded by name), keyed state, and `cx.spawn(..)` tasks queued
//! for [`TreeTab::run_tasks`]. It has no window or app-context methods of its own: what the
//! interpreter answers itself (`use_keyed_state`, `notify`, `spawn`) is all page code reaches
//! there. [`TreeTab`] is a tab on it with a window and context, for tests and headless use.
//!
//! A [`TreeTab`] also produces what a drawing side reads: each render of an element page
//! becomes a batch of the view format ([`TreeTab::render_view`], `docs/VIEW.md`), and clicks
//! come back by node id ([`TreeTab::click_node`], [`TreeTab::dispatch_events`]). Which page
//! instance the producer belongs to is one state, changed in one place
//! (`TreeTab::produce`):
//!
//! ```text
//!   Idle ──element render of page P──▶ Page(P)        (a snapshot)
//!   Page(P) ──element render of P──▶ Page(P)          (a patch)
//!   Page(P) ──element render of Q──▶ Page(Q)          (a new producer: a snapshot)
//!   any ──a render that is not an element page──▶ Idle
//!   Page(P) ──resync_view──▶ Page(P)                  (a new instance: a whole snapshot)
//! ```

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use rweb_view::{Event, Limits, NodeId, Producer, Tree, decode_events};

use hot_ui::{
    Ctx, HostTable, HotClosure, HotDiagnostic, HotTask, HotVal, LocalStateHandle, RtVal, UiBackend,
    invoke_event_closure,
};

use crate::bridge::{self, PageId, TabBackend, TabContext};
use crate::diag::Diagnostic;
use crate::tab::{PageOutput, TabHandle, TaskQueue, View, drive_tasks};
use crate::view::{Handler, ViewBatch, describe_with_handlers};

/// Style methods recorded by name (with their arguments): what the tree keeps of styling.
pub use crate::bridge::STYLE_METHODS;

/// An element under construction.
#[derive(Clone)]
pub struct TreeNode {
    /// `div`, `h_flex` or `v_flex`.
    pub kind: &'static str,
    /// Its id.
    pub id: Option<String>,
    /// Its accessible label.
    pub label: Option<String>,
    /// Style methods called on it, in order (`p_2`, `bg(#ff0000)`).
    pub styles: Vec<String>,
    /// Its children.
    pub children: Vec<TreeElement>,
    /// Its click handler.
    pub on_click: Option<Rc<HotClosure<TreeBackend>>>,
}

impl fmt::Debug for TreeNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(self.kind)
            .field("id", &self.id)
            .field("label", &self.label)
            .field("styles", &self.styles)
            .field("children", &self.children)
            .field("on_click", &self.on_click.is_some())
            .finish()
    }
}

impl TreeNode {
    /// All text under the node, depth first, joined with spaces.
    pub fn text(&self) -> String {
        let mut out = Vec::new();
        for c in &self.children {
            c.collect_text(&mut out);
        }
        out.join(" ")
    }
}

/// A finished element.
#[derive(Clone, Debug)]
pub enum TreeElement {
    /// A node.
    Node(Rc<TreeNode>),
    /// Text.
    Text(String),
    /// Nothing.
    Empty,
    /// A failure shown in place.
    Error(String),
}

impl TreeElement {
    /// The node with id `id`, depth first.
    pub fn find(&self, id: &str) -> Option<&TreeNode> {
        match self {
            Self::Node(n) => {
                if n.id.as_deref() == Some(id) {
                    return Some(n);
                }
                n.children.iter().find_map(|c| c.find(id))
            }
            _ => None,
        }
    }

    /// All text in the tree, depth first, joined with spaces.
    pub fn text(&self) -> String {
        let mut out = Vec::new();
        self.collect_text(&mut out);
        out.join(" ")
    }

    fn collect_text(&self, out: &mut Vec<String>) {
        match self {
            Self::Node(n) => {
                for c in &n.children {
                    c.collect_text(out);
                }
            }
            Self::Text(t) => out.push(t.clone()),
            Self::Error(e) => out.push(e.clone()),
            Self::Empty => {}
        }
    }
}

/// A keyed state cell.
#[derive(Clone, Debug)]
pub struct TreeState(Rc<RefCell<HotVal>>);

/// The window of a [`TreeBackend`] run: nothing page code can call.
#[derive(Debug, Default)]
pub struct TreeWindow;

/// The app context of a [`TreeBackend`] run: the tab, its keyed state and its task queue.
pub struct TreeCx {
    tab: Rc<TabContext>,
    states: Rc<RefCell<HashMap<(PageId, String), TreeState>>>,
    tasks: Rc<RefCell<TaskQueue<TreeBackend>>>,
    dirty: Rc<Cell<bool>>,
}

impl fmt::Debug for TreeCx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeCx")
            .field("tab", &self.tab.tab)
            .finish_non_exhaustive()
    }
}

/// The headless backend. See the module documentation.
#[derive(Clone)]
pub struct TreeBackend {
    host: Rc<HostTable<TreeBackend>>,
}

impl fmt::Debug for TreeBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TreeBackend")
    }
}

impl Default for TreeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl TreeBackend {
    /// The backend, with the runtime's host table.
    pub fn new() -> Self {
        let mut host = HostTable::new();
        bridge::install(&mut host);
        Self {
            host: Rc::new(host),
        }
    }
}

impl TabBackend for TreeBackend {
    fn tab_context(ctx: &mut Ctx<'_, Self>) -> Option<Rc<TabContext>> {
        Some(ctx.cx.tab.clone())
    }
}

fn node(kind: &'static str) -> TreeNode {
    TreeNode {
        kind,
        id: None,
        label: None,
        styles: Vec::new(),
        children: Vec::new(),
        on_click: None,
    }
}

fn text_arg(args: &[RtVal<TreeBackend>], what: &str) -> Result<String, String> {
    match args.first().and_then(RtVal::as_hot) {
        Some(HotVal::Str(s)) => Ok(s.to_string()),
        Some(other) => Ok(other.display()),
        None => Err(format!("`{what}` takes one plain value")),
    }
}

impl UiBackend for TreeBackend {
    type Window = TreeWindow;
    type Cx = TreeCx;
    type Node = TreeNode;
    type Element = TreeElement;
    type State = TreeState;

    fn host(&self) -> &HostTable<Self> {
        &self.host
    }

    fn call_fn(
        &self,
        path: &[String],
        _args: Vec<RtVal<Self>>,
        _ctx: &mut Ctx<'_, Self>,
    ) -> Result<Option<RtVal<Self>>, String> {
        Ok(crate::bridge::element_constructor(path).map(|f| RtVal::Node(node(f))))
    }

    fn node_method(
        &self,
        mut n: TreeNode,
        method: &str,
        args: Vec<RtVal<Self>>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<RtVal<Self>, String> {
        match method {
            "id" => n.id = Some(text_arg(&args, "id")?),
            "aria_label" => n.label = Some(text_arg(&args, "aria_label")?),
            "child" => {
                let child = args.into_iter().next().ok_or("`child` takes one element")?;
                n.children.push(self.into_element(child, ctx)?);
            }
            "children" => {
                let list = args.into_iter().next().ok_or("`children` takes a list")?;
                let items = match list {
                    RtVal::List(items) => items,
                    RtVal::Data(HotVal::List(items)) => {
                        items.iter().cloned().map(RtVal::Data).collect()
                    }
                    other => {
                        return Err(format!(
                            "`children` takes a list, not {}",
                            other.kind_name()
                        ));
                    }
                };
                for item in items {
                    n.children.push(self.into_element(item, ctx)?);
                }
            }
            "on_click" => match args.into_iter().next() {
                Some(RtVal::Closure(c)) => n.on_click = Some(c),
                _ => return Err("`on_click` takes a closure".into()),
            },
            m if STYLE_METHODS.contains(&m) => {
                let shown: Vec<String> = args
                    .iter()
                    .filter_map(RtVal::as_hot)
                    .map(HotVal::display)
                    .collect();
                n.styles.push(if shown.is_empty() {
                    m.to_owned()
                } else {
                    format!("{m}({})", shown.join(", "))
                });
            }
            m => return Err(format!("unknown method `.{m}()` on an element")),
        }
        Ok(RtVal::Node(n))
    }

    fn into_element(
        &self,
        value: RtVal<Self>,
        _ctx: &mut Ctx<'_, Self>,
    ) -> Result<TreeElement, String> {
        Ok(match value {
            RtVal::Node(n) => TreeElement::Node(Rc::new(n)),
            RtVal::Element(e) => e,
            RtVal::Data(HotVal::Unit) => TreeElement::Empty,
            RtVal::Data(HotVal::Str(s)) => TreeElement::Text(s.to_string()),
            RtVal::Data(HotVal::Opaque(o)) => {
                return Err(format!("a `{}` is not an element", o.short_type_name()));
            }
            RtVal::Data(other) => TreeElement::Text(other.display()),
            other => return Err(format!("{} is not an element", other.kind_name())),
        })
    }

    fn empty_element(&self, _ctx: &mut Ctx<'_, Self>) -> TreeElement {
        TreeElement::Empty
    }

    fn use_keyed_state(
        &self,
        handle: &LocalStateHandle,
        init: HotVal,
        ctx: &mut Ctx<'_, Self>,
    ) -> TreeState {
        let page = ctx.cx.tab.page.get().unwrap_or(PageId(0));
        ctx.cx
            .states
            .borrow_mut()
            .entry((page, handle.storage_key()))
            .or_insert_with(|| TreeState(Rc::new(RefCell::new(init))))
            .clone()
    }

    fn read_state(&self, state: &TreeState, _ctx: &mut Ctx<'_, Self>) -> HotVal {
        state.0.borrow().clone()
    }

    fn write_state(&self, state: &TreeState, value: HotVal, notify: bool, ctx: &mut Ctx<'_, Self>) {
        *state.0.borrow_mut() = value;
        if notify {
            ctx.cx.dirty.set(true);
        }
    }

    fn error_element(&self, d: &HotDiagnostic, _ctx: &mut Ctx<'_, Self>) -> TreeElement {
        TreeElement::Error(d.one_line())
    }

    fn value_method(
        &self,
        _recv: &HotVal,
        _method: &str,
        _args: Vec<RtVal<Self>>,
        _ctx: &mut Ctx<'_, Self>,
    ) -> Result<Option<RtVal<Self>>, String> {
        Ok(None)
    }

    fn known_methods(&self) -> Vec<&'static str> {
        let mut v = crate::bridge::ELEMENT_METHODS.to_vec();
        v.extend_from_slice(STYLE_METHODS);
        v
    }

    fn spawn(&self, task: HotTask<Self>, ctx: &mut Ctx<'_, Self>) -> Result<(), String> {
        ctx.cx.tasks.borrow_mut().push(task)
    }
}

/// The view producer of the page instance a [`TreeTab`] last rendered as an element page. See
/// the module documentation; `TreeTab::produce`, `TreeTab::resync_view` and `TreeTab::end_view`
/// are the only places it changes.
enum Producing {
    /// No element page rendered since the last render that was not one.
    Idle,
    /// Producing for one page instance.
    Page(Box<PageProducer>),
}

/// A producer for one page instance, and the click handlers of the tree it last produced.
struct PageProducer {
    page: PageId,
    instance: u64,
    /// The sequence number its next batch gets.
    seq: u64,
    producer: Producer,
    handlers: HashMap<NodeId, Handler>,
}

/// A tab on the [`TreeBackend`], with its window and app context: navigate, render, click and
/// run tasks without a toolkit.
pub struct TreeTab {
    handle: TabHandle<TreeBackend>,
    window: TreeWindow,
    cx: TreeCx,
    producing: Producing,
    next_instance: u64,
    limits: Limits,
}

impl fmt::Debug for TreeTab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.handle.fmt(f)
    }
}

impl TreeTab {
    pub(crate) fn new(handle: TabHandle<TreeBackend>) -> Self {
        let tab = handle.context();
        Self {
            handle,
            window: TreeWindow,
            cx: TreeCx {
                tab,
                states: Rc::default(),
                tasks: Rc::new(RefCell::new(TaskQueue::default())),
                dirty: Rc::default(),
            },
            producing: Producing::Idle,
            next_instance: 1,
            limits: Limits::DEFAULT,
        }
    }

    /// The tab.
    pub fn handle(&self) -> &TabHandle<TreeBackend> {
        &self.handle
    }

    /// Renders what the tab shows. An element page's render is also produced as a view batch
    /// (for its click handlers), which this does not return: a drawing side calls
    /// [`TreeTab::render_view`] instead, and never both.
    pub fn render(&mut self) -> View<TreeElement> {
        let view = self.render_elements();
        let _ = self.produced(&view);
        view
    }

    /// Renders what the tab shows, an element page as a batch of the view format for a reader
    /// to apply ([`crate::view::ViewReader::show`]): a snapshot for the first render of a page
    /// instance, a patch after. `Err` when the render cannot be turned into a frame (past a
    /// bound, see [`crate::view::describe`]); nothing changes then, and the next render goes on
    /// from the last batch produced.
    pub fn render_view(&mut self) -> View<Result<ViewBatch, Diagnostic>> {
        let view = self.render_elements();
        let produced = self.produced(&view);
        match view {
            View::Blank => View::Blank,
            View::Error(e) => View::Error(e),
            View::Page {
                page,
                output,
                banner,
            } => View::Page {
                page,
                output: match output {
                    PageOutput::Document(d) => PageOutput::Document(d),
                    PageOutput::Scene(s) => PageOutput::Scene(s),
                    PageOutput::Element(_) => PageOutput::Element(produced.unwrap_or_else(|| {
                        Err(Diagnostic::general("view", "the page produced nothing"))
                    })),
                },
                banner,
            },
        }
    }

    fn render_elements(&mut self) -> View<TreeElement> {
        self.cx.dirty.set(false);
        let page = self.handle.borrow().state().shown();
        self.cx.tasks.borrow_mut().page = page;
        let view = self
            .handle
            .borrow_mut()
            .render(Some(&mut self.window), &mut self.cx);
        self.cx.tasks.borrow_mut().page = None;
        view
    }

    /// Feeds `view` to the producer: the batch of an element page, or `None` (and the producer
    /// ends) for anything else.
    fn produced(&mut self, view: &View<TreeElement>) -> Option<Result<ViewBatch, Diagnostic>> {
        match view {
            View::Page {
                page,
                output: PageOutput::Element(root),
                ..
            } => Some(self.produce(*page, root)),
            _ => {
                self.end_view();
                None
            }
        }
    }

    /// The batch for a render of page `page`: the one place the producer moves to another page
    /// instance (see the module documentation).
    fn produce(&mut self, page: PageId, root: &TreeElement) -> Result<ViewBatch, Diagnostic> {
        if !matches!(&self.producing, Producing::Page(p) if p.page == page) {
            self.producing = Producing::Page(Box::new(self.new_producer(page)));
        }
        let Producing::Page(p) = &mut self.producing else {
            return Err(Diagnostic::general("view", "no producer"));
        };
        let (desc, handlers) = describe_with_handlers(root, &self.limits)?;
        let produced = p
            .producer
            .render(&desc)
            .map_err(|e| Diagnostic::general("view", format!("the page cannot be drawn: {e}")))?;
        // The tree now is the description, node for node in document order.
        p.handlers = p
            .producer
            .tree()
            .walk()
            .zip(handlers)
            .filter_map(|((id, _, _), h)| h.map(|h| (id, h)))
            .collect();
        let batch = ViewBatch {
            instance: p.instance,
            seq: p.seq,
            kind: produced.kind,
            bytes: produced.encode(),
        };
        p.seq += 1;
        Ok(batch)
    }

    fn new_producer(&mut self, page: PageId) -> PageProducer {
        let instance = self.next_instance;
        self.next_instance += 1;
        PageProducer {
            page,
            instance,
            seq: 0,
            producer: Producer::new(self.limits),
            handlers: HashMap::new(),
        }
    }

    /// The reader refused a batch and no longer follows the producer: the next render of the
    /// same page is a snapshot of the whole tree, as a new instance. Nodes that stay keep their
    /// ids ([`rweb_view::Producer::resync`]), so a click on the frame the reader still shows
    /// reaches its node.
    pub fn resync_view(&mut self) {
        let instance = self.next_instance;
        if let Producing::Page(p) = &mut self.producing {
            self.next_instance += 1;
            p.producer.resync();
            p.instance = instance;
            p.seq = 0;
        }
    }

    fn end_view(&mut self) {
        self.producing = Producing::Idle;
    }

    /// The page and tree the producer last produced, while an element page shows: what a reader
    /// that applied every batch holds.
    pub fn view_tree(&self) -> Option<(PageId, &Tree)> {
        match &self.producing {
            Producing::Page(p) => Some((p.page, p.producer.tree())),
            Producing::Idle => None,
        }
    }

    /// Whether page code asked for a render (`cx.notify()` in a state update) since the last.
    pub fn needs_render(&self) -> bool {
        self.cx.dirty.get()
    }

    /// Clicks the element with id `id` in `view`: resolves the id to its node in the tree last
    /// produced (the first in document order) and runs [`TreeTab::click_node`].
    pub fn click(&mut self, view: &View<TreeElement>, id: &str) -> Result<(), Diagnostic> {
        let shown = match view {
            View::Page {
                page,
                output: PageOutput::Element(_),
                ..
            } => Some(*page),
            _ => None,
        };
        let p = match &self.producing {
            Producing::Page(p) if Some(p.page) == shown => p,
            _ => {
                return Err(Diagnostic::general(
                    "view",
                    "no interactive page is showing",
                ));
            }
        };
        let Some(node) = p
            .producer
            .tree()
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(id))
            .map(|(node, _, _)| node)
        else {
            return Err(Diagnostic::general(
                "view",
                format!("no element has id `{id}`"),
            ));
        };
        if !p.handlers.contains_key(&node) {
            return Err(Diagnostic::general(
                "view",
                format!("`{id}` has no click handler"),
            ));
        }
        self.click_node(node)
    }

    /// Clicks node `node` of the tree last produced: runs its click handler as one callback. A
    /// node that is not in that tree (a click that raced a render) or has no handler is a
    /// diagnostic, and runs nothing.
    pub fn click_node(&mut self, node: NodeId) -> Result<(), Diagnostic> {
        let Producing::Page(p) = &self.producing else {
            return Err(Diagnostic::general(
                "view",
                "no interactive page is showing",
            ));
        };
        let Some(handler) = p.handlers.get(&node).cloned() else {
            let message = if p.producer.tree().get(node).is_some() {
                format!("node {node} has no click handler")
            } else {
                format!("node {node} is not in the page (it changed since)")
            };
            return Err(Diagnostic::general("view", message));
        };
        let page = p.page;
        let backend = self.handle.borrow().backend().clone();
        self.handle.with_page(page, |_| ());
        self.cx.tasks.borrow_mut().page = Some(page);
        let result = invoke_event_closure(
            &backend,
            &handler,
            vec![RtVal::Data(HotVal::Unit), RtVal::Window, RtVal::Cx],
            Some(&mut self.window),
            &mut self.cx,
        );
        self.cx.tasks.borrow_mut().page = None;
        result
            .map(|_| ())
            .map_err(|m| Diagnostic::general("event", m))
    }

    /// Runs the events in `bytes` (the view format's events, [`rweb_view::encode_events`]) in
    /// order, as a reader sends them: a click goes to [`TreeTab::click_node`]; an event this
    /// version does not know is ignored. Stops at the first that fails.
    pub fn dispatch_events(&mut self, bytes: &[u8]) -> Result<(), Diagnostic> {
        let events = decode_events(bytes, &self.limits)
            .map_err(|e| Diagnostic::general("event", format!("the events do not decode: {e}")))?;
        for event in events {
            match event {
                Event::Click { node } => self.click_node(node)?,
                Event::Unknown { .. } => {}
            }
        }
        Ok(())
    }

    /// Drives every queued task to its end (awaiting what they await); returns the
    /// diagnostics of tasks that failed or were cancelled at a bound.
    pub async fn run_tasks(&mut self) -> Vec<Diagnostic> {
        let queue = self.cx.tasks.clone();
        drive_tasks(&self.handle, &queue, Some(&mut self.window), &mut self.cx).await
    }

    /// Drives the tasks queued now (and those they spawn) like [`TreeTab::run_tasks`], as a
    /// future that does not borrow the tab: an embedder with an event loop (a wasm shell)
    /// spawns it and keeps rendering and clicking while the tasks wait on the network. Each
    /// call drives the tasks queued at its first poll; tasks spawned later by a click need
    /// another call. Read [`TreeTab::needs_render`] when it resolves.
    pub fn tasks_detached(&self) -> crate::transport::LocalFuture<Vec<Diagnostic>> {
        let handle = self.handle.clone();
        let mut cx = TreeCx {
            tab: self.cx.tab.clone(),
            states: self.cx.states.clone(),
            tasks: self.cx.tasks.clone(),
            dirty: self.cx.dirty.clone(),
        };
        Box::pin(async move {
            let queue = cx.tasks.clone();
            let mut window = TreeWindow;
            drive_tasks(&handle, &queue, Some(&mut window), &mut cx).await
        })
    }

    /// Tasks spawned and not yet taken by a driver.
    pub fn queued_tasks(&self) -> usize {
        self.cx.tasks.borrow().spawned.len()
    }

    /// Tasks alive.
    pub fn live_tasks(&self) -> usize {
        self.cx.tasks.borrow().live
    }

    /// The value of keyed state `key` of page `page`, if it exists.
    pub fn keyed_state(&self, page: PageId, key: &str) -> Option<HotVal> {
        self.cx
            .states
            .borrow()
            .get(&(page, LocalStateHandle::new(key).storage_key()))
            .map(|s| s.0.borrow().clone())
    }
}
