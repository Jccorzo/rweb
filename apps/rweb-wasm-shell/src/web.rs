//! The shell in the browser (wasm32 only): the page's `<main>` as its [`Mount`], and the web
//! platform: the guest module compiled by the browser and run in a dedicated worker, HTTP with
//! `fetch`, the location, a session mark and `performance.mark`.
//!
//! `boot.js` starts it: it creates the worker, starts compiling the module the page's head
//! preloads (`WebAssembly.compileStreaming`, which reads the bytes as they arrive), listens for
//! clicks on `<main>` and keeps the first ones, instantiates this module, then calls [`boot`]
//! and hands every later click to [`Page::click`].
//!
//! The worker (`js/worker.js`, written into the loader) holds one instance of the guest and
//! runs one call at a time (see `docs/WEB.md` for its messages). Each call (and the
//! instantiation, which may run the guest's start function) has a timer of the page's time per
//! call: when it fires first, the worker is ended, which stops the guest wherever it is, and the
//! call fails with [`StopReason::Budget`]. The guest's memory is reported after each call and
//! checked then.
//!
//! Every DOM change goes through [`DomMount`], one call per change a view batch makes
//! ([`crate::dom::replay`]), with `createElement`, `setAttribute`, `createTextNode`,
//! `insertBefore` and `remove`: page text never becomes markup, and elements keep their
//! identity (and focus) across batches.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use rweb_host::LocalFuture;
use rweb_host::guest::{
    CallFailed, CallOutput, Export, GuestInstance, GuestModule, InstanceLimits, StopReason,
};
use rweb_host::module::Interface;
use rweb_view::{NodeId, Tree, html};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Document, Element, MessageEvent, Node, Window, Worker};

use crate::boot::BootGuest;
use crate::dom::{DomItem, DomRead, adoption};
use crate::mount::Mount;
use crate::platform::{Method, Platform, WebRequest, WebResponse, check_module};
use crate::shell::Shell;

/// The page, as `boot.js` holds it.
#[wasm_bindgen]
pub struct Page {
    shell: Rc<Shell>,
}

#[wasm_bindgen]
impl Page {
    /// The user clicked the button whose [`html::NODE_ATTRIBUTE`] is `node`.
    pub fn click(&self, node: &str) {
        let Some(node) = node.parse().ok().and_then(NodeId::new) else {
            return;
        };
        if let Some(work) = self.shell.click(node) {
            wasm_bindgen_futures::spawn_local(work);
        }
    }
}

/// Starts the shell on the page: `worker` runs the guest; `compile(url)` gives a promise of
/// the module at `url` compiled and of its bytes (`[module, bytes]`); `early` holds the node
/// ids of the clicks made before (`dropped` more were not kept).
#[wasm_bindgen]
pub fn boot(
    worker: Worker,
    compile: Function,
    early: Array,
    dropped: u32,
) -> Result<Page, JsValue> {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("rweb shell: {info}")));
    }));
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let location = window.location();
    let origin = location.origin()?;
    let path = location.pathname()?;
    let text = document
        .get_element_by_id("rweb-boot")
        .and_then(|e| e.text_content());
    let root = document
        .query_selector("main")?
        .ok_or("the page has no <main>")?;
    let mount = DomMount {
        document,
        root,
        nodes: HashMap::new(),
        notice: None,
    };
    let platform = Rc::new(WebPlatform {
        window,
        origin,
        worker: RefCell::new(Some(worker)),
        compile,
    });
    let shell = Rc::new(Shell::new(Box::new(mount), platform.clone()));
    if dropped > 0 {
        platform.log(&format!(
            "{dropped} clicks made before the shell started were not kept"
        ));
    }
    let work = shell.boot(text.as_deref(), &path);
    shell.dropped_early(dropped as usize);
    let page = Page { shell };
    for id in early.iter() {
        if let Some(id) = id.as_string() {
            page.click(&id);
        }
    }
    if let Some(work) = work {
        wasm_bindgen_futures::spawn_local(work);
    }
    Ok(page)
}

/// The web platform.
struct WebPlatform {
    window: Window,
    origin: String,
    /// The worker `boot.js` started, until the guest's instance takes it.
    worker: RefCell<Option<Worker>>,
    compile: Function,
}

/// A JavaScript error's message.
fn message(e: &JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"))
}

