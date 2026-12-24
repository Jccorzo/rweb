//! The shell in the browser (wasm32 only): the page's `<main>` as its [`Mount`], and the web
//! platform: the guest module compiled by the browser and run in a dedicated worker, HTTP with
//! `fetch`, the exchange of a page that runs on its server ([`WebLink`]), the location, session
//! marks and `performance.mark`.
//!
//! `boot.js` starts it: when the page's head preloads a guest module, it creates the worker and
//! starts compiling the module (`WebAssembly.compileStreaming`, which reads the bytes as they
//! arrive); when the page runs on its server, it asks for the page's stream there ([`Asked`]); it
//! listens for clicks on `<main>` and keeps the first ones, instantiates this
//! module, then calls [`boot`] and hands every later click to [`Page::click`], what the user
//! does with the page's controls to [`Page::input`], [`Page::focus`], [`Page::blur`],
//! [`Page::compose`], [`Page::enter`], [`Page::checked`] and [`Page::choose`], what closes what the
//! page shows over itself to [`Page::over`], [`Page::press`], [`Page::follow`] and
//! [`Page::closed`], the page's
//! leaving and coming back to [`Page::hide`] and [`Page::show`], and, before the browser draws a
//! page that was scrolled, [`Page::look`]. A form's submit event never
//! submits anything (the loader prevents it): a submit is a click on its button, or Enter.
//!
//! A page that runs on its server has no module, so no worker is made for it: its answers are
//! read from `fetch`'s body as they arrive, their time bound is a timer of this document, and each
//! turn of a long one is a task of its own ([`Tasks`]).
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
use std::collections::{HashMap, VecDeque};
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
use rweb_host::server_page::{AnswerBody, ServerAnswer, ServerLink, ServerRequest};
use rweb_view::behaviour::Keystroke;
use rweb_view::list::UNITS;
use rweb_view::overlay::{OverlayKind, Rect};
use rweb_view::{Action, ControlKind, ControlValue, NodeId, Tree, html};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Document, Element, MessageChannel, MessageEvent, MessagePort, Node, Window, Worker};

use crate::boot::BootGuest;
use crate::dom::{DomItem, DomRead, adoption, fill};
use crate::lists::Layout;
use crate::mount::Mount;
use crate::overlays::Stage;
use crate::platform::{Method, Platform, StreamAnswer, WebRequest, WebResponse, check_module};
use crate::shell::Shell;

/// The property of the state of the tab's history entry where a page that is loaded again leaves
/// what it has to say ([`crate::again`]). The loader takes it away when no shell starts.
const KEPT: &str = "rweb-kept";

/// The page, as `boot.js` holds it.
#[wasm_bindgen]
pub struct Page {
    shell: Rc<Shell>,
}

/// The node id an event carries ([`html::NODE_ATTRIBUTE`]).
fn node_id(node: &str) -> Option<NodeId> {
    node.parse().ok().and_then(NodeId::new)
}

/// Runs what the shell left to do, on the page's event loop.
fn run(work: Option<LocalFuture<()>>) {
    if let Some(work) = work {
        wasm_bindgen_futures::spawn_local(work);
    }
}

#[wasm_bindgen]
impl Page {
    /// The user clicked the button whose [`html::NODE_ATTRIBUTE`] is `node`: a page's button or
    /// box, or a disclosure.
    pub fn click(&self, node: &str) {
        let Some(node) = node_id(node) else {
            return;
        };
        if let Some(work) = self.shell.click(node) {
            wasm_bindgen_futures::spawn_local(work);
        }
    }

    fn act(&self, action: Action) {
        run(self.shell.act(action));
    }

    /// The text of the text input `node` is now `text` (an `input` event).
    pub fn input(&self, node: &str, text: String) {
        if let Some(node) = node_id(node) {
            self.act(Action::Edit { node, text });
        }
    }

    /// The focus moved to the element of `node` (a `focusin`).
    pub fn focus(&self, node: &str) {
        if let Some(node) = node_id(node) {
            run(self.shell.focused(node));
        }
    }

    /// The pointer was pressed on the element of `node`, or on none of the page's.
    pub fn press(&self, node: Option<String>) {
        run(self.shell.press(node.as_deref().and_then(node_id)));
    }

    /// The user followed the link `node`, which the browser does by itself.
    pub fn follow(&self, node: &str) {
        if let Some(node) = node_id(node) {
            self.act(Action::Activate(node));
        }
    }

    /// Whether a key pressed on the page did something in what it has open, and is to do nothing
    /// else: `key` is the event's, held with no modifier but shift.
    pub fn over(&self, key: &str) -> bool {
        let (taken, work) = self.shell.overlay_key(key);
        run(work);
        taken
    }

    /// The browser closed the dialog `node` by itself, or asks to (a `close`, or a `cancel`).
    pub fn closed(&self, node: &str) {
        if let Some(node) = node_id(node) {
            run(self.shell.closed(node));
        }
    }

