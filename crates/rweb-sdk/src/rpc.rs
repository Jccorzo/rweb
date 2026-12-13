//! Calling server functions from the client.
//!
//! In a client build, the body of every `#[server]` function is a call to this module, and
//! the source the server projects for the browser calls [`call`] directly. Both go through the
//! [`RpcTransport`] the runtime installed on this thread; the SDK itself has no network code.
//!
//! The request body is the postcard encoding of the argument tuple, the response body the
//! postcard encoding of the function's `Result<T, E>`. Everything that can go wrong on the way
//! (no transport, the server was updated, the network failed, bytes that do not decode) comes
//! back as an [`RpcError`], converted into the function's own error type `E` through
//! `From<RpcError>`.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use std::cell::RefCell;
use std::rc::Rc;

use rweb_protocol::hash::SchemaHash;
use rweb_protocol::http::RpcName;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Why a call to a server function did not produce the function's own result.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RpcError {
    /// No transport is installed on this thread (the code is not running in a browser tab).
    NoTransport,
    /// The function's name is not a valid server function name.
    InvalidName(String),
    /// The build step's schema table has no entry for this function, so the call cannot say
    /// which schema it was built for.
    UnknownSchema(String),
    /// The server was updated and no longer has the schema this client was built with (HTTP
    /// 409). The browser loads the updated code; only functions marked
    /// `#[server(idempotent)]` are retried automatically.
    SchemaConflict {
        /// The server's current schema hash, if it sent one.
        current: Option<SchemaHash>,
    },
    /// The arguments could not be encoded, or the response could not be decoded.
    Codec(String),
    /// The request did not reach the server, or its answer did not come back.
    Transport(String),
    /// The server answered with an error status outside the function's own result.
    Server {
        /// The HTTP status.
        status: u16,
        /// The server's message.
        message: String,
    },
    /// A projected call carried a schema hash that is not `0x` and 16 hex digits.
    InvalidSchema(String),
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTransport => f.write_str("no RPC transport is installed on this thread"),
            Self::InvalidName(name) => write!(f, "`{name}` is not a valid server function name"),
            Self::UnknownSchema(name) => write!(f, "no schema hash is known for `{name}`"),
            Self::SchemaConflict { .. } => {
                f.write_str("the server was updated; this page is loading the new version")
            }
            Self::Codec(e) => write!(f, "could not encode or decode the call: {e}"),
            Self::Transport(e) => write!(f, "the call did not complete: {e}"),
            Self::Server { status, message } => write!(f, "server error {status}: {message}"),
            Self::InvalidSchema(text) => write!(f, "`{text}` is not a schema hash"),
        }
    }
}

impl std::error::Error for RpcError {}

/// Bounds on decoding a server function's arguments from untrusted request bytes, beyond the
/// body size the server limits first. Every value decoded counts against `max_values` (so
/// elements that take no bytes cannot loop forever), and every nested struct, enum, tuple,
/// sequence, map or option against `max_depth` (so a recursive type cannot exhaust the stack).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct DecodeLimits {
    /// Deepest nesting. Default: 64.
    pub max_depth: u32,
    /// Most values decoded in all. Default: 1,048,576.
    pub max_values: u64,
}

impl DecodeLimits {
    /// Depth 64, 1,048,576 values.
    pub const DEFAULT: Self = Self {
        max_depth: 64,
        max_values: 1 << 20,
    };

    /// With a different `max_depth`.
    #[must_use]
    pub const fn with_max_depth(mut self, value: u32) -> Self {
        self.max_depth = value;
        self
    }

    /// With a different `max_values`.
    #[must_use]
    pub const fn with_max_values(mut self, value: u64) -> Self {
        self.max_values = value;
        self
    }
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One call, as the transport sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcRequest {
    /// The function; its path is [`RpcName::rpc_path`].
    pub name: RpcName,
    /// The schema hash the calling code was built with (the `X-Rweb-Schema` header).
    pub schema: SchemaHash,
    /// Whether the function may be retried after a schema conflict.
    pub idempotent: bool,
    /// The postcard encoding of the argument tuple.
    pub body: Vec<u8>,
}

/// A future returned by a transport. Not `Send`: a tab's code runs on one thread.
pub type RpcFuture = Pin<Box<dyn Future<Output = Result<Vec<u8>, RpcError>>>>;

/// What the runtime provides to carry calls to the server.
pub trait RpcTransport {
    /// The schema hash the build step recorded for `name`, for calls from compiled stubs,
    /// which do not carry it themselves.
    fn schema_of(&self, name: &RpcName) -> Option<SchemaHash>;

