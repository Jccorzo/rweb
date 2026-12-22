//! The order store, standing in for a database: server-only (its module is
//! `#[cfg(feature = "ssr")]`, so its file never enters the client build).

use std::sync::Mutex;

use crate::models::{Delivery, Order, OrderLine, OrderStatus, OrderSummary};

/// Where the real store would be. It must never reach a client.
#[allow(dead_code)]
pub const DATABASE_URL: &str = "postgres://orders:pw_9f3Kq1z@db.internal:5432/orders";

/// The orders. A real app keeps them in the database `DATABASE_URL` names; this example keeps
/// them in memory, created on first use.
static ORDERS: Mutex<Vec<Order>> = Mutex::new(Vec::new());

/// Delivery details, by order.
static DELIVERIES: Mutex<Vec<(u64, Delivery)>> = Mutex::new(Vec::new());

/// Signed receipts, by order.
static RECEIPTS: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

fn line(sku: &str, quantity: u32, unit_cents: u64) -> OrderLine {
    OrderLine {
        sku: sku.to_owned(),
        quantity,
        unit_cents,
    }
}

fn seed() -> Vec<Order> {
    vec![
        Order {
            id: 1,
            customer: "Ada".to_owned(),
            status: OrderStatus::Open,
            lines: vec![line("Notebook", 2, 450), line("Pencil", 10, 35)],
        },
        Order {
            id: 2,
            customer: "Grace".to_owned(),
            status: OrderStatus::Shipped {
                tracking: "1Z999AA10123456784".to_owned(),
            },
            lines: vec![line("Desk lamp", 1, 3999)],
        },
        Order {
            id: 3,
            customer: "Edsger".to_owned(),
            status: OrderStatus::Open,
            lines: vec![line("Chalk", 12, 25), line("Eraser", 1, 199)],
        },
        Order {
            id: 42,
            customer: "Barbara".to_owned(),
            status: OrderStatus::Open,
            lines: vec![line("Stapler", 1, 1250), line("Paper clips", 3, 199)],
        },
    ]
}

fn with_orders<T>(f: impl FnOnce(&mut Vec<Order>) -> T) -> T {
    let mut orders = ORDERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if orders.is_empty() {
        *orders = seed();
    }
    f(&mut orders)
}

/// One order.
pub fn find(id: u64) -> Option<Order> {
    with_orders(|orders| orders.iter().find(|o| o.id == id).cloned())
}

/// Every order, summarized.
pub fn summaries() -> Vec<OrderSummary> {
    with_orders(|orders| {
        orders
            .iter()
            .map(|o| OrderSummary {
                id: o.id,
                customer: o.customer.clone(),
                total_cents: o.total_cents(),
                open: o.status == OrderStatus::Open,
            })
            .collect()
    })
}

/// Cancels an open order; the guard is in the write (only an open order moves).
pub fn cancel(id: u64) -> Result<Order, String> {
    with_orders(|orders| {
        let order = orders
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or_else(|| format!("there is no order {id}"))?;
        if order.status != OrderStatus::Open {
            return Err(format!("order {id} is not open"));
        }
        order.status = OrderStatus::Cancelled;
        Ok(order.clone())
    })
}

/// Keeps a receipt's signature.
pub fn record_receipt(id: u64, signature: String) {
    RECEIPTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((id, signature));
}

/// Keeps an open order's delivery details, replacing any before. The guard is in the write:
/// the order is checked under the orders' lock, held while the details are kept.
pub fn save_delivery(id: u64, delivery: Delivery) -> Result<Delivery, String> {
    with_orders(|orders| {
        let order = orders
            .iter()
            .find(|o| o.id == id)
            .ok_or_else(|| format!("there is no order {id}"))?;
        if order.status != OrderStatus::Open {
            return Err(format!("order {id} is not open"));
        }
        let mut all = DELIVERIES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        all.retain(|(o, _)| *o != id);
        all.push((id, delivery.clone()));
        Ok(delivery)
    })
}
