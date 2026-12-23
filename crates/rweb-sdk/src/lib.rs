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
//!   interactive pages in the browser, where `#[server]` bodies become [`rpc::call`]s.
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
//! - [`ui`]: interactive elements and keyed state, as an interactive page is written against them;
//! - [`view`]: a natively compiled interactive page as the view format, clicked by node id;
//! - [`guest`]: an app's client build as a WebAssembly guest page (`docs/GUEST.md`);
//! - [`rpc`]: how client code calls server functions;
//! - [`timer`]: being called again after a time;
//! - [`meta`]: what the server build knows about pages and server functions;
//! - [`request`]: on the server, the request a loader or server function runs for, and how it
//!   refuses the user;
//! - [`watch`](mod@watch): on the server, how a page waits for something that may change there.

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
pub mod request;
pub mod rpc;
pub mod scene;
pub mod timer;
pub mod ui;
pub mod view;
pub mod watch;

#[doc(hidden)]
#[path = "private.rs"]
pub mod __private;

pub use rweb_macros::{guest_pages, manifest, page, server};
pub use rweb_protocol as protocol;
pub use watch::watch;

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
        AnyElement, App, AppContext, AsyncApp, ChangeEvent, ClickEvent, Context, Div, Entity,
        FieldValue, InputEvent, IntoElement, Report, Side, SideAlign, SubmitEvent, Task,
        ViewportEvent, Window, button, checkbox, code, dialog, disclosure, div, emphasis, form,
        h_flex, heading, image, link, link_box, list, list_rest, menu, paragraph, popover,
        radio_group, rgb, rgba, row, scroll, select, strong, switch, text_area, text_input, v_flex,
    };
    pub use crate::{page, server};
}