    /// The focus left the page's elements (a `focusout` to nothing of the page).
    pub fn blur(&self) {
        self.act(Action::Blur);
    }

    /// An input method began (`active`) or ended composing in text input `node`.
    pub fn compose(&self, node: &str, active: bool) {
        if let Some(node) = node_id(node) {
            self.act(Action::Compose { node, active });
        }
    }

    /// Enter in single-line input `node` (not while composing).
    pub fn enter(&self, node: &str) {
        if let Some(node) = node_id(node) {
            self.act(Action::Enter(node));
        }
    }

    /// The node (its element's `data-rweb-node`) that a key pressed on the page activates now, if
    /// the page bound it: `key` is the event's, `secondary` whether the platform's own modifier
    /// was held (command on Apple's, control elsewhere), `other` whether one was that is neither
    /// it nor shift.
    pub fn key(&self, key: &str, secondary: bool, shift: bool, other: bool) -> Option<String> {
        let stroke = Keystroke {
            key,
            secondary,
            shift,
            other,
        };
        self.shell.shortcut(&stroke).map(|node| node.to_string())
    }

    /// The checkbox or switch `node` is now `checked` (a `change`).
    pub fn checked(&self, node: &str, checked: bool) {
        let Some((node, _)) = node_id(node).and_then(|n| self.shell.control_of(n)) else {
            return;
        };
        if self.shell.shown(node) != Some(ControlValue::Checked(checked)) {
            self.act(Action::Toggle(node));
        }
    }

    /// The user chose `value` in the select `node`, or in the radio group of choice `node`
    /// (a `change`).
    pub fn choose(&self, node: &str, value: String) {
        let Some((node, kind)) = node_id(node).and_then(|n| self.shell.control_of(n)) else {
            return;
        };
        if kind.is_list() {
            self.act(Action::Choose { node, value });
        }
    }

    /// The browser is about to draw, and what shows of the page may have moved.
    pub fn look(&self) {
        if let Some(work) = self.shell.look() {
            wasm_bindgen_futures::spawn_local(work);
        }
    }

    /// The page is `shown` now, or is not: it is in a tab behind another, or its window is
    /// hidden (`visibilitychange`).
    pub fn visible(&self, shown: bool) {
        run(self.shell.set_shown(shown));
    }

    /// The browser is leaving the page (`pagehide`).
    pub fn hide(&self) {
        self.shell.hide();
    }

    /// The browser shows the page again as it was (`pageshow` of a page it kept in memory).
    pub fn show(&self) {
        self.shell.show_again();
    }
}

