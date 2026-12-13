//! Support for the code `#[page]` and `#[server]` generate. Not a public API: it changes with
//! the macros.

use core::fmt::Display;
use core::str::FromStr;

use rweb_protocol::caps::CapabilityMask;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use crate::meta::{BoxFuture, LoadError, RouteParams};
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

/// A loader's `Result`, with its error as text.
pub fn loader_output<T, E: Display>(result: Result<T, E>) -> Result<T, LoadError> {
    result.map_err(|e| LoadError::Loader(e.to_string()))
}

/// The props' postcard bytes.
pub fn encode_props<T: Serialize>(props: &T) -> Result<Vec<u8>, LoadError> {
    postcard::to_allocvec(props).map_err(|e| LoadError::Encode(e.to_string()))
}

/// A server function's arguments from the request body.
pub fn decode_args<A: DeserializeOwned>(body: &[u8]) -> Result<A, RpcError> {
    postcard::from_bytes(body).map_err(|e| RpcError::Codec(e.to_string()))
}

/// A server function's result as the response body.
pub fn encode_result<R: Serialize>(result: &R) -> Result<Vec<u8>, RpcError> {
    postcard::to_allocvec(result).map_err(|e| RpcError::Codec(e.to_string()))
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