impl Platform for WebPlatform {
    fn compile(&self, guest: &BootGuest) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        let started = self.compile.call1(&JsValue::NULL, &guest.path().into());
        let worker = self.worker.borrow_mut().take();
        let size = guest.size;
        Box::pin(async move {
            let promise = started
                .map_err(|e| StopReason::Engine(message(&e)))?
                .dyn_into::<js_sys::Promise>()
                .map_err(|_| StopReason::Engine("the compile is not a promise".into()))?;
            let pair = JsFuture::from(promise).await.map_err(|e| {
                if e.is_instance_of::<js_sys::WebAssembly::CompileError>() {
                    StopReason::Invalid(message(&e))
                } else {
                    StopReason::Engine(format!("the module could not be fetched: {}", message(&e)))
                }
            })?;
            let module: js_sys::WebAssembly::Module = Reflect::get_u32(&pair, 0)
                .ok()
                .and_then(|m| m.dyn_into().ok())
                .ok_or_else(|| StopReason::Engine("the compile gave no module".into()))?;
            let bytes = Reflect::get_u32(&pair, 1)
                .map(|b| Uint8Array::new(&b).to_vec())
                .map_err(|e| StopReason::Engine(message(&e)))?;
            let interface = check_module(&bytes, size)?;
            Ok(Rc::new(WebModule {
                module,
                interface,
                worker: RefCell::new(worker),
            }) as Rc<dyn GuestModule>)
        })
    }

    fn fetch(
        &self,
        request: WebRequest,
        max_body: usize,
    ) -> LocalFuture<Result<WebResponse, String>> {
        let window = self.window.clone();
        Box::pin(async move { fetch(&window, request, max_body).await })
    }

    fn origin(&self) -> String {
        self.origin.clone()
    }

    fn navigate(&self, target: &str) {
        let _ = self.window.location().assign(target);
    }

    fn reload(&self) {
        let _ = self.window.location().reload();
    }

    fn mark_once(&self, key: &str) -> bool {
        // Without the session's storage the page is never loaded again: it could not tell a
        // second time from the first.
        let Ok(Some(storage)) = self.window.session_storage() else {
            return false;
        };
        match storage.get_item(key) {
            Ok(None) => storage.set_item(key, "1").is_ok(),
            _ => false,
        }
    }

    fn interactive(&self) {
        if let Some(p) = self.window.performance() {
            let _ = p.mark("rweb-interactive");
        }
    }

    fn log(&self, line: &str) {
        web_sys::console::log_1(&JsValue::from_str(&format!("rweb: {line}")));
    }
}

/// `request` with `fetch`, its body read in chunks up to `max_body`.
async fn fetch(
    window: &Window,
    request: WebRequest,
    max_body: usize,
) -> Result<WebResponse, String> {
    let init = web_sys::RequestInit::new();
    init.set_method(match request.method {
        Method::Get => "GET",
        Method::Post => "POST",
    });
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    let headers = web_sys::Headers::new().map_err(|e| message(&e))?;
    for (name, value) in &request.headers {
        headers.append(name, value).map_err(|e| message(&e))?;
    }
    init.set_headers(&headers);
    if request.method == Method::Post {
        init.set_body(&Uint8Array::from(request.body.as_slice()));
    }
    let req =
        web_sys::Request::new_with_str_and_init(&request.path, &init).map_err(|e| message(&e))?;
    let response: web_sys::Response = JsFuture::from(window.fetch_with_request(&req))
        .await
        .map_err(|e| message(&e))?
        .dyn_into()
        .map_err(|_| "fetch gave no response".to_owned())?;
    let status = response.status();
    let schema = response
        .headers()
        .get(rweb_protocol::http::HEADER_SCHEMA)
        .ok()
        .flatten();
    let mut body = Vec::new();
    if let Some(stream) = response.body() {
        let reader: web_sys::ReadableStreamDefaultReader = stream
            .get_reader()
            .dyn_into()
            .map_err(|_| "the body has no reader".to_owned())?;
        loop {
            let chunk = JsFuture::from(reader.read())
                .await
                .map_err(|e| message(&e))?;
            let done = Reflect::get(&chunk, &"done".into())
                .map(|d| d.is_truthy())
                .unwrap_or(true);
            if done {
                break;
            }
            let value = Reflect::get(&chunk, &"value".into()).map_err(|e| message(&e))?;
            let bytes = Uint8Array::new(&value);
            if body.len() + bytes.length() as usize > max_body {
                let _ = reader.cancel();
                return Err(format!("the response is larger than {max_body} bytes"));
            }
            body.extend(bytes.to_vec());
        }
    }
    Ok(WebResponse {
        status,
        schema,
        body,
    })
}