/// Starts the shell on the page: `worker` runs the guest (none for a page without one);
/// `compile(url)` gives a promise of the module at `url` compiled and of its bytes (`[module,
/// bytes]`); `early` holds the node ids of the clicks made before (`dropped` more were not
/// kept); `stream` is the request for the page's stream the loader made meanwhile, if it made one,
/// the shell's from here on; `view` is what the loader sees of the window.
#[wasm_bindgen]
pub fn boot(
    worker: Option<Worker>,
    compile: Function,
    early: Array,
    dropped: u32,
    stream: Option<Asked>,
    view: View,
) -> Result<Page, JsValue> {
    let stream = stream.map(|asked| Ahead(Some(asked)));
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
        over: Vec::new(),
        view,
    };
    let platform = Rc::new(WebPlatform {
        window,
        origin,
        worker: RefCell::new(worker),
        compile,
        tasks: Tasks::new()?,
    });
    let shell = Rc::new(Shell::new(Box::new(mount), platform.clone()));
    if dropped > 0 {
        platform.log(&format!(
            "{dropped} clicks made before the shell started were not kept"
        ));
    }
    let stream = stream.map(|ahead| -> StreamAnswer { Box::pin(ahead.answer()) });
    let work = shell.boot_with_stream(text.as_deref(), &path, stream);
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
    tasks: Tasks,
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

    fn open_page(&self, path: &str, headers: Vec<(String, String)>) -> StreamAnswer {
        let search = self.window.location().search().unwrap_or_default();
        let window = self.window.clone();
        let url = format!("{path}{search}");
        Box::pin(async move { answer_of(&window, Method::Get, &url, &headers, &[]).await })
    }

    fn server(&self) -> Rc<dyn ServerLink> {
        Rc::new(WebLink {
            window: self.window.clone(),
        })
    }

    fn next_task(&self) -> LocalFuture<()> {
        Box::pin(self.tasks.next())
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

    fn address(&self) -> String {
        let location = self.window.location();
        let part = |p: Result<String, JsValue>| p.unwrap_or_default();
        part(location.pathname()) + &part(location.search())
    }

    fn keep(&self, text: &str) -> bool {
        let state = Object::new();
        set_prop(&state, KEPT, &text.into());
        let history = self.window.history();
        history.is_ok_and(|h| h.replace_state(&state, "").is_ok())
    }

    fn take_kept(&self) -> Option<String> {
        let history = self.window.history().ok()?;
        let text = get_prop(&history.state().ok()?, KEPT).as_string()?;
        // What cannot be taken away is not used: every later load of the entry would find it.
        history.replace_state(&JsValue::NULL, "").ok()?;
        Some(text)
    }

    fn interactive(&self) {
        if let Some(p) = self.window.performance() {
            let _ = p.mark("rweb-interactive");
        }
    }

    fn log(&self, line: &str) {
        web_sys::console::log_1(&JsValue::from_str(&format!("rweb: {line}")));
    }

    fn now(&self) -> Option<Duration> {
        let since_start = self.window.performance()?.now();
        Duration::try_from_secs_f64(since_start / 1000.0).ok()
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

// ---- a page that runs on its server ---------------------------------------------------------

/// The exchange of a page that runs on its server, over `fetch`: same origin, with the page's
/// cookies, never from the browser's cache. The browser adds `Origin` and `Sec-Fetch-Site`.
pub struct WebLink {
    window: Window,
}

impl ServerLink for WebLink {
    fn send(&self, request: ServerRequest) -> LocalFuture<Result<ServerAnswer, String>> {
        let window = self.window.clone();
        Box::pin(async move {
            let ServerRequest {
                path,
                headers,
                body,
            } = request;
            answer_of(&window, Method::Post, path, &headers, &body).await
        })
    }

    fn after(&self, time: Duration) -> Option<LocalFuture<()>> {
        Some(Box::pin(Timeout::new(time)))
    }

    /// Sent while the page goes away: `keepalive` lets the request outlive it.
    fn leave(&self, request: ServerRequest) {
        let sent =
            uncached(Method::Post, &request.headers, &request.body).and_then(|init: Init| {
                set_prop(&init, "keepalive", &true.into());
                web_sys::Request::new_with_str_and_init(request.path, &init)
                    .map_err(|e| message(&e))
            });
        if let Ok(request) = sent {
            let done = JsFuture::from(self.window.fetch_with_request(&request));
            // Nothing waits for it; what became of it is only not reported as unhandled.
            wasm_bindgen_futures::spawn_local(async move {
                let _ = done.await;
            });
        }
    }
}

type Init = web_sys::RequestInit;

/// What every request of such a page is made with.
fn uncached(method: Method, headers: &[(String, String)], body: &[u8]) -> Result<Init, String> {
    let init = Init::new();
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    init.set_mode(web_sys::RequestMode::SameOrigin);
    init.set_cache(web_sys::RequestCache::NoStore);
    init.set_redirect(web_sys::RequestRedirect::Error);
    match method {
        Method::Get => init.set_method("GET"),
        Method::Post => {
            init.set_method("POST");
            init.set_body(&Uint8Array::from(body));
        }
    }
    let list = web_sys::Headers::new().map_err(|e| message(&e))?;
    for (name, value) in headers {
        list.append(name, value).map_err(|e| message(&e))?;
    }
    init.set_headers(&list);
    Ok(init)
}

/// The answer to a request of a page that runs on its server, its body read as it arrives.
/// Dropped at any point, the request is aborted.
async fn answer_of(
    window: &Window,
    method: Method,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<ServerAnswer, String> {
    let init = uncached(method, headers, body)?;
    let abort = Abort(web_sys::AbortController::new().map_err(|e| message(&e))?);
    init.set_signal(Some(&abort.0.signal()));
    let request = web_sys::Request::new_with_str_and_init(url, &init).map_err(|e| message(&e))?;
    let response: web_sys::Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|e| message(&e))?
        .dyn_into()
        .map_err(|_| "fetch gave no response".to_owned())?;
    let reader = match response.body() {
        None => None,
        Some(stream) => Some(
            stream
                .get_reader()
                .dyn_into()
                .map_err(|_| "the body has no reader".to_owned())?,
        ),
    };
    Ok(ServerAnswer {
        status: response.status(),
        content_type: response.headers().get("content-type").ok().flatten(),
        body: Box::new(WebBody {
            reader,
            reading: None,
            _abort: abort,
        }),
    })
}

#[wasm_bindgen]
extern "C" {
    /// The request for the page's stream that the loader made while the shell was on its way.
    pub type Asked;

    /// Its answer, once that named the page's instance or ended: `{status, type, bytes}`.
    #[wasm_bindgen(method, getter)]
    fn answer(this: &Asked) -> js_sys::Promise;

    /// Nobody uses it: the server is told that its instance is left, once that is named.
    #[wasm_bindgen(method, js_name = giveUp)]
    fn give_up(this: &Asked);
}

#[wasm_bindgen]
extern "C" {
    /// What the loader sees of the window, from before the shell is in.
    pub type View;

    /// Has [`Page::look`] called before the browser draws next, as the loader does when the
    /// document is loaded and when the browser is done scrolling.
    #[wasm_bindgen(method)]
    fn look(this: &View);

    /// Whether the browser scrolls something now.
    #[wasm_bindgen(method)]
    fn scrolling(this: &View) -> bool;

    /// Whether the user did anything in the document yet.
    #[wasm_bindgen(method)]
    fn touched(this: &View) -> bool;
}

/// [`Asked`], as the shell holds it: dropped before its answer is in, it is given up.
struct Ahead(Option<Asked>);

impl Ahead {
    async fn answer(mut self) -> Result<ServerAnswer, String> {
        let promise = self.0.as_ref().map(Asked::answer);
        let answer = JsFuture::from(promise.ok_or("nothing was asked for")?).await;
        // What it says is the shell's now, and so is the instance it may name.
        self.0 = None;
        let answer = answer.map_err(|e| message(&e))?;
        let status = get_prop(&answer, "status").as_f64().unwrap_or_default();
        let bytes = Uint8Array::new(&get_prop(&answer, "bytes")).to_vec();
        Ok(ServerAnswer {
            status: status as u16,
            content_type: get_prop(&answer, "type").as_string(),
            body: Box::new(Whole(Some(bytes))),
        })
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        if let Some(asked) = &self.0 {
            asked.give_up();
        }
    }
}

/// A body that is in.
struct Whole(Option<Vec<u8>>);

impl AnswerBody for Whole {
    fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        Poll::Ready(self.0.take().map(Ok))
    }
}

/// Aborts its request when dropped (one that is over is not affected).
struct Abort(web_sys::AbortController);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A response's body, read chunk by chunk.
struct WebBody {
    /// `None` once it ended.
    reader: Option<web_sys::ReadableStreamDefaultReader>,
    /// The read that is waited for.
    reading: Option<JsFuture>,
    _abort: Abort,
}

impl AnswerBody for WebBody {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        let Some(reader) = &self.reader else {
            return Poll::Ready(None);
        };
        let reading = self
            .reading
            .get_or_insert_with(|| JsFuture::from(reader.read()));
        let read = match Pin::new(reading).poll(cx) {
            Poll::Ready(read) => read,
            Poll::Pending => return Poll::Pending,
        };
        self.reading = None;
        let chunk = match read {
            Ok(chunk) => chunk,
            Err(e) => {
                self.reader = None;
                return Poll::Ready(Some(Err(message(&e))));
            }
        };
        if get_prop(&chunk, "done").is_truthy() {
            self.reader = None;
            return Poll::Ready(None);
        }
        let bytes = Uint8Array::new(&get_prop(&chunk, "value")).to_vec();
        Poll::Ready(Some(Ok(bytes)))
    }
}

