//! The order pages and their server functions.

#[cfg(feature = "ssr")]
use crate::db;
use crate::models::{Order, OrderList, OrderStatus, money};
use rweb::prelude::*;

/// The key receipts are signed with. Only the server functions' bodies reach it, so it never
/// reaches a client.
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
const RECEIPT_KEY: &str = "rk_live_7Hq2M9vXc4";

/// A receipt's signature. Server-only, like the key: only a server function's body calls it.
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
fn receipt_signature(order: &Order) -> String {
    format!("{}:{}:{RECEIPT_KEY}", order.id, order.total_cents())
}

/// Loads one order. Idempotent: a client may repeat it after an update.
#[server(idempotent)]
pub async fn load_order(id: u64) -> Result<Order, RpcError> {
    db::find(id).ok_or_else(|| RpcError::Server {
        status: 404,
        message: format!("there is no order {id}"),
    })
}

/// Cancels an open order and returns it. Not idempotent: it changes the order.
#[server]
pub async fn cancel_order(id: u64) -> Result<Order, RpcError> {
    let order = db::cancel(id).map_err(|message| RpcError::Server {
        status: 409,
        message,
    })?;
    db::record_receipt(id, receipt_signature(&order));
    Ok(order)
}

/// The list page's loader: it runs on the server only.
#[cfg(feature = "ssr")]
async fn list_orders() -> Result<OrderList, RpcError> {
    Ok(OrderList {
        orders: db::summaries(),
    })
}

/// Every order.
#[page("/orders", loader = list_orders)]
pub fn order_list(list: &OrderList) -> Document {
    let mut table = TableBlock::new(["Order", "Customer", "Total", "Status"]).align([
        Alignment::Left,
        Alignment::Left,
        Alignment::Right,
        Alignment::Left,
    ]);
    for order in &list.orders {
        let status = if order.open { "open" } else { "closed" };
        table = table.row([
            format!("#{}", order.id),
            order.customer.clone(),
            money(order.total_cents),
            status.to_string(),
        ]);
    }
    Document::new()
        .title("Orders")
        .block(DocBlock::heading(1, "Orders"))
        .block(DocBlock::text(format!("{} orders.", list.orders.len())))
        .block(table.into())
}

/// One order.
#[page("/orders/{id}", loader = load_order)]
pub fn order_detail(order: &Order) -> Document {
    let status = match &order.status {
        OrderStatus::Open => "Open".to_string(),
        OrderStatus::Shipped { tracking } => format!("Shipped, tracking {tracking}"),
        OrderStatus::Cancelled => "Cancelled".to_string(),
    };
    let mut lines = TableBlock::new(["Item", "Quantity", "Price"]).align([
        Alignment::Left,
        Alignment::Right,
        Alignment::Right,
    ]);
    for line in &order.lines {
        lines = lines.row([
            line.sku.clone(),
            format!("{}", line.quantity),
            money(line.unit_cents),
        ]);
    }
    Document::new()
        .title(format!("Order #{}", order.id))
        .block(DocBlock::heading(1, format!("Order #{}", order.id)))
        .block(DocBlock::paragraph([
            InlineSpan::text(format!("{} ordered this. ", order.customer)),
            InlineSpan::strong(status),
        ]))
        .block(lines.into())
        .block(DocBlock::text(format!(
            "Total: {}",
            money(order.total_cents())
        )))
        .block(DocBlock::paragraph([InlineSpan::link(
            "/orders",
            "All orders",
        )]))
}