// ---- the guest's engine ---------------------------------------------------------------------

/// A guest module the browser compiled, with its interface read from its bytes.
struct WebModule {
    module: js_sys::WebAssembly::Module,
    interface: Interface,
    /// The worker `boot.js` started, until an instance takes it.
    worker: RefCell<Option<Worker>>,
}

impl GuestModule for WebModule {
    fn instantiate(
        &self,
        limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        let initial = self.interface.initial_memory_bytes.unwrap_or(0);
        let worker = self.worker.borrow_mut().take();
        let module = self.module.clone();
        Box::pin(async move {
            if initial > limits.max_memory_bytes as u64 {
                return Err(StopReason::Memory);
            }
            let worker = match worker {
                Some(w) => w,
                None => return Err(StopReason::Engine("the guest's worker was taken".into())),
            };
            let link = Rc::new(Link::new(&worker));
            let init = object(&[
                ("t", "init".into()),
                ("module", module.into()),
                ("max", (limits.max_output_bytes as f64).into()),
            ]);
            if let Err(e) = worker.post_message(&init) {
                worker.terminate();
                return Err(StopReason::Engine(message(&e)));
            }
            let reply = link.next(limits.time_per_call).await;
            let instance = WebInstance {
                worker,
                link,
                limits,
                ended: Rc::new(std::cell::Cell::new(false)),
            };
            match reply {
                Reply::Message(m) if field_str(&m, "t").as_deref() == Some("ready") => {
                    if field_f64(&m, "memory") > limits.max_memory_bytes as f64 {
                        instance.end();
                        return Err(StopReason::Memory);
                    }
                    Ok(Rc::new(instance) as Rc<dyn GuestInstance>)
                }
                Reply::Message(m) => {
                    instance.end();
                    Err(StopReason::Trap(
                        field_str(&m, "message").unwrap_or_default(),
                    ))
                }
                Reply::TimedOut => {
                    instance.end();
                    Err(StopReason::Budget)
                }
                Reply::Failed(e) => {
                    instance.end();
                    Err(StopReason::Engine(e))
                }
            }
        })
    }
}

/// One instance of the guest: its worker.
struct WebInstance {
    worker: Worker,
    link: Rc<Link>,
    limits: InstanceLimits,
    /// The worker was ended: a call failed, or ran out of time.
    ended: Rc<std::cell::Cell<bool>>,
}

impl WebInstance {
    fn end(&self) {
        self.ended.set(true);
        self.worker.terminate();
    }
}

impl Drop for WebInstance {
    fn drop(&mut self) {
        self.worker.terminate();
    }
}

impl GuestInstance for WebInstance {
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>> {
        let failed = |reason| CallFailed {
            reason,
            output: Vec::new(),
        };
        if self.ended.get() {
            return Box::pin(async move {
                Err(failed(StopReason::Engine("the instance ended".into())))
            });
        }
        if input.len() > self.limits.max_input_bytes {
            let reason = StopReason::Engine(format!(
                "the input of a call is {} bytes, over the {}-byte limit",
                input.len(),
                self.limits.max_input_bytes
            ));
            return Box::pin(async move { Err(failed(reason)) });
        }
        let bytes = Uint8Array::from(input.as_slice());
        let call = object(&[
            ("t", "call".into()),
            ("export", export.name().into()),
            ("input", bytes.clone().into()),
        ]);
        let sent = self
            .worker
            .post_message_with_transfer(&call, &Array::of1(&bytes.buffer()));
        let link = self.link.clone();
        let limits = self.limits;
        let end = {
            let worker = self.worker.clone();
            let ended = self.ended.clone();
            move || {
                ended.set(true);
                worker.terminate();
            }
        };
        Box::pin(async move {
            if let Err(e) = sent {
                end();
                return Err(failed(StopReason::Engine(message(&e))));
            }
            match link.next(limits.time_per_call).await {
                Reply::TimedOut => {
                    end();
                    Err(failed(StopReason::Budget))
                }
                Reply::Failed(e) => {
                    end();
                    Err(failed(StopReason::Engine(e)))
                }
                Reply::Message(m) => {
                    let output = Reflect::get(&m, &"output".into())
                        .map(|o| Uint8Array::new(&o).to_vec())
                        .unwrap_or_default();
                    if field_f64(&m, "memory") > limits.max_memory_bytes as f64 {
                        end();
                        return Err(CallFailed {
                            reason: StopReason::Memory,
                            output,
                        });
                    }
                    if let Some(trap) = field_str(&m, "message") {
                        end();
                        let reason = if field_bool(&m, "over") {
                            StopReason::OutputTooLarge
                        } else {
                            StopReason::Trap(trap)
                        };
                        return Err(CallFailed { reason, output });
                    }
                    Ok(CallOutput {
                        code: field_f64(&m, "code") as i32,
                        output,
                    })
                }
            }
        })
    }
}

