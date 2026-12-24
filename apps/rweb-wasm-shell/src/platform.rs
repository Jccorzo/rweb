//! What the shell needs from the platform it runs on: compiling the guest module, HTTP on the
//! page's origin, the exchange of a page that runs on its server, the page's location and
//! session marks, and the developer's console. The browser's is `web::WebPlatform`; tests use
//! Wasmtime and the example's server.

use std::rc::Rc;
use std::time::Duration;

use rweb_host::LocalFuture;
use rweb_host::guest::{GuestModule, MAX_TABLE_ELEMENTS, MAX_TABLES, StopReason, check_interface};
use rweb_host::module::{Interface, read_interface};
use rweb_host::server_page::{ServerAnswer, ServerLink};

use crate::boot::BootGuest;

/// One HTTP request on the page's origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebRequest {
    /// `GET` or `POST`.
    pub method: Method,
    /// The path on the page's origin (`/_rweb/rpc/orders/load_order`), starting with one `/`.
    pub path: String,
    /// Its headers.
    pub headers: Vec<(&'static str, String)>,
    /// Its body.
    pub body: Vec<u8>,
}

/// An HTTP method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
}

/// The answer to a [`WebRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebResponse {
    /// Its status.
    pub status: u16,
    /// The value of its `X-Rweb-Schema` header, if it has one.
    pub schema: Option<String>,
    /// Its body, at most the request's bound.
    pub body: Vec<u8>,
}

/// The answer to a request for the stream of a page that runs on its server, on its way or in.
/// Whoever holds it answers for the page's instance, which the stream names. Dropped before it
/// is in, it is given up: the request is aborted, or the server is told that the instance is left.
pub type StreamAnswer = LocalFuture<Result<ServerAnswer, String>>;

/// The platform the shell runs on.
pub trait Platform {
    /// Compiles the guest module at its address ([`BootGuest::path`]) and checks its
    /// interface against the contract; the module is the one its boot data names (its size is
    /// checked; its hash is not, see `docs/SECURITY.md`).
    fn compile(&self, guest: &BootGuest) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>>;

    /// Sends `request` to the page's origin, with the page's cookies. A body longer than
    /// `max_body` is an error, read no further.
    fn fetch(
        &self,
        request: WebRequest,
        max_body: usize,
    ) -> LocalFuture<Result<WebResponse, String>>;

    /// Asks for the page's own address again, `path` with the location's query, with `headers`
    /// (`GET`, with the page's cookies): the frame stream of a page that runs on its server. The
    /// answer comes from the server, never from a cache, and from that address: a redirect is an
    /// error. Its body is read as it arrives.
    fn open_page(&self, path: &str, headers: Vec<(String, String)>) -> StreamAnswer;

    /// What carries the exchange of a page that runs on its server.
    fn server(&self) -> Rc<dyn ServerLink>;

    /// Resolves in a later task of the page's thread, soon and once: until then the browser may draw
    /// and tell the page what the user did. In a page nobody sees, too, where the browser draws
    /// nothing and has its timers wait: what is left of an answer is taken there as well.
    fn next_task(&self) -> LocalFuture<()>;

    /// The page's origin (`https://example.com`).
    fn origin(&self) -> String;

    /// Loads `target` (a path, or a URL already checked) as a new page.
    fn navigate(&self, target: &str);

    /// Loads the page again.
    fn reload(&self);

    /// Sets the session mark `key` and says whether it was not set before (marks last as long
    /// as the browser tab's session).
    fn mark_once(&self, key: &str) -> bool;

    /// The page's address: its path and query.
    fn address(&self) -> String;

    /// Keeps `text`, whole, in place of what was kept, for the page that [`Platform::reload`]
    /// brings: with this visit to the address, so no other visit finds it, also when that load
    /// brings another page or none. Returns `false`, keeping nothing, when the browser does not.
    fn keep(&self, text: &str) -> bool;

    /// Takes away what the page before kept.
    fn take_kept(&self) -> Option<String>;

    /// The page became interactive: what runs it took it over (`performance.mark`).
    fn interactive(&self);

    /// A line for the developer's console.
    fn log(&self, line: &str);

    /// The time now, by a clock that never goes back, since a start of its own; `None`, the
    /// default, without one: a text input with a quiet time then reports each edit. A platform
    /// with a clock has a timer ([`ServerLink::after`]).
    fn now(&self) -> Option<Duration> {
        None
    }
}

/// Checks the module `bytes` the platform compiled before anything of it runs, as the native
/// engine checks a module it compiled: the size its boot data gave, then the interface read from
/// the bytes ([`read_interface`]) against the contract ([`check_interface`]), one memory, at most
/// [`MAX_TABLES`] tables starting with at most [`MAX_TABLE_ELEMENTS`] elements between them.
/// The engine (the browser's) checks the rest when it compiles.
pub fn check_module(bytes: &[u8], size: u32) -> Result<Interface, StopReason> {
    if bytes.len() != size as usize {
        return Err(StopReason::Invalid(format!(
            "the module is {} bytes; the page's boot data says {size}",
            bytes.len()
        )));
    }
    let i = read_interface(bytes).map_err(|e| StopReason::Invalid(e.0))?;
    check_interface(&i.imports, &i.exports)?;
    if i.memories > 1 {
        return Err(StopReason::Invalid(format!(
            "the module declares {} memories; a guest has one",
            i.memories
        )));
    }
    if i.tables > MAX_TABLES {
        return Err(StopReason::Invalid(format!(
            "the module declares {} tables; a guest may have at most {MAX_TABLES}",
            i.tables
        )));
    }
    if i.initial_table_elements > MAX_TABLE_ELEMENTS as u64 {
        return Err(StopReason::Memory);
    }
    Ok(i)
}
