//! The order store, standing in for a database: server-only (its module is
//! `#[cfg(feature = "ssr")]`, so its file never enters the client build).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::models::{Delivery, Order, OrderLine, OrderStatus, OrderSummary, Step};

/// Where the real store would be. It must never reach a client.
#[allow(dead_code)]
pub const DATABASE_URL: &str = "postgres://orders:pw_9f3Kq1z@db.internal:5432/orders";

/// The orders. A real app keeps them in the database `DATABASE_URL` names; this example keeps
/// them in memory, created on first use.
static ORDERS: Mutex<Vec<Order>> = Mutex::new(Vec::new());

/// An order's delivery details, as its row keeps them.
#[derive(Debug, Default)]
pub struct DeliveryRow {
    /// The details last saved.
    pub details: Option<Delivery>,
    /// How many times they were saved.
    pub saves: u32,
}

/// A row and its lock: who writes it holds it, and a save waits for whoever does, as it would
/// for another transaction.
pub type LockedRow = Arc<tokio::sync::Mutex<DeliveryRow>>;

/// Delivery details, by order.
static DELIVERIES: Mutex<Vec<(u64, LockedRow)>> = Mutex::new(Vec::new());

/// Signed receipts, by order.
static RECEIPTS: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

/// The highest number of an order whose parcel is followed. Asking for a parcel makes it, so this
/// bounds how many there are.
pub const MAX_PARCEL: u64 = 999;

/// How far each order's parcel is, in a channel that tells everybody who waits for it to move on.
static PARCELS: Mutex<BTreeMap<u64, watch::Sender<Step>>> = Mutex::new(BTreeMap::new());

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

/// The row of order `id`'s delivery.
pub fn delivery_row(id: u64) -> LockedRow {
    let mut all = DELIVERIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, row)) = all.iter().find(|(o, _)| *o == id) {
        return row.clone();
    }
    let row = LockedRow::default();
    all.push((id, row.clone()));
    row
}

/// Keeps an open order's delivery details, replacing any before. The guard is in the write:
/// with the row held, the order is checked under the orders' lock, held while the details are
/// kept.
pub async fn save_delivery(id: u64, delivery: Delivery) -> Result<Delivery, String> {
    let row = delivery_row(id);
    let mut row = row.lock().await;
    with_orders(|orders| {
        let order = orders
            .iter()
            .find(|o| o.id == id)
            .ok_or_else(|| format!("there is no order {id}"))?;
        if order.status != OrderStatus::Open {
            return Err(format!("order {id} is not open"));
        }
        row.details = Some(delivery.clone());
        row.saves += 1;
        Ok(delivery)
    })
}

/// The parcel of order `id`, waiting to be packed when nobody asked for it before; `None` when
/// there is no such order.
fn with_parcel<T>(id: u64, f: impl FnOnce(&watch::Sender<Step>) -> T) -> Option<T> {
    if !(1..=MAX_PARCEL).contains(&id) {
        return None;
    }
    let mut parcels = PARCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let parcel = parcels
        .entry(id)
        .or_insert_with(|| watch::Sender::new(Step::Waiting));
    Some(f(parcel))
}

/// How far order `id`'s parcel is.
pub fn parcel(id: u64) -> Option<Step> {
    with_parcel(id, |parcel| *parcel.borrow())
}

/// Moves `parcel` one step on, unless it is delivered, and says how far it is then.
fn move_on(parcel: &watch::Sender<Step>) -> Step {
    parcel.send_if_modified(|step| {
        let next = step.next();
        *step = next.unwrap_or(*step);
        next.is_some()
    });
    *parcel.borrow()
}

/// Moves order `id`'s parcel one step on, unless it is delivered, and says how far it is then.
pub fn move_parcel(id: u64) -> Option<Step> {
    with_parcel(id, move_on)
}

/// How far order `id`'s parcel is once it is no longer at `seen`.
pub async fn parcel_after(id: u64, seen: Step) -> Option<Step> {
    let mut parcel = with_parcel(id, watch::Sender::subscribe)?;
    let step = parcel.wait_for(|step| *step != seen).await;
    step.ok().map(|step| *step)
}

/// Moves on every parcel that somebody waits for: what the people who pack and carry them would
/// do.
pub fn move_watched_parcels() {
    let parcels = PARCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for parcel in parcels.values().filter(|p| p.receiver_count() > 0) {
        move_on(parcel);
    }
}