/// A timer: runs its callback once, unless it is dropped first.
struct Timer {
    _fire: Closure<dyn FnMut()>,
    /// `None` when it could not be set.
    handle: Option<i32>,
}

impl Timer {
    fn new(within: Duration, fire: impl FnOnce() + 'static) -> Self {
        let fire = Closure::once(fire);
        let ms = i32::try_from(within.as_millis()).unwrap_or(i32::MAX);
        let handle = web_sys::window().and_then(|w| {
            w.set_timeout_with_callback_and_timeout_and_arguments_0(
                fire.as_ref().unchecked_ref(),
                ms,
            )
            .ok()
        });
        Self {
            _fire: fire,
            handle,
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let (Some(handle), Some(w)) = (self.handle, web_sys::window()) {
            w.clear_timeout_with_handle(handle);
        }
    }
}

/// Resolves once it is said to have passed.
#[derive(Clone, Default)]
struct Passing(Rc<RefCell<Passed>>);

#[derive(Default)]
struct Passed {
    passed: bool,
    waker: Option<Waker>,
}

impl Passing {
    fn passed(&self) {
        let waker = {
            let mut s = self.0.borrow_mut();
            s.passed = true;
            s.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl Future for Passing {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut s = self.0.borrow_mut();
        if s.passed {
            return Poll::Ready(());
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Resolves once its time passed.
struct Timeout {
    passing: Passing,
    _timer: Timer,
}

impl Timeout {
    fn new(time: Duration) -> Self {
        let passing = Passing::default();
        let fired = passing.clone();
        let timer = Timer::new(time, move || fired.passed());
        Self {
            passing,
            _timer: timer,
        }
    }
}

impl Future for Timeout {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.passing).poll(cx)
    }
}

/// Later tasks of the page's thread, each begun by a message the page sends itself. The browser may
/// draw between two. A timer would do in a tab in front; in one behind another the browser holds
/// timers back, and draws no frame to wait for, but delivers messages as ever.
struct Tasks {
    /// Where the messages go in; the port they come out of lives as long as this one.
    to: MessagePort,
    /// Those asked for, in the order of their messages.
    asked: Rc<RefCell<VecDeque<Passing>>>,
    _begun: Closure<dyn FnMut()>,
}

impl Tasks {
    fn new() -> Result<Self, JsValue> {
        let channel = MessageChannel::new()?;
        let asked = Rc::new(RefCell::new(VecDeque::<Passing>::new()));
        let begun = {
            let asked = asked.clone();
            Closure::<dyn FnMut()>::new(move || {
                let next = asked.borrow_mut().pop_front();
                if let Some(next) = next {
                    next.passed();
                }
            })
        };
        let begins = Some(begun.as_ref().unchecked_ref());
        channel.port1().set_onmessage(begins);
        Ok(Self {
            to: channel.port2(),
            asked,
            _begun: begun,
        })
    }

    fn next(&self) -> Passing {
        let next = Passing::default();
        self.asked.borrow_mut().push_back(next.clone());
        // It fails only for what cannot be copied.
        let _ = self.to.post_message(&JsValue::NULL);
        next
    }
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
                None => return Err(StopReason::Engine("the guest has no worker".into())),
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
            Timer::new(within, move || {
                let mut s = slot.borrow_mut();
                s.timed_out = true;
                if let Some(w) = s.waker.take() {
                    w.wake();
                }
            })
        };
        Next {
            slot: self.slot.clone(),
            timer: Some(timer),
        }
    }
}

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
        self.timer = None;
        Poll::Ready(reply)
    }
}