    /// Sends a request and resolves to the response body (the postcard encoding of the
    /// function's result), or to the error that prevented it.
    fn send(&self, request: RpcRequest) -> RpcFuture;
}

thread_local! {
    static TRANSPORT: RefCell<Option<Rc<dyn RpcTransport>>> = const { RefCell::new(None) };
}

/// For the browser runtime only: installs (or with `None` removes) this thread's transport,
/// returning the previous one.
#[doc(hidden)]
pub fn __runtime_only_set_transport(
    transport: Option<Rc<dyn RpcTransport>>,
) -> Option<Rc<dyn RpcTransport>> {
    TRANSPORT.with(|slot| slot.replace(transport))
}

fn transport() -> Option<Rc<dyn RpcTransport>> {
    TRANSPORT.with(|slot| slot.borrow().clone())
}

/// The return type of a server function: `Result<T, E>` with a decodable `T` and an `E` that
/// can carry an [`RpcError`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be the return type of a server function",
    note = "a server function returns `Result<T, E>` where `T` and `E` implement `Serialize` and `DeserializeOwned`, and `E: From<rweb::rpc::RpcError>`"
)]
pub trait RpcReturn: Serialize + DeserializeOwned {
    /// The value a call returns when it fails before or after the server ran the function.
    fn from_rpc_error(error: RpcError) -> Self;
}

impl<T, E> RpcReturn for Result<T, E>
where
    T: Serialize + DeserializeOwned,
    E: Serialize + DeserializeOwned + From<RpcError>,
{
    fn from_rpc_error(error: RpcError) -> Self {
        Err(E::from(error))
    }
}

async fn send<A: Serialize, R: RpcReturn>(
    transport: Option<Rc<dyn RpcTransport>>,
    name: RpcName,
    schema: SchemaHash,
    idempotent: bool,
    args: A,
) -> R {
    let Some(transport) = transport else {
        return R::from_rpc_error(RpcError::NoTransport);
    };
    let body = match postcard::to_allocvec(&args) {
        Ok(body) => body,
        Err(e) => return R::from_rpc_error(RpcError::Codec(e.to_string())),
    };
    let request = RpcRequest {
        name,
        schema,
        idempotent,
        body,
    };
    match transport.send(request).await {
        Ok(bytes) => postcard::from_bytes(&bytes)
            .unwrap_or_else(|e| R::from_rpc_error(RpcError::Codec(e.to_string()))),
        Err(e) => R::from_rpc_error(e),
    }
}

/// Calls server function `name` (`orders::load_order`) built against schema `schema` (its
/// header form, `0x` and 16 hex digits), with the argument tuple `args`. This is the call the
/// server's projector writes into the client source in place of a server function's body.
///
/// The schema is text rather than a `u64` literal so that the projected source stays within
/// what the bytecode VM's integer literals hold (`i64`).
pub async fn call<A: Serialize, R: RpcReturn>(
    name: &str,
    schema: &str,
    idempotent: bool,
    args: A,
) -> R {
    let Ok(name) = RpcName::parse(name) else {
        return R::from_rpc_error(RpcError::InvalidName(name.to_owned()));
    };
    let Ok(schema) = schema.parse::<SchemaHash>() else {
        return R::from_rpc_error(RpcError::InvalidSchema(schema.to_owned()));
    };
    send(transport(), name, schema, idempotent, args).await
}

/// The call a compiled client stub makes: like [`call`], with the schema hash looked up in the
/// transport's table by name.
pub(crate) async fn call_by_module_path<A: Serialize, R: RpcReturn>(
    module_path: &str,
    function: &str,
    idempotent: bool,
    args: A,
) -> R {
    let name = match RpcName::from_module_path(module_path, function) {
        Ok(name) => name,
        Err(_) => {
            return R::from_rpc_error(RpcError::InvalidName(format!("{module_path}::{function}")));
        }
    };
    let transport = transport();
    let schema = match &transport {
        None => return R::from_rpc_error(RpcError::NoTransport),
        Some(t) => match t.schema_of(&name) {
            Some(schema) => schema,
            None => return R::from_rpc_error(RpcError::UnknownSchema(name.to_string())),
        },
    };
    send(transport, name, schema, idempotent, args).await
}
