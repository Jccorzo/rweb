//! Procedural macros of rweb: `#[page]`, `#[server]` and `manifest!`.
//!
//! Use them through the SDK (`use rweb::prelude::*;`): the code they generate refers to the
//! SDK as `::rweb`. They never decide what reaches a client: the server's source projector
//! does that on the source text. These macros only make the same source compile in the two
//! builds of an app, told apart by the app's own `ssr` feature:
//!
//! - with `feature = "ssr"` (the server build), functions stay as written and each one gets a
//!   hidden metadata constant that the app's manifest (see [`manifest!`]) collects;
//! - without it (any client build), a `#[server]` function's body is replaced by a call
//!   through the SDK's RPC transport.
//!
//! An app that uses them must declare an `ssr` feature in its `Cargo.toml`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use proc_macro::TokenStream;

mod manifest;
mod page_attr;
mod server_attr;

/// Declares a page: `#[page("/orders/{id}")]` or `#[page("/orders/{id}", loader = path)]`.
///
/// The route is parsed and checked at compile time (the same parser the server uses). The
/// function's signature follows the page rules: route parameters by name, capability values,
/// `&mut Window` / `&mut App`, and with a `loader` one parameter for the loader's output.
/// The loader is an `async fn` taking the route parameters in route order (each parsed with
/// `FromStr`) and returning `Result<Props, E>` with `E: Display` and `Props: Serialize`.
///
/// The function itself is kept unchanged in both builds. In the server build a hidden
/// constant `__rweb_page_<name>` (a `rweb::meta::PageMeta`) describes it.
#[proc_macro_attribute]
pub fn page(attr: TokenStream, item: TokenStream) -> TokenStream {
    page_attr::expand(attr.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Declares a server function: `#[server]`, or `#[server(idempotent)]` for one that is safe
/// to run twice (the browser may retry it by itself after the server was updated).
///
/// The function must be `async`, take owned, serializable arguments bound to plain names,
/// and return `Result<T, E>` where `T` and `E` are serializable and `E: From<RpcError>`.
///
/// In the server build the function stays as written, and a hidden constant
/// `__rweb_server_<name>` (a `rweb::meta::ServerFnMeta`) carries a handler that decodes the
/// arguments, runs it and encodes the result. In a client build the body is replaced by a call
/// through the RPC transport; the schema hash for the call comes from the table the build step
/// generated, looked up by the function's name.
#[proc_macro_attribute]
pub fn server(attr: TokenStream, item: TokenStream) -> TokenStream {
    server_attr::expand(attr.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Builds the app's `rweb::meta::AppManifest` from the paths of its pages and server
/// functions, in the server build:
///
/// ```text
/// #[cfg(feature = "ssr")]
/// pub fn manifest() -> rweb::meta::AppManifest {
///     rweb::manifest! {
///         pages: [pages::orders::order_page, pages::home],
///         server_fns: [pages::orders::load_order],
///     }
/// }
/// ```
///
/// Each path names the function; the macro refers to the metadata constant its attribute
/// generated next to it, so a path to a function without the attribute is a compile error.
#[proc_macro]
pub fn manifest(input: TokenStream) -> TokenStream {
    manifest::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