// ---- the page's `<main>` --------------------------------------------------------------------

/// The page's `<main>` as the shell's [`Mount`]: a map from node id to its DOM node.
pub struct DomMount {
    document: Document,
    root: Element,
    nodes: HashMap<NodeId, Node>,
    notice: Option<Element>,
    /// What is over the page, the last on top.
    over: Vec<(NodeId, Over)>,
    view: View,
}

/// How an element is over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// A dialog the browser shows as a modal one.
    Modal,
    /// A popover of the browser's.
    Popover,
    /// By its style alone, in a browser that has neither: a dialog where it is in the page, and a
    /// popover or menu in the window.
    Styled,
}

impl Over {
    /// Puts `el` over the page, as what it is.
    fn put(el: &Element, kind: OverlayKind) -> Self {
        if kind == OverlayKind::Dialog {
            // Open where it is in the page, as the server wrote it, it is not modal.
            let _ = el.remove_attribute("open");
            if call(el, "showModal") {
                return Self::Modal;
            }
            let _ = el.set_attribute("open", "");
            return Self::Styled;
        }
        let _ = el.set_attribute(html::OVER_ATTRIBUTE, "");
        // What closes it is the page's controls' to say.
        let _ = el.set_attribute("popover", "manual");
        if call(el, "showPopover") {
            return Self::Popover;
        }
        let _ = el.remove_attribute("popover");
        Self::Styled
    }

    /// Whether `el` is over the page this way: the browser may have closed it, and an element built
    /// again never was.
    fn stands(self, el: &Element) -> bool {
        match self {
            Self::Modal => el.matches(":modal").unwrap_or(false),
            Self::Popover => el.matches(":popover-open").unwrap_or(false),
            Self::Styled => el.has_attribute("open") || el.has_attribute(html::OVER_ATTRIBUTE),
        }
    }

    /// Takes `el` back to where it is in the page.
    fn take_down(self, el: &Element) {
        match self {
            Self::Modal => {
                call(el, "close");
                let _ = el.set_attribute("open", "");
                return;
            }
            Self::Popover => {
                call(el, "hidePopover");
                let _ = el.remove_attribute("popover");
            }
            Self::Styled => {}
        }
        let _ = el.remove_attribute(html::OVER_ATTRIBUTE);
        DomMount::set_style(el, "transform", "");
    }
}

/// Calls method `name` of `o`, which takes nothing. Whether there is one, and it did not refuse.
fn call(o: &JsValue, name: &str) -> bool {
    get_prop(o, name)
        .dyn_ref::<Function>()
        .is_some_and(|f| f.call0(o).is_ok())
}

/// Where `el` is in the window.
fn place_of(el: &Element) -> Rect {
    let rect = el.get_bounding_client_rect();
    let side = |name| get_prop(&rect, name).as_f64().unwrap_or(0.0);
    Rect {
        x: side("left"),
        y: side("top"),
        width: side("width"),
        height: side("height"),
    }
}

impl Stage for DomMount {
    fn show_over(&mut self, open: &[(NodeId, OverlayKind)]) -> bool {
        let same = (self.over.iter().zip(open))
            .take_while(|((is, how), (node, _))| {
                is == node && self.element(*is).is_some_and(|el| how.stands(el))
            })
            .count();
        if same == open.len() && same == self.over.len() {
            return false;
        }
        for (node, how) in self.over.split_off(same).into_iter().rev() {
            if let Some(el) = self.element(node) {
                how.take_down(el);
            }
        }
        for (node, kind) in &open[same..] {
            if let Some(how) = self.element(*node).map(|el| Over::put(el, *kind)) {
                self.over.push((*node, how));
            }
        }
        true
    }

