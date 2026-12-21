//! Support for the code `#[page]` and `#[server]` generate. Not a public API: it changes with
//! the macros.

use core::any::Any;
use core::fmt::Display;
use core::str::FromStr;

use rweb_protocol::caps::CapabilityMask;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::caps::CapabilityValue;
pub use crate::doc::Document;
pub use crate::meta::{
    BoxFuture, HandlerError, LoadError, Loaded, RenderError, Rendered, RouteParams, Wants,
};
pub use crate::rpc::DecodeLimits;
use crate::rpc::{RpcError, RpcReturn};

/// The mask the macro computed; a bit no capability has fails the build (const evaluation).
pub const fn capability_mask(bits: u32) -> CapabilityMask {
    match CapabilityMask::from_bits(bits) {
        Ok(mask) => mask,
        Err(_) => panic!("unknown capability bits"),
    }
}

/// Reads route parameter `name` as the type the loader takes.
pub fn route_param<T>(params: &RouteParams, name: &str) -> Result<T, LoadError>
where
    T: FromStr,
    T::Err: Display,
{
    let raw = params.get(name).ok_or_else(|| LoadError::BadParam {
        name: name.to_owned(),
        message: "missing".to_owned(),
    })?;
    raw.parse().map_err(|e: T::Err| LoadError::BadParam {
        name: name.to_owned(),
        message: e.to_string(),
    })
}

/// Reads route parameter `name` as the type the page takes, for its render on the server.
pub fn render_param<T>(params: &RouteParams, name: &str) -> Result<T, RenderError>
where
    T: FromStr,
    T::Err: Display,
{
    route_param(params, name).map_err(|e| match e {
        LoadError::BadParam { name, message } => RenderError::BadParam { name, message },
        other => RenderError::BadParam {
            name: name.to_owned(),
            message: other.to_string(),
        },
    })
}

/// Runs a page's render on the server: a route value that does not parse, or a panic in the
/// page, is a render error rather than a failed load (the props are still good).
pub fn render_page(
    render: impl FnOnce() -> Result<Rendered, RenderError>,
) -> Result<Rendered, RenderError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(render)) {
        Ok(result) => result,
        Err(panic) => Err(RenderError::Panicked(panic_message(&*panic))),
    }
}

/// The message of a caught panic.
fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_owned())
}

/// A loader's `Result`, with its error as text and an HTTP status: a loader that fails with an
/// [`RpcError::Server`] in the `4xx` range means that status (not found, forbidden ...);
/// anything else is a `500`.
pub fn loader_output<T, E: Display + 'static>(result: Result<T, E>) -> Result<T, LoadError> {
    result.map_err(|e| match (&e as &dyn Any).downcast_ref::<RpcError>() {
        // A 4xx is the loader telling the reader something ("there is no order 99"): its own
        // words are what the reader sees.
        Some(RpcError::Server { status, message }) if (400..500).contains(status) => {
            LoadError::Loader {
                status: *status,
                message: message.clone(),
            }
        }
        _ => LoadError::Loader {
            status: 500,
            message: e.to_string(),
        },
    })
}

/// A capability value for running a page on the server to render its document. It carries
/// grant `0`, which a browser never issues, so it authorizes nothing anywhere.
pub fn server_capability<C: CapabilityValue>() -> C {
    crate::caps::__runtime_only::grant(0, "")
}

/// The document of a page that does not render one itself: its props, described.
pub fn describe_props<T: Serialize>(props: &T) -> Document {
    Document::describe(props)
}

/// The props' postcard bytes.
pub fn encode_props<T: Serialize>(props: &T) -> Result<Vec<u8>, LoadError> {
    postcard::to_allocvec(props).map_err(|e| LoadError::Encode(e.to_string()))
}

/// A server function's arguments from the request body, decoded under `limits`.
pub fn decode_args<A: DeserializeOwned>(
    body: &[u8],
    limits: DecodeLimits,
) -> Result<A, HandlerError> {
    crate::limited::from_postcard(body, limits).map_err(HandlerError::Decode)
}

/// A server function's result as the response body.
pub fn encode_result<R: Serialize>(result: &R) -> Result<Vec<u8>, HandlerError> {
    postcard::to_allocvec(result).map_err(|e| HandlerError::Encode(e.to_string()))
}

/// Fails to compile, with the trait's explanation, when `R` cannot be a server function's
/// return type.
pub fn assert_rpc_return<R: RpcReturn>() {}

/// The body of a server function in a client build.
pub async fn call_server<A: Serialize, R: RpcReturn>(
    module_path: &'static str,
    function: &'static str,
    idempotent: bool,
    args: A,
) -> R {
    crate::rpc::call_by_module_path(module_path, function, idempotent, args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loader_error_keeps_a_4xx_and_its_words() {
        let missing: Result<(), RpcError> = Err(RpcError::Server {
            status: 404,
            message: "there is no order 99".into(),
        });
        match loader_output(missing) {
            Err(LoadError::Loader { status, message }) => {
                assert_eq!((status, message.as_str()), (404, "there is no order 99"));
            }
            other => panic!("{other:?}"),
        }
        let failed: Result<(), RpcError> = Err(RpcError::Server {
            status: 503,
            message: "the pool is closed".into(),
        });
        assert!(matches!(
            loader_output(failed),
            Err(LoadError::Loader { status: 500, .. })
        ));
        let other: Result<(), String> = Err("disk full".into());
        assert!(matches!(
            loader_output(other),
            Err(LoadError::Loader { status: 500, .. })
        ));
    }
}
