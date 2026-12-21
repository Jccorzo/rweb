//! The crate rweb apps import.
//!
//! The package is `rweb-sdk`; its library is called `rweb`, so an app depending on it writes
//! `use rweb::prelude::*;`. The code `#[page]` and `#[server]` generate refers to `::rweb`, so
//! keep that name (do not rename the dependency).
//!
//! An app is one crate whose source runs in two places:
//!
//! - the server build (the app's own `ssr` feature on) runs loaders and server functions and
//!   serves pages, listed in an [`AppManifest`](meta::AppManifest);
//! - the client build (the app's guest module, built with `rweb::guest_pages!`) runs the
//!   interactive pages in the browser, where `#[server]` bodies become [`rpc::call`]s. The
//!   server also projects the source so that it holds no server code, for the code bundle its
//!   streams carry to a runtime that interprets pages on the `hot-ui` bytecode VM; the desktop
//!   browser and the wasm shell interpret none.
//!
//! ```
//! use rweb::prelude::*;
//!
//! #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
//! pub struct Order {
//!     pub id: u64,
//!     pub total_cents: u64,
//! }
//!
//! /// Loads an order. In a client build this is a network call.
//! #[server(idempotent)]
//! pub async fn load_order(id: u64) -> Result<Order, RpcError> {
//!     Ok(Order { id, total_cents: 4200 })
//! }
//!
//! # pub struct Window; pub struct App;
//! #[page("/orders/{id}", loader = load_order)]
//! pub fn order_page(order: &Order, _net: OriginHttp, _window: &mut Window, _cx: &mut App) -> Document {
//!     Document::new().block(DocBlock::heading(1, format!("Order #{}", order.id)))
//! }
//! ```
//!
//! The macros check what they can at compile time, with the error on the offending part:
//!
//! ```compile_fail
//! use rweb::prelude::*;
//! #[page("/orders/{id}/{id}")] // a parameter twice
//! pub fn order(id: u64) {}
//! ```
//!
//! ```compile_fail
//! use rweb::prelude::*;
//! #[page("/orders/{id}")] // `id` is neither a parameter of the page nor given to a loader
//! pub fn order() {}
//! ```
//!
//! ```compile_fail
//! use rweb::prelude::*;
//! #[server] // arguments are sent over the network, so they are owned
//! pub async fn rename(name: &str) -> Result<(), RpcError> { Ok(()) }
//! ```
//!
//! Modules:
//!
//! - [`caps`]: the capability values a page asks for in its signature;
//! - [`doc`]: the document model (blocks, spans, code, tables);
//! - [`scene`]: declarative 3D scenes (camera, lights, models, a shader canvas);
//! - [`ui`]: interactive elements and keyed state, as page source is written against them;
//! - [`view`]: a natively compiled interactive page as the view format, clicked by node id;
//! - [`guest`]: an app's client build as a WebAssembly guest page (`docs/GUEST.md`);
//! - [`rpc`]: how client code calls server functions;
//! - [`meta`]: what the server build knows about pages and server functions.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

// The macros generate `::rweb::...` paths; this makes them resolve inside this crate too.
extern crate self as rweb;

pub mod caps;
pub mod data;
pub mod doc;
pub mod guest;
mod limited;
pub mod meta;
pub mod rpc;
pub mod scene;
pub mod ui;
pub mod view;

#[doc(hidden)]
#[path = "private.rs"]
pub mod __private;

pub use rweb_macros::{guest_pages, manifest, page, server};
pub use rweb_protocol as protocol;

/// The `hot-ui` crate an interpreting runtime runs pages on, for its derives' generated code.
pub use hot_ui;
/// The `serde` crate, for `#[serde(crate = "rweb::serde")]` when an app does not depend on it.
pub use serde;

/// Everything a page module usually needs.
pub mod prelude {
    pub use crate::caps::{
        ClipboardRead, ClipboardWrite, CrossOriginHttp, FilePickerRead, Navigator, OriginHttp,
        OriginKvStore,
    };
    pub use crate::doc::{
        Alignment, CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock,
    };
    pub use crate::rpc::RpcError;
    pub use crate::scene::{
        Camera3d, Color, Light3d, Model3d, OrbitControls, Projection, Scene3dDesc, ShaderCanvas,
        Transform3d, shader_canvas_3d,
    };
    pub use crate::ui::{
        AnyElement, App, AppContext, AsyncApp, ClickEvent, Context, Div, Entity, IntoElement, Task,
        Window, div, h_flex, v_flex,
    };
    pub use crate::{page, server};
    /// `hot_ui` by name, so `#[derive(HotValue)]` and `#[derive(HotAction)]` expand without a
    /// direct dependency on it.
    pub use hot_ui;
    pub use hot_ui::{HotAction, HotValue};
}