    fn set_role(&mut self, node: NodeId, role: Option<&str>) {
        let Some(el) = self.element(node) else { return };
        let el = Self::lead(el).unwrap_or_else(|| el.clone());
        let _ = match role {
            Some(role) => el.set_attribute("role", role),
            None => el.remove_attribute("role"),
        };
    }

    fn rect(&self, node: NodeId) -> Option<Rect> {
        self.element(node).map(place_of)
    }

    fn window(&self) -> (f64, f64) {
        let Some(el) = self.document.document_element() else {
            return (0.0, 0.0);
        };
        let side = |name| get_prop(&el, name).as_f64().unwrap_or(0.0);
        (side("clientWidth"), side("clientHeight"))
    }

    fn put(&mut self, node: NodeId, x: f64, y: f64) {
        let Some(el) = self.element(node) else { return };
        // From where it is by itself, whatever that is: what is around it may move it.
        Self::set_style(el, "transform", "");
        let by_itself = place_of(el);
        let by = format!("translate({}px, {}px)", x - by_itself.x, y - by_itself.y);
        Self::set_style(el, "transform", &by);
    }

    fn set_focus(&mut self, node: Option<NodeId>) {
        let active = self.document.active_element();
        let body = get_prop(&self.document, "body").dyn_into::<Element>().ok();
        let ours = active
            .as_ref()
            .is_none_or(|active| self.root.contains(Some(active)) || Some(active) == body.as_ref());
        if !ours {
            return;
        }
        let Some(node) = node else {
            if let Some(active) = active.filter(|a| Some(a) != body.as_ref()) {
                call(&active, "blur");
            }
            return;
        };
        let Some(el) = self.element(node).cloned() else {
            return;
        };
        let to = Self::lead(&el).or_else(|| Self::choice(&el)).unwrap_or(el);
        // A dialog or menu in which nothing takes the focus has it itself.
        let over = self.over.iter().any(|(n, _)| *n == node);
        if over && !to.has_attribute("tabindex") {
            let _ = to.set_attribute("tabindex", "-1");
        }
        call(&to, "focus");
    }
}

impl DomMount {
    /// The lead of the choice of radio group `el` that takes the focus: the one chosen, or the first
    /// that can be.
    fn choice(el: &Element) -> Option<Element> {
        let list = el.children();
        let leads: Vec<Element> = (0..list.length())
            .filter_map(|i| list.item(i).and_then(|o| Self::lead(&o)))
            .collect();
        let is = |l: &Element, name| get_prop(l, name).as_bool() == Some(true);
        let chosen = leads.iter().find(|l| is(l, "checked"));
        let chosen = chosen.or_else(|| leads.iter().find(|l| !is(l, "disabled")));
        chosen.cloned()
    }

    fn element(&self, node: NodeId) -> Option<&Element> {
        self.nodes.get(&node)?.dyn_ref::<Element>()
    }

    /// The lead element of `el` (its first child, an `input` without a node id).
    fn lead(el: &Element) -> Option<Element> {
        let first = el.first_element_child()?;
        (first.tag_name().eq_ignore_ascii_case(html::LEAD_TAG)
            && !first.has_attribute(html::NODE_ATTRIBUTE))
        .then_some(first)
    }

    /// The inner element of `el` (its first child, of the tag that one like it has and without a
    /// node id), if it is one that has one.
    fn inner(el: &Element) -> Option<Element> {
        let tag = html::inner_tag(&el.tag_name().to_ascii_lowercase())?;
        let first = el.first_element_child()?;
        (first.tag_name().eq_ignore_ascii_case(tag) && !first.has_attribute(html::NODE_ATTRIBUTE))
            .then_some(first)
    }

    /// The element that scrolls `area`: the container's, or the one that scrolls the window.
    fn scroller(&self, area: Option<NodeId>) -> Option<Element> {
        match area {
            Some(node) => self.element(node).cloned(),
            None => self.document.document_element(),
        }
    }

    /// Sets property `name` of `el`'s own style to `value`, unless it is that already.
    fn set_style(el: &Element, name: &str, value: &str) {
        let style = get_prop(el, "style");
        if get_prop(&style, name).as_string().as_deref() != Some(value) {
            set_prop(&style, name, &value.into());
        }
    }
}

/// `n` CSS pixels, a property of `o`, in a list's units.
fn units(o: &JsValue, name: &str) -> i64 {
    let px = get_prop(o, name).as_f64().unwrap_or(0.0);
    (px * UNITS as f64).round() as i64
}

/// `n` of a list's units, as a length in CSS; nothing for no length.
fn length(n: i64) -> String {
    match n {
        0 => String::new(),
        n => format!("{}px", n as f64 / UNITS as f64),
    }
}