/// An object with these fields.
fn object(fields: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in fields {
        let _ = Reflect::set(&o, &(*k).into(), v);
    }
    o
}

fn field_str(o: &JsValue, name: &str) -> Option<String> {
    Reflect::get(o, &name.into()).ok()?.as_string()
}

fn field_f64(o: &JsValue, name: &str) -> f64 {
    Reflect::get(o, &name.into())
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(f64::INFINITY)
}

fn field_bool(o: &JsValue, name: &str) -> bool {
    Reflect::get(o, &name.into())
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// What a worker answered.
enum Reply {
    /// A message.
    Message(JsValue),
    /// Nothing within the time.
    TimedOut,
    /// The worker failed (its script did not load, or threw outside a call).
    Failed(String),
}

/// The messages of a worker: the last one not taken yet, and who waits for it.
#[derive(Default)]
struct Slot {
    message: Option<Result<JsValue, String>>,
    timed_out: bool,
    waker: Option<Waker>,
}

/// A worker's listeners, feeding one [`Slot`].
struct Link {
    slot: Rc<RefCell<Slot>>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_error: Closure<dyn FnMut(JsValue)>,
}

impl Link {
    fn new(worker: &Worker) -> Self {
        let slot = Rc::new(RefCell::new(Slot::default()));
        let put = |slot: &Rc<RefCell<Slot>>, m: Result<JsValue, String>| {
            let mut s = slot.borrow_mut();
            s.message = Some(m);
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        };
        let on_message = {
            let slot = slot.clone();
            Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| put(&slot, Ok(e.data())))
        };
        let on_error = {
            let slot = slot.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
                let m = field_str(&e, "message").unwrap_or_else(|| "the worker failed".into());
                put(&slot, Err(m))
            })
        };
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        Self {
            slot,
            _on_message: on_message,
            _on_error: on_error,
        }
    }

    /// The next message, or [`Reply::TimedOut`] when none comes within `within`.
    fn next(&self, within: Duration) -> Next {
        {
            let mut s = self.slot.borrow_mut();
            s.message = None;
            s.timed_out = false;
        }
        let timer = {
            let slot = self.slot.clone();
            let fire = Closure::once(move || {
                let mut s = slot.borrow_mut();
                s.timed_out = true;
                if let Some(w) = s.waker.take() {
                    w.wake();
                }
            });
            let ms = i32::try_from(within.as_millis()).unwrap_or(i32::MAX);
            let handle = web_sys::window().and_then(|w| {
                w.set_timeout_with_callback_and_timeout_and_arguments_0(
                    fire.as_ref().unchecked_ref(),
                    ms,
                )
                .ok()
            });
            (fire, handle)
        };
        Next {
            slot: self.slot.clone(),
            timer: Some(timer),
        }
    }
}

/// A timer's callback and, when it was set, its handle.
type Timer = (Closure<dyn FnMut()>, Option<i32>);

/// A wait for a worker's next message.
struct Next {
    slot: Rc<RefCell<Slot>>,
    timer: Option<Timer>,
}

