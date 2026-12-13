// A small app, compiled twice: by `rweb-fixture-server` with the `ssr` feature (the server
// build) and by `rweb-fixture-client` without it (a client build). Each crate includes this
// file at its root, so both see the same module paths and RPC names.

use rweb::prelude::*;
use serde::{Deserialize, Serialize};

/// Stand-in for the GPUI window type.
pub struct Window;
/// Stand-in for the GPUI app context type.
pub struct App;

/// An order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// Its id.
    pub id: u64,
    /// A note.
    pub note: String,
}

/// Props of a view that the VM can read, derived through the prelude alone.
#[derive(Clone, Debug, HotValue)]
pub struct CardProps {
    /// The card's title.
    pub title: String,
    /// Whether it is done.
    pub done: bool,
}

/// Order pages and server functions.
pub mod orders {
    use super::*;

    /// Loads an order; order 0 does not exist.
    #[server(idempotent)]
    pub async fn load_order(id: u64) -> Result<Order, RpcError> {
        if id == 0 {
            return Err(RpcError::Server {
                status: 404,
                message: "no order 0".into(),
            });
        }
        Ok(Order {
            id,
            note: format!("order {id}"),
        })
    }

    /// Changes an order's note.
    #[server]
    pub async fn rename(id: u64, mut note: String) -> Result<Order, RpcError> {
        note.make_ascii_uppercase();
        Ok(Order { id, note })
    }

    /// The order page.
    #[page("/orders/{id}", loader = load_order)]
    pub fn order_page(
        order: &Order,
        _net: OriginHttp,
        _store: OriginKvStore,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Document {
        Document::new()
            .title(format!("Order #{}", order.id))
            .block(DocBlock::heading(1, format!("Order #{}", order.id)))
            .block(DocBlock::text(order.note.clone()))
    }
}

/// The home page.
#[page("/")]
pub fn home() -> Document {
    Document::new().block(DocBlock::heading(1, "Home"))
}

/// A user's page, taking its route parameter directly.
#[page("/users/{name}")]
pub fn user(name: String, _nav: Navigator) -> Document {
    Document::new().block(DocBlock::heading(1, name))
}

/// Everything the server serves.
#[cfg(feature = "ssr")]
pub fn manifest() -> rweb::meta::AppManifest {
    rweb::manifest! {
        pages: [home, user, orders::order_page],
        server_fns: [orders::load_order, orders::rename],
    }
}