/// Where `el` is in the window, and how high it is.
fn bounds(el: &Element) -> (i64, i64) {
    let rect = el.get_bounding_client_rect();
    (units(&rect, "top"), units(&rect, "height"))
}

impl Layout for DomMount {
    fn height(&self, node: NodeId) -> Option<i64> {
        self.element(node).map(|el| bounds(el).1)
    }

    fn scrolled(&self, area: Option<NodeId>) -> i64 {
        self.scroller(area).map_or(0, |el| units(&el, "scrollTop"))
    }

    fn scrolling(&self) -> bool {
        self.view.scrolling()
    }

    fn seen(&self, list: NodeId, area: Option<NodeId>) -> Option<(i64, i64)> {
        let el = self.element(list)?;
        let list = bounds(el).0 + units(el, "clientTop");
        let scroller = self.scroller(area)?;
        let top = match area {
            Some(_) => bounds(&scroller).0 + units(&scroller, "clientTop"),
            // What it scrolls through is the window.
            None => 0,
        };
        let height = units(&scroller, "clientHeight");
        Some((top - list, top + height - list))
    }

    fn set_room(&mut self, list: NodeId, rows: &[(NodeId, i64)], after: i64) {
        for (row, above) in rows {
            if let Some(el) = self.element(*row) {
                Self::set_style(el, "marginTop", &length(*above));
            }
        }
        if let Some(el) = self.element(list) {
            Self::set_style(el, "paddingBottom", &length(after));
        }
    }

    fn show_rest(&mut self, node: NodeId, shown: bool) {
        // Its `display` may be the page's: what the page never writes takes it out.
        let (position, visibility) = if shown { ("", "") } else { ("fixed", "hidden") };
        if let Some(el) = self.element(node) {
            Self::set_style(el, "position", position);
            Self::set_style(el, "visibility", visibility);
        }
    }

    fn keep_place(&mut self, area: Option<NodeId>) {
        if let Some(el) = self.scroller(area) {
            Self::set_style(&el, "overflowAnchor", "none");
        }
    }

    fn scroll_by(&mut self, area: Option<NodeId>, by: i64) {
        if let Some(el) = self.scroller(area) {
            let to = self.scrolled(area) + by;
            set_prop(&el, "scrollTop", &(to as f64 / UNITS as f64).into());
        }
    }

    fn scrolled_across(&self, node: NodeId) -> i64 {
        self.element(node).map_or(0, |el| units(el, "scrollLeft"))
    }

    fn scroll_across(&mut self, node: NodeId, to: i64) {
        if let Some(el) = self.element(node) {
            set_prop(el, "scrollLeft", &(to as f64 / UNITS as f64).into());
        }
    }

    fn touched(&self) -> bool {
        self.view.touched()
    }

    fn loading(&self) -> bool {
        self.document.ready_state() != "complete"
    }

    fn look_soon(&mut self) {
        self.view.look();
    }
}

/// Property `name` of `o`, set to `value`.
fn set_prop(o: &JsValue, name: &str, value: &JsValue) {
    let _ = Reflect::set(o, &name.into(), value);
}