impl Future for Next {
    type Output = Reply;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Reply> {
        let mut s = self.slot.borrow_mut();
        let reply = match s.message.take() {
            Some(Ok(m)) => Reply::Message(m),
            Some(Err(e)) => Reply::Failed(e),
            None if s.timed_out => Reply::TimedOut,
            None => {
                s.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
        };
        drop(s);
        self.clear();
        Poll::Ready(reply)
    }
}

impl Next {
    fn clear(&mut self) {
        if let Some((_fire, Some(handle))) = self.timer.take()
            && let Some(w) = web_sys::window()
        {
            w.clear_timeout_with_handle(handle);
        }
    }
}

impl Drop for Next {
    fn drop(&mut self) {
        self.clear();
    }
}

// ---- the page's `<main>` --------------------------------------------------------------------

/// The page's `<main>` as the shell's [`Mount`]: a map from node id to its DOM node.
pub struct DomMount {
    document: Document,
    root: Element,
    nodes: HashMap<NodeId, Node>,
    notice: Option<Element>,
}

impl DomMount {
    fn element(&self, node: NodeId) -> Option<&Element> {
        self.nodes.get(&node)?.dyn_ref::<Element>()
    }
}

/// The DOM, read for [`adoption`].
struct Dom;

impl DomRead for Dom {
    type Node = Node;

    fn children(&self, node: &Node) -> Vec<Node> {
        let list = node.child_nodes();
        (0..list.length()).filter_map(|i| list.item(i)).collect()
    }

    fn item(&self, node: &Node) -> DomItem {
        match node.node_type() {
            Node::ELEMENT_NODE => DomItem::Element(
                node.dyn_ref::<Element>()
                    .and_then(|e| e.get_attribute(html::NODE_ATTRIBUTE)),
            ),
            Node::TEXT_NODE => DomItem::Text(node.text_content().unwrap_or_default()),
            _ => DomItem::Other,
        }
    }
}

impl Mount for DomMount {
    fn adopt(&mut self, tree: &Tree) -> bool {
        match adoption(&Dom, &self.root.clone().into(), tree) {
            Some(pairs) => {
                self.nodes = pairs.into_iter().collect();
                true
            }
            None => false,
        }
    }

    fn reset(&mut self) {
        self.nodes.clear();
        self.root.set_text_content(None);
    }

    fn create_element(&mut self, node: NodeId) {
        if let Ok(el) = self.document.create_element(html::TAG) {
            let _ = el.set_attribute(html::NODE_ATTRIBUTE, &node.to_string());
            self.nodes.insert(node, el.into());
        }
    }

    fn create_text(&mut self, node: NodeId, text: &str) {
        self.nodes
            .insert(node, self.document.create_text_node(text).into());
    }

    fn set_attribute(&mut self, node: NodeId, name: &'static str, value: &str) {
        if let Some(el) = self.element(node) {
            let _ = el.set_attribute(name, value);
        }
    }

    fn remove_attribute(&mut self, node: NodeId, name: &'static str) {
        if let Some(el) = self.element(node) {
            let _ = el.remove_attribute(name);
        }
    }

    fn set_text(&mut self, node: NodeId, text: &str) {
        if let Some(n) = self.nodes.get(&node) {
            n.set_text_content(Some(text));
        }
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        let (Some(p), Some(c)) = (self.nodes.get(&parent), self.nodes.get(&child)) else {
            return;
        };
        if let Some(old) = c.parent_node() {
            let _ = old.remove_child(c);
        }
        let before = u32::try_from(index)
            .ok()
            .and_then(|i| p.child_nodes().item(i));
        let _ = p.insert_before(c, before.as_ref());
    }

    fn remove(&mut self, node: NodeId) {
        if let Some(n) = self.nodes.get(&node)
            && let Some(parent) = n.parent_node()
        {
            let _ = parent.remove_child(n);
        }
    }

    fn forget(&mut self, nodes: &[NodeId]) {
        for n in nodes {
            self.nodes.remove(n);
        }
    }

    fn set_root(&mut self, node: NodeId) {
        let Some(n) = self.nodes.get(&node) else {
            return;
        };
        self.root.set_text_content(None);
        let _ = self.root.append_child(n);
    }

    fn show_notice(&mut self, notice: Option<&str>) {
        match notice {
            None => {
                if let Some(n) = self.notice.take() {
                    n.remove();
                }
            }
            Some(text) => {
                if self.notice.is_none() {
                    let Ok(n) = self.document.create_element("div") else {
                        return;
                    };
                    let _ = n.set_attribute("class", "rweb-notice");
                    let _ = n.set_attribute("role", "status");
                    if let Some(parent) = self.root.parent_node() {
                        let _ = parent.insert_before(&n, Some(&self.root));
                    }
                    self.notice = Some(n);
                }
                if let Some(n) = &self.notice {
                    n.set_text_content(Some(text));
                }
            }
        }
    }
}