fn get_prop(o: &JsValue, name: &str) -> JsValue {
    Reflect::get(o, &name.into()).unwrap_or(JsValue::UNDEFINED)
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
            Some(found) => {
                self.nodes = found.bound.into_iter().collect();
                fill(self, tree, &found.empty);
                true
            }
            None => false,
        }
    }

    fn reset(&mut self) {
        self.nodes.clear();
        self.over.clear();
        self.root.set_text_content(None);
    }

    fn create_element(&mut self, node: NodeId, tag: &'static str) {
        if let Ok(el) = self.document.create_element(tag) {
            let _ = el.set_attribute(html::NODE_ATTRIBUTE, &node.to_string());
            self.nodes.insert(node, el.into());
        }
    }

    fn set_lead(&mut self, node: NodeId, attrs: &[(&'static str, String)]) {
        let Some(el) = self.element(node).cloned() else {
            return;
        };
        let lead = match Self::lead(&el) {
            Some(l) => l,
            None => {
                let Ok(l) = self.document.create_element(html::LEAD_TAG) else {
                    return;
                };
                let _ = el.insert_before(&l, el.first_child().as_ref());
                l
            }
        };
        for name in html::LEAD_ATTRIBUTES {
            match attrs.iter().find(|(n, _)| *n == name) {
                Some((_, v)) => {
                    let _ = lead.set_attribute(name, v);
                }
                None => {
                    let _ = lead.remove_attribute(name);
                }
            }
        }
    }

    fn set_inner(&mut self, node: NodeId, inner: &html::Inner) {
        let Some(el) = self.element(node).cloned() else {
            return;
        };
        let held = match Self::inner(&el) {
            Some(held) => held,
            None => {
                let Ok(held) = self.document.create_element(inner.tag) else {
                    return;
                };
                let _ = el.append_child(&held);
                held
            }
        };
        for name in html::INNER_ATTRIBUTES {
            match inner.attrs.iter().find(|(n, _)| *n == name) {
                Some((_, v)) => {
                    let _ = held.set_attribute(name, v);
                }
                None => {
                    let _ = held.remove_attribute(name);
                }
            }
        }
    }

    fn is_a(&self, node: NodeId, tag: &str) -> bool {
        self.element(node)
            .is_some_and(|el| el.tag_name().eq_ignore_ascii_case(tag))
    }

    fn set_value(&mut self, node: NodeId, value: &ControlValue) {
        let Some(el) = self.element(node).cloned() else {
            return;
        };
        match value {
            ControlValue::Text(t) => set_prop(&el, "value", &t.as_str().into()),
            ControlValue::Checked(c) => {
                if let Some(lead) = Self::lead(&el) {
                    set_prop(&lead, "checked", &(*c).into());
                }
            }
            ControlValue::Chosen(chosen) => {
                if el.tag_name().eq_ignore_ascii_case("select") {
                    set_prop(&el, "value", &chosen.as_deref().unwrap_or("").into());
                    return;
                }
                let list = el.children();
                for i in 0..list.length() {
                    if let Some(lead) = list.item(i).and_then(|o| Self::lead(&o)) {
                        let on = chosen.as_deref() == lead.get_attribute("value").as_deref();
                        set_prop(&lead, "checked", &on.into());
                    }
                }
            }
        }
    }

    fn value(&self, node: NodeId, kind: ControlKind) -> Option<ControlValue> {
        let el = self.element(node)?;
        Some(match kind {
            ControlKind::TextInput | ControlKind::TextArea => {
                ControlValue::Text(get_prop(el, "value").as_string()?)
            }
            ControlKind::Checkbox | ControlKind::Switch => {
                let lead = Self::lead(el)?;
                ControlValue::Checked(get_prop(&lead, "checked").as_bool()?)
            }
            ControlKind::Select => {
                ControlValue::Chosen(get_prop(el, "value").as_string().filter(|v| !v.is_empty()))
            }
            // Whether it is open is not the element's to hold: nobody could have changed it there.
            ControlKind::Disclosure => return None,
            ControlKind::RadioGroup => {
                let list = el.children();
                let chosen = (0..list.length())
                    .filter_map(|i| list.item(i).and_then(|o| Self::lead(&o)))
                    .find(|l| get_prop(l, "checked").as_bool() == Some(true))
                    .and_then(|l| l.get_attribute("value"));
                ControlValue::Chosen(chosen)
            }
        })
    }

    fn set_disclosed(
        &mut self,
        node: NodeId,
        target: NodeId,
        open: bool,
        over: Option<OverlayKind>,
    ) {
        let id = format!("rweb-node-{target}");
        match over {
            Some(OverlayKind::Dialog) => self.set_attribute(node, "aria-haspopup", "dialog"),
            Some(OverlayKind::Menu) => self.set_attribute(node, "aria-haspopup", "menu"),
            Some(OverlayKind::Popover) | None => self.remove_attribute(node, "aria-haspopup"),
        }
        self.set_attribute(node, "aria-expanded", if open { "true" } else { "false" });
        self.set_attribute(node, "aria-controls", &id);
        self.set_attribute(target, "id", &id);
        if open {
            self.remove_attribute(target, "hidden");
        } else {
            self.set_attribute(target, "hidden", "");
        }
    }

    fn clear_disclosed(&mut self, target: NodeId) {
        self.remove_attribute(target, "hidden");
        self.remove_attribute(target, "id");
    }

    fn focused(&self) -> Option<NodeId> {
        let active = self.document.active_element()?;
        if !self.root.contains(Some(&active)) {
            return None;
        }
        let found = active
            .closest(&format!("[{}]", html::NODE_ATTRIBUTE))
            .ok()??;
        node_id(&found.get_attribute(html::NODE_ATTRIBUTE)?)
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
        let Some(n) = self.nodes.get(&node) else {
            return;
        };
        let Some(el) = n.dyn_ref::<Element>() else {
            n.set_text_content(Some(text));
            return;
        };
        let el = &Self::inner(el).unwrap_or_else(|| el.clone());
        // An element's text: its text child after the lead, made if it has none.
        let last = el.last_child().filter(|c| c.node_type() == Node::TEXT_NODE);
        match last {
            Some(t) => t.set_text_content(Some(text)),
            None => {
                let t = self.document.create_text_node(text);
                let _ = el.append_child(&t);
            }
        }
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        let (Some(p), Some(c)) = (self.nodes.get(&parent), self.nodes.get(&child)) else {
            return;
        };
        if let Some(old) = c.parent_node() {
            let _ = old.remove_child(c);
        }
        let inner = p.dyn_ref::<Element>().and_then(Self::inner);
        let p = inner.as_deref().unwrap_or(p);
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
